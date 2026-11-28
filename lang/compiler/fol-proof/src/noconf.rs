//! `I.noConfusionType` and `I.noConfusion` for index-free inductive types:
//! equal constructor applications have equal fields, and distinct
//! constructors are never equal. Both are ordinary definitions the kernel checks.

use fol_kernel::{BinderInfo, Declaration, ExprId, ExprKind, Hints, KernelError, LevelId, NameId};

use crate::engine::{kernel_limits, Engine, DEFAULT_FUEL};

impl Engine {
    pub fn add_no_confusion(&mut self, ind: NameId) -> Result<(), KernelError> {
        match self.build_no_confusion(ind) {
            Ok(Some(nc)) => self.add_decl(nc, kernel_limits(DEFAULT_FUEL)),
            Ok(None) => Ok(()),
            Err(crate::engine::Fail::Kernel(e)) => Err(e),
            Err(_) => Ok(()),
        }
    }

    /// Adds `I.noConfusionType` and returns `I.noConfusion` for the caller to add.
    fn build_no_confusion(&mut self, ind: NameId) -> crate::engine::FR<Option<Declaration>> {
        let (info, lps, ity) = match self.find(ind) {
            Some(c) => match c.as_inductive() {
                Some(i) => (i.clone(), c.level_params.clone(), c.ty),
                None => return Ok(None),
            },
            None => return Ok(None),
        };
        if info.num_indices != 0 || info.ctors.is_empty() {
            return Ok(None);
        }
        let np = info.num_params as usize;
        let levels: Vec<LevelId> = lps.iter().map(|&p| self.k.store.level_param(p)).collect();
        let mut vname = self.k.store.name("v");
        let mut i = 1;
        while lps.contains(&vname) {
            vname = self.k.store.name(&format!("v_{i}"));
            i += 1;
        }
        let v = self.k.store.level_param(vname);
        let sv = self.k.store.level_succ(v);
        let ity = self.k.store.instantiate_level_params(ity, &lps, &levels);
        let (params, rest) = self.open_pis(ity, np, &[])?;
        if !matches!(self.k.store.kind(rest), ExprKind::Sort(_)) {
            return Ok(None);
        }
        let ic = self.cnst(ind, &levels);
        let ips = self.app(ic, &params);
        let li = self.sort_level(ips)?;
        if self.k.store.level_is_zero(li) {
            return Ok(None);
        }
        for &c in &info.ctors {
            if self.ctor_has_dependent_fields(c, &levels, &params)? {
                return Ok(None);
            }
        }
        let sort_v = self.k.store.mk_sort(v);
        let p = self.mk_local("P", sort_v, BinderInfo::Implicit);
        let x = self.mk_local("x", ips, BinderInfo::Implicit);
        let y = self.mk_local("y", ips, BinderInfo::Implicit);
        let w = self.mk_local("_", ips, BinderInfo::Default);
        let motive1 = self.k.store.mk_lambda_fvars(&[w], sort_v);
        let shape1 = self.rec_shape(ind, &levels, &params, motive1, sv)?;
        let mut outer = Vec::new();
        for (ci, &(c, nf, mty)) in shape1.minors.clone().iter().enumerate() {
            let nrec = self.ctor_rec_fields(c).iter().filter(|r| **r).count();
            let (fl, _) = self.open_pis(mty, nf + nrec, &[])?;
            let fs = fl[..nf].to_vec();
            let shape2 = self.rec_shape(ind, &levels, &params, motive1, sv)?;
            let mut inner = Vec::new();
            for (di, &(d, nf2, mty2)) in shape2.minors.clone().iter().enumerate() {
                let nrec2 = self.ctor_rec_fields(d).iter().filter(|r| **r).count();
                let (gl, _) = self.open_pis(mty2, nf2 + nrec2, &[])?;
                let body = if ci == di {
                    let gs = gl[..nf2].to_vec();
                    let mut eqs = Vec::new();
                    for (&f, &g) in fs.iter().zip(gs.iter()) {
                        let fty = self.local_type(f).unwrap_or(f);
                        let e = self.mk_eq(fty, f, g)?;
                        eqs.push(self.mk_local("h", e, BinderInfo::Default));
                    }
                    let k = self.k.store.mk_pi_fvars(&eqs, p);
                    self.k.store.mk_arrow(k, p)
                } else {
                    p
                };
                inner.push(self.k.store.mk_lambda_fvars(&gl, body));
            }
            let t = self.app(shape2.head, &inner);
            let t = self.app(t, &[y]);
            outer.push(self.k.store.mk_lambda_fvars(&fl, t));
        }
        let nct_body = {
            let t = self.app(shape1.head, &outer);
            self.app(t, &[x])
        };
        let nct_name = self.k.store.name_append(ind, "noConfusionType");
        let mut bs = params.clone();
        bs.extend([p, x, y]);
        let nct_ty = {
            let explicit: Vec<ExprId> = bs.clone();
            let t = self.k.store.mk_pi_fvars(&explicit, sort_v);
            self.all_explicit(t)
        };
        let nct_val = self.k.store.mk_lambda_fvars(&bs, nct_body);
        let mut nlps = vec![vname];
        nlps.extend(lps.iter().copied());
        let h = self.height_of(nct_val);
        let nct = Declaration::Definition {
            name: nct_name,
            level_params: nlps.clone(),
            ty: nct_ty,
            value: nct_val,
            hints: Hints::Regular(h),
        };
        self.add_decl(nct.clone(), kernel_limits(DEFAULT_FUEL))
            .map_err(crate::engine::Fail::Kernel)?;
        let mut nct_levels = vec![v];
        nct_levels.extend(levels.iter().copied());
        let nctc = self.cnst(nct_name, &nct_levels);
        let nct_at = |me: &mut Engine, a: ExprId, b: ExprId| -> ExprId {
            let t = me.app(nctc, &params);
            me.app(t, &[p, a, b])
        };
        let xd = self.mk_local("x", ips, BinderInfo::Default);
        let md_body = nct_at(self, xd, xd);
        let motive_d = self.k.store.mk_lambda_fvars(&[xd], md_body);
        let shape3 = self.rec_shape(ind, &levels, &params, motive_d, v)?;
        let mut diags = Vec::new();
        for &(c, nf, mty) in shape3.minors.clone().iter() {
            let nrec = self.ctor_rec_fields(c).iter().filter(|r| **r).count();
            let (fl, _) = self.open_pis(mty, nf + nrec, &[])?;
            let fs = fl[..nf].to_vec();
            let mut eqs = Vec::new();
            let mut refls = Vec::new();
            for &f in &fs {
                let fty = self.local_type(f).unwrap_or(f);
                let e = self.mk_eq(fty, f, f)?;
                eqs.push(self.mk_local("h", e, BinderInfo::Default));
                refls.push(self.mk_refl(fty, f)?);
            }
            let kty = self.k.store.mk_pi_fvars(&eqs, p);
            let k = self.mk_local("k", kty, BinderInfo::Default);
            let kapp = self.app(k, &refls);
            let lam = self.k.store.mk_lambda_fvars(&[k], kapp);
            diags.push(self.k.store.mk_lambda_fvars(&fl, lam));
        }
        let diag_x = {
            let t = self.app(shape3.head, &diags);
            self.app(t, &[x])
        };
        let eq_xy = self.mk_eq(ips, x, y)?;
        let hh = self.mk_local("h", eq_xy, BinderInfo::Default);
        let y2 = self.mk_local("y", ips, BinderInfo::Default);
        let eq_xy2 = self.mk_eq(ips, x, y2)?;
        let e2 = self.mk_local("e", eq_xy2, BinderInfo::Default);
        let mb = nct_at(self, x, y2);
        let motive_eq = self.k.store.mk_lambda_fvars(&[y2, e2], mb);
        let rec = self.cnst(self.n.eq_rec, &[v, li]);
        let body = self.app(rec, &[ips, x, motive_eq, diag_x, y, hh]);
        let mut bs2 = params.clone();
        bs2.extend([p, x, y, hh]);
        let res_ty = nct_at(self, x, y);
        let nc_ty = {
            let t = self.k.store.mk_pi_fvars(&bs2, res_ty);
            let mut n = np;
            self.implicit_n(t, &mut n)
        };
        let nc_val = self.k.store.mk_lambda_fvars(&bs2, body);
        let nc_name = self.k.store.name_append(ind, "noConfusion");
        let h2 = self.height_of(nc_val);
        let nc = Declaration::Definition {
            name: nc_name,
            level_params: nlps,
            ty: nc_ty,
            value: nc_val,
            hints: Hints::Regular(h2),
        };
        Ok(Some(nc))
    }

    fn ctor_has_dependent_fields(
        &mut self,
        c: NameId,
        levels: &[LevelId],
        params: &[ExprId],
    ) -> crate::engine::FR<bool> {
        let (lps, ty, nf) = match self.find(c) {
            Some(i) => (
                i.level_params.clone(),
                i.ty,
                i.as_constructor()
                    .map(|x| x.num_fields as usize)
                    .unwrap_or(0),
            ),
            None => return Ok(false),
        };
        let mut t = self.k.store.instantiate_level_params(ty, &lps, levels);
        for &p in params {
            t = self.pi_body(t, p)?;
        }
        for _ in 0..nf {
            match self.k.store.kind(t) {
                ExprKind::Pi(_, _, _, b) => {
                    if crate::render::has_bvar(&self.k.store, b, 0) {
                        return Ok(true);
                    }
                    let x = self.mk_local("_", self.k.store.mk_prop(), BinderInfo::Default);
                    t = self.k.store.instantiate1(b, x);
                }
                _ => return Ok(false),
            }
        }
        Ok(false)
    }

    fn all_explicit(&mut self, e: ExprId) -> ExprId {
        match self.k.store.kind(e) {
            ExprKind::Pi(n, _, d, b) => {
                let b2 = self.all_explicit(b);
                self.k.store.mk_pi(n, BinderInfo::Default, d, b2)
            }
            _ => e,
        }
    }

    /// Marks the first `n` binders implicit, keeping later infos.
    fn implicit_n(&mut self, e: ExprId, n: &mut usize) -> ExprId {
        if *n == 0 {
            return e;
        }
        match self.k.store.kind(e) {
            ExprKind::Pi(nm, _, d, b) => {
                *n -= 1;
                let b2 = self.implicit_n(b, n);
                self.k.store.mk_pi(nm, BinderInfo::Implicit, d, b2)
            }
            _ => e,
        }
    }
}
