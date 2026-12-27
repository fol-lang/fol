//! `aut`: congruence closure, and the decision procedures behind one name.

mod rsupport;

use fol_proof::front::{check, ProofOptions, ProofOutcome};

fn outcome(name: &str, source: &str) -> ProofOutcome {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    check(&input, lowered.as_ref().ok(), &ProofOptions::default())
}

fn messages(outcome: &ProofOutcome) -> String {
    let texts = outcome.diagnostics.iter().map(|d| d.error.to_string());
    texts.collect::<Vec<_>>().join("\n")
}

const TRUE: &str = r#"
thm same_result(f: {fun (x: big): big}; a, b: big): a == b -> f(a) == f(b) = prf { aut; };

thm twice(f: {fun (x: big): big}; a: big): f(f(f(a))) == a -> f(f(f(f(f(a))))) == a -> f(a) == a = prf { aut; };

thm two_arguments(f: {fun (x, y: big): big}; a, b, c, d: big):
    a == b -> c == d -> f(a, c) == f(b, d) = prf { aut; };

thm through_a_chain(f: {fun (x: big): big}; a, b, c, d: big):
    a == b -> c == b -> c == d -> f(a) == f(d) = prf { aut; };

thm a_property_moves(p: {fun (x: big): prp}; a, b: big): a == b -> p(a) -> p(b) = prf { aut; };

thm unequal_results(f: {fun (x: big): big}; a, b: big): f(a) != f(b) -> a != b = prf { aut; };

thm with_arithmetic(f: {fun (x: big): big}; a, b: big): a == b -> f(a) <= 3 -> f(b) < 5 = prf { aut; };

thm both_sides(f: {fun (x: big): big}; a, b: big): a == b -> f(a) == f(b) and b <= a = prf { aut; };

typ[gho] shape: ent = {
    con dot;
    con round(size: big);
};

thm tags_differ(size: big; s: shape): s == shape::dot -> s == shape::round(size) -> 1 == 2 = prf { aut; };

thm lengths(xs, ys: lst[big]): xs == ys -> lst::len(xs) <= 4 -> lst::len(ys) < 5 = prf { aut; };

thm linear(a, b: int): a < b -> a + 1 <= b = prf { aut; };

thm square(x: int): (x + 1) * (x + 1) == x * x + 2 * x + 1 = prf { aut; };

fun low_bits(x: int): int = { return .bit_and(x, 7); };

thm bits(x: int): low_bits(x) <= 7 = prf { unf low_bits; aut; };
"#;

#[test]
fn aut_closes_goals_of_every_kind() {
    let found = outcome("aut_true", TRUE);
    assert!(found.is_ok(), "{}", messages(&found));
    let theorems = found.theorems().count();
    assert_eq!(theorems, TRUE.matches("\nthm ").count());
    let clean = |v: &fol_proof::front::Verdict| v.accepted && v.axioms.is_empty();
    assert!(found.theorems().all(clean));
}

#[test]
fn aut_proves_nothing_false() {
    for (name, theorem) in [
        (
            "aut_no_converse",
            "f: {fun (x: big): big}; a, b: big): f(a) == f(b) -> a == b",
        ),
        (
            "aut_no_link",
            "f: {fun (x: big): big}; a, b: big): f(a) == f(b)",
        ),
        (
            "aut_no_bound",
            "f: {fun (x: big): big}; a, b: big): a == b -> f(a) <= 3 -> f(b) < 3",
        ),
        (
            "aut_no_property",
            "p: {fun (x: big): prp}; a, b: big): p(a) -> p(b)",
        ),
        ("aut_no_order", "a, b: int): a <= b -> a < b"),
    ] {
        let found = outcome(name, &format!("thm wrong({theorem} = prf {{ aut; }};\n"));
        assert!(!found.is_ok(), "{name} was proved");
        let text = messages(&found);
        assert!(text.contains("`aut` leaves this goal"), "{name}: {text}");
    }
}
