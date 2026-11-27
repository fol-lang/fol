//! The ASan/UBSan boundary lane, run by `make test-v4-sanitize`.
//!
//! Section 16 names this target as required once the M7 pointer and resource
//! slices ship, and M7.3's and M7.4's gates are written against it. It exists
//! now because a sanitizer lane added *after* those slices would only ever
//! confirm what was already believed; added before, it can contradict them.
//!
//! What is instrumented is the **C side**, in both directions. Generated Rust
//! is not: the pinned stable rustc refuses `-Zsanitizer`.
//!
//! - Export: the consumer is compiled with `-fsanitize=address,undefined` and
//!   linked against the FOL static library.
//! - Import: the provider is compiled with the same flags, and the FOL program
//!   is built with `fol code build --sanitize address,undefined`, which links
//!   the C driver's sanitizer runtime into the executable. Rust's own heap
//!   traffic then goes through the sanitizer's allocator, so leaks, double
//!   frees and frees of foreign memory are reported on either side.
//!
//! Leak detection is on everywhere. Each direction has a deliberate-violation
//! control, so the lane cannot pass by not running. It skips when no
//! sanitizer-capable compiler is present, and says so.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

/// A compiler that can actually build and run a sanitized binary.
///
/// Presence of the compiler is not enough: a toolchain can accept
/// `-fsanitize=address` and then fail to link its runtime. This compiles and
/// runs a trivial program to find out.
fn sanitizing_compiler(scratch: &Path) -> Option<String> {
    ["clang", "gcc", "cc"]
        .into_iter()
        .find(|candidate| can_sanitize(candidate, scratch))
        .map(str::to_string)
}

fn can_sanitize(candidate: &str, scratch: &Path) -> bool {
    let source = scratch.join("probe.c");
    if std::fs::write(&source, "int main(void) { return 0; }\n").is_err() {
        return false;
    }
    let stem = Path::new(candidate)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let binary = scratch.join(format!("probe_{stem}"));
    let built = Command::new(candidate)
        .args(["-fsanitize=address,undefined", "-o"])
        .arg(&binary)
        .arg(&source)
        .output();
    built.is_ok_and(|built| built.status.success())
        && Command::new(&binary)
            .output()
            .is_ok_and(|run| run.status.success())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("destination should be creatable");
    for entry in std::fs::read_dir(from).expect("source should be readable") {
        let entry = entry.expect("entry should be readable");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            if entry.file_name() == ".fol" {
                continue;
            }
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("file should copy");
        }
    }
}

/// Build one checked-in example and return its install prefix.
fn build_example(fixture: &Path, example: &str) -> PathBuf {
    let root = fixture.join(example);
    copy_dir(&repo_root().join("examples").join(example), &root);

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(
        output.status.success(),
        "{example} failed to build:\n{text}"
    );

    // A prefix with no library in it would let every assertion below pass by
    // never linking anything. The build is fast enough to look suspicious --
    // FOL caches by content fingerprint across temp directories -- so the
    // artifact is checked rather than inferred from the exit code.
    let prefix = root.join(".fol/install");
    let lib_dir = prefix.join("lib");
    let archive = std::fs::read_dir(&lib_dir)
        .unwrap_or_else(|error| panic!("{example} installed no lib directory: {error}"))
        .filter_map(Result::ok)
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "a"))
        .unwrap_or_else(|| {
            panic!(
                "{example} installed no static archive in {}",
                lib_dir.display()
            )
        });
    let size = archive.metadata().expect("archive metadata").len();
    assert!(
        size > 1024,
        "{example}'s archive is {size} bytes, which is too small to be a real library"
    );
    prefix
}

/// Compile a C consumer with sanitizers on and run it.
///
/// Returns the sanitizer's own output, which is where a violation is reported;
/// a clean run leaves it empty.
fn run_sanitized(
    cc: &str,
    prefix: &Path,
    consumer: &Path,
    library: &Path,
    binary: &Path,
) -> (bool, String) {
    let build = Command::new(cc)
        .args(["-std=c11", "-g", "-fsanitize=address,undefined", "-I"])
        .arg(prefix.join("include"))
        .arg("-o")
        .arg(binary)
        .arg(consumer)
        .arg(library)
        .args(["-lpthread", "-ldl", "-lm"])
        .output()
        .expect("the sanitized consumer should compile");
    assert!(
        build.status.success(),
        "the sanitized consumer failed to build:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run = sanitized_run(&mut Command::new(binary))
        .output()
        .expect("the sanitized consumer should run");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (run.status.success(), text)
}

/// The sanitizer options every run in this lane uses.
///
/// UBSan halts rather than printing, and leak detection stays on: a leak is
/// reported and fails the process like any other violation.
fn sanitized_run(command: &mut Command) -> &mut Command {
    command
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .env("ASAN_OPTIONS", "detect_leaks=1:abort_on_error=0")
        .env_remove("LSAN_OPTIONS")
}

/// The first sanitizer report marker in a run's output, if any.
fn sanitizer_report(output: &str) -> Option<&'static str> {
    [
        "AddressSanitizer",
        "runtime error:",
        "LeakSanitizer",
        "SEGV",
    ]
    .into_iter()
    .find(|marker| output.contains(marker))
}

fn assert_clean(label: &str, ok: bool, output: &str) {
    if let Some(marker) = sanitizer_report(output) {
        panic!("{label}: sanitizer reported '{marker}':\n{output}");
    }
    assert!(ok, "{label}: the sanitized consumer failed:\n{output}");
}

/// Every scalar export survives a sanitized C consumer.
///
/// This is M5's own consumer, which already exercises the boolean and Unicode
/// rejections, the no-value status, and the null-out-pointer rule. Running it
/// instrumented is what turns "it returned the right numbers" into "and it did
/// not read or write anything it should not have".
#[test]
fn the_scalar_export_surface_is_clean_under_sanitizers() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_san_scalar");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = sanitizing_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host can build a sanitized binary");
        return;
    };

    let prefix = build_example(fixture.path(), "v4_c_export_scalar");
    let (ok, output) = run_sanitized(
        &cc,
        &prefix,
        &repo_root().join("examples/v4_c_export_scalar/consumer.c"),
        &prefix.join("lib/libv4_c_export_scalar.a"),
        &fixture.path().join("scalar_sanitized"),
    );

    assert_clean("scalar exports", ok, &output);
    assert!(
        output.contains("all scalar exports ok"),
        "the consumer should still reach its final line:\n{output}"
    );
}

/// A record crossing by value is clean under sanitizers.
///
/// The header's `_Static_assert`s already prove FOL and C agree on the layout
/// at compile time. This proves the agreement holds at run time too: a struct
/// passed by value and one returned are both read entirely inside their own
/// storage, with no padding byte treated as a field.
#[test]
fn the_record_surface_is_clean_under_sanitizers() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_san_record");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = sanitizing_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host can build a sanitized binary");
        return;
    };

    let prefix = build_example(fixture.path(), "v4_c_record");
    let (ok, output) = run_sanitized(
        &cc,
        &prefix,
        &repo_root().join("examples/v4_c_record/consumer.c"),
        &prefix.join("lib/libv4_c_record.a"),
        &fixture.path().join("record_sanitized"),
    );

    assert_clean("record surface", ok, &output);
    assert!(
        output.contains("all record checks passed"),
        "the consumer should still reach its final line:\n{output}"
    );
}

/// Borrowed text is clean under sanitizers, and the borrow really ends.
///
/// M7.3's gate names null, zero-length, misaligned, overflow, and invalid
/// UTF-8; the consumer covers each, and the sanitizer is what makes them mean
/// something rather than just returning the right status code. The retention
/// question is the one only a sanitizer can settle: the consumer frees every
/// lent buffer the moment its call returns, so if the boundary ever kept a
/// pointer past the call, AddressSanitizer would report the use-after-free
/// instead of the program quietly reading freed bytes.
#[test]
fn the_borrowed_string_surface_is_clean_under_sanitizers() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_san_string_view");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = sanitizing_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host can build a sanitized binary");
        return;
    };

    let prefix = build_example(fixture.path(), "v4_c_string_view");
    let (ok, output) = run_sanitized(
        &cc,
        &prefix,
        &repo_root().join("examples/v4_c_string_view/consumer.c"),
        &prefix.join("lib/libv4_c_string_view.a"),
        &fixture.path().join("string_view_sanitized"),
    );

    assert_clean("borrowed strings", ok, &output);
    assert!(
        output.contains("all string view checks passed"),
        "the consumer should still reach its final line:\n{output}"
    );
}

/// The lane can fail.
///
/// A sanitizer suite that has never reported anything is indistinguishable
/// from one that is not running, and this project has been burned by exactly
/// that shape of false green before. So the lane compiles a program with a
/// deliberate heap overflow and asserts the sanitizer catches it, and one with
/// a deliberate leak and asserts leak detection catches that. If this test
/// starts passing trivially, the ones above stop meaning anything.
#[test]
fn the_sanitizer_lane_actually_reports_violations() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_san_control");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = sanitizing_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host can build a sanitized binary");
        return;
    };

    for (name, body, report) in [
        (
            "overflow",
            "int *heap = malloc(4 * sizeof(int));\n\
             heap[7] = 1;\n\
             int seen = heap[7];\n\
             free(heap);\n\
             return seen == 1 ? 0 : 1;",
            "AddressSanitizer: heap-buffer-overflow",
        ),
        (
            "leak",
            "volatile int *lost = malloc(64);\n\
             lost[0] = 1;\n\
             lost = 0;\n\
             return 0;",
            "LeakSanitizer: detected memory leaks",
        ),
    ] {
        let source = fixture.path().join(format!("{name}.c"));
        std::fs::write(
            &source,
            format!("#include <stdlib.h>\nint main(void) {{\n{body}\n}}\n"),
        )
        .expect("the control source should be writable");

        // Address only, so ASan rather than UBSan's object-size check reports.
        let binary = fixture.path().join(name);
        let build = Command::new(&cc)
            .args(["-fsanitize=address", "-g", "-O0", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .expect("the control should compile");
        assert!(build.status.success(), "the {name} control should build");

        let run = sanitized_run(&mut Command::new(&binary))
            .output()
            .expect("the control should run");
        let output = String::from_utf8_lossy(&run.stderr);

        assert!(
            !run.status.success(),
            "the {name} control must fail the process, or this lane cannot fail at all"
        );
        assert!(
            output.contains(report),
            "the sanitizer must name the {name}; got:\n{output}"
        );
    }
}

/// Every surface added after M5, swept together.
///
/// The three tests above cover the surfaces that existed when this lane was
/// written. Entries, handles, callbacks, and the scalar edge probe all crossed
/// afterwards, and each one is somewhere a sanitizer would notice what a
/// passing consumer cannot: an entry read through the wrong union member, a
/// handle boxed and unboxed across the boundary, a trampoline reaching a
/// closure, and a scalar written at its widest value.
#[test]
fn the_surfaces_added_after_m5_are_clean_under_sanitizers() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_san_later");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = sanitizing_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host can build a sanitized binary");
        return;
    };

    for (example, final_line) in [
        ("v4_c_export_entry", "all entry checks passed"),
        ("v4_c_export_handle", "all handle checks passed"),
        ("v4_c_export_callback", "all callback checks passed"),
        ("v4_c_differential", "all differential checks passed"),
    ] {
        let prefix = build_example(fixture.path(), example);
        let (ok, output) = run_sanitized(
            &cc,
            &prefix,
            &repo_root()
                .join("examples")
                .join(example)
                .join("consumer.c"),
            &prefix.join(format!("lib/lib{example}.a")),
            &fixture.path().join(format!("{example}_sanitized")),
        );

        assert_clean(example, ok, &output);
        assert!(
            output.contains(final_line),
            "{example} should still reach its final line:\n{output}"
        );
    }
}

/// The import side: FOL programs calling instrumented C providers, run by
/// `make test-v4-sanitize-import`.
mod import_side {
    use super::*;

    const SANITIZERS: &str = "address,undefined";

    /// The GCC the C import path binds with, if it can build a sanitized binary.
    ///
    /// rustc links through `cc`, so the provider is compiled by the GCC family
    /// that owns the runtime the link pulls in.
    fn import_compiler(scratch: &Path) -> Option<(String, PathBuf)> {
        let compiler = match std::env::var("FOL_INTEROP_GCC") {
            Ok(path) => path,
            Err(_) => {
                let found = Command::new("sh")
                    .args(["-c", "command -v gcc"])
                    .output()
                    .ok()?;
                String::from_utf8_lossy(&found.stdout).trim().to_string()
            }
        };
        if compiler.is_empty() {
            return None;
        }
        let temp = std::env::var_os("FOL_INTEROP_TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .canonicalize()
            .ok()?;
        can_sanitize(&compiler, scratch).then_some((compiler, temp))
    }

    fn folc_in(root: &Path, compiler: &str, temp: &Path, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_folc"));
        command
            .current_dir(root)
            .env("FOL_INTEROP_GCC", compiler)
            .env("FOL_INTEROP_TEMP", temp)
            .env_remove("FOL_SANITIZE")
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

    /// Copy an importing example, build its provider instrumented, and bind it.
    ///
    /// Every importing example spells its import the same way: `native/<alias>.c`
    /// archived as `native/lib<alias>.a`, with `native/<alias>.h` and
    /// `interop/<alias>.toml`.
    fn stage_instrumented_import(
        fixture: &Path,
        example: &str,
        alias: &str,
        compiler: &str,
        temp: &Path,
    ) -> PathBuf {
        let root = fixture.join(example);
        copy_dir(&repo_root().join("examples").join(example), &root);
        instrument_and_bind(&root, example, alias, compiler, temp);
        root
    }

    fn instrument_and_bind(root: &Path, example: &str, alias: &str, compiler: &str, temp: &Path) {
        let native = root.join("native");
        let object = native.join(format!("{alias}.o"));
        let compiled = Command::new(compiler)
            .args([
                "-g",
                "-O0",
                "-fno-omit-frame-pointer",
                &format!("-fsanitize={SANITIZERS}"),
                "-c",
                "-o",
            ])
            .arg(&object)
            .arg(native.join(format!("{alias}.c")))
            .output()
            .expect("the provider should compile");
        assert!(
            compiled.status.success(),
            "{example}: the instrumented provider failed to compile:\n{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let archived = Command::new("ar")
            .arg("rcs")
            .arg(native.join(format!("lib{alias}.a")))
            .arg(&object)
            .status()
            .expect("ar should run");
        assert!(archived.success(), "{example}: the provider should archive");

        let header = format!("native/{alias}.h");
        let provider = format!("native/lib{alias}.a");
        let overlay = format!("interop/{alias}.toml");
        let manifest = format!("interop/{alias}.folabi.json");
        let (ok, text) = folc_in(
            root,
            compiler,
            temp,
            &[
                "tool",
                "bind",
                "c",
                "--alias",
                alias,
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
        assert!(
            ok,
            "{example}: binding the instrumented provider failed:\n{text}"
        );
    }

    /// Build a staged import with the sanitizer runtime and run what it installed.
    fn build_and_run_sanitized(root: &Path, example: &str, compiler: &str, temp: &Path) -> Output {
        let (ok, text) = folc_in(
            root,
            compiler,
            temp,
            &["code", "build", "--sanitize", SANITIZERS],
        );
        assert!(ok, "{example}: the sanitized build failed:\n{text}");
        let binary = root.join(".fol/install/bin").join(example);
        assert!(
            binary.is_file(),
            "{example}: the sanitized build installed no executable at {}",
            binary.display()
        );
        sanitized_run(&mut Command::new(&binary))
            .output()
            .expect("the sanitized program should run")
    }

    fn combined(output: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }

    /// The runtime reaches the executable only through `--sanitize`.
    ///
    /// An instrumented provider references the sanitizer runtime, so linking it
    /// without the forwarded flag fails on exactly those symbols.
    #[test]
    fn an_instrumented_provider_links_only_with_the_forwarded_runtime() {
        let fixture = fol_testkit::TempFixture::new("fol_v4_san_import_link");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let Some((compiler, temp)) = import_compiler(fixture.path()) else {
            fol_testkit::skip("the interop GCC cannot build a sanitized binary on this host");
            return;
        };
        let root = stage_instrumented_import(
            fixture.path(),
            "v4_c_import_scalar",
            "c_math",
            &compiler,
            &temp,
        );

        let (ok, text) = folc_in(&root, &compiler, &temp, &["code", "build"]);
        assert!(
            !ok && text.contains("__asan_"),
            "an instrumented provider must not link without the sanitizer runtime:\n{text}"
        );

        let run = build_and_run_sanitized(&root, "v4_c_import_scalar", &compiler, &temp);
        let output = combined(&run);
        assert_clean("v4_c_import_scalar", run.status.success(), &output);
        assert!(
            output.contains("add_one(41) = 42")
                && output.contains("checked_div(42, 0) reported failure"),
            "the sanitized program should still compute its answers:\n{output}"
        );

        let (ok, text) = folc_in(
            &root,
            &compiler,
            &temp,
            &["code", "build", "--sanitize", "address,thread"],
        );
        assert!(
            !ok && text.contains("unknown sanitizer 'thread'"),
            "an unknown sanitizer must be refused by name:\n{text}"
        );
    }

    /// Every importing example, its provider instrumented, is clean.
    ///
    /// The hermetic ones: each ships its provider's source. The system-library
    /// lanes (zlib, SQLite, Lua, expat, jansson) link archives nobody here
    /// instrumented and are not part of this sweep.
    #[test]
    fn the_import_examples_are_clean_under_sanitizers() {
        let fixture = fol_testkit::TempFixture::new("fol_v4_san_import");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let Some((compiler, temp)) = import_compiler(fixture.path()) else {
            fol_testkit::skip("the interop GCC cannot build a sanitized binary on this host");
            return;
        };

        let mut wrong = Vec::new();
        for (example, alias, lines) in [
            (
                "v4_c_import_scalar",
                "c_math",
                &["add_one(41) = 42", "checked_div(42, 7) = 6"][..],
            ),
            ("v4_c_aligned_state", "digest", &["7"][..]),
            ("v4_c_buffer", "digest", &["7"][..]),
            ("v4_c_written_buffer", "digest", &["7"][..]),
            ("v4_c_string_arg", "text", &["7"][..]),
            ("v4_c_out_record", "geom", &["7"][..]),
            ("v4_c_record_upcast", "shape", &["7"][..]),
            ("v4_c_union_event", "ev", &["7"][..]),
            ("v4_c_opaque_handle", "widget", &["7"][..]),
            ("v4_c_handle_array", "widget", &["7"][..]),
            ("v4_c_handle_fields", "widget", &["7"][..]),
            ("v4_c_handle_lifecycle", "widget", &["7"][..]),
            ("v4_c_callback", "tally", &["7"][..]),
            (
                "v4_c_callback_context_last",
                "tally",
                &["one", "four", "7"][..],
            ),
            (
                "v4_c_callback_context_slot",
                "tally",
                &["one", "four", "7"][..],
            ),
            ("v4_c_callback_kept", "relay", &["7"][..]),
            ("v4_c_callback_no_context", "fold", &["7"][..]),
            ("v4_c_callback_record_keeper", "tick", &["5", "7"][..]),
            ("v4_c_callback_table", "path", &["7"][..]),
            ("v4_c_callback_text", "label", &["alpha", "beta", "7"][..]),
            ("v4_c_callback_user_data", "relay", &["7"][..]),
        ] {
            let root = stage_instrumented_import(fixture.path(), example, alias, &compiler, &temp);
            let run = build_and_run_sanitized(&root, example, &compiler, &temp);
            let output = combined(&run);
            let reported = sanitizer_report(&output);
            if let Some(marker) = reported {
                wrong.push(format!(
                    "{example}: the sanitizer reported '{marker}':\n{output}"
                ));
            } else if !run.status.success() {
                wrong.push(format!("{example}: exited with {}:\n{output}", run.status));
            } else if let Some(missing) = lines
                .iter()
                .find(|line| !output.lines().any(|seen| seen.trim() == **line))
            {
                wrong.push(format!("{example}: never printed {missing:?}:\n{output}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    }

    /// The run-time negatives still fail for their own reason, and only that.
    ///
    /// Each of these is a misuse FOL catches while the program runs. Under the
    /// sanitizers the expected refusal must still be what ends the process, and
    /// the path to it must not touch memory it does not own.
    #[test]
    fn the_run_time_negatives_fail_for_their_own_reason_under_sanitizers() {
        let fixture = fol_testkit::TempFixture::new("fol_v4_san_negatives");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let Some((compiler, temp)) = import_compiler(fixture.path()) else {
            fol_testkit::skip("the interop GCC cannot build a sanitized binary on this host");
            return;
        };

        let mut wrong = Vec::new();
        for (example, alias, phrase, aborts) in [
            (
                "fail_v4_c_buffer_capacity",
                "digest",
                "reported a longer buffer than the capacity it allocated",
                false,
            ),
            (
                "fail_v4_c_buffer_null",
                "digest",
                "returned NULL but reported a nonzero length",
                false,
            ),
            (
                "fail_v4_c_written_buffer_capacity",
                "digest",
                "writes up to 16 element(s) into 'out', and was handed a buffer of 4",
                false,
            ),
            (
                "fail_v4_c_callback_panic",
                "tally",
                "a FOL callback passed to 'tally_range' panicked",
                true,
            ),
            (
                "fail_v4_c_callback_retained",
                "tally",
                "was invoked outside the call that passed it",
                true,
            ),
            (
                "fail_v4_c_callback_thread",
                "tally",
                "from another thread",
                true,
            ),
            (
                "fail_v4_c_callback_record_released",
                "tick",
                "'tick_start' was invoked outside the call",
                true,
            ),
            (
                "fail_v4_c_handle_null",
                "widget",
                "'widget_new' is declared to produce an opaque handle but returned NULL",
                true,
            ),
        ] {
            let root = stage_instrumented_import(fixture.path(), example, alias, &compiler, &temp);
            let run = build_and_run_sanitized(&root, example, &compiler, &temp);
            let output = combined(&run);
            let signal = std::os::unix::process::ExitStatusExt::signal(&run.status);
            if let Some(marker) = sanitizer_report(&output) {
                wrong.push(format!(
                    "{example}: the sanitizer reported '{marker}':\n{output}"
                ));
            } else if run.status.success() {
                wrong.push(format!("{example}: succeeded, and must not:\n{output}"));
            } else if !output.contains(phrase) {
                wrong.push(format!(
                    "{example}: failed, but not with {phrase:?}:\n{output}"
                ));
            } else if aborts != (signal == Some(6)) {
                wrong.push(format!(
                    "{example}: expected abort={aborts}, ended with {}:\n{output}",
                    run.status
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    }

    /// The import side can fail: a provider that overflows, and one that leaks.
    ///
    /// Both are reached through a FOL call and reported by the runtime FOL linked.
    #[test]
    fn the_import_lane_reports_a_provider_overflow_and_a_provider_leak() {
        let fixture = fol_testkit::TempFixture::new("fol_v4_san_import_control");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let Some((compiler, temp)) = import_compiler(fixture.path()) else {
            fol_testkit::skip("the interop GCC cannot build a sanitized binary on this host");
            return;
        };

        for (name, add_one, report) in [
            (
                "overflow",
                "int c_math_add_one(int value) {\n\
             \x20   int *heap = malloc(4 * sizeof(int));\n\
             \x20   heap[value % 4 + 4] = value;\n\
             \x20   int seen = heap[value % 4 + 4];\n\
             \x20   free(heap);\n\
             \x20   return seen + 1;\n\
             }\n",
                "AddressSanitizer: heap-buffer-overflow",
            ),
            (
                "leak",
                "int c_math_add_one(int value) {\n\
             \x20   volatile int *lost = malloc(64);\n\
             \x20   lost[0] = value;\n\
             \x20   lost = 0;\n\
             \x20   return value + 1;\n\
             }\n",
                "LeakSanitizer: detected memory leaks",
            ),
        ] {
            let fixture_root = fixture.path().join(name);
            let staged = fixture_root.join("v4_c_import_scalar");
            copy_dir(&repo_root().join("examples/v4_c_import_scalar"), &staged);
            let source = staged.join("native/c_math.c");
            let original = std::fs::read_to_string(&source).expect("readable provider");
            let violating = original.replace(
                "int c_math_add_one(int value) {\n    return value + 1;\n}\n",
                add_one,
            );
            assert_ne!(
                original, violating,
                "the {name} control must replace add_one"
            );
            std::fs::write(&source, format!("#include <stdlib.h>\n{violating}"))
                .expect("writable provider");

            instrument_and_bind(&staged, "v4_c_import_scalar", "c_math", &compiler, &temp);
            let run = build_and_run_sanitized(&staged, "v4_c_import_scalar", &compiler, &temp);
            let output = combined(&run);
            assert!(
                !run.status.success(),
                "the {name} control must fail the process:\n{output}"
            );
            assert!(
                output.contains(report) && output.contains("c_math_add_one"),
                "the sanitizer must name the {name} in the provider; got:\n{output}"
            );
        }
    }
}
