//! The P2 gate: the core-tactic corpus of `nat` and `lst` lemmas.

mod common;

use common::*;

#[test]
fn p2_core_corpus() {
    let (s, r) = check_corpus("p2_core.sexp");
    assert_ok(&r);
    let thms = r.tactic_counts.len();
    let tactics: usize = r.tactic_counts.values().sum();
    println!("p2 core corpus: {thms} theorems, {tactics} tactics");
    assert!(thms >= 50, "only {thms} theorems");
    let fresh = s.recheck_fresh().expect("fresh kernel re-check");
    assert!(fresh > 0);
}
