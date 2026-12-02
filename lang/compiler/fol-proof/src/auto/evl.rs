//! `evl`: decide a closed decidable proposition by kernel evaluation.
//!
//! A `Decidable` instance is synthesized from the proposition's structure;
//! the proof is `of_decide_eq_true p inst rfl`, so the kernel itself runs
//! `decide p inst` to `true` when it checks the theorem.

use fol_kernel::{ExprId, ExprKind};

use crate::engine::{Engine, Fail, FR};
use crate::pre::Span;
use crate::tactic::{tfail, AtT, Goal, TF};

impl Engine {
    fn inst_const(&mut self, name: &str) -> Option<ExprId> {
        let n = self.k.store.name(name);
        self.find(n)?;
        Some(self.cnst(n, &[]))
    }

    /// A `Decidable p` instance built from `p`'s connectives and atoms.
    pub fn decide_inst(&mut self, p: ExprId, depth: u32) -> FR<Option<ExprId>> {
        self.tick()?;
        if depth == 0 {
            return Ok(None);
        }
        let p = self.instantiate(p);
        let s = &self.k.store;
        if s.is_const_named(p, self.n.true_) {
            return Ok(self.inst_const("instDecidableTrue"));
        }
        if s.is_const_named(p, self.n.false_) {
            return Ok(self.inst_const("instDecidableFalse"));
        }
        if let ExprKind::Pi(_, _, a, b) = s.kind(p) {
            if !crate::render::has_bvar(s, b, 0) {
                let b = self.k.store.lower_loose_bvars(b, 1, 1);
                if self.is_prop(a)? {
                    let da = self.decide_inst(a, depth - 1)?;
                    let db = self.decide_inst(b, depth - 1)?;
                    if let (Some(da), Some(db), Some(c)) =
                        (da, db, self.inst_const("instDecidableImp"))
                    {
                        return Ok(Some(self.app(c, &[a, b, da, db])));
                    }
                }
            }
            return Ok(None);
        }
        let (f, args) = self.k.store.app_args(p);
        let head = self.k.store.const_name(f);
        let bin =
            |me: &mut Engine, inst: &str, a: ExprId, b: ExprId, depth: u32| -> FR<Option<ExprId>> {
                let da = me.decide_inst(a, depth - 1)?;
                let db = me.decide_inst(b, depth - 1)?;
                match (da, db, me.inst_const(inst)) {
                    (Some(da), Some(db), Some(c)) => Ok(Some(me.app(c, &[a, b, da, db]))),
                    _ => Ok(None),
                }
            };
        if let Some(h) = head {
            if h == self.n.and && args.len() == 2 {
                return bin(self, "instDecidableAnd", args[0], args[1], depth);
            }
            if h == self.n.or && args.len() == 2 {
                return bin(self, "instDecidableOr", args[0], args[1], depth);
            }
            if h == self.n.iff && args.len() == 2 {
                return bin(self, "instDecidableIff", args[0], args[1], depth);
            }
            if h == self.n.not && args.len() == 1 {
                let da = self.decide_inst(args[0], depth - 1)?;
                return match (da, self.inst_const("instDecidableNot")) {
                    (Some(da), Some(c)) => Ok(Some(self.app(c, &[args[0], da]))),
                    _ => Ok(None),
                };
            }
            if h == self.n.eq && args.len() == 3 {
                let ty = self.whnf(args[0])?;
                let inst = match self.k.store.const_name(ty) {
                    Some(n) if n == self.n.nat => "Nat.decEq",
                    Some(n) if n == self.n.bool_ => "Bool.decEq",
                    Some(n) if n == self.n.int => "Int.decEq",
                    Some(n) => crate::logic::dec_eq_name(&self.k.store, n),
                    _ => "",
                };
                if let Some(c) = self.inst_const(inst) {
                    return Ok(Some(self.app(c, &[args[1], args[2]])));
                }
                return Ok(None);
            }
            let table = [
                (self.n.nat_le, "Nat.decLe"),
                (self.n.nat_lt, "Nat.decLt"),
                (self.n.int_le, "Int.decLe"),
                (self.n.int_lt, "Int.decLt"),
            ];
            for (n, inst) in table {
                if h == n && args.len() == 2 {
                    if let Some(c) = self.inst_const(inst) {
                        return Ok(Some(self.app(c, &[args[0], args[1]])));
                    }
                }
            }
            if let Some(i) = self.logic_decide(p)? {
                return Ok(Some(i));
            }
            let registered = self.globals.decidable.clone();
            for (n, inst) in registered {
                if n == h {
                    let c = self.cnst(inst, &[]);
                    return Ok(Some(self.app(c, &args)));
                }
            }
        }
        match self.unfold_head(p, crate::engine::Transparency::Default) {
            Some(u) => {
                let u = self.whnf_core(u)?;
                match self.decide_inst(u, depth - 1)? {
                    Some(i) => Ok(Some(i)),
                    None => Ok(None),
                }
            }
            None => Ok(None),
        }
    }

    pub fn synth_decidable(&mut self, dty: ExprId) -> FR<Option<ExprId>> {
        let dty = self.instantiate(dty);
        let (_, args) = self.k.store.app_args(dty);
        match args.first() {
            Some(&p) => self.decide_inst(p, 32),
            None => Ok(None),
        }
    }

    /// A kernel-checked proof of the closed proposition `p` by evaluation.
    pub fn evl_proof(&mut self, p: ExprId) -> FR<Option<ExprId>> {
        let p = self.instantiate(p);
        let inst = match self.decide_inst(p, 32)? {
            Some(i) => i,
            None => return Ok(None),
        };
        let dec = self.cnst(self.n.decide, &[]);
        let b = self.app(dec, &[p, inst]);
        let v = self.whnf(b)?;
        if self.k.store.is_const_named(v, self.n.bool_true) {
            let bt = self.bool_ty();
            let t = self.cnst(self.n.bool_true, &[]);
            let refl = self.mk_refl(bt, t)?;
            let c = self.cnst(self.n.of_decide_eq_true, &[]);
            return Ok(Some(self.app(c, &[p, inst, refl])));
        }
        if self.k.store.is_const_named(v, self.n.bool_false) {
            return Err(Fail::msg(format!("`{}` is false", self.show(p))));
        }
        Err(Fail::msg(format!(
            "could not evaluate `{}` (it mentions variables or does not reduce)",
            self.show(p)
        )))
    }

    pub fn tac_evl(&mut self, g: &Goal, span: Span) -> TF<()> {
        let target = self.instantiate(g.target);
        match self.evl_proof(target).at_t(span)? {
            Some(p) => self.close(g, p).at_t(span),
            None => {
                let shown = self.show(target);
                tfail(span, format!("`{shown}` is not decidable by evaluation"))
            }
        }
    }
}
