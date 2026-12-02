//! `lia` over `big` and `int`: positive cases are proved and kernel-checked,
//! false goals are refused.

mod common;

use common::*;

#[test]
fn lia_proves_the_integer_corpus() {
    let (s, r) = check_corpus("lia_big.sexp");
    assert_ok(&r);
    assert!(r.accepted.len() >= 29);
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn lia_refuses_false_integer_goals() {
    let (_, r) = check_corpus("lia_big_neg.sexp");
    assert!(
        r.accepted.is_empty(),
        "lia proved a false goal: {:?}",
        r.accepted
    );
    assert_eq!(r.errors.len(), 10);
    for e in &r.errors {
        assert_eq!(e.code(), "V1004", "{e}");
        assert!(e.message().contains("no linear certificate"), "{e}");
    }
}
