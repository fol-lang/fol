//! Metavariables: expression holes and universe-level holes, with an undo trail.
//!
//! An expression metavariable is a store-local free variable whose type is a
//! closed Pi over the local context it was created in; it occurs applied to
//! that context (`?m x1 .. xn`), so an assignment is a closed lambda and
//! abstracting a local around an occurrence needs no delayed assignment.
//! A level metavariable is a level parameter with a reserved `?u.N` name.

use fol_kernel::hash::{FxMap, FxSet};
use fol_kernel::{BinderInfo, ExprId, ExprKind, FVarId, LevelId, LevelKind, NameId, Store};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MVarKind {
    /// Solved by unification.
    Natural,
    /// A proof goal, solved by tactics.
    Goal,
    /// An instance argument, solved by instance resolution.
    Instance,
}

#[derive(Clone, Debug)]
pub struct MVarDecl {
    pub fvar: ExprId,
    pub id: FVarId,
    /// `Pi ctx, T`, closed.
    pub ty: ExprId,
    pub ctx_len: usize,
    pub kind: MVarKind,
}

#[derive(Clone, Default)]
pub struct MetaCtx {
    pub decls: Vec<MVarDecl>,
    by_fvar: FxMap<FVarId, usize>,
    assign: Vec<Option<ExprId>>,
    trail: Vec<usize>,
    lnames: Vec<NameId>,
    lby_name: FxMap<NameId, usize>,
    lassign: Vec<Option<LevelId>>,
    ltrail: Vec<usize>,
}

#[derive(Copy, Clone, Debug)]
pub struct Snapshot {
    trail: usize,
    ltrail: usize,
}

pub(crate) struct AllocationSnapshot {
    assignments: Snapshot,
    declarations: usize,
    levels: usize,
}

impl MetaCtx {
    pub fn new() -> MetaCtx {
        MetaCtx::default()
    }

    /// A fresh metavariable of type `ty` in local context `ctx`; returns `?m ctx`.
    pub fn fresh(
        &mut self,
        store: &mut Store,
        ctx: &[ExprId],
        ty: ExprId,
        kind: MVarKind,
    ) -> (ExprId, usize) {
        let pi = store.mk_pi_fvars(ctx, ty);
        let idx = self.decls.len();
        let name = store.name(&format!("?m.{idx}"));
        let fvar = store.mk_local(name, pi, BinderInfo::Default);
        let id = match store.kind(fvar) {
            ExprKind::FVar(id) => id,
            _ => FVarId::default(),
        };
        self.decls.push(MVarDecl {
            fvar,
            id,
            ty: pi,
            ctx_len: ctx.len(),
            kind,
        });
        self.by_fvar.insert(id, idx);
        self.assign.push(None);
        (store.mk_apps(fvar, ctx), idx)
    }

    pub fn fresh_level(&mut self, store: &mut Store) -> LevelId {
        let idx = self.lnames.len();
        let name = store.name(&format!("?u.{idx}"));
        self.lnames.push(name);
        self.lby_name.insert(name, idx);
        self.lassign.push(None);
        store.level_param(name)
    }

    pub fn mvar_of_fvar(&self, id: FVarId) -> Option<usize> {
        self.by_fvar.get(&id).copied()
    }

    /// The metavariable at the head of `e`, assigned or not.
    pub fn head_mvar(&self, store: &Store, e: ExprId) -> Option<usize> {
        match store.kind(store.app_fn(e)) {
            ExprKind::FVar(id) => self.mvar_of_fvar(id),
            _ => None,
        }
    }

    pub fn is_assigned(&self, m: usize) -> bool {
        self.assign[m].is_some()
    }

    pub fn value(&self, m: usize) -> Option<ExprId> {
        self.assign[m]
    }

    pub fn assign(&mut self, m: usize, v: ExprId) {
        self.assign[m] = Some(v);
        self.trail.push(m);
    }

    pub fn level_mvar(&self, n: NameId) -> Option<usize> {
        self.lby_name.get(&n).copied()
    }

    pub fn level_value(&self, i: usize) -> Option<LevelId> {
        self.lassign[i]
    }

    pub fn assign_level(&mut self, i: usize, l: LevelId) {
        self.lassign[i] = Some(l);
        self.ltrail.push(i);
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            trail: self.trail.len(),
            ltrail: self.ltrail.len(),
        }
    }

    pub fn rollback(&mut self, s: Snapshot) {
        while self.trail.len() > s.trail {
            if let Some(m) = self.trail.pop() {
                self.assign[m] = None;
            }
        }
        while self.ltrail.len() > s.ltrail {
            if let Some(i) = self.ltrail.pop() {
                self.lassign[i] = None;
            }
        }
    }

    pub(crate) fn allocation_snapshot(&self) -> AllocationSnapshot {
        AllocationSnapshot {
            assignments: self.snapshot(),
            declarations: self.decls.len(),
            levels: self.lnames.len(),
        }
    }

    pub(crate) fn discard_since(&mut self, mark: AllocationSnapshot) {
        self.rollback(mark.assignments);
        for decl in self.decls.drain(mark.declarations..) {
            self.by_fvar.remove(&decl.id);
        }
        for name in self.lnames.drain(mark.levels..) {
            self.lby_name.remove(&name);
        }
        self.assign.truncate(mark.declarations);
        self.lassign.truncate(mark.levels);
    }

    pub fn level_is_mvar_free(&self, store: &Store, l: LevelId) -> bool {
        if !store.level_has_param(l) {
            return true;
        }
        match store.level_kind(l) {
            LevelKind::Zero => true,
            LevelKind::Param(n) => self.level_mvar(n).is_none(),
            LevelKind::Succ(a) => self.level_is_mvar_free(store, a),
            LevelKind::Max(a, b) | LevelKind::IMax(a, b) => {
                self.level_is_mvar_free(store, a) && self.level_is_mvar_free(store, b)
            }
        }
    }

    /// Replaces assigned level metavariables in `l`.
    pub fn instantiate_level(&self, store: &mut Store, l: LevelId) -> LevelId {
        if !store.level_has_param(l) {
            return l;
        }
        match store.level_kind(l) {
            LevelKind::Zero => l,
            LevelKind::Param(n) => match self.level_mvar(n).and_then(|i| self.lassign[i]) {
                Some(v) => self.instantiate_level(store, v),
                None => l,
            },
            LevelKind::Succ(a) => {
                let a2 = self.instantiate_level(store, a);
                store.level_succ(a2)
            }
            LevelKind::Max(a, b) => {
                let a2 = self.instantiate_level(store, a);
                let b2 = self.instantiate_level(store, b);
                store.level_max(a2, b2)
            }
            LevelKind::IMax(a, b) => {
                let a2 = self.instantiate_level(store, a);
                let b2 = self.instantiate_level(store, b);
                store.level_imax(a2, b2)
            }
        }
    }

    /// Replaces every assigned metavariable in `e`, β-reducing at assigned heads.
    pub fn instantiate(&self, store: &mut Store, e: ExprId) -> ExprId {
        if self.trail.is_empty() && self.ltrail.is_empty() {
            return e;
        }
        let mut cache = FxMap::default();
        self.inst_rec(store, e, &mut cache)
    }

    fn inst_rec(&self, store: &mut Store, e: ExprId, cache: &mut FxMap<ExprId, ExprId>) -> ExprId {
        let has_fv = !self.trail.is_empty() && store.has_fvar(e);
        let has_lp = !self.ltrail.is_empty() && store.has_level_param(e);
        if !has_fv && !has_lp {
            return e;
        }
        if let Some(&r) = cache.get(&e) {
            return r;
        }
        let r = match store.kind(e) {
            ExprKind::FVar(id) => match self.mvar_of_fvar(id).and_then(|m| self.assign[m]) {
                Some(v) => self.inst_rec(store, v, cache),
                None => e,
            },
            ExprKind::App(..) => {
                let (f, args) = store.app_args(e);
                let assigned = match store.kind(f) {
                    ExprKind::FVar(id) => self.mvar_of_fvar(id).and_then(|m| self.assign[m]),
                    _ => None,
                };
                let mut changed = false;
                let mut args2 = Vec::with_capacity(args.len());
                for &a in &args {
                    let a2 = self.inst_rec(store, a, cache);
                    if a2 != a {
                        changed = true;
                    }
                    args2.push(a2);
                }
                match assigned {
                    Some(v) => {
                        let v2 = self.inst_rec(store, v, cache);
                        let r = head_beta_apps(store, v2, &args2);
                        if r != e {
                            self.inst_rec(store, r, cache)
                        } else {
                            r
                        }
                    }
                    None => {
                        let f2 = self.inst_rec(store, f, cache);
                        if f2 == f && !changed {
                            e
                        } else {
                            store.mk_apps(f2, &args2)
                        }
                    }
                }
            }
            ExprKind::Lam(n, bi, d, b) => {
                let d2 = self.inst_rec(store, d, cache);
                let b2 = self.inst_rec(store, b, cache);
                if d2 == d && b2 == b {
                    e
                } else {
                    store.mk_lambda(n, bi, d2, b2)
                }
            }
            ExprKind::Pi(n, bi, d, b) => {
                let d2 = self.inst_rec(store, d, cache);
                let b2 = self.inst_rec(store, b, cache);
                if d2 == d && b2 == b {
                    e
                } else {
                    store.mk_pi(n, bi, d2, b2)
                }
            }
            ExprKind::Let(n, t, v, b) => {
                let t2 = self.inst_rec(store, t, cache);
                let v2 = self.inst_rec(store, v, cache);
                let b2 = self.inst_rec(store, b, cache);
                if t2 == t && v2 == v && b2 == b {
                    e
                } else {
                    store.mk_let(n, t2, v2, b2)
                }
            }
            ExprKind::Proj(s, i, x) => {
                let x2 = self.inst_rec(store, x, cache);
                if x2 == x {
                    e
                } else {
                    store.mk_proj(s, i, x2)
                }
            }
            ExprKind::Sort(l) => {
                if self.ltrail.is_empty() {
                    e
                } else {
                    let l2 = self.instantiate_level(store, l);
                    if l2 == l {
                        e
                    } else {
                        store.mk_sort(l2)
                    }
                }
            }
            ExprKind::Const(n, ls) => {
                if self.ltrail.is_empty() {
                    e
                } else {
                    let levels: Vec<LevelId> = store.levels(ls).to_vec();
                    let mut changed = false;
                    let mut l2 = Vec::with_capacity(levels.len());
                    for l in levels {
                        let nl = self.instantiate_level(store, l);
                        if nl != l {
                            changed = true;
                        }
                        l2.push(nl);
                    }
                    if !changed {
                        e
                    } else {
                        store.mk_const(n, &l2)
                    }
                }
            }
            _ => e,
        };
        cache.insert(e, r);
        r
    }

    /// True when `e` mentions an unassigned metavariable (expression or level).
    /// Call on an instantiated term.
    pub fn has_unassigned(&self, store: &Store, e: ExprId) -> bool {
        let check_fv = !self.decls.is_empty() && store.has_fvar(e);
        let check_lp = !self.lnames.is_empty() && store.has_level_param(e);
        if !check_fv && !check_lp {
            return false;
        }
        store.find_expr(e, &mut |s, x| match s.kind(x) {
            ExprKind::FVar(id) if check_fv => self
                .mvar_of_fvar(id)
                .is_some_and(|m| self.assign[m].is_none()),
            ExprKind::Sort(l) if check_lp => !self.level_is_mvar_free(s, l),
            ExprKind::Const(_, ls) if check_lp => {
                s.levels(ls).iter().any(|&l| !self.level_is_mvar_free(s, l))
            }
            _ => false,
        })
    }

    /// True when `e` mentions any metavariable at all.
    pub fn has_mvar(&self, store: &Store, e: ExprId) -> bool {
        let check_fv = !self.decls.is_empty() && store.has_fvar(e);
        let check_lp = !self.lnames.is_empty() && store.has_level_param(e);
        if !check_fv && !check_lp {
            return false;
        }
        store.find_expr(e, &mut |s, x| match s.kind(x) {
            ExprKind::FVar(id) if check_fv => self.mvar_of_fvar(id).is_some(),
            ExprKind::Sort(l) if check_lp => !self.level_is_mvar_free(s, l),
            ExprKind::Const(_, ls) if check_lp => {
                s.levels(ls).iter().any(|&l| !self.level_is_mvar_free(s, l))
            }
            _ => false,
        })
    }

    /// The unassigned expression metavariables of `e`, in first-occurrence order.
    pub fn unassigned_mvars(&self, store: &Store, e: ExprId) -> Vec<usize> {
        let mut out = Vec::new();
        let mut seen = FxSet::default();
        store.find_expr(e, &mut |s, x| {
            if let ExprKind::FVar(id) = s.kind(x) {
                if let Some(m) = self.mvar_of_fvar(id) {
                    if self.assign[m].is_none() && seen.insert(m) {
                        out.push(m);
                    }
                }
            }
            false
        });
        out
    }

    /// The unassigned level metavariables of `e`.
    pub fn unassigned_levels(&self, store: &Store, e: ExprId) -> Vec<NameId> {
        let mut out = Vec::new();
        store.find_expr(e, &mut |s, x| {
            let mut visit = |l: LevelId| collect_level_mvars(self, s, l, &mut out);
            match s.kind(x) {
                ExprKind::Sort(l) => visit(l),
                ExprKind::Const(_, ls) => {
                    for &l in s.levels(ls) {
                        visit(l);
                    }
                }
                _ => {}
            }
            false
        });
        out
    }
}

fn collect_level_mvars(meta: &MetaCtx, s: &Store, l: LevelId, out: &mut Vec<NameId>) {
    if !s.level_has_param(l) {
        return;
    }
    match s.level_kind(l) {
        LevelKind::Param(n) => {
            if meta
                .level_mvar(n)
                .is_some_and(|i| meta.lassign[i].is_none())
                && !out.contains(&n)
            {
                out.push(n);
            }
        }
        LevelKind::Succ(a) => collect_level_mvars(meta, s, a, out),
        LevelKind::Max(a, b) | LevelKind::IMax(a, b) => {
            collect_level_mvars(meta, s, a, out);
            collect_level_mvars(meta, s, b, out);
        }
        LevelKind::Zero => {}
    }
}

/// `(fun xs => b) args` reduced as far as `args` reach.
pub fn head_beta_apps(store: &mut Store, f: ExprId, args: &[ExprId]) -> ExprId {
    let mut body = f;
    let mut m = 0;
    while let ExprKind::Lam(_, _, _, b) = store.kind(body) {
        if m == args.len() {
            break;
        }
        body = b;
        m += 1;
    }
    let inst = store.instantiate_rev(body, &args[..m]);
    store.mk_apps(inst, &args[m..])
}

/// Head β-normal form.
pub fn head_beta(store: &mut Store, e: ExprId) -> ExprId {
    let mut cur = e;
    loop {
        let (f, args) = store.app_args(cur);
        if args.is_empty() || !matches!(store.kind(f), ExprKind::Lam(..)) {
            return cur;
        }
        cur = head_beta_apps(store, f, &args);
    }
}
