//! FOL against a real third-party library.
//!
//! `plan/FINISHED/V4_GAPS.md`'s completion rule: the C ABI is done when a program
//! written against a real library's real header compiles, runs, and agrees
//! with the rest of the world. Every other lane in this repository tests a
//! header FOL wrote for itself.
//!
//! zlib is the first. Its header is 96,000 lines FOL did not choose, its
//! archive is the system's own, and CRC-32 and Adler-32 of `"hello"` are
//! published constants — so agreeing with them is agreeing with everyone
//! else's zlib rather than with FOL's idea of itself.
//!
//! Run by `make test-v4-c-zlib`.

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

/// The system's own zlib archive, found the way a consumer would.
///
/// Located rather than vendored: a copy checked in beside the header would
/// prove FOL can read a file it shipped, which is the thing this lane exists
/// not to do.
fn system_libz() -> Option<PathBuf> {
    let probe = Command::new("cc")
        .args(["-print-file-name=libz.a"])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&probe.stdout).trim());
    if path.is_file() {
        return Some(path);
    }
    // Nix keeps the static archive in its own output.
    let listing = Command::new("sh")
        .args([
            "-c",
            // The store can hold archives for other architectures too, so the
            // first match is not necessarily one this host can link.
            &host_archive_script("/nix/store/*zlib*static*/lib/libz.a"),
        ])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8_lossy(&listing.stdout).trim());
    path.is_file().then_some(path)
}

/// A shell loop printing the first archive matching `glob` that was built for
/// this host's architecture.
fn host_archive_script(glob: &str) -> String {
    format!(
        "m=$(case $(uname -m) in x86_64) echo X86-64;; aarch64) echo AArch64;; *) uname -m;; esac); \
         for f in {glob}; do readelf -h \"$f\" 2>/dev/null | grep -q \"Machine:.*$m\" && {{ echo \"$f\"; break; }}; done"
    )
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
    match (compiler, temp, system_libz()) {
        (Some(compiler), Some(temp), Some(libz)) => Some((compiler, temp, libz)),
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or system zlib is available")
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

fn stage(fixture: &Path, libz: &Path) -> PathBuf {
    let root = fixture.join("v4_c_zlib");
    copy_tree(&repo_root().join("examples/v4_c_zlib"), &root);
    std::fs::copy(libz, root.join("native/libz.a")).expect("the system libz should copy");
    root
}

/// FOL computes zlib's checksums and agrees with the published values.
#[test]
fn fol_calls_real_zlib_and_agrees_with_it() {
    let Some((compiler, temp, libz)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or no system zlib");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_zlib");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), &libz);

    let (ok, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "z",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            "native/zlib.h",
            "--provider",
            "native/libz.a",
            "--provider-kind",
            "static",
            "--annotations",
            "interop/z.toml",
            "--out",
            "interop/z.folabi.json",
        ],
    );
    assert!(ok, "binding real zlib should succeed:\n{output}");
    assert!(
        output.contains("bound 4 routine(s)"),
        "both checksums and both buffer routines should bind:\n{output}"
    );

    let (_, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "FOL should agree with zlib on both checksums:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "9"),
        "compress and uncompress should round-trip, and too little room should be refused:\n{output}"
    );
}

/// A refusal names the header line that caused it, not a count.
///
/// Before this lane, a construct PARC would not evaluate arrived as *"selected
/// source closure has 1 blocker(s)"* — a count, against a header of tens of
/// thousands of lines, with nothing saying which line or why.
///
/// The example used to be zlib's own `#if (UINT_MAX == 0xffffffffUL)`, which
/// is why this lane lives here. That one is no longer refused: unsigned `#if`
/// arithmetic is exactly what C specifies, PARC now evaluates it, and zlib
/// binds without `Z_SOLO` at all. What remains outside the subset is what the
/// standard genuinely leaves open, so the refusal is reproduced with one:
/// `~` on a *signed* operand turns on a representation this dialect does not
/// fix.
///
/// The construct sits in an included header rather than the entry one, because
/// naming the file that actually blocked the scan is the whole property.
#[test]
fn a_blocked_header_names_the_lines_that_blocked_it() {
    let Some((compiler, temp, libz)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or no system zlib");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_zlib_blocked");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), &libz);

    std::fs::write(
        root.join("native/blocked.h"),
        "#ifndef BLOCKED_H\n#define BLOCKED_H\n#if ~0\n#define CHOSEN 1\n#endif\n#endif\n",
    )
    .expect("the blocked header should write");
    std::fs::write(
        root.join("native/zlib.h"),
        "#include \"blocked.h\"\nunsigned long crc32(unsigned long c, \
         const unsigned char *b, unsigned int n);\n",
    )
    .expect("the entry header should write");

    let (ok, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "z",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            "native/zlib.h",
            "--provider",
            "native/libz.a",
            "--provider-kind",
            "static",
            "--annotations",
            "interop/z.toml",
            "--out",
            "interop/z.folabi.json",
        ],
    );
    assert!(
        !ok,
        "a construct outside the subset should be refused:\n{output}"
    );
    assert!(
        output.contains("blocked.h:") && output.contains("PARC-E2113"),
        "the refusal should name the included file's line and the code:\n{output}"
    );
    assert!(
        output.contains("representation semantics"),
        "the refusal should say what PARC would not evaluate:\n{output}"
    );
}

/// A system include root is readable, which it was not.
///
/// `--system-include-root` was offered by the CLI and could not work: the scan
/// built exactly one path-mapping rule, for the package, so any file PARC
/// opened outside it had no logical identity and the scan failed with *"path
/// is outside every configured mapping root"*. Every real header that includes
/// a system header hit it.
///
/// The header also declares a `va_list` routine the overlay does not select.
/// PARC cannot model `__builtin_va_list`, and that used to reject the whole
/// header over a declaration nobody asked for; it is now scoped to that
/// declaration, so the selected routine binds beside it.
///
/// That is also why this no longer reads the logical root name out of the
/// failure text: there is no failure left to read.
#[test]
fn a_system_include_root_is_reachable() {
    let Some((compiler, temp, _)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain");
        return;
    };
    let gcc_include = Command::new(&compiler)
        .arg("-print-file-name=include")
        .output()
        .expect("the compiler should answer");
    let gcc_include = PathBuf::from(String::from_utf8_lossy(&gcc_include.stdout).trim());
    if !gcc_include.join("stdarg.h").is_file() {
        fol_testkit::skip("this toolchain keeps no stdarg.h of its own");
        return;
    }

    let fixture = fol_testkit::TempFixture::new("fol_v4_system_include");
    let root = fixture.path().join("case");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native directory");
    std::fs::create_dir_all(root.join("interop")).expect("interop directory");
    std::fs::write(
        native.join("p.h"),
        "#ifndef P_H\n#define P_H\n#include <stdarg.h>\nint probe(int v);\n\
         int probe_v(const char *f, va_list a);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        native.join("p.c"),
        "#include \"p.h\"\nint probe(int v){ return v; }\n\
         int probe_v(const char *f, va_list a){ (void)f;(void)a; return 0; }\n",
    )
    .expect("source writable");
    std::fs::write(
        root.join("interop/p.toml"),
        "version = 1\n\n[routine.probe]\nerror = \"infallible\"\n",
    )
    .expect("overlay writable");
    assert!(Command::new(&compiler)
        .arg("-c")
        .arg("-o")
        .arg(native.join("p.o"))
        .arg(native.join("p.c"))
        .status()
        .expect("cc should run")
        .success());
    assert!(Command::new("ar")
        .arg("rcs")
        .arg(native.join("libp.a"))
        .arg(native.join("p.o"))
        .status()
        .expect("ar should run")
        .success());

    let (_, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "p",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            "native/p.h",
            "--provider",
            "native/libp.a",
            "--provider-kind",
            "static",
            "--annotations",
            "interop/p.toml",
            "--system-include-root",
            &gcc_include.to_string_lossy(),
            "--out",
            "interop/p.folabi.json",
        ],
    );
    assert!(
        !output.contains("outside every configured mapping root"),
        "a declared system include root must have a mapping rule:\n{output}"
    );
    assert!(
        output.contains("bound 1 routine(s)"),
        "the selected routine binds beside an unselected `va_list` neighbour:\n{output}"
    );

    // The root reached the manifest as the author wrote it, which is what the
    // scan is reproducible against. Its *logical* name is an internal identity
    // that surfaces only when a file from the root contributes a declaration or
    // a diagnostic; the mapping rule's existence is what the absence of
    // "outside every configured mapping root" above proves.
    let manifest = std::fs::read_to_string(root.join("interop/p.folabi.json"))
        .expect("the bind should have written a manifest");
    assert!(
        manifest.contains(&*gcc_include.to_string_lossy()),
        "the declared system root should be recorded among the scan's inputs"
    );
}
