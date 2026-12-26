//! Expressions: kinds, cached data, constructors, and de Bruijn operations.

use crate::hash::FxMap;
use crate::nat::Nat;
use crate::store::{ExprId, FVarId, LevelId, LevelsId, NameId, NatId, Store, StrId};

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum BinderInfo {
    #[default]
    Default,
    Implicit,
    StrictImplicit,
    InstImplicit,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum ExprKind {
    BVar(u32),
    FVar(FVarId),
    Sort(LevelId),
    Const(NameId, LevelsId),
    App(ExprId, ExprId),
    Lam(NameId, BinderInfo, ExprId, ExprId),
    Pi(NameId, BinderInfo, ExprId, ExprId),
    Let(NameId, ExprId, ExprId, ExprId),
    NatLit(NatId),
    StrLit(StrId),
    Proj(NameId, u32, ExprId),
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct ExprNode {
    pub kind: ExprKind,
    /// One more than the largest loose bound-variable index; zero when closed.
    pub loose: u32,
    pub depth: u32,
    pub has_fvar: bool,
    pub has_lparam: bool,
}

#[derive(Clone, Debug)]
pub struct LocalDecl {
    pub name: NameId,
    pub ty: ExprId,
    pub value: Option<ExprId>,
    pub info: BinderInfo,
}

type Cache = FxMap<(ExprId, u32), ExprId>;

/// The work tables of a rewrite, kept between rewrites.
#[derive(Clone, Default)]
pub(crate) struct RewriteScratch {
    cache: Cache,
    stack: Vec<(ExprId, u32, bool)>,
}

/// The table capacity above which a finished rewrite frees its tables.
const SCRATCH_CAPACITY: usize = 1024;

/// The de Bruijn rewrites, applied by `Store::rewrite`.
enum Rewrite<'a> {
    Inst {
        subst: &'a [ExprId],
        rev: bool,
    },
    Shift {
        start: u32,
        d: u32,
        up: bool,
    },
    Abstract {
        index: &'a FxMap<FVarId, u32>,
        n: u32,
    },
    Levels {
        params: &'a [NameId],
        levels: &'a [LevelId],
    },
}

impl Store {
    pub(crate) fn intern_expr(&mut self, kind: ExprKind) -> ExprId {
        if let ExprKind::App(f, a) = kind {
            return self.mk_app(f, a);
        }
        if let Some(&id) = self.expr_map.get(&kind) {
            return id;
        }
        let id = self.push_expr(kind);
        self.expr_map.insert(kind, id);
        id
    }

    fn push_expr(&mut self, kind: ExprKind) -> ExprId {
        let node = self.compute_node(kind);
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(node);
        id
    }

    fn compute_node(&self, kind: ExprKind) -> ExprNode {
        let n = |e: ExprId| &self.exprs[e.index()];
        let lp = |l: LevelId| self.level_has_param(l);
        let (loose, depth, has_fvar, has_lparam) = match kind {
            ExprKind::BVar(i) => (i.saturating_add(1), 1, false, false),
            ExprKind::FVar(_) => (0, 1, true, false),
            ExprKind::Sort(l) => (0, 1, false, lp(l)),
            ExprKind::Const(_, ls) => (0, 1, false, self.levels(ls).iter().any(|&l| lp(l))),
            ExprKind::NatLit(_) | ExprKind::StrLit(_) => (0, 1, false, false),
            ExprKind::App(f, a) => (
                n(f).loose.max(n(a).loose),
                n(f).depth.max(n(a).depth),
                n(f).has_fvar || n(a).has_fvar,
                n(f).has_lparam || n(a).has_lparam,
            ),
            ExprKind::Lam(_, _, d, b) | ExprKind::Pi(_, _, d, b) => (
                n(d).loose.max(n(b).loose.saturating_sub(1)),
                n(d).depth.max(n(b).depth),
                n(d).has_fvar || n(b).has_fvar,
                n(d).has_lparam || n(b).has_lparam,
            ),
            ExprKind::Let(_, t, v, b) => (
                n(t).loose.max(n(v).loose).max(n(b).loose.saturating_sub(1)),
                n(t).depth.max(n(v).depth).max(n(b).depth),
                n(t).has_fvar || n(v).has_fvar || n(b).has_fvar,
                n(t).has_lparam || n(v).has_lparam || n(b).has_lparam,
            ),
            ExprKind::Proj(_, _, e) => (n(e).loose, n(e).depth, n(e).has_fvar, n(e).has_lparam),
        };
        ExprNode {
            kind,
            loose,
            depth: depth.saturating_add(1),
            has_fvar,
            has_lparam,
        }
    }

    pub fn kind(&self, e: ExprId) -> ExprKind {
        self.exprs[e.index()].kind
    }

    /// One more than the largest loose bound-variable index, zero when closed.
    pub fn loose_bvar_range(&self, e: ExprId) -> u32 {
        self.exprs[e.index()].loose
    }

    pub fn has_loose_bvars(&self, e: ExprId) -> bool {
        self.exprs[e.index()].loose > 0
    }

    pub fn has_fvar(&self, e: ExprId) -> bool {
        self.exprs[e.index()].has_fvar
    }

    pub fn has_level_param(&self, e: ExprId) -> bool {
        self.exprs[e.index()].has_lparam
    }

    pub fn depth(&self, e: ExprId) -> u32 {
        self.exprs[e.index()].depth
    }

    pub fn mk_bvar(&mut self, i: u32) -> ExprId {
        self.intern_expr(ExprKind::BVar(i))
    }

    pub fn mk_fvar(&mut self, id: FVarId) -> ExprId {
        self.intern_expr(ExprKind::FVar(id))
    }

    pub fn mk_sort(&mut self, l: LevelId) -> ExprId {
        self.intern_expr(ExprKind::Sort(l))
    }

    pub fn mk_prop(&self) -> ExprId {
        self.wk.prop
    }

    pub fn mk_const(&mut self, name: NameId, levels: &[LevelId]) -> ExprId {
        let ls = self.levels_list(levels);
        self.intern_expr(ExprKind::Const(name, ls))
    }

    pub fn mk_app(&mut self, f: ExprId, a: ExprId) -> ExprId {
        let key = (f, a);
        if let Some(&id) = self.app_map.get(&key) {
            return id;
        }
        let id = self.push_expr(ExprKind::App(f, a));
        self.app_map.insert(key, id);
        id
    }

    pub fn mk_apps(&mut self, f: ExprId, args: &[ExprId]) -> ExprId {
        let mut r = f;
        for &a in args {
            r = self.mk_app(r, a);
        }
        r
    }

    pub fn mk_lambda(
        &mut self,
        name: NameId,
        info: BinderInfo,
        ty: ExprId,
        body: ExprId,
    ) -> ExprId {
        self.intern_expr(ExprKind::Lam(name, info, ty, body))
    }

    pub fn mk_pi(&mut self, name: NameId, info: BinderInfo, ty: ExprId, body: ExprId) -> ExprId {
        self.intern_expr(ExprKind::Pi(name, info, ty, body))
    }

    /// Non-dependent arrow `a → b`.
    pub fn mk_arrow(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let lifted = self.lift_loose_bvars(b, 0, 1);
        let anon = self.anonymous();
        self.mk_pi(anon, BinderInfo::Default, a, lifted)
    }

    pub fn mk_let(&mut self, name: NameId, ty: ExprId, value: ExprId, body: ExprId) -> ExprId {
        self.intern_expr(ExprKind::Let(name, ty, value, body))
    }

    pub fn mk_nat_lit(&mut self, value: Nat) -> ExprId {
        let id = self.intern_nat(value);
        self.intern_expr(ExprKind::NatLit(id))
    }

    pub fn mk_str_lit(&mut self, value: &str) -> ExprId {
        let id = self.intern_str(value);
        self.intern_expr(ExprKind::StrLit(id))
    }

    pub fn mk_proj(&mut self, struct_name: NameId, idx: u32, e: ExprId) -> ExprId {
        self.intern_expr(ExprKind::Proj(struct_name, idx, e))
    }

    /// The head of an application spine.
    pub fn app_fn(&self, e: ExprId) -> ExprId {
        let mut cur = e;
        while let ExprKind::App(f, _) = self.kind(cur) {
            cur = f;
        }
        cur
    }

    pub fn app_num_args(&self, e: ExprId) -> usize {
        let mut cur = e;
        let mut n = 0;
        while let ExprKind::App(f, _) = self.kind(cur) {
            cur = f;
            n += 1;
        }
        n
    }

    /// The head and the arguments, in application order.
    pub fn app_args(&self, e: ExprId) -> (ExprId, Vec<ExprId>) {
        let mut args = Vec::new();
        let mut cur = e;
        while let ExprKind::App(f, a) = self.kind(cur) {
            args.push(a);
            cur = f;
        }
        args.reverse();
        (cur, args)
    }

    pub fn const_name(&self, e: ExprId) -> Option<NameId> {
        match self.kind(e) {
            ExprKind::Const(n, _) => Some(n),
            _ => None,
        }
    }

    pub fn is_const_named(&self, e: ExprId, name: NameId) -> bool {
        self.const_name(e) == Some(name)
    }

    /// True when `op` leaves `e` as it is under `off` binders.
    fn rewrite_skips(&self, op: &Rewrite, e: ExprId, off: u32) -> bool {
        let node = &self.exprs[e.index()];
        match *op {
            Rewrite::Inst { .. } => node.loose <= off,
            Rewrite::Shift { start, .. } => node.loose <= start.saturating_add(off),
            Rewrite::Abstract { .. } => !node.has_fvar,
            Rewrite::Levels { .. } => !node.has_lparam,
        }
    }

    /// The result of `op` at `e` under `off` binders when no descent is needed.
    fn rewrite_leaf(&mut self, op: &Rewrite, e: ExprId, off: u32) -> Option<ExprId> {
        if self.rewrite_skips(op, e, off) {
            return Some(e);
        }
        match *op {
            Rewrite::Inst { subst, rev } => {
                let ExprKind::BVar(i) = self.kind(e) else {
                    return None;
                };
                let n = subst.len() as u32;
                let k = i - off;
                Some(if k < n {
                    let s = if rev {
                        subst[(n - 1 - k) as usize]
                    } else {
                        subst[k as usize]
                    };
                    self.lift_loose_bvars(s, 0, off)
                } else {
                    self.mk_bvar(i - n)
                })
            }
            Rewrite::Shift { d, up, .. } => {
                let ExprKind::BVar(i) = self.kind(e) else {
                    return None;
                };
                Some(self.mk_bvar(if up {
                    i.saturating_add(d)
                } else {
                    i.saturating_sub(d)
                }))
            }
            Rewrite::Abstract { index, n } => {
                let ExprKind::FVar(id) = self.kind(e) else {
                    return None;
                };
                Some(match index.get(&id) {
                    Some(&j) => self.mk_bvar(off + n - 1 - j),
                    None => e,
                })
            }
            Rewrite::Levels { params, levels } => match self.kind(e) {
                ExprKind::Sort(l) => {
                    let l2 = self.level_instantiate(l, params, levels);
                    Some(self.mk_sort(l2))
                }
                ExprKind::Const(n, ls) => {
                    let old: Vec<LevelId> = self.levels(ls).to_vec();
                    let new: Vec<LevelId> = old
                        .into_iter()
                        .map(|l| self.level_instantiate(l, params, levels))
                        .collect();
                    Some(self.mk_const(n, &new))
                }
                _ => None,
            },
        }
    }

    fn rewrite(&mut self, root: ExprId, op: &Rewrite) -> ExprId {
        let bump = u32::from(!matches!(op, Rewrite::Levels { .. }));
        self.rewrite_by(
            root,
            bump,
            |s, e, off| s.rewrite_skips(op, e, off),
            |s, e, off| s.rewrite_leaf(op, e, off),
        )
    }

    /// Top-down replacement: `f(store, e, binders)` returns the replacement of
    /// `e`, or `None` to rebuild `e` from its rewritten children.
    pub fn replace(
        &mut self,
        root: ExprId,
        f: &mut dyn FnMut(&mut Store, ExprId, u32) -> Option<ExprId>,
    ) -> ExprId {
        self.rewrite_by(root, 1, |_, _, _| false, f)
    }

    /// Rewrites `root` with an explicit work stack, so the native stack does
    /// not grow with expression depth. Shared subterms are rebuilt once, and
    /// children that `skip` accepts stay as they are.
    fn rewrite_by(
        &mut self,
        root: ExprId,
        bump: u32,
        skip: impl Fn(&Store, ExprId, u32) -> bool,
        mut leaf: impl FnMut(&mut Store, ExprId, u32) -> Option<ExprId>,
    ) -> ExprId {
        let RewriteScratch {
            mut cache,
            mut stack,
        } = std::mem::take(&mut self.scratch);
        stack.push((root, 0u32, false));
        while let Some((e, off, built)) = stack.pop() {
            if !built {
                if cache.contains_key(&(e, off)) {
                    continue;
                }
                if let Some(r) = leaf(self, e, off) {
                    cache.insert((e, off), r);
                    continue;
                }
                stack.push((e, off, true));
                let mut visit = |x: ExprId, off: u32| {
                    if !skip(self, x, off) {
                        stack.push((x, off, false));
                    }
                };
                match self.kind(e) {
                    ExprKind::App(f, a) => {
                        visit(a, off);
                        visit(f, off);
                    }
                    ExprKind::Lam(_, _, d, b) | ExprKind::Pi(_, _, d, b) => {
                        visit(b, off + bump);
                        visit(d, off);
                    }
                    ExprKind::Let(_, t, v, b) => {
                        visit(b, off + bump);
                        visit(v, off);
                        visit(t, off);
                    }
                    ExprKind::Proj(_, _, x) => visit(x, off),
                    _ => {}
                }
                continue;
            }
            let get = |c: &Cache, x: ExprId, o: u32| c.get(&(x, o)).copied().unwrap_or(x);
            let r = match self.kind(e) {
                ExprKind::App(f, a) => {
                    let (f2, a2) = (get(&cache, f, off), get(&cache, a, off));
                    if f2 == f && a2 == a {
                        e
                    } else {
                        self.mk_app(f2, a2)
                    }
                }
                ExprKind::Lam(n, bi, d, b) => {
                    let (d2, b2) = (get(&cache, d, off), get(&cache, b, off + bump));
                    if d2 == d && b2 == b {
                        e
                    } else {
                        self.mk_lambda(n, bi, d2, b2)
                    }
                }
                ExprKind::Pi(n, bi, d, b) => {
                    let (d2, b2) = (get(&cache, d, off), get(&cache, b, off + bump));
                    if d2 == d && b2 == b {
                        e
                    } else {
                        self.mk_pi(n, bi, d2, b2)
                    }
                }
                ExprKind::Let(n, t, v, b) => {
                    let (t2, v2, b2) = (
                        get(&cache, t, off),
                        get(&cache, v, off),
                        get(&cache, b, off + bump),
                    );
                    if t2 == t && v2 == v && b2 == b {
                        e
                    } else {
                        self.mk_let(n, t2, v2, b2)
                    }
                }
                ExprKind::Proj(s, i, x) => {
                    let x2 = get(&cache, x, off);
                    if x2 == x {
                        e
                    } else {
                        self.mk_proj(s, i, x2)
                    }
                }
                _ => e,
            };
            cache.insert((e, off), r);
        }
        let r = cache.get(&(root, 0)).copied().unwrap_or(root);
        if cache.capacity() <= SCRATCH_CAPACITY {
            cache.clear();
            self.scratch = RewriteScratch { cache, stack };
        }
        r
    }

    /// Replaces loose `BVar(i)` with `subst[i]` (or `subst[n-1-i]` when `rev`).
    fn instantiate_core(&mut self, e: ExprId, subst: &[ExprId], rev: bool) -> ExprId {
        if subst.is_empty() || !self.has_loose_bvars(e) {
            return e;
        }
        self.rewrite(e, &Rewrite::Inst { subst, rev })
    }

    /// Replaces loose `BVar(i)` with `subst[i]`.
    pub fn instantiate(&mut self, e: ExprId, subst: &[ExprId]) -> ExprId {
        self.instantiate_core(e, subst, false)
    }

    /// Replaces loose `BVar(i)` with `subst[n-1-i]`, the inverse of `abstract_fvars`.
    pub fn instantiate_rev(&mut self, e: ExprId, subst: &[ExprId]) -> ExprId {
        self.instantiate_core(e, subst, true)
    }

    pub fn instantiate1(&mut self, e: ExprId, s: ExprId) -> ExprId {
        self.instantiate_core(e, &[s], false)
    }

    /// Adds `d` to every loose bound variable at index `>= start`.
    pub fn lift_loose_bvars(&mut self, e: ExprId, start: u32, d: u32) -> ExprId {
        if d == 0 || self.loose_bvar_range(e) <= start {
            return e;
        }
        self.rewrite(e, &Rewrite::Shift { start, d, up: true })
    }

    /// Subtracts `d` from every loose bound variable at index `>= start`.
    pub fn lower_loose_bvars(&mut self, e: ExprId, start: u32, d: u32) -> ExprId {
        if d == 0 || self.loose_bvar_range(e) <= start {
            return e;
        }
        self.rewrite(
            e,
            &Rewrite::Shift {
                start,
                d,
                up: false,
            },
        )
    }

    /// Replaces `fvars[j]` with `BVar(off + n - 1 - j)`.
    pub fn abstract_fvars(&mut self, e: ExprId, fvars: &[ExprId]) -> ExprId {
        if fvars.is_empty() || !self.has_fvar(e) {
            return e;
        }
        let mut index = FxMap::default();
        for (j, &fv) in fvars.iter().enumerate() {
            if let ExprKind::FVar(id) = self.kind(fv) {
                index.insert(id, j as u32);
            }
        }
        let n = fvars.len() as u32;
        self.rewrite(e, &Rewrite::Abstract { index: &index, n })
    }

    /// Binds `fvars` around `body` as Pi binders (or `let` for let-bound locals).
    pub fn mk_pi_fvars(&mut self, fvars: &[ExprId], body: ExprId) -> ExprId {
        self.mk_binding_fvars(true, fvars, body)
    }

    /// Binds `fvars` around `body` as lambda binders (or `let` for let-bound locals).
    pub fn mk_lambda_fvars(&mut self, fvars: &[ExprId], body: ExprId) -> ExprId {
        self.mk_binding_fvars(false, fvars, body)
    }

    fn mk_binding_fvars(&mut self, pi: bool, fvars: &[ExprId], body: ExprId) -> ExprId {
        let mut r = self.abstract_fvars(body, fvars);
        for j in (0..fvars.len()).rev() {
            let decl = match self.kind(fvars[j]) {
                ExprKind::FVar(id) => match self.local(id) {
                    Some(d) => d.clone(),
                    None => continue,
                },
                _ => continue,
            };
            let ty = self.abstract_fvars(decl.ty, &fvars[..j]);
            r = match decl.value {
                Some(v) => {
                    let v2 = self.abstract_fvars(v, &fvars[..j]);
                    self.mk_let(decl.name, ty, v2, r)
                }
                None if pi => self.mk_pi(decl.name, decl.info, ty, r),
                None => self.mk_lambda(decl.name, decl.info, ty, r),
            };
        }
        r
    }

    /// Substitutes level parameters throughout `e`.
    pub fn instantiate_level_params(
        &mut self,
        e: ExprId,
        params: &[NameId],
        levels: &[LevelId],
    ) -> ExprId {
        if params.is_empty() || !self.has_level_param(e) {
            return e;
        }
        self.rewrite(e, &Rewrite::Levels { params, levels })
    }

    /// True when some subterm satisfies `pred` (each shared node visited once).
    pub fn find_expr(&self, e: ExprId, pred: &mut dyn FnMut(&Store, ExprId) -> bool) -> bool {
        let mut seen = crate::hash::FxSet::default();
        let mut stack = vec![e];
        while let Some(cur) = stack.pop() {
            if !seen.insert(cur) {
                continue;
            }
            if pred(self, cur) {
                return true;
            }
            match self.kind(cur) {
                ExprKind::App(f, a) => {
                    stack.push(f);
                    stack.push(a);
                }
                ExprKind::Lam(_, _, t, b) | ExprKind::Pi(_, _, t, b) => {
                    stack.push(t);
                    stack.push(b);
                }
                ExprKind::Let(_, t, v, b) => {
                    stack.push(t);
                    stack.push(v);
                    stack.push(b);
                }
                ExprKind::Proj(_, _, x) => stack.push(x),
                _ => {}
            }
        }
        false
    }

    /// True when a constant named in `names` occurs in `e`.
    pub fn mentions_const(&self, e: ExprId, names: &[NameId]) -> bool {
        self.find_expr(
            e,
            &mut |s, x| matches!(s.kind(x), ExprKind::Const(n, _) if names.contains(&n)),
        )
    }

    /// A bounded rendering for diagnostics.
    pub fn render(&self, e: ExprId) -> String {
        let mut out = String::new();
        let mut budget = 400usize;
        self.render_rec(e, &mut out, &mut budget);
        out
    }

    fn render_rec(&self, e: ExprId, out: &mut String, budget: &mut usize) {
        if *budget == 0 {
            out.push('…');
            return;
        }
        *budget -= 1;
        match self.kind(e) {
            ExprKind::BVar(i) => out.push_str(&format!("#{i}")),
            ExprKind::FVar(id) => {
                let name = self
                    .local(id)
                    .map(|d| self.render_name(d.name))
                    .unwrap_or_default();
                out.push_str(&format!("{name}@{}", id.index()));
            }
            ExprKind::Sort(l) => out.push_str(&format!("Sort {}", self.render_level(l))),
            ExprKind::Const(n, ls) => {
                out.push_str(&self.render_name(n));
                let levels = self.levels(ls);
                if !levels.is_empty() {
                    let parts: Vec<String> = levels.iter().map(|&l| self.render_level(l)).collect();
                    out.push_str(&format!(".{{{}}}", parts.join(", ")));
                }
            }
            ExprKind::App(..) => {
                let (f, args) = self.app_args(e);
                out.push('(');
                self.render_rec(f, out, budget);
                for a in args {
                    out.push(' ');
                    self.render_rec(a, out, budget);
                }
                out.push(')');
            }
            ExprKind::Lam(n, _, t, b) | ExprKind::Pi(n, _, t, b) => {
                let head = if matches!(self.kind(e), ExprKind::Lam(..)) {
                    "fun"
                } else {
                    "Pi"
                };
                out.push_str(&format!("({head} ({} : ", self.render_name(n)));
                self.render_rec(t, out, budget);
                out.push_str(") ");
                self.render_rec(b, out, budget);
                out.push(')');
            }
            ExprKind::Let(n, t, v, b) => {
                out.push_str(&format!("(let {} : ", self.render_name(n)));
                self.render_rec(t, out, budget);
                out.push_str(" := ");
                self.render_rec(v, out, budget);
                out.push_str("; ");
                self.render_rec(b, out, budget);
                out.push(')');
            }
            ExprKind::NatLit(n) => out.push_str(&self.nat(n).to_string()),
            ExprKind::StrLit(s) => out.push_str(&format!("{:?}", self.str(s))),
            ExprKind::Proj(s, i, x) => {
                out.push_str(&format!("({}.{} ", self.render_name(s), i));
                self.render_rec(x, out, budget);
                out.push(')');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_share_ids_and_metadata_across_construction_paths() {
        let mut s = Store::new();
        let u = s.name("u");
        let level = s.level_param(u);
        let sort = s.mk_sort(level);
        let bound = s.mk_bvar(2);
        let app = s.mk_app(sort, bound);
        assert_eq!(s.intern_expr(ExprKind::App(sort, bound)), app);
        assert_ne!(s.mk_app(bound, sort), app);
        assert_eq!(s.kind(app), ExprKind::App(sort, bound));
        assert!(s.has_level_param(app));
        assert_eq!(s.loose_bvar_range(app), 3);
        assert_eq!(s.depth(app), s.depth(sort).max(s.depth(bound)) + 1);

        let mut cloned = s.clone();
        let name = cloned.name("f");
        let f = cloned.mk_local(name, sort, BinderInfo::Default);
        let nested = cloned.mk_apps(f, &[app, bound]);
        assert!(cloned.has_fvar(nested));
        assert_eq!(cloned.app_args(nested), (f, vec![app, bound]));
        assert_eq!(cloned.mk_app(sort, bound), app);
        assert_eq!(cloned.expr_count(), s.expr_count() + 3);
    }

    #[test]
    fn instantiate_and_abstract_are_inverse() {
        let mut s = Store::new();
        let nat = s.wk.nat_ty;
        let x_name = s.name("x");
        let y_name = s.name("y");
        let x = s.mk_local(x_name, nat, BinderInfo::Default);
        let y = s.mk_local(y_name, nat, BinderInfo::Default);
        let add = s.name("Nat.add");
        let add_c = s.mk_const(add, &[]);
        let body = s.mk_apps(add_c, &[x, y]);
        let abs = s.abstract_fvars(body, &[x, y]);
        let b0 = s.mk_bvar(0);
        let b1 = s.mk_bvar(1);
        assert_eq!(abs, s.mk_apps(add_c, &[b1, b0]));
        assert_eq!(s.instantiate_rev(abs, &[x, y]), body);
        assert_eq!(s.instantiate(abs, &[y, x]), body);
        assert_eq!(s.loose_bvar_range(abs), 2);
        assert!(!s.has_fvar(abs));
        assert!(s.has_fvar(body));
    }

    #[test]
    fn instantiate_lowers_outer_bvars_and_lifts_under_binders() {
        let mut s = Store::new();
        let nat = s.wk.nat_ty;
        let anon = s.anonymous();
        let b0 = s.mk_bvar(0);
        let b1 = s.mk_bvar(1);
        let b2 = s.mk_bvar(2);
        let app = s.mk_app(b1, b2);
        let lam = s.mk_lambda(anon, BinderInfo::Default, nat, app);
        // Substituting bvar 0 := bvar 0 (from outside) under one binder lifts it to bvar 1.
        let r = s.instantiate1(lam, b0);
        let b1_again = s.mk_bvar(1);
        let expected_body = s.mk_app(b1_again, b1_again);
        let expected = s.mk_lambda(anon, BinderInfo::Default, nat, expected_body);
        assert_eq!(r, expected);
        assert_eq!(s.lower_loose_bvars(b2, 1, 1), b1);
        assert_eq!(s.lift_loose_bvars(b0, 1, 5), b0);
        assert_eq!(s.lift_loose_bvars(b1, 1, 5), s.mk_bvar(6));
    }

    #[test]
    fn mk_pi_fvars_builds_dependent_telescopes() {
        let mut s = Store::new();
        let u = s.name("u");
        let lu = s.level_param(u);
        let sort_u = s.mk_sort(lu);
        let a_name = s.name("α");
        let x_name = s.name("x");
        let alpha = s.mk_local(a_name, sort_u, BinderInfo::Implicit);
        let x = s.mk_local(x_name, alpha, BinderInfo::Default);
        let pi = s.mk_pi_fvars(&[alpha, x], alpha);
        match s.kind(pi) {
            ExprKind::Pi(_, BinderInfo::Implicit, d, b) => {
                assert_eq!(d, sort_u);
                match s.kind(b) {
                    ExprKind::Pi(_, _, d2, b2) => {
                        assert_eq!(d2, s.mk_bvar(0));
                        assert_eq!(b2, s.mk_bvar(1));
                    }
                    other => panic!("expected inner pi, got {other:?}"),
                }
            }
            other => panic!("expected pi, got {other:?}"),
        }
        let one = s.wk.one;
        let inst = s.instantiate_level_params(pi, &[u], &[one]);
        assert!(!s.has_level_param(inst));
    }
}
