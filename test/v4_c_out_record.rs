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

/// Copy an example, build its static provider `native/<stem>.c`, bind it under
/// the alias `<stem>`, and run it. Returns the run's success and output.
fn build_bind_and_run(example: &str, stem: &str) -> Option<(bool, String)> {
    let Some((compiler, temp)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain for the out-record slice");
        return None;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_out_record");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = fixture.path().join(example);
    copy_tree(&repo_root().join("examples").join(example), &root);

    let native = root.join("native");
    let object = native.join(format!("{stem}.o"));
    assert!(
        Command::new(&compiler)
            .args(["-c", "-o"])
            .arg(&object)
            .arg(native.join(format!("{stem}.c")))
            .status()
            .expect("compile the C provider")
            .success(),
        "the C provider should compile"
    );
    assert!(
        Command::new("ar")
            .arg("rcs")
            .arg(native.join(format!("lib{stem}.a")))
            .arg(&object)
            .status()
            .expect("archive the C provider")
            .success(),
        "the C provider should archive"
    );

    let (header, provider, overlay, manifest) = (
        format!("native/{stem}.h"),
        format!("native/lib{stem}.a"),
        format!("interop/{stem}.toml"),
        format!("interop/{stem}.folabi.json"),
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
            stem,
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            &header,
            "--provider",
            &provider,
            "--provider-kind",
            "static",
            "--annotations",
            &overlay,
            "--out",
            &manifest,
        ],
    );
    assert!(ok, "binding '{example}' should succeed:\n{output}");
    Some(run_folc(&root, &compiler, &temp, &["code", "run"]))
}

/// The provider writes both fields of the caller's `Point`, and FOL reads them
/// back. The printed 7 stands for `x + y == 16`, which is `4 + 4*3`: it can
/// only appear if the provider's writes reached the struct FOL passed.
#[test]
fn a_provider_fills_a_struct_fol_owns() {
    let Some((ok, output)) = build_bind_and_run("v4_c_out_record", "geom") else {
        return;
    };
    assert!(ok, "the out-record program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the provider's writes should reach the struct FOL passed:\n{output}"
    );
}

/// A top-level union behind a pointer, SDL_Event's shape: FOL owns the event,
/// the provider queues and fills it, and FOL reads its tag. The printed 7
/// needs both events' tags read back in the order the provider queued them,
/// through a record whose only named field is the tag.
#[test]
fn a_provider_fills_a_tagged_union_fol_owns() {
    let Some((ok, output)) = build_bind_and_run("v4_c_union_event", "ev") else {
        return;
    };
    assert!(ok, "the union-event program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the provider's writes should reach the union FOL passed:\n{output}"
    );
}

/// libsodium's hash-state shape: a state declared under `#pragma pack(1)` and
/// raised to `aligned(64)`, built with an empty initializer and handed to a
/// provider that refuses any address not 64-byte aligned. The printed 7 needs
/// the init accepted and both updates folded into the state.
#[test]
fn a_state_aligned_past_its_fields_reaches_the_provider_aligned() {
    let Some((ok, output)) = build_bind_and_run("v4_c_aligned_state", "digest") else {
        return;
    };
    assert!(ok, "the aligned-state program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the provider should accept FOL's state as 64-byte aligned:\n{output}"
    );
}

/// A derived record passed where C declares its base (B68), libuv's
/// `uv_close(uv_handle_t *)` handed a timer. The bind checks the square begins
/// with every field of the shape; the printed 7 needs C to have read the
/// square's area through the base.
#[test]
fn a_derived_record_is_accepted_where_its_base_is_declared() {
    let Some((ok, output)) = build_bind_and_run("v4_c_record_upcast", "shape") else {
        return;
    };
    assert!(ok, "the upcast program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "C should read the derived record through its base:\n{output}"
    );
}
