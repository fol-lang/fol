//! The tactic registry and the core tactics that need no case analysis.

use fol_kernel::{BinderInfo, ExprId, ExprKind};

use super::{tfail, AtT, Goal, TacState, TraceEntry, TF};
use crate::engine::Engine;
use crate::meta::MVarKind;
use crate::pre::*;
use crate::scope::{LocalKind, Scope};

/// Tactic tiers, as in section 5.7 of the plan.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tier {
    Core,
    Automation,
}

/// Every tactic name the engine understands; names are looked up here, not reserved.
pub const REGISTRY: &[(&str, Tier)] = &[
    ("fix", Tier::Core),
    ("qed", Tier::Core),
    ("app", Tier::Core),
    ("rfl", Tier::Core),
    ("rew", Tier::Core),
    ("unf", Tier::Core),
    ("cas", Tier::Core),
    ("ind", Tier::Core),
    ("ctr", Tier::Core),
    ("lft", Tier::Core),
    ("rgt", Tier::Core),
    ("wit", Tier::Core),
    ("hav", Tier::Core),
    ("shw", Tier::Core),
    ("exf", Tier::Core),
    ("abs", Tier::Core),
    ("asm", Tier::Core),
    ("trv", Tier::Core),
    ("spc", Tier::Core),
    ("gen", Tier::Core),
    ("rvt", Tier::Core),
    ("spl", Tier::Core),
    ("admit", Tier::Core),
    ("aut", Tier::Automation),
    ("smp", Tier::Automation),
    ("lia", Tier::Automation),
    ("ring", Tier::Automation),
    ("bv", Tier::Automation),
    ("evl", Tier::Automation),
    ("clc", Tier::Automation),
];

pub fn is_tactic(name: &str) -> bool {
    REGISTRY.iter().any(|(n, _)| *n == name)
}

pub fn term_args(t: &Tactic) -> TF<Vec<&Term>> {
    t.args
        .iter()
        .map(|a| match &a.kind {
            TacArgKind::Term(x) => Ok(x),
            _ => tfail(a.span, format!("`{}` takes terms here", t.name.text)),
        })
        .collect()
}

pub fn name_of(t: &Term) -> Option<&str> {
    match &t.kind {
        TermKind::Name(p) if p.is_single() => Some(p.last()),
        TermKind::Hole => Some("_"),
        _ => None,
    }
}

pub fn has_option(t: &Tactic, name: &str) -> bool {
    t.options.iter().any(|o| o.name.text == name)
}

impl Engine {
    pub fn run_tactic(
        &mut self,
        st: &mut TacState,
        t: &Tactic,
        trace: &mut Vec<TraceEntry>,
    ) -> TF<()> {
        self.tick().at_t(t.span)?;
        for o in &t.options {
            let known = matches!(
                (t.name.text.as_str(), o.name.text.as_str()),
                ("rew", "rev") | ("smp", "exc")
            );
            if !known {
                return tfail(
                    o.name.span,
                    format!("`{}` has no option `{}`", t.name.text, o.name.text),
                );
            }
        }
        match t.name.text.as_str() {
            "fix" => self.tac_fix(st, t),
            "qed" => self.tac_qed(st, t),
            "app" => self.tac_app(st, t),
            "rfl" => {
                let g = st.goals.remove(0);
                self.tac_rfl(&g, t.span)
            }
            "rew" => self.tac_rew(st, t),
            "unf" => self.tac_unf(st, t),
            "cas" => self.tac_cases(st, t, false, trace),
            "ind" => self.tac_cases(st, t, true, trace),
            "ctr" => self.tac_ctor(st, t, None),
            "lft" => self.tac_ctor(st, t, Some(0)),
            "rgt" => self.tac_ctor(st, t, Some(1)),
            "wit" => self.tac_wit(st, t),
            "hav" => self.tac_hav(st, t),
            "shw" => self.tac_shw(st, t),
            "exf" => self.tac_exf(st, t),
            "abs" => {
                let g = st.goals.remove(0);
                self.tac_abs(&g, t.span)
            }
            "asm" => {
                let g = st.goals.remove(0);
                if self.try_assumption(&g).at_t(t.span)? {
                    Ok(())
                } else {
                    tfail(t.span, "no hypothesis matches the goal")
                }
            }
            "trv" => {
                let g = st.goals.remove(0);
                if self.try_trivial(&g, 3).at_t(t.span)? {
                    Ok(())
                } else {
                    tfail(t.span, "`trv` could not close the goal")
                }
            }
            "spc" => self.tac_spc(st, t),
            "gen" => self.tac_gen(st, t),
            "rvt" => self.tac_rvt(st, t),
            "spl" => self.tac_spl(st, t),
            "admit" => self.tac_admit(st, t),
            "aut" => {
                let g = st.goals.remove(0);
                self.tac_aut(g, t.span)
            }
            "smp" => self.tac_smp(st, t),
            "lia" => {
                let g = st.goals.remove(0);
                self.tac_lia(&g, t.span)
            }
            "ring" => {
                let g = st.goals.remove(0);
                self.tac_ring(&g, t.span)
            }
            "bv" => {
                let g = st.goals.remove(0);
                self.tac_bv(&g, t.span)
            }
            "evl" => {
                let g = st.goals.remove(0);
                self.tac_evl(&g, t.span)
            }
            "clc" => self.tac_clc(st, t, trace),
            other => tfail(t.name.span, format!("unknown tactic `{other}`")),
        }
    }

    /// Introduces one binder of the goal, named `name` (or after the binder).
    pub fn intro1(&mut self, g: Goal, name: Option<&str>, span: Span) -> TF<Goal> {
        let t = self.whnf_pi(g.target).at_t(span)?;
        let (bn, d, b) = match self.k.store.kind(t) {
            ExprKind::Pi(bn, _, d, b) => (bn, d, b),
            _ => {
                let shown = self.show(g.target);
                return tfail(span, format!("nothing to introduce in `{shown}`"));
            }
        };
        let nm = match name {
            Some(n) if n != "_" => n.to_string(),
            _ => {
                let base = self.k.store.name_last_str(bn).unwrap_or("h").to_string();
                if base.is_empty() || base.starts_with('_') || base == "[anonymous]" {
                    "h".to_string()
                } else {
                    base
                }
            }
        };
        let x = self.mk_local(&nm, d, BinderInfo::Default);
        let mut sc = g.scope.clone();
        sc.push(x, &nm, d, LocalKind::Hyp);
        let target = self.k.store.instantiate1(b, x);
        let g2 = self.new_goal(sc, target);
        let lam = self.k.store.mk_lambda_fvars(&[x], g2.term);
        self.close(&g, lam).at_t(span)?;
        Ok(g2)
    }

    fn tac_fix(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        let mut g = st.goals.remove(0);
        if args.is_empty() {
            loop {
                let w = self.whnf_pi(g.target).at_t(t.span)?;
                if !matches!(self.k.store.kind(w), ExprKind::Pi(..)) {
                    break;
                }
                g = self.intro1(g, None, t.span)?;
            }
        }
        for a in args {
            let n = match name_of(a) {
                Some(n) => n.to_string(),
                None => return tfail(a.span, "`fix` takes names"),
            };
            g = self.intro1(g, Some(&n), a.span)?;
        }
        st.goals.insert(0, g);
        Ok(())
    }

    fn tac_qed(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.len() != 1 {
            return tfail(t.span, "`qed` takes one term");
        }
        let g = st.goals.remove(0);
        let mut sc = g.scope.clone();
        let e = self.elab_against(&mut sc, args[0], g.target).at_t(t.span)?;
        let e = self.instantiate(e);
        let holes = self.meta.unassigned_mvars(&self.k.store, e);
        if !holes.is_empty() {
            return tfail(args[0].span, "the term given to `qed` has holes; use `app`");
        }
        self.close(&g, e).at_t(t.span)
    }

    /// Elaborates a tactic's term argument as a function to apply.
    pub fn elab_fn_arg(&mut self, sc: &mut Scope, term: &Term) -> TF<(ExprId, ExprId)> {
        match &term.kind {
            TermKind::Name(_) | TermKind::Inst { .. } => self.elab_head(sc, term).at_t(term.span),
            TermKind::App { func, args } => {
                let (f, fty) = self.elab_head(sc, func).at_t(term.span)?;
                self.apply_args(sc, f, fty, args, None, term.span, false)
                    .at_t(term.span)
            }
            _ => self.elab(sc, term, None).at_t(term.span),
        }
    }

    fn count_pis(&mut self, ty: ExprId) -> usize {
        let mut n = 0;
        let mut t = self.instantiate(ty);
        loop {
            let w = match self.whnf_pi(t) {
                Ok(w) => w,
                Err(_) => return n,
            };
            match self.k.store.kind(w) {
                ExprKind::Pi(_, _, d, b) => {
                    let x = self
                        .k
                        .store
                        .mk_local(self.k.store.anonymous(), d, BinderInfo::Default);
                    t = self.k.store.instantiate1(b, x);
                    n += 1;
                    if n > 64 {
                        return n;
                    }
                }
                _ => return n,
            }
        }
    }

    /// Applies `f : fty` to the goal with as many new arguments as needed;
    /// returns the new goals, or `None` when no argument count fits.
    pub fn try_apply(
        &mut self,
        g: &Goal,
        f: ExprId,
        fty: ExprId,
        span: Span,
    ) -> TF<Option<Vec<Goal>>> {
        let nf = self.count_pis(fty);
        let nt = self.count_pis(g.target);
        let first = nf.saturating_sub(nt);
        let mut order = vec![first];
        order.extend((0..=nf).filter(|&k| k != first));
        let ctx = g.scope.fvars();
        for k in order {
            let snap = self.meta.snapshot();
            let mut app = f;
            let mut ty = self.instantiate(fty);
            let mut slots: Vec<(usize, BinderInfo)> = Vec::new();
            let mut ok = true;
            for _ in 0..k {
                let w = self.whnf_pi(ty).at_t(span)?;
                match self.k.store.kind(w) {
                    ExprKind::Pi(_, bi, d, b) => {
                        let kind = if bi == BinderInfo::InstImplicit {
                            MVarKind::Instance
                        } else {
                            MVarKind::Natural
                        };
                        let (m, mid) = self.fresh_mvar(&ctx, d, kind);
                        app = self.app(app, &[m]);
                        ty = self.k.store.instantiate1(b, m);
                        slots.push((mid, bi));
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok || !self.unify(ty, g.target).at_t(span)? {
                self.meta.rollback(snap);
                continue;
            }
            for &(mid, bi) in &slots {
                if bi == BinderInfo::InstImplicit && !self.meta.is_assigned(mid) {
                    let fv = self.meta.decls[mid].fvar;
                    let m = self.app(fv, &ctx);
                    let ity = self.infer(m).at_t(span)?;
                    match self.synth_instance(&g.scope, ity).at_t(span)? {
                        Some(v) => {
                            let _ = self.unify(m, v).at_t(span)?;
                        }
                        None => {
                            let shown = self.show(ity);
                            return tfail(span, format!("no instance of `{shown}`"));
                        }
                    }
                }
            }
            self.close(g, app).at_t(span)?;
            let mut open = Vec::new();
            for &(mid, bi) in &slots {
                if self.meta.is_assigned(mid) {
                    continue;
                }
                open.push((self.goal_of_mvar(mid, &g.scope).at_t(span)?, bi));
            }
            let mut first = Vec::new();
            let mut later = Vec::new();
            for (i, (goal, bi)) in open.iter().enumerate() {
                let fv = self.meta.decls[goal.mvar].fvar;
                let dependent = open
                    .iter()
                    .enumerate()
                    .any(|(j, (o, _))| j != i && self.mentions(o.target, fv));
                if dependent || *bi != BinderInfo::Default {
                    later.push(goal.clone());
                } else {
                    first.push(goal.clone());
                }
            }
            first.extend(later);
            return Ok(Some(first));
        }
        Ok(None)
    }

    fn tac_app(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.len() != 1 {
            return tfail(t.span, "`app` takes one term");
        }
        let g = st.goals.remove(0);
        let mut sc = g.scope.clone();
        let (f, fty) = self.elab_fn_arg(&mut sc, args[0])?;
        match self.try_apply(&g, f, fty, t.span)? {
            Some(goals) => {
                st.goals.splice(0..0, goals);
                Ok(())
            }
            None => {
                let (sf, st_, sg) = (self.show(f), self.show(fty), self.show(g.target));
                tfail(
                    args[0].span,
                    format!("`{sf}: {st_}` does not apply to the goal `{sg}`"),
                )
            }
        }
    }

    pub fn tac_rfl(&mut self, g: &Goal, span: Span) -> TF<()> {
        let mut target = self.instantiate(g.target);
        for _ in 0..2 {
            if let Some((ty, a, b)) = self.match_eq(target) {
                if self.unify(a, b).at_t(span)? {
                    let p = self.mk_refl(ty, a).at_t(span)?;
                    return self.close(g, p).at_t(span);
                }
                let (sa, sb) = (self.show(a), self.show(b));
                return tfail(
                    span,
                    format!("`{sa}` and `{sb}` are not definitionally equal"),
                );
            }
            if let Some((p, q)) = self.match_iff(target) {
                if self.unify(p, q).at_t(span)? {
                    let c = self.cnst(self.n.iff_refl, &[]);
                    let pr = self.app(c, &[p]);
                    return self.close(g, pr).at_t(span);
                }
                return tfail(span, "the two sides of `<->` differ");
            }
            let le = self.n.nat_le;
            if let Some(a) = self.match_app(target, le, 2) {
                if self.unify(a[0], a[1]).at_t(span)? {
                    let c = self.cnst(self.n.nat_le_refl, &[]);
                    let pr = self.app(c, &[a[0]]);
                    return self.close(g, pr).at_t(span);
                }
                return tfail(span, "the two sides of `<=` differ");
            }
            let w = self.whnf(target).at_t(span)?;
            if w == target {
                break;
            }
            target = w;
        }
        let shown = self.show(g.target);
        tfail(span, format!("`rfl` needs an equation, got `{shown}`"))
    }

    fn tac_ctor(&mut self, st: &mut TacState, t: &Tactic, which: Option<usize>) -> TF<()> {
        let g = st.goals.remove(0);
        let (ind, _, _) = match self.inductive_head(g.target).at_t(t.span)? {
            Some(h) => h,
            None => {
                let shown = self.show(g.target);
                return tfail(
                    t.span,
                    format!("the goal `{shown}` is not an inductive type"),
                );
            }
        };
        let ctors = self
            .find(ind)
            .and_then(|c| c.as_inductive())
            .map(|i| i.ctors.clone())
            .unwrap_or_default();
        let candidates: Vec<_> = match which {
            Some(i) => {
                if ctors.len() != 2 {
                    return tfail(t.span, "`lft` and `rgt` need a type with two constructors");
                }
                vec![ctors[i]]
            }
            None => ctors,
        };
        for c in candidates {
            let (cc, cty) = self.const_with_fresh_levels(c).at_t(t.span)?;
            if let Some(goals) = self.try_apply(&g, cc, cty, t.span)? {
                st.goals.splice(0..0, goals);
                return Ok(());
            }
        }
        let shown = self.show(g.target);
        tfail(t.span, format!("no constructor applies to `{shown}`"))
    }

    fn tac_wit(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        let mut g = st.goals.remove(0);
        for a in args {
            let (_, levels, iargs) = match self.inductive_head(g.target).at_t(a.span)? {
                Some(h) if h.0 == self.n.exists => h,
                _ => {
                    let shown = self.show(g.target);
                    return tfail(a.span, format!("`wit` needs an `exi` goal, got `{shown}`"));
                }
            };
            let (ty, pred) = (iargs[0], iargs[1]);
            let mut sc = g.scope.clone();
            let w = self.elab_against(&mut sc, a, ty).at_t(a.span)?;
            let body = self.app(pred, &[w]);
            let body = self.head_beta(body);
            let g2 = self.new_goal(g.scope.clone(), body);
            let intro = self.cnst(self.n.exists_intro, &levels);
            let proof = self.app(intro, &[ty, pred, w, g2.term]);
            self.close(&g, proof).at_t(a.span)?;
            g = g2;
        }
        let snap = self.meta.snapshot();
        if !self.try_trivial(&g, 1).at_t(t.span)? {
            self.meta.rollback(snap);
            st.goals.insert(0, g);
        }
        Ok(())
    }

    fn tac_hav(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let arg = match t.args.as_slice() {
            [a] => a,
            _ => return tfail(t.span, "`hav` takes one declaration `h: P = t`"),
        };
        let (name, ty, value) = match &arg.kind {
            TacArgKind::Decl { name, ty, value } => {
                (name.text.clone(), ty.as_ref(), value.as_ref())
            }
            TacArgKind::Term(v) => ("this".to_string(), None, Some(v)),
            _ => return tfail(arg.span, "`hav` takes `h: P = t`"),
        };
        let g = st.goals.remove(0);
        let mut sc = g.scope.clone();
        let mut new_goals = Vec::new();
        let (v, vty) = match (ty, value) {
            (Some(ty), Some(v)) => {
                let p = self.elab_type_or_prop(&mut sc, ty).at_t(ty.span)?;
                let e = self.elab_against(&mut sc, v, p).at_t(v.span)?;
                (e, p)
            }
            (Some(ty), None) => {
                let p = self.elab_type_or_prop(&mut sc, ty).at_t(ty.span)?;
                let pg = self.new_goal(g.scope.clone(), p);
                let term = pg.term;
                new_goals.push(pg);
                (term, p)
            }
            (None, Some(v)) => self.elab(&mut sc, v, None).at_t(v.span)?,
            (None, None) => return tfail(arg.span, "`hav` needs a type or a value"),
        };
        let vty = self.instantiate(vty);
        let x = self.mk_local(&name, vty, BinderInfo::Default);
        let mut sc2 = g.scope.clone();
        sc2.push(x, &name, vty, LocalKind::Hyp);
        let g2 = self.new_goal(sc2, g.target);
        let lam = self.k.store.mk_lambda_fvars(&[x], g2.term);
        let proof = self.app(lam, &[v]);
        self.close(&g, proof).at_t(t.span)?;
        new_goals.push(g2);
        st.goals.splice(0..0, new_goals);
        Ok(())
    }

    fn tac_shw(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.len() != 1 {
            return tfail(t.span, "`shw` takes one proposition");
        }
        for i in 0..st.goals.len() {
            let snap = self.meta.snapshot();
            let g = st.goals[i].clone();
            let mut sc = g.scope.clone();
            let p = match self.elab_type_or_prop(&mut sc, args[0]) {
                Ok(p) => p,
                Err(_) => {
                    self.meta.rollback(snap);
                    continue;
                }
            };
            if self.unify(p, g.target).at_t(t.span)? {
                let p = self.instantiate(p);
                let g2 = self.new_goal(g.scope.clone(), p);
                self.close(&g, g2.term).at_t(t.span)?;
                st.goals.remove(i);
                st.goals.insert(0, g2);
                return Ok(());
            }
            self.meta.rollback(snap);
        }
        tfail(args[0].span, "no goal has this statement")
    }

    fn tac_exf(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let g = st.goals.remove(0);
        let f = self.false_prop();
        let g2 = self.new_goal(g.scope.clone(), f);
        let p = self.mk_false_elim(g.target, g2.term).at_t(t.span)?;
        self.close(&g, p).at_t(t.span)?;
        st.goals.insert(0, g2);
        Ok(())
    }

    pub fn try_assumption(&mut self, g: &Goal) -> Result<bool, crate::engine::Fail> {
        for l in g.scope.locals.iter().rev() {
            if l.kind == LocalKind::Hidden {
                continue;
            }
            let snap = self.meta.snapshot();
            if self.unify(l.ty, g.target)? {
                self.close(g, l.fvar)?;
                return Ok(true);
            }
            self.meta.rollback(snap);
        }
        Ok(false)
    }

    /// `rfl`, `true`, an assumption, conjunctions of those, or `evl`.
    pub fn try_trivial(&mut self, g: &Goal, depth: u32) -> Result<bool, crate::engine::Fail> {
        let snap = self.meta.snapshot();
        let target = self.instantiate(g.target);
        if self.k.store.is_const_named(target, self.n.true_) {
            let c = self.cnst(self.n.true_intro, &[]);
            self.close(g, c)?;
            return Ok(true);
        }
        if let Some((ty, a, b)) = self.match_eq(target) {
            if self.unify(a, b)? {
                let p = self.mk_refl(ty, a)?;
                self.close(g, p)?;
                return Ok(true);
            }
            self.meta.rollback(snap);
        }
        if self.try_assumption(g)? {
            return Ok(true);
        }
        let and = self.n.and;
        if depth > 0 {
            if let Some(ab) = self.match_app(target, and, 2) {
                let ga = self.new_goal(g.scope.clone(), ab[0]);
                let gb = self.new_goal(g.scope.clone(), ab[1]);
                let c = self.cnst(self.n.and_intro, &[]);
                let p = self.app(c, &[ab[0], ab[1], ga.term, gb.term]);
                self.close(g, p)?;
                if self.try_trivial(&ga, depth - 1)? && self.try_trivial(&gb, depth - 1)? {
                    return Ok(true);
                }
                self.meta.rollback(snap);
                return Ok(false);
            }
        }
        if !self.has_unassigned(target) && !self.k.store.has_fvar(target) {
            match self.evl_proof(target) {
                Ok(Some(p)) => {
                    self.close(g, p)?;
                    return Ok(true);
                }
                Ok(None) => {}
                Err(crate::engine::Fail::Fuel(f)) => return Err(crate::engine::Fail::Fuel(f)),
                Err(_) => {}
            }
        }
        self.meta.rollback(snap);
        Ok(false)
    }

    fn tac_spc(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        if args.len() != 1 {
            return tfail(t.span, "`spc` takes one application `h(a, ...)`");
        }
        let head_name = match &args[0].kind {
            TermKind::App { func, .. } => name_of(func).map(str::to_string),
            _ => None,
        };
        let head_name = match head_name {
            Some(n) => n,
            None => {
                return tfail(
                    args[0].span,
                    "`spc` takes a hypothesis applied to arguments",
                )
            }
        };
        let g = st.goals.remove(0);
        let pos = match g
            .scope
            .locals
            .iter()
            .rposition(|l| l.name == head_name && l.kind != LocalKind::Hidden)
        {
            Some(p) => p,
            None => return tfail(args[0].span, format!("no hypothesis `{head_name}`")),
        };
        let mut sc = g.scope.clone();
        let (v, vty) = self.elab(&mut sc, args[0], None).at_t(args[0].span)?;
        let vty = self.instantiate(vty);
        let h = g.scope.locals[pos].fvar;
        let used_later = g.scope.locals[pos + 1..]
            .iter()
            .any(|l| self.mentions(l.ty, h));
        let mut sc2 = g.scope.clone();
        if !used_later && !self.mentions(g.target, h) {
            sc2.locals.remove(pos);
        }
        let x = self.mk_local(&head_name, vty, BinderInfo::Default);
        sc2.push(x, &head_name, vty, LocalKind::Hyp);
        let g2 = self.new_goal(sc2, g.target);
        let lam = self.k.store.mk_lambda_fvars(&[x], g2.term);
        let proof = self.app(lam, &[v]);
        self.close(&g, proof).at_t(t.span)?;
        st.goals.insert(0, g2);
        Ok(())
    }

    /// True when the local `x` occurs in `e`.
    pub fn mentions(&mut self, e: ExprId, x: ExprId) -> bool {
        let e = self.instantiate(e);
        self.k.store.find_expr(e, &mut |_, y| y == x)
    }

    fn tac_gen(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let (name, value) = match t.args.as_slice() {
            [a] => match &a.kind {
                TacArgKind::Decl {
                    name,
                    value: Some(v),
                    ..
                } => (name.text.clone(), v),
                _ => return tfail(a.span, "`gen` takes `x = e`"),
            },
            _ => return tfail(t.span, "`gen` takes `x = e`"),
        };
        let g = st.goals.remove(0);
        let mut sc = g.scope.clone();
        let (v, vty) = self.elab(&mut sc, value, None).at_t(value.span)?;
        let v = self.instantiate(v);
        let vty = self.instantiate(vty);
        let body = self.abstract_term(g.target, v);
        let x = self.mk_local(&name, vty, BinderInfo::Default);
        let target = self.k.store.instantiate1(body, x);
        let mut sc2 = g.scope.clone();
        sc2.push(x, &name, vty, LocalKind::Hyp);
        let g2 = self.new_goal(sc2, target);
        let lam = self.k.store.mk_lambda_fvars(&[x], g2.term);
        let proof = self.app(lam, &[v]);
        self.close(&g, proof).at_t(t.span)?;
        st.goals.insert(0, g2);
        Ok(())
    }

    /// Replaces every occurrence of the closed-over term `v` in `e` by bound variable 0.
    pub fn abstract_term(&mut self, e: ExprId, v: ExprId) -> ExprId {
        let e = self.instantiate(e);
        let e = self.k.store.lift_loose_bvars(e, 0, 1);
        self.k
            .store
            .replace(e, &mut |s, x, off| (x == v).then(|| s.mk_bvar(off)))
    }

    fn tac_rvt(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        let mut g = st.goals.remove(0);
        for a in args.iter().rev() {
            let n = match name_of(a) {
                Some(n) => n.to_string(),
                None => return tfail(a.span, "`rvt` takes hypothesis names"),
            };
            g = self.revert(g, &n, a.span)?;
        }
        st.goals.insert(0, g);
        Ok(())
    }

    /// Moves a hypothesis and everything depending on it back into the target.
    pub fn revert(&mut self, g: Goal, name: &str, span: Span) -> TF<Goal> {
        let pos = match g
            .scope
            .locals
            .iter()
            .rposition(|l| l.name == name && l.kind != LocalKind::Hidden)
        {
            Some(p) => p,
            None => return tfail(span, format!("no hypothesis `{name}`")),
        };
        let mut moved = vec![g.scope.locals[pos].fvar];
        for l in &g.scope.locals[pos + 1..] {
            if moved.iter().any(|&m| self.mentions(l.ty, m)) {
                moved.push(l.fvar);
            }
        }
        let target = self.k.store.mk_pi_fvars(&moved, g.target);
        let mut sc2 = g.scope.clone();
        sc2.locals.retain(|l| !moved.contains(&l.fvar));
        let g2 = self.new_goal(sc2, target);
        let proof = self.app(g2.term, &moved);
        self.close(&g, proof).at_t(span)?;
        Ok(g2)
    }

    /// Closes the current goal with the tracked `Proof.admit` axiom.
    pub fn tac_admit(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        if !t.args.is_empty() {
            return tfail(t.span, "`admit` takes no arguments");
        }
        let g = st.goals.remove(0);
        let target = self.instantiate(g.target);
        let u = self.sort_level(target).at_t(t.span)?;
        let admit_name = self.k.store.name("Proof.admit");
        let c = self.k.store.mk_const(admit_name, &[u]);
        let proof = self.app(c, &[target]);
        self.close(&g, proof).at_t(t.span)
    }
}
