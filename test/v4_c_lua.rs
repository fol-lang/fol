//! Embedding a real Lua: a kept callback whose first argument is its keeper.
//!
//! `lua_CFunction` is `int (*)(lua_State *)`: no `void *` context, only the
//! state, which is also the handle that keeps the function. The overlay says
//! so with `callback_context = "keeper"`, and the trampoline finds the closure
//! by that handle. Lua's own header, unmodified, and the system's `liblua.a`.
//!
//! Run by `make test-v4-c-lua`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_root() -> PathBuf {
    repo_root().join("lang/library")
}

fn strip_ansi(value: &str) -> String {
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

fn which(program: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
        .map(|candidate| candidate.to_string_lossy().into_owned())
}

/// The system's own SQLite archive, found the way a consumer would.
///
/// Located rather than vendored, for the same reason zlib's is: a copy checked
/// in beside the header would prove FOL can read a file it shipped, which is
/// the thing this lane exists not to do. The *header* is vendored, so the
/// declarations under test are fixed even when the archive is not.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("staging directory");
    for entry in std::fs::read_dir(from).expect("readable example") {
        let entry = entry.expect("directory entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy example file");
        }
    }
}

fn system_lua() -> Option<PathBuf> {
    let probe = Command::new("cc")
        .args(["-print-file-name=liblua.a"])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&probe.stdout).trim());
    if path.is_file() {
        return Some(path);
    }
    // Nix keeps it in the package's own output rather than on a search path.
    // The header shipped with this example is 5.4's, so only that series is
    // a provider for it.
    let listing = Command::new("sh")
        .args([
            "-c",
            "ls -d /nix/store/*-lua-5.4*/lib/liblua.a 2>/dev/null | head -1",
        ])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&listing.stdout).trim());
    path.is_file().then_some(path)
}

fn require_or_skip() -> Option<(String, PathBuf, PathBuf)> {
    let compiler = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"));
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok();
    match (compiler, temp, system_lua()) {
        (Some(compiler), Some(temp), Some(archive)) => Some((compiler, temp, archive)),
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or system Lua 5.4 is available")
        }
        _ => None,
    }
}

fn run_folc(root: &Path, compiler: &str, temp: &Path, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .args(args);
    if args.first() == Some(&"code") {
        command.arg("--package-store-root").arg(store_root());
    }
    let output = command.output().expect("folc should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    (output.status.success(), text)
}

fn stage(fixture: &Path, archive: &Path) -> PathBuf {
    let root = fixture.join("v4_c_lua");
    copy_tree(&repo_root().join("examples/v4_c_lua"), &root);
    std::fs::copy(archive, root.join("native/liblua.a"))
        .expect("the system Lua archive should copy");
    root
}

const BIND_ARGS: &[&str] = &[
    "tool",
    "bind",
    "c",
    "--alias",
    "lu",
    "--target",
    "x86_64-unknown-linux-gnu",
    "--header",
    "native/lauxlib.h",
    "--provider",
    "native/liblua.a",
    "--provider-kind",
    "static",
    "--annotations",
    "interop/lu.toml",
    "--out",
    "interop/lu.folabi.json",
    "--host-system-headers",
];

/// Lua calls a function FOL gave it, and that function reads and writes the
/// Lua stack through the state Lua handed it.
///
/// `lua_pushcclosure` keeps the closure on the state; `lua_pcallk` runs Lua
/// code that calls it; the closure receives `lua_State *` as its one
/// argument -- the keeper, and its key -- and answers through the stack. The
/// printed 7 stands for `twice(21) == 42`, which is computed inside the FOL
/// closure from a value Lua put on the stack, so nothing short of the whole
/// round trip produces it.
#[test]
fn lua_calls_a_fol_closure_it_was_given() {
    let Some((compiler, temp, archive)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain or no system Lua");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_lua");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), &archive);

    let (ok, output) = run_folc(&root, &compiler, &temp, BIND_ARGS);
    assert!(ok, "binding real Lua should succeed:\n{output}");
    assert!(
        output.contains("bound 13 routine(s)"),
        "the state domain, the kept C function, the stack routines, and the \
         debug-record fill should bind:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the embedded Lua program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "twice(21) should reach 42 through the kept FOL closure:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "9"),
        "the partially-built lua_Debug should reach lua_getstack:\n{output}"
    );
}
