//! Builds a debug program from the one before it after edits inside of bodies.

use super::*;
use crate::kept::Program;
use crate::proof::ProofSummary;
use crate::verdicts::Work;
use fol_backend::direct::kept;
use std::path::PathBuf;

/// A program that was built without compiling all of it.
pub(super) struct Changed {
    pub(super) artifact: fol_backend::BackendArtifact,
    pub(super) proofs: ProofSummary,
    /// Where the sources lie.
    pub(super) roots: Vec<PathBuf>,
}

/// The file for the program of a selection if a later build can change it.
pub(super) fn kept_file(
    config: &FrontendConfig,
    backend_config: &fol_backend::BackendConfig,
    standing: Option<&Standing>,
) -> Option<PathBuf> {
    let standing = standing.filter(|_| !config.proof_only && kept::can_keep(backend_config))?;
    Some(standing.beside("code"))
}

/// Brings the program kept in `file` up to date, or returns nothing if all of it
/// has to be built.
pub(super) fn build_changed(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    selection: &FrontendArtifactExecutionSelection,
    backend_config: &fol_backend::BackendConfig,
    output_root: &Path,
    file: &Path,
) -> FrontendResult<Option<Changed>> {
    let Some(program) = Program::read(file) else {
        return Ok(None);
    };
    let Some(edit) = program.edit() else {
        return Ok(None);
    };
    let work = Work {
        plan: edit.bodies.clone(),
        ..Work::default()
    };
    let compiled = compile_member_workspace_targeted_with_proofs(
        workspace,
        config,
        selection,
        false,
        Purpose::Keep(&work),
    );
    let found = work.found.into_inner();
    let (lowered, proofs) = match compiled {
        Ok(compiled) if program.fits(&edit, &found) => compiled,
        Err(error) if program.covers(&edit) => return Err(error),
        _ => return Ok(None),
    };
    let mut backend_config = backend_config.clone();
    if let Some(binding) = &selection.graph_binding {
        let links = fol_package::resolve_link_plan(&binding.graph, binding.artifact_id, &[]);
        backend_config.native_link_plan = links.ok();
    }
    let roots = crate::standing::roots_of(&lowered);
    let session = fol_backend::BackendSession::new(lowered);
    let change = kept::Change {
        code: program.code(),
        routines: &edit.routines,
        line: &|file, line| edit.lines.now(file, line),
    };
    let mut code = None;
    let artifact = run_compile_action(&selection.label, output_root, || {
        let built = kept::emit_changed_program(&session, &backend_config, output_root, &change)?;
        let (artifact, changed) = built.ok_or_else(|| {
            let kind = fol_backend::BackendErrorKind::Unsupported;
            fol_backend::BackendError::new(kind, "more than some routines changed")
        })?;
        code = Some(changed);
        Ok(artifact)
    });
    let (Ok(artifact), Some(code)) = (artifact, code) else {
        return Ok(None);
    };
    announce_selected_artifact(config, selection, backend_config.artifact_plan.as_ref());
    if let Some(now) = program.after(&edit, &found, code) {
        now.write(file);
    }
    fol_stack::free_aside((session, program));
    Ok(Some(Changed {
        artifact,
        proofs,
        roots,
    }))
}

/// Keeps a program whose whole source was compiled for it.
pub(super) fn keep_program(
    work: Work,
    session: &fol_backend::BackendSession,
    code: kept::KeptCode,
    file: &Path,
) {
    let found = work.found.into_inner();
    if let Some(program) = Program::new(&work.plan, &found, session.workspace(), code) {
        program.write(file);
    }
}
