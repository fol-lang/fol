//! `ring`: polynomial equality normalization and nonlinear monotonicity over
//! `nat`, `big` (`Int`), and fixed-width integers, emitting kernel-checked proofs.

use std::collections::BTreeMap;

use fol_kernel::{BinderInfo, ExprId, ExprKind, Nat};

use crate::engine::{Engine, FR};
use crate::pre::Span;
use crate::scope::LocalKind;
use crate::tactic::{tfail, AtT, Goal, TF};

impl Engine {
    /// `ring` tactic: proves polynomial equalities over `nat`, `big`, and widths,
    /// and discharges nonlinear polynomial inequalities via product monotonicity + `lia`.
    pub fn tac_ring(&mut self, g: &Goal, span: Span) -> TF<()> {
        let target = self.instantiate(g.target);
        if let Some((ty, lhs, rhs)) = self.match_eq(target) {
            if let Some(p) = self.ring_prove_eq(ty, lhs, rhs).at_t(span)? {
                return self.close(g, p).at_t(span);
            }
        }
        if let Some(p) = self.ring_prove_ineq(g, span)? {
            return self.close(g, p).at_t(span);
        }
        let shown = self.show(g.target);
        tfail(
            span,
            format!("`ring` could not prove `{shown}` (handles `nat`/`big`/`int` polynomial equalities and monotonicity)"),
        )
    }

    pub(crate) fn ring_prove_eq(
        &mut self,
        ty: ExprId,
        lhs: ExprId,
        rhs: ExprId,
    ) -> FR<Option<ExprId>> {
        let ty = self.whnf(ty)?;
        let nat_ty = self.nat_ty();
        let int_ty = self.int_ty();
        if ty == nat_ty {
            return self.ring_nat_prove_eq(lhs, rhs);
        }
        if ty == int_ty {
            return self.ring_int_prove_eq(lhs, rhs);
        }
        if let Some(k) = self
            .k
            .store
            .const_name(ty)
            .filter(|&k| self.n.width(k).is_some())
        {
            let va = self.k.store.mk_proj(k, 0, lhs);
            let vb = self.k.store.mk_proj(k, 0, rhs);
            if let Some(h) = self.ring_int_prove_eq(va, vb)? {
                let ext = self.k.store.name_append(k, "ext");
                let c = self.cnst(ext, &[]);
                return Ok(Some(self.app(c, &[lhs, rhs, h])));
            }
        }
        Ok(None)
    }

    // ------------------------------------------------------------------ Nat ring

    fn r_cnst(&mut self, name: &str, levels: &[u64]) -> ExprId {
        let n = self.k.store.name(name);
        let ls: Vec<_> = levels
            .iter()
            .map(|&l| self.k.store.level_of_u64(l))
            .collect();
        self.k.store.mk_const(n, &ls)
    }

    fn r_app(&mut self, name: &str, levels: &[u64], args: &[ExprId]) -> ExprId {
        let f = self.r_cnst(name, levels);
        self.app(f, args)
    }

    fn r_nat_lit(&mut self, v: u128) -> ExprId {
        let n = Nat::parse_decimal(&v.to_string()).unwrap_or_else(Nat::zero);
        self.k.store.mk_nat_lit(n)
    }

    fn r_lit_u128(&self, e: ExprId) -> Option<u128> {
        match self.k.store.kind(e) {
            ExprKind::NatLit(n) => self.k.store.nat(n).to_string().parse::<u128>().ok(),
            _ if self.k.store.is_const_named(e, self.n.nat_zero) => Some(0),
            _ => None,
        }
    }

    fn r_nat_add(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let c = self.cnst(self.n.nat_add, &[]);
        self.app(c, &[a, b])
    }

    fn r_nat_mul(&mut self, a: ExprId, b: ExprId) -> ExprId {
        let c = self.cnst(self.n.nat_mul, &[]);
        self.app(c, &[a, b])
    }

    fn r_refl(&mut self, ty: ExprId, x: ExprId) -> ExprId {
        let z = self.k.store.level_zero();
        let l1 = self.k.store.level_succ(z);
        let c = self.cnst(self.n.eq_refl, &[l1]);
        self.app(c, &[ty, x])
    }

    fn r_symm(&mut self, ty: ExprId, a: ExprId, b: ExprId, p: ExprId) -> ExprId {
        let z = self.k.store.level_zero();
        let l1 = self.k.store.level_succ(z);
        let c = self.cnst(self.n.eq_symm, &[l1]);
        self.app(c, &[ty, a, b, p])
    }

    fn r_trans(
        &mut self,
        ty: ExprId,
        a: ExprId,
        b: ExprId,
        c_e: ExprId,
        p1: ExprId,
        p2: ExprId,
    ) -> ExprId {
        let z = self.k.store.level_zero();
        let l1 = self.k.store.level_succ(z);
        let c = self.cnst(self.n.eq_trans, &[l1]);
        self.app(c, &[ty, a, b, c_e, p1, p2])
    }

    #[allow(clippy::too_many_arguments)]
    fn r_congr_bin(
        &mut self,
        ty: ExprId,
        op: ExprId,
        a1: ExprId,
        a2: ExprId,
        b1: ExprId,
        b2: ExprId,
        pa: ExprId,
        pb: ExprId,
    ) -> ExprId {
        let x = self.mk_local("x", ty, BinderInfo::Default);
        let fx = self.app(op, &[x, b1]);
        let f1 = self.k.store.mk_lambda_fvars(&[x], fx);
        let p1 = self.r_app("congrArg", &[1, 1], &[ty, ty, a1, a2, f1, pa]);

        let y = self.mk_local("y", ty, BinderInfo::Default);
        let fy = self.app(op, &[a2, y]);
        let f2 = self.k.store.mk_lambda_fvars(&[y], fy);
        let p2 = self.r_app("congrArg", &[1, 1], &[ty, ty, b1, b2, f2, pb]);

        let lhs = self.app(op, &[a1, b1]);
        let mid = self.app(op, &[a2, b1]);
        let rhs = self.app(op, &[a2, b2]);
        self.r_trans(ty, lhs, mid, rhs, p1, p2)
    }

    /// Expands a `Nat` polynomial expression into a sum of canonical sorted monomials,
    /// returning `(expanded, proof : Eq Nat e expanded)`.
    fn ring_nat_expand(&mut self, e: ExprId) -> FR<(ExprId, ExprId)> {
        self.tick()?;
        let e = self.instantiate(e);
        let nat = self.nat_ty();
        if let Some(v) = self.r_lit_u128(e) {
            let lit = self.r_nat_lit(v);
            return Ok((lit, self.r_refl(nat, e)));
        }
        let (f, args) = self.k.store.app_args(e);
        let head = self.k.store.const_name(f);
        if head == Some(self.n.nat_succ) && args.len() == 1 {
            let (a, pa) = self.ring_nat_expand(args[0])?;
            let one = self.r_nat_lit(1);
            let a_plus_1 = self.r_nat_add(a, one);
            let orig_p1 = self.r_nat_add(args[0], one);
            let add_one_p = self.r_app("Nat.add_one", &[], &[args[0]]);
            let e_eq_orig = self.r_symm(nat, orig_p1, e, add_one_p);
            let add_c = self.cnst(self.n.nat_add, &[]);
            let refl_one = self.r_refl(nat, one);
            let p_congr = self.r_congr_bin(nat, add_c, args[0], a, one, one, pa, refl_one);
            let proof = self.r_trans(nat, e, orig_p1, a_plus_1, e_eq_orig, p_congr);
            return Ok((a_plus_1, proof));
        }
        if head == Some(self.n.nat_add) && args.len() == 2 {
            let (a, pa) = self.ring_nat_expand(args[0])?;
            let (b, pb) = self.ring_nat_expand(args[1])?;
            let add_c = self.cnst(self.n.nat_add, &[]);
            let p = self.r_congr_bin(nat, add_c, args[0], a, args[1], b, pa, pb);
            return Ok((self.r_nat_add(a, b), p));
        }
        if head == Some(self.n.nat_mul) && args.len() == 2 {
            let (a, pa) = self.ring_nat_expand(args[0])?;
            let (b, pb) = self.ring_nat_expand(args[1])?;
            let mul_c = self.cnst(self.n.nat_mul, &[]);
            let p_sub = self.r_congr_bin(nat, mul_c, args[0], a, args[1], b, pa, pb);
            let ab = self.r_nat_mul(a, b);
            let (res, p_dist) = self.ring_nat_mul_dist(a, b)?;
            let proof = self.r_trans(nat, e, ab, res, p_sub, p_dist);
            return Ok((res, proof));
        }
        Ok((e, self.r_refl(nat, e)))
    }

    fn ring_nat_mul_dist(&mut self, a: ExprId, b: ExprId) -> FR<(ExprId, ExprId)> {
        self.tick()?;
        let nat = self.nat_ty();
        let ab = self.r_nat_mul(a, b);
        if let Some(aa) = self.match_app(a, self.n.nat_add, 2) {
            let (a1, a2) = (aa[0], aa[1]);
            let p_split = self.r_app("Nat.add_mul", &[], &[a1, a2, b]);
            let (r1, p1) = self.ring_nat_mul_dist(a1, b)?;
            let (r2, p2) = self.ring_nat_mul_dist(a2, b)?;
            let add_c = self.cnst(self.n.nat_add, &[]);
            let m1 = self.r_nat_mul(a1, b);
            let m2 = self.r_nat_mul(a2, b);
            let mid = self.r_nat_add(m1, m2);
            let p_sub = self.r_congr_bin(nat, add_c, m1, r1, m2, r2, p1, p2);
            let res = self.r_nat_add(r1, r2);
            return Ok((res, self.r_trans(nat, ab, mid, res, p_split, p_sub)));
        }
        if let Some(bb) = self.match_app(b, self.n.nat_add, 2) {
            let (b1, b2) = (bb[0], bb[1]);
            let p_split = self.r_app("Nat.mul_add", &[], &[a, b1, b2]);
            let (r1, p1) = self.ring_nat_mul_dist(a, b1)?;
            let (r2, p2) = self.ring_nat_mul_dist(a, b2)?;
            let add_c = self.cnst(self.n.nat_add, &[]);
            let m1 = self.r_nat_mul(a, b1);
            let m2 = self.r_nat_mul(a, b2);
            let mid = self.r_nat_add(m1, m2);
            let p_sub = self.r_congr_bin(nat, add_c, m1, r1, m2, r2, p1, p2);
            let res = self.r_nat_add(r1, r2);
            return Ok((res, self.r_trans(nat, ab, mid, res, p_split, p_sub)));
        }
        self.ring_nat_mul_monom(a, b)
    }

    fn ring_nat_mul_monom(&mut self, a: ExprId, b: ExprId) -> FR<(ExprId, ExprId)> {
        self.tick()?;
        let nat = self.nat_ty();
        let ab = self.r_nat_mul(a, b);
        if self.r_lit_u128(a) == Some(0) {
            let z = self.r_nat_lit(0);
            return Ok((z, self.r_app("Nat.zero_mul", &[], &[b])));
        }
        if self.r_lit_u128(b) == Some(0) {
            let z = self.r_nat_lit(0);
            return Ok((z, self.r_app("Nat.mul_zero", &[], &[a])));
        }
        if self.r_lit_u128(a) == Some(1) {
            return Ok((b, self.r_app("Nat.one_mul", &[], &[b])));
        }
        if self.r_lit_u128(b) == Some(1) {
            return Ok((a, self.r_app("Nat.mul_one", &[], &[a])));
        }
        if let (Some(k1), Some(k2)) = (self.r_lit_u128(a), self.r_lit_u128(b)) {
            if let Some(prod) = k1.checked_mul(k2) {
                let lit = self.r_nat_lit(prod);
                return Ok((lit, self.r_refl(nat, ab)));
            }
        }
        if let Some(aa) = self.match_app(a, self.n.nat_mul, 2) {
            let (a1, a2) = (aa[0], aa[1]);
            let p_assoc = self.r_app("Nat.mul_assoc", &[], &[a1, a2, b]);
            let (r2, p2) = self.ring_nat_mul_monom(a2, b)?;
            let mul_c = self.cnst(self.n.nat_mul, &[]);
            let a2b = self.r_nat_mul(a2, b);
            let mid1 = self.r_nat_mul(a1, a2b);
            let mid2 = self.r_nat_mul(a1, r2);
            let refl_a1 = self.r_refl(nat, a1);
            let p_sub = self.r_congr_bin(nat, mul_c, a1, a1, a2b, r2, refl_a1, p2);
            let (res, p3) = self.ring_nat_insert_factor(a1, r2)?;
            let p12 = self.r_trans(nat, ab, mid1, mid2, p_assoc, p_sub);
            let full = self.r_trans(nat, ab, mid2, res, p12, p3);
            return Ok((res, full));
        }
        self.ring_nat_insert_factor(a, b)
    }

    /// Inserts a single factor `x` (lit or atom) into a canonical sorted monomial `m`.
    fn ring_nat_insert_factor(&mut self, x: ExprId, m: ExprId) -> FR<(ExprId, ExprId)> {
        self.tick()?;
        let nat = self.nat_ty();
        let xm = self.r_nat_mul(x, m);
        if self.r_lit_u128(x) == Some(0) {
            let z = self.r_nat_lit(0);
            let p = self.r_app("Nat.zero_mul", &[], &[m]);
            return Ok((z, p));
        }
        if self.r_lit_u128(m) == Some(0) {
            let z = self.r_nat_lit(0);
            let p = self.r_app("Nat.mul_zero", &[], &[x]);
            return Ok((z, p));
        }
        if self.r_lit_u128(x) == Some(1) {
            let p = self.r_app("Nat.one_mul", &[], &[m]);
            return Ok((m, p));
        }
        if self.r_lit_u128(m) == Some(1) {
            let p = self.r_app("Nat.mul_one", &[], &[x]);
            return Ok((x, p));
        }
        if let (Some(k1), Some(k2)) = (self.r_lit_u128(x), self.r_lit_u128(m)) {
            if let Some(prod) = k1.checked_mul(k2) {
                let lit = self.r_nat_lit(prod);
                let p = self.r_refl(nat, xm);
                return Ok((lit, p));
            }
        }
        if let Some(mm) = self.match_app(m, self.n.nat_mul, 2) {
            let (m1, m2) = (mm[0], mm[1]);
            if let (Some(k1), Some(k2)) = (self.r_lit_u128(x), self.r_lit_u128(m1)) {
                if let Some(prod) = k1.checked_mul(k2) {
                    let xm1 = self.r_nat_mul(x, m1);
                    let lhs_assoc = self.r_nat_mul(xm1, m2);
                    let p_assoc = self.r_app("Nat.mul_assoc", &[], &[x, m1, m2]);
                    let assoc_rev = self.r_symm(nat, lhs_assoc, xm, p_assoc);
                    let lit = self.r_nat_lit(prod);
                    let res = self.r_nat_mul(lit, m2);
                    return Ok((res, assoc_rev));
                }
            }
            if self.r_factor_le(x, m1) {
                let p = self.r_refl(nat, xm);
                return Ok((xm, p));
            }
            let p_lcomm = self.r_app("Nat.mul_left_comm", &[], &[x, m1, m2]);
            let xm2 = self.r_nat_mul(x, m2);
            let mid = self.r_nat_mul(m1, xm2);
            let (r2, p2) = self.ring_nat_insert_factor(x, m2)?;
            let mul_c = self.cnst(self.n.nat_mul, &[]);
            let refl_m1 = self.r_refl(nat, m1);
            let p_sub = self.r_congr_bin(nat, mul_c, m1, m1, xm2, r2, refl_m1, p2);
            let res = self.r_nat_mul(m1, r2);
            let full = self.r_trans(nat, xm, mid, res, p_lcomm, p_sub);
            return Ok((res, full));
        }
        if self.r_factor_le(x, m) {
            let p = self.r_refl(nat, xm);
            return Ok((xm, p));
        }
        let res = self.r_nat_mul(m, x);
        let p = self.r_app("Nat.mul_comm", &[], &[x, m]);
        Ok((res, p))
    }

    /// Canonical factor ordering: numeric literals first, then atoms by ExprId.
    fn r_factor_le(&self, a: ExprId, b: ExprId) -> bool {
        match (self.r_lit_u128(a), self.r_lit_u128(b)) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(x), Some(y)) => x <= y,
            (None, None) => a <= b,
        }
    }

    pub(crate) fn ring_nat_prove_eq(&mut self, lhs: ExprId, rhs: ExprId) -> FR<Option<ExprId>> {
        let nat = self.nat_ty();
        let (l_exp, pl) = self.ring_nat_expand(lhs)?;
        let (r_exp, pr) = self.ring_nat_expand(rhs)?;
        let eq_exp = self.mk_eq(nat, l_exp, r_exp)?;
        let p_mid = if l_exp == r_exp {
            self.r_refl(nat, l_exp)
        } else {
            match self.lia_prove(&[], eq_exp, 4)? {
                Some(p) => p,
                None => return Ok(None),
            }
        };
        let pr_symm = self.r_symm(nat, rhs, r_exp, pr);
        let p1 = self.r_trans(nat, lhs, l_exp, r_exp, pl, p_mid);
        Ok(Some(self.r_trans(nat, lhs, r_exp, rhs, p1, pr_symm)))
    }

    // ------------------------------------------------------------------ Int ring

    fn ring_int_to_pair(&mut self, e: ExprId) -> FR<(ExprId, ExprId, ExprId)> {
        self.tick()?;
        let e = self.instantiate(e);
        let int_ty = self.int_ty();
        let (f, args) = self.k.store.app_args(e);
        let head = self.k.store.const_name(f).map(|n| self.render_name(n));
        match (head.as_deref(), args.as_slice()) {
            (Some("Int.ofNat"), [x]) => {
                let z = self.r_nat_lit(0);
                let p = self.r_app("Int.of_nat_pair", &[], &[*x]);
                return Ok((*x, z, p));
            }
            (Some("Int.negSucc"), [x]) => {
                let z = self.r_nat_lit(0);
                let succ = self.cnst(self.n.nat_succ, &[]);
                let sx = self.app(succ, &[*x]);
                let p = self.r_app("Int.neg_succ_pair", &[], &[*x]);
                return Ok((z, sx, p));
            }
            (Some("Int.neg"), [a]) => {
                let (p1, n1, ha) = self.ring_int_to_pair(*a)?;
                let neg_c = self.r_cnst("Int.neg", &[]);
                let sub1 = self.r_app("Int.subNatNat", &[], &[p1, n1]);
                let neg_sub1 = self.app(neg_c, &[sub1]);
                let p_congr =
                    self.r_app("congrArg", &[1, 1], &[int_ty, int_ty, *a, sub1, neg_c, ha]);
                let p_neg = self.r_app("Int.neg_pair", &[], &[p1, n1]);
                let res = self.r_app("Int.subNatNat", &[], &[n1, p1]);
                return Ok((
                    n1,
                    p1,
                    self.r_trans(int_ty, e, neg_sub1, res, p_congr, p_neg),
                ));
            }
            (Some("Int.add"), [a, b]) => {
                let (p1, n1, ha) = self.ring_int_to_pair(*a)?;
                let (p2, n2, hb) = self.ring_int_to_pair(*b)?;
                let sub1 = self.r_app("Int.subNatNat", &[], &[p1, n1]);
                let sub2 = self.r_app("Int.subNatNat", &[], &[p2, n2]);
                let add_c = self.r_cnst("Int.add", &[]);
                let p_sub = self.r_congr_bin(int_ty, add_c, *a, sub1, *b, sub2, ha, hb);
                let p_add = self.r_app("Int.add_pair", &[], &[p1, n1, p2, n2]);
                let pp = self.r_nat_add(p1, p2);
                let nn = self.r_nat_add(n1, n2);
                let mid = self.app(add_c, &[sub1, sub2]);
                let res = self.r_app("Int.subNatNat", &[], &[pp, nn]);
                return Ok((pp, nn, self.r_trans(int_ty, e, mid, res, p_sub, p_add)));
            }
            (Some("Int.sub"), [a, b]) => {
                let (p1, n1, ha) = self.ring_int_to_pair(*a)?;
                let (p2, n2, hb) = self.ring_int_to_pair(*b)?;
                let sub1 = self.r_app("Int.subNatNat", &[], &[p1, n1]);
                let sub2 = self.r_app("Int.subNatNat", &[], &[p2, n2]);
                let sub_c = self.r_cnst("Int.sub", &[]);
                let p_sub = self.r_congr_bin(int_ty, sub_c, *a, sub1, *b, sub2, ha, hb);
                let p_op = self.r_app("Int.sub_pair", &[], &[p1, n1, p2, n2]);
                let pp = self.r_nat_add(p1, n2);
                let nn = self.r_nat_add(n1, p2);
                let mid = self.app(sub_c, &[sub1, sub2]);
                let res = self.r_app("Int.subNatNat", &[], &[pp, nn]);
                return Ok((pp, nn, self.r_trans(int_ty, e, mid, res, p_sub, p_op)));
            }
            (Some("Int.mul"), [a, b]) => {
                let (p1, n1, ha) = self.ring_int_to_pair(*a)?;
                let (p2, n2, hb) = self.ring_int_to_pair(*b)?;
                let sub1 = self.r_app("Int.subNatNat", &[], &[p1, n1]);
                let sub2 = self.r_app("Int.subNatNat", &[], &[p2, n2]);
                let mul_c = self.r_cnst("Int.mul", &[]);
                let p_sub = self.r_congr_bin(int_ty, mul_c, *a, sub1, *b, sub2, ha, hb);
                let p_op = self.r_app("Int.mul_pair2", &[], &[p1, n1, p2, n2]);
                let p1p2 = self.r_nat_mul(p1, p2);
                let n1n2 = self.r_nat_mul(n1, n2);
                let p1n2 = self.r_nat_mul(p1, n2);
                let n1p2 = self.r_nat_mul(n1, p2);
                let pp = self.r_nat_add(p1p2, n1n2);
                let nn = self.r_nat_add(p1n2, n1p2);
                let mid = self.app(mul_c, &[sub1, sub2]);
                let res = self.r_app("Int.subNatNat", &[], &[pp, nn]);
                return Ok((pp, nn, self.r_trans(int_ty, e, mid, res, p_sub, p_op)));
            }
            _ => {}
        }
        let pos = self.r_app("Int.pos", &[], &[e]);
        let ngp = self.r_app("Int.ngp", &[], &[e]);
        let p = self.r_app("Int.pair", &[], &[e]);
        Ok((pos, ngp, p))
    }

    pub(crate) fn ring_int_prove_eq(&mut self, lhs: ExprId, rhs: ExprId) -> FR<Option<ExprId>> {
        let int_ty = self.int_ty();
        let (p1, n1, hp1) = self.ring_int_to_pair(lhs)?;
        let (p2, n2, hp2) = self.ring_int_to_pair(rhs)?;
        let nat_lhs = self.r_nat_add(p1, n2);
        let nat_rhs = self.r_nat_add(p2, n1);
        let Some(h_nat) = self.ring_nat_prove_eq(nat_lhs, nat_rhs)? else {
            return Ok(None);
        };
        let sub1 = self.r_app("Int.subNatNat", &[], &[p1, n1]);
        let sub2 = self.r_app("Int.subNatNat", &[], &[p2, n2]);
        let eq_sub = self.mk_eq(int_ty, sub1, sub2)?;
        let nat_ty = self.nat_ty();
        let eq_nat = self.mk_eq(nat_ty, nat_lhs, nat_rhs)?;
        let iff_p = self.r_app("Int.eq_pair", &[], &[p1, n1, p2, n2]);
        let h_sub = self.r_app("Iff.mpr", &[], &[eq_sub, eq_nat, iff_p, h_nat]);
        let hp2_sym = self.r_symm(int_ty, rhs, sub2, hp2);
        let p12 = self.r_trans(int_ty, lhs, sub1, sub2, hp1, h_sub);
        Ok(Some(self.r_trans(int_ty, lhs, sub2, rhs, p12, hp2_sym)))
    }

    // ------------------------------------------------------------------ Nonlinear monotonicity

    /// Symbolic polynomial expansion over `Int` to a canonical sum of sorted monomials
    /// (used to construct `poly_expr` which is then verified by `ring_int_prove_eq`).
    fn sym_int_poly(&mut self, e: ExprId) -> BTreeMap<Vec<ExprId>, i128> {
        let e = self.instantiate(e);
        let (f, args) = self.k.store.app_args(e);
        let head = self.k.store.const_name(f).map(|n| self.render_name(n));
        let mut out = BTreeMap::new();
        match (head.as_deref(), args.as_slice()) {
            (Some("Int.ofNat"), [x]) => {
                if let Some(v) = self.r_lit_u128(*x) {
                    if let Ok(iv) = i128::try_from(v) {
                        if iv != 0 {
                            out.insert(Vec::new(), iv);
                        }
                        return out;
                    }
                }
            }
            (Some("Int.negSucc"), [x]) => {
                if let Some(v) = self.r_lit_u128(*x) {
                    if let Ok(iv) = i128::try_from(v) {
                        out.insert(Vec::new(), -(iv + 1));
                        return out;
                    }
                }
            }
            (Some("Int.neg"), [a]) => {
                for (m, c) in self.sym_int_poly(*a) {
                    if c != 0 {
                        out.insert(m, -c);
                    }
                }
                return out;
            }
            (Some("Int.add"), [a, b]) => {
                let mut res = self.sym_int_poly(*a);
                for (m, c) in self.sym_int_poly(*b) {
                    let entry = res.entry(m).or_insert(0);
                    *entry = entry.saturating_add(c);
                }
                res.retain(|_, c| *c != 0);
                return res;
            }
            (Some("Int.sub"), [a, b]) => {
                let mut res = self.sym_int_poly(*a);
                for (m, c) in self.sym_int_poly(*b) {
                    let entry = res.entry(m).or_insert(0);
                    *entry = entry.saturating_sub(c);
                }
                res.retain(|_, c| *c != 0);
                return res;
            }
            (Some("Int.mul"), [a, b]) => {
                let pa = self.sym_int_poly(*a);
                let pb = self.sym_int_poly(*b);
                for (ma, ca) in &pa {
                    for (mb, cb) in &pb {
                        let mut m = ma.clone();
                        m.extend(mb);
                        m.sort();
                        let entry = out.entry(m).or_insert(0);
                        *entry = entry.saturating_add(ca.saturating_mul(*cb));
                    }
                }
                out.retain(|_, c| *c != 0);
                return out;
            }
            _ => {}
        }
        out.insert(vec![e], 1);
        out
    }

    fn int_lit(&mut self, v: i128) -> ExprId {
        if v >= 0 {
            let n = self.r_nat_lit(v as u128);
            self.r_app("Int.ofNat", &[], &[n])
        } else {
            let n = self.r_nat_lit((-v - 1) as u128);
            self.r_app("Int.negSucc", &[], &[n])
        }
    }

    fn build_int_poly(&mut self, poly: &BTreeMap<Vec<ExprId>, i128>) -> ExprId {
        if poly.is_empty() {
            return self.int_lit(0);
        }
        let mut terms = Vec::new();
        for (mon, &coeff) in poly {
            if coeff == 0 {
                continue;
            }
            let term = if mon.is_empty() {
                self.int_lit(coeff)
            } else {
                let mut prod = mon[0];
                for &v in &mon[1..] {
                    prod = self.r_app("Int.mul", &[], &[prod, v]);
                }
                if coeff == 1 {
                    prod
                } else {
                    let c = self.int_lit(coeff);
                    self.r_app("Int.mul", &[], &[c, prod])
                }
            };
            terms.push(term);
        }
        let mut acc = terms[0];
        for &t in &terms[1..] {
            acc = self.r_app("Int.add", &[], &[acc, t]);
        }
        acc
    }

    fn ring_prove_ineq(&mut self, g: &Goal, span: Span) -> TF<Option<ExprId>> {
        // Collect non-negative linear Int expressions `0 <= e` from local hyps.
        let mut nonnegs: Vec<(ExprId, ExprId)> = Vec::new();
        let mut base_hyps: Vec<(ExprId, ExprId)> = Vec::new();
        for l in &g.scope.locals {
            if l.kind == LocalKind::Generic {
                continue;
            }
            let ty = self.instantiate(l.ty);
            if self.is_prop(ty).unwrap_or(false) {
                base_hyps.push((l.fvar, ty));
            }
        }
        let mut flat: Vec<(ExprId, ExprId)> = Vec::new();
        self.ring_flatten_ands(&base_hyps, &mut flat, 8);

        fn has_mul(store: &fol_kernel::Store, e: ExprId) -> bool {
            store.find_expr(e, &mut |s, x| {
                let (f, args) = s.app_args(x);
                args.len() == 2
                    && s.const_name(f)
                        .is_some_and(|n| s.render_name(n) == "Int.mul")
            })
        }
        let zero = self.int_lit(0);
        let one = self.int_lit(1);
        for &(h, ty) in &flat {
            if let Some((a, b)) = self.match_int_le(ty) {
                if has_mul(&self.k.store, a) || has_mul(&self.k.store, b) {
                    continue;
                }
                if a == zero {
                    nonnegs.push((b, h));
                } else {
                    let diff = self.r_app("Int.sub", &[], &[b, a]);
                    let goal_le = self.r_app("Int.le", &[], &[zero, diff]);
                    if let Some(p) = self.ring_try_lia_from(&flat, goal_le).at_t(span)? {
                        nonnegs.push((diff, p));
                    }
                }
            } else if let Some((a, b)) = self.match_int_lt(ty) {
                if has_mul(&self.k.store, a) || has_mul(&self.k.store, b) {
                    continue;
                }
                let ba = self.r_app("Int.sub", &[], &[b, a]);
                let diff = self.r_app("Int.sub", &[], &[ba, one]);
                let goal_le = self.r_app("Int.le", &[], &[zero, diff]);
                if let Some(p) = self.ring_try_lia_from(&flat, goal_le).at_t(span)? {
                    nonnegs.push((diff, p));
                }
            }
        }

        // Collect all variables appearing inside Int.mul in goal or hyps, and test `0 <= v`.
        let mut mul_atoms: Vec<ExprId> = Vec::new();
        let target = self.instantiate(g.target);
        let collect_mul = |e: ExprId, out: &mut Vec<ExprId>| {
            self.k.store.find_expr(e, &mut |s, x| {
                let (f, args) = s.app_args(x);
                if args.len() == 2
                    && s.const_name(f)
                        .is_some_and(|n| s.render_name(n) == "Int.mul")
                {
                    for &a in &args {
                        if !out.contains(&a) {
                            out.push(a);
                        }
                    }
                }
                false
            });
        };
        collect_mul(target, &mut mul_atoms);
        for &(_, ty) in &flat {
            collect_mul(ty, &mut mul_atoms);
        }
        for &v in &mul_atoms {
            if nonnegs.iter().any(|(e, _)| *e == v) {
                continue;
            }
            let goal_le = self.r_app("Int.le", &[], &[zero, v]);
            if let Some(p) = self.ring_try_lia_from(&flat, goal_le).at_t(span)? {
                nonnegs.push((v, p));
            }
        }

        // Build derived `0 <= expanded(e_i * e_j)` hypotheses via `Int.mul_nonneg` + `ring_int_prove_eq`.
        let mut let_hyps: Vec<(ExprId, ExprId, ExprId)> = Vec::new();
        let mut seen_polys: Vec<ExprId> = Vec::new();
        let limit = nonnegs.len().min(8);
        let int_ty = self.int_ty();
        for i in 0..limit {
            for j in i..limit {
                let (ei, hi) = nonnegs[i];
                let (ej, hj) = nonnegs[j];
                let prod = self.r_app("Int.mul", &[], &[ei, ej]);
                let sym = self.sym_int_poly(prod);
                if sym.keys().all(|m| m.len() <= 1) {
                    continue;
                }
                let poly_expr = self.build_int_poly(&sym);
                if seen_polys.contains(&poly_expr) {
                    continue;
                }
                let Some(eq_p) = self.ring_int_prove_eq(prod, poly_expr).at_t(span)? else {
                    continue;
                };
                let p_mul = self.r_app("Int.mul_nonneg", &[], &[ei, ej, hi, hj]);
                let x = self.mk_local("x", int_ty, BinderInfo::Default);
                let le_x = self.r_app("Int.le", &[], &[zero, x]);
                let motive = self.k.store.mk_lambda_fvars(&[x], le_x);
                let prop = self.prop();
                let p_eq_prop = self.r_app(
                    "congrArg",
                    &[1, 1],
                    &[int_ty, prop, prod, poly_expr, motive, eq_p],
                );
                let le_prod = self.r_app("Int.le", &[], &[zero, prod]);
                let le_poly = self.r_app("Int.le", &[], &[zero, poly_expr]);
                let p_poly = self.r_app("Eq.mp", &[0], &[le_prod, le_poly, p_eq_prop, p_mul]);
                seen_polys.push(poly_expr);
                let h_var = self.mk_local(
                    &format!("h_ring{}", let_hyps.len()),
                    le_poly,
                    BinderInfo::Default,
                );
                let_hyps.push((h_var, le_poly, p_poly));
            }
        }

        // Also add commutativity equalities `a * b == canon(a * b)` for products in target/hyps.
        let mut prod_terms: Vec<ExprId> = Vec::new();
        let collect_prods = |e: ExprId, out: &mut Vec<ExprId>| {
            self.k.store.find_expr(e, &mut |s, x| {
                let (f, args) = s.app_args(x);
                if args.len() == 2
                    && s.const_name(f)
                        .is_some_and(|n| s.render_name(n) == "Int.mul")
                    && !out.contains(&x)
                {
                    out.push(x);
                }
                false
            });
        };
        collect_prods(target, &mut prod_terms);
        for &(_, ty) in &flat {
            collect_prods(ty, &mut prod_terms);
        }
        for &pt in &prod_terms {
            let sym = self.sym_int_poly(pt);
            let canon = self.build_int_poly(&sym);
            if canon == pt {
                continue;
            }
            if let Some(eq_p) = self.ring_int_prove_eq(pt, canon).at_t(span)? {
                let eq_ty = self.mk_eq(int_ty, pt, canon).at_t(span)?;
                let h_var = self.mk_local(
                    &format!("h_ring_eq{}", let_hyps.len()),
                    eq_ty,
                    BinderInfo::Default,
                );
                let_hyps.push((h_var, eq_ty, eq_p));
            }
        }

        if let_hyps.is_empty() {
            return Ok(None);
        }
        let mut sc = g.scope.clone();
        // Expose unfolded `.inv` hypotheses to `lia_auto` via definitional `let` bindings.
        for &(h, ty) in &flat {
            let is_base = base_hyps.iter().any(|&(bh, bty)| bh == h && bty == ty);
            if !is_base {
                let hv = self.mk_local(
                    &format!("h_inv_flat{}", let_hyps.len()),
                    ty,
                    BinderInfo::Default,
                );
                let_hyps.push((hv, ty, h));
            }
        }
        for &(hv, hty, _) in &let_hyps {
            let name = self.local_name(hv);
            sc.push(hv, &name, hty, LocalKind::Hyp);
        }
        let g_aug = self.new_goal(sc, target);
        let snap = self.meta.snapshot();
        if self.lia_auto(&g_aug, span).is_ok() {
            let mut proof = self.instantiate(g_aug.term);
            if !self.has_unassigned(proof) {
                for &(hv, _, val) in let_hyps.iter().rev() {
                    let lam = self.k.store.mk_lambda_fvars(&[hv], proof);
                    proof = self.app(lam, &[val]);
                }
                return Ok(Some(proof));
            }
        }
        self.meta.rollback(snap);
        Ok(None)
    }

    fn ring_flatten_ands(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        out: &mut Vec<(ExprId, ExprId)>,
        depth: u32,
    ) {
        if depth == 0 {
            return;
        }
        let and = self.n.and;
        for &(h, ty) in hyps {
            let mut ty = self.instantiate(ty);
            let (head, args) = self.k.store.app_args(ty);
            if let Some(f) = self.k.store.const_name(head) {
                if self.render_name(f).ends_with(".inv") {
                    if let Some(info) = self.find(f) {
                        if let Some(val) = info.value() {
                            let mut body = val;
                            for &a in &args {
                                if let ExprKind::Lam(_, _, _, b) = self.k.store.kind(body) {
                                    body = self.k.store.instantiate1(b, a);
                                } else {
                                    body = self.k.store.mk_app(body, a);
                                }
                            }
                            ty = body;
                        }
                    }
                }
            }
            if let Some(a) = self.match_app(ty, and, 2) {
                let l = self.r_app("And.left", &[], &[a[0], a[1], h]);
                let r = self.r_app("And.right", &[], &[a[0], a[1], h]);
                self.ring_flatten_ands(&[(l, a[0]), (r, a[1])], out, depth - 1);
            } else {
                out.push((h, ty));
            }
        }
    }

    fn match_int_le(&self, ty: ExprId) -> Option<(ExprId, ExprId)> {
        let (f, args) = self.k.store.app_args(ty);
        if args.len() == 2
            && self
                .k
                .store
                .const_name(f)
                .is_some_and(|n| self.render_name(n) == "Int.le")
        {
            Some((args[0], args[1]))
        } else {
            None
        }
    }

    fn match_int_lt(&self, ty: ExprId) -> Option<(ExprId, ExprId)> {
        let (f, args) = self.k.store.app_args(ty);
        if args.len() == 2
            && self
                .k
                .store
                .const_name(f)
                .is_some_and(|n| self.render_name(n) == "Int.lt")
        {
            Some((args[0], args[1]))
        } else {
            None
        }
    }

    fn ring_try_lia_from(
        &mut self,
        hyps: &[(ExprId, ExprId)],
        target: ExprId,
    ) -> FR<Option<ExprId>> {
        let snap = self.meta.snapshot();
        let mut budget = 16;
        let res = self.zl_goal_public(hyps, target, &mut budget)?;
        if res.is_none() {
            self.meta.rollback(snap);
        }
        Ok(res)
    }
}
