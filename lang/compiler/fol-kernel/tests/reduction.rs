//! Inference, weak-head reduction, and definitional equality over the core corpus.

mod common;

use common::{core_kernel, term, with_big_stack};
use fol_kernel::{BinderInfo, ExprKind, Kernel, KernelError, Limits, Nat, TypeChecker};

fn whnf_text(k: &mut Kernel, text: &str) -> String {
    let e = term(&mut k.store, text);
    let mut tc = k.checker();
    let r = tc.whnf(e).expect("whnf");
    tc.store.render(r)
}

fn defeq(k: &mut Kernel, a: &str, b: &str) -> bool {
    let x = term(&mut k.store, a);
    let y = term(&mut k.store, b);
    k.checker().is_def_eq(x, y).expect("defeq")
}

fn infer_text(k: &mut Kernel, text: &str) -> String {
    let e = term(&mut k.store, text);
    let mut tc = k.checker();
    let t = tc.check(e).expect("check");
    tc.store.render(t)
}

#[test]
fn whnf_reduces_beta_zeta_delta_iota_and_projections() {
    with_big_stack(|| {
        let mut k = core_kernel();
        assert_eq!(whnf_text(&mut k, "((fun ((x Nat) (y Nat)) y) 1 2)"), "2");
        assert_eq!(whnf_text(&mut k, "(let x Nat 4 (Nat.succ x))"), "5");
        assert_eq!(whnf_text(&mut k, "(id.{1} Nat 9)"), "9");
        assert_eq!(whnf_text(&mut k, "(double 4)"), "8");
        assert_eq!(
            whnf_text(&mut k, "(proj Prod 1 (Prod.mk.{0,0} Nat Bool 3 Bool.true))"),
            "Bool.true"
        );
        assert_eq!(
            whnf_text(
                &mut k,
                "(Prod.snd.{0,0} Nat Nat (Prod.mk.{0,0} Nat Nat 3 4))"
            ),
            "4"
        );
        assert_eq!(
            whnf_text(&mut k, "(List.length.{0} Char (proj String 0 \"abc\"))"),
            "3"
        );
        assert_eq!(
            whnf_text(&mut k, "(Quot.lift.{1,1} Nat (fun ((a Nat) (b Nat)) True) Nat double (fun ((a Nat) (b Nat) (h True)) (Eq.refl.{1} Nat (double a))) (Quot.mk.{1} Nat (fun ((a Nat) (b Nat)) True) 5))"),
            "10"
        );
        // Weak head only: the arguments of the head constructor stay unreduced.
        let r = whnf_text(
            &mut k,
            "(List.cons.{0} Nat (Nat.add 1 1) (List.nil.{0} Nat))",
        );
        assert_eq!(r, "(List.cons.{0} Nat (Nat.add 1 1) (List.nil.{0} Nat))");
        // Sorts, binders, and literals are already in weak-head normal form.
        assert_eq!(whnf_text(&mut k, "Prop"), "Sort 0");
        assert_eq!(
            whnf_text(&mut k, "(fun ((x Nat)) (double 1))"),
            "(fun (x : Nat) (double 1))"
        );
    });
}

#[test]
fn whnf_converts_literals_for_recursors() {
    with_big_stack(|| {
        let mut k = core_kernel();
        assert_eq!(whnf_text(&mut k, "(Nat.pred 10)"), "9");
        assert_eq!(
            whnf_text(
                &mut k,
                "(Nat.rec.{1} (fun ((_ Nat)) Nat) 7 (fun ((n Nat) (ih Nat)) n) 0)"
            ),
            "7"
        );
        assert_eq!(
            whnf_text(&mut k, "(Nat.rec.{1} (fun ((_ Nat)) Bool) Bool.false (fun ((n Nat) (ih Bool)) Bool.true) 3)"),
            "Bool.true"
        );
    });
}

#[test]
fn defeq_rules() {
    with_big_stack(|| {
        let mut k = core_kernel();
        // Literals against constructor chains (offset rule).
        assert!(defeq(
            &mut k,
            "3",
            "(Nat.succ (Nat.succ (Nat.succ Nat.zero)))"
        ));
        assert!(defeq(&mut k, "0", "Nat.zero"));
        assert!(!defeq(&mut k, "3", "(Nat.succ Nat.zero)"));
        // Lazy delta and accelerated arithmetic.
        assert!(defeq(&mut k, "(Nat.add 2 3)", "(Nat.mul 1 5)"));
        assert!(!defeq(&mut k, "(Nat.add 2 3)", "6"));
        // Universe levels compare by equivalence.
        assert!(defeq(&mut k, "(Sort (max 1 0))", "Type"));
        assert!(defeq(
            &mut k,
            "(pi ((α (Sort (imax 1 0)))) α)",
            "(pi ((α Prop)) α)"
        ));
        assert!(!defeq(&mut k, "Prop", "Type"));
        // Function and structure η.
        assert!(defeq(&mut k, "(fun ((x Nat)) (double x))", "double"));
        assert!(defeq(
            &mut k,
            "(fun ((p Point)) (Point.mk (proj Point 0 p) (proj Point 1 p)))",
            "(fun ((p Point)) p)"
        ));
        // Proof irrelevance and unit-like types.
        assert!(defeq(
            &mut k,
            "(fun ((p Prop) (a p) (b p)) a)",
            "(fun ((p Prop) (a p) (b p)) b)"
        ));
        assert!(defeq(
            &mut k,
            "(fun ((a Unit) (b Unit)) a)",
            "(fun ((a Unit) (b Unit)) b)"
        ));
        assert!(!defeq(
            &mut k,
            "(fun ((a Nat) (b Nat)) a)",
            "(fun ((a Nat) (b Nat)) b)"
        ));
        // String literals against their constructor form.
        assert!(defeq(
            &mut k,
            "\"a\"",
            "(String.mk (List.cons.{0} Char (Char.ofNat 97) (List.nil.{0} Char)))"
        ));
        assert!(!defeq(&mut k, "\"a\"", "\"b\""));
        // Binder domains must agree.
        assert!(!defeq(&mut k, "(fun ((x Nat)) x)", "(fun ((x Bool)) x)"));
        // Distinct closed values are told apart.
        assert!(!defeq(&mut k, "(Nat.beq 1 2)", "Bool.true"));
    });
}

#[test]
fn alpha_equivalent_shared_arguments_fit_the_fuel_budget() {
    let mut k = core_kernel();
    let store = &mut k.store;
    let nat = store.wk.nat_ty;
    let fn_ty = store.mk_arrow(nat, nat);
    let result_ty = store.mk_arrow(fn_ty, fn_ty);
    let combine_ty = store.mk_arrow(fn_ty, result_ty);
    let name = store.name("combine");
    let combine = store.mk_local(name, combine_ty, BinderInfo::Default);
    let bound = store.mk_bvar(0);
    let x = store.name("x");
    let y = store.name("y");
    let a = store.name("a");
    let b = store.name("b");
    let body_a = store.mk_let(a, nat, bound, bound);
    let body_b = store.mk_let(b, nat, bound, bound);
    let mut left = store.mk_lambda(x, BinderInfo::Default, nat, body_a);
    let mut right = store.mk_lambda(y, BinderInfo::Implicit, nat, body_b);
    assert_ne!(left, right);
    for _ in 0..32 {
        left = store.mk_apps(combine, &[left, left]);
        right = store.mk_apps(combine, &[right, right]);
    }
    let mut tc = k.checker();
    assert!(tc.check(left).is_ok());
    assert!(tc.check(right).is_ok());
    k.limits.fuel = 80;
    assert_eq!(k.checker().is_def_eq(left, right), Ok(true));
}

#[test]
fn alpha_comparison_keeps_binding_positions_values_and_projection_indices() {
    let mut k = core_kernel();
    assert!(!defeq(
        &mut k,
        "(fun ((x Nat) (y Nat)) x)",
        "(fun ((a Nat) (b Nat)) b)",
    ));
    assert!(!defeq(
        &mut k,
        "(fun ((x Nat)) (let a Nat 1 a))",
        "(fun ((y Nat)) (let b Nat 2 b))",
    ));
    assert!(!defeq(
        &mut k,
        "(fun ((p Point)) (proj Point 0 p))",
        "(fun ((q Point)) (proj Point 1 q))",
    ));
}

#[test]
fn inference_and_checking() {
    with_big_stack(|| {
        let mut k = core_kernel();
        assert_eq!(infer_text(&mut k, "Prop"), "Sort 1");
        assert_eq!(infer_text(&mut k, "(Nat.add 1 2)"), "Nat");
        assert_eq!(infer_text(&mut k, "\"s\""), "String");
        assert_eq!(infer_text(&mut k, "(pi ((α Type)) (-> α Prop))"), "Sort 2");
        assert_eq!(infer_text(&mut k, "(pi ((p Prop)) p)"), "Sort 0");
        assert_eq!(
            infer_text(&mut k, "(fun ((x Nat)) x)"),
            "(Pi (x : Nat) Nat)"
        );
        assert_eq!(
            infer_text(&mut k, "(Prod.mk.{0,0} Nat Bool 1 Bool.true)"),
            "(Prod.{0, 0} Nat Bool)"
        );
        assert_eq!(
            infer_text(&mut k, "(proj Prod 0 (Prod.mk.{0,0} Nat Bool 1 Bool.true))"),
            "Nat"
        );
        let bad = term(&mut k.store, "(Nat.succ Bool.true)");
        assert!(matches!(
            k.checker().check(bad),
            Err(KernelError::AppTypeMismatch { .. })
        ));
        let bad = term(
            &mut k.store,
            "(proj And 0 (And.intro True True True.intro True.intro))",
        );
        assert!(
            k.checker().check(bad).is_ok(),
            "projecting a proof out of a Prop structure is allowed"
        );
        let rec = term(&mut k.store, "Nat.rec.{1}");
        let ty = k.checker().infer(rec).expect("recursor type");
        assert!(matches!(k.store.kind(ty), ExprKind::Pi(..)));
    });
}

fn literal(tc: &mut TypeChecker, e: fol_kernel::ExprId) -> Option<String> {
    let r = tc.whnf(e).ok()?;
    match tc.store.kind(r) {
        ExprKind::NatLit(n) => Some(tc.store.nat(n).to_string()),
        ExprKind::Const(..) => Some(tc.store.render(r)),
        _ => None,
    }
}

fn expected(op: &str, a: u64, b: u64) -> String {
    let bool_s = |v: bool| if v { "Bool.true" } else { "Bool.false" }.to_string();
    let gcd = |mut x: u64, mut y: u64| {
        while y != 0 {
            (x, y) = (y, x % y);
        }
        x
    };
    match op {
        "Nat.add" => (a + b).to_string(),
        "Nat.sub" => a.saturating_sub(b).to_string(),
        "Nat.mul" => (a * b).to_string(),
        "Nat.div" => a.checked_div(b).unwrap_or(0).to_string(),
        "Nat.mod" => if b == 0 { a } else { a % b }.to_string(),
        "Nat.gcd" => gcd(a, b).to_string(),
        "Nat.beq" => bool_s(a == b),
        "Nat.ble" => bool_s(a <= b),
        "Nat.pow" => a.pow(b as u32).to_string(),
        "Nat.land" => (a & b).to_string(),
        "Nat.lor" => (a | b).to_string(),
        "Nat.xor" => (a ^ b).to_string(),
        "Nat.shiftLeft" => (a << b).to_string(),
        "Nat.shiftRight" => (a >> b).to_string(),
        "Nat.log2" => if a == 0 {
            0
        } else {
            63 - a.leading_zeros() as u64
        }
        .to_string(),
        _ => unreachable!(),
    }
}

/// Every accelerated operation computes what its own definition unfolds to.
#[test]
fn nat_acceleration_agrees_with_unfolding() {
    with_big_stack(|| {
        let mut k = core_kernel();
        let ops = [
            "Nat.add",
            "Nat.sub",
            "Nat.mul",
            "Nat.div",
            "Nat.mod",
            "Nat.gcd",
            "Nat.beq",
            "Nat.ble",
            "Nat.pow",
            "Nat.land",
            "Nat.lor",
            "Nat.xor",
            "Nat.shiftLeft",
            "Nat.shiftRight",
            "Nat.log2",
        ];
        let mut checked = 0;
        for op in ops {
            for a in 0..7u64 {
                for b in 0..5u64 {
                    let text = if op == "Nat.log2" {
                        format!("({op} {a})")
                    } else {
                        format!("({op} {a} {b})")
                    };
                    let e = term(&mut k.store, &text);
                    let want = expected(op, a, b);
                    let fast = literal(&mut k.checker(), e);
                    assert_eq!(fast.as_deref(), Some(want.as_str()), "accelerated {text}");
                    let w = if want.starts_with("Bool") {
                        term(&mut k.store, &want)
                    } else {
                        k.store
                            .mk_nat_lit(Nat::parse_decimal(&want).expect("decimal"))
                    };
                    let deep = Limits {
                        max_depth: 20_000,
                        ..Limits::default()
                    };
                    let mut slow = TypeChecker::new(&mut k.store, &k.env, deep);
                    slow.set_nat_acceleration(false);
                    assert_eq!(slow.is_def_eq(e, w), Ok(true), "unfolded {text} = {want}");
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, ops.len() * 35);
    });
}

#[test]
fn big_literals_need_acceleration() {
    with_big_stack(|| {
        let mut k = core_kernel();
        let e = term(&mut k.store, "(Nat.add (Nat.pow 2 64) 1)");
        assert_eq!(
            literal(&mut k.checker(), e).as_deref(),
            Some("18446744073709551617")
        );
        let limits = Limits {
            fuel: 100_000,
            ..Limits::default()
        };
        let mut slow = TypeChecker::new(&mut k.store, &k.env, limits);
        slow.set_nat_acceleration(false);
        let v = slow
            .store
            .mk_nat_lit(Nat::parse_decimal("18446744073709551617").expect("decimal"));
        let r = slow.is_def_eq(e, v);
        assert!(
            matches!(
                r,
                Err(KernelError::FuelExhausted) | Err(KernelError::DepthExceeded)
            ),
            "{r:?}"
        );
    });
}

#[test]
fn literal_results_are_bounded() {
    with_big_stack(|| {
        let mut k = core_kernel();
        k.limits.max_nat_bits = 64;
        let e = term(&mut k.store, "(Nat.pow 2 200)");
        let mut tc = k.checker();
        tc.set_nat_acceleration(true);
        let r = tc.whnf(e);
        assert!(!matches!(
            r.map(|x| tc.store.kind(x)),
            Ok(ExprKind::NatLit(_))
        ));
    });
}
