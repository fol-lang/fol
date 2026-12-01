use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const LEAN_ARCHIVE: &str = "lean-4.29.1-linux.tar.zst";
const LEAN_URL: &str =
    "https://github.com/leanprover/lean4/releases/download/v4.29.1/lean-4.29.1-linux.tar.zst";
const LEAN_SHA: &str = "bf062d29556d655685fb287563c249ad6a8fde34352c18b5e32568a595c1aec1";
const EXPORTER_REPO: &str = "https://github.com/leanprover/lean4export";
const EXPORTER_REV: &str = "caccfbebbc99077962b3321125b2375bb3fa22db";
const INIT_EXPORT: &str = "init-4.29.1.ndjson";
const INIT_SHA: &str = "02a2260b17c8e5be2eb0463c7d3131c35889337b51817f56756faee1241b7b91";
const ARENA_ARCHIVE: &str = "lean-arena-round-2026-09-tests.tar.gz";
const ARENA_URL: &str = concat!(
    "https://github.com/leanprover/lean-kernel-arena/releases/download/",
    "round-2026-09/lean-arena-round-2026-09-tests.tar.gz"
);
const ARENA_SHA: &str = "98a69742b538296c5f413d0527dfeef8c4d1815fe64b12c8623cd33de63bee0d";

type Prep<T> = Result<T, Box<dyn std::error::Error>>;

fn cache_dir() -> Prep<PathBuf> {
    let cache = std::env::var_os("FOL_KERNEL_LEAN_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lean-core"));
    fs::create_dir_all(&cache)?;
    Ok(cache.canonicalize()?)
}

pub(super) struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Prep<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = parent.join(format!("corpus-{}-{stamp}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn scratch_for_test() -> Prep<Scratch> {
    Scratch::new(&std::env::temp_dir())
}

fn run(command: &mut Command) -> Prep<()> {
    let status = command
        .status()
        .map_err(|error| format!("{command:?}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?}: {status}").into())
    }
}

fn verify(path: &Path, expected: &str) -> Prep<()> {
    if !fs::metadata(path)?.is_file() {
        return Err(format!("not a regular corpus file: {}", path.display()).into());
    }
    let output = Command::new("sha256sum")
        .arg("-b")
        .arg("--")
        .arg(path)
        .output()?;
    if !output.status.success() {
        return Err(format!("sha256sum failed for {}", path.display()).into());
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let actual = line.trim_start_matches('\\').split_whitespace().next();
    if actual != Some(expected) {
        return Err(format!(
            "{}: SHA-256 mismatch (expected {expected}, got {actual:?})",
            path.display()
        )
        .into());
    }
    eprintln!("CORPUS SHA256 {expected} {}", path.display());
    Ok(())
}

fn online() -> bool {
    std::env::var_os("FOL_KERNEL_CORPUS_OFFLINE").as_deref() != Some(std::ffi::OsStr::new("1"))
}

fn asset(cache: &Path, name: &str, url: &str, sha: &str) -> Prep<PathBuf> {
    let path = cache.join(name);
    if !path.try_exists()? {
        if !online() {
            return Err(format!("offline corpus asset missing: {}", path.display()).into());
        }
        let staging = Scratch::new(cache)?;
        let partial = staging.path().join(name);
        run(Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--connect-timeout",
                "15",
                "--max-time",
                "300",
                "--output",
            ])
            .arg(&partial)
            .arg(url))?;
        verify(&partial, sha)?;
        fs::rename(partial, &path)?;
    }
    verify(&path, sha)?;
    Ok(path)
}

pub(super) fn init_export() -> Prep<PathBuf> {
    if let Some(path) = std::env::var_os("FOL_KERNEL_LEAN_EXPORT") {
        let path = PathBuf::from(path);
        verify(&path, INIT_SHA)?;
        return Ok(path);
    }
    let cache = cache_dir()?;
    let path = cache.join(INIT_EXPORT);
    if path.try_exists()? {
        verify(&path, INIT_SHA)?;
        return Ok(path);
    }
    if !online() {
        return Err(format!("offline pinned Init export missing: {}", path.display()).into());
    }

    let archive = asset(&cache, LEAN_ARCHIVE, LEAN_URL, LEAN_SHA)?;
    let staging = Scratch::new(&cache)?;
    run(Command::new("tar")
        .args(["--zstd", "-xf"])
        .arg(archive)
        .arg("-C")
        .arg(staging.path()))?;
    let bin = staging.path().join("lean-4.29.1-linux/bin");
    let path_env = std::env::join_paths(std::iter::once(bin.clone()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))?;
    run(Command::new(bin.join("lean")).arg("--version"))?;
    let exporter = staging.path().join("lean4export");
    fs::create_dir(&exporter)?;
    run(Command::new("git")
        .current_dir(&exporter)
        .args(["init", "-q"]))?;
    run(Command::new("git").current_dir(&exporter).args([
        "fetch",
        "--depth=1",
        "--no-tags",
        EXPORTER_REPO,
        EXPORTER_REV,
    ]))?;
    run(Command::new("git").current_dir(&exporter).args([
        "checkout",
        "--detach",
        "--quiet",
        EXPORTER_REV,
    ]))?;
    eprintln!("CORPUS lean4export revision={EXPORTER_REV} module=Init");
    run(Command::new(bin.join("lake"))
        .current_dir(&exporter)
        .env("PATH", &path_env)
        .args(["build", "lean4export"]))?;
    let partial = staging.path().join(INIT_EXPORT);
    run(Command::new(bin.join("lake"))
        .current_dir(&exporter)
        .env("PATH", &path_env)
        .args(["env", ".lake/build/bin/lean4export", "Init"])
        .stdout(File::create(&partial)?))?;
    verify(&partial, INIT_SHA)?;
    fs::rename(partial, &path)?;
    Ok(path)
}

pub(super) fn arena() -> Prep<Scratch> {
    let cache = cache_dir()?;
    let archive = asset(&cache, ARENA_ARCHIVE, ARENA_URL, ARENA_SHA)?;
    let staging = Scratch::new(&cache)?;
    run(Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(staging.path()))?;
    Ok(staging)
}
