//! M7.5: synchronous C callbacks into FOL closures.
//!
//! A C function pointer is not a Rust closure -- a closure carries an
//! environment and a function pointer has nowhere to put one. The bridge is a
//! generated trampoline: a monomorphic `extern "C"` shim that recovers the
//! closure from the opaque context FOL passed alongside it.
//!
//! What is worth testing is therefore not that the code compiles but that C
//! *actually invokes the closure*, and that the two things the trampoline is
//! responsible for -- validating the context and containing a fault -- happen.
//! Each test here runs the real pipeline and the real binary.
//!
//! Run by `make test-v4-c-callback`.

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

/// Copy an example into scratch and build its C provider.
fn stage(fixture: &Path, example: &str, compiler: &str) -> PathBuf {
    stage_provider(fixture, example, compiler, "tally")
}

/// The same, for an example whose provider is not `tally`.
fn stage_provider(fixture: &Path, example: &str, compiler: &str, provider: &str) -> PathBuf {
    let root = fixture.join(example);
    copy_tree(&repo_root().join("examples").join(example), &root);

    let native = root.join("native");
    let object = native.join(format!("{provider}.o"));
    let status = Command::new(compiler)
        .arg("-c")
        .arg("-o")
        .arg(&object)
        .arg(native.join(format!("{provider}.c")))
        .status()
        .expect("compile the C provider");
    assert!(status.success(), "{example}: the C provider should compile");
    let status = Command::new("ar")
        .arg("rcs")
        .arg(native.join(format!("lib{provider}.a")))
        .arg(&object)
        .status()
        .expect("archive the C provider");
    assert!(status.success(), "{example}: the C provider should archive");
    root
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

/// Regenerate the manifest so the test proves the pipeline, not the file.
fn bind(root: &Path, compiler: &str, temp: &Path) -> (bool, String) {
    bind_provider(root, compiler, temp, "tally")
}

/// The same, for a provider whose alias, header, archive, and overlay all
/// carry its name.
fn bind_provider(root: &Path, compiler: &str, temp: &Path, provider: &str) -> (bool, String) {
    let header = format!("native/{provider}.h");
    let archive = format!("native/lib{provider}.a");
    let overlay = format!("interop/{provider}.toml");
    let manifest = format!("interop/{provider}.folabi.json");
    run_folc(
        root,
        compiler,
        temp,
        &[
            "tool",
            "bind",
            "c",
            "--alias",
            provider,
            "--target",
            "x86_64-unknown-linux-gnu",
            "--header",
            &header,
            "--provider",
            &archive,
            "--provider-kind",
            "static",
            "--annotations",
            &overlay,
            "--out",
            &manifest,
        ],
    )
}

/// C invokes the FOL closure, four times, with the value it was handed back.
///
/// The printed 7 stands for `total == 10`, and 10 is 1+2+3+4 accumulated. No
/// arrangement of a *missing* callback produces that: it can only come from C
/// having called into FOL once per step and received each partial sum.
#[test]
fn c_invokes_a_fol_closure_during_the_call() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_callback");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "v4_c_callback", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding the callback header should succeed:\n{output}");

    let (_, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the accumulated total should be 10, which only C calling back produces:\n{output}"
    );
}

/// A callback with no context pointer, declared `callback_context = "none"`.
///
/// `fold_range` calls back with 1..4 and sums the results. The printed 7
/// stands for `total == 20`, which is each value doubled by the FOL closure.
#[test]
fn a_callback_without_a_context_is_invoked_during_the_call() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_no_context");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(
        fixture.path(),
        "v4_c_callback_no_context",
        &compiler,
        "fold",
    );

    let (ok, output) = bind_provider(&root, &compiler, &temp, "fold");
    assert!(
        ok,
        "binding the context-free callback should succeed:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "a context-free callback must run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the folded total should be 20, which only C calling back produces:\n{output}"
    );
}

/// The manifest records the pairing and the callback's own signature.
///
/// Both matter: the pairing is the fact C cannot state, and the signature is
/// what the FOL closure is checked against. A manifest carrying the pairing but
/// not the signature would type-check a closure against nothing.
/// A provider that keeps the callback invokes it from later calls.
///
/// `relay_on` installs the handler and returns; `relay_signal` invokes it,
/// twice, after that. The printed 7 stands for `first + second == 203`, which
/// is 100+1 and 100+2: the closure's own captured base plus the value each
/// signal carried. The synchronous model refuses exactly this replay, so the
/// number can only come from the closure having outlived the installing call
/// in storage the relay handle owns.
#[test]
fn a_kept_callback_is_invoked_after_the_call_returns() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_kept");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(fixture.path(), "v4_c_callback_kept", &compiler, "relay");

    let (ok, output) = bind_provider(&root, &compiler, &temp, "relay");
    assert!(
        ok,
        "binding the kept-callback header should succeed:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        ok,
        "a kept callback must be invocable after the call:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "both later signals should reach the kept closure:\n{output}"
    );
}

/// A provider that hands its handlers user data installed by a separate call.
///
/// `relay_on` takes no context of its own; `relay_set_user` installs what the
/// handler is handed, and the relay keeps both. FOL owns that slot: installing
/// the handler installs the relay's address there, and the printed 7 is the
/// same 100+1 and 100+2 as the kept fixture -- reachable only if the closure
/// was found through the user data on each later signal.
#[test]
fn a_kept_callback_is_found_through_user_data_a_setter_installs() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_user_data");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(
        fixture.path(),
        "v4_c_callback_user_data",
        &compiler,
        "relay",
    );

    let (ok, output) = bind_provider(&root, &compiler, &temp, "relay");
    assert!(ok, "binding the user-data header should succeed:\n{output}");
    assert!(
        output.contains("bound 5 routine(s)"),
        "the setter binds beside the routines a program calls:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        ok,
        "the kept handler must be reachable through the user data:\n{output}"
    );
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "both later signals should reach the kept closure:\n{output}"
    );
}

/// A provider that calls back with text hands the closure a copy.
///
/// `label_each` calls back twice with a name and overwrites the first name
/// before the second call. The two lines `alpha` and `beta` can only appear
/// intact if each was copied when handed over; the 7 stands for both
/// callbacks having returned.
#[test]
fn a_callback_receives_text_as_its_own_string() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_text");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(fixture.path(), "v4_c_callback_text", &compiler, "label");

    let (ok, output) = bind_provider(&root, &compiler, &temp, "label");
    assert!(
        ok,
        "binding the text-callback header should succeed:\n{output}"
    );

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the text callback program should run:\n{output}");
    for (marker, what) in [
        ("alpha", "the first name should reach the closure intact"),
        ("beta", "the second name should reach the closure"),
        ("7", "both callbacks should have returned"),
    ] {
        assert!(
            output.lines().any(|line| line.trim() == marker),
            "{what}:\n{output}"
        );
    }
}

#[test]
fn the_manifest_records_the_pairing_and_the_callback_signature() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_manifest");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "v4_c_callback", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{output}");

    let manifest = std::fs::read_to_string(root.join("interop/tally.folabi.json"))
        .expect("the manifest should be written");
    assert!(
        manifest.contains(r#""callback":{"context":{"kind":"parameter","name":"context"},"context_setter":null,"kept_by":null,"parameters":["step"],"string_lists":[],"strings":[]}"#),
        "the pairing is the fact C cannot state:\n{manifest}"
    );
    assert!(
        manifest.contains(r#""kind":"callback","parameters":[0,0]"#),
        "the callback's own parameter types belong in the manifest:\n{manifest}"
    );
    // The context is a declared C parameter but never a FOL one: FOL fills it
    // with the address of the closure it is lending.
    assert!(
        manifest.contains(r#"{"direction":"out","name":"context""#),
        "the context stays a declared parameter:\n{manifest}"
    );
}

/// A fault inside a callback ends the process instead of unwinding into C.
///
/// Unwinding out of an `extern "C"` function is undefined behaviour, and a
/// callback has no status channel to report through, so there is no value that
/// would be a true answer. The trampoline catches the fault, names the symbol,
/// and aborts. The alternative -- returning a default and letting the provider
/// continue on it -- is the silent wrong answer this boundary exists to prevent.
#[test]
fn a_faulting_callback_is_contained_rather_than_unwound() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_panic");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "fail_v4_c_callback_panic", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        !ok,
        "a faulting callback must not report success:\n{output}"
    );
    assert!(
        output.contains("a FOL callback passed to 'tally_range' panicked"),
        "the runtime should name the symbol that called back:\n{output}"
    );
    assert!(
        output.contains("unwinding into C is undefined"),
        "the message should say why the process ends:\n{output}"
    );
    // SIGABRT, not an ordinary exit: the process was ended deliberately.
    assert!(
        output.contains("SIGABRT") || output.contains("signal: 6"),
        "containment means aborting, not returning:\n{output}"
    );
}

/// A provider whose callback takes the context in the middle is refused.
///
/// First and last are imported; anywhere else, guessing wrong hands the
/// closure the wrong arguments, so the shape is refused instead -- and the
/// diagnostic says which shapes are imported, so a reader knows what to change.
#[test]
fn a_context_in_any_other_position_is_refused_with_the_imported_shapes() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_shape");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "fail_v4_c_callback_shape", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(!ok, "a middle context must be refused:\n{output}");
    assert!(
        output.contains("hands its context back neither first nor last"),
        "the diagnostic must name the problem:\n{output}"
    );
    assert!(
        output.contains("f(void *context, ...)") && output.contains("f(..., void *context)"),
        "the diagnostic must name the shapes that are imported:\n{output}"
    );
}

/// A declared context slot binds a callback whose two ends share the context's
/// type, and the closure receives its own arguments rather than the context's
/// address mistaken for a label.
#[test]
fn a_declared_context_slot_binds_an_ambiguous_callback_correctly() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_slot");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "v4_c_callback_context_slot", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "a declared slot should bind:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the declared-slot program should run:\n{output}");
    for marker in ["one", "two", "three", "four", "7"] {
        assert!(
            output.lines().any(|line| line.trim() == marker),
            "'{marker}' should be printed:\n{output}"
        );
    }
}

/// Without the declaration the same callback is refused rather than guessed.
///
/// Taking the first parameter because it has the context's type is how the
/// closure would be handed a label's address as its own.
#[test]
fn an_ambiguous_context_slot_is_refused_without_a_declaration() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_ambiguous");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "v4_c_callback_context_slot", &compiler);
    let overlay = root.join("interop/tally.toml");
    let text = std::fs::read_to_string(&overlay).expect("overlay readable");
    std::fs::write(
        &overlay,
        text.replace("callback_context_slot = \"last\"\n", ""),
    )
    .expect("overlay writable");

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(!ok, "an ambiguous context slot must be refused:\n{output}");
    assert!(
        output.contains("both have the context's type") && output.contains("callback_context_slot"),
        "the diagnostic must name the ambiguity and the key that settles it:\n{output}"
    );
}

/// A record-kept callback fired after the routine that releases it.
///
/// `tick_stop` is declared `releases_kept`, so the closure is dropped when it
/// returns; the provider fires the stored pointer anyway. The one 5 is the
/// fire before the release; the refusal, naming the routine that installed
/// it, is the one after -- a released closure is not run.
#[test]
fn a_record_kept_callback_fired_after_its_release_is_refused() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_record_released");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(
        fixture.path(),
        "fail_v4_c_callback_record_released",
        &compiler,
        "tick",
    );

    let (ok, output) = bind_provider(&root, &compiler, &temp, "tick");
    assert!(ok, "the released record keeper should bind:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        !ok,
        "a callback fired after its release must end the run:\n{output}"
    );
    let fives = output.lines().filter(|line| line.trim() == "5").count();
    assert_eq!(fives, 1, "only the fire before the release runs:\n{output}");
    assert!(
        output.contains("'tick_start' was invoked outside the call"),
        "the refusal should name the installing routine:\n{output}"
    );
}

/// A callback kept by a record the caller owns, fired from a later call.
///
/// libuv's `uv_timer_t`: `tick_start` stores the callback in FOL's timer and
/// returns, and `tick_run` fires it twice, handing the timer back each time.
/// The two 5s need the closure found by the timer's address from a call it was
/// never passed to; the 7 needs the provider's writes into FOL's record.
#[test]
fn a_callback_kept_by_a_caller_owned_record_fires_from_a_later_call() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_record_keeper");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(
        fixture.path(),
        "v4_c_callback_record_keeper",
        &compiler,
        "tick",
    );

    let (ok, output) = bind_provider(&root, &compiler, &temp, "tick");
    assert!(ok, "a record keeper should bind:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the record-keeper program should run:\n{output}");
    let fives = output.lines().filter(|line| line.trim() == "5").count();
    assert_eq!(fives, 2, "the kept closure should fire twice:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "the provider's count should reach FOL's record:\n{output}"
    );
}

/// A callback that hands its context back last, after a pointer that is not it.
///
/// libgit2's `payload` and curl's `userdata` come last. The leading `const
/// char *` is a pointer too, and it used to be taken for the context; the
/// printed labels and the sum of squares (30) need every argument delivered in
/// its own position.
#[test]
fn a_context_handed_back_last_reaches_the_closure_with_its_arguments() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_last");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "v4_c_callback_context_last", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "a trailing context should bind:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the trailing-context program should run:\n{output}");
    for marker in ["one", "two", "three", "four", "7"] {
        assert!(
            output.lines().any(|line| line.trim() == marker),
            "'{marker}' should be printed:\n{output}"
        );
    }
}

/// A provider that keeps a callback past the call that lent it is refused.
///
/// C cannot say whether a callback is retained, and this provider is declared
/// exactly like the honest one: it loops and calls back correctly, then stashes
/// the function pointer and the context and invokes them later.
///
/// The failure this prevents is the quiet kind. The closure lived on the stack
/// of a call that has returned, so reading through the retained context runs
/// whatever reused that memory -- which usually looks like it worked. FOL
/// reaches the closure through a slot that is live only for the duration of the
/// call, so the replay finds it empty.
#[test]
fn a_callback_invoked_after_the_call_returns_is_refused() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_retained");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "fail_v4_c_callback_retained", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(!ok, "a retained callback must not be invocable:\n{output}");

    // The honest half ran first: the loop called back four times and summed to
    // ten, so this is not a program that failed before reaching the misuse.
    assert!(
        output.contains('7'),
        "the in-call callback should still have worked:\n{output}"
    );
    assert!(
        output.contains("was invoked outside the call that passed it"),
        "the fault should say what the provider did:\n{output}"
    );
    assert!(
        output.contains("tally_range"),
        "the fault should name the routine that was lent the callback:\n{output}"
    );
    assert!(
        output.contains("SIGABRT") || output.contains("signal: 6"),
        "refusing means aborting, not returning:\n{output}"
    );
}

/// A provider that invokes the callback from another thread is refused.
///
/// Not the same failure as invoking one after the call returned, and worth its
/// own fixture for that reason: here the closure is still alive and the
/// context still points at a live stack local, so a null check and a liveness
/// check both pass. What is wrong is the thread.
///
/// The slot being thread-local is what catches it, and that is a property of
/// the mechanism rather than a check anyone wrote. A property nothing tests is
/// a property nobody knows is holding.
#[test]
fn a_callback_invoked_from_another_thread_is_refused() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_cb_thread");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage(fixture.path(), "fail_v4_c_callback_thread", &compiler);

    let (ok, output) = bind(&root, &compiler, &temp);
    assert!(ok, "binding should succeed:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(
        !ok,
        "a cross-thread invocation should not complete:\n{output}"
    );
    assert!(
        output.contains("from another thread"),
        "the fault should name the thread, not just the scope:\n{output}"
    );
    assert!(
        output.contains("tally_range"),
        "the fault should name the provider routine:\n{output}"
    );
    // 10 is what the sum would be if the closure had actually run.
    assert!(
        !output.lines().any(|line| line.trim() == "7"),
        "the program must not reach its result:\n{output}"
    );
}

/// A struct of callbacks the caller fills (B60), FreeType's `FT_Outline_Funcs`.
///
/// `path_walk` takes a `struct path_walker` of two function pointers and a
/// scalar between them. FOL passes one closure per named field; the adapter
/// builds the struct -- the scalar left zero, which the provider checks -- and
/// each point reaches a closure as a borrowed handle it reads through getters.
/// The import is aliased `path`, the name of a std module, which used to leak
/// into std's own namespaces. The printed 7 needs 2 + 3 + 4 from both closures.
#[test]
fn a_struct_of_callbacks_is_built_from_fol_closures() {
    let Some((compiler, temp)) = require_or_skip() else {
        fol_testkit::skip("no C toolchain for the callback slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_callback_table");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = stage_provider(fixture.path(), "v4_c_callback_table", &compiler, "path");

    let (ok, output) = bind_provider(&root, &compiler, &temp, "path");
    assert!(ok, "binding the callback table should succeed:\n{output}");

    let (ok, output) = run_folc(&root, &compiler, &temp, &["code", "run"]);
    assert!(ok, "the callback-table program should run:\n{output}");
    assert!(
        output.lines().any(|line| line.trim() == "7"),
        "C should have walked the table FOL built:\n{output}"
    );
}
