//! Programs with tasks, channels and mutexes that have to end with exact results.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "threads", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "threads", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;
const LIMIT: Duration = Duration::from_secs(60);

/// Builds the program with some more arguments and runs it within the limit.
fn run(name: &str, arguments: &[&str]) -> Output {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = TempFixture::new("native_threads");
    let package = fixture.path().join("threads");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::copy(
        repository.join("test/threads").join(name),
        package.join("src/main.fol"),
    )
    .expect("program");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(repository.join("lang/library"))
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    assert!(
        build.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let mut program = Command::new(package.join(".fol/install/bin/threads"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the program");
    let start = Instant::now();
    while program.try_wait().expect("wait for the program").is_none() {
        if start.elapsed() > LIMIT {
            program.kill().expect("stop the program");
            panic!("{name} {arguments:?} does not end");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    program.wait_with_output().expect("read the program")
}

/// Runs the debug and the release build and compares what they print.
fn expect(name: &str, lines: &[&str]) {
    for arguments in [&[][..], &["--release"][..]] {
        let output = run(name, arguments);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name} {arguments:?}: {stderr}"
        );
        assert_eq!(
            stdout.lines().collect::<Vec<_>>(),
            lines,
            "{name} {arguments:?}"
        );
    }
}

#[test]
fn receivers_end_after_the_last_holder_of_a_sender() {
    expect(
        "senders.fol",
        &["8", "9", "0", "0", "0", "7", "3", "0", "0"],
    );
}

#[test]
fn messages_nobody_receives_are_finalized_once() {
    expect(
        "files.fol",
        &[
            "1",
            "2",
            "handed over",
            "3",
            "record",
            "4",
            "early",
            "5",
            "turns",
            "10",
            "11",
        ],
    );
}

#[test]
fn many_tasks_lose_no_update_and_no_message() {
    expect("stress.fol", &["32000", "5000", "22400"]);
}
