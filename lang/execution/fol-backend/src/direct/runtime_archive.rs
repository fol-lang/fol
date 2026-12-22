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
pub const DIRECT_RUNTIME_STATIC_ARCHIVE_NAME: &str = "libfol_runtime_c.a";
const DIRECT_CACHE_SEGMENT: &str = "direct-c-abi";
const DIRECT_STATIC_CACHE_SEGMENT: &str = "direct-c-abi-static";
const LAST_USED_MARKER: &str = "last-used";
const FAST_INDEX_FILE: &str = ".fast-index";
static NEXT_STAGING_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectRuntimeKind {
    Shared,
    Static,
}

impl DirectRuntimeKind {
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Shared => DIRECT_RUNTIME_ARCHIVE_NAME,
            Self::Static => DIRECT_RUNTIME_STATIC_ARCHIVE_NAME,
        }
    }

    const fn cache_segment(self) -> &'static str {
        match self {
            Self::Shared => DIRECT_CACHE_SEGMENT,
            Self::Static => DIRECT_STATIC_CACHE_SEGMENT,
        }
    }

    const fn key_tag(self) -> &'static [u8] {
        match self {
            Self::Shared => b"direct-c-abi-v2\0",
            Self::Static => b"direct-c-abi-static-v1\0",
        }
    }
}

pub fn cached_direct_runtime_archive(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
) -> BackendResult<PathBuf> {
    let runtime_source = crate::backend_runtime_source_entry();
    let allow_prebuilt = std::env::var_os("FOL_BACKEND_RUNTIME_PATH")
        .filter(|v| !v.is_empty())
        .is_none();
    cached_direct_runtime_artifact(
        paths,
        machine_target,
        &runtime_source,
        DirectRuntimeKind::Shared,
        allow_prebuilt,
    )
}

pub fn cached_direct_static_runtime_archive(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
) -> BackendResult<PathBuf> {
    let runtime_source = crate::backend_runtime_source_entry();
    let allow_prebuilt = std::env::var_os("FOL_BACKEND_RUNTIME_PATH")
        .filter(|v| !v.is_empty())
        .is_none();
    cached_direct_runtime_artifact(
        paths,
        machine_target,
        &runtime_source,
        DirectRuntimeKind::Static,
        allow_prebuilt,
    )
}

pub fn cached_direct_runtime_archive_from_source(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
) -> BackendResult<PathBuf> {
    cached_direct_runtime_artifact(
        paths,
        machine_target,
        runtime_source,
        DirectRuntimeKind::Shared,
        false,
    )
}

fn cached_direct_runtime_artifact(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
    kind: DirectRuntimeKind,
    allow_prebuilt: bool,
) -> BackendResult<PathBuf> {
    if allow_prebuilt {
        if let Some(prebuilt) = find_prebuilt_direct_runtime(machine_target, runtime_source, kind) {
            crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
                target: machine_target.rust_target_triple().to_string(),
            });
            return Ok(prebuilt);
        }
    }
    let domain = direct_runtime_domain_for_kind(paths, machine_target, kind)?;
    cached_direct_runtime_artifact_in_domain(&domain, machine_target, runtime_source, kind)
}

fn find_prebuilt_in_dir(
    base: &Path,
    machine_target: &ResolvedTarget,
    kind: DirectRuntimeKind,
) -> Option<PathBuf> {
    let file_name = kind.file_name();
    let target_dir = machine_target.rust_target_directory_name();
    let targeted = base.join(target_dir).join(file_name);
    if targeted.is_file() {
        return Some(targeted);
    }
    if machine_target.runs_on_host().unwrap_or(false) {
        let direct = base.join(file_name);
        if direct.is_file() {
            return Some(direct);
        }
    }
    None
}

pub fn find_prebuilt_direct_runtime(
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
    kind: DirectRuntimeKind,
) -> Option<PathBuf> {
    let file_name = kind.file_name();
    let target_dir = machine_target.rust_target_directory_name();
    let is_host = machine_target.runs_on_host().unwrap_or(false);

    if let Some(explicit_dir) = std::env::var_os("FOL_RUNTIME_LIB_DIR").filter(|v| !v.is_empty()) {
        if let Some(found) =
            find_prebuilt_in_dir(&PathBuf::from(explicit_dir), machine_target, kind)
        {
            return Some(found);
        }
    }

    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    let mut candidates = vec![exe_dir.join("lib").join(target_dir).join(file_name)];
    if let Some(parent) = exe_dir.parent() {
        candidates.push(
            parent
                .join("lib")
                .join("fol")
                .join(target_dir)
                .join(file_name),
        );
    }
    if is_host {
        candidates.push(exe_dir.join("lib").join(file_name));
        if let Some(parent) = exe_dir.parent() {
            candidates.push(parent.join("lib").join("fol").join(file_name));
            candidates.push(parent.join("lib").join(file_name));
        }
        candidates.push(exe_dir.join(file_name));
    }

    let source_root = runtime_source.parent();
    let has_rustc = find_rustc_in_path().is_some();
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        if !has_rustc
            || !runtime_source.is_file()
            || source_root.is_some_and(|root| prebuilt_is_fresh_vs_source(&candidate, root))
        {
            return Some(candidate);
        }
    }
    None
}

fn prebuilt_is_fresh_vs_source(artifact: &Path, source_root: &Path) -> bool {
    let Ok(art_mtime) = fs::metadata(artifact).and_then(|m| m.modified()) else {
        return false;
    };
    fn dir_tree_fresh(dir: &Path, art_mtime: SystemTime) -> bool {
        let Ok(dir_mtime) = fs::metadata(dir).and_then(|m| m.modified()) else {
            return false;
        };
        if dir_mtime > art_mtime {
            return false;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !dir_tree_fresh(&path, art_mtime) {
                    return false;
                }
            } else {
                let Ok(mtime) = fs::metadata(&path).and_then(|m| m.modified()) else {
                    return false;
                };
                if mtime > art_mtime {
                    return false;
                }
            }
        }
        true
    }
    dir_tree_fresh(source_root, art_mtime)
}

fn lookup_cached_without_rustc(domain: &Path, kind: DirectRuntimeKind) -> Option<PathBuf> {
    if let Ok(raw) = fs::read_to_string(domain.join(FAST_INDEX_FILE)) {
        let mut lines = raw.lines();
        let _stored_fp = lines.next();
        if let Some(stored_key) = lines
            .next()
            .filter(|k| !k.is_empty() && !k.starts_with('.'))
        {
            let archive = domain.join(stored_key).join(kind.file_name());
            if archive.is_file() {
                return Some(archive);
            }
        }
    }
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let entries = fs::read_dir(domain).ok()?;
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_none_or(|name| name.starts_with('.'))
        {
            continue;
        }
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let archive = dir.join(kind.file_name());
        if !archive.is_file() {
            continue;
        }
        let stamp = fs::metadata(dir.join(LAST_USED_MARKER))
            .or_else(|_| fs::metadata(&archive))
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(best_t, _)| stamp > *best_t) {
            best = Some((stamp, archive));
        }
    }
    best.map(|(_, path)| path)
}

pub fn cached_direct_runtime_archive_in_domain(
    domain: &Path,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
) -> BackendResult<PathBuf> {
    cached_direct_runtime_artifact_in_domain(
        domain,
        machine_target,
        runtime_source,
        DirectRuntimeKind::Shared,
    )
}

fn cached_direct_runtime_artifact_in_domain(
    domain: &Path,
    machine_target: &ResolvedTarget,
    runtime_source: &Path,
    kind: DirectRuntimeKind,
) -> BackendResult<PathBuf> {
    if find_rustc_in_path().is_none() {
        if let Some(cached) = lookup_cached_without_rustc(domain, kind) {
            crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
                target: machine_target.rust_target_triple().to_string(),
            });
            return Ok(cached);
        }
        return Err(build_failure(format!(
            "no prebuilt or cached '{}' found and rustc is not on PATH; set FOL_RUNTIME_LIB_DIR or install the bundled runtime alongside folc",
            kind.file_name()
        )));
    }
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
    let probe_args = direct_runtime_rustc_args(machine_target, runtime_source, None, kind);
    let fast_fp = fast_cache_fingerprint(&source_root, &probe_args);
    if let Some(ref fp) = fast_fp {
        if let Some(cached_archive) = lookup_fast_index(domain, fp, kind) {
            crate::progress::notify(crate::BackendProgressEvent::RuntimeCached {
                target: machine_target.rust_target_triple().to_string(),
            });
            return Ok(cached_archive);
        }
    }
    let key = direct_runtime_cache_key_for_kind(&source_root, &probe_args, kind)?;
    let entry = domain.join(&key);
    let archive = entry.join(kind.file_name());

    if !archive.is_file() {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCompiling {
            target: machine_target.rust_target_triple().to_string(),
        });
        compile_direct_runtime_archive(runtime_source, domain, &key, machine_target, kind)?;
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
        let Ok(meta) = fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if meta.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(fs::canonicalize(&candidate).unwrap_or(candidate));
    }
    None
}

fn lookup_fast_index(domain: &Path, fingerprint: &str, kind: DirectRuntimeKind) -> Option<PathBuf> {
    let raw = fs::read_to_string(domain.join(FAST_INDEX_FILE)).ok()?;
    let mut lines = raw.lines();
    let stored_fp = lines.next()?;
    let stored_key = lines.next()?;
    if stored_fp != fingerprint || stored_key.is_empty() {
        return None;
    }
    let archive = domain.join(stored_key).join(kind.file_name());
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
    direct_runtime_domain_for_kind(paths, machine_target, DirectRuntimeKind::Shared)
}

fn direct_runtime_domain_for_kind(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    kind: DirectRuntimeKind,
) -> BackendResult<PathBuf> {
    let segment = kind.cache_segment();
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
                .join(segment);
            if fs::create_dir_all(&domain).is_ok() {
                return Ok(domain);
            }
        }
    }
    let local_domain = PathBuf::from(&paths.runtime_root)
        .join(machine_target.rust_target_directory_name())
        .join(segment);
    fs::create_dir_all(&local_domain).map_err(|error| {
        build_failure(format!(
            "failed to create direct runtime cache dir '{}': {error}",
            local_domain.display()
        ))
    })?;
    Ok(local_domain)
}

pub fn direct_runtime_cache_key(source_root: &Path, args: &[OsString]) -> BackendResult<String> {
    direct_runtime_cache_key_for_kind(source_root, args, DirectRuntimeKind::Shared)
}

fn direct_runtime_cache_key_for_kind(
    source_root: &Path,
    args: &[OsString],
    kind: DirectRuntimeKind,
) -> BackendResult<String> {
    let mut payload = Vec::with_capacity(64 * 1024);
    payload.extend_from_slice(kind.key_tag());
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
    kind: DirectRuntimeKind,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--crate-name"),
        OsString::from("fol_runtime"),
        OsString::from("--crate-type"),
        OsString::from(match kind {
            DirectRuntimeKind::Shared => "cdylib",
            DirectRuntimeKind::Static => "staticlib",
        }),
        OsString::from("--edition=2021"),
        OsString::from("-C"),
        OsString::from("opt-level=3"),
    ];
    match kind {
        DirectRuntimeKind::Shared => {
            args.push(OsString::from("-C"));
            args.push(OsString::from(format!(
                "link-arg=-Wl,-soname,{}",
                kind.file_name()
            )));
        }
        DirectRuntimeKind::Static => {
            args.push(OsString::from("-C"));
            args.push(OsString::from("relocation-model=pic"));
        }
    }
    args.push(OsString::from("--target"));
    args.push(OsString::from(machine_target.rust_target_triple()));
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
        args.push(OsString::from(kind.file_name()));
    }
    args
}

fn compile_direct_runtime_archive(
    runtime_source: &Path,
    domain: &Path,
    key: &str,
    machine_target: &ResolvedTarget,
    kind: DirectRuntimeKind,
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

    let staged_archive = staging.join(kind.file_name());
    let args =
        direct_runtime_rustc_args(machine_target, runtime_source, Some(&staged_archive), kind);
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
        Err(_) if entry.join(kind.file_name()).is_file() => {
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
        let args =
            direct_runtime_rustc_args(&target, &entry, None, super::DirectRuntimeKind::Shared);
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

    #[test]
    fn prebuilt_cross_target_isolation_and_no_rustc_cache_lookup() {
        let fixture = fol_testkit::TempFixture::new("direct_runtime_prebuilt_isolation");
        let base = fixture.path().join("rt_dir");
        let cross_dir = base.join("aarch64-unknown-linux-gnu");
        fs::create_dir_all(&cross_dir).unwrap();
        let host_so = base.join(DIRECT_RUNTIME_ARCHIVE_NAME);
        let cross_so = cross_dir.join(DIRECT_RUNTIME_ARCHIVE_NAME);
        fs::write(&host_so, b"\x7fELFhost").unwrap();

        let host = ResolvedTarget::host().unwrap();
        let cross = ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        assert_eq!(
            super::find_prebuilt_in_dir(&base, &host, super::DirectRuntimeKind::Shared),
            Some(host_so)
        );
        if !cross.runs_on_host().unwrap_or(false) {
            assert_eq!(
                super::find_prebuilt_in_dir(&base, &cross, super::DirectRuntimeKind::Shared),
                None
            );
            fs::write(&cross_so, b"\x7fELFcross").unwrap();
            assert_eq!(
                super::find_prebuilt_in_dir(&base, &cross, super::DirectRuntimeKind::Shared),
                Some(cross_so)
            );
        }

        let domain = fixture.path().join("cache_domain");
        let staging = domain.join(".staging.123");
        let valid = domain.join("abcdef123456");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&valid).unwrap();
        fs::write(staging.join(DIRECT_RUNTIME_ARCHIVE_NAME), b"partial").unwrap();
        assert_eq!(
            super::lookup_cached_without_rustc(&domain, super::DirectRuntimeKind::Shared),
            None
        );
        let valid_so = valid.join(DIRECT_RUNTIME_ARCHIVE_NAME);
        fs::write(&valid_so, b"\x7fELFok").unwrap();
        assert_eq!(
            super::lookup_cached_without_rustc(&domain, super::DirectRuntimeKind::Shared),
            Some(valid_so)
        );
    }
}
