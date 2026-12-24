//! Faults of FOL programs: the message, the exit status and the output printed
//! before, in debug and release builds.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "faults", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "faults", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

fn build(fixture: &TempFixture, source: &str, arguments: &[&str]) -> PathBuf {
    let package = fixture.path().join("faults");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::write(package.join("src/main.fol"), source).expect("program");
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(library)
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    let errors = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{errors}\n{source}");
    package.join(".fol/install/bin/faults")
}

fn run(source: &str, arguments: &[&str]) -> Output {
    let fixture = TempFixture::new("native_runtime_faults");
    let program = build(&fixture, source, arguments);
    Command::new(program).output().expect("run the program")
}

/// Runs both builds, which have to print the texts and end with status 101.
fn faults(source: &str, printed: &str, message: &str) {
    for arguments in [&[][..], &["--release"]] {
        let output = run(source, arguments);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert_eq!(text(&output.stderr), message, "{arguments:?}\n{source}");
        assert_eq!(text(&output.stdout), printed, "{arguments:?}\n{source}");
        assert_eq!(output.status.code(), Some(101), "{arguments:?}\n{source}");
    }
}

const OVERFLOW: &str = "fol runtime fault: stack overflow\n";

const DEEP: &str = r#"
fun[] deep(n: int): int = {
    if (n == 0) { return 0; };
    return 1 + deep(n - 1) * 3 % 7;
};
"#;

#[test]
fn a_stack_overflow_is_reported() {
    let main = r#"
pro[] main(): int = {
    .echo("line");
    .write("part");
    return deep(1000000000);
};
"#;
    faults(&format!("{DEEP}{main}"), "line\npart", OVERFLOW);
}

#[test]
fn a_stack_overflow_inside_the_runtime_is_reported() {
    let source = r#"
fun[] deep(n: int, text: str): int = {
    var longer: str = text + "x";
    return 1 + deep(n + 1, longer) % 7;
};
pro[] main(): int = {
    .write("part");
    return deep(1, "");
};
"#;
    faults(source, "part", OVERFLOW);
}

#[test]
fn a_stack_overflow_in_a_task_is_reported() {
    let awaited = r#"
pro[] main(): int = {
    .write("part");
    var task: evt[int] = deep(1000000000) | async;
    return task | await;
};
"#;
    faults(&format!("{DEEP}{awaited}"), "part", OVERFLOW);
    let spawned = r#"
pro[] work(): non = { .echo(deep(1000000000)); };
pro[] main(): int = {
    .write("part");
    [>]work();
    return 0;
};
"#;
    faults(&format!("{DEEP}{spawned}"), "part", OVERFLOW);
}

#[test]
fn a_task_has_two_megabytes_of_stack() {
    let main = r#"
pro[] main(): int = {
    var task: evt[int] = deep(30000) | async;
    .echo(task | await);
    return 0;
};
"#;
    for arguments in [&[][..], &["--release"]] {
        let output = run(&format!("{DEEP}{main}"), arguments);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
    }
}
