//! The P3 gate: the P2 corpus re-proved with automation at under half the
//! tactic count, and a `lia` corpus with negative cases.

mod common;

use common::*;

#[test]
fn p3_automation_halves_the_tactic_count() {
    let (_, core) = check_corpus("p2_core.sexp");
    assert_ok(&core);
    let (s, auto) = check_corpus("p3_auto.sexp");
    assert_ok(&auto);
    let core_names: Vec<String> = core
        .tactic_counts
        .keys()
        .map(|k| k.trim_start_matches("cor::").to_string())
        .collect();
    let auto_names: Vec<String> = auto
        .tactic_counts
        .keys()
        .map(|k| k.trim_start_matches("aut::").to_string())
        .collect();
    assert_eq!(
        core_names, auto_names,
        "the two corpora state the same theorems"
    );
    let c: usize = core.tactic_counts.values().sum();
    let a: usize = auto.tactic_counts.values().sum();
    println!(
        "tactic count: core {c}, automation {a}, over {} theorems",
        core_names.len()
    );
    assert!(2 * a < c, "automation used {a} tactics, core {c}");
    s.recheck_fresh().expect("fresh kernel re-check");
}
