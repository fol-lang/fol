//! Content-addressed build and global cache for `libfol_runtime_c.a`.

use crate::{BackendBuildPaths, BackendError, BackendErrorKind, BackendResult, ResolvedTarget};
use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

pub const DIRECT_RUNTIME_ARCHIVE_NAME: &str = "libfol_runtime_c.so";
const DIRECT_CACHE_SEGMENT: &str = "direct-c-abi";
const LAST_USED_MARKER: &str = "last-used";
const FAST_INDEX_FILE: &str = ".fast-index";
static NEXT_STAGING_ID: AtomicU64 = AtomicU64::new(0);

pub fn cached_direct_runtime_archive(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
) -> BackendResult<PathBuf> {
    let runtime_source = crate::backend_runtime_source_entry();
    cached_direct_runtime_archive_from_source(paths, machine_target, &runtime_source)
}

pub fn cached_direct_runtime_archive_from_source(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
) -> BackendResult<PathBuf> {
    let domain = direct_runtime_domain(paths, machine_target)?;
    cached_direct_runtime_archive_in_domain(&domain, machine_target, runtime_source)
}

pub fn cached_direct_runtime_archive_in_domain(
    domain: &Path,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
) -> BackendResult<PathBuf> {
    let source_root = runtime_source
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            build_failure(format!(
                "direct runtime entry '{}' has no parent directory",
                runtime_source.display()
            ))
        })?;
    fs::create_dir_all(domain).map_err(|error| {
        build_failure(format!(
            "failed to create direct runtime cache dir '{}': {error}",
            domain.display()
        ))
    })?;
    let probe_args = direct_runtime_rustc_args(machine_target, runtime_source, None);
    let fast_fp = fast_cache_fingerprint(&source_root, &probe_args);
    if let Some(ref fp) = fast_fp {
        if let Some(cached_archive) = lookup_fast_index(domain, fp) {
            crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
                target: machine_target.rust_target_triple().to_string(),
            });
            return Ok(cached_archive);
        }
    }
    let key = direct_runtime_cache_key(&source_root, &probe_args)?;
    let entry = domain.join(&key);
    let archive = entry.join(DIRECT_RUNTIME_ARCHIVE_NAME);

    if !archive.is_file() {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCompiling {
            target: machine_target.rust_target_triple().to_string(),
        });
        compile_direct_runtime_archive(runtime_source, domain, &key, machine_target)?;
    } else {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
            target: machine_target.rust_target_triple().to_string(),
        });
    }

    if let Some(ref fp) = fast_fp {
        store_fast_index(domain, fp, &key);
    }
    let _ = fs::write(entry.join(LAST_USED_MARKER), b"");
    Ok(archive)
}

fn fast_cache_fingerprint(source_root: &Path, args: &[OsString]) -> Option<String> {
    let rustc_path = find_rustc_in_path()?;
    let rustc_meta = fs::metadata(&rustc_path).ok()?;
    let rustc_mtime = rustc_meta
        .modified()
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let mut files = Vec::new();
    collect_source_files(source_root, &mut files).ok()?;
    files.sort();
    let mut payload = Vec::with_capacity(4096);
    payload.extend_from_slice(b"direct-fast-v2\0");
    payload.extend_from_slice(rustc_path.as_os_str().as_encoded_bytes());
    payload.push(0);
    payload.extend_from_slice(&rustc_mtime.to_le_bytes());
    payload.extend_from_slice(&rustc_meta.len().to_le_bytes());
    for arg in args {
        payload.extend_from_slice(arg.as_encoded_bytes());
        payload.push(0);
    }
    for file in files {
        let meta = fs::metadata(&file).ok()?;
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let relative = file.strip_prefix(source_root).unwrap_or(&file);
        payload.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        payload.push(0);
        payload.extend_from_slice(&mtime.to_le_bytes());
        payload.extend_from_slice(&meta.len().to_le_bytes());
    }
    Some(asma::content_digest_hex(&payload))
}

fn find_rustc_in_path() -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let candidate = dir.join("rustc");
        if candidate.is_file() {
            return Some(fs::canonicalize(&candidate).unwrap_or(candidate));
        }
    }
    None
}

fn lookup_fast_index(domain: &Path, fingerprint: &str) -> Option<PathBuf> {
    let raw = fs::read_to_string(domain.join(FAST_INDEX_FILE)).ok()?;
    let mut lines = raw.lines();
    let stored_fp = lines.next()?;
    let stored_key = lines.next()?;
    if stored_fp != fingerprint || stored_key.is_empty() {
        return None;
    }
    let archive = domain.join(stored_key).join(DIRECT_RUNTIME_ARCHIVE_NAME);
    archive.is_file().then_some(archive)
}

fn store_fast_index(domain: &Path, fingerprint: &str, key: &str) {
    let seq = NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = domain.join(format!("{FAST_INDEX_FILE}.{}.{seq}", std::process::id()));
    if fs::write(&tmp, format!("{fingerprint}\n{key}\n")).is_ok()
        && fs::rename(&tmp, domain.join(FAST_INDEX_FILE)).is_err()
    {
        let _ = fs::remove_file(&tmp);
    }
}

pub fn direct_runtime_domain(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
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
                .join(DIRECT_CACHE_SEGMENT);
            if fs::create_dir_all(&domain).is_ok() {
                return Ok(domain);
            }
        }
    }
    let local_domain = PathBuf::from(&paths.runtime_root).join(DIRECT_CACHE_SEGMENT);
    fs::create_dir_all(&local_domain).map_err(|error| {
        build_failure(format!(
            "failed to create direct runtime cache dir '{}': {error}",
            local_domain.display()
        ))
    })?;
    Ok(local_domain)
}

pub fn direct_runtime_cache_key(source_root: &Path, args: &[OsString]) -> BackendResult<String> {
    let mut payload = Vec::with_capacity(64 * 1024);
    payload.extend_from_slice(b"direct-c-abi-v2\0");
    payload.extend_from_slice(crate::identity::rustc_identity().as_bytes());
    payload.push(0);
    for arg in args {
        payload.extend_from_slice(arg.as_encoded_bytes());
        payload.push(0);
    }

    let mut files = Vec::new();
    collect_source_files(source_root, &mut files)?;
    files.sort();

    let mut chunk = [0u8; 16384];
    for file in files {
        let relative = file.strip_prefix(source_root).unwrap_or(&file);
        payload.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        payload.push(0);
        let mut reader = fs::File::open(&file).map_err(|error| {
            build_failure(format!(
                "failed to read runtime source '{}': {error}",
                file.display()
            ))
        })?;
        let file_len = reader.metadata().map(|meta| meta.len()).unwrap_or(0);
        payload.extend_from_slice(&file_len.to_le_bytes());
        loop {
            let count = reader.read(&mut chunk).map_err(|error| {
                build_failure(format!(
                    "failed to read runtime source '{}': {error}",
                    file.display()
                ))
            })?;
            if count == 0 {
                break;
            }
            payload.extend_from_slice(&chunk[..count]);
        }
        payload.push(0);
    }

    Ok(asma::content_digest_hex(&payload))
}

fn direct_runtime_rustc_args(
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
    output_archive: Option<&Path>,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--crate-name"),
        OsString::from("fol_runtime"),
        OsString::from("--crate-type"),
        OsString::from("cdylib"),
        OsString::from("--edition=2021"),
        OsString::from("-C"),
        OsString::from("opt-level=3"),
        OsString::from("-C"),
        OsString::from(format!(
            "link-arg=-Wl,-soname,{DIRECT_RUNTIME_ARCHIVE_NAME}"
        )),
        OsString::from("--target"),
        OsString::from(machine_target.rust_target_triple()),
    ];
    if let Some(output) = output_archive {
        args.push(runtime_source.as_os_str().to_os_string());
        args.push(OsString::from("-o"));
        args.push(output.as_os_str().to_os_string());
    } else {
        let entry_name = runtime_source
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("lib.rs"));
        args.push(entry_name.to_os_string());
        args.push(OsString::from("-o"));
        args.push(OsString::from(DIRECT_RUNTIME_ARCHIVE_NAME));
    }
    args
}

fn compile_direct_runtime_archive(
    runtime_source: &Path,
    domain: &Path,
    key: &str,
    machine_target: &ResolvedTarget,
) -> BackendResult<()> {
    let entry = domain.join(key);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let staging_seq = NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed);
    let staging = domain.join(format!(
        ".{key}.{}.{nanos}.{staging_seq}",
        std::process::id()
    ));
    fs::create_dir(&staging).map_err(|error| {
        build_failure(format!(
            "failed to create direct runtime staging dir '{}': {error}",
            staging.display()
        ))
    })?;

    let staged_archive = staging.join(DIRECT_RUNTIME_ARCHIVE_NAME);
    let args = direct_runtime_rustc_args(machine_target, runtime_source, Some(&staged_archive));
    let output = Command::new("rustc")
        .args(&args)
        .output()
        .map_err(|error| {
            let _ = fs::remove_dir_all(&staging);
            build_failure(format!(
                "failed to launch rustc for direct runtime '{}': {error}",
                runtime_source.display()
            ))
        })?;

    if !output.status.success() {
        let _ = fs::remove_dir_all(&staging);
        return Err(build_failure(format!(
            "rustc failed building direct runtime archive '{}'\nstdout:\n{}\nstderr:\n{}",
            runtime_source.display(),
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    if !staged_archive.is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err(build_failure(format!(
            "rustc succeeded but direct runtime archive '{}' is missing",
            staged_archive.display()
        )));
    }

    match fs::rename(&staging, &entry) {
        Ok(()) => Ok(()),
        Err(_) if entry.join(DIRECT_RUNTIME_ARCHIVE_NAME).is_file() => {
            let _ = fs::remove_dir_all(&staging);
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(build_failure(format!(
                "failed to publish direct runtime archive '{}': {error}",
                entry.display()
            )))
        }
    }
}

fn collect_source_files(directory: &Path, files: &mut Vec<PathBuf>) -> BackendResult<()> {
    let entries = fs::read_dir(directory).map_err(|error| {
        build_failure(format!(
            "failed to read runtime source dir '{}': {error}",
            directory.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            build_failure(format!(
                "failed to iterate runtime source dir '{}': {error}",
                directory.display()
            ))
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_source_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

fn build_failure(message: String) -> BackendError {
    BackendError::new(BackendErrorKind::BuildFailure, message)
}

#[cfg(test)]
mod tests {
    use super::{
        cached_direct_runtime_archive_in_domain, direct_runtime_cache_key,
        direct_runtime_rustc_args, DIRECT_RUNTIME_ARCHIVE_NAME,
    };
    use crate::ResolvedTarget;
    use std::fs;

    #[test]
    fn direct_runtime_cache_key_changes_with_source_and_args() {
        let fixture = fol_testkit::TempFixture::new("direct_runtime_key");
        let src = fixture.path().join("src");
        fs::create_dir_all(&src).unwrap();
        let entry = src.join("lib.rs");
        fs::write(
            &entry,
            "#[no_mangle] pub extern \"C\" fn fol_rt_probe() -> i64 { 1 }\n",
        )
        .unwrap();
        fs::write(src.join("table.dat"), "included source data").unwrap();

        let target = ResolvedTarget::host().unwrap();
        let args = direct_runtime_rustc_args(&target, &entry, None);
        let first = direct_runtime_cache_key(&src, &args).unwrap();
        assert_eq!(first, direct_runtime_cache_key(&src, &args).unwrap());
        assert_eq!(first.len(), 64);

        fs::write(src.join("table.dat"), "updated source data").unwrap();
        let data_edited = direct_runtime_cache_key(&src, &args).unwrap();
        assert_ne!(first, data_edited);

        fs::write(
            &entry,
            "#[no_mangle] pub extern \"C\" fn fol_rt_probe() -> i64 { 2 }\n",
        )
        .unwrap();
        let edited = direct_runtime_cache_key(&src, &args).unwrap();
        assert_ne!(data_edited, edited);

        let mut modified_args = args;
        modified_args.push(std::ffi::OsString::from("-Cdebuginfo=0"));
        assert_ne!(
            edited,
            direct_runtime_cache_key(&src, &modified_args).unwrap()
        );
    }

    #[test]
    fn direct_runtime_archive_builds_and_reuses_cached_staticlib() {
        let fixture = fol_testkit::TempFixture::new("direct_runtime_build");
        let src = fixture.path().join("src");
        let domain = fixture.path().join("cache").join("direct-c-abi");
        fs::create_dir_all(&src).unwrap();
        let entry = src.join("lib.rs");
        fs::write(
            &entry,
            "#[no_mangle] pub extern \"C\" fn fol_rt_test_add(a: i64, b: i64) -> i64 { a + b }\n",
        )
        .unwrap();

        let target = ResolvedTarget::host().unwrap();

        let first = cached_direct_runtime_archive_in_domain(&domain, &target, &entry)
            .expect("staticlib archive should build");
        assert!(first.is_file());
        assert!(first.starts_with(&domain));
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some(DIRECT_RUNTIME_ARCHIVE_NAME)
        );
        let first_bytes = fs::read(&first).unwrap();
        assert!(first_bytes.starts_with(b"\x7fELF"));

        let second = cached_direct_runtime_archive_in_domain(&domain, &target, &entry)
            .expect("second lookup should hit cache");
        assert_eq!(first, second);
    }
}
