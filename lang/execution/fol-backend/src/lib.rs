//! Backend turning lowered FOL workspaces into programs, libraries, firmware and
//! WebAssembly programs.
//!
//! Runnable output does not imply hosted source capabilities. Public
//! `fol_model` remains `core` or `memo`; an evaluated bundled `standard`
//! dependency selects the backend's effective hosted runtime tier. A
//! host-compatible artifact can run without that dependency, while executing
//! a cross-target artifact requires an external runner.

pub mod abi;
mod config;
pub mod direct;
mod error;
mod identity;
mod link_failure;
mod model;
pub mod progress;
mod session;

#[cfg(test)]
mod testing;

pub const CRATE_NAME: &str = "fol-backend";

pub fn crate_name() -> &'static str {
    CRATE_NAME
}

pub use config::{
    AbiExportRequestSet, BackendBuildProfile, BackendConfig, BackendFolModel, BackendRuntimeTier,
    BackendSanitizer, ResolvedTarget,
};
pub use direct::emit_backend_artifact;
pub use error::{BackendError, BackendErrorKind};
pub use identity::BackendWorkspaceIdentity;
pub use model::{BackendArtifact, BackendBuildPaths, BackendProductKind};
pub use progress::{with_progress_observer, BackendProgressEvent};
pub use session::BackendSession;

pub type BackendResult<T> = Result<T, BackendError>;
