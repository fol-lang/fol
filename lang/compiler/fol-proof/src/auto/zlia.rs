//! `lia` over `big` and `int`, and over goals about reflected code.
//!
//! Every integer `t` is written as `subNatNat P N` with `P`, `N` linear `nat`
//! expressions, proved by `big::add_pair`, `big::neg_pair`, `big::mul_pair`
//! and friends; `big::le_pair` and `big::eq_pair` then turn integer
//! (in)equalities into `nat` ones the `nat` procedure refutes. `int` values
//! contribute their range fields as hypotheses; remainder, quotient, and
//! `nat_abs` atoms contribute their prelude facts. Goals mentioning the exec
//! model are unfolded, and split on every undecided condition first.

use std::collections::BTreeMap;

use fol_kernel::{BinderInfo, ConstantKind, ExprId, ExprKind};

use crate::engine::{Engine, Fail, Transparency, FR};
use crate::pre::Span;
use crate::scope::LocalKind;
use crate::tactic::{AtT, Goal, TF};

const MAX_OR_SPLITS: usize = 7;
const MAX_GOAL_SPLITS: u32 = 96;
/// How many goals can each be a premise for the one before.
const MAX_CHAINS: usize = 64;
const SPLIT_RECS: &[&str] = &["Decidable.rec", "Bool.rec", "out.rec", "opt.rec", "res.rec"];

/// `t == subNatNat p n`.
#[derive(Copy, Clone)]
struct Pair {
    p: ExprId,
    n: ExprId,
    proof: ExprId,
}

#[derive(Default)]
struct Facts {
    atomic: Vec<(ExprId, ExprId)>,
    ors: Vec<(ExprId, ExprId)>,
}

impl Engine {
    fn zc(&mut self, name: &str, levels: &[u64]) -> ExprId {
        let n = self.k.store.name(name);
        let ls: Vec<_> = levels
            .iter()
            .map(|&l| self.k.store.level_of_u64(l))
            .collect();
        self.k.store.mk_const(n, &ls)
    }

    fn zapp(&mut self, name: &str, levels: &[u64], args: &[ExprId]) -> ExprId {
        let f = self.zc(name, levels);
        self.app(f, args)
    }

    fn zl_has(&mut self, name: &str) -> bool {
        let n = self.k.store.name(name);
        self.k.env.contains(n)
    }

    fn head_name(&self, e: ExprId) -> Option<String> {
        let f = self.k.store.app_fn(e);
        self.k
            .store
            .const_name(f)
            .map(|n| self.k.store.render_name(n))
    }

    fn has_fvar(&self, e: ExprId) -> bool {
        self.k.store.has_fvar(e)
    }

    fn is_ctor_app(&self, e: ExprId) -> bool {
        if matches!(self.k.store.kind(e), ExprKind::NatLit(_)) {
            return true;
        }
        let f = self.k.store.app_fn(e);
        match self.k.store.const_name(f) {
            Some(n) => self.find(n).and_then(|i| i.as_constructor()).is_some(),
            None => false,
        }
    }

    /// True when the problem mentions integers or the exec model.
    fn zl_relevant(&mut self, hyps: &[(ExprId, ExprId)], target: ExprId) -> bool {
        let ready = self.k.store.name("Int.nat_abs_cases");
        if !self.k.env.contains(ready) {
            return false;
        }
        let widths: Vec<fol_kernel::NameId> = self.n.widths.iter().map(|(k, _)| *k).collect();
        let model: Vec<fol_kernel::NameId> = crate::reflect::model_constants()
            .iter()
            .map(String::as_str)
            .chain(["out", "opt", "res"])
            .map(|s| self.k.store.name(s))
            .collect();
        let nat_ready = self.zl_has("Nat.sub_cases");
        let mut hit = |s: &fol_kernel::Store, x: ExprId| match s.kind(x) {
            ExprKind::Const(n, _) => {
                let r = s.render_name(n);
                model.contains(&n)
                    || r.starts_with("Int")
                    || widths.contains(&n)
                    || (nat_ready && matches!(r.as_str(), "Nat.sub" | "Nat.mod" | "Nat.div"))
            }
            ExprKind::Proj(n, _, _) => widths.contains(&n),
            _ => false,
        };
        let target = self.instantiate(target);
        if self.k.store.find_expr(target, &mut hit) {
            return true;
        }
        hyps.iter().any(|&(_, t)| {
            let t = self.instantiate(t);
            self.k.store.find_expr(t, &mut hit)
        })
    }

    /// `lia` on a goal: the `nat` procedure, extended to integers and exec code.
    pub fn lia_auto(&mut self, g: &Goal, span: Span) -> TF<()> {
        let mut hyps = Vec::new();
        for l in &g.scope.locals {
            if l.kind == LocalKind::Generic {
                continue;
            }
            let ty = self.instantiate(l.ty);
            if self.is_prop(ty).unwrap_or(false) {
                hyps.push((l.fvar, ty));
            }
        }
        let target = self.instantiate(g.target);
        self.last_lia_cex = None;
        let found = if self.zl_relevant(&hyps, target) {
            let mut budget = MAX_GOAL_SPLITS;
            self.zl_goal(&hyps, target, &mut budget).at_t(span)?
        } else {
            self.lia_prove(&hyps, target, 16).at_t(span)?
        };
        match found {
            Some(p) => self.close(g, p).at_t(span),
            None => {
                let shown = self.show(g.target);
                let hint = match self.last_lia_cex.take() {
                    Some(cex) => format!("; counterexample: {cex}"),
                    None => " (it decides `nat`, `big`, and `int` (in)equalities)".to_string(),
                };
                Err(crate::tactic::TacFlow::Fail(crate::scope::Located {
                    span,
                    fail: Fail::msg(format!(
                        "`lia` found no linear certificate for `{shown}`{hint}"
                    )),
                }))
            }
        }
    }

    pub(crate) fn zl_goal_public(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        target: ExprId,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        self.zl_goal(hyps, target, budget)
    }

    // ------------------------------------------------------------------ goals

    fn zl_goal(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        target: ExprId,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        self.tick()?;
        let t = self.instantiate(target);
        if let Some(p) = self.zl_spec(hyps, t, budget)? {
            return Ok(Some(p));
        }
        let t = self.zl_norm(t)?;
        if self.k.store.is_const_named(t, self.n.true_) {
            return Ok(Some(self.cnst(self.n.true_intro, &[])));
        }
        let and = self.n.and;
        if let Some(a) = self.match_app(t, and, 2) {
            let p = self.zl_goal(hyps, a[0], budget)?;
            let q = self.zl_goal(hyps, a[1], budget)?;
            return Ok(match (p, q) {
                (Some(p), Some(q)) => {
                    let c = self.cnst(self.n.and_intro, &[]);
                    Some(self.app(c, &[a[0], a[1], p, q]))
                }
                _ => None,
            });
        }
        if let Some((p, q)) = self.match_iff(t) {
            let pq = self.zl_arrow(p, q);
            let qp = self.zl_arrow(q, p);
            let a = self.zl_goal(hyps, pq, budget)?;
            let b = self.zl_goal(hyps, qp, budget)?;
            return Ok(match (a, b) {
                (Some(a), Some(b)) => {
                    let c = self.cnst(self.n.iff_intro, &[]);
                    Some(self.app(c, &[p, q, a, b]))
                }
                _ => None,
            });
        }
        if let Some((rec, major)) = self.zl_split_point(t) {
            if *budget == 0 {
                return Ok(None);
            }
            *budget -= 1;
            return self.zl_split(hyps, t, &rec, major, budget);
        }
        if let Some(p) = self.match_not(t) {
            return self.zl_intro(hyps, p, None, budget);
        }
        if let ExprKind::Pi(_, _, d, b) = self.k.store.kind(t) {
            if !self.k.store.has_loose_bvars(b) && self.is_prop(d)? {
                return self.zl_intro(hyps, d, Some(b), budget);
            }
            return Ok(None);
        }
        if let Some((ty, a, b)) = self.match_eq(t) {
            if self.unify(a, b)? {
                return Ok(Some(self.mk_refl(ty, a)?));
            }
            if self.k.store.is_const_named(ty, self.n.bool_) {
                if let Some((p, inst)) = self.decide_parts(a) {
                    let pos = self.k.store.is_const_named(b, self.n.bool_true);
                    if pos || self.k.store.is_const_named(b, self.n.bool_false) {
                        let goal = if pos { p } else { self.mk_not(p) };
                        let lemma = if pos {
                            "decide_eq_true"
                        } else {
                            "decide_eq_false"
                        };
                        return Ok(self
                            .zl_goal(hyps, goal, budget)?
                            .map(|pr| self.zapp(lemma, &[], &[p, inst, pr])));
                    }
                }
            }
        }
        for &(h, ht) in hyps {
            if self.instantiate(ht) == t {
                return Ok(Some(h));
            }
        }
        if let Some(p) = self.zl_chain(hyps, t, budget)? {
            return Ok(Some(p));
        }
        if let Some(p) = self.zl_spec(hyps, t, budget)? {
            return Ok(Some(p));
        }
        if let Some(p) = self.zl_arith(hyps, t)? {
            return Ok(Some(p));
        }
        if *budget > 0 {
            if let Some((t2, eq)) = self.zl_unfold_loop(hyps, t)? {
                *budget -= 1;
                return Ok(match self.zl_goal(hyps, t2, budget)? {
                    Some(p) => Some(self.zl_rewrite_back(t, t2, eq.0, eq.1, eq.2, p)?),
                    None => None,
                });
            }
        }
        Ok(None)
    }

    /// True when `m` is a call of a reflected routine: its outcome is opaque.
    fn zl_is_call(&mut self, m: ExprId) -> bool {
        let f = self.k.store.app_fn(m);
        let n = match self.k.store.const_name(f) {
            Some(n) => n,
            None => return false,
        };
        let rendered = self.k.store.render_name(n);
        if crate::reflect::model_constants().contains(&rendered) {
            return false;
        }
        matches!(
            self.find(n).map(|i| i.kind.clone()),
            Some(ConstantKind::Definition { .. })
        ) && matches!(
            self.globals.info.get(&n),
            Some(crate::engine::GlobalKind::Fun { .. })
        )
    }

    /// Outcome predicates and binds over an opaque call stay folded.
    fn zl_opaque_outcome(&mut self, name: &str, args: &[ExprId]) -> bool {
        let pos = match name {
            "out.holds" | "out.reports" | "out.is_ret" | "out.is_brk" => 2,
            "out.then" | "out.catch" => 4,
            _ => return false,
        };
        match args.get(pos) {
            Some(&o) => self.zl_is_call(o),
            None => false,
        }
    }

    /// The first call of a reflected loop in `t`, rewritten once by its
    /// unfolding equation: `(t2, (call, rhs, equation proof))`.
    #[allow(clippy::type_complexity)]
    fn zl_unfold_loop(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        t: ExprId,
    ) -> FR<Option<(ExprId, (ExprId, ExprId, ExprId))>> {
        let mut cands = Vec::new();
        self.k.store.find_expr(t, &mut |s, x| {
            if matches!(s.kind(x), ExprKind::App(..)) && !s.has_loose_bvars(x) {
                cands.push(x);
            }
            false
        });
        for x in cands {
            let f = self.k.store.app_fn(x);
            let n = match self.k.store.const_name(f) {
                Some(n) => n,
                None => continue,
            };
            let has_ih = hyps.iter().any(|&(_, ht)| {
                matches!(self.k.store.kind(ht), ExprKind::Pi(..))
                    && self
                        .k
                        .store
                        .find_expr(ht, &mut |s, e| s.is_const_named(e, n))
            });
            if has_ih {
                continue;
            }
            let eqn = match self.globals.info.get(&n) {
                Some(crate::engine::GlobalKind::Fun {
                    eqns,
                    recursive: true,
                }) if eqns.len() == 1 => eqns[0],
                _ => continue,
            };
            if self.k.store.name_last_str(eqn) != Some("eq_unfold") {
                continue;
            }
            let (_, args) = self.k.store.app_args(x);
            let ty = match self.find(eqn) {
                Some(i) => i.ty,
                None => continue,
            };
            let mut ty = ty;
            for &a in &args {
                match self.k.store.kind(ty) {
                    ExprKind::Pi(_, _, _, b) => ty = self.k.store.instantiate1(b, a),
                    _ => break,
                }
            }
            let (_, lhs, rhs) = match self.match_eq(ty) {
                Some(x) => x,
                None => continue,
            };
            if lhs != x {
                continue;
            }
            let c = self.cnst(eqn, &[]);
            let proof = self.app(c, &args);
            let body = self.abstract_term(t, x);
            let t2 = self.k.store.instantiate1(body, rhs);
            return Ok(Some((t2, (x, rhs, proof))));
        }
        Ok(None)
    }

    /// A proof of `t` from a proof of `t2 = t[call := rhs]` and `call == rhs`.
    fn zl_rewrite_back(
        &mut self,
        t: ExprId,
        t2: ExprId,
        call: ExprId,
        rhs: ExprId,
        eq: ExprId,
        p: ExprId,
    ) -> FR<ExprId> {
        let cty = self.infer(call)?;
        let body = self.abstract_term(t, call);
        let z = self.mk_local("z", cty, BinderInfo::Default);
        let mb = self.k.store.instantiate1(body, z);
        let motive = self.k.store.mk_lambda_fvars(&[z], mb);
        let prop = self.prop();
        let l = self.sort_level(cty)?;
        let lu = self.k.store.level_succ(self.k.store.level_zero());
        let ca = self.cnst(self.n.congr_arg, &[l, lu]);
        let c = self.app(ca, &[cty, prop, call, rhs, motive, eq]);
        let mpr = self.cnst(self.n.eq_mpr, &[self.k.store.level_zero()]);
        Ok(self.app(mpr, &[t, t2, c, p]))
    }

    fn zl_arrow(&mut self, p: ExprId, q: ExprId) -> ExprId {
        let anon = self.k.store.anonymous();
        let q = self.k.store.lift_loose_bvars(q, 0, 1);
        self.k.store.mk_pi(anon, BinderInfo::Default, p, q)
    }

    /// Applies a hypothesis `all xs, P1 -> .. -> Pn -> C` whose `C` matches the
    /// goal, proving each `Pi` in turn.
    fn zl_chain(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        t: ExprId,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        let mut ctx: Vec<ExprId> = Vec::new();
        for &(h, ht) in hyps.iter() {
            for e in [ht, h, t] {
                let e = self.instantiate(e);
                let mut found = Vec::new();
                self.k.store.find_expr(e, &mut |s, x| {
                    if matches!(s.kind(x), ExprKind::FVar(_)) {
                        found.push(x);
                    }
                    false
                });
                for x in found {
                    let is_meta = match self.k.store.kind(x) {
                        ExprKind::FVar(id) => self.meta.mvar_of_fvar(id).is_some(),
                        _ => true,
                    };
                    if !is_meta && !ctx.contains(&x) {
                        ctx.push(x);
                    }
                }
            }
        }
        for &(h, ht) in hyps {
            let ht = self.instantiate(ht);
            if !matches!(self.k.store.kind(ht), ExprKind::Pi(..)) {
                continue;
            }
            let snap = self.meta.snapshot();
            let mut ty = ht;
            let mut proof = h;
            let mut premises = Vec::new();
            let mut ok = true;
            for _ in 0..16 {
                let w = match self.k.store.kind(ty) {
                    ExprKind::Pi(..) => ty,
                    _ => break,
                };
                if let ExprKind::Pi(_, _, d, b) = self.k.store.kind(w) {
                    if self.is_prop(d)? && !self.k.store.has_loose_bvars(b) {
                        let m = self.fresh_mvar(&ctx, d, crate::meta::MVarKind::Natural).0;
                        premises.push((m, d));
                        proof = self.app(proof, &[m]);
                        ty = self.k.store.instantiate1(b, m);
                    } else if self.is_prop(d)? {
                        ok = false;
                        break;
                    } else {
                        let m = self.fresh_mvar(&ctx, d, crate::meta::MVarKind::Natural).0;
                        proof = self.app(proof, &[m]);
                        ty = self.k.store.instantiate1(b, m);
                    }
                }
            }
            if !ok || !self.unify(ty, t)? {
                self.meta.rollback(snap);
                continue;
            }
            // A hypothesis such as `P -> P` leads back to the goal it is for.
            let here = (t, hyps.iter().map(|&(_, ty)| ty).collect());
            let depth = self.open_chains.len();
            let is_open = depth == MAX_CHAINS || self.open_chains.contains(&here);
            if is_open && !premises.is_empty() {
                self.meta.rollback(snap);
                continue;
            }
            let mut solved = true;
            for (m, d) in premises {
                let d = self.instantiate(d);
                if self.has_unassigned(d) {
                    solved = false;
                    break;
                }
                self.open_chains.push(here.clone());
                let found = self.zl_goal(hyps, d, budget);
                self.open_chains.truncate(depth);
                match found? {
                    Some(p) => {
                        if !self.unify(m, p)? {
                            solved = false;
                            break;
                        }
                    }
                    None => {
                        solved = false;
                        break;
                    }
                }
            }
            let proof = self.instantiate(proof);
            if solved && !self.has_unassigned(proof) {
                return Ok(Some(proof));
            }
            self.meta.rollback(snap);
        }
        Ok(None)
    }

    /// Modular contract application: closes `out.holds (f args) q` or
    /// `out.holds (out.then (f args) k) q` using `f::spec` without unfolding `f`.
    fn zl_spec(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        t: ExprId,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        if *budget == 0 {
            return Ok(None);
        }
        let holds_name = self.k.store.name("out.holds");
        let then_name = self.k.store.name("out.then");
        let Some(hargs) = self.match_app(t, holds_name, 4) else {
            return Ok(None);
        };
        let (u_ty, e_ty, subject, q_pred) = (hargs[0], hargs[1], hargs[2], hargs[3]);
        let (call_expr, then_k, inner_t, inner_f) =
            if let Some(targs) = self.match_app(subject, then_name, 6) {
                (targs[4], Some(targs[5]), targs[0], targs[1])
            } else {
                (subject, None, u_ty, e_ty)
            };
        let (fn_head, call_args) = self.k.store.app_args(call_expr);
        let Some(fn_name) = self.k.store.const_name(fn_head) else {
            return Ok(None);
        };
        let Some(&spec_name) = self.globals.specs.get(&fn_name) else {
            return Ok(None);
        };
        let Some(spec_ty) = self.find(spec_name).map(|i| i.ty) else {
            return Ok(None);
        };
        let snap = self.meta.snapshot();
        let mut cur_ty = spec_ty;
        let mut spec_proof = self.cnst(spec_name, &[]);
        let mut arg_idx = 0;
        let mut reqs = Vec::new();
        while let ExprKind::Pi(_, _, d, b) = self.k.store.kind(cur_ty) {
            if !self.k.store.has_loose_bvars(b) && self.is_prop(d)? {
                reqs.push(d);
                cur_ty = b;
            } else if arg_idx < call_args.len() {
                let a = call_args[arg_idx];
                arg_idx += 1;
                spec_proof = self.app(spec_proof, &[a]);
                cur_ty = self.k.store.instantiate1(b, a);
            } else {
                self.meta.rollback(snap);
                return Ok(None);
            }
        }
        let Some(spec_hargs) = self.match_app(cur_ty, holds_name, 4) else {
            self.meta.rollback(snap);
            return Ok(None);
        };
        if !self.unify(spec_hargs[2], call_expr)? {
            self.meta.rollback(snap);
            return Ok(None);
        }
        let p_pred = self.instantiate(spec_hargs[3]);
        *budget -= 1;
        for req in reqs {
            let req = self.instantiate(req);
            let Some(rp) = self.zl_goal(hyps, req, budget)? else {
                self.meta.rollback(snap);
                return Ok(None);
            };
            spec_proof = self.app(spec_proof, &[rp]);
        }
        let x = self.mk_local("res", inner_t, BinderInfo::Default);
        let p_x_app = self.app(p_pred, &[x]);
        let p_x = self.head_beta(p_x_app);
        let hx = self.mk_local("h_ens", p_x, BinderInfo::Default);
        let mut hyps2 = hyps.to_vec();
        hyps2.push((hx, p_x));
        let post_goal = match then_k {
            Some(k) => {
                let kx_app = self.app(k, &[x]);
                let kx = self.head_beta(kx_app);
                self.zapp("out.holds", &[], &[u_ty, e_ty, kx, q_pred])
            }
            None => {
                let qx_app = self.app(q_pred, &[x]);
                self.head_beta(qx_app)
            }
        };
        let Some(post_pr) = self.zl_goal(&hyps2, post_goal, budget)? else {
            self.meta.rollback(snap);
            return Ok(None);
        };
        let imp = self.k.store.mk_lambda_fvars(&[x, hx], post_pr);
        let combined = match then_k {
            Some(k) => self.zapp(
                "out.holds_then",
                &[],
                &[
                    inner_t, inner_f, u_ty, e_ty, call_expr, p_pred, k, q_pred, spec_proof, imp,
                ],
            ),
            None => self.zapp(
                "out.holds_mono",
                &[],
                &[u_ty, e_ty, call_expr, p_pred, q_pred, spec_proof, imp],
            ),
        };
        Ok(Some(combined))
    }

    /// Proves `d -> body` (`body` is `False` when `None`).
    fn zl_intro(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        d: ExprId,
        body: Option<ExprId>,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        let h = self.mk_local("h", d, BinderInfo::Default);
        let mut hs = hyps.to_vec();
        hs.push((h, d));
        let b = match body {
            Some(b) => b,
            None => self.false_prop(),
        };
        Ok(self
            .zl_goal(&hs, b, budget)?
            .map(|p| self.k.store.mk_lambda_fvars(&[h], p)))
    }

    /// Unfolds the exec model, β-reduces, reduces projections and recursors on
    /// constructors, and evaluates closed conditions.
    pub fn zl_norm(&mut self, e: ExprId) -> FR<ExprId> {
        let mut memo = fol_kernel::hash::FxMap::default();
        self.zl_norm_memo(e, &mut memo)
    }

    fn zl_norm_memo(
        &mut self,
        e: ExprId,
        memo: &mut fol_kernel::hash::FxMap<ExprId, ExprId>,
    ) -> FR<ExprId> {
        if let Some(&cached) = memo.get(&e) {
            return Ok(cached);
        }
        let res = self.zl_norm_step(e, memo)?;
        memo.insert(e, res);
        Ok(res)
    }

    fn zl_norm_step(
        &mut self,
        e: ExprId,
        memo: &mut fol_kernel::hash::FxMap<ExprId, ExprId>,
    ) -> FR<ExprId> {
        self.tick()?;
        match self.k.store.kind(e) {
            ExprKind::App(..) => {}
            ExprKind::Proj(s, i, x) => {
                let x2 = self.zl_norm_memo(x, memo)?;
                if self.is_ctor_app(x2) {
                    let (f, args) = self.k.store.app_args(x2);
                    let np = self
                        .k
                        .store
                        .const_name(f)
                        .and_then(|c| self.find(c))
                        .and_then(|c| c.as_constructor())
                        .map(|c| c.num_params as usize)
                        .unwrap_or(0);
                    if let Some(&v) = args.get(np + i as usize) {
                        return self.zl_norm_memo(v, memo);
                    }
                }
                return Ok(if x2 == x {
                    e
                } else {
                    self.k.store.mk_proj(s, i, x2)
                });
            }
            ExprKind::Lam(n, bi, d, b) | ExprKind::Pi(n, bi, d, b) => {
                let is_pi = matches!(self.k.store.kind(e), ExprKind::Pi(..));
                let d2 = self.zl_norm_memo(d, memo)?;
                let b2 = self.zl_norm_memo(b, memo)?;
                if d2 == d && b2 == b {
                    return Ok(e);
                }
                return Ok(if is_pi {
                    self.k.store.mk_pi(n, bi, d2, b2)
                } else {
                    self.k.store.mk_lambda(n, bi, d2, b2)
                });
            }
            _ => return Ok(e),
        }
        let (f, args) = self.k.store.app_args(e);
        if let ExprKind::Lam(..) = self.k.store.kind(f) {
            let r = self.head_beta(e);
            return self.zl_norm_memo(r, memo);
        }
        let mut nargs = Vec::with_capacity(args.len());
        for &a in &args {
            nargs.push(self.zl_norm_memo(a, memo)?);
        }
        let e2 = self.app(f, &nargs);
        let name = match self.k.store.const_name(f) {
            Some(n) => n,
            None => return Ok(e2),
        };
        let rendered = self.k.store.render_name(name);
        let is_type_inv = self.globals.type_invariants.values().any(|&v| v == name);
        let is_known_decide =
            name == self.n.decide && nargs.len() == 2 && self.is_ctor_app(nargs[1]);
        if is_type_inv
            || is_known_decide
            || (crate::reflect::model_constants().contains(&rendered)
                && !self.zl_opaque_outcome(&rendered, &nargs))
        {
            if let Some(u) = self.unfold_head(e2, Transparency::Default) {
                return self.zl_norm_memo(u, memo);
            }
        }
        let major = match self.find(name).map(|i| i.kind.clone()) {
            Some(ConstantKind::Recursor(r)) => r.major_idx(),
            _ => return Ok(e2),
        };
        if major >= nargs.len() {
            return Ok(e2);
        }
        let mut m = nargs[major];
        if !self.is_ctor_app(m) && !self.has_fvar(m) && !self.k.store.has_loose_bvars(m) {
            let w = self.whnf(m)?;
            if self.is_ctor_app(w) {
                m = w;
            }
        }
        if !self.is_ctor_app(m) {
            return Ok(e2);
        }
        nargs[major] = m;
        let e3 = self.app(f, &nargs);
        let r = self.whnf_core(e3)?;
        if r == e3 {
            return Ok(e3);
        }
        self.zl_norm_memo(r, memo)
    }

    /// A recursor (of the split set) in `t` stuck on an open major premise,
    /// innermost first, so every condition split on is about decided values.
    fn zl_split_point(&mut self, t: ExprId) -> Option<(String, ExprId)> {
        let mut cur = self.zl_split_candidates(t).into_iter().next()?;
        for _ in 0..64 {
            let m = cur.1;
            let mut inner = self.zl_split_candidates(m).into_iter().find(|c| c.1 != m);
            if inner.is_none() {
                if let Ok(ty) = self.infer(m) {
                    inner = self.zl_split_candidates(ty).into_iter().next();
                }
            }
            match inner {
                Some(c) => cur = c,
                None => return Some(cur),
            }
        }
        Some(cur)
    }

    fn zl_split_candidates(&mut self, t: ExprId) -> Vec<(String, ExprId)> {
        let mut out = Vec::new();
        let mut cands = Vec::new();
        self.k.store.find_expr(t, &mut |s, x| {
            if matches!(s.kind(x), ExprKind::App(..)) && !s.has_loose_bvars(x) {
                cands.push(x);
            }
            false
        });
        for x in cands {
            let h = match self.head_name(x) {
                Some(h) => h,
                None => continue,
            };
            if !SPLIT_RECS.contains(&h.as_str()) {
                continue;
            }
            let f = self.k.store.app_fn(x);
            let n = match self.k.store.const_name(f) {
                Some(n) => n,
                None => continue,
            };
            let idx = match self.find(n).map(|i| i.kind.clone()) {
                Some(ConstantKind::Recursor(r)) => r.major_idx(),
                _ => continue,
            };
            let (_, args) = self.k.store.app_args(x);
            if let Some(&m) = args.get(idx) {
                let (h, m) = if h == "Bool.rec" {
                    if let Some((_, inst)) = self.decide_parts(m) {
                        ("Decidable.rec".to_string(), inst)
                    } else {
                        (h, m)
                    }
                } else {
                    (h, m)
                };
                if !self.is_ctor_app(m)
                    && !self.zl_is_call(m)
                    && !out.iter().any(|c: &(String, ExprId)| c.1 == m)
                {
                    out.push((h, m));
                }
            }
        }
        out
    }

    /// Case analysis on `major`, one branch per constructor.
    fn zl_split(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        t: ExprId,
        _rec: &str,
        major: ExprId,
        budget: &mut u32,
    ) -> FR<Option<ExprId>> {
        let mty = self.infer(major)?;
        let (ind, ilevels, iargs) = match self.inductive_head(mty)? {
            Some(h) => h,
            None => return Ok(None),
        };
        let np = match self.find(ind).and_then(|c| c.as_inductive()) {
            Some(i) if i.num_indices == 0 => i.num_params as usize,
            _ => return Ok(None),
        };
        let params = iargs[..np].to_vec();
        let body = self.abstract_term(t, major);
        let x = self.mk_local("x", mty, BinderInfo::Default);
        let motive_body = self.k.store.instantiate1(body, x);
        let motive = self.k.store.mk_lambda_fvars(&[x], motive_body);
        let zero = self.k.store.level_zero();
        let shape = self.rec_shape(ind, &ilevels, &params, motive, zero)?;
        let mut minors = Vec::new();
        for (_, nf, minor_ty) in shape.minors.clone() {
            let names = vec!["h".to_string(); nf];
            let (locals, bty) = self.open_pis(minor_ty, nf, &names)?;
            let bty = self.head_beta(bty);
            let mut hs = hyps.to_vec();
            for &l in &locals {
                let lt = self.local_type(l).unwrap_or(l);
                if self.is_prop(lt)? {
                    hs.push((l, lt));
                }
            }
            match self.zl_goal(&hs, bty, budget)? {
                Some(p) => minors.push(self.k.store.mk_lambda_fvars(&locals, p)),
                None => return Ok(None),
            }
        }
        let head = self.app(shape.head, &minors);
        Ok(Some(self.app(head, &[major])))
    }

    // ------------------------------------------------------------------ arithmetic

    fn zl_arith(&mut self, hyps: &[(ExprId, ExprId)], t: ExprId) -> FR<Option<ExprId>> {
        let f = self.false_prop();
        if t == f {
            return self.zl_refute(hyps);
        }
        if let Some(inst) = self.decide_inst(t, 16)? {
            let nt = self.mk_not(t);
            let hn = self.mk_local("hn", nt, BinderInfo::Default);
            let mut hs = hyps.to_vec();
            hs.push((hn, nt));
            let p = match self.zl_refute(&hs)? {
                Some(p) => p,
                None => return Ok(None),
            };
            let fe = self.mk_false_elim(t, p)?;
            let on_false = self.k.store.mk_lambda_fvars(&[hn], fe);
            let hp = self.mk_local("hp", t, BinderInfo::Default);
            let on_true = self.k.store.mk_lambda_fvars(&[hp], hp);
            let d = self.zapp("Decidable", &[], &[t]);
            let w = self.mk_local("_", d, BinderInfo::Default);
            let motive = self.k.store.mk_lambda_fvars(&[w], t);
            return Ok(Some(self.zapp(
                "Decidable.rec",
                &[0],
                &[t, motive, on_false, on_true, inst],
            )));
        }
        match self.zl_refute(hyps)? {
            Some(p) => Ok(Some(self.mk_false_elim(t, p)?)),
            None => Ok(None),
        }
    }

    fn zl_expand(&mut self, h: ExprId, ty: ExprId, out: &mut Facts, depth: u32) -> FR<()> {
        if depth == 0 {
            return Ok(());
        }
        let ty = self.instantiate(ty);
        let ty = self.zl_norm(ty)?;
        let (and, or) = (self.n.and, self.n.or);
        if let Some(a) = self.match_app(ty, and, 2) {
            let l = self.zapp("And.left", &[], &[a[0], a[1], h]);
            let r = self.zapp("And.right", &[], &[a[0], a[1], h]);
            self.zl_expand(l, a[0], out, depth - 1)?;
            return self.zl_expand(r, a[1], out, depth - 1);
        }
        if self.match_app(ty, or, 2).is_some() {
            out.ors.push((h, ty));
            return Ok(());
        }
        if let Some((bt, a, b)) = self.match_eq(ty) {
            if self.k.store.is_const_named(bt, self.n.bool_) {
                let a_true = self.k.store.is_const_named(a, self.n.bool_true);
                let a_false = self.k.store.is_const_named(a, self.n.bool_false);
                let b_true = self.k.store.is_const_named(b, self.n.bool_true);
                let b_false = self.k.store.is_const_named(b, self.n.bool_false);
                if (a_true && b_false) || (a_false && b_true) {
                    let f = self.false_prop();
                    let nc = self.zapp("Bool.noConfusion", &[0], &[f, a, b, h]);
                    out.atomic.push((nc, f));
                    return Ok(());
                }
                if let Some((p, inst)) = self.decide_parts(a) {
                    if self.k.store.is_const_named(b, self.n.bool_true) {
                        let pr = self.zapp("of_decide_eq_true", &[], &[p, inst, h]);
                        return self.zl_expand(pr, p, out, depth - 1);
                    }
                    if self.k.store.is_const_named(b, self.n.bool_false) {
                        let pr = self.zapp("of_decide_eq_false", &[], &[p, inst, h]);
                        let np = self.mk_not(p);
                        return self.zl_expand(pr, np, out, depth - 1);
                    }
                }
            }
            if let Some(k) = self
                .k
                .store
                .const_name(bt)
                .filter(|&k| self.n.width(k).is_some())
            {
                let x = self.mk_local("x", bt, BinderInfo::Default);
                let px = self.k.store.mk_proj(k, 0, x);
                let f = self.k.store.mk_lambda_fvars(&[x], px);
                let it = self.int_ty();
                let pr = self.zapp("congrArg", &[1, 1], &[bt, it, a, b, f, h]);
                let va = self.k.store.mk_proj(k, 0, a);
                let vb = self.k.store.mk_proj(k, 0, b);
                let eq = self.mk_eq(it, va, vb)?;
                return self.zl_expand(pr, eq, out, depth - 1);
            }
        }
        if let Some(p) = self.match_not(ty) {
            let p = self.zl_norm(p)?;
            if let Some((bt, a, b)) = self.match_eq(p) {
                if self.k.store.is_const_named(bt, self.n.bool_)
                    && self.k.store.is_const_named(b, self.n.bool_true)
                {
                    if let Some((q, inst)) = self.decide_parts(a) {
                        let hq = self.mk_local("x", q, BinderInfo::Default);
                        let e = self.zapp("decide_eq_true", &[], &[q, inst, hq]);
                        let body = self.app(h, &[e]);
                        let pr = self.k.store.mk_lambda_fvars(&[hq], body);
                        let nq = self.mk_not(q);
                        return self.zl_expand(pr, nq, out, depth - 1);
                    }
                }
            }
            if let Some(a) = self.match_app(p, or, 2) {
                for (k, ctor) in ["Or.inl", "Or.inr"].iter().enumerate() {
                    let x = self.mk_local("x", a[k], BinderInfo::Default);
                    let inj = self.zapp(ctor, &[], &[a[0], a[1], x]);
                    let body = self.app(h, &[inj]);
                    let pr = self.k.store.mk_lambda_fvars(&[x], body);
                    let np = self.mk_not(a[k]);
                    self.zl_expand(pr, np, out, depth - 1)?;
                }
                return Ok(());
            }
            if let Some(a) = self.match_app(p, and, 2) {
                if let Some(inst) = self.decide_inst(a[0], 8)? {
                    let (na, nb) = (self.mk_not(a[0]), self.mk_not(a[1]));
                    let goal = self.mk_or(na, nb);
                    let hna = self.mk_local("x", na, BinderInfo::Default);
                    let inl = self.zapp("Or.inl", &[], &[na, nb, hna]);
                    let on_false = self.k.store.mk_lambda_fvars(&[hna], inl);
                    let hpa = self.mk_local("x", a[0], BinderInfo::Default);
                    let hpb = self.mk_local("y", a[1], BinderInfo::Default);
                    let both = self.zapp("And.intro", &[], &[a[0], a[1], hpa, hpb]);
                    let contra = self.app(h, &[both]);
                    let lb = self.k.store.mk_lambda_fvars(&[hpb], contra);
                    let inr = self.zapp("Or.inr", &[], &[na, nb, lb]);
                    let on_true = self.k.store.mk_lambda_fvars(&[hpa], inr);
                    let d = self.zapp("Decidable", &[], &[a[0]]);
                    let w = self.mk_local("_", d, BinderInfo::Default);
                    let motive = self.k.store.mk_lambda_fvars(&[w], goal);
                    let pr = self.zapp(
                        "Decidable.rec",
                        &[0],
                        &[a[0], motive, on_false, on_true, inst],
                    );
                    out.ors.push((pr, goal));
                }
                return Ok(());
            }
            let np = self.mk_not(p);
            out.atomic.push((h, np));
            return Ok(());
        }
        out.atomic.push((h, ty));
        Ok(())
    }

    fn decide_parts(&mut self, b: ExprId) -> Option<(ExprId, ExprId)> {
        let (f, args) = self.k.store.app_args(b);
        (self.k.store.is_const_named(f, self.n.decide) && args.len() == 2)
            .then(|| (args[0], args[1]))
    }

    /// A proof of `False` from the hypotheses.
    fn zl_refute(&mut self, hyps: &[(ExprId, ExprId)]) -> FR<Option<ExprId>> {
        let mut facts = Facts::default();
        for &(h, t) in hyps {
            self.zl_expand(h, t, &mut facts, 12)?;
        }
        let extra = self.zl_atom_facts(&facts)?;
        for (h, t) in extra {
            self.zl_expand(h, t, &mut facts, 12)?;
        }
        let Facts { atomic, ors } = facts;
        let ors = if ors.len() > MAX_OR_SPLITS {
            ors[..MAX_OR_SPLITS].to_vec()
        } else {
            ors
        };
        self.zl_cases(atomic, &ors)
    }

    fn zl_cases(
        &mut self,
        atomic: Vec<(ExprId, ExprId)>,
        ors: &[(ExprId, ExprId)],
    ) -> FR<Option<ExprId>> {
        self.tick()?;
        let ((h, t), rest) = match ors.split_first() {
            Some(x) => (*x.0, x.1),
            None => return self.zl_leaf(&atomic),
        };
        let or = self.n.or;
        let a = match self.match_app(t, or, 2) {
            Some(a) => a,
            None => return self.zl_cases(atomic, rest),
        };
        let mut branches = Vec::new();
        for &side in &a {
            let x = self.mk_local("hc", side, BinderInfo::Default);
            let mut facts = Facts {
                atomic: atomic.clone(),
                ors: Vec::new(),
            };
            self.zl_expand(x, side, &mut facts, 12)?;
            let mut more = rest.to_vec();
            more.extend(facts.ors);
            if more.len() > MAX_OR_SPLITS {
                more.truncate(MAX_OR_SPLITS);
            }
            match self.zl_cases(facts.atomic, &more)? {
                Some(p) => branches.push(self.k.store.mk_lambda_fvars(&[x], p)),
                None => return Ok(None),
            }
        }
        let f = self.false_prop();
        Ok(Some(self.zapp(
            "Or.elim",
            &[],
            &[a[0], a[1], f, h, branches[0], branches[1]],
        )))
    }

    /// Range, remainder, and absolute-value facts for the atoms of `facts`.
    fn zl_atom_facts(&mut self, facts: &Facts) -> FR<Vec<(ExprId, ExprId)>> {
        let mut terms: Vec<ExprId> = Vec::new();
        for &(_, t) in facts.atomic.iter().chain(facts.ors.iter()) {
            terms.push(t);
        }
        let mut out = Vec::new();
        let mut seen: Vec<ExprId> = Vec::new();
        let mut i = 0;
        while i < terms.len() && out.len() < 64 {
            let t = terms[i];
            i += 1;
            let mut subs = Vec::new();
            self.k.store.find_expr(t, &mut |s, x| {
                if !s.has_loose_bvars(x) {
                    subs.push(x);
                }
                false
            });
            for x in subs {
                if seen.contains(&x) {
                    continue;
                }
                if let ExprKind::Proj(s, 0, v) = self.k.store.kind(x) {
                    if let (Some(w), true) = (self.n.width(s), self.has_fvar(v)) {
                        seen.push(x);
                        let (lo, hi) = self.width_bounds(&w);
                        let t1 = self.zapp("Int.le", &[], &[lo, x]);
                        let t2 = self.zapp("Int.le", &[], &[x, hi]);
                        out.push((self.k.store.mk_proj(s, 1, v), t1));
                        out.push((self.k.store.mk_proj(s, 2, v), t2));
                    }
                    continue;
                }
                let h = self.head_name(x);
                let (_, args) = self.k.store.app_args(x);
                match (h.as_deref(), args.as_slice()) {
                    (Some("Int.tmod"), [a, b]) | (Some("Int.tdiv"), [a, b])
                        if self.has_fvar(x) && self.zl_has("Int.tmod_sign") =>
                    {
                        let (a, b) = (*a, *b);
                        let key = self.zapp("Int.tmod", &[], &[a, b]);
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        seen.push(x);
                        let def = self.zapp("Int.tmod_def", &[], &[a, b]);
                        let def_t = self.infer(def)?;
                        out.push((def, def_t));
                        terms.push(def_t);
                        if let Some(ha) = self.zl_nonneg(a, facts)? {
                            let nn = self.zapp("Int.tmod_nonneg", &[], &[a, b, ha]);
                            let nn_t = self.infer(nn)?;
                            out.push((nn, nn_t));
                            if let (Some(hb), true) = (
                                self.zl_pos(b, facts)?,
                                self.zl_has("Int.tmod_lt_of_nonneg_pos"),
                            ) {
                                let lt =
                                    self.zapp("Int.tmod_lt_of_nonneg_pos", &[], &[a, b, ha, hb]);
                                let lt_t = self.infer(lt)?;
                                out.push((lt, lt_t));
                            } else if let Some(nz) = self.zl_nonzero(b, facts)? {
                                let lt = self.zapp("Int.tmod_lt", &[], &[a, b, nz]);
                                let lt_t = self.infer(lt)?;
                                terms.push(lt_t);
                                out.push((lt, lt_t));
                            }
                        } else {
                            let sign = self.zapp("Int.tmod_sign", &[], &[a, b]);
                            let sign_t = self.infer(sign)?;
                            out.push((sign, sign_t));
                            if let Some(nz) = self.zl_nonzero(b, facts)? {
                                let lt = self.zapp("Int.tmod_lt", &[], &[a, b, nz]);
                                let lt_t = self.infer(lt)?;
                                terms.push(lt_t);
                                out.push((lt, lt_t));
                            }
                        }
                    }
                    (Some("Int.nat_abs"), [a]) if self.has_fvar(*a) => {
                        seen.push(x);
                        if let Some(ha) = self.zl_nonneg(*a, facts)? {
                            let c = self.zapp("Int.nat_abs_nonneg", &[], &[*a, ha]);
                            let ct = self.infer(c)?;
                            out.push((c, ct));
                        } else {
                            let c = self.zapp("Int.nat_abs_cases", &[], &[*a]);
                            let ct = self.infer(c)?;
                            out.push((c, ct));
                        }
                    }
                    (Some("Nat.sub"), [a, b])
                        if self.has_fvar(x) && self.zl_has("Nat.sub_cases") =>
                    {
                        seen.push(x);
                        let c = self.zapp("Nat.sub_cases", &[], &[*a, *b]);
                        let ct = self.infer(c)?;
                        out.push((c, ct));
                    }
                    (Some("Nat.mod"), [a, b]) | (Some("Nat.div"), [a, b])
                        if self.has_fvar(x) && self.zl_has("Nat.mod_lt_of_ne") =>
                    {
                        let (a, b) = (*a, *b);
                        let key = self.zapp("Nat.mod", &[], &[a, b]);
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        seen.push(x);
                        let def = self.zapp("Nat.div_add_mod", &[], &[a, b]);
                        let def_t = self.infer(def)?;
                        terms.push(def_t);
                        out.push((def, def_t));
                        if let Some(nz) = self.zl_nat_nonzero(b, facts)? {
                            let lt = self.zapp("Nat.mod_lt_of_ne", &[], &[a, b, nz]);
                            let lt_t = self.infer(lt)?;
                            out.push((lt, lt_t));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }

    /// A proof of `b != 0` on `nat`: by evaluation when `b` is closed, else a hypothesis.
    fn zl_nat_nonzero(&mut self, b: ExprId, facts: &Facts) -> FR<Option<ExprId>> {
        let zero = self.zl_nat_lit(0);
        let nt = self.nat_ty();
        let eq = self.mk_eq(nt, b, zero)?;
        let ne = self.mk_not(eq);
        if !self.has_fvar(b) {
            return Ok(self.evl_proof(ne).ok().flatten());
        }
        for &(h, t) in &facts.atomic {
            if let Some(p) = self.match_not(t) {
                if let Some((ty, x, y)) = self.match_eq(p) {
                    let zero_y = matches!(self.k.store.kind(y), ExprKind::NatLit(n) if self.k.store.nat(n).is_zero())
                        || self.k.store.is_const_named(y, self.n.nat_zero);
                    if self.k.store.is_const_named(ty, self.n.nat) && x == b && zero_y {
                        return Ok(Some(h));
                    }
                }
            }
        }
        Ok(None)
    }

    /// A proof of `0 <= a`: closed non-negative literal, `Int.ofNat`, or direct hypothesis.
    fn zl_nonneg(&mut self, a: ExprId, facts: &Facts) -> FR<Option<ExprId>> {
        if !self.has_fvar(a) {
            if self.zl_closed_value(a).is_some_and(|v| v >= 0) {
                let zero = self.zl_int_lit(0);
                let goal = self.zapp("Int.le", &[], &[zero, a]);
                return Ok(self.evl_proof(goal).ok().flatten());
            }
            return Ok(None);
        }
        if self.head_name(a).as_deref() == Some("Int.ofNat") {
            let (_, args) = self.k.store.app_args(a);
            if args.len() == 1 {
                return Ok(Some(self.zapp("Int.nonneg_of_nat", &[], &[args[0]])));
            }
        }
        let has_pos_helper = self.zl_has("Int.nonneg_of_pos");
        for &(h, t) in &facts.atomic {
            let hname = self.head_name(t);
            let (_, args) = self.k.store.app_args(t);
            match (hname.as_deref(), args.as_slice()) {
                (Some("Int.le"), [lo, hi]) if *hi == a => {
                    if self.zl_closed_value(*lo) == Some(0) {
                        return Ok(Some(h));
                    }
                }
                (Some("Int.lt"), [lo, hi]) if *hi == a && has_pos_helper => {
                    if self.zl_closed_value(*lo) == Some(0) {
                        return Ok(Some(self.zapp("Int.nonneg_of_pos", &[], &[a, h])));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// A proof of `0 < b`: closed positive literal or direct hypothesis (`0 < b` or `1 <= b`).
    fn zl_pos(&mut self, b: ExprId, facts: &Facts) -> FR<Option<ExprId>> {
        if !self.has_fvar(b) {
            if self.zl_closed_value(b).is_some_and(|v| v > 0) {
                let zero = self.zl_int_lit(0);
                let goal = self.zapp("Int.lt", &[], &[zero, b]);
                return Ok(self.evl_proof(goal).ok().flatten());
            }
            return Ok(None);
        }
        let has_one_le = self.zl_has("Int.pos_of_one_le");
        for &(h, t) in &facts.atomic {
            let hname = self.head_name(t);
            let (_, args) = self.k.store.app_args(t);
            match (hname.as_deref(), args.as_slice()) {
                (Some("Int.lt"), [lo, hi]) if *hi == b => {
                    if self.zl_closed_value(*lo) == Some(0) {
                        return Ok(Some(h));
                    }
                }
                (Some("Int.le"), [lo, hi]) if *hi == b && has_one_le => {
                    if self.zl_closed_value(*lo) == Some(1) {
                        return Ok(Some(self.zapp("Int.pos_of_one_le", &[], &[b, h])));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// A proof of `b != 0`: by evaluation when `b` is closed, else a hypothesis.
    fn zl_nonzero(&mut self, b: ExprId, facts: &Facts) -> FR<Option<ExprId>> {
        let zero = self.zl_int_lit(0);
        let it = self.int_ty();
        let eq = self.mk_eq(it, b, zero)?;
        let ne = self.mk_not(eq);
        if !self.has_fvar(b) {
            return match self.evl_proof(ne) {
                Ok(p) => Ok(p),
                Err(_) => Ok(None),
            };
        }
        for &(h, t) in &facts.atomic {
            if let Some(p) = self.match_not(t) {
                if let Some((_, x, y)) = self.match_eq(p) {
                    let yz = self.zl_closed_value(y) == Some(0);
                    if x == b && yz {
                        return Ok(Some(h));
                    }
                }
            }
        }
        Ok(None)
    }

    fn zl_int_lit(&mut self, v: i128) -> ExprId {
        let n = fol_kernel::Nat::parse_decimal(&v.unsigned_abs().to_string())
            .unwrap_or_else(fol_kernel::Nat::zero);
        let lit = self.k.store.mk_nat_lit(n);
        let o = self.zapp("Int.ofNat", &[], &[lit]);
        if v < 0 {
            self.zapp("Int.neg", &[], &[o])
        } else {
            o
        }
    }

    /// The value of a closed integer term.
    fn zl_closed_value(&mut self, t: ExprId) -> Option<i128> {
        if self.has_fvar(t) || self.k.store.has_loose_bvars(t) {
            return None;
        }
        let w = self.whnf(t).ok()?;
        let (f, args) = self.k.store.app_args(w);
        let nat = |e: &mut Engine, x: ExprId| -> Option<i128> {
            let w = e.whnf(x).ok()?;
            match e.k.store.kind(w) {
                ExprKind::NatLit(n) => e.k.store.nat(n).to_string().parse().ok(),
                _ if e.k.store.is_const_named(w, e.n.nat_zero) => Some(0),
                _ => None,
            }
        };
        if self.k.store.is_const_named(f, self.n.int_of_nat) && args.len() == 1 {
            return nat(self, args[0]);
        }
        if self.k.store.is_const_named(f, self.n.int_neg_succ) && args.len() == 1 {
            return nat(self, args[0]).map(|m| -m - 1);
        }
        None
    }

    fn zl_nat_lit(&mut self, v: u128) -> ExprId {
        let n =
            fol_kernel::Nat::parse_decimal(&v.to_string()).unwrap_or_else(fol_kernel::Nat::zero);
        self.k.store.mk_nat_lit(n)
    }

    fn nat_add(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let c = self.cnst(self.n.nat_add, &[]);
        self.app(c, &[a, b])
    }

    fn nat_mul(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let c = self.cnst(self.n.nat_mul, &[]);
        self.app(c, &[a, b])
    }

    fn snn(&mut self, p: ExprId, n: ExprId) -> ExprId {
        self.zapp("Int.subNatNat", &[], &[p, n])
    }

    fn eq_trans(&mut self, a: ExprId, b: ExprId, c: ExprId, h1: ExprId, h2: ExprId) -> ExprId {
        let it = self.int_ty();
        self.zapp("Eq.trans", &[1], &[it, a, b, c, h1, h2])
    }

    /// `f a == f b` from `a == b` for `f : big -> big`.
    fn cong1(&mut self, f: ExprId, a: ExprId, b: ExprId, h: ExprId) -> ExprId {
        let it = self.int_ty();
        self.zapp("congrArg", &[1, 1], &[it, it, a, b, f, h])
    }

    /// `f a c == f b d` from `a == b` and `c == d` for binary `f` on `big`.
    #[allow(clippy::too_many_arguments)]
    fn cong2(
        &mut self,
        f: ExprId,
        out: ExprId,
        a: ExprId,
        b: ExprId,
        c: ExprId,
        d: ExprId,
        h1: ExprId,
        h2: ExprId,
    ) -> ExprId {
        let it = self.int_ty();
        let arr = {
            let anon = self.k.store.anonymous();
            self.k.store.mk_pi(anon, BinderInfo::Default, it, out)
        };
        let fa = self.app(f, &[a]);
        let fb = self.app(f, &[b]);
        let c1 = self.zapp("congrArg", &[1, 1], &[it, arr, a, b, f, h1]);
        self.zapp("congr", &[1, 1], &[it, out, fa, fb, c, d, c1, h2])
    }

    /// `t == subNatNat P N` with `P`, `N` linear over the atoms' parts.
    fn zl_pair(&mut self, t: ExprId, memo: &mut BTreeMap<ExprId, Pair>) -> FR<Pair> {
        if let Some(p) = memo.get(&t) {
            return Ok(*p);
        }
        let r = self.zl_pair_core(t, memo)?;
        memo.insert(t, r);
        Ok(r)
    }

    fn zl_pair_atom(&mut self, t: ExprId) -> Pair {
        let p = self.zapp("Int.pos", &[], &[t]);
        let n = self.zapp("Int.ngp", &[], &[t]);
        let proof = self.zapp("Int.pair", &[], &[t]);
        Pair { p, n, proof }
    }

    fn zl_pair_core(&mut self, t: ExprId, memo: &mut BTreeMap<ExprId, Pair>) -> FR<Pair> {
        if let Some(v) = self.zl_closed_value(t) {
            let proof = self.zapp("Int.pair", &[], &[t]);
            let (p, n) = if v >= 0 {
                (self.zl_nat_lit(v as u128), self.zl_nat_lit(0))
            } else {
                (self.zl_nat_lit(0), self.zl_nat_lit(v.unsigned_abs()))
            };
            return Ok(Pair { p, n, proof });
        }
        let h = self.head_name(t);
        let (_, args) = self.k.store.app_args(t);
        let int_ty = self.int_ty();
        match (h.as_deref(), args.as_slice()) {
            (Some("Int.add"), [a, b]) | (Some("Int.sub"), [a, b]) => {
                let sub = h.as_deref() == Some("Int.sub");
                let (a, b) = (*a, *b);
                let pa = self.zl_pair(a, memo)?;
                let mut pb = self.zl_pair(b, memo)?;
                let mut b2 = b;
                if sub {
                    let neg = self.zc("Int.neg", &[]);
                    let nb = self.app(neg, &[b]);
                    let sb = self.snn(pb.p, pb.n);
                    let c = self.cong1(neg, b, sb, pb.proof);
                    let nsb = self.app(neg, &[sb]);
                    let sw = self.snn(pb.n, pb.p);
                    let np = self.zapp("Int.neg_pair", &[], &[pb.p, pb.n]);
                    let proof = self.eq_trans(nb, nsb, sw, c, np);
                    pb = Pair {
                        p: pb.n,
                        n: pb.p,
                        proof,
                    };
                    b2 = nb;
                }
                let add = self.zc("Int.add", &[]);
                let sa = self.snn(pa.p, pa.n);
                let sb = self.snn(pb.p, pb.n);
                let lhs = self.app(add, &[a, b2]);
                let mid = self.app(add, &[sa, sb]);
                let c = self.cong2(add, int_ty, a, sa, b2, sb, pa.proof, pb.proof);
                let p = self.nat_add(pa.p, pb.p);
                let n = self.nat_add(pa.n, pb.n);
                let fin = self.snn(p, n);
                let ap = self.zapp("Int.add_pair", &[], &[pa.p, pa.n, pb.p, pb.n]);
                let proof = self.eq_trans(lhs, mid, fin, c, ap);
                Ok(Pair { p, n, proof })
            }
            (Some("Int.neg"), [a]) => {
                let a = *a;
                let pa = self.zl_pair(a, memo)?;
                let neg = self.zc("Int.neg", &[]);
                let sa = self.snn(pa.p, pa.n);
                let c = self.cong1(neg, a, sa, pa.proof);
                let lhs = self.app(neg, &[a]);
                let mid = self.app(neg, &[sa]);
                let fin = self.snn(pa.n, pa.p);
                let np = self.zapp("Int.neg_pair", &[], &[pa.p, pa.n]);
                let proof = self.eq_trans(lhs, mid, fin, c, np);
                Ok(Pair {
                    p: pa.n,
                    n: pa.p,
                    proof,
                })
            }
            (Some("Int.mul"), [a, b]) => {
                let (a, b) = (*a, *b);
                let (lit, other, left) = match (self.zl_closed_value(a), self.zl_closed_value(b)) {
                    (Some(k), _) => (k, b, true),
                    (None, Some(k)) => (k, a, false),
                    _ => return Ok(self.zl_pair_atom(t)),
                };
                let po = self.zl_pair(other, memo)?;
                let mul = self.zc("Int.mul", &[]);
                let so = self.snn(po.p, po.n);
                let (c, mid) = if left {
                    let f = self.app(mul, &[a]);
                    (self.cong1(f, other, so, po.proof), self.app(mul, &[a, so]))
                } else {
                    let x = self.mk_local("x", int_ty, BinderInfo::Default);
                    let body = self.app(mul, &[x, b]);
                    let f = self.k.store.mk_lambda_fvars(&[x], body);
                    (self.cong1(f, other, so, po.proof), self.app(mul, &[so, b]))
                };
                let k = self.zl_nat_lit(lit.unsigned_abs());
                let (p, n, lemma) = if lit >= 0 {
                    let (p, n) = if left {
                        (self.nat_mul(k, po.p), self.nat_mul(k, po.n))
                    } else {
                        (self.nat_mul(po.p, k), self.nat_mul(po.n, k))
                    };
                    let name = if left { "Int.mul_pair" } else { "Int.pair_mul" };
                    let l = self.zapp(name, &[], &[k, po.p, po.n]);
                    (p, n, l)
                } else {
                    let m = self.zl_nat_lit(lit.unsigned_abs() - 1);
                    let (p, n) = if left {
                        (self.nat_mul(k, po.n), self.nat_mul(k, po.p))
                    } else {
                        (self.nat_mul(po.n, k), self.nat_mul(po.p, k))
                    };
                    let name = if left {
                        "Int.mul_pair_neg"
                    } else {
                        "Int.pair_mul_neg"
                    };
                    let l = self.zapp(name, &[], &[m, po.p, po.n]);
                    (p, n, l)
                };
                let fin = self.snn(p, n);
                let proof = self.eq_trans(t, mid, fin, c, lemma);
                Ok(Pair { p, n, proof })
            }
            (Some("Int.ofNat"), [x]) => {
                let proof = self.zapp("Int.pair", &[], &[t]);
                let z = self.zl_nat_lit(0);
                Ok(Pair { p: *x, n: z, proof })
            }
            (Some("Int.negSucc"), [x]) => {
                let proof = self.zapp("Int.pair", &[], &[t]);
                let z = self.zl_nat_lit(0);
                let s = self.cnst(self.n.nat_succ, &[]);
                let sx = self.app(s, &[*x]);
                Ok(Pair { p: z, n: sx, proof })
            }
            _ => Ok(self.zl_pair_atom(t)),
        }
    }

    /// An integer fact as a `nat` fact, or the fact unchanged.
    fn zl_to_nat(
        &mut self,
        h: ExprId,
        t: ExprId,
        memo: &mut BTreeMap<ExprId, Pair>,
    ) -> FR<Option<(ExprId, ExprId)>> {
        let (neg, core) = match self.match_not(t) {
            Some(p) => (true, p),
            None => (false, t),
        };
        let core = self.instantiate(core);
        let hname = self.head_name(core);
        let (_, args) = self.k.store.app_args(core);
        let int_ty = self.int_ty();
        let (a, b, is_eq) = match (hname.as_deref(), args.as_slice()) {
            (Some("Int.le"), [a, b]) => (*a, *b, false),
            (Some("Int.lt"), [a, b]) => {
                let one = self.zl_int_lit(1);
                let a1 = self.zapp("Int.add", &[], &[*a, one]);
                (a1, *b, false)
            }
            (Some("Eq"), [ty, a, b]) if self.k.store.is_const_named(*ty, self.n.int) => {
                (*a, *b, true)
            }
            (Some("Nat.le"), _) | (Some("Nat.lt"), _) => return Ok(Some((h, t))),
            (Some("Eq"), [ty, ..]) if self.k.store.is_const_named(*ty, self.n.nat) => {
                return Ok(Some((h, t)))
            }
            _ => return Ok(None),
        };

        let pa = self.zl_pair(a, memo)?;
        let pb = self.zl_pair(b, memo)?;
        let sa = self.snn(pa.p, pa.n);
        let sb = self.snn(pb.p, pb.n);
        let prop = self.prop();
        let f = if is_eq {
            self.zapp("Eq", &[1], &[int_ty])
        } else {
            self.zc("Int.le", &[])
        };
        let orig = self.app(f, &[a, b]);
        let pair_rel = self.app(f, &[sa, sb]);
        let c = self.cong2(f, prop, a, sa, b, sb, pa.proof, pb.proof);
        let lhs = self.nat_add(pa.p, pb.n);
        let rhs = self.nat_add(pb.p, pa.n);
        let nat_rel = if is_eq {
            let nt = self.nat_ty();
            self.mk_eq(nt, lhs, rhs)?
        } else {
            let le = self.cnst(self.n.nat_le, &[]);
            self.app(le, &[lhs, rhs])
        };
        let lemma = self.zapp(
            if is_eq { "Int.eq_pair" } else { "Int.le_pair" },
            &[],
            &[pa.p, pa.n, pb.p, pb.n],
        );
        if !neg {
            let h1 = self.zapp("Eq.mp", &[0], &[orig, pair_rel, c, h]);
            let r = self.zapp("Iff.mp", &[], &[pair_rel, nat_rel, lemma, h1]);
            return Ok(Some((r, nat_rel)));
        }
        let q = self.mk_local("q", nat_rel, BinderInfo::Default);
        let back = self.zapp("Iff.mpr", &[], &[pair_rel, nat_rel, lemma, q]);
        let o = self.zapp("Eq.mpr", &[0], &[orig, pair_rel, c, back]);
        let body = self.app(h, &[o]);
        let r = self.k.store.mk_lambda_fvars(&[q], body);
        let nr = self.mk_not(nat_rel);
        Ok(Some((r, nr)))
    }

    /// Closed `nat` subterms of `t` (`nat_abs 2`, `pos 5`) as literals.
    fn zl_fold_nat(&mut self, t: ExprId) -> FR<ExprId> {
        let heads = [
            "Int.nat_abs",
            "Int.pos",
            "Int.ngp",
            "Nat.div",
            "Nat.mod",
            "Nat.sub",
        ];
        let mut cands = Vec::new();
        self.k.store.find_expr(t, &mut |s, x| {
            if matches!(s.kind(x), ExprKind::App(..)) && !s.has_loose_bvars(x) {
                cands.push(x);
            }
            false
        });
        let mut map = Vec::new();
        for x in cands {
            let h = self.head_name(x);
            if h.as_deref().is_some_and(|h| heads.contains(&h)) && !self.has_fvar(x) {
                let w = self.whnf(x)?;
                if matches!(self.k.store.kind(w), ExprKind::NatLit(_)) {
                    map.push((x, w));
                }
            }
        }
        if map.is_empty() {
            return Ok(t);
        }
        Ok(self
            .k
            .store
            .replace(t, &mut |_, x, _| map.iter().find(|m| m.0 == x).map(|m| m.1)))
    }

    fn zl_leaf(&mut self, atomic: &[(ExprId, ExprId)]) -> FR<Option<ExprId>> {
        let f = self.false_prop();
        for &(h, t) in atomic {
            if t == f {
                return Ok(Some(h));
            }
        }
        let mut memo = BTreeMap::new();
        let mut nat_hyps: Vec<(ExprId, ExprId)> = Vec::new();
        for &(h, t) in atomic {
            if let Some((p, ty)) = self.zl_to_nat(h, t, &mut memo)? {
                let ty = self.zl_fold_nat(ty)?;
                if nat_hyps.iter().any(|x| x.1 == ty) {
                    continue;
                }
                let closed_true = !self.has_fvar(ty) && matches!(self.evl_proof(ty), Ok(Some(_)));
                if !closed_true {
                    nat_hyps.push((p, ty));
                }
            }
        }
        if std::env::var_os("FOL_ZL_DEBUG").is_some() {
            for &(_, t) in &nat_hyps {
                eprintln!("  nat fact: {}", self.show(t));
            }
            eprintln!("  ----");
        }
        let f = self.false_prop();
        self.lia_prove(&nat_hyps, f, 16)
    }
}
