use crate::{
    BackendArtifact, BackendAuxiliaryRustCrate, BackendAuxiliaryRustPlan, BackendBuildPaths,
    BackendBuildProfile, BackendConfig, BackendError, BackendErrorKind, BackendMode, BackendResult,
    BackendSession, ResolvedTarget,
};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact");
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    if let Err(error) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn copy_file_atomically(src: &Path, dst: &Path) -> std::io::Result<()> {
    let bytes = fs::read(src)?;
    let permissions = fs::metadata(src)?.permissions();
    let tmp = unique_temp_path(dst);
    if let Err(error) = fs::write(&tmp, &bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::set_permissions(&tmp, permissions) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

fn unique_temp_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact");
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()))
}

use super::skeleton::emit_generated_crate_skeleton_for_config;

pub fn backend_build_paths(output_root: &Path) -> BackendBuildPaths {
    BackendBuildPaths {
        output_root: output_root.display().to_string(),
        build_root: output_root.join("fol-backend").display().to_string(),
        bin_root: output_root.join("bin").display().to_string(),
        runtime_root: output_root
            .join("fol-backend")
            .join("runtime")
            .display()
            .to_string(),
    }
}

pub fn prepare_backend_build_paths(output_root: &Path) -> BackendResult<BackendBuildPaths> {
    let paths = backend_build_paths(output_root);
    for dir in [&paths.build_root, &paths.bin_root, &paths.runtime_root] {
        fs::create_dir_all(dir).map_err(|error| {
            BackendError::new(
                BackendErrorKind::EmissionFailure,
                format!("failed to create backend output dir '{}': {error}", dir),
            )
        })?;
    }
    Ok(paths)
}

pub fn write_generated_crate(
    output_root: &Path,
    artifact: &BackendArtifact,
) -> BackendResult<PathBuf> {
    let BackendArtifact::RustSourceCrate { root, files } = artifact else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "write_generated_crate expects a RustSourceCrate artifact",
        ));
    };

    let crate_root = output_root.join(root);
    fs::create_dir_all(&crate_root).map_err(|error| {
        BackendError::new(
            BackendErrorKind::EmissionFailure,
            format!(
                "failed to create generated crate root '{}': {error}",
                crate_root.display()
            ),
        )
    })?;

    let mut expected_files = std::collections::HashSet::with_capacity(files.len());
    for file in files {
        let path = crate_root.join(&file.path);
        expected_files.insert(path.clone());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!(
                        "failed to create generated module dir '{}': {error}",
                        parent.display()
                    ),
                )
            })?;
        }
        let unchanged = fs::read(&path)
            .map(|existing| existing == file.contents.as_bytes())
            .unwrap_or(false);
        if !unchanged {
            fs::write(&path, &file.contents).map_err(|error| {
                BackendError::new(
                    BackendErrorKind::EmissionFailure,
                    format!(
                        "failed to write generated file '{}': {error}",
                        path.display()
                    ),
                )
            })?;
        }
    }
    prune_stale_generated_files(&crate_root, &expected_files);

    Ok(crate_root)
}

fn prune_stale_generated_files(dir: &Path, expected: &std::collections::HashSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "incremental") {
                continue;
            }
            prune_stale_generated_files(&path, expected);
            let _ = fs::remove_dir(&path);
        } else if !expected.contains(&path) {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn prepare_generated_build_dir(output_root: &Path) -> BackendResult<PathBuf> {
    Ok(PathBuf::from(
        prepare_backend_build_paths(output_root)?.build_root,
    ))
}

fn active_target_cpu() -> Option<String> {
    std::env::var("FOL_CPU")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn apply_target_cpu_arg(command: &mut Command) {
    if let Some(cpu) = active_target_cpu() {
        command.arg("-C").arg(format!("target-cpu={cpu}"));
    }
}

fn apply_rustc_profile_args(
    command: &mut Command,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
) {
    match profile {
        BackendBuildProfile::Debug => {}
        BackendBuildProfile::Release => {
            command.arg("-C").arg("opt-level=3");
            command.arg("-C").arg("overflow-checks=yes");
            command.arg("-C").arg("debuginfo=0");
        }
        BackendBuildProfile::ReleaseFast => {
            command.arg("-C").arg("opt-level=3");
            command.arg("-C").arg("overflow-checks=no");
            command.arg("-C").arg("debuginfo=0");
        }
        BackendBuildProfile::ReleaseSmall => {
            command.arg("-C").arg("opt-level=z");
            command.arg("-C").arg("overflow-checks=yes");
            command.arg("-C").arg("debuginfo=0");
        }
    }
    if panic_strategy == crate::config::BackendPanicStrategy::Abort {
        command.arg("-C").arg("panic=abort");
    }
    apply_target_cpu_arg(command);
}

fn apply_final_release_args(
    command: &mut Command,
    profile: BackendBuildProfile,
    product_kind: crate::model::BackendProductKind,
    strip_symbols: bool,
) {
    if !profile.is_release() {
        return;
    }
    if matches!(
        product_kind,
        crate::model::BackendProductKind::Executable
            | crate::model::BackendProductKind::TestExecutable
            | crate::model::BackendProductKind::SharedLibrary
    ) {
        command.arg("-C").arg("lto=thin");
        if strip_symbols {
            command.arg("-C").arg("strip=symbols");
        }
    }
}

fn select_panic_strategy(
    session: &BackendSession,
    config: &BackendConfig,
) -> crate::config::BackendPanicStrategy {
    if !config.build_profile.is_release()
        || config.product_kind() != crate::model::BackendProductKind::Executable
        || config.abi_exports.is_some()
        || !config.sanitizers.is_empty()
    {
        return crate::config::BackendPanicStrategy::Unwind;
    }
    let workspace = session.workspace();
    let needs_unwind = workspace.packages().any(|pkg| {
        pkg.routine_decls.values().any(|routine| {
            routine.instructions.iter().any(|instr| {
                matches!(
                    instr.kind,
                    fol_lower::LoweredInstrKind::SpawnCall { .. }
                        | fol_lower::LoweredInstrKind::ConstructRelation { .. }
                        | fol_lower::LoweredInstrKind::RelationOp { .. }
                        | fol_lower::LoweredInstrKind::Query(_)
                )
            })
        })
    }) || (0..workspace.type_table().len()).any(|idx| {
        matches!(
            workspace.type_table().get(fol_lower::LoweredTypeId(idx)),
            Some(fol_lower::LoweredType::Relation { .. } | fol_lower::LoweredType::Eventual { .. })
        )
    });
    if needs_unwind {
        crate::config::BackendPanicStrategy::Unwind
    } else {
        crate::config::BackendPanicStrategy::Abort
    }
}

pub(super) fn rustc_extern_assignment(crate_name: &str, rlib_path: &Path) -> OsString {
    let mut assignment = OsString::from(crate_name);
    assignment.push("=");
    assignment.push(rlib_path.as_os_str());
    assignment
}

pub(super) fn rustc_search_path_assignment(kind: &str, path: &Path) -> OsString {
    let mut assignment = OsString::from(kind);
    assignment.push("=");
    assignment.push(path.as_os_str());
    assignment
}

#[cfg(test)]
pub(crate) fn configure_auxiliary_crate_rustc_command(
    auxiliary_crate: &BackendAuxiliaryRustCrate,
    auxiliary_build_dir: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    dependency_rlibs: &BTreeMap<String, PathBuf>,
) -> BackendResult<Command> {
    configure_auxiliary_crate_rustc_command_with_panic(
        auxiliary_crate,
        auxiliary_build_dir,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        dependency_rlibs,
    )
}

pub(crate) fn configure_auxiliary_crate_rustc_command_with_panic(
    auxiliary_crate: &BackendAuxiliaryRustCrate,
    auxiliary_build_dir: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    dependency_rlibs: &BTreeMap<String, PathBuf>,
) -> BackendResult<Command> {
    let cortex_m = machine_target.supports_freestanding_c_archive();
    let compiler = if cortex_m {
        crate::preflight::freestanding_rustc()
    } else {
        "rustc".into()
    };
    let mut command = Command::new(compiler);
    command
        .arg("--crate-name")
        .arg(auxiliary_crate.crate_name())
        .arg("--crate-type")
        .arg("rlib")
        .arg("--edition=2021")
        .arg("--target")
        .arg(machine_target.rust_target_triple())
        .arg(auxiliary_crate.source_root())
        .arg("--out-dir")
        .arg(auxiliary_build_dir);

    for dependency in auxiliary_crate.dependencies() {
        let dependency_rlib = dependency_rlibs.get(dependency).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "auxiliary crate '{}' dependency '{}' has no compiled rlib",
                    auxiliary_crate.crate_name(),
                    dependency
                ),
            )
        })?;
        command
            .arg("--extern")
            .arg(rustc_extern_assignment(dependency, dependency_rlib));
    }
    if !auxiliary_crate.dependencies().is_empty() {
        command.arg("-L").arg(rustc_search_path_assignment(
            "dependency",
            auxiliary_build_dir,
        ));
    }
    if cortex_m {
        command.args([
            "-C",
            "panic=abort",
            "-C",
            "overflow-checks=yes",
            "-C",
            if profile == BackendBuildProfile::Debug {
                "opt-level=0"
            } else {
                "opt-level=2"
            },
        ]);
    } else {
        apply_rustc_profile_args(&mut command, profile, panic_strategy);
    }
    Ok(command)
}

#[cfg(test)]
pub(crate) fn configure_runtime_rustc_command(
    runtime_source: &Path,
    runtime_build_dir: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> BackendResult<Command> {
    configure_runtime_rustc_command_with_panic(
        runtime_source,
        runtime_build_dir,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
    )
}

fn apply_runtime_profile_args(
    command: &mut Command,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
) {
    match profile {
        BackendBuildProfile::Debug => {}
        BackendBuildProfile::Release | BackendBuildProfile::ReleaseFast => {
            command.arg("-C").arg("opt-level=3");
            command.arg("-C").arg("debuginfo=0");
        }
        BackendBuildProfile::ReleaseSmall => {
            command.arg("-C").arg("opt-level=z");
            command.arg("-C").arg("debuginfo=0");
        }
    }
    if panic_strategy == crate::config::BackendPanicStrategy::Abort {
        command.arg("-C").arg("panic=abort");
    }
    apply_target_cpu_arg(command);
}

pub(crate) fn configure_runtime_rustc_command_with_panic(
    runtime_source: &Path,
    runtime_build_dir: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
) -> BackendResult<Command> {
    if machine_target.os() == fol_types::TargetOs::Windows {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "target '{}' is Windows, and the FOL runtime supports only Unix targets (Linux and Darwin)",
                machine_target.rust_target_triple()
            ),
        ));
    }
    let mut command = Command::new("rustc");
    command
        .arg("--crate-name")
        .arg("fol_runtime")
        .arg("--crate-type")
        .arg("rlib")
        .arg("--edition=2021");
    command
        .arg("--target")
        .arg(machine_target.rust_target_triple());
    command
        .arg(runtime_source)
        .arg("--out-dir")
        .arg(runtime_build_dir);
    apply_runtime_profile_args(&mut command, profile, panic_strategy);
    Ok(command)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn configure_generated_crate_rustc_command(
    crate_root: &Path,
    main_rs: &Path,
    runtime_rlib: &Path,
    binary_path: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<Command> {
    configure_generated_crate_rustc_command_with_args(
        crate_root,
        main_rs,
        runtime_rlib,
        binary_path,
        machine_target,
        profile,
        &[],
        product_kind,
        native_link_args,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn configure_generated_crate_rustc_command_with_args(
    crate_root: &Path,
    main_rs: &Path,
    runtime_rlib: &Path,
    binary_path: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    additional_rustc_args: &[OsString],
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<Command> {
    configure_generated_crate_rustc_command_impl(
        crate_root,
        main_rs,
        runtime_rlib,
        binary_path,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        true,
        None,
        additional_rustc_args,
        product_kind,
        native_link_args,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn configure_generated_crate_rustc_command_with_auxiliary(
    crate_root: &Path,
    main_rs: &Path,
    runtime_rlib: &Path,
    binary_path: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    entry_crate_name: &str,
    entry_rlib: &Path,
    auxiliary_build_dir: &Path,
    additional_rustc_args: &[OsString],
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<Command> {
    configure_generated_crate_rustc_command_impl(
        crate_root,
        main_rs,
        runtime_rlib,
        binary_path,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        true,
        Some((entry_crate_name, entry_rlib, auxiliary_build_dir)),
        additional_rustc_args,
        product_kind,
        native_link_args,
    )
}

#[allow(clippy::too_many_arguments)]
fn configure_generated_crate_rustc_command_impl(
    crate_root: &Path,
    main_rs: &Path,
    runtime_rlib: &Path,
    binary_path: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    strip_symbols: bool,
    auxiliary_entry: Option<(&str, &Path, &Path)>,
    additional_rustc_args: &[OsString],
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<Command> {
    let mut command = Command::new("rustc");
    command
        .current_dir(crate_root)
        .arg("--crate-name")
        .arg(rustc_crate_name_for_generated_crate(crate_root)?)
        .arg("--edition=2021")
        // This crate is generated, and its warnings are about the generator's
        // own choices -- mangled identifiers are not snake case, and a routine
        // no path reaches is dead code. None of it is actionable by whoever
        // wrote the FOL, and a real failure arrives buried under thousands of
        // lines of it. Errors are unaffected: `--cap-lints` caps lints, and a
        // compile error is not a lint.
        .arg("--cap-lints")
        .arg("allow");
    command
        .arg("--target")
        .arg(machine_target.rust_target_triple());
    if product_kind == crate::model::BackendProductKind::SharedLibrary
        && machine_target.env() == fol_types::TargetEnv::Musl
    {
        command.arg("-C").arg("target-feature=-crt-static");
        if let Some(linker) = musl_shared_linker(machine_target)? {
            command.arg("-C").arg(linker);
        }
    }
    // Explicit rather than inferred from the crate root: a `staticlib` and a
    // `cdylib` are both built from `lib.rs`, so the file cannot say which.
    match product_kind.rustc_crate_type() {
        Some(crate_type) => {
            command.arg("--crate-type").arg(crate_type);
        }
        None => {
            return Err(BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "{} output is not implemented: it is only correct alongside a \
                     complete link-interface sidecar enumerating what the final link \
                     still needs, and V4 refuses to emit one without it",
                    product_kind.as_str()
                ),
            ))
        }
    }
    command
        .arg(main_rs)
        .arg("--extern")
        .arg(format!("fol_runtime={}", runtime_rlib.display()))
        .arg("-L")
        .arg(format!(
            "dependency={}",
            runtime_rlib
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .display()
        ))
        .arg("-o")
        .arg(binary_path);
    apply_rustc_profile_args(&mut command, profile, panic_strategy);
    if profile == BackendBuildProfile::Debug {
        let incr_dir = crate_root.join("incremental");
        if fs::create_dir_all(&incr_dir).is_ok() {
            command
                .arg("-C")
                .arg(format!("incremental={}", incr_dir.display()));
        }
    }
    apply_final_release_args(&mut command, profile, product_kind, strip_symbols);
    if let Some((entry_crate_name, entry_rlib, auxiliary_build_dir)) = auxiliary_entry {
        // Keep `--extern` and its assignment as two exact argv items. The
        // opaque caller argv remains an untouched suffix after backend-owned
        // dependency arguments.
        command
            .arg("--extern")
            .arg(rustc_extern_assignment(entry_crate_name, entry_rlib))
            .arg("-L")
            .arg(rustc_search_path_assignment(
                "dependency",
                auxiliary_build_dir,
            ));
    }
    command.args(native_link_args);
    command.args(additional_rustc_args);
    Ok(command)
}

fn musl_shared_linker(target: &ResolvedTarget) -> BackendResult<Option<OsString>> {
    let key = format!(
        "CARGO_TARGET_{}_LINKER",
        target
            .rust_target_triple()
            .replace('-', "_")
            .to_ascii_uppercase()
    );
    let invalid = |detail: String| BackendError::new(BackendErrorKind::InvalidInput, detail);
    let Some(configured) = std::env::var_os(&key) else {
        if target.runs_on_host().unwrap_or(false) {
            return Ok(None);
        }
        return Err(invalid(format!(
            "building a musl shared library on a non-matching host requires {key} to name the target C linker driver"
        )));
    };
    let path = Path::new(&configured);
    if !path.is_absolute() || !path.is_file() {
        return Err(invalid(format!(
            "{key} must name an absolute linker driver file"
        )));
    }
    let probe = Command::new(path)
        .arg("-dumpmachine")
        .output()
        .map_err(|error| invalid(format!("could not probe the {key} linker driver: {error}")))?;
    let reported = String::from_utf8_lossy(&probe.stdout);
    if !probe.status.success()
        || ResolvedTarget::resolve(reported.trim()).as_ref().ok() != Some(target)
    {
        return Err(invalid(format!(
            "{key} must target {}, but -dumpmachine reported '{}'",
            target.rust_target_triple(),
            reported.trim()
        )));
    }
    let mut argument = OsString::from("linker=");
    argument.push(configured);
    Ok(Some(argument))
}

fn auxiliary_rlib_path(auxiliary_build_dir: &Path, crate_name: &str) -> PathBuf {
    auxiliary_build_dir.join(format!("lib{crate_name}.rlib"))
}

fn auxiliary_build_dir_for_generated_crate(
    crate_root: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> PathBuf {
    crate_root
        .join("target")
        .join(machine_target.rust_target_directory_name())
        .join(profile.as_str())
        .join("fol-auxiliary")
}

#[derive(Debug)]
pub(super) struct BuiltAuxiliaryRustPlan {
    pub(super) build_dir: PathBuf,
    pub(super) entry_crate_name: String,
    pub(super) entry_rlib: PathBuf,
}

pub(super) fn build_auxiliary_rust_plan(
    crate_root: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    plan: &BackendAuxiliaryRustPlan,
) -> BackendResult<BuiltAuxiliaryRustPlan> {
    build_auxiliary_rust_plan_with_panic(
        crate_root,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        plan,
    )
}

pub(super) fn build_auxiliary_rust_plan_with_panic(
    crate_root: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    plan: &BackendAuxiliaryRustPlan,
) -> BackendResult<BuiltAuxiliaryRustPlan> {
    let build_dir = auxiliary_build_dir_for_generated_crate(crate_root, machine_target, profile);
    fs::create_dir_all(&build_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create auxiliary Rust build dir '{}': {error}",
                build_dir.display()
            ),
        )
    })?;

    let mut compiled_rlibs = BTreeMap::new();
    let mut compiled_keys = BTreeMap::new();
    for auxiliary_crate in plan.crates() {
        let rlib = auxiliary_rlib_path(&build_dir, auxiliary_crate.crate_name());
        let cache_key = super::runtime_cache::auxiliary_crate_cache_key(
            auxiliary_crate,
            machine_target,
            profile,
            panic_strategy,
            &compiled_keys,
        )?;
        if !super::runtime_cache::try_restore_cached_auxiliary_rlib(
            &cache_key,
            auxiliary_crate.crate_name(),
            &rlib,
            machine_target,
            profile,
        ) {
            crate::progress::notify(crate::BackendProgressEvent::AuxCrateCompiling {
                name: auxiliary_crate.crate_name().to_string(),
            });
            let mut command = configure_auxiliary_crate_rustc_command_with_panic(
                auxiliary_crate,
                &build_dir,
                machine_target,
                profile,
                panic_strategy,
                &compiled_rlibs,
            )?;
            let output = command.output().map_err(|error| {
                BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!(
                        "failed to launch rustc for auxiliary crate '{}' from '{}': {error}",
                        auxiliary_crate.crate_name(),
                        auxiliary_crate.source_root().display()
                    ),
                )
            })?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                return Err(BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!(
                        "rustc failed for auxiliary crate '{}' from '{}'\nstdout:\n{}\nstderr:\n{}",
                        auxiliary_crate.crate_name(),
                        auxiliary_crate.source_root().display(),
                        stdout.trim(),
                        stderr.trim()
                    ),
                ));
            }
            if !rlib.is_file() {
                return Err(BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!(
                        "rustc succeeded but auxiliary crate '{}' artifact '{}' is missing",
                        auxiliary_crate.crate_name(),
                        rlib.display()
                    ),
                ));
            }
            super::runtime_cache::publish_cached_auxiliary_rlib(
                &cache_key,
                auxiliary_crate.crate_name(),
                &rlib,
                machine_target,
                profile,
            );
        }
        compiled_keys.insert(auxiliary_crate.crate_name().to_string(), cache_key);
        compiled_rlibs.insert(auxiliary_crate.crate_name().to_string(), rlib);
    }

    // The crate generated `main` links directly is the last one in the plan,
    // whether or not it also supplies an entry call: an ordinary C import has
    // no entry call but still needs its adapters linked.
    let entry_crate_name = plan
        .crates()
        .last()
        .map(|last| last.crate_name().to_string())
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "auxiliary plan has no crates".to_string(),
            )
        })?;
    let entry_rlib = compiled_rlibs
        .get(&entry_crate_name)
        .cloned()
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("auxiliary main entry crate '{entry_crate_name}' has no compiled rlib"),
            )
        })?;
    Ok(BuiltAuxiliaryRustPlan {
        build_dir,
        entry_crate_name,
        entry_rlib,
    })
}

fn package_name_for_generated_crate(crate_root: &Path) -> BackendResult<&str> {
    crate_root
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "generated crate root '{}' does not have a valid package name",
                    crate_root.display()
                ),
            )
        })
}

fn rustc_crate_name_for_generated_crate(crate_root: &Path) -> BackendResult<String> {
    Ok(crate::sanitize_backend_ident(
        package_name_for_generated_crate(crate_root)?,
    ))
}

fn built_binary_output_path(
    crate_root: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    product_kind: crate::model::BackendProductKind,
) -> BackendResult<PathBuf> {
    let package_name = package_name_for_generated_crate(crate_root)?;
    // A library's file name is a target convention, not the crate name: the
    // same crate is `libcore.a` on ELF and `core.lib` on MSVC.
    let file_name = product_kind.output_file_name(package_name, machine_target);
    // Isolated by kind as well as target and profile, so a static and a shared
    // library built from one source for one target cannot overwrite each
    // other's intermediate output.
    Ok(crate_root
        .join("target")
        .join(crate::identity::cache_segment(
            product_kind,
            machine_target,
            profile,
        ))
        .join(file_name))
}

/// One line naming what actually failed, with the full output kept beside it.
///
/// A link failure used to arrive as the whole of rustc's stderr -- the entire
/// `cc` invocation, every omitted-argument note, and the one line that matters
/// somewhere in the middle. The fact a reader needs is which symbols are
/// referenced and defined nowhere, so that is what is reported; the rest is
/// written to a file and named, because a linker's own output is still the
/// place to look when the summary is not enough.
fn summarize_rustc_failure(main_rs: &Path, stdout: &str, stderr: &str) -> String {
    let log = main_rs.with_file_name("link-error.log");
    let full = format!("stdout:\n{}\nstderr:\n{}\n", stdout.trim(), stderr.trim());
    let recorded = match std::fs::write(&log, &full) {
        Ok(()) => format!("\n  = note: the full output is at {}", log.display()),
        // Nothing is lost when the log cannot be written: the whole output
        // goes into the message instead, which is what used to happen always.
        Err(_) => format!("\n  = note: the full output could not be written:\n{full}"),
    };

    // Checked before undefined symbols, because an input the linker never
    // opened produces both: everything that input defined is then undefined
    // too, and the missing file is the cause rather than a consequence.
    let unopened = unopened_inputs(stderr);
    if !unopened.is_empty() {
        return format!(
            "the native link failed: {} linked input(s) could not be opened\n  = missing: \
             {}{recorded}",
            unopened.len(),
            unopened.join(", "),
        );
    }

    let undefined = undefined_symbols(stderr);
    if !undefined.is_empty() {
        let sources = referencing_inputs(stderr);
        let referenced = if sources.is_empty() {
            String::new()
        } else {
            format!("\n  = referenced by: {}", sources.join(", "))
        };
        return format!(
            "the native link failed: {} symbol(s) referenced but defined by no linked \
             provider\n  = missing: {}{referenced}{recorded}",
            undefined.len(),
            undefined.join(", "),
        );
    }

    // Not a link failure. rustc's own errors are the summary then, without
    // the notes and command lines around them.
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("error"))
        .take(8)
        .collect();
    if errors.is_empty() {
        return format!(
            "rustc failed for generated crate '{}'{recorded}",
            main_rs.display()
        );
    }
    format!(
        "rustc failed for generated crate '{}':\n  {}{recorded}",
        main_rs.display(),
        errors.join("\n  ")
    )
}

/// The inputs a linker was given and could not open.
///
/// A path that does not exist is a different failure from a symbol that is not
/// defined, and reporting it as the latter sends a reader looking for the
/// wrong thing.
fn unopened_inputs(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        // GNU ld: `ld: cannot find -lfoo` and `ld: cannot find /path/lib.a`.
        // Apple's: `ld: library not found for -lfoo`.
        let input = line
            .split("cannot find ")
            .nth(1)
            .and_then(|rest| rest.split(':').next())
            .or_else(|| line.split("library not found for ").nth(1))
            .map(str::trim);
        if let Some(input) = input {
            let input = input.trim_end_matches(['\'', '"']);
            if !input.is_empty() && !found.iter().any(|seen| seen == input) {
                found.push(input.to_string());
            }
        }
    }
    found
}

/// The symbols a linker reported as undefined, deduplicated and in order.
///
/// Both spellings are read: GNU ld says ``undefined reference to `sym'`` and
/// Apple's says ``"_sym", referenced from:``.
fn undefined_symbols(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let symbol = if let Some(rest) = line.split("undefined reference to `").nth(1) {
            rest.split('\'').next().map(str::to_string)
        } else if line.trim_start().starts_with('"') && line.contains("\", referenced from:") {
            line.trim_start()
                .trim_start_matches('"')
                .split('"')
                .next()
                .map(|symbol| symbol.trim_start_matches('_').to_string())
        } else {
            None
        };
        if let Some(symbol) = symbol {
            if !symbol.is_empty() && !found.contains(&symbol) {
                found.push(symbol);
            }
        }
    }
    found
}

/// The archives and objects a linker named as referencing something undefined.
fn referencing_inputs(stderr: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let Some(prefix) = line.split(": in function").next() else {
            continue;
        };
        if prefix == line {
            continue;
        }
        // `ld: /path/lib.a(member.o)` -- the last colon-separated field is the
        // input, and the ones before it are the linker naming itself.
        let Some(input) = prefix.rsplit(": ").next() else {
            continue;
        };
        let input = input.trim();
        if !input.is_empty() && !found.contains(&input.to_string()) {
            found.push(input.to_string());
        }
    }
    found
}

/// Wait for rustc's output to become visible, and say how long we waited.
///
/// rustc has already reported success by the time this runs, so the file is
/// coming; the only question is whether this process can see it yet. On a
/// developer machine that is immediate. On a shared CI runner -- overlay and
/// network filesystems, a loaded IO queue, a freshly linked release binary --
/// it is not, and the old budget of twenty polls at ten milliseconds gave the
/// filesystem **two tenths of a second** before declaring the build broken.
/// That failed a run whose only change was in an unrelated test file.
///
/// The budget is now ten seconds, backing off so the common case still returns
/// on the first poll and only a genuinely missing file pays the full wait.
fn wait_for_emitted_path(path: &Path) -> Option<Duration> {
    let started = std::time::Instant::now();
    let mut interval = Duration::from_millis(2);
    let budget = Duration::from_secs(10);
    loop {
        if path.exists() {
            return Some(started.elapsed());
        }
        if started.elapsed() >= budget {
            return None;
        }
        thread::sleep(interval);
        interval = (interval * 2).min(Duration::from_millis(250));
    }
}

pub fn build_runtime_rlib_with_rustc(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> BackendResult<PathBuf> {
    super::runtime_cache::cached_runtime_rlib(paths, machine_target, profile)
}

pub fn build_generated_crate_with_rustc(
    crate_root: &Path,
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<PathBuf> {
    build_generated_crate_with_rustc_args(
        crate_root,
        paths,
        machine_target,
        profile,
        &[],
        product_kind,
        native_link_args,
    )
}

/// Build a generated FOL binary while appending opaque Rust compiler arguments
/// as exact process arguments.
///
/// Each [`OsString`] is passed to `rustc` as one argv item. This function never
/// shell-splits, joins, normalizes, or deduplicates the supplied arguments.
/// Validation belongs to the typed producer; the backend transports the
/// caller's checked argv unchanged.
pub fn build_generated_crate_with_rustc_args(
    crate_root: &Path,
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    additional_rustc_args: &[OsString],
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<PathBuf> {
    build_generated_crate_with_rustc_impl(
        crate_root,
        paths,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        true,
        None,
        additional_rustc_args,
        product_kind,
        native_link_args,
    )
}

/// Compile an ordered auxiliary Rust plan and link its final safe entry crate
/// into the generated FOL binary.
pub fn build_generated_crate_with_auxiliary_plan(
    crate_root: &Path,
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    plan: &BackendAuxiliaryRustPlan,
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<PathBuf> {
    build_generated_crate_with_rustc_impl(
        crate_root,
        paths,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
        true,
        Some(plan),
        plan.final_rustc_argv(),
        product_kind,
        native_link_args,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_generated_crate_with_rustc_impl(
    crate_root: &Path,
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    strip_symbols: bool,
    auxiliary_plan: Option<&BackendAuxiliaryRustPlan>,
    additional_rustc_args: &[OsString],
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
) -> BackendResult<PathBuf> {
    if let Some(plan) = auxiliary_plan {
        plan.validate_for_build(machine_target, profile)?;
    }
    let runtime_rlib = super::runtime_cache::cached_runtime_rlib_with_panic(
        paths,
        machine_target,
        profile,
        panic_strategy,
    )?;
    let built_auxiliary = auxiliary_plan
        .map(|plan| {
            build_auxiliary_rust_plan_with_panic(
                crate_root,
                machine_target,
                profile,
                panic_strategy,
                plan,
            )
        })
        .transpose()?;
    let main_rs = crate_root
        .join("src")
        .join(product_kind.crate_root_file_name());
    let binary_path = built_binary_output_path(crate_root, machine_target, profile, product_kind)?;
    if let Some(parent) = binary_path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to create generated binary dir '{}': {error}",
                    parent.display()
                ),
            )
        })?;
    }
    let fast_linker = preferred_fast_linker_args(
        machine_target,
        product_kind,
        native_link_args,
        additional_rustc_args,
    );
    let mut effective_link_args = native_link_args.to_vec();
    effective_link_args.extend(fast_linker);

    if auxiliary_plan.is_none()
        && additional_rustc_args.is_empty()
        && matches!(
            product_kind,
            crate::model::BackendProductKind::Executable
                | crate::model::BackendProductKind::TestExecutable
        )
        && has_asma_object_arg(&effective_link_args)
    {
        if let Some(cached_bin) = try_fast_asm_relink_or_cache(
            crate_root,
            &main_rs,
            &runtime_rlib,
            &binary_path,
            machine_target,
            profile,
            panic_strategy,
            strip_symbols,
            &effective_link_args,
        )? {
            return Ok(cached_bin);
        }
    }

    let auxiliary_entry = built_auxiliary.as_ref().map(|auxiliary| {
        (
            auxiliary.entry_crate_name.as_str(),
            auxiliary.entry_rlib.as_path(),
            auxiliary.build_dir.as_path(),
        )
    });
    let mut command = configure_generated_crate_rustc_command_impl(
        crate_root,
        &main_rs,
        &runtime_rlib,
        &binary_path,
        machine_target,
        profile,
        panic_strategy,
        strip_symbols,
        auxiliary_entry,
        additional_rustc_args,
        product_kind,
        &effective_link_args,
    )?;
    if auxiliary_plan.is_some_and(BackendAuxiliaryRustPlan::has_late_native_objects) {
        command.args(late_musl_libc_args(machine_target, product_kind)?);
    }
    let product = match product_kind {
        crate::model::BackendProductKind::Executable
        | crate::model::BackendProductKind::TestExecutable => "executable",
        crate::model::BackendProductKind::StaticLibrary => "staticlib",
        crate::model::BackendProductKind::SharedLibrary => "sharedlib",
        crate::model::BackendProductKind::Object => "object",
    };
    crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
        product,
        target: machine_target.rust_target_triple().to_string(),
    });
    let output = command.output().map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to launch rustc for generated crate '{}': {error}",
                main_rs.display()
            ),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            summarize_rustc_failure(&main_rs, &stdout, &stderr),
        ));
    }
    if wait_for_emitted_path(&binary_path).is_none() {
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        let detail = diagnostic.lines().take(12).collect::<Vec<_>>().join("\n");
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "rustc reported success but '{}' did not appear within 10s. rustc stderr:\n{detail}",
                binary_path.display(),
            ),
        ));
    }
    Ok(binary_path)
}

fn has_asma_object_arg(args: &[OsString]) -> bool {
    args.iter()
        .any(|a| a.to_string_lossy().contains("fol_asm_"))
}

fn archive_asm_objects_into_staticlib(
    archive_path: &Path,
    asm_objects: &[PathBuf],
) -> BackendResult<()> {
    let ar_bin = std::env::var("AR")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            if program_on_path("ar") {
                "ar".to_string()
            } else {
                "llvm-ar".to_string()
            }
        });
    let mut cmd = Command::new(&ar_bin);
    cmd.arg("rcs").arg(archive_path);
    for obj in asm_objects {
        cmd.arg(obj);
    }
    let output = cmd.output().map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to launch '{ar_bin}' to archive asma objects into '{}': {error}",
                archive_path.display()
            ),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "'{ar_bin} rcs' failed archiving asma objects into '{}': {stderr}",
                archive_path.display()
            ),
        ));
    }
    Ok(())
}

fn program_on_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

fn preferred_fast_linker_args(
    machine_target: &ResolvedTarget,
    product_kind: crate::model::BackendProductKind,
    native_link_args: &[OsString],
    additional_rustc_args: &[OsString],
) -> Vec<OsString> {
    if machine_target.object_format() != fol_types::ObjectFormat::Elf
        || !machine_target.runs_on_host().unwrap_or(false)
        || matches!(
            product_kind,
            crate::model::BackendProductKind::StaticLibrary
                | crate::model::BackendProductKind::Object
        )
    {
        return Vec::new();
    }
    let already_has_linker = native_link_args
        .iter()
        .chain(additional_rustc_args.iter())
        .any(|a| {
            let s = a.to_string_lossy();
            s.contains("fuse-ld=") || s.contains("linker=")
        });
    if already_has_linker {
        return Vec::new();
    }
    if let Ok(explicit) = std::env::var("FOL_LINKER") {
        let trimmed = explicit.trim();
        if trimmed.is_empty() || trimmed == "default" {
            return Vec::new();
        }
        return vec![
            OsString::from("-C"),
            OsString::from(format!("link-arg=-fuse-ld={trimmed}")),
        ];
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
    if let Some(linker) = detected {
        return vec![
            OsString::from("-C"),
            OsString::from(format!("link-arg=-fuse-ld={linker}")),
        ];
    }
    Vec::new()
}

fn collect_rs_files_sorted(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect_rs_files_sorted(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

fn extract_static_lib_name(spec: &str) -> Option<&str> {
    let rest = spec.strip_prefix("static")?;
    let (_, name) = rest.split_once('=')?;
    let name = name.split(':').next().unwrap_or(name).trim();
    (!name.is_empty()).then_some(name)
}

fn collect_link_search_dirs(args: &[OsString]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].to_string_lossy();
        let raw_dir = if arg == "-L" {
            idx += 1;
            args.get(idx).map(|value| value.to_string_lossy())
        } else {
            arg.strip_prefix("-L").map(std::borrow::Cow::Borrowed)
        };
        if let Some(raw) = raw_dir {
            let trimmed = raw
                .strip_prefix("native=")
                .or_else(|| raw.strip_prefix("all="))
                .or_else(|| raw.strip_prefix("dependency="))
                .or_else(|| raw.strip_prefix("crate="))
                .unwrap_or(raw.as_ref());
            if !trimmed.is_empty() {
                dirs.push(PathBuf::from(trimmed));
            }
        }
        idx += 1;
    }
    dirs
}

fn hash_static_archive_for_name(name: &str, search_dirs: &[PathBuf], out: &mut Vec<u8>) {
    let candidates = [
        format!("lib{name}.a"),
        format!("{name}.lib"),
        format!("{name}.a"),
    ];
    for dir in search_dirs {
        for candidate in &candidates {
            let path = dir.join(candidate);
            if path.is_file() {
                if let Ok(bytes) = fs::read(&path) {
                    out.extend_from_slice(b"\0STATIC:");
                    out.extend_from_slice(path.to_string_lossy().as_bytes());
                    out.push(0);
                    out.extend_from_slice(&bytes);
                    return;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_rlib_cache_keys(
    rustc_id: &str,
    crate_root: &Path,
    runtime_rlib: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    strip_symbols: bool,
    effective_link_args: &[OsString],
) -> (String, String) {
    let mut rs_files = Vec::new();
    collect_rs_files_sorted(&crate_root.join("src"), &mut rs_files);
    let mut rs_buf = Vec::new();
    rs_buf.extend_from_slice(rustc_id.as_bytes());
    rs_buf.push(0);
    rs_buf.extend_from_slice(machine_target.rust_target_triple().as_bytes());
    rs_buf
        .extend_from_slice(format!("|{profile:?}|{panic_strategy:?}|{strip_symbols}|").as_bytes());
    rs_buf.extend_from_slice(runtime_rlib.to_string_lossy().as_bytes());
    if let Ok(rt_bytes) = fs::read(runtime_rlib) {
        rs_buf.push(0);
        rs_buf.extend_from_slice(&rt_bytes);
    }
    for f in &rs_files {
        rs_buf.extend_from_slice(b"\0FILE:");
        rs_buf.extend_from_slice(f.to_string_lossy().as_bytes());
        rs_buf.push(0);
        if let Ok(bytes) = fs::read(f) {
            rs_buf.extend_from_slice(&bytes);
        }
    }
    let rs_digest = asma::content_digest_hex(&rs_buf);

    let search_dirs = collect_link_search_dirs(effective_link_args);
    let mut full_buf = rs_digest.as_bytes().to_vec();
    let mut idx = 0;
    while idx < effective_link_args.len() {
        let arg = &effective_link_args[idx];
        full_buf.push(0);
        let arg_str = arg.to_string_lossy();
        full_buf.extend_from_slice(arg_str.as_bytes());
        if let Some(path_str) = arg_str.strip_prefix("link-arg=") {
            let p = Path::new(path_str);
            if p.is_file() {
                if let Ok(bytes) = fs::read(p) {
                    full_buf.push(0);
                    full_buf.extend_from_slice(&bytes);
                }
            }
        } else if arg_str == "-l" {
            if let Some(next) = effective_link_args.get(idx + 1) {
                let next_str = next.to_string_lossy();
                if let Some(lib_name) = extract_static_lib_name(&next_str) {
                    hash_static_archive_for_name(lib_name, &search_dirs, &mut full_buf);
                }
            }
        } else if let Some(spec) = arg_str.strip_prefix("-l") {
            if let Some(lib_name) = extract_static_lib_name(spec) {
                hash_static_archive_for_name(lib_name, &search_dirs, &mut full_buf);
            }
        }
        idx += 1;
    }
    let full_digest = asma::content_digest_hex(&full_buf);
    (rs_digest, full_digest)
}

#[allow(clippy::too_many_arguments)]
fn try_fast_asm_relink_or_cache(
    crate_root: &Path,
    main_rs: &Path,
    runtime_rlib: &Path,
    binary_path: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    strip_symbols: bool,
    effective_link_args: &[OsString],
) -> BackendResult<Option<PathBuf>> {
    let Ok(main_src) = fs::read_to_string(main_rs) else {
        return Ok(None);
    };
    if !main_src.contains("mod packages;") || !main_src.contains("\nfn main() {") {
        return Ok(None);
    }

    let rustc_id = crate::identity::rustc_identity();
    let (rs_digest, full_digest) = compute_rlib_cache_keys(
        &rustc_id,
        crate_root,
        runtime_rlib,
        machine_target,
        profile,
        panic_strategy,
        strip_symbols,
        effective_link_args,
    );

    let cache_root = crate_root
        .parent()
        .unwrap_or(crate_root)
        .join(".fol_rlib_cache");
    let cache_dir = cache_root.join(&rs_digest[..16]);
    fs::create_dir_all(&cache_dir).map_err(|e| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create rlib cache dir '{}': {e}",
                cache_dir.display()
            ),
        )
    })?;
    let cached_bin = cache_dir.join(format!("bin_{}", &full_digest[..16]));
    if cached_bin.is_file() {
        copy_file_atomically(&cached_bin, binary_path).map_err(|e| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to restore cached binary '{}': {e}",
                    binary_path.display()
                ),
            )
        })?;
        return Ok(Some(binary_path.to_path_buf()));
    }
    let cached_rlib = cache_dir.join("libfol_app.rlib");
    let runtime_dir = runtime_rlib.parent().unwrap_or_else(|| Path::new("."));

    if !cached_rlib.is_file() {
        let packages_mod = crate_root.join("src").join("packages").join("mod.rs");
        let lib_src = main_src
            .replacen(
                "mod packages;",
                &format!("#[path = {:?}]\nmod packages;", packages_mod),
                1,
            )
            .replacen("\nfn main() {", "\npub fn __fol_cached_main() {", 1);
        let lib_rs = cache_dir.join("lib.rs");
        write_bytes_atomically(&lib_rs, lib_src.as_bytes()).map_err(|e| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to write cached rlib root '{}': {e}",
                    lib_rs.display()
                ),
            )
        })?;
        let tmp_rlib = unique_temp_path(&cached_rlib);
        let mut rlib_cmd = Command::new("rustc");
        rlib_cmd
            .current_dir(crate_root)
            .arg("--crate-name")
            .arg("fol_app")
            .arg("--edition=2021")
            .arg("--cap-lints")
            .arg("allow")
            .arg("--target")
            .arg(machine_target.rust_target_triple())
            .arg("--crate-type")
            .arg("rlib")
            .arg(&lib_rs)
            .arg("--extern")
            .arg(format!("fol_runtime={}", runtime_rlib.display()))
            .arg("-L")
            .arg(format!("dependency={}", runtime_dir.display()))
            .arg("-o")
            .arg(&tmp_rlib);
        apply_rustc_profile_args(&mut rlib_cmd, profile, panic_strategy);
        let out = rlib_cmd.output().map_err(|e| {
            let _ = fs::remove_file(&tmp_rlib);
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!("failed to launch rustc for cached rlib: {e}"),
            )
        })?;
        if !out.status.success() {
            let _ = fs::remove_file(&tmp_rlib);
            return Ok(None);
        }
        if let Err(error) = fs::rename(&tmp_rlib, &cached_rlib) {
            let _ = fs::remove_file(&tmp_rlib);
            if !cached_rlib.is_file() {
                return Err(BackendError::new(
                    BackendErrorKind::BuildFailure,
                    format!(
                        "failed to publish cached rlib '{}': {error}",
                        cached_rlib.display()
                    ),
                ));
            }
        }
    }

    let stub_rs = cache_dir.join("relink_main.rs");
    if !stub_rs.is_file() {
        let _ = write_bytes_atomically(
            &stub_rs,
            b"extern crate fol_app;\nfn main() { fol_app::__fol_cached_main(); }\n",
        );
    }
    crate::progress::notify(crate::BackendProgressEvent::CompileAndLink {
        product: "executable",
        target: machine_target.rust_target_triple().to_string(),
    });
    let mut link_cmd = Command::new("rustc");
    link_cmd
        .current_dir(crate_root)
        .arg("--crate-name")
        .arg(rustc_crate_name_for_generated_crate(crate_root)?)
        .arg("--edition=2021")
        .arg("--cap-lints")
        .arg("allow")
        .arg("--target")
        .arg(machine_target.rust_target_triple())
        .arg("--crate-type")
        .arg("bin")
        .arg(&stub_rs)
        .arg("--extern")
        .arg(format!("fol_app={}", cached_rlib.display()))
        .arg("--extern")
        .arg(format!("fol_runtime={}", runtime_rlib.display()))
        .arg("-L")
        .arg(format!("dependency={}", cache_dir.display()))
        .arg("-L")
        .arg(format!("dependency={}", runtime_dir.display()))
        .arg("-o")
        .arg(binary_path);
    match profile {
        BackendBuildProfile::Debug => {
            link_cmd.arg("-C").arg("opt-level=0");
            if panic_strategy == crate::config::BackendPanicStrategy::Abort {
                link_cmd.arg("-C").arg("panic=abort");
            }
            apply_target_cpu_arg(&mut link_cmd);
        }
        BackendBuildProfile::Release
        | BackendBuildProfile::ReleaseFast
        | BackendBuildProfile::ReleaseSmall => {
            apply_rustc_profile_args(&mut link_cmd, profile, panic_strategy);
            apply_final_release_args(
                &mut link_cmd,
                profile,
                crate::model::BackendProductKind::Executable,
                strip_symbols,
            );
        }
    }
    link_cmd.args(effective_link_args);
    let out = link_cmd.output().map_err(|e| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!("failed to launch rustc fast relink: {e}"),
        )
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            summarize_rustc_failure(&stub_rs, &stdout, &stderr),
        ));
    }
    if wait_for_emitted_path(binary_path).is_none() {
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "fast relink reported success but '{}' did not appear",
                binary_path.display()
            ),
        ));
    }
    let _ = copy_file_atomically(binary_path, &cached_bin);
    Ok(Some(binary_path.to_path_buf()))
}

pub fn emit_backend_artifact(
    session: &BackendSession,
    config: &BackendConfig,
    output_root: &Path,
) -> BackendResult<BackendArtifact> {
    if config.target == crate::BackendTarget::DirectDev {
        return crate::direct::emit_direct_dev_binary(session, config, output_root);
    }
    if config.machine_target.execution() == fol_types::TargetExecution::BrowserWasm {
        crate::progress::notify(crate::BackendProgressEvent::Codegen);
        if config.mode != BackendMode::BuildArtifact {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "browser Wasm requires backend build-artifact mode",
            ));
        }
        match crate::direct::DirectBackendPreference::from_env() {
            crate::direct::DirectBackendPreference::Rust => {}
            crate::direct::DirectBackendPreference::Direct => {
                super::wasm::validate_config(config)?;
                let plan = crate::direct::check_wasm32_direct_eligibility(session, config)
                    .map_err(|reason| {
                        BackendError::new(BackendErrorKind::Unsupported, reason.to_string())
                    })?;
                return crate::direct::emit_direct_browser_wasm_module(
                    session,
                    config,
                    output_root,
                    &plan,
                );
            }
            crate::direct::DirectBackendPreference::Auto => {
                if super::wasm::validate_config(config).is_ok() {
                    if let Ok(plan) =
                        crate::direct::check_wasm32_direct_eligibility(session, config)
                    {
                        return crate::direct::emit_direct_browser_wasm_module(
                            session,
                            config,
                            output_root,
                            &plan,
                        );
                    }
                }
            }
        }
        let source = emit_generated_crate_skeleton_for_config(session, config)?;
        crate::progress::notify(crate::BackendProgressEvent::WasmLink {
            target: config.machine_target.rust_target_triple().to_string(),
        });
        return super::wasm::build_module(&source, config, output_root);
    }
    if let Some(board) = config.board() {
        crate::progress::notify(crate::BackendProgressEvent::Codegen);
        let source = emit_generated_crate_skeleton_for_config(session, config)?;
        if config.mode != BackendMode::BuildArtifact {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "board images require backend build-artifact mode",
            ));
        }
        crate::progress::notify(crate::BackendProgressEvent::FirmwareLink {
            board: board.as_str().to_string(),
        });
        return super::freestanding::build_image(&source, config, board, output_root);
    }
    if config.machine_target.supports_freestanding_c_archive() {
        crate::progress::notify(crate::BackendProgressEvent::Codegen);
        let source = emit_generated_crate_skeleton_for_config(session, config)?;
        if config.mode != BackendMode::BuildArtifact {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                "freestanding C archives require backend build-artifact mode",
            ));
        }
        crate::progress::notify(crate::BackendProgressEvent::ArchiveLink {
            target: config.machine_target.rust_target_triple().to_string(),
        });
        return super::c_archive::build_library(&source, config, output_root);
    }
    if config.mode == BackendMode::BuildArtifact {
        match crate::direct::DirectBackendPreference::from_env() {
            crate::direct::DirectBackendPreference::Rust => {}
            crate::direct::DirectBackendPreference::Direct => {
                return crate::direct::emit_direct_dev_binary(session, config, output_root);
            }
            crate::direct::DirectBackendPreference::Auto
                if config.build_profile == BackendBuildProfile::Debug =>
            {
                if let Ok(plan) = crate::direct::check_direct_eligibility(session, config) {
                    return crate::direct::emit_direct_dev_binary_with_plan(
                        session,
                        config,
                        output_root,
                        &plan,
                    );
                }
            }
            crate::direct::DirectBackendPreference::Auto => {}
        }
    }
    if let Some(plan) = &config.auxiliary_rust_plan {
        if !matches!(config.mode, BackendMode::BuildArtifact) {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "auxiliary Rust plans require backend build-artifact mode",
            ));
        }
        plan.validate_for_build(&config.machine_target, config.build_profile)?;
    }
    let paths = prepare_backend_build_paths(output_root)?;
    let build_root = PathBuf::from(&paths.build_root);
    crate::progress::notify(crate::BackendProgressEvent::Codegen);
    let source_artifact = emit_generated_crate_skeleton_for_config(session, config)?;
    let crate_root = write_generated_crate(&build_root, &source_artifact)?;

    if matches!(config.mode, BackendMode::EmitSource) {
        let BackendArtifact::RustSourceCrate { files, .. } = source_artifact else {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "generated crate skeleton produced an unexpected artifact type",
            ));
        };
        return Ok(BackendArtifact::RustSourceCrate {
            root: crate_root.display().to_string(),
            files,
        });
    }

    // Rendered once, before either driver: the plan is validated at the graph
    // layer, and what reaches rustc is a structured argv rather than a flag
    // string anyone could have concatenated.
    let mut native_link_args: Vec<OsString> = config
        .native_link_plan
        .as_ref()
        .map(|plan| plan.to_rustc_args())
        .unwrap_or_default();
    let asm_objects = super::asm_object::emit_workspace_asm_objects(session, config, &build_root)?;
    if config.product_kind() != crate::model::BackendProductKind::StaticLibrary {
        for asm_obj in &asm_objects {
            native_link_args.push(OsString::from("-C"));
            let mut arg = OsString::from("link-arg=");
            arg.push(asm_obj.as_os_str());
            native_link_args.push(arg);
        }
    }
    native_link_args.extend(sanitizer_link_args(config)?);
    let panic_strategy = select_panic_strategy(session, config);
    let strip_symbols = config.sanitizers.is_empty();
    let built_binary = match config.mode {
        BackendMode::EmitSource => unreachable!("emit source handled above"),
        BackendMode::BuildArtifact => match &config.auxiliary_rust_plan {
            Some(plan) => build_generated_crate_with_rustc_impl(
                &crate_root,
                &paths,
                &config.machine_target,
                config.build_profile,
                panic_strategy,
                strip_symbols,
                Some(plan),
                plan.final_rustc_argv(),
                config.product_kind(),
                &native_link_args,
            )?,
            None => build_generated_crate_with_rustc_impl(
                &crate_root,
                &paths,
                &config.machine_target,
                config.build_profile,
                panic_strategy,
                strip_symbols,
                None,
                &[],
                config.product_kind(),
                &native_link_args,
            )?,
        },
    };
    if config.product_kind() == crate::model::BackendProductKind::StaticLibrary
        && !asm_objects.is_empty()
    {
        archive_asm_objects_into_staticlib(&built_binary, &asm_objects)?;
    }
    let final_binary_dir = PathBuf::from(&paths.bin_root);
    let target_dir = config.machine_target.rust_target_directory_name();
    let final_binary_dir = final_binary_dir.join(target_dir);
    fs::create_dir_all(&final_binary_dir).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to create target-scoped binary dir '{}': {error}",
                final_binary_dir.display()
            ),
        )
    })?;
    let final_binary = final_binary_dir.join(built_binary.file_name().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "built binary '{}' does not have a file name",
                built_binary.display()
            ),
        )
    })?);
    // rustc has exited and closed the built executable. Move that inode into
    // its public output path instead of copying it in this multi-threaded
    // parent process: a concurrent fork can briefly inherit a copy writer and
    // make immediate execution fail with Linux ETXTBSY.
    fs::rename(&built_binary, &final_binary).map_err(|error| {
        BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "failed to publish built binary '{}' as '{}': {error}",
                built_binary.display(),
                final_binary.display()
            ),
        )
    })?;

    if !config.keep_build_dir {
        fs::remove_dir_all(&crate_root).map_err(|error| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!(
                    "failed to remove generated crate dir '{}': {error}",
                    crate_root.display()
                ),
            )
        })?;
    }

    Ok(BackendArtifact::CompiledBinary {
        crate_root: crate_root.display().to_string(),
        binary_path: final_binary.display().to_string(),
    })
}

fn late_musl_libc_args(
    target: &ResolvedTarget,
    product_kind: crate::model::BackendProductKind,
) -> BackendResult<Vec<OsString>> {
    if target.os() != fol_types::TargetOs::Linux
        || target.env() != fol_types::TargetEnv::Musl
        || !matches!(
            product_kind,
            crate::model::BackendProductKind::Executable
                | crate::model::BackendProductKind::TestExecutable
        )
    {
        return Ok(Vec::new());
    }

    // Revisit rustc's self-contained musl archive after the exact native input paths.
    let triple = target.rust_target_triple();
    let output = Command::new("rustc")
        .args(["--print", "target-libdir", "--target", triple])
        .output()
        .map_err(|error| {
            BackendError::new(
                BackendErrorKind::BuildFailure,
                format!("could not query rustc target-libdir for '{triple}': {error}"),
            )
        })?;
    let target_libdir = String::from_utf8_lossy(&output.stdout);
    let target_libdir = Path::new(target_libdir.trim());
    if !output.status.success() || !target_libdir.is_absolute() {
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "rustc returned no absolute target-libdir for '{triple}': {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    let libc = target_libdir.join("self-contained/libc.a");
    if !libc.is_file() {
        return Err(BackendError::new(
            BackendErrorKind::BuildFailure,
            format!(
                "self-contained musl libc archive '{}' is missing",
                libc.display()
            ),
        ));
    }
    let mut arg = OsString::from("link-arg=");
    arg.push(libc);
    Ok(vec![OsString::from("-C"), arg])
}

/// The link arguments that carry the configured sanitizer runtimes.
///
/// Only a product rustc links gets them. A static library is linked by its C
/// consumer, which carries the runtime itself, so the archive is unchanged.
/// Default linker libraries are re-enabled, which lets the driver place its
/// sanitizer runtime first in the library list.
pub(crate) fn sanitizer_link_args(config: &BackendConfig) -> BackendResult<Vec<OsString>> {
    let Some(flag) = crate::BackendSanitizer::driver_flag(&config.sanitizers) else {
        return Ok(Vec::new());
    };
    let target = &config.machine_target;
    if target.os() != fol_types::TargetOs::Linux || target.env() != fol_types::TargetEnv::Gnu {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "sanitizers link only on Linux GNU targets, and '{}' is not one",
                target.rust_target_triple()
            ),
        ));
    }
    match config.product_kind() {
        crate::model::BackendProductKind::Executable
        | crate::model::BackendProductKind::TestExecutable
        | crate::model::BackendProductKind::SharedLibrary => Ok(vec![
            OsString::from("-C"),
            OsString::from("default-linker-libraries=yes"),
            OsString::from("-C"),
            OsString::from(format!("link-arg={flag}")),
        ]),
        crate::model::BackendProductKind::StaticLibrary
        | crate::model::BackendProductKind::Object => Ok(Vec::new()),
    }
}

pub fn summarize_emitted_artifact(artifact: &BackendArtifact) -> String {
    match artifact {
        BackendArtifact::RustSourceCrate { root, files } => format!(
            "generated Rust crate root={root} files={}",
            files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        BackendArtifact::CompiledBinary {
            crate_root,
            binary_path,
        } => format!("compiled backend artifact crate_root={crate_root} binary={binary_path}"),
        BackendArtifact::FirmwareImage {
            board,
            image_path,
            link_map_path,
            ..
        } => format!(
            "compiled firmware for {} image={image_path} map={link_map_path}",
            board.as_str()
        ),
        BackendArtifact::BrowserModule {
            module_path,
            abi_path,
            ..
        } => {
            format!("compiled browser module wasm={module_path} abi={abi_path}")
        }
    }
}

#[cfg(test)]
mod link_failure_tests {
    use super::*;

    /// Both linkers' spellings of an undefined symbol, read the same way.
    #[test]
    fn undefined_symbols_are_read_from_either_linker() {
        let gnu = "ld: lib.a(o.o): in function `f':\n\
                   c.c:(.text+0x8): undefined reference to `helper'\n\
                   collect2: error: ld returned 1 exit status";
        assert_eq!(undefined_symbols(gnu), vec!["helper".to_string()]);

        let apple = "Undefined symbols for architecture arm64:\n  \
                     \"_helper\", referenced from:\n      _f in lib.a(o.o)";
        assert_eq!(undefined_symbols(apple), vec!["helper".to_string()]);
    }

    /// A symbol reported at several call sites is one missing symbol.
    #[test]
    fn a_repeated_symbol_is_reported_once() {
        let stderr = "c.c:(.text+0x8): undefined reference to `helper'\n\
                      c.c:(.text+0x20): undefined reference to `helper'";
        assert_eq!(undefined_symbols(stderr), vec!["helper".to_string()]);
    }

    /// An input that could not be opened is a different failure.
    #[test]
    fn an_unopened_input_is_not_read_as_a_missing_symbol() {
        let stderr = "ld: cannot find -lnosuch\nld: cannot find /store/lib.a";
        assert_eq!(
            unopened_inputs(stderr),
            vec!["-lnosuch".to_string(), "/store/lib.a".to_string()]
        );
        assert!(undefined_symbols(stderr).is_empty());
    }

    /// The archive a linker blamed, so the report names where to look.
    #[test]
    fn the_referencing_input_is_recovered() {
        let stderr = "/nix/store/bin/ld: /pkg/native/libdigest.a(digest.o): in function `sum':\n\
                      digest.c:(.text+0x28): undefined reference to `helper'";
        assert_eq!(
            referencing_inputs(stderr),
            vec!["/pkg/native/libdigest.a(digest.o)".to_string()]
        );
    }

    /// A failure that is not a link failure keeps rustc's own errors, and
    /// leaves its notes and command lines in the log.
    #[test]
    fn a_compile_failure_reports_the_errors_not_the_notes() {
        let fixture = fol_testkit::TempFixture::new("fol-link-summary");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let summary = summarize_rustc_failure(
            &fixture.path().join("main.rs"),
            "",
            "error[E0308]: mismatched types\n  = note: expected `u8`\nerror: aborting",
        );
        assert!(summary.contains("E0308"), "{summary}");
        assert!(!summary.contains("expected `u8`"), "{summary}");
        assert!(summary.contains("the full output is at"), "{summary}");
        // Nothing is discarded: the note is in the log, just not in the error.
        let log = std::fs::read_to_string(fixture.path().join("link-error.log"))
            .expect("the log should be written");
        assert!(log.contains("expected `u8`"), "{log}");
    }
}

#[cfg(test)]
mod emitted_path_tests {
    use super::*;

    /// A file already there costs one poll.
    ///
    /// The budget exists for a loaded runner, and it must not be paid by the
    /// common case: every successful compile goes through here.
    #[test]
    fn an_existing_path_returns_immediately() {
        let fixture = fol_testkit::TempFixture::new("fol-emitted-path");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let path = fixture.path().join("binary");
        std::fs::write(&path, b"x").expect("the file should be writable");

        let waited = wait_for_emitted_path(&path).expect("an existing path is found");
        assert!(
            waited < Duration::from_millis(50),
            "an existing path should not wait: {waited:?}"
        );
    }

    /// A file that appears late is still found.
    ///
    /// This is the CI case: rustc has reported success and the file is coming.
    /// The old budget was 200ms in total, which a shared runner overran.
    #[test]
    fn a_late_path_is_waited_for() {
        let fixture = fol_testkit::TempFixture::new("fol-emitted-late");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let path = fixture.path().join("binary");

        let writer = path.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            std::fs::write(&writer, b"x").expect("the file should be writable");
        });

        let waited = wait_for_emitted_path(&path);
        handle.join().expect("the writer should finish");
        assert!(
            waited.is_some(),
            "a path that appears after 400ms must still be found; the old \
             budget of 200ms would have missed it"
        );
    }

    /// A file that never appears gives up rather than hanging.
    #[test]
    fn a_missing_path_gives_up() {
        let fixture = fol_testkit::TempFixture::new("fol-emitted-missing");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let started = std::time::Instant::now();
        assert!(wait_for_emitted_path(&fixture.path().join("never")).is_none());
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "giving up should be bounded"
        );
    }
}

#[cfg(test)]
mod sanitizer_link_tests {
    use super::*;
    use crate::BackendSanitizer;
    use fol_build::plan::ResolvedArtifactKind;

    fn config_for(kind: ResolvedArtifactKind, triple: &str, raw: &str) -> BackendConfig {
        let target = ResolvedTarget::resolve(triple).unwrap();
        BackendConfig {
            machine_target: target.clone(),
            sanitizers: BackendSanitizer::parse_list(raw).unwrap(),
            artifact_plan: Some(fol_build::plan::ResolvedArtifactPlan {
                name: "core".to_string(),
                kind,
                provenance: Default::default(),
                root_source: "src/main.fol".to_string(),
                inputs: Vec::new(),
                fol_model: Default::default(),
                target,
                optimize: fol_build::option::BuildOptimizeMode::Debug,
                board: None,
                abi: Default::default(),
                link_plan: Default::default(),
                native_attachments: Default::default(),
                outputs: Vec::new(),
                installs: Vec::new(),
            }),
            ..BackendConfig::default()
        }
    }

    #[test]
    fn a_sanitizer_list_is_sorted_deduplicated_and_closed() {
        assert_eq!(
            BackendSanitizer::parse_list("undefined,address,undefined").unwrap(),
            vec![BackendSanitizer::Address, BackendSanitizer::Undefined]
        );
        let error = BackendSanitizer::parse_list("address,thread").unwrap_err();
        assert!(error.contains("unknown sanitizer 'thread'"), "{error}");
        assert!(error.contains("address, undefined"), "{error}");
    }

    #[test]
    fn an_executable_link_carries_the_driver_runtime_flag() {
        for kind in [
            ResolvedArtifactKind::Executable,
            ResolvedArtifactKind::TestExecutable,
            ResolvedArtifactKind::SharedLibrary,
        ] {
            let config = config_for(kind, "x86_64-unknown-linux-gnu", "undefined,address");
            assert_eq!(
                sanitizer_link_args(&config).unwrap(),
                vec![
                    OsString::from("-C"),
                    OsString::from("default-linker-libraries=yes"),
                    OsString::from("-C"),
                    OsString::from("link-arg=-fsanitize=address,undefined"),
                ]
            );
        }
    }

    #[test]
    fn an_archive_and_an_unsanitized_link_are_unchanged() {
        let archive = config_for(
            ResolvedArtifactKind::StaticLibrary,
            "x86_64-unknown-linux-gnu",
            "address",
        );
        assert!(sanitizer_link_args(&archive).unwrap().is_empty());
        let plain = BackendConfig::default();
        assert!(sanitizer_link_args(&plain).unwrap().is_empty());
    }

    #[test]
    fn a_target_without_the_runtime_is_refused() {
        let musl = config_for(
            ResolvedArtifactKind::Executable,
            "x86_64-unknown-linux-musl",
            "address",
        );
        let error = sanitizer_link_args(&musl).unwrap_err();
        assert!(
            error.to_string().contains("only on Linux GNU targets")
                && error.to_string().contains("x86_64-unknown-linux-musl"),
            "{error}"
        );
    }

    #[test]
    fn rlib_cache_keys_invalidate_on_rustc_identity_and_static_archive_changes() {
        let fixture = fol_testkit::TempFixture::new("fol_rlib_cache_key_test");
        let crate_root = fixture.path().join("crate");
        let src_dir = crate_root.join("src");
        let lib_dir = fixture.path().join("libs");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();
        fs::write(src_dir.join("main.rs"), "fn main() {}\n").unwrap();
        let runtime_rlib = fixture.path().join("libfol_runtime.rlib");
        fs::write(&runtime_rlib, b"runtime-v1").unwrap();
        let static_archive = lib_dir.join("libhelper.a");
        fs::write(&static_archive, b"archive-v1").unwrap();

        let target = ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
        let link_args = vec![
            OsString::from("-L"),
            OsString::from(format!("native={}", lib_dir.display())),
            OsString::from("-lstatic=helper"),
        ];

        let (rs_a, full_a) = compute_rlib_cache_keys(
            "rustc 1.85.0",
            &crate_root,
            &runtime_rlib,
            &target,
            BackendBuildProfile::Release,
            crate::config::BackendPanicStrategy::Unwind,
            true,
            &link_args,
        );
        let (rs_b, full_b) = compute_rlib_cache_keys(
            "rustc 1.86.0",
            &crate_root,
            &runtime_rlib,
            &target,
            BackendBuildProfile::Release,
            crate::config::BackendPanicStrategy::Unwind,
            true,
            &link_args,
        );
        assert_ne!(rs_a, rs_b, "rustc identity must invalidate rs cache key");
        assert_ne!(
            full_a, full_b,
            "rustc identity must invalidate full cache key"
        );

        fs::write(&static_archive, b"archive-v2").unwrap();
        let (rs_c, full_c) = compute_rlib_cache_keys(
            "rustc 1.85.0",
            &crate_root,
            &runtime_rlib,
            &target,
            BackendBuildProfile::Release,
            crate::config::BackendPanicStrategy::Unwind,
            true,
            &link_args,
        );
        assert_eq!(rs_a, rs_c);
        assert_ne!(
            full_a, full_c,
            "-lstatic= archive byte edits must invalidate full cache key"
        );
    }

    #[test]
    fn write_bytes_atomically_replaces_file_without_leaving_temp_files() {
        let fixture = fol_testkit::TempFixture::new("fol_atomic_write_test");
        fs::create_dir_all(fixture.path()).unwrap();
        let target = fixture.path().join("cached.o");
        write_bytes_atomically(&target, b"first").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");
        write_bytes_atomically(&target, b"second-payload").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second-payload");
        let entries: Vec<_> = fs::read_dir(fixture.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["cached.o".to_string()]);
    }

    #[test]
    fn copy_file_atomically_preserves_executable_permissions() {
        let fixture = fol_testkit::TempFixture::new("fol_atomic_copy_perms_test");
        fs::create_dir_all(fixture.path()).unwrap();
        let src = fixture.path().join("src_bin");
        let dst = fixture.path().join("dst_bin");
        fs::write(&src, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
        }
        copy_file_atomically(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"#!/bin/sh\nexit 0\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&dst).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        let mut entries: Vec<_> = fs::read_dir(fixture.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["dst_bin".to_string(), "src_bin".to_string()]);
    }
}
