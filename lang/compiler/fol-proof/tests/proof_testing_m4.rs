//! End-to-end tests for PROOF_TESTING M4:
//! - M4.1: User-overridable `thm (f)spec` and `thm (f::loop_i)inv` (and mismatch rejection)
//! - M4.2: Universal zero-axiom loop theorems in `std::{vecs, iter, codec, heap}`

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_source(name: &str, source: &str) -> fol_proof::front::ProofOutcome {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    let opts = ProofOptions {
        deny_admit: true,
        ..ProofOptions::default()
    };
    check(&input, Some(&lowered), &opts)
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
        out.theorems().all(|v| v.accepted && v.axioms.is_empty()),
        "{name}: expected all theorems accepted and axiom-free, got:\n{:#?}",
        out.verdicts
    );
}

#[test]
fn m4_user_override_thm_spec_and_modular_reuse() {
    assert_ok(
        "m4_user_spec",
        r#"
fun[req = 0 <= n and n <= 1000, ens = res == n * n] sq_manual(n: int): int = {
    return n * n;
};

thm (sq_manual)spec(n: int):
    (0 <= n and n <= 1000) ->
    out::holds(sq_manual(n), fun(res: int) => res == n * n) = prf {
    fix h;
    unf sq_manual;
    ring;
};

fun[req = 0 <= n and n <= 1000, ens = res == n * n] sq_caller(n: int): int = {
    return sq_manual(n);
};
"#,
    );
}

#[test]
fn m4_user_override_mismatched_spec_rejected() {
    let out = check_source(
        "m4_user_spec_mismatch",
        r#"
fun[req = 0 <= n and n <= 1000, ens = res == n * n] sq_bad(n: int): int = {
    return n * n;
};

thm (sq_bad)spec(n: int): n == n = prf {
    rfl;
};
"#,
    );
    assert!(!out.is_ok(), "expected mismatched thm (sq_bad)spec to fail");
    assert!(
        out.diagnostics.iter().any(|d| d.error.code() == "V1008"),
        "expected V1008 mismatch, got: {:#?}",
        out.diagnostics
    );
}

#[test]
fn m4_std_vecs_universal_loop_theorems() {
    assert_ok(
        "m4_vecs_universal",
        r#"
use std: pkg = {"std"};

thm use_vecs_universal(T)(xs, ys: vec[T], count, start, stop: int, v: T):
    (0 <= count and count <= 1000000 ->
        lst::len(std::vecs::fill(count, v)) == big::nat_abs(count))
    and ((lst::len(xs) <= 1000000 ->
            lst::len(std::vecs::reverse(xs)) == lst::len(xs))
         and ((lst::len(xs) + lst::len(ys) <= 1000000 ->
                lst::len(std::vecs::concat(xs, ys)) == lst::len(xs) + lst::len(ys))
              and (start <= stop and stop - start <= 1000000 and stop <= 9223372036854775806 ->
                lst::len(std::vecs::range_int(start, stop)) == big::nat_abs(stop - start)))) = prf {
    ctr;
    qed std::vecs::fill_len(count, v);
    ctr;
    qed std::vecs::reverse_len(xs);
    ctr;
    qed std::vecs::concat_len(xs, ys);
    qed std::vecs::range_int_len(start, stop);
};
"#,
    );
}

#[test]
fn m4_std_iter_and_heap_universal_loop_theorems() {
    assert_ok(
        "m4_iter_heap_universal",
        r#"
use std: pkg = {"std"};

thm use_iter_universal(T, U)(xs: vec[T], step: {fun(v: T): out[U, nvr]}, pred: {fun(v: T): out[bol, nvr]}):
    ((all v: T, out::holds(step(v), fun(u: U) => u == u)) and lst::len(xs) <= 1000000 ->
        lst::len(std::iter::map_to(xs, step)) == lst::len(xs))
    and (((all v: T, out::holds(pred(v), fun(b: bol) => b == b)) and lst::len(xs) <= 1000000 ->
            lst::len(std::iter::filter(xs, pred)) <= lst::len(xs))
         and ((all v: T, out::holds(pred(v), fun(b: bol) => b == b)) and lst::len(xs) <= 1000000 ->
            out::holds(std::iter::count_if(xs, pred), fun(res: int) => 0 <= res and res <= big::ofNat(lst::len(xs))))) = prf {
    ctr;
    qed std::iter::map_to_len(xs, step);
    ctr;
    qed std::iter::filter_len_le(xs, pred);
    qed std::iter::count_if_bounds(xs, pred);
};

thm use_heap_push_len(T: ord)(xs: vec[T], x: T):
    (lst::len(xs) <= 1000000 ->
        lst::len(std::heap::heap_push(xs, x)) == lst::len(xs) + 1)
    and (0 < lst::len(xs) and lst::len(xs) <= 1000000 ->
        lst::len(std::heap::heap_pop(xs)) + 1 == lst::len(xs)) = prf {
    ctr;
    qed std::heap::heap_push_len(xs, x);
    qed std::heap::heap_pop_len(xs);
};
"#,
    );
}

#[test]
fn m4_std_codec_universal_loop_theorems() {
    assert_ok(
        "m4_codec_universal",
        r#"
use std: pkg = {"std"};

thm use_codec_universal(s: str):
    (str::utf8_len(s) <= 1000000 ->
        str::utf8_len(std::codec::hex_encode(s)) == 2 * str::utf8_len(s))
    and ((str::utf8_len(s) <= 1000000 ->
            out::holds(std::codec::crc32(s), fun(r: int) => 0 <= r and r <= 4294967295))
         and (str::utf8_len(s) <= 1000000 ->
            str::utf8_len(std::codec::crc32_hex(s)) == 8)) = prf {
    ctr;
    qed std::codec::hex_encode_len(s);
    ctr;
    qed std::codec::crc32_u32_range(s);
    qed std::codec::crc32_hex_len(s);
};
"#,
    );
}

#[test]
fn m4_user_override_loop_inv_accepted() {
    assert_ok(
        "m4_user_loop_inv",
        r#"
fun[req = 0 <= n and n <= 100, ens = res == n] count_up(n: int): int = {
    var[mut] i: int = 0;
    loop[inv = 0 <= i and i <= n, dec = big::nat_abs(n - i)](i < n) {
        i = i + 1;
    };
    return i;
};

thm count_up_loop_aux(k: nat):
    all n, i: int,
        big::nat_abs(n - i) < k ->
        (0 <= i and i <= n) ->
        out::holds(count_up::loop_i(n, i), fun(res: int) => res == n) = prf {
    ind k {
        is zero -> { fix n, i, hk, hinv; exf; lia; };
        is succ(m, ih) -> {
            fix n, i, hk, hinv;
            unf count_up::loop_i;
            cas big::decLt(i, n) {
                is isFalse(hdone) -> { unf out::holds; lia; };
                is isTrue(hlt) -> {
                    unf int::chk;
                    cas big::decLe(-9223372036854775808, i + 1) {
                        is isFalse(hbad) -> { exf; lia; };
                        is isTrue(hlo) -> {
                            cas big::decLe(i + 1, 9223372036854775807) {
                                is isFalse(hbad) -> { exf; lia; };
                                is isTrue(hhi) -> {
                                    app ih;
                                    lia;
                                    lia;
                                };
                            };
                        };
                    };
                };
            };
        };
    };
};

thm (count_up::loop_i)inv(n, i: int):
    (0 <= i and i <= n) ->
    out::holds(count_up::loop_i(n, i), fun(res: int) => res == n) = prf {
    fix hinv;
    app count_up_loop_aux(big::nat_abs(n - i) + 1);
    lia;
    qed hinv;
};
"#,
    );
}
