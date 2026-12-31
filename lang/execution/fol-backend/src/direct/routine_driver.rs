//! Programs in which a C driver calls chosen routines of a workspace.
//!
//! Every routine is reached through a function `unsigned char symbol(void *frame)`
//! that takes the arguments from the frame, leaves the result in it and returns
//! zero when the routine faulted, without printing the fault.

use super::eligibility::{check_driven_routines, DirectEligibilityPlan, DirectIneligibleReason};
use super::layout::LayoutCache;
use super::translate::boundary::CShape;
use super::x86_64::abi_export::{compute_call_ctx_layout, emit_inner_call_thunk};
use super::x86_64::emit::{FnBuilder, RDI, RSI};
use super::x86_64::{make_asma_function, ModuleContext};
use crate::{BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession};
use fol_lower::{LoweredRoutineId, LoweredWorkspace};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `unsigned char (void *)`: initializes the program's globals. Its argument is
/// not used, and zero tells that an initializer faulted.
pub const DRIVER_INIT: &str = "__fol_driver_init";
/// `void *(uint64_t size, uint64_t align)`: allocates what routines may own.
pub const DRIVER_ALLOC: &str = "__fol_driver_alloc";
/// `void (void *block, uint64_t size, uint64_t align)`.
pub const DRIVER_FREE: &str = "__fol_driver_free";

/// The function that calls a routine, and the places of values in its frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineCall {
    pub symbol: String,
    /// Frames start at a multiple of sixteen.
    pub frame_size: u64,
    /// The receiver comes first. Loans are addresses, a vector is its address,
    /// length and capacity, and all other values are stored as in C.
    pub param_offsets: Vec<u64>,
    pub result_offset: Option<u64>,
}

/// A workspace and the routines of it that a driver calls.
pub struct RoutineDriver {
    session: BackendSession,
    config: BackendConfig,
    routines: BTreeSet<LoweredRoutineId>,
}

impl RoutineDriver {
    pub fn new(workspace: &LoweredWorkspace, config: BackendConfig) -> BackendResult<Self> {
        let workspace = workspace.monomorphize_all_generics().map_err(|errors| {
            let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
            BackendError::new(BackendErrorKind::Unsupported, errors.join("; "))
        })?;
        Ok(Self {
            session: BackendSession::new(workspace),
            config,
            routines: BTreeSet::new(),
        })
    }

    /// The workspace without generic routines.
    pub fn workspace(&self) -> &LoweredWorkspace {
        self.session.workspace()
    }

    /// Adds routines of any package, or none when one of them does not compile.
    pub fn add<const N: usize>(
        &mut self,
        routines: [LoweredRoutineId; N],
    ) -> Result<[RoutineCall; N], DirectIneligibleReason> {
        self.check(routines.into())?;
        let calls = routines.map(|id| self.call(id));
        if let Some(Err(error)) = calls.iter().find(|call| call.is_err()) {
            return Err(DirectIneligibleReason::new(
                "routine-layout",
                error.to_string(),
            ));
        }
        self.routines.extend(routines);
        Ok(calls.map(|call| call.expect("errors were returned above")))
    }

    fn check(
        &self,
        routines: BTreeSet<LoweredRoutineId>,
    ) -> Result<DirectEligibilityPlan, DirectIneligibleReason> {
        check_driven_routines(self.workspace(), &self.config, routines)
    }

    fn call(&self, id: LoweredRoutineId) -> BackendResult<RoutineCall> {
        let routine = self
            .workspace()
            .packages()
            .find_map(|package| package.routine_decls.get(&id))
            .ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("routine {id:?} is missing from the workspace"),
                )
            })?;
        let abi = LayoutCache::new(self.workspace()).routine_abi(routine)?;
        let frame = compute_call_ctx_layout(&abi)?;
        Ok(RoutineCall {
            symbol: call_symbol(id),
            frame_size: frame.size,
            param_offsets: frame.param_offsets,
            result_offset: frame.ret_offset,
        })
    }

    /// Compiles the added routines, the runtime and a driver written in C11 into
    /// a program inside `directory`.
    pub fn link(&self, driver: &str, directory: &Path) -> BackendResult<PathBuf> {
        let plan = self.check(self.routines.clone()).map_err(|reason| {
            BackendError::new(BackendErrorKind::Unsupported, reason.to_string())
        })?;
        let object = super::emit_native_object(&self.session, &self.config, &plan)?;
        super::link::link_c_driver(
            &self.session,
            &self.config,
            &plan,
            &object,
            driver,
            directory,
        )
    }
}

fn call_symbol(id: LoweredRoutineId) -> String {
    format!("__fol_driver_call_{}", id.0)
}

/// Emits what a driver calls: a function for each routine of the plan, and the
/// ones that prepare globals and memory.
pub(super) fn emit_driver_functions(ctx: &mut ModuleContext<'_>) -> BackendResult<()> {
    let plan = ctx.plan;
    for &id in &plan.abi_exported_routines {
        let abi = ctx.layout.routine_abi(ctx.routine(id)?)?;
        let frame = compute_call_ctx_layout(&abi)?;
        let symbol = call_symbol(id);
        let body = format!("{symbol}_body");
        let thunk =
            emit_inner_call_thunk(None, &body, &ctx.routine_symbol(id)?, &abi, &frame, false);
        ctx.text.functions.push(thunk);
        emit_attempt(ctx, &symbol, &body);
    }

    let init_body = format!("{DRIVER_INIT}_body");
    let mut b = FnBuilder::new(&init_body);
    b.emit_prologue(0);
    if !plan.reachable_globals.is_empty() {
        let init = super::x86_64::entry::emit_init_globals(ctx)?;
        b.call_sym(&init.name);
        ctx.text.functions.push(init);
    }
    b.emit_epilogue(0);
    let function = make_asma_function(init_body.clone(), false, b.items);
    ctx.text.functions.push(function);
    emit_attempt(ctx, DRIVER_INIT, &init_body);

    for (symbol, runtime, params) in [
        (DRIVER_ALLOC, "fol_rt_alloc", 2),
        (DRIVER_FREE, "fol_rt_free", 3),
    ] {
        let mut b = FnBuilder::new(symbol);
        b.jmp_sym(runtime);
        export(ctx, symbol, b, params);
    }
    Ok(())
}

/// Emits a function that runs `body` on its argument and returns zero when it
/// faulted.
fn emit_attempt(ctx: &mut ModuleContext<'_>, symbol: &str, body: &str) {
    let mut b = FnBuilder::new(symbol);
    b.mov_rr(RSI, RDI);
    b.lea_sym(RDI, body);
    b.jmp_sym("fol_rt_logic_attempt");
    export(ctx, symbol, b, 1);
}

fn export(ctx: &mut ModuleContext<'_>, symbol: &str, b: FnBuilder, params: usize) {
    ctx.c_boundary
        .add_entry(symbol, CShape::with_integers(params), true);
    let function = make_asma_function(symbol.to_string(), true, b.items);
    ctx.text.functions.push(function);
}
