//! The P1 network target: Lean 4's real core library (`Init`), exported by
//! `lean4export`, checked end to end.
//!
//! `FOL_KERNEL_LEAN_EXPORT=<file>` checks an existing export (NDJSON or the
//! 2.0.0 line format). Otherwise the test downloads the pinned Lean release
//! and `lean4export` commit into `FOL_KERNEL_LEAN_CACHE` (default: this
//! crate's target tmp directory), builds the exporter, exports `Init`, and
//! checks that.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use fol_kernel::{check_export_into, Kernel, Limits, ReaderLimits};

const LEAN_VERSION: &str = "4.29.1";
const LEAN4EXPORT_REPO: &str = "https://github.com/leanprover/lean4export";
/// The last `lean4export` commit on the v4.29.0 toolchain.
const LEAN4EXPORT_COMMIT: &str = "caccfbebbc99077962b3321125b2375bb3fa22db";

/// Limits for a whole library: a deep native stack carries the raised depth.
pub fn library_limits() -> (Limits, ReaderLimits) {
    let limits = Limits {
        fuel: 50_000_000,
        max_depth: 20_000,
        max_expr_depth: 200_000,
        ..Limits::default()
    };
    let reader = ReaderLimits {
        max_expr_depth: 200_000,
        ..ReaderLimits::default()
    };
    (limits, reader)
}

fn run(cmd: &mut Command, what: &str) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("{what}: cannot start: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what}: exited with {status}"))
    }
}

fn cache_dir() -> PathBuf {
    std::env::var_os("FOL_KERNEL_LEAN_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lean-core"))
}

/// Downloads Lean and `lean4export`, builds the exporter, and exports `Init`.
fn produce_export(cache: &Path) -> Result<PathBuf, String> {
    let out = cache.join(format!("init-{LEAN_VERSION}.ndjson"));
    if out.is_file() {
        return Ok(out);
    }
    std::fs::create_dir_all(cache).map_err(|e| format!("creating {}: {e}", cache.display()))?;
    let lean_dir = cache.join(format!("lean-{LEAN_VERSION}-linux"));
    if !lean_dir.join("bin").join("lake").is_file() {
        let archive = cache.join(format!("lean-{LEAN_VERSION}-linux.tar.zst"));
        let url = format!(
            "https://github.com/leanprover/lean4/releases/download/v{LEAN_VERSION}/lean-{LEAN_VERSION}-linux.tar.zst"
        );
        run(
            Command::new("curl")
                .args(["-sSfL", "-o"])
                .arg(&archive)
                .arg(&url),
            "downloading Lean",
        )?;
        run(
            Command::new("tar")
                .arg("--zstd")
                .arg("-xf")
                .arg(&archive)
                .arg("-C")
                .arg(cache),
            "unpacking Lean",
        )?;
    }
    let bin = lean_dir.join("bin");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let exporter = cache.join("lean4export");
    if !exporter.join(".git").is_dir() {
        run(
            Command::new("git")
                .args(["clone", "-q", LEAN4EXPORT_REPO])
                .arg(&exporter),
            "cloning lean4export",
        )?;
    }
    run(
        Command::new("git")
            .arg("-C")
            .arg(&exporter)
            .args(["checkout", "-q", LEAN4EXPORT_COMMIT]),
        "checking out lean4export",
    )?;
    run(
        Command::new(bin.join("lake"))
            .arg("build")
            .arg("lean4export")
            .current_dir(&exporter)
            .env("PATH", &path),
        "building lean4export",
    )?;
    let file = std::fs::File::create(&out).map_err(|e| format!("creating export: {e}"))?;
    let status = Command::new(bin.join("lake"))
        .args(["env", ".lake/build/bin/lean4export", "Init"])
        .current_dir(&exporter)
        .env("PATH", &path)
        .stdout(file)
        .status()
        .map_err(|e| format!("running lean4export: {e}"));
    match status {
        Ok(s) if s.success() => Ok(out),
        other => {
            std::fs::remove_file(&out).ok();
            Err(format!("running lean4export: {other:?}"))
        }
    }
}

/// Checks the export at `path`, printing progress, and returns the summary line.
pub fn check_file(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (limits, reader) = library_limits();
    let start = Instant::now();
    let mut kernel = Kernel::with_limits(limits);
    let result = check_export_into(&mut kernel, &text, reader);
    let secs = start.elapsed().as_secs_f64();
    match result {
        Ok(report) => Ok(format!(
            "{}: accepted {} declarations and {} generated-constant claims ({} constants) in {secs:.1}s",
            path.display(),
            report.declarations,
            report.generated,
            report.constants
        )),
        Err(r) => Err(format!(
            "{}: rejected after {} constants in {secs:.1}s: {r}",
            path.display(),
            kernel.env.len()
        )),
    }
}

fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(4 << 30)
        .spawn(f)
        .expect("spawn checker thread")
        .join()
        .expect("checker thread panicked")
}

const ARENA_URL: &str = "https://arena.lean-lang.org/lean-arena-tests.tar.gz";

/// The Lean Kernel Arena's exports, unpacked: `good/` must be accepted,
/// `bad/` (proofs of `False` against known checker bugs) rejected.
fn arena_dir(cache: &Path) -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("FOL_KERNEL_ARENA_DIR") {
        return Ok(PathBuf::from(d));
    }
    let dir = cache.join("arena");
    if dir.join("bad").is_dir() {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let archive = cache.join("lean-arena-tests.tar.gz");
    run(
        Command::new("curl")
            .args(["-sSfL", "-o"])
            .arg(&archive)
            .arg(ARENA_URL),
        "downloading the arena tests",
    )?;
    run(
        Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&dir),
        "unpacking the arena tests",
    )?;
    Ok(dir)
}

fn ndjson_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "ndjson") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
#[ignore = "downloads the Lean Kernel Arena's exports and checks every one"]
fn lean_kernel_arena_bad_exports_are_rejected() {
    let dir = arena_dir(&cache_dir()).unwrap_or_else(|e| panic!("{e}"));
    let summary = on_big_stack(move || {
        let (mut good, mut good_ok, mut bad, mut unsound) = (0, 0, 0, Vec::new());
        for path in ndjson_files(&dir) {
            let name = path
                .strip_prefix(&dir)
                .unwrap_or(&path)
                .display()
                .to_string();
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let (limits, reader) = library_limits();
            let mut kernel = Kernel::with_limits(limits);
            let verdict = check_export_into(&mut kernel, &text, reader);
            if name.starts_with("good") {
                good += 1;
                match verdict {
                    Ok(_) => good_ok += 1,
                    Err(r) => eprintln!("not accepted: {name}: {r}"),
                }
            } else {
                bad += 1;
                if verdict.is_ok() {
                    unsound.push(name);
                }
            }
        }
        (good, good_ok, bad, unsound)
    });
    let (good, good_ok, bad, unsound) = summary;
    eprintln!(
        "arena: {good_ok}/{good} good exports accepted, {}/{bad} bad exports rejected",
        bad - unsound.len()
    );
    assert!(bad > 0, "no bad exports found");
    assert!(unsound.is_empty(), "bad exports accepted: {unsound:?}");
}

#[test]
#[ignore = "downloads Lean and lean4export, then checks the whole Lean core export"]
fn lean_core_export_is_accepted() {
    let path = match std::env::var_os("FOL_KERNEL_LEAN_EXPORT") {
        Some(p) => PathBuf::from(p),
        None => produce_export(&cache_dir()).unwrap_or_else(|e| panic!("{e}")),
    };
    let verdict = on_big_stack(move || check_file(&path));
    match verdict {
        Ok(summary) => eprintln!("{summary}"),
        Err(e) => panic!("{e}"),
    }
}
