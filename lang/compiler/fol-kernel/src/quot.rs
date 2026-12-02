//! The quotient package, declared as one unit once `Eq` is present.

use crate::builder::Builder;
use crate::env::{ConstantInfo, ConstantKind, Environment, QuotKind};
use crate::error::KernelError;
use crate::inductive::check_fresh;
use crate::store::{ExprId, NameId, Store};
use crate::tc::{Limits, Result, TypeChecker};

/// `Eq.{u} : {α : Sort u} → α → α → Prop` with `Eq.refl.{u} : {α : Sort u} → (a : α) → Eq a a`.
fn check_eq(store: &mut Store, env: &Environment, limits: Limits) -> Result<()> {
    let wk = store.wk.clone();
    let eq = env.find(wk.eq).ok_or(KernelError::QuotRequiresEq {
        reason: "Eq is not declared",
    })?;
    let ind = eq.as_inductive().ok_or(KernelError::QuotRequiresEq {
        reason: "Eq is not an inductive type",
    })?;
    if eq.level_params.len() != 1 {
        return Err(KernelError::QuotRequiresEq {
            reason: "Eq must have one universe parameter",
        });
    }
    if ind.ctors != [wk.eq_refl] || ind.num_params != 2 || ind.num_indices != 1 {
        return Err(KernelError::QuotRequiresEq {
            reason: "Eq must have parameters α, a, one index, and the constructor Eq.refl",
        });
    }
    let refl = env.find(wk.eq_refl).ok_or(KernelError::QuotRequiresEq {
        reason: "Eq.refl is missing",
    })?;
    let u = eq.level_params[0];
    let (eq_ty, refl_ty) = {
        let mut b = Builder::new(store);
        let lu = b.store.level_param(u);
        let sort_u = b.sort(lu);
        let alpha = b.implicit("α", sort_u);
        let prop = b.prop();
        let a2p = b.arrow(alpha, prop);
        let a2a2p = b.arrow(alpha, a2p);
        let eq_ty = b.pi(&[alpha], a2a2p);
        let a = b.local("a", alpha);
        let eq_c = b.store.mk_const(wk.eq, &[lu]);
        let body = b.app(eq_c, &[alpha, a, a]);
        let refl_ty = b.pi(&[alpha, a], body);
        (eq_ty, refl_ty)
    };
    let refl_inst = {
        let lu = store.level_param(u);
        store.instantiate_level_params(refl.ty, &refl.level_params, &[lu])
    };
    let mut tc = TypeChecker::new(store, env, limits);
    if !tc.is_def_eq(eq.ty, eq_ty)? || !tc.is_def_eq(refl_inst, refl_ty)? {
        return Err(KernelError::QuotRequiresEq {
            reason: "Eq or Eq.refl does not have the expected type",
        });
    }
    Ok(())
}

fn quot_types(store: &mut Store) -> Vec<(NameId, Vec<NameId>, ExprId, QuotKind)> {
    let wk = store.wk.clone();
    let u = store.name("u");
    let v = store.name("v");
    let mut b = Builder::new(store);
    let lu = b.store.level_param(u);
    let lv = b.store.level_param(v);
    let sort_u = b.sort(lu);
    let sort_v = b.sort(lv);
    let prop = b.prop();
    let quot_c = b.store.mk_const(wk.quot, &[lu]);
    let mk_c = b.store.mk_const(wk.quot_mk, &[lu]);
    let eq_v = b.store.mk_const(wk.eq, &[lv]);

    let alpha = b.implicit("α", sort_u);
    let a2p = b.arrow(alpha, prop);
    let rel_ty = b.arrow(alpha, a2p);
    let rel = b.local("r", rel_ty);
    let quot_ty = {
        let body = b.arrow(rel_ty, sort_u);
        b.pi(&[alpha], body)
    };

    let q_ar = b.app(quot_c, &[alpha, rel]);
    let mk_ty = {
        let body = b.arrow(alpha, q_ar);
        b.pi(&[alpha, rel], body)
    };

    let rel_i = b.implicit("r", rel_ty);
    let q_ar_i = b.app(quot_c, &[alpha, rel_i]);
    let beta = b.implicit("β", sort_v);
    let f_ty = b.arrow(alpha, beta);
    let f = b.local("f", f_ty);
    let a = b.local("a", alpha);
    let bb = b.local("b", alpha);
    let fa = b.app(f, &[a]);
    let fb = b.app(f, &[bb]);
    let rab = b.app(rel_i, &[a, bb]);
    let eq_fab = b.app(eq_v, &[beta, fa, fb]);
    let respects_body = b.arrow(rab, eq_fab);
    let respects = b.pi(&[a, bb], respects_body);
    let lift_ty = {
        let tail = b.arrow(q_ar_i, beta);
        let mid = b.arrow(respects, tail);
        b.pi(&[alpha, rel_i, beta, f], mid)
    };

    let motive_ty = b.arrow(q_ar_i, prop);
    let motive = b.implicit("β", motive_ty);
    let mk_a = b.app(mk_c, &[alpha, rel_i, a]);
    let motive_mk = b.app(motive, &[mk_a]);
    let mk_premise = b.pi(&[a], motive_mk);
    let q = b.local("q", q_ar_i);
    let motive_q = b.app(motive, &[q]);
    let conclusion = b.pi(&[q], motive_q);
    let ind_ty = {
        let body = b.arrow(mk_premise, conclusion);
        b.pi(&[alpha, rel_i, motive], body)
    };

    vec![
        (wk.quot, vec![u], quot_ty, QuotKind::Type),
        (wk.quot_mk, vec![u], mk_ty, QuotKind::Mk),
        (wk.quot_lift, vec![u, v], lift_ty, QuotKind::Lift),
        (wk.quot_ind, vec![u], ind_ty, QuotKind::Ind),
    ]
}

pub(crate) fn add_quot(store: &mut Store, env: &mut Environment, limits: Limits) -> Result<()> {
    let wk = store.wk.clone();
    for name in [wk.quot, wk.quot_mk, wk.quot_lift, wk.quot_ind] {
        check_fresh(store, env, name)?;
    }
    check_eq(store, env, limits)?;
    let consts = quot_types(store);
    let checkpoint = env.checkpoint();
    for (name, level_params, ty, kind) in consts {
        let checked = {
            let mut tc = TypeChecker::new(store, env, limits).with_level_params(&level_params);
            tc.check(ty).and_then(|s| tc.ensure_sort(s))
        };
        if let Err(e) = checked {
            env.rollback(checkpoint);
            return Err(e);
        }
        env.insert(ConstantInfo {
            name,
            level_params,
            ty,
            kind: ConstantKind::Quot(kind),
        });
    }
    env.set_quot_initialized();
    Ok(())
}
