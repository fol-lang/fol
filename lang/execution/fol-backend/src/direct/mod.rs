//! Machine code generation and linking.

mod ar;
pub(crate) mod board;
pub(crate) mod c_archive;
pub mod eligibility;
mod hosted;
pub mod layout;
pub mod link;
pub mod opt;
pub(crate) mod portable;
mod postfix;
pub mod regalloc;
mod relations;
pub mod riscv64;
pub mod routine_driver;
pub mod runtime_archive;
mod slots;
pub(crate) mod thumb;
pub mod translate;
mod unset;
mod values;
pub mod wasm;
pub mod wasm32;
mod wide;
pub mod x86_64;

#[cfg(test)]
mod program_tests;
#[cfg(test)]
mod tests;

pub use eligibility::{
    check_direct_eligibility, check_riscv64_object_entry_eligibility,
    check_wasm32_direct_eligibility, is_supported_runtime_hook, DirectEligibilityPlan,
    DirectIneligibleReason, SUPPORTED_RUNTIME_HOOKS,
};
pub use layout::{
    align_up, checked_align_up, EntryLayout, EntryVariantLayout, FieldOffset, FrameLayout,
    LayoutCache, ParamAbi, ParamLoc, RecordLayout, RecoverLayout, ReturnLoc, RoutineAbi,
    ShellLayout, TypeLayout, ValueClass,
};
pub use link::link_direct_dev_binary;
pub use riscv64::emit_riscv64_object;
pub use runtime_archive::{cached_runtime_archive, RUNTIME_ARCHIVE_NAME};
pub use wasm32::{emit_direct_browser_wasm_module, emit_wasm32_module};
pub use x86_64::emit_native_object;

use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use std::path::Path;

const _: () = assert!(
    asma::contract::ASMA_SCHEMA_VERSION == 1,
    "fol-backend expects asma contract schema version 1"
);

/// Compiles a workspace into the product its configuration asks for.
pub fn emit_backend_artifact(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    if let Some(board) = config.board() {
        crate::progress::notify(crate::BackendProgressEvent::Codegen);
        return board::emit_board_image(session, config, board, output_root);
    }
    if config.machine_target.execution() == fol_types::TargetExecution::BrowserWasm {
        crate::progress::notify(crate::BackendProgressEvent::Codegen);
        wasm32::module::validate_config(config)?;
        let plan = check_wasm32_direct_eligibility(session, config).map_err(refusal)?;
        return emit_direct_browser_wasm_module(session, config, output_root, &plan);
    }
    if config.machine_target.supports_freestanding_c_archive() {
        return c_archive::emit_c_archive(session, config, output_root);
    }
    emit_direct_dev_binary(session, config, output_root)
}

fn refusal(reason: DirectIneligibleReason) -> BackendError {
    BackendError::new(BackendErrorKind::Unsupported, reason.to_string())
}

pub fn emit_direct_dev_binary(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    let plan = check_direct_eligibility(session, config).map_err(refusal)?;
    emit_direct_dev_binary_with_plan(session, config, output_root, &plan)
}

pub fn emit_direct_dev_binary_with_plan(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    plan: &DirectEligibilityPlan,
) -> BackendResult<BackendArtifact> {
    crate::progress::notify(crate::BackendProgressEvent::Codegen);
    if config.machine_target.arch() == fol_types::TargetArch::Wasm {
        return wasm::product::emit(session, config, output_root, plan);
    }
    let obj_bytes = match config.machine_target.arch() {
        _ if !plan.is_pure => emit_native_object(session, config, plan)?,
        fol_types::TargetArch::Riscv64Gc => emit_riscv64_object(session, config, plan)?,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("architecture {:?} is not supported", other),
            ));
        }
    };
    link_direct_dev_binary(session, config, output_root, plan, &obj_bytes)
}
