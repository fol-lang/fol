//! A real expat: a kept handler found through `XML_SetUserData`, handed text.
//!
//! expat installs handlers by one call and their context by another, and a
//! handler receives `const XML_Char *`. Three overlay keys carry that shape --
//! `context_setter` on the parser's domain, `callback_context = "keeper"`, and
//! `callback_strings` -- and this lane proves them against the system's own
//! `libexpat.so` and header, staged into a package it writes itself, because
//! a shared provider's dependencies are exact paths this machine resolves.
//!
//! Run by `make test-v4-c-expat`.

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

/// The system expat: its shared library and the directory holding `expat.h`.
fn system_expat() -> Option<(PathBuf, PathBuf)> {
    let probe = Command::new("cc")
        .args(["-print-file-name=libexpat.so"])
        .output()
        .ok()?;
    let library = PathBuf::from(String::from_utf8_lossy(&probe.stdout).trim());
    if library.is_file() && Path::new("/usr/include/expat.h").is_file() {
        return Some((library, PathBuf::from("/usr/include")));
    }
    // Nix keeps the library and the headers in the package's own outputs.
    let listing = Command::new("sh")
        .args([
            "-c",
            "ls -d /nix/store/*-expat-*/lib/libexpat.so 2>/dev/null | head -1; \
             ls -d /nix/store/*-expat-*-dev/include/expat.h 2>/dev/null | head -1",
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
            // The dynamic loader is listed bare.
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
    match (compiler, temp, system_expat()) {
        (Some(compiler), Some(temp), Some((library, include))) => {
            Some((compiler, temp, library, include))
        }
        _ if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or system expat is available")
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
        // The shared provider has to be findable when the program starts.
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

/// Write the package: the system header and library beside a program whose
/// comment handler echoes what expat hands it.
fn stage(fixture: &Path, library: &Path, include: &Path) -> (PathBuf, Vec<PathBuf>) {
    let root = fixture.join("v4_c_expat");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native directory");
    std::fs::create_dir_all(root.join("src")).expect("src directory");
    for header in ["expat.h", "expat_external.h", "expat_config.h"] {
        let source = include.join(header);
        if source.is_file() {
            std::fs::copy(&source, native.join(header)).expect("copy the expat header");
        }
    }
    std::fs::copy(library, native.join("libexpat.so")).expect("copy the expat library");
    // The loader asks for the SONAME.
    let _ = std::os::unix::fs::symlink("libexpat.so", native.join("libexpat.so.1"));
    let dependencies = loader_dependencies(library);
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
             \x20   build.meta({{ name = \"v4_c_expat\", version = \"0.1.0\", description = \"expat\", license = \"MIT\" }});\n\
             \x20   build.add_dep({{ alias = \"std\", source = \"internal\", target = \"standard\" }});\n\
             \x20   var graph = build.graph();\n\
             \x20   var app = graph.add_exe({{ name = \"v4_c_expat\", root = \"src/main.fol\", fol_model = \"memo\" }});\n\
             \x20   var header = graph.file_from_root(\"native/expat.h\");\n\
             \x20   var provider = graph.file_from_root(\"native/libexpat.so\");\n\
             \x20   app.add_c_import({{\n\
             \x20       alias = \"xp\", header = header, provider = provider,\n\
             \x20       provider_kind = \"shared\",\n\
             \x20       system_headers = \"host\",\n\
             \x20       provider_dependencies = {{{listed}}},\n\
             \x20       default_error = \"infallible\",\n\
             \x20       handles = {{\n\
             \x20           XML_Parser = {{ destroy = \"XML_ParserFree\", context_setter = \"XML_SetUserData\" }},\n\
             \x20       }},\n\
             \x20       routines = {{\n\
             \x20           XML_ParserCreate = {{ pass_null = {{ \"encoding\" }}, handle = \"XML_Parser\", handle_role = \"produces\" }},\n\
             \x20           XML_ParserFree = {{ handle = \"XML_Parser\", handle_role = \"consumes\" }},\n\
             \x20           XML_SetUserData = {{ handle_borrows = {{ \"parser\" }} }},\n\
             \x20           XML_SetCommentHandler = {{\n\
             \x20               handle_borrows = {{ \"parser\" }}, callback = \"handler\",\n\
             \x20               callback_context = \"keeper\", callback_kept_by = \"parser\", callback_strings = {{ 1 }},\n\
             \x20           }},\n\
             \x20           XML_SetElementHandler = {{\n\
             \x20               handle_borrows = {{ \"parser\" }}, callback = {{ \"start\", \"end\" }},\n\
             \x20               callback_context = \"keeper\", callback_kept_by = \"parser\",\n\
             \x20               callback_strings = {{ 1 }}, callback_string_lists = {{ 2 }},\n\
             \x20           }},\n\
             \x20           XML_Parse = {{\n\
             \x20               buffer = \"s\", buffer_length = \"len\",\n\
             \x20               handle = \"XML_Parser\", handle_role = \"borrows\",\n\
             \x20           }},\n\
             \x20       }},\n\
             \x20   }});\n\
             \x20   graph.install(app);\n\
             \x20   return;\n\
             }};\n"
        ),
    )
    .expect("write build.fol");
    // `<a><!--hello from expat--></a>`, as the bytes `XML_Parse` takes.
    let document = b"<a x=\"1\" y=\"2\"><!--hello from expat--><b/></a>"
        .iter()
        .map(|byte| byte.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        root.join("src/main.fol"),
        format!(
            "use std: pkg = {{\"std\"}};\n\
             use xp: pkg = {{\"xp\"}};\n\n\
             pro[] main(): int = {{\n\
             \x20   var parser: xp::XML_Parser = xp::XML_ParserCreate();\n\
             \x20   xp::XML_SetCommentHandler([bor]parser, pro(text: str) = {{\n\
             \x20       std::io::echo_str(text);\n\
             \x20       return;\n\
             \x20   }});\n\
             \x20   xp::XML_SetElementHandler([bor]parser, pro(name: str, atts: vec[str]) = {{\n\
             \x20       std::io::echo_str(name);\n\
             \x20       std::io::echo_int(.len(atts));\n\
             \x20       return;\n\
             \x20   }}, pro(name: str) = {{\n\
             \x20       std::io::echo_str(name);\n\
             \x20       std::io::echo_int(9);\n\
             \x20       return;\n\
             \x20   }});\n\
             \x20   var doc: vec[i8] = {{{document}}};\n\
             \x20   var status: int[u32] = xp::XML_Parse([bor]parser, [bor]doc, 1);\n\
             \x20   std::io::echo_int(7);\n\
             \x20   xp::XML_ParserFree([mov]parser);\n\
             \x20   return 0;\n\
             }};\n"
        ),
    )
    .expect("write main.fol");
    (root, dependencies)
}

/// expat invokes the kept comment handler with the comment's text.
///
/// The handler was installed by one call and its context by another, and the
/// text it prints is expat's own copy of the document's comment. Nothing short
/// of the parser finding the closure through the user data FOL installed, and
/// the trampoline copying the text, prints it.
#[test]
fn expat_hands_a_kept_handler_the_comment_text() {
    let Some((compiler, temp, library, include)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or no system expat");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_expat");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let (root, _dependencies) = stage(fixture.path(), &library, &include);

    let (ok, output) = run_folc(
        &root,
        &compiler,
        &temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            "xp",
            "--target",
            "x86_64-unknown-linux-gnu",
        ],
    );
    assert!(ok, "binding real expat should succeed:\n{output}");
    assert!(
        output.contains("bound 6 routine(s)"),
        "the parser domain, its setter, both kept handlers, and the parse should bind:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the expat program should run:\n{output}");
    for (marker, what) in [
        (
            "hello from expat",
            "the comment's text should reach the kept handler",
        ),
        ("7", "the parse should return to FOL afterwards"),
    ] {
        assert!(
            output.lines().any(|line| line.trim() == marker),
            "{what}:\n{output}"
        );
    }
}
