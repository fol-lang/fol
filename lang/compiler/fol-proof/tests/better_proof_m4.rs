//! End-to-end tests for BETTER_PROOF M4: proof-certified `lang/library/std/`
//! modules (nums, chars, grid, strn, fmt, heap, jsondoc, path) plus the
//! zero-overhead guard ensuring proof-free apps skip imported `std/` theorems.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_std_user(
    name: &str,
    source: &str,
) -> (fol_proof::front::ProofInput, fol_proof::front::ProofOutcome) {
    let temp = fol_testkit::TempFixture::new(name);
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, source).expect("write");
    let (input, lowered) = rsupport::front_path(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    let lowered = lowered.expect("lower");
    let out = check(&input, Some(&lowered), &ProofOptions::default());
    (input, out)
}

fn assert_ok(name: &str, source: &str) {
    let (_, out) = check_std_user(name, source);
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
fn m4_proof_free_app_skips_imported_std_proofs() {
    let (input, out) = check_std_user(
        "m4_proof_free",
        r#"
use std: pkg = {"std"};

fun[] main(): int = {
    return std::nums::clamp_int(42, 0, 10);
};
"#,
    );
    assert!(
        input.is_empty(),
        "proof-free app must collect zero std proofs, got {} decls",
        input.decls.len()
    );
    assert!(out.is_ok());
    assert_eq!(out.verdicts.len(), 0);
}

#[test]
fn m4_std_nums_and_chars_and_fmt_certified() {
    assert_ok(
        "m4_std_wave0_a",
        r#"
use std: pkg = {"std"};

thm user_uses_nums(v: int):
    0 <= std::nums::clamp_int(v, 0, 100) and std::nums::clamp_int(v, 0, 100) <= 100 = prf {
    app std::nums::clamp_int_in_range;
    lia;
};

thm user_uses_gcd(x, y: int):
    x != -9223372036854775808 -> y != -9223372036854775808 -> 0 <= std::nums::gcd(x, y) = prf {
    fix h1, h2;
    qed std::nums::gcd_nonneg(x, y, h1, h2);
};

thm user_uses_nums_extra(b, x, y: int):
    std::nums::lcm(0, y) == 0 and std::nums::pow_int(b, 0) == 1 = prf {
    ctr;
    qed std::nums::lcm_zero_left(y);
    qed std::nums::pow_int_zero(b);
};

thm user_uses_overflowing(a, b: int):
    .ret(std::nums::overflowing_add(a, b)) and .ret(std::nums::overflowing_sub(a, b)) = prf {
    ctr;
    qed std::nums::overflowing_add_returns(a, b);
    qed std::nums::overflowing_sub_returns(a, b);
};

thm user_uses_chars(c: chr):
    c.val <= 1114111 ->
    -1 <= std::chars::digit_value(c) and std::chars::digit_value(c) <= 15 = prf {
    fix hc;
    qed std::chars::digit_value_range(c, hc);
};

thm user_uses_chars_hex(c: chr):
    c.val <= 1114111 ->
    (std::chars::is_hex_digit(c) <-> std::chars::digit_value(c) >= 0) = prf {
    fix hc;
    qed std::chars::is_hex_digit_iff_nonneg(c, hc);
};

thm user_uses_fmt:
    std::fmt::bol_to_str(true) == "true" and std::fmt::digit_count(0) == 1 = prf {
    ctr;
    qed std::fmt::bol_to_str_true;
    qed std::fmt::digit_count_zero;
};
"#,
    );
}

#[test]
fn m4_std_grid_strn_heap_jsondoc_certified() {
    assert_ok(
        "m4_std_wave1_2",
        r#"
use std: pkg = {"std"};

thm user_uses_grid_stride(w, h, r, c: int):
    std::grid::in_bounds(w, h, r, c) and w * h <= 9223372036854775807 ->
    0 <= std::grid::offset(w, r, c) and std::grid::offset(w, r, c) < w * h = prf {
    fix h_in;
    qed std::grid::offset_in_bounds(w, h, r, c, h_in);
};

thm user_uses_strn(s: str, b: int):
    str::utf8_len(s) <= 9223372036854775807 ->
    (std::strn::is_empty(s) <-> str::utf8_len(s) == 0) and .ret(std::strn::is_space_byte(b)) = prf {
    fix hl;
    ctr;
    qed std::strn::is_empty_iff_len_zero(s, hl);
    qed std::strn::is_space_byte_returns(b);
};

thm user_uses_jsondoc(doc: std::jsondoc::Doc):
    lst::len(doc.nodes) <= 9223372036854775807 ->
    std::jsondoc::none() == -1 and std::jsondoc::kind_of(doc, -1) == -1 = prf {
    fix hl;
    ctr;
    qed std::jsondoc::none_is_neg_one;
    app (std::jsondoc::kind_of_oob(doc, -1, hl));
    lft;
    lia;
};
"#,
    );
}
