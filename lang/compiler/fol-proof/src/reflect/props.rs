//! Exec calls inside propositions (plan section 5.9): an atomic proposition
//! containing calls means "every call returns, and the relation holds for the
//! returned values"; `.ret(c)`, `.brk(c)`, and `.rpt(c, e)` state outcomes
//! directly. Integer literals passed to exec routines are values of the
//! parameter's width, `Int64` for `int`.

use fol_kernel::{BinderInfo, ExprId, NameId, Nat};

use crate::engine::{Engine, FR};
use crate::pre::{Span, Term, TermKind, UnOp};
use crate::scope::{fail_at, At, Scope, ER};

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

    /// The `Int` term of `v`.
    pub fn int_term(&mut self, negative: bool, magnitude: u128) -> ExprId {
        let n = Nat::parse_decimal(&magnitude.to_string()).unwrap_or_else(Nat::zero);
        let l = self.k.store.mk_nat_lit(n);
        let c = self.pc("Int.ofNat");
        let x = self.app(c, &[l]);
        if negative && magnitude != 0 {
            let neg = self.pc("Int.neg");
            self.app(neg, &[x])
        } else {
            x
        }
    }

    /// The bounds of the width `w` as `Int` terms.
    pub fn width_bounds(&mut self, w: &crate::widths::Width) -> (ExprId, ExprId) {
        let lo = self.int_term(w.lo < 0, w.lo.unsigned_abs());
        let hi = self.int_term(false, w.hi);
        (lo, hi)
    }

    /// The value `-magnitude` (when `negative`) or `magnitude` of the width
    /// whose kernel type is `k`, with its range proofs, when it fits.
    pub fn width_literal(&mut self, k: NameId, negative: bool, magnitude: u128) -> Option<ExprId> {
        let w = self.n.width(k)?;
        if !w
            .int
            .accepts_constant_for(negative, magnitude, self.pointer_width)
        {
            return None;
        }
        let x = self.int_term(negative, magnitude);
        let (lo, hi) = self.width_bounds(&w);
        let h1 = self.decide_le(lo, x);
        let h2 = self.decide_le(x, hi);
        let mk = self.pc(&w.name("mk"));
        Some(self.app(mk, &[x, h1, h2]))
    }

    /// The proof of `a <= b` for closed `Int` terms, by evaluation.
    pub fn decide_le(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let le = self.pc("Int.le");
        let p = self.app(le, &[a, b]);
        let d = self.pc("Int.decLe");
        let inst = self.app(d, &[a, b]);
        let bt = self.bool_ty();
        let t = self.cnst(self.n.bool_true, &[]);
        let r = self.mk_refl(bt, t).unwrap_or(t);
        let c = self.cnst(self.n.of_decide_eq_true, &[]);
        self.app(c, &[p, inst, r])
    }

    /// A numeral (or negated numeral) elaborated at the width `k`.
    pub fn width_numeral(&mut self, k: NameId, t: &Term) -> ER<Option<ExprId>> {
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
        let spelled = self.n.width(k).map(|w| w.fol).unwrap_or("int");
        let v: u128 = match s.parse() {
            Ok(v) => v,
            Err(_) => return fail_at(t.span, format!("the literal does not fit `{spelled}`")),
        };
        match self.width_literal(k, negative, v) {
            Some(x) => Ok(Some(x)),
            None => {
                let sign = if negative { "-" } else { "" };
                fail_at(t.span, format!("{sign}{v} does not fit `{spelled}`"))
            }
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
            let width = self
                .k
                .store
                .const_name(e)
                .filter(|&n| self.n.width(n).is_some());
            let body = if let Some(k) = width {
                let it = self.int_ty();
                let a = self.k.store.mk_proj(k, 0, r);
                let b = self.k.store.mk_proj(k, 0, ev);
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
