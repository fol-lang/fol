//! End-to-end tests for STD_PROOF M4: practical verified systems math
//! (`std::math::{bits, rat, geom}`), zero-axiom gate under `--deny-admit`,
//! zero-overhead guard for proof-free apps, and compiled runtime + `--proof-opt`.

mod rsupport;

use fol_proof::front::{check, ProofOptions};

fn check_std_user(
    name: &str,
    source: &str,
) -> (
    fol_proof::front::ProofInput,
    fol_lower::LoweredWorkspace,
    fol_proof::front::ProofOutcome,
) {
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
    (input, lowered, out)
}

fn assert_ok(name: &str, source: &str) {
    let (_, _, out) = check_std_user(name, source);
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
fn m4_std_math_bits_align_certified() {
    assert_ok(
        "m4_math_bits_align",
        r#"
use std: pkg = {"std"};

thm use_pow2(x: int):
    (std::math::is_pow2(x) -> x > 0)
    and (std::math::is_pow2(1) == true
         and (std::math::is_pow2(2) == true
              and (std::math::is_pow2(0) == false
                   and std::math::is_pow2(3) == false))) = prf {
    ctr;
    qed std::math::is_pow2_pos(x);
    ctr;
    qed std::math::is_pow2_one;
    ctr;
    qed std::math::is_pow2_two;
    ctr;
    qed std::math::is_pow2_zero;
    qed std::math::is_pow2_three;
};

thm use_align(x, a: int):
    0 <= x and a > 0 and x <= 9223372036854775807 - a ->
    std::math::align_down(x, a) % a == 0
    and std::math::align_up(x, a) % a == 0 = prf {
    fix h;
    ctr;
    app std::math::align_down_multiple;
    lia;
    app std::math::align_up_multiple;
    lia;
};
"#,
    );
}

#[test]
fn m4_std_math_bits_div_ceil_certified() {
    assert_ok(
        "m4_math_bits_div_ceil",
        r#"
use std: pkg = {"std"};

thm use_div_ceil_nonneg(x, a: int):
    0 <= x and a > 0 and x <= 9223372036854775807 - a ->
    0 <= std::math::div_ceil(x, a) = prf {
    qed std::math::div_ceil_nonneg(x, a);
};

thm use_div_ceil_bounds(x, a: int):
    0 <= x and a > 0 and x <= 9223372036854775807 - a ->
    std::math::div_ceil_ok(x, a, std::math::div_ceil(x, a)) = prf {
    qed std::math::div_ceil_bounds(x, a);
};
"#,
    );
}

#[test]
fn m4_std_math_bits_ilog_pow2_isqrt_certified() {
    assert_ok(
        "m4_math_bits_b",
        r#"
use std: pkg = {"std"};

thm use_ilog2_next_pow2_isqrt(n: int):
    std::math::ilog2(1) == 0
    and (std::math::ilog2(2) == 1
         and (std::math::ilog2(8) == 3
              and (std::math::next_pow2(1) == 1
                   and (std::math::next_pow2(5) == 8
                        and (0 <= n and n <= 4611686018427387903 ->
                             std::math::isqrt_ok(n, std::math::isqrt(n))))))) = prf {
    ctr;
    qed std::math::ilog2_one;
    ctr;
    qed std::math::ilog2_two;
    ctr;
    qed std::math::ilog2_eight;
    ctr;
    qed std::math::next_pow2_one;
    ctr;
    qed std::math::next_pow2_five;
    qed std::math::isqrt_spec(n);
};
"#,
    );
}

#[test]
fn m4_std_math_rat_and_geom_certified() {
    assert_ok(
        "m4_math_rat_geom",
        r#"
use std: pkg = {"std"};

thm use_rat_laws(a, b: std::math::Rat):
    std::math::rat_small(a) and std::math::rat_small(b) ->
    std::math::rat_eq(a, a) == true
    and ((std::math::rat_eq(a, b) <-> std::math::rat_eq(b, a))
         and (std::math::rat_le(a, a) == true
              and (out::holds(std::math::rat_add(a, b), fun(r: std::math::Rat) => 0 < r.den and std::math::rat_equiv(r, a.num * b.den + b.num * a.den, a.den * b.den))
                   and (out::holds(std::math::rat_sub(a, b), fun(r: std::math::Rat) => 0 < r.den and std::math::rat_equiv(r, a.num * b.den - b.num * a.den, a.den * b.den))
                        and (out::holds(std::math::rat_mul(a, b), fun(r: std::math::Rat) => 0 < r.den and std::math::rat_equiv(r, a.num * b.num, a.den * b.den))
                             and ((std::math::rat_add(a, b).num == std::math::rat_add(b, a).num
                                   and std::math::rat_add(a, b).den == std::math::rat_add(b, a).den)
                                  and ((std::math::rat_mul(a, b).num == std::math::rat_mul(b, a).num
                                        and std::math::rat_mul(a, b).den == std::math::rat_mul(b, a).den)
                                       and (std::math::rat_neg(std::math::rat_neg(a)).num == a.num
                                            and std::math::rat_neg(std::math::rat_neg(a)).den == a.den)))))))) = prf {
    fix h;
    ctr;
    app std::math::rat_eq_refl;
    cas h { is intro(ha, hb) -> { qed ha; }; };
    ctr;
    qed std::math::rat_eq_symm(a, b, h);
    ctr;
    app std::math::rat_le_refl;
    cas h { is intro(ha, hb) -> { qed ha; }; };
    ctr;
    qed std::math::rat_add_spec(a, b, h);
    ctr;
    qed std::math::rat_sub_spec(a, b, h);
    ctr;
    qed std::math::rat_mul_spec(a, b, h);
    ctr;
    qed std::math::rat_add_comm(a, b, h);
    ctr;
    qed std::math::rat_mul_comm(a, b, h);
    cas h {
        is intro(ha, hb) -> {
            rvt ha;
            unf std::math::rat_small;
            fix ha;
            app std::math::rat_neg_involutive;
            lia;
        };
    };
};

thm use_geom_range(r: std::math::Range, x: int):
    r.lo <= r.hi ->
    std::math::range_contains(r, std::math::range_clamp(r, x)) == true = prf {
    qed std::math::range_clamp_contained(r, x);
};

thm use_rat_div_and_rect_intersect(a, b: std::math::Rat, r1, r2: std::math::Rect):
    (0 < a.den -> 0 < b.den ->
     (-1000000000 <= a.num and a.num <= 1000000000 and a.den <= 1000000000 and -1000000000 <= b.num and b.num <= 1000000000 and b.den <= 1000000000 and b.num != 0) ->
     out::holds(std::math::rat_div(a, b), fun(res: std::math::Rat) => 0 < res.den))
    and (r1.w >= 0 and r1.h >= 0 -> r2.w >= 0 and r2.h >= 0 ->
     (-4611686018427387903 <= r1.x and r1.x <= 4611686018427387903 and r1.w <= 4611686018427387903 and -4611686018427387903 <= r1.y and r1.y <= 4611686018427387903 and r1.h <= 4611686018427387903 and -4611686018427387903 <= r2.x and r2.x <= 4611686018427387903 and r2.w <= 4611686018427387903 and -4611686018427387903 <= r2.y and r2.y <= 4611686018427387903 and r2.h <= 4611686018427387903) ->
     out::holds(std::math::rect_intersect(r1, r2), fun(res: opt[std::math::Rect]) => tru)) = prf {
    ctr;
    qed std::math::rat_div::spec(a, b);
    qed std::math::rect_intersect::spec(r1, r2);
};

fun[] exercise_geom(a, b: int): int = {
    var r: std::math::Range = std::math::range_new(0, 10);
    var box1: std::math::Rect = std::math::rect_new(0, 0, 10, 20);
    var inset: std::math::Rect = std::math::rect_inset(box1, 1, 2);
    return std::math::range_len(r) + std::math::rect_area(inset);
};
"#,
    );
}

#[test]
fn m4_proof_free_app_with_all_std_modules_has_zero_overhead() {
    let (input, _, out) = check_std_user(
        "m4_proof_free_all_std",
        r#"
use std: pkg = {"std"};

fun[] main(): int = {
    var xs: vec[int] = std::vecs::fill(3, 1);
    var h: str = std::codec::hex_encode("hi");
    return std::math::min_int(4, 2) + .len(xs) + .len(h);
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
fn m4_calls_of_std_contracts_collect_only_those() {
    let (input, _, out) = check_std_user(
        "m4_contract_calls",
        r#"
use std: pkg = {"std"};

fun[] main(): int = {
    var r: std::math::Rat = std::math::rat_neg(std::math::rat_new(3, 4));
    var rng: std::math::Range = std::math::range_new(0, 10);
    var bx: std::math::Rect = std::math::rect_new(0, 0, 10, 20);
    return std::math::isqrt(81) + r.num + std::math::range_len(rng) + std::math::rect_area(bx);
};
"#,
    );
    assert!(out.is_ok(), "{:?}", out.diagnostics);
    let contracts = input.contracts.iter();
    let routines: Vec<&str> = contracts.map(|one| one.routine.as_str()).collect();
    assert!(routines.contains(&"std::math::rat_neg"), "{routines:?}");
    assert!(!routines.contains(&"std::math::align_up"), "{routines:?}");
}

#[test]
fn m4_std_math_compiles_and_runs_with_proof_opt() {
    let src = r#"
use std: pkg = {"std"};

fun[] main(): int = {
    var ok: int = 0;
    if (std::math::is_pow2(16) and not std::math::is_pow2(18)) { ok = ok + 1; } else {};
    if (std::math::align_down(29, 8) == 24 and std::math::align_up(29, 8) == 32) { ok = ok + 1; } else {};
    if (std::math::div_ceil(10, 3) == 4 and std::math::div_ceil(9, 3) == 3) { ok = ok + 1; } else {};
    if (std::math::ilog2(1) == 0 and std::math::ilog2(16) == 4) { ok = ok + 1; } else {};
    if (std::math::next_pow2(5) == 8 and std::math::next_pow2(8) == 8) { ok = ok + 1; } else {};
    if (std::math::isqrt(0) == 0 and std::math::isqrt(15) == 3 and std::math::isqrt(16) == 4 and std::math::isqrt(1000000) == 1000) { ok = ok + 1; } else {};
    var q1: std::math::Rat = std::math::rat_new(1, 2);
    var q2: std::math::Rat = std::math::rat_new(1, 3);
    var qsum: std::math::Rat = std::math::rat_add(q1, q2);
    var qone: std::math::Rat = std::math::rat_add(q1, q1);
    var qmul: std::math::Rat = std::math::rat_mul(std::math::rat_new(2, 3), std::math::rat_new(3, 4));
    var[mut] qacc: std::math::Rat = std::math::rat_from_int(0);
    var[mut] qi: int = 0;
    loop (qi < 64) {
        qacc = std::math::rat_add(qacc, q1);
        qi = qi + 1;
    };
    if (std::math::rat_eq(qsum, std::math::rat_new(5, 6))
        and qone.num == 1 and qone.den == 1
        and qmul.num == 1 and qmul.den == 2
        and qacc.num == 32 and qacc.den == 1) { ok = ok + 1; } else {};
    var r1: std::math::Range = std::math::range_new(2, 10);
    var r2: std::math::Range = std::math::range_new(6, 14);
    if (std::math::range_clamp(r1, 99) == 10 and std::math::range_len(r1) == 8) { ok = ok + 1; } else {};
    when (std::math::range_intersect(r1, r2)) {
        on(inter) { if (inter.lo == 6 and inter.hi == 10) { ok = ok + 1; } else {}; }
        * {}
    }
    var bx1: std::math::Rect = std::math::rect_new(0, 0, 10, 20);
    var bx2: std::math::Rect = std::math::rect_inset(bx1, 2, 3);
    if (std::math::rect_area(bx2) == 84 and std::math::rect_contains(bx1, 9, 19)) { ok = ok + 1; } else {};
    return ok;
};
"#;
    let temp = fol_testkit::TempFixture::new("m4_math_runtime");
    std::fs::create_dir_all(temp.path()).expect("scratch");
    let file = temp.join("main.fol");
    std::fs::write(&file, src).expect("write");
    let (input, lowered) = rsupport::front_path(&file).expect("front");
    let mut lowered = lowered.expect("lower");
    let outcome = check(&input, Some(&lowered), &ProofOptions::default());
    assert!(outcome.is_ok(), "{:?}", outcome.diagnostics);
    lowered.mark_proven_safe_routines(&outcome.verified_total_routines);
    let session = fol_backend::BackendSession::new(lowered);
    let build_dir = temp.join("build");
    let built = fol_backend::emit_backend_artifact(
        &session,
        &fol_backend::BackendConfig::default(),
        &build_dir,
    )
    .expect("build program");
    let bin = match built {
        fol_backend::BackendArtifact::CompiledBinary { binary_path, .. } => binary_path,
        other => panic!("expected CompiledBinary, got {other:?}"),
    };
    let status = std::process::Command::new(&bin)
        .status()
        .expect("run compiled binary");
    assert_eq!(
        status.code(),
        Some(10),
        "expected all 10 runtime checks to pass"
    );
}
