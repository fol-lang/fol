//! Unification: definitional equality with metavariables.
//!
//! Metavariable-free problems at default transparency go to the kernel. The
//! rest is solved structurally with Miller-pattern assignment, first-order
//! approximation, `Nat` literal/successor matching, lazy δ by definitional
//! height, η for functions, and proof irrelevance. Every step costs fuel.

use fol_kernel::hash::FxSet;
use fol_kernel::{BinderInfo, ExprId, ExprKind, FVarId, LevelId, LevelKind};

use crate::engine::{Engine, Fail, Transparency, FR};

impl Engine {
    /// Unifies `t` and `s`; on failure every assignment made is undone.
    pub fn unify(&mut self, t: ExprId, s: ExprId) -> FR<bool> {
        self.unify_tr(t, s, Transparency::Default)
    }

    pub fn unify_tr(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        let snap = self.meta.snapshot();
        match self.defeq(t, s, tr) {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.meta.rollback(snap);
                Ok(false)
            }
            Err(e) => {
                self.meta.rollback(snap);
                Err(e)
            }
        }
    }

    fn defeq(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        self.tick()?;
        let t = self.instantiate(t);
        let s = self.instantiate(s);
        if t == s {
            return Ok(true);
        }
        let tm = self.has_mvar(t);
        let sm = self.has_mvar(s);
        if !tm && !sm && tr == Transparency::Default {
            return self.kernel_defeq(t, s);
        }
        if tm {
            if let Some(r) = self.try_assign(t, s, tr)? {
                return Ok(r);
            }
        }
        if sm {
            if let Some(r) = self.try_assign(s, t, tr)? {
                return Ok(r);
            }
        }
        self.defeq_structural(t, s, tr)
    }

    fn kernel_defeq(&mut self, t: ExprId, s: ExprId) -> FR<bool> {
        match self.with_tc(|tc| tc.is_def_eq(t, s)) {
            Ok(b) => Ok(b),
            Err(Fail::Kernel(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Defeq attempt that undoes its assignments when it fails.
    fn defeq_try(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        let snap = self.meta.snapshot();
        let r = self.defeq(t, s, tr)?;
        if !r {
            self.meta.rollback(snap);
        }
        Ok(r)
    }

    fn unassigned_head(&self, e: ExprId) -> Option<usize> {
        self.meta
            .head_mvar(&self.k.store, e)
            .filter(|&m| !self.meta.is_assigned(m))
    }

    /// `?m a1 .. an =?= s`: `Some(verdict)` when this side decides, `None` otherwise.
    fn try_assign(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<Option<bool>> {
        let m = match self.unassigned_head(t) {
            Some(m) => m,
            None => return Ok(None),
        };
        let (_, args) = self.k.store.app_args(t);
        if let Some(m2) = self.unassigned_head(s) {
            if m2 == m {
                let (_, args2) = self.k.store.app_args(s);
                if args.len() == args2.len() {
                    for (a, b) in args.iter().zip(args2.iter()) {
                        if !self.defeq(*a, *b, tr)? {
                            return Ok(Some(false));
                        }
                    }
                    return Ok(Some(true));
                }
                return Ok(Some(false));
            }
        }
        if self.is_pattern(&args) {
            if self.assign_pattern(m, t, &args, s)? {
                return Ok(Some(true));
            }
            let s2 = self.whnf_core(s)?;
            if s2 != s && self.assign_pattern(m, t, &args, s2)? {
                return Ok(Some(true));
            }
            if self.unassigned_head(s).is_some() {
                return Ok(None);
            }
            return Ok(Some(false));
        }
        if self.first_order(t, s, tr)? {
            return Ok(Some(true));
        }
        Ok(None)
    }

    fn is_pattern(&self, args: &[ExprId]) -> bool {
        let mut seen = FxSet::default();
        args.iter().all(|&a| match self.k.store.kind(a) {
            ExprKind::FVar(id) => {
                self.meta.mvar_of_fvar(id).is_none()
                    && self.k.store.local(id).is_some_and(|d| d.value.is_none())
                    && seen.insert(id)
            }
            _ => false,
        })
    }

    fn assign_pattern(&mut self, m: usize, t: ExprId, args: &[ExprId], s: ExprId) -> FR<bool> {
        let s = self.instantiate(s);
        let mfvar = self.meta.decls[m].id;
        let allowed: FxSet<FVarId> = args
            .iter()
            .filter_map(|&a| match self.k.store.kind(a) {
                ExprKind::FVar(id) => Some(id),
                _ => None,
            })
            .collect();
        let mut occurs = false;
        let mut escapes = false;
        let meta = &self.meta;
        self.k.store.find_expr(s, &mut |st, x| {
            if let ExprKind::FVar(id) = st.kind(x) {
                if id == mfvar {
                    occurs = true;
                } else if meta.mvar_of_fvar(id).is_none() && !allowed.contains(&id) {
                    escapes = true;
                }
            }
            occurs
        });
        if occurs || escapes {
            return Ok(false);
        }
        let ty = self.meta.decls[m].ty;
        if self.has_unassigned(ty) || self.has_mvar(ty) {
            let tt = self.infer(t)?;
            let st = self.infer(s)?;
            if !self.defeq_try(tt, st, Transparency::Default)? {
                return Ok(false);
            }
        }
        let value = self.k.store.mk_lambda_fvars(args, s);
        self.meta.assign(m, value);
        Ok(true)
    }

    /// `?m a1 .. an =?= g b1 .. bk`: `?m a1 .. an-1 =?= g b1 .. bk-1` and `an =?= bk`.
    fn first_order(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        let (tf, ta) = match self.k.store.kind(t) {
            ExprKind::App(f, a) => (f, a),
            _ => return Ok(false),
        };
        let (sf, sa) = match self.k.store.kind(s) {
            ExprKind::App(f, a) => (f, a),
            _ => return Ok(false),
        };
        let snap = self.meta.snapshot();
        if self.defeq(ta, sa, tr)? && self.defeq(tf, sf, tr)? {
            return Ok(true);
        }
        self.meta.rollback(snap);
        Ok(false)
    }

    fn defeq_structural(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        let (kt, ks) = (self.k.store.kind(t), self.k.store.kind(s));
        match (kt, ks) {
            (ExprKind::Sort(a), ExprKind::Sort(b)) => return self.unify_level(a, b),
            (ExprKind::Pi(..), ExprKind::Pi(..)) | (ExprKind::Lam(..), ExprKind::Lam(..)) => {
                return self.defeq_binding(t, s, tr)
            }
            (ExprKind::NatLit(a), ExprKind::NatLit(b)) => return Ok(a == b),
            (ExprKind::StrLit(a), ExprKind::StrLit(b)) => return Ok(a == b),
            _ => {}
        }
        let t2 = self.whnf_core(t)?;
        let s2 = self.whnf_core(s)?;
        if t2 != t || s2 != s {
            return self.defeq(t2, s2, tr);
        }
        if let Some(r) = self.defeq_nat_lit(t, s, tr)? {
            return Ok(r);
        }
        if self.same_head_args(t, s, tr)? {
            return Ok(true);
        }
        let ht = self.unfoldable(t, tr);
        let hs = self.unfoldable(s, tr);
        match (ht, hs) {
            (Some(a), Some(b)) => {
                let (t3, s3) = if a > b {
                    (self.unfold_head(t, tr).unwrap_or(t), s)
                } else if b > a {
                    (t, self.unfold_head(s, tr).unwrap_or(s))
                } else {
                    (
                        self.unfold_head(t, tr).unwrap_or(t),
                        self.unfold_head(s, tr).unwrap_or(s),
                    )
                };
                return self.defeq(t3, s3, tr);
            }
            (Some(_), None) => {
                let t3 = self.unfold_head(t, tr).unwrap_or(t);
                return self.defeq(t3, s, tr);
            }
            (None, Some(_)) => {
                let s3 = self.unfold_head(s, tr).unwrap_or(s);
                return self.defeq(t, s3, tr);
            }
            (None, None) => {}
        }
        for (a, b) in [(t, s), (s, t)] {
            if let Some(r) = self.try_instances(a, b, tr)? {
                return Ok(r);
            }
        }
        match (kt, ks) {
            (ExprKind::Const(a, la), ExprKind::Const(b, lb)) if a == b => {
                let la = self.k.store.levels(la).to_vec();
                let lb = self.k.store.levels(lb).to_vec();
                if la.len() == lb.len() {
                    for (x, y) in la.into_iter().zip(lb) {
                        if !self.unify_level(x, y)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
            }
            (ExprKind::Proj(s1, i1, x1), ExprKind::Proj(s2, i2, x2)) if s1 == s2 && i1 == i2 => {
                if self.defeq_try(x1, x2, tr)? {
                    return Ok(true);
                }
            }
            (ExprKind::Lam(..), _) => return self.eta(t, s, tr),
            (_, ExprKind::Lam(..)) => return self.eta(s, t, tr),
            _ => {}
        }
        if tr == Transparency::Default {
            if let Some(r) = self.proof_irrel(t, s)? {
                return Ok(r);
            }
        }
        Ok(false)
    }

    /// `t` is stuck on a projection of an unsolved instance argument: try each
    /// global instance in turn until `t =?= s` holds.
    fn try_instances(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<Option<bool>> {
        let f = self.k.store.app_fn(t);
        let x = match self.k.store.kind(f) {
            ExprKind::Proj(_, _, x) => x,
            _ => return Ok(None),
        };
        let m = match self.unassigned_head(x) {
            Some(m) if self.meta.decls[m].kind == crate::meta::MVarKind::Instance => m,
            _ => return Ok(None),
        };
        let (_, x_args) = self.k.store.app_args(x);
        let ctx_len = self.meta.decls[m].ctx_len.min(x_args.len());
        let ctx: Vec<ExprId> = x_args[..ctx_len]
            .iter()
            .copied()
            .filter(|&a| matches!(self.k.store.kind(a), ExprKind::FVar(_)))
            .collect();
        let xty = self.infer(x)?;
        for inst in self.instance_candidates(xty) {
            let snap = self.meta.snapshot();
            let (c, cty, sub_insts) = self.instantiate_instance_candidate(inst, &ctx)?;
            if self.defeq(xty, cty, Transparency::Default)?
                && self.defeq(x, c, Transparency::Default)?
                && self.solve_sub_instances(&sub_insts, &ctx, 8, false)?
                && self.defeq(t, s, tr)?
                && self.solve_sub_instances(&sub_insts, &ctx, 8, true)?
            {
                return Ok(Some(true));
            }
            self.meta.rollback(snap);
        }
        Ok(None)
    }

    fn instantiate_instance_candidate(
        &mut self,
        inst: fol_kernel::NameId,
        ctx: &[ExprId],
    ) -> FR<(ExprId, ExprId, Vec<ExprId>)> {
        let (mut c, mut cty) = self.const_with_fresh_levels(inst)?;
        let mut sub_insts = Vec::new();
        loop {
            let wcty = self.whnf_pi(cty)?;
            let ExprKind::Pi(_, bi, d, b) = self.k.store.kind(wcty) else {
                break;
            };
            let kind = match bi {
                BinderInfo::Implicit | BinderInfo::StrictImplicit => crate::meta::MVarKind::Natural,
                BinderInfo::InstImplicit | BinderInfo::Default => crate::meta::MVarKind::Instance,
            };
            let (arg, _) = self.fresh_mvar(ctx, d, kind);
            if kind == crate::meta::MVarKind::Instance {
                sub_insts.push(arg);
            }
            c = self.app(c, &[arg]);
            cty = self.k.store.instantiate1(b, arg);
        }
        Ok((c, cty, sub_insts))
    }

    fn solve_sub_instances(
        &mut self,
        sub_insts: &[ExprId],
        ctx: &[ExprId],
        depth: usize,
        strict: bool,
    ) -> FR<bool> {
        for &sub in sub_insts {
            let sub = self.instantiate(sub);
            let Some(m) = self.unassigned_head(sub) else {
                continue;
            };
            if self.meta.decls[m].kind != crate::meta::MVarKind::Instance {
                continue;
            }
            let sub_ty = self.infer(sub)?;
            let sub_ty = self.instantiate(sub_ty);
            if !strict && self.has_mvar(sub_ty) {
                continue;
            }
            if !self.synth_instance_for_mvar(sub, sub_ty, ctx, depth)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn synth_instance_for_mvar(
        &mut self,
        target: ExprId,
        target_ty: ExprId,
        ctx: &[ExprId],
        depth: usize,
    ) -> FR<bool> {
        if depth == 0 {
            return Ok(false);
        }
        self.tick()?;
        for &local in ctx.iter().rev() {
            let Some(lty) = self.local_type(local) else {
                continue;
            };
            let snap = self.meta.snapshot();
            if self.defeq(target_ty, lty, Transparency::Default)?
                && self.defeq(target, local, Transparency::Default)?
            {
                return Ok(true);
            }
            self.meta.rollback(snap);
        }
        for inst in self.instance_candidates(target_ty) {
            let snap = self.meta.snapshot();
            let (c, cty, sub_insts) = self.instantiate_instance_candidate(inst, ctx)?;
            if self.defeq(target_ty, cty, Transparency::Default)?
                && self.defeq(target, c, Transparency::Default)?
                && self.solve_sub_instances(&sub_insts, ctx, depth - 1, true)?
            {
                return Ok(true);
            }
            self.meta.rollback(snap);
        }
        Ok(false)
    }

    fn unfoldable(&self, e: ExprId, tr: Transparency) -> Option<u32> {
        let h = self.head_height(e)?;
        match tr {
            Transparency::Default => Some(h),
            Transparency::Reducible => (h == u32::MAX).then_some(h),
        }
    }

    /// Same constant or local head with as many arguments: unify pointwise.
    fn same_head_args(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        if !matches!(self.k.store.kind(t), ExprKind::App(..))
            || !matches!(self.k.store.kind(s), ExprKind::App(..))
        {
            return Ok(false);
        }
        let (tf, ta) = self.k.store.app_args(t);
        let (sf, sa) = self.k.store.app_args(s);
        if ta.len() != sa.len() {
            return Ok(false);
        }
        let heads_match = match (self.k.store.kind(tf), self.k.store.kind(sf)) {
            (ExprKind::Const(a, _), ExprKind::Const(b, _)) => a == b,
            (ExprKind::FVar(a), ExprKind::FVar(b)) => a == b,
            _ => false,
        };
        if !heads_match {
            return Ok(false);
        }
        let snap = self.meta.snapshot();
        if self.defeq(tf, sf, tr)? {
            let mut ok = true;
            for (a, b) in ta.iter().zip(sa.iter()) {
                if !self.defeq(*a, *b, tr)? {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Ok(true);
            }
        }
        self.meta.rollback(snap);
        Ok(false)
    }

    fn defeq_nat_lit(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<Option<bool>> {
        let lit = |e: &Engine, x: ExprId| match e.k.store.kind(x) {
            ExprKind::NatLit(n) => Some(e.k.store.nat(n).clone()),
            _ => None,
        };
        let succ_arg = |e: &Engine, x: ExprId| match e.k.store.kind(x) {
            ExprKind::App(f, a) if e.k.store.is_const_named(f, e.n.nat_succ) => Some(a),
            _ => None,
        };
        let is_zero = |e: &Engine, x: ExprId| e.k.store.is_const_named(x, e.n.nat_zero);
        for (a, b) in [(t, s), (s, t)] {
            if let Some(n) = lit(self, a) {
                if let Some(x) = succ_arg(self, b) {
                    if n.is_zero() {
                        return Ok(Some(false));
                    }
                    let p = self.k.store.mk_nat_lit(n.pred());
                    return Ok(Some(self.defeq(p, x, tr)?));
                }
                if is_zero(self, b) {
                    return Ok(Some(n.is_zero()));
                }
            }
        }
        if let (Some(x), Some(y)) = (succ_arg(self, t), succ_arg(self, s)) {
            return Ok(Some(self.defeq(x, y, tr)?));
        }
        if is_zero(self, t) && succ_arg(self, s).is_some()
            || is_zero(self, s) && succ_arg(self, t).is_some()
        {
            return Ok(Some(false));
        }
        Ok(None)
    }

    fn defeq_binding(&mut self, t: ExprId, s: ExprId, tr: Transparency) -> FR<bool> {
        let (tn, td, tb, sd, sb) = match (self.k.store.kind(t), self.k.store.kind(s)) {
            (ExprKind::Pi(n, _, d, b), ExprKind::Pi(_, _, d2, b2))
            | (ExprKind::Lam(n, _, d, b), ExprKind::Lam(_, _, d2, b2)) => (n, d, b, d2, b2),
            _ => return Ok(false),
        };
        if !self.defeq(td, sd, tr)? {
            return Ok(false);
        }
        let td = self.instantiate(td);
        let x = self.k.store.mk_local(tn, td, BinderInfo::Default);
        let tb2 = self.k.store.instantiate1(tb, x);
        let sb2 = self.k.store.instantiate1(sb, x);
        self.defeq(tb2, sb2, tr)
    }

    fn eta(&mut self, lam: ExprId, other: ExprId, tr: Transparency) -> FR<bool> {
        let (n, d, b) = match self.k.store.kind(lam) {
            ExprKind::Lam(n, _, d, b) => (n, d, b),
            _ => return Ok(false),
        };
        let x = self.k.store.mk_local(n, d, BinderInfo::Default);
        let body = self.k.store.instantiate1(b, x);
        let app = self.k.store.mk_app(other, x);
        self.defeq(body, app, tr)
    }

    fn proof_irrel(&mut self, t: ExprId, s: ExprId) -> FR<Option<bool>> {
        let tt = match self.infer(t) {
            Ok(x) => x,
            Err(Fail::Kernel(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        if !matches!(self.is_prop(tt), Ok(true)) {
            return Ok(None);
        }
        let st = match self.infer(s) {
            Ok(x) => x,
            Err(Fail::Kernel(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(Some(self.defeq_try(tt, st, Transparency::Default)?))
    }

    /// Makes every unassigned metavariable application in `e` independent of
    /// the local `x` by restricting its context (pruning).
    pub fn prune_local(&mut self, e: ExprId, x: ExprId) -> FR<()> {
        let e = self.instantiate(e);
        let mut apps = Vec::new();
        self.k.store.find_expr(e, &mut |s, y| {
            if matches!(s.kind(y), ExprKind::App(..)) {
                apps.push(y);
            }
            false
        });
        for a in apps {
            let a = self.instantiate(a);
            let m = match self.unassigned_head(a) {
                Some(m) => m,
                None => continue,
            };
            let (_, args) = self.k.store.app_args(a);
            if !args.contains(&x) || !self.is_pattern(&args) {
                continue;
            }
            let keep: Vec<ExprId> = args.iter().copied().filter(|&y| y != x).collect();
            let ty = self.infer(a)?;
            if self.mentions_local(ty, x) {
                continue;
            }
            let (m2, _) = self.fresh_mvar(&keep, ty, crate::meta::MVarKind::Natural);
            let value = self.k.store.mk_lambda_fvars(&args, m2);
            self.meta.assign(m, value);
        }
        Ok(())
    }

    fn mentions_local(&mut self, e: ExprId, x: ExprId) -> bool {
        let e = self.instantiate(e);
        self.k.store.find_expr(e, &mut |_, y| y == x)
    }

    /// Unifies two universe levels.
    pub fn unify_level(&mut self, a: LevelId, b: LevelId) -> FR<bool> {
        self.tick()?;
        let a = self.instantiate_level(a);
        let b = self.instantiate_level(b);
        if a == b || self.k.store.level_is_equivalent(a, b) {
            return Ok(true);
        }
        if let Some(r) = self.assign_level(a, b) {
            return Ok(r);
        }
        if let Some(r) = self.assign_level(b, a) {
            return Ok(r);
        }
        let s = &self.k.store;
        match (s.level_kind(a), s.level_kind(b)) {
            (LevelKind::Succ(x), LevelKind::Succ(y)) => self.unify_level(x, y),
            (LevelKind::Max(a1, a2), LevelKind::Max(b1, b2)) => {
                let snap = self.meta.snapshot();
                if self.unify_level(a1, b1)? && self.unify_level(a2, b2)? {
                    return Ok(true);
                }
                self.meta.rollback(snap);
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn assign_level(&mut self, a: LevelId, b: LevelId) -> Option<bool> {
        let n = match self.k.store.level_kind(a) {
            LevelKind::Param(n) => n,
            _ => return None,
        };
        let i = self.meta.level_mvar(n)?;
        if self.meta.level_value(i).is_some() {
            return None;
        }
        if level_mentions(&self.k.store, b, n) {
            return Some(false);
        }
        self.meta.assign_level(i, b);
        Some(true)
    }
}

fn level_mentions(s: &fol_kernel::Store, l: LevelId, n: fol_kernel::NameId) -> bool {
    match s.level_kind(l) {
        LevelKind::Zero => false,
        LevelKind::Param(m) => m == n,
        LevelKind::Succ(a) => level_mentions(s, a, n),
        LevelKind::Max(a, b) | LevelKind::IMax(a, b) => {
            level_mentions(s, a, n) || level_mentions(s, b, n)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{kernel_limits, DEFAULT_FUEL};
    use crate::meta::MVarKind;
    use crate::session::Session;
    use fol_kernel::{Declaration, Hints, InductiveDecl, InductiveType};

    #[test]
    fn try_instances_instantiates_parameterized_pi_instances() {
        let mut session = Session::new().expect("session");
        let e = &mut session.engine;

        let zero = e.k.store.level_zero();
        let one = e.k.store.wk.one;
        let ty1 = e.k.store.mk_sort(one);
        let nat = e.nat_ty();
        let list_c = e.k.store.mk_const(e.n.list, &[zero]);

        let inst_name = e.k.store.name("TestInst");
        let ctor_name = e.k.store.name("TestInst.mk");
        let a_param = e.mk_local("a", ty1, BinderInfo::Default);
        let inst_ty = e.k.store.mk_pi_fvars(&[a_param], ty1);
        let inst_a = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[a_param])
        };
        let val_param = e.mk_local("v", nat, BinderInfo::Default);
        let ctor_ty = e.k.store.mk_pi_fvars(&[a_param, val_param], inst_a);
        e.add_decl(
            Declaration::Inductive(InductiveDecl {
                level_params: Vec::new(),
                num_params: 1,
                types: vec![InductiveType {
                    name: inst_name,
                    ty: inst_ty,
                    ctors: vec![(ctor_name, ctor_ty)],
                }],
            }),
            kernel_limits(DEFAULT_FUEL),
        )
        .expect("declare TestInst");

        // instNat : TestInst Nat := TestInst.mk Nat 42
        let inst_nat = e.k.store.name("TestInst.nat");
        let inst_nat_ty = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[nat])
        };
        let n42 = e.nat_lit(42);
        let inst_nat_val = {
            let mk = e.cnst(ctor_name, &[]);
            e.app(mk, &[nat, n42])
        };
        e.add_decl(
            Declaration::Definition {
                name: inst_nat,
                level_params: Vec::new(),
                ty: inst_nat_ty,
                value: inst_nat_val,
                hints: Hints::Regular(1),
            },
            kernel_limits(DEFAULT_FUEL),
        )
        .expect("declare TestInst.nat");
        e.globals.instances.push(inst_nat);

        // instList : {a : Type} -> TestInst a -> TestInst (List a)
        //          := fun {a} ia => TestInst.mk (List a) (Nat.add (TestInst.0 ia) 1)
        let inst_list = e.k.store.name("TestInst.list");
        let a_imp = e.mk_local("a", ty1, BinderInfo::Implicit);
        let inst_a_imp = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[a_imp])
        };
        let ia = e.mk_local("ia", inst_a_imp, BinderInfo::InstImplicit);
        let list_a = e.app(list_c, &[a_imp]);
        let inst_list_a = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[list_a])
        };
        let proj_ia = e.k.store.mk_proj(inst_name, 0, ia);
        let n1 = e.nat_lit(1);
        let add_c = e.cnst(e.n.nat_add, &[]);
        let sum = e.app(add_c, &[proj_ia, n1]);
        let mk_list = {
            let mk = e.cnst(ctor_name, &[]);
            e.app(mk, &[list_a, sum])
        };
        let inst_list_ty = e.k.store.mk_pi_fvars(&[a_imp, ia], inst_list_a);
        let inst_list_val = e.k.store.mk_lambda_fvars(&[a_imp, ia], mk_list);
        e.add_decl(
            Declaration::Definition {
                name: inst_list,
                level_params: Vec::new(),
                ty: inst_list_ty,
                value: inst_list_val,
                hints: Hints::Regular(2),
            },
            kernel_limits(DEFAULT_FUEL),
        )
        .expect("declare TestInst.list");
        e.globals.instances.push(inst_list);

        // Single level: TestInst (List Nat) -> projection reduces to 43.
        let list_nat = e.app(list_c, &[nat]);
        let target_ty = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[list_nat])
        };
        let (m, _) = e.fresh_mvar(&[], target_ty, MVarKind::Instance);
        let proj_m = e.k.store.mk_proj(inst_name, 0, m);
        let n43 = e.nat_lit(43);
        assert!(e.unify(proj_m, n43).expect("unify List Nat"));
        let solved = e.instantiate(m);
        assert!(!e.has_mvar(solved), "instance mvar should be fully solved");

        // Nested level: TestInst (List (List Nat)) -> projection reduces to 44.
        let list_list_nat = e.app(list_c, &[list_nat]);
        let target_ty2 = {
            let c = e.cnst(inst_name, &[]);
            e.app(c, &[list_list_nat])
        };
        let (m2, _) = e.fresh_mvar(&[], target_ty2, MVarKind::Instance);
        let proj_m2 = e.k.store.mk_proj(inst_name, 0, m2);
        let n44 = e.nat_lit(44);
        assert!(e.unify(proj_m2, n44).expect("unify List (List Nat)"));
        let solved2 = e.instantiate(m2);
        assert!(
            !e.has_mvar(solved2),
            "nested instance mvar should be fully solved"
        );
    }
}
