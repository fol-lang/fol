//! One compiled runtime per key, shared by every generated crate under one
//! output root.
//!
//! The key covers what the rlib is made from: the rustc that compiles it, every
//! file of the runtime source, and the full runtime rustc command line, which
//! already names the target, the profile, and any extra flags. A build with
//! different flags therefore gets its own entry rather than another's rlib.

use crate::{
    BackendBuildPaths, BackendBuildProfile, BackendError, BackendErrorKind, BackendResult,
    ResolvedTarget,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const RUNTIME_RLIB: &str = "libfol_runtime.rlib";
const LAST_USED: &str = "last-used";
/// An entry or generated crate no build has touched for this long is removed.
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A staging directory this old belongs to a build that died.
const ABANDONED_AFTER: Duration = Duration::from_secs(60 * 60);
const GENERATED_CRATE_PREFIX: &str = "fol-build-";

/// The runtime rlib for `machine_target` and `profile`, compiled on first use
/// of its key and reused after.
pub(crate) fn cached_runtime_rlib(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> BackendResult<PathBuf> {
    cached_runtime_rlib_with_panic(
        paths,
        machine_target,
        profile,
        crate::config::BackendPanicStrategy::Unwind,
    )
}

pub(crate) fn cached_runtime_rlib_with_panic(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
) -> BackendResult<PathBuf> {
    let runtime_source = super::runtime::backend_runtime_source_entry();
    let source_root = runtime_source
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            build_failure(format!(
                "runtime entry '{}' has no parent",
                runtime_source.display()
            ))
        })?;
    let probe = super::build::configure_runtime_rustc_command_with_panic(
        &runtime_source,
        Path::new("."),
        machine_target,
        profile,
        panic_strategy,
    )?;
    let key = runtime_cache_key(&source_root, &probe)?;
    let domain = super::runtime::backend_runtime_build_dir(paths, machine_target, profile)?;
    let entry = domain.join(&key);
    let rlib = entry.join(RUNTIME_RLIB);
    if !rlib.is_file() {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCompiling {
            target: machine_target.rust_target_triple().to_string(),
        });
        compile_entry(
            &runtime_source,
            &domain,
            &key,
            machine_target,
            profile,
            panic_strategy,
        )?;
    } else {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
            target: machine_target.rust_target_triple().to_string(),
        });
    }
    // Marks the entry as in use, so the sweep keeps it.
    let _ = fs::write(entry.join(LAST_USED), b"");
    sweep(&domain, &key, |name| name != key);
    sweep(Path::new(&paths.build_root), &key, |name| {
        name.starts_with(GENERATED_CRATE_PREFIX)
    });
    Ok(rlib)
}

fn compile_entry(
    runtime_source: &Path,
    domain: &Path,
    key: &str,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
) -> BackendResult<()> {
    let entry = domain.join(key);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let staging = domain.join(format!(".{key}.{}.{nanos}", std::process::id()));
    fs::create_dir_all(&staging).map_err(|error| {
        build_failure(format!(
            "failed to create runtime staging dir '{}': {error}",
            staging.display()
        ))
    })?;
    let mut command = super::build::configure_runtime_rustc_command_with_panic(
        runtime_source,
        &staging,
        machine_target,
        profile,
        panic_strategy,
    )?;
    let output = command.output().map_err(|error| {
        let _ = fs::remove_dir_all(&staging);
        build_failure(format!(
            "failed to launch rustc for runtime '{}': {error}",
            runtime_source.display()
        ))
    })?;
    if !output.status.success() {
        let _ = fs::remove_dir_all(&staging);
        return Err(build_failure(format!(
            "rustc failed for runtime '{}'\nstdout:\n{}\nstderr:\n{}",
            runtime_source.display(),
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if !staging.join(RUNTIME_RLIB).is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err(build_failure(format!(
            "rustc succeeded but runtime artifact '{}' is missing",
            staging.join(RUNTIME_RLIB).display()
        )));
    }
    // A concurrent build of the same key may have published first; its rlib is
    // the same, so losing the rename is success.
    match fs::rename(&staging, &entry) {
        Ok(()) => Ok(()),
        Err(_) if entry.join(RUNTIME_RLIB).is_file() => {
            let _ = fs::remove_dir_all(&staging);
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(build_failure(format!(
                "failed to publish runtime '{}': {error}",
                entry.display()
            )))
        }
    }
}

/// The cache key: a hash of the rustc version, the runtime rustc arguments, and
/// every runtime source file with its path.
fn runtime_cache_key(source_root: &Path, probe: &std::process::Command) -> BackendResult<String> {
    let mut rendered = Vec::new();
    rendered.extend_from_slice(crate::identity::rustc_identity().as_bytes());
    rendered.push(0);
    for argument in probe.get_args() {
        rendered.extend_from_slice(argument.as_encoded_bytes());
        rendered.push(0);
    }
    let mut files = Vec::new();
    collect_files(source_root, &mut files)?;
    files.sort();
    for file in files {
        let relative = file.strip_prefix(source_root).unwrap_or(&file);
        rendered.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        rendered.push(0);
        let bytes = fs::read(&file).map_err(|error| {
            build_failure(format!(
                "failed to read runtime source '{}': {error}",
                file.display()
            ))
        })?;
        rendered.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        rendered.extend_from_slice(&bytes);
    }
    Ok(format!("{:016x}", crate::identity::fnv1a64(&rendered)))
}

fn collect_files(directory: &Path, files: &mut Vec<PathBuf>) -> BackendResult<()> {
    let entries = fs::read_dir(directory).map_err(|error| {
        build_failure(format!(
            "failed to read runtime source dir '{}': {error}",
            directory.display()
        ))
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// Removes the entries of `directory` that `stale_candidate` selects and no
/// build has used within [`STALE_AFTER`], and staging dirs older than
/// [`ABANDONED_AFTER`]. Failures are ignored: a sweep never fails a build.
fn sweep(directory: &Path, key: &str, stale_candidate: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !path.is_dir() || name == key {
            continue;
        }
        let limit = if name.starts_with('.') {
            ABANDONED_AFTER
        } else if stale_candidate(&name) {
            STALE_AFTER
        } else {
            continue;
        };
        if last_touched(&path)
            .is_some_and(|touched| now.duration_since(touched).is_ok_and(|age| age > limit))
        {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// The newest modification time of `path` and its direct entries.
fn last_touched(path: &Path) -> Option<SystemTime> {
    let mut newest = fs::metadata(path).and_then(|meta| meta.modified()).ok()?;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            if let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) {
                newest = newest.max(modified);
            }
        }
    }
    Some(newest)
}

fn build_failure(message: String) -> BackendError {
    BackendError::new(BackendErrorKind::BuildFailure, message)
}

#[cfg(test)]
mod tests {
    use super::{last_touched, runtime_cache_key, sweep};
    use std::fs;

    #[test]
    fn the_key_moves_with_runtime_source_and_arguments() {
        let fixture = fol_testkit::TempFixture::new("runtime_cache_key");
        let root = fixture.path().join("src");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("lib.rs"), "pub fn a() {}").unwrap();
        let mut command = std::process::Command::new("rustc");
        command.arg("--edition=2021");
        let first = runtime_cache_key(&root, &command).unwrap();
        assert_eq!(first, runtime_cache_key(&root, &command).unwrap());

        fs::write(root.join("lib.rs"), "pub fn b() {}").unwrap();
        let edited = runtime_cache_key(&root, &command).unwrap();
        assert_ne!(first, edited);

        command.arg("-Cdebug-assertions=on");
        assert_ne!(edited, runtime_cache_key(&root, &command).unwrap());
    }

    #[test]
    fn a_sweep_keeps_the_current_and_recent_entries() {
        let fixture = fol_testkit::TempFixture::new("runtime_cache_sweep");
        let domain = fixture.path();
        for name in ["current", "recent", "fol-build-app-1"] {
            fs::create_dir_all(domain.join(name)).unwrap();
        }
        sweep(domain, "current", |name| name != "current");
        for name in ["current", "recent", "fol-build-app-1"] {
            assert!(domain.join(name).is_dir(), "{name} should survive");
        }
        assert!(last_touched(&domain.join("recent")).is_some());
    }
}
