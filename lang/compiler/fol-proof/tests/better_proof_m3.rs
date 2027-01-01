//! End-to-end tests for BETTER_PROOF M3: `admit` + `--deny-admit`,
//! `ring` polynomial normalization & stride monotonicity, `bv` bitwise
//! automation, and `lia` counterexample witnesses in V1004.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_with_opts(name: &str, source: &str, opts: ProofOptions) -> fol_proof::front::ProofOutcome {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    check(&input, Some(&lowered), &opts)
}

fn assert_ok(name: &str, source: &str) {
    let out = check_with_opts(name, source, ProofOptions::default());
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect();
    assert!(out.is_ok(), "{name} failed:\n{}", msgs.join("\n"));
    assert!(out.theorems().count() > 0, "{name}: expected verdicts");
    assert!(
        out.theorems().all(|v| v.accepted),
        "{name}: not all accepted"
    );
}

#[test]
fn m3_admit_closes_branch_tracks_axiom_and_fails_deny_admit() {
    let src = r#"
thm partial_branch(a: nat, b: nat): (a + 0 == a) and (a == b) = prf {
    ctr;
    lia;
    admit;
};
"#;
    let out = check_with_opts("m3_admit_ok", src, ProofOptions::default());
    assert!(
        out.is_ok(),
        "admit should be accepted by default: {:?}",
        out.diagnostics
    );
    let ax = out.axiom_lines();
    assert!(
        ax.iter().any(|l| l.contains("Proof::admit")),
        "expected Proof::admit in axiom_lines, got {ax:?}"
    );

    let denied = check_with_opts(
        "m3_admit_denied",
        src,
        ProofOptions {
            deny_admit: true,
            ..ProofOptions::default()
        },
    );
    assert!(
        !denied.is_ok(),
        "--deny-admit must reject theorem depending on Proof.admit"
    );
    let msg = format!("{}", denied.diagnostics[0].error);
    assert!(
        msg.contains("Proof.admit"),
        "expected Proof.admit diagnostic, got: {msg}"
    );
}

#[test]
fn m3_ring_proves_polynomial_equalities_and_stride_bounds() {
    assert_ok(
        "m3_ring",
        r#"
thm stride_expand_nat(r: nat, cols: nat, c: nat, elem: nat):
    (r * cols + c) * elem == r * cols * elem + c * elem = prf {
    ring;
};

thm diff_squares_big(a: big, b: big):
    (a - b) * (a + b) == a * a - b * b = prf {
    ring;
};

thm grid_offset_bound(w: big, h: big, r: big, c: big):
    0 <= r and r < h and 0 <= c and c < w ->
    0 <= r * w + c and r * w + c < h * w = prf {
    fix h_in;
    ring;
};
"#,
    );
}

#[test]
fn m3_bv_proves_mask_bounds_and_alignment_rounding() {
    assert_ok(
        "m3_bv",
        r#"
fun[exp] mask_low_byte(x: int): int = {
    return .bit_and(x, 255);
};

fun[exp] align_down_8(x: int): int = {
    return .bit_and(x, -8);
};

thm mask_low_byte_range(x: int):
    0 <= mask_low_byte(x) and mask_low_byte(x) <= 255 = prf {
    unf mask_low_byte;
    bv;
};

thm align_down_8_multiple(x: int):
    align_down_8(x) % 8 == 0 = prf {
    unf align_down_8;
    bv;
};
"#,
    );
}

#[test]
fn m3_lia_failure_includes_counterexample_witness() {
    let out = check_with_opts(
        "m3_lia_cex",
        r#"
fun[exp] sum2(a: int, b: int): int = {
    return a + b;
};

thm missing_upper_bound(a: int, b: int):
    0 <= a and 0 <= b -> sum2(a, b) >= 0 = prf {
    fix h;
    unf sum2;
    lia;
};
"#,
        ProofOptions::default(),
    );
    assert!(!out.is_ok(), "missing upper bound must fail V1004");
    let msg = format!("{}", out.diagnostics[0].error);
    assert!(
        msg.contains("counterexample:"),
        "expected counterexample witness in V1004 diagnostic, got:\n{msg}"
    );
}

#[test]
fn m3_lia_uses_hypotheses_that_lead_back_to_the_goal() {
    let theorem = |statement: &str| {
        format!("thm chained(f: {{fun (x: big): prp}}): {statement} = prf {{ lia; }};\n")
    };
    for statement in [
        "f(1) -> f(1)",
        "f(3) -> (f(3) -> f(2)) -> (f(2) -> f(1)) -> f(1)",
        "f(1) -> (f(1) -> f(2)) -> (f(2) -> f(1)) -> f(2)",
        "((f(1) -> f(2)) -> f(2)) -> (f(1) -> f(2)) -> f(2)",
    ] {
        assert_ok("m3_lia_chain", &theorem(statement));
    }
    for statement in [
        "(f(1) -> f(1)) -> f(1)",
        "(f(1) -> f(2)) -> (f(2) -> f(1)) -> f(1)",
        "(all x: big, f(x + 1) -> f(x)) -> f(0)",
        "((f(1) -> f(2)) -> f(1)) -> f(1)",
    ] {
        let source = theorem(statement);
        let out = check_with_opts("m3_lia_circle", &source, ProofOptions::default());
        let errors: Vec<String> = out
            .diagnostics
            .iter()
            .map(|d| d.error.to_string())
            .collect();
        assert!(
            errors.iter().any(|error| error.contains("found no linear")),
            "{statement}: {errors:?}"
        );
    }
}
