//! What a build program offers to C, checked against the lowered package.

use crate::{FrontendError, FrontendErrorKind, FrontendResult};
use fol_build::graph::BuildArtifact;
use fol_lower::abi::{expand_exports, project_surface, AbiProblem, ExportSet};
use fol_lower::LoweredWorkspace;

/// The routines that an artifact offers to C, each known to have a C form.
pub(super) fn requested_exports(
    lowered: &LoweredWorkspace,
    artifact: &BuildArtifact,
) -> FrontendResult<ExportSet> {
    let refuse = |problems: Vec<AbiProblem>| {
        let lines: Vec<String> = problems.iter().map(|one| format!("  {one}")).collect();
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "'{}' cannot offer this to C:\n{}",
                artifact.name,
                lines.join("\n")
            ),
        )
        .with_diagnostics(&problems)
    };
    let set = expand_exports(lowered, &artifact.name, &artifact.c_surface).map_err(refuse)?;
    project_surface(lowered, &set).map_err(refuse)?;
    Ok(set)
}
