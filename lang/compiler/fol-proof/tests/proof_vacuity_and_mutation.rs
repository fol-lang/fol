//! Proof vacuity checks and mutation rejection tests (PROOF_TESTING M5.1).
//!
//! 1. Non-vacuity witnesses prove that preconditions on `fun[req, ...]` and
//!    conditional `thm`s across `std::*` are satisfiable (existential witnesses).
//! 2. Mutation rejection tests verify that off-by-one postconditions and
//!    violated `typ[inv]` invariants fail with `V1004` or `V1008`.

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

fn assert_rejected(name: &str, source: &str, expected_codes: &[&str]) {
    let out = check_source(name, source);
    assert!(
        !out.is_ok(),
        "{name}: expected mutated false spec to be rejected, but it passed"
    );
    assert!(
        out.diagnostics
            .iter()
            .any(|d| expected_codes.contains(&d.error.code())),
        "{name}: expected one of {:?}, got:\n{:#?}",
        expected_codes,
        out.diagnostics
    );
}

#[test]
fn m5_non_vacuity_witnesses_for_std_math_and_core_modules() {
    assert_ok(
        "m5_non_vacuity",
        r#"
use std: pkg = {"std"};

// std::math::bits preconditions
thm witness_align_down_req:
    exi x: int, exi align: int,
        0 <= x and align > 0 and std::math::align_down(x, align) == 8 = prf {
    wit 11;
    wit 8;
};

thm witness_align_up_req:
    exi x: int, exi align: int,
        0 <= x and align > 0 and x <= 9223372036854775807 - align and
        std::math::align_up(x, align) == 16 = prf {
    wit 9;
    wit 8;
};

thm witness_div_ceil_req:
    exi a: int, exi b: int,
        0 <= a and b > 0 and a <= 9223372036854775807 - b and
        std::math::div_ceil(a, b) == 3 = prf {
    wit 7;
    wit 3;
};

thm witness_ilog2_and_next_pow2_req:
    exi x: int,
        1 <= x and x <= 4611686018427387904 and
        std::math::ilog2(x) == 2 and std::math::next_pow2(x) == 8 = prf {
    wit 5;
};

thm witness_isqrt_req:
    exi n: int,
        0 <= n and n <= 4611686018427387903 and
        std::math::isqrt(n) == 3 = prf {
    wit 10;
};

// std::math::rat preconditions
thm witness_rat_reqs:
    exi num: int, exi den: int,
        den > 0 and num != -9223372036854775808 = prf {
    wit 3;
    wit 4;
};

// std::math::geom preconditions
thm witness_range_reqs:
    exi lo: int, exi hi: int,
        lo <= hi and -4611686018427387903 <= lo and hi <= 4611686018427387903 = prf {
    wit 2;
    wit 9;
};

thm witness_rect_reqs:
    exi x: int, exi y: int, exi w: int, exi h: int, exi dx: int, exi dy: int,
        w >= 0 and h >= 0 and
        w <= 3037000499 and h <= 3037000499 and
        -2000000000 <= x and x <= 2000000000 and w <= 2000000000 and
        -2000000000 <= y and y <= 2000000000 and h <= 2000000000 and
        0 <= dx and dx <= 1000000000 and 0 <= dy and dy <= 1000000000 = prf {
    wit 1;
    wit 2;
    wit 10;
    wit 20;
    wit 1;
    wit 2;
};

// std::nums conditional theorems
thm witness_nums_conds:
    exi v: int, exi lo: int, exi hi: int,
        lo <= hi and lo <= v and v <= hi and
        std::nums::clamp_int(v, lo, hi) == v = prf {
    wit 5;
    wit 0;
    wit 10;
};

thm witness_nums_gcd_cond:
    exi x: int, exi y: int,
        x != -9223372036854775808 and y != -9223372036854775808 and
        std::nums::gcd(x, y) == 6 = prf {
    wit 18;
    wit 12;
};

// std::grid conditional theorems
thm witness_grid_cond:
    exi w: int, exi h: int, exi r: int, exi c: int,
        0 <= r and r < h and 0 <= c and c < w and
        w <= 1000000 and h <= 1000000 and
        std::grid::in_bounds(w, h, r, c) == true = prf {
    wit 4;
    wit 3;
    wit 1;
    wit 2;
};

// std::chars conditional theorems
thm witness_chars_cond:
    exi c: chr,
        std::chars::is_hex_digit(c) == true and
        std::chars::digit_value(c) == 7 = prf {
    wit '7';
};

// std::vecs conditional theorems
thm witness_vecs_cond:
    exi count: int, exi start: int, exi stop: int,
        0 <= count and count <= 1000000 and
        start <= stop and stop - start <= 1000000 and stop <= 9223372036854775806 and
        lst::len(std::vecs::range_int(start, stop)) == 3 = prf {
    wit 3;
    wit 10;
    wit 13;
};

// std::heap conditional theorems
thm witness_heap_cond:
    exi xs: vec[int],
        0 < lst::len(xs) and lst::len(xs) <= 1000000 = prf {
    wit lst::cons(1, lst::nil);
};

// std::iter conditional theorems
thm witness_iter_cond:
    exi xs: vec[int],
        lst::len(xs) <= 1000000 = prf {
    wit lst::cons(1, lst::cons(2, lst::nil));
};

// std::strn conditional theorems
thm witness_strn_cond:
    exi text: str, exi prefix: str,
        str::utf8_len(text) < str::utf8_len(prefix) and
        std::strn::starts_with(text, prefix) == false = prf {
    wit "hi";
    wit "hello";
};

// std::path conditional theorems
thm witness_path_cond:
    exi left: str,
        str::utf8_len(left) <= 1000000 and
        std::path::join(left, "") == left = prf {
    wit "/tmp";
};

// std::codec conditional theorems
thm witness_codec_cond:
    exi s: str,
        str::utf8_len(s) <= 1000000 and
        str::utf8_len(std::codec::hex_encode(s)) == 4 and
        str::utf8_len(std::codec::crc32_hex(s)) == 8 = prf {
    wit "Hi";
};
"#,
    );
}

#[test]
fn m5_mutation_rejects_false_specs_and_violated_invariants() {
    // 1. Off-by-one isqrt postcondition
    assert_rejected(
        "m5_mut_isqrt",
        r#"
use std: pkg = {"std"};
thm bad_isqrt(n: int):
    0 <= n and n <= 100 -> std::math::isqrt(n) * std::math::isqrt(n) == n = prf {
    fix h;
    unf std::math::isqrt;
    lia;
};
"#,
        &["V1004"],
    );

    // 2. Off-by-one align_up postcondition
    assert_rejected(
        "m5_mut_align_up",
        r#"
use std: pkg = {"std"};
thm bad_align_up(x, align: int):
    0 <= x and align > 0 and x <= 1000 ->
    std::math::align_up(x, align) < x = prf {
    fix h;
    unf std::math::align_up;
    lia;
};
"#,
        &["V1004"],
    );

    // 3. Off-by-one align_down postcondition
    assert_rejected(
        "m5_mut_align_down",
        r#"
use std: pkg = {"std"};
thm bad_align_down(x, align: int):
    0 <= x and align > 0 ->
    std::math::align_down(x, align) > x = prf {
    fix h;
    unf std::math::align_down;
    lia;
};
"#,
        &["V1004"],
    );

    // 4. Off-by-one div_ceil postcondition
    assert_rejected(
        "m5_mut_div_ceil",
        r#"
use std: pkg = {"std"};
thm bad_div_ceil(a, b: int):
    0 <= a and b > 0 and a <= 1000 ->
    std::math::div_ceil(a, b) * b < a = prf {
    fix h;
    unf std::math::div_ceil;
    lia;
};
"#,
        &["V1004"],
    );

    // 5. Violated Rat::inv (den == 0)
    assert_rejected(
        "m5_mut_rat_inv",
        r#"
use std: pkg = {"std"};
fun[ens = true] bad_rat(): std::math::Rat = {
    return { num = 1, den = 0 };
};
"#,
        &["V1004", "V1008"],
    );

    // 6. Violated Range::inv (lo > hi)
    assert_rejected(
        "m5_mut_range_inv",
        r#"
use std: pkg = {"std"};
fun[ens = true] bad_range(): std::math::Range = {
    return { lo = 5, hi = 3 };
};
"#,
        &["V1004", "V1008"],
    );

    // 7. Violated Rect::inv (w < 0)
    assert_rejected(
        "m5_mut_rect_inv",
        r#"
use std: pkg = {"std"};
fun[ens = true] bad_rect(): std::math::Rect = {
    return { x = 0, y = 0, w = -1, h = 4 };
};
"#,
        &["V1004", "V1008"],
    );

    // 8. Mutated clamp_int postcondition
    assert_rejected(
        "m5_mut_clamp_int",
        r#"
use std: pkg = {"std"};
thm bad_clamp(v, lo, hi: int):
    lo <= hi -> std::nums::clamp_int(v, lo, hi) < lo = prf {
    fix h;
    unf std::nums::clamp_int;
    lia;
};
"#,
        &["V1004"],
    );

    // 9. Off-by-one hex_encode_len postcondition
    assert_rejected(
        "m5_mut_hex_encode_len",
        r#"
use std: pkg = {"std"};
thm bad_hex_len: str::utf8_len(std::codec::hex_encode("Hi")) == 3 = prf {
    evl;
};
"#,
        &["V1004"],
    );
}
