//! Direct WebAssembly (`wasm32`) binary module emitter for browser-Wasm workspaces.

pub mod encode;
pub mod instr;

use super::eligibility::DirectEligibilityPlan;
use super::layout::{align_up, LayoutCache, RecoverLayout, TypeLayout, ValueClass};
use crate::emit::wasm::{
    seal_module, ABI_VERSION, ARENA_WORDS, DISPATCH, INITIAL_PAGES, MAX_PAGES, PAGE_BYTES,
    STACK_BYTES,
};
use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use encode::{BlockType, FuncType, ValType, WasmBody, WasmModuleBuilder};
use fol_build::plan::OutputRole;
use fol_lower::{
    LoweredGlobal, LoweredGlobalId, LoweredGlobalInit, LoweredOperand, LoweredRoutine,
    LoweredRoutineId, LoweredRoutineType, LoweredType, LoweredTypeId, LoweredWorkspace,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::TargetArch;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

pub const GLOBAL_SP: u32 = 0;
pub const GLOBAL_ARENA_WORDS: u32 = 1;
pub const GLOBAL_INITED: u32 = 2;

pub const FUNC_ABI_VERSION: u32 = 0;
pub const FUNC_DISPATCH: u32 = 1;
pub const FUNC_INIT_GLOBALS: u32 = 2;
pub const FUNC_MEMCPY: u32 = 3;
pub const FUNC_MEMZERO: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserHelperKind {
    Resize,
    Len,
    Pages,
    Get,
    Put,
}

#[derive(Debug, Clone)]
pub struct WasmParamInfo {
    pub type_id: LoweredTypeId,
    pub layout: TypeLayout,
    pub wasm_type: Option<ValType>,
    pub by_ptr: bool,
}

#[derive(Debug, Clone)]
pub struct WasmRoutineSig {
    pub has_sret: bool,
    pub return_layout: TypeLayout,
    pub return_wasm_type: Option<ValType>,
    pub recover_layout: Option<RecoverLayout>,
    pub params: Vec<WasmParamInfo>,
    pub wasm_func_type: FuncType,
}

pub fn val_type_for_layout(layout: TypeLayout) -> Option<ValType> {
    if layout.is_zero_sized() {
        return None;
    }
    match layout.class {
        ValueClass::Void => None,
        ValueClass::Int { bits: 64, .. } => Some(ValType::I64),
        ValueClass::Int { .. } | ValueClass::Bool | ValueClass::Char | ValueClass::Ptr => {
            Some(ValType::I32)
        }
        ValueClass::Float { bits: 32 } => Some(ValType::F32),
        ValueClass::Float { .. } => Some(ValType::F64),
        ValueClass::Aggregate => Some(ValType::I32),
    }
}

pub fn emit_wasm32_module(
    session: &BackendSession,
    config: &BackendConfig,
    plan: &DirectEligibilityPlan,
) -> BackendResult<Vec<u8>> {
    let mut workspace = plan
        .monomorphized_workspace
        .clone()
        .unwrap_or_else(|| session.workspace().clone())
        .with_pointer_width(32);
    let mut opt_plan = plan.clone();
    opt_plan.monomorphized_workspace = None;
    let _ =
        super::opt::optimize_direct_workspace(&mut workspace, &mut opt_plan, config.build_profile);
    let overflow_checks = config.build_profile != crate::BackendBuildProfile::ReleaseFast;

    let entry_id = opt_plan.entry_routine.ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::Unsupported,
            "browser Wasm direct emitter requires an entry routine",
        )
    })?;

    let mut ctx = WasmModuleContext::new(&workspace, &opt_plan, overflow_checks)?;
    ctx.layout_globals()?;
    ctx.reserve_all_routines()?;

    let reachable: Vec<LoweredRoutineId> = opt_plan.reachable_routines.iter().copied().collect();
    for rid in reachable {
        let body = instr::emit_routine(&mut ctx, rid)?;
        let fidx = ctx.routine_func_idx(rid)?;
        ctx.builder.define_func_body(fidx, body);
    }

    instr::emit_all_cmp_helpers(&mut ctx)?;
    emit_all_thunks(&mut ctx)?;
    emit_all_browser_helpers(&mut ctx)?;
    emit_memcpy_helper(&mut ctx);
    emit_memzero_helper(&mut ctx);
    emit_init_globals(&mut ctx)?;
    emit_abi_version(&mut ctx);
    emit_dispatch(&mut ctx, entry_id)?;

    let raw = ctx.builder.encode();
    let sealed = seal_module(&raw)?;
    if sealed != raw {
        return Err(BackendError::new(
            BackendErrorKind::EmissionFailure,
            "direct wasm32 module was not already sealed",
        ));
    }
    Ok(sealed)
}

pub fn emit_direct_browser_wasm_module(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    eligibility_plan: &DirectEligibilityPlan,
) -> BackendResult<BackendArtifact> {
    let plan = config.artifact_plan.as_ref().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::Unsupported,
            "browser Wasm requires a build graph",
        )
    })?;
    let module_name = &plan
        .output_for(OutputRole::WasmModule)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::Unsupported,
                "browser Wasm missing module output role",
            )
        })?
        .relative_path;
    let abi_name = &plan
        .output_for(OutputRole::WasmAbi)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::Unsupported,
                "browser Wasm missing ABI output role",
            )
        })?
        .relative_path;
    if module_name != &format!("{}.wasm", plan.name)
        || abi_name != &format!("{}.wasmabi.json", plan.name)
        || !plan.name.bytes().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'-' | b'_' | b'.')
        })
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "browser Wasm requires safe artifact-scoped output names",
        ));
    }

    let module = emit_wasm32_module(session, config, eligibility_plan)?;
    let abi = format!(
        "{{\n  \"schema_version\": 1,\n  \"abi_version\": 1,\n  \"target\": \"{}\",\n  \"module_sha256\": \"{}\",\n  \"imports\": [],\n  \"exports\": {{\"{ABI_VERSION}\": \"()->i32\", \"{DISPATCH}\": \"(i64,i64,i64,i64)->i64\"}},\n  \"memory\": {{\"exported\": false, \"shared\": false, \"initial_pages\": {INITIAL_PAGES}, \"maximum_pages\": {MAX_PAGES}, \"maximum_arena_words\": {ARENA_WORDS}}},\n  \"panic\": \"trap\"\n}}\n",
        plan.target.as_str(),
        fol_abi::sha256_hex(&module),
    );

    let mut identity = Vec::new();
    identity.extend_from_slice(b"fol-direct-wasm32-v1:");
    identity
        .extend(fol_build::plan::identity::canonical_rendering(plan, &Default::default()).bytes());
    identity.extend(fol_abi::sha256(&module));
    identity.extend(fol_abi::sha256(abi.as_bytes()));

    let public = output_root
        .join("browser")
        .join(plan.target.as_str())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&public).map_err(|e| io_failure("create", &public, e))?;
    let digest = fol_abi::sha256_hex(&identity);
    let published = public.join(&digest);
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage = public.join(format!(
        ".stage-{}-{seq}-{}",
        std::process::id(),
        &digest[..12]
    ));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| io_failure("create", &stage, e))?;
    fs::write(stage.join(module_name), &module).map_err(|e| io_failure("write", &stage, e))?;
    fs::write(stage.join(abi_name), &abi).map_err(|e| io_failure("write", &stage, e))?;
    if let Err(error) = fs::rename(&stage, &published) {
        let _ = fs::remove_dir_all(&stage);
        if fs::read(published.join(module_name)).ok().as_deref() != Some(module.as_slice())
            || fs::read(published.join(abi_name)).ok().as_deref() != Some(abi.as_bytes())
        {
            return Err(io_failure("publish", &published, error));
        }
    }

    Ok(BackendArtifact::BrowserModule {
        crate_root: published.display().to_string(),
        module_path: published.join(module_name).display().to_string(),
        abi_path: published.join(abi_name).display().to_string(),
    })
}

fn io_failure(verb: &str, path: &Path, error: std::io::Error) -> BackendError {
    BackendError::new(
        BackendErrorKind::BuildFailure,
        format!(
            "browser Wasm could not {verb} '{}': {error}",
            path.display()
        ),
    )
}

pub struct WasmModuleContext<'a> {
    pub workspace: &'a LoweredWorkspace,
    pub plan: &'a DirectEligibilityPlan,
    pub overflow_checks: bool,
    pub layout: LayoutCache<'a>,
    pub routines: HashMap<LoweredRoutineId, &'a LoweredRoutine>,
    pub globals: HashMap<LoweredGlobalId, &'a LoweredGlobal>,
    pub globals_by_symbol: HashMap<(PackageIdentity, SymbolId), LoweredGlobalId>,
    pub builder: WasmModuleBuilder,
    routine_funcs: HashMap<LoweredRoutineId, u32>,
    routine_sigs: HashMap<LoweredRoutineId, WasmRoutineSig>,
    global_addrs: HashMap<LoweredGlobalId, u32>,
    pub data_end: u32,
    pub arena_base: u32,
    browser_helpers: HashMap<BrowserHelperKind, u32>,
    routine_thunks: HashMap<LoweredRoutineId, (u32, u32)>,
    thunk_order: Vec<LoweredRoutineId>,
    cmp_funcs: HashMap<LoweredTypeId, u32>,
    pub pending_cmp_types: Vec<(LoweredTypeId, u32)>,
}

impl<'a> WasmModuleContext<'a> {
    pub fn new(
        workspace: &'a LoweredWorkspace,
        plan: &'a DirectEligibilityPlan,
        overflow_checks: bool,
    ) -> BackendResult<Self> {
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

        let mut builder = WasmModuleBuilder::new(INITIAL_PAGES, MAX_PAGES);
        let sp_g = builder.add_global_i32(true, STACK_BYTES as i32);
        let arena_g = builder.add_global_i32(true, 0);
        let init_g = builder.add_global_i32(true, 0);
        debug_assert_eq!(sp_g, GLOBAL_SP);
        debug_assert_eq!(arena_g, GLOBAL_ARENA_WORDS);
        debug_assert_eq!(init_g, GLOBAL_INITED);

        let ty_abi = builder.intern_type(FuncType {
            params: vec![],
            results: vec![ValType::I32],
        });
        let ty_dispatch = builder.intern_type(FuncType {
            params: vec![ValType::I64; 4],
            results: vec![ValType::I64],
        });
        let ty_void = builder.intern_type(FuncType {
            params: vec![],
            results: vec![],
        });
        let ty_memcpy = builder.intern_type(FuncType {
            params: vec![ValType::I32, ValType::I32, ValType::I32],
            results: vec![],
        });
        let ty_memzero = builder.intern_type(FuncType {
            params: vec![ValType::I32, ValType::I32],
            results: vec![],
        });

        let f_abi = builder.reserve_func(ty_abi);
        let f_dispatch = builder.reserve_func(ty_dispatch);
        let f_init = builder.reserve_func(ty_void);
        let f_memcpy = builder.reserve_func(ty_memcpy);
        let f_memzero = builder.reserve_func(ty_memzero);
        debug_assert_eq!(f_abi, FUNC_ABI_VERSION);
        debug_assert_eq!(f_dispatch, FUNC_DISPATCH);
        debug_assert_eq!(f_init, FUNC_INIT_GLOBALS);
        debug_assert_eq!(f_memcpy, FUNC_MEMCPY);
        debug_assert_eq!(f_memzero, FUNC_MEMZERO);

        builder.add_func_export(ABI_VERSION, FUNC_ABI_VERSION);
        builder.add_func_export(DISPATCH, FUNC_DISPATCH);

        Ok(Self {
            workspace,
            plan,
            overflow_checks,
            layout: LayoutCache::new_for_arch(workspace, TargetArch::Wasm32),
            routines,
            globals,
            globals_by_symbol,
            builder,
            routine_funcs: HashMap::new(),
            routine_sigs: HashMap::new(),
            global_addrs: HashMap::new(),
            data_end: STACK_BYTES as u32,
            arena_base: STACK_BYTES as u32,
            browser_helpers: HashMap::new(),
            routine_thunks: HashMap::new(),
            thunk_order: Vec::new(),
            cmp_funcs: HashMap::new(),
            pending_cmp_types: Vec::new(),
        })
    }

    pub fn layout_globals(&mut self) -> BackendResult<()> {
        let mut cursor = STACK_BYTES as u64;
        for &gid in &self.plan.reachable_globals {
            let global = self.global(gid)?;
            let layout = self.layout.layout_of(global.type_id)?;
            cursor = align_up(cursor, layout.align.max(1));
            let addr = u32::try_from(cursor).map_err(|_| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "wasm32 static global layout overflowed 32-bit address space",
                )
            })?;
            self.global_addrs.insert(gid, addr);
            cursor = cursor.saturating_add(layout.size);
        }
        let max_linear_bytes = (MAX_PAGES as u64) * (PAGE_BYTES as u64);
        let arena_end = align_up(cursor, 8);
        if arena_end > max_linear_bytes {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "wasm32 static data ({cursor} bytes) exceeds maximum linear memory ({max_linear_bytes} bytes)"
                ),
            ));
        }
        self.data_end = u32::try_from(cursor).map_err(|_| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "wasm32 static data section overflowed 32-bit address space",
            )
        })?;
        self.arena_base = u32::try_from(arena_end).map_err(|_| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "wasm32 arena base overflowed 32-bit address space",
            )
        })?;
        Ok(())
    }

    pub fn reserve_all_routines(&mut self) -> BackendResult<()> {
        let reachable: Vec<LoweredRoutineId> =
            self.plan.reachable_routines.iter().copied().collect();
        for rid in reachable {
            let sig = self.compute_routine_sig(rid)?;
            let type_idx = self.builder.intern_type(sig.wasm_func_type.clone());
            let func_idx = self.builder.reserve_func(type_idx);
            self.routine_funcs.insert(rid, func_idx);
            self.routine_sigs.insert(rid, sig);
        }
        Ok(())
    }

    pub fn compute_routine_sig(&mut self, rid: LoweredRoutineId) -> BackendResult<WasmRoutineSig> {
        let routine = self.routine(rid)?;
        let sig_id = routine.signature.ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine '{}' is missing a lowered signature", routine.name),
            )
        })?;
        let resolved = self.layout.resolve_type_id(sig_id)?;
        let sig = match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Routine(s)) => s.clone(),
            _ => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("routine '{}' signature is not a routine type", routine.name),
                ));
            }
        };
        self.compute_sig_from_type(routine.receiver_type, &sig)
    }

    pub fn compute_sig_from_type(
        &mut self,
        receiver_type: Option<LoweredTypeId>,
        sig: &LoweredRoutineType,
    ) -> BackendResult<WasmRoutineSig> {
        let (has_sret, return_layout, return_wasm_type, recover_layout) =
            if let Some(err_ty) = sig.error_type {
                let rec = self.layout.recover_layout(sig.return_type, err_ty)?;
                (true, rec.as_type_layout(), None, Some(rec))
            } else if let Some(ret_ty) = sig.return_type {
                let layout = self.layout.layout_of(ret_ty)?;
                if layout.is_zero_sized() {
                    (false, layout, None, None)
                } else if layout.is_aggregate() {
                    (true, layout, None, None)
                } else {
                    (false, layout, val_type_for_layout(layout), None)
                }
            } else {
                (false, TypeLayout::ZERO, None, None)
            };

        let mut wasm_params = Vec::new();
        if has_sret {
            wasm_params.push(ValType::I32);
        }

        let mut params = Vec::new();
        for param_ty in receiver_type.into_iter().chain(sig.params.iter().copied()) {
            let layout = self.layout.layout_of(param_ty)?;
            let by_ptr = layout.is_aggregate();
            let wasm_type = val_type_for_layout(layout);
            if let Some(vt) = wasm_type {
                wasm_params.push(vt);
            }
            params.push(WasmParamInfo {
                type_id: param_ty,
                layout,
                wasm_type,
                by_ptr,
            });
        }

        let wasm_results = return_wasm_type.into_iter().collect();
        Ok(WasmRoutineSig {
            has_sret,
            return_layout,
            return_wasm_type,
            recover_layout,
            params,
            wasm_func_type: FuncType {
                params: wasm_params,
                results: wasm_results,
            },
        })
    }

    pub fn thunk_sig_for_type(
        &mut self,
        sig: &LoweredRoutineType,
    ) -> BackendResult<(WasmRoutineSig, FuncType)> {
        let base = self.compute_sig_from_type(None, sig)?;
        let mut thunk_params = Vec::with_capacity(base.wasm_func_type.params.len() + 1);
        if base.has_sret {
            thunk_params.push(ValType::I32);
            thunk_params.push(ValType::I32); // env_ptr
            thunk_params.extend_from_slice(&base.wasm_func_type.params[1..]);
        } else {
            thunk_params.push(ValType::I32); // env_ptr
            thunk_params.extend_from_slice(&base.wasm_func_type.params);
        }
        let ft = FuncType {
            params: thunk_params,
            results: base.wasm_func_type.results.clone(),
        };
        Ok((base, ft))
    }

    pub fn ensure_routine_thunk(&mut self, rid: LoweredRoutineId) -> BackendResult<u32> {
        if let Some(&(table_idx, _)) = self.routine_thunks.get(&rid) {
            return Ok(table_idx);
        }
        let routine = self.routine(rid)?;
        let sig_id = routine.signature.ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine '{}' missing signature for thunk", routine.name),
            )
        })?;
        let resolved = self.layout.resolve_type_id(sig_id)?;
        let sig = match self.workspace.type_table().get(resolved) {
            Some(LoweredType::Routine(s)) => s.clone(),
            _ => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "routine thunk signature is not a routine type",
                ));
            }
        };
        let (_, thunk_ft) = self.thunk_sig_for_type(&sig)?;
        let type_idx = self.builder.intern_type(thunk_ft);
        let func_idx = self.builder.reserve_func(type_idx);
        let table_idx = self.builder.add_table_entry(func_idx);
        self.routine_thunks.insert(rid, (table_idx, func_idx));
        self.thunk_order.push(rid);
        Ok(table_idx)
    }

    pub fn ensure_browser_helper(&mut self, kind: BrowserHelperKind) -> u32 {
        if let Some(&fidx) = self.browser_helpers.get(&kind) {
            return fidx;
        }
        let ft = match kind {
            BrowserHelperKind::Resize => FuncType {
                params: vec![ValType::I64],
                results: vec![ValType::I32],
            },
            BrowserHelperKind::Len | BrowserHelperKind::Pages => FuncType {
                params: vec![],
                results: vec![ValType::I64],
            },
            BrowserHelperKind::Get => FuncType {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            },
            BrowserHelperKind::Put => FuncType {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I32],
            },
        };
        let type_idx = self.builder.intern_type(ft);
        let fidx = self.builder.reserve_func(type_idx);
        self.browser_helpers.insert(kind, fidx);
        fidx
    }

    pub fn queue_cmp_type(&mut self, type_id: LoweredTypeId) -> BackendResult<u32> {
        let key = self.layout.resolve_preserve_decl(type_id)?;
        if let Some(&fidx) = self.cmp_funcs.get(&key) {
            return Ok(fidx);
        }
        let ft = FuncType {
            params: vec![ValType::I32, ValType::I32],
            results: vec![ValType::I32],
        };
        let type_idx = self.builder.intern_type(ft);
        let fidx = self.builder.reserve_func(type_idx);
        self.cmp_funcs.insert(key, fidx);
        self.pending_cmp_types.push((key, fidx));
        Ok(fidx)
    }

    pub fn routine(&self, id: LoweredRoutineId) -> BackendResult<&'a LoweredRoutine> {
        self.routines.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine {:?} is missing from workspace", id),
            )
        })
    }

    pub fn routine_func_idx(&self, id: LoweredRoutineId) -> BackendResult<u32> {
        self.routine_funcs.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine {:?} was not reserved in wasm module", id),
            )
        })
    }

    pub fn routine_sig(&self, id: LoweredRoutineId) -> BackendResult<WasmRoutineSig> {
        self.routine_sigs.get(&id).cloned().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine {:?} signature missing in wasm module", id),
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

    pub fn global_addr(&self, id: LoweredGlobalId) -> BackendResult<u32> {
        self.global_addrs.get(&id).copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("global {:?} has no assigned wasm linear address", id),
            )
        })
    }

    pub fn peel_borrowed(&self, mut type_id: LoweredTypeId) -> BackendResult<LoweredTypeId> {
        loop {
            let resolved = self.layout.resolve_type_id(type_id)?;
            match self.workspace.type_table().get(resolved) {
                Some(LoweredType::Borrowed { inner, .. }) => type_id = *inner,
                _ => return Ok(resolved),
            }
        }
    }

    pub fn peel_borrowed_preserve_named(&self, mut type_id: LoweredTypeId) -> LoweredTypeId {
        loop {
            let Ok(resolved) = self.layout.resolve_type_id(type_id) else {
                return type_id;
            };
            match self.workspace.type_table().get(resolved) {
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

fn emit_abi_version(ctx: &mut WasmModuleContext<'_>) {
    let mut b = WasmBody::new(0);
    b.i32_const(1);
    ctx.builder.define_func_body(FUNC_ABI_VERSION, b.finish());
}

fn emit_dispatch(ctx: &mut WasmModuleContext<'_>, entry_id: LoweredRoutineId) -> BackendResult<()> {
    let entry_fidx = ctx.routine_func_idx(entry_id)?;
    let mut b = WasmBody::new(4);
    // Reset shadow stack pointer on entry so traps in prior calls never leak stack space.
    b.i32_const(STACK_BYTES as i32);
    b.global_set(GLOBAL_SP);
    // Initialize globals once per module instance.
    b.global_get(GLOBAL_INITED);
    b.i32_eqz();
    b.if_block(BlockType::Empty);
    b.call(FUNC_INIT_GLOBALS);
    b.i32_const(1);
    b.global_set(GLOBAL_INITED);
    b.end();
    // Forward (op, a, b, c) to FOL entry routine.
    b.local_get(0);
    b.local_get(1);
    b.local_get(2);
    b.local_get(3);
    b.call(entry_fidx);
    ctx.builder.define_func_body(FUNC_DISPATCH, b.finish());
    Ok(())
}

fn emit_memcpy_helper(ctx: &mut WasmModuleContext<'_>) {
    // Params: 0 = dst (i32), 1 = src (i32), 2 = len (i32)
    let mut b = WasmBody::new(3);
    b.local_get(0);
    b.local_get(1);
    b.i32_eq();
    b.if_block(BlockType::Empty);
    b.ret();
    b.end();

    b.block(BlockType::Empty);
    b.loop_block(BlockType::Empty);
    b.local_get(2);
    b.i32_const(8);
    b.i32_lt_u();
    b.br_if(1);
    b.local_get(0);
    b.local_get(1);
    b.i64_load(0);
    b.i64_store(0);
    b.local_get(0);
    b.i32_const(8);
    b.i32_add();
    b.local_set(0);
    b.local_get(1);
    b.i32_const(8);
    b.i32_add();
    b.local_set(1);
    b.local_get(2);
    b.i32_const(8);
    b.i32_sub();
    b.local_set(2);
    b.br(0);
    b.end();
    b.end();

    b.block(BlockType::Empty);
    b.loop_block(BlockType::Empty);
    b.local_get(2);
    b.i32_eqz();
    b.br_if(1);
    b.local_get(0);
    b.local_get(1);
    b.i32_load8_u(0);
    b.i32_store8(0);
    b.local_get(0);
    b.i32_const(1);
    b.i32_add();
    b.local_set(0);
    b.local_get(1);
    b.i32_const(1);
    b.i32_add();
    b.local_set(1);
    b.local_get(2);
    b.i32_const(1);
    b.i32_sub();
    b.local_set(2);
    b.br(0);
    b.end();
    b.end();

    ctx.builder.define_func_body(FUNC_MEMCPY, b.finish());
}

fn emit_memzero_helper(ctx: &mut WasmModuleContext<'_>) {
    // Params: 0 = dst (i32), 1 = len (i32)
    let mut b = WasmBody::new(2);
    b.block(BlockType::Empty);
    b.loop_block(BlockType::Empty);
    b.local_get(1);
    b.i32_const(8);
    b.i32_lt_u();
    b.br_if(1);
    b.local_get(0);
    b.i64_const(0);
    b.i64_store(0);
    b.local_get(0);
    b.i32_const(8);
    b.i32_add();
    b.local_set(0);
    b.local_get(1);
    b.i32_const(8);
    b.i32_sub();
    b.local_set(1);
    b.br(0);
    b.end();
    b.end();

    b.block(BlockType::Empty);
    b.loop_block(BlockType::Empty);
    b.local_get(1);
    b.i32_eqz();
    b.br_if(1);
    b.local_get(0);
    b.i32_const(0);
    b.i32_store8(0);
    b.local_get(0);
    b.i32_const(1);
    b.i32_add();
    b.local_set(0);
    b.local_get(1);
    b.i32_const(1);
    b.i32_sub();
    b.local_set(1);
    b.br(0);
    b.end();
    b.end();

    ctx.builder.define_func_body(FUNC_MEMZERO, b.finish());
}

fn emit_all_thunks(ctx: &mut WasmModuleContext<'_>) -> BackendResult<()> {
    let order = ctx.thunk_order.clone();
    for rid in order {
        let (_, thunk_fidx) = ctx.routine_thunks[&rid];
        let target_fidx = ctx.routine_func_idx(rid)?;
        let sig = ctx.routine_sig(rid)?;
        let param_count = sig.wasm_func_type.params.len() as u32 + 1;
        let mut b = WasmBody::new(param_count);
        if sig.has_sret {
            b.local_get(0);
            for i in 2..param_count {
                b.local_get(i);
            }
        } else {
            for i in 1..param_count {
                b.local_get(i);
            }
        }
        b.call(target_fidx);
        ctx.builder.define_func_body(thunk_fidx, b.finish());
    }
    Ok(())
}

fn emit_all_browser_helpers(ctx: &mut WasmModuleContext<'_>) -> BackendResult<()> {
    let arena_base = ctx.arena_base as i32;
    let helpers: Vec<(BrowserHelperKind, u32)> =
        ctx.browser_helpers.iter().map(|(&k, &v)| (k, v)).collect();
    for (kind, fidx) in helpers {
        let body = match kind {
            BrowserHelperKind::Pages => {
                let mut b = WasmBody::new(0);
                b.memory_size();
                b.i64_extend_i32_u();
                b.finish()
            }
            BrowserHelperKind::Len => {
                let mut b = WasmBody::new(0);
                b.global_get(GLOBAL_ARENA_WORDS);
                b.i64_extend_i32_u();
                b.finish()
            }
            BrowserHelperKind::Get => {
                // Params: 0 = index (i64), 1 = fallback (i64)
                let mut b = WasmBody::new(2);
                b.local_get(0);
                b.global_get(GLOBAL_ARENA_WORDS);
                b.i64_extend_i32_u();
                b.i64_lt_u();
                b.if_block(BlockType::Val(ValType::I64));
                b.local_get(0);
                b.i32_wrap_i64();
                b.i32_const(3);
                b.i32_shl();
                b.i32_const(arena_base);
                b.i32_add();
                b.i64_load(0);
                b.else_block();
                b.local_get(1);
                b.end();
                b.finish()
            }
            BrowserHelperKind::Put => {
                // Params: 0 = index (i64), 1 = value (i64) -> i32 (bool)
                let mut b = WasmBody::new(2);
                b.local_get(0);
                b.global_get(GLOBAL_ARENA_WORDS);
                b.i64_extend_i32_u();
                b.i64_lt_u();
                b.if_block(BlockType::Val(ValType::I32));
                b.local_get(0);
                b.i32_wrap_i64();
                b.i32_const(3);
                b.i32_shl();
                b.i32_const(arena_base);
                b.i32_add();
                b.local_get(1);
                b.i64_store(0);
                b.i32_const(1);
                b.else_block();
                b.i32_const(0);
                b.end();
                b.finish()
            }
            BrowserHelperKind::Resize => {
                // Param: 0 = count (i64) -> i32 (bool)
                let mut b = WasmBody::new(1);
                let new_count = b.add_local(ValType::I32);
                let desired_pages = b.add_local(ValType::I32);
                let current_pages = b.add_local(ValType::I32);
                let old_words = b.add_local(ValType::I32);
                let idx = b.add_local(ValType::I32);

                b.local_get(0);
                b.i64_const(ARENA_WORDS as i64);
                b.i64_gt_u();
                b.if_block(BlockType::Empty);
                b.i32_const(0);
                b.ret();
                b.end();

                b.local_get(0);
                b.i32_wrap_i64();
                b.local_tee(new_count);
                b.i32_const(3);
                b.i32_shl();
                b.i32_const(arena_base);
                b.i32_add();
                b.i32_const((PAGE_BYTES - 1) as i32);
                b.i32_add();
                b.i32_const(16);
                b.i32_shr_u();
                b.local_tee(desired_pages);
                b.memory_size();
                b.local_tee(current_pages);
                b.i32_gt_u();
                b.if_block(BlockType::Empty);
                b.local_get(desired_pages);
                b.local_get(current_pages);
                b.i32_sub();
                b.memory_grow();
                b.i32_const(-1);
                b.i32_eq();
                b.if_block(BlockType::Empty);
                b.i32_const(0);
                b.ret();
                b.end();
                b.end();

                b.global_get(GLOBAL_ARENA_WORDS);
                b.local_set(old_words);
                b.local_get(new_count);
                b.local_set(idx);
                b.block(BlockType::Empty);
                b.loop_block(BlockType::Empty);
                b.local_get(idx);
                b.local_get(old_words);
                b.i32_ge_u();
                b.br_if(1);
                b.local_get(idx);
                b.i32_const(3);
                b.i32_shl();
                b.i32_const(arena_base);
                b.i32_add();
                b.i64_const(0);
                b.i64_store(0);
                b.local_get(idx);
                b.i32_const(1);
                b.i32_add();
                b.local_set(idx);
                b.br(0);
                b.end();
                b.end();

                b.local_get(new_count);
                b.global_set(GLOBAL_ARENA_WORDS);
                b.i32_const(1);
                b.finish()
            }
        };
        ctx.builder.define_func_body(fidx, body);
    }
    Ok(())
}

fn emit_init_globals(ctx: &mut WasmModuleContext<'_>) -> BackendResult<()> {
    let order = topo_sort_globals(ctx)?;
    let mut b = WasmBody::new(0);

    // Ensure linear memory covers static globals if they exceed INITIAL_PAGES.
    let needed_pages = (ctx.data_end as u64).div_ceil(PAGE_BYTES as u64) as u32;
    if needed_pages > INITIAL_PAGES {
        b.i32_const((needed_pages - INITIAL_PAGES) as i32);
        b.memory_grow();
        b.i32_const(-1);
        b.i32_eq();
        b.if_block(BlockType::Empty);
        b.unreachable();
        b.end();
    }

    for gid in order {
        let global = ctx.global(gid)?;
        let Some(init) = global.initializer.clone() else {
            continue;
        };
        let global_ty = global.type_id;
        let layout = ctx.layout.layout_of(global_ty)?;
        let dst_addr = ctx.global_addr(gid)?;

        match init {
            LoweredGlobalInit::Operand(op) => {
                emit_store_global_operand(ctx, &mut b, &op, global_ty, layout, dst_addr)?;
            }
            LoweredGlobalInit::Record { fields } => {
                let rec = ctx.layout.record_layout(global_ty)?;
                b.i32_const(dst_addr as i32);
                b.i32_const(rec.size as i32);
                b.call(FUNC_MEMZERO);
                for (field_name, op) in fields {
                    let field = rec.field(&field_name).ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("record global missing field '{field_name}'"),
                        )
                    })?;
                    emit_store_global_operand(
                        ctx,
                        &mut b,
                        &op,
                        field.type_id,
                        field.layout,
                        dst_addr + field.offset as u32,
                    )?;
                }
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
                let src_addr = ctx.global_addr(src_gid)?;
                b.i32_const(dst_addr as i32);
                b.i32_const(src_addr as i32);
                b.i32_const(layout.size as i32);
                b.call(FUNC_MEMCPY);
            }
            LoweredGlobalInit::Relation { .. } => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "relation global initializer is unsupported on wasm32",
                ));
            }
        }
    }

    ctx.builder.define_func_body(FUNC_INIT_GLOBALS, b.finish());
    Ok(())
}

fn emit_store_global_operand(
    ctx: &mut WasmModuleContext<'_>,
    b: &mut WasmBody,
    op: &LoweredOperand,
    target_ty: LoweredTypeId,
    layout: TypeLayout,
    dst_addr: u32,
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
            b.i32_const(dst_addr as i32);
            b.i32_const(shell.size as i32);
            b.call(FUNC_MEMZERO);
            return Ok(());
        }
        if let LoweredOperand::Global(src_gid) = op {
            let src_ty = ctx.global(*src_gid)?.type_id;
            if ctx.layout.resolve_type_id(src_ty)? == resolved {
                let src_addr = ctx.global_addr(*src_gid)?;
                b.i32_const(dst_addr as i32);
                b.i32_const(src_addr as i32);
                b.i32_const(shell.size as i32);
                b.call(FUNC_MEMCPY);
                return Ok(());
            }
        }
        b.i32_const(dst_addr as i32);
        b.i32_const(shell.size as i32);
        b.call(FUNC_MEMZERO);
        b.i32_const(dst_addr as i32);
        b.i32_const(1);
        b.i32_store8(0);
        if let Some(inner_ty) = inner_opt {
            let inner_layout = ctx.layout.layout_of(inner_ty)?;
            emit_store_global_operand(
                ctx,
                b,
                op,
                inner_ty,
                inner_layout,
                dst_addr + shell.payload_offset as u32,
            )?;
        }
        return Ok(());
    }
    match op {
        LoweredOperand::Int(v) => {
            emit_store_const_i64_sized(b, dst_addr, *v as i64, layout.size);
        }
        LoweredOperand::UInt(v) => {
            emit_store_const_i64_sized(b, dst_addr, *v as i64, layout.size);
        }
        LoweredOperand::Bool(v) => {
            b.i32_const(dst_addr as i32);
            b.i32_const(i32::from(*v));
            b.i32_store8(0);
        }
        LoweredOperand::Char(c) => {
            b.i32_const(dst_addr as i32);
            b.i32_const(*c as i32);
            b.i32_store(0);
        }
        LoweredOperand::Float(bits) => match layout.class {
            ValueClass::Float { bits: 32 } => {
                let f32_bits = (f64::from_bits(*bits) as f32).to_bits();
                b.i32_const(dst_addr as i32);
                b.f32_const_bits(f32_bits);
                b.f32_store(0);
            }
            _ => {
                b.i32_const(dst_addr as i32);
                b.f64_const_bits(*bits);
                b.f64_store(0);
            }
        },
        LoweredOperand::Nil => {
            b.i32_const(dst_addr as i32);
            b.i32_const(layout.size as i32);
            b.call(FUNC_MEMZERO);
        }
        LoweredOperand::Global(src_gid) => {
            let src_addr = ctx.global_addr(*src_gid)?;
            b.i32_const(dst_addr as i32);
            b.i32_const(src_addr as i32);
            b.i32_const(layout.size as i32);
            b.call(FUNC_MEMCPY);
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

fn emit_store_const_i64_sized(b: &mut WasmBody, addr: u32, val: i64, size: u64) {
    b.i32_const(addr as i32);
    match size {
        1 => {
            b.i32_const(val as i32);
            b.i32_store8(0);
        }
        2 => {
            b.i32_const(val as i32);
            b.i32_store16(0);
        }
        4 => {
            b.i32_const(val as i32);
            b.i32_store(0);
        }
        _ => {
            b.i64_const(val);
            b.i64_store(0);
        }
    }
}

fn topo_sort_globals(ctx: &WasmModuleContext<'_>) -> BackendResult<Vec<LoweredGlobalId>> {
    let mut visited = HashSet::new();
    let mut order = Vec::new();

    fn visit(
        ctx: &WasmModuleContext<'_>,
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
            Some(LoweredGlobalInit::Record { fields }) => {
                for (_, op) in fields {
                    if let LoweredOperand::Global(dep) = op {
                        visit(ctx, *dep, visited, order)?;
                    }
                }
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
