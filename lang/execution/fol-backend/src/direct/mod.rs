//! Direct native development backend modules.

pub mod aarch64;
pub mod eligibility;
pub mod layout;
pub mod link;
pub mod opt;
pub mod regalloc;
pub mod riscv64;
pub mod runtime_archive;
pub mod wasm32;
pub mod x86_64;

#[cfg(test)]
mod tests;

pub use aarch64::emit_aarch64_object;
pub use eligibility::{
    check_aarch64_object_entry_eligibility, check_direct_eligibility,
    check_riscv64_object_entry_eligibility, check_wasm32_direct_eligibility,
    is_supported_runtime_hook, DirectEligibilityPlan, DirectIneligibleReason,
    SUPPORTED_RUNTIME_HOOKS,
};
pub use layout::{
    align_up, checked_align_up, EntryLayout, EntryVariantLayout, FieldOffset, FrameLayout,
    LayoutCache, ParamAbi, ParamLoc, RecordLayout, RecoverLayout, ReturnLoc, RoutineAbi,
    ShellLayout, TypeLayout, ValueClass,
};
pub use link::link_direct_dev_binary;
pub use riscv64::emit_riscv64_object;
pub use runtime_archive::{
    cached_direct_runtime_archive, cached_direct_runtime_archive_from_source,
    cached_direct_static_runtime_archive, direct_runtime_cache_key, direct_runtime_domain,
    DIRECT_RUNTIME_ARCHIVE_NAME, DIRECT_RUNTIME_STATIC_ARCHIVE_NAME,
};
pub use wasm32::{emit_direct_browser_wasm_module, emit_wasm32_module};
pub use x86_64::emit_x86_64_object;

use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use std::path::Path;

pub fn emit_direct_dev_binary(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    let plan = check_direct_eligibility(session, config)
        .map_err(|reason| BackendError::new(BackendErrorKind::Unsupported, reason.to_string()))?;
    emit_direct_dev_binary_with_plan(session, config, output_root, &plan)
}

pub fn emit_direct_dev_binary_with_plan(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    plan: &DirectEligibilityPlan,
) -> BackendResult<BackendArtifact> {
    crate::progress::notify(crate::BackendProgressEvent::Codegen);
    let obj_bytes = match config.machine_target.arch() {
        fol_types::TargetArch::X86_64 => emit_x86_64_object(session, config, plan)?,
        fol_types::TargetArch::Aarch64 => emit_aarch64_object(session, config, plan)?,
        fol_types::TargetArch::Riscv64Gc => emit_riscv64_object(session, config, plan)?,
        other => {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!("direct backend does not support architecture {:?}", other),
            ));
        }
    };
    link_direct_dev_binary(session, config, output_root, plan, &obj_bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectBackendPreference {
    Auto,
    Direct,
    Rust,
}

impl DirectBackendPreference {
    pub fn from_env() -> Self {
        let raw = std::env::var("FOL_BACKEND").ok();
        Self::parse(raw.as_deref())
    }

    pub fn parse(raw: Option<&str>) -> Self {
        let Some(value) = raw else {
            return Self::Auto;
        };
        match value.trim().to_ascii_lowercase().as_str() {
            "direct" => Self::Direct,
            "rust" => Self::Rust,
            "" | "auto" => Self::Auto,
            _ => Self::Auto,
        }
    }
}

#[cfg(test)]
mod preference_tests {
    use super::DirectBackendPreference;

    #[test]
    fn backend_preference_parses_env_values() {
        assert_eq!(
            DirectBackendPreference::parse(None),
            DirectBackendPreference::Auto
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("")),
            DirectBackendPreference::Auto
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("auto")),
            DirectBackendPreference::Auto
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("direct")),
            DirectBackendPreference::Direct
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("  DIRECT  ")),
            DirectBackendPreference::Direct
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("rust")),
            DirectBackendPreference::Rust
        );
        assert_eq!(
            DirectBackendPreference::parse(Some("unknown")),
            DirectBackendPreference::Auto
        );
    }
}
