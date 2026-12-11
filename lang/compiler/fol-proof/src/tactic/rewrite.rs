//! `rew` and `unf`: rewriting the goal with equations through a motive.

use fol_kernel::{BinderInfo, ExprId, ExprKind};

use super::core::term_args;
use super::{tfail, AtT, Goal, TacState, TF};
use crate::engine::{Engine, Fail, GlobalKind, Transparency, FR};
use crate::meta::MVarKind;
use crate::pre::*;

/// An equation with its binders opened: `(proof, lhs, rhs, type, holes)`.
pub type OpenEq = (ExprId, ExprId, ExprId, ExprId, Vec<usize>);

/// The head symbol and argument count `kabstract` keys on.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Key {
    Const(fol_kernel::NameId),
    FVar(fol_kernel::FVarId),
    Lit(fol_kernel::NatId),
    Other,
}

impl Engine {
    fn key(&self, e: ExprId) -> (Key, usize) {
        let (f, args) = self.k.store.app_args(e);
        let k = match self.k.store.kind(f) {
            ExprKind::Const(n, _) => Key::Const(n),
            ExprKind::FVar(id) => Key::FVar(id),
            ExprKind::NatLit(n) => Key::Lit(n),
            _ => Key::Other,
        };
        (k, args.len())
    }

    /// Abstracts every instance of `p` in `e` as bound variable 0. The first
    /// instance found (pre-order, left to right) fixes `p`'s metavariables.
    pub fn kabstract(&mut self, e: ExprId, p: ExprId) -> FR<(ExprId, usize)> {
        let p = self.instantiate(p);
        let e = self.instantiate(e);
        let (pk, pn) = self.key(p);
        if pk == Key::Other || self.meta.head_mvar(&self.k.store, p).is_some() {
            return Err(Fail::msg(format!(
                "the pattern `{}` has no head symbol to look for",
                self.show(p)
            )));
        }
        let e1 = self.k.store.lift_loose_bvars(e, 0, 1);
        let mut count = 0;
        let r = self.kabs_rec(e1, p, pk, pn, 0, &mut count)?;
        Ok((r, count))
    }

    fn kabs_rec(
        &mut self,
        e: ExprId,
        p: ExprId,
        pk: Key,
        pn: usize,
        off: u32,
        count: &mut usize,
    ) -> FR<ExprId> {
        self.tick()?;
        if !self.k.store.has_loose_bvars(e) || self.k.store.loose_bvar_range(e) <= off {
            let (k, n) = self.key(e);
            if k == pk && n == pn && !self.k.store.has_loose_bvars(e) {
                let p2 = self.instantiate(p);
                if self.unify_tr(e, p2, Transparency::Reducible)? {
                    *count += 1;
                    return Ok(self.k.store.mk_bvar(off));
                }
            }
        }
        let r = match self.k.store.kind(e) {
            ExprKind::App(f, a) => {
                let f2 = self.kabs_rec(f, p, pk, pn, off, count)?;
                let a2 = self.kabs_rec(a, p, pk, pn, off, count)?;
                self.k.store.mk_app(f2, a2)
            }
            ExprKind::Lam(n, bi, d, b) => {
                let d2 = self.kabs_rec(d, p, pk, pn, off, count)?;
                let b2 = self.kabs_rec(b, p, pk, pn, off + 1, count)?;
                self.k.store.mk_lambda(n, bi, d2, b2)
            }
            ExprKind::Pi(n, bi, d, b) => {
                let d2 = self.kabs_rec(d, p, pk, pn, off, count)?;
                let b2 = self.kabs_rec(b, p, pk, pn, off + 1, count)?;
                self.k.store.mk_pi(n, bi, d2, b2)
            }
            ExprKind::Let(n, t, v, b) => {
                let t2 = self.kabs_rec(t, p, pk, pn, off, count)?;
                let v2 = self.kabs_rec(v, p, pk, pn, off, count)?;
                let b2 = self.kabs_rec(b, p, pk, pn, off + 1, count)?;
                self.k.store.mk_let(n, t2, v2, b2)
            }
            ExprKind::Proj(s, i, x) => {
                let x2 = self.kabs_rec(x, p, pk, pn, off, count)?;
                self.k.store.mk_proj(s, i, x2)
            }
            _ => e,
        };
        Ok(r)
    }

    /// Opens the binders of an equation's type as metavariables: `(eq, lhs, rhs, ty, holes)`.
    pub fn open_equation(&mut self, g: &Goal, proof: ExprId, pty: ExprId) -> FR<Option<OpenEq>> {
        let ctx = g.scope.fvars();
        let mut proof = proof;
        let mut ty = self.instantiate(pty);
        let mut holes = Vec::new();
        for _ in 0..64 {
            if let Some((a, l, r)) = self.match_eq(ty) {
                return Ok(Some((proof, l, r, a, holes)));
            }
            if let Some((p, q)) = self.match_iff(ty) {
                let pe = self.k.store.name("std.logic.propext");
                if self.find(pe).is_none() {
                    return Ok(None);
                }
                let c = self.cnst(pe, &[]);
                let eqp = self.app(c, &[p, q, proof]);
                let prop = self.prop();
                return Ok(Some((eqp, p, q, prop, holes)));
            }
            let w = self.whnf_pi(ty)?;
            match self.k.store.kind(w) {
                ExprKind::Pi(_, bi, d, b) => {
                    let kind = if bi == BinderInfo::InstImplicit {
                        MVarKind::Instance
                    } else {
                        MVarKind::Natural
                    };
                    let (m, mid) = self.fresh_mvar(&ctx, d, kind);
                    proof = self.app(proof, &[m]);
                    ty = self.k.store.instantiate1(b, m);
                    holes.push(mid);
                }
                _ => {
                    let w2 = self.whnf(ty)?;
                    if w2 == ty {
                        return Ok(None);
                    }
                    ty = w2;
                }
            }
        }
        Ok(None)
    }

    /// Rewrites `g`'s target with `eq : lhs == rhs`; returns the new goal and side goals.
    pub fn rewrite_goal(
        &mut self,
        g: Goal,
        eq: ExprId,
        eqty: ExprId,
        rev: bool,
        span: Span,
    ) -> TF<(Goal, Vec<Goal>)> {
        let (proof, l, r, ty, holes) = match self.open_equation(&g, eq, eqty).at_t(span)? {
            Some(x) => x,
            None => {
                let shown = self.show(eqty);
                return tfail(span, format!("`{shown}` is not an equation"));
            }
        };
        let (from, to) = if rev { (r, l) } else { (l, r) };
        let (body, count) = self.kabstract(g.target, from).at_t(span)?;
        if count == 0 {
            let (sp, sg) = (self.show(from), self.show(g.target));
            return tfail(span, format!("did not find `{sp}` in `{sg}`"));
        }
        let ty = self.instantiate(ty);
        let from = self.instantiate(from);
        let to = self.instantiate(to);
        let proof = self.instantiate(proof);
        let lty = self.sort_level(ty).at_t(span)?;
        let x = self.mk_local("x", ty, BinderInfo::Default);
        let opened = self.k.store.instantiate1(body, x);
        let motive = self.k.store.mk_lambda_fvars(&[x], opened);
        if self.check(motive).is_err() {
            return tfail(span, "motive is not type correct");
        }
        let new_target = self.k.store.instantiate1(body, to);
        let new_target = self.instantiate(new_target);
        let eq_from_to = if rev {
            let c = self.cnst(self.n.eq_symm, &[lty]);
            self.app(c, &[ty, to, from, proof])
        } else {
            proof
        };
        let g2 = self.new_goal(g.scope.clone(), new_target);
        let one = self.k.store.wk.one;
        let zero = self.k.store.level_zero();
        let prop = self.prop();
        let carg = self.cnst(self.n.congr_arg, &[lty, one]);
        let cong = self.app(carg, &[ty, prop, from, to, motive, eq_from_to]);
        let mpr = self.cnst(self.n.eq_mpr, &[zero]);
        let target = self.instantiate(g.target);
        let pf = self.app(mpr, &[target, new_target, cong, g2.term]);
        self.close(&g, pf).at_t(span)?;
        let mut side = Vec::new();
        for m in holes {
            if self.meta.is_assigned(m) {
                continue;
            }
            if self.meta.decls[m].kind == MVarKind::Instance {
                let fv = self.meta.decls[m].fvar;
                let ctx = g.scope.fvars();
                let mt = self.app(fv, &ctx);
                let ity = self.infer(mt).at_t(span)?;
                if let Some(v) = self.synth_instance(&g.scope, ity).at_t(span)? {
                    let _ = self.unify(mt, v).at_t(span)?;
                    continue;
                }
            }
            side.push(self.goal_of_mvar(m, &g.scope).at_t(span)?);
        }
        Ok((g2, side))
    }

    pub fn tac_rew(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.is_empty() {
            return tfail(t.span, "`rew` takes at least one equation");
        }
        let rev = super::core::has_option(t, "rev");
        let mut g = st.goals.remove(0);
        let mut sides = Vec::new();
        for a in args {
            let mut sc = g.scope.clone();
            let (e, ety) = self.elab_fn_arg(&mut sc, a)?;
            let (g2, side) = self.rewrite_goal(g, e, ety, rev, a.span)?;
            g = g2;
            sides.extend(side);
        }
        let snap = self.meta.snapshot();
        if !self.try_rfl_reducible(&g).at_t(t.span)? {
            self.meta.rollback(snap);
            st.goals.insert(0, g);
        }
        st.goals
            .splice(st.goals.len().min(1)..st.goals.len().min(1), sides);
        Ok(())
    }

    /// Closes `a == b` when the sides are definitionally equal.
    pub fn try_rfl_reducible(&mut self, g: &Goal) -> FR<bool> {
        let target = self.instantiate(g.target);
        if let Some((ty, a, b)) = self.match_eq(target) {
            if self.unify(a, b)? {
                let p = self.mk_refl(ty, a)?;
                self.close(g, p)?;
                return Ok(true);
            }
        }
        if self.k.store.is_const_named(target, self.n.true_) {
            let c = self.cnst(self.n.true_intro, &[]);
            self.close(g, c)?;
            return Ok(true);
        }
        let le = self.n.nat_le;
        if let Some(a) = self.match_app(target, le, 2) {
            if self.unify(a[0], a[1])? {
                let c = self.cnst(self.n.nat_le_refl, &[]);
                let p = self.app(c, &[a[0]]);
                self.close(g, p)?;
                return Ok(true);
            }
        }
        if let Some((p, q)) = self.match_iff(target) {
            if self.unify(p, q)? {
                let c = self.cnst(self.n.iff_refl, &[]);
                let pr = self.app(c, &[p]);
                self.close(g, pr)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn tac_unf(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.is_empty() {
            return tfail(t.span, "`unf` takes the names to unfold");
        }
        let mut g = st.goals.remove(0);
        for a in args {
            let path = match &a.kind {
                TermKind::Name(p) => p.clone(),
                _ => return tfail(a.span, "`unf` takes names"),
            };
            let sc = g.scope.clone();
            let n = match self.resolve_global(&sc, &path) {
                Some(n) => n,
                None => return tfail(a.span, format!("unknown name `{}`", path.joined())),
            };
            g = self.unfold_in_goal(g, n, a.span)?;
        }
        let snap = self.meta.snapshot();
        if !self.try_rfl_reducible(&g).at_t(t.span)? {
            self.meta.rollback(snap);
            st.goals.insert(0, g);
        }
        Ok(())
    }

    /// Rewrites with `n`'s equation lemmas, or δ-unfolds `n` when it has none.
    pub fn unfold_in_goal(&mut self, g: Goal, n: fol_kernel::NameId, span: Span) -> TF<Goal> {
        let (eqns, recursive) = match self.globals.info.get(&n) {
            Some(GlobalKind::Fun { eqns, recursive }) => (eqns.clone(), *recursive),
            _ => (Vec::new(), false),
        };
        let mut g = g;
        let mut progress = false;
        let once = !eqns.is_empty()
            && eqns
                .iter()
                .all(|&e| self.k.store.name_last_str(e) == Some("eq_unfold"));
        if !eqns.is_empty() {
            for _ in 0..(if once { 1 } else { 32 }) {
                let mut changed = false;
                for &eq in &eqns {
                    let (c, cty) = self.const_with_fresh_levels(eq).at_t(span)?;
                    let snap = self.meta.snapshot();
                    match self.rewrite_goal(g.clone(), c, cty, false, span) {
                        Ok((g2, side)) if side.is_empty() => {
                            g = g2;
                            changed = true;
                            progress = true;
                        }
                        _ => self.meta.rollback(snap),
                    }
                }
                if !changed {
                    break;
                }
            }
        }
        if !progress && !recursive {
            let target = self.instantiate(g.target);
            let unfolded = self.delta_const(target, n);
            if unfolded != target {
                let g2 = self.new_goal(g.scope.clone(), unfolded);
                self.close(&g, g2.term).at_t(span)?;
                g = g2;
                progress = true;
            }
        }
        if !progress {
            let shown = self.render_name(n);
            return tfail(
                span,
                format!("`unf {}` made no progress", crate::names::fol_path(&shown)),
            );
        }
        let simp = self.iota_simp(g.target).at_t(span)?;
        if simp != g.target {
            let g2 = self.new_goal(g.scope.clone(), simp);
            self.close(&g, g2.term).at_t(span)?;
            g = g2;
        }
        Ok(g)
    }

    /// Unfolds every application of the definition `n` in `e`, β-reducing.
    pub fn delta_const(&mut self, e: ExprId, n: fol_kernel::NameId) -> ExprId {
        let mut cands = Vec::new();
        self.k.store.find_expr(e, &mut |s, x| {
            if s.is_const_named(s.app_fn(x), n) {
                cands.push(x);
            }
            false
        });
        let mut map = Vec::new();
        for x in cands {
            if let Some(u) = self.unfold_head(x, Transparency::Default) {
                map.push((x, u));
            }
        }
        let r = self.k.store.replace(e, &mut |_, x, _| {
            map.iter().find(|(a, _)| *a == x).map(|p| p.1)
        });
        self.head_beta_deep(r)
    }
}
