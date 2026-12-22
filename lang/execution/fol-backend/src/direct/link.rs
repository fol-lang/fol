//! Native ELF object writing, archiving, and fast `cc` linking for the direct dev backend.

use super::eligibility::DirectEligibilityPlan;
use super::runtime_archive::cached_direct_runtime_archive;
use crate::{
    BackendArtifact, BackendConfig, BackendError, BackendErrorKind, BackendProductKind,
    BackendResult, BackendSession,
};
use asma::target::TargetSpec;
use fol_build::link_plan::{LinkAtomOrigin, NativeLinkPlan};
use fol_build::native::NativeLinkMode;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static LINK_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn native_link_plan_to_cc_args(
    plan: &NativeLinkPlan,
    product_kind: BackendProductKind,
) -> Vec<OsString> {
    let mut args = Vec::new();
    if product_kind == BackendProductKind::SharedLibrary {
        if let Some(soname) = &plan.soname {
            args.push(OsString::from("-Wl,-soname"));
            args.push(OsString::from(format!("-Wl,{soname}")));
        }
    }
    for path in &plan.search_paths {
        args.push(OsString::from("-L"));
        args.push(OsString::from(path));
    }
    for atom in &plan.atoms {
        match (&atom.origin, &atom.path) {
            (LinkAtomOrigin::SystemLibrary, _) => match atom.mode {
                NativeLinkMode::Dynamic => {
                    args.push(OsString::from(format!("-l{}", atom.name)));
                }
                NativeLinkMode::Static => {
                    args.push(OsString::from("-Wl,-Bstatic"));
                    args.push(OsString::from(format!("-l{}", atom.name)));
                    args.push(OsString::from("-Wl,-Bdynamic"));
                }
            },
            (_, Some(exact_path)) => {
                args.push(OsString::from(exact_path));
            }
            (_, None) => {
                args.push(OsString::from(format!("-l{}", atom.name)));
            }
        }
    }
    args
}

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
        let _ = fs::remove_dir(&direct_dir);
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
    let product_kind = config.product_kind();
    let package_name = &session.workspace_identity().crate_dir_name;
    let output_name = product_kind.output_file_name(package_name, &config.machine_target);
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
    let final_binary = final_binary_dir.join(&output_name);
    let staged_binary =
        final_binary_dir.join(format!(".{output_name}.stage.{}.{seq}", std::process::id()));

    if product_kind == BackendProductKind::Object {
        crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
            product: "object",
            target: config.machine_target.rust_target_triple().to_string(),
        });
        fs::write(&staged_binary, object_bytes).map_err(|error| {
            let _ = fs::remove_file(&staged_binary);
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!(
                    "failed to write direct object '{}': {error}",
                    staged_binary.display()
                ),
            )
        })?;
        fs::rename(&staged_binary, &final_binary).map_err(|error| {
            let _ = fs::remove_file(&staged_binary);
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to publish direct object '{}' as '{}': {error}",
                    staged_binary.display(),
                    final_binary.display()
                ),
            )
        })?;
        return Ok(BackendArtifact::CompiledBinary {
            crate_root: direct_dir.display().to_string(),
            binary_path: final_binary.display().to_string(),
        });
    }

    fs::write(obj_path, object_bytes).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to write direct object '{}': {error}",
                obj_path.display()
            ),
        )
    })?;

    let asm_objects = assemble_standalone_asm_objects(session, config, paths, plan, seq)?;

    if product_kind == BackendProductKind::StaticLibrary {
        crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
            product: "staticlib",
            target: config.machine_target.rust_target_triple().to_string(),
        });
        let _ = fs::remove_file(&staged_binary);
        let ar_bin = resolve_archiver();
        let mut cmd = Command::new(&ar_bin);
        cmd.arg("rcs").arg(&staged_binary).arg(obj_path);
        for asm_obj in &asm_objects {
            cmd.arg(asm_obj);
        }
        let output = cmd.output().map_err(|error| {
            let _ = fs::remove_file(&staged_binary);
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!("failed to launch '{ar_bin}' for direct static archive: {error}"),
            )
        })?;
        if !output.status.success() {
            let _ = fs::remove_file(&staged_binary);
            return Err(BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "direct backend archive via '{ar_bin}' failed:\nstdout:\n{}\nstderr:\n{}",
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
                    "failed to publish direct static library '{}' as '{}': {error}",
                    staged_binary.display(),
                    final_binary.display()
                ),
            )
        })?;
        return Ok(BackendArtifact::CompiledBinary {
            crate_root: direct_dir.display().to_string(),
            binary_path: final_binary.display().to_string(),
        });
    }

    let runtime_archive = if plan.needs_runtime_archive {
        Some(cached_direct_runtime_archive(
            paths,
            &config.machine_target,
        )?)
    } else {
        None
    };

    let product_label = match product_kind {
        BackendProductKind::SharedLibrary => "sharedlib",
        _ => "executable",
    };
    crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
        product: product_label,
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
    if product_kind == BackendProductKind::SharedLibrary {
        cmd.arg("-shared");
    }
    cmd.arg("-o").arg(&staged_binary).arg(obj_path);
    for asm_obj in &asm_objects {
        cmd.arg(asm_obj);
    }
    if let Some(link_plan) = &config.native_link_plan {
        cmd.args(native_link_plan_to_cc_args(link_plan, product_kind));
    }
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
                "failed to publish direct artifact '{}' as '{}': {error}",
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

fn assemble_standalone_asm_objects(
    session: &BackendSession,
    config: &BackendConfig,
    paths: &crate::BackendBuildPaths,
    plan: &DirectEligibilityPlan,
    seq: u64,
) -> BackendResult<Vec<PathBuf>> {
    let workspace = plan
        .monomorphized_workspace
        .as_ref()
        .unwrap_or_else(|| session.workspace());
    let mut external_files = BTreeSet::new();

    if let Some(artifact_plan) = &config.artifact_plan {
        let pkg_root = Path::new(&workspace.entry_package().identity.canonical_root);
        for rel in &artifact_plan.native_attachments.asm_sources {
            let p = Path::new(rel);
            let full = if p.is_absolute() {
                p.to_path_buf()
            } else {
                pkg_root.join(p)
            };
            external_files.insert(fs::canonicalize(&full).unwrap_or(full));
        }
    }

    for pkg in workspace.packages() {
        for (rid, routine) in &pkg.routine_decls {
            if !plan.reachable_routines.contains(rid) {
                continue;
            }
            if let Some(ext_path) = routine
                .asm_spec
                .as_ref()
                .and_then(|spec| spec.external_file.as_deref())
            {
                let full = PathBuf::from(ext_path);
                external_files.insert(fs::canonicalize(&full).unwrap_or(full));
            }
        }
    }

    if external_files.is_empty() {
        return Ok(Vec::new());
    }

    let asm_dir = PathBuf::from(&paths.build_root).join("asm");
    fs::create_dir_all(&asm_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to create direct asm dir '{}': {error}",
                asm_dir.display()
            ),
        )
    })?;

    let mut emitted = Vec::with_capacity(external_files.len());
    for (idx, asm_path) in external_files.into_iter().enumerate() {
        let src = fs::read_to_string(&asm_path).map_err(|error| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!(
                    "failed to read .asm module '{}': {error}",
                    asm_path.display()
                ),
            )
        })?;
        let target_spec = match config.machine_target.arch() {
            fol_types::TargetArch::X86_64 => TargetSpec::X86_64_LINUX_ELF,
            fol_types::TargetArch::Aarch64 => TargetSpec::AARCH64_LINUX_ELF,
            fol_types::TargetArch::Riscv64Gc => TargetSpec::RISCV64_ELF,
            other => {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!("standalone .asm assembly is unsupported for {:?}", other),
                ));
            }
        };
        let obj_bytes = asma::assemble_source_to_object(&src, target_spec).map_err(|e| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to assemble '{}': {e}", asm_path.display()),
            )
        })?;
        let digest = asma::content_digest_hex(&obj_bytes);
        let obj_path = asm_dir.join(format!("fol_asm_mod_{}.o", &digest[..16]));
        if !obj_path.exists() {
            let tmp = asm_dir.join(format!(
                ".fol_asm_mod_{}.tmp.{}.{seq}.{idx}",
                &digest[..16],
                std::process::id()
            ));
            fs::write(&tmp, &obj_bytes).map_err(|error| {
                let _ = fs::remove_file(&tmp);
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!(
                        "failed to write direct asm object '{}': {error}",
                        obj_path.display()
                    ),
                )
            })?;
            if let Err(error) = fs::rename(&tmp, &obj_path) {
                let _ = fs::remove_file(&tmp);
                if !obj_path.is_file() {
                    return Err(BackendError::new(
                        BackendErrorKind::EmissionFailure,
                        format!(
                            "failed to publish direct asm object '{}': {error}",
                            obj_path.display()
                        ),
                    ));
                }
            }
        }
        emitted.push(obj_path);
    }

    Ok(emitted)
}

fn resolve_archiver() -> String {
    std::env::var("AR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            if program_on_path("ar") {
                "ar".to_string()
            } else {
                "llvm-ar".to_string()
            }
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
