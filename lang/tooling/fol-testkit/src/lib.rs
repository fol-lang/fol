//! Scratch directories for tests, removed whether the test passes or not.
//!
//! Cleaning up on the last line of a test only cleans up when the test reaches
//! its last line: a failing assertion unwinds straight past it. A green suite
//! used to leave ~1000 directories and 2 GB behind, and a full `/tmp` does not
//! fail honestly -- writes start returning `Disk quota exceeded` from whatever
//! test happens to be running, and a fixture copy truncated mid-write surfaces
//! as parse errors pointing at lines that do not exist in the file.
//!
//! So ownership is a guard: [`TempFixture`] removes its directory on drop, and
//! drop runs on the unwind path too.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The variable that forbids a lane from skipping.
pub const REQUIRED_ENV: &str = "FOL_H7_REQUIRED";

/// Whether this run forbids skipping.
pub fn skips_forbidden() -> bool {
    std::env::var_os(REQUIRED_ENV).is_some()
}

/// Skip a test whose host prerequisite is missing.
///
/// Under `FOL_H7_REQUIRED` the missing prerequisite is a failure instead: a
/// lane that skips is indistinguishable from one that passed. Every skip in the
/// workspace goes through here; a guard test refuses any other spelling.
pub fn skip(reason: &str) {
    if skips_forbidden() {
        panic!("{REQUIRED_ENV} is set, so this lane may not skip: {reason}");
    }
    eprintln!("skipping: {reason}");
}

/// Emit a notice when a release-only benchmark is omitted in a debug build.
pub fn skip_in_debug(reason: &str) {
    eprintln!("debug build omits release benchmark: {reason}");
}

/// Strip ANSI CSI escape sequences from terminal output.
pub fn strip_ansi(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Locate an executable on `PATH`.
pub fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| is_executable_file(candidate))
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn runnable_tool(program: &str) -> Option<String> {
    let resolved = which(program)?;
    Command::new(&resolved)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
        .then_some(resolved)
}

/// Resolve the C compiler used for C-interop probing and object builds.
pub fn interop_gcc() -> Option<String> {
    non_empty_env("FOL_INTEROP_GCC")
        .or_else(|| runnable_tool("gcc"))
        .or_else(|| runnable_tool("cc"))
        .or_else(|| non_empty_env("FOL_H7_GCC"))
}

/// Resolve a C compiler capable of compiling and linking host C targets.
pub fn c_compiler() -> Option<String> {
    non_empty_env("FOL_H7_CLANG")
        .or_else(|| runnable_tool("clang"))
        .or_else(|| runnable_tool("gcc"))
        .or_else(|| runnable_tool("cc"))
        .or_else(|| non_empty_env("FOL_INTEROP_GCC"))
        .or_else(|| non_empty_env("FOL_H7_GCC"))
}

/// Resolve a C compiler for AArch64 Linux, whose programs `qemu-aarch64` runs.
pub fn aarch64_c_compiler() -> Option<String> {
    runnable_tool("qemu-aarch64")?;
    non_empty_env("CC_aarch64_unknown_linux_gnu")
        .or_else(|| runnable_tool("aarch64-linux-gnu-gcc"))
        .or_else(|| runnable_tool("aarch64-unknown-linux-gnu-gcc"))
}

/// Resolve a C compiler for 64-bit RISC-V Linux, whose programs `qemu-riscv64`
/// runs.
pub fn riscv64_c_compiler() -> Option<String> {
    runnable_tool("qemu-riscv64")?;
    non_empty_env("CC_riscv64gc_unknown_linux_gnu")
        .or_else(|| runnable_tool("riscv64-linux-gnu-gcc"))
        .or_else(|| runnable_tool("riscv64-unknown-linux-gnu-gcc"))
}

/// Resolve a C compiler for 64-bit Windows, whose programs `wine` runs.
pub fn windows_c_compiler() -> Option<String> {
    runnable_tool("wine")?;
    non_empty_env("FOL_WINDOWS_GCC").or_else(|| runnable_tool("x86_64-w64-mingw32-gcc"))
}

/// Resolve a C compiler for Cortex-M firmware, which `qemu-system-arm` runs.
pub fn cortex_m_c_compiler() -> Option<String> {
    runnable_tool("qemu-system-arm")?;
    non_empty_env("CC_thumbv7em_none_eabi").or_else(|| runnable_tool("arm-none-eabi-gcc"))
}

/// The machine arguments of the Cortex-M board that FOL supports.
pub const CORTEX_M_MACHINE: [&str; 3] = ["qemu-system-arm", "-machine", "mps2-an386"];
/// The machine arguments of the 64-bit RISC-V board that FOL supports.
pub const RV64_MACHINE: [&str; 5] = ["qemu-system-riscv64", "-machine", "virt", "-m", "128M"];

/// Boot an image and collect what it prints to its serial port and through
/// semihosting until `last` appears, the machine
/// stops or a minute passes. Gives `None` when the emulator is not installed.
pub fn boot(machine: &[&str], image: &Path, last: &str) -> Option<String> {
    let Some(emulator) = which(machine[0]) else {
        skip(&format!("{} is not installed", machine[0]));
        return None;
    };
    let mut child = Command::new(emulator)
        .args(&machine[1..])
        .args(["-display", "none", "-monitor", "none", "-serial", "stdio"])
        .args(["-semihosting-config", "enable=on,target=native"])
        .arg("-kernel")
        .arg(image)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the emulator should start");
    let (sender, receiver) = mpsc::channel();
    let pipes: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take().expect("the output is piped")),
        Box::new(child.stderr.take().expect("the output is piped")),
    ];
    for mut pipe in pipes {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count) = pipe.read(&mut buffer) {
                if count == 0 || sender.send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
        });
    }
    drop(sender);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut bytes = Vec::new();
    while !String::from_utf8_lossy(&bytes).contains(last) {
        let left = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(left) {
            Ok(more) => bytes.extend(more),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Resolve the canonical scratch directory used for C-interop probes.
pub fn interop_temp() -> Option<PathBuf> {
    std::env::var_os("FOL_INTEROP_TEMP")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok()
}

/// Resolve the interop C compiler and temp directory, skipping or failing if absent.
pub fn require_interop_toolchain() -> Option<(String, PathBuf)> {
    match (interop_gcc(), interop_temp()) {
        (Some(compiler), Some(temp)) => Some((compiler, temp)),
        _ => {
            skip("no C toolchain or probe directory is available");
            None
        }
    }
}

/// Resolve a host linking C compiler, skipping or failing if absent.
pub fn require_c_compiler() -> Option<String> {
    match c_compiler() {
        Some(compiler) => Some(compiler),
        None => {
            skip("no C compiler is available");
            None
        }
    }
}

/// Recursively copy a fixture tree, skipping generated `.fol` directories.
pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("staging directory");
    for entry in std::fs::read_dir(from).expect("readable source directory") {
        let entry = entry.expect("directory entry");
        let name = entry.file_name();
        let target = to.join(&name);
        if entry.file_type().expect("file type").is_dir() {
            if name == ".fol" {
                continue;
            }
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

/// Every fixture of one test process lives under a single parent directory.
///
/// Drop cannot run when the process is killed outright -- a SIGKILL, an abort,
/// or the harness dying because the filesystem it was writing to filled up.
/// Grouping per process is what lets the *next* run identify those leftovers:
/// a bare `fol_*` directory could belong to a run that is still using it, but
/// `fol_test_run_<pid>` whose pid is gone cannot.
fn run_root() -> &'static Path {
    static RUN_ROOT: OnceLock<PathBuf> = OnceLock::new();
    RUN_ROOT.get_or_init(|| {
        reap_dead_runs();
        let root = std::env::temp_dir().join(format!("fol_test_run_{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("fixture run root should be creatable");
        root
    })
}

/// Delete the scratch space of test processes that are no longer running.
///
/// Linux-only, like the rest of the project: a pid is alive exactly when its
/// `/proc` entry exists. A pid that has been recycled by an unrelated process
/// only means we skip a directory this time and reap it later, so the check
/// errs toward keeping data rather than deleting a live run's fixtures.
fn reap_dead_runs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix("fol_test_run_"))
        else {
            continue;
        };
        if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        std::fs::remove_dir_all(entry.path()).ok();
    }
}

fn unique_suffix() -> String {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time should be after the unix epoch")
        .as_nanos();
    format!("{stamp}_{}", NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

/// A scratch directory that deletes itself when it goes out of scope.
///
/// Deref makes it usable anywhere a `&Path` is expected, so call sites read the
/// same as they did with a bare `PathBuf`. It deliberately does **not** create
/// the directory: tests that hand the path to code expected to create it (or to
/// fail because it is missing) depend on it not existing yet.
pub struct TempFixture {
    /// Removed on drop. Stays the top directory even when `path` points inside
    /// it, so a fixture nested in a subdirectory still cleans up completely.
    root: PathBuf,
    path: PathBuf,
}

impl TempFixture {
    pub fn new(label: &str) -> Self {
        let root = run_root().join(format!("{label}_{}", unique_suffix()));
        Self {
            path: root.clone(),
            root,
        }
    }

    /// Point the fixture at a subdirectory while still owning the whole tree.
    ///
    /// Used where a test needs a package inside a workspace: the package path is
    /// what the test works with, but deleting only the package would leave the
    /// workspace behind.
    #[must_use]
    pub fn child(mut self, relative: impl AsRef<Path>) -> Self {
        self.path = self.root.join(relative);
        self
    }

    /// Point the fixture at a file inside a freshly created directory.
    ///
    /// The directory is what makes the name unique, so the file itself can keep
    /// a fixed, readable name. Tests that need a single source file get one
    /// without hand-rolling a parent directory each time.
    #[must_use]
    pub fn with_file(self, name: impl AsRef<Path>) -> Self {
        std::fs::create_dir_all(&self.root).expect("fixture root should be creatable");
        self.child(name)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keep the directory after the test ends.
    ///
    /// Nothing in the tree needs this today; it exists so that a test which
    /// genuinely must outlive its fixture says so out loud instead of quietly
    /// going back to a leaking `PathBuf`.
    #[allow(dead_code)]
    pub fn keep(self) -> PathBuf {
        let path = self.path.clone();
        std::mem::forget(self);
        path
    }
}

impl std::ops::Deref for TempFixture {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempFixture {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// Lets a fixture be passed straight to `Command` arguments and to the
/// `impl Into<PathBuf>` APIs the frontend uses, the same as a `Path` can.
impl AsRef<std::ffi::OsStr> for TempFixture {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

impl std::fmt::Debug for TempFixture {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.path.fmt(formatter)
    }
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        // A test that already removed the tree itself, or never created it, is
        // the normal case rather than an error worth reporting.
        std::fs::remove_dir_all(&self.root).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `body`, swallowing the panic and keeping it out of the test log.
    fn capture_panic(body: impl FnOnce() + std::panic::UnwindSafe) {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let result = std::panic::catch_unwind(body);
        std::panic::set_hook(previous);
        assert!(result.is_err(), "the body should have panicked");
    }

    #[test]
    fn fixture_is_removed_when_a_test_panics() {
        // The whole point: cleanup written as the last statement of a test never
        // runs for the tests that actually leak, because those are the ones that
        // unwind before reaching it.
        let observed = std::sync::Mutex::new(PathBuf::new());
        capture_panic(|| {
            let fixture = TempFixture::new("panic_cleanup");
            std::fs::create_dir_all(fixture.join("src")).expect("fixture should be creatable");
            std::fs::write(fixture.join("src/main.fol"), "fun[] main(): int = {};")
                .expect("fixture file should be writable");
            *observed.lock().expect("lock should be held") = fixture.path().to_path_buf();
            panic!("simulated test failure");
        });

        let path = observed.lock().expect("lock should be held").clone();
        assert!(
            !path.exists(),
            "fixture '{}' should be removed on the unwind path",
            path.display()
        );
    }

    #[test]
    fn child_fixture_removes_the_whole_tree_not_just_the_subdirectory() {
        let (root, child) = {
            let fixture = TempFixture::new("child_cleanup").child("workspace");
            std::fs::create_dir_all(fixture.path()).expect("child should be creatable");
            (fixture.root.clone(), fixture.path().to_path_buf())
        };

        assert!(!child.exists(), "the child directory should be removed");
        assert!(
            !root.exists(),
            "the owning root '{}' should be removed too, not left as a husk",
            root.display()
        );
    }

    #[test]
    fn reaper_removes_scratch_space_of_processes_that_are_gone() {
        // Pid 0 is never a live process, so this stands in for a run that was
        // killed before it could unwind.
        let dead = std::env::temp_dir().join("fol_test_run_0");
        std::fs::create_dir_all(dead.join("leftover")).expect("dead run root should be creatable");

        // A live run's scratch space must survive the sweep.
        let live = run_root().to_path_buf();
        std::fs::create_dir_all(&live).expect("live run root should exist");

        reap_dead_runs();

        assert!(!dead.exists(), "a dead run's fixtures should be reaped");
        assert!(live.exists(), "the running process's own root must survive");
    }

    #[test]
    fn strip_ansi_removes_csi_escape_sequences() {
        assert_eq!(strip_ansi("\u{1b}[31merror\u{1b}[0m: bad"), "error: bad");
        assert_eq!(strip_ansi("plain text"), "plain text");
    }

    #[test]
    fn copy_tree_copies_files_and_skips_dot_fol() {
        let src = TempFixture::new("copy_tree_src");
        let dst = TempFixture::new("copy_tree_dst");
        std::fs::create_dir_all(src.join("src")).expect("src dir");
        std::fs::create_dir_all(src.join(".fol/cache")).expect(".fol dir");
        std::fs::write(
            src.join("src/main.fol"),
            "fun[] main(): int = { return 0; };\n",
        )
        .expect("main.fol");
        std::fs::write(src.join(".fol/cache/junk"), "ignored").expect("junk");

        copy_tree(src.path(), dst.path());

        assert!(dst.join("src/main.fol").is_file());
        assert!(!dst.join(".fol").exists());
    }

    #[test]
    fn which_finds_sh_and_misses_nonexistent_binary() {
        assert!(which("sh").is_some());
        assert!(which("fol_nonexistent_tool_123456").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn is_executable_file_requires_execute_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempFixture::new("which_exec_bit");
        std::fs::create_dir_all(dir.path()).expect("fixture dir");
        let file = dir.join("fake_tool");
        std::fs::write(&file, "#!/bin/sh\n").expect("write file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert!(!is_executable_file(&file));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
        assert!(is_executable_file(&file));
    }
}
