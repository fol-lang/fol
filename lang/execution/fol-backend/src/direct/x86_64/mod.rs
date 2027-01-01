//! Direct x86_64 ELF object emitter built on `asma`.

mod abi_buffer;
pub mod abi_export;
pub mod assemble;
mod constants;
pub mod default;
pub mod emit;
mod encode;
pub mod entry;
mod finish;
pub mod foreign;
pub mod foreign_import;
pub mod helpers;
pub mod hooks;
pub mod instr;
pub mod kept;
mod known;
pub mod logic;
pub mod machine;
mod owned;
pub mod places;
pub mod rows;
mod shares;
pub mod win64;

use super::eligibility::DirectEligibilityPlan;
use super::layout::{
    checked_align_up, LayoutCache, ParamAbi, ParamLoc, ReturnLoc, RoutineAbi, TypeLayout,
    ValueClass,
};
use super::translate::boundary::{CBoundary, CShape, CValue};
use super::translate::{emit, translate, Ordering};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession};
use asma::diag::AsmaError;
use asma::ir::{AbiParam, AbiSignature, AbiType, DataItem, Function, Module, Operand, Section};
use asma::syntax::BodyParseContext;
use asma::target::{Arch, CallingConv, TargetSpec};
use constants::{Constant, Constants};
use emit::{
    mem_base, mem_rsp, reg32, reg64, FnBuilder, R10, R11, RAX, RBX, RCX, RDX, SYSV_GPR_ARGS,
};
use fol_abi::{LinkedImport, LinkedImportSet};
use fol_lower::{
    LoweredAsmArm, LoweredAsmSpec, LoweredBuiltinType, LoweredGlobal, LoweredGlobalId,
    LoweredGlobalInit, LoweredOperand, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
    LoweredType, LoweredTypeId, LoweredWorkspace, SourcePlace,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::tables::HashMap;
use fol_types::{FloatWidth, IntWidth, TargetArch};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Ends a program that runs without a system after a fault.
pub const BOARD_FAULT: &str = "__fol_board_fault";

/// The code of a workspace in the instructions of its processor.
struct Emitted {
    module: Module,
    target: TargetSpec,
    constants: Constants,
    /// The names of the constants, by content.
    names: HashMap<String, String>,
    /// The files that calls come from.
    files: Vec<places::SourceFile>,
    /// Whether the program tells places.
    has_table: bool,
    public_abi_symbols: BTreeSet<String>,
    /// The workspace as it was emitted, and the routines that were written into
    /// others.
    workspace: LoweredWorkspace,
    inlined: BTreeMap<LoweredRoutineId, BTreeSet<LoweredRoutineId>>,
    /// What JavaScript may call.
    exports: super::wasm::exports::Exports,
    boundary: CBoundary,
}

impl Emitted {
    /// The names of the files for the table of places, if the program has one.
    fn shown_files(&self) -> Option<Vec<String>> {
        let names = self.files.iter().map(|file| file.shown.clone());
        self.has_table.then(|| names.collect())
    }
}

/// Emits the module of a program that runs without a system.
pub fn emit_board_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Module> {
    let Emitted {
        mut module, names, ..
    } = emit_module(session, config, plan)?;
    name_constants(&mut module, &names);
    Ok(module)
}

/// The module of a program whose entry takes numbers, with `fol_dispatch` to call
/// it as often as a test likes.
#[cfg(test)]
pub fn emit_reference_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Module> {
    let mut module = emit_board_module(session, config, plan)?;
    let entry = plan.entry_routine.expect("an entry").0;
    let start = asma::syntax::parse_module(&format!(
        ".arch x86_64\n.abi sysv64\n.section .text, align=16\n
.export fn[naked] fol_dispatch(a: i64, b: i64, c: i64, d: i64) -> i64 {{
    cmp byte ptr [rip + @fol_started], 0
    jne .Lstarted
    mov byte ptr [rip + @fol_started], 1
    push rdi
    push rsi
    push rdx
    push rcx
    sub rsp, 8
    call @__fol_init_globals
    add rsp, 8
    pop rcx
    pop rdx
    pop rsi
    pop rdi
.Lstarted:
    jmp @__fol_fn_{entry}
}}
.export fn[naked] fol_dispatch_anew(a: i64, b: i64, c: i64, d: i64) -> i64 {{
    mov byte ptr [rip + @fol_started], 0
    jmp @fol_dispatch
}}
.section .bss, align=8
fol_started:
    .zero 8
"
    ));
    let start = start.map_err(|error| emission_failure("assembly", &error))?;
    super::riscv64::merge(&mut module, start);
    Ok(module)
}

/// Emits the module of a program for WebAssembly, with the source files that its
/// calls come from and what JavaScript may call.
pub fn emit_wasm_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<(Module, Vec<String>, super::wasm::exports::Exports)> {
    let mut emitted = emit_module(session, config, plan)?;
    name_constants(&mut emitted.module, &emitted.names);
    let files = emitted.shown_files().unwrap_or_default();
    Ok((emitted.module, files, emitted.exports))
}

/// Emits the module of a C library for a processor without a system, with the
/// functions where it meets C.
pub fn emit_small_library(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<(Module, CBoundary)> {
    let Emitted {
        mut module,
        names,
        boundary,
        ..
    } = emit_module(session, config, plan)?;
    name_constants(&mut module, &names);
    Ok((module, boundary))
}

/// Names constants as the section that holds them does.
fn name_constants(module: &mut Module, names: &HashMap<String, String>) {
    let functions = module.sections.iter_mut();
    let functions = functions.flat_map(|section| &mut section.functions);
    for item in functions.flat_map(|function| &mut function.items) {
        let asma::ir::FunctionItem::Inst(inst) = item else {
            continue;
        };
        for operand in &mut inst.operands {
            let symbol = match operand {
                Operand::Symbol(symbol) => symbol,
                Operand::Mem(mem) => match &mut mem.symbol {
                    Some(symbol) => symbol,
                    None => continue,
                },
                _ => continue,
            };
            if let Some(name) = names.get(&symbol.name) {
                symbol.name.clone_from(name);
            }
        }
    }
}

/// Emits the object of a workspace for x86-64, or for another processor by
/// translation.
pub fn emit_native_object(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Vec<u8>> {
    let emitted = emit_module(session, config, plan)?;
    let files = emitted.shown_files();
    let assembled = assemble::assemble(emitted.module, &emitted.names)
        .map_err(|error| emission_failure("assembly", &error))?;
    let mut object = object_of(assembled, files, emitted.target)?;
    if !emitted.public_abi_symbols.is_empty() {
        super::link::patch_elf64_symbol_visibility(&mut object, &emitted.public_abi_symbols)?;
    }
    Ok(object)
}

/// Writes the object of an assembled module, with the table of the places that its
/// calls come from if it has files for one.
fn object_of(
    assembled: assemble::Assembled,
    files: Option<Vec<String>>,
    target: TargetSpec,
) -> BackendResult<Vec<u8>> {
    let assemble::Assembled { mut module, calls } = assembled;
    if let Some(files) = files {
        places::add_table(calls, &mut module, &files);
    }
    emit(&mut module, target).map_err(|error| emission_failure("ELF emission", &error))
}

fn emit_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Emitted> {
    let mut workspace = plan
        .monomorphized_workspace
        .clone()
        .unwrap_or_else(|| session.workspace().copied());
    let mut opt_plan = plan.clone();
    opt_plan.monomorphized_workspace = None;
    let mut opt_hints =
        super::opt::optimize_direct_workspace(&mut workspace, &mut opt_plan, config.build_profile);
    let overflow_checks = config.build_profile != crate::BackendBuildProfile::ReleaseFast;
    let has_abi_exports = config.abi_exports.is_some();
    let mut ctx = ModuleContext::new(&workspace, &opt_plan, overflow_checks);
    // A small processor has no room for code as it was first written.
    let is_small = opt_plan.arch == TargetArch::ThumbV7em;
    ctx.optimizes = is_small || config.build_profile.is_release();
    if opt_plan.arch == TargetArch::Aarch64 {
        ctx.arch = Arch::Aarch64;
    }
    if opt_plan.arch == TargetArch::Riscv64Gc {
        ctx.arch = Arch::Riscv64;
    }
    let is_hosted = opt_plan.needs_runtime_archive && !is_small;
    ctx.abi_trap_containment = has_abi_exports && !is_hosted;
    ctx.contained_cleanup = has_abi_exports && is_hosted;
    ctx.is_windows = config.machine_target.os() == fol_types::TargetOs::Windows;
    let inlined = std::mem::take(&mut opt_hints.inlined);
    ctx.opt_hints = Arc::new(opt_hints);
    if let Some(linked) = &config.linked_imports {
        ctx.link_imports(linked);
    }

    let entry_pkg_routines = &workspace.entry_package().routine_decls;
    let are_exported = opt_plan.entry_routine.is_none()
        && !has_abi_exports
        && opt_plan.abi_exported_routines.is_empty();
    let reachable: Vec<LoweredRoutineId> = opt_plan.reachable_routines.iter().copied().collect();
    if ctx.optimizes && ctx.arch == Arch::X86_64 {
        ctx.inlines = Arc::new(inline_asm(&ctx, &reachable)?);
    }
    shares::emit_routines(&mut ctx, reachable, |rid| {
        are_exported && entry_pkg_routines.contains_key(&rid)
    })?;
    let has_fixed_globals = is_small && has_abi_exports;
    let fixed_globals = if has_fixed_globals {
        ctx.fixed_globals()?
    } else {
        ctx.emit_global_bss_slots()?;
        Vec::new()
    };

    finish::finish_routines(&mut ctx);

    entry::emit_all_thunks(&mut ctx)?;
    logic::emit_all_logic(&mut ctx)?;
    let mut public_abi_symbols = BTreeSet::new();
    let mut exports = super::wasm::exports::Exports::default();
    if opt_plan.entry_routine.is_some() {
        let init_fn = entry::emit_init_globals(&mut ctx)?;
        ctx.text.functions.push(init_fn);
        ctx.c_boundary
            .add_entry("main", CShape::with_integers(2), true);
        let main_fn = entry::emit_c_main(&mut ctx)?;
        ctx.text.functions.push(main_fn);
        if opt_plan.arch == TargetArch::Wasm {
            let routines = super::wasm::exports::requested(&workspace, config)
                .map_err(|error| emission_failure("export", &error))?;
            exports = super::wasm::exports::emit(&mut ctx, &routines)?;
        }
    } else if has_abi_exports {
        let has_globals_init = !opt_plan.reachable_globals.is_empty() && !is_small;
        if has_globals_init {
            let init_fn = entry::emit_init_globals(&mut ctx)?;
            ctx.text.functions.push(init_fn);
        }
        public_abi_symbols =
            abi_export::emit_abi_exports(&mut ctx, session, config, has_globals_init)?;
    } else if !opt_plan.abi_exported_routines.is_empty() {
        super::routine_driver::emit_driver_functions(&mut ctx)?;
    } else if !opt_plan.reachable_globals.is_empty() {
        let init_fn = entry::emit_init_globals(&mut ctx)?;
        entry::guard_library_exports(&mut ctx);
        ctx.text.functions.push(init_fn);
    }
    instr::emit_all_type_helpers(&mut ctx)?;
    finish::finish_routines(&mut ctx);
    logic::drain_logic_helpers(&mut ctx)?;
    foreign_import::emit_resolver_caches(&mut ctx);

    let init = "__fol_init_globals";
    if ctx.text.functions.iter().any(|item| item.name == init) {
        ctx.c_boundary.add_entry(init, CShape::registers(), false);
    }
    if ctx.is_windows && has_abi_exports {
        let mut adapters = std::mem::take(&mut ctx.win64_adapters);
        for (name, entry) in ctx.c_boundary.entries() {
            if entry.export {
                adapters.push_str(&win64::entry_adapter(name, &entry.shape));
            }
        }
        let functions = win64::functions(&adapters);
        let functions = functions.map_err(|error| emission_failure("the adapters", &error))?;
        ctx.text.functions.extend(functions);
    }
    let files = ctx.files.sources(&workspace);
    let mut module = Module::new(Arch::X86_64, CallingConv::SysV64);
    // Every routine ends where the next may start, for loops that are aligned.
    if ctx.optimizes && ctx.arch == Arch::X86_64 {
        const LEAST: u64 = 32;
        finish::follow_calls(&mut ctx.text.functions);
        let starts = ctx.text.functions.iter().skip(1).map(|function| {
            let borders = function.items.iter().filter_map(|item| match item {
                asma::ir::FunctionItem::Align { bytes, .. } => Some(*bytes),
                _ => None,
            });
            borders.fold(LEAST, u64::max)
        });
        let starts: Vec<u64> = starts.chain([LEAST]).collect();
        ctx.text.align = ctx.text.align.max(machine::place::WINDOW);
        for (function, bytes) in ctx.text.functions.iter_mut().zip(starts) {
            let span = None;
            let border = asma::ir::FunctionItem::Align { bytes, span };
            function.items.push(border);
        }
    }
    module.sections.push(ctx.text);
    let (constants, names) = ctx.constants.section();
    if !fixed_globals.is_empty() {
        module.sections.push(Section {
            align: 8,
            data: fixed_globals,
            ..Section::rodata()
        });
    }
    if !constants.data.is_empty() {
        module.sections.push(constants);
    }
    if !ctx.bss.data.is_empty() {
        module.sections.push(ctx.bss);
    }

    let target = match ctx.arch {
        arch @ (Arch::Aarch64 | Arch::Riscv64) => {
            module = translate(&module, arch, Ordering::Symbols, &ctx.c_boundary)
                .map_err(|error| emission_failure("translation", &error))?;
            if let Some(text) = module.sections.first_mut() {
                text.functions.append(&mut ctx.native_text);
            }
            match arch {
                Arch::Riscv64 => TargetSpec::RISCV64_ELF,
                _ => TargetSpec::AARCH64_LINUX_ELF,
            }
        }
        _ => TargetSpec::X86_64_LINUX_ELF,
    };
    let has_table = opt_plan.entry_routine.is_some() && opt_plan.needs_runtime_archive;
    Ok(Emitted {
        module,
        target,
        names,
        constants: ctx.constants,
        files,
        has_table,
        public_abi_symbols,
        boundary: ctx.c_boundary,
        exports,
        workspace,
        inlined,
    })
}

/// Emits a routine that the program reaches, with what calls of it need.
fn emit_reachable(
    ctx: &mut ModuleContext<'_>,
    rid: LoweredRoutineId,
    export_fn: bool,
) -> BackendResult<()> {
    let routine = ctx.routine(rid)?;
    if export_fn && classify_native_asm(routine, ctx.plan.arch).is_none() {
        let shape = routine_c_shape(&ctx.layout.routine_abi(routine)?);
        let symbol = ctx.routine_symbol(rid)?;
        ctx.c_boundary.add_entry(symbol, shape, true);
    }
    if ctx.arch != Arch::X86_64 && emit_translated_asm(ctx, rid, export_fn)? {
        return Ok(());
    }
    match classify_native_asm(routine, ctx.plan.arch) {
        Some(NativeAsmPlan::External(spec)) => {
            let vec_bor_locs = collect_borrowed_vec_param_locs(ctx, routine)?;
            if !vec_bor_locs.is_empty() {
                let bridge = build_asm_vec_bridge(
                    &ModuleContext::asm_bridge_symbol(rid),
                    &spec.link_symbol,
                    &vec_bor_locs,
                );
                ctx.text.functions.push(bridge);
            }
        }
        Some(NativeAsmPlan::BaselineOnly(spec, arm)) => {
            let func =
                build_native_asm_function(ctx, routine, spec, arm, &spec.link_symbol, export_fn)?;
            ctx.text.functions.push(func);
            let vec_bor_locs = collect_borrowed_vec_param_locs(ctx, routine)?;
            if !vec_bor_locs.is_empty() {
                let bridge = build_asm_vec_bridge(
                    &ModuleContext::asm_bridge_symbol(rid),
                    &spec.link_symbol,
                    &vec_bor_locs,
                );
                ctx.text.functions.push(bridge);
            }
        }
        Some(NativeAsmPlan::Dispatched {
            spec,
            feature_arms,
            baseline_arm,
        }) => {
            let vec_bor_locs = collect_borrowed_vec_param_locs(ctx, routine)?;
            let mut tier_entries = Vec::with_capacity(feature_arms.len());
            for (idx, arm) in feature_arms.iter().enumerate() {
                let tier_sym = format!("{}__tier_{idx}", spec.link_symbol);
                let func = build_native_asm_function(ctx, routine, spec, arm, &tier_sym, false)?;
                ctx.text.functions.push(func);
                tier_entries.push((tier_sym, *arm));
            }
            if let Some(base_arm) = baseline_arm {
                let base_sym = format!("{}__base", spec.link_symbol);
                let func =
                    build_native_asm_function(ctx, routine, spec, base_arm, &base_sym, false)?;
                ctx.text.functions.push(func);
                let dispatcher = build_asm_feature_dispatcher(
                    &spec.link_symbol,
                    export_fn,
                    &tier_entries,
                    &base_sym,
                    &[],
                )?;
                ctx.text.functions.push(dispatcher);
                if !vec_bor_locs.is_empty() {
                    let bridge = build_asm_vec_bridge(
                        &ModuleContext::asm_bridge_symbol(rid),
                        &spec.link_symbol,
                        &vec_bor_locs,
                    );
                    ctx.text.functions.push(bridge);
                }
            } else {
                let fallback_sym = format!("{}__fallback", spec.link_symbol);
                let mut func = instr::emit_routine_with_name(ctx, rid, fallback_sym.clone())?;
                func.export = false;
                ctx.text.functions.push(func);
                let (dispatcher_sym, dispatcher_export) = if vec_bor_locs.is_empty() {
                    (spec.link_symbol.clone(), export_fn)
                } else {
                    (ModuleContext::asm_bridge_symbol(rid), false)
                };
                let dispatcher = build_asm_feature_dispatcher(
                    &dispatcher_sym,
                    dispatcher_export,
                    &tier_entries,
                    &fallback_sym,
                    &vec_bor_locs,
                )?;
                ctx.text.functions.push(dispatcher);
            }
        }
        None => {
            let mut func = instr::emit_routine(ctx, rid)?;
            func.export = export_fn;
            ctx.text.functions.push(func);
        }
    }
    Ok(())
}

pub fn emission_failure(step: &str, error: &dyn std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::EmissionFailure,
        format!("{step} failed: {error}"),
    )
}

/// The C signature of a routine by its FOL calling convention.
fn routine_c_shape(abi: &RoutineAbi) -> CShape {
    let params = abi
        .params
        .iter()
        .filter(|param| param.loc != ParamLoc::None)
        .map(|param| match param.layout.class {
            ValueClass::Float { bits } if !param.by_ptr => {
                CValue::scalar(u64::from(bits / 8), true)
            }
            _ => CValue::int(),
        })
        .collect();
    let result = match abi.return_loc {
        ReturnLoc::Void => None,
        ReturnLoc::GprRax => Some(CValue::int()),
        ReturnLoc::Xmm0 => Some(CValue::scalar(abi.return_layout.size, true)),
        ReturnLoc::Sret => Some(CValue::aggregate(24, 8, Vec::new())),
    };
    CShape { params, result }
}

/// Emits an assembly routine written for the target beside a translated bridge
/// that calls it. Returns whether the routine is one.
fn emit_translated_asm(
    ctx: &mut ModuleContext<'_>,
    rid: LoweredRoutineId,
    export: bool,
) -> BackendResult<bool> {
    let routine = ctx.routine(rid)?;
    let spec = match classify_native_asm(routine, ctx.plan.arch) {
        Some(NativeAsmPlan::External(spec)) => spec,
        Some(NativeAsmPlan::BaselineOnly(spec, arm)) => {
            let function =
                build_native_asm_function(ctx, routine, spec, arm, &spec.link_symbol, export)?;
            ctx.native_text.push(function);
            spec
        }
        _ => return Ok(false),
    };
    let bridge = ModuleContext::asm_bridge_symbol(rid);
    let mut b = FnBuilder::new(&bridge);
    let locs = collect_borrowed_vec_param_locs(ctx, routine)?;
    emit_unwrap_borrowed_vec_params(&mut b, &locs);
    let shape = routine_c_shape(&ctx.layout.routine_abi(routine)?);
    ctx.mark_c_call(&mut b, shape);
    b.jmp_sym(&spec.link_symbol);
    let function = make_asma_function(bridge, false, b.items);
    ctx.text.functions.push(function);
    Ok(true)
}

#[derive(Clone)]
pub struct ModuleContext<'a> {
    /// The processor the module is meant for.
    pub arch: Arch,
    /// The number of the share that is emitted, or zero.
    share: usize,
    pub c_boundary: CBoundary,
    /// Functions already in the code of `arch`, kept apart from `text` when that
    /// is translated.
    pub native_text: Vec<Function>,
    pub workspace: &'a LoweredWorkspace,
    pub plan: &'a DirectEligibilityPlan,
    pub opt_hints: Arc<super::opt::DirectOptHints>,
    pub overflow_checks: bool,
    /// Whether routines are optimized after they were emitted.
    pub optimizes: bool,
    /// The routines that wait for the optimizer.
    pub unfinished: Vec<finish::Unfinished>,
    /// The assembly routines that are written into their callers, by symbol.
    pub inlines: Arc<HashMap<String, machine::InlineBody>>,
    /// The source files that calls come from.
    pub files: places::Files,
    pub abi_trap_containment: bool,
    /// Whether routines link cleanup records to the attempt they run in.
    pub contained_cleanup: bool,
    pub layout: LayoutCache<'a>,
    pub routines: Arc<HashMap<LoweredRoutineId, &'a LoweredRoutine>>,
    pub routine_packages: Arc<HashMap<LoweredRoutineId, &'a PackageIdentity>>,
    pub globals: Arc<HashMap<LoweredGlobalId, &'a LoweredGlobal>>,
    pub globals_by_symbol: Arc<HashMap<(PackageIdentity, SymbolId), LoweredGlobalId>>,
    pub text: Section,
    pub constants: Constants,
    pub bss: Section,
    pub routine_thunks: BTreeSet<LoweredRoutineId>,
    pub closure_thunks: BTreeSet<(LoweredRoutineId, usize)>,
    pub spawn_thunks: BTreeSet<LoweredRoutineId>,
    pub async_thunks: BTreeSet<LoweredRoutineId>,
    /// Routines whose task arguments need a function that drops them.
    pub env_drops: BTreeSet<LoweredRoutineId>,
    /// How many places of the values of a type own memory.
    pub owned_parts: HashMap<LoweredTypeId, usize>,
    /// Whether a value of a type owns memory, and whether a copy of it does.
    needs_drop: Arc<known::Known>,
    needs_clone: Arc<known::Known>,
    /// Whether the values of a type may hold more of that type.
    pub recursive_types: HashMap<LoweredTypeId, bool>,
    /// Whether the routine being emitted counts the levels of a recursive type.
    pub counts_levels: bool,
    pub pending_drop_types: Vec<LoweredTypeId>,
    queued_drop_types: BTreeSet<LoweredTypeId>,
    pub pending_drop_recovers: Vec<(Option<LoweredTypeId>, LoweredTypeId)>,
    queued_drop_recovers: BTreeSet<(Option<LoweredTypeId>, LoweredTypeId)>,
    pub pending_inc_types: Vec<LoweredTypeId>,
    queued_inc_types: BTreeSet<LoweredTypeId>,
    pub pending_clone_types: Vec<LoweredTypeId>,
    queued_clone_types: BTreeSet<LoweredTypeId>,
    pub pending_cmp_types: Vec<LoweredTypeId>,
    queued_cmp_types: BTreeSet<LoweredTypeId>,
    pub pending_ord_types: Vec<LoweredTypeId>,
    queued_ord_types: BTreeSet<LoweredTypeId>,
    pub pending_fmt_types: Vec<LoweredTypeId>,
    queued_fmt_types: BTreeSet<LoweredTypeId>,
    pub pending_default_types: Vec<LoweredTypeId>,
    queued_default_types: BTreeSet<LoweredTypeId>,
    pub pending_logic_row_cmps: Vec<Vec<fol_logic::ColumnType>>,
    queued_logic_row_cmps: BTreeSet<Vec<fol_logic::ColumnType>>,
    pub pending_logic_call_thunks: Vec<LoweredRoutineId>,
    queued_logic_call_thunks: BTreeSet<LoweredRoutineId>,
    imports: Arc<HashMap<String, Arc<LinkedImport>>>,
    smoke_symbol: Option<String>,
    /// Whether C code follows the convention of Windows.
    pub is_windows: bool,
    /// The functions that lead from FOL code to such C code.
    win64_adapters: String,
    import_resolvers: BTreeSet<String>,
    next_import_symbol: usize,
}

/// A closure environment starts with the function that drops its captures.
pub const CLOSURE_ENV_HEADER_BYTES: u64 = 8;

pub type EnvStructLayout = (u64, u64, Vec<(u64, TypeLayout)>);

impl<'a> ModuleContext<'a> {
    pub fn new(
        workspace: &'a LoweredWorkspace,
        plan: &'a DirectEligibilityPlan,
        overflow_checks: bool,
    ) -> Self {
        let mut routines = HashMap::default();
        let mut routine_packages = HashMap::default();
        let mut globals = HashMap::default();
        let mut globals_by_symbol = HashMap::default();
        for package in workspace.packages() {
            for (&rid, routine) in &package.routine_decls {
                routines.insert(rid, routine);
                routine_packages.insert(rid, &package.identity);
            }
            for (&gid, global) in &package.global_decls {
                globals.insert(gid, global);
                globals_by_symbol.insert((package.identity.clone(), global.symbol_id), gid);
            }
        }
        let types = workspace.type_table().len();
        Self {
            arch: Arch::X86_64,
            share: 0,
            c_boundary: CBoundary::default(),
            native_text: Vec::new(),
            workspace,
            plan,
            opt_hints: Arc::default(),
            overflow_checks,
            abi_trap_containment: false,
            contained_cleanup: false,
            optimizes: false,
            unfinished: Vec::new(),
            inlines: Arc::default(),
            files: places::Files::default(),
            layout: LayoutCache::new(workspace),
            routines: Arc::new(routines),
            routine_packages: Arc::new(routine_packages),
            globals: Arc::new(globals),
            globals_by_symbol: Arc::new(globals_by_symbol),
            text: Section::text(Arch::X86_64),
            constants: Constants::default(),
            bss: Section::bss(),
            routine_thunks: BTreeSet::new(),
            closure_thunks: BTreeSet::new(),
            spawn_thunks: BTreeSet::new(),
            async_thunks: BTreeSet::new(),
            env_drops: BTreeSet::new(),
            owned_parts: HashMap::default(),
            needs_drop: Arc::new(known::Known::for_types(types)),
            needs_clone: Arc::new(known::Known::for_types(types)),
            recursive_types: HashMap::default(),
            counts_levels: false,
            pending_drop_types: Vec::new(),
            queued_drop_types: BTreeSet::new(),
            pending_drop_recovers: Vec::new(),
            queued_drop_recovers: BTreeSet::new(),
            pending_inc_types: Vec::new(),
            queued_inc_types: BTreeSet::new(),
            pending_clone_types: Vec::new(),
            queued_clone_types: BTreeSet::new(),
            pending_cmp_types: Vec::new(),
            queued_cmp_types: BTreeSet::new(),
            pending_ord_types: Vec::new(),
            queued_ord_types: BTreeSet::new(),
            pending_fmt_types: Vec::new(),
            queued_fmt_types: BTreeSet::new(),
            pending_default_types: Vec::new(),
            queued_default_types: BTreeSet::new(),
            pending_logic_row_cmps: Vec::new(),
            queued_logic_row_cmps: BTreeSet::new(),
            pending_logic_call_thunks: Vec::new(),
            queued_logic_call_thunks: BTreeSet::new(),
            imports: Arc::default(),
            smoke_symbol: None,
            is_windows: false,
            win64_adapters: String::new(),
            import_resolvers: BTreeSet::new(),
            next_import_symbol: 0,
        }
    }

    /// Makes the measured C imports available to foreign calls.
    pub fn link_imports(&mut self, linked: &LinkedImportSet) {
        let imports = linked
            .imports
            .iter()
            .map(|import| (import.interface.alias.clone(), Arc::new(import.clone())))
            .collect();
        self.imports = Arc::new(imports);
        self.smoke_symbol = linked.smoke_symbol.clone();
    }

    /// Describes the C call that comes next to the translator.
    pub fn mark_c_call(&mut self, b: &mut FnBuilder, shape: CShape) {
        if self.arch != Arch::X86_64 {
            b.label(self.c_boundary.mark_call(shape));
        }
    }

    /// Calls the C function whose address is in rax.
    pub fn call_c(&mut self, b: &mut FnBuilder, shape: CShape) {
        if self.is_windows {
            let name = self.fresh_import_symbol("adapter");
            let adapter = win64::call_adapter(&name, &shape);
            self.win64_adapters.push_str(&adapter);
            b.call_sym(name);
        } else {
            self.mark_c_call(b, shape);
            b.call_reg(emit::RAX);
        }
    }

    fn fresh_import_symbol(&mut self, kind: &str) -> String {
        let id = self.next_import_symbol;
        self.next_import_symbol += 1;
        format!("__fol_import_{kind}_{}_{id}", self.share)
    }

    /// Whether the code is for a processor without a system or room to spare.
    pub fn is_small(&self) -> bool {
        self.plan.arch == TargetArch::ThumbV7em
    }

    pub fn trap_symbol(&self, runtime_sym: &'static str) -> &'static str {
        if self.is_small() {
            BOARD_FAULT
        } else if self.abi_trap_containment {
            abi_export::ABI_TRAP_OR_ABORT_SYM
        } else if self.plan.is_pure {
            BOARD_FAULT
        } else {
            runtime_sym
        }
    }

    pub fn routine(&self, id: LoweredRoutineId) -> BackendResult<&'a LoweredRoutine> {
        self.routines.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine {:?} is missing from workspace", id),
            )
        })
    }

    pub fn routine_package(&self, id: LoweredRoutineId) -> Option<&'a PackageIdentity> {
        self.routine_packages.get(&id).copied()
    }

    pub fn global(&self, id: LoweredGlobalId) -> BackendResult<&'a LoweredGlobal> {
        self.globals.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("global {:?} is missing from workspace", id),
            )
        })
    }

    pub fn routine_symbol(&self, id: LoweredRoutineId) -> BackendResult<String> {
        let routine = self.routine(id)?;
        if let Some(plan) = classify_native_asm(routine, self.plan.arch) {
            if self.arch != Arch::X86_64 || asm_routine_has_borrowed_vec_param(self, routine)? {
                return Ok(Self::asm_bridge_symbol(id));
            }
            let spec = match plan {
                NativeAsmPlan::External(spec)
                | NativeAsmPlan::BaselineOnly(spec, _)
                | NativeAsmPlan::Dispatched { spec, .. } => spec,
            };
            return Ok(spec.link_symbol.clone());
        }
        Ok(format!("__fol_fn_{}", id.0))
    }

    pub fn asm_bridge_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_asm_bridge_{}", id.0)
    }

    pub fn global_symbol(id: LoweredGlobalId) -> String {
        format!("__fol_glob_{}", id.0)
    }

    pub fn routine_thunk_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_thunk_{}", id.0)
    }

    pub fn closure_drop_symbol(id: LoweredRoutineId, env_len: usize) -> String {
        format!("__fol_closure_drop_{}_{env_len}", id.0)
    }

    pub fn closure_thunk_symbol(id: LoweredRoutineId, env_len: usize) -> String {
        format!("__fol_cthunk_{}_{}", id.0, env_len)
    }

    pub fn spawn_thunk_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_spawn_thunk_{}", id.0)
    }

    pub fn async_thunk_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_async_thunk_{}", id.0)
    }

    pub fn env_drop_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_env_drop_{}", id.0)
    }

    pub fn drop_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_drop_ty_{}", id.0)
    }

    pub fn drop_recover_symbol(ok_ty: Option<LoweredTypeId>, err_ty: LoweredTypeId) -> String {
        match ok_ty {
            Some(ok) => format!("__fol_drop_rec_{}_{}", ok.0, err_ty.0),
            None => format!("__fol_drop_rec_void_{}", err_ty.0),
        }
    }

    pub fn inc_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_inc_ty_{}", id.0)
    }

    pub fn clone_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_clone_ty_{}", id.0)
    }

    /// The routine for one level of a recursive type.
    pub fn drop_level_symbol(id: LoweredTypeId) -> String {
        format!("__fol_drop_level_{}", id.0)
    }

    /// The routine for one level of a recursive type.
    pub fn clone_level_symbol(id: LoweredTypeId) -> String {
        format!("__fol_clone_level_{}", id.0)
    }

    pub fn cmp_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_cmp_ty_{}", id.0)
    }

    pub fn ord_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_ord_ty_{}", id.0)
    }

    pub fn fmt_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_fmt_ty_{}", id.0)
    }

    pub fn default_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_default_ty_{}", id.0)
    }

    pub fn queue_drop_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_drop_types.insert(key) {
            self.pending_drop_types.push(key);
        }
        Ok(Self::drop_type_symbol(key))
    }

    pub fn queue_drop_recover(
        &mut self,
        ok_ty: Option<LoweredTypeId>,
        err_ty: LoweredTypeId,
    ) -> BackendResult<String> {
        let ok_key = ok_ty
            .map(|t| self.layout.resolve_preserve_decl(t))
            .transpose()?;
        let err_key = self.layout.resolve_preserve_decl(err_ty)?;
        let key = (ok_key, err_key);
        if self.queued_drop_recovers.insert(key) {
            self.pending_drop_recovers.push(key);
        }
        Ok(Self::drop_recover_symbol(ok_key, err_key))
    }

    pub fn queue_inc_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_inc_types.insert(key) {
            self.pending_inc_types.push(key);
        }
        Ok(Self::inc_type_symbol(key))
    }

    pub fn queue_clone_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_clone_types.insert(key) {
            self.pending_clone_types.push(key);
        }
        Ok(Self::clone_type_symbol(key))
    }

    pub fn queue_cmp_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_cmp_types.insert(key) {
            self.pending_cmp_types.push(key);
        }
        Ok(Self::cmp_type_symbol(key))
    }

    pub fn queue_ord_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let layout = self.layout.layout_of(type_id)?;
        if (layout.class, layout.size)
            == (
                ValueClass::Int {
                    bits: 64,
                    signed: true,
                },
                8,
            )
        {
            return Ok("fol_rt_ord_i64".to_string());
        }
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_ord_types.insert(key) {
            self.pending_ord_types.push(key);
        }
        Ok(Self::ord_type_symbol(key))
    }

    pub fn queue_fmt_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_fmt_types.insert(key) {
            self.pending_fmt_types.push(key);
        }
        Ok(Self::fmt_type_symbol(key))
    }

    pub fn queue_default_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_default_types.insert(key) {
            self.layout.check_default_ends(key)?;
            self.pending_default_types.push(key);
        }
        Ok(Self::default_type_symbol(key))
    }

    pub fn queue_logic_row_cmp(&mut self, columns: &[fol_logic::ColumnType]) -> String {
        let key = columns.to_vec();
        if self.queued_logic_row_cmps.insert(key.clone()) {
            self.pending_logic_row_cmps.push(key);
        }
        logic::logic_row_cmp_symbol(columns)
    }

    pub fn queue_logic_call_thunk(&mut self, routine_id: LoweredRoutineId) -> String {
        if self.queued_logic_call_thunks.insert(routine_id) {
            self.pending_logic_call_thunks.push(routine_id);
        }
        logic::logic_call_thunk_symbol(routine_id)
    }

    /// A source place as an instruction carries it.
    pub fn place(&mut self, place: Option<&SourcePlace>) -> Option<asma::diag::Span> {
        place.map(|place| self.files.span(place))
    }

    /// The name of a text that ends with a zero byte.
    pub fn intern_str(&mut self, bytes: &[u8]) -> String {
        self.constants.name(Constant::Text(bytes.to_vec()))
    }

    pub fn intern_u64(&mut self, value: u64) -> String {
        self.constants.name(Constant::Number(value))
    }

    /// The globals of a library, which nothing sets up, with their values. They hold
    /// scalar literals only.
    fn fixed_globals(&mut self) -> BackendResult<Vec<DataItem>> {
        let mut items = Vec::new();
        let plan = self.plan;
        for &id in &plan.reachable_globals {
            let global = self.global(id)?;
            let layout = self.layout.layout_of(global.type_id)?;
            items.push(DataItem::Align(layout.align.max(1)));
            items.push(DataItem::Label {
                name: Self::global_symbol(id),
                export: false,
            });
            let size = layout.size as usize;
            let value = match &global.initializer {
                None => 0,
                Some(LoweredGlobalInit::Operand(operand)) => match operand {
                    LoweredOperand::Float(bits) if size == 4 => {
                        u128::from((f64::from_bits(*bits) as f32).to_bits())
                    }
                    LoweredOperand::Float(bits) => u128::from(*bits),
                    LoweredOperand::Int(value) => *value as u128,
                    LoweredOperand::UInt(value) => *value,
                    LoweredOperand::Bool(value) => u128::from(*value),
                    LoweredOperand::Char(value) => u128::from(u32::from(*value)),
                    _ => return Err(self.no_literal(&global.name)),
                },
                Some(_) => return Err(self.no_literal(&global.name)),
            };
            items.push(DataItem::Bytes(value.to_le_bytes()[..size].to_vec()));
        }
        Ok(items)
    }

    fn no_literal(&self, name: &str) -> BackendError {
        BackendError::new(
            BackendErrorKind::Unsupported,
            format!("global '{name}' is not a scalar literal"),
        )
    }

    fn emit_global_bss_slots(&mut self) -> BackendResult<()> {
        let gids: Vec<LoweredGlobalId> = self.plan.reachable_globals.iter().copied().collect();
        for gid in gids {
            let global = self.global(gid)?;
            let layout = self.layout.layout_of(global.type_id)?;
            let align = layout.align.max(1);
            let size = layout.size.max(1) as usize;
            self.bss.data.push(DataItem::Align(align));
            self.bss.data.push(DataItem::Label {
                name: Self::global_symbol(gid),
                export: false,
            });
            self.bss.data.push(DataItem::Zero(size));
        }
        Ok(())
    }

    /// Computes the uniform indirect-call thunk ABI: `(sret?, env_ptr, visible_params...)`.
    pub fn thunk_abi_for_signature(
        &mut self,
        sig: &LoweredRoutineType,
    ) -> BackendResult<RoutineAbi> {
        let base = self.layout.signature_abi(None, sig)?;
        let mut next_gpr: u8 = if base.has_sret { 2 } else { 1 };
        let mut next_xmm: u8 = 0;
        let mut next_stack_offset: i64 = 16;

        let mut params = Vec::with_capacity(sig.params.len() + 1);
        let env_loc = if base.has_sret {
            ParamLoc::RegGpr(1)
        } else {
            ParamLoc::RegGpr(0)
        };
        params.push(ParamAbi {
            type_id: LoweredTypeId(0),
            layout: TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Ptr,
            },
            loc: env_loc,
            by_ptr: false,
            is_mutex: false,
        });

        for &param_ty in &sig.params {
            let layout = self.layout.layout_of(param_ty)?;
            let (loc, by_ptr) = if layout.is_zero_sized() {
                (ParamLoc::None, false)
            } else {
                match layout.class {
                    ValueClass::Float { .. } => {
                        let loc = if next_xmm < 8 {
                            let r = ParamLoc::RegXmm(next_xmm);
                            next_xmm += 1;
                            r
                        } else {
                            let s = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            s
                        };
                        (loc, false)
                    }
                    ValueClass::Aggregate => {
                        let loc = if next_gpr < 6 {
                            let r = ParamLoc::RegGpr(next_gpr);
                            next_gpr += 1;
                            r
                        } else {
                            let s = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            s
                        };
                        (loc, true)
                    }
                    _ => {
                        let loc = if next_gpr < 6 {
                            let r = ParamLoc::RegGpr(next_gpr);
                            next_gpr += 1;
                            r
                        } else {
                            let s = ParamLoc::StackArg(next_stack_offset);
                            next_stack_offset += 8;
                            s
                        };
                        (loc, false)
                    }
                }
            };
            params.push(ParamAbi {
                type_id: param_ty,
                layout,
                loc,
                by_ptr,
                is_mutex: false,
            });
        }

        Ok(RoutineAbi {
            has_sret: base.has_sret,
            return_loc: base.return_loc,
            return_layout: base.return_layout,
            recover_layout: base.recover_layout,
            params,
            stack_arg_bytes: (next_stack_offset - 16) as u64,
        })
    }

    pub fn env_struct_layout(
        &mut self,
        env_types: &[LoweredTypeId],
    ) -> BackendResult<EnvStructLayout> {
        let mut layouts = Vec::with_capacity(env_types.len());
        for &ty in env_types {
            layouts.push(self.layout.layout_of(ty)?);
        }
        Self::pack_struct_layouts(CLOSURE_ENV_HEADER_BYTES, &layouts)
    }

    pub fn spawn_env_layout(&self, params: &[ParamAbi]) -> BackendResult<EnvStructLayout> {
        let layouts: Vec<TypeLayout> = params.iter().map(|p| p.layout).collect();
        Self::pack_struct_layouts(0, &layouts)
    }

    fn pack_struct_layouts(
        header_bytes: u64,
        layouts: &[TypeLayout],
    ) -> BackendResult<EnvStructLayout> {
        let mut offset = header_bytes;
        let mut max_align = header_bytes.max(1);
        let mut fields = Vec::with_capacity(layouts.len());
        for &layout in layouts {
            let align = layout.align.max(1);
            offset = checked_align_up(offset, align).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "environment layout overflow",
                )
            })?;
            max_align = max_align.max(align);
            fields.push((offset, layout));
            offset = offset.checked_add(layout.size).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "environment layout overflow",
                )
            })?;
        }
        let size = checked_align_up(offset, max_align).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "environment layout overflow",
            )
        })?;
        Ok((size, max_align, fields))
    }

    pub fn peel_owned_and_borrowed(
        &self,
        mut type_id: LoweredTypeId,
    ) -> BackendResult<LoweredTypeId> {
        loop {
            type_id = self.layout.resolve_type_id(type_id)?;
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Owned { inner }) | Some(LoweredType::Borrowed { inner, .. }) => {
                    type_id = *inner;
                }
                _ => return Ok(type_id),
            }
        }
    }

    pub fn peel_owned_and_borrowed_preserve_named(
        &self,
        mut type_id: LoweredTypeId,
    ) -> LoweredTypeId {
        loop {
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Owned { inner }) | Some(LoweredType::Borrowed { inner, .. }) => {
                    type_id = *inner;
                }
                _ => return type_id,
            }
        }
    }

    pub fn is_borrowed_type(&self, type_id: LoweredTypeId) -> BackendResult<bool> {
        let resolved = self.layout.resolve_type_id(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(resolved),
            Some(LoweredType::Borrowed { .. })
        ))
    }

    pub fn is_mut_borrowed_type(&self, type_id: LoweredTypeId) -> BackendResult<bool> {
        let resolved = self.layout.resolve_type_id(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(resolved),
            Some(LoweredType::Borrowed { mutable: true, .. })
        ))
    }

    /// How many loans wrap the value of `type_id`.
    pub fn borrow_depth(&self, type_id: LoweredTypeId) -> BackendResult<usize> {
        let mut depth = 0;
        let mut current = self.layout.resolve_type_id(type_id)?;
        while let Some(LoweredType::Borrowed { inner, .. }) =
            self.workspace.type_table().get(current)
        {
            depth += 1;
            current = self.layout.resolve_type_id(*inner)?;
        }
        Ok(depth)
    }

    pub fn is_owned_type(&self, type_id: LoweredTypeId) -> BackendResult<bool> {
        let resolved = self.layout.resolve_type_id(type_id)?;
        Ok(matches!(
            self.workspace.type_table().get(resolved),
            Some(LoweredType::Owned { .. })
        ))
    }

    pub fn int128_signedness(&self, type_id: LoweredTypeId) -> BackendResult<Option<bool>> {
        let peeled = self.peel_owned_and_borrowed(type_id)?;
        Ok(match self.workspace.type_table().get(peeled) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I128))) => Some(true),
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::U128))) => Some(false),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct X86FeatureMask {
    pub leaf1_ecx: u32,
    pub leaf7_ebx: u32,
    pub leaf7_ecx: u32,
    pub ext1_ecx: u32,
    pub xcr0_mask: u32,
}

impl X86FeatureMask {
    pub const fn or(self, other: Self) -> Self {
        Self {
            leaf1_ecx: self.leaf1_ecx | other.leaf1_ecx,
            leaf7_ebx: self.leaf7_ebx | other.leaf7_ebx,
            leaf7_ecx: self.leaf7_ecx | other.leaf7_ecx,
            ext1_ecx: self.ext1_ecx | other.ext1_ecx,
            xcr0_mask: self.xcr0_mask | other.xcr0_mask,
        }
    }
}

const LEAF1_ECX_OSXSAVE: u32 = 1 << 27;
const LEAF1_ECX_AVX: u32 = 1 << 28;
const XCR0_YMM: u32 = 0x06;
const XCR0_ZMM: u32 = 0xE6;

pub(crate) fn x86_64_feature_mask(feat: &str) -> Option<X86FeatureMask> {
    let empty = X86FeatureMask::default();
    Some(match feat {
        "sse3" => X86FeatureMask {
            leaf1_ecx: 1 << 0,
            ..empty
        },
        "pclmulqdq" => X86FeatureMask {
            leaf1_ecx: 1 << 1,
            ..empty
        },
        "ssse3" => X86FeatureMask {
            leaf1_ecx: 1 << 9,
            ..empty
        },
        "fma" => X86FeatureMask {
            leaf1_ecx: (1 << 12) | LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "sse4.1" => X86FeatureMask {
            leaf1_ecx: 1 << 19,
            ..empty
        },
        "sse4.2" => X86FeatureMask {
            leaf1_ecx: 1 << 20,
            ..empty
        },
        "popcnt" => X86FeatureMask {
            leaf1_ecx: 1 << 23,
            ..empty
        },
        "aes" => X86FeatureMask {
            leaf1_ecx: 1 << 25,
            ..empty
        },
        "avx" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "f16c" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX | (1 << 29),
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "bmi1" => X86FeatureMask {
            leaf7_ebx: 1 << 3,
            ..empty
        },
        "avx2" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: 1 << 5,
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "bmi2" => X86FeatureMask {
            leaf7_ebx: 1 << 8,
            ..empty
        },
        "avx512f" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: 1 << 16,
            xcr0_mask: XCR0_ZMM,
            ..empty
        },
        "avx512dq" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: (1 << 16) | (1 << 17),
            xcr0_mask: XCR0_ZMM,
            ..empty
        },
        "adx" => X86FeatureMask {
            leaf7_ebx: 1 << 19,
            ..empty
        },
        "avx512cd" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: (1 << 16) | (1 << 28),
            xcr0_mask: XCR0_ZMM,
            ..empty
        },
        "sha" => X86FeatureMask {
            leaf7_ebx: 1 << 29,
            ..empty
        },
        "avx512bw" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: (1 << 16) | (1 << 30),
            xcr0_mask: XCR0_ZMM,
            ..empty
        },
        "avx512vl" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ebx: (1 << 16) | (1 << 31),
            xcr0_mask: XCR0_ZMM,
            ..empty
        },
        "vaes" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ecx: 1 << 9,
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "vpclmulqdq" => X86FeatureMask {
            leaf1_ecx: LEAF1_ECX_OSXSAVE | LEAF1_ECX_AVX,
            leaf7_ecx: 1 << 10,
            xcr0_mask: XCR0_YMM,
            ..empty
        },
        "lzcnt" => X86FeatureMask {
            ext1_ecx: 1 << 5,
            ..empty
        },
        "abm" => X86FeatureMask {
            leaf1_ecx: 1 << 23,
            ext1_ecx: 1 << 5,
            ..empty
        },
        _ => return None,
    })
}

pub enum NativeAsmPlan<'a> {
    External(&'a LoweredAsmSpec),
    BaselineOnly(&'a LoweredAsmSpec, &'a LoweredAsmArm),
    Dispatched {
        spec: &'a LoweredAsmSpec,
        feature_arms: Vec<&'a LoweredAsmArm>,
        baseline_arm: Option<&'a LoweredAsmArm>,
    },
}

fn x86_arm_priority_score(arm: &LoweredAsmArm) -> u32 {
    arm.features.iter().map(|f| feature_tier_weight(f)).sum()
}

/// Ranks an instruction set feature: wider vectors count more.
fn feature_tier_weight(feature: &str) -> u32 {
    match feature {
        f if f.starts_with("avx512") => 500,
        "vaes" | "vpclmulqdq" => 350,
        "avx2" => 300,
        "fma" => 250,
        "avx" => 200,
        "bmi2" | "bmi1" | "aes" | "pclmulqdq" | "sha" | "adx" | "f16c" => 120,
        "sse4.2" | "sse4.1" | "popcnt" | "lzcnt" => 50,
        "ssse3" | "sse3" => 20,
        _ => 10,
    }
}

pub fn classify_native_asm(
    routine: &LoweredRoutine,
    arch: TargetArch,
) -> Option<NativeAsmPlan<'_>> {
    let wanted = match arch {
        TargetArch::X86_64 => Arch::X86_64,
        TargetArch::Aarch64 => Arch::Aarch64,
        TargetArch::Riscv64Gc => Arch::Riscv64,
        _ => return None,
    };
    let spec = routine.asm_spec.as_ref()?;
    if spec.external_file.is_some() {
        return Some(NativeAsmPlan::External(spec));
    }
    let mut feature_arms = Vec::new();
    let mut baseline_arm = None;
    for arm in &spec.arms {
        if Arch::parse(&arm.arch) != Some(wanted) {
            continue;
        }
        if arm.features.is_empty() {
            baseline_arm = Some(arm);
        } else if wanted == Arch::X86_64 {
            feature_arms.push(arm);
        }
    }
    if !feature_arms.is_empty() {
        feature_arms.sort_by(|a, b| {
            x86_arm_priority_score(b)
                .cmp(&x86_arm_priority_score(a))
                .then_with(|| b.features.len().cmp(&a.features.len()))
                .then_with(|| a.features.cmp(&b.features))
        });
        return Some(NativeAsmPlan::Dispatched {
            spec,
            feature_arms,
            baseline_arm,
        });
    }
    baseline_arm.map(|arm| NativeAsmPlan::BaselineOnly(spec, arm))
}

fn arm_feature_mask(arm: &LoweredAsmArm) -> BackendResult<X86FeatureMask> {
    let mut mask = X86FeatureMask::default();
    for feat in &arm.features {
        let m = x86_64_feature_mask(feat).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported x86_64 CPU feature '{feat}' in direct asm dispatch"),
            )
        })?;
        mask = mask.or(m);
    }
    Ok(mask)
}

fn is_borrowed_vec_type(ctx: &ModuleContext<'_>, type_id: LoweredTypeId) -> BackendResult<bool> {
    let resolved = ctx.layout.resolve_type_id(type_id)?;
    let Some(LoweredType::Borrowed { inner, .. }) = ctx.workspace.type_table().get(resolved) else {
        return Ok(false);
    };
    let resolved_inner = ctx.layout.resolve_type_id(*inner)?;
    Ok(matches!(
        ctx.workspace.type_table().get(resolved_inner),
        Some(LoweredType::Vector { .. })
    ))
}

fn asm_routine_has_borrowed_vec_param(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
) -> BackendResult<bool> {
    if let Some(receiver_ty) = routine.receiver_type {
        if is_borrowed_vec_type(ctx, receiver_ty)? {
            return Ok(true);
        }
    }
    let Some(sig_id) = routine.signature else {
        return Ok(false);
    };
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let Some(LoweredType::Routine(sig)) = ctx.workspace.type_table().get(resolved_sig) else {
        return Ok(false);
    };
    for &param_ty in &sig.params {
        if is_borrowed_vec_type(ctx, param_ty)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn collect_borrowed_vec_param_locs(
    ctx: &mut ModuleContext<'_>,
    routine: &LoweredRoutine,
) -> BackendResult<Vec<ParamLoc>> {
    if !asm_routine_has_borrowed_vec_param(ctx, routine)? {
        return Ok(Vec::new());
    }
    let abi = ctx.layout.routine_abi(routine)?;
    if abi.has_sret {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("asm routine '{}' cannot use hidden sret", routine.name),
        ));
    }
    let mut locs = Vec::new();
    for param in &abi.params {
        if is_borrowed_vec_type(ctx, param.type_id)? {
            locs.push(param.loc);
        }
    }
    Ok(locs)
}

fn emit_unwrap_borrowed_vec_params(b: &mut FnBuilder, locs: &[ParamLoc]) {
    for &loc in locs {
        match loc {
            ParamLoc::RegGpr(gpr_idx) => {
                let reg = SYSV_GPR_ARGS[gpr_idx as usize];
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(reg)),
                    Operand::Mem(mem_base(reg, 0, Some(64))),
                );
            }
            ParamLoc::StackArg(callee_rbp_off) => {
                let rsp_off = callee_rbp_off - 8;
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Reg(reg64(R10)),
                    Operand::Mem(mem_base(R10, 0, Some(64))),
                );
                b.emit2(
                    "mov",
                    Operand::Mem(mem_rsp(rsp_off, Some(64))),
                    Operand::Reg(reg64(R10)),
                );
            }
            ParamLoc::RegXmm(_) | ParamLoc::None => {}
        }
    }
}

fn build_asm_vec_bridge(bridge_sym: &str, target_sym: &str, locs: &[ParamLoc]) -> Function {
    let mut b = FnBuilder::new(bridge_sym);
    emit_unwrap_borrowed_vec_params(&mut b, locs);
    b.jmp_sym(target_sym);
    make_asma_function(bridge_sym.to_string(), false, b.items)
}

fn build_asm_feature_dispatcher(
    link_symbol: &str,
    export: bool,
    tiers: &[(String, &LoweredAsmArm)],
    fallback_sym: &str,
    unwrap_on_tier_locs: &[ParamLoc],
) -> BackendResult<Function> {
    let mut tier_masks = Vec::with_capacity(tiers.len());
    let mut combined = X86FeatureMask::default();
    for (sym, arm) in tiers {
        let mask = arm_feature_mask(arm)?;
        combined = combined.or(mask);
        tier_masks.push((sym.as_str(), mask));
    }

    let mut b = FnBuilder::new(link_symbol);
    let dispatch_lbl = b.fresh_label("dispatch");

    // Preserve callee-saved RBX and SysV64 argument/clobbered regs RCX, RDX, RAX.
    b.emit1("push", Operand::Reg(reg64(RBX)));
    b.emit1("push", Operand::Reg(reg64(RCX)));
    b.emit1("push", Operand::Reg(reg64(RDX)));
    b.emit1("push", Operand::Reg(reg64(RAX)));
    b.emit_sub_rsp(32);

    b.emit2("xor", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(0, Some(64))),
        Operand::Reg(reg64(RAX)),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(8, Some(64))),
        Operand::Reg(reg64(RAX)),
    );
    b.emit2(
        "mov",
        Operand::Mem(mem_rsp(16, Some(32))),
        Operand::Reg(reg32(RAX)),
    );

    let needs_leaf7 = combined.leaf7_ebx != 0 || combined.leaf7_ecx != 0;
    let needs_leaf1 = combined.leaf1_ecx != 0 || combined.xcr0_mask != 0;

    if needs_leaf7 {
        b.emit2("xor", Operand::Reg(reg32(RAX)), Operand::Reg(reg32(RAX)));
        b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
        b.emit0("cpuid");
        b.emit2("mov", Operand::Reg(reg32(R10)), Operand::Reg(reg32(RAX)));
    }

    if needs_leaf1 {
        b.emit2("mov", Operand::Reg(reg32(RAX)), Operand::Imm(1));
        b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
        b.emit0("cpuid");
        b.emit2(
            "mov",
            Operand::Mem(mem_rsp(0, Some(32))),
            Operand::Reg(reg32(RCX)),
        );
        if combined.xcr0_mask != 0 {
            let skip_xgetbv = b.fresh_label("no_xgetbv");
            b.emit2(
                "test",
                Operand::Reg(reg32(RCX)),
                Operand::Imm(LEAF1_ECX_OSXSAVE as i32 as i64),
            );
            b.jcc_label("jz", skip_xgetbv.clone());
            b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
            b.emit0("xgetbv");
            b.emit2(
                "mov",
                Operand::Mem(mem_rsp(4, Some(32))),
                Operand::Reg(reg32(RAX)),
            );
            b.label(skip_xgetbv);
        }
    }

    if needs_leaf7 {
        let skip_leaf7 = b.fresh_label("no_leaf7");
        b.emit2("cmp", Operand::Reg(reg32(R10)), Operand::Imm(7));
        b.jcc_label("jb", skip_leaf7.clone());
        b.emit2("mov", Operand::Reg(reg32(RAX)), Operand::Imm(7));
        b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
        b.emit0("cpuid");
        b.emit2(
            "mov",
            Operand::Mem(mem_rsp(8, Some(32))),
            Operand::Reg(reg32(RBX)),
        );
        b.emit2(
            "mov",
            Operand::Mem(mem_rsp(12, Some(32))),
            Operand::Reg(reg32(RCX)),
        );
        b.label(skip_leaf7);
    }

    if combined.ext1_ecx != 0 {
        let skip_ext1 = b.fresh_label("no_ext1");
        b.emit2(
            "mov",
            Operand::Reg(reg32(RAX)),
            Operand::Imm(0x8000_0000u32 as i32 as i64),
        );
        b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
        b.emit0("cpuid");
        b.emit2(
            "cmp",
            Operand::Reg(reg32(RAX)),
            Operand::Imm(0x8000_0001u32 as i32 as i64),
        );
        b.jcc_label("jb", skip_ext1.clone());
        b.emit2(
            "mov",
            Operand::Reg(reg32(RAX)),
            Operand::Imm(0x8000_0001u32 as i32 as i64),
        );
        b.emit2("xor", Operand::Reg(reg32(RCX)), Operand::Reg(reg32(RCX)));
        b.emit0("cpuid");
        b.emit2(
            "mov",
            Operand::Mem(mem_rsp(16, Some(32))),
            Operand::Reg(reg32(RCX)),
        );
        b.label(skip_ext1);
    }

    for (tier_sym, mask) in &tier_masks {
        let next_lbl = b.fresh_label("tier_next");
        let checks = [
            (0i64, mask.leaf1_ecx),
            (4i64, mask.xcr0_mask),
            (8i64, mask.leaf7_ebx),
            (12i64, mask.leaf7_ecx),
            (16i64, mask.ext1_ecx),
        ];
        for (slot_off, bits) in checks {
            if bits == 0 {
                continue;
            }
            let imm = bits as i32 as i64;
            b.emit2(
                "mov",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_rsp(slot_off, Some(32))),
            );
            b.emit2("and", Operand::Reg(reg32(RAX)), Operand::Imm(imm));
            b.emit2("cmp", Operand::Reg(reg32(RAX)), Operand::Imm(imm));
            b.jcc_label("jne", next_lbl.clone());
        }
        b.lea_sym(R11, *tier_sym);
        b.jmp_label(dispatch_lbl.clone());
        b.label(next_lbl);
    }

    if unwrap_on_tier_locs.is_empty() {
        b.lea_sym(R11, fallback_sym);
        b.label(dispatch_lbl);
        b.emit_add_rsp(32);
        b.emit1("pop", Operand::Reg(reg64(RAX)));
        b.emit1("pop", Operand::Reg(reg64(RDX)));
        b.emit1("pop", Operand::Reg(reg64(RCX)));
        b.emit1("pop", Operand::Reg(reg64(RBX)));
        b.emit1("jmp", Operand::Reg(reg64(R11)));
    } else {
        b.emit_add_rsp(32);
        b.emit1("pop", Operand::Reg(reg64(RAX)));
        b.emit1("pop", Operand::Reg(reg64(RDX)));
        b.emit1("pop", Operand::Reg(reg64(RCX)));
        b.emit1("pop", Operand::Reg(reg64(RBX)));
        b.jmp_sym(fallback_sym);

        b.label(dispatch_lbl);
        b.emit_add_rsp(32);
        b.emit1("pop", Operand::Reg(reg64(RAX)));
        b.emit1("pop", Operand::Reg(reg64(RDX)));
        b.emit1("pop", Operand::Reg(reg64(RCX)));
        b.emit1("pop", Operand::Reg(reg64(RBX)));
        emit_unwrap_borrowed_vec_params(&mut b, unwrap_on_tier_locs);
        b.emit1("jmp", Operand::Reg(reg64(R11)));
    }

    Ok(make_asma_function(link_symbol.to_string(), export, b.items))
}

fn lowered_type_to_asma_abi(
    workspace: &LoweredWorkspace,
    id: LoweredTypeId,
    allow_borrowed: bool,
) -> Option<AbiType> {
    match workspace.type_table().get(id)? {
        LoweredType::Builtin(LoweredBuiltinType::Never) => Some(AbiType::Void),
        LoweredType::Builtin(LoweredBuiltinType::Bool) => Some(AbiType::Bool),
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => Some(AbiType::U32),
        LoweredType::Builtin(LoweredBuiltinType::Int(w)) => Some(match w {
            IntWidth::I8 => AbiType::I8,
            IntWidth::I16 => AbiType::I16,
            IntWidth::I32 => AbiType::I32,
            IntWidth::I64 | IntWidth::Arch => AbiType::I64,
            IntWidth::U8 => AbiType::U8,
            IntWidth::U16 => AbiType::U16,
            IntWidth::U32 => AbiType::U32,
            IntWidth::U64 | IntWidth::UArch => AbiType::U64,
            IntWidth::I128 | IntWidth::U128 => return None,
        }),
        LoweredType::Builtin(LoweredBuiltinType::Float(w)) => Some(match w {
            FloatWidth::F32 => AbiType::F32,
            FloatWidth::F64 | FloatWidth::Arch => AbiType::F64,
        }),
        LoweredType::Pointer { raw: true, .. } => Some(AbiType::Ptr),
        LoweredType::Borrowed { .. } if allow_borrowed => Some(AbiType::Ptr),
        _ => None,
    }
}

/// The assembly routines that ask to be written into their callers and can be.
fn inline_asm(
    ctx: &ModuleContext<'_>,
    routines: &[LoweredRoutineId],
) -> BackendResult<HashMap<String, machine::InlineBody>> {
    let mut found = HashMap::default();
    for &id in routines {
        let routine = ctx.routine(id)?;
        let plan = classify_native_asm(routine, ctx.plan.arch);
        if let Some(NativeAsmPlan::BaselineOnly(spec, arm)) = plan {
            if spec.inline_hint {
                let name = &spec.link_symbol;
                let function = build_native_asm_function(ctx, routine, spec, arm, name, false)?;
                let body = machine::InlineBody::new(&function);
                found.extend(body.map(|body| (name.clone(), body)));
            }
        }
    }
    Ok(found)
}

fn build_native_asm_function(
    ctx: &ModuleContext<'_>,
    routine: &LoweredRoutine,
    spec: &LoweredAsmSpec,
    arm: &LoweredAsmArm,
    symbol_name: &str,
    export: bool,
) -> BackendResult<Function> {
    let sig_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("asm routine '{}' missing signature", routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let Some(LoweredType::Routine(sig)) = ctx.workspace.type_table().get(resolved_sig) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("asm routine '{}' signature is not a routine", routine.name),
        ));
    };
    let full_params: Vec<LoweredTypeId> = routine
        .receiver_type
        .into_iter()
        .chain(sig.params.iter().copied())
        .collect();
    let mut abi_params = Vec::with_capacity(full_params.len());
    for (idx, &pty) in full_params.iter().enumerate() {
        let resolved_pty = ctx.layout.resolve_type_id(pty)?;
        let abi_ty =
            lowered_type_to_asma_abi(ctx.workspace, resolved_pty, true).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "asm routine '{}' param {idx} has unsupported ABI type",
                        routine.name
                    ),
                )
            })?;
        let name = spec
            .param_names
            .get(idx)
            .cloned()
            .unwrap_or_else(|| format!("p{idx}"));
        abi_params.push(AbiParam { name, ty: abi_ty });
    }
    let abi_ret = match sig.return_type {
        None => AbiType::Void,
        Some(rt) => {
            let resolved_rt = ctx.layout.resolve_type_id(rt)?;
            lowered_type_to_asma_abi(ctx.workspace, resolved_rt, false).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "asm routine '{}' return has unsupported ABI type",
                        routine.name
                    ),
                )
            })?
        }
    };
    let convention = match ctx.arch {
        Arch::Aarch64 => CallingConv::Aapcs64,
        Arch::Riscv64 => CallingConv::Lp64d,
        _ => CallingConv::SysV64,
    };
    let asma_sig = AbiSignature::new(abi_params, abi_ret, convention);
    let parse_ctx = BodyParseContext {
        consts: spec.layout_consts.clone(),
    };
    let mut func =
        asma::syntax::parse_function_body(symbol_name, ctx.arch, asma_sig, &arm.body, &parse_ctx)
            .map_err(|error| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to assemble inline asm '{}': {error}", routine.name),
            )
        })?;
    if ctx.arch == Arch::X86_64 {
        machine::fill_borders(&mut func.items);
    }
    func.export = export;
    func.allow_unsaved = spec.allow_unsaved;
    Ok(func)
}

/// Assembles a file into an object.
pub fn assemble_file(source: &str) -> Result<Vec<u8>, AsmaError> {
    let mut module = asma::syntax::parse_module(source)?;
    let report = asma::analyze::analyze_module(&module);
    if report.has_errors() {
        return Err(AsmaError::Diagnostics(report.diagnostics));
    }
    machine::keep_borders(&mut module);
    let assembled = asma::assemble_module(&module)?;
    asma::object::emit_object(&assembled, TargetSpec::X86_64_LINUX_ELF)
}

pub fn make_asma_function(
    name: String,
    export: bool,
    items: Vec<asma::ir::FunctionItem>,
) -> Function {
    let mut func = Function::new(
        name,
        Arch::X86_64,
        AbiSignature::new(Vec::new(), AbiType::Void, CallingConv::SysV64),
    );
    func.export = export;
    func.items = items;
    func
}

pub fn return_is_int_type(ctx: &ModuleContext<'_>, ret_ty: Option<LoweredTypeId>) -> bool {
    let Some(ty) = ret_ty else {
        return false;
    };
    let Ok(resolved) = ctx.layout.resolve_type_id(ty) else {
        return false;
    };
    matches!(
        ctx.workspace.type_table().get(resolved),
        Some(LoweredType::Builtin(LoweredBuiltinType::Int(_)))
    )
}
