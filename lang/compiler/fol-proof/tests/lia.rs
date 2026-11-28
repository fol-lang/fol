//! `lia`: positive cases are proved (and kernel-checked); false goals fail.

mod common;

use common::*;

#[test]
fn lia_proves_the_linear_corpus() {
    let (s, r) = check_corpus("lia.sexp");
    assert_ok(&r);
    assert!(r.accepted.len() >= 20);
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn lia_refuses_false_goals() {
    let (_, r) = check_corpus("lia_neg.sexp");
    assert!(
        r.accepted.is_empty(),
        "lia proved a false goal: {:?}",
        r.accepted
    );
    assert_eq!(r.errors.len(), 8);
    for e in &r.errors {
        assert_eq!(e.code(), "V1004", "{e}");
        assert!(e.message().contains("no linear certificate"), "{e}");
    }
}
