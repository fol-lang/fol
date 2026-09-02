//! A record the provider fills through an out-parameter.
//!
//! Many C APIs take a `struct T *` the caller owns and write into it -- `stat`,
//! `gettimeofday`, Lua's `lua_getinfo`. A record crosses by address, so FOL
//! passes a mutable loan of a value it owns and the provider's writes land in
//! it. This lane builds the example's C provider and runs the FOL program that
//! reads the filled struct back.
//!
//! Run by `make test-v4-c-out-record`.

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

fn require_or_skip() -> Option<(String, PathBuf)> {
    let compiler = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"));
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok();
    match (compiler, temp) {
        (Some(compiler), Some(temp)) => Some((compiler, temp)),
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain is available")
        }
        _ => None,
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("staging directory");
    for entry in std::fs::read_dir(from).expect("readable example") {
        let entry = entry.expect("directory entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            if entry.file_name() == ".fol" {
                continue;
            }
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy example file");
        }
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

/// The provider writes both fields of the caller's `Point`, and FOL reads them
/// back. The printed 7 stands for `x + y == 16`, which is `4 + 4*3`: it can
/// only appear if the provider's writes reached the struct FOL passed.
#[test]
fn a_provider_fills_a_struct_fol_owns() {
    let Some((compiler, temp)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain for the out-record slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_out_record");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = fixture.path().join("v4_c_out_record");
    copy_tree(&repo_root().join("examples/v4_c_out_record"), &root);

    let native = root.join("native");
    let object = native.join("geom.o");
    assert!(
        Command::new(&compiler)
            .args(["-c", "-o"])
            .arg(&object)
            .arg(native.join("geom.c"))
            .status()
            .expect("compile the C provider")
            .success(),
        "the C provider should compile"
    );
    assert!(
        Command::new("ar")
            .arg("rcs")
            .arg(native.join("libgeom.a"))
            .arg(&object)
            .status()
            .expect("archive the C provider")
            .success(),
        "the C provider should archive"
    );

    let (ok, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "geom",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            "native/geom.h",
            "--provider",
            "native/libgeom.a",
            "--provider-kind",
            "static",
            "--annotations",
            "interop/geom.toml",
            "--out",
            "interop/geom.folabi.json",
        ],
    );
    assert!(
        ok,
        "binding the out-parameter header should succeed:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the out-record program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the provider's writes should reach the struct FOL passed:\n{output}"
    );
}
