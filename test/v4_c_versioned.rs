//! A shared library whose symbols carry a version tag.
//!
//! Most production shared objects export versioned symbols -- `add@@LIB_1`
//! rather than `add` -- because they were built with a version script (glibc
//! and anything using one do this). An unversioned reference binds to the
//! default version, exactly as the dynamic linker resolves it. This lane
//! builds such a library at test time and proves FOL binds and runs it.
//!
//! Run by `make test-v4-c-versioned`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn store_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/library")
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

/// What the loader resolves the library's `DT_NEEDED` entries to.
fn loader_dependencies(library: &Path) -> Vec<PathBuf> {
    let Ok(output) = Command::new("ldd").arg(library).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if let Some((_, rest)) = line.split_once("=> ") {
                return rest.split_whitespace().next().map(PathBuf::from);
            }
            line.starts_with('/')
                .then(|| line.split_whitespace().next().map(PathBuf::from))
                .flatten()
        })
        .filter(|path| path.is_file())
        .collect()
}

fn run_folc(root: &Path, compiler: &str, temp: &Path, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
    command
        .current_dir(root)
        .env("FOL_INTEROP_GCC", compiler)
        .env("FOL_INTEROP_TEMP", temp)
        .env("LD_LIBRARY_PATH", root.join("native"))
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

const HEADER: &[u8] = b"#include <stdint.h>\nint32_t versioned_add(int32_t a, int32_t b);\n";
const SOURCE: &[u8] =
    b"#include \"adder.h\"\nint32_t versioned_add(int32_t a, int32_t b){ return a + b; }\n";
const MAP: &[u8] = b"ADDER_1 {\n    global: versioned_add;\n    local: *;\n};\n";
const OVERLAY: &[u8] = b"version = 1\n\n[routine.versioned_add]\nerror = \"infallible\"\n";
const PROGRAM: &[u8] = b"use std: pkg = {\"std\"};\n\
    use add: pkg = {\"add\"};\n\n\
    fun[] main(): int = {\n\
    \x20   var got: int[32] = add::versioned_add(20, 22);\n\
    \x20   var want: int[32] = 42;\n\
    \x20   when(.eq(got, want)) {\n\
    \x20       case(true) { std::io::echo_int(7); }\n\
    \x20       * { std::io::echo_int(0); }\n\
    \x20   };\n\
    \x20   return 0;\n\
    };\n";

/// FOL binds and runs a version-scripted shared library.
///
/// The printed 7 is `20 + 22`, which can only appear if `versioned_add@@ADDER_1`
/// resolved from an unversioned reference and the linked program ran it.
#[test]
fn fol_binds_a_version_scripted_shared_library() {
    let Some((compiler, temp)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain for the versioned-symbol lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_versioned");
    let root = fixture.path().join("v4_c_versioned");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("interop")).expect("interop dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");
    std::fs::write(native.join("adder.h"), HEADER).expect("header");
    std::fs::write(native.join("adder.c"), SOURCE).expect("source");
    std::fs::write(native.join("adder.map"), MAP).expect("version script");
    std::fs::write(root.join("interop/adder.toml"), OVERLAY).expect("overlay");
    std::fs::write(root.join("src/main.fol"), PROGRAM).expect("program");

    let library = native.join("libadder.so");
    assert!(
        Command::new(&compiler)
            .args(["-shared", "-fPIC"])
            .arg("-Wl,--version-script=native/adder.map")
            .arg("-o")
            .arg(&library)
            .arg("native/adder.c")
            .current_dir(&root)
            .status()
            .expect("compile the versioned library")
            .success(),
        "the versioned library should compile"
    );

    let dependencies = loader_dependencies(&library);
    let listed = dependencies
        .iter()
        .map(|path| format!("\"{}\"", path.display()))
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        root.join("build.fol"),
        format!(
            "pro[] build(): non = {{\n\
             \x20   var build = .build();\n\
             \x20   build.meta({{ name = \"v4_c_versioned\", version = \"0.1.0\", description = \"versioned symbols\", license = \"MIT\" }});\n\
             \x20   build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
             \x20   var graph = build.graph();\n\
             \x20   var app = graph.add_exe({{ name = \"v4_c_versioned\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
             \x20   var header = graph.file_from_root(\"native/adder.h\");\n\
             \x20   var provider = graph.file_from_root(\"native/libadder.so\");\n\
             \x20   var overlay = graph.file_from_root(\"interop/adder.toml\");\n\
             \x20   app.add_c_import({{ alias = \"add\", header = header, provider = provider, provider_kind = \"shared\", annotations = overlay, system_headers = \"host\", provider_dependencies = {{{listed}}} }});\n\
             \x20   graph.install(app);\n\
             \x20   return;\n\
             }};\n"
        ),
    )
    .expect("build.fol");

    let mut bind = vec![
        "tool",
        "bind",
        "c",
        "--alias",
        "add",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--header",
        "native/adder.h",
        "--provider",
        "native/libadder.so",
        "--provider-kind",
        "shared",
        "--annotations",
        "interop/adder.toml",
        "--out",
        "interop/add.folabi.json",
        "--host-system-headers",
    ];
    let listed: Vec<String> = dependencies
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    for path in &listed {
        bind.push("--provider-dependency");
        bind.push(path);
    }
    let (ok, output) = run_folc(&root, &compiler, &temp, &bind);
    assert!(
        ok,
        "binding a versioned shared library should succeed:\n{output}"
    );
    assert!(
        output.contains("bound 1 routine"),
        "the versioned routine should bind:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the versioned-symbol program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "20 + 22 should reach FOL through the default-versioned symbol:\n{output}"
    );
}
