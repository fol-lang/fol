//! End-to-end tests for BETTER_PROOF M2: inline `fun[req, ens]` contracts,
//! modular call-site contract reuse, `loop[dec, inv]`, and `typ[inv]`.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_source(name: &str, source: &str) -> fol_proof::front::ProofOutcome {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    check(&input, Some(&lowered), &ProofOptions::default())
}

fn assert_ok(name: &str, source: &str) {
    let out = check_source(name, source);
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
fn m2_fun_req_ens_proves_automatically() {
    assert_ok(
        "m2_half_sum",
        r#"
fun[exp, req = 0 <= a and a <= b and b <= 1000000, ens = a <= res and res <= b]
half_sum(a: int, b: int): int = {
    return (a + b) / 2;
};
"#,
    );
}

#[test]
fn m2_modular_contracts_compose_without_unfolding_callees() {
    assert_ok(
        "m2_modular",
        r#"
fun[exp, req = 0 <= x and x <= 1000, ens = res == x + 1]
inc(x: int): int = {
    return x + 1;
};

fun[exp, req = 0 <= x and x <= 500, ens = res == x + 2]
inc_twice(x: int): int = {
    var y: int = inc(x);
    return inc(y);
};

thm caller_uses_spec(x: int): 0 <= x and x <= 500 -> inc_twice(x) >= 2 = prf {
    fix h;
    lia;
};
"#,
    );
}

#[test]
fn m2_inline_loop_invariant_proves_count_up_and_gcd() {
    assert_ok(
        "m2_loop_inv",
        r#"
fun[exp, req = 0 <= n and n <= 1000000, ens = res == n]
count_up(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i), inv = 0 <= i and i <= n](i < n) {
        i = i + 1;
    };
    return i;
};

fun[exp, req = 0 <= a and 0 <= b, ens = 0 <= res]
gcd_nonneg(a: int, b: int): int = {
    var[mut] x: int = a;
    var[mut] y: int = b;
    loop[dec = big::nat_abs(y), inv = 0 <= x and 0 <= y](y != 0) {
        var hold: int = y;
        y = x % y;
        x = hold;
    };
    return x;
};
"#,
    );
}

#[test]
fn m2_type_invariant_enforces_record_invariant_and_rejects_violation() {
    assert_ok(
        "m2_type_inv_ok",
        r#"
typ[inv = self.lo <= self.hi] Range: rec = {
    var lo: int;
    var hi: int;
};

fun[exp, req = a <= b, ens = res.lo == a]
make_range(a: int, b: int): Range = {
    return { lo = a, hi = b };
};

fun[exp, req = 0 <= r.lo and r.hi <= 1000000, ens = res >= 0]
range_width(r: Range): int = {
    return r.hi - r.lo;
};
"#,
    );

    let bad = check_source(
        "m2_type_inv_bad",
        r#"
typ[inv = self.lo <= self.hi] Range: rec = {
    var lo: int;
    var hi: int;
};

fun[exp, ens = true]
bad_range(a: int, b: int): Range = {
    return { lo = a, hi = b };
};
"#,
    );
    assert!(!bad.is_ok(), "broken type invariant must be rejected");
}

#[test]
fn m2_false_contract_is_rejected() {
    let bad = check_source(
        "m2_false_ens",
        r#"
fun[exp, req = 0 <= a, ens = res > a]
bump_or_keep(a: int): int = {
    return a;
};
"#,
    );
    assert!(!bad.is_ok(), "false postcondition must fail V1008");
}

#[test]
fn m2_contracts_erase_identically_from_emitted_rust() {
    let with_contracts = r#"
typ[inv = self.lo <= self.hi] Range: rec = {
    var lo: int;
    var hi: int;
};

fun[exp, req = 0 <= n and n <= 1000, ens = res == n]
count_up(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i), inv = 0 <= i and i <= n](i < n) {
        i = i + 1;
    };
    return i;
};

fun[] main(): int = {
    return count_up(10);
};
"#;
    let without_contracts = r#"
typ Range: rec = {
    var lo: int;
    var hi: int;
};

fun[exp]
count_up(n: int): int = {
    var[mut] i: int = 0;
    loop(i < n) {
        i = i + 1;
    };
    return i;
};

fun[] main(): int = {
    return count_up(10);
};
"#;
    let temp = fol_testkit::TempFixture::new("m2_erase_same_pkg");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    let emit = |src: &str| {
        std::fs::write(&file, src).expect("write");
        let (_, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("erase: {e}"));
        let lowered = lowered.expect("lower");
        let session = fol_backend::BackendSession::new(lowered);
        match fol_backend::emit_generated_crate_skeleton(&session).expect("emit") {
            fol_backend::BackendArtifact::RustSourceCrate { files, .. } => files
                .into_iter()
                .filter(|f| f.path.ends_with(".rs"))
                .map(|f| (f.path, f.contents))
                .collect::<Vec<_>>(),
            other => panic!("expected RustSourceCrate, got {other:?}"),
        }
    };
    let a = emit(with_contracts);
    let b = emit(without_contracts);
    assert_eq!(
        a, b,
        "contracts and loop invariants must erase identically from emitted Rust"
    );
}

#[test]
fn p1_07_unmeasured_loop_inv_is_diagnosed() {
    let dead_branch = r#"
fun[exp, ens = res >= 0] dead_loop(n: int): int = {
    var[mut] i: int = 0;
    if (false) {
        loop[inv = 0 <= i](i < n) {
            i = i + 1;
        };
    } else {
    };
    return 0;
};
"#;
    let out = check_source("p1_07_unmeasured_dead", dead_branch);
    assert!(
        !out.is_ok(),
        "unmeasured loop[inv] must produce a diagnostic instead of silently skipping"
    );
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.error.to_string().contains("dec")),
        "expected missing measure diagnostic, got: {:?}",
        out.diagnostics
    );

    let standalone_pro = r#"
pro[exp] pro_loop(n: int): int = {
    var[mut] i: int = 0;
    loop[inv = 0 <= i](i < n) {
        i = i + 1;
    };
    return i;
};
"#;
    let out2 = check_source("p1_07_pro_loop_unmeasured", standalone_pro);
    assert!(
        !out2.is_ok(),
        "ProDecl unmeasured loop[inv] must be collected and diagnosed"
    );
}

#[test]
fn p1_07_type_invariant_reports_real_source_span() {
    let src = r#"



typ[inv = self.nonexistent > 0] Bad: rec = {
    var x: int;
};
"#;
    let out = check_source("p1_07_type_inv_span", src);
    assert!(!out.is_ok(), "expected type invariant error");
    assert!(
        out.diagnostics.iter().any(|d| d.line >= 5),
        "expected diagnostic on line >= 5 (not default line 1), got: {:?}",
        out.diagnostics
    );
}

#[test]
fn at_09_manual_spec_still_checks_loop_invs_and_ordinal_span() {
    let manual_with_unmeasured = r#"
fun[exp, ens = res == 0] with_manual_spec(n: int): int = {
    var[mut] i: int = 0;
    if (false) {
        loop[inv = 0 <= i](i < n) {
            i = i + 1;
        };
    } else {
    };
    return 0;
};

thm (with_manual_spec)spec(n: int): with_manual_spec(n) == 0 = prf {
    unf with_manual_spec;
    smp;
};
"#;
    let out = check_source("at_09_manual_spec_unmeasured", manual_with_unmeasured);
    assert!(
        !out.is_ok(),
        "unmeasured loop[inv] must be diagnosed even when manual f::spec exists"
    );
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.error.to_string().contains("dec")),
        "expected missing measure diagnostic, got: {:?}",
        out.diagnostics
    );

    let two_loops = r#"
fun[exp, req = 0 <= n and n <= 10, ens = res == n] two_loops(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i), inv = 0 <= i and i <= n](i < n) {
        i = i + 1;
    };
    if (false) {



        loop[inv = 0 <= i](i < n) {
            i = i + 1;
        };
    } else {
    };
    return i;
};
"#;
    let out2 = check_source("at_09_second_loop_span", two_loops);
    assert!(!out2.is_ok(), "second unmeasured loop must fail");
    assert!(
        out2.diagnostics
            .iter()
            .any(|d| d.error.to_string().contains("dec") && d.line >= 10),
        "expected diagnostic span on second loop (line >= 10), got: {:?}",
        out2.diagnostics
    );

    let manual_with_bad_inv = r#"
fun[exp, req = 0 <= n and n <= 10, ens = res == n] bad_inv_manual(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i), inv = true](i < n) {
        i = i + 1;
    };
    return i;
};

thm (bad_inv_manual)spec(n: int): 0 <= n and n <= 10 -> bad_inv_manual(n) == n = prf {
    fix h;
    unf bad_inv_manual;
    lia;
};
"#;
    let out3 = check_source("at_09_manual_spec_bad_inv", manual_with_bad_inv);
    assert!(
        !out3.is_ok(),
        "unprovable loop[inv] must be diagnosed even when manual f::spec exists"
    );
}
