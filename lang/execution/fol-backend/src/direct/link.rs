//! Native ELF object writing and fast `cc` linking for the direct dev backend.

use super::eligibility::DirectEligibilityPlan;
use super::runtime_archive::cached_direct_runtime_archive;
use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendResult, BackendSession,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static LINK_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn link_direct_dev_binary(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
    plan: &DirectEligibilityPlan,
    object_bytes: &[u8],
) -> BackendResult<BackendArtifact> {
    let paths = crate::emit::prepare_backend_build_paths(output_root)?;
    let direct_dir = PathBuf::from(&paths.build_root).join("direct");
    fs::create_dir_all(&direct_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create direct build dir '{}': {error}",
                direct_dir.display()
            ),
        )
    })?;

    let seq = LINK_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let obj_path = direct_dir.join(format!("fol_direct_{}.{seq}.o", std::process::id()));
    let result = link_direct_dev_binary_inner(
        session,
        config,
        &paths,
        &direct_dir,
        &obj_path,
        seq,
        plan,
        object_bytes,
    );

    if !config.keep_build_dir {
        let _ = fs::remove_file(&obj_path);
        let _ = fs::remove_dir_all(&direct_dir);
    }

    result
}

#[allow(clippy::too_many_arguments)]
fn link_direct_dev_binary_inner(
    session: &BackendSession,
    config: &BackendConfig,
    paths: &crate::BackendBuildPaths,
    direct_dir: &Path,
    obj_path: &Path,
    seq: u64,
    plan: &DirectEligibilityPlan,
    object_bytes: &[u8],
) -> BackendResult<BackendArtifact> {
    fs::write(obj_path, object_bytes).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to write direct object '{}': {error}",
                obj_path.display()
            ),
        )
    })?;

    let runtime_archive = if plan.needs_runtime_archive {
        Some(cached_direct_runtime_archive(
            paths,
            &config.machine_target,
        )?)
    } else {
        None
    };

    let package_name = &session.workspace_identity().crate_dir_name;
    let exe_name = config
        .product_kind()
        .output_file_name(package_name, &config.machine_target);
    let target_dir = config.machine_target.rust_target_directory_name();
    let final_binary_dir = PathBuf::from(&paths.bin_root).join(target_dir);
    fs::create_dir_all(&final_binary_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create target-scoped binary dir '{}': {error}",
                final_binary_dir.display()
            ),
        )
    })?;
    let final_binary = final_binary_dir.join(&exe_name);
    // Stage inside final_binary_dir so atomic rename stays on the same filesystem.
    let staged_binary =
        final_binary_dir.join(format!(".{exe_name}.stage.{}.{seq}", std::process::id()));

    crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
        product: "executable",
        target: config.machine_target.rust_target_triple().to_string(),
    });

    let cc = std::env::var("CC")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "cc".to_string());
    let mut cmd = Command::new(&cc);
    if let Some(flag) = preferred_cc_fast_linker_flag() {
        cmd.arg(flag);
    }
    cmd.arg("-o").arg(&staged_binary).arg(obj_path);
    if let Some(archive) = &runtime_archive {
        cmd.arg(archive);
        if let Some(dir) = archive.parent() {
            cmd.arg("-Xlinker").arg("-rpath").arg("-Xlinker").arg(dir);
        }
        cmd.arg("-lm");
    }

    let output = cmd.output().map_err(|error| {
        let _ = fs::remove_file(&staged_binary);
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!("failed to launch '{cc}' for direct link: {error}"),
        )
    })?;

    if !output.status.success() {
        let _ = fs::remove_file(&staged_binary);
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "direct backend link via '{cc}' failed:\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout).trim(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }

    fs::rename(&staged_binary, &final_binary).map_err(|error| {
        let _ = fs::remove_file(&staged_binary);
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to publish direct binary '{}' as '{}': {error}",
                staged_binary.display(),
                final_binary.display()
            ),
        )
    })?;

    Ok(BackendArtifact::CompiledBinary {
        crate_root: direct_dir.display().to_string(),
        binary_path: final_binary.display().to_string(),
    })
}

fn program_on_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

fn preferred_cc_fast_linker_flag() -> Option<String> {
    if let Ok(explicit) = std::env::var("FOL_LINKER") {
        let trimmed = explicit.trim();
        if trimmed.is_empty() || trimmed == "default" {
            return None;
        }
        return Some(format!("-fuse-ld={trimmed}"));
    }
    static DETECTED: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    let detected = *DETECTED.get_or_init(|| {
        if program_on_path("mold") {
            Some("mold")
        } else if program_on_path("ld.lld") {
            Some("lld")
        } else {
            None
        }
    });
    detected.map(|linker| format!("-fuse-ld={linker}"))
}
