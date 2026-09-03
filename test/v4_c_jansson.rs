//! A fourth real library: jansson, whose `json_t` is a complete struct used as
//! an opaque ref-counted handle.
//!
//! Two shapes the first three libraries did not have meet here. jansson's
//! symbols are version-tagged (`json_object@@JANSSON_4`), so an unversioned
//! reference has to bind the default version; and `json_t` is a *complete*
//! struct -- `{ json_type type; volatile size_t refcount; }` -- that the
//! library never lets a caller dereference, so FOL keeps it opaque rather than
//! projecting a `volatile` field it cannot model. This lane binds the system
//! `libjansson.so` and runs a program that makes a value, reads it, frees it.
//!
//! Run by `make test-v4-c-jansson`.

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

/// The system jansson: its shared library and the directory holding the header.
fn system_jansson() -> Option<(PathBuf, PathBuf)> {
    if Path::new("/usr/include/jansson.h").is_file() {
        if let Ok(out) = Command::new("cc")
            .args(["-print-file-name=libjansson.so"])
            .output()
        {
            let library = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if library.is_file() {
                return Some((library, PathBuf::from("/usr/include")));
            }
        }
    }
    let listing = Command::new("sh")
        .args([
            "-c",
            "ls -d /nix/store/*-jansson-*/lib/libjansson.so 2>/dev/null | head -1; \
             ls -d /nix/store/*-jansson-*-dev/include/jansson.h 2>/dev/null | head -1",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&listing.stdout);
    let mut lines = text.lines();
    let library = PathBuf::from(lines.next()?.trim());
    let header = PathBuf::from(lines.next()?.trim());
    let include = header.parent()?.to_path_buf();
    (library.is_file() && header.is_file()).then_some((library, include))
}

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

fn require_or_skip() -> Option<(String, PathBuf, PathBuf, PathBuf)> {
    let compiler = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| which("gcc"))
        .or_else(|| which("cc"));
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .canonicalize()
        .ok();
    match (compiler, temp, system_jansson()) {
        (Some(compiler), Some(temp), Some((library, include))) => {
            Some((compiler, temp, library, include))
        }
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or system jansson is available")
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

const OVERLAY: &str = r#"version = 1

[handle.json_t]
destroy = "json_delete"

[routine.json_integer]
error = "infallible"
handle = "json_t"
handle_role = "produces"

[routine.json_integer_value]
error = "infallible"
handle = "json_t"
handle_role = "borrows"

[routine.json_delete]
error = "infallible"
handle = "json_t"
handle_role = "consumes"
"#;

const PROGRAM: &[u8] = b"use std: pkg = {\"std\"};\n\
    use js: pkg = {\"js\"};\n\n\
    fun[] main(): int = {\n\
    \x20   var node: js::json_t = js::json_integer(42);\n\
    \x20   var got: int[64] = js::json_integer_value([bor]node);\n\
    \x20   var want: int[64] = 42;\n\
    \x20   when(.eq(got, want)) {\n\
    \x20       case(true) { std::io::echo_int(7); }\n\
    \x20       * { std::io::echo_int(0); }\n\
    \x20   };\n\
    \x20   js::json_delete([mov]node);\n\
    \x20   return 0;\n\
    };\n";

/// FOL makes a JSON integer, reads it back, and frees it.
///
/// The printed 7 stands for the value read back being 42, which can only appear
/// if `json_t` bound as an opaque handle over a versioned symbol and the
/// linked program actually called into jansson.
#[test]
fn fol_uses_a_json_value_through_an_opaque_handle() {
    let Some((compiler, temp, library, include)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain or no system jansson");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_jansson");
    let root = fixture.path().join("v4_c_jansson");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native dir");
    std::fs::create_dir_all(root.join("interop")).expect("interop dir");
    std::fs::create_dir_all(root.join("src")).expect("src dir");
    for header in ["jansson.h", "jansson_config.h"] {
        let source = include.join(header);
        if source.is_file() {
            std::fs::copy(&source, native.join(header)).expect("copy the jansson header");
        }
    }
    std::fs::copy(&library, native.join("libjansson.so")).expect("copy the jansson library");
    let _ = std::os::unix::fs::symlink("libjansson.so", native.join("libjansson.so.4"));
    std::fs::write(root.join("interop/js.toml"), OVERLAY).expect("overlay");
    std::fs::write(root.join("src/main.fol"), PROGRAM).expect("program");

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
             \x20   build.meta({{ name = \"v4_c_jansson\", version = \"0.1.0\", description = \"jansson\", license = \"MIT\" }});\n\
             \x20   build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
             \x20   var graph = build.graph();\n\
             \x20   var app = graph.add_exe({{ name = \"v4_c_jansson\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
             \x20   var header = graph.file_from_root(\"native/jansson.h\");\n\
             \x20   var provider = graph.file_from_root(\"native/libjansson.so\");\n\
             \x20   var overlay = graph.file_from_root(\"interop/js.toml\");\n\
             \x20   app.add_c_import({{ alias = \"js\", header = header, provider = provider, provider_kind = \"shared\", annotations = overlay, system_headers = \"host\", provider_dependencies = {{{listed}}} }});\n\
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
        "js",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--header",
        "native/jansson.h",
        "--provider",
        "native/libjansson.so",
        "--provider-kind",
        "shared",
        "--annotations",
        "interop/js.toml",
        "--out",
        "interop/js.folabi.json",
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
    assert!(ok, "binding real jansson should succeed:\n{output}");
    assert!(
        output.contains("bound 3 routine(s)"),
        "the produce, borrow, and consume of the json_t handle should bind:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the jansson program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the value read back should be 42, through the opaque handle:\n{output}"
    );
}
