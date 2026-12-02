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
        match self.unassigned_head(x) {
            Some(m) if self.meta.decls[m].kind == crate::meta::MVarKind::Instance => {}
            _ => return Ok(None),
        }
        let xty = self.infer(x)?;
        for inst in self.globals.instances.clone() {
            let snap = self.meta.snapshot();
            let (c, cty) = self.const_with_fresh_levels(inst)?;
            if self.defeq(xty, cty, Transparency::Default)?
                && self.defeq(x, c, Transparency::Default)?
                && self.defeq(t, s, tr)?
            {
                return Ok(Some(true));
            }
            self.meta.rollback(snap);
        }
        Ok(None)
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
