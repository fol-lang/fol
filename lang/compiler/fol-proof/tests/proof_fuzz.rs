//! Tests for deterministic contract and theorem fuzzing (`fol_proof::fuzz`).

mod rsupport;

use fol_proof::fuzz::fuzz_workspace;

fn fuzz_source(name: &str, source: &str, samples: usize) -> fol_proof::fuzz::FuzzReport {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    fuzz_workspace(&input, &lowered, samples)
}

#[test]
fn fuzz_catches_broken_clamp_contract() {
    let report = fuzz_source(
        "fuzz_broken_clamp",
        r#"
fun[req = lo <= hi, ens = lo <= res and res <= hi] broken_clamp(x: int, lo: int, hi: int): int = {
    when(x < lo) { case(true) { return hi; } * { return x; } }
};
"#,
        64,
    );
    assert!(!report.is_ok(), "expected fuzz to catch broken_clamp");
    assert_eq!(report.failures.len(), 1);
    let failure = &report.failures[0];
    assert!(failure.decl.ends_with("broken_clamp::spec"));
    let witness = failure.render_witness();
    assert!(
        witness.contains("counterexample"),
        "expected counterexample witness, got: {witness}"
    );
}

#[test]
fn fuzz_catches_off_by_one_isqrt_contract() {
    let report = fuzz_source(
        "fuzz_broken_isqrt",
        r#"
fun[req = 0 <= n and n <= 10000, ens = res * res <= n and n < (res + 1) * (res + 1)]
bad_isqrt(n: int): int = {
    var[mut] r: int = 0;
    loop[dec = big::nat_abs(n + 1 - r)](r <= n and r * r <= n) {
        r = r + 1;
    };
    return r;
};
"#,
        32,
    );
    assert!(!report.is_ok(), "expected fuzz to catch off-by-one isqrt");
    assert!(report.failures[0].decl.ends_with("bad_isqrt::spec"));
}

#[test]
fn fuzz_catches_overflow_break_on_contract() {
    let report = fuzz_source(
        "fuzz_overflow_break",
        r#"
fun[req = x >= 0, ens = res >= x] unsafe_add_one(x: int): int = {
    return x + 1;
};
"#,
        64,
    );
    assert!(
        !report.is_ok(),
        "expected boundary INT_MAX to trigger overflow break in unsafe_add_one"
    );
    let witness = report.failures[0].render_witness();
    assert!(
        witness.contains("breaks"),
        "expected break witness, got: {witness}"
    );
}

#[test]
fn fuzz_catches_false_theorem() {
    let report = fuzz_source(
        "fuzz_false_thm",
        r#"
fun abs_broken(x: int): int = {
    return x;
};

thm abs_nonneg(x: int): abs_broken(x) >= 0 = prf {
    admit;
};
"#,
        32,
    );
    assert!(!report.is_ok(), "expected fuzz to falsify false theorem");
    assert!(report.failures[0].decl.ends_with("abs_nonneg"));
}

#[test]
fn fuzz_passes_valid_std_math_contracts() {
    let report = fuzz_source(
        "fuzz_valid_std_math",
        r#"
use std: pkg = {"std"};

fun[req = 0 <= n and n <= 1000, ens = res * res <= n and n < (res + 1) * (res + 1)]
checked_isqrt(n: int): int = {
    return std::math::isqrt(n);
};

fun[req = lo <= hi, ens = lo <= res and res <= hi]
checked_clamp(x: int, lo: int, hi: int): int = {
    return std::nums::clamp_int(x, lo, hi);
};
"#,
        32,
    );
    assert!(
        report.is_ok(),
        "expected valid std::math contracts to pass fuzzing, got: {:#?}",
        report.failures
    );
    assert!(report.targets_checked >= 2);
    assert!(report.samples_tested >= 32);
}

#[test]
fn p2_15_fuzz_catches_failing_unit_param_theorem() {
    let report = fuzz_source(
        "p2_15_fuzz_unit",
        r#"
fun[exp] always_zero(): int = {
    return 0;
};

thm unit_false(u: unt): always_zero() == 1 = prf {
    admit;
};
"#,
        16,
    );
    assert!(
        report.samples_tested > 0,
        "expected unt samples to be executed, got 0"
    );
    assert!(
        !report.is_ok(),
        "expected fuzz to falsify theorem with unt parameter"
    );
    assert!(report.failures[0].decl.ends_with("unit_false"));
}

#[test]
fn auto_counterexample_attaches_to_failing_theorems_and_contracts() {
    use fol_diagnostics::ToDiagnostic;
    let temp = fol_testkit::TempFixture::new("auto_counterexample");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(
        &file,
        r#"
fun[req = lo <= hi, ens = lo <= res and res <= hi] broken_clamp(x: int, lo: int, hi: int): int = {
    when(x < lo) { case(true) { return hi; } * { return x; } }
};

fun abs_broken(x: int): int = {
    return x;
};

thm abs_nonneg(x: int): abs_broken(x) >= 0 = prf {
    unf abs_broken;
    lia;
};
"#,
    )
    .expect("write");
    let (input, lowered) = rsupport::front_path(&file).expect("front");
    let lowered = lowered.expect("lower");
    let outcome = fol_proof::front::check(
        &input,
        Some(&lowered),
        &fol_proof::front::ProofOptions::default(),
    );
    assert!(!outcome.is_ok());

    let thm_diag = outcome
        .diagnostics
        .iter()
        .find(|d| d.error.decl.ends_with("abs_nonneg"))
        .expect("expected abs_nonneg diagnostic");
    let thm_witness = thm_diag
        .counterexample
        .as_deref()
        .expect("expected auto-counterexample on bad_inc");
    assert!(thm_witness.contains("counterexample"), "{thm_witness}");
    assert!(
        thm_diag
            .to_diagnostic()
            .notes
            .iter()
            .any(|n| n.contains("counterexample")),
        "ToDiagnostic must expose counterexample note"
    );

    let contract_diag = outcome
        .diagnostics
        .iter()
        .find(|d| d.error.decl.ends_with("broken_clamp::spec"))
        .expect("expected broken_clamp::spec diagnostic");
    let contract_witness = contract_diag
        .counterexample
        .as_deref()
        .expect("expected auto-counterexample on broken_clamp::spec");
    assert!(
        contract_witness.contains("counterexample"),
        "{contract_witness}"
    );
}
