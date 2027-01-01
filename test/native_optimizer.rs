//! Programs that have to do the same in a release build as in a debug build,
//! which leaves out the optimizer of the machine code.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "native_optimizer/containers.rs"]
mod containers;
#[path = "native_optimizer/generics.rs"]
mod generics;
#[path = "native_optimizer/mixed.rs"]
mod mixed;
#[path = "native_optimizer/random.rs"]
mod random;
#[path = "native_optimizer/rounds.rs"]
mod rounds;
#[path = "native_optimizer/shapes.rs"]
mod shapes;
#[path = "native_optimizer/tables.rs"]
mod tables;
#[path = "native_optimizer/wide.rs"]
mod wide;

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
    Command::new(build(&fixture, source, arguments))
        .output()
        .expect("run the program")
}

/// Builds the program with some more arguments.
fn build(fixture: &TempFixture, source: &Path, arguments: &[&str]) -> PathBuf {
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
    package.join(".fol/install/bin/optimized")
}

/// Compares both builds. The program ends with `code`.
fn compare(name: &str, code: i32) {
    compare_file(&repository().join("test/optimizer").join(name), code);
}

/// Compares both builds, which also have to print these lines.
fn compare_lines(name: &str, lines: &[String]) {
    let source = repository().join("test/optimizer").join(name);
    let printed = compare_ends(&source, &[0]);
    assert_eq!(printed.lines().collect::<Vec<_>>(), lines, "{name}");
}

fn compare_file(source: &Path, code: i32) {
    assert!(!compare_ends(source, &[code]).is_empty());
}

/// Compares both builds and returns what they print. The program ends with one
/// of the codes.
fn compare_ends(source: &Path, codes: &[i32]) -> String {
    let (plain, optimized) = (run(source, &[]), run(source, &["--release"]));
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let is_expected = plain
        .status
        .code()
        .is_some_and(|code| codes.contains(&code));
    assert!(is_expected, "{:?}: {}", plain.status, text(&plain.stderr));
    assert_eq!(
        text(&optimized.stdout),
        text(&plain.stdout),
        "{}",
        source.display()
    );
    assert_eq!(text(&optimized.stderr), text(&plain.stderr));
    assert_eq!(optimized.status.code(), plain.status.code());
    text(&plain.stdout)
}

/// Compares the builds of the programs for the first `count` seeds.
fn compare_random(name: &str, count: u64, codes: &[i32], program: fn(u64) -> String) {
    const THREADS: u64 = 8;
    let fixture = TempFixture::new(name);
    std::fs::create_dir_all(fixture.path()).expect("directory");
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let fixture = &fixture;
            scope.spawn(move || {
                for seed in (thread..count).step_by(THREADS as usize) {
                    let source = fixture.path().join(format!("{name}_{seed}.fol"));
                    std::fs::write(&source, program(seed)).expect("program");
                    compare_ends(&source, codes);
                }
            });
        }
    });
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
    compare_random("random_programs", 64, &[0], random::program);
}

/// A number that ends the program ends it in the same way at every place of a row.
#[test]
fn rows_end_at_the_same_number() {
    const LOOPS: usize = 24;
    let source = repository().join("test/optimizer/lane_faults.fol");
    let [one, two] = [(), ()].map(|()| TempFixture::new("native_optimizer"));
    let plain = build(&one, &source, &[]);
    let optimized = build(&two, &source, &["--release"]);
    std::thread::scope(|scope| {
        for which in 0..LOOPS {
            let (plain, optimized) = (&plain, &optimized);
            scope.spawn(move || {
                let mut faults = 0;
                for (size, place) in [17, 40, 70]
                    .into_iter()
                    .flat_map(|size| (0..size).map(move |place| (size, place)))
                {
                    let other = (place * 7 + 3) % size;
                    let arguments = [which, size, place, other].map(|number| number.to_string());
                    let run = |program: &Path| {
                        let output = Command::new(program).args(&arguments).output().unwrap();
                        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                        let code = output.status.code();
                        (code, text(&output.stdout), text(&output.stderr))
                    };
                    let expected = run(plain);
                    assert_eq!(run(optimized), expected, "{arguments:?}");
                    faults += usize::from(expected.0 == Some(101));
                }
                assert!(faults > 60, "{which}: {faults} faults");
            });
        }
    });
}

#[test]
fn tables_of_jumps_are_found_wherever_they_lie() {
    compare_random("table_programs", 12, &[0], tables::program);
}

#[test]
fn rounds_that_run_side_by_side_do_the_same() {
    compare_random("wide_programs", 40, &[0, 101], wide::program);
}

#[test]
fn values_of_every_kind_stay_the_same() {
    compare_random("mixed_programs", 8, &[0, 101], mixed::program);
}

#[test]
fn clones_of_containers_share_nothing() {
    compare("clones.fol", 0);
}

#[test]
fn random_clones_of_containers_share_nothing() {
    compare_random("cloned_programs", 32, &[0], containers::program);
}

#[test]
fn shapes_with_random_numbers_do_the_same() {
    compare_random("shaped_programs", 8, &[0, 101], shapes::program);
}

#[test]
fn generic_routines_do_what_plain_ones_do() {
    const PROGRAMS: u64 = 8;
    compare_random("generic_programs", PROGRAMS, &[0], generics::program);
    let fixture = TempFixture::new("plain_programs");
    std::fs::create_dir_all(fixture.path()).expect("directory");
    for seed in 0..PROGRAMS / 2 {
        let text = generics::program(seed);
        let sources = [text.clone(), generics::without_constraints(&text)];
        let printed = [0, 1].map(|at| {
            let source = fixture.path().join(format!("{seed}_{at}.fol"));
            std::fs::write(&source, &sources[at]).expect("program");
            let output = run(&source, &[]);
            assert!(output.status.success(), "{seed}");
            output.stdout
        });
        assert_eq!(printed[0], printed[1], "{seed}");
    }
}

#[test]
fn small_choices_read_only_what_is_there() {
    compare("choices.fol", 0);
}

#[test]
fn loops_up_to_the_lesser_number_keep_their_checks() {
    compare("limits.fol", 101);
}

#[test]
fn loops_up_to_the_greater_number_keep_their_checks() {
    compare("heights.fol", 101);
}

#[test]
fn numbers_near_the_least_short_one_are_told_apart() {
    compare("least.fol", 0);
}

#[test]
fn loops_without_an_end_are_built() {
    compare("endless.fol", 0);
}

#[test]
fn routines_that_call_each_other_are_built() {
    compare("rings.fol", 0);
}

#[test]
fn truths_that_are_lent_are_read() {
    let mut lines = Vec::new();
    for i in 0..8 {
        let (set, m, n) = (i & 1 == 1, i & 2 == 2, i > 3);
        let parts = [n && m, n || m, set && m, (m && n) || set, !(m && set), n];
        let bits = parts.iter().enumerate();
        let sum: i32 = bits.map(|(at, &part)| i32::from(part) << at).sum();
        lines.extend([sum.to_string(), (m && n).to_string()]);
    }
    compare_lines("truths.fol", &lines);
}

#[test]
fn values_lent_to_generic_routines_are_found() {
    let lines = [
        "17", "53", "12", "12", "202", "96", "15", "37", "53", "2", "53", "33", "8", "33", "c3",
    ];
    compare_lines("lent.fol", &lines.map(String::from));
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

#[test]
fn fallbacks_may_leave_the_routine() {
    compare("enders.fol", 101);
}

#[test]
fn nothing_follows_where_every_way_leaves() {
    let lines = [
        "20", "0", "4", "on", "101", "9", "6", "7", "out", "1", "6", "5", "10", "8", "0", "1",
        "11", "20",
    ];
    compare_lines("leavers.fol", &lines.map(String::from));
}

#[test]
fn lent_numbers_are_operands_and_selectors() {
    let lines = [
        "more", "4", "-9", "nine", "eight", "nine", "both", "1", "-72", "19", "33", "-3", "true",
        "true", "15", "3", "12", "true", "4", "true", "10", "ababx",
    ];
    compare_lines("numbers.fol", &lines.map(String::from));
}

#[test]
fn plain_reads_come_before_the_call() {
    let lines = [
        "33",
        "7",
        "15",
        "159",
        "a longer name than a word 5/new",
        "new",
        "vec[1, 8, 1]",
        "s77/s77zz/s77",
        "s77zz/s77zzzz/s77zzk",
        "abcdefghijklmnopqrstuvwxyz4",
        "27",
        "vec[gone, b]",
    ];
    compare_lines("copies.fol", &lines.map(String::from));
}

#[test]
fn promised_routines_are_found_through_borrows() {
    let lines = [
        "eye!", "eye!", "57", "own", "own", "33", "10100017", "23", "43", "9", "7", "4", "3",
        "lent", "plain", "4",
    ];
    compare_lines("promises.fol", &lines.map(String::from));
}

#[test]
fn pointers_are_put_into_optional_places() {
    let lines = ["3", "linked", "7", "8", "-1"];
    compare_lines("chains.fol", &lines.map(String::from));
}

#[test]
fn tests_with_one_way_out_are_joined() {
    compare("joined.fol", 0);
}

#[test]
fn entries_with_a_finalizer_are_built_and_finished() {
    let lines = [
        "finished", "finished", "end", "finished", "finished", "finished", "finished",
    ];
    compare_lines("states.fol", &lines.map(String::from));
}
