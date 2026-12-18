//! Universe levels with Lean 4's normalization, equivalence, and `≥` check.

use std::cmp::Ordering;

use crate::store::{LevelId, NameId, Store};

/// Most parameters one equivalence check splits on (2^n cases).
const MAX_LEVEL_SPLITS: u32 = 8;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum LevelKind {
    Zero,
    Succ(LevelId),
    Max(LevelId, LevelId),
    IMax(LevelId, LevelId),
    Param(NameId),
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct LevelNode {
    pub kind: LevelKind,
    pub has_param: bool,
}

fn kind_rank(kind: LevelKind) -> u8 {
    match kind {
        LevelKind::Zero => 0,
        LevelKind::Succ(_) => 1,
        LevelKind::Max(..) => 2,
        LevelKind::IMax(..) => 3,
        LevelKind::Param(_) => 4,
    }
}

impl Store {
    pub(crate) fn intern_level(&mut self, kind: LevelKind) -> LevelId {
        if let Some(&id) = self.level_map.get(&kind) {
            return id;
        }
        let has_param = match kind {
            LevelKind::Zero => false,
            LevelKind::Param(_) => true,
            LevelKind::Succ(l) => self.levels[l.index()].has_param,
            LevelKind::Max(a, b) | LevelKind::IMax(a, b) => {
                self.levels[a.index()].has_param || self.levels[b.index()].has_param
            }
        };
        let id = LevelId(self.levels.len() as u32);
        self.levels.push(LevelNode { kind, has_param });
        self.level_map.insert(kind, id);
        id
    }

    pub fn level_kind(&self, l: LevelId) -> LevelKind {
        self.levels[l.index()].kind
    }

    pub fn level_has_param(&self, l: LevelId) -> bool {
        self.levels[l.index()].has_param
    }

    pub fn level_zero(&self) -> LevelId {
        self.wk.zero
    }

    pub fn level_succ(&mut self, l: LevelId) -> LevelId {
        self.intern_level(LevelKind::Succ(l))
    }

    pub fn level_param(&mut self, n: NameId) -> LevelId {
        self.intern_level(LevelKind::Param(n))
    }

    /// `max a b` without simplification.
    pub fn level_max_core(&mut self, a: LevelId, b: LevelId) -> LevelId {
        self.intern_level(LevelKind::Max(a, b))
    }

    /// `imax a b` without simplification.
    pub fn level_imax_core(&mut self, a: LevelId, b: LevelId) -> LevelId {
        self.intern_level(LevelKind::IMax(a, b))
    }

    pub fn level_of_u64(&mut self, n: u64) -> LevelId {
        let mut l = self.level_zero();
        for _ in 0..n {
            l = self.level_succ(l);
        }
        l
    }

    pub fn level_is_zero(&self, l: LevelId) -> bool {
        matches!(self.level_kind(l), LevelKind::Zero)
    }

    /// True when the level is zero under every parameter assignment.
    pub fn level_is_always_zero(&self, l: LevelId) -> bool {
        match self.level_kind(l) {
            LevelKind::Zero => true,
            LevelKind::Succ(_) | LevelKind::Param(_) => false,
            LevelKind::Max(a, b) => self.level_is_always_zero(a) && self.level_is_always_zero(b),
            LevelKind::IMax(_, b) => self.level_is_always_zero(b),
        }
    }

    /// True when the level is nonzero under every parameter assignment.
    pub fn level_is_not_zero(&self, l: LevelId) -> bool {
        match self.level_kind(l) {
            LevelKind::Zero | LevelKind::Param(_) => false,
            LevelKind::Succ(_) => true,
            LevelKind::Max(a, b) => self.level_is_not_zero(a) || self.level_is_not_zero(b),
            LevelKind::IMax(_, b) => self.level_is_not_zero(b),
        }
    }

    /// Splits `succ^k l` into `(l, k)` where `l` is not a successor.
    pub fn level_to_offset(&self, l: LevelId) -> (LevelId, u64) {
        let mut cur = l;
        let mut k = 0u64;
        while let LevelKind::Succ(inner) = self.level_kind(cur) {
            cur = inner;
            k += 1;
        }
        (cur, k)
    }

    fn level_is_explicit(&self, l: LevelId) -> bool {
        self.level_is_zero(self.level_to_offset(l).0)
    }

    fn level_add_offset(&mut self, l: LevelId, k: u64) -> LevelId {
        let mut r = l;
        for _ in 0..k {
            r = self.level_succ(r);
        }
        r
    }

    /// Lean's simplifying `mk_max`.
    pub fn level_max(&mut self, a: LevelId, b: LevelId) -> LevelId {
        if self.level_is_explicit(a) && self.level_is_explicit(b) {
            return if self.level_to_offset(a).1 >= self.level_to_offset(b).1 {
                a
            } else {
                b
            };
        }
        if a == b || self.level_is_zero(b) {
            return a;
        }
        if self.level_is_zero(a) {
            return b;
        }
        if let LevelKind::Max(x, y) = self.level_kind(b) {
            if x == a || y == a {
                return b;
            }
        }
        let (pa, ka) = self.level_to_offset(a);
        let (pb, kb) = self.level_to_offset(b);
        if pa == pb {
            return if ka > kb { a } else { b };
        }
        self.level_max_core(a, b)
    }

    /// Lean's simplifying `mk_imax`.
    pub fn level_imax(&mut self, a: LevelId, b: LevelId) -> LevelId {
        if self.level_is_not_zero(b) {
            return self.level_max(a, b);
        }
        if self.level_is_zero(b) || self.level_is_zero(a) {
            return b;
        }
        if a == b {
            return a;
        }
        self.level_imax_core(a, b)
    }

    /// Substitutes level parameters; unknown parameters stay as they are.
    pub fn level_instantiate(
        &mut self,
        l: LevelId,
        params: &[NameId],
        args: &[LevelId],
    ) -> LevelId {
        if !self.level_has_param(l) {
            return l;
        }
        match self.level_kind(l) {
            LevelKind::Zero => l,
            LevelKind::Param(n) => match params.iter().position(|&p| p == n) {
                Some(i) if i < args.len() => args[i],
                _ => l,
            },
            LevelKind::Succ(inner) => {
                let i2 = self.level_instantiate(inner, params, args);
                self.level_succ(i2)
            }
            LevelKind::Max(a, b) => {
                let a2 = self.level_instantiate(a, params, args);
                let b2 = self.level_instantiate(b, params, args);
                self.level_max(a2, b2)
            }
            LevelKind::IMax(a, b) => {
                let a2 = self.level_instantiate(a, params, args);
                let b2 = self.level_instantiate(b, params, args);
                self.level_imax(a2, b2)
            }
        }
    }

    /// The first parameter of `l` that is not in `params`.
    pub fn level_undef_param(&self, l: LevelId, params: &[NameId]) -> Option<NameId> {
        if !self.level_has_param(l) {
            return None;
        }
        match self.level_kind(l) {
            LevelKind::Zero => None,
            LevelKind::Param(n) => (!params.contains(&n)).then_some(n),
            LevelKind::Succ(inner) => self.level_undef_param(inner, params),
            LevelKind::Max(a, b) | LevelKind::IMax(a, b) => self
                .level_undef_param(a, params)
                .or_else(|| self.level_undef_param(b, params)),
        }
    }

    /// Lean's `is_norm_lt`, as a total order.
    fn level_norm_cmp(&self, a: LevelId, b: LevelId) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let (la, ka) = self.level_to_offset(a);
        let (lb, kb) = self.level_to_offset(b);
        if la == lb {
            return ka.cmp(&kb);
        }
        let (xa, xb) = (self.level_kind(la), self.level_kind(lb));
        if kind_rank(xa) != kind_rank(xb) {
            return kind_rank(xa).cmp(&kind_rank(xb));
        }
        match (xa, xb) {
            (LevelKind::Param(n), LevelKind::Param(m)) => self.name_cmp(n, m),
            (LevelKind::Max(a1, a2), LevelKind::Max(b1, b2))
            | (LevelKind::IMax(a1, a2), LevelKind::IMax(b1, b2)) => {
                if a1 != b1 {
                    self.level_norm_cmp(a1, b1)
                } else {
                    self.level_norm_cmp(a2, b2)
                }
            }
            _ => Ordering::Equal,
        }
    }

    fn push_max_args(&self, l: LevelId, out: &mut Vec<LevelId>) {
        match self.level_kind(l) {
            LevelKind::Max(a, b) => {
                self.push_max_args(a, out);
                self.push_max_args(b, out);
            }
            _ => out.push(l),
        }
    }

    /// Lean 4's `normalize`.
    pub fn level_normalize(&mut self, l: LevelId) -> LevelId {
        let (r, k) = self.level_to_offset(l);
        match self.level_kind(r) {
            LevelKind::Succ(_) | LevelKind::Zero | LevelKind::Param(_) => l,
            LevelKind::IMax(a, b) => {
                if self.level_is_not_zero(b) {
                    let m = self.level_max_core(a, b);
                    let m = self.level_add_offset(m, k);
                    return self.level_normalize(m);
                }
                let a2 = self.level_normalize(a);
                let b2 = self.level_normalize(b);
                let inner = self.level_imax(a2, b2);
                let r = self.level_add_offset(inner, k);
                if k > 0 && matches!(self.level_kind(inner), LevelKind::Max(..)) {
                    self.level_normalize(r)
                } else {
                    r
                }
            }
            LevelKind::Max(..) => {
                let mut todo = Vec::new();
                self.push_max_args(r, &mut todo);
                let mut args = Vec::new();
                for a in todo {
                    let na = self.level_normalize(a);
                    self.push_max_args(na, &mut args);
                }
                args.sort_by(|&x, &y| self.level_norm_cmp(x, y));
                let mut i = 0;
                if self.level_is_explicit(args[0]) {
                    while i + 1 < args.len() && self.level_is_explicit(args[i + 1]) {
                        i += 1;
                    }
                    let explicit_k = self.level_to_offset(args[i]).1;
                    let subsumed = args[i + 1..]
                        .iter()
                        .any(|&a| self.level_to_offset(a).1 >= explicit_k);
                    if subsumed {
                        i += 1;
                    }
                }
                let mut rargs = vec![args[i]];
                let mut prev = self.level_to_offset(args[i]);
                for &a in &args[i + 1..] {
                    let cur = self.level_to_offset(a);
                    if prev.0 == cur.0 {
                        if prev.1 < cur.1 {
                            prev = cur;
                            rargs.pop();
                            rargs.push(a);
                        }
                    } else {
                        prev = cur;
                        rargs.push(a);
                    }
                }
                for a in rargs.iter_mut() {
                    *a = self.level_add_offset(*a, k);
                }
                let mut result = match rargs.pop() {
                    Some(last) => last,
                    None => return l,
                };
                while let Some(prev) = rargs.pop() {
                    result = self.level_max_core(prev, result);
                }
                result
            }
        }
    }

    /// `a` and `b` are equal under every assignment of their parameters.
    ///
    /// Compares normal forms; when they differ, splits a parameter that
    /// decides whether an `imax` right-hand side is zero into `0` and
    /// `p + 1`, and compares both cases.
    pub fn level_is_equivalent(&mut self, a: LevelId, b: LevelId) -> bool {
        self.level_equiv_at(a, b, 0)
    }

    fn level_equiv_at(&mut self, a: LevelId, b: LevelId, splits: u32) -> bool {
        if a == b {
            return true;
        }
        let (na, nb) = (self.level_normalize(a), self.level_normalize(b));
        if na == nb {
            return true;
        }
        if splits >= MAX_LEVEL_SPLITS {
            return false;
        }
        let Some(p) = self.imax_param(na).or_else(|| self.imax_param(nb)) else {
            return false;
        };
        let zero = self.level_zero();
        let lp = self.level_param(p);
        let succ = self.level_succ(lp);
        for value in [zero, succ] {
            let a2 = self.level_instantiate(na, &[p], &[value]);
            let b2 = self.level_instantiate(nb, &[p], &[value]);
            if !self.level_equiv_at(a2, b2, splits + 1) {
                return false;
            }
        }
        true
    }

    /// A parameter deciding whether some `imax` right-hand side in `l` is zero.
    fn imax_param(&self, l: LevelId) -> Option<NameId> {
        match self.level_kind(l) {
            LevelKind::Zero | LevelKind::Param(_) => None,
            LevelKind::Succ(a) => self.imax_param(a),
            LevelKind::Max(a, b) => self.imax_param(a).or_else(|| self.imax_param(b)),
            LevelKind::IMax(a, b) => self
                .zero_param(b)
                .or_else(|| self.imax_param(a))
                .or_else(|| self.imax_param(b)),
        }
    }

    /// A parameter that `l` is zero only if it is zero.
    fn zero_param(&self, l: LevelId) -> Option<NameId> {
        match self.level_kind(l) {
            LevelKind::Zero | LevelKind::Succ(_) => None,
            LevelKind::Param(n) => Some(n),
            LevelKind::Max(a, b) => self.zero_param(a).or_else(|| self.zero_param(b)),
            LevelKind::IMax(_, b) => self.zero_param(b),
        }
    }

    /// Lean 4's `is_geq`: `a ≥ b` for every parameter assignment (sound, incomplete).
    pub fn level_is_geq(&mut self, a: LevelId, b: LevelId) -> bool {
        let na = self.level_normalize(a);
        let nb = self.level_normalize(b);
        self.level_is_geq_core(na, nb)
    }

    fn level_is_geq_core(&mut self, a: LevelId, b: LevelId) -> bool {
        if a == b || self.level_is_zero(b) {
            return true;
        }
        if let LevelKind::Max(b1, b2) = self.level_kind(b) {
            return self.level_is_geq(a, b1) && self.level_is_geq(a, b2);
        }
        if let LevelKind::Max(a1, a2) = self.level_kind(a) {
            if self.level_is_geq(a1, b) || self.level_is_geq(a2, b) {
                return true;
            }
        }
        if let LevelKind::IMax(b1, b2) = self.level_kind(b) {
            return self.level_is_geq(a, b1) && self.level_is_geq(a, b2);
        }
        if let LevelKind::IMax(_, a2) = self.level_kind(a) {
            return self.level_is_geq(a2, b);
        }
        let (pa, ka) = self.level_to_offset(a);
        let (pb, kb) = self.level_to_offset(b);
        if pa == pb || self.level_is_zero(pb) {
            return ka >= kb;
        }
        if ka == kb && ka > 0 {
            return self.level_is_geq(pa, pb);
        }
        false
    }

    pub fn render_level(&self, l: LevelId) -> String {
        let (base, k) = self.level_to_offset(l);
        let core = match self.level_kind(base) {
            LevelKind::Zero => return k.to_string(),
            LevelKind::Param(n) => self.render_name(n),
            LevelKind::Max(a, b) => {
                format!("(max {} {})", self.render_level(a), self.render_level(b))
            }
            LevelKind::IMax(a, b) => {
                format!("(imax {} {})", self.render_level(a), self.render_level(b))
            }
            LevelKind::Succ(_) => String::new(),
        };
        if k == 0 {
            core
        } else {
            format!("{core}+{k}")
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::store::Store;

    #[test]
    fn normalization_and_equivalence() {
        let mut s = Store::new();
        let u = s.name("u");
        let v = s.name("v");
        let lu = s.level_param(u);
        let lv = s.level_param(v);
        let one = s.wk.one;
        let zero = s.wk.zero;
        let su = s.level_succ(lu);
        let m1 = s.level_max_core(lu, lv);
        let m2 = s.level_max_core(lv, lu);
        assert!(s.level_is_equivalent(m1, m2));
        let m3 = s.level_max_core(lu, lu);
        assert!(s.level_is_equivalent(m3, lu));
        let m4 = s.level_max_core(su, lu);
        assert!(s.level_is_equivalent(m4, su));
        let m5 = s.level_max_core(one, su);
        assert!(s.level_is_equivalent(m5, su));
        let im = s.level_imax_core(lu, zero);
        assert!(s.level_is_equivalent(im, zero));
        let im2 = s.level_imax(lu, one);
        let mx = s.level_max_core(lu, one);
        assert!(s.level_is_equivalent(im2, mx));
        let su1 = s.level_succ(lu);
        let im3 = s.level_imax_core(lv, su1);
        let mx3 = s.level_max_core(lv, su1);
        assert!(s.level_is_equivalent(im3, mx3));
        assert!(!s.level_is_equivalent(lu, lv));
        assert!(!s.level_is_equivalent(lu, su));
        let nested = s.level_max_core(m1, su);
        let flat = s.level_max_core(lv, su);
        assert!(s.level_is_equivalent(nested, flat));
    }

    #[test]
    fn geq() {
        let mut s = Store::new();
        let u = s.name("u");
        let v = s.name("v");
        let lu = s.level_param(u);
        let lv = s.level_param(v);
        let su = s.level_succ(lu);
        let zero = s.wk.zero;
        let one = s.wk.one;
        let max_uv = s.level_max_core(lu, lv);
        assert!(s.level_is_geq(su, lu));
        assert!(!s.level_is_geq(lu, su));
        assert!(s.level_is_geq(lu, zero));
        assert!(s.level_is_geq(max_uv, lu));
        assert!(s.level_is_geq(max_uv, lv));
        assert!(!s.level_is_geq(lu, lv));
        assert!(s.level_is_geq(su, one));
        assert!(!s.level_is_geq(lu, one));
        let imax = s.level_imax_core(lu, lv);
        assert!(s.level_is_geq(max_uv, imax));
        let two = s.level_of_u64(2);
        assert!(s.level_is_geq(two, one));
        assert!(!s.level_is_geq(one, two));
        let ssu = s.level_succ(su);
        assert!(!s.level_is_geq(one, lu));
        assert!(!s.level_is_geq(two, lu));
        assert!(!s.level_is_geq(two, max_uv));
        assert!(!s.level_is_geq(two, imax));
        assert!(!s.level_is_geq(one, su));
        assert!(s.level_is_geq(ssu, one));
        assert!(s.level_is_geq(ssu, two));
        assert!(!s.level_is_geq(su, two));
    }

    #[test]
    fn instantiate_and_undefined_params() {
        let mut s = Store::new();
        let u = s.name("u");
        let v = s.name("v");
        let lu = s.level_param(u);
        let lv = s.level_param(v);
        let one = s.wk.one;
        let m = s.level_max_core(lu, lv);
        let r = s.level_instantiate(m, &[u, v], &[one, one]);
        assert_eq!(r, one);
        let r2 = s.level_instantiate(m, &[u], &[one]);
        let expect = s.level_max(one, lv);
        assert_eq!(r2, expect);
        assert_eq!(s.level_undef_param(m, &[u]), Some(v));
        assert_eq!(s.level_undef_param(m, &[u, v]), None);
    }
}
