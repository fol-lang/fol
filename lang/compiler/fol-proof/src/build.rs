//! Constructors for the prelude terms the elaborator and tactics emit.

use fol_kernel::{ExprId, ExprKind, LevelId, NameId, Nat};

use crate::engine::{Engine, Fail, FR};

/// The shape of `I.rec` applied to its parameters and a motive.
#[derive(Clone, Debug)]
pub struct RecShape {
    /// `I.rec.{levels} params motive`.
    pub head: ExprId,
    /// Each minor premise: its constructor, field count, and type.
    pub minors: Vec<(NameId, usize, ExprId)>,
    /// The type left after the minors: `Pi indices major, motive indices major`.
    pub rest: ExprId,
    pub num_indices: usize,
}

impl Engine {
    pub fn cnst(&mut self, n: NameId, levels: &[LevelId]) -> ExprId {
        self.k.store.mk_const(n, levels)
    }

    pub fn app(&mut self, f: ExprId, args: &[ExprId]) -> ExprId {
        self.k.store.mk_apps(f, args)
    }

    pub fn nat_lit(&mut self, v: u64) -> ExprId {
        self.k.store.mk_nat_lit(Nat::from_u64(v))
    }

    pub fn nat_ty(&mut self) -> ExprId {
        self.cnst(self.n.nat, &[])
    }

    pub fn int_ty(&mut self) -> ExprId {
        self.cnst(self.n.int, &[])
    }

    pub fn bool_ty(&mut self) -> ExprId {
        self.cnst(self.n.bool_, &[])
    }

    pub fn prop(&self) -> ExprId {
        self.k.store.mk_prop()
    }

    pub fn true_prop(&mut self) -> ExprId {
        self.cnst(self.n.true_, &[])
    }

    pub fn false_prop(&mut self) -> ExprId {
        self.cnst(self.n.false_, &[])
    }

    /// `@Eq.{l} ty a b` with `ty : Sort l`.
    pub fn mk_eq(&mut self, ty: ExprId, a: ExprId, b: ExprId) -> FR<ExprId> {
        let l = self.sort_level(ty)?;
        let c = self.cnst(self.n.eq, &[l]);
        Ok(self.app(c, &[ty, a, b]))
    }

    /// `@Eq.refl.{l} ty a`.
    pub fn mk_refl(&mut self, ty: ExprId, a: ExprId) -> FR<ExprId> {
        let l = self.sort_level(ty)?;
        let c = self.cnst(self.n.eq_refl, &[l]);
        Ok(self.app(c, &[ty, a]))
    }

    pub fn mk_and(&mut self, p: ExprId, q: ExprId) -> ExprId {
        let c = self.cnst(self.n.and, &[]);
        self.app(c, &[p, q])
    }

    pub fn mk_or(&mut self, p: ExprId, q: ExprId) -> ExprId {
        let c = self.cnst(self.n.or, &[]);
        self.app(c, &[p, q])
    }

    pub fn mk_not(&mut self, p: ExprId) -> ExprId {
        let c = self.cnst(self.n.not, &[]);
        self.app(c, &[p])
    }

    pub fn mk_iff(&mut self, p: ExprId, q: ExprId) -> ExprId {
        let c = self.cnst(self.n.iff, &[]);
        self.app(c, &[p, q])
    }

    /// `b == true` for a `bol` value.
    pub fn bool_to_prop(&mut self, b: ExprId) -> FR<ExprId> {
        let bt = self.bool_ty();
        let t = self.cnst(self.n.bool_true, &[]);
        self.mk_eq(bt, b, t)
    }

    /// `@Exists.{l} ty pred`.
    pub fn mk_exists(&mut self, ty: ExprId, pred: ExprId) -> FR<ExprId> {
        let l = self.sort_level(ty)?;
        let c = self.cnst(self.n.exists, &[l]);
        Ok(self.app(c, &[ty, pred]))
    }

    /// `@False.elim.{l} target h`.
    pub fn mk_false_elim(&mut self, target: ExprId, h: ExprId) -> FR<ExprId> {
        let l = self.sort_level(target)?;
        let c = self.cnst(self.n.false_elim, &[l]);
        Ok(self.app(c, &[target, h]))
    }

    /// Splits `@Eq ty a b` into `(ty, a, b)` (after instantiation, without δ).
    pub fn match_eq(&mut self, e: ExprId) -> Option<(ExprId, ExprId, ExprId)> {
        let e = self.instantiate(e);
        let (f, args) = self.k.store.app_args(e);
        if self.k.store.is_const_named(f, self.n.eq) && args.len() == 3 {
            Some((args[0], args[1], args[2]))
        } else {
            None
        }
    }

    /// Splits `C a1 .. an` for a constant `C` with exactly `n` arguments.
    pub fn match_app(&mut self, e: ExprId, c: NameId, n: usize) -> Option<Vec<ExprId>> {
        let e = self.instantiate(e);
        let (f, args) = self.k.store.app_args(e);
        (self.k.store.is_const_named(f, c) && args.len() == n).then_some(args)
    }

    pub fn match_iff(&mut self, e: ExprId) -> Option<(ExprId, ExprId)> {
        let iff = self.n.iff;
        self.match_app(e, iff, 2).map(|a| (a[0], a[1]))
    }

    /// `Not p` and `p -> False` both give `p`.
    pub fn match_not(&mut self, e: ExprId) -> Option<ExprId> {
        let not = self.n.not;
        if let Some(a) = self.match_app(e, not, 1) {
            return Some(a[0]);
        }
        let e = self.instantiate(e);
        if let ExprKind::Pi(_, _, d, b) = self.k.store.kind(e) {
            if !self.k.store.has_loose_bvars(b) && self.k.store.is_const_named(b, self.n.false_) {
                return Some(d);
            }
        }
        None
    }

    /// `I.rec` instantiated at the parameters of a major premise of type `I args`,
    /// with `motive`; the levels put `motive_level` first when `I` eliminates widely.
    pub fn rec_shape(
        &mut self,
        induct: NameId,
        ilevels: &[LevelId],
        params: &[ExprId],
        motive: ExprId,
        motive_level: LevelId,
    ) -> FR<RecShape> {
        let rec_name = self.k.store.name_append(induct, "rec");
        let (rec_lps, rec_ty, num_indices, rules) = match self
            .find(rec_name)
            .and_then(|c| c.as_recursor().map(|r| (c, r)))
        {
            Some((c, info)) => {
                let rules: Vec<(NameId, usize)> = info
                    .rules
                    .iter()
                    .map(|r| (r.ctor, r.num_fields as usize))
                    .collect();
                (
                    c.level_params.clone(),
                    c.ty,
                    info.num_indices as usize,
                    rules,
                )
            }
            None => {
                return Err(Fail::msg(format!(
                    "`{}` has no recursor",
                    self.render_name(induct)
                )))
            }
        };
        let mut levels = Vec::new();
        if rec_lps.len() == ilevels.len() + 1 {
            levels.push(motive_level);
        } else if !self.k.store.level_is_zero(motive_level) {
            return Err(Fail::msg(format!(
                "`{}` only eliminates into propositions",
                self.render_name(induct)
            )));
        }
        levels.extend_from_slice(ilevels);
        let head0 = self.cnst(rec_name, &levels);
        let mut ty = self
            .k
            .store
            .instantiate_level_params(rec_ty, &rec_lps, &levels);
        let mut head = head0;
        for &p in params {
            ty = self.pi_body(ty, p)?;
            head = self.app(head, &[p]);
        }
        ty = self.pi_body(ty, motive)?;
        head = self.app(head, &[motive]);
        let mut minors = Vec::new();
        for (ctor, nf) in rules {
            let ty_w = self.whnf_pi(ty)?;
            let d = match self.k.store.kind(ty_w) {
                ExprKind::Pi(_, _, d, _) => d,
                _ => return Err(Fail::msg("malformed recursor type")),
            };
            let d = self.head_beta_deep(d);
            minors.push((ctor, nf, d));
            let placeholder = self.mk_local("_minor", d, fol_kernel::BinderInfo::Default);
            ty = self.pi_body(ty_w, placeholder)?;
        }
        Ok(RecShape {
            head,
            minors,
            rest: ty,
            num_indices,
        })
    }

    /// The body of a Pi type instantiated with `arg`.
    pub fn pi_body(&mut self, ty: ExprId, arg: ExprId) -> FR<ExprId> {
        let t = self.whnf_pi(ty)?;
        match self.k.store.kind(t) {
            ExprKind::Pi(_, _, _, b) => Ok(self.k.store.instantiate1(b, arg)),
            _ => Err(Fail::msg(format!(
                "expected a function type, got {}",
                self.k.store.render(t)
            ))),
        }
    }

    /// `ty` itself when it is a Pi, else its weak-head normal form.
    pub fn whnf_pi(&mut self, ty: ExprId) -> FR<ExprId> {
        let ty = self.instantiate(ty);
        if matches!(self.k.store.kind(ty), ExprKind::Pi(..)) {
            return Ok(ty);
        }
        self.whnf(ty)
    }

    /// β-reduces every redex in `e` whose head is a lambda (motive applications).
    pub fn head_beta_deep(&mut self, e: ExprId) -> ExprId {
        self.k.store.replace(e, &mut |s, x, _| match s.kind(x) {
            ExprKind::App(..) => {
                let f = s.app_fn(x);
                if matches!(s.kind(f), ExprKind::Lam(..)) {
                    let r = crate::meta::head_beta(s, x);
                    Some(beta_all(s, r))
                } else {
                    None
                }
            }
            _ => None,
        })
    }

    /// Opens the leading `n` Pi binders of `ty` as fresh locals named from `names`.
    pub fn open_pis(
        &mut self,
        ty: ExprId,
        n: usize,
        names: &[String],
    ) -> FR<(Vec<ExprId>, ExprId)> {
        let mut ty = ty;
        let mut out = Vec::new();
        for i in 0..n {
            let t = self.whnf_pi(ty)?;
            let (bn, bi, d, b) = match self.k.store.kind(t) {
                ExprKind::Pi(bn, bi, d, b) => (bn, bi, d, b),
                _ => return Err(Fail::msg("too few binders")),
            };
            let name = match names.get(i) {
                Some(s) if s != "_" => s.clone(),
                _ => self.k.store.name_last_str(bn).unwrap_or("x").to_string(),
            };
            let x = self.mk_local(&name, d, bi);
            ty = self.k.store.instantiate1(b, x);
            out.push(x);
        }
        Ok((out, ty))
    }

    /// For each field of `ctor`, whether it is a recursive occurrence (has an IH).
    pub fn ctor_rec_fields(&self, ctor: NameId) -> Vec<bool> {
        let info = match self.find(ctor) {
            Some(i) => i,
            None => return Vec::new(),
        };
        let (induct, np, nf) = match info.as_constructor() {
            Some(c) => (c.induct, c.num_params as usize, c.num_fields as usize),
            None => return Vec::new(),
        };
        let all: Vec<NameId> = self
            .find(induct)
            .and_then(|i| i.as_inductive())
            .map(|i| i.all.clone())
            .unwrap_or_else(|| vec![induct]);
        let s = &self.k.store;
        let mut t = info.ty;
        let mut out = Vec::new();
        let mut i = 0;
        while let ExprKind::Pi(_, _, d, b) = s.kind(t) {
            if i >= np && out.len() < nf {
                let mut dd = d;
                while let ExprKind::Pi(_, _, _, b2) = s.kind(dd) {
                    dd = b2;
                }
                let head = s.app_fn(dd);
                out.push(s.const_name(head).is_some_and(|n| all.contains(&n)));
            }
            i += 1;
            t = b;
        }
        out
    }

    pub fn local_name(&self, fvar: ExprId) -> String {
        match self.k.store.kind(fvar) {
            ExprKind::FVar(id) => self
                .k
                .store
                .local(id)
                .map(|d| self.k.store.render_name(d.name))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    pub fn local_type(&self, fvar: ExprId) -> Option<ExprId> {
        match self.k.store.kind(fvar) {
            ExprKind::FVar(id) => self.k.store.local(id).map(|d| d.ty),
            _ => None,
        }
    }
}

fn beta_all(s: &mut fol_kernel::Store, e: ExprId) -> ExprId {
    s.replace(e, &mut |s, x, _| match s.kind(x) {
        ExprKind::App(..) if matches!(s.kind(s.app_fn(x)), ExprKind::Lam(..)) => {
            let r = crate::meta::head_beta(s, x);
            Some(beta_all(s, r))
        }
        _ => None,
    })
}
