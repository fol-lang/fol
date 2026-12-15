//! End-to-end tests for STD_PROOF M1: ghost proof library `std::proof::{seq, arith, laws}`.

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
    let opts = ProofOptions {
        deny_admit: true,
        ..ProofOptions::default()
    };
    let out = check(&input, Some(&lowered), &opts);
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
fn m1_proof_free_app_skips_std_proof() {
    let (input, out) = check_std_user(
        "m1_proof_free",
        r#"
use std: pkg = {"std"};

fun[] main(): int = {
    return std::nums::clamp_int(5, 0, 10);
};
"#,
    );
    assert!(
        input.is_empty(),
        "proof-free app must collect zero std proofs, got {}",
        input.decls.len()
    );
    assert!(out.is_ok());
    assert_eq!(out.verdicts.len(), 0);
}

#[test]
fn m1_std_proof_seq_theorems_check_axiom_free() {
    assert_ok(
        "m1_std_proof_seq",
        r#"
use std: pkg = {"std"};

thm use_seq_len_and_cat(T)(xs, ys: seq[T]):
    lst::len(lst::rev(xs)) == lst::len(xs) = prf {
    qed std::proof::len_rev(xs);
};

thm use_seq_len_cat_comm(T)(xs, ys: seq[T]):
    lst::len(lst::cat(xs, ys)) == lst::len(lst::cat(ys, xs)) = prf {
    qed std::proof::len_cat_comm(xs, ys);
};

thm use_seq_len_zero_iff(T)(xs: seq[T]):
    lst::len(xs) == 0 <-> xs == lst::nil = prf {
    qed std::proof::len_zero_iff_nil(xs);
};

thm use_seq_take_drop(T)(n: nat, xs: seq[T]):
    lst::cat(std::proof::take(n, xs), std::proof::drop(n, xs)) == xs = prf {
    qed std::proof::take_drop_cat(n, xs);
};

thm use_seq_take_len(T)(n: nat, xs: seq[T]):
    lst::len(std::proof::take(n, xs)) <= lst::len(xs) and lst::len(std::proof::take(n, xs)) <= n = prf {
    ctr;
    qed std::proof::len_take_le(n, xs);
    qed std::proof::len_take_le_n(n, xs);
};

thm use_seq_drop_and_count(T)(n: nat, p: {fun(x: T): bol}, xs: seq[T]):
    lst::len(std::proof::drop(n, xs)) <= lst::len(xs) and std::proof::count_if(p, xs) <= lst::len(xs) = prf {
    ctr;
    qed std::proof::len_drop_le(n, xs);
    qed std::proof::count_if_le_len(p, xs);
};

thm use_seq_mem_rev(T)(x: T, xs: seq[T]):
    std::proof::mem(x, lst::rev(xs)) <-> std::proof::mem(x, xs) = prf {
    qed std::proof::mem_rev_iff(x, xs);
};

thm use_seq_nil_iff(T)(xs, ys: seq[T]):
    (lst::cat(xs, ys) == lst::nil <-> xs == lst::nil and ys == lst::nil)
    and (lst::rev(xs) == lst::nil <-> xs == lst::nil) = prf {
    ctr;
    qed std::proof::cat_eq_nil_iff(xs, ys);
    qed std::proof::rev_eq_nil_iff(xs);
};

thm use_seq_nth_or(T)(xs, ys: seq[T], i: nat, fb: T):
    (lst::len(xs) <= i -> std::proof::nth_or(xs, i, fb) == fb)
    and (i < lst::len(xs) -> std::proof::nth_or(lst::cat(xs, ys), i, fb) == std::proof::nth_or(xs, i, fb)) = prf {
    ctr;
    qed std::proof::nth_or_oob(xs, i, fb);
    qed std::proof::nth_or_cat_left(xs, ys, i, fb);
};

thm use_seq_pred_and_sorted(T: ord)(p: {fun(x: T): prp}, x: T, xs, ys: seq[T]):
    (std::proof::all_p(p, lst::cat(xs, ys)) <-> std::proof::all_p(p, xs) and std::proof::all_p(p, ys))
    and (std::proof::all_p(p, xs) -> std::proof::mem(x, xs) -> p(x)) = prf {
    ctr;
    qed std::proof::all_p_cat_iff(p, xs, ys);
    qed std::proof::all_p_mem(p, x, xs);
};

thm use_seq_sorted(T: ord)(x: T, xs: seq[T]):
    std::proof::sorted_le(lst::cons(x, lst::nil))
    and (std::proof::sorted_le(lst::cons(x, xs)) -> std::proof::sorted_le(xs)) = prf {
    ctr;
    qed std::proof::sorted_le_singleton(x);
    qed std::proof::sorted_le_tail(x, xs);
};

thm use_exec_vec_helpers(T)(xs: seq[T], v: T, i, j: nat):
    lst::len(lst::push(xs, v)) == lst::len(xs) + 1
    and (i < lst::len(xs) -> j < lst::len(xs) ->
         exi ys: seq[T], lst::swap_opt(xs, i, j) == opt::som(ys) and lst::len(ys) == lst::len(xs)) = prf {
    ctr;
    qed std::proof::len_push(xs, v);
    qed std::proof::swap_opt_some_of_lt(xs, i, j);
};
"#,
    );
}

#[test]
fn m1_std_proof_arith_theorems_check_axiom_free() {
    assert_ok(
        "m1_std_proof_arith",
        r#"
use std: pkg = {"std"};

thm use_divides_trans_add(a, b, c: nat):
    (std::proof::divides(a, b) -> std::proof::divides(b, c) -> std::proof::divides(a, c))
    and (std::proof::divides(a, b) -> std::proof::divides(a, c) -> std::proof::divides(a, b + c)) = prf {
    ctr;
    qed std::proof::divides_trans(a, b, c);
    qed std::proof::divides_add(a, b, c);
};

thm use_divides_mod_and_div(a, b: nat):
    (a > 0 -> (std::proof::divides(a, b) <-> b % a == 0))
    and (b > 0 -> a / b <= a) = prf {
    ctr;
    qed std::proof::divides_iff_mod_zero(a, b);
    qed std::proof::div_le_self(a, b);
};

thm use_pow2(a, b, k: nat):
    (1 <= nat::pow(2, k))
    and (a <= b -> nat::pow(2, a) <= nat::pow(2, b)) = prf {
    ctr;
    qed std::proof::pow2_pos(k);
    qed std::proof::pow2_mono(a, b);
};

thm use_bit_comm(k, a, b: nat):
    nat::bit_op(k, std::proof::band, a, b) == nat::bit_op(k, std::proof::band, b, a)
    and nat::bit_op(k, std::proof::bor, a, b) == nat::bit_op(k, std::proof::bor, b, a) = prf {
    ctr;
    qed std::proof::bit_and_comm(k, a, b);
    qed std::proof::bit_or_comm(k, a, b);
};

thm use_bit_xor_and_zero(k, a, b: nat):
    nat::bit_op(k, std::proof::bxor, a, b) == nat::bit_op(k, std::proof::bxor, b, a)
    and (nat::bit_op(k, std::proof::band, 0, b) == 0 and nat::bit_op(k, std::proof::bxor, a, a) == 0) = prf {
    ctr;
    qed std::proof::bit_xor_comm(k, a, b);
    ctr;
    qed std::proof::bit_and_zero_left(k, b);
    qed std::proof::bit_xor_self(k, a);
};
"#,
    );
}

#[test]
fn m1_std_proof_laws_claim_by_user_type() {
    assert_ok(
        "m1_std_proof_laws",
        r#"
use std: pkg = {"std"};

typ BitFlag()(std::proof::involutive[BitFlag], std::proof::idempotent[BitFlag]): rec = {
    var flag: bol;
};

fun (BitFlag)invert(): BitFlag = {
    return { flag = not self.flag };
};

fun (BitFlag)normalize(): BitFlag = {
    return { flag = self.flag };
};

thm (BitFlag)invert_twice: self.invert().invert() == self = prf {
    cas self {
        is mk(b) -> {
            cas b {
                is false -> { unf invert; rfl; };
                is true -> { unf invert; rfl; };
            };
        };
    };
};

thm (BitFlag)normalize_twice: self.normalize().normalize() == self.normalize() = prf {
    cas self {
        is mk(b) -> {
            cas b {
                is false -> { unf normalize; rfl; };
                is true -> { unf normalize; rfl; };
            };
        };
    };
};

thm flag_twice(f: BitFlag): f.invert().invert() == f = prf {
    qed std::proof::involutive::invert_twice(f);
};
"#,
    );
}
