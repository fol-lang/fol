//! Calls of routines with a `req`: which ones keep the contract, which ones
//! break it, and what a release build makes of them.

mod rsupport;

use fol_lower::LoweredWorkspace;
use fol_proof::front::{check, ProofOptions, ProofOutcome};

const MORE: &str = "
fun[req = 0 <= x and x < 100] more(x: int): int = { return x + 1; };
pro[] raise(x[mut, bor]: int): non = { x = 9223372036854775807; return; };
pro[] raised(x[mut, bor]: int): bol = { x = 9223372036854775807; return true; };
fun[] second(one, two: int): int = { return two; };
";

fn outcome_of(name: &str, source: &str) -> (ProofOutcome, LoweredWorkspace) {
    outcome_of_files(name, &[("main.fol", source)])
}

fn outcome_of_files(name: &str, files: &[(&str, &str)]) -> (ProofOutcome, LoweredWorkspace) {
    let temp = fol_testkit::TempFixture::new(name);
    for (file, source) in files {
        let file = temp.join(file);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("directory");
        std::fs::write(file, source).expect("program");
    }
    let place = match files {
        [(only, _)] => temp.join(only),
        _ => temp.path().to_path_buf(),
    };
    let (input, lowered) = rsupport::front_path(&place).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lowered");
    let outcome = check(&input, Some(&lowered), &ProofOptions::default());
    (outcome, lowered)
}

/// Checks the calls in the routine `use`, which has to keep or break a contract.
#[track_caller]
fn expect_calls(name: &str, routine: &str, are_kept: bool) {
    let source = format!("{MORE}{routine}\npro[] main(): int = {{ return 0; }};\n");
    let (outcome, _) = outcome_of(name, &source);
    let found: Vec<&str> = outcome
        .diagnostics
        .iter()
        .map(|found| found.error.decl.as_str())
        .collect();
    assert_eq!(found.is_empty(), are_kept, "{name}: {found:?}");
    let is_call = |decl: &&str| decl.contains("::use -> ") || decl.ends_with("::use::spec");
    assert!(found.iter().all(is_call), "{name}: {found:?}");
    let is_use = |path: &String| path.ends_with("::use");
    let mut verified = outcome.verified_call_sites.keys();
    assert!(!are_kept || verified.any(is_use), "{name}");
}

#[test]
fn broken_contracts_are_refused() {
    for (name, routine) in [
        ("a_literal", "fun[] use(): int = { return more(-3); };"),
        (
            "a_literal_in_a_proved_routine",
            "fun[ens = res == -2] use(): int = { return more(-3); };",
        ),
        (
            "one_broken_call_next_to_a_kept_one",
            "fun[ens = true] use(): int = { return second(more(3), more(-3)); };",
        ),
        (
            "a_wrong_guard",
            "fun[] use(x: int): int = { if (x < 0) { return more(x); }; return 0; };",
        ),
        (
            "a_weaker_premise",
            "fun[req = 0 <= x and x < 101, ens = true] use(x: int): int = { return more(x); };",
        ),
        (
            "a_change_of_what_the_premise_is_about",
            "pro[req = x == 5, ens = true] use(x[mut, bor]: int): int = { x = 900; return more(x); };",
        ),
    ] {
        expect_calls(name, routine, false);
    }
}

#[test]
fn guards_end_where_the_value_changes() {
    const GUARD: &str = "if (0 <= x and x < 100)";
    let local = |body: &str| {
        format!("pro[] use(start: int): int = {{ var[mut] x: int = start; {body} return 0; }};")
    };
    let lent = |body: &str| format!("pro[] use(x[mut, bor]: int): int = {{ {body} return 0; }};");
    for (name, routine) in [
        (
            "a_store",
            local(&format!("{GUARD} {{ x = x + 900; return more(x); }};")),
        ),
        (
            "a_loan_to_a_call",
            local(&format!("{GUARD} {{ raise([mut, bor]x); return more(x); }};")),
        ),
        (
            "a_loan_in_a_block",
            local(&format!(
                "{GUARD} {{ {{ var[mut, bor] y: int = x; y = 900; }}; return more(x); }};"
            )),
        ),
        (
            "a_loan_inside_the_guard",
            local(&format!("{} {{ return more(x); }};", "if (0 <= x and x < 100 and raised([mut, bor]x))")),
        ),
        (
            "a_loan_next_to_the_value",
            local(&format!(
                "{GUARD} {{ return second(0, more(second(raised_by([mut, bor]x), x))); }};"
            )),
        ),
        (
            "a_constant_that_is_lent",
            "pro[] use(): int = { var[mut] x: int = 5; raise([mut, bor]x); return more(x); };"
                .to_string(),
        ),
        (
            "a_store_through_a_loan",
            lent(&format!("{GUARD} {{ x = 900; return more(x); }};")),
        ),
        (
            "a_loan_of_a_loan",
            lent(&format!("{GUARD} {{ raise([mut, bor]x); return more(x); }};")),
        ),
        (
            "a_later_round",
            local(&format!(
                "{GUARD} {{ loop[dec = 3 - start] (start < 3) {{ .echo(more(x)); raise([mut, bor]x); }}; }};"
            )),
        ),
        (
            "one_way_of_two",
            local(&format!(
                "{GUARD} {{ if (start == 7) {{ raise([mut, bor]x); }}; return more(x); }};"
            )),
        ),
    ] {
        let raised_by = "pro[] raised_by(x[mut, bor]: int): int = { x = 900; return 1; };\n";
        expect_calls(name, &format!("{raised_by}{routine}"), false);
    }
}

#[test]
fn kept_contracts_are_accepted() {
    for (name, routine) in [
        ("a_literal", "fun[] use(): int = { return more(3); };"),
        (
            "a_guard",
            "fun[] use(x: int): int = { if (0 <= x and x < 100) { return more(x); }; return 0; };",
        ),
        (
            "the_other_way",
            "fun[] use(x: int): int = { if (x < 0 or 100 <= x) { return 0; }; return more(x); };",
        ),
        (
            "a_premise",
            "fun[req = 0 <= x and x < 50] use(x: int): int = { return more(x); };",
        ),
        (
            "what_another_contract_promises",
            "fun[req = 0 <= x and x < 9, ens = res == x + 1] up(x: int): int = { return x + 1; };\n\
             fun[ens = true] use(): int = { return more(up(3)); };",
        ),
        (
            "a_loan_before_the_guard",
            "pro[] use(): int = { var[mut] x: int = 5; raise([mut, bor]x); if (0 <= x and x < 100) { return more(x); }; return 0; };",
        ),
        (
            "a_loan_after_the_call",
            "pro[] use(s: int): int = { var[mut] x: int = s; if (0 <= x and x < 100) { var y: int = more(x); raise([mut, bor]x); return y; }; return 0; };",
        ),
        (
            "a_change_of_another",
            "pro[] use(x, s: int): int = { var[mut] z: int = s; if (0 <= x and x < 100) { raise([mut, bor]z); return more(x); }; return 0; };",
        ),
    ] {
        expect_calls(name, routine, true);
    }
}

#[test]
fn guards_say_nothing_about_a_later_first_value() {
    for (name, body) in [
        (
            "a_store_after_the_guard",
            "if (x == 0) { x = s; return more(x); }; return 0;",
        ),
        (
            "a_constant_after_the_guard",
            "if (x == 0) { x = 900; return more(x); }; return 0;",
        ),
        (
            "a_constant_after_a_guard_that_is_false_for_it",
            "if (x == 0) { x = 5; return more(s); }; return 0;",
        ),
        (
            "a_constant_after_the_call",
            "var y: int = second(0, more(s)); x = 5; return y + x;",
        ),
        (
            "a_store_in_a_later_round",
            "loop[dec = 3 - x] (x < 3) { if (x == 0) { x = s; .echo(more(x)); }; }; return 0;",
        ),
    ] {
        let routine = format!("pro[] use(s: int): int = {{ var x: int; {body} }};");
        expect_calls(name, &routine, false);
    }
}

#[test]
fn guards_count_only_with_known_types() {
    for (name, params, guard) in [
        ("a_float_that_is_no_number", "a: flt", "not (a == a)"),
        (
            "floats_in_no_order",
            "a, b: flt",
            "not (a < b) and not (a >= b)",
        ),
        (
            "text_put_together_both_ways",
            "a, b, c: str",
            "a + b == c and not (b + a == c)",
        ),
        ("letters", "a, b: chr", "a < b and b < a"),
    ] {
        let routine = format!(
            "fun[] use({params}, n: int): int = {{ if ({guard}) {{ return more(n); }}; return 0; }};"
        );
        expect_calls(name, &routine, false);
        let names = params.split(':').next().expect("names");
        let routine = format!(
            "fun[req = 0 <= n] every({params}, n: int): int = {{ return n; }};
             fun[] use({params}, n: int): int = {{ if ({guard}) {{ return every({names}, n); }}; return 0; }};"
        );
        if !params.ends_with("flt") {
            expect_calls(&format!("{name}_as_arguments"), &routine, false);
        }
    }
}

#[test]
fn guards_mean_what_the_prelude_says() {
    let own = "fun[exp, gho] len(x: lst[int]): nat = 5;\n";
    let main = "
fun[req = lst::len(v) <= 3, ens = res == n + 1] small(v[bor]: vec[int], n: int): int = { return n + 1; };
thm (small)spec(v: lst[int]; n: int): lst::len(v) <= 3 -> out::holds(small(v, n), fun(res: int) => res == n + 1) = prf {
    unf lst::len; fix h; exf; lia;
};
pro[] use(v[bor]: vec[int], n: int): int = { if (.len(v) <= 3) { return small(v, n); }; return 0; };
pro[] main(): int = { return 0; };
";
    let (outcome, _) =
        outcome_of_files("an_own_length", &[("main.fol", main), ("lst/len.fol", own)]);
    let found = outcome.diagnostics.iter();
    let found: Vec<&str> = found.map(|found| found.error.decl.as_str()).collect();
    assert!(
        matches!(found.as_slice(), [one] if one.contains("::use -> ")),
        "{found:?}"
    );
}

/// A program whose calls of `more` rest on what another contract assumes.
const ASSUMED: &str = "
thm[axm] liar(x: int): 0 <= x and x < 100;
fun[ens = 0 <= res and res < 100] lie(x: int): int = { return x; };
thm (lie)spec(x: int): out::holds(lie(x), fun(res: int) => 0 <= res and res < 100) = prf {
    hav h: 0 <= x and x < 100 = liar(x); unf lie; lia;
};
fun[] use(n: int): int = { var got: int = lie(n); return more(got); };
";

#[test]
fn calls_in_a_task_keep_contracts_too() {
    let task = |call: &str| {
        format!("pro[] use(x: int): int = {{ if (0 <= x and x < 100) {{ var later: evt[int] = {call} | async; return later | await; }}; return 0; }};")
    };
    let source = |call| {
        format!(
            "{MORE}{}\npro[] main(): int = {{ return 0; }};\n",
            task(call)
        )
    };
    for (name, call, are_kept) in [
        ("a_task_within_the_guard", "more(x)", true),
        ("a_task_out_of_the_guard", "more(x + 100)", false),
    ] {
        let (outcome, _) = outcome_of(name, &source(call));
        assert_eq!(
            outcome.is_ok(),
            are_kept,
            "{name}: {:?}",
            outcome.diagnostics
        );
        assert!(outcome.verified_call_sites.is_empty(), "{name}");
    }
}

#[test]
fn contracts_need_calls_that_can_be_checked() {
    const RUN: &str = "fun[] run(step: {fun (x: int): int}, n: int): int = { return step(n); };";
    const FREE: &str =
        "fun[] free(x: int): int = { if (0 <= x and x < 100) { return more(x); }; return 0; };";
    const LOG: &str = "con seeds: rel[int] = { 5000 };";
    for (name, rest, is_fine) in [
        (
            "a_variable",
            "pro[] use(): int = { var f: {fun (x: int): int} = more; return f(2000); };",
            false,
        ),
        (
            "an_argument",
            "pro[] use(): int = { return run(more, 3000); };",
            false,
        ),
        (
            "a_routine_around_it",
            "pro[] use(): int = { return run(free, 3000); };",
            true,
        ),
        (
            "a_rule",
            "log next(a, b: int) = { seeds(a) and b == 1 + more(a); };",
            false,
        ),
        (
            "a_rule_with_a_routine_around_it",
            "log next(a, b: int) = { seeds(a) and b == 1 + free(a); };",
            true,
        ),
        (
            "a_value_from_a_method_of_a_number",
            "fun (int)use(): {fun (x: int): int} = { return more; };",
            false,
        ),
        (
            "values_in_a_container",
            "typ File()(fin): rec = { a: int };
             pro[req = self.a <= 10] (File)finalize(): non = { return; };
             pro[] use(): int = { var[mut] v: vec[File] = {}; v.push({ a = 77 }); return 1; };",
            false,
        ),
    ] {
        let source =
            format!("{MORE}{RUN}\n{FREE}\n{LOG}\n{rest}\npro[] main(): int = {{ return 0; }};\n");
        let (outcome, _) = outcome_of(name, &source);
        let found: Vec<String> = outcome
            .diagnostics
            .iter()
            .map(|d| d.error.to_string())
            .collect();
        assert_eq!(found.is_empty(), is_fine, "{name}: {found:?}");
        let is_named = |text: &String| text.contains("cannot be checked where it is");
        assert!(found.iter().all(is_named), "{name}: {found:?}");
    }
}

#[test]
fn what_is_assumed_takes_no_checks_out() {
    let source = format!("{MORE}{ASSUMED}pro[] main(): int = {{ return use(3); }};\n");
    let (outcome, _) = outcome_of("an_assumed_promise", &source);
    assert!(outcome.is_ok(), "{:?}", outcome.diagnostics);
    let mut kept = outcome.verified_call_sites.keys();
    assert!(!kept.any(|path| path.ends_with("::use")));
}

#[test]
fn a_contract_that_a_proof_only_names_is_not_kept() {
    for (name, step) in [
        (
            "the_contract_as_a_fact",
            "hav h: all x: int, x > 10 -> out::holds(big_only(x), fun(res: int) => res == x) = big_only::spec;",
        ),
        (
            "the_contract_of_another_call",
            "hav h: out::holds(big_only(20), fun(res: int) => res == 20); app big_only::spec; lia;",
        ),
    ] {
        let routine = format!(
            "fun[req = x > 10, ens = res == x] big_only(x: int): int = {{ return x; }};
             fun[exp] use(n: int): int = {{ return big_only(n); }};
             thm total(n: int): out::holds(use(n), fun(res: int) => res == n) = prf {{
                 {step} unf use, big_only; aut;
             }};"
        );
        expect_calls(name, &routine, false);
    }
}

#[test]
fn a_call_that_runs_again_needs_its_guard_again() {
    const LEAP: &str = "
pro[req = 0 <= x and x < 100, ens = x.new == x.old + 50] leap(x[mut, bor]: int): non = { x = x + 50; return; };
pro[req = lst::len(v) <= 2] add(v[mut, bor]: vec[int]): non = { v.push(1); return; };
";
    let twice = |call: &str| format!("var[mut] i: int = 0; loop (i < 2) {{ {call} i = i + 1; }};");
    for (name, body, are_kept) in [
        (
            "its_own_loan",
            format!(
                "if (0 <= k and k < 100) {{ {} }};",
                twice("leap([mut, bor]k);")
            ),
            false,
        ),
        (
            "its_own_loan_of_a_container",
            format!(
                "var[mut] v: vec[int] = {{ 1 }}; if (.len(v) <= 2) {{ {} }};",
                twice("add([mut, bor]v);")
            ),
            false,
        ),
        (
            "a_guard_in_every_round",
            twice("if (0 <= k and k < 100) { leap([mut, bor]k); };"),
            true,
        ),
        (
            "one_call",
            "if (0 <= k and k < 100) { leap([mut, bor]k); };".to_string(),
            true,
        ),
    ] {
        let routine =
            format!("{LEAP}pro[] use(s: int): int = {{ var[mut] k: int = s; {body} return k; }};");
        expect_calls(name, &routine, are_kept);
    }
}

#[test]
fn guards_with_parts_of_other_types_count() {
    const AT: &str = "fun[req = 0 <= i and i < 100] place(s: str, i: int): int = { return i; };";
    for (name, body) in [
        (
            "a_float_first",
            "if (f > 1.0 and 0 <= n and n < 100) { return more(n); };",
        ),
        (
            "text_last",
            "if (0 <= n and n < 100 and s == \"a\") { return more(n); };",
        ),
        (
            "text_in_the_other_way",
            "if (s == \"\" or n < 0 or n >= 100) { return 0; }; return more(n);",
        ),
        (
            "a_group_on_the_right",
            "if (n != 3 and (0 <= n and n < 7)) { return more(n); };",
        ),
        (
            "other_ways_on_the_right",
            "if (0 <= n and (n == 7 or n < 50)) { return more(n); };",
        ),
        (
            "a_variable",
            "var fits: bol = 0 <= n and n < 100; if (fits) { return more(n); };",
        ),
        (
            "a_promise_about_a_number",
            "var t: int = small_one(n); .echo(1); return more(t);",
        ),
        (
            "the_length_of_a_text_that_is_passed",
            "if (0 <= n and n < 100 and n < .len(s)) { return place(s, n); };",
        ),
    ] {
        let small = "fun[ens = 0 <= res and res <= 5] small_one(s: int): int = { if (0 <= s and s <= 5) { return s; }; return 0; };";
        let routine = format!(
            "{small}\n{AT}\npro[] use(f: flt, s: str, n: int): int = {{ {body} return 0; }};"
        );
        expect_calls(name, &routine, true);
    }
    for (name, body) in [
        ("a_variable_from_before", "var[mut] m: int = n; var fits: bol = 0 <= m and m < 100; m = 900; if (fits) { return more(m); };"),
        ("a_group_that_is_not_enough", "if (n != 3 and (0 <= n or n < 7)) { return more(n); };"),
        ("either_way", "if (f > 1.0 or (0 <= n and n < 100)) { return more(n); };"),
    ] {
        let routine = format!("pro[] use(f: flt, n: int): int = {{ {body} return 0; }};");
        expect_calls(name, &routine, false);
    }
}

#[test]
fn calls_of_one_name_keep_their_checks_apart() {
    let source = format!(
        "{MORE}{ASSUMED}
fun[ens = 0 <= res and res < 100] good(x: int): int = {{ return 7; }};
pro[] main(): int = {{ return one(4) + two(4); }};"
    );
    let one = "fun[hid] help(n: int): int = { return more(good(n)); };
fun[] one(n: int): int = { return help(n); };";
    let two = "fun[hid] help(n: int): int = { return more(lie(n)); };
fun[] two(n: int): int = { return help(n); };";
    let files = [
        ("main.fol", source.as_str()),
        ("one.fol", one),
        ("two.fol", two),
    ];
    let (outcome, _) = outcome_of_files("two_helpers", &files);
    assert!(outcome.is_ok(), "{:?}", outcome.diagnostics);
    let mut kept = outcome.verified_call_sites.keys();
    assert!(!kept.any(|path| path.ends_with("::help")));
}

#[test]
fn a_proof_about_one_parameter_is_not_about_another() {
    let source = format!(
        "{MORE}fun[req = x > 10, ens = res == x] big_only(x: int): int = {{ return x; }};
fun[req = n > 10, ens = res == m] use(n, m: int): int = {{ return second(big_only(n), big_only(m)); }};
thm (use)spec(n, m: int): n > 10 -> out::holds(use(n, m), fun(res: int) => res == m) = prf {{
    fix h; hav k: out::holds(big_only(n), fun(res: int) => res == n) = big_only::spec(n, h);
    unf use, big_only, second; aut;
}};
pro[] main(): int = {{ return 0; }};\n"
    );
    let (outcome, _) = outcome_of("the_other_parameter", &source);
    let found: Vec<&str> = outcome
        .diagnostics
        .iter()
        .map(|d| d.error.decl.as_str())
        .collect();
    assert!(
        matches!(found.as_slice(), [one] if one.contains("::use -> ")),
        "{found:?}"
    );
}

#[test]
fn proved_contracts_take_checks_out_of_a_release_build() {
    let source = format!(
        "{MORE}pro[] main(): int = {{ var x: int = 5; if (0 <= x and x < 100) {{ return more(x); }}; return 0; }};"
    );
    let (mut outcome, mut lowered) = outcome_of("a_release_build", &source);
    outcome.remove_checks(&mut lowered, false).expect("a proof");
    let relied_on = lowered.theorems_relied_on();
    let relied_on: Vec<_> = relied_on.into_iter().collect();
    assert_eq!(relied_on.len(), 1, "{relied_on:?}");
    assert!(relied_on[0].0.ends_with("::more::spec"), "{relied_on:?}");
}

#[test]
fn contracts_that_rest_on_axioms_say_so() {
    let source = "
fun[req = 0 <= x and x < 9, ens = res < 101] up(x: int): int = { return x + 1; };
thm (up)spec(x: int):
    0 <= x and x < 9 -> out::holds(up(x), fun(res: int) => res < 101) = prf { admit; };
pro[] main(): int = { return up(3); };
";
    let (outcome, _) = outcome_of("an_axiom", source);
    let spec = outcome.theorems().find(|v| v.path.ends_with("up::spec"));
    assert!(!spec.expect("a contract").axioms.is_empty());
}

/// Two files with a hidden routine `help` each, and what the second one says.
fn two_of_one_name(name: &str, one: &str, two: &str) -> (ProofOutcome, LoweredWorkspace) {
    let main = format!("{one}\npro[] main(): int = {{ return help(3) + other(3); }};\n");
    outcome_of_files(name, &[("main.fol", &main), ("other.fol", two)])
}

#[test]
fn a_proof_never_mixes_up_routines_of_one_name() {
    const TWO: &str = "fun[hid] help(x: int): int = { return 2; };";
    const CALL: &str = "fun[] other(x: int): int = { return help(x); };";
    for (name, one, two) in [
        (
            "a_wrong_contract_of_the_second",
            TWO,
            "fun[hid, ens = res == 2] help(x: int): int = { return 5; };",
        ),
        (
            "a_wrong_contract_of_the_first",
            "fun[hid, ens = res == 2] help(x: int): int = { return 5; };",
            TWO,
        ),
        (
            "contracts_of_both",
            "fun[hid, ens = res == 2] help(x: int): int = { return 2; };",
            "fun[hid, ens = res == 2] help(x: int): int = { return 5; };",
        ),
        (
            "a_proof_about_one_of_them",
            "fun[hid] help(x: int): int = { return 2; };
             thm two(x: int): help(x) == 2 = prf { unf help; rfl; };",
            "fun[hid] help(x: int): int = { return 5; };",
        ),
        (
            "a_contract_that_rests_on_one_of_them",
            "fun[hid] help(x: int): int = { return 2; };
             fun[ens = res == 2] also(x: int): int = { return help(x); };",
            "fun[hid] help(x: int): int = { return 5; };",
        ),
    ] {
        let (outcome, _) = two_of_one_name(name, one, &format!("{two}\n{CALL}"));
        let texts: Vec<String> = outcome
            .diagnostics
            .iter()
            .map(|one| one.error.to_string())
            .collect();
        let is_named =
            |text: &String| text.contains("another file of the package has a routine of this name");
        assert!(texts.iter().any(is_named), "{name}: {texts:?}");
    }
}

#[test]
fn checks_stay_in_routines_of_one_name() {
    let one = "fun[hid] help(x: int): int = { return 2; };";
    let two = "fun[hid] help(x: int): int = { return x + 9223372036854775800; };
               fun[] other(x: int): int = { return help(x); };";
    let (mut outcome, mut lowered) = two_of_one_name("no_proof_for_either", one, two);
    assert!(outcome.is_ok());
    outcome
        .remove_checks(&mut lowered, false)
        .expect("no proof");
    let relied_on = lowered.theorems_relied_on();
    let is_help = |path: &&str| path.contains("::help");
    assert!(!relied_on.into_keys().any(|path| is_help(&path)));
}

#[test]
fn methods_of_numbers_keep_contracts() {
    for (name, body, is_kept) in [
        ("a_number", "return more(self);", false),
        (
            "a_guarded_number",
            "if (0 <= self and self < 100) { return more(self); }; return 0;",
            true,
        ),
    ] {
        let source = format!(
            "{MORE}fun (int)use(): int = {{ {body} }};\npro[] main(): int = {{ return 0; }};\n"
        );
        let (outcome, _) = outcome_of(name, &source);
        assert_eq!(outcome.is_ok(), is_kept, "{name}");
    }
}

#[test]
fn records_keep_what_is_known_of_them() {
    const BOX: &str = "typ[inv = self.w >= 0] Box: rec = { w: int, h: int };
        fun[req = w >= 0, ens = res.w == w and res.h == h] boxed(w, h: int): Box = { return { w = w, h = h }; };
        fun[req = b.w <= 50, ens = res == b.w] wide(b: Box): int = { return b.w; };
        pro[] spoil(b[mut, bor]: Box): non = { b.w = -7; return; };";
    for (name, body, is_kept) in [
        ("made_by_a_routine", "var b: Box = boxed(5, 6); return wide(b);", true),
        ("a_copy", "var b: Box = boxed(5, 6); var c: Box = b; return wide(c);", true),
        ("written_out", "var b: Box = { h = -1, w = 5 }; return wide(b);", true),
        ("passed_at_once", "return wide({ h = 99, w = 5 });", true),
        ("written_out_wrong", "var b: Box = { h = 5, w = -1 }; return wide(b);", false),
        ("too_wide", "var b: Box = boxed(51, 6); return wide(b);", false),
        ("a_changed_field", "var[mut] b: Box = boxed(5, 6); b.w = -5; return wide(b);", false),
        ("lent", "var[mut] b: Box = boxed(5, 6); spoil([mut, bor]b); return wide(b);", false),
        ("a_copy_of_a_changed_one", "var[mut] b: Box = boxed(5, 6); var[mut] c: Box = b; c.w = -5; return wide(c);", false),
        ("a_field_of_a_changed_number", "var[mut] m: int = 5; var[mut] b: Box = { w = m, h = 1 }; m = -5; b = { w = m, h = 1 }; return wide(b);", false),
        ("later_in_a_loop", "var[mut] b: Box = boxed(5, 6); var[mut] i: int = 0; loop (i < 3) { i = i + wide(b); b.w = -5; }; return i;", false),
        ("in_one_arm", "var[mut] b: Box = { w = -1, h = 1 }; if (n > 3) { b = boxed(5, 6); }; return wide(b);", false),
    ] {
        let source = format!("{BOX}\npro[] use(n: int): int = {{ {body} }};\npro[] main(): int = {{ return 0; }};\n");
        let (outcome, _) = outcome_of(name, &source);
        let found: Vec<String> = outcome
            .diagnostics
            .iter()
            .map(|one| one.error.to_string())
            .collect();
        assert_eq!(found.is_empty(), is_kept, "{name}: {found:?}");
    }
}

#[test]
fn what_arguments_are_worked_out_from_counts() {
    const PARTS: &str = "con STEP: int = 4;
        typ Job: rec = { n: int, m: int };
        pro[] lower(j[mut, bor]: Job): non = { j.n = -4; return; };";
    for (name, body, is_kept) in [
        ("a_length", "return more(.len(\"abc\") - .len(\"abc\"));", false),
        ("a_short_length", "if (.len(v) < 9) { return more(.len(v)); }; return 0;", false),
        ("a_kept_length", "var k: int = .len(v); if (k < 9) { return more(k); }; return 0;", true),
        ("a_sum", "if (0 <= n and n < 9) { return more(n + 1); }; return 0;", true),
        ("a_kept_sum", "if (0 <= n and n < 9) { var k: int = n + 1; return more(k); }; return 0;", true),
        ("a_low_sum", "if (0 <= n and n < 9) { return more(n - 1); }; return 0;", false),
        ("a_product", "return more(3 * 3);", true),
        ("a_constant", "return more(STEP);", true),
        ("a_part_that_changed", "var[mut] m: int = -5; var k: int = m + 1; m = 5; return more(k);", false),
        ("a_part_that_changes_in_a_loop", "var[mut] m: int = 5; var[mut] i: int = 0; loop (i < 3) { i = i + more(m - 1); m = m - 3; }; return i;", false),
        ("a_field", "if (0 <= j.n and j.n < 9) { return more(j.n); }; return 0;", true),
        ("another_field", "if (0 <= j.n and j.n < 9) { return more(j.m); }; return 0;", false),
        ("a_stored_field", "var[mut] k: Job = j; if (0 <= k.n and k.n < 9) { k.n = -4; return more(k.n); }; return 0;", false),
        ("a_lent_field", "var[mut] k: Job = j; if (0 <= k.n and k.n < 9) { lower([mut, bor]k); return more(k.n); }; return 0;", false),
        ("a_field_of_another_record", "var[mut] k: Job = j; if (0 <= k.n and k.n < 9) { k = { n = -4, m = 0 }; return more(k.n); }; return 0;", false),
        ("a_field_or_a_number", "if (n == 3 or j.n == 5) { return more(j.n); }; return 0;", false),
        ("a_sum_that_is_not_worked_out", "if (n > 0 or n + 1 < 5) { return more(n); }; return 0;", false),
        ("a_field_read_in_an_earlier_turn", "var[mut] k: Job = j; var[mut] i: int = 0; loop (i < 3) { if (i == 1 or (0 <= k.n and k.n < 9)) { i = i + more(k.n); }; k.n = k.n - 9; i = i + 1; }; return i;", false),
    ] {
        let source = format!("{MORE}{PARTS}\npro[] use(n: int, j: Job, v: vec[int]): int = {{ {body} }};\npro[] main(): int = {{ return 0; }};\n");
        let (outcome, _) = outcome_of(name, &source);
        assert_eq!(outcome.is_ok(), is_kept, "{name}");
    }
}

#[test]
fn sums_that_may_wrap_take_no_checks_out() {
    const REST: &str = "
        fun[req = 0 < d, ens = res == 100 % d] rest(d: int): int = { return 100 % d; };
        fun[req = 0 < d and d < 50, ens = 0 < res] next(d: int): int = { return d + 1; };";
    for (name, body, rests_on_sums) in [
        ("a_guard", "if (n > 0) { return rest(n); }; return 0;", false),
        ("a_negative_number", "if (n > -1 and n != 0) { return rest(n); }; return 0;", false),
        ("a_product", "if (n > 0) { var k: int = n * 4; return rest(k); }; return 0;", true),
        ("a_product_in_a_guard", "if (n > 0 and n * 4 == m) { return rest(m); }; return 0;", true),
        ("a_negation", "if (n < 0 and -n == m) { return rest(m); }; return 0;", true),
        (
            "a_promise_of_a_call",
            "if (n > 0 and n < 9) { return rest(next(n)); }; return 0;",
            false,
        ),
        (
            "a_promise_of_a_call_with_a_sum",
            "if (n > 0) { var k: int = n * 4; if (k < 50) { var r: int = next(k); return rest(r); }; }; return 0;",
            true,
        ),
    ] {
        let source = format!("{REST}\npro[] use(n, m: int): int = {{ {body} }};\npro[] main(): int = {{ return 0; }};\n");
        for sums_wrap in [false, true] {
            let (mut outcome, mut lowered) = outcome_of(name, &source);
            assert!(outcome.is_ok(), "{name}");
            outcome.remove_checks(&mut lowered, sums_wrap).expect("proofs");
            let relied_on = lowered.theorems_relied_on();
            let is_checked = relied_on.is_empty();
            assert_eq!(is_checked, sums_wrap && rests_on_sums, "{name}: {relied_on:?}");
        }
    }
}
