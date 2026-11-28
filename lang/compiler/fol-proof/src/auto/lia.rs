//! `lia`: linear arithmetic over `nat`, proved by a kernel-checked certificate.
//!
//! Hypotheses and the negated goal become facts `lhs <= rhs`; Fourier–Motzkin
//! elimination (with `x >= 0` for every atom) finds non-negative multipliers
//! whose combination is contradictory. The proof is
//! `lin::sound env cs ls z rfl holds`: the kernel evaluates `lin::check` on the
//! reified constraints and the multipliers, so a wrong certificate is rejected,
//! never trusted.

use fol_kernel::{BinderInfo, ExprId, ExprKind, Nat};

use crate::engine::{Engine, FR};
use crate::pre::Span;
use crate::tactic::{Goal, TF};

/// `lhs <= rhs` with a proof of it (up to definitional equality).
#[derive(Clone, Debug)]
struct Fact {
    lhs: ExprId,
    rhs: ExprId,
    proof: ExprId,
}

#[derive(Clone, Debug)]
struct Linear {
    coeffs: Vec<i128>,
    constant: i128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    c: Vec<i128>,
    k: i128,
    m: Vec<i128>,
}

const MAX_ROWS: usize = 4000;
const MAX_SPLITS: usize = 4;

fn gcd(a: i128, b: i128) -> i128 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn normalize(r: &mut Row) {
    let mut g = 0;
    for &x in r.c.iter().chain(r.m.iter()) {
        g = gcd(g, x);
    }
    g = gcd(g, r.k);
    if g > 1 {
        for x in r.c.iter_mut().chain(r.m.iter_mut()) {
            *x /= g;
        }
        r.k /= g;
    }
}

fn combine(p: &Row, n: &Row, j: usize) -> Option<Row> {
    let a = -n.c[j];
    let b = p.c[j];
    let mut c = Vec::with_capacity(p.c.len());
    for (x, y) in p.c.iter().zip(n.c.iter()) {
        c.push(x.checked_mul(a)?.checked_add(y.checked_mul(b)?)?);
    }
    let mut m = Vec::with_capacity(p.m.len());
    for (x, y) in p.m.iter().zip(n.m.iter()) {
        m.push(x.checked_mul(a)?.checked_add(y.checked_mul(b)?)?);
    }
    let k = p.k.checked_mul(a)?.checked_add(n.k.checked_mul(b)?)?;
    let mut r = Row { c, k, m };
    normalize(&mut r);
    Some(r)
}

/// Multipliers over the facts whose combination is `0 >= k > 0`, if any.
fn fourier_motzkin(sides: &[Linear], natoms: usize, fuel: &mut u64) -> Option<Vec<i128>> {
    let nf = sides.len() / 2;
    let mut rows = Vec::new();
    for i in 0..nf {
        let (l, r) = (&sides[2 * i], &sides[2 * i + 1]);
        let mut c = vec![0i128; natoms];
        for (j, slot) in c.iter_mut().enumerate() {
            *slot = l.coeffs.get(j).copied().unwrap_or(0) - r.coeffs.get(j).copied().unwrap_or(0);
        }
        let mut m = vec![0i128; nf];
        m[i] = 1;
        rows.push(Row {
            c,
            k: l.constant - r.constant,
            m,
        });
    }
    for j in 0..natoms {
        let mut c = vec![0i128; natoms];
        c[j] = -1;
        rows.push(Row {
            c,
            k: 0,
            m: vec![0; nf],
        });
    }
    loop {
        if *fuel == 0 {
            return None;
        }
        *fuel -= 1;
        let mut live: Vec<Row> = Vec::new();
        for r in rows {
            if r.c.iter().all(|&x| x == 0) {
                if r.k > 0 && r.m.iter().any(|&x| x != 0) {
                    return Some(r.m);
                }
            } else if !live.contains(&r) {
                live.push(r);
            }
        }
        rows = live;
        if rows.is_empty() {
            return None;
        }
        let mut best: Option<(usize, usize)> = None;
        for j in 0..natoms {
            let pos = rows.iter().filter(|r| r.c[j] > 0).count();
            let neg = rows.iter().filter(|r| r.c[j] < 0).count();
            if pos + neg == 0 {
                continue;
            }
            let cost = pos * neg;
            if best.is_none_or(|(_, bc)| cost < bc) {
                best = Some((j, cost));
            }
        }
        let j = best?.0;
        let mut next: Vec<Row> = rows.iter().filter(|r| r.c[j] == 0).cloned().collect();
        let pos: Vec<&Row> = rows.iter().filter(|r| r.c[j] > 0).collect();
        let neg: Vec<&Row> = rows.iter().filter(|r| r.c[j] < 0).collect();
        for p in &pos {
            for n in &neg {
                next.push(combine(p, n, j)?);
                if next.len() > MAX_ROWS {
                    return None;
                }
            }
        }
        rows = next;
    }
}

impl Engine {
    fn lin_const(&mut self, name: &str) -> ExprId {
        let n = self.k.store.name(name);
        self.cnst(n, &[])
    }

    fn big_nat_lit(&mut self, v: i128) -> ExprId {
        let n = Nat::parse_decimal(&v.max(0).to_string()).unwrap_or_else(Nat::zero);
        self.k.store.mk_nat_lit(n)
    }

    fn lit_value(&self, e: ExprId) -> Option<i128> {
        match self.k.store.kind(e) {
            ExprKind::NatLit(n) => self.k.store.nat(n).to_string().parse::<i128>().ok(),
            _ if self.k.store.is_const_named(e, self.n.nat_zero) => Some(0),
            _ => None,
        }
    }

    /// The `lin::expr` reifying `t`, and its linear form over `atoms`.
    fn reify(&mut self, t: ExprId, atoms: &mut Vec<ExprId>) -> (ExprId, Linear) {
        let t = self.instantiate(t);
        if let Some(v) = self.lit_value(t) {
            let c = self.lin_const("Lin.expr.lit");
            let lit = self.big_nat_lit(v);
            return (
                self.app(c, &[lit]),
                Linear {
                    coeffs: Vec::new(),
                    constant: v,
                },
            );
        }
        let (f, args) = self.k.store.app_args(t);
        let head = self.k.store.const_name(f);
        if head == Some(self.n.nat_add) && args.len() == 2 {
            let (a, la) = self.reify(args[0], atoms);
            let (b, lb) = self.reify(args[1], atoms);
            let c = self.lin_const("Lin.expr.add");
            let n = la.coeffs.len().max(lb.coeffs.len());
            let coeffs = (0..n)
                .map(|j| {
                    la.coeffs.get(j).copied().unwrap_or(0) + lb.coeffs.get(j).copied().unwrap_or(0)
                })
                .collect();
            return (
                self.app(c, &[a, b]),
                Linear {
                    coeffs,
                    constant: la.constant + lb.constant,
                },
            );
        }
        if head == Some(self.n.nat_mul) && args.len() == 2 {
            let scaled = |l: Linear, k: i128| Linear {
                coeffs: l.coeffs.iter().map(|x| x.saturating_mul(k)).collect(),
                constant: l.constant.saturating_mul(k),
            };
            if let Some(k) = self.lit_value(args[0]) {
                let (b, lb) = self.reify(args[1], atoms);
                let c = self.lin_const("Lin.expr.mul");
                let kl = self.big_nat_lit(k);
                return (self.app(c, &[kl, b]), scaled(lb, k));
            }
            if let Some(k) = self.lit_value(args[1]) {
                let (a, la) = self.reify(args[0], atoms);
                let c = self.lin_const("Lin.expr.mulr");
                let kl = self.big_nat_lit(k);
                return (self.app(c, &[a, kl]), scaled(la, k));
            }
        }
        if head == Some(self.n.nat_succ) && args.len() == 1 {
            let (a, la) = self.reify(args[0], atoms);
            let c = self.lin_const("Lin.expr.suc");
            return (
                self.app(c, &[a]),
                Linear {
                    coeffs: la.coeffs,
                    constant: la.constant + 1,
                },
            );
        }
        let i = match atoms.iter().position(|&a| a == t) {
            Some(i) => i,
            None => {
                atoms.push(t);
                atoms.len() - 1
            }
        };
        let c = self.lin_const("Lin.expr.var");
        let idx = self.nat_lit(i as u64);
        let mut coeffs = vec![0; i + 1];
        coeffs[i] = 1;
        (
            self.app(c, &[idx]),
            Linear {
                coeffs,
                constant: 0,
            },
        )
    }

    fn is_nat_type(&mut self, ty: ExprId) -> FR<bool> {
        let w = self.whnf(ty)?;
        Ok(self.k.store.is_const_named(w, self.n.nat))
    }

    /// Splits a hypothesis into facts and disequalities.
    fn facts_of(
        &mut self,
        proof: ExprId,
        ty: ExprId,
        facts: &mut Vec<Fact>,
        diseqs: &mut Vec<(ExprId, ExprId, ExprId)>,
        depth: u32,
    ) -> FR<()> {
        if depth == 0 {
            return Ok(());
        }
        let ty = self.instantiate(ty);
        let (le, lt, and, eq) = (self.n.nat_le, self.n.nat_lt, self.n.and, self.n.eq);
        if let Some(a) = self.match_app(ty, le, 2) {
            facts.push(Fact {
                lhs: a[0],
                rhs: a[1],
                proof,
            });
            return Ok(());
        }
        if let Some(a) = self.match_app(ty, lt, 2) {
            let s = self.cnst(self.n.nat_succ, &[]);
            let sa = self.app(s, &[a[0]]);
            facts.push(Fact {
                lhs: sa,
                rhs: a[1],
                proof,
            });
            return Ok(());
        }
        if let Some(a) = self.match_app(ty, eq, 3) {
            if self.is_nat_type(a[0])? {
                let le_of = self.lin_const("Nat.le_of_eq");
                let ge_of = self.lin_const("Nat.ge_of_eq");
                let p1 = self.app(le_of, &[a[1], a[2], proof]);
                let p2 = self.app(ge_of, &[a[1], a[2], proof]);
                facts.push(Fact {
                    lhs: a[1],
                    rhs: a[2],
                    proof: p1,
                });
                facts.push(Fact {
                    lhs: a[2],
                    rhs: a[1],
                    proof: p2,
                });
            }
            return Ok(());
        }
        if let Some(a) = self.match_app(ty, and, 2) {
            let l = self.lin_const("And.left");
            let r = self.lin_const("And.right");
            let pl = self.app(l, &[a[0], a[1], proof]);
            let pr = self.app(r, &[a[0], a[1], proof]);
            self.facts_of(pl, a[0], facts, diseqs, depth - 1)?;
            return self.facts_of(pr, a[1], facts, diseqs, depth - 1);
        }
        if let Some(p) = self.match_not(ty) {
            if let Some(a) = self.match_app(p, le, 2) {
                let c = self.lin_const("Nat.not_le");
                let pr = self.app(c, &[a[0], a[1], proof]);
                let ltc = self.cnst(lt, &[]);
                let lt_ty = self.app(ltc, &[a[1], a[0]]);
                return self.facts_of(pr, lt_ty, facts, diseqs, depth - 1);
            }
            if let Some(a) = self.match_app(p, lt, 2) {
                let c = self.lin_const("Nat.not_lt");
                let pr = self.app(c, &[a[0], a[1], proof]);
                facts.push(Fact {
                    lhs: a[1],
                    rhs: a[0],
                    proof: pr,
                });
                return Ok(());
            }
            if let Some(a) = self.match_app(p, eq, 3) {
                if self.is_nat_type(a[0])? {
                    diseqs.push((a[1], a[2], proof));
                }
            }
        }
        Ok(())
    }

    /// A proof of `false` from `facts`, splitting on disequalities first.
    fn lia_contra(
        &mut self,
        facts: &[Fact],
        diseqs: &[(ExprId, ExprId, ExprId)],
    ) -> FR<Option<ExprId>> {
        self.tick()?;
        if diseqs.len() > MAX_SPLITS {
            return self.lia_contra(facts, &diseqs[..MAX_SPLITS]);
        }
        if let Some((&(a, b, h), rest)) = diseqs.split_first() {
            let ltc = self.cnst(self.n.nat_lt, &[]);
            let ab = self.app(ltc, &[a, b]);
            let ba = self.app(ltc, &[b, a]);
            let h1 = self.mk_local("h1", ab, BinderInfo::Default);
            let h2 = self.mk_local("h2", ba, BinderInfo::Default);
            let s = self.cnst(self.n.nat_succ, &[]);
            let mut f1 = facts.to_vec();
            let sa = self.app(s, &[a]);
            f1.push(Fact {
                lhs: sa,
                rhs: b,
                proof: h1,
            });
            let p1 = match self.lia_contra(&f1, rest)? {
                Some(p) => p,
                None => return Ok(None),
            };
            let mut f2 = facts.to_vec();
            let sb = self.app(s, &[b]);
            f2.push(Fact {
                lhs: sb,
                rhs: a,
                proof: h2,
            });
            let p2 = match self.lia_contra(&f2, rest)? {
                Some(p) => p,
                None => return Ok(None),
            };
            let l1 = self.k.store.mk_lambda_fvars(&[h1], p1);
            let l2 = self.k.store.mk_lambda_fvars(&[h2], p2);
            let split = self.lin_const("Nat.lt_or_gt_of_ne");
            let or = self.app(split, &[a, b, h]);
            let elim = self.lin_const("Or.elim");
            let f = self.false_prop();
            return Ok(Some(self.app(elim, &[ab, ba, f, or, l1, l2])));
        }
        let mut atoms = Vec::new();
        let mut sides = Vec::new();
        let mut exprs = Vec::new();
        for fct in facts {
            let (a, la) = self.reify(fct.lhs, &mut atoms);
            let (b, lb) = self.reify(fct.rhs, &mut atoms);
            exprs.push((a, b));
            sides.push(la);
            sides.push(lb);
        }
        let natoms = atoms.len();
        let mut fuel = 20_000u64;
        let mult = match fourier_motzkin(&sides, natoms, &mut fuel) {
            Some(m) => m,
            None => return Ok(None),
        };
        let mut lsum = vec![0i128; natoms];
        let mut rsum = vec![0i128; natoms];
        let (mut lc, mut rc) = (0i128, 0i128);
        for (i, &k) in mult.iter().enumerate() {
            if k < 0 {
                return Ok(None);
            }
            let (l, r) = (&sides[2 * i], &sides[2 * i + 1]);
            for j in 0..natoms {
                lsum[j] =
                    lsum[j].saturating_add(k.saturating_mul(l.coeffs.get(j).copied().unwrap_or(0)));
                rsum[j] =
                    rsum[j].saturating_add(k.saturating_mul(r.coeffs.get(j).copied().unwrap_or(0)));
            }
            lc = lc.saturating_add(k.saturating_mul(l.constant));
            rc = rc.saturating_add(k.saturating_mul(r.constant));
        }
        if (0..natoms).any(|j| rsum[j] > lsum[j]) || rc.saturating_add(1) > lc {
            return Ok(None);
        }
        let nat = self.nat_ty();
        let zero = self.k.store.level_zero();
        let cnstr_ty = self.lin_const("Lin.cnstr");
        let le_c = self.lin_const("Lin.cnstr.le");
        let nil = self.cnst(self.n.list_nil, &[zero]);
        let cons = self.cnst(self.n.list_cons, &[zero]);
        let mut env = self.app(nil, &[nat]);
        for &a in atoms.iter().rev() {
            env = self.app(cons, &[nat, a, env]);
        }
        let mut tails = Vec::new();
        let mut cs = self.app(nil, &[cnstr_ty]);
        tails.push(cs);
        for &(a, b) in exprs.iter().rev() {
            let c = self.app(le_c, &[a, b]);
            cs = self.app(cons, &[cnstr_ty, c, cs]);
            tails.push(cs);
        }
        tails.reverse();
        let mut ls = self.app(nil, &[nat]);
        for &k in mult.iter().rev() {
            let lit = self.big_nat_lit(k);
            ls = self.app(cons, &[nat, lit, ls]);
        }
        let z = if natoms > 0 {
            let mul = self.lin_const("Lin.expr.mul");
            let var = self.lin_const("Lin.expr.var");
            let idx = self.nat_lit(natoms as u64 - 1);
            let v = self.app(var, &[idx]);
            let zero_lit = self.nat_lit(0);
            self.app(mul, &[zero_lit, v])
        } else {
            let lit = self.lin_const("Lin.expr.lit");
            let zero_lit = self.nat_lit(0);
            self.app(lit, &[zero_lit])
        };
        let holds = self.lin_const("Lin.holds");
        let le = self.cnst(self.n.nat_le, &[]);
        let and_intro = self.cnst(self.n.and_intro, &[]);
        let mut hp = self.cnst(self.n.true_intro, &[]);
        for (i, fct) in facts.iter().enumerate().rev() {
            let p = self.app(le, &[fct.lhs, fct.rhs]);
            let q = self.app(holds, &[env, tails[i + 1]]);
            hp = self.app(and_intro, &[p, q, fct.proof, hp]);
        }
        let bt = self.bool_ty();
        let t = self.cnst(self.n.bool_true, &[]);
        let refl = self.mk_refl(bt, t)?;
        let sound = self.lin_const("Lin.sound");
        Ok(Some(self.app(sound, &[env, cs, ls, z, refl, hp])))
    }

    /// Proves `a <= b` by refuting `b < a`.
    fn lia_by_contra(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        x: ExprId,
        y: ExprId,
        depth: u32,
    ) -> FR<Option<ExprId>> {
        let ltc = self.cnst(self.n.nat_lt, &[]);
        let neg = self.app(ltc, &[y, x]);
        let h = self.mk_local("h", neg, BinderInfo::Default);
        let mut hs = hyps.to_vec();
        hs.push((h, neg));
        let f = self.false_prop();
        match self.lia_prove(&hs, f, depth - 1)? {
            Some(p) => {
                let lam = self.k.store.mk_lambda_fvars(&[h], p);
                let c = self.lin_const("Nat.le_by_contra");
                Ok(Some(self.app(c, &[x, y, lam])))
            }
            None => Ok(None),
        }
    }

    /// `p or q` by cases on a `Decidable p` instance: `p` itself, or `q` from `not p`.
    fn lia_or(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        p: ExprId,
        q: ExprId,
        depth: u32,
    ) -> FR<Option<ExprId>> {
        let inst = match self.decide_inst(p, 8)? {
            Some(i) => i,
            None => return Ok(None),
        };
        let np = self.mk_not(p);
        let hn = self.mk_local("hn", np, BinderInfo::Default);
        let mut hs = hyps.to_vec();
        hs.push((hn, np));
        let pq = match self.lia_prove(&hs, q, depth - 1)? {
            Some(x) => x,
            None => return Ok(None),
        };
        let orc = self.mk_or(p, q);
        let inr = self.cnst(self.n.or_inr, &[]);
        let inl = self.cnst(self.n.or_inl, &[]);
        let right = self.app(inr, &[p, q, pq]);
        let on_false = self.k.store.mk_lambda_fvars(&[hn], right);
        let hp = self.mk_local("hp", p, BinderInfo::Default);
        let left = self.app(inl, &[p, q, hp]);
        let on_true = self.k.store.mk_lambda_fvars(&[hp], left);
        let dec = self.cnst(self.n.decidable, &[]);
        let dty = self.app(dec, &[p]);
        let w = self.mk_local("_", dty, BinderInfo::Default);
        let motive = self.k.store.mk_lambda_fvars(&[w], orc);
        let rec = self.lin_const_levels("Decidable.rec", &[self.k.store.level_zero()]);
        Ok(Some(self.app(rec, &[p, motive, on_false, on_true, inst])))
    }

    fn lin_const_levels(&mut self, name: &str, levels: &[fol_kernel::LevelId]) -> ExprId {
        let n = self.k.store.name(name);
        self.cnst(n, levels)
    }

    /// A proof of `target` by linear arithmetic, given hypotheses as (proof, type).
    pub(crate) fn lia_prove(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        target: ExprId,
        depth: u32,
    ) -> FR<Option<ExprId>> {
        self.tick()?;
        if depth == 0 {
            return Ok(None);
        }
        let target = self.instantiate(target);
        let (le, lt, and, eq) = (self.n.nat_le, self.n.nat_lt, self.n.and, self.n.eq);
        if self.k.store.is_const_named(target, self.n.false_) {
            let mut facts = Vec::new();
            let mut diseqs = Vec::new();
            for &(p, t) in hyps {
                self.facts_of(p, t, &mut facts, &mut diseqs, 8)?;
            }
            return self.lia_contra(&facts, &diseqs);
        }
        if self.k.store.is_const_named(target, self.n.true_) {
            return Ok(Some(self.cnst(self.n.true_intro, &[])));
        }
        if let Some(a) = self.match_app(target, and, 2) {
            let p = self.lia_prove(hyps, a[0], depth - 1)?;
            let q = self.lia_prove(hyps, a[1], depth - 1)?;
            return Ok(match (p, q) {
                (Some(p), Some(q)) => {
                    let c = self.cnst(self.n.and_intro, &[]);
                    Some(self.app(c, &[a[0], a[1], p, q]))
                }
                _ => None,
            });
        }
        let or = self.n.or;
        if let Some(a) = self.match_app(target, or, 2) {
            return self.lia_or(hyps, a[0], a[1], depth);
        }
        if let Some(a) = self.match_app(target, le, 2) {
            return self.lia_by_contra(hyps, a[0], a[1], depth);
        }
        if let Some(a) = self.match_app(target, lt, 2) {
            let s = self.cnst(self.n.nat_succ, &[]);
            let sa = self.app(s, &[a[0]]);
            return self.lia_by_contra(hyps, sa, a[1], depth);
        }
        if let Some(a) = self.match_app(target, eq, 3) {
            if !self.is_nat_type(a[0])? {
                return Ok(None);
            }
            let le_c = self.cnst(le, &[]);
            let ab = self.app(le_c, &[a[1], a[2]]);
            let ba = self.app(le_c, &[a[2], a[1]]);
            let p = self.lia_prove(hyps, ab, depth - 1)?;
            let q = self.lia_prove(hyps, ba, depth - 1)?;
            return Ok(match (p, q) {
                (Some(p), Some(q)) => {
                    let c = self.lin_const("Nat.le_antisymm");
                    Some(self.app(c, &[a[1], a[2], p, q]))
                }
                _ => None,
            });
        }
        let t = self.whnf_pi(target)?;
        if let ExprKind::Pi(n, _, d, b) = self.k.store.kind(t) {
            if !crate::render::has_bvar(&self.k.store, b, 0) && self.is_prop(d)? {
                let name = self.k.store.render_name(n);
                let h = self.mk_local(&name, d, BinderInfo::Default);
                let body = self.k.store.instantiate1(b, h);
                let mut hs = hyps.to_vec();
                hs.push((h, d));
                return Ok(self
                    .lia_prove(&hs, body, depth - 1)?
                    .map(|p| self.k.store.mk_lambda_fvars(&[h], p)));
            }
        }
        Ok(None)
    }

    pub fn tac_lia(&mut self, g: &Goal, span: Span) -> TF<()> {
        self.lia_auto(g, span)
    }
}
