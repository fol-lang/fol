//! A header that includes glibc's `<math.h>`.
//!
//! glibc declares every math function through a chain of `##` pastes whose
//! arguments are themselves macro calls (`__MATHCALL_VEC` -> `__SIMD_DECL` ->
//! `__CONCAT`), and defines `__extension__` as a macro whose body is only a
//! comment. A C front end that skips argument prescan or keeps that comment
//! cannot read the header at all, which blocked ffmpeg, SDL and raylib. This
//! lane builds a library whose public header includes `<math.h>`, links libm
//! into it, and runs a program that calls through it.
//!
//! Run by `make test-v4-c-math`.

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

const HEADER: &[u8] = b"#include <math.h>\ndouble wave(double x);\n";
const SOURCE: &[u8] = b"#include \"wave.h\"\ndouble wave(double x){ return cos(x); }\n";
const OVERLAY: &[u8] = b"version = 1\n\n[routine.wave]\nerror = \"infallible\"\n";
const PROGRAM: &[u8] = b"use std: pkg = {\"std\"};\n\
    use wave: pkg = {\"wave\"};\n\n\
    fun[] main(): int = {\n\
    \x20   var got: f64 = wave::wave(0.0);\n\
    \x20   var want: f64 = 1.0;\n\
    \x20   when(.eq(got, want)) {\n\
    \x20       case(true) { std::io::echo_int(7); }\n\
    \x20       * { std::io::echo_int(0); }\n\
    \x20   };\n\
    \x20   return 0;\n\
    };\n";

/// FOL reads a header that includes `<math.h>`, binds past it, and runs libm.
///
/// The printed 7 is `cos(0.0) == 1.0`, which can only appear if the header
/// was accepted, the routine bound, and the program called into libm.
#[test]
fn fol_binds_a_header_that_includes_glibc_math() {
    let Some((compiler, temp)) = require_or_skip() else {
        eprintln!("skipping: no C toolchain for the math-header lane");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_math");
    let root = fixture.path().join("v4_c_math");
    let native = root.join("native");
    for directory in [&native, &root.join("interop"), &root.join("src")] {
        std::fs::create_dir_all(directory).expect("fixture dir");
    }
    std::fs::write(native.join("wave.h"), HEADER).expect("header");
    std::fs::write(native.join("wave.c"), SOURCE).expect("source");
    std::fs::write(root.join("interop/wave.toml"), OVERLAY).expect("overlay");
    std::fs::write(root.join("src/main.fol"), PROGRAM).expect("program");

    let library = native.join("libwave.so");
    assert!(
        Command::new(&compiler)
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .args(["native/wave.c", "-lm"])
            .current_dir(&root)
            .status()
            .expect("compile the math library")
            .success(),
        "the math library should compile"
    );

    let dependencies: Vec<String> = loader_dependencies(&library)
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    assert!(
        dependencies.iter().any(|path| path.contains("libm.so")),
        "the library should need libm: {dependencies:?}"
    );
    let listed = dependencies
        .iter()
        .map(|path| format!("\"{path}\""))
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        root.join("build.fol"),
        format!(
            "pro[] build(): non = {{\n\
             \x20   var build = .build();\n\
             \x20   build.meta({{ name = \"v4_c_math\", version = \"0.1.0\", description = \"glibc math header\", license = \"MIT\" }});\n\
             \x20   build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
             \x20   var graph = build.graph();\n\
             \x20   var app = graph.add_exe({{ name = \"v4_c_math\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
             \x20   var header = graph.file_from_root(\"native/wave.h\");\n\
             \x20   var provider = graph.file_from_root(\"native/libwave.so\");\n\
             \x20   var overlay = graph.file_from_root(\"interop/wave.toml\");\n\
             \x20   app.add_c_import({{ alias = \"wave\", header = header, provider = provider, provider_kind = \"shared\", annotations = overlay, system_headers = \"host\", provider_dependencies = {{{listed}}} }});\n\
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
        "wave",
        "--target",
        "x86_64-unknown-linux-gnu",
        "--header",
        "native/wave.h",
        "--provider",
        "native/libwave.so",
        "--provider-kind",
        "shared",
        "--annotations",
        "interop/wave.toml",
        "--out",
        "interop/wave.folabi.json",
        "--host-system-headers",
    ];
    for path in &dependencies {
        bind.push("--provider-dependency");
        bind.push(path);
    }
    let (ok, output) = run_folc(&root, &compiler, &temp, &bind);
    assert!(ok, "a header including <math.h> should bind:\n{output}");
    assert!(
        output.contains("bound 1 routine"),
        "wave should bind:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the math program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "cos(0.0) should reach FOL as 1.0:\n{output}"
    );
}
