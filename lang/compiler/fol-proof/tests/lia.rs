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

#[test]
fn lia_proves_the_parity_corpus() {
    let (s, r) = check_corpus("lia_parity.sexp");
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 15);
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn lia_refuses_false_parity_goals() {
    let (_, r) = check_corpus("lia_parity_neg.sexp");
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

#[test]
fn lia_stops_short_of_omega_shadows() {
    let text = "(namespace omg)\n\
        (thm pugh () ((x nat) (y nat))\n\
          (-> (<= 27 (+ (* 11 x) (* 13 y))) (<= (+ (* 11 x) (* 13 y)) 45)\n\
              (<= (* 9 y) (+ (* 7 x) 10)) (<= (* 7 x) (+ (* 9 y) 4)) false) lia)\n";
    let (_, r) = check_text("omega.sexp", text);
    assert!(r.accepted.is_empty(), "{:?}", r.accepted);
    assert_eq!(r.errors.len(), 1);
    assert_eq!(r.errors[0].code(), "V1004", "{}", r.errors[0]);
}
