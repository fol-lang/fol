//! `bv`: bitvector automation for fixed-width bitwise ops, masks, shifts,
//! and power-of-2 alignment bounds, emitting kernel-checked proofs.

use fol_kernel::{BinderInfo, ExprId, ExprKind, Nat};

use crate::engine::{Engine, FR};
use crate::pre::Span;
use crate::scope::LocalKind;
use crate::tactic::{tfail, Goal, TF};

const BIT_HELPER_SUFFIXES: &[&str] = &[
    ".bit_and_int",
    ".bit_or_int",
    ".bit_xor_int",
    ".bit_not_int",
    ".shl_int",
    ".shr_int",
    ".ushr_int",
    ".wrap_int",
    ".sat_int",
    ".from_bits",
];

impl Engine {
    /// `bv` tactic: decides concrete bitvector identities and proves symbolic
    /// bitwise mask/shift/alignment bounds via `Nat.bit_op` lemmas + `lia`.
    pub fn tac_bv(&mut self, g: &Goal, span: Span) -> TF<()> {
        let target = self.instantiate(g.target);
        let has_fv = self
            .k
            .store
            .find_expr(target, &mut |s, x| matches!(s.kind(x), ExprKind::FVar(_)));
        if !has_fv {
            let snap = self.meta.snapshot();
            if self.tac_evl(g, span).is_ok() {
                return Ok(());
            }
            self.meta.rollback(snap);
        }

        match self.bv_prove(g, span)? {
            Ok(()) => Ok(()),
            Err(detail) => {
                let shown = self.show(g.target);
                tfail(span, format!("`bv` could not prove `{shown}`: {detail}"))
            }
        }
    }

    fn bv_prove(&mut self, g: &Goal, span: Span) -> TF<Result<(), String>> {
        let outer_snap = self.meta.snapshot();
        let target = self.instantiate(g.target);
        // Unfold width bitwise definitions in the goal while preserving proof chain.
        let mut cur_goal = g.clone();
        let mut to_unfold = Vec::new();
        self.k.store.find_expr(target, &mut |s, x| {
            if let Some(n) = s.const_name(x) {
                let r = s.render_name(n);
                if BIT_HELPER_SUFFIXES.iter().any(|sfx| r.ends_with(sfx)) && !to_unfold.contains(&n)
                {
                    to_unfold.push(n);
                }
            }
            false
        });
        for name in &to_unfold {
            if let Ok(g2) = self.unfold_in_goal(cur_goal.clone(), *name, span) {
                cur_goal = g2;
            }
        }
        // Unfold `.from_bits` exposed by unfolding top-level bit helpers.
        let cur_t = self.instantiate(cur_goal.target);
        let mut second = Vec::new();
        self.k.store.find_expr(cur_t, &mut |s, x| {
            if let Some(n) = s.const_name(x) {
                let r = s.render_name(n);
                if r.ends_with(".from_bits") && !second.contains(&n) {
                    second.push(n);
                }
            }
            false
        });
        for name in &second {
            if let Ok(g2) = self.unfold_in_goal(cur_goal.clone(), *name, span) {
                cur_goal = g2;
            }
        }

        // Collect all `Nat.bit_op k f a b` subterms in the unfolded goal and hypotheses.
        let unfolded_t = self.instantiate(cur_goal.target);
        let bit_op_name = self.k.store.name("Nat.bit_op");
        let bool_and_name = self.k.store.name("Bool.and");
        let mut ops: Vec<(ExprId, ExprId, ExprId, ExprId, ExprId)> = Vec::new();
        let scan =
            |this: &Self, e: ExprId, out: &mut Vec<(ExprId, ExprId, ExprId, ExprId, ExprId)>| {
                this.k.store.find_expr(e, &mut |s, x| {
                    let (head, args) = s.app_args(x);
                    if args.len() == 4
                        && s.const_name(head) == Some(bit_op_name)
                        && !s.has_loose_bvars(x)
                        && !out.iter().any(|(ex, _, _, _, _)| *ex == x)
                    {
                        out.push((x, args[0], args[1], args[2], args[3]));
                    }
                    false
                });
            };
        scan(self, unfolded_t, &mut ops);
        for l in &cur_goal.scope.locals {
            if l.kind != LocalKind::Generic {
                let ty = self.instantiate(l.ty);
                scan(self, ty, &mut ops);
            }
        }

        // Synthesize kernel-checked bit facts from `bit.sexp` lemmas, normalizing
        // closed constant bounds (`Nat.pow 2 64`, `Int64.to_bits 255`) to `NatLit`
        // so `lia` sees concrete numbers directly.
        let mut let_hyps: Vec<(ExprId, ExprId, ExprId)> = Vec::new();
        let nat_le_c = self.cnst(self.n.nat_le, &[]);
        let nat_lt_c = self.cnst(self.n.nat_lt, &[]);
        let mod_eq_name = self.k.store.name("Nat.mod_eq_of_lt");
        for (bit_expr, k, f, a, b) in ops {
            if let Ok(p) = self.bv_mk_lt_pow(k, f, a, b) {
                let ty = if let Some(kv) = self.bv_eval_nat(k).filter(|&v| v <= 64) {
                    let pow_lit = self.bv_nat_lit(1u128 << (kv as u32));
                    // Rewrite `bit_expr % (2^k) -> bit_expr` directly in the goal so `lia`
                    // never sees `Nat.mod _ (2^64)` (which would overflow `i128` in FM).
                    if self.k.env.contains(mod_eq_name) {
                        let fc = self.cnst(mod_eq_name, &[]);
                        let eq_p = self.app(fc, &[bit_expr, pow_lit, p]);
                        let nat = self.nat_ty();
                        let mod_name = self.k.store.name("Nat.mod");
                        let mod_c = self.cnst(mod_name, &[]);
                        let mod_e = self.app(mod_c, &[bit_expr, pow_lit]);
                        if let Ok(eq_ty) = self.mk_eq(nat, mod_e, bit_expr) {
                            let snap = self.meta.snapshot();
                            if let Ok((g2, side)) =
                                self.rewrite_goal(cur_goal.clone(), eq_p, eq_ty, false, span)
                            {
                                if side.is_empty() {
                                    cur_goal = g2;
                                } else {
                                    self.meta.rollback(snap);
                                }
                            } else {
                                self.meta.rollback(snap);
                            }
                        }
                    }
                    Some(self.app(nat_lt_c, &[bit_expr, pow_lit]))
                } else {
                    self.infer(p).ok()
                };
                if let Some(ty) = ty {
                    let hv =
                        self.mk_local(&format!("h_bv{}", let_hyps.len()), ty, BinderInfo::Default);
                    let_hyps.push((hv, ty, p));
                }
            }
            if self.k.store.const_name(f) == Some(bool_and_name) {
                for (lemma, bound_expr) in [
                    ("Nat.bit_op_and_le_left", a),
                    ("Nat.bit_op_and_le_right", b),
                ] {
                    let c = self.k.store.name(lemma);
                    if self.k.env.contains(c) {
                        let fc = self.cnst(c, &[]);
                        let p = self.app(fc, &[k, a, b]);
                        let ty = if let Some(bv) = self.bv_eval_nat(bound_expr) {
                            let lit = self.bv_nat_lit(bv);
                            Some(self.app(nat_le_c, &[bit_expr, lit]))
                        } else {
                            self.infer(p).ok()
                        };
                        if let Some(ty) = ty {
                            let hv = self.mk_local(
                                &format!("h_bv{}", let_hyps.len()),
                                ty,
                                BinderInfo::Default,
                            );
                            let_hyps.push((hv, ty, p));
                        }
                    }
                }
                if let Ok(Some(p_even)) = self.bv_prove_low_zeros(bit_expr, k, a, b) {
                    if let Ok(ty) = self.infer(p_even) {
                        let hv = self.mk_local(
                            &format!("h_bv{}", let_hyps.len()),
                            ty,
                            BinderInfo::Default,
                        );
                        let_hyps.push((hv, ty, p_even));
                    }
                }
            }
        }

        let final_t = self.instantiate(cur_goal.target);
        let mut sc = cur_goal.scope.clone();
        for &(hv, hty, _) in &let_hyps {
            let name = self.local_name(hv);
            sc.push(hv, &name, hty, LocalKind::Hyp);
        }
        let g_aug = self.new_goal(sc, final_t);
        let lia_res = self.lia_auto(&g_aug, span);
        if lia_res.is_ok() {
            let mut proof = self.instantiate(g_aug.term);
            if !self.has_unassigned(proof) {
                for &(hv, _, val) in let_hyps.iter().rev() {
                    let lam = self.k.store.mk_lambda_fvars(&[hv], proof);
                    proof = self.app(lam, &[val]);
                }
                if let Err(e) = self.close(&cur_goal, proof) {
                    self.meta.rollback(outer_snap);
                    return Ok(Err(format!("close failed: {}", e.text())));
                }
                let outer = self.instantiate(g.term);
                if !self.has_unassigned(outer) {
                    return Ok(Ok(()));
                }
            }
        }
        let detail = match lia_res {
            Err(crate::tactic::TacFlow::Fail(l)) => l.fail.text(),
            _ => "handles fixed-width bitwise masks, shifts, and alignment bounds".to_string(),
        };
        self.meta.rollback(outer_snap);
        Ok(Err(detail))
    }

    fn bv_mk_lt_pow(&mut self, k: ExprId, f: ExprId, a: ExprId, b: ExprId) -> FR<ExprId> {
        let name = self.k.store.name("Nat.bit_op_lt_pow");
        let fc = self.cnst(name, &[]);
        Ok(self.app(fc, &[k, f, a, b]))
    }

    fn bv_eval_nat(&mut self, e: ExprId) -> Option<u128> {
        if self
            .k
            .store
            .find_expr(e, &mut |s, x| matches!(s.kind(x), ExprKind::FVar(_)))
        {
            return None;
        }
        let w = self.whnf(e).ok()?;
        match self.k.store.kind(w) {
            ExprKind::NatLit(n) => self.k.store.nat(n).to_string().parse::<u128>().ok(),
            _ if self.k.store.is_const_named(w, self.n.nat_zero) => Some(0),
            _ => None,
        }
    }

    /// When `b` is a closed Nat divisible by `2^m` (for `m >= 1`) and `k >= m`,
    /// proves `Nat.bit_op k Bool.and a b == (2^m) * Nat.bit_op (k - m) Bool.and (a / 2^m) (b / 2^m)`.
    fn bv_prove_low_zeros(
        &mut self,
        bit_expr: ExprId,
        k: ExprId,
        a: ExprId,
        b: ExprId,
    ) -> FR<Option<ExprId>> {
        let Some(k_val) = self.bv_eval_nat(k) else {
            return Ok(None);
        };
        let Some(b_val) = self.bv_eval_nat(b) else {
            return Ok(None);
        };
        if b_val == 0 || b_val % 2 != 0 {
            return Ok(None);
        }
        let tz = (b_val.trailing_zeros() as u128).min(k_val).min(16);
        if tz == 0 {
            return Ok(None);
        }
        let nat = self.nat_ty();
        let even_c = self.k.store.name("Nat.bit_op_and_even_right");
        if !self.k.env.contains(even_c) {
            return Ok(None);
        }
        let two = self.bv_nat_lit(2);
        let zero = self.bv_nat_lit(0);
        let mul_c = self.cnst(self.n.nat_mul, &[]);
        let div_c = self.k.store.name("Nat.div");
        let div_e = self.cnst(div_c, &[]);
        let bit_op_c = self.k.store.name("Nat.bit_op");
        let bit_op_e = self.cnst(bit_op_c, &[]);
        let and_c = self.k.store.name("Bool.and");
        let and_e = self.cnst(and_c, &[]);

        // Iteratively peel `tz` factors of 2: `cur_rhs = 2^i * bit_op (k-i) and a_i b_i`.
        let mut cur_k = k_val;
        let mut cur_a = a;
        let mut cur_b = b;
        let mut cur_b_val = b_val;
        let mut steps: Vec<(ExprId, ExprId, ExprId)> = Vec::new();
        for _ in 0..tz {
            if cur_k == 0 || cur_b_val % 2 != 0 {
                break;
            }
            let k_prev = self.bv_nat_lit(cur_k - 1);
            let k_cur = self.bv_nat_lit(cur_k);
            let hb = self.mk_refl(nat, zero)?;
            let fc = self.cnst(even_c, &[]);
            let step_eq = self.app(fc, &[k_prev, cur_a, cur_b, hb]);
            let next_a = self.app(div_e, &[cur_a, two]);
            let next_b = self.bv_nat_lit(cur_b_val / 2);
            let next_bit = self.app(bit_op_e, &[k_prev, and_e, next_a, next_b]);
            let lhs_bit = self.app(bit_op_e, &[k_cur, and_e, cur_a, cur_b]);
            let rhs_mul = self.app(mul_c, &[two, next_bit]);
            steps.push((lhs_bit, rhs_mul, step_eq));
            cur_k -= 1;
            cur_a = next_a;
            cur_b = next_b;
            cur_b_val /= 2;
        }
        if steps.is_empty() {
            return Ok(None);
        }
        // Chain from innermost out: `bit_op k and a b == 2 * (2 * (... * inner))`,
        // then normalize the `2 * (2 * ...)` prefix to `2^tz * inner` via `ring_nat_prove_eq`!
        let mut cur_term = steps.last().unwrap().1;
        let mut cur_proof = steps.last().unwrap().2;
        for (lhs_i, rhs_i, eq_i) in steps[..steps.len() - 1].iter().rev() {
            let x = self.mk_local("x", nat, BinderInfo::Default);
            let fx = self.app(mul_c, &[two, x]);
            let f_lam = self.k.store.mk_lambda_fvars(&[x], fx);
            let inner_lhs = match self.match_app(*rhs_i, self.n.nat_mul, 2) {
                Some(args) => args[1],
                None => return Ok(None),
            };
            let congr_c = self.k.store.name("congrArg");
            let l1 = self.k.store.level_succ(self.k.store.level_zero());
            let congr = self.cnst(congr_c, &[l1, l1]);
            let p_congr = self.app(congr, &[nat, nat, inner_lhs, cur_term, f_lam, cur_proof]);
            let new_term = self.app(mul_c, &[two, cur_term]);
            let trans = self.cnst(self.n.eq_trans, &[l1]);
            cur_proof = self.app(trans, &[nat, *lhs_i, *rhs_i, new_term, *eq_i, p_congr]);
            cur_term = new_term;
        }
        let pow2 = self.bv_nat_lit(1u128 << (steps.len() as u32));
        let k_end = self.bv_nat_lit(cur_k);
        let inner = self.app(bit_op_e, &[k_end, and_e, cur_a, cur_b]);
        let flat_rhs = self.app(mul_c, &[pow2, inner]);
        if let Some(p_ring) = self.ring_nat_prove_eq(cur_term, flat_rhs)? {
            let l1 = self.k.store.level_succ(self.k.store.level_zero());
            let trans = self.cnst(self.n.eq_trans, &[l1]);
            let full = self.app(
                trans,
                &[nat, bit_expr, cur_term, flat_rhs, cur_proof, p_ring],
            );
            return Ok(Some(full));
        }
        Ok(Some(cur_proof))
    }

    fn bv_nat_lit(&mut self, v: u128) -> ExprId {
        let n = Nat::parse_decimal(&v.to_string()).unwrap_or_else(Nat::zero);
        self.k.store.mk_nat_lit(n)
    }
}
