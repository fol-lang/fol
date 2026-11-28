//! P6: lawful standards. Laws in `std` bodies become proof obligations of
//! each conforming type, checked against the law instantiated at that type;
//! the built-in `ord` and `eq` standards carry their laws for every built-in
//! ordered type.

mod common;
mod rsupport;

use fol_proof::front::{check, ProofOptions, ProofOutcome};

fn run(rel: &str) -> ProofOutcome {
    let path = rsupport::repo_root().join(rel);
    let (input, lowered) = rsupport::front_path(&path).unwrap_or_else(|e| panic!("{rel}: {e}"));
    let lowered = lowered.unwrap_or_else(|e| panic!("{rel} lowers: {e}"));
    check(&input, Some(&lowered), &ProofOptions::default())
}

fn messages(out: &ProofOutcome) -> Vec<String> {
    out.diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect()
}

#[test]
fn every_law_is_certified_at_the_conforming_type() {
    let out = run("test/proof/accept/lawful.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for law in ["refl", "trans", "total"] {
        let cert = format!("::Score::ord_like::{law}");
        let v = out
            .verdicts
            .iter()
            .find(|v| v.path.ends_with(&cert))
            .unwrap_or_else(|| panic!("no obligation `{cert}`"));
        assert!(v.accepted && v.theorem, "{v:?}");
    }
    assert!(
        out.reflected.iter().any(|r| r.ends_with("::Score::le")),
        "the receiver routine is reflected: {:?}",
        out.reflected
    );
    let s = out.session.expect("a session");
    s.recheck_fresh()
        .expect("certificates re-check in a fresh kernel");
}

#[test]
fn an_unproven_law_is_v1008_at_the_claim() {
    let out = run("test/proof/reject/law_missing.fol");
    let msgs = messages(&out);
    assert_eq!(out.diagnostics.len(), 1, "{msgs:#?}");
    let d = &out.diagnostics[0];
    assert_eq!(d.error.code(), "V1008", "{msgs:#?}");
    assert_eq!((d.line, d.column), (11, 5), "{msgs:#?}");
    assert!(d.error.message().contains("thm (Cell)nonneg"), "{msgs:#?}");
    assert!(
        d.error
            .message()
            .contains("`smp size` and `unf size; lia` did not prove it"),
        "the tried tactics are named: {msgs:#?}"
    );
}

#[test]
fn a_law_without_a_proof_is_tried_automatically() {
    let out = run("test/proof/accept/law_automatic.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for law in ["nonneg", "capped", "steady"] {
        let cert = format!("::Cell::pos::{law}");
        let v = out
            .verdicts
            .iter()
            .find(|v| v.path.ends_with(&cert))
            .unwrap_or_else(|| panic!("no obligation `{cert}`"));
        assert!(v.accepted && v.axioms.is_empty(), "{v:?}");
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_shared_law_name_is_proved_per_standard() {
    let out = run("test/proof/accept/law_shared.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for cert in ["::Tally::small::fits", "::Tally::paired::fits"] {
        let v = out
            .verdicts
            .iter()
            .find(|v| v.path.ends_with(cert))
            .unwrap_or_else(|| panic!("no obligation `{cert}`"));
        assert!(v.accepted, "{v:?}");
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_user_standard_bounds_a_theorem() {
    let out = run("test/proof/accept/law_bound.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for thm in [
        "::rank_nonneg",
        "::card_nonneg",
        "::le_self",
        "::money_le_self",
    ] {
        let v = out
            .verdicts
            .iter()
            .find(|v| v.path.ends_with(thm))
            .unwrap_or_else(|| panic!("no theorem `{thm}`"));
        assert!(v.accepted && v.axioms.is_empty(), "{v:?}");
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_default_body_is_reflected_as_the_types_routine() {
    let out = run("test/proof/accept/law_default_body.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    assert!(
        out.reflected.iter().any(|r| r.ends_with("::Cell::size")),
        "{:?}",
        out.reflected
    );
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn laws_take_generics_of_their_own() {
    let out = run("test/proof/accept/law_generic.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for cert in ["::Team::scored::order", "::Team::scored::pick"] {
        let v = out
            .verdicts
            .iter()
            .find(|v| v.path.ends_with(cert))
            .unwrap_or_else(|| panic!("no obligation `{cert}`"));
        assert!(v.accepted, "{v:?}");
    }
}

#[test]
fn an_unqualified_shared_law_is_ambiguous() {
    let out = run("test/proof/reject/law_ambiguous.fol");
    let msgs = messages(&out);
    assert_eq!(out.diagnostics.len(), 2, "{msgs:#?}");
    for d in &out.diagnostics {
        assert_eq!(d.error.code(), "V1008", "{msgs:#?}");
        assert!(d.error.message().contains("is ambiguous"), "{msgs:#?}");
    }
}

#[test]
fn a_proof_of_another_statement_is_refused_by_the_kernel() {
    let out = run("test/proof/reject/law_mismatch.fol");
    let msgs = messages(&out);
    assert_eq!(out.diagnostics.len(), 1, "{msgs:#?}");
    let e = &out.diagnostics[0].error;
    assert_eq!(e.code(), "V1008", "{msgs:#?}");
    assert!(e.message().contains("r0 <= 1"), "{msgs:#?}");
    assert!(
        out.verdicts
            .iter()
            .any(|v| v.path.ends_with("::Cell::pos::nonneg") && !v.accepted),
        "{:?}",
        out.verdicts
    );
}

#[test]
fn a_false_law_fails_with_its_goal() {
    let out = run("test/proof/reject/law_false.fol");
    let msgs = messages(&out);
    assert_eq!(out.diagnostics.len(), 1, "{msgs:#?}");
    let e = &out.diagnostics[0].error;
    assert_eq!(e.code(), "V1004", "{msgs:#?}");
    assert!(e.message().contains("|- "), "{msgs:#?}");
}

/// A verdict accepted with no axioms, by path suffix.
fn proved(out: &ProofOutcome, suffix: &str) {
    let v = out
        .verdicts
        .iter()
        .find(|v| v.path.ends_with(suffix))
        .unwrap_or_else(|| panic!("no verdict `{suffix}`: {:?}", out.verdicts));
    assert!(v.accepted && v.theorem && v.axioms.is_empty(), "{v:?}");
}

#[test]
fn a_generic_type_proves_its_laws_for_every_instance() {
    let out = run("test/proof/accept/law_generic_type.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for cert in [
        "::Box::sized::floor",
        "::Box::sized::above",
        "::Box[int]::sized::floor",
        "::Box[int]::sized::above",
        "::Box[str]::sized::floor",
        "::Box[str]::sized::above",
    ] {
        proved(&out, cert);
    }
    for routine in ["::Box::size", "::Box[int]::size", "::Box[str]::size"] {
        assert!(
            out.reflected.iter().any(|r| r.ends_with(routine)),
            "`{routine}` is reflected: {:?}",
            out.reflected
        );
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_bounded_theorem_applies_at_a_generic_instance() {
    let out = run("test/proof/accept/law_generic_bound.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for thm in ["::size_nonneg", "::box_int", "::box_bol"] {
        proved(&out, thm);
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_generic_record_reflects_once_over_its_generics() {
    let out = run("test/proof/accept/reflect_generic.fol");
    assert!(out.is_ok(), "{:#?}", messages(&out));
    for thm in ["::box_size", "::box_get", "::box_count", "::use_box_nonneg"] {
        proved(&out, thm);
    }
    let s = out.session.expect("a session");
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_generic_law_false_for_every_instance_fails_with_its_goal() {
    let out = run("test/proof/reject/law_generic_false.fol");
    let msgs = messages(&out);
    assert_eq!(out.diagnostics.len(), 1, "{msgs:#?}");
    let e = &out.diagnostics[0].error;
    assert_eq!(e.code(), "V1004", "{msgs:#?}");
    assert!(e.message().contains("|- "), "{msgs:#?}");
    assert!(
        !out.verdicts
            .iter()
            .any(|v| v.path.contains("::Box[int]::pos::") && v.accepted),
        "no instance is certified: {:?}",
        out.verdicts
    );
}

/// Every built-in ordered type: the numbers, every integer width, and the
/// booleans, characters, and strings.
const BUILTIN: &[&str] = &[
    "nat", "big", "int", "i8", "i16", "i32", "i128", "arch", "u8", "u16", "u32", "u64", "u128",
    "uarch", "bol", "chr", "str",
];

/// The four `ord` laws and the three `eq` laws at each built-in type,
/// through the standards' own projections.
#[test]
fn the_builtin_standards_carry_their_laws() {
    let mut text = String::from("(namespace builtin)\n");
    for t in BUILTIN {
        text.push_str(&format!(
            "(thm refl_{t} () ((a {t})) (<= a a) (qed (ord::refl a)))
(thm antisymm_{t} () ((a {t}) (b {t})) (-> (<= a b) (<= b a) (== a b))
  (fix h1 h2) (rew (ord::antisymm a b h1 h2)))
(thm trans_{t} () ((a {t}) (b {t}) (c {t})) (-> (<= a b) (<= b c) (<= a c))
  (fix h1 h2) (qed (ord::trans a b c h1 h2)))
(thm total_{t} () ((a {t}) (b {t})) (or (<= a b) (<= b a)) (qed (ord::total a b)))
"
        ));
    }
    for t in BUILTIN {
        text.push_str(&format!(
            "(thm beq_refl_{t} () ((a {t})) (== (eqs::beq a a) true) (qed (eqs::refl a)))
(thm beq_symm_{t} () ((a {t}) (b {t})) (-> (== (eqs::beq a b) true) (== (eqs::beq b a) true))
  (fix h) (qed (eqs::symm a b h)))
(thm beq_trans_{t} () ((a {t}) (b {t}) (c {t}))
  (-> (== (eqs::beq a b) true) (== (eqs::beq b c) true) (== (eqs::beq a c) true))
  (fix h1 h2) (qed (eqs::trans a b c h1 h2)))
"
        ));
    }
    text.push_str(
        "(thm generic_antisymm ((T ord)) ((a T) (b T)) (-> (<= a b) (<= b a) (== a b))
  (fix h1 h2) (qed (ord::antisymm a b h1 h2)))
(thm generic_total ((T ord)) ((a T) (b T)) (or (<= a b) (<= b a)) (qed (ord::total a b)))
",
    );
    let (s, r) = common::check_text("builtin_laws", &text);
    common::assert_ok(&r);
    s.recheck_fresh().expect("fresh kernel re-check");
}

/// `<=` on `bol`, `chr`, and `str` is the instance's order: closed facts are
/// decided by evaluation, and false ones are refused.
#[test]
fn builtin_orders_decide_closed_facts() {
    let (_, r) = common::check_text(
        "builtin_closed",
        r#"(thm bol_lt () () (<= false true) rfl)
(thm str_lex () () (<= "ab" "b") rfl)
(thm str_prefix () () (<= "ab" "abc") rfl)"#,
    );
    common::assert_ok(&r);
    let (_, bad) = common::check_text(
        "builtin_false",
        r#"(thm bad ((T ord)) ((a T) (b T)) (<= a b) (qed (ord::refl a)))
(thm bad_bol () () (<= true false) (qed (ord::refl true)))
(thm bad_str () () (<= "b" "ab") rfl)"#,
    );
    assert!(bad.accepted.is_empty(), "{:?}", bad.accepted);
    assert_eq!(bad.errors.len(), 3);
}
