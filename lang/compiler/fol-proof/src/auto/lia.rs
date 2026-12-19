//! `lia`: linear arithmetic over `nat`, proved by a kernel-checked certificate.
//!
//! Hypotheses and the negated goal become facts `lhs <= rhs`; Fourier–Motzkin
//! elimination (with `x >= 0` for every atom) finds non-negative multipliers
//! whose combination is contradictory. The proof is
//! `lin::sound env cs ls z rfl holds`: the kernel evaluates `lin::check` on the
//! reified constraints and the multipliers, so a wrong certificate is rejected,
//! never trusted.
//!
//! When the rational search fails, it runs again with integer tightening: a
//! constraint `c.x + k <= 0` whose coefficients share a gcd `g` that does not
//! divide `k` becomes the cut `(c/g).x + ceil(k/g) <= 0`, both for the input
//! facts and for every combined row. Each cut is a step of the certificate,
//! `lin::run_sound env st cs ls z rfl holds`, and the kernel checks it with
//! `lin::cut_ok` before the final combination.

use fol_kernel::hash::FxSet;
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

/// The fact `c.x + k <= 0` cut from the combination `m` of earlier facts by `g`.
#[derive(Clone, Debug)]
struct Cut {
    m: Vec<i128>,
    g: i128,
    c: Vec<i128>,
    k: i128,
}

/// Cuts in derivation order, then multipliers over the input facts and the
/// cuts whose combination is `0 >= k > 0`.
#[derive(Clone, Debug)]
struct Cert {
    cuts: Vec<Cut>,
    m: Vec<i128>,
}

/// A fact as the kernel reads it: `lk + lc.x <= rk + rc.x`.
type Sides = (Vec<i128>, i128, Vec<i128>, i128);

const MAX_ROWS: usize = 4000;
const MAX_SPLITS: usize = 4;
const MAX_CUTS: usize = 64;

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    if a == 0 {
        return b;
    }
    if b == 0 {
        return a;
    }
    let shift = (a | b).trailing_zeros();
    a >>= a.trailing_zeros();
    loop {
        b >>= b.trailing_zeros();
        if a > b {
            core::mem::swap(&mut a, &mut b);
        }
        b -= a;
        if b == 0 {
            return a << shift;
        }
    }
}

fn normalize(r: &mut Row) {
    let mut g = 0u128;
    for &x in r.c.iter().chain(r.m.iter()) {
        g = gcd_u128(g, x.unsigned_abs());
        if g == 1 {
            return;
        }
    }
    g = gcd_u128(g, r.k.unsigned_abs());
    if let Ok(g) = i128::try_from(g) {
        if g > 1 {
            for x in r.c.iter_mut().chain(r.m.iter_mut()) {
                *x /= g;
            }
            r.k /= g;
        }
    }
}

fn at(v: &[i128], i: usize) -> i128 {
    v.get(i).copied().unwrap_or(0)
}

fn combine(p: &Row, n: &Row, j: usize) -> Option<Row> {
    let a = n.c[j].checked_neg()?;
    let b = p.c[j];
    let mut c = Vec::with_capacity(p.c.len());
    if let (Ok(a32), Ok(b32)) = (i32::try_from(a), i32::try_from(b)) {
        if a32 == 1 && b32 == 1 {
            for (&x, &y) in p.c.iter().zip(n.c.iter()) {
                c.push(x.checked_add(y)?);
            }
            let len = p.m.len().max(n.m.len());
            let mut m = Vec::with_capacity(len);
            for i in 0..len {
                m.push(at(&p.m, i).checked_add(at(&n.m, i))?);
            }
            let k = p.k.checked_add(n.k)?;
            let mut r = Row { c, k, m };
            normalize(&mut r);
            return Some(r);
        }
        let a64 = a32 as i64;
        let b64 = b32 as i64;
        let mut fast_ok = true;
        for (&x, &y) in p.c.iter().zip(n.c.iter()) {
            if let (Ok(x32), Ok(y32)) = (i32::try_from(x), i32::try_from(y)) {
                c.push(((x32 as i64) * a64 + (y32 as i64) * b64) as i128);
            } else {
                fast_ok = false;
                break;
            }
        }
        if fast_ok {
            let len = p.m.len().max(n.m.len());
            let mut m = Vec::with_capacity(len);
            for i in 0..len {
                let px = at(&p.m, i);
                let ny = at(&n.m, i);
                if let (Ok(x32), Ok(y32)) = (i32::try_from(px), i32::try_from(ny)) {
                    m.push(((x32 as i64) * a64 + (y32 as i64) * b64) as i128);
                } else {
                    m.push(px.checked_mul(a)?.checked_add(ny.checked_mul(b)?)?);
                }
            }
            let k = p.k.checked_mul(a)?.checked_add(n.k.checked_mul(b)?)?;
            let mut r = Row { c, k, m };
            normalize(&mut r);
            return Some(r);
        }
        c.clear();
    }
    for (&x, &y) in p.c.iter().zip(n.c.iter()) {
        c.push(x.checked_mul(a)?.checked_add(y.checked_mul(b)?)?);
    }
    let len = p.m.len().max(n.m.len());
    let mut m = Vec::with_capacity(len);
    for i in 0..len {
        m.push(
            at(&p.m, i)
                .checked_mul(a)?
                .checked_add(at(&n.m, i).checked_mul(b)?)?,
        );
    }
    let k = p.k.checked_mul(a)?.checked_add(n.k.checked_mul(b)?)?;
    let mut r = Row { c, k, m };
    normalize(&mut r);
    Some(r)
}

/// Replaces `r` by its cut when the gcd of its coefficients does not divide
/// its constant, recording the cut as a new fact.
fn tighten(r: Row, nf: usize, cuts: &mut Vec<Cut>) -> Row {
    let g_u =
        r.c.iter()
            .fold(0u128, |a, &x| gcd_u128(a, x.unsigned_abs()));
    let Ok(g) = i128::try_from(g_u) else {
        return r;
    };
    if g <= 1 || r.k.rem_euclid(g) == 0 || cuts.len() >= MAX_CUTS {
        return r;
    }
    let Some(k) = r.k.div_euclid(g).checked_add(1) else {
        return r;
    };
    let c: Vec<i128> = r.c.iter().map(|&x| x / g).collect();
    let idx = nf + cuts.len();
    let mut m = vec![0; idx + 1];
    m[idx] = 1;
    cuts.push(Cut {
        m: r.m,
        g,
        c: c.clone(),
        k,
    });
    Row { c, k, m }
}

/// The certificate without the cuts its final combination never reaches.
fn prune(cert: Cert, nf: usize) -> Cert {
    let mut used = vec![false; cert.cuts.len()];
    for (t, u) in used.iter_mut().enumerate() {
        *u = at(&cert.m, nf + t) != 0;
    }
    for t in (0..cert.cuts.len()).rev() {
        if used[t] {
            let m = &cert.cuts[t].m;
            for (s, u) in used.iter_mut().enumerate().take(t) {
                *u |= at(m, nf + s) != 0;
            }
        }
    }
    let keep: Vec<usize> = (0..cert.cuts.len()).filter(|&t| used[t]).collect();
    let remap = |m: &[i128]| -> Vec<i128> {
        let mut out: Vec<i128> = (0..nf).map(|i| at(m, i)).collect();
        out.extend(keep.iter().map(|&t| at(m, nf + t)));
        out
    };
    let cuts = keep
        .iter()
        .map(|&t| Cut {
            m: remap(&cert.cuts[t].m),
            ..cert.cuts[t].clone()
        })
        .collect();
    Cert {
        cuts,
        m: remap(&cert.m),
    }
}

/// `m` in the order of the kernel's list after `t` cuts: the newest cut first,
/// the input facts last.
fn cut_order(m: &[i128], nf: usize, t: usize) -> Vec<i128> {
    (0..t)
        .rev()
        .map(|s| at(m, nf + s))
        .chain((0..nf).map(|i| at(m, i)))
        .collect()
}

/// The sides of the cut `c.x + k <= 0`.
fn cut_sides(cut: &Cut) -> Option<Sides> {
    let pos = cut.c.iter().map(|&x| x.max(0)).collect();
    let neg = cut
        .c
        .iter()
        .map(|&x| x.checked_neg().map(|n| n.max(0)))
        .collect::<Option<Vec<_>>>()?;
    let neg_k = cut.k.checked_neg()?.max(0);
    Some((pos, cut.k.max(0), neg, neg_k))
}

/// `m` applied to `facts`, as `lin::suml` and `lin::sumr` build it.
fn comb(facts: &[Sides], m: &[i128], natoms: usize) -> Option<Sides> {
    if m.iter().any(|&k| k < 0) || m.iter().skip(facts.len()).any(|&k| k != 0) {
        return None;
    }
    let mut s: Sides = (vec![0; natoms], 0, vec![0; natoms], 0);
    for (f, &k) in facts.iter().zip(m) {
        for j in 0..natoms {
            s.0[j] = s.0[j].checked_add(k.checked_mul(at(&f.0, j))?)?;
            s.2[j] = s.2[j].checked_add(k.checked_mul(at(&f.2, j))?)?;
        }
        s.1 = s.1.checked_add(k.checked_mul(f.1)?)?;
        s.3 = s.3.checked_add(k.checked_mul(f.3)?)?;
    }
    Some(s)
}

/// Evaluates `lin::run` on the certificate, as the kernel will.
fn cert_holds(sides: &[Linear], natoms: usize, cert: &Cert) -> Option<()> {
    let mut facts: Vec<Sides> = sides
        .chunks(2)
        .map(|p| {
            (
                p[0].coeffs.clone(),
                p[0].constant,
                p[1].coeffs.clone(),
                p[1].constant,
            )
        })
        .collect();
    for cut in &cert.cuts {
        let (a, ak, b, bk) = comb(&facts, &cut.m, natoms)?;
        let d = cut_sides(cut)?;
        for j in 0..natoms {
            let lhs = b[j].checked_add(cut.g.checked_mul(at(&d.0, j))?)?;
            let rhs = a[j].checked_add(cut.g.checked_mul(at(&d.2, j))?)?;
            (lhs <= rhs).then_some(())?;
        }
        let lhs = bk.checked_add(cut.g.checked_mul(d.1)?)?.checked_add(1)?;
        let rhs = cut
            .g
            .checked_mul(d.3)?
            .checked_add(cut.g)?
            .checked_add(ak)?;
        (lhs <= rhs).then_some(())?;
        facts.push(d);
    }
    let (a, ak, b, bk) = comb(&facts, &cert.m, natoms)?;
    ((0..natoms).all(|j| b[j] <= a[j]) && bk.checked_add(1)? <= ak).then_some(())
}

/// Multipliers over the input facts whose combination is `0 >= k > 0`, if
/// any. With `cut`, constraints are tightened as they are derived, and an atom
/// whose upper or lower bounds all have coefficient 1 is eliminated first.
fn fourier_motzkin(sides: &[Linear], natoms: usize, fuel: &mut u64, cut: bool) -> Option<Cert> {
    let nf = sides.len() / 2;
    let mut cuts = Vec::new();
    let mut rows = Vec::new();
    for i in 0..nf {
        let (l, r) = (&sides[2 * i], &sides[2 * i + 1]);
        let mut c = vec![0i128; natoms];
        for (j, slot) in c.iter_mut().enumerate() {
            *slot = l
                .coeffs
                .get(j)
                .copied()
                .unwrap_or(0)
                .checked_sub(r.coeffs.get(j).copied().unwrap_or(0))?;
        }
        let mut m = vec![0i128; nf];
        m[i] = 1;
        let row = Row {
            c,
            k: l.constant.checked_sub(r.constant)?,
            m,
        };
        rows.push(if cut {
            tighten(row, nf, &mut cuts)
        } else {
            row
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
        let mut live: Vec<Row> = Vec::with_capacity(rows.len());
        let mut seen: FxSet<(Vec<i128>, i128)> = FxSet::default();
        for r in rows {
            if r.c.iter().all(|&x| x == 0) {
                if r.k > 0 && r.m.iter().any(|&x| x != 0) {
                    return Some(Cert { cuts, m: r.m });
                }
            } else if seen.insert((r.c.clone(), r.k)) {
                live.push(r);
            }
        }
        rows = live;
        if rows.is_empty() {
            return None;
        }
        let mut best: Option<(usize, (bool, usize))> = None;
        for j in 0..natoms {
            let mut pos = 0usize;
            let mut neg = 0usize;
            let mut all_le_one = true;
            let mut all_ge_neg_one = true;
            for r in &rows {
                let v = r.c[j];
                if v > 0 {
                    pos += 1;
                    if v > 1 {
                        all_le_one = false;
                    }
                } else if v < 0 {
                    neg += 1;
                    if v < -1 {
                        all_ge_neg_one = false;
                    }
                }
            }
            if pos + neg == 0 {
                continue;
            }
            let exact = all_le_one || all_ge_neg_one;
            let cost = (cut && !exact, pos * neg);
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
                let r = combine(p, n, j)?;
                next.push(if cut { tighten(r, nf, &mut cuts) } else { r });
                if next.len() > MAX_ROWS {
                    return None;
                }
            }
        }
        rows = next;
    }
}

/// Extracts a concrete non-negative integer assignment satisfying all linear
/// constraints in `sides` by recording the Fourier–Motzkin elimination stack
/// and back-substituting when no contradiction exists.
fn find_counterexample(sides: &[Linear], natoms: usize) -> Option<Vec<i128>> {
    if natoms == 0 || natoms > 32 {
        return None;
    }
    let nf = sides.len() / 2;
    let mut orig: Vec<(Vec<i128>, i128)> = Vec::with_capacity(nf + natoms);
    for i in 0..nf {
        let (l, r) = (&sides[2 * i], &sides[2 * i + 1]);
        let mut c = vec![0i128; natoms];
        for (j, slot) in c.iter_mut().enumerate() {
            *slot = l
                .coeffs
                .get(j)
                .copied()
                .unwrap_or(0)
                .checked_sub(r.coeffs.get(j).copied().unwrap_or(0))?;
        }
        orig.push((c, l.constant.checked_sub(r.constant)?));
    }
    for j in 0..natoms {
        let mut c = vec![0i128; natoms];
        c[j] = -1;
        orig.push((c, 0));
    }
    type FmRow = (Vec<i128>, i128);
    let mut rows = orig.clone();
    let mut stack: Vec<(usize, Vec<FmRow>)> = Vec::new();
    let mut fuel = 8_000usize;
    loop {
        if fuel == 0 {
            return None;
        }
        fuel -= 1;
        let mut live = Vec::new();
        for r in rows {
            if r.0.iter().all(|&x| x == 0) {
                if r.1 > 0 {
                    return None;
                }
            } else if !live.contains(&r) {
                live.push(r);
            }
        }
        rows = live;
        if rows.is_empty() {
            break;
        }
        let mut best: Option<(usize, usize)> = None;
        for j in 0..natoms {
            let pos = rows.iter().filter(|r| r.0[j] > 0).count();
            let neg = rows.iter().filter(|r| r.0[j] < 0).count();
            if pos + neg == 0 {
                continue;
            }
            let cost = pos * neg;
            if best.is_none_or(|(_, bc)| cost < bc) {
                best = Some((j, cost));
            }
        }
        let j = best?.0;
        stack.push((j, rows.clone()));
        let mut next: Vec<(Vec<i128>, i128)> =
            rows.iter().filter(|r| r.0[j] == 0).cloned().collect();
        let pos: Vec<&(Vec<i128>, i128)> = rows.iter().filter(|r| r.0[j] > 0).collect();
        let neg: Vec<&(Vec<i128>, i128)> = rows.iter().filter(|r| r.0[j] < 0).collect();
        for p in &pos {
            for n in &neg {
                let a = n.0[j].checked_neg()?;
                let b = p.0[j];
                let mut c = Vec::with_capacity(natoms);
                for k in 0..natoms {
                    c.push(p.0[k].checked_mul(a)?.checked_add(n.0[k].checked_mul(b)?)?);
                }
                let kv = p.1.checked_mul(a)?.checked_add(n.1.checked_mul(b)?)?;
                let mut g = kv.unsigned_abs();
                for &x in &c {
                    g = gcd_u128(g, x.unsigned_abs());
                }
                if let Ok(g) = i128::try_from(g) {
                    if g > 1 {
                        for x in &mut c {
                            *x /= g;
                        }
                        next.push((c, kv / g));
                    } else {
                        next.push((c, kv));
                    }
                } else {
                    next.push((c, kv));
                }
                if next.len() > 2000 {
                    return None;
                }
            }
        }
        rows = next;
    }
    let mut vals = vec![0i128; natoms];
    for (j, step_rows) in stack.into_iter().rev() {
        let mut lo: i128 = 0;
        let mut hi: Option<i128> = None;
        for (c, k) in &step_rows {
            if c[j] == 0 {
                continue;
            }
            let mut rest = *k;
            for (idx, &coeff) in c.iter().enumerate() {
                if idx != j {
                    rest = rest.checked_add(coeff.checked_mul(vals[idx])?)?;
                }
            }
            if c[j] > 0 {
                let bound = rest.checked_neg()?.div_euclid(c[j]);
                hi = Some(match hi {
                    Some(cur) => cur.min(bound),
                    None => bound,
                });
            } else {
                let d = c[j].checked_neg()?;
                let bound = if rest <= 0 {
                    0
                } else {
                    rest.checked_add(d)?.checked_sub(1)? / d
                };
                lo = lo.max(bound);
            }
        }
        if let Some(h) = hi {
            if lo > h {
                return None;
            }
            vals[j] = lo;
        } else {
            vals[j] = lo;
        }
    }
    // Verify the concrete assignment satisfies every original constraint.
    for (c, k) in &orig {
        let mut sum = *k;
        for (idx, &coeff) in c.iter().enumerate() {
            sum = sum.checked_add(coeff.checked_mul(vals[idx])?)?;
        }
        if sum > 0 {
            return None;
        }
    }
    Some(vals)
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
            let mark = atoms.len();
            let (a, la) = self.reify(args[0], atoms);
            let (b, lb) = self.reify(args[1], atoms);
            let n = la.coeffs.len().max(lb.coeffs.len());
            let coeffs = (0..n)
                .map(|j| {
                    la.coeffs
                        .get(j)
                        .copied()
                        .unwrap_or(0)
                        .checked_add(lb.coeffs.get(j).copied().unwrap_or(0))
                })
                .collect::<Option<Vec<_>>>();
            let constant = la.constant.checked_add(lb.constant);
            if let (Some(coeffs), Some(constant)) = (coeffs, constant) {
                let c = self.lin_const("Lin.expr.add");
                return (self.app(c, &[a, b]), Linear { coeffs, constant });
            }
            atoms.truncate(mark);
        }
        if head == Some(self.n.nat_mul) && args.len() == 2 {
            let try_scaled = |l: &Linear, k: i128| -> Option<Linear> {
                let coeffs = l
                    .coeffs
                    .iter()
                    .map(|x| x.checked_mul(k))
                    .collect::<Option<Vec<_>>>()?;
                let constant = l.constant.checked_mul(k)?;
                Some(Linear { coeffs, constant })
            };
            if let Some(k) = self.lit_value(args[0]) {
                let mark = atoms.len();
                let (b, lb) = self.reify(args[1], atoms);
                if let Some(lin) = try_scaled(&lb, k) {
                    let c = self.lin_const("Lin.expr.mul");
                    let kl = self.big_nat_lit(k);
                    return (self.app(c, &[kl, b]), lin);
                }
                atoms.truncate(mark);
            }
            if let Some(k) = self.lit_value(args[1]) {
                let mark = atoms.len();
                let (a, la) = self.reify(args[0], atoms);
                if let Some(lin) = try_scaled(&la, k) {
                    let c = self.lin_const("Lin.expr.mulr");
                    let kl = self.big_nat_lit(k);
                    return (self.app(c, &[a, kl]), lin);
                }
                atoms.truncate(mark);
            }
        }
        if head == Some(self.n.nat_succ) && args.len() == 1 {
            let mark = atoms.len();
            let (a, la) = self.reify(args[0], atoms);
            if let Some(constant) = la.constant.checked_add(1) {
                let c = self.lin_const("Lin.expr.suc");
                return (
                    self.app(c, &[a]),
                    Linear {
                        coeffs: la.coeffs,
                        constant,
                    },
                );
            }
            atoms.truncate(mark);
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
        let nf = facts.len();
        let mut fuel = 20_000u64;
        let found = fourier_motzkin(&sides, natoms, &mut fuel, false)
            .or_else(|| fourier_motzkin(&sides, natoms, &mut fuel, true));
        let cert = match found.map(|c| prune(c, nf)) {
            Some(c) if cert_holds(&sides, natoms, &c).is_some() => c,
            _ => {
                if self.last_lia_cex.is_none() {
                    if let Some(vals) = find_counterexample(&sides, natoms) {
                        self.last_lia_cex = self.format_lia_cex(&atoms, &vals);
                    }
                }
                return Ok(None);
            }
        };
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
        let ls = self.nat_list(&cut_order(&cert.m, nf, cert.cuts.len()));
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
        if cert.cuts.is_empty() {
            let sound = self.lin_const("Lin.sound");
            return Ok(Some(self.app(sound, &[env, cs, ls, z, refl, hp])));
        }
        let step_ty = self.lin_const("Lin.step");
        let step_cut = self.lin_const("Lin.step.cut");
        let mut st = self.app(nil, &[step_ty]);
        for (t, cut) in cert.cuts.iter().enumerate().rev() {
            let ks = self.nat_list(&cut_order(&cut.m, nf, t));
            let g = self.big_nat_lit(cut.g);
            let Some(c) = self.cut_cnstr(cut) else {
                return Ok(None);
            };
            let s = self.app(step_cut, &[ks, g, c]);
            st = self.app(cons, &[step_ty, s, st]);
        }
        let sound = self.lin_const("Lin.run_sound");
        Ok(Some(self.app(sound, &[env, st, cs, ls, z, refl, hp])))
    }

    /// A `lst nat` literal.
    fn nat_list(&mut self, xs: &[i128]) -> ExprId {
        let nat = self.nat_ty();
        let zero = self.k.store.level_zero();
        let nil = self.cnst(self.n.list_nil, &[zero]);
        let cons = self.cnst(self.n.list_cons, &[zero]);
        let mut l = self.app(nil, &[nat]);
        for &x in xs.iter().rev() {
            let lit = self.big_nat_lit(x);
            l = self.app(cons, &[nat, lit, l]);
        }
        l
    }

    /// The cut as `lin::cnstr`: `le (add (lit a) (vec p)) (add (lit b) (vec q))`.
    fn cut_cnstr(&mut self, cut: &Cut) -> Option<ExprId> {
        let (p, a, q, b) = cut_sides(cut)?;
        let lit = self.lin_const("Lin.expr.lit");
        let vec = self.lin_const("Lin.expr.vec");
        let add = self.lin_const("Lin.expr.add");
        let side = |e: &mut Engine, k: i128, v: &[i128]| {
            let kl = e.big_nat_lit(k);
            let l = e.app(lit, &[kl]);
            let vl = e.nat_list(v);
            let vv = e.app(vec, &[vl]);
            e.app(add, &[l, vv])
        };
        let lhs = side(self, a, &p);
        let rhs = side(self, b, &q);
        let le = self.lin_const("Lin.cnstr.le");
        Some(self.app(le, &[lhs, rhs]))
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

    /// Formats a feasible Fourier–Motzkin witness into human-readable bindings
    /// (`a = ..., b = ...`), combining `Int.pos`/`Int.ngp` pairs back to signed values.
    fn format_lia_cex(&mut self, atoms: &[ExprId], vals: &[i128]) -> Option<String> {
        let mut int_vals: std::collections::BTreeMap<String, i128> =
            std::collections::BTreeMap::new();
        let mut nat_vals: std::collections::BTreeMap<String, i128> =
            std::collections::BTreeMap::new();
        for (&atom, &val) in atoms.iter().zip(vals.iter()) {
            let (f, args) = self.k.store.app_args(atom);
            let head = self.k.store.const_name(f).map(|n| self.render_name(n));
            if matches!(head.as_deref(), Some("Int.pos") | Some("Int.ngp")) && args.len() == 1 {
                let inner = args[0];
                let name = match self.k.store.kind(inner) {
                    ExprKind::FVar(_) => self.local_name(inner),
                    ExprKind::Proj(k, 0, base) if self.n.width(k).is_some() => {
                        if matches!(self.k.store.kind(base), ExprKind::FVar(_)) {
                            self.local_name(base)
                        } else {
                            self.show(base)
                        }
                    }
                    _ => self.show(inner),
                };
                if name.starts_with('_') {
                    continue;
                }
                let entry = int_vals.entry(name).or_insert(0);
                if head.as_deref() == Some("Int.pos") {
                    *entry = entry.saturating_add(val);
                } else {
                    *entry = entry.saturating_sub(val);
                }
            } else if matches!(self.k.store.kind(atom), ExprKind::FVar(_)) {
                let name = self.local_name(atom);
                if !name.starts_with('_') {
                    nat_vals.insert(name, val);
                }
            }
        }
        let mut parts: Vec<String> = int_vals
            .into_iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect();
        for (k, v) in nat_vals {
            parts.push(format!("{k} = {v}"));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn reify_overflow_falls_back_to_opaque_atom_without_desync() {
        let mut session = Session::new().expect("session");
        let e = &mut session.engine;
        let max_nat =
            e.k.store
                .mk_nat_lit(Nat::parse_decimal(&i128::MAX.to_string()).unwrap());
        let two = e.k.store.mk_nat_lit(Nat::from_u64(2));
        let mul_c = e.cnst(e.n.nat_mul, &[]);
        let add_c = e.cnst(e.n.nat_add, &[]);
        let succ_c = e.cnst(e.n.nat_succ, &[]);

        let big_mul = e.app(mul_c, &[two, max_nat]);
        let mut atoms = Vec::new();
        let (reified, lin) = e.reify(big_mul, &mut atoms);
        let (head, _) = e.k.store.app_args(reified);
        assert_eq!(
            e.k.store.const_name(head),
            Some(e.k.store.name("Lin.expr.var"))
        );
        assert_eq!(atoms, vec![big_mul]);
        assert_eq!(lin.constant, 0);
        assert_eq!(lin.coeffs, vec![1]);

        let big_add = e.app(add_c, &[max_nat, max_nat]);
        let mut atoms = Vec::new();
        let (reified, lin) = e.reify(big_add, &mut atoms);
        let (head, _) = e.k.store.app_args(reified);
        assert_eq!(
            e.k.store.const_name(head),
            Some(e.k.store.name("Lin.expr.var"))
        );
        assert_eq!(atoms, vec![big_add]);
        assert_eq!(lin.constant, 0);

        let big_succ = e.app(succ_c, &[max_nat]);
        let mut atoms = Vec::new();
        let (reified, lin) = e.reify(big_succ, &mut atoms);
        let (head, _) = e.k.store.app_args(reified);
        assert_eq!(
            e.k.store.const_name(head),
            Some(e.k.store.name("Lin.expr.var"))
        );
        assert_eq!(atoms, vec![big_succ]);
        assert_eq!(lin.constant, 0);
    }

    #[test]
    fn fourier_motzkin_handles_extreme_i128_coefficients_without_overflow() {
        let sides = vec![
            Linear {
                coeffs: vec![i128::MAX],
                constant: i128::MAX,
            },
            Linear {
                coeffs: vec![-i128::MAX],
                constant: -i128::MAX,
            },
        ];
        let mut fuel = 1000;
        assert!(fourier_motzkin(&sides, 1, &mut fuel, false).is_none());
        assert!(fourier_motzkin(&sides, 1, &mut fuel, true).is_none());
        assert!(find_counterexample(&sides, 1).is_none());
    }
}
