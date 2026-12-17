//! M6: the scalar C import vertical slice, proven by running the program.
//!
//! Every test here builds the real C provider, runs the real
//! PARC -> LINC -> GERC pipeline through auto-bind or `fol tool bind c`,
//! compiles a FOL program that calls the result, and runs it.
//!
//! Run by `make test-v4-c-import`.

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

fn interop_environment() -> Option<(String, PathBuf)> {
    let compiler = std::env::var_os("FOL_INTEROP_GCC")
        .and_then(|value| value.to_str().map(str::to_string))
        .or_else(|| {
            ["gcc", "cc"].into_iter().find_map(|candidate| {
                Command::new(candidate)
                    .arg("--version")
                    .output()
                    .is_ok_and(|out| out.status.success())
                    .then(|| which(candidate))
                    .flatten()
            })
        })?;
    let temp = std::env::var_os("FOL_INTEROP_TEMP")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let temp = temp.canonicalize().ok()?;
    Some((compiler, temp))
}

fn which(program: &str) -> Option<String> {
    let output = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {program}"))
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|path| !path.is_empty())
}

fn require_or_skip() -> Option<(String, PathBuf)> {
    match interop_environment() {
        Some(environment) => Some(environment),
        None if std::env::var_os("FOL_H7_REQUIRED").is_some() => {
            panic!("FOL_H7_REQUIRED is set but no C toolchain or probe directory is available")
        }
        None => None,
    }
}

fn folc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_folc"))
}

fn stage_example() -> PathBuf {
    static NEXT_STAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "fol-v4-c-import-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos(),
        NEXT_STAGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let source = repo_root().join("examples/v4_c_import_scalar");
    copy_tree(&source, &root);
    root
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

fn build_provider(root: &Path, compiler: &str) {
    let native = root.join("native");
    let object = native.join("c_math.o");
    let status = Command::new(compiler)
        .arg("-c")
        .arg("-o")
        .arg(&object)
        .arg(native.join("c_math.c"))
        .status()
        .expect("compile the C provider");
    assert!(status.success(), "the C provider should compile");
    let status = Command::new("ar")
        .arg("rcs")
        .arg(native.join("libc_math.a"))
        .arg(&object)
        .status()
        .expect("archive the C provider");
    assert!(status.success(), "the C provider should archive");
}

fn run_folc(root: &Path, compiler: &str, temp: &Path, args: &[&str]) -> (bool, String) {
    let mut command = Command::new(folc());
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

fn bind(root: &Path, compiler: &str, temp: &Path) -> (bool, String) {
    run_folc(
        root,
        compiler,
        temp,
        &["tool", "bind", "c", "--target", "x86_64-unknown-linux-gnu"],
    )
}

fn write_scalar_build(root: &Path, routines_body: &str) {
    let build = format!(
        r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{
        name = "v4_c_import_scalar", version = "0.1.0", kind = "exe",
        description = "FOL calls a checked C scalar library",
        license = "MIT",
    }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var app = graph.add_exe({{
        name = "v4_c_import_scalar", root = "src/main.fol",
        fol_model = "memo", target = target, optimize = optimize,
    }});
    var header = graph.file_from_root("native/c_math.h");
    var provider = graph.file_from_root("native/libc_math.a");
    app.add_c_import({{
        alias = "c_math",
        header = header,
        provider = provider,
        provider_kind = "static",
        routines = {{
            {routines_body}
        }},
    }});
    graph.install(app);
    graph.add_run(app);
    return;
}};
"#
    );
    std::fs::write(root.join("build.fol"), build).expect("build.fol writable");
}

#[test]
fn fol_calls_a_checked_c_scalar_library_and_observes_both_outcomes() {
    let Some((compiler, _temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    // Zero manual `fol tool bind c` and zero FOL_INTEROP_* env vars: auto-bind
    // resolves gcc/clang from PATH and writes `.fol/abi/c_math.folabi.json`.
    let output = Command::new(folc())
        .current_dir(&root)
        .env_remove("FOL_INTEROP_GCC")
        .env_remove("FOL_INTEROP_TEMP")
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .output()
        .expect("folc should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(
        output.status.success(),
        "the importing package should auto-bind and build:\n{text}"
    );
    assert!(
        root.join(".fol/abi/c_math.folabi.json").is_file(),
        "auto-bind should write .fol/abi/c_math.folabi.json"
    );

    let binary = root.join(".fol/install/bin/v4_c_import_scalar");
    let output = Command::new(&binary).output().expect("run the program");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "the program should run: {stdout}");
    assert!(
        stdout.contains("add_one(41) = 42"),
        "an infallible import should return its value; got:\n{stdout}"
    );
    assert!(
        stdout.contains("checked_div(42, 7) = 6"),
        "a status import's success should reach FOL as a value; got:\n{stdout}"
    );
    assert!(
        stdout.contains("checked_div(42, 0) reported failure"),
        "a status import's failure must reach FOL as a failure; got:\n{stdout}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn swapping_the_provider_after_binding_is_refused_when_frozen_and_refreshed_otherwise() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "the initial bind should succeed:\n{text}");
    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(ok, "the package should build before the swap:\n{text}");

    let source = root.join("native/c_math.c");
    let original = std::fs::read_to_string(&source).expect("readable provider source");
    std::fs::write(&source, original.replace("+ 1", "+ 2")).expect("writable provider source");
    build_provider(&root, &compiler);

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        !ok,
        "a swapped provider must be refused under --frozen-abi:\n{text}"
    );
    assert!(
        text.contains("provider") && text.contains("was bound"),
        "the refusal should name the provider; got:\n{text}"
    );

    // Without --frozen-abi, building refreshes `.fol/abi/` automatically.
    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert!(ok, "auto-refresh should rebuild cleanly:\n{text}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn editing_the_header_after_binding_is_refused_when_frozen() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "the initial bind should succeed:\n{text}");

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        ok,
        "the package should build before the header changes:\n{text}"
    );

    let header = root.join("native/c_math.h");
    let original = std::fs::read_to_string(&header).expect("readable header");
    std::fs::write(&header, format!("{original}\n/* edited after binding */\n"))
        .expect("writable header");

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        !ok,
        "building against a header edited after the bind must be refused under --frozen-abi:\n{text}"
    );
    assert!(
        text.contains("has changed since C import 'c_math' was bound"),
        "the refusal should say what went stale; got:\n{text}"
    );
    assert!(
        text.contains("bind c"),
        "the refusal should name the command that fixes it; got:\n{text}"
    );

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "re-binding should succeed:\n{text}");
    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        ok,
        "the package should build again after re-binding:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn editing_the_inline_contract_after_binding_is_refused_when_frozen() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "the initial bind should succeed:\n{text}");

    let build_path = root.join("build.fol");
    let original = std::fs::read_to_string(&build_path).expect("readable build.fol");
    std::fs::write(
        &build_path,
        original.replace("fol_name = \"add_one\"", "fol_name = \"add_one_v2\""),
    )
    .expect("writable build.fol");

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        !ok,
        "an edited build.fol contract must be refused under --frozen-abi:\n{text}"
    );
    assert!(
        text.contains("build.fol contract") && text.contains("was bound"),
        "the refusal should name the build.fol contract; got:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unselected_unsupported_declaration_does_not_break_the_build() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let header = root.join("native/c_math.h");
    let text = std::fs::read_to_string(&header).expect("the header should be readable");
    let guard = text
        .rfind("#endif")
        .expect("the header should have an include guard");
    let mut widened = text.clone();
    widened.insert_str(guard, "int c_math_log(const char *fmt, ...);\n");
    std::fs::write(&header, &widened).expect("the header should be writable");

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(
        ok,
        "binding must ignore a declaration the contract does not name:\n{text}"
    );

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert!(
        ok,
        "the build must select the same closure the bind did, not rescan the \
         whole header:\n{text}"
    );

    let binary = root.join(".fol/install/bin/v4_c_import_scalar");
    let output = Command::new(&binary).output().expect("run the program");
    assert!(
        output.status.success(),
        "the program should still run:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("add_one(41) = 42"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn compiling_without_a_checked_manifest_when_frozen_names_the_command_that_writes_one() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "check", "--frozen-abi"]);
    assert!(
        !ok,
        "a missing manifest under --frozen-abi must fail the check:\n{text}"
    );
    assert!(
        text.contains("has no checked manifest"),
        "the diagnostic should say the manifest is missing; got:\n{text}"
    );
    assert!(
        text.contains("fol tool bind c"),
        "the diagnostic should name the command that writes one; got:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_hand_edited_manifest_is_refused_when_frozen() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{text}");

    let manifest_path = root.join(".fol/abi/c_math.folabi.json");
    let manifest = std::fs::read_to_string(&manifest_path).expect("read the manifest");
    std::fs::write(
        &manifest_path,
        manifest.replace("\"add_one\"", "\"add_two\""),
    )
    .expect("write the edited manifest");

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "check", "--frozen-abi"]);
    assert!(
        !ok,
        "an edited manifest must fail under --frozen-abi:\n{text}"
    );
    assert!(
        text.contains("fingerprint"),
        "the diagnostic should report the fingerprint mismatch; got:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_guessed_error_convention_is_refused_by_name() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    for convention in ["errno", "sentinel", "unwind", "longjmp"] {
        write_scalar_build(
            &root,
            &format!("c_math_add_one = {{ error = \"{convention}\" }},"),
        );

        let (ok, text) = bind(&root, &compiler, &temp);
        assert!(!ok, "'{convention}' must be refused:\n{text}");
        assert!(
            text.contains(convention),
            "the diagnostic should name '{convention}'; got:\n{text}"
        );
        assert!(
            text.contains("rejected"),
            "the diagnostic should say the convention is rejected; got:\n{text}"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_overlay_naming_an_absent_declaration_is_refused() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    write_scalar_build(
        &root,
        "c_math_add_one = { error = \"infallible\" },\n            c_math_absent = { error = \"infallible\" },",
    );

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(!ok, "a phantom selection must be refused:\n{text}");
    assert!(
        text.contains("c_math_absent") && text.contains("do not declare"),
        "the diagnostic should name the absent symbol; got:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_unselected_declaration_does_not_become_callable() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    write_scalar_build(
        &root,
        "c_math_add_one = { fol_name = \"add_one\", error = \"infallible\" },",
    );

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "check"]);
    assert!(
        !ok,
        "calling an unselected declaration must not resolve:\n{text}"
    );
    assert!(
        text.contains("checked_div"),
        "the diagnostic should name the unresolved routine; got:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_c_enum_crosses_at_its_measured_width() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    std::fs::write(
        root.join("native/c_math.h"),
        b"#ifndef C_MATH_H\n#define C_MATH_H\n\
          enum shade { SHADE_DIM = 3, SHADE_BRIGHT = 9 };\n\
          int c_math_level(enum shade s);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        root.join("native/c_math.c"),
        b"#include \"c_math.h\"\nint c_math_level(enum shade s) { return (int)s * 2; }\n",
    )
    .expect("provider writable");
    write_scalar_build(
        &root,
        "c_math_level = { fol_name = \"level\", error = \"infallible\" },",
    );
    std::fs::write(
        root.join("src/main.fol"),
        b"use std: pkg = {\"std\"};\nuse cm: pkg = {\"c_math\"};\n\n\
          pro[] main(): int = {\n\
          \x20   var bright: u32 = 9;\n\
          \x20   var got: int[32] = cm::level(bright);\n\
          \x20   var expected: int[32] = 18;\n\
          \x20   var marker: int = 0;\n\
          \x20   when(.eq(got, expected)) {\n\
          \x20       case(true) { marker = 7; }\n\
          \x20       * { marker = 1; }\n\
          \x20   };\n\
          \x20   var shown: int = std::io::echo_int(marker);\n\
          \x20   return 0;\n};\n",
    )
    .expect("source writable");
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "an enum parameter should bind:\n{text}");

    let manifest = std::fs::read_to_string(root.join(".fol/abi/c_math.folabi.json"))
        .expect("manifest readable");
    assert!(
        manifest.contains("\"scalar\":\"u32\""),
        "the enum should record its measured storage:\n{manifest}"
    );

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert!(ok, "the importing package should build:\n{text}");

    let binary = root.join(".fol/install/bin/v4_c_import_scalar");
    let output = Command::new(&binary).output().expect("run the program");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "the program should run:\n{stdout}");
    assert!(stdout.contains('7'), "the enum call went wrong:\n{stdout}");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_c_record_crosses_inbound_and_survives_the_call() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    std::fs::write(
        root.join("native/c_math.h"),
        b"#ifndef C_MATH_H\n#define C_MATH_H\n\
          struct point { int zulu; int alpha; };\n\
          int c_math_area(struct point p);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        root.join("native/c_math.c"),
        b"#include \"c_math.h\"\nint c_math_area(struct point p) { return p.zulu * 100 + p.alpha; }\n",
    )
    .expect("provider writable");
    write_scalar_build(
        &root,
        "c_math_area = { fol_name = \"area\", error = \"infallible\" },",
    );
    std::fs::write(
        root.join("src/main.fol"),
        b"use std: pkg = {\"std\"};\nuse cm: pkg = {\"c_math\"};\n\n\
          pro[] main(): int = {\n\
          \x20   var p: cm::point = { zulu = 6, alpha = 7 };\n\
          \x20   var area: int[32] = cm::area(p);\n\
          \x20   var back: int[32] = p.zulu;\n\
          \x20   var expected: int[32] = 607;\n\
          \x20   var six: int[32] = 6;\n\
          \x20   var marker: int = 0;\n\
          \x20   when(.eq(area, expected)) {\n\
          \x20       case(true) {\n\
          \x20           when(.eq(back, six)) {\n\
          \x20               case(true) { marker = 7; }\n\
          \x20               * { marker = 2; }\n\
          \x20           };\n\
          \x20       }\n\
          \x20       * { marker = 1; }\n\
          \x20   };\n\
          \x20   var shown: int = std::io::echo_int(marker);\n\
          \x20   return 0;\n};\n",
    )
    .expect("source writable");
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(ok, "a record parameter should bind:\n{text}");

    let manifest = std::fs::read_to_string(root.join(".fol/abi/c_math.folabi.json"))
        .expect("manifest readable");
    assert!(
        manifest.contains("\"kind\":\"record\"") && manifest.contains("\"name\":\"point\""),
        "the manifest should record the struct and its fields:\n{manifest}"
    );

    let (ok, text) = run_folc(&root, &compiler, &temp, &["code", "build"]);
    assert!(ok, "the importing package should build:\n{text}");

    let binary = root.join(".fol/install/bin/v4_c_import_scalar");
    let output = Command::new(&binary).output().expect("run the program");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "the program should run:\n{stdout}");
    assert!(
        stdout.contains('7'),
        "the record did not cross intact:\n{stdout}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn pure_test_target_does_not_inherit_sibling_executable_c_imports() {
    let Some((compiler, _temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    std::fs::create_dir_all(root.join("tests")).expect("tests dir");
    std::fs::write(
        root.join("native/c_math.h"),
        b"#ifndef C_MATH_H\n#define C_MATH_H\n\
          struct point { int zulu; int alpha; };\n\
          int c_math_area(struct point p);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        root.join("native/c_math.c"),
        b"#include \"c_math.h\"\nint c_math_area(struct point p) { return p.zulu * 100 + p.alpha; }\n",
    )
    .expect("provider writable");
    std::fs::write(
        root.join("src/main.fol"),
        b"use cm: pkg = {\"c_math\"};\n\
          pro[] main(): int = {\n\
          \x20   var p: cm::point = { zulu = 6, alpha = 7 };\n\
          \x20   var _area: int[32] = cm::area(p);\n\
          \x20   return 0;\n};\n",
    )
    .expect("main.fol writable");
    std::fs::write(
        root.join("tests/unit.fol"),
        b"pro[] main(): int = {\n    return 0;\n};\n",
    )
    .expect("tests/unit.fol writable");
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "v4_c_import_scalar", version = "0.1.0", kind = "exe" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var app = graph.add_exe({
        name = "v4_c_import_scalar", root = "src/main.fol",
        fol_model = "memo", target = target, optimize = optimize,
    });
    app.add_c_import({
        alias = "c_math",
        header = graph.file_from_root("native/c_math.h"),
        provider = graph.file_from_root("native/libc_math.a"),
        provider_kind = "static",
        default_error = "infallible",
        routines = {
            c_math_area = { fol_name = "area" },
        },
    });
    var unit = graph.add_test({
        name = "unit", root = "tests/unit.fol",
        fol_model = "memo", target = target, optimize = optimize,
    });
    graph.install(app);
    return;
};
"#,
    )
    .expect("build.fol writable");
    build_provider(&root, &compiler);

    let output = Command::new(folc())
        .current_dir(&root)
        .env_remove("FOL_INTEROP_GCC")
        .env_remove("FOL_INTEROP_TEMP")
        .env("FOL_PACKAGE_STORE_ROOT", store_root())
        .args(["code", "test"])
        .output()
        .expect("folc code test should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(
        output.status.success(),
        "a pure add_test target alongside a C-struct-importing exe must pass `fol code test`:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_self_referential_record_crosses_by_tokenizing_its_back_pointer() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the interop lane");
        return;
    };
    let root = stage_example();
    std::fs::write(
        root.join("native/c_math.h"),
        b"#ifndef C_MATH_H\n#define C_MATH_H\n\
          struct node { int value; struct node *next; };\n\
          int c_math_chain(struct node n);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        root.join("native/c_math.c"),
        b"#include \"c_math.h\"\nint c_math_chain(struct node n) { return n.value; }\n",
    )
    .expect("provider writable");
    write_scalar_build(
        &root,
        "c_math_chain = { fol_name = \"chain\", error = \"infallible\" },",
    );
    build_provider(&root, &compiler);

    let (ok, text) = bind(&root, &compiler, &temp);
    assert!(
        ok,
        "a self-referential record should cross by tokenizing its pointer:\n{text}"
    );
    assert!(
        text.contains("bound 1 routine"),
        "the routine taking the node should bind:\n{text}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_compiler_is_recorded_by_content() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the import slice");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{output}");

    let manifest = std::fs::read_to_string(root.join(".fol/abi/c_math.folabi.json"))
        .expect("the manifest should be written");
    let digest = manifest
        .split("\"compiler_digest\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the compiler digest should be recorded");
    assert!(
        digest.len() >= 16 && digest.chars().all(|c| c.is_ascii_hexdigit()),
        "the digest should be a content hash, got {digest:?}"
    );
    let canonical_compiler = std::fs::canonicalize(&compiler)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| compiler.clone());
    assert!(
        manifest.contains(&canonical_compiler)
            && !manifest.contains(&format!("\"{canonical_compiler}\",\"{digest}\"")),
        "the path and the digest are separate facts:\n{manifest}"
    );
}

#[test]
fn an_edited_include_is_reported_as_staleness() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the import slice");
        return;
    };
    let root = stage_example();
    build_provider(&root, &compiler);

    let header = root.join("native/c_math.h");
    let text = std::fs::read_to_string(&header).expect("c_math.h readable");
    let moved = text
        .lines()
        .find(|line| line.trim_end().ends_with(");") && line.contains('('))
        .unwrap_or_else(|| panic!("the fixture header declares no routine to move:\n{text}"))
        .to_string();
    std::fs::write(
        root.join("native/shapes.h"),
        format!(
            "#ifndef FOL_SHAPES_H\n#define FOL_SHAPES_H\n#include <stdint.h>\n#include <stddef.h>\n{moved}\n#endif\n"
        ),
    )
    .expect("shapes.h writable");
    std::fs::write(&header, text.replace(&moved, "#include \"shapes.h\""))
        .expect("c_math.h writable");

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding a split header should succeed:\n{output}");
    let manifest = std::fs::read_to_string(root.join(".fol/abi/c_math.folabi.json"))
        .expect("the manifest should be written");
    assert!(
        manifest.contains("native/shapes.h"),
        "the included header should be recorded:\n{manifest}"
    );

    let shapes = root.join("native/shapes.h");
    let text = std::fs::read_to_string(&shapes).expect("shapes.h readable");
    std::fs::write(&shapes, format!("{text}\n/* edited */\n")).expect("shapes.h rewritable");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "build", "--frozen-abi"]);
    assert!(
        !ok,
        "an edited include should be refused under --frozen-abi:\n{output}"
    );
    assert!(
        output.contains("included header") && output.contains("native/shapes.h"),
        "the changed include should be named:\n{output}"
    );
}

#[test]
fn hostile_headers_are_refused_by_name_and_never_panic() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the import slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_import_fuzz");

    let cases: &[(&str, &str, &str, Option<&str>)] = &[
        (
            "anonymous_member",
            "struct outer { struct { int x; int y; }; int z; };\nint probe(struct outer o);",
            "int probe(struct outer o) { return o.x + o.z; }",
            Some("anonymous struct member"),
        ),
        (
            "nested_record",
            "struct inner { int a; };\nstruct outer2 { struct inner i; };\nint probe(struct outer2 v);",
            "int probe(struct outer2 v) { return v.i.a; }",
            None,
        ),
        (
            "union_param",
            "union u { int i; float f; };\nint probe(union u v);",
            "int probe(union u v) { return v.i; }",
            Some("is a union"),
        ),
        (
            "function_pointer_param",
            "int probe(int (*f)(int));",
            "int probe(int (*f)(int)) { return f(1); }",
            Some("function pointer"),
        ),
        (
            "self_referential",
            "struct node { struct node *next; int v; };\nint probe(const struct node *n);",
            "int probe(const struct node *n) { return n->v; }",
            None,
        ),
        (
            "variadic",
            "int probe(int count, ...);",
            "int probe(int count, ...) { return count; }",
            Some("variadic"),
        ),
        (
            "long_double",
            "long double probe(long double v);",
            "long double probe(long double v) { return v; }",
            Some("long double"),
        ),
        (
            "bitfield",
            "struct b { unsigned a : 3; unsigned c : 5; };\nint probe(struct b v);",
            "int probe(struct b v) { return (int)v.a; }",
            Some("bitfield"),
        ),
        (
            "deep_typedef",
            &{
                let mut header = String::from("typedef int a1;\n");
                for level in 1..40 {
                    header.push_str(&format!("typedef a{level} a{};\n", level + 1));
                }
                header.push_str("a40 probe(a40 v);");
                header
            },
            "a40 probe(a40 v) { return v; }",
            None,
        ),
        (
            "qualifier_stack",
            "int probe(const int *const *p);",
            "int probe(const int *const *p) { return **p; }",
            None,
        ),
    ];

    for (name, header, definition, expected) in cases {
        let root = fixture.path().join(name);
        let native = root.join("native");
        std::fs::create_dir_all(&native).expect("native directory");
        std::fs::create_dir_all(root.join("src")).expect("src directory");
        std::fs::write(
            root.join("src/main.fol"),
            "pro[] main(): int = { return 0; };\n",
        )
        .expect("main.fol writable");
        std::fs::write(
            root.join("build.fol"),
            r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "probe", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "probe", root = "src/main.fol", fol_model = "memo" });
    app.add_c_import({
        alias = "probe",
        header = graph.file_from_root("native/probe.h"),
        provider = graph.file_from_root("native/libprobe.a"),
        provider_kind = "static",
        default_error = "infallible",
        routines = { probe = {} },
    });
    graph.install(app);
    return;
};
"#,
        )
        .expect("build.fol writable");
        std::fs::write(
            native.join("probe.h"),
            format!("#ifndef PROBE_H\n#define PROBE_H\n#include <stdint.h>\n{header}\n#endif\n"),
        )
        .expect("header writable");
        std::fs::write(
            native.join("probe.c"),
            format!("#include \"probe.h\"\n{definition}\n"),
        )
        .expect("source writable");

        let object = native.join("probe.o");
        let compiled = Command::new(&compiler)
            .arg("-c")
            .arg("-o")
            .arg(&object)
            .arg(native.join("probe.c"))
            .status();
        if !compiled.is_ok_and(|status| status.success()) {
            continue;
        }
        assert!(
            Command::new("ar")
                .arg("rcs")
                .arg(native.join("libprobe.a"))
                .arg(&object)
                .status()
                .expect("ar should run")
                .success(),
            "{name}: the provider should archive"
        );

        let (ok, output) = bind(&root, &compiler, &temp);
        assert!(
            !output.contains("panicked") && !output.contains("RUST_BACKTRACE"),
            "{name} panicked instead of reporting:\n{output}"
        );
        match expected {
            Some(reason) => {
                assert!(!ok, "{name} should be refused:\n{output}");
                assert!(
                    output.contains(reason),
                    "{name} should be refused for {reason:?}:\n{output}"
                );
            }
            None => assert!(ok, "{name} is ordinary C and should bind:\n{output}"),
        }
    }
}

#[test]
fn the_hosts_real_system_headers_are_readable_only_with_its_predefines() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain or probe directory");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_host_headers");
    let root = fixture.path().join("host");
    let native = root.join("native");
    std::fs::create_dir_all(&native).expect("native directory");
    std::fs::create_dir_all(root.join("src")).expect("src directory");
    std::fs::write(
        root.join("src/main.fol"),
        "pro[] main(): int = { return 0; };\n",
    )
    .expect("main.fol writable");
    std::fs::write(
        native.join("probe.h"),
        "#ifndef PROBE_H\n#define PROBE_H\n#include <stdio.h>\nint probe(int n);\n#endif\n",
    )
    .expect("header writable");
    std::fs::write(
        native.join("probe.c"),
        "#include \"probe.h\"\nint probe(int n) { return n + 1; }\n",
    )
    .expect("source writable");

    let object = native.join("probe.o");
    let compiled = Command::new(&compiler)
        .arg("-c")
        .arg("-o")
        .arg(&object)
        .arg(native.join("probe.c"))
        .status();
    assert!(
        compiled.is_ok_and(|status| status.success()),
        "the probe must be valid C, or the test proves nothing"
    );
    assert!(Command::new("ar")
        .arg("rcs")
        .arg(native.join("libprobe.a"))
        .arg(&object)
        .status()
        .is_ok_and(|status| status.success()));

    let write_build = |host_headers: bool| {
        let extra = if host_headers {
            "        system_headers = \"host\",\n"
        } else {
            ""
        };
        std::fs::write(
            root.join("build.fol"),
            format!(
                r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{ name = "probe", version = "0.1.0" }});
    var graph = build.graph();
    var app = graph.add_exe({{ name = "probe", root = "src/main.fol", fol_model = "memo" }});
    app.add_c_import({{
        alias = "probe",
        header = graph.file_from_root("native/probe.h"),
        provider = graph.file_from_root("native/libprobe.a"),
        provider_kind = "static",
{extra}        default_error = "infallible",
        routines = {{ probe = {{}} }},
    }});
    graph.install(app);
    return;
}};
"#
            ),
        )
        .expect("build.fol writable");
    };

    write_build(false);
    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(
        !ok,
        "without host system headers the host's headers are unreadable:\n{output}"
    );

    write_build(true);
    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(
        ok,
        "with system_headers = \"host\" it should bind:\n{output}"
    );
    assert!(
        output.contains("bound 1 routine(s)"),
        "the routine beside the include should bind:\n{output}"
    );
}
