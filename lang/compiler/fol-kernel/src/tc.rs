//! Type inference, weak-head normalization, and definitional equality.
//!
//! Follows Lean 4's `type_checker.cpp`: β, δ (lazy, by reducibility hints),
//! ζ, ι (recursors and quotients), projections, `Nat` literal acceleration,
//! η for functions and structures, proof irrelevance, unit-like types, and
//! K-like reduction. Every entry point consumes fuel and tracks recursion
//! depth, so any input terminates with a verdict or a resource error.

use crate::env::{ConstantInfo, ConstantKind, Environment, Hints, QuotKind, RecursorInfo};
use crate::error::KernelError;
use crate::expr::ExprKind;
use crate::hash::{FxMap, FxSet};
use crate::nat::Nat;
use crate::store::{ExprId, LevelId, LevelsId, NameId, NatId, Store, StrId};

pub type Result<T> = std::result::Result<T, KernelError>;

/// Deterministic resource limits. Fuel counts reduction and inference steps.
///
/// Each level of `max_depth` costs up to about 6 KiB of native stack in an
/// unoptimized build (far less optimized); the default fits a 2 MiB thread.
/// Raise it only on a thread with a correspondingly larger stack.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub fuel: u64,
    /// Maximum nesting of inference, reduction, and conversion calls.
    pub max_depth: u32,
    /// Maximum depth of an expression the checker will traverse.
    pub max_expr_depth: u32,
    /// Largest literal an accelerated `Nat` operation may produce, in bits.
    pub max_nat_bits: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            fuel: 2_000_000,
            max_depth: 256,
            max_expr_depth: 4_000,
            max_nat_bits: 1 << 20,
        }
    }
}

enum Step {
    Continue,
    Stuck,
    Done(bool),
}

#[derive(Default)]
pub struct TypeCheckerCache {
    infer_cache: FxMap<ExprId, ExprId>,
    infer_only_cache: FxMap<ExprId, ExprId>,
    whnf_cache: FxMap<ExprId, ExprId>,
    whnf_core_cache: FxMap<ExprId, ExprId>,
    eqv: FxMap<ExprId, ExprId>,
    failure: FxSet<(ExprId, ExprId)>,
    env_len: usize,
    prims_epoch: u64,
    lparams: Option<Vec<NameId>>,
}

impl Clone for TypeCheckerCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl TypeCheckerCache {
    pub fn clear(&mut self) {
        self.infer_cache.clear();
        self.infer_only_cache.clear();
        self.whnf_cache.clear();
        self.whnf_core_cache.clear();
        self.eqv.clear();
        self.failure.clear();
        self.env_len = 0;
        self.prims_epoch = 0;
        self.lparams = None;
    }
}

pub struct TypeChecker<'a> {
    pub store: &'a mut Store,
    env: &'a Environment,
    lparams: Option<Vec<NameId>>,
    cache_lparams: Option<Vec<NameId>>,
    limits: Limits,
    fuel: u64,
    depth: u32,
    nat_accel: bool,
    infer_cache: FxMap<ExprId, ExprId>,
    infer_only_cache: FxMap<ExprId, ExprId>,
    whnf_cache: FxMap<ExprId, ExprId>,
    whnf_core_cache: FxMap<ExprId, ExprId>,
    eqv: FxMap<ExprId, ExprId>,
    failure: FxSet<(ExprId, ExprId)>,
    /// Bodies of a constant with its level parameters replaced, by the
    /// constant's name, which fixes the parameters, and the levels.
    level_cache: FxMap<(NameId, LevelsId, ExprId), ExprId>,
}

impl<'a> TypeChecker<'a> {
    pub fn new(store: &'a mut Store, env: &'a Environment, limits: Limits) -> TypeChecker<'a> {
        Self::with_cache(store, env, limits, TypeCheckerCache::default())
    }

    pub fn with_cache(
        store: &'a mut Store,
        env: &'a Environment,
        limits: Limits,
        mut cache: TypeCheckerCache,
    ) -> TypeChecker<'a> {
        if cache.prims_epoch != env.prims_epoch() || cache.env_len > env.len() {
            cache.clear();
        } else if cache.env_len != env.len() {
            cache.failure.clear();
        }
        TypeChecker {
            store,
            env,
            lparams: None,
            cache_lparams: cache.lparams,
            limits,
            fuel: limits.fuel,
            depth: 0,
            nat_accel: true,
            infer_cache: cache.infer_cache,
            infer_only_cache: cache.infer_only_cache,
            whnf_cache: cache.whnf_cache,
            whnf_core_cache: cache.whnf_core_cache,
            eqv: cache.eqv,
            failure: cache.failure,
            level_cache: FxMap::default(),
        }
    }

    pub fn into_cache(self) -> TypeCheckerCache {
        TypeCheckerCache {
            infer_cache: self.infer_cache,
            infer_only_cache: self.infer_only_cache,
            whnf_cache: self.whnf_cache,
            whnf_core_cache: self.whnf_core_cache,
            eqv: self.eqv,
            failure: self.failure,
            env_len: self.env.len(),
            prims_epoch: self.env.prims_epoch(),
            lparams: self.cache_lparams,
        }
    }

    /// Restricts checked levels to the given universe parameters.
    pub fn with_level_params(mut self, params: &[NameId]) -> TypeChecker<'a> {
        if self.cache_lparams.as_deref() != Some(params) {
            self.infer_cache.clear();
            self.infer_only_cache.clear();
            self.cache_lparams = Some(params.to_vec());
        }
        self.lparams = Some(params.to_vec());
        self
    }

    /// Enables or disables `Nat` literal acceleration.
    pub fn set_nat_acceleration(&mut self, on: bool) {
        self.nat_accel = on;
    }

    pub fn env(&self) -> &'a Environment {
        self.env
    }

    pub fn fuel_left(&self) -> u64 {
        self.fuel
    }

    pub fn fuel_used(&self) -> u64 {
        self.limits.fuel - self.fuel
    }

    fn tick(&mut self) -> Result<()> {
        if self.fuel == 0 {
            return Err(KernelError::FuelExhausted);
        }
        self.fuel -= 1;
        Ok(())
    }

    fn enter(&mut self, e: ExprId) -> Result<()> {
        self.tick()?;
        if self.depth >= self.limits.max_depth || self.store.depth(e) > self.limits.max_expr_depth {
            return Err(KernelError::DepthExceeded);
        }
        self.depth += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn render(&self, e: ExprId) -> String {
        self.store.render(e)
    }

    fn name(&self, n: NameId) -> String {
        self.store.render_name(n)
    }

    // ---------------------------------------------------------------- inference

    /// Infers the type of `e` without checking it.
    pub fn infer(&mut self, e: ExprId) -> Result<ExprId> {
        self.infer_core(e, true)
    }

    /// Infers the type of `e`, checking that every subterm is well typed.
    pub fn check(&mut self, e: ExprId) -> Result<ExprId> {
        self.infer_core(e, false)
    }

    /// True when `e` is a proposition: its type reduces to a sort whose level
    /// is zero under every assignment.
    pub fn is_prop(&mut self, e: ExprId) -> Result<bool> {
        let ty = self.infer(e)?;
        let ty = self.whnf(ty)?;
        Ok(matches!(self.store.kind(ty), ExprKind::Sort(l) if self.store.level_is_always_zero(l)))
    }

    /// As [`TypeChecker::is_prop`], but a type of `e` that is not a sort is an error.
    pub(crate) fn is_prop_strict(&mut self, e: ExprId) -> Result<bool> {
        let ty = self.infer(e)?;
        let l = self.ensure_sort_core(ty, e)?;
        Ok(self.store.level_is_always_zero(l))
    }

    /// The universe level of `e`'s sort, reducing if needed.
    pub fn ensure_sort(&mut self, e: ExprId) -> Result<LevelId> {
        self.ensure_sort_core(e, e)
    }

    /// The level `l` such that the type of `ty` is `Sort l`.
    pub fn ensure_type(&mut self, ty: ExprId) -> Result<LevelId> {
        let s = self.infer(ty)?;
        self.ensure_sort_core(s, ty)
    }

    pub fn ensure_pi(&mut self, e: ExprId) -> Result<ExprId> {
        self.ensure_pi_core(e, e)
    }

    fn ensure_sort_core(&mut self, t: ExprId, origin: ExprId) -> Result<LevelId> {
        if let ExprKind::Sort(l) = self.store.kind(t) {
            return Ok(l);
        }
        let t2 = self.whnf(t)?;
        match self.store.kind(t2) {
            ExprKind::Sort(l) => Ok(l),
            _ => Err(KernelError::TypeExpected {
                expr: self.render(origin),
            }),
        }
    }

    fn ensure_pi_core(&mut self, t: ExprId, origin: ExprId) -> Result<ExprId> {
        if let ExprKind::Pi(..) = self.store.kind(t) {
            return Ok(t);
        }
        let t2 = self.whnf(t)?;
        match self.store.kind(t2) {
            ExprKind::Pi(..) => Ok(t2),
            _ => Err(KernelError::FunctionExpected {
                expr: self.render(origin),
            }),
        }
    }

    fn check_level(&self, l: LevelId) -> Result<()> {
        if let Some(params) = &self.lparams {
            if let Some(bad) = self.store.level_undef_param(l, params) {
                return Err(KernelError::UndefinedLevelParam {
                    param: self.name(bad),
                });
            }
        }
        Ok(())
    }

    fn infer_core(&mut self, e: ExprId, infer_only: bool) -> Result<ExprId> {
        if self.store.has_loose_bvars(e) {
            return Err(KernelError::LooseBVar);
        }
        let cached = if infer_only {
            self.infer_only_cache.get(&e)
        } else {
            self.infer_cache.get(&e)
        };
        if let Some(&r) = cached {
            return Ok(r);
        }
        self.enter(e)?;
        let r = self.infer_inner(e, infer_only);
        self.leave();
        let r = r?;
        if self.lparams.is_none() && self.cache_lparams.is_some() {
            self.cache_lparams = None;
        }
        if infer_only {
            self.infer_only_cache.insert(e, r);
        } else {
            self.infer_cache.insert(e, r);
        }
        Ok(r)
    }

    fn infer_inner(&mut self, e: ExprId, infer_only: bool) -> Result<ExprId> {
        match self.store.kind(e) {
            ExprKind::BVar(_) => Err(KernelError::LooseBVar),
            ExprKind::FVar(id) => match self.store.local(id) {
                Some(decl) => Ok(decl.ty),
                None => Err(KernelError::UnknownFVar),
            },
            ExprKind::Sort(l) => {
                if !infer_only {
                    self.check_level(l)?;
                }
                let s = self.store.level_succ(l);
                Ok(self.store.mk_sort(s))
            }
            ExprKind::Const(n, ls) => self.infer_const(n, ls, infer_only),
            ExprKind::App(..) => self.infer_app(e, infer_only),
            ExprKind::Lam(..) => self.infer_lambda(e, infer_only),
            ExprKind::Pi(..) => self.infer_pi(e, infer_only),
            ExprKind::Let(n, t, v, b) => {
                if !infer_only {
                    let s = self.infer_core(t, false)?;
                    self.ensure_sort_core(s, t)?;
                    let vt = self.infer_core(v, false)?;
                    if !self.is_def_eq(vt, t)? {
                        return Err(KernelError::LetTypeMismatch { name: self.name(n) });
                    }
                }
                let body = self.store.instantiate1(b, v);
                self.infer_core(body, infer_only)
            }
            ExprKind::NatLit(_) => {
                if self.env.prims.nat {
                    Ok(self.store.wk.nat_ty)
                } else {
                    Err(KernelError::LiteralTypeMissing { literal: "Nat" })
                }
            }
            ExprKind::StrLit(_) => {
                if self.env.prims.string_literals() {
                    Ok(self.store.wk.string_ty)
                } else {
                    Err(KernelError::LiteralTypeMissing { literal: "String" })
                }
            }
            ExprKind::Proj(s, idx, x) => self.infer_proj(e, s, idx, x, infer_only),
        }
    }

    /// `body`, which belongs to the constant `info`, at the levels `ls`.
    fn body_at_levels(&mut self, info: &ConstantInfo, ls: LevelsId, body: ExprId) -> ExprId {
        if info.level_params.is_empty() || !self.store.has_level_param(body) {
            return body;
        }
        let key = (info.name, ls, body);
        if let Some(&r) = self.level_cache.get(&key) {
            return r;
        }
        let levels = self.store.levels(ls).to_vec();
        let r = self
            .store
            .instantiate_level_params(body, &info.level_params, &levels);
        self.level_cache.insert(key, r);
        r
    }

    fn infer_const(&mut self, n: NameId, ls: LevelsId, infer_only: bool) -> Result<ExprId> {
        let env = self.env;
        let info = env
            .find(n)
            .ok_or_else(|| KernelError::UnknownConstant { name: self.name(n) })?;
        let levels = self.store.levels(ls).to_vec();
        if info.level_params.len() != levels.len() {
            return Err(KernelError::LevelArgCount {
                name: self.name(n),
                expected: info.level_params.len(),
                got: levels.len(),
            });
        }
        if !infer_only {
            for &l in &levels {
                self.check_level(l)?;
            }
        }
        Ok(self.body_at_levels(info, ls, info.ty))
    }

    fn infer_app(&mut self, e: ExprId, infer_only: bool) -> Result<ExprId> {
        if !infer_only {
            let (f, a) = match self.store.kind(e) {
                ExprKind::App(f, a) => (f, a),
                _ => {
                    return Err(KernelError::FunctionExpected {
                        expr: self.render(e),
                    })
                }
            };
            let ft = self.infer_core(f, false)?;
            let ft = self.ensure_pi_core(ft, f)?;
            let at = self.infer_core(a, false)?;
            let (dom, body) = match self.store.kind(ft) {
                ExprKind::Pi(_, _, d, b) => (d, b),
                _ => {
                    return Err(KernelError::FunctionExpected {
                        expr: self.render(f),
                    })
                }
            };
            if !self.is_def_eq(at, dom)? {
                return Err(KernelError::AppTypeMismatch {
                    app: self.render(e),
                    expected: self.render(dom),
                    got: self.render(at),
                });
            }
            return Ok(self.store.instantiate1(body, a));
        }
        let (f, args) = self.store.app_args(e);
        let mut ft = self.infer_core(f, true)?;
        let mut j = 0;
        for i in 0..args.len() {
            match self.store.kind(ft) {
                ExprKind::Pi(_, _, _, b) => ft = b,
                _ => {
                    ft = self.store.instantiate_rev(ft, &args[j..i]);
                    ft = self.ensure_pi_core(ft, e)?;
                    ft = match self.store.kind(ft) {
                        ExprKind::Pi(_, _, _, b) => b,
                        _ => {
                            return Err(KernelError::FunctionExpected {
                                expr: self.render(e),
                            })
                        }
                    };
                    j = i;
                }
            }
        }
        Ok(self.store.instantiate_rev(ft, &args[j..]))
    }

    fn infer_lambda(&mut self, e: ExprId, infer_only: bool) -> Result<ExprId> {
        let mut fvars = Vec::new();
        let mut cur = e;
        while let ExprKind::Lam(n, bi, d, b) = self.store.kind(cur) {
            let d = self.store.instantiate_rev(d, &fvars);
            if !infer_only {
                let s = self.infer_core(d, false)?;
                self.ensure_sort_core(s, d)?;
            }
            fvars.push(self.store.mk_local(n, d, bi));
            cur = b;
        }
        let body = self.store.instantiate_rev(cur, &fvars);
        let r = self.infer_core(body, infer_only)?;
        let r = self.head_beta(r);
        Ok(self.store.mk_pi_fvars(&fvars, r))
    }

    fn infer_pi(&mut self, e: ExprId, infer_only: bool) -> Result<ExprId> {
        let mut fvars = Vec::new();
        let mut us = Vec::new();
        let mut cur = e;
        while let ExprKind::Pi(n, bi, d, b) = self.store.kind(cur) {
            let d = self.store.instantiate_rev(d, &fvars);
            let s = self.infer_core(d, infer_only)?;
            us.push(self.ensure_sort_core(s, d)?);
            fvars.push(self.store.mk_local(n, d, bi));
            cur = b;
        }
        let body = self.store.instantiate_rev(cur, &fvars);
        let s = self.infer_core(body, infer_only)?;
        let mut r = self.ensure_sort_core(s, body)?;
        for &u in us.iter().rev() {
            r = self.store.level_imax(u, r);
        }
        Ok(self.store.mk_sort(r))
    }

    fn infer_proj(
        &mut self,
        e: ExprId,
        sname: NameId,
        idx: u32,
        x: ExprId,
        infer_only: bool,
    ) -> Result<ExprId> {
        let invalid = |tc: &TypeChecker, reason| KernelError::InvalidProj {
            expr: tc.render(e),
            reason,
        };
        let xt = self.infer_core(x, infer_only)?;
        let ty = self.whnf(xt)?;
        let (head, args) = self.store.app_args(ty);
        let (iname, ilevels) = match self.store.kind(head) {
            ExprKind::Const(n, ls) => (n, ls),
            _ => {
                return Err(invalid(
                    self,
                    "the structure's type is not an inductive type",
                ))
            }
        };
        if iname != sname {
            return Err(invalid(
                self,
                "the structure's type does not match the projection",
            ));
        }
        let env = self.env;
        let ind = match env.find(iname).and_then(ConstantInfo::as_inductive) {
            Some(ind) => ind,
            None => return Err(invalid(self, "not an inductive type")),
        };
        if !env.is_structure_like(iname) || args.len() != ind.num_params as usize {
            return Err(invalid(self, "not a structure"));
        }
        let ctor = match env.find(ind.ctors[0]) {
            Some(c) => c,
            None => return Err(invalid(self, "missing constructor")),
        };
        if self.store.levels(ilevels).len() != ctor.level_params.len() {
            return Err(invalid(self, "universe arity mismatch"));
        }
        let mut r = self.body_at_levels(ctor, ilevels, ctor.ty);
        for &arg in &args {
            r = self.whnf(r)?;
            r = match self.store.kind(r) {
                ExprKind::Pi(_, _, _, b) => self.store.instantiate1(b, arg),
                _ => return Err(invalid(self, "ill-formed constructor type")),
            };
        }
        let sort = self.infer(ty)?;
        let level = self.ensure_sort_core(sort, ty)?;
        let is_prop_type = self.store.level_is_always_zero(level);
        for i in 0..idx {
            r = self.whnf(r)?;
            let (d, b) = match self.store.kind(r) {
                ExprKind::Pi(_, _, d, b) => (d, b),
                _ => return Err(invalid(self, "field index out of range")),
            };
            if self.store.has_loose_bvars(b) {
                if is_prop_type && !self.is_prop_strict(d)? {
                    return Err(invalid(self, "projecting data out of a proposition"));
                }
                let p = self.store.mk_proj(iname, i, x);
                r = self.store.instantiate1(b, p);
            } else {
                r = b;
            }
        }
        r = self.whnf(r)?;
        let d = match self.store.kind(r) {
            ExprKind::Pi(_, _, d, _) => d,
            _ => return Err(invalid(self, "field index out of range")),
        };
        if is_prop_type && !self.is_prop_strict(d)? {
            return Err(invalid(self, "projecting data out of a proposition"));
        }
        Ok(d)
    }

    /// Head β-reduction: `(fun x => b) a ...` to `b[a] ...`.
    fn head_beta(&mut self, e: ExprId) -> ExprId {
        let mut cur = e;
        loop {
            let (f, args) = self.store.app_args(cur);
            if args.is_empty() || !matches!(self.store.kind(f), ExprKind::Lam(..)) {
                return cur;
            }
            let mut body = f;
            let mut m = 0;
            while let ExprKind::Lam(_, _, _, b) = self.store.kind(body) {
                if m == args.len() {
                    break;
                }
                body = b;
                m += 1;
            }
            let inst = self.store.instantiate_rev(body, &args[..m]);
            cur = self.store.mk_apps(inst, &args[m..]);
        }
    }

    // ---------------------------------------------------------------- reduction

    /// Weak-head normal form without δ-unfolding or `Nat` acceleration.
    pub fn whnf_core(&mut self, e: ExprId) -> Result<ExprId> {
        self.whnf_core_with(e, false, false)
    }

    fn whnf_core_with(&mut self, e: ExprId, cheap_rec: bool, cheap_proj: bool) -> Result<ExprId> {
        match self.store.kind(e) {
            ExprKind::BVar(_)
            | ExprKind::Sort(_)
            | ExprKind::Pi(..)
            | ExprKind::Lam(..)
            | ExprKind::Const(..)
            | ExprKind::NatLit(_)
            | ExprKind::StrLit(_) => return Ok(e),
            ExprKind::FVar(id) => {
                if self.store.local(id).and_then(|d| d.value).is_none() {
                    return Ok(e);
                }
            }
            ExprKind::App(..) | ExprKind::Let(..) | ExprKind::Proj(..) => {}
        }
        let use_cache = !cheap_rec && !cheap_proj;
        if use_cache {
            if let Some(&r) = self.whnf_core_cache.get(&e) {
                return Ok(r);
            }
        }
        self.enter(e)?;
        let r = self.whnf_core_inner(e, cheap_rec, cheap_proj);
        self.leave();
        let r = r?;
        if use_cache {
            self.whnf_core_cache.insert(e, r);
        }
        Ok(r)
    }

    fn whnf_core_inner(&mut self, e: ExprId, cheap_rec: bool, cheap_proj: bool) -> Result<ExprId> {
        match self.store.kind(e) {
            ExprKind::FVar(id) => match self.store.local(id).and_then(|d| d.value) {
                Some(v) => self.whnf_core_with(v, cheap_rec, cheap_proj),
                None => Ok(e),
            },
            ExprKind::Proj(..) => match self.reduce_proj(e, cheap_rec, cheap_proj)? {
                Some(m) => self.whnf_core_with(m, cheap_rec, cheap_proj),
                None => Ok(e),
            },
            ExprKind::Let(_, _, v, b) => {
                let body = self.store.instantiate1(b, v);
                self.whnf_core_with(body, cheap_rec, cheap_proj)
            }
            ExprKind::App(..) => {
                let (f0, args) = self.store.app_args(e);
                let f = self.whnf_core_with(f0, cheap_rec, cheap_proj)?;
                if matches!(self.store.kind(f), ExprKind::Lam(..)) {
                    let mut body = f;
                    let mut m = 0;
                    while let ExprKind::Lam(_, _, _, b) = self.store.kind(body) {
                        if m == args.len() {
                            break;
                        }
                        body = b;
                        m += 1;
                    }
                    let inst = self.store.instantiate_rev(body, &args[..m]);
                    let r = self.store.mk_apps(inst, &args[m..]);
                    self.whnf_core_with(r, cheap_rec, cheap_proj)
                } else if f == f0 {
                    match self.reduce_recursor(e, cheap_rec, cheap_proj)? {
                        Some(r) => self.whnf_core_with(r, cheap_rec, cheap_proj),
                        None => Ok(e),
                    }
                } else {
                    let r = self.store.mk_apps(f, &args);
                    self.whnf_core_with(r, cheap_rec, cheap_proj)
                }
            }
            _ => Ok(e),
        }
    }

    /// Weak-head normal form with δ-unfolding and `Nat` acceleration.
    pub fn whnf(&mut self, e: ExprId) -> Result<ExprId> {
        match self.store.kind(e) {
            ExprKind::BVar(_)
            | ExprKind::Sort(_)
            | ExprKind::Pi(..)
            | ExprKind::NatLit(_)
            | ExprKind::StrLit(_) => return Ok(e),
            ExprKind::FVar(id) => {
                if self.store.local(id).and_then(|d| d.value).is_none() {
                    return Ok(e);
                }
            }
            _ => {}
        }
        if let Some(&r) = self.whnf_cache.get(&e) {
            return Ok(r);
        }
        self.enter(e)?;
        let r = self.whnf_loop(e);
        self.leave();
        let r = r?;
        self.whnf_cache.insert(e, r);
        Ok(r)
    }

    fn whnf_loop(&mut self, e: ExprId) -> Result<ExprId> {
        let mut t = e;
        loop {
            self.tick()?;
            let t1 = self.whnf_core_with(t, false, false)?;
            if let Some(v) = self.reduce_nat(t1)? {
                return Ok(v);
            }
            match self.unfold_definition(t1) {
                Some(next) => t = next,
                None => return Ok(t1),
            }
        }
    }

    /// The definition at the head of `e`, when δ can unfold it.
    fn is_delta(&self, e: ExprId) -> Option<&'a ConstantInfo> {
        let env = self.env;
        let head = self.store.app_fn(e);
        match self.store.kind(head) {
            ExprKind::Const(n, ls) => {
                let info = env.find(n)?;
                info.value()?;
                (info.level_params.len() == self.store.levels(ls).len()).then_some(info)
            }
            _ => None,
        }
    }

    fn unfold_definition_core(&mut self, e: ExprId) -> Option<ExprId> {
        let env = self.env;
        if let ExprKind::Const(n, ls) = self.store.kind(e) {
            let info = env.find(n)?;
            let value = info.value()?;
            if self.store.levels(ls).len() != info.level_params.len() {
                return None;
            }
            return Some(self.body_at_levels(info, ls, value));
        }
        None
    }

    /// One δ step at the head of `e`, if its head is an unfoldable constant.
    pub(crate) fn unfold_head(&mut self, e: ExprId) -> Option<ExprId> {
        self.unfold_definition(e)
    }

    fn unfold_definition(&mut self, e: ExprId) -> Option<ExprId> {
        if let ExprKind::App(..) = self.store.kind(e) {
            let (f, args) = self.store.app_args(e);
            let f2 = self.unfold_definition_core(f)?;
            Some(self.store.mk_apps(f2, &args))
        } else {
            self.unfold_definition_core(e)
        }
    }

    fn reduce_proj(
        &mut self,
        e: ExprId,
        cheap_rec: bool,
        cheap_proj: bool,
    ) -> Result<Option<ExprId>> {
        let (sname, idx, x) = match self.store.kind(e) {
            ExprKind::Proj(s, i, x) => (s, i, x),
            _ => return Ok(None),
        };
        let mut c = if cheap_proj {
            self.whnf_core_with(x, cheap_rec, cheap_proj)?
        } else {
            self.whnf(x)?
        };
        if let ExprKind::StrLit(s) = self.store.kind(c) {
            if self.env.prims.string_literals() {
                c = self.string_lit_whnf(s)?;
            }
        }
        let (mk, args) = self.store.app_args(c);
        let env = self.env;
        let ctor = match self.store.kind(mk) {
            ExprKind::Const(n, _) => match env.find(n).and_then(ConstantInfo::as_constructor) {
                Some(ctor) => ctor,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        if ctor.induct != sname {
            return Ok(None);
        }
        let i = ctor.num_params as usize + idx as usize;
        Ok(args.get(i).copied())
    }

    fn reduce_recursor(
        &mut self,
        e: ExprId,
        cheap_rec: bool,
        cheap_proj: bool,
    ) -> Result<Option<ExprId>> {
        if self.env.quot_initialized() {
            if let Some(r) = self.quot_reduce_rec(e)? {
                return Ok(Some(r));
            }
        }
        self.inductive_reduce_rec(e, cheap_rec, cheap_proj)
    }

    fn quot_reduce_rec(&mut self, e: ExprId) -> Result<Option<ExprId>> {
        let (f, args) = self.store.app_args(e);
        let env = self.env;
        let (mk_pos, arg_pos) = match self.store.kind(f) {
            ExprKind::Const(n, _) => match env.find(n).map(|c| &c.kind) {
                Some(ConstantKind::Quot(QuotKind::Lift)) => (5, 3),
                Some(ConstantKind::Quot(QuotKind::Ind)) => (4, 3),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if args.len() <= mk_pos {
            return Ok(None);
        }
        let mk = self.whnf(args[mk_pos])?;
        let (mk_fn, mk_args) = self.store.app_args(mk);
        let is_mk = match self.store.kind(mk_fn) {
            ExprKind::Const(n, _) => matches!(
                env.find(n).map(|c| &c.kind),
                Some(ConstantKind::Quot(QuotKind::Mk))
            ),
            _ => false,
        };
        if !is_mk || mk_args.len() != 3 {
            return Ok(None);
        }
        let r = self.store.mk_app(args[arg_pos], mk_args[2]);
        Ok(Some(self.store.mk_apps(r, &args[mk_pos + 1..])))
    }

    fn is_ctor_app(&self, e: ExprId) -> bool {
        let head = self.store.app_fn(e);
        match self.store.kind(head) {
            ExprKind::Const(n, _) => self
                .env
                .find(n)
                .and_then(ConstantInfo::as_constructor)
                .is_some(),
            _ => false,
        }
    }

    fn inductive_reduce_rec(
        &mut self,
        e: ExprId,
        cheap_rec: bool,
        cheap_proj: bool,
    ) -> Result<Option<ExprId>> {
        let (rec_fn, rec_args) = self.store.app_args(e);
        let env = self.env;
        let (info, rec_levels) = match self.store.kind(rec_fn) {
            ExprKind::Const(n, ls) => match env.find(n) {
                Some(info) => (info, ls),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let rv: &RecursorInfo = match info.as_recursor() {
            Some(rv) => rv,
            None => return Ok(None),
        };
        let major_idx = rv.major_idx();
        if major_idx >= rec_args.len() {
            return Ok(None);
        }
        let mut major = rec_args[major_idx];
        if rv.k {
            if let Some(c) = self.ctor_when_k(rv, major)? {
                major = c;
            }
        }
        major = if cheap_rec {
            self.whnf_core_with(major, cheap_rec, cheap_proj)?
        } else {
            self.whnf(major)?
        };
        match self.store.kind(major) {
            ExprKind::NatLit(n) if self.env.prims.nat => major = self.nat_lit_to_ctor(n),
            ExprKind::StrLit(s) if self.env.prims.string_literals() => {
                major = self.string_lit_whnf(s)?
            }
            _ => {
                if !self.is_ctor_app(major) {
                    major = self.ctor_when_structure(rv.major_induct, major)?;
                }
            }
        }
        let (mfn, margs) = self.store.app_args(major);
        let cname = match self.store.kind(mfn) {
            ExprKind::Const(n, _) => n,
            _ => return Ok(None),
        };
        let rule = match rv.rules.iter().find(|r| r.ctor == cname) {
            Some(rule) => rule,
            None => return Ok(None),
        };
        let nfields = rule.num_fields as usize;
        if nfields > margs.len() {
            return Ok(None);
        }
        if self.store.levels(rec_levels).len() != info.level_params.len() {
            return Ok(None);
        }
        let mut rhs = self.body_at_levels(info, rec_levels, rule.rhs);
        let pmm = (rv.num_params + rv.num_motives + rv.num_minors) as usize;
        rhs = self.store.mk_apps(rhs, &rec_args[..pmm]);
        let nparams = margs.len() - nfields;
        rhs = self.store.mk_apps(rhs, &margs[nparams..]);
        rhs = self.store.mk_apps(rhs, &rec_args[major_idx + 1..]);
        Ok(Some(rhs))
    }

    /// K-like reduction: a proof of a K-target type becomes its nullary constructor.
    fn ctor_when_k(&mut self, rv: &RecursorInfo, e: ExprId) -> Result<Option<ExprId>> {
        let ty = self.infer(e)?;
        let app_type = self.whnf(ty)?;
        let (head, args) = self.store.app_args(app_type);
        let levels = match self.store.kind(head) {
            ExprKind::Const(n, ls) if n == rv.major_induct => ls,
            _ => return Ok(None),
        };
        let env = self.env;
        let ctor = match env
            .find(rv.major_induct)
            .and_then(ConstantInfo::as_inductive)
        {
            Some(ind) => match ind.ctors.first() {
                Some(&c) => c,
                None => return Ok(None),
            },
            None => return Ok(None),
        };
        let np = rv.num_params as usize;
        if args.len() < np {
            return Ok(None);
        }
        let levels = self.store.levels(levels).to_vec();
        let c = self.store.mk_const(ctor, &levels);
        let new = self.store.mk_apps(c, &args[..np]);
        let new_type = self.infer(new)?;
        if !self.is_def_eq(app_type, new_type)? {
            return Ok(None);
        }
        Ok(Some(new))
    }

    /// Structure η for ι: a non-constructor of a structure type becomes `mk e.0 … e.n`.
    fn ctor_when_structure(&mut self, induct: NameId, e: ExprId) -> Result<ExprId> {
        if !self.env.is_structure_like(induct) || self.is_ctor_app(e) {
            return Ok(e);
        }
        let ty = self.infer(e)?;
        let e_type = self.whnf(ty)?;
        if self.store.const_name(self.store.app_fn(e_type)) != Some(induct) {
            return Ok(e);
        }
        let tt = self.infer(e_type)?;
        let tt = self.whnf(tt)?;
        match self.store.kind(tt) {
            ExprKind::Sort(l) if !self.store.level_is_always_zero(l) => {
                Ok(self.expand_eta_struct(e_type, e))
            }
            _ => Ok(e),
        }
    }

    fn expand_eta_struct(&mut self, e_type: ExprId, e: ExprId) -> ExprId {
        let (head, args) = self.store.app_args(e_type);
        let (iname, levels) = match self.store.kind(head) {
            ExprKind::Const(n, ls) => (n, ls),
            _ => return e,
        };
        let env = self.env;
        let ind = match env.find(iname).and_then(ConstantInfo::as_inductive) {
            Some(ind) => ind,
            None => return e,
        };
        let ctor = match ind
            .ctors
            .first()
            .and_then(|&c| env.find(c))
            .and_then(ConstantInfo::as_constructor)
        {
            Some(c) => c,
            None => return e,
        };
        let np = ind.num_params as usize;
        if args.len() < np {
            return e;
        }
        let levels = self.store.levels(levels).to_vec();
        let c = self.store.mk_const(ind.ctors[0], &levels);
        let mut r = self.store.mk_apps(c, &args[..np]);
        for i in 0..ctor.num_fields {
            let p = self.store.mk_proj(iname, i, e);
            r = self.store.mk_app(r, p);
        }
        r
    }

    fn nat_lit_to_ctor(&mut self, n: NatId) -> ExprId {
        let value = self.store.nat(n).clone();
        if value.is_zero() {
            return self.store.wk.nat_zero_c;
        }
        let pred = self.store.mk_nat_lit(value.pred());
        let succ = self.store.wk.nat_succ_c;
        self.store.mk_app(succ, pred)
    }

    /// The head of string-literal expansion: the constructor `String.mk` of a
    /// `List Char` string, otherwise `String.ofList`.
    fn string_head(&self) -> NameId {
        if self.env.prims.string {
            self.store.wk.string_mk
        } else {
            self.store.wk.string_of_list
        }
    }

    /// The expansion of a literal, reduced to a constructor application.
    fn string_lit_whnf(&mut self, s: StrId) -> Result<ExprId> {
        let e = self.string_lit_to_ctor(s);
        if self.env.prims.string {
            Ok(e)
        } else {
            self.whnf(e)
        }
    }

    /// `"ab"` to `String.mk [Char.ofNat 97, Char.ofNat 98]` (or `String.ofList`).
    pub fn string_lit_to_ctor(&mut self, s: StrId) -> ExprId {
        let chars: Vec<char> = self.store.str(s).chars().collect();
        let wk = self.store.wk.clone();
        let zero = wk.zero;
        let char_ty = self.store.mk_const(wk.char_, &[]);
        let nil = self.store.mk_const(wk.list_nil, &[zero]);
        let cons = self.store.mk_const(wk.list_cons, &[zero]);
        let of_nat = self.store.mk_const(wk.char_of_nat, &[]);
        let mut r = self.store.mk_app(nil, char_ty);
        for &c in chars.iter().rev() {
            let code = self.store.mk_nat_lit(Nat::from_u64(c as u64));
            let ch = self.store.mk_app(of_nat, code);
            r = self.store.mk_apps(cons, &[char_ty, ch, r]);
        }
        let head = self.string_head();
        let mk = self.store.mk_const(head, &[]);
        self.store.mk_app(mk, r)
    }

    fn nat_lit_ext(&self, e: ExprId) -> Option<Nat> {
        match self.store.kind(e) {
            ExprKind::NatLit(n) => Some(self.store.nat(n).clone()),
            _ if e == self.store.wk.nat_zero_c => Some(Nat::zero()),
            _ => None,
        }
    }

    fn reduce_nat(&mut self, e: ExprId) -> Result<Option<ExprId>> {
        if !self.nat_accel || !self.env.prims.nat || self.store.has_fvar(e) {
            return Ok(None);
        }
        let wk = self.store.wk.clone();
        match self.store.kind(e) {
            ExprKind::App(f, a) => {
                if f == wk.nat_succ_c {
                    let a2 = self.whnf(a)?;
                    return Ok(self
                        .nat_lit_ext(a2)
                        .map(|v| self.store.mk_nat_lit(v.succ())));
                }
                if let ExprKind::Const(n, ls) = self.store.kind(f) {
                    if n == wk.nat_log2 && ls == wk.no_levels && self.env.prims.nat_ops.contains(&n)
                    {
                        let a2 = self.whnf(a)?;
                        return Ok(self
                            .nat_lit_ext(a2)
                            .map(|v| self.store.mk_nat_lit(v.log2())));
                    }
                }
                let (op, x) = match self.store.kind(f) {
                    ExprKind::App(op, x) => (op, x),
                    _ => return Ok(None),
                };
                let n = match self.store.kind(op) {
                    ExprKind::Const(n, ls) if ls == wk.no_levels => n,
                    _ => return Ok(None),
                };
                if !self.env.prims.nat_ops.contains(&n) || n == wk.nat_log2 {
                    return Ok(None);
                }
                let x2 = self.whnf(x)?;
                let xv = match self.nat_lit_ext(x2) {
                    Some(v) => v,
                    None => return Ok(None),
                };
                let y2 = self.whnf(a)?;
                let yv = match self.nat_lit_ext(y2) {
                    Some(v) => v,
                    None => return Ok(None),
                };
                Ok(self.nat_binop(n, &xv, &yv))
            }
            _ => Ok(None),
        }
    }

    fn nat_binop(&mut self, op: NameId, x: &Nat, y: &Nat) -> Option<ExprId> {
        let wk = &self.store.wk;
        let max = self.limits.max_nat_bits;
        let bool_result = |b: bool, wk: &crate::store::WellKnown| {
            if b {
                wk.bool_true_c
            } else {
                wk.bool_false_c
            }
        };
        let value = if op == wk.nat_add {
            x.add(y)
        } else if op == wk.nat_sub {
            x.sub(y)
        } else if op == wk.nat_mul {
            if x.bits() + y.bits() > max {
                return None;
            }
            x.mul(y)
        } else if op == wk.nat_div {
            x.div(y)
        } else if op == wk.nat_mod {
            x.rem(y)
        } else if op == wk.nat_gcd {
            x.gcd(y)
        } else if op == wk.nat_beq {
            return Some(bool_result(x == y, wk));
        } else if op == wk.nat_ble {
            return Some(bool_result(x <= y, wk));
        } else if op == wk.nat_pow {
            x.pow(y, max)?
        } else if op == wk.nat_land {
            x.land(y)
        } else if op == wk.nat_lor {
            x.lor(y)
        } else if op == wk.nat_xor {
            x.xor(y)
        } else if op == wk.nat_shift_left {
            x.shift_left(y, max)?
        } else if op == wk.nat_shift_right {
            x.shift_right(y)
        } else {
            return None;
        };
        if value.bits() > max {
            return None;
        }
        Some(self.store.mk_nat_lit(value))
    }

    // ---------------------------------------------------------------- conversion

    /// Definitional equality.
    pub fn is_def_eq(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        let r = self.is_def_eq_core(t, s)?;
        if r {
            self.eqv_union(t, s);
        }
        Ok(r)
    }

    fn eqv_find(&mut self, e: ExprId) -> ExprId {
        let mut root = e;
        while let Some(&p) = self.eqv.get(&root) {
            if p == root {
                break;
            }
            root = p;
        }
        let mut cur = e;
        while cur != root {
            match self.eqv.insert(cur, root) {
                Some(next) => cur = next,
                None => break,
            }
        }
        root
    }

    fn eqv_union(&mut self, a: ExprId, b: ExprId) {
        let ra = self.eqv_find(a);
        let rb = self.eqv_find(b);
        if ra != rb {
            self.eqv.insert(ra, rb);
        }
    }

    fn levels_equivalent(&mut self, a: LevelsId, b: LevelsId) -> bool {
        if a == b {
            return true;
        }
        let la = self.store.levels(a).to_vec();
        let lb = self.store.levels(b).to_vec();
        la.len() == lb.len()
            && la
                .iter()
                .zip(lb.iter())
                .all(|(&x, &y)| self.store.level_is_equivalent(x, y))
    }

    fn is_def_eq_core(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        if self.store.depth(s) > self.limits.max_expr_depth {
            return Err(KernelError::DepthExceeded);
        }
        self.enter(t)?;
        let r = self.is_def_eq_inner(t, s);
        self.leave();
        r
    }

    fn quick_is_def_eq(&mut self, t: ExprId, s: ExprId) -> Result<Option<bool>> {
        if t == s || self.eqv_find(t) == self.eqv_find(s) {
            return Ok(Some(true));
        }
        if self.alpha_congruent(t, s)? {
            return Ok(Some(true));
        }
        match (self.store.kind(t), self.store.kind(s)) {
            (ExprKind::Lam(..), ExprKind::Lam(..)) | (ExprKind::Pi(..), ExprKind::Pi(..)) => {
                Ok(Some(self.is_def_eq_binding(t, s)?))
            }
            (ExprKind::Sort(a), ExprKind::Sort(b)) => {
                Ok(Some(self.store.level_is_equivalent(a, b)))
            }
            (ExprKind::NatLit(a), ExprKind::NatLit(b)) => Ok(Some(a == b)),
            (ExprKind::StrLit(a), ExprKind::StrLit(b)) => Ok(Some(a == b)),
            _ => Ok(None),
        }
    }

    /// Tests structural equality modulo binder names and annotations, with a bounded DAG walk.
    fn alpha_congruent(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        const MAX_PAIRS: usize = 256;
        let mut todo = Vec::with_capacity(16);
        if !self.alpha_children(t, s, &mut todo) {
            return Ok(false);
        }
        let mut visited: Option<FxSet<(ExprId, ExprId)>> = None;
        let mut steps = 0usize;
        while let Some((t, s)) = todo.pop() {
            if t == s {
                continue;
            }
            if let Some(ref set) = visited {
                if set.contains(&(t, s)) {
                    continue;
                }
            }
            if steps >= MAX_PAIRS || !self.alpha_children(t, s, &mut todo) {
                return Ok(false);
            }
            self.tick()?;
            steps += 1;
            if steps > 12 {
                visited.get_or_insert_with(FxSet::default).insert((t, s));
            }
        }
        Ok(true)
    }

    fn alpha_children(&self, t: ExprId, s: ExprId, todo: &mut Vec<(ExprId, ExprId)>) -> bool {
        match (self.store.kind(t), self.store.kind(s)) {
            (ExprKind::App(f, a), ExprKind::App(g, b)) => todo.extend([(a, b), (f, g)]),
            (ExprKind::Lam(_, _, a, b), ExprKind::Lam(_, _, c, d))
            | (ExprKind::Pi(_, _, a, b), ExprKind::Pi(_, _, c, d)) => {
                todo.extend([(b, d), (a, c)]);
            }
            (ExprKind::Let(_, a, b, c), ExprKind::Let(_, d, e, f)) => {
                todo.extend([(c, f), (b, e), (a, d)]);
            }
            (ExprKind::Proj(n, i, a), ExprKind::Proj(m, j, b)) if n == m && i == j => {
                todo.push((a, b));
            }
            _ => return false,
        }
        true
    }

    fn is_def_eq_inner(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        if let Some(r) = self.quick_is_def_eq(t, s)? {
            return Ok(r);
        }
        let bool_true = self.store.wk.bool_true_c;
        if !self.store.has_fvar(t) && s == bool_true && self.whnf(t)? == bool_true {
            return Ok(true);
        }
        let t_n = self.whnf_core_with(t, false, true)?;
        let s_n = self.whnf_core_with(s, false, true)?;
        if t_n != t || s_n != s {
            if let Some(r) = self.quick_is_def_eq(t_n, s_n)? {
                return Ok(r);
            }
        }
        if let Some(r) = self.is_def_eq_proof_irrel(t_n, s_n)? {
            return Ok(r);
        }
        let (t_n, s_n, r) = self.lazy_delta_reduction(t_n, s_n)?;
        if let Some(r) = r {
            return Ok(r);
        }
        match (self.store.kind(t_n), self.store.kind(s_n)) {
            (ExprKind::Const(n1, l1), ExprKind::Const(n2, l2)) => {
                if n1 == n2 && self.levels_equivalent(l1, l2) {
                    return Ok(true);
                }
            }
            (ExprKind::FVar(a), ExprKind::FVar(b)) if a == b => return Ok(true),
            (ExprKind::Proj(s1, i1, x1), ExprKind::Proj(s2, i2, x2)) => {
                if s1 == s2 && i1 == i2 && self.is_def_eq(x1, x2)? {
                    return Ok(true);
                }
            }
            _ => {}
        }
        let t_nn = self.whnf_core_with(t_n, false, false)?;
        let s_nn = self.whnf_core_with(s_n, false, false)?;
        if t_nn != t_n || s_nn != s_n {
            return self.is_def_eq_core(t_nn, s_nn);
        }
        if self.is_def_eq_app(t_n, s_n)? {
            return Ok(true);
        }
        if self.try_eta_expansion(t_n, s_n)? {
            return Ok(true);
        }
        if self.try_eta_struct(t_n, s_n)? {
            return Ok(true);
        }
        if let Some(r) = self.try_string_lit_expansion(t_n, s_n)? {
            return Ok(r);
        }
        self.is_def_eq_unit_like(t_n, s_n)
    }

    fn is_def_eq_binding(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        let is_pi = matches!(self.store.kind(t), ExprKind::Pi(..));
        let mut subst: Vec<ExprId> = Vec::new();
        let (mut t, mut s) = (t, s);
        loop {
            let (tn, td, tb, sbi, sn, sd, sb) = match (self.store.kind(t), self.store.kind(s)) {
                (ExprKind::Pi(tn, _, td, tb), ExprKind::Pi(sn, sbi, sd, sb)) if is_pi => {
                    (tn, td, tb, sbi, sn, sd, sb)
                }
                (ExprKind::Lam(tn, _, td, tb), ExprKind::Lam(sn, sbi, sd, sb)) if !is_pi => {
                    (tn, td, tb, sbi, sn, sd, sb)
                }
                _ => break,
            };
            let _ = tn;
            let mut s_ty = None;
            if td != sd {
                let sdi = self.store.instantiate_rev(sd, &subst);
                let tdi = self.store.instantiate_rev(td, &subst);
                if !self.is_def_eq(tdi, sdi)? {
                    return Ok(false);
                }
                s_ty = Some(sdi);
            }
            if self.store.has_loose_bvars(tb) || self.store.has_loose_bvars(sb) {
                let ty = match s_ty {
                    Some(ty) => ty,
                    None => self.store.instantiate_rev(sd, &subst),
                };
                subst.push(self.store.mk_local(sn, ty, sbi));
            } else {
                subst.push(self.store.mk_prop());
            }
            t = tb;
            s = sb;
        }
        let ti = self.store.instantiate_rev(t, &subst);
        let si = self.store.instantiate_rev(s, &subst);
        self.is_def_eq(ti, si)
    }

    fn is_def_eq_proof_irrel(&mut self, t: ExprId, s: ExprId) -> Result<Option<bool>> {
        let t_ty = self.infer(t)?;
        if !self.is_prop_strict(t_ty)? {
            return Ok(None);
        }
        let s_ty = self.infer(s)?;
        Ok(Some(self.is_def_eq(t_ty, s_ty)?))
    }

    fn is_nat_zero(&self, e: ExprId) -> bool {
        if e == self.store.wk.nat_zero_c {
            return true;
        }
        matches!(self.store.kind(e), ExprKind::NatLit(n) if self.store.nat(n).is_zero())
    }

    fn is_nat_succ(&mut self, e: ExprId) -> Option<ExprId> {
        match self.store.kind(e) {
            ExprKind::NatLit(n) => {
                let v = self.store.nat(n).clone();
                (!v.is_zero()).then(|| self.store.mk_nat_lit(v.pred()))
            }
            ExprKind::App(f, a) if f == self.store.wk.nat_succ_c => Some(a),
            _ => None,
        }
    }

    fn is_def_eq_offset(&mut self, t: ExprId, s: ExprId) -> Result<Option<bool>> {
        if !self.env.prims.nat {
            return Ok(None);
        }
        if self.is_nat_zero(t) && self.is_nat_zero(s) {
            return Ok(Some(true));
        }
        match (self.is_nat_succ(t), self.is_nat_succ(s)) {
            (Some(a), Some(b)) => Ok(Some(self.is_def_eq_core(a, b)?)),
            _ => Ok(None),
        }
    }

    fn compare_hints(a: Hints, b: Hints) -> i32 {
        match (a, b) {
            (Hints::Regular(x), Hints::Regular(y)) => match x.cmp(&y) {
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => -1,
                std::cmp::Ordering::Less => 1,
            },
            (Hints::Opaque, Hints::Opaque) | (Hints::Abbrev, Hints::Abbrev) => 0,
            (Hints::Opaque, _) => 1,
            (_, Hints::Opaque) => -1,
            (Hints::Abbrev, _) => -1,
            (_, Hints::Abbrev) => 1,
        }
    }

    fn lazy_delta_reduction(
        &mut self,
        t: ExprId,
        s: ExprId,
    ) -> Result<(ExprId, ExprId, Option<bool>)> {
        let (mut t_n, mut s_n) = (t, s);
        loop {
            self.tick()?;
            if let Some(r) = self.is_def_eq_offset(t_n, s_n)? {
                return Ok((t_n, s_n, Some(r)));
            }
            if !self.store.has_fvar(t_n) && !self.store.has_fvar(s_n) {
                if let Some(tv) = self.reduce_nat(t_n)? {
                    let r = self.is_def_eq_core(tv, s_n)?;
                    return Ok((t_n, s_n, Some(r)));
                }
                if let Some(sv) = self.reduce_nat(s_n)? {
                    let r = self.is_def_eq_core(t_n, sv)?;
                    return Ok((t_n, s_n, Some(r)));
                }
            }
            match self.lazy_delta_step(&mut t_n, &mut s_n)? {
                Step::Continue => {}
                Step::Stuck => return Ok((t_n, s_n, None)),
                Step::Done(r) => return Ok((t_n, s_n, Some(r))),
            }
        }
    }

    /// One δ step, then `whnf_core` with projections reduced through `whnf`,
    /// as in Lean's `lazy_delta_reduction_step`.
    fn unfold_whnf(&mut self, e: ExprId) -> Result<ExprId> {
        match self.unfold_definition(e) {
            Some(u) => self.whnf_core_with(u, false, false),
            None => Ok(e),
        }
    }

    fn lazy_delta_step(&mut self, t_n: &mut ExprId, s_n: &mut ExprId) -> Result<Step> {
        let dt = self.is_delta(*t_n);
        let ds = self.is_delta(*s_n);
        match (dt, ds) {
            (None, None) => return Ok(Step::Stuck),
            (Some(_), None) => *t_n = self.unfold_whnf(*t_n)?,
            (None, Some(_)) => *s_n = self.unfold_whnf(*s_n)?,
            (Some(a), Some(b)) => {
                let c = Self::compare_hints(a.hints(), b.hints());
                if c < 0 {
                    *t_n = self.unfold_whnf(*t_n)?;
                } else if c > 0 {
                    *s_n = self.unfold_whnf(*s_n)?;
                } else {
                    let both_apps = matches!(self.store.kind(*t_n), ExprKind::App(..))
                        && matches!(self.store.kind(*s_n), ExprKind::App(..));
                    if both_apps
                        && a.name == b.name
                        && a.hints().is_regular()
                        && !self.failure.contains(&(*t_n, *s_n))
                    {
                        let lt = match self.store.kind(self.store.app_fn(*t_n)) {
                            ExprKind::Const(_, ls) => ls,
                            _ => self.store.wk.no_levels,
                        };
                        let ls = match self.store.kind(self.store.app_fn(*s_n)) {
                            ExprKind::Const(_, ls) => ls,
                            _ => self.store.wk.no_levels,
                        };
                        if self.levels_equivalent(lt, ls) && self.is_def_eq_args(*t_n, *s_n)? {
                            return Ok(Step::Done(true));
                        }
                        self.failure.insert((*t_n, *s_n));
                    }
                    *t_n = self.unfold_whnf(*t_n)?;
                    *s_n = self.unfold_whnf(*s_n)?;
                }
            }
        }
        match self.quick_is_def_eq(*t_n, *s_n)? {
            Some(r) => Ok(Step::Done(r)),
            None => Ok(Step::Continue),
        }
    }

    fn is_def_eq_args(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        let (_, ta) = self.store.app_args(t);
        let (_, sa) = self.store.app_args(s);
        if ta.len() != sa.len() {
            return Ok(false);
        }
        for (x, y) in ta.into_iter().zip(sa) {
            if !self.is_def_eq(x, y)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn is_def_eq_app(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        if !matches!(self.store.kind(t), ExprKind::App(..))
            || !matches!(self.store.kind(s), ExprKind::App(..))
        {
            return Ok(false);
        }
        let (tf, ta) = self.store.app_args(t);
        let (sf, sa) = self.store.app_args(s);
        if ta.len() != sa.len() || !self.is_def_eq(tf, sf)? {
            return Ok(false);
        }
        for (x, y) in ta.into_iter().zip(sa) {
            if !self.is_def_eq(x, y)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn try_eta_expansion(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        Ok(self.try_eta_expansion_core(t, s)? || self.try_eta_expansion_core(s, t)?)
    }

    fn try_eta_expansion_core(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        if !matches!(self.store.kind(t), ExprKind::Lam(..))
            || matches!(self.store.kind(s), ExprKind::Lam(..))
        {
            return Ok(false);
        }
        let s_ty = self.infer(s)?;
        let s_ty = self.whnf(s_ty)?;
        match self.store.kind(s_ty) {
            ExprKind::Pi(n, bi, d, _) => {
                let lifted = self.store.lift_loose_bvars(s, 0, 1);
                let b0 = self.store.mk_bvar(0);
                let body = self.store.mk_app(lifted, b0);
                let new_s = self.store.mk_lambda(n, bi, d, body);
                self.is_def_eq(t, new_s)
            }
            _ => Ok(false),
        }
    }

    fn try_eta_struct(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        Ok(self.try_eta_struct_core(t, s)? || self.try_eta_struct_core(s, t)?)
    }

    fn try_eta_struct_core(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        let (f, args) = self.store.app_args(s);
        let env = self.env;
        let ctor = match self.store.kind(f) {
            ExprKind::Const(n, _) => match env.find(n).and_then(ConstantInfo::as_constructor) {
                Some(c) => c,
                None => return Ok(false),
            },
            _ => return Ok(false),
        };
        let np = ctor.num_params as usize;
        if args.len() != np + ctor.num_fields as usize || !env.is_structure_like(ctor.induct) {
            return Ok(false);
        }
        let tt = self.infer(t)?;
        let st = self.infer(s)?;
        if !self.is_def_eq(tt, st)? {
            return Ok(false);
        }
        for (i, &arg) in args.iter().enumerate().skip(np) {
            let p = self.store.mk_proj(ctor.induct, (i - np) as u32, t);
            if !self.is_def_eq(p, arg)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn try_string_lit_expansion(&mut self, t: ExprId, s: ExprId) -> Result<Option<bool>> {
        if let Some(r) = self.string_lit_expansion_core(t, s)? {
            return Ok(Some(r));
        }
        self.string_lit_expansion_core(s, t)
    }

    fn string_lit_expansion_core(&mut self, t: ExprId, s: ExprId) -> Result<Option<bool>> {
        if !self.env.prims.string_literals() {
            return Ok(None);
        }
        let lit = match self.store.kind(t) {
            ExprKind::StrLit(l) => l,
            _ => return Ok(None),
        };
        let mk = self.string_head();
        if matches!(self.store.kind(s), ExprKind::App(..))
            && self.store.is_const_named(self.store.app_fn(s), mk)
        {
            let expanded = self.string_lit_to_ctor(lit);
            return Ok(Some(self.is_def_eq_core(expanded, s)?));
        }
        Ok(None)
    }

    fn is_def_eq_unit_like(&mut self, t: ExprId, s: ExprId) -> Result<bool> {
        let tt = self.infer(t)?;
        let t_ty = self.whnf(tt)?;
        let head = self.store.app_fn(t_ty);
        let env = self.env;
        let iname = match self.store.kind(head) {
            ExprKind::Const(n, _) => n,
            _ => return Ok(false),
        };
        if !env.is_structure_like(iname) {
            return Ok(false);
        }
        let fields = env
            .find(iname)
            .and_then(ConstantInfo::as_inductive)
            .and_then(|i| i.ctors.first())
            .and_then(|&c| env.find(c))
            .and_then(ConstantInfo::as_constructor)
            .map(|c| c.num_fields);
        if fields != Some(0) {
            return Ok(false);
        }
        let st = self.infer(s)?;
        self.is_def_eq_core(t_ty, st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_sharing_a_body_keep_their_own_level_parameters() {
        let mut kernel = crate::Kernel::new();
        let (u, v) = (kernel.store.name("u"), kernel.store.name("v"));
        let lu = kernel.store.level_param(u);
        let ty = kernel.store.mk_sort(lu);
        let names = ["first", "second"].map(|n| kernel.store.name(n));
        for (name, level_params) in names.into_iter().zip([vec![u, v], vec![v, u]]) {
            kernel
                .add(&crate::Declaration::Axiom {
                    name,
                    level_params,
                    ty,
                })
                .unwrap();
        }
        let (zero, one) = (kernel.store.wk.zero, kernel.store.wk.one);
        let consts = names.map(|n| kernel.store.mk_const(n, &[zero, one]));
        let sorts = [zero, one].map(|l| kernel.store.mk_sort(l));
        let mut tc = kernel.checker();
        assert_eq!(consts.map(|c| tc.infer(c).unwrap()), sorts);
    }

    #[test]
    fn cache_invalidates_across_level_params() {
        let mut store = Store::new();
        let env = Environment::new();
        let u = store.name("u");
        let lu = store.level_param(u);
        let sort_u = store.mk_sort(lu);

        let mut tc = TypeChecker::new(&mut store, &env, Limits::default()).with_level_params(&[u]);
        assert!(tc.check(sort_u).is_ok());
        let cache = tc.into_cache();

        let mut tc = TypeChecker::with_cache(&mut store, &env, Limits::default(), cache)
            .with_level_params(&[u]);
        assert!(tc.check(sort_u).is_ok());
        assert_eq!(tc.fuel_used(), 0);
        let cache = tc.into_cache();

        let mut tc = TypeChecker::with_cache(&mut store, &env, Limits::default(), cache)
            .with_level_params(&[]);
        assert!(matches!(
            tc.check(sort_u),
            Err(KernelError::UndefinedLevelParam { ref param }) if param == "u"
        ));
    }

    #[test]
    fn cache_invalidates_from_unrestricted_to_restricted_level_params() {
        let mut store = Store::new();
        let env = Environment::new();
        let u = store.name("u");
        let lu = store.level_param(u);
        let sort_u = store.mk_sort(lu);

        let mut tc = TypeChecker::new(&mut store, &env, Limits::default());
        assert!(tc.check(sort_u).is_ok());
        let cache = tc.into_cache();

        let mut tc = TypeChecker::with_cache(&mut store, &env, Limits::default(), cache)
            .with_level_params(&[]);
        assert!(matches!(
            tc.check(sort_u),
            Err(KernelError::UndefinedLevelParam { ref param }) if param == "u"
        ));
    }
}
