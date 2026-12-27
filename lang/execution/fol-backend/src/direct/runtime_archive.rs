//! Assembles the runtime archive that direct programs link and caches it by content.

use super::link::{normalize_ar_archive_determinism, resolve_archiver};
use super::translate::boundary::{CBoundary, CShape};
use super::translate::{translate_to_aarch64, Ordering};
use super::x86_64::assemble::assemble as assemble_text;
use crate::{BackendBuildPaths, BackendError, BackendErrorKind, BackendResult, ResolvedTarget};
use asma::target::{Arch, TargetSpec};
use fol_types::{TargetArch, TargetOs};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{self, AtomicU64};

pub const RUNTIME_ARCHIVE_NAME: &str = "libfol_runtime.a";
const ARCHIVE_DIGEST_NAME: &str = "libfol_runtime.a.digest";
const CACHE_SEGMENT: &str = "direct-asm";
static NEXT_STAGING_ID: AtomicU64 = AtomicU64::new(0);

macro_rules! runtime_modules {
    ($($name:literal),* $(,)?) => {
        &[$((
            $name,
            include_str!(concat!("../../../fol-runtime/src/", $name, ".asm")),
        )),*]
    };
}

/// The Linux runtime: one archive member per module, in the order of the
/// `fol-runtime` build file. Other processors get a translation of it.
const LINUX_MODULES: &[(&str, &str)] = runtime_modules![
    "core_rt",
    "fault",
    "panic",
    "alloc",
    "heap",
    "mem",
    "vec",
    "table",
    "setmap",
    "rec",
    "rc",
    "handle",
    "int",
    "math",
    "args",
    "entry",
    "str",
    "strheap",
    "fmt",
    "float",
    "codec",
    "x86_64/sha",
    "unicode",
    "unicode_tables",
    "libm",
    "libm_tables",
    "fork",
    "thread",
    "threadkey",
    "attempt",
    "cleanup",
    "once",
    "rel",
    "relindex",
    "closure",
    "foreign",
    "dynamic",
    "sync",
    "task",
    "chan",
    "posix_err",
    "posix_fd",
    "posix_fs",
    "posix_map",
    "posix_time",
    "posix_poll",
    "posix_term",
    "posix_env",
    "posix_proc",
    "posix_net",
    "posix_io",
    "posix_dir",
    "posix_event",
    "posix_atom",
    "posix_sys",
    "posix_addr",
    "posix_dns",
    "posix_sock",
    "posix_tz",
    "posix_trace",
    "image",
    "unwind",
    "stack",
    "place",
    "console",
];

/// The heap over the C library's allocator, linked in place of `heap`.
const C_HEAP: (&str, &str) = runtime_modules!["heap_libc"][0];

/// The unwinder of translated code, linked in place of `unwind`.
const AARCH64_UNWIND: (&str, &str) = runtime_modules!["aarch64/unwind"][0];

/// The compression of translated code, linked in place of `x86_64/sha`.
const AARCH64_SHA: (&str, &str) = runtime_modules!["aarch64/sha"][0];

/// Support that the translated runtime calls.
const AARCH64_NATIVE: (&str, &str) = runtime_modules!["aarch64/native"][0];

/// Modules that share no memory between threads without a lock.
const UNSHARED_MODULES: &[&str] = &[
    "vec",
    "table",
    "setmap",
    "rec",
    "mem",
    "int",
    "math",
    "str",
    "fmt",
    "float",
    "codec",
    "unicode",
    "unicode_tables",
    "libm",
    "libm_tables",
    "rel",
    "relindex",
];

/// Runtime functions that the C library or the kernel calls by address.
const C_ENTRIES: &[&str] = &[
    "fork_prepare",
    "fork_parent",
    "fork_child",
    "task_main",
    "detached_main",
    "eventual_main",
    "__fol_thread_ended",
    "signal_record",
    "memory_fault",
];

/// The modules of the runtime with their sources.
pub fn runtime_sources() -> &'static [(&'static str, &'static str)] {
    LINUX_MODULES
}

/// This crate's manifest, which pins the assembler revision.
const ASSEMBLER_PIN: &str = include_str!("../../Cargo.toml");

/// The code that turns the runtime into that of another processor.
const TRANSLATOR: &str = concat!(
    include_str!("runtime_archive.rs"),
    include_str!("translate/mod.rs"),
    include_str!("translate/aarch64.rs"),
    include_str!("translate/boundary.rs"),
    include_str!("translate/depth.rs"),
    include_str!("translate/flags.rs"),
    include_str!("x86_64/assemble.rs"),
    include_str!("x86_64/rows.rs"),
);

/// The runtime archive for `machine_target`, assembled on first use. With
/// `c_heap` its blocks come from the C library's allocator.
pub fn cached_runtime_archive(
    paths: &BackendBuildPaths,
    machine_target: &ResolvedTarget,
    c_heap: bool,
) -> BackendResult<PathBuf> {
    let spec = runtime_target(machine_target)?;
    let mut modules = select_heap(LINUX_MODULES, c_heap);
    if spec.arch == Arch::Aarch64 {
        modules.retain(|(name, _)| !["unwind", "x86_64/sha"].contains(name));
        modules.extend([AARCH64_UNWIND, AARCH64_SHA, AARCH64_NATIVE]);
    }
    let modules = &modules;
    let target = machine_target.rust_target_triple().to_string();
    let entry = runtime_cache_root(paths)
        .join(machine_target.rust_target_directory_name())
        .join(CACHE_SEGMENT)
        .join(runtime_cache_key(&target, modules));
    let archive = entry.join(RUNTIME_ARCHIVE_NAME);
    if is_intact(&entry) {
        crate::progress::notify(crate::BackendProgressEvent::RuntimeCached { target });
        return Ok(archive);
    }
    crate::progress::notify(crate::BackendProgressEvent::RuntimeCompiling { target });
    let archiver = resolve_archiver(machine_target);
    publish_archive(&entry, modules, spec, &archiver)?;
    Ok(archive)
}

/// Whether an entry holds the archive that its digest was recorded for.
fn is_intact(entry: &Path) -> bool {
    match (
        fs::read(entry.join(RUNTIME_ARCHIVE_NAME)),
        fs::read_to_string(entry.join(ARCHIVE_DIGEST_NAME)),
    ) {
        (Ok(archive), Ok(digest)) => asma::content_digest_hex(&archive) == digest,
        _ => false,
    }
}

fn select_heap(
    modules: &[(&'static str, &'static str)],
    c_heap: bool,
) -> Vec<(&'static str, &'static str)> {
    modules
        .iter()
        .map(|&module| match module.0 {
            "heap" if c_heap => C_HEAP,
            _ => module,
        })
        .collect()
}

fn runtime_target(machine_target: &ResolvedTarget) -> BackendResult<TargetSpec> {
    match (machine_target.arch(), machine_target.os()) {
        (TargetArch::X86_64, TargetOs::Linux) => Ok(TargetSpec::X86_64_LINUX_ELF),
        (TargetArch::Aarch64, TargetOs::Linux) => Ok(TargetSpec::AARCH64_LINUX_ELF),
        _ => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "no direct runtime exists for '{}'",
                machine_target.rust_target_triple()
            ),
        )),
    }
}

/// Assembles a runtime module, translating it when the target is not x86-64.
fn assemble(name: &str, source: &str, spec: TargetSpec) -> Result<Vec<u8>, String> {
    if name == AARCH64_NATIVE.0 {
        return asma::assemble_source_to_object(source, spec).map_err(|error| error.to_string());
    }
    let module = asma::syntax::parse_module(source).map_err(|error| error.to_string())?;
    if spec.arch == Arch::X86_64 {
        let report = asma::analyze::analyze_module(&module);
        if report.has_errors() {
            let error = asma::diag::AsmaError::Diagnostics(report.diagnostics);
            return Err(error.to_string());
        }
        let done = assemble_text(module, &HashMap::new()).map_err(|error| error.to_string())?;
        return asma::object::emit_object(&done.module, spec).map_err(|error| error.to_string());
    }
    let ordering = if UNSHARED_MODULES.contains(&name) {
        Ordering::Symbols
    } else {
        Ordering::Shared
    };
    let mut boundary = CBoundary::default();
    for function in module.functions() {
        if C_ENTRIES.contains(&function.name.as_str()) {
            boundary.add_entry(&function.name, CShape::with_integers(3), false);
        }
    }
    let translated = translate_to_aarch64(&module, ordering, &boundary)?;
    let assembled = asma::assemble_module(&translated).map_err(|error| error.to_string())?;
    asma::object::emit_object(&assembled, spec).map_err(|error| error.to_string())
}

fn runtime_cache_key(target: &str, modules: &[(&str, &str)]) -> String {
    let mut payload = Vec::new();
    for part in [target, ASSEMBLER_PIN, TRANSLATOR] {
        payload.extend_from_slice(part.as_bytes());
        payload.push(0);
    }
    for (name, source) in modules {
        for part in [name, source] {
            payload.extend_from_slice(part.as_bytes());
            payload.push(0);
        }
    }
    asma::content_digest_hex(&payload)
}

/// The shared cache directory, or the project's own when none can be created.
fn runtime_cache_root(paths: &BackendBuildPaths) -> PathBuf {
    let env_dir = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    env_dir("FOL_CACHE_DIR")
        .or_else(|| env_dir("XDG_CACHE_HOME").map(|dir| dir.join("fol")))
        .or_else(|| env_dir("HOME").map(|dir| dir.join(".cache").join("fol")))
        .map(|dir| dir.join("runtime"))
        .filter(|dir| fs::create_dir_all(dir).is_ok())
        .unwrap_or_else(|| PathBuf::from(&paths.runtime_root))
}

/// Builds the archive in a private directory and renames it into place.
fn publish_archive(
    entry: &Path,
    modules: &[(&str, &str)],
    spec: TargetSpec,
    archiver: &str,
) -> BackendResult<()> {
    let staging = create_staging(entry)?;
    let built = build_archive(&staging, modules, spec, archiver).and_then(|()| {
        if fs::rename(&staging, entry).is_ok() || is_intact(entry) {
            return Ok(());
        }
        replace_files(&staging, entry).map_err(|error| failure("publish", entry, &error))
    });
    let _ = fs::remove_dir_all(&staging);
    built
}

/// Moves the archive and its digest over those of a damaged entry.
fn replace_files(staging: &Path, entry: &Path) -> std::io::Result<()> {
    fs::create_dir_all(entry)?;
    for name in [RUNTIME_ARCHIVE_NAME, ARCHIVE_DIGEST_NAME] {
        fs::rename(staging.join(name), entry.join(name))?;
    }
    Ok(())
}

/// Creates a directory next to `entry` that no other builder uses, including
/// builders in other process namespaces.
fn create_staging(entry: &Path) -> BackendResult<PathBuf> {
    if let Some(parent) = entry.parent() {
        fs::create_dir_all(parent).map_err(|error| failure("create", parent, &error))?;
    }
    loop {
        let staging = entry.with_extension(format!(
            "{}.{}",
            std::process::id(),
            NEXT_STAGING_ID.fetch_add(1, atomic::Ordering::Relaxed)
        ));
        match fs::create_dir(&staging) {
            Ok(()) => return Ok(staging),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failure("create", &staging, &error)),
        }
    }
}

fn build_archive(
    staging: &Path,
    modules: &[(&str, &str)],
    spec: TargetSpec,
    archiver: &str,
) -> BackendResult<()> {
    let mut objects = Vec::with_capacity(modules.len());
    let assembled = fol_stack::map_parallel(modules.to_vec(), |(name, source)| {
        (name, assemble(name, source, spec))
    });
    for (name, object) in assembled {
        let object = object.map_err(|error| failure("assemble", Path::new(name), &error))?;
        let file_name = format!("{}.o", name.rsplit('/').next().unwrap_or(name));
        let path = staging.join(&file_name);
        fs::write(&path, object).map_err(|error| failure("write", &path, &error))?;
        objects.push(file_name);
    }

    let output = Command::new(archiver)
        .arg("rcs")
        .arg(RUNTIME_ARCHIVE_NAME)
        .args(&objects)
        .current_dir(staging)
        .output()
        .map_err(|error| failure("run", Path::new(archiver), &error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(failure("archive with", Path::new(archiver), &stderr.trim()));
    }
    for object in &objects {
        let _ = fs::remove_file(staging.join(object));
    }
    let archive = staging.join(RUNTIME_ARCHIVE_NAME);
    normalize_ar_archive_determinism(&archive)?;
    let bytes = fs::read(&archive).map_err(|error| failure("read", &archive, &error))?;
    let digest = staging.join(ARCHIVE_DIGEST_NAME);
    fs::write(&digest, asma::content_digest_hex(&bytes))
        .map_err(|error| failure("write", &digest, &error))
}

fn failure(action: &str, subject: &Path, error: &dyn std::fmt::Display) -> BackendError {
    BackendError::new(
        BackendErrorKind::BuildFailure,
        format!(
            "failed to {action} '{}' for the direct runtime: {error}",
            subject.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_in(root: &Path) -> Vec<u8> {
        let entry = root.join("runtime");
        publish_archive(&entry, LINUX_MODULES, TargetSpec::X86_64_LINUX_ELF, "ar").unwrap();
        assert_eq!(fs::read_dir(root).unwrap().count(), 1, "staging must go");
        fs::read(entry.join(RUNTIME_ARCHIVE_NAME)).unwrap()
    }

    #[test]
    fn runtime_archive_is_deterministic() {
        let first = fol_testkit::TempFixture::new("runtime_archive_a");
        let second = fol_testkit::TempFixture::new("runtime_archive_b");
        fs::create_dir_all(first.path()).unwrap();
        fs::create_dir_all(second.path()).unwrap();
        assert!(build_in(first.path()) == build_in(second.path()));
    }

    #[test]
    fn module_list_matches_the_runtime_package() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fol-runtime");
        let build_file = fs::read_to_string(package.join("build.fol")).unwrap();
        let listed: Vec<&str> = build_file
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("lib.add_asm(\"src/")?
                    .strip_suffix(".asm\");")
            })
            .collect();
        let embedded: Vec<&str> = LINUX_MODULES.iter().map(|(name, _)| *name).collect();
        assert_eq!(embedded, listed);

        let modules_in = |place: &str| -> Vec<String> {
            fs::read_dir(package.join("src").join(place))
                .unwrap()
                .filter_map(|file| {
                    let name = file.unwrap().file_name().into_string().unwrap();
                    Some(format!("{place}{}", name.strip_suffix(".asm")?))
                })
                .collect()
        };
        let mut on_disk = modules_in("");
        on_disk.extend(modules_in("x86_64/"));
        on_disk.sort();
        let mut sorted = embedded;
        sorted.push(C_HEAP.0);
        sorted.sort_unstable();
        assert_eq!(sorted, on_disk);
    }

    /// Records are cleaned up newest first and once each, also when one of the
    /// cleanups faults, and hand over the value they hold.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn an_attempt_runs_each_cleanup_once() {
        let Some(cc) = fol_testkit::c_compiler() else {
            fol_testkit::skip("no C compiler on PATH");
            return;
        };
        let root = fol_testkit::TempFixture::new("runtime_archive_cleanup");
        fs::create_dir_all(root.path()).unwrap();
        build_in(root.path());
        let source = root.path().join("cleanup.c");
        fs::write(
            &source,
            r#"
#include <stdint.h>
#include <string.h>

struct record {
    struct record *link;
    void (*cleanup)(struct record *);
    void *attempt, *value;
    void (*drop)(void *);
    void *spare;
    char id;
};

uint8_t fol_rt_logic_attempt(void (*)(void *), void *);
void __fol_rt_cleanup_pending(struct record *);
void __fol_rt_fault(const char *);

static char trace[16];
static struct record records[3];

static void note(char id) { trace[strlen(trace)] = id; }
static void drop_value(void *value) { note(*(char *)value); }

static void enter(struct record *record) {
    __asm__ volatile("call __fol_rt_cleanup_enter" : "+a"(record) : : "r10", "r11", "cc", "memory");
}

static void clean(struct record *record) {
    note(record->id);
    __fol_rt_cleanup_pending(record);
    if (record->id == '2') __fol_rt_fault("fol runtime fault: in a cleanup");
}

static void work(void *argument) {
    for (int i = 0; i < 3; i++) {
        records[i].cleanup = clean;
        records[i].id = '1' + i;
        enter(&records[i]);
    }
    records[2].value = "v";
    records[2].drop = drop_value;
    if (argument) __fol_rt_fault("fol runtime fault: in the routine");
}

int main(void) {
    if (fol_rt_logic_attempt(work, trace)) return 1;
    if (strcmp(trace, "3v21")) return 2;
    if (!fol_rt_logic_attempt(work, 0)) return 3;
    if (strcmp(trace, "3v21")) return 4;
    work(0);
    return records[2].attempt ? 5 : 0;
}
"#,
        )
        .unwrap();
        let program = root.path().join("cleanup");
        let link = Command::new(cc)
            .args(["-mno-red-zone", "-o"])
            .arg(&program)
            .arg(&source)
            .arg(root.path().join("runtime").join(RUNTIME_ARCHIVE_NAME))
            .args(["-lpthread", "-ldl", "-lm"])
            .output()
            .unwrap();
        assert!(
            link.status.success(),
            "{}",
            String::from_utf8_lossy(&link.stderr)
        );
        assert_eq!(Command::new(&program).status().unwrap().code(), Some(0));
    }

    #[test]
    fn staging_directories_are_never_shared() {
        let root = fol_testkit::TempFixture::new("runtime_archive_staging");
        let entry = root.path().join("cache/runtime");
        let first = create_staging(&entry).unwrap();
        NEXT_STAGING_ID.fetch_sub(1, atomic::Ordering::Relaxed);
        assert_ne!(first, create_staging(&entry).unwrap());
    }

    #[test]
    fn the_c_heap_replaces_only_the_heap() {
        let plain = select_heap(LINUX_MODULES, false);
        let with_c_heap = select_heap(LINUX_MODULES, true);
        assert_eq!(plain, LINUX_MODULES);
        let changed: Vec<_> = plain
            .iter()
            .zip(&with_c_heap)
            .filter(|(before, after)| before != after)
            .map(|(before, after)| (before.0, after.0))
            .collect();
        assert_eq!(changed, [("heap", "heap_libc")]);
        assert_ne!(
            runtime_cache_key("target", &plain),
            runtime_cache_key("target", &with_c_heap)
        );
    }

    #[test]
    fn cache_key_follows_target_and_sources() {
        let modules = [("one", "text")];
        let key = runtime_cache_key("x86_64-unknown-linux-gnu", &modules);
        assert_eq!(key, runtime_cache_key("x86_64-unknown-linux-gnu", &modules));
        assert_ne!(
            key,
            runtime_cache_key("x86_64-unknown-linux-musl", &modules)
        );
        assert_ne!(
            key,
            runtime_cache_key("x86_64-unknown-linux-gnu", &[("one", "other")])
        );
    }
}
