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
fn m2_contracts_erase_identically_from_the_object() {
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
    let compile = |src: &str| {
        std::fs::write(&file, src).expect("write");
        let (_, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("erase: {e}"));
        let lowered = lowered.expect("lower");
        rsupport::object_bytes(&lowered, &fol_backend::BackendConfig::default())
    };
    let a = compile(with_contracts);
    let b = compile(without_contracts);
    assert!(
        a == b,
        "contracts and loop invariants must erase identically from the object"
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

const COUNTER: &str = "
typ Counter: rec = {
    var hits: int;
    var limit: int;
};
";

#[test]
fn ens_compares_the_states_of_a_loan() {
    assert_ok(
        "states_of_loans",
        &format!(
            "{COUNTER}
pro[req = c.hits < 1000, ens = c.new.hits == c.old.hits + 1 and c.new.limit == c.old.limit]
hit(c[mut, bor]: Counter): non = {{
    c.hits = c.hits + 1;
    return;
}};

pro[req = 0 <= by and by <= 1000 and c.old.hits >= 0 and c.hits <= 1000,
    ens = res == c.old.hits and c.new.hits == c.old.hits + by]
raise(c[mut, bor]: Counter, by: int): int = {{
    var before: int = c.hits;
    c.hits = c.hits + by;
    return before;
}};

pro[req = true, ens = a.new == b.old and b.new == a.old]
swap(a[mut, bor]: int, b[mut, bor]: int): int = {{
    var kept: int = a;
    a = b;
    b = kept;
    return kept;
}};
"
        ),
    );
}

#[test]
fn ens_of_a_loan_reaches_its_callers() {
    assert_ok(
        "states_for_callers",
        &format!(
            "{COUNTER}
pro[exp, req = c.hits < 1000, ens = c.new.hits == c.old.hits + 1]
hit(c[mut, bor]: Counter): non = {{
    c.hits = c.hits + 1;
    return;
}};

pro[req = 0 <= n and n <= 100, ens = res == n + 1]
hit_once(n: int): int = {{
    var[mut] c: Counter = {{ hits = n, limit = 9 }};
    hit([mut, bor]c);
    return c.hits;
}};
"
        ),
    );
}

#[test]
fn a_loop_invariant_knows_the_first_state() {
    assert_ok(
        "states_in_loops",
        &format!(
            "{COUNTER}
pro[req = 0 <= n and n <= 1000 and 0 <= c.hits and c.hits <= 1000,
    ens = c.new.hits == c.old.hits + n]
hit_all(c[mut, bor]: Counter, n: int): non = {{
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i),
         inv = 0 <= i and i <= n and n <= 1000 and 0 <= c.old.hits and c.old.hits <= 1000
             and c.hits == c.old.hits + i](i < n) {{
        c.hits = c.hits + 1;
        i = i + 1;
    }};
    return;
}};
"
        ),
    );
}

#[test]
fn a_state_must_be_named_where_two_exist() {
    let refusal = |name: &str, options: &str| {
        let source = format!(
            "{COUNTER}
pro[{options}] hit(c[mut, bor]: Counter): non = {{
    c.hits = c.hits + 1;
    return;
}};
"
        );
        let out = check_source(name, &source);
        let texts = out.diagnostics.iter().map(|d| d.error.to_string());
        texts.collect::<Vec<_>>().join("\n")
    };
    let bare = refusal("states_bare", "req = c.hits < 9, ens = c.hits < 10");
    assert!(bare.contains("`c.old` or `c.new`"), "{bare}");
    let early = refusal("states_early", "req = c.new.hits < 9, ens = true");
    assert!(early.contains("`req` cannot know"), "{early}");
    let wrong = refusal(
        "states_wrong",
        "req = c.hits < 9, ens = c.new.hits == c.old.hits + 2",
    );
    assert!(!wrong.is_empty(), "a false contract is rejected");
}

#[test]
fn a_failed_contract_names_what_is_missing() {
    let message = |name: &str, source: &str| {
        let out = check_source(name, source);
        let texts = out.diagnostics.iter().map(|d| d.error.to_string());
        texts.collect::<Vec<_>>().join("\n")
    };
    let cases = [
        (
            "part_overflow",
            "fun[req = 0 <= total, ens = res > total] next(total: int): int = {
    return total + 1;
};
",
            &["contract", "`overflow-total` is not proved", "|- total + 1 <= "][..],
        ),
        (
            "part_bounds",
            "fun[req = 0 <= at_most, ens = true] pick(xs: vec[int], at_most: int): int = {
    return xs[at_most];
};
",
            &["contract", "`in_bounds-at_most` is not proved"],
        ),
        (
            "part_result",
            "fun[req = 0 <= a and a <= 9, ens = res >= 0 and res <= 9] grow(a: int): int = {
    return a + 1;
};
",
            &["contract", "`returns-a` is not proved", "|- a + 1 <= 9"],
        ),
        (
            "part_divide",
            "fun[req = 0 <= a and a <= 9, ens = true] share(a, by: int): int = {
    return a / by;
};
",
            &["contract", "`nonzero-by` is not proved"],
        ),
        (
            "part_loop",
            "typ Counter: rec = { var hits: int; var limit: int; };
pro[req = 0 <= n and n <= 1000 and 0 <= c.hits and c.hits <= 1000, ens = c.new.hits == c.old.hits + n]
hit_all(c[mut, bor]: Counter, n: int): non = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i),
         inv = 0 <= i and i <= n and c.old.hits <= 1000 and c.hits == c.old.hits + i](i < n) {
        c.hits = c.hits + 1;
        i = i + 1;
    };
    return;
};
",
            &["hit_all::loop_i", "invariant", "`overflow-hits` is not proved", "c.old: "],
        ),
    ];
    for (name, source, needles) in cases {
        let text = message(name, source);
        for needle in needles {
            assert!(text.contains(needle), "{name}: `{needle}` in\n{text}");
        }
    }
}

const TWICE: &str = "
fun[exp] twice(step: {fun (value: int): int}, x: int): int = {
    return step(step(x));
};
";

#[test]
fn an_inline_function_needs_no_contract() {
    assert_ok(
        "inline_functions",
        &format!(
            "{TWICE}
fun[req = 0 <= x and x <= 1000, ens = res == x + 2] plain(x: int): int = {{
    return twice(fun(value: int): int = {{ return value + 1; }}, x);
}};

fun[req = 0 <= x and x <= 1000 and 0 <= by and by <= 9, ens = res == x + 2 * by]
captured(x: int, by: int): int = {{
    return twice(fun(value: int)[by[mov]]: int = {{ return value + by; }}, x);
}};

fun[exp] bump(value: int): int = {{ return value + 1; }};

fun[req = 0 <= x and x <= 1000, ens = res == x + 2] named(x: int): int = {{
    return twice(bump, x);
}};

thm captured_value: captured(3, 4) == 11 = prf {{ evl; }};
"
        ),
    );
}

#[test]
fn what_an_inline_function_does_wrong_is_found() {
    for (name, contract, part) in [
        (
            "inline_result",
            "req = 0 <= x and x <= 9, ens = res == x + 3",
            "`returns-x`",
        ),
        (
            "inline_overflow",
            "req = 0 <= x, ens = true",
            "`overflow-x`",
        ),
    ] {
        let source = format!(
            "{TWICE}
fun[{contract}] wrong(x: int): int = {{
    return twice(fun(value: int): int = {{ return value + 1; }}, x);
}};
"
        );
        let out = check_source(name, &source);
        let texts = out.diagnostics.iter().map(|d| d.error.to_string());
        let text = texts.collect::<Vec<_>>().join("\n");
        assert!(text.contains(part), "{name}: {part} in\n{text}");
    }
}
