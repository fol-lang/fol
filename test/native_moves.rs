//! Programs that move, replace, lend and drop values, built every way.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "moves", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "moves", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

/// What the program prints, one number or text per line.
fn run(name: &str, arguments: &[&str]) -> Vec<String> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture = TempFixture::new("native_moves");
    let package = fixture.path().join("moves");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::copy(
        repository.join("test/moves").join(name),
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
        "{name} {arguments:?}: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let output = Command::new(package.join(".fol/install/bin/moves"))
        .output()
        .expect("run the program");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{name} {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

/// Checks that every build prints the same and returns the lines.
fn run_every_way(name: &str) -> Vec<String> {
    let plain = run(name, &[]);
    assert_eq!(run(name, &["--release"]), plain, "{name} with --release");
    assert_eq!(
        run(name, &["--sanitize", "address"]),
        plain,
        "{name} with --sanitize address"
    );
    plain
}

/// Checks that the program makes `count` values and drops each of them once.
fn assert_dropped_once(lines: &[String], count: usize) {
    let mut events: BTreeMap<u64, String> = BTreeMap::new();
    for number in lines.iter().filter_map(|line| line.parse::<u64>().ok()) {
        let event = match number / 100_000 {
            1 => "made ",
            2 => "dropped ",
            _ => continue,
        };
        events.entry(number % 100_000).or_default().push_str(event);
    }
    assert_eq!(events.len(), count, "{lines:?}");
    for (value, events) in events {
        assert_eq!(events, "made dropped ", "value {value}: {lines:?}");
    }
}

#[test]
fn every_value_is_finalized_exactly_once() {
    assert_dropped_once(&run_every_way("drops.fol"), 68);
}

#[test]
fn loops_move_and_fill_outer_bindings() {
    let lines = run_every_way("loops.fol");
    assert_dropped_once(&lines, 30);
    let rest: Vec<&str> = lines
        .iter()
        .filter(|line| line.len() < 6)
        .map(String::as_str)
        .collect();
    assert_eq!(rest.join(" "), "6 24 4 96 44 51 52 53 75 243");
}

#[test]
fn queued_and_selected_messages_are_finalized_once() {
    assert_eq!(
        run_every_way("channels.fol").join(" "),
        "returned 2 3 11 12 11 22 selected 21 31 32 left 33 refused 41 51 55 blocks 56 54 52 1"
    );
}

#[test]
fn types_with_the_same_fields_keep_their_own_claims() {
    let printed = run_every_way("claims.fol").join(" ");
    assert_eq!(printed, "6 302 201 6 205 204 1 9 403 1 5 406 207 9");
}

#[test]
fn fields_are_lent_and_moved_apart() {
    assert_eq!(
        run_every_way("fields.fol"),
        ["35", "35", "8", "8", "8", "1008", "9", "tag", "2001", "3", "12", "9", "tag"]
    );
}
