//! Static C libraries for targets without an operating system.

use super::ar::{self, Member};
use super::portable::{io_failure, validate_workspace, PortableEnvironment, Staging};
use super::thumb;
use crate::{
    BackendArtifact, BackendBuildProfile, BackendConfig, BackendError, BackendErrorKind,
    BackendFolModel, BackendMode, BackendResult, BackendSession,
};
use fol_build::{
    artifact::BuildArtifactFolModel,
    option::BuildOptimizeMode,
    plan::{OutputRole, ResolvedArtifactKind, ResolvedArtifactPlan},
};
use std::fs;
use std::path::Path;

pub(crate) fn refuse(message: &str) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("freestanding C archive {message}"),
    )
}

pub(crate) fn validate_config(config: &BackendConfig) -> BackendResult<&ResolvedArtifactPlan> {
    let plan = config
        .artifact_plan
        .as_ref()
        .ok_or_else(|| refuse("requires a resolved build artifact"))?;
    if !config.machine_target.supports_freestanding_c_archive()
        || plan.target != config.machine_target
        || plan.board.is_some()
        || plan.kind != ResolvedArtifactKind::StaticLibrary
        || plan.fol_model != BuildArtifactFolModel::Core
        || config.fol_model != BackendFolModel::Core
        || !matches!(
            plan.optimize,
            BuildOptimizeMode::Debug | BuildOptimizeMode::ReleaseSafe
        )
        || (plan.optimize == BuildOptimizeMode::Debug)
            != (config.build_profile == BackendBuildProfile::Debug)
    {
        return Err(refuse(
            "requires a board-independent core static library with debug or release-safe",
        ));
    }
    if config
        .abi_exports
        .as_ref()
        .is_none_or(|request| request.exports.is_empty())
    {
        return Err(refuse("requires an explicit C export allowlist"));
    }
    if !config.sanitizers.is_empty()
        || !plan.link_plan.linked_artifacts.is_empty()
        || !plan.link_plan.directives.is_empty()
        || !plan.link_plan.propagated_interface.is_empty()
        || !plan.native_attachments.include_paths.is_empty()
        || !plan.native_attachments.library_paths.is_empty()
        || !plan.native_attachments.link_inputs.is_empty()
        || !plan.native_attachments.asm_sources.is_empty()
        || config.native_link_plan.as_ref().is_some_and(|plan| {
            !plan.atoms.is_empty() || !plan.search_paths.is_empty() || plan.soname.is_some()
        })
    {
        return Err(refuse(
            "does not support unmanaged native inputs or sanitizers",
        ));
    }
    Ok(plan)
}

/// The library's file name, once the artifact is known to have a safe one.
pub(crate) fn archive_name(plan: &ResolvedArtifactPlan) -> BackendResult<String> {
    let archive_name = plan.target.archive_file_name(&plan.name);
    if plan
        .output_for(OutputRole::StaticArchive)
        .map(|output| &output.relative_path)
        != Some(&archive_name)
        || !plan
            .name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.'))
        || matches!(plan.name.as_str(), "" | "." | "..")
    {
        return Err(refuse("requires a safe artifact-scoped archive name"));
    }
    Ok(archive_name)
}

/// Compiles the exported routines into a static library.
pub(crate) fn emit_c_archive(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    if config.mode != BackendMode::BuildArtifact {
        return Err(refuse("requires backend build-artifact mode"));
    }
    let plan = validate_config(config)?;
    let archive_name = archive_name(plan)?;
    let imports = config.linked_imports.as_deref();
    if imports.is_some_and(|set| set.smoke_symbol.is_some() || set.bundled_archive.is_none()) {
        return Err(refuse("requires a checked bundled static provider"));
    }
    validate_workspace(
        session,
        PortableEnvironment::CArchive {
            certified_import: imports.is_some(),
        },
    )?;
    let request = config
        .abi_exports
        .as_ref()
        .ok_or_else(|| refuse("requires an explicit C export allowlist"))?;
    let surface = crate::abi::surface::resolve_surface(
        session,
        &plan.name,
        request.major,
        request.minor,
        &request.exports,
        config.machine_target.clone(),
    )?;
    let eligible = super::eligibility::check_c_archive_eligibility(session, config, &surface)
        .map_err(|reason| refuse(&format!("is not possible: {reason}")))?;
    crate::progress::notify(crate::BackendProgressEvent::Codegen);

    let module =
        super::wasm32::emit_native_library(session, config, &eligible, &surface.interface)?;
    let fail = |error: String| refuse(&error);
    let mut program = thumb::compile_program(module, false).map_err(fail)?;
    let roots = program.roots.clone();
    program.keep_reachable(&roots.iter().map(String::as_str).collect::<Vec<_>>());
    crate::progress::notify(crate::BackendProgressEvent::ArchiveLink {
        target: config.machine_target.rust_target_triple().to_string(),
    });
    let mut members = vec![Member {
        name: format!("{}.o", plan.name),
        bytes: thumb::write_object(program).map_err(fail)?,
    }];
    if let Some((provider, expected)) = imports.and_then(|set| set.bundled_archive.as_ref()) {
        let bytes = fs::read(provider).map_err(|error| io_failure("read", provider, error))?;
        if fol_abi::sha256(&bytes) != *expected {
            return Err(refuse("provider bytes changed after ABI certification"));
        }
        members.extend(ar::read(&bytes).map_err(|error| refuse(&format!("provider {error}")))?);
    }
    let archive = ar::write(&members).map_err(fail)?;

    let mut identity =
        fol_build::plan::identity::canonical_rendering(plan, &Default::default()).into_bytes();
    identity.extend(fol_abi::sha256(&archive));
    let root = output_root
        .join("c-archive")
        .join(plan.target.as_str())
        .join(plan.optimize.as_str())
        .join(&plan.name);
    fs::create_dir_all(&root).map_err(|error| io_failure("create", &root, error))?;
    let stage = Staging::new(&output_root.join("fol-backend"), false)?;
    let staged = stage.path.join(&archive_name);
    fs::write(&staged, &archive).map_err(|error| io_failure("write", &staged, error))?;
    let published = root.join(fol_abi::sha256_hex(&identity));
    let binary = published.join(archive_name);
    if let Err(error) = fs::rename(&stage.path, &published) {
        if fs::read(&binary).ok().as_deref() != Some(archive.as_slice()) {
            return Err(io_failure("publish", &published, error));
        }
    }
    Ok(BackendArtifact::CompiledBinary {
        crate_root: String::new(),
        binary_path: binary.display().to_string(),
    })
}
