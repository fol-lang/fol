//! End-to-end tests for STD_PROOF M2: string intrinsic reflection + differential
//! parity against `fol-runtime`, bounded generic (`T: ord`) reflection, and pure
//! routine-value (`CallIndirect`) reflection.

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
fn m2_string_intrinsics_reflect_and_match_runtime_semantics() {
    assert_ok(
        "m2_str_ops",
        r#"
fun[exp] byte_of(s: str, i: int): int = {
    return .str_byte(s, i);
};

fun[exp] from_byte(v: int): str = {
    return .byte_to_str(v);
};

fun[exp] slice_of(s: str, start, len: int): str = {
    return .str_sub(s, start, len);
};

fun[exp] find_in(hay, needle: str): int = {
    return .str_find(hay, needle);
};

fun[exp] find_after(hay, needle: str, start: int): int = {
    return .str_find_from(hay, needle, start);
};

fun[exp] cat2(a, b: str): str = {
    return a + b;
};

fun[exp] roundtrip_bytes(s: str): str = {
    return .str_from_bytes(.str_bytes(s));
};

// ASCII, empty, OOB, and multi-byte UTF-8 differential parity cases against fol-runtime.
thm byte_ascii: byte_of("abc", 0) == 97 and byte_of("abc", 2) == 99 = prf { evl; };
thm byte_oob: byte_of("", 0) == -1 and byte_of("ab", -1) == -1 and byte_of("ab", 5) == -1 = prf { evl; };
thm byte_utf8: byte_of("hé", 1) == 195 and byte_of("hé", 2) == 169 = prf { evl; };
thm bytes_roundtrip: roundtrip_bytes("café") == "café" and roundtrip_bytes("") == "" = prf { evl; };

thm of_byte_ascii: from_byte(65) == "A" and from_byte(128) == "" and from_byte(-1) == "" = prf { evl; };

thm sub_ascii: slice_of("hello", 1, 3) == "ell" and slice_of("hi", 0, 99) == "hi" = prf { evl; };
thm sub_clamps: slice_of("hi", 99, 1) == "" and slice_of("hi", -5, 1) == "h" = prf { evl; };
thm sub_utf8_snap: slice_of("héllo", 2, 0) == "" and slice_of("unié", 3, 1) == "é" = prf { evl; };

thm find_cases:
    find_in("hello world", "world") == 6
    and find_in("hello", "xyz") == -1
    and find_in("abc", "") == 0 = prf { evl; };

thm find_from_cases:
    find_after("abab", "ab", 1) == 2
    and find_after("héllo", "l", 2) == -1
    and find_after("héllo", "l", 3) == 3
    and find_after("ab", "", 2) == 2
    and find_after("ab", "a", -1) == -1 = prf { evl; };

thm cat2_eval: cat2("foo", "bar") == "foobar" = prf { evl; };

thm find_in_lower_bound(hay, needle: str):
    str::utf8_len(hay) <= 1000000 -> -1 <= find_in(hay, needle) and find_in(hay, needle) <= big::ofNat(str::utf8_len(hay)) = prf {
    fix h;
    unf find_in;
    hav hf1: -1 <= str::find(hay, needle) = str::find_ge_neg_one(hay, needle);
    hav hf2: str::find(hay, needle) <= big::ofNat(str::utf8_len(hay)) = str::find_le_len(hay, needle);
    lia;
};
"#,
    );
}

#[test]
fn m2_bounded_generic_ord_routines_reflect_generically() {
    assert_ok(
        "m2_ord_generic",
        r#"
fun[exp] min2(T: ord + clone)(a, b: T): T = {
    if (a <= b) {
        return [cln]a;
    } else {
        return [cln]b;
    };
};

fun[exp] is_sorted_2(T: ord + clone)(xs: vec[T]): bol = {
    var[mut] i: int = 1;
    loop[dec = big::nat_abs(big::ofNat(lst::len(xs)) - i)](i < .len(xs)) {
        if (xs[i - 1] > xs[i]) {
            return false;
        } else {
        };
        i = i + 1;
    };
    return true;
};

fun[exp] index_of_gen(T: ord + clone)(xs: vec[T], needle: T): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(big::ofNat(lst::len(xs)) - i)](i < .len(xs)) {
        if (xs[i] == needle) {
            return i;
        } else {
        };
        i = i + 1;
    };
    return 0 - 1;
};

fun[exp] contains_gen(T: ord + clone)(xs: vec[T], needle: T): bol = {
    return index_of_gen(xs, [cln]needle) >= 0;
};

thm min2_le_left(T: ord)(a, b: T): min2(a, b) <= a = prf {
    unf min2, ord::leb;
    cas ord::dec_le(a, b) {
        is isFalse(hn) -> {
            cas ord::total(a, b) {
                is inl(hab) -> { exf; qed hn(hab); };
                is inr(hba) -> {
                    shw b <= a;
                    qed hba;
                };
            };
        };
        is isTrue(hab) -> {
            shw a <= a;
            qed ord::refl(a);
        };
    };
};

thm sorted_empty(T: ord)(): is_sorted_2(lst::nil) == true = prf {
    unf is_sorted_2;
    evl;
};

thm contains_empty(T: ord)(x: T): contains_gen(lst::nil, x) == false = prf {
    unf contains_gen, index_of_gen;
    evl;
};
"#,
    );
}

#[test]
fn m2_pure_routine_value_parameters_reflect() {
    assert_ok(
        "m2_call_indirect",
        r#"
fun[exp] apply_twice(T: clone)(x: T, f: {fun(v: T): T}): T = {
    return f(f([cln]x));
};

fun[exp] count_matching(T: clone)(xs: vec[T], keep: {fun(v: T): bol}): int = {
    var[mut] total: int = 0;
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(big::ofNat(lst::len(xs)) - i)](i < .len(xs)) {
        if (keep([cln]xs[i])) {
            total = total + 1;
        } else {
        };
        i = i + 1;
    };
    return total;
};

thm apply_twice_eq(T)(x: T, f: {fun(v: T): out[T, nvr]}, y: T, z: T):
    f(x) == y -> f(y) == z -> apply_twice(x, f) == z = prf {
    fix h1, h2;
    unf apply_twice;
    rvt h1;
    cas f(x) {
        is ret(v) -> {
            unf out::holds;
            fix h1;
            rew h1;
            unf out::then;
            rvt h2;
            cas f(y) {
                is ret(w) -> {
                    unf out::holds;
                    fix h2;
                    qed h2;
                };
                is rpt(e) -> { cas e {}; };
                is brk -> { unf out::holds; fix h2; exf; qed h2; };
            };
        };
        is rpt(e) -> { cas e {}; };
        is brk -> { unf out::holds; fix h1; exf; qed h1; };
    };
};

thm count_matching_empty(T)(keep: {fun(v: T): out[bol, nvr]}):
    count_matching(lst::nil, keep) == 0 = prf {
    unf count_matching;
    lia;
};
"#,
    );
}
