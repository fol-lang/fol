//! M5: the scalar C export vertical slice, proven by a real C consumer.
//!
//! Every test here builds a FOL library, installs it, and compiles a C program
//! against the **installed** prefix using the **generated** header. M5's STOP
//! rules out anything less: no Rust or FOL internals, no skipped linking, no
//! bypassed installation, and no assertions on generated text alone.
//!
//! Run by `make test-v4-c`.

use fol_testkit::{c_compiler, copy_tree as copy_dir, strip_ansi};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn store_root() -> PathBuf {
    repo_root().join("lang/library")
}

/// Copy the checked-in slice example into a scratch directory and build it.
///
/// Copied rather than built in place so the repository keeps no `.fol` tree,
/// which a source-only guard already enforces.
fn build_slice(fixture: &Path, kind: &str) -> PathBuf {
    let source = repo_root().join("examples/v4_c_export_scalar");
    let root = fixture.join("slice");
    copy_dir(&source, &root);

    if kind != "add_static_lib" {
        let build = root.join("build.fol");
        let text = std::fs::read_to_string(&build).expect("build.fol should be readable");
        std::fs::write(&build, text.replace("add_static_lib", kind))
            .expect("build.fol should be writable");
    }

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
        "the slice failed to build:\n{text}"
    );
    root.join(".fol/install")
}

/// Build any checked-in example by name, unchanged.
///
/// `build_slice` exists to rewrite the scalar example's artifact kind; this
/// one takes a different example as-is, which is what a second slice needs.
fn build_named_slice(fixture: &fol_testkit::TempFixture, example: &str) -> PathBuf {
    let source = repo_root().join("examples").join(example);
    let root = fixture.path().join(example);
    copy_dir(&source, &root);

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
    root.join(".fol/install")
}

/// Compile and run the checked-in C consumer against an installed prefix.
fn run_consumer(cc: &str, prefix: &Path, library: &Path, shared: bool) -> String {
    let fixture = library
        .parent()
        .and_then(Path::parent)
        .expect("the library has a prefix");
    let binary = fixture.join("consumer_binary");
    let consumer = repo_root().join("examples/v4_c_export_scalar/consumer.c");

    let mut command = Command::new(cc);
    command
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg(library);
    if shared {
        command.arg(format!(
            "-Wl,-rpath,{}",
            library.parent().expect("a parent").display()
        ));
    } else {
        command.args(["-lpthread", "-ldl", "-lm"]);
    }
    let link = command
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "the C consumer failed to link:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    assert!(
        run.status.success(),
        "the C consumer failed at runtime (exit {:?}):\n{stdout}",
        run.status.code()
    );
    stdout
}

/// C calls every scalar export through a static library.
///
/// The consumer itself asserts the boolean and Unicode rejections, the
/// no-value status, and the null-out-pointer rule; reaching its final line
/// means all of them held.
#[test]
fn c_calls_every_scalar_export_through_a_static_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_static");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");

    let prefix = build_slice(fixture.path(), "add_static_lib");
    let library = prefix.join("lib/libv4_c_export_scalar.a");
    assert!(library.is_file(), "the static library did not install");

    let stdout = run_consumer(&cc, &prefix, &library, false);
    assert!(stdout.contains("all scalar exports ok"), "got: {stdout}");
}

/// The same API through a shared library.
#[test]
fn c_calls_the_same_api_through_a_shared_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_shared");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");

    let prefix = build_slice(fixture.path(), "add_shared_lib");
    let library = prefix.join("lib/libv4_c_export_scalar.so");
    assert!(library.is_file(), "the shared library did not install");

    let stdout = run_consumer(&cc, &prefix, &library, true);
    assert!(stdout.contains("all scalar exports ok"), "got: {stdout}");
}

/// Build the handle example as `kind` and return its install prefix.
fn build_handle_library(fixture: &Path, kind: &str) -> PathBuf {
    let root = fixture.join(format!("handle_{kind}"));
    copy_dir(&repo_root().join("examples/v4_c_export_handle"), &root);
    let build = root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol should be readable");
    std::fs::write(&build, text.replace("add_static_lib", kind))
        .expect("build.fol should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "the handle example failed to build as {kind}:\n{}",
        strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    );
    root.join(".fol/install")
}

/// How a handle consumer is linked.
#[derive(Clone, Copy)]
enum HandleLink {
    Static,
    Shared,
    Sanitized,
}

/// Compile one of the handle example's C consumers against an installed prefix.
fn link_handle_consumer(cc: &str, prefix: &Path, consumer: &str, link: HandleLink, binary: &Path) {
    let source = repo_root()
        .join("examples/v4_c_export_handle")
        .join(consumer);
    let lib_dir = prefix.join("lib");
    let mut command = Command::new(cc);
    command
        .args(["-std=c11", "-g", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"));
    match link {
        HandleLink::Static => {
            command
                .arg(&source)
                .arg(lib_dir.join("libv4_c_export_handle.a"))
                .args(["-lpthread", "-ldl", "-lm"]);
        }
        HandleLink::Shared => {
            command
                .arg(&source)
                .arg(lib_dir.join("libv4_c_export_handle.so"))
                .arg(format!("-Wl,-rpath,{}", lib_dir.display()));
        }
        HandleLink::Sanitized => {
            command
                .arg("-fsanitize=address,undefined")
                .arg(&source)
                .arg(lib_dir.join("libv4_c_export_handle.a"))
                .args(["-lpthread", "-ldl", "-lm"]);
        }
    }
    let output = command
        .arg("-o")
        .arg(binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        output.status.success(),
        "{consumer} failed to link:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Run a linked consumer with leak detection on, returning its exit and output.
fn run_leak_checked(binary: &Path) -> (bool, String) {
    let run = Command::new(binary)
        .env(
            "ASAN_OPTIONS",
            "detect_leaks=1:fast_unwind_on_malloc=0:allow_addr2line=1",
        )
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .env_remove("LSAN_OPTIONS")
        .output()
        .expect("the consumer should run");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (run.status.success(), text)
}

/// A compiler whose AddressSanitizer build reports a leak, by function, on this host.
fn leak_checking_compiler(scratch: &Path) -> Option<String> {
    let source = scratch.join("leak_probe.c");
    std::fs::write(
        &source,
        "#include <stdlib.h>\n\
         static void *volatile sink;\n\
         int main(void) { sink = malloc(16); sink = 0; return 0; }\n",
    )
    .ok()?;
    for candidate in ["clang", "gcc", "cc"] {
        let binary = scratch.join(format!("leak_probe_{candidate}"));
        let built = Command::new(candidate)
            .args(["-fsanitize=address", "-g", "-o"])
            .arg(&binary)
            .arg(&source)
            .output();
        if !built.is_ok_and(|built| built.status.success()) {
            continue;
        }
        let (ok, output) = run_leak_checked(&binary);
        if !ok
            && output.contains("LeakSanitizer: detected memory leaks")
            && output.contains(" in main ")
        {
            return Some(candidate.to_string());
        }
    }
    None
}

/// The handle consumer passes through the shared library, and only loads it.
#[test]
fn c_owns_a_fol_handle_through_a_shared_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_handle_shared");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_handle_library(fixture.path(), "add_shared_lib");
    let library = prefix.join("lib/libv4_c_export_handle.so");
    assert!(library.is_file(), "the shared library did not install");

    for (consumer, final_line) in [
        ("consumer.c", "all handle checks passed"),
        (
            "consumer_double_destroy.c",
            "all double-destroy checks passed",
        ),
    ] {
        let binary = fixture.path().join(consumer.replace(".c", "_shared"));
        link_handle_consumer(&cc, &prefix, consumer, HandleLink::Shared, &binary);
        let run = Command::new(&binary)
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .expect("the consumer should run");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success() && stdout.contains(final_line),
            "{consumer} failed through the shared library (exit {:?}):\n{stdout}",
            run.status.code()
        );
    }

    let loaded = prefix.join("lib/libv4_c_export_handle.so.1");
    let moved = prefix.join("lib/libv4_c_export_handle.so.moved");
    std::fs::rename(&loaded, &moved).expect("the shared library should move");
    let run = Command::new(fixture.path().join("consumer_shared"))
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("the consumer should start");
    assert!(
        !run.status.success(),
        "the consumer ran without its shared library, so it never loaded it"
    );
}

/// A released handle is refused on every later use, through the static archive.
#[test]
fn a_released_fol_handle_is_refused_on_every_later_use() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_handle_double");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_handle_library(fixture.path(), "add_static_lib");

    let binary = fixture.path().join("double_destroy_static");
    link_handle_consumer(
        &cc,
        &prefix,
        "consumer_double_destroy.c",
        HandleLink::Static,
        &binary,
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success() && stdout.contains("all double-destroy checks passed"),
        "a second release must be refused, not freed again (exit {:?}):\n{stdout}",
        run.status.code()
    );
}

/// A thread that used a FOL library may end after the library was closed.
#[test]
fn threads_outlive_a_closed_fol_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_handle_unload");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_handle_library(fixture.path(), "add_shared_lib");
    let library = prefix.join("lib/libv4_c_export_handle.so");
    let prefix = build_handle_library(fixture.path(), "add_static_lib");
    let plugin = fixture.path().join("plugin.so");
    let archive = prefix.join("lib/libv4_c_export_handle.a");
    run_c_compiler(
        Command::new(&cc)
            .args(["-shared", "-Wl,-u,fol_session_open", "-o"])
            .args([&plugin, &archive])
            .args(["-lpthread", "-ldl", "-lm"]),
    );
    let source = fixture.path().join("unload.c");
    std::fs::write(
        &source,
        r#"#include <dlfcn.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>

typedef int (*open_session)(int32_t, void **);
static pthread_barrier_t step;

static void *work(void *open) {
    void *session = 0;
    int status = ((open_session)open)(21, &session);
    pthread_barrier_wait(&step);
    pthread_barrier_wait(&step);
    return status == 0 && session ? open : 0;
}

int main(int argc, char **argv) {
    void *library = argc > 1 ? dlopen(argv[1], RTLD_NOW) : 0;
    void *open = library ? dlsym(library, "fol_session_open") : 0;
    if (!open) return 2;
    pthread_t thread;
    void *result = 0;
    pthread_barrier_init(&step, 0, 2);
    pthread_create(&thread, 0, work, open);
    pthread_barrier_wait(&step);
    if (dlclose(library)) return 3;
    pthread_barrier_wait(&step);
    pthread_join(thread, &result);
    puts(result == open ? "ended" : "failed");
    return 0;
}
"#,
    )
    .expect("unload.c");
    let binary = fixture.path().join("unload");
    run_c_compiler(
        Command::new(&cc)
            .args(["-std=gnu11", "-o"])
            .args([&binary, &source])
            .args(["-lpthread", "-ldl"]),
    );
    for loaded in [library, plugin] {
        let run = Command::new(&binary)
            .arg(&loaded)
            .output()
            .expect("the consumer should run");
        assert_eq!(
            (
                run.status.code(),
                String::from_utf8_lossy(&run.stdout).as_ref()
            ),
            (Some(0), "ended\n"),
            "{}: {:?}",
            loaded.display(),
            run.status
        );
    }
}

fn run_c_compiler(command: &mut Command) {
    let output = command.output().expect("the C compiler should run");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A C program may fork while its other threads use a FOL library, and its own
/// fork handlers may use the library too.
#[test]
fn c_programs_that_fork_can_use_a_fol_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_handle_fork");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_handle_library(fixture.path(), "add_static_lib");
    let source = fixture.path().join("fork.c");
    std::fs::write(
        &source,
        r#"#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/wait.h>
#include <unistd.h>
#include "v4_c_export_handle.h"

#ifdef __x86_64__
void fol_rt_echo_i64(int64_t value);
#else
static void fol_rt_echo_i64(int64_t value) { printf("%lld\n", (long long)value); }
#endif

static int use(void) {
    fol_session_t *session = 0;
    int32_t seed = 0;
    return fol_session_open(21, &session) == FOL_STATUS_OK
        && fol_session_close(session, &seed) == FOL_STATUS_OK && seed == 21;
}

static void prepare(void) { use(); }

static void *print(void *unused) {
    for (;;) fol_rt_echo_i64(1);
    return unused;
}

static void *churn(void *unused) {
    while (use()) {}
    return unused;
}

int main(void) {
    int out = dup(1);
    dup2(open("/dev/null", O_WRONLY), 1);
    pthread_atfork(prepare, 0, 0);
    use();
    pthread_t thread;
    pthread_create(&thread, 0, print, 0);
    pthread_create(&thread, 0, churn, 0);
    for (int round = 0; round < 200; round++) {
        alarm(30);
        pid_t child = fork();
        if (child == 0) {
            alarm(10);
            fol_rt_echo_i64(2);
            _exit(!use());
        }
        int status = -1;
        waitpid(child, &status, 0);
        if (status) {
            dprintf(out, "child %d: %x\n", round, status);
            _exit(1);
        }
    }
    dprintf(out, "forked\n");
    _exit(0);
}
"#,
    )
    .expect("fork.c");
    let binary = fixture.path().join("fork");
    run_c_compiler(
        Command::new(&cc)
            .args(["-std=gnu11", "-I"])
            .arg(prefix.join("include"))
            .arg("-o")
            .args([&binary, &source])
            .arg(prefix.join("lib/libv4_c_export_handle.a"))
            .args(["-lpthread", "-ldl", "-lm"]),
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    assert_eq!(
        (
            run.status.code(),
            String::from_utf8_lossy(&run.stdout).as_ref()
        ),
        (Some(0), "forked\n"),
        "{:?}",
        run.status
    );
}

/// The text of a panic value is dropped when the panic is caught, and does not
/// appear in the panics of a forked child.
#[cfg(target_arch = "x86_64")]
#[test]
fn panic_texts_stay_with_their_panic() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_panic_text");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_handle_library(fixture.path(), "add_static_lib");
    let source = fixture.path().join("panics.c");
    std::fs::write(
        &source,
        r#"#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

uint8_t fol_rt_logic_attempt(void (*step)(void *), void *context);
void fol_rt_panic_capture(void);
void fol_rt_panic_captured(void);
void fol_rt_write_i64(int64_t value);
uint64_t __fol_rt_str_live(void);

static void fail(void *context) {
    fol_rt_panic_capture();
    for (int part = 0; part < 8; part++) fol_rt_write_i64(*(int64_t *)context);
    fol_rt_panic_captured();
}

static void *churn(void *value) {
    for (;;) fol_rt_logic_attempt(fail, value);
    return 0;
}

int main(void) {
    int64_t one = 1, two = 2, own = 7;
    for (int round = 0; round < 1000; round++) {
        if (fol_rt_logic_attempt(fail, &own)) return 2;
    }
    printf("live %d\n", (int)__fol_rt_str_live());
    fflush(stdout);
    pthread_t thread;
    pthread_create(&thread, 0, churn, &one);
    pthread_create(&thread, 0, churn, &two);
    for (int round = 0; round < 200; round++) {
        int ends[2];
        if (pipe(ends)) return 3;
        pid_t child = fork();
        if (child == 0) {
            alarm(10);
            dup2(ends[1], 2);
            fail(&own);
        }
        close(ends[1]);
        char text[256] = "";
        size_t size = 0;
        ssize_t got;
        while ((got = read(ends[0], text + size, sizeof text - 1 - size)) > 0) size += got;
        close(ends[0]);
        int status = -1;
        waitpid(child, &status, 0);
        if (!WIFEXITED(status) || WEXITSTATUS(status) != 101
            || strcmp(text, "fol runtime fault: 77777777\n")) {
            printf("child %d: %x %s\n", round, status, text);
            fflush(stdout);
            _exit(1);
        }
    }
    printf("forked\n");
    fflush(stdout);
    _exit(0);
}
"#,
    )
    .expect("panics.c");
    let binary = fixture.path().join("panics");
    run_c_compiler(
        Command::new(&cc)
            .args(["-std=gnu11", "-o"])
            .args([&binary, &source])
            .arg(prefix.join("lib/libv4_c_export_handle.a"))
            .args(["-lpthread", "-ldl", "-lm"]),
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    assert_eq!(
        (
            run.status.code(),
            String::from_utf8_lossy(&run.stdout).as_ref()
        ),
        (Some(0), "live 0\nforked\n"),
        "{:?}",
        run.status
    );
}

/// LeakSanitizer reports a handle C never releases, and nothing else.
///
/// Requires leak detection: each run sets `ASAN_OPTIONS=detect_leaks=1` itself.
/// The consumers that release every handle are the control and must be clean.
#[test]
fn leaksanitizer_reports_a_fol_handle_c_never_releases() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_handle_leak");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let Some(cc) = leak_checking_compiler(fixture.path()) else {
        fol_testkit::skip("no compiler on this host runs LeakSanitizer");
        return;
    };
    let prefix = build_handle_library(fixture.path(), "add_static_lib");

    let leak = fixture.path().join("leak_sanitized");
    link_handle_consumer(
        &cc,
        &prefix,
        "consumer_leak.c",
        HandleLink::Sanitized,
        &leak,
    );
    let (ok, output) = run_leak_checked(&leak);
    assert!(
        output.contains("handle opened and never released"),
        "the leaking consumer should reach its final line:\n{output}"
    );
    assert!(
        !ok,
        "a leaked handle must fail the sanitized run:\n{output}"
    );
    assert!(
        output.contains("LeakSanitizer: detected memory leaks")
            && output.contains("Direct leak")
            && output.contains("fol_session_open")
            && output.contains("in 1 allocation(s)"),
        "the leak should be the one handle fol_session_open produced:\n{output}"
    );

    for (consumer, final_line) in [
        ("consumer.c", "all handle checks passed"),
        (
            "consumer_double_destroy.c",
            "all double-destroy checks passed",
        ),
    ] {
        let binary = fixture.path().join(consumer.replace(".c", "_sanitized"));
        link_handle_consumer(&cc, &prefix, consumer, HandleLink::Sanitized, &binary);
        let (ok, output) = run_leak_checked(&binary);
        for marker in ["AddressSanitizer", "LeakSanitizer", "runtime error:"] {
            assert!(
                !output.contains(marker),
                "{consumer} released every handle, yet the sanitizer reported '{marker}':\n{output}"
            );
        }
        assert!(
            ok && output.contains(final_line),
            "{consumer} failed under the sanitizer:\n{output}"
        );
    }
}

/// Symbol inspection finds all and only the allowlisted exports.
#[test]
fn the_built_symbol_set_matches_the_allowlist_exactly() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_symbols");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_slice(fixture.path(), "add_static_lib");

    let allowlist =
        std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.symbols"))
            .expect("the allowlist should install");
    let mut declared: Vec<&str> = allowlist.lines().filter(|l| !l.is_empty()).collect();
    declared.sort_unstable();
    assert!(!declared.is_empty(), "the allowlist is empty");

    let Ok(output) = Command::new("nm")
        .args(["--defined-only", "--extern-only"])
        .arg(prefix.join("lib/libv4_c_export_scalar.a"))
        .output()
    else {
        fol_testkit::skip("symbol inspection: no nm on PATH");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut found: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_whitespace().last())
        .filter(|symbol| symbol.starts_with("fol_slice_"))
        .collect();
    found.sort_unstable();
    found.dedup();

    assert_eq!(
        found, declared,
        "the built symbol set does not match the allowlist"
    );
}

/// Two clean builds produce the same header, manifest, and interface
/// fingerprint.
#[test]
fn two_clean_builds_agree_on_header_manifest_and_fingerprint() {
    let read = |label: &str| {
        let fixture = fol_testkit::TempFixture::new(label);
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let prefix = build_slice(fixture.path(), "add_static_lib");
        let header = std::fs::read_to_string(prefix.join("include/v4_c_export_scalar.h"))
            .expect("the header should install");
        let manifest =
            std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json"))
                .expect("the manifest should install");
        // The export list too: a header and a manifest that agree while the
        // linker's allowlist drifts would ship a library exporting something
        // the manifest never described.
        let symbols =
            std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.symbols"))
                .expect("the symbol allowlist should install");
        (header, manifest, symbols)
    };

    let (first_header, first_manifest, first_symbols) = read("fol_v4_c_repro_a");
    let (second_header, second_manifest, second_symbols) = read("fol_v4_c_repro_b");

    assert_eq!(
        first_header, second_header,
        "the header is not reproducible"
    );
    assert_eq!(
        first_manifest, second_manifest,
        "the manifest is not reproducible"
    );
    assert_eq!(
        first_symbols, second_symbols,
        "the export list is not reproducible"
    );
    assert!(
        first_manifest.contains("interface_fingerprint"),
        "the manifest carries no interface fingerprint"
    );

    // Sorted, so two builds cannot differ by declaration order alone -- which
    // would make the equality above pass by luck on a single-threaded run.
    let listed: Vec<&str> = first_symbols.lines().filter(|l| !l.is_empty()).collect();
    let mut sorted = listed.clone();
    sorted.sort_unstable();
    assert_eq!(
        listed, sorted,
        "the export list must be sorted, or its reproducibility is incidental"
    );
}

/// The header and the manifest describe the same surface.
///
/// They are rendered from one `ResolvedAbiSurface`; this is what would catch a
/// future change that generated them from two.
#[test]
fn the_header_and_manifest_describe_the_same_symbols() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_agreement");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_slice(fixture.path(), "add_static_lib");

    let header = std::fs::read_to_string(prefix.join("include/v4_c_export_scalar.h"))
        .expect("the header should install");
    let manifest =
        std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json"))
            .expect("the manifest should install");
    let allowlist =
        std::fs::read_to_string(prefix.join("share/fol/abi/v4_c_export_scalar.symbols"))
            .expect("the allowlist should install");

    for symbol in allowlist.lines().filter(|l| !l.is_empty()) {
        assert!(
            header.contains(symbol),
            "{symbol} is allowlisted and absent from the header"
        );
        assert!(
            manifest.contains(symbol),
            "{symbol} is allowlisted and absent from the manifest"
        );
    }
}

/// The frontend reports each ABI output under its own role.
///
/// Lumping them under `installed` would leave a consumer of the JSON unable to
/// find the header without guessing at paths.
#[test]
fn the_frontend_reports_every_abi_role() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_roles");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let source = repo_root().join("examples/v4_c_export_scalar");
    let root = fixture.path().join("slice");
    copy_dir(&source, &root);

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--output", "json", "code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    let text = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "the JSON build failed:\n{}",
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );

    for role in [
        "c-header",
        "abi-manifest",
        "symbol-allowlist",
        "static-library",
    ] {
        assert!(
            text.contains(role),
            "the JSON output does not list the {role} role:\n{text}"
        );
    }
}

/// A std-free library exports C symbols without declaring bundled `std`.
///
/// The scalar slice touches no hosted capability, so requiring a `standard`
/// dependency for it would make every C export drag in the standard library.
#[test]
fn a_std_free_library_exports_without_bundled_std() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_stdfree");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let root = fixture.path().join("stdfree");
    std::fs::create_dir_all(root.join("src")).expect("package tree");

    // No `build.add_dep` for `std` at all.
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({
        name = "stdfree", version = "0.1.0", kind = "lib",
        description = "a scalar export with no bundled std", license = "MIT",
    });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var lib = graph.add_static_lib({
        name = "stdfree", root = "src/lib.fol", fol_model = "memo",
        target = target, optimize = optimize,
    });
    lib.set_abi_version({ major = 1, minor = 0 });
    lib.add_abi_export({ routine = "triple", symbol = "fol_stdfree_triple" });
    graph.install(lib);
    return;
};
"#,
    )
    .expect("build.fol should be writable");
    std::fs::write(
        root.join("src/lib.fol"),
        "fun[exp] triple(value: int): int = {\n    return value * 3;\n};\n",
    )
    .expect("lib.fol should be writable");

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
        "a std-free library should build:\n{text}"
    );

    let prefix = root.join(".fol/install");
    let library = prefix.join("lib/libstdfree.a");
    assert!(library.is_file(), "the library did not install:\n{text}");

    let consumer = fixture.path().join("consumer.c");
    std::fs::write(
        &consumer,
        "#include \"stdfree.h\"\n\
         #include <stdio.h>\n\
         int main(void) {\n\
         \x20   int64_t out = 0;\n\
         \x20   if (fol_stdfree_triple(14, &out) != FOL_STATUS_OK) { return 1; }\n\
         \x20   printf(\"%lld\\n\", (long long)out);\n\
         \x20   return out == 42 ? 0 : 2;\n\
         }\n",
    )
    .expect("the consumer should be writable");

    let binary = fixture.path().join("stdfree_consumer");
    let link = Command::new(&cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg(&library)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "the std-free consumer failed to link:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    assert!(
        run.status.success(),
        "the std-free consumer failed at runtime"
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");
}

/// M7.1: a POD record crosses as a canonical C struct.
///
/// The header's `_Static_assert`s are the layout half of the gate: FOL
/// computes size, alignment, and every offset from the System V rules, and
/// this consumer fails to compile if the C compiler recomputes any of them
/// differently. The calls are the behaviour half -- a struct passed by value
/// arrives intact, and one returned comes back the same way.
#[test]
fn a_record_crosses_as_a_c_struct_whose_layout_c_agrees_with() {
    let Some(compiler) = c_compiler() else {
        fol_testkit::skip("no C compiler for the record slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_record");
    let prefix = build_named_slice(&fixture, "v4_c_record");

    let consumer = repo_root().join("examples/v4_c_record/consumer.c");
    let binary = fixture.path().join("record_consumer");
    let library = prefix.join("lib/libv4_c_record.a");
    let output = Command::new(&compiler)
        .arg("-std=c11")
        .arg("-I")
        .arg(prefix.join("include"))
        .arg("-o")
        .arg(&binary)
        .arg(&consumer)
        .arg(&library)
        .args(["-lm", "-lpthread", "-ldl"])
        .output()
        .expect("the C consumer should compile");
    let text = strip_ansi(&String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "the C compiler must agree with FOL's computed layout:\n{text}"
    );

    let run = Command::new(&binary).output().expect("run the C consumer");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success(),
        "every record check should pass:\n{stdout}"
    );
    assert!(
        stdout.contains("all record checks passed"),
        "got:\n{stdout}"
    );
}

/// M7.3: text is lent into a call, and every bad view is refused.
///
/// The safety argument for the inbound direction is that FOL's `str` owns its
/// bytes, so the callee copies during the call and never retains the caller's
/// pointer. That makes the lifetime rule hold by construction rather than by
/// documentation -- but only if the view itself is checked first, which is
/// what the consumer's null, length, and UTF-8 cases exercise. The sanitized
/// run in `v4_c_sanitize.rs` is the other half: it frees every lent buffer
/// immediately, so a retained pointer would surface as a use-after-free.
#[test]
fn borrowed_text_crosses_inbound_and_bad_views_are_refused() {
    let Some(compiler) = c_compiler() else {
        fol_testkit::skip("no C compiler for the string view slice");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_string_view");
    let prefix = build_named_slice(&fixture, "v4_c_string_view");

    let header = std::fs::read_to_string(prefix.join("include/v4_c_string_view.h"))
        .expect("the header should be installed");
    assert!(
        header.contains(
            "typedef struct {\n    const uint8_t *ptr;\n    size_t len;\n} fol_str_view_t;"
        ),
        "the view is a pointer and a length, not a NUL-terminated string:\n{header}"
    );
    assert!(
        header.contains("fol_str_view_t text"),
        "a `str` parameter crosses as a view:\n{header}"
    );

    let consumer = repo_root().join("examples/v4_c_string_view/consumer.c");
    let binary = fixture.path().join("string_view_consumer");
    let library = prefix.join("lib/libv4_c_string_view.a");
    let output = Command::new(&compiler)
        .arg("-std=c11")
        .arg("-I")
        .arg(prefix.join("include"))
        .arg("-o")
        .arg(&binary)
        .arg(&consumer)
        .arg(&library)
        .args(["-lm", "-lpthread", "-ldl"])
        .output()
        .expect("the C consumer should compile");
    assert!(
        output.status.success(),
        "the string view consumer failed to build:\n{}",
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );

    let run = Command::new(&binary).output().expect("run the C consumer");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success(),
        "every string view check should pass:\n{stdout}"
    );
    assert!(
        stdout.contains("all string view checks passed"),
        "got:\n{stdout}"
    );
}

/// M7.2: an entry is refused at the boundary, with the reason.
///
/// FOL has no syntax for an explicit ABI discriminant, and the tag it uses
/// internally is positional — inserting a variant would renumber every later
/// one, which is a silent ABI break. Section 12.2's gate is that a
/// declaration reorder must not renumber tags, and the only honest way to hold
/// that today is to refuse the export and say why.
#[test]
fn an_entry_without_explicit_tags_is_refused_with_its_reason() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_entry_reject");
    let source = repo_root().join("examples/fail_v4_c_entry_error");
    let root = fixture.path().join("entry");
    copy_dir(&source, &root);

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
        !output.status.success(),
        "the entry export must fail:\n{text}"
    );
    assert!(
        text.contains("has no explicit discriminants"),
        "the diagnostic should name the missing tags:\n{text}"
    );
    assert!(
        text.contains("Severity"),
        "the diagnostic should name the entry:\n{text}"
    );
    assert!(
        text.contains("renumber"),
        "the diagnostic should say what would break:\n{text}"
    );
}

/// `fol tool abi inspect` reads an installed manifest without a source tree.
///
/// An installed prefix and an extracted release archive are exactly where a
/// consumer needs to ask what a library's C surface is, and neither has one --
/// so the command is run against the installed file, from a directory that is
/// not the package root.
#[test]
fn abi_inspect_reads_an_installed_manifest() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_abi_inspect");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_slice(fixture.path(), "add_static_lib");
    let manifest = prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json");
    assert!(manifest.is_file(), "the manifest should install");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["tool", "abi", "inspect"])
        .arg(&manifest)
        // Deliberately not the package root: the command must not need one.
        .current_dir(fixture.path())
        .output()
        .expect("abi inspect should run");
    let text = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(output.status.success(), "abi inspect failed:\n{text}");

    assert!(
        text.contains("v4_c_export_scalar exposes 15 symbol(s) at ABI 1.0 for"),
        "the summary should lead the report:\n{text}"
    );
    assert!(
        text.contains("fol_slice_checked_div <- checked_div (int64_t numerator, int64_t denominator) -> int64_t [recoverable(int64_t)]"),
        "a recoverable routine should report its error contract:\n{text}"
    );
    assert!(
        text.contains("fol_slice_touch <- touch (int64_t value) -> void [infallible]"),
        "a no-value routine should report void:\n{text}"
    );
    assert!(
        text.contains("interface-fingerprint") && text.contains("build-fingerprint"),
        "both fingerprints belong in the report:\n{text}"
    );
}

/// `fol tool abi check` distinguishes every outcome, and fails on the bad ones.
///
/// The comparisons use manifests two real builds produced. A hand-written pair
/// would prove the comparison logic and nothing about whether the compiler
/// writes what the comparison reads.
#[test]
fn abi_check_distinguishes_every_outcome() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_abi_check");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");

    let full_prefix = build_slice(fixture.path(), "add_static_lib");
    let baseline = fixture.path().join("baseline.folabi.json");
    std::fs::copy(
        full_prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json"),
        &baseline,
    )
    .expect("baseline should copy");

    // A second build with one export removed. Removing is breaking; comparing
    // the other way round is the compatible addition.
    let narrowed_root = fixture.path().join("narrowed");
    copy_dir(
        &repo_root().join("examples/v4_c_export_scalar"),
        &narrowed_root,
    );
    let build = narrowed_root.join("build.fol");
    let text = std::fs::read_to_string(&build).expect("build.fol should read");
    let narrowed_text: String = text
        .lines()
        .filter(|line| !line.contains("add_i8"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&build, narrowed_text).expect("build.fol should write");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&narrowed_root)
        .output()
        .expect("the narrowed build should run");
    assert!(
        output.status.success(),
        "the narrowed build failed:\n{}",
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );
    let narrowed = narrowed_root.join(".fol/install/share/fol/abi/v4_c_export_scalar.folabi.json");

    let check = |args: Vec<&str>| -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["tool", "abi", "check"])
            .args(args)
            .current_dir(fixture.path())
            .output()
            .expect("abi check should run");
        (
            output.status.success(),
            strip_ansi(&format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )),
        )
    };

    let baseline_arg = baseline.to_string_lossy().to_string();
    let narrowed_arg = narrowed.to_string_lossy().to_string();

    let (ok, text) = check(vec![
        "--baseline",
        &baseline_arg,
        "--candidate",
        &baseline_arg,
    ]);
    assert!(ok, "a manifest compared with itself is unchanged:\n{text}");
    assert!(
        text.contains("the public surface is unchanged"),
        "got:\n{text}"
    );

    let (ok, text) = check(vec![
        "--baseline",
        &baseline_arg,
        "--candidate",
        &narrowed_arg,
    ]);
    assert!(!ok, "removing an export must fail the check:\n{text}");
    assert!(
        text.contains("breaks the checked-in ABI baseline"),
        "got:\n{text}"
    );

    let (ok, text) = check(vec![
        "--baseline",
        &baseline_arg,
        "--candidate",
        &narrowed_arg,
        "--allow-breaking",
    ]);
    assert!(ok, "a deliberate break should be acceptable:\n{text}");
    assert!(text.contains("removed fol_slice_add_i8"), "got:\n{text}");

    let (ok, text) = check(vec![
        "--baseline",
        &narrowed_arg,
        "--candidate",
        &baseline_arg,
    ]);
    assert!(ok, "adding an export is compatible:\n{text}");
    assert!(text.contains("added fol_slice_add_i8"), "got:\n{text}");
}

/// A hand-edited manifest is refused rather than compared.
///
/// This is what makes a checked-in baseline evidence: the document records a
/// fingerprint of its own contents, so editing it to say what someone wanted
/// breaks the check by design.
#[test]
fn abi_check_refuses_a_hand_edited_manifest() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_abi_tamper");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    let prefix = build_slice(fixture.path(), "add_static_lib");
    let manifest = prefix.join("share/fol/abi/v4_c_export_scalar.folabi.json");
    let original = std::fs::read_to_string(&manifest).expect("manifest should read");

    let tampered = fixture.path().join("tampered.folabi.json");
    std::fs::write(
        &tampered,
        original.replace("fol_slice_negate", "fol_slice_negatX"),
    )
    .expect("tampered manifest should write");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["tool", "abi", "check", "--baseline"])
        .arg(&manifest)
        .arg("--candidate")
        .arg(&tampered)
        .current_dir(fixture.path())
        .output()
        .expect("abi check should run");
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    assert!(
        !output.status.success(),
        "a tampered manifest must be refused:\n{text}"
    );
    assert!(
        text.contains("it was edited by hand or truncated"),
        "the diagnostic should say why:\n{text}"
    );
}

/// A record field named for a C keyword is refused at build time.
///
/// The header spells each field by its FOL name, so `int32_t long;` would ship
/// a header no C consumer can compile. Refusing names the field instead.
#[test]
fn an_exported_record_field_named_for_a_c_keyword_is_refused() {
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_keyword_field");
    let root = fixture.path().join("lib");
    copy_dir(
        &repo_root().join("examples/fail_v4_c_export_keyword_field"),
        &root,
    );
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
        !output.status.success(),
        "the export must be refused:\n{text}"
    );
    assert!(
        text.contains("'long'") && text.contains("C keyword"),
        "the refusal must name the field and why:\n{text}"
    );
}

/// The exported libraries whose C surface is a checked-in ABI baseline.
const BASELINED_EXPORTS: &[&str] = &[
    "v4_c_export_scalar",
    "v4_c_export_handle",
    "v4_c_export_callback",
    "v4_c_export_entry",
    "v4_c_export_module",
    "v4_c_export_buffers",
    "v4_c_export_values",
    "v4_c_export_direct",
    "v4_c_record",
    "v4_c_string_view",
    "v4_c_differential",
];

/// Every exported library still matches its checked-in ABI baseline.
///
/// The baseline is the manifest a real build wrote, kept at
/// `examples/<name>/abi/<name>.folabi.json`. A change to an exported surface
/// shows up here as a diff to review, not as a consumer's link failure.
/// `FOL_ABI_BASELINE_UPDATE=1` rewrites the baselines from the current build.
#[test]
fn every_exported_library_matches_its_checked_in_abi_baseline() {
    let update = std::env::var_os("FOL_ABI_BASELINE_UPDATE").is_some();
    let fixture = fol_testkit::TempFixture::new("fol_v4_abi_baselines");
    std::fs::create_dir_all(fixture.path()).expect("fixture root");
    for example in BASELINED_EXPORTS {
        let prefix = build_named_slice(&fixture, example);
        let built = prefix.join(format!("share/fol/abi/{example}.folabi.json"));
        let baseline = repo_root()
            .join("examples")
            .join(example)
            .join(format!("abi/{example}.folabi.json"));
        if update {
            std::fs::create_dir_all(baseline.parent().unwrap()).expect("abi dir");
            std::fs::copy(&built, &baseline).expect("baseline should be written");
            continue;
        }
        assert!(
            baseline.is_file(),
            "{example} has no checked-in ABI baseline at {}; run with FOL_ABI_BASELINE_UPDATE=1",
            baseline.display()
        );
        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["tool", "abi", "check", "--baseline"])
            .arg(&baseline)
            .arg("--candidate")
            .arg(&built)
            .current_dir(fixture.path())
            .output()
            .expect("abi check should run");
        let text = strip_ansi(&format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
        assert!(
            output.status.success() && text.contains("the public surface is unchanged"),
            "{example} no longer matches its ABI baseline:\n{text}"
        );
    }
}

/// Text inside records and variants crosses into FOL, a callback is lent a
/// record with text, stored tags keep their declared C values, and a fault in a
/// task an export awaits comes back as a status.
#[test]
fn text_in_aggregates_crosses_and_task_faults_stay_in_the_library() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_aggregate_text");
    let root = fixture.path().join("notes");
    std::fs::create_dir_all(root.join("src")).expect("package tree");
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "notes", version = "0.1.0", kind = "lib" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var lib = graph.add_static_lib({ name = "notes", root = "src/lib.fol", fol_model = "memo" });
    lib.set_abi_version({ major = 1, minor = 0 });
    lib.add_abi_export({ routine = "weigh", symbol = "notes_weigh" });
    lib.add_abi_export({ routine = "is_none", symbol = "notes_is_none" });
    lib.add_abi_export({ routine = "turn", symbol = "notes_turn" });
    lib.add_abi_export({ routine = "lend", symbol = "notes_lend" });
    lib.add_abi_export({ routine = "share", symbol = "notes_share" });
    graph.install(lib);
    return;
};
"#,
    )
    .expect("build.fol should be writable");
    std::fs::write(
        root.join("src/lib.fol"),
        r#"typ[exp] Note: rec = { count: int, text: str };
typ[exp] Shape: ent = { con[tag = 4] DOT: int; con[tag = 2] BLANK; con[tag = 0] MEMO: Note; };
typ[exp] Mark: ent = { con[tag = 4] SIZED: int; con[tag = 2] PLAIN; con[tag = 0] LAST; };

fun[exp] weigh(note: Note): int = {
    return note.count + .len(note.text);
};

fun[exp] is_none(shape: Shape): bol = {
    var blank: Shape = Shape::BLANK;
    return .eq(shape, blank);
};

fun[exp] turn(mark: Mark): Mark = {
    return mark;
};

pro[exp] lend(reader: {fun (note: Note): int}): int = {
    var note: Note = { count = 2, text = "lent" };
    return reader([mov]note);
};

pro[] divide(total: int, parts: int): int = {
    return total / parts;
};

pro[exp] share(total: int, parts: int): int = {
    var pending = divide(total, parts) | async;
    return pending | await;
};
"#,
    )
    .expect("lib.fol should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "the library should build:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&output.stdout)),
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );
    let prefix = root.join(".fol/install");

    let consumer = fixture.path().join("consumer.c");
    std::fs::write(
        &consumer,
        r#"#include "notes.h"
#include <stdio.h>
#include <string.h>

static fol_str_view_t view(const char *text) {
    fol_str_view_t out = { (const uint8_t *)text, strlen(text) };
    return out;
}

static int64_t read_note(void *context, fol_note_t note) {
    *(int *)context += 1;
    return note.count * 100 + (int64_t)note.text.len + (memcmp(note.text.ptr, "lent", 4) == 0);
}

int main(void) {
    int64_t number = 0;
    fol_bool_t flag = 0;
    fol_note_t note = { 5, view("abc") };
    if (notes_weigh(note, &number) != FOL_STATUS_OK || number != 8) return 1;
    note.text = view("\xff");
    if (notes_weigh(note, &number) != FOL_STATUS_INVALID_ARGUMENT) return 2;

    fol_shape_t shape;
    memset(&shape, 0, sizeof shape);
    shape.tag = 2;
    if (notes_is_none(shape, &flag) != FOL_STATUS_OK || !flag) return 3;
    shape.tag = 0;
    shape.payload.MEMO.count = 1;
    shape.payload.MEMO.text = view("memo");
    if (notes_is_none(shape, &flag) != FOL_STATUS_OK || flag) return 4;
    shape.payload.MEMO.text.ptr = NULL;
    if (notes_is_none(shape, &flag) != FOL_STATUS_INVALID_ARGUMENT) return 5;

    int tags[3] = { 4, 2, 0 };
    for (int i = 0; i < 3; i++) {
        fol_mark_t mark, back;
        memset(&mark, 0, sizeof mark);
        memset(&back, 0xff, sizeof back);
        mark.tag = tags[i];
        if (tags[i] == 4) mark.payload.SIZED = 11;
        if (notes_turn(mark, &back) != FOL_STATUS_OK || back.tag != mark.tag) return 6;
        if (tags[i] == 4 && back.payload.SIZED != 11) return 7;
    }

    int calls = 0;
    if (notes_lend(read_note, &calls, &number) != FOL_STATUS_OK) return 8;
    if (number != 205 || calls != 1) return 9;

    if (notes_share(12, 4, &number) != FOL_STATUS_OK || number != 3) return 10;
    if (notes_share(12, 0, &number) != FOL_STATUS_PANIC) return 11;
    if (notes_share(12, 6, &number) != FOL_STATUS_OK || number != 2) return 12;
    puts("all aggregate checks passed");
    return 0;
}
"#,
    )
    .expect("the consumer should be writable");

    let binary = fixture.path().join("notes_consumer");
    let link = Command::new(&cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg(prefix.join("lib/libnotes.a"))
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "the consumer failed to link:\n{}\n{}",
        String::from_utf8_lossy(&link.stderr),
        std::fs::read_to_string(prefix.join("include/notes.h")).unwrap_or_default()
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    assert_eq!(
        (
            run.status.code(),
            String::from_utf8_lossy(&run.stdout).trim()
        ),
        (Some(0), "all aggregate checks passed"),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "fol runtime fault: division by zero\n"
    );
}

/// What a callback is lent is released when C returns, and an answer of C that
/// is refused leaves the library usable.
#[test]
fn arguments_lent_to_a_callback_are_released_after_the_call() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_callback_release");
    let root = fixture.path().join("lender");
    std::fs::create_dir_all(root.join("src")).expect("package tree");
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "lender", version = "0.1.0", kind = "lib" });
    var graph = build.graph();
    var target = graph.standard_target();
    var optimize = graph.standard_optimize();
    var lib = graph.add_static_lib({
        name = "lender", root = "src/lib.fol", fol_model = "memo",
        target = target, optimize = optimize,
    });
    lib.set_abi_version({ major = 1, minor = 0 });
    lib.add_abi_export({ routine = "lend_note", symbol = "lend_note" });
    lib.add_abi_export({ routine = "lend_text", symbol = "lend_text" });
    lib.add_abi_export({ routine = "lend_shape", symbol = "lend_shape" });
    lib.add_abi_export({ routine = "lend_many", symbol = "lend_many" });
    lib.add_abi_export({ routine = "ask", symbol = "lend_ask" });
    graph.install(lib);
    return;
};
"#,
    )
    .expect("build.fol should be writable");
    std::fs::write(
        root.join("src/lib.fol"),
        r#"typ[exp] Note: rec = { count: int, text: str };
typ[exp] Shape: ent = { con[tag = 4] DOT: int; con[tag = 0] MEMO: Note; };

pro[] grown(): str = {
    var[mut] text: str = "0123456789abcdef";
    var[mut] turn: int = 0;
    loop (turn < 6) { text = text + text; turn = turn + 1; };
    return text;
};

pro[exp] lend_note(reader: {fun (note: Note): int}, n: int): int = {
    var note: Note = { count = n, text = grown() };
    return reader([mov]note);
};

pro[exp] lend_text(reader: {fun (text: str): int}, t: str): int = {
    var text: str = t + "x";
    return reader([mov]text);
};

pro[exp] lend_shape(reader: {fun (shape: Shape): int}, n: int): int = {
    var note: Note = { count = n, text = grown() };
    var shape: Shape = Shape::MEMO([mov]note);
    return reader([mov]shape);
};

pro[exp] lend_many(reader: {fun (a: int, first: Note, b: int, second: str, c: int, third: Note): flt}): flt = {
    var first: Note = { count = 1, text = grown() };
    var third: Note = { count = 3, text = grown() };
    var second: str = grown();
    return reader(1, [mov]first, 2, [mov]second, 3, [mov]third);
};

pro[exp] ask(reader: {fun (note: Note): bol}): bol = {
    var note: Note = { count = 1, text = grown() };
    return reader([mov]note);
};
"#,
    )
    .expect("lib.fol should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "the library should build:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&output.stdout)),
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );
    let prefix = root.join(".fol/install");

    let consumer = fixture.path().join("consumer.c");
    std::fs::write(
        &consumer,
        r#"#include "lender.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int64_t read_note(void *context, fol_note_t note) {
    (void)context;
    return note.count + (int64_t)note.text.len + note.text.ptr[1023];
}

static int64_t read_text(void *context, fol_str_view_t text) {
    (void)context;
    return (int64_t)text.len + text.ptr[text.len - 1];
}

static int64_t read_shape(void *context, fol_shape_t shape) {
    (void)context;
    return shape.tag == 0 ? read_note(context, shape.payload.MEMO) : -1;
}

static double read_many(void *context, int64_t a, fol_note_t first, int64_t b,
                        fol_str_view_t second, int64_t c, fol_note_t third) {
    (void)context;
    return 0.5 + (double)(a + first.count + b + (int64_t)second.len + c + third.count);
}

static fol_bool_t answer(void *context, fol_note_t note) {
    (void)note;
    return *(fol_bool_t *)context;
}

static long resident(void) {
    long total = 0, pages = 0;
    FILE *file = fopen("/proc/self/statm", "r");
    if (!file || fscanf(file, "%ld %ld", &total, &pages) != 2) return -1;
    fclose(file);
    return pages * (sysconf(_SC_PAGESIZE) / 1024);
}

static int round_trip(int form) {
    static char bytes[999];
    int64_t number = 0;
    double real = 0;
    fol_bool_t flag = 1;
    memset(bytes, 'a', sizeof bytes);
    fol_str_view_t text = { (const uint8_t *)bytes, sizeof bytes };
    switch (form) {
    case 0: return lend_note(read_note, NULL, 2, &number) == FOL_STATUS_OK && number == 1026 + 'f';
    case 1: return lend_text(read_text, NULL, text, &number) == FOL_STATUS_OK && number == 1000 + 'x';
    case 2: return lend_shape(read_shape, NULL, 3, &number) == FOL_STATUS_OK && number == 1027 + 'f';
    case 3: return lend_many(read_many, NULL, &real) == FOL_STATUS_OK && real == 1034.5;
    case 4: return lend_ask(answer, &flag, &flag) == FOL_STATUS_OK && flag == 1;
    default: flag = 7; return lend_ask(answer, &flag, &flag) == FOL_STATUS_PANIC;
    }
}

int main(void) {
    for (int form = 0; form < 5; form++) {
        for (int i = 0; i < 500; i++)
            if (!round_trip(form)) { printf("form %d failed\n", form); return 1; }
        long before = resident();
        for (int i = 0; i < 20000; i++)
            if (!round_trip(form)) { printf("form %d failed\n", form); return 1; }
        long grown = resident() - before;
        if (grown > 4096) { printf("form %d kept %ld KiB\n", form, grown); return 1; }
    }
    for (int i = 0; i < 500; i++)
        if (!round_trip(5) || !round_trip(0)) { puts("a refused answer failed"); return 1; }
    puts("all lent arguments were released");
    return 0;
}
"#,
    )
    .expect("the consumer should be writable");

    let binary = fixture.path().join("lender_consumer");
    let link = Command::new(&cc)
        .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg(prefix.join("lib/liblender.a"))
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "the consumer failed to link:\n{}\n{}",
        String::from_utf8_lossy(&link.stderr),
        std::fs::read_to_string(prefix.join("include/lender.h")).unwrap_or_default()
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    assert_eq!(
        (
            run.status.code(),
            String::from_utf8_lossy(&run.stdout).trim()
        ),
        (Some(0), "all lent arguments were released")
    );
}

/// A fault releases the channel ends, locks and memory of the routines it leaves,
/// in the calling thread and in tasks.
#[test]
fn a_contained_fault_releases_what_its_routines_own() {
    let mut machines = Vec::new();
    match c_compiler() {
        Some(cc) => machines.push((cc, None, "")),
        None => fol_testkit::skip("no C compiler on PATH"),
    }
    match fol_testkit::riscv64_c_compiler() {
        Some(cc) => machines.push((cc, Some("qemu-riscv64"), ", target = \"riscv64-linux-gnu\"")),
        None => fol_testkit::skip("no C compiler for RISC-V"),
    }
    match fol_testkit::aarch64_c_compiler() {
        Some(cc) => machines.push((cc, Some("qemu-aarch64"), ", target = \"aarch64-linux-gnu\"")),
        None => fol_testkit::skip("no C compiler for AArch64"),
    }
    let exports = [
        "relay", "single", "tally", "refuse", "weigh", "gather", "begin",
    ];
    let exported: String = exports
        .iter()
        .map(|name| {
            format!(
                "    lib.add_abi_export({{ routine = \"{name}\", symbol = \"held_{name}\" }});\n"
            )
        })
        .collect();
    for (cc, emulator, target) in machines {
        let fixture = fol_testkit::TempFixture::new("fol_v4_c_contained_cleanup");
        let root = fixture.path().join("held");
        std::fs::create_dir_all(root.join("src")).expect("package tree");
        std::fs::write(
            root.join("build.fol"),
            format!(
                r#"pro[] build(): non = {{
    var build = .build();
    build.meta({{ name = "held", version = "0.1.0", kind = "lib" }});
    build.add_dep({{ alias = "std", source = "internal", target = "standard" }});
    var graph = build.graph();
    var lib = graph.add_static_lib({{ name = "held", root = "src/lib.fol", fol_model = "memo"{target} }});
    lib.set_abi_version({{ major = 1, minor = 0 }});
{exported}    graph.install(lib);
    return;
}};
"#
            ),
        )
        .expect("build.fol should be writable");
        std::fs::write(
            root.join("src/lib.fol"),
            r#"use std: pkg = {"std"};

typ Counter: rec = { value: int };
typ Note: rec = { count: int, text: str };

pro[] emit(line: chn[tx, int], by: int): non = {
    var sent: err[int] = 10 / by | line;
    return;
};

pro[exp] relay(by: int): int = {
    var channel: chn[int];
    [>]emit(channel[tx], by);
    var[mut] total: int = 0;
    for (value in channel[rx]) { total = total + value; };
    return total;
};

pro[] emit_one(line: chn[tx, int], by: int): int = {
    var sent: err[int] = 10 / by | line;
    return 1;
};

pro[exp] single(by: int): int = {
    var channel: chn[int];
    var pending = emit_one(channel[tx], by) | async;
    var got: opt[int] = channel[rx];
    when (got) { on(value) { return value; } * { return 77; } };
    return 0;
};

pro[] worker(state: mux[Counter], by: int): int = {
    var[mut, bor] guard: Counter = ([bor]state).lock();
    guard.value = guard.value + 100 / by;
    return guard.value;
};

pro[] coordinate(state: mux[Counter], by: int): int = {
    var first = worker(state, by) | async;
    var second = worker(state, 1) | async;
    var b: int = second | await;
    var a: int = first | await;
    return a + b;
};

pro[exp] tally(by: int): int = {
    var counter: Counter = { value = 1 };
    return coordinate([mov]counter, by);
};

pro[] eat(source: chn[rx, int], by: int): int = {
    var got: opt[int] = source[rx];
    return got[] / by;
};

pro[exp] refuse(by: int): int = {
    var channel: chn[int];
    var line: chn[tx, int] = channel[tx];
    var receiver: chn[rx, int] = channel[rx];
    var pending = eat([mov]receiver, by) | async;
    var first: err[int] = 5 | line;
    var[mut] tries: int = 0;
    loop (tries < 1000) {
        std::time::sleep_ms(10);
        var again: err[int] = 6 | line;
        when (again) { on(reason) { return 1; } * { } };
        tries = tries + 1;
    };
    return 2;
};

fun[exp] weigh(text: str, by: int): int = {
    return .len(text) / by;
};

fun[] join(note: Note, words: vec[str], by: int): int = {
    var joined: str = note.text + words[0];
    var measure: {fun (n: int): int} = fun(n: int)[joined[cln]]: int = {
        var longer: str = joined + joined;
        return .len(longer) / n;
    };
    return measure(by);
};

pro[] start_once(once: std::sync::Once, runs: std::sync::Counter, by: int): non = {
    std::sync::once_call(once, pro()[runs[cpy], by[cpy]]: non = {
        std::time::sleep_ms(50);
        if (std::sync::next(runs) == 0) { std::sync::add(runs, 10 / by); };
        return;
    });
    return;
};

pro[exp] begin(by: int): int = {
    var once: std::sync::Once = std::sync::once_new();
    var runs: std::sync::Counter = std::sync::counter(0);
    [>]start_once(once, runs, by);
    [>]start_once(once, runs, by);
    std::time::sleep_ms(20);
    start_once(once, runs, by);
    if (std::sync::once_is_done(once) == false) { return 0; };
    return std::sync::read(runs);
};

pro[exp] gather(text: str, by: int): int = {
    var[mut] words: vec[str] = { text + "one", text + "two" };
    var note: Note = { count = 2, text = text + "note" };
    var total: int = join([cln]note, [cln]words, 1 + by * by);
    when (by) { is(0) { return join([mov]note, [mov]words, by); } * { } };
    words.insert_at(by, [mov]text);
    return .len(words);
};
"#,
        )
        .expect("lib.fol should be writable");

        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "build", "--package-store-root"])
            .arg(store_root())
            .current_dir(&root)
            .output()
            .expect("the build should run");
        assert!(
            output.status.success(),
            "the library should build:\n{}{}",
            strip_ansi(&String::from_utf8_lossy(&output.stdout)),
            strip_ansi(&String::from_utf8_lossy(&output.stderr))
        );
        let prefix = root.join(".fol/install");

        let consumer = fixture.path().join("consumer.c");
        std::fs::write(
            &consumer,
            r#"#include "held.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static long resident_kib(void) {
    long total = 0, resident = 0;
    FILE *file = fopen("/proc/self/statm", "r");
    if (!file) return 0;
    if (fscanf(file, "%ld %ld", &total, &resident) != 2) resident = 0;
    fclose(file);
    return resident * (sysconf(_SC_PAGESIZE) / 1024);
}

int main(void) {
    int64_t n = -1;
    alarm(100);

    if (held_relay(5, &n) != FOL_STATUS_OK || n != 2) return 1;
    if (held_relay(0, &n) != FOL_STATUS_OK || n != 0) return 2;
    if (held_single(5, &n) != FOL_STATUS_OK || n != 2) return 3;
    if (held_single(0, &n) != FOL_STATUS_OK || n != 77) return 4;

    for (int i = 0; i < 200; i++)
        if (held_tally(0, &n) != FOL_STATUS_PANIC) return 5;
    if (held_tally(1, &n) != FOL_STATUS_OK || n != 302) return 6;

    if (held_refuse(0, &n) != FOL_STATUS_OK || n != 1) return 7;

    /* A fault in the first start of three leaves the start to the next. */
    if (held_begin(5, &n) != FOL_STATUS_OK || n != 3) return 14;
    if (held_begin(0, &n) != FOL_STATUS_OK || n != 2) return 15;

    static uint8_t letters[999];
    memset(letters, 'x', sizeof letters);
    fol_str_view_t text = { letters, sizeof letters };
    if (held_weigh(text, 3, &n) != FOL_STATUS_OK || n != 333) return 8;
    if (held_gather(text, 1, &n) != FOL_STATUS_OK || n != 3) return 9;
    long before = 0;
    for (int i = 0; i < 22000; i++) {
        if (i == 2000) before = resident_kib();
        if (held_weigh(text, 0, &n) != FOL_STATUS_PANIC) return 10;
        if (i % 4) continue;
        if (held_gather(text, 0, &n) != FOL_STATUS_PANIC) return 11;
        if (held_gather(text, 9, &n) != FOL_STATUS_PANIC) return 12;
    }
    long grown = resident_kib() - before;
    if (grown > 4096) {
        printf("faults leaked %ld KiB\n", grown);
        return 13;
    }
    puts("all cleanup checks passed");
    return 0;
}
"#,
        )
        .expect("the consumer should be writable");

        let binary = fixture.path().join("held_consumer");
        let link = Command::new(&cc)
            .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-I"])
            .arg(prefix.join("include"))
            .arg(&consumer)
            .arg(prefix.join("lib/libheld.a"))
            .args(["-lpthread", "-ldl", "-lm", "-o"])
            .arg(&binary)
            .output()
            .expect("the C compiler should run");
        assert!(
            link.status.success(),
            "the consumer failed to link:\n{}",
            String::from_utf8_lossy(&link.stderr)
        );
        let mut command = match emulator {
            Some(emulator) => {
                let mut command = Command::new(emulator);
                command.arg(&binary);
                command
            }
            None => Command::new(&binary),
        };
        let run = command.output().expect("the consumer should run");
        assert_eq!(
            (
                run.status.code(),
                String::from_utf8_lossy(&run.stdout).trim()
            ),
            (Some(0), "all cleanup checks passed"),
            "with {cc}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

/// A program linked with a shared library it never calls starts without it.
#[test]
fn an_unused_shared_library_is_not_a_load_dependency() {
    if c_compiler().is_none() {
        fol_testkit::skip("no C compiler on PATH");
        return;
    }
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_unused_shared");
    let root = fixture.path().join("app");
    std::fs::create_dir_all(root.join("src")).expect("package tree");
    std::fs::create_dir_all(root.join("lib")).expect("package tree");
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "app", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var lib = graph.add_shared_lib({ name = "extra", root = "lib/lib.fol", fol_model = "memo" });
    lib.set_abi_version({ major = 1, minor = 0 });
    lib.add_abi_export({ routine = "one", symbol = "extra_one" });
    var app = graph.add_exe({ name = "app", root = "src/main.fol", fol_model = "memo" });
    app.link(lib);
    graph.install(lib);
    graph.install(app);
    graph.add_run(app);
    return;
};
"#,
    )
    .expect("build.fol should be writable");
    std::fs::write(
        root.join("lib/lib.fol"),
        "fun[exp] one(): int = {\n    return 1;\n};\n",
    )
    .expect("lib.fol should be writable");
    std::fs::write(
        root.join("src/main.fol"),
        "pro[] main(): int = {\n    .echo(\"started\");\n    return 0;\n};\n",
    )
    .expect("main.fol should be writable");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "run", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the program should run");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("started"),
        "{text}{}",
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );
}

/// A contained panic finalizes what its own routine holds and nothing of the
/// routines above it, and a fault finalizes nothing.
#[test]
fn a_contained_panic_finalizes_its_own_routine_only() {
    let Some(cc) = c_compiler() else {
        fol_testkit::skip("no C compiler on PATH");
        return;
    };
    let fixture = fol_testkit::TempFixture::new("fol_v4_c_contained_finalizers");
    let root = fixture.path().join("ended");
    std::fs::create_dir_all(root.join("src")).expect("package tree");
    std::fs::write(
        root.join("build.fol"),
        r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "ended", version = "0.1.0", kind = "lib" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var lib = graph.add_static_lib({ name = "ended", root = "src/lib.fol", fol_model = "memo" });
    lib.set_abi_version({ major = 1, minor = 0 });
    lib.add_abi_export({ routine = "outer", symbol = "ended_outer" });
    graph.install(lib);
    return;
};
"#,
    )
    .expect("build.fol should be writable");
    std::fs::write(
        root.join("src/lib.fol"),
        r#"use std: pkg = {"std"};

typ Held()(fin): rec = { name: str };

pro (Held)finalize(): non = {
    .write("finalized " + self.name + "\n");
    return;
};

pro[] inner(form: int): int = {
    var held: Held = { name = "inner" };
    dfr { .write("deferred inner\n"); };
    if (form == 1) { panic "stop"; };
    var none: vec[int] = {};
    if (form == 2) { return none[form]; };
    assert (form == 0);
    return form;
};

pro[exp] outer(form: int): int = {
    var held: Held = { name = "outer" };
    dfr { .write("deferred outer\n"); };
    return inner(form);
};
"#,
    )
    .expect("lib.fol should be writable");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--package-store-root"])
        .arg(store_root())
        .current_dir(&root)
        .output()
        .expect("the build should run");
    assert!(
        output.status.success(),
        "the library should build:\n{}{}",
        strip_ansi(&String::from_utf8_lossy(&output.stdout)),
        strip_ansi(&String::from_utf8_lossy(&output.stderr))
    );
    let prefix = root.join(".fol/install");
    let consumer = fixture.path().join("consumer.c");
    std::fs::write(
        &consumer,
        r#"#include "ended.h"
#include <stdio.h>

int main(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    for (int form = 0; form < 4; form++) {
        int64_t n = 0;
        printf("form %d\n", form);
        fol_status_t status = ended_outer(form, &n);
        if (status != (form == 0 ? FOL_STATUS_OK : FOL_STATUS_PANIC)) return 1;
    }
    return 0;
}
"#,
    )
    .expect("consumer.c should be writable");
    let binary = fixture.path().join("consumer");
    let link = Command::new(cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(prefix.join("include"))
        .arg(&consumer)
        .arg(prefix.join("lib/libended.a"))
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&binary)
        .output()
        .expect("the C compiler should run");
    assert!(
        link.status.success(),
        "the consumer failed to link:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = Command::new(&binary)
        .output()
        .expect("the consumer should run");
    let expected = "form 0\ndeferred inner\nfinalized inner\ndeferred outer\nfinalized outer\n\
         form 1\ndeferred inner\nfinalized inner\nform 2\nform 3\n";
    assert_eq!(
        (run.status.code(), String::from_utf8_lossy(&run.stdout)),
        (Some(0), expected.into())
    );
}
