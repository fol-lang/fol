//! FOL against a real opaque-handle library.
//!
//! zlib proved a header FOL did not choose could be *read*. SQLite proves its
//! central value can be *held*: a connection is `typedef struct sqlite3
//! sqlite3;`, the spelling every real C library uses for a handle, and it
//! reaches FOL through a `sqlite3 **` out-parameter rather than a result.
//!
//! Both of those refused this header until recently, and each was a separate
//! defect -- one in GERC, one across four layers of FOL. This lane exists so
//! neither can come back quietly.
//!
//! The answers here do not depend on SQLite's version. A version number would
//! only agree with the copy the header came from; `sqlite3_total_changes` on a
//! fresh connection is zero in every SQLite ever shipped, and an unwritable
//! path is refused by all of them.
//!
//! Run by `make test-v4-c-sqlite`.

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
fn system_sqlite() -> Option<PathBuf> {
    let probe = Command::new("cc")
        .args(["-print-file-name=libsqlite3.a"])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&probe.stdout).trim());
    if path.is_file() {
        return Some(path);
    }
    // Nix keeps it in the package's own output rather than on a search path.
    let listing = Command::new("sh")
        .args([
            "-c",
            // The store can hold archives for other architectures too, so the
            // first match is not necessarily one this host can link.
            "m=$(case $(uname -m) in x86_64) echo X86-64;; aarch64) echo AArch64;; *) uname -m;; esac); \
             for f in /nix/store/*sqlite*/lib/libsqlite3.a; do readelf -h \"$f\" 2>/dev/null | grep -q \"Machine:.*$m\" && { echo \"$f\"; break; }; done",
        ])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&listing.stdout).trim());
    path.is_file().then_some(path)
}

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
    match (compiler, temp, system_sqlite()) {
        (Some(compiler), Some(temp), Some(archive)) => Some((compiler, temp, archive)),
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or system SQLite is available")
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
    let root = fixture.join("v4_c_sqlite");
    copy_tree(&repo_root().join("examples/v4_c_sqlite"), &root);
    std::fs::copy(archive, root.join("native/libsqlite3.a"))
        .expect("the system SQLite archive should copy");
    root
}

const BIND_ARGS: &[&str] = &[
    "tool",
    "bind",
    "c",
    "--alias",
    "sq",
    "--target",
    "x86_64-unknown-linux-gnu",
    "--header",
    "native/sqlite3.h",
    "--provider",
    "native/libsqlite3.a",
    "--provider-kind",
    "static",
    "--annotations",
    "interop/sq.toml",
    "--out",
    "interop/sq.folabi.json",
];

/// FOL opens a real database, runs a query through it, and gives both handles
/// back.
#[test]
fn fol_queries_a_real_sqlite_database_and_closes_it() {
    let Some((compiler, temp, archive)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or no system SQLite");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_sqlite");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), &archive);

    let (ok, output) = run_folc(&root, &compiler, &temp, BIND_ARGS);
    assert!(ok, "binding real SQLite should succeed:\n{output}");
    assert!(
        output.contains("bound 10 routine(s)"),
        "both domains -- produce, borrow, consume, and a prepare that spans them \
         -- should bind, and so should the two that return text and the kept hook:\n{output}"
    );

    let (_, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    // Four markers rather than one, so no partial run can pass: 5 is the
    // borrow reading zero changes on a fresh connection, 42 is a row SQLite
    // actually computed and FOL actually read, and 7 is reached only after
    // both destroys consumed their handles. The error text is SQLite's own
    // words, which is the point: FOL did not write it and does not hold the
    // connection's memory to read it.
    for (marker, what) in [
        (
            "5",
            "a borrowed handle should read zero changes on a fresh connection",
        ),
        ("42", "SELECT 6*7 should reach FOL as 42"),
        (
            "9",
            "the progress handler SQLite kept should fire from inside the step",
        ),
        (
            "near \"FROM\": syntax error",
            "SQLite's own error text should reach FOL as a string it owns",
        ),
        ("7", "both handles should reach their destroy"),
    ] {
        assert!(
            output.lines().any(|line| line.trim() == marker),
            "{what}:\n{output}"
        );
    }
}

/// The status the provider reports is the status FOL reports.
///
/// A lane that only ever succeeds proves nothing about the status mapping: it
/// would pass just as well if the adapter ignored the code entirely. SQLite
/// refuses a path in a directory that does not exist, and FOL has to refuse it
/// for the same reason rather than by coincidence.
#[test]
fn a_failed_open_reaches_fol_as_a_failure() {
    let Some((compiler, temp, archive)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or no system SQLite");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_sqlite_failure");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), &archive);

    // The same package, asked to open a path SQLite cannot create.
    std::fs::write(
        root.join("src/main.fol"),
        "use std: pkg = {\"std\"};\n\
         use sq: pkg = {\"sq\"};\n\
         \n\
         pro[] main(): int = {\n\
         \x20   var bad: str = \"/fol-nonexistent-dir/db.sqlite\";\n\
         \x20   var failed: bol = check(sq::sqlite3_open([bor]bad));\n\
         \x20   when(failed) {\n\
         \x20       case(true) { std::io::echo_int(3); }\n\
         \x20       * { std::io::echo_int(0); }\n\
         \x20   };\n\
         \x20   return 0;\n\
         };\n",
    )
    .expect("rewrite the entry for the failure path");

    let (ok, output) = run_folc(&root, &compiler, &temp, BIND_ARGS);
    assert!(ok, "binding real SQLite should succeed:\n{output}");

    let (_, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        output.lines().any(|line| line.trim() == "3"),
        "an unopenable path should reach FOL as a failure:\n{output}"
    );
    assert!(
        !output.lines().any(|line| line.trim() == "0"),
        "it must not be reported as a success:\n{output}"
    );
}
