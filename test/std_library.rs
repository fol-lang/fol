//! Programs that run the routines of the bundled library with plain and extreme
//! input. Both builds have to print the recorded text.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "library", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "library", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Builds one program and runs it in an empty folder with a fixed environment.
fn run(name: &str, arguments: &[&str]) -> Output {
    let fixture = TempFixture::new("std_library");
    let package = fixture.path().join("library");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    let source = repository().join("test/std").join(format!("{name}.fol"));
    std::fs::copy(source, package.join("src/main.fol")).expect("program");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .args(arguments)
        .arg("--std-root")
        .arg(repository().join("lang/library"))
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
    let place = fixture.path().join("run");
    std::fs::create_dir_all(&place).expect("folder to run in");
    Command::new("sh")
        .args(["-c", "umask 022; exec \"$0\""])
        .arg(package.join(".fol/install/bin/library"))
        .current_dir(&place)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &place)
        .env("TMPDIR", &place)
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .output()
        .expect("run the program")
}

/// Runs both builds, which end with `code` and print the recorded text.
fn check(name: &str, code: i32) {
    let recorded = repository().join("test/std").join(format!("{name}.txt"));
    if std::env::var_os("FOL_EXPECTED_UPDATE").is_some() {
        let output = run(name, &[]);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{name} debug: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::write(&recorded, &output.stdout).expect("write recorded text");
        let release = run(name, &["--release"]);
        assert_eq!(
            String::from_utf8_lossy(&release.stdout),
            String::from_utf8_lossy(&output.stdout),
            "{name} release mismatch"
        );
        assert_eq!(release.status.code(), Some(code), "{name} release");
        return;
    }
    let expected = std::fs::read(&recorded).expect("recorded text");
    for arguments in [&[][..], &["--release"][..]] {
        let output = run(name, arguments);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert_eq!(
            text(&output.stdout),
            text(&expected),
            "{name} {arguments:?}: {}",
            text(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(code), "{name} {arguments:?}");
    }
}

macro_rules! programs {
    ($($name:ident: $code:literal,)*) => {
        $(
            #[test]
            fn $name() {
                check(stringify!($name), $code);
            }
        )*
    };
}

programs! {
    arithmetic: 0,
    buffered: 0,
    calendar: 0,
    characters: 101,
    clocks: 0,
    closures: 0,
    commands: 0,
    counters: 0,
    csv: 0,
    csv_tables: 0,
    decoding: 0,
    deep_values: 0,
    descriptors: 0,
    digests: 0,
    documented: 0,
    encodings: 0,
    enhanced_surface: 0,
    extremes: 101,
    files: 0,
    folders: 0,
    formatting: 0,
    grids: 0,
    handles: 0,
    heaps: 0,
    into_handles: 0,
    json_flat: 0,
    json_text: 0,
    json_tree: 0,
    json_values: 0,
    lanes: 0,
    leaks: 0,
    lent_bytes: 0,
    maps: 0,
    names: 0,
    numbers: 0,
    paths: 0,
    peers: 0,
    processes: 0,
    queues: 0,
    random: 0,
    rationals: 0,
    report: 0,
    sets: 0,
    sockets: 0,
    sync_cells: 0,
    sync_waits: 101,
    terminals: 0,
    text_building: 0,
    text_edges: 0,
    text_parsing: 0,
    text_search: 0,
    typed_lines: 0,
    uring: 0,
    vectors: 0,
}

/// Only the routines of the library make a set, so its order always holds.
#[test]
fn a_set_cannot_be_made_from_unsorted_parts() {
    for (value, reason) in [
        ("{ items = {9, 1, 2, 1} }", "expects 'Sorted[int]'"),
        (
            "{ items = std::sets::Sorted::Held({9, 1, 2, 1}) }",
            "could not resolve",
        ),
    ] {
        let fixture = TempFixture::new("std_library_set");
        std::fs::create_dir_all(fixture.path().join("src")).expect("package");
        std::fs::write(fixture.path().join("build.fol"), BUILD).expect("build file");
        let source = format!(
            "use std: pkg = {{\"std\"}};\n\
             pro[] main(): int = {{\n\
                 var set: std::sets::Set[int] = {value};\n\
                 return std::sets::len([bor]set);\n\
             }};\n"
        );
        std::fs::write(fixture.path().join("src/main.fol"), source).expect("program");
        let output = Command::new(env!("CARGO_BIN_EXE_folc"))
            .args(["code", "check", "--std-root"])
            .arg(repository().join("lang/library"))
            .current_dir(fixture.path())
            .env("NO_COLOR", "1")
            .env("FOL_CACHE_DIR", fixture.path().join("cache"))
            .output()
            .expect("run folc");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted: {value}");
        assert!(message.contains(reason), "{value}: {message}");
    }
}
