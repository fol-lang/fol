//! Direct RISC-V 64 Linux ELF object emitter built on `asma`.

pub mod emit;
pub mod instr;
mod support;

use super::eligibility::DirectEligibilityPlan;
use super::layout::{
    align_up, checked_align_up, LayoutCache, ParamAbi, ParamLoc, RoutineAbi, TypeLayout, ValueClass,
};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession};
use asma::ir::{
    AbiParam, AbiSignature, AbiType, DataItem, DefinedSymbol, Function, Module, RelocKind, Section,
    SectionKind,
};
use asma::syntax::BodyParseContext;
use asma::target::{Arch, CallingConv, TargetSpec};
use emit::{
    FnBuilder, A0, LP64D_FPR_ARGS, LP64D_GPR_ARGS, RV64_CALLEE_SAVED_BYTES, S0, S1, T0, T1, T2,
};
use fol_lower::{
    LoweredAsmArm, LoweredAsmSpec, LoweredBuiltinType, LoweredGlobal, LoweredGlobalId,
    LoweredGlobalInit, LoweredOperand, LoweredRoutine, LoweredRoutineId, LoweredRoutineType,
    LoweredType, LoweredTypeId, LoweredWorkspace,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::{FloatWidth, IntWidth, TargetArch};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Compiles the workspace into an assembler module.
pub(crate) fn emit_riscv64_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Module> {
    let mut workspace = plan
        .monomorphized_workspace
        .clone()
        .unwrap_or_else(|| session.workspace().clone());
    let mut opt_plan = plan.clone();
    opt_plan.monomorphized_workspace = None;
    let _ =
        super::opt::optimize_direct_workspace(&mut workspace, &mut opt_plan, config.build_profile);
    let overflow_checks = config.build_profile != crate::BackendBuildProfile::ReleaseFast;
    let mut ctx = ModuleContext::new(&workspace, &opt_plan, overflow_checks);

    ctx.emit_global_bss_slots()?;

    let is_library = opt_plan.entry_routine.is_none();
    let entry_pkg_routines = &workspace.entry_package().routine_decls;
    let reachable: Vec<LoweredRoutineId> = opt_plan.reachable_routines.iter().copied().collect();
    for rid in reachable {
        let routine = ctx.routine(rid)?;
        let export_fn = is_library && entry_pkg_routines.contains_key(&rid);
        match classify_native_riscv64_asm(routine) {
            Some(NativeRiscv64AsmPlan::External(_)) => {}
            Some(NativeRiscv64AsmPlan::Baseline(spec, arm)) => {
                let func = build_native_riscv64_asm_function(
                    &ctx,
                    routine,
                    spec,
                    arm,
                    &spec.link_symbol,
                    export_fn,
                )?;
                ctx.text.functions.push(func);
            }
            None => {
                let mut func = instr::emit_routine(&mut ctx, rid)?;
                func.export = export_fn;
                ctx.text.functions.push(func);
            }
        }
    }

    emit_all_thunks(&mut ctx)?;
    if opt_plan.entry_routine.is_some() {
        let init_fn = emit_init_globals(&mut ctx)?;
        ctx.text.functions.push(init_fn);
        let main_fn = emit_c_main(&mut ctx)?;
        ctx.text.functions.push(main_fn);
    }
    instr::emit_all_cmp_helpers(&mut ctx)?;
    for &name in &ctx.support {
        let function = super::wide::support(name)
            .ok_or_else(|| format!("no support function '{name}'"))
            .and_then(support::write)
            .map_err(|detail| BackendError::new(BackendErrorKind::InvalidInput, detail))?;
        ctx.text.functions.push(function);
    }

    let mut module = Module::new(Arch::Riscv64, CallingConv::Lp64d);
    module.sections.push(ctx.text);
    if !ctx.rodata.data.is_empty() {
        module.sections.push(ctx.rodata);
    }
    if !ctx.bss.data.is_empty() {
        module.sections.push(ctx.bss);
    }
    Ok(module)
}

pub fn emit_riscv64_object(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Vec<u8>> {
    let module = emit_riscv64_module(session, config, plan)?;
    let mut assembled = asma::assemble_module(&module).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!("riscv64 assembly failed: {error}"),
        )
    })?;

    // Define local `.text` anchor symbols at each `auipc` paired with `R_RISCV_PCREL_LO12_I`.
    for sec in &mut assembled.sections {
        if sec.kind != SectionKind::Text {
            continue;
        }
        let existing: HashSet<String> = sec.symbols.iter().map(|s| s.name.clone()).collect();
        let mut anchors = Vec::new();
        for rel in &sec.relocations {
            if rel.kind == RelocKind::RiscvPcrelLo12I
                && rel.symbol.starts_with("__fol_pcrel_")
                && !existing.contains(&rel.symbol)
                && rel.offset >= 4
            {
                anchors.push(DefinedSymbol {
                    name: rel.symbol.clone(),
                    offset: rel.offset - 4,
                    size: 0,
                    export: false,
                    is_function: false,
                });
            }
        }
        sec.symbols.extend(anchors);
    }

    asma::object::emit_object(&assembled, TargetSpec::RISCV64_ELF).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!("riscv64 ELF emission failed: {error}"),
        )
    })
}

pub struct ModuleContext<'a> {
    pub workspace: &'a LoweredWorkspace,
    pub plan: &'a DirectEligibilityPlan,
    pub overflow_checks: bool,
    pub layout: LayoutCache<'a>,
    pub routines: HashMap<LoweredRoutineId, &'a LoweredRoutine>,
    pub globals: HashMap<LoweredGlobalId, &'a LoweredGlobal>,
    pub globals_by_symbol: HashMap<(PackageIdentity, SymbolId), LoweredGlobalId>,
    pub text: Section,
    pub rodata: Section,
    pub bss: Section,
    rodata_u32s: HashMap<u32, String>,
    rodata_u64s: HashMap<u64, String>,
    next_rodata_id: usize,
    pub routine_thunks: BTreeSet<LoweredRoutineId>,
    pub pending_cmp_types: Vec<LoweredTypeId>,
    queued_cmp_types: BTreeSet<LoweredTypeId>,
    /// Support functions in use, by name.
    support: BTreeSet<&'static str>,
}

impl<'a> ModuleContext<'a> {
    pub fn new(
        workspace: &'a LoweredWorkspace,
        plan: &'a DirectEligibilityPlan,
        overflow_checks: bool,
    ) -> Self {
        let mut routines = HashMap::new();
        let mut globals = HashMap::new();
        let mut globals_by_symbol = HashMap::new();
        for package in workspace.packages() {
            for (&rid, routine) in &package.routine_decls {
                routines.insert(rid, routine);
            }
            for (&gid, global) in &package.global_decls {
                globals.insert(gid, global);
                globals_by_symbol.insert((package.identity.clone(), global.symbol_id), gid);
            }
        }
        Self {
            workspace,
            plan,
            overflow_checks,
            layout: LayoutCache::new_for_arch(workspace, TargetArch::Riscv64Gc),
            routines,
            globals,
            globals_by_symbol,
            text: Section::text(Arch::Riscv64),
            rodata: Section::rodata(),
            bss: Section::bss(),
            rodata_u32s: HashMap::new(),
            rodata_u64s: HashMap::new(),
            next_rodata_id: 0,
            routine_thunks: BTreeSet::new(),
            pending_cmp_types: Vec::new(),
            queued_cmp_types: BTreeSet::new(),
            support: BTreeSet::new(),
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
        if let Some(plan) = classify_native_riscv64_asm(routine) {
            let spec = match plan {
                NativeRiscv64AsmPlan::External(spec) | NativeRiscv64AsmPlan::Baseline(spec, _) => {
                    spec
                }
            };
            return Ok(spec.link_symbol.clone());
        }
        Ok(format!("__fol_fn_{}", id.0))
    }

    pub fn global_symbol(id: LoweredGlobalId) -> String {
        format!("__fol_glob_{}", id.0)
    }

    pub fn routine_thunk_symbol(id: LoweredRoutineId) -> String {
        format!("__fol_thunk_{}", id.0)
    }

    pub fn cmp_type_symbol(id: LoweredTypeId) -> String {
        format!("__fol_cmp_ty_{}", id.0)
    }

    /// Calls a support function, which is added to the module.
    pub(super) fn call_support(&mut self, b: &mut emit::FnBuilder, name: &'static str) {
        self.support.insert(name);
        b.call_sym(name);
    }

    pub fn queue_cmp_type(&mut self, type_id: LoweredTypeId) -> BackendResult<String> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if self.queued_cmp_types.insert(key) {
            self.pending_cmp_types.push(key);
        }
        Ok(Self::cmp_type_symbol(key))
    }

    pub fn intern_u32(&mut self, value: u32) -> String {
        if let Some(existing) = self.rodata_u32s.get(&value) {
            return existing.clone();
        }
        let id = self.next_rodata_id;
        self.next_rodata_id += 1;
        let sym = format!("__fol_ro_u32_{id}");
        self.rodata.data.push(DataItem::Align(4));
        self.rodata.data.push(DataItem::Label {
            name: sym.clone(),
            export: false,
        });
        self.rodata.data.push(DataItem::U32(value));
        self.rodata_u32s.insert(value, sym.clone());
        sym
    }

    pub fn intern_u64(&mut self, value: u64) -> String {
        if let Some(existing) = self.rodata_u64s.get(&value) {
            return existing.clone();
        }
        let id = self.next_rodata_id;
        self.next_rodata_id += 1;
        let sym = format!("__fol_ro_u64_{id}");
        self.rodata.data.push(DataItem::Align(8));
        self.rodata.data.push(DataItem::Label {
            name: sym.clone(),
            export: false,
        });
        self.rodata.data.push(DataItem::U64(value));
        self.rodata_u64s.insert(value, sym.clone());
        sym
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

    /// Computes LP64D indirect-call thunk ABI: optional `sret` in `a0`, `env_ptr` in next GPR (`a0` or `a1`), visible params after.
    pub fn thunk_abi_for_signature(
        &mut self,
        sig: &LoweredRoutineType,
    ) -> BackendResult<RoutineAbi> {
        let base = self.layout.signature_abi(None, sig)?;
        let env_gpr: u8 = if base.has_sret { 1 } else { 0 };
        let mut next_gpr: u8 = env_gpr + 1;
        let mut next_xmm: u8 = 0;
        let mut next_stack_offset: i64 = 0;

        let mut params = Vec::with_capacity(sig.params.len() + 1);
        params.push(ParamAbi {
            type_id: LoweredTypeId(0),
            layout: TypeLayout {
                size: 8,
                align: 8,
                class: ValueClass::Ptr,
            },
            loc: ParamLoc::RegGpr(env_gpr),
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
                        let loc = if next_gpr < 8 {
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
                        let loc = if next_gpr < 8 {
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
            stack_arg_bytes: next_stack_offset as u64,
        })
    }

    pub fn peel_borrowed(&self, mut type_id: LoweredTypeId) -> BackendResult<LoweredTypeId> {
        loop {
            type_id = self.layout.resolve_type_id(type_id)?;
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Borrowed { inner, .. }) => type_id = *inner,
                _ => return Ok(type_id),
            }
        }
    }

    pub fn peel_borrowed_preserve_named(&self, mut type_id: LoweredTypeId) -> LoweredTypeId {
        loop {
            match self.workspace.type_table().get(type_id) {
                Some(LoweredType::Borrowed { inner, .. }) => type_id = *inner,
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
}

pub enum NativeRiscv64AsmPlan<'a> {
    External(&'a LoweredAsmSpec),
    Baseline(&'a LoweredAsmSpec, &'a LoweredAsmArm),
}

pub fn classify_native_riscv64_asm(routine: &LoweredRoutine) -> Option<NativeRiscv64AsmPlan<'_>> {
    let spec = routine.asm_spec.as_ref()?;
    if spec.external_file.is_some() {
        return Some(NativeRiscv64AsmPlan::External(spec));
    }
    for arm in &spec.arms {
        let is_rv64 = arm.arch == "riscv64" || Arch::parse(&arm.arch) == Some(Arch::Riscv64);
        if is_rv64 && arm.features.is_empty() {
            return Some(NativeRiscv64AsmPlan::Baseline(spec, arm));
        }
    }
    None
}

fn lowered_type_to_asma_abi(workspace: &LoweredWorkspace, id: LoweredTypeId) -> Option<AbiType> {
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
        _ => None,
    }
}

fn build_native_riscv64_asm_function(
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
        let abi_ty = lowered_type_to_asma_abi(ctx.workspace, resolved_pty).ok_or_else(|| {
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
            lowered_type_to_asma_abi(ctx.workspace, resolved_rt).ok_or_else(|| {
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
    let asma_sig = AbiSignature::new(abi_params, abi_ret, CallingConv::Lp64d);
    let parse_ctx = BodyParseContext {
        consts: spec.layout_consts.clone(),
    };
    let mut func = asma::syntax::parse_function_body(
        symbol_name,
        Arch::Riscv64,
        asma_sig,
        &arm.body,
        &parse_ctx,
    )
    .map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to assemble inline riscv64 asm '{}': {error}",
                routine.name
            ),
        )
    })?;
    func.export = export;
    func.allow_unsaved = spec.allow_unsaved;
    Ok(func)
}

pub fn make_asma_function(
    name: String,
    export: bool,
    items: Vec<asma::ir::FunctionItem>,
) -> Function {
    let mut func = Function::new(
        name,
        Arch::Riscv64,
        AbiSignature::new(Vec::new(), AbiType::Void, CallingConv::Lp64d),
    );
    func.export = export;
    func.items = items;
    func
}

fn emit_all_thunks(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    let routine_ids: Vec<LoweredRoutineId> = ctx.routine_thunks.iter().copied().collect();
    for rid in routine_ids {
        let func = emit_routine_thunk(ctx, rid)?;
        ctx.text.functions.push(func);
    }
    Ok(())
}

fn emit_routine_thunk(
    ctx: &mut ModuleContext<'_>,
    routine_id: LoweredRoutineId,
) -> BackendResult<Function> {
    let routine = ctx.routine(routine_id)?;
    let sig_id = routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine '{}' missing signature for thunk", routine.name),
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let sig = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "routine thunk signature is not a routine type",
            ));
        }
    };
    let incoming_abi = ctx.thunk_abi_for_signature(&sig)?;
    let outgoing_abi = ctx.layout.routine_abi(routine)?;
    let target_sym = ctx.routine_symbol(routine_id)?;
    let thunk_name = ModuleContext::routine_thunk_symbol(routine_id);

    let vis_count = incoming_abi.params.len().saturating_sub(1);
    let frame_size = align_up((vis_count as u64) * 8, 16);

    let mut b = FnBuilder::new(thunk_name.clone());
    b.emit_prologue(frame_size);
    if incoming_abi.has_sret {
        b.mov_rr(S1, A0);
    }

    // Spill incoming visible arguments into [s0 - 32 - (i+1)*8].
    for (idx, param) in incoming_abi.params[1..].iter().enumerate() {
        let slot_off = -(RV64_CALLEE_SAVED_BYTES as i64) - ((idx as i64) + 1) * 8;
        match param.loc {
            ParamLoc::None => {}
            ParamLoc::RegGpr(gpr_idx) => {
                b.store_gpr_to_mem(S0, slot_off, LP64D_GPR_ARGS[gpr_idx as usize], 8);
            }
            ParamLoc::RegXmm(fp_idx) => {
                let bits = match param.layout.class {
                    ValueClass::Float { bits } => bits,
                    _ => 64,
                };
                b.store_fp_to_mem(S0, slot_off, LP64D_FPR_ARGS[fp_idx as usize], bits);
            }
            ParamLoc::StackArg(in_fp_off) => {
                b.load_u64_from_mem(T0, S0, in_fp_off);
                b.store_gpr_to_mem(S0, slot_off, T0, 8);
            }
        }
    }

    let out_stack = align_up(outgoing_abi.stack_arg_bytes, 16);
    if out_stack > 0 {
        b.emit_sub_sp(out_stack);
    }

    // Place outgoing stack arguments at [sp + callee_fp_off].
    for (idx, param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::StackArg(callee_fp_off) = param.loc else {
            continue;
        };
        let slot_off = -(RV64_CALLEE_SAVED_BYTES as i64) - ((idx as i64) + 1) * 8;
        b.load_u64_from_mem(T0, S0, slot_off);
        b.store_gpr_to_sp(callee_fp_off, T0, 8);
    }

    // Place outgoing FP arguments.
    for (idx, param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::RegXmm(fp_idx) = param.loc else {
            continue;
        };
        let slot_off = -(RV64_CALLEE_SAVED_BYTES as i64) - ((idx as i64) + 1) * 8;
        let bits = match param.layout.class {
            ValueClass::Float { bits } => bits,
            _ => 64,
        };
        b.load_fp_from_mem(LP64D_FPR_ARGS[fp_idx as usize], S0, slot_off, bits);
    }

    // Place outgoing GPR arguments.
    for (idx, param) in outgoing_abi.params.iter().enumerate() {
        let ParamLoc::RegGpr(gpr_idx) = param.loc else {
            continue;
        };
        let slot_off = -(RV64_CALLEE_SAVED_BYTES as i64) - ((idx as i64) + 1) * 8;
        b.load_u64_from_mem(LP64D_GPR_ARGS[gpr_idx as usize], S0, slot_off);
    }

    if outgoing_abi.has_sret {
        b.mov_rr(A0, S1);
    }
    b.call_sym(target_sym);
    if out_stack > 0 {
        b.emit_add_sp(out_stack);
    }
    b.emit_epilogue(frame_size);
    Ok(make_asma_function(thunk_name, false, b.items))
}

fn emit_init_globals(ctx: &mut ModuleContext<'_>) -> BackendResult<Function> {
    let order = topo_sort_globals(ctx)?;
    let mut b = FnBuilder::new("__fol_init_globals");
    b.emit_prologue(0);

    for gid in order {
        let global = ctx.global(gid)?;
        let Some(init) = global.initializer.clone() else {
            continue;
        };
        let global_ty = global.type_id;
        let layout = ctx.layout.layout_of(global_ty)?;
        let dst_sym = ModuleContext::global_symbol(gid);

        match init {
            LoweredGlobalInit::Operand(op) => {
                b.emit_sym_addr(T1, dst_sym);
                emit_store_global_operand(ctx, &mut b, &op, global_ty, layout, T1, 0)?;
            }
            init @ (LoweredGlobalInit::Record { .. }
            | LoweredGlobalInit::Entry { .. }
            | LoweredGlobalInit::Shell(_)) => {
                b.emit_sym_addr(T1, dst_sym);
                b.emit_zero_bytes(T1, layout.size);
                emit_store_global_constant(ctx, &mut b, &init, global_ty, T1, 0)?;
            }
            LoweredGlobalInit::GlobalRef { package, symbol } => {
                let src_gid = ctx
                    .globals_by_symbol
                    .get(&(package, symbol))
                    .copied()
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("unresolved global ref {:?}", symbol),
                        )
                    })?;
                b.emit_sym_addr(T1, dst_sym);
                b.emit_sym_addr(T2, ModuleContext::global_symbol(src_gid));
                b.emit_copy_bytes(T1, T2, layout.size);
            }
            LoweredGlobalInit::Relation { .. } => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "relation global initializer is unsupported on riscv64",
                ));
            }
        }
    }

    b.emit_epilogue(0);
    Ok(make_asma_function(
        "__fol_init_globals".to_string(),
        false,
        b.items,
    ))
}

/// Stores the constant `init` of type `type_id` at `base_reg + disp`, which is
/// zeroed.
fn emit_store_global_constant(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    init: &LoweredGlobalInit,
    type_id: LoweredTypeId,
    base_reg: u8,
    disp: i64,
) -> BackendResult<()> {
    let invalid = |message: String| BackendError::new(BackendErrorKind::InvalidInput, message);
    match init {
        LoweredGlobalInit::Operand(op) => {
            let layout = ctx.layout.layout_of(type_id)?;
            emit_store_global_operand(ctx, b, op, type_id, layout, base_reg, disp)
        }
        LoweredGlobalInit::Record { fields } => {
            let rec = ctx.layout.record_layout(type_id)?;
            for (name, value) in fields {
                let field = rec
                    .field(name)
                    .ok_or_else(|| invalid(format!("global record has no field '{name}'")))?;
                let at = disp + field.offset as i64;
                emit_store_global_constant(ctx, b, value, field.type_id, base_reg, at)?;
            }
            Ok(())
        }
        LoweredGlobalInit::Entry { variant, payload } => {
            let entry = ctx.layout.entry_layout(type_id)?;
            let chosen = entry
                .variant(variant)
                .ok_or_else(|| invalid(format!("global entry has no variant '{variant}'")))?;
            b.emit_mov_i64(T0, chosen.tag);
            b.store_gpr_to_mem(base_reg, disp + entry.tag_offset as i64, T0, 8);
            if let (Some(payload), Some(payload_type)) = (payload, chosen.payload_type) {
                let at = disp + chosen.payload_offset as i64;
                emit_store_global_constant(ctx, b, payload, payload_type, base_reg, at)?;
            }
            Ok(())
        }
        LoweredGlobalInit::Shell(value) => {
            let shell = ctx.layout.shell_layout(type_id)?;
            let inner = match ctx
                .workspace
                .type_table()
                .get(ctx.layout.resolve_type_id(type_id)?)
            {
                Some(LoweredType::Optional { inner })
                | Some(LoweredType::Error { inner: Some(inner) }) => *inner,
                _ => return Err(invalid("global constant is no shell".to_string())),
            };
            b.emit_mov_u64(T0, 1);
            b.store_gpr_to_mem(base_reg, disp, T0, 1);
            let at = disp + shell.payload_offset as i64;
            emit_store_global_constant(ctx, b, value, inner, base_reg, at)
        }
        LoweredGlobalInit::GlobalRef { .. } | LoweredGlobalInit::Relation { .. } => {
            Err(invalid("global constant holds another global".to_string()))
        }
    }
}

fn emit_store_global_operand(
    ctx: &mut ModuleContext<'_>,
    b: &mut FnBuilder,
    op: &LoweredOperand,
    target_ty: LoweredTypeId,
    layout: TypeLayout,
    base_reg: u8,
    disp: i64,
) -> BackendResult<()> {
    if layout.is_zero_sized() {
        return Ok(());
    }
    let resolved = ctx.layout.resolve_type_id(target_ty)?;
    let shell_inner = match ctx.workspace.type_table().get(resolved) {
        Some(LoweredType::Optional { inner }) => Some(Some(*inner)),
        Some(LoweredType::Error { inner }) => Some(*inner),
        _ => None,
    };
    if let Some(inner_opt) = shell_inner {
        let shell = ctx.layout.shell_layout(resolved)?;
        if matches!(op, LoweredOperand::Nil) {
            b.emit_base_addr(T2, base_reg, disp);
            b.emit_zero_bytes(T2, shell.size);
            return Ok(());
        }
        if let LoweredOperand::Global(src_gid) = op {
            let src_ty = ctx.global(*src_gid)?.type_id;
            if ctx.layout.resolve_type_id(src_ty)? == resolved {
                b.emit_base_addr(T0, base_reg, disp);
                b.emit_sym_addr(T2, ModuleContext::global_symbol(*src_gid));
                b.emit_copy_bytes(T0, T2, shell.size);
                return Ok(());
            }
        }
        b.emit_base_addr(T2, base_reg, disp);
        b.emit_zero_bytes(T2, shell.size);
        b.emit_mov_u64(T0, 1);
        b.store_gpr_to_mem(base_reg, disp, T0, 1);
        if let Some(inner_ty) = inner_opt {
            let inner_layout = ctx.layout.layout_of(inner_ty)?;
            emit_store_global_operand(
                ctx,
                b,
                op,
                inner_ty,
                inner_layout,
                base_reg,
                disp + shell.payload_offset as i64,
            )?;
        }
        return Ok(());
    }
    match op {
        LoweredOperand::Int(_) | LoweredOperand::UInt(_) if layout.size == 16 => {
            let (low, high) = super::wide::halves(op).unwrap_or_default();
            for (offset, half) in [(disp, low), (disp + 8, high)] {
                b.emit_mov_i64(T0, half);
                b.store_gpr_to_mem(base_reg, offset, T0, 8);
            }
        }
        LoweredOperand::Int(v) => {
            b.emit_mov_i64(T0, *v as i64);
            b.store_gpr_to_mem(base_reg, disp, T0, layout.size);
        }
        LoweredOperand::UInt(v) => {
            b.emit_mov_u64(T0, *v as u64);
            b.store_gpr_to_mem(base_reg, disp, T0, layout.size);
        }
        LoweredOperand::Bool(v) => {
            b.emit_mov_u64(T0, u64::from(*v));
            b.store_gpr_to_mem(base_reg, disp, T0, 1);
        }
        LoweredOperand::Char(c) => {
            b.emit_mov_u64(T0, *c as u64);
            b.store_gpr_to_mem(base_reg, disp, T0, 4);
        }
        LoweredOperand::Float(bits) => match layout.class {
            ValueClass::Float { bits: 32 } => {
                let f32_bits = (f64::from_bits(*bits) as f32).to_bits() as u64;
                b.emit_mov_u64(T0, f32_bits);
                b.store_gpr_to_mem(base_reg, disp, T0, 4);
            }
            _ => {
                b.emit_mov_u64(T0, *bits);
                b.store_gpr_to_mem(base_reg, disp, T0, 8);
            }
        },
        LoweredOperand::Nil => {
            b.emit_base_addr(T2, base_reg, disp);
            b.emit_zero_bytes(T2, layout.size);
        }
        LoweredOperand::Global(src_gid) => {
            b.emit_base_addr(T0, base_reg, disp);
            b.emit_sym_addr(T2, ModuleContext::global_symbol(*src_gid));
            b.emit_copy_bytes(T0, T2, layout.size);
        }
        LoweredOperand::Str(_) | LoweredOperand::Local(_) => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("unsupported global initializer operand for {:?}", target_ty),
            ));
        }
    }
    Ok(())
}

fn topo_sort_globals(ctx: &ModuleContext<'_>) -> BackendResult<Vec<LoweredGlobalId>> {
    let mut visited = HashSet::new();
    let mut order = Vec::new();

    fn visit(
        ctx: &ModuleContext<'_>,
        gid: LoweredGlobalId,
        visited: &mut HashSet<LoweredGlobalId>,
        order: &mut Vec<LoweredGlobalId>,
    ) -> BackendResult<()> {
        if !visited.insert(gid) {
            return Ok(());
        }
        let global = ctx.global(gid)?;
        match &global.initializer {
            Some(LoweredGlobalInit::GlobalRef { package, symbol }) => {
                if let Some(&dep) = ctx.globals_by_symbol.get(&(package.clone(), *symbol)) {
                    visit(ctx, dep, visited, order)?;
                }
            }
            Some(LoweredGlobalInit::Operand(LoweredOperand::Global(dep))) => {
                visit(ctx, *dep, visited, order)?;
            }
            _ => {}
        }
        order.push(gid);
        Ok(())
    }

    for &gid in &ctx.plan.reachable_globals {
        visit(ctx, gid, &mut visited, &mut order)?;
    }
    Ok(order)
}

fn return_is_int_type(ctx: &ModuleContext<'_>, ret_ty: Option<LoweredTypeId>) -> bool {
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

fn emit_c_main(ctx: &mut ModuleContext<'_>) -> BackendResult<Function> {
    let entry_id = ctx.plan.entry_routine.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "cannot emit C main without an entry routine",
        )
    })?;
    let entry_routine = ctx.routine(entry_id)?;
    let entry_abi = ctx.layout.routine_abi(entry_routine)?;
    let entry_sym = ctx.routine_symbol(entry_id)?;
    let sig_id = entry_routine.signature.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            "entry routine missing signature",
        )
    })?;
    let resolved_sig = ctx.layout.resolve_type_id(sig_id)?;
    let sig = match ctx.workspace.type_table().get(resolved_sig) {
        Some(LoweredType::Routine(sig)) => sig.clone(),
        _ => {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "entry routine signature is not a routine",
            ));
        }
    };
    let returns_int = return_is_int_type(ctx, sig.return_type);

    let mut cursor = RV64_CALLEE_SAVED_BYTES;
    let result_slot_off = if entry_abi.has_sret {
        let align = entry_abi.return_layout.align.max(16);
        let end = checked_align_up(cursor + entry_abi.return_layout.size.max(1), align)
            .ok_or_else(|| {
                BackendError::new(BackendErrorKind::InvalidInput, "main frame overflow")
            })?;
        cursor = end;
        -(end as i64)
    } else {
        0
    };
    let frame_size = align_up(cursor - RV64_CALLEE_SAVED_BYTES, 16);

    let mut b = FnBuilder::new("main");
    b.emit_prologue(frame_size);
    b.call_sym("__fol_init_globals");
    if entry_abi.has_sret {
        b.emit_frame_addr(A0, result_slot_off);
    }
    b.call_sym(entry_sym);
    if !returns_int {
        b.emit_mov_u64(A0, 0);
    } else if entry_abi.has_sret {
        b.load_u64_from_mem(A0, S0, result_slot_off);
    }
    b.emit_epilogue(frame_size);
    Ok(make_asma_function("main".to_string(), true, b.items))
}
