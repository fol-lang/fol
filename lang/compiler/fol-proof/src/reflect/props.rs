//! Exec calls inside propositions (plan section 5.9): an atomic proposition
//! containing calls means "every call returns, and the relation holds for the
//! returned values"; `.ret(c)`, `.brk(c)`, and `.rpt(c, e)` state outcomes
//! directly. `int` literals passed to exec routines are `Int64` values.

use fol_kernel::{BinderInfo, ExprId, Nat};

use crate::engine::{Engine, FR};
use crate::pre::{Span, Term, TermKind, UnOp};
use crate::scope::{fail_at, At, Scope, ER};

const INT64_MIN: i128 = -9_223_372_036_854_775_808;
const INT64_MAX: i128 = 9_223_372_036_854_775_807;

impl Engine {
    fn pc(&mut self, name: &str) -> ExprId {
        let n = self.k.store.name(name);
        self.k.store.mk_const(n, &[])
    }

    /// `(T, E)` when `ty` is the outcome type `out T E`.
    pub fn peel_out(&mut self, ty: ExprId) -> Option<(ExprId, ExprId)> {
        let ty = self.instantiate(ty);
        let out = self.k.store.name("out");
        let (f, args) = self.k.store.app_args(ty);
        if self.k.store.is_const_named(f, out) && args.len() == 2 {
            return Some((args[0], args[1]));
        }
        let w = self.whnf(ty).ok()?;
        let (f, args) = self.k.store.app_args(w);
        (self.k.store.is_const_named(f, out) && args.len() == 2).then(|| (args[0], args[1]))
    }

    /// A local standing for the value `call` returns, wrapped later by [`Engine::wrap_pending`].
    pub fn pend_call(&mut self, call: ExprId, t: ExprId) -> ExprId {
        let k = self.pending_calls.len();
        let v = self.mk_local(&format!("r{k}"), t, BinderInfo::Default);
        self.pending_calls.push((call, v));
        v
    }

    /// `out.holds call (fun v => p)` for every call pending since `mark`.
    pub fn wrap_pending(&mut self, mark: usize, p: ExprId) -> FR<ExprId> {
        let mut p = p;
        while self.pending_calls.len() > mark {
            let (call, v) = match self.pending_calls.pop() {
                Some(x) => x,
                None => break,
            };
            let ct = self.infer(call)?;
            let (t, e) = match self.peel_out(ct) {
                Some(x) => x,
                None => continue,
            };
            let lam = self.k.store.mk_lambda_fvars(&[v], p);
            let h = self.pc("out.holds");
            p = self.app(h, &[t, e, call, lam]);
        }
        Ok(p)
    }

    /// The `int` value `v` with its range proofs, when it fits.
    pub fn int64_literal(&mut self, v: i128) -> Option<ExprId> {
        if !(INT64_MIN..=INT64_MAX).contains(&v) {
            return None;
        }
        let lit = |e: &mut Engine, m: u128| {
            let n = Nat::parse_decimal(&m.to_string()).unwrap_or_else(Nat::zero);
            let l = e.k.store.mk_nat_lit(n);
            let c = e.pc("Int.ofNat");
            e.app(c, &[l])
        };
        let neg = |e: &mut Engine, x: ExprId| {
            let c = e.pc("Int.neg");
            e.app(c, &[x])
        };
        let x = if v < 0 {
            let o = lit(self, v.unsigned_abs());
            neg(self, o)
        } else {
            lit(self, v as u128)
        };
        let lo = {
            let o = lit(self, INT64_MIN.unsigned_abs());
            neg(self, o)
        };
        let hi = lit(self, INT64_MAX as u128);
        let proof = |e: &mut Engine, a: ExprId, b: ExprId| {
            let le = e.pc("Int.le");
            let p = e.app(le, &[a, b]);
            let d = e.pc("Int.decLe");
            let inst = e.app(d, &[a, b]);
            let bt = e.bool_ty();
            let t = e.cnst(e.n.bool_true, &[]);
            let r = e.mk_refl(bt, t).unwrap_or(t);
            let c = e.cnst(e.n.of_decide_eq_true, &[]);
            e.app(c, &[p, inst, r])
        };
        let h1 = proof(self, lo, x);
        let h2 = proof(self, x, hi);
        let mk = self.pc("Int64.mk");
        Some(self.app(mk, &[x, h1, h2]))
    }

    /// A numeral (or negated numeral) elaborated at `int`.
    pub fn int64_numeral(&mut self, t: &Term) -> ER<Option<ExprId>> {
        let (s, negative) = match &t.kind {
            TermKind::Num(s) => (s, false),
            TermKind::Unary {
                op: UnOp::Neg,
                operand,
            } => match &operand.kind {
                TermKind::Num(s) => (s, true),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let v: i128 = match s.parse() {
            Ok(v) => v,
            Err(_) => return fail_at(t.span, "an `int` literal must fit 64 bits"),
        };
        let v = if negative { -v } else { v };
        match self.int64_literal(v) {
            Some(x) => Ok(Some(x)),
            None => fail_at(t.span, format!("{v} does not fit `int`")),
        }
    }

    /// `.ret(c)`, `.brk(c)`, `.rpt(c, e)`.
    pub fn elab_outcome(
        &mut self,
        sc: &mut Scope,
        name: &str,
        args: &[Term],
        span: Span,
    ) -> ER<Option<(ExprId, ExprId)>> {
        let arity = match name {
            ".ret" | ".brk" => 1,
            ".rpt" => 2,
            _ => return Ok(None),
        };
        if args.len() != arity {
            return fail_at(span, format!("`{name}` takes {arity} argument(s)"));
        }
        let mark = self.pending_calls.len();
        let (c, cty) = self.elab(sc, &args[0], None)?;
        let (t, e) = match self.peel_out(cty) {
            Some(x) => x,
            None => {
                let shown = self.show(c);
                return fail_at(
                    args[0].span,
                    format!("`{shown}` is not a call of a reflected routine"),
                );
            }
        };
        let prop = if name == ".rpt" {
            let ev = self.elab_against(sc, &args[1], e)?;
            let r = self.mk_local("e", e, BinderInfo::Default);
            let int64 = self.n.int64;
            let body = if self.k.store.is_const_named(e, int64) {
                let it = self.int_ty();
                let a = self.k.store.mk_proj(int64, 0, r);
                let b = self.k.store.mk_proj(int64, 0, ev);
                self.mk_eq(it, a, b).at(span)?
            } else {
                self.mk_eq(e, r, ev).at(span)?
            };
            let lam = self.k.store.mk_lambda_fvars(&[r], body);
            let f = self.pc("out.reports");
            self.app(f, &[t, e, c, lam])
        } else {
            let f = self.pc(if name == ".ret" {
                "out.is_ret"
            } else {
                "out.is_brk"
            });
            let b = self.app(f, &[t, e, c]);
            self.bool_to_prop(b).at(span)?
        };
        let prop = self.wrap_pending(mark, prop).at(span)?;
        Ok(Some((prop, self.prop())))
    }
}
