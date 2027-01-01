//! Resolving a build artifact's exports into a `ResolvedAbiSurface` for one
//! target.

use crate::session::BackendSession;
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_abi::ResolvedAbiSurface;
use fol_lower::abi::{project_surface, ExportSet};

/// Build the surface for one artifact's allowlist.
pub fn resolve_surface(
    session: &BackendSession,
    artifact: &str,
    set: &ExportSet,
    target: fol_types::ResolvedTarget,
) -> BackendResult<ResolvedAbiSurface> {
    let template = project_surface(session.workspace(), set).map_err(|problems| {
        // Every rejection, not just the first: one build round should show a
        // caller everything that has to change.
        let detail: Vec<String> = problems.iter().map(|one| format!("  {one}")).collect();
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "the ABI export surface is not projectable:\n{}",
                detail.join("\n")
            ),
        )
    })?;
    let surface = ResolvedAbiSurface {
        artifact: artifact.to_string(),
        major: set.major,
        minor: set.minor,
        interface: template.resolve(target),
    };
    if surface.interface.target.supports_freestanding_c_archive() {
        validate_freestanding_surface(&surface)?;
    }
    Ok(surface)
}

fn validate_freestanding_surface(surface: &ResolvedAbiSurface) -> BackendResult<()> {
    use fol_abi::AbiType;
    for (_, ty) in surface.interface.types.iter() {
        let portable = match ty {
            AbiType::Scalar(_) | AbiType::Void => true,
            AbiType::Record {
                align: None,
                fields,
                ..
            } => !fields.is_empty(),
            _ => false,
        };
        if !portable {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "freestanding C export does not support ABI type '{}'",
                    ty.kind_name()
                ),
            ));
        }
    }
    Ok(())
}
