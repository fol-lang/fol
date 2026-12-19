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

const LAST_SWEEP: &str = ".last-sweep";
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

fn global_runtime_domain(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> BackendResult<PathBuf> {
    if std::env::var_os("FOL_LOCAL_RUNTIME_CACHE").is_none() {
        let base = std::env::var_os("FOL_CACHE_DIR")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("runtime"))
            .or_else(|| {
                std::env::var_os("XDG_CACHE_HOME")
                    .filter(|v| !v.is_empty())
                    .map(|d| PathBuf::from(d).join("fol").join("runtime"))
            })
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".cache").join("fol").join("runtime"))
            });
        if let Some(root) = base {
            let domain = root
                .join(machine_target.rust_target_directory_name())
                .join(profile.as_str());
            if fs::create_dir_all(&domain).is_ok() {
                return Ok(domain);
            }
        }
    }
    super::runtime::prepare_backend_runtime_build_dir(paths, machine_target, profile)
}

fn should_sweep(directory: &Path) -> bool {
    let stamp = directory.join(LAST_SWEEP);
    let now = SystemTime::now();
    if let Ok(meta) = fs::metadata(&stamp) {
        if let Ok(modified) = meta.modified() {
            if now
                .duration_since(modified)
                .is_ok_and(|age| age < SWEEP_INTERVAL)
            {
                return false;
            }
        }
    }
    let _ = fs::write(&stamp, b"");
    true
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
    let domain = global_runtime_domain(paths, machine_target, profile)?;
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
    let _ = fs::write(entry.join(LAST_USED), b"");
    if should_sweep(&domain) {
        sweep(&domain, &key, |name| name != key);
    }
    let build_root = Path::new(&paths.build_root);
    if should_sweep(build_root) {
        sweep(build_root, &key, |name| {
            name.starts_with(GENERATED_CRATE_PREFIX)
        });
    }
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

pub(crate) fn auxiliary_crate_cache_key(
    auxiliary_crate: &crate::BackendAuxiliaryRustCrate,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
    panic_strategy: crate::config::BackendPanicStrategy,
    dependency_keys: &std::collections::BTreeMap<String, String>,
) -> BackendResult<String> {
    use std::io::Read as _;
    let mut hash: u64 = 0xcbf29ce484222325;
    hash = fnv_update(hash, b"aux_rlib_v1\0");
    hash = fnv_update(hash, crate::identity::rustc_identity().as_bytes());
    hash = fnv_update(hash, &[0]);
    if machine_target.supports_freestanding_c_archive() {
        hash = fnv_update(
            hash,
            crate::preflight::freestanding_rustc()
                .as_os_str()
                .as_encoded_bytes(),
        );
        hash = fnv_update(hash, &[0]);
    }
    hash = fnv_update(hash, machine_target.rust_target_triple().as_bytes());
    hash = fnv_update(hash, &[0]);
    hash = fnv_update(hash, profile.as_str().as_bytes());
    hash = fnv_update(hash, &[0]);
    hash = fnv_update(hash, format!("{panic_strategy:?}").as_bytes());
    hash = fnv_update(hash, &[0]);
    hash = fnv_update(hash, auxiliary_crate.crate_name().as_bytes());
    hash = fnv_update(hash, &[0]);
    if let Ok(cpu) = std::env::var("FOL_CPU") {
        hash = fnv_update(hash, cpu.as_bytes());
    }
    hash = fnv_update(hash, &[0]);
    for dep in auxiliary_crate.dependencies() {
        hash = fnv_update(hash, dep.as_bytes());
        hash = fnv_update(hash, &[0]);
        if let Some(dep_key) = dependency_keys.get(dep) {
            hash = fnv_update(hash, dep_key.as_bytes());
        }
        hash = fnv_update(hash, &[0]);
    }
    let source_root = auxiliary_crate.source_root();
    let source_dir = source_root.parent().unwrap_or(source_root);
    let mut files = Vec::new();
    collect_files(source_dir, &mut files)?;
    files.sort();
    let mut buf = [0u8; 16384];
    for file in files {
        let relative = file.strip_prefix(source_dir).unwrap_or(&file);
        hash = fnv_update(hash, relative.as_os_str().as_encoded_bytes());
        hash = fnv_update(hash, &[0]);
        let mut reader = fs::File::open(&file).map_err(|error| {
            build_failure(format!(
                "failed to read auxiliary source '{}': {error}",
                file.display()
            ))
        })?;
        let file_len = reader.metadata().map(|m| m.len()).unwrap_or(0);
        hash = fnv_update(hash, &file_len.to_le_bytes());
        loop {
            let n = reader.read(&mut buf).map_err(|error| {
                build_failure(format!(
                    "failed to read auxiliary source '{}': {error}",
                    file.display()
                ))
            })?;
            if n == 0 {
                break;
            }
            hash = fnv_update(hash, &buf[..n]);
        }
    }
    Ok(format!("{hash:016x}"))
}

fn global_aux_domain(
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> Option<PathBuf> {
    if std::env::var_os("FOL_LOCAL_RUNTIME_CACHE").is_some() {
        return None;
    }
    let base = std::env::var_os("FOL_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(|d| PathBuf::from(d).join("aux"))
        .or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(|d| PathBuf::from(d).join("fol").join("aux"))
        })
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache").join("fol").join("aux"))
        })?;
    let domain = base
        .join(machine_target.rust_target_directory_name())
        .join(profile.as_str());
    fs::create_dir_all(&domain).ok()?;
    Some(domain)
}

pub(crate) fn try_restore_cached_auxiliary_rlib(
    key: &str,
    crate_name: &str,
    dest_rlib: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) -> bool {
    let Some(domain) = global_aux_domain(machine_target, profile) else {
        return false;
    };
    let entry = domain.join(key);
    let cached = entry.join(format!("lib{crate_name}.rlib"));
    if !cached.is_file() {
        return false;
    }
    let _ = fs::remove_file(dest_rlib);
    let restored = fs::hard_link(&cached, dest_rlib)
        .or_else(|_| fs::copy(&cached, dest_rlib).map(|_| ()))
        .is_ok();
    if restored {
        let _ = fs::write(entry.join(LAST_USED), b"");
    }
    restored
}

pub(crate) fn publish_cached_auxiliary_rlib(
    key: &str,
    crate_name: &str,
    built_rlib: &Path,
    machine_target: &ResolvedTarget,
    profile: BackendBuildProfile,
) {
    let Some(domain) = global_aux_domain(machine_target, profile) else {
        return;
    };
    let entry = domain.join(key);
    let file_name = format!("lib{crate_name}.rlib");
    if entry.join(&file_name).is_file() {
        let _ = fs::write(entry.join(LAST_USED), b"");
        return;
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let staging = domain.join(format!(".{key}.{}.{nanos}", std::process::id()));
    if fs::create_dir_all(&staging).is_err() {
        return;
    }
    let staged_rlib = staging.join(&file_name);
    if fs::copy(built_rlib, &staged_rlib).is_err() {
        let _ = fs::remove_dir_all(&staging);
        return;
    }
    let _ = fs::write(staging.join(LAST_USED), b"");
    if fs::rename(&staging, &entry).is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    if should_sweep(&domain) {
        sweep(&domain, key, |name| name != key);
    }
}

fn fnv_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn runtime_cache_key(source_root: &Path, probe: &std::process::Command) -> BackendResult<String> {
    use std::io::Read as _;
    let mut hash: u64 = 0xcbf29ce484222325;
    hash = fnv_update(hash, crate::identity::rustc_identity().as_bytes());
    hash = fnv_update(hash, &[0]);
    for argument in probe.get_args() {
        hash = fnv_update(hash, argument.as_encoded_bytes());
        hash = fnv_update(hash, &[0]);
    }
    let mut files = Vec::new();
    collect_files(source_root, &mut files)?;
    files.sort();
    let mut buf = [0u8; 16384];
    for file in files {
        let relative = file.strip_prefix(source_root).unwrap_or(&file);
        hash = fnv_update(hash, relative.as_os_str().as_encoded_bytes());
        hash = fnv_update(hash, &[0]);
        let mut reader = fs::File::open(&file).map_err(|error| {
            build_failure(format!(
                "failed to read runtime source '{}': {error}",
                file.display()
            ))
        })?;
        let file_len = reader.metadata().map(|m| m.len()).unwrap_or(0);
        hash = fnv_update(hash, &file_len.to_le_bytes());
        loop {
            let n = reader.read(&mut buf).map_err(|error| {
                build_failure(format!(
                    "failed to read runtime source '{}': {error}",
                    file.display()
                ))
            })?;
            if n == 0 {
                break;
            }
            hash = fnv_update(hash, &buf[..n]);
        }
    }
    Ok(format!("{hash:016x}"))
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
