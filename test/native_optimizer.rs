//! Programs that have to do the same in a release build as in a debug build,
//! which leaves out the optimizer of the machine code.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "native_optimizer/random.rs"]
mod random;

use fol_testkit::TempFixture;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "optimized", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "optimized", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Builds the program with some more arguments and runs it.
fn run(source: &Path, arguments: &[&str]) -> Output {
    let fixture = TempFixture::new("native_optimizer");
    let package = fixture.path().join("optimized");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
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
        "{}: {}",
        source.display(),
        String::from_utf8_lossy(&build.stderr)
    );
    Command::new(package.join(".fol/install/bin/optimized"))
        .output()
        .expect("run the program")
}

/// Compares both builds. The program ends with `code`.
fn compare(name: &str, code: i32) {
    compare_file(&repository().join("test/optimizer").join(name), code);
}

fn compare_file(source: &Path, code: i32) {
    let (plain, optimized) = (run(source, &[]), run(source, &["--release"]));
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert_eq!(plain.status.code(), Some(code), "{}", text(&plain.stderr));
    assert!(!plain.stdout.is_empty());
    assert_eq!(
        text(&optimized.stdout),
        text(&plain.stdout),
        "{}",
        source.display()
    );
    assert_eq!(text(&optimized.stderr), text(&plain.stderr));
    assert_eq!(optimized.status.code(), plain.status.code());
}

#[test]
fn cases_that_share_a_place_are_told_apart() {
    compare("ways.fol", 0);
}

#[test]
fn ranges_of_a_value_are_told_apart() {
    compare("ranges.fol", 0);
}

#[test]
fn sets_of_ranges_are_told_apart() {
    compare("sets.fol", 0);
}

#[test]
fn bytes_that_trade_places_keep_their_values() {
    compare("swaps.fol", 0);
}

#[test]
fn large_records_are_copied_and_cleared_whole() {
    compare("blocks.fol", 0);
}

#[test]
fn texts_grow_without_changing_others() {
    compare("appends.fol", 0);
}

#[test]
fn texts_and_keys_are_found_whole() {
    compare("texts.fol", 0);
}

#[test]
fn routine_values_are_called_where_they_are_kept() {
    compare("closures.fol", 0);
}

#[test]
fn shared_texts_live_as_long_as_they_are_used() {
    compare("counts.fol", 0);
}

#[test]
fn repeated_arithmetic_keeps_its_checks() {
    compare("checked.fol", 101);
}

#[test]
fn rests_of_halving_are_told_apart() {
    compare("halves.fol", 0);
}

#[test]
fn tests_ahead_of_loops_fault_in_their_place() {
    compare("guards.fol", 101);
}

#[test]
fn routines_that_call_themselves_return_the_same() {
    compare("recursion.fol", 101);
}

#[test]
fn roots_and_quotients_in_pairs_are_the_same() {
    compare("floats.fol", 101);
}

#[test]
fn quotients_kept_side_by_side_are_the_same() {
    compare("shares.fol", 0);
}

#[test]
fn growing_vectors_keep_their_elements() {
    compare("vectors.fol", 0);
}

#[test]
fn truths_and_bytes_in_records_are_tested() {
    compare("flags.fol", 0);
}

#[test]
fn doubled_rounds_end_where_single_ones_do() {
    compare("rounds.fol", 101);
}

#[test]
fn sorted_numbers_are_in_order() {
    compare("sorting.fol", 0);
}

#[test]
fn records_of_narrow_fields_keep_each_field() {
    compare("fields.fol", 0);
}

#[test]
fn halves_of_even_numbers_are_exact() {
    compare("exact.fol", 0);
}

#[test]
fn random_programs_do_the_same() {
    const PROGRAMS: u64 = 64;
    const THREADS: u64 = 8;
    let fixture = TempFixture::new("random_programs");
    std::fs::create_dir_all(fixture.path()).expect("directory");
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let fixture = &fixture;
            scope.spawn(move || {
                for seed in (thread..PROGRAMS).step_by(THREADS as usize) {
                    let source = fixture.path().join(format!("random_{seed}.fol"));
                    std::fs::write(&source, random::program(seed)).expect("program");
                    compare_file(&source, 0);
                }
            });
        }
    });
}

#[test]
fn numbers_are_read_digit_by_digit() {
    compare("digits.fol", 0);
}

#[test]
fn long_blocks_are_used_again_whole() {
    compare("reuse.fol", 0);
}

#[test]
fn digests_of_all_lengths_are_right() {
    compare("digests.fol", 0);
}
