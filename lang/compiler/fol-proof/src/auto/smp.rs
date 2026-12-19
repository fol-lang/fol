//! `smp`: bottom-up rewriting with the `[smp]` lemma set, hypotheses, and
//! equation lemmas, producing `Eq` proofs by congruence (`congrArg`,
//! `Eq.trans`). Closed `nat` arithmetic is evaluated; the result closes the
//! goal when it is `true` or a reflexive equation.

use fol_kernel::hash::FxMap;
use fol_kernel::{BinderInfo, ExprId, ExprKind, NameId};

use super::super::tactic::core::{has_option, term_args};
use crate::engine::{Engine, GlobalKind, Transparency, FR};
use crate::pre::*;
use crate::tactic::{tfail, AtT, Goal, TacState, TF};

/// A rewrite rule: a constant or a hypothesis, with its type.
#[derive(Clone)]
struct Rule {
    head: Option<NameId>,
    term: RuleTerm,
}

#[derive(Clone, Copy)]
enum RuleTerm {
    Const(NameId),
    Local(ExprId, ExprId),
}

struct Simp<'g> {
    goal: &'g Goal,
    rules: Vec<Rule>,
    by_head: FxMap<NameId, Vec<usize>>,
    wildcard: Vec<usize>,
    cache: FxMap<ExprId, (ExprId, Option<ExprId>)>,
    rewritable_cache: FxMap<(ExprId, usize), Vec<bool>>,
}

impl Engine {
    /// The head constant of the left-hand side of an equation type, through binders.
    fn lhs_head(&mut self, ty: ExprId) -> Option<NameId> {
        let mut t = ty;
        for _ in 0..64 {
            match self.k.store.kind(t) {
                ExprKind::Pi(_, _, _, b) => t = b,
                _ => break,
            }
        }
        let (f, args) = self.k.store.app_args(t);
        if self.k.store.is_const_named(f, self.n.eq) && args.len() == 3 {
            return self.k.store.const_name(self.k.store.app_fn(args[1]));
        }
        None
    }

    fn rule_of_const(&mut self, n: NameId) -> Option<Rule> {
        let ty = self.find(n)?.ty;
        Some(Rule {
            head: self.lhs_head(ty),
            term: RuleTerm::Const(n),
        })
    }

    /// `smp [exc] a, b`: rewrite with the listed lemmas (and the `[smp]` set unless `[exc]`).
    pub fn tac_smp(&mut self, st: &mut TacState, t: &Tactic) -> TF<()> {
        let args = term_args(t)?;
        let exclusive = has_option(t, "exc");
        let g = st.goals.remove(0);
        let mut rules = Vec::new();
        if !exclusive {
            for n in self.globals.smp.clone() {
                if let Some(r) = self.rule_of_const(n) {
                    rules.push(r);
                }
            }
            for l in g.scope.locals.clone() {
                if l.kind == crate::scope::LocalKind::Hidden {
                    continue;
                }
                let ty = self.instantiate(l.ty);
                if let Some(head) = self.lhs_head(ty) {
                    rules.push(Rule {
                        head: Some(head),
                        term: RuleTerm::Local(l.fvar, ty),
                    });
                }
            }
        }
        for a in &args {
            match &a.kind {
                TermKind::Name(p) => {
                    if p.is_single() {
                        if let Some(l) = g.scope.locals.iter().rev().find(|l| l.name == p.last()) {
                            let ty = self.instantiate(l.ty);
                            rules.push(Rule {
                                head: self.lhs_head(ty),
                                term: RuleTerm::Local(l.fvar, ty),
                            });
                            continue;
                        }
                    }
                    let n = match self.resolve_global(&g.scope, p) {
                        Some(n) => n,
                        None => return tfail(a.span, format!("unknown name `{}`", p.joined())),
                    };
                    match self.globals.info.get(&n).cloned() {
                        Some(GlobalKind::Fun { eqns, .. }) => {
                            for e in eqns {
                                if let Some(r) = self.rule_of_const(e) {
                                    rules.push(r);
                                }
                            }
                        }
                        _ => match self.rule_of_const(n) {
                            Some(r) => rules.push(r),
                            None => return tfail(a.span, "not a lemma"),
                        },
                    }
                }
                _ => {
                    let mut sc = g.scope.clone();
                    let (e, ety) = self.elab_fn_arg(&mut sc, a)?;
                    let ety = self.instantiate(ety);
                    rules.push(Rule {
                        head: self.lhs_head(ety),
                        term: RuleTerm::Local(e, ety),
                    });
                }
            }
        }
        let mut by_head: FxMap<NameId, Vec<usize>> = FxMap::default();
        let mut wildcard = Vec::new();
        for (idx, r) in rules.iter().enumerate() {
            match r.head {
                Some(h) => by_head.entry(h).or_default().push(idx),
                None => wildcard.push(idx),
            }
        }
        let mut s = Simp {
            goal: &g,
            rules,
            by_head,
            wildcard,
            cache: FxMap::default(),
            rewritable_cache: FxMap::default(),
        };
        let target = self.instantiate(g.target);
        let (t2, proof) = self.simp(&mut s, target, 0).at_t(t.span)?;
        let proof = match proof {
            Some(p) => p,
            None => {
                if self.smp_finish(&g, t.span)? {
                    return Ok(());
                }
                return tfail(t.span, "`smp` made no progress");
            }
        };
        let g2 = self.new_goal(g.scope.clone(), t2);
        let zero = self.k.store.level_zero();
        let mpr = self.cnst(self.n.eq_mpr, &[zero]);
        let pf = self.app(mpr, &[target, t2, proof, g2.term]);
        self.close(&g, pf).at_t(t.span)?;
        if !self.smp_finish(&g2, t.span)? {
            st.goals.insert(0, g2);
        }
        Ok(())
    }

    /// Closes a simplified goal by `rfl`, `trv`, or `lia` when one applies.
    fn smp_finish(&mut self, g: &Goal, span: Span) -> TF<bool> {
        let snap = self.meta.snapshot();
        if self.try_rfl_reducible(g).at_t(span)? {
            return Ok(true);
        }
        self.meta.rollback(snap);
        if self.try_trivial(g, 2).at_t(span)? {
            return Ok(true);
        }
        self.meta.rollback(snap);
        match self.tac_lia(g, span) {
            Ok(()) => Ok(true),
            Err(crate::tactic::TacFlow::Fail(l))
                if matches!(l.fail, crate::engine::Fail::Fuel(_)) =>
            {
                Err(crate::tactic::TacFlow::Fail(l))
            }
            Err(_) => {
                self.meta.rollback(snap);
                Ok(false)
            }
        }
    }

    fn mk_trans(
        &mut self,
        ty: ExprId,
        a: ExprId,
        b: ExprId,
        c: ExprId,
        h1: ExprId,
        h2: ExprId,
    ) -> FR<ExprId> {
        let l = self.sort_level(ty)?;
        let t = self.cnst(self.n.eq_trans, &[l]);
        Ok(self.app(t, &[ty, a, b, c, h1, h2]))
    }

    /// `congrArg (fun x => ctx[x]) h : ctx[a] == ctx[b]`.
    fn mk_congr(
        &mut self,
        ctx: ExprId,
        aty: ExprId,
        a: ExprId,
        b: ExprId,
        h: ExprId,
    ) -> FR<ExprId> {
        let ctx_a = self.app(ctx, &[a]);
        let ctx_a = self.head_beta(ctx_a);
        let rty = self.infer(ctx_a)?;
        let la = self.sort_level(aty)?;
        let lr = self.sort_level(rty)?;
        let c = self.cnst(self.n.congr_arg, &[la, lr]);
        Ok(self.app(c, &[aty, rty, a, b, ctx, h]))
    }

    /// Which argument positions of `f` may be rewritten (explicit, non-dependent, not types).
    fn rewritable_args(&mut self, f: ExprId, nargs: usize) -> FR<Vec<bool>> {
        let mut ty = self.infer(f)?;
        let mut out = Vec::new();
        for _ in 0..nargs {
            let w = self.whnf_pi(ty)?;
            match self.k.store.kind(w) {
                ExprKind::Pi(_, bi, d, b) => {
                    let dependent = crate::render::has_bvar(&self.k.store, b, 0);
                    let dw = self.whnf(d)?;
                    let is_type = matches!(self.k.store.kind(dw), ExprKind::Sort(_));
                    out.push(!dependent && !is_type && bi != BinderInfo::InstImplicit);
                    let x = self.mk_local("_", d, BinderInfo::Default);
                    ty = self.k.store.instantiate1(b, x);
                }
                _ => {
                    out.push(false);
                }
            }
        }
        Ok(out)
    }

    fn simp(&mut self, s: &mut Simp, e: ExprId, depth: u32) -> FR<(ExprId, Option<ExprId>)> {
        self.tick()?;
        if let Some(&r) = s.cache.get(&e) {
            return Ok(r);
        }
        if depth > 64 || self.k.store.has_loose_bvars(e) {
            return Ok((e, None));
        }
        let ety = self.infer(e)?;
        let (mut cur, mut proof) = (e, None::<ExprId>);
        match self.k.store.kind(e) {
            ExprKind::App(..) => {
                let (f, args) = self.k.store.app_args(e);
                let mask = if let Some(cached) = s.rewritable_cache.get(&(f, args.len())) {
                    cached.clone()
                } else {
                    let computed = self.rewritable_args(f, args.len())?;
                    s.rewritable_cache.insert((f, args.len()), computed.clone());
                    computed
                };
                let mut new_args = args.clone();
                for i in 0..args.len() {
                    if !mask[i] {
                        continue;
                    }
                    let (a2, h) = self.simp(s, args[i], depth + 1)?;
                    let h = match h {
                        Some(h) => h,
                        None => continue,
                    };
                    let aty = self.infer(args[i])?;
                    let x = self.mk_local("x", aty, BinderInfo::Default);
                    let mut hole = new_args.clone();
                    hole[i] = x;
                    let body = self.app(f, &hole);
                    let ctx = self.k.store.mk_lambda_fvars(&[x], body);
                    let step = self.mk_congr(ctx, aty, args[i], a2, h)?;
                    new_args[i] = a2;
                    let next = self.app(f, &new_args);
                    proof = Some(match proof {
                        None => step,
                        Some(p) => self.mk_trans(ety, e, cur, next, p, step)?,
                    });
                    cur = next;
                }
            }
            ExprKind::Pi(_, _, d, b) if !crate::render::has_bvar(&self.k.store, b, 0) => {
                if self.is_prop(d)? {
                    let body = self.k.store.lower_loose_bvars(b, 1, 1);
                    if self.is_prop(body)? {
                        let prop = self.prop();
                        let (d2, hd) = self.simp(s, d, depth + 1)?;
                        if let Some(h) = hd {
                            let x = self.mk_local("x", prop, BinderInfo::Default);
                            let pi = self.k.store.mk_arrow(x, body);
                            let ctx = self.k.store.mk_lambda_fvars(&[x], pi);
                            let step = self.mk_congr(ctx, prop, d, d2, h)?;
                            let next = self.k.store.mk_arrow(d2, body);
                            proof = Some(step);
                            cur = next;
                        }
                        let (b2, hb) = self.simp(s, body, depth + 1)?;
                        if let Some(h) = hb {
                            let x = self.mk_local("x", prop, BinderInfo::Default);
                            let cur_dom = match self.k.store.kind(cur) {
                                ExprKind::Pi(_, _, dd, _) => dd,
                                _ => d,
                            };
                            let pi = self.k.store.mk_arrow(cur_dom, x);
                            let ctx = self.k.store.mk_lambda_fvars(&[x], pi);
                            let step = self.mk_congr(ctx, prop, body, b2, h)?;
                            let next = self.k.store.mk_arrow(cur_dom, b2);
                            proof = Some(match proof {
                                None => step,
                                Some(p) => self.mk_trans(ety, e, cur, next, p, step)?,
                            });
                            cur = next;
                        }
                    }
                }
            }
            _ => {}
        }
        if let Some((next, step)) = self.simp_root(s, cur)? {
            let (fin, rest) = self.simp(s, next, depth + 1)?;
            let step = match rest {
                Some(r) => self.mk_trans(ety, cur, next, fin, step, r)?,
                None => step,
            };
            proof = Some(match proof {
                None => step,
                Some(p) => self.mk_trans(ety, e, cur, fin, p, step)?,
            });
            cur = fin;
        }
        let r = (cur, proof);
        s.cache.insert(e, r);
        Ok(r)
    }

    /// One rewrite at the root of `e`: a rule instance or closed arithmetic.
    fn simp_root(&mut self, s: &mut Simp, e: ExprId) -> FR<Option<(ExprId, ExprId)>> {
        let head = self.k.store.const_name(self.k.store.app_fn(e));
        if !self.k.store.has_fvar(e) && !self.has_mvar(e) {
            let arith = [
                self.n.nat_add,
                self.n.nat_mul,
                self.n.nat_sub,
                self.n.nat_succ,
            ];
            if head.is_some_and(|h| arith.contains(&h)) {
                let ty = self.infer(e)?;
                if self.k.store.is_const_named(ty, self.n.nat) {
                    let v = self.whnf(e)?;
                    if matches!(self.k.store.kind(v), ExprKind::NatLit(_)) && v != e {
                        let p = self.mk_refl(ty, e)?;
                        return Ok(Some((v, p)));
                    }
                }
            }
        }
        let try_rule = |this: &mut Engine, term: RuleTerm| -> FR<Option<(ExprId, ExprId)>> {
            let snap = this.meta.snapshot();
            let (c, cty) = match term {
                RuleTerm::Const(n) => this.const_with_fresh_levels(n)?,
                RuleTerm::Local(x, t) => (x, t),
            };
            let opened = this.open_equation(s.goal, c, cty)?;
            let (proof, l, rhs, _, holes) = match opened {
                Some(x) => x,
                None => {
                    this.meta.rollback(snap);
                    return Ok(None);
                }
            };
            if this.unify_tr(l, e, Transparency::Reducible)? {
                let all_set = holes.iter().all(|&m| this.meta.is_assigned(m));
                let rhs = this.instantiate(rhs);
                if all_set && rhs != e {
                    let proof = this.instantiate(proof);
                    return Ok(Some((rhs, proof)));
                }
            }
            this.meta.rollback(snap);
            Ok(None)
        };
        let head_len = head
            .and_then(|h| s.by_head.get(&h))
            .map_or(0, |indices| indices.len());
        let wild_len = s.wildcard.len();
        let mut hi = 0usize;
        let mut wi = 0usize;
        while hi < head_len || wi < wild_len {
            let h_idx = if hi < head_len {
                head.and_then(|h| s.by_head.get(&h)).map(|v| v[hi])
            } else {
                None
            };
            let w_idx = if wi < wild_len {
                Some(s.wildcard[wi])
            } else {
                None
            };
            let idx = match (h_idx, w_idx) {
                (Some(a), Some(b)) if a < b => {
                    hi += 1;
                    a
                }
                (Some(_), Some(b)) => {
                    wi += 1;
                    b
                }
                (Some(a), None) => {
                    hi += 1;
                    a
                }
                (None, Some(b)) => {
                    wi += 1;
                    b
                }
                (None, None) => break,
            };
            let term = s.rules[idx].term;
            if let Some(res) = try_rule(self, term)? {
                return Ok(Some(res));
            }
        }
        Ok(None)
    }
}
