//! End-to-end tests for BETTER_PROOF M1: exec reflection of entries, borrows,
//! errors, container mutations, bitwise/wrapping ops, and recursive `fun[dec]`.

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

fn assert_all_proved(name: &str, source: &str) {
    let out = check_source(name, source);
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect();
    assert!(out.is_ok(), "{name} failed:\n{}", msgs.join("\n"));
    let count = out.theorems().count();
    assert!(count > 0, "{name}: expected at least one theorem");
    assert!(
        out.theorems().all(|v| v.accepted),
        "{name}: not all theorems accepted"
    );
}

#[test]
fn m1_entry_construction_and_when_switch_reflect() {
    assert_all_proved(
        "m1_entry",
        r#"
typ Shape: ent = {
    con Empty;
    con Circle: int;
    con Square: int;
};

fun[exp] score(s: Shape): int = {
    when(s) {
        is(Shape::Empty) { return 0; }
        is(Shape::Circle(r)) { return r; }
        is(Shape::Square(side)) { return side + side; }
    };
};

fun[exp] make_circle(r: int): Shape = {
    return Shape::Circle(r);
};

thm score_empty: score(Shape::Empty) == 0 = prf { evl; };
thm score_circle: score(Shape::Circle(7)) == 7 = prf { evl; };
thm score_square: score(Shape::Square(5)) == 10 = prf { evl; };
thm roundtrip_circle(r: int): score(make_circle(r)) == r = prf {
    unf make_circle, score;
    rfl;
};
"#,
    );
}

#[test]
fn m1_shared_and_mutable_borrows_reflect() {
    assert_all_proved(
        "m1_borrows",
        r#"
typ Pair: rec = {
    var left: int;
    var right: int;
};

fun[exp] sum_pair(p: Pair[bor]): int = {
    return p.left + p.right;
};

pro[exp] bump_left(p[mut, bor]: Pair): non = {
    p.left = p.left + 1;
    return;
};

pro[exp] inc_and_sum(x: int, y: int): int = {
    var[mut] p: Pair = { left = x, right = y };
    bump_left([mut, bor]p);
    return sum_pair([bor]p);
};

fun[exp] inc_local_and_sum(x: int, y: int): int = {
    var[mut] p: Pair = { left = x, right = y };
    p.left = p.left + 1;
    return sum_pair([bor]p);
};

thm sum_pair_eval: sum_pair(Pair::mk(3, 4)) == 7 = prf { evl; };
thm inc_local_eval: inc_local_and_sum(3, 4) == 8 = prf { evl; };
thm inc_and_sum_eval: inc_and_sum(3, 4) == 8 = prf { evl; };
thm inc_and_sum_spec(x, y: int):
    0 <= x and x <= 100 and 0 <= y and y <= 100 -> inc_and_sum(x, y) == x + y + 1 = prf {
    fix h;
    unf inc_and_sum, bump_left, sum_pair;
    lia;
};
"#,
    );
}

#[test]
fn m1_error_reporting_and_vec_mutations_reflect() {
    assert_all_proved(
        "m1_vec_err",
        r#"
fun[exp] checked_half(x: int): int / int = {
    if (x < 0) {
        report x;
    } else {
    };
    return x / 2;
};

fun[exp] push_and_len(a: int, b: int): int = {
    var[mut] xs: vec[int] = {};
    xs.push(a);
    xs.push(b);
    return .len(xs);
};

fun[exp] push_pop_val(a: int, b: int): int = {
    var[mut] xs: vec[int] = {};
    xs.push(a);
    xs.push(b);
    var popped: opt[int] = xs.pop();
    return popped[];
};

fun[exp] swap_first_two(a: int, b: int): int = {
    var[mut] xs: vec[int] = { a, b };
    xs.swap(0, 1);
    return xs[0];
};

thm half_neg_reports: .rpt(checked_half(-3), -3) = prf { evl; };
thm half_pos_returns: checked_half(8) == 4 = prf { evl; };
thm push_len_two: push_and_len(10, 20) == 2 = prf { evl; };
thm push_pop_is_last: push_pop_val(10, 20) == 20 = prf { evl; };
thm swap_moves_second: swap_first_two(10, 20) == 20 = prf { evl; };
"#,
    );
}

#[test]
fn m1_bitwise_and_wrapping_intrinsics_reflect() {
    assert_all_proved(
        "m1_bitwise",
        r#"
fun[exp] mask_byte(x: int): int = {
    return .bit_and(x, 255);
};

fun[exp] combine_bytes(hi: int, lo: int): int = {
    return .bit_or(.shl(hi, 8), .bit_and(lo, 255));
};

fun[exp] shift_right_arith(x: int, s: int): int = {
    return .shr(x, s);
};

fun[exp] wrap_add(a: int, b: int): int = {
    return .wrapping_add(a, b);
};

thm mask_byte_eval: mask_byte(300) == 44 = prf { evl; };
thm combine_eval: combine_bytes(2, 5) == 517 = prf { evl; };
thm shr_neg_eval: shift_right_arith(-3, 1) == -2 = prf { evl; };
thm shl_oob_breaks: .brk(shift_right_arith(1, 64)) = prf { evl; };
thm wrap_max_eval: wrap_add(9223372036854775807, 1) == -9223372036854775808 = prf { evl; };
"#,
    );
}

#[test]
fn m1_recursive_exec_fun_with_dec_reflects() {
    assert_all_proved(
        "m1_rec_fun",
        r#"
fun[exp, dec = big::nat_abs(n)] sum_down(n: int): int = {
    if (n <= 0) {
        return 0;
    } else {
    };
    return n + sum_down(n - 1);
};

thm sum_down_zero: sum_down(0) == 0 = prf { evl; };
thm sum_down_four: sum_down(4) == 10 = prf { evl; };
"#,
    );
}

#[test]
fn m1_free_generic_routine_reflects() {
    assert_all_proved(
        "m1_free_generic",
        r#"
fun[exp] first_or(T: clone)(xs: vec[T], fallback: T): T = {
    if (.len(xs) == 0) {
        return fallback;
    } else {
    };
    return xs[0];
};

thm first_or_empty: first_or(lst::nil, 42) == 42 = prf { evl; };
thm first_or_nonempty: first_or(lst::cons(9, lst::nil), 42) == 9 = prf { evl; };
"#,
    );
}

#[test]
fn p1_07_recoverable_and_self_recursive_mut_borrow_calls_unpack_writebacks() {
    let src = r#"
typ Pair: rec = {
    var left: int;
    var right: int;
};

pro[exp] bump_checked(p[mut, bor]: Pair, ok: bol): int / int = {
    if (ok) {
        p.left = p.left + 1;
        return p.left;
    } else {
        report -1;
    };
};

pro[exp] try_bump(x: int, y: int, ok: bol): int = {
    var[mut] p: Pair = { left = x, right = y };
    var v: int = bump_checked([mut, bor]p, ok) || 0;
    return p.left + v;
};

fun[dec = big::nat_abs(n)] measure_donor(n: int): int = {
    return n;
};

pro[exp] bump_n(p[mut, bor]: Pair, n: int): int = {
    if (n <= 0) {
        return p.left;
    } else {
        p.left = p.left + 1;
        var _inner: int = bump_n([mut, bor]p, n - 1);
        return p.left;
    };
};

pro[exp] run_bump_n(x: int, n: int): int = {
    var[mut] p: Pair = { left = x, right = 0 };
    var _r: int = bump_n([mut, bor]p, n);
    return p.left;
};

thm try_bump_ok: try_bump(3, 4, true) == 8 = prf { evl; };
thm try_bump_err: try_bump(3, 4, false) == 3 = prf { evl; };
thm run_bump_n_eval: run_bump_n(10, 3) == 13 = prf { evl; };
"#;
    let temp = fol_testkit::TempFixture::new("p1_07_mut_borrow_calls");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, src).expect("write");
    let (mut input, lowered) = rsupport::front_path(&file).expect("front");
    let lowered = lowered.expect("lower");
    let donor_term = input
        .fn_measures
        .iter()
        .find(|(k, _)| k.ends_with("measure_donor"))
        .map(|(_, t)| t.clone())
        .expect("donor measure");
    let bump_n_path = fol_proof::reflect::Reflector::new(&lowered, Default::default())
        .routines()
        .into_iter()
        .find(|(p, _)| p.ends_with("bump_n"))
        .map(|(p, _)| p)
        .expect("bump_n routine");
    input.fn_measures.insert(bump_n_path, donor_term);
    let out = check(&input, Some(&lowered), &ProofOptions::default());
    let msgs: Vec<String> = out
        .diagnostics
        .iter()
        .map(|d| format!("{}:{}: {}", d.line, d.column, d.error))
        .collect();
    assert!(out.is_ok(), "p1_07 failed:\n{}", msgs.join("\n"));
    assert_eq!(out.theorems().count(), 3);
    assert!(out.theorems().all(|v| v.accepted));
}

#[test]
fn at_01_mut_borrow_writebacks_preserved_on_report() {
    assert_all_proved(
        "at_01_mut_borrow_report_ok",
        r#"
typ Pair: rec = {
    var left: int;
    var right: int;
};

pro[exp] bump_before_report(p[mut, bor]: Pair, ok: bol): int / int = {
    p.left = p.left + 1;
    if (ok) {
        return p.left;
    } else {
        report -1;
    };
};

pro[exp] try_bump_before_report(x: int, y: int, ok: bol): int = {
    var[mut] p: Pair = { left = x, right = y };
    var v: int = bump_before_report([mut, bor]p, ok) || 0;
    return p.left + v;
};

thm try_bump_ok: try_bump_before_report(3, 4, true) == 8 = prf { evl; };
thm try_bump_err: try_bump_before_report(3, 4, false) == 4 = prf { evl; };
"#,
    );

    let bad = check_source(
        "at_01_mut_borrow_report_unsound",
        r#"
typ Pair: rec = {
    var left: int;
    var right: int;
};

pro[exp] bump_before_report(p[mut, bor]: Pair, ok: bol): int / int = {
    p.left = p.left + 1;
    if (ok) {
        return p.left;
    } else {
        report -1;
    };
};

pro[exp] try_bump_before_report(x: int, y: int, ok: bol): int = {
    var[mut] p: Pair = { left = x, right = y };
    var v: int = bump_before_report([mut, bor]p, ok) || 0;
    return p.left + v;
};

thm false_pre_call_val: try_bump_before_report(3, 4, false) == 3 = prf { evl; };
"#,
    );
    assert!(
        !bad.is_ok(),
        "stale pre-call value after report must not be provable"
    );
}
