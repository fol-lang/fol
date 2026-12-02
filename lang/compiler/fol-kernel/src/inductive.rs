//! Inductive blocks: checking, recursor generation, and nested elimination.
//!
//! Follows Lean 4's `inductive.cpp`. A nested occurrence `J Ds` (an existing
//! inductive applied to parameters that mention the types being declared) is
//! replaced by an auxiliary type copied from `J`; the resulting mutual block
//! is checked, and its constants are translated back, with the auxiliary
//! recursors renamed `I.rec_1`, `I.rec_2`, and so on.

use crate::env::{
    ConstantInfo, ConstantKind, ConstructorInfo, Environment, InductiveDecl, InductiveInfo,
    InductiveType, RecursorInfo, RecursorRule,
};
use crate::error::KernelError;
use crate::expr::{BinderInfo, ExprKind};
use crate::hash::FxSet;
use crate::store::{ExprId, LevelId, NameId, Store};
use crate::tc::{Limits, Result, TypeChecker};

const MAX_AUX_TYPES: usize = 64;

pub(crate) fn check_no_free(store: &Store, decl: NameId, e: ExprId) -> Result<()> {
    if store.has_fvar(e) {
        return Err(KernelError::DeclHasFreeVar {
            decl: store.render_name(decl),
        });
    }
    if store.has_loose_bvars(e) {
        return Err(KernelError::DeclHasLooseBVar {
            decl: store.render_name(decl),
        });
    }
    Ok(())
}

pub(crate) fn check_level_params(store: &Store, decl: NameId, params: &[NameId]) -> Result<()> {
    for (i, p) in params.iter().enumerate() {
        if params[..i].contains(p) {
            return Err(KernelError::DuplicateLevelParam {
                decl: store.render_name(decl),
                param: store.render_name(*p),
            });
        }
    }
    Ok(())
}

pub(crate) fn check_fresh(store: &Store, env: &Environment, name: NameId) -> Result<()> {
    if env.contains(name) {
        return Err(KernelError::AlreadyDeclared {
            name: store.render_name(name),
        });
    }
    Ok(())
}

fn rec_name(store: &mut Store, ind: NameId) -> NameId {
    store.name_append(ind, "rec")
}

/// Types, recursors, and constructors of one block must have distinct names.
fn check_block_names(store: &mut Store, decl: &InductiveDecl) -> Result<()> {
    let mut seen = FxSet::default();
    for t in &decl.types {
        let rn = rec_name(store, t.name);
        for n in [t.name, rn] {
            if !seen.insert(n) {
                return Err(KernelError::AlreadyDeclared {
                    name: store.render_name(n),
                });
            }
        }
    }
    let mut ctors = FxSet::default();
    for t in &decl.types {
        for &(c, _) in &t.ctors {
            if !ctors.insert(c) {
                return Err(KernelError::DuplicateConstructor {
                    ctor: store.render_name(c),
                });
            }
            if seen.contains(&c) {
                return Err(KernelError::AlreadyDeclared {
                    name: store.render_name(c),
                });
            }
        }
    }
    Ok(())
}

/// Adds an inductive block, or leaves the environment unchanged on error.
pub(crate) fn add_inductive(
    store: &mut Store,
    env: &mut Environment,
    decl: &InductiveDecl,
    limits: Limits,
) -> Result<()> {
    let first = match decl.types.first() {
        Some(t) => t.name,
        None => return Err(KernelError::EmptyInductiveBlock),
    };
    check_level_params(store, first, &decl.level_params)?;
    for t in &decl.types {
        check_no_free(store, t.name, t.ty)?;
        for &(c, ct) in &t.ctors {
            check_no_free(store, c, ct)?;
        }
    }
    check_block_names(store, decl)?;
    let checkpoint = env.checkpoint();
    let result = add_inductive_core(store, env, decl, limits);
    if result.is_err() {
        env.rollback(checkpoint);
    }
    result
}

fn add_inductive_core(
    store: &mut Store,
    env: &mut Environment,
    decl: &InductiveDecl,
    limits: Limits,
) -> Result<()> {
    let nested = ElimNested::run(store, env, decl)?;
    match nested {
        None => {
            let mut add = AddInductive::new(store, decl, limits, 0);
            add.run(store, env)?;
            Ok(())
        }
        Some(nested) => {
            let checkpoint = env.checkpoint();
            let num_aux = (nested.decl.types.len() - decl.types.len()) as u32;
            let mut add = AddInductive::new(store, &nested.decl, limits, num_aux);
            add.run(store, env)?;
            let restored = nested.restore_all(store, env, decl, num_aux)?;
            env.rollback(checkpoint);
            let mut names = FxSet::default();
            for info in &restored {
                if env.contains(info.name) || !names.insert(info.name) {
                    return Err(KernelError::AlreadyDeclared {
                        name: store.render_name(info.name),
                    });
                }
            }
            for info in restored {
                env.insert(info);
            }
            let fuel = add.fuel;
            let mut tc = TypeChecker::new(store, env, Limits { fuel, ..limits })
                .with_level_params(&decl.level_params);
            for t in &decl.types {
                for &(c, _) in &t.ctors {
                    let ty = tc.env().find(c).map(|i| i.ty);
                    if let Some(ty) = ty {
                        tc.check(ty)?;
                    }
                }
            }
            Ok(())
        }
    }
}

struct RecInfo {
    motive: ExprId,
    minors: Vec<ExprId>,
    indices: Vec<ExprId>,
    major: ExprId,
}

struct AddInductive {
    lparams: Vec<NameId>,
    levels: Vec<LevelId>,
    nparams: usize,
    types: Vec<InductiveType>,
    num_nested: u32,
    limits: Limits,
    fuel: u64,
    nindices: Vec<usize>,
    result_level: LevelId,
    is_not_zero: bool,
    params: Vec<ExprId>,
    ind_consts: Vec<ExprId>,
    names: Vec<NameId>,
    elim_level: LevelId,
    k_target: bool,
    rec_infos: Vec<RecInfo>,
}

impl AddInductive {
    fn new(
        store: &mut Store,
        decl: &InductiveDecl,
        limits: Limits,
        num_nested: u32,
    ) -> AddInductive {
        let levels = decl
            .level_params
            .iter()
            .map(|&p| store.level_param(p))
            .collect();
        AddInductive {
            lparams: decl.level_params.clone(),
            levels,
            nparams: decl.num_params as usize,
            types: decl.types.clone(),
            num_nested,
            limits,
            fuel: limits.fuel,
            nindices: Vec::new(),
            result_level: store.level_zero(),
            is_not_zero: false,
            params: Vec::new(),
            ind_consts: Vec::new(),
            names: decl.types.iter().map(|t| t.name).collect(),
            elim_level: store.level_zero(),
            k_target: false,
            rec_infos: Vec::new(),
        }
    }

    fn tc<'b>(&self, store: &'b mut Store, env: &'b Environment) -> TypeChecker<'b> {
        let limits = Limits {
            fuel: self.fuel,
            ..self.limits
        };
        TypeChecker::new(store, env, limits).with_level_params(&self.lparams)
    }

    fn run(&mut self, store: &mut Store, env: &mut Environment) -> Result<()> {
        self.check_inductive_types(store, env)?;
        self.declare_inductive_types(store, env);
        self.check_constructors(store, env)?;
        self.declare_constructors(store, env);
        self.init_elim_level(store, env)?;
        self.init_k_target(store);
        self.mk_rec_infos(store, env)?;
        self.declare_recursors(store, env)
    }

    fn param_type(&self, store: &Store, i: usize) -> ExprId {
        match store.kind(self.params[i]) {
            ExprKind::FVar(id) => store.local(id).map(|d| d.ty).unwrap_or(self.params[i]),
            _ => self.params[i],
        }
    }

    fn check_inductive_types(&mut self, store: &mut Store, env: &Environment) -> Result<()> {
        let types = self.types.clone();
        let mut tc = self.tc(store, env);
        for (idx, it) in types.iter().enumerate() {
            check_fresh(tc.store, env, it.name)?;
            let rn = rec_name(tc.store, it.name);
            check_fresh(tc.store, env, rn)?;
            tc.check(it.ty)?;
            let mut t = tc.whnf(it.ty)?;
            let mut i = 0;
            let mut nindices = 0;
            while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
                if i < self.nparams {
                    if idx == 0 {
                        let p = tc.store.mk_local(n, d, bi);
                        self.params.push(p);
                        t = tc.store.instantiate1(b, p);
                    } else {
                        let pt = self.param_type(tc.store, i);
                        if !tc.is_def_eq(d, pt)? {
                            return Err(KernelError::InductiveParamsMismatch {
                                ind: tc.store.render_name(it.name),
                            });
                        }
                        t = tc.store.instantiate1(b, self.params[i]);
                    }
                    i += 1;
                } else {
                    let x = tc.store.mk_local(n, d, bi);
                    t = tc.store.instantiate1(b, x);
                    nindices += 1;
                }
                t = tc.whnf(t)?;
            }
            if i != self.nparams {
                return Err(KernelError::InductiveNumParams {
                    ind: tc.store.render_name(it.name),
                });
            }
            let level = tc.ensure_sort(t)?;
            if idx == 0 {
                self.result_level = level;
                self.is_not_zero = tc.store.level_is_not_zero(level);
            } else if !tc.store.level_is_equivalent(level, self.result_level) {
                return Err(KernelError::MutualUniverseMismatch {
                    ind: tc.store.render_name(it.name),
                });
            }
            self.nindices.push(nindices);
            let c = tc.store.mk_const(it.name, &self.levels);
            self.ind_consts.push(c);
        }
        self.fuel = tc.fuel_left();
        Ok(())
    }

    fn has_ind_occ(&self, store: &Store, e: ExprId) -> bool {
        store.mentions_const(e, &self.names)
    }

    fn is_rec(&self, store: &Store) -> bool {
        self.types.iter().any(|t| {
            t.ctors.iter().any(|&(_, ct)| {
                let mut cur = ct;
                while let ExprKind::Pi(_, _, d, b) = store.kind(cur) {
                    if self.has_ind_occ(store, d) {
                        return true;
                    }
                    cur = b;
                }
                false
            })
        })
    }

    fn is_reflexive(&self, store: &Store) -> bool {
        self.types.iter().any(|t| {
            t.ctors.iter().any(|&(_, ct)| {
                let mut cur = ct;
                while let ExprKind::Pi(_, _, d, b) = store.kind(cur) {
                    if matches!(store.kind(d), ExprKind::Pi(..)) && self.has_ind_occ(store, d) {
                        return true;
                    }
                    cur = b;
                }
                false
            })
        })
    }

    fn declare_inductive_types(&self, store: &mut Store, env: &mut Environment) {
        let is_rec = self.is_rec(store);
        let is_reflexive = self.is_reflexive(store);
        for (idx, it) in self.types.iter().enumerate() {
            env.insert(ConstantInfo {
                name: it.name,
                level_params: self.lparams.clone(),
                ty: it.ty,
                kind: ConstantKind::Inductive(InductiveInfo {
                    num_params: self.nparams as u32,
                    num_indices: self.nindices[idx] as u32,
                    all: self.names.clone(),
                    ctors: it.ctors.iter().map(|&(c, _)| c).collect(),
                    num_nested: self.num_nested,
                    is_rec,
                    is_reflexive,
                }),
            });
        }
    }

    /// `t` is `I params indices` for the `idx`-th type of the block.
    fn is_valid_ind_app_at(&self, store: &Store, t: ExprId, idx: usize) -> bool {
        let (head, args) = store.app_args(t);
        head == self.ind_consts[idx]
            && args.len() == self.nparams + self.nindices[idx]
            && args[..self.nparams] == self.params[..]
            && args[self.nparams..]
                .iter()
                .all(|&index| !self.has_ind_occ(store, index))
    }

    fn is_valid_ind_app(&self, store: &Store, t: ExprId) -> Option<usize> {
        (0..self.types.len()).find(|&idx| self.is_valid_ind_app_at(store, t, idx))
    }

    fn check_positivity(
        &self,
        tc: &mut TypeChecker,
        t: ExprId,
        ctor: NameId,
        arg: usize,
    ) -> Result<()> {
        let mut t = tc.whnf(t)?;
        loop {
            if !self.has_ind_occ(tc.store, t) {
                return Ok(());
            }
            match tc.store.kind(t) {
                ExprKind::Pi(n, bi, d, b) => {
                    if self.has_ind_occ(tc.store, d) {
                        return Err(KernelError::NonPositive {
                            ctor: tc.store.render_name(ctor),
                            arg,
                        });
                    }
                    let x = tc.store.mk_local(n, d, bi);
                    let body = tc.store.instantiate1(b, x);
                    t = tc.whnf(body)?;
                }
                _ => {
                    if self.is_valid_ind_app(tc.store, t).is_some() {
                        return Ok(());
                    }
                    return Err(KernelError::InvalidOccurrence {
                        ctor: tc.store.render_name(ctor),
                        arg,
                    });
                }
            }
        }
    }

    fn check_constructors(&mut self, store: &mut Store, env: &Environment) -> Result<()> {
        let types = self.types.clone();
        let mut tc = self.tc(store, env);
        let mut seen = FxSet::default();
        for (idx, it) in types.iter().enumerate() {
            for &(cn, ct) in &it.ctors {
                if !seen.insert(cn) {
                    return Err(KernelError::DuplicateConstructor {
                        ctor: tc.store.render_name(cn),
                    });
                }
                check_fresh(tc.store, env, cn)?;
                tc.check(ct)?;
                let mut t = ct;
                let mut i = 0;
                while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
                    if i < self.nparams {
                        let pt = self.param_type(tc.store, i);
                        if !tc.is_def_eq(d, pt)? {
                            return Err(KernelError::CtorParamMismatch {
                                ctor: tc.store.render_name(cn),
                                arg: i,
                            });
                        }
                        t = tc.store.instantiate1(b, self.params[i]);
                    } else {
                        let level = tc.ensure_type(d)?;
                        let rl = self.result_level;
                        if !(tc.store.level_is_geq(rl, level) || tc.store.level_is_always_zero(rl))
                        {
                            return Err(KernelError::CtorUniverseTooBig {
                                ctor: tc.store.render_name(cn),
                                arg: i,
                            });
                        }
                        self.check_positivity(&mut tc, d, cn, i)?;
                        let x = tc.store.mk_local(n, d, bi);
                        t = tc.store.instantiate1(b, x);
                    }
                    i += 1;
                }
                if !self.is_valid_ind_app_at(tc.store, t, idx) {
                    return Err(KernelError::InvalidCtorResult {
                        ctor: tc.store.render_name(cn),
                    });
                }
            }
        }
        self.fuel = tc.fuel_left();
        Ok(())
    }

    fn declare_constructors(&self, store: &mut Store, env: &mut Environment) {
        for it in &self.types {
            for (cidx, &(cn, ct)) in it.ctors.iter().enumerate() {
                let mut arity = 0usize;
                let mut cur = ct;
                while let ExprKind::Pi(_, _, _, b) = store.kind(cur) {
                    cur = b;
                    arity += 1;
                }
                env.insert(ConstantInfo {
                    name: cn,
                    level_params: self.lparams.clone(),
                    ty: ct,
                    kind: ConstantKind::Constructor(ConstructorInfo {
                        induct: it.name,
                        cidx: cidx as u32,
                        num_params: self.nparams as u32,
                        num_fields: arity.saturating_sub(self.nparams) as u32,
                    }),
                });
            }
        }
    }

    /// True when the recursor may only eliminate into `Prop`.
    fn elim_only_at_universe_zero(&mut self, store: &mut Store, env: &Environment) -> Result<bool> {
        if self.is_not_zero {
            return Ok(false);
        }
        if self.types.len() > 1 {
            return Ok(true);
        }
        let ctors = &self.types[0].ctors;
        match ctors.len() {
            0 => return Ok(false),
            1 => {}
            _ => return Ok(true),
        }
        let ct = ctors[0].1;
        let mut tc = self.tc(store, env);
        let mut t = ct;
        let mut i = 0;
        let mut to_check = Vec::new();
        while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
            let x = tc.store.mk_local(n, d, bi);
            if i >= self.nparams {
                let level = tc.ensure_type(d)?;
                if !tc.store.level_is_always_zero(level) {
                    to_check.push(x);
                }
            }
            t = tc.store.instantiate1(b, x);
            i += 1;
        }
        let (_, result_args) = tc.store.app_args(t);
        self.fuel = tc.fuel_left();
        Ok(to_check.iter().any(|x| !result_args.contains(x)))
    }

    fn init_elim_level(&mut self, store: &mut Store, env: &Environment) -> Result<()> {
        if self.elim_only_at_universe_zero(store, env)? {
            self.elim_level = store.level_zero();
        } else {
            let mut u = store.name("u");
            let mut i = 1;
            while self.lparams.contains(&u) {
                let base = store.anonymous();
                u = store.name_str(base, &format!("u_{i}"));
                i += 1;
            }
            self.elim_level = store.level_param(u);
        }
        Ok(())
    }

    fn init_k_target(&mut self, store: &Store) {
        self.k_target = self.types.len() == 1
            && store.level_is_always_zero(self.result_level)
            && self.types[0].ctors.len() == 1;
        if !self.k_target {
            return;
        }
        let mut arity = 0;
        let mut cur = self.types[0].ctors[0].1;
        while let ExprKind::Pi(_, _, _, b) = store.kind(cur) {
            cur = b;
            arity += 1;
        }
        self.k_target = arity == self.nparams;
    }

    fn get_i_indices(&self, store: &Store, t: ExprId) -> Result<(usize, Vec<ExprId>)> {
        match self.is_valid_ind_app(store, t) {
            Some(idx) => {
                let (_, args) = store.app_args(t);
                Ok((idx, args[self.nparams..].to_vec()))
            }
            None => Err(KernelError::InvalidCtorResult {
                ctor: store.render(t),
            }),
        }
    }

    fn is_rec_argument(&self, tc: &mut TypeChecker, ty: ExprId) -> Result<Option<usize>> {
        let mut t = tc.whnf(ty)?;
        while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
            let x = tc.store.mk_local(n, d, bi);
            let body = tc.store.instantiate1(b, x);
            t = tc.whnf(body)?;
        }
        Ok(self.is_valid_ind_app(tc.store, t))
    }

    /// Opens a constructor type: fields (after parameters), recursive fields, result.
    fn open_ctor(
        &self,
        tc: &mut TypeChecker,
        ct: ExprId,
    ) -> Result<(Vec<ExprId>, Vec<ExprId>, ExprId)> {
        let mut b_u = Vec::new();
        let mut u = Vec::new();
        let mut t = ct;
        let mut i = 0;
        while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
            if i < self.nparams {
                t = tc.store.instantiate1(b, self.params[i]);
            } else {
                let l = tc.store.mk_local(n, d, bi);
                b_u.push(l);
                if self.is_rec_argument(tc, d)?.is_some() {
                    u.push(l);
                }
                t = tc.store.instantiate1(b, l);
            }
            i += 1;
        }
        Ok((b_u, u, t))
    }

    /// Opens a recursive field's type `Π xs, I params indices`.
    fn open_rec_field(
        &self,
        tc: &mut TypeChecker,
        u_i: ExprId,
    ) -> Result<(Vec<ExprId>, usize, Vec<ExprId>)> {
        let ty = tc.infer(u_i)?;
        let mut t = tc.whnf(ty)?;
        let mut xs = Vec::new();
        while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
            let x = tc.store.mk_local(n, d, bi);
            xs.push(x);
            let body = tc.store.instantiate1(b, x);
            t = tc.whnf(body)?;
        }
        let (idx, indices) = self.get_i_indices(tc.store, t)?;
        Ok((xs, idx, indices))
    }

    fn mk_rec_infos(&mut self, store: &mut Store, env: &Environment) -> Result<()> {
        let types = self.types.clone();
        let mut tc = self.tc(store, env);
        for (d_idx, it) in types.iter().enumerate() {
            let mut t = tc.whnf(it.ty)?;
            let mut i = 0;
            let mut indices = Vec::new();
            while let ExprKind::Pi(n, bi, d, b) = tc.store.kind(t) {
                if i < self.nparams {
                    t = tc.store.instantiate1(b, self.params[i]);
                } else {
                    let x = tc.store.mk_local(n, d, bi);
                    indices.push(x);
                    t = tc.store.instantiate1(b, x);
                }
                i += 1;
                t = tc.whnf(t)?;
            }
            let head = tc.store.mk_apps(self.ind_consts[d_idx], &self.params);
            let major_ty = tc.store.mk_apps(head, &indices);
            let t_name = tc.store.name("t");
            let major = tc.store.mk_local(t_name, major_ty, BinderInfo::Default);
            let sort = tc.store.mk_sort(self.elim_level);
            let c_ty = tc.store.mk_pi_fvars(&[major], sort);
            let c_ty = tc.store.mk_pi_fvars(&indices, c_ty);
            let c_name = if types.len() > 1 {
                tc.store.name(&format!("motive_{}", d_idx + 1))
            } else {
                tc.store.name("motive")
            };
            let motive = tc.store.mk_local(c_name, c_ty, BinderInfo::Implicit);
            self.rec_infos.push(RecInfo {
                motive,
                minors: Vec::new(),
                indices,
                major,
            });
        }
        for (d_idx, it) in types.iter().enumerate() {
            for &(cn, ct) in &it.ctors {
                let (b_u, u, t) = self.open_ctor(&mut tc, ct)?;
                let (it_idx, it_indices) = self.get_i_indices(tc.store, t)?;
                let c_app = tc.store.mk_apps(self.rec_infos[it_idx].motive, &it_indices);
                let ctor_c = tc.store.mk_const(cn, &self.levels);
                let intro = tc.store.mk_apps(ctor_c, &self.params);
                let intro = tc.store.mk_apps(intro, &b_u);
                let c_app = tc.store.mk_app(c_app, intro);
                let mut v = Vec::new();
                for &u_i in &u {
                    let (xs, idx2, ind2) = self.open_rec_field(&mut tc, u_i)?;
                    let m = tc.store.mk_apps(self.rec_infos[idx2].motive, &ind2);
                    let u_app = tc.store.mk_apps(u_i, &xs);
                    let m = tc.store.mk_app(m, u_app);
                    let v_ty = tc.store.mk_pi_fvars(&xs, m);
                    let base = match tc.store.kind(u_i) {
                        ExprKind::FVar(id) => tc.store.local(id).map(|d| d.name),
                        _ => None,
                    };
                    let ih_text = format!(
                        "{}_ih",
                        base.and_then(|b| tc.store.name_last_str(b).map(str::to_string))
                            .unwrap_or_default()
                    );
                    let ih_name = tc.store.name(&ih_text);
                    v.push(tc.store.mk_local(ih_name, v_ty, BinderInfo::Default));
                }
                let all: Vec<ExprId> = b_u.iter().chain(v.iter()).copied().collect();
                let minor_ty = tc.store.mk_pi_fvars(&all, c_app);
                let minor_text = tc.store.name_last_str(cn).unwrap_or("minor").to_string();
                let minor_name = tc.store.name(&minor_text);
                let minor = tc.store.mk_local(minor_name, minor_ty, BinderInfo::Default);
                self.rec_infos[d_idx].minors.push(minor);
            }
        }
        self.fuel = tc.fuel_left();
        Ok(())
    }

    fn rec_levels(&self, store: &Store) -> Vec<LevelId> {
        let mut out = Vec::new();
        if !store.level_is_zero(self.elim_level) {
            out.push(self.elim_level);
        }
        out.extend_from_slice(&self.levels);
        out
    }

    fn rec_lparams(&self, store: &Store) -> Vec<NameId> {
        let mut out = Vec::new();
        if let crate::level::LevelKind::Param(n) = store.level_kind(self.elim_level) {
            out.push(n);
        }
        out.extend_from_slice(&self.lparams);
        out
    }

    fn declare_recursors(&mut self, store: &mut Store, env: &mut Environment) -> Result<()> {
        let motives: Vec<ExprId> = self.rec_infos.iter().map(|r| r.motive).collect();
        let minors: Vec<ExprId> = self
            .rec_infos
            .iter()
            .flat_map(|r| r.minors.iter().copied())
            .collect();
        let mut infos = Vec::new();
        {
            let mut tc = self.tc(store, env);
            let mut minor_idx = 0;
            for d_idx in 0..self.types.len() {
                let info = &self.rec_infos[d_idx];
                let c_app = tc.store.mk_apps(info.motive, &info.indices);
                let c_app = tc.store.mk_app(c_app, info.major);
                let binders: Vec<ExprId> = self
                    .params
                    .iter()
                    .chain(motives.iter())
                    .chain(minors.iter())
                    .chain(info.indices.iter())
                    .chain(std::iter::once(&info.major))
                    .copied()
                    .collect();
                let rec_ty = tc.store.mk_pi_fvars(&binders, c_app);
                let rules = self.mk_rec_rules(&mut tc, d_idx, &motives, &minors, &mut minor_idx)?;
                let name = rec_name(tc.store, self.types[d_idx].name);
                infos.push(ConstantInfo {
                    name,
                    level_params: self.rec_lparams(tc.store),
                    ty: rec_ty,
                    kind: ConstantKind::Recursor(RecursorInfo {
                        all: self.names.clone(),
                        num_params: self.nparams as u32,
                        num_indices: self.nindices[d_idx] as u32,
                        num_motives: motives.len() as u32,
                        num_minors: minors.len() as u32,
                        rules,
                        k: self.k_target,
                        major_induct: self.types[d_idx].name,
                    }),
                });
            }
            self.fuel = tc.fuel_left();
        }
        for info in infos {
            env.insert(info);
        }
        Ok(())
    }

    fn mk_rec_rules(
        &self,
        tc: &mut TypeChecker,
        d_idx: usize,
        motives: &[ExprId],
        minors: &[ExprId],
        minor_idx: &mut usize,
    ) -> Result<Vec<RecursorRule>> {
        let levels = self.rec_levels(tc.store);
        let mut rules = Vec::new();
        for &(cn, ct) in &self.types[d_idx].ctors {
            let (b_u, u, _) = self.open_ctor(tc, ct)?;
            let mut v = Vec::new();
            for &u_i in &u {
                let (xs, idx2, ind2) = self.open_rec_field(tc, u_i)?;
                let rn = rec_name(tc.store, self.types[idx2].name);
                let rc = tc.store.mk_const(rn, &levels);
                let args: Vec<ExprId> = self
                    .params
                    .iter()
                    .chain(motives.iter())
                    .chain(minors.iter())
                    .chain(ind2.iter())
                    .copied()
                    .collect();
                let app = tc.store.mk_apps(rc, &args);
                let u_app = tc.store.mk_apps(u_i, &xs);
                let app = tc.store.mk_app(app, u_app);
                v.push(tc.store.mk_lambda_fvars(&xs, app));
            }
            let minor = match minors.get(*minor_idx) {
                Some(&m) => m,
                None => return Err(KernelError::EmptyInductiveBlock),
            };
            let e_app = tc.store.mk_apps(minor, &b_u);
            let e_app = tc.store.mk_apps(e_app, &v);
            let binders: Vec<ExprId> = self
                .params
                .iter()
                .chain(motives.iter())
                .chain(minors.iter())
                .chain(b_u.iter())
                .copied()
                .collect();
            let rhs = tc.store.mk_lambda_fvars(&binders, e_app);
            rules.push(RecursorRule {
                ctor: cn,
                num_fields: b_u.len() as u32,
                rhs,
            });
            *minor_idx += 1;
        }
        Ok(rules)
    }
}

/// The auxiliary block produced by nested-occurrence elimination.
struct Nested {
    decl: InductiveDecl,
    /// Auxiliary type name to the nested application it stands for, over `params`.
    aux2nested: Vec<(NameId, ExprId)>,
    params: Vec<ExprId>,
}

struct ElimNested<'e> {
    env: &'e Environment,
    lvls: Vec<LevelId>,
    nparams: usize,
    params: Vec<ExprId>,
    new_types: Vec<InductiveType>,
    nested_aux: Vec<(ExprId, NameId)>,
    first_name: NameId,
}

impl<'e> ElimNested<'e> {
    fn run(
        store: &mut Store,
        env: &'e Environment,
        decl: &InductiveDecl,
    ) -> Result<Option<Nested>> {
        let first = decl.types[0].name;
        let mut me = ElimNested {
            env,
            lvls: decl
                .level_params
                .iter()
                .map(|&p| store.level_param(p))
                .collect(),
            nparams: decl.num_params as usize,
            params: Vec::new(),
            new_types: decl.types.clone(),
            nested_aux: Vec::new(),
            first_name: first,
        };
        let mut t = decl.types[0].ty;
        for _ in 0..me.nparams {
            match store.kind(t) {
                ExprKind::Pi(n, bi, d, b) => {
                    let d = store.instantiate_rev(d, &me.params);
                    let p = store.mk_local(n, d, bi);
                    me.params.push(p);
                    t = b;
                }
                _ => {
                    return Err(KernelError::InductiveNumParams {
                        ind: store.render_name(first),
                    })
                }
            }
        }
        let mut i = 0;
        while i < me.new_types.len() {
            let it = me.new_types[i].clone();
            let mut new_ctors = Vec::new();
            for &(cn, ct) in &it.ctors {
                let mut a_s = Vec::new();
                let mut t = ct;
                for _ in 0..me.nparams {
                    match store.kind(t) {
                        ExprKind::Pi(n, bi, d, b) => {
                            let d = store.instantiate_rev(d, &a_s);
                            a_s.push(store.mk_local(n, d, bi));
                            t = b;
                        }
                        _ => {
                            return Err(KernelError::InvalidCtorResult {
                                ctor: store.render_name(cn),
                            })
                        }
                    }
                }
                let body = store.instantiate_rev(t, &a_s);
                let new_body = me.replace_all_nested(store, &a_s, body)?;
                let new_ty = store.mk_pi_fvars(&a_s, new_body);
                new_ctors.push((cn, new_ty));
            }
            me.new_types[i].ctors = new_ctors;
            i += 1;
        }
        if me.nested_aux.is_empty() {
            return Ok(None);
        }
        let mut aux2nested = Vec::new();
        for &(key, aux) in &me.nested_aux {
            aux2nested.push((aux, key));
        }
        Ok(Some(Nested {
            decl: InductiveDecl {
                level_params: decl.level_params.clone(),
                num_params: decl.num_params,
                types: me.new_types,
            },
            aux2nested,
            params: me.params,
        }))
    }

    fn type_names(&self) -> Vec<NameId> {
        self.new_types.iter().map(|t| t.name).collect()
    }

    /// The nested inductive's name when `e` is `J Ds is` with `Ds` mentioning the block.
    fn is_nested_inductive_app(&self, store: &Store, e: ExprId) -> Result<Option<NameId>> {
        if !matches!(store.kind(e), ExprKind::App(..)) {
            return Ok(None);
        }
        let (head, args) = store.app_args(e);
        let jname = match store.kind(head) {
            ExprKind::Const(n, _) => n,
            _ => return Ok(None),
        };
        let jinfo = match self.env.find(jname).and_then(ConstantInfo::as_inductive) {
            Some(info) => info,
            None => return Ok(None),
        };
        let np = jinfo.num_params as usize;
        if np > args.len() {
            return Ok(None);
        }
        let names = self.type_names();
        let mut nested = false;
        let mut loose = false;
        for &a in &args[..np] {
            loose |= store.has_loose_bvars(a);
            nested |= store.mentions_const(a, &names);
        }
        if !nested {
            return Ok(None);
        }
        if loose {
            return Err(KernelError::NestedParamHasLocal {
                ind: store.render_name(jname),
            });
        }
        Ok(Some(jname))
    }

    fn instantiate_pi_params(
        &self,
        store: &mut Store,
        ty: ExprId,
        args: &[ExprId],
        j: NameId,
    ) -> Result<ExprId> {
        let mut t = ty;
        for _ in 0..args.len() {
            match store.kind(t) {
                ExprKind::Pi(_, _, _, b) => t = b,
                _ => {
                    return Err(KernelError::NestedIllFormed {
                        ind: store.render_name(j),
                    })
                }
            }
        }
        Ok(store.instantiate_rev(t, args))
    }

    fn replace_if_nested(
        &mut self,
        store: &mut Store,
        a_s: &[ExprId],
        e: ExprId,
    ) -> Result<Option<ExprId>> {
        let iname = match self.is_nested_inductive_app(store, e)? {
            Some(n) => n,
            None => return Ok(None),
        };
        let (head, args) = store.app_args(e);
        let ilevels = match store.kind(head) {
            ExprKind::Const(_, ls) => store.levels(ls).to_vec(),
            _ => return Ok(None),
        };
        let env = self.env;
        let ival = match env.find(iname).and_then(ConstantInfo::as_inductive) {
            Some(v) => v,
            None => return Ok(None),
        };
        let inp = ival.num_params as usize;
        let i_as = store.mk_apps(head, &args[..inp]);
        let abstracted = store.abstract_fvars(i_as, a_s);
        let key = store.instantiate_rev(abstracted, &self.params);
        if let Some(&(_, aux)) = self.nested_aux.iter().find(|(k, _)| *k == key) {
            let c = store.mk_const(aux, &self.lvls);
            let c = store.mk_apps(c, a_s);
            return Ok(Some(store.mk_apps(c, &args[inp..])));
        }
        let mut result = None;
        for &jname in &ival.all {
            if self.new_types.len() >= MAX_AUX_TYPES {
                return Err(KernelError::NestedIllFormed {
                    ind: store.render_name(iname),
                });
            }
            let jinfo = match env.find(jname) {
                Some(info) => info,
                None => {
                    return Err(KernelError::NestedIllFormed {
                        ind: store.render_name(jname),
                    })
                }
            };
            let jc = store.mk_const(jname, &ilevels);
            let j_as = store.mk_apps(jc, &args[..inp]);
            let k = self.nested_aux.len() + 1;
            let aux_name = store.name_str(self.first_name, &format!("_nested_{k}"));
            let aux_ty = store.instantiate_level_params(jinfo.ty, &jinfo.level_params, &ilevels);
            let aux_ty = self.instantiate_pi_params(store, aux_ty, &args[..inp], jname)?;
            let aux_ty = store.mk_pi_fvars(a_s, aux_ty);
            let j_abs = store.abstract_fvars(j_as, a_s);
            let j_key = store.instantiate_rev(j_abs, &self.params);
            self.nested_aux.push((j_key, aux_name));
            if jname == iname {
                let c = store.mk_const(aux_name, &self.lvls);
                let c = store.mk_apps(c, a_s);
                result = Some(store.mk_apps(c, &args[inp..]));
            }
            let jctors = match jinfo.as_inductive() {
                Some(v) => v.ctors.clone(),
                None => Vec::new(),
            };
            let mut aux_ctors = Vec::new();
            for jc_name in jctors {
                let jc_info = match env.find(jc_name) {
                    Some(info) => info,
                    None => {
                        return Err(KernelError::NestedIllFormed {
                            ind: store.render_name(jname),
                        })
                    }
                };
                let aux_c_name = store.name_replace_prefix(jc_name, jname, aux_name);
                let t = store.instantiate_level_params(jc_info.ty, &jc_info.level_params, &ilevels);
                let t = self.instantiate_pi_params(store, t, &args[..inp], jname)?;
                let t = store.mk_pi_fvars(a_s, t);
                aux_ctors.push((aux_c_name, t));
            }
            self.new_types.push(InductiveType {
                name: aux_name,
                ty: aux_ty,
                ctors: aux_ctors,
            });
        }
        Ok(result)
    }

    /// Replaces every nested occurrence in `e`, outermost first.
    fn replace_all_nested(
        &mut self,
        store: &mut Store,
        a_s: &[ExprId],
        e: ExprId,
    ) -> Result<ExprId> {
        let mut error = None;
        let r = store.replace(e, &mut |s, x, _| {
            if error.is_some() {
                return Some(x);
            }
            match self.replace_if_nested(s, a_s, x) {
                Ok(r) => r,
                Err(err) => {
                    error = Some(err);
                    Some(x)
                }
            }
        });
        match error {
            Some(err) => Err(err),
            None => Ok(r),
        }
    }
}

impl Nested {
    fn nested_of(&self, aux: NameId) -> Option<ExprId> {
        self.aux2nested
            .iter()
            .find(|(a, _)| *a == aux)
            .map(|&(_, n)| n)
    }

    /// Translates auxiliary types, constructors, and recursors back to the nested forms.
    fn restore(
        &self,
        store: &mut Store,
        env: &Environment,
        e: ExprId,
        rec_map: &[(NameId, NameId)],
    ) -> ExprId {
        let pi = matches!(store.kind(e), ExprKind::Pi(..));
        let mut a_s = Vec::new();
        let mut t = e;
        for _ in 0..self.params.len() {
            match store.kind(t) {
                ExprKind::Pi(n, bi, d, b) | ExprKind::Lam(n, bi, d, b) => {
                    let d = store.instantiate_rev(d, &a_s);
                    a_s.push(store.mk_local(n, d, bi));
                    t = b;
                }
                _ => break,
            }
        }
        let body = store.instantiate_rev(t, &a_s);
        let body = store.replace(body, &mut |s, x, _| {
            self.restore_one(s, env, &a_s, x, rec_map)
        });
        if pi {
            store.mk_pi_fvars(&a_s, body)
        } else {
            store.mk_lambda_fvars(&a_s, body)
        }
    }

    fn restore_one(
        &self,
        store: &mut Store,
        env: &Environment,
        a_s: &[ExprId],
        e: ExprId,
        rec_map: &[(NameId, NameId)],
    ) -> Option<ExprId> {
        if let ExprKind::Const(n, ls) = store.kind(e) {
            if let Some(&(_, new)) = rec_map.iter().find(|(old, _)| *old == n) {
                return Some(store.intern_expr(ExprKind::Const(new, ls)));
            }
        }
        let (head, args) = store.app_args(e);
        let fname = store.const_name(head)?;
        let np = self.params.len();
        if let Some(nested) = self.nested_of(fname) {
            if args.len() < np {
                return None;
            }
            let abs = store.abstract_fvars(nested, &self.params);
            let r = store.instantiate_rev(abs, a_s);
            return Some(store.mk_apps(r, &args[np..]));
        }
        let ctor = env.find(fname).and_then(ConstantInfo::as_constructor)?;
        let nested = self.nested_of(ctor.induct)?;
        if args.len() < np {
            return None;
        }
        let abs = store.abstract_fvars(nested, &self.params);
        let i_as = store.instantiate_rev(abs, a_s);
        let (i_head, i_args) = store.app_args(i_as);
        let (i_name, i_levels) = match store.kind(i_head) {
            ExprKind::Const(n, ls) => (n, ls),
            _ => return None,
        };
        let cname = store.name_replace_prefix(fname, ctor.induct, i_name);
        let c = store.intern_expr(ExprKind::Const(cname, i_levels));
        let r = store.mk_apps(c, &i_args);
        Some(store.mk_apps(r, &args[np..]))
    }

    /// The restored constants for the user's block, computed in the auxiliary environment.
    fn restore_all(
        &self,
        store: &mut Store,
        aux_env: &Environment,
        decl: &InductiveDecl,
        num_aux: u32,
    ) -> Result<Vec<ConstantInfo>> {
        let all: Vec<NameId> = decl.types.iter().map(|t| t.name).collect();
        let nind = decl.types.len();
        let mut rec_map = Vec::new();
        for (i, t) in self.decl.types.iter().enumerate().skip(nind) {
            let old = rec_name(store, t.name);
            let new = store.name_str(all[0], &format!("rec_{}", i - nind + 1));
            rec_map.push((old, new));
        }
        let mut out = Vec::new();
        for t in &decl.types {
            let info = match aux_env.find(t.name) {
                Some(info) => info.clone(),
                None => {
                    return Err(KernelError::NestedIllFormed {
                        ind: store.render_name(t.name),
                    })
                }
            };
            let mut ind = match info.kind.clone() {
                ConstantKind::Inductive(ind) => ind,
                _ => {
                    return Err(KernelError::NestedIllFormed {
                        ind: store.render_name(t.name),
                    })
                }
            };
            ind.all = all.clone();
            ind.num_nested = num_aux;
            let ctors = ind.ctors.clone();
            out.push(ConstantInfo {
                kind: ConstantKind::Inductive(ind),
                ..info
            });
            for c in ctors {
                let mut cinfo = match aux_env.find(c) {
                    Some(cinfo) => cinfo.clone(),
                    None => {
                        return Err(KernelError::NestedIllFormed {
                            ind: store.render_name(c),
                        })
                    }
                };
                cinfo.ty = self.restore(store, aux_env, cinfo.ty, &[]);
                out.push(cinfo);
            }
            let rn = rec_name(store, t.name);
            out.push(self.restore_rec_info(store, aux_env, rn, &rec_map, &all)?);
        }
        for t in self.decl.types.iter().skip(nind) {
            let rn = rec_name(store, t.name);
            out.push(self.restore_rec_info(store, aux_env, rn, &rec_map, &all)?);
        }
        Ok(out)
    }

    fn restore_rec_info(
        &self,
        store: &mut Store,
        aux_env: &Environment,
        rn: NameId,
        rec_map: &[(NameId, NameId)],
        all: &[NameId],
    ) -> Result<ConstantInfo> {
        let new_name = rec_map
            .iter()
            .find(|(o, _)| *o == rn)
            .map(|&(_, n)| n)
            .unwrap_or(rn);
        let info = match aux_env.find(rn) {
            Some(info) => info.clone(),
            None => {
                return Err(KernelError::NestedIllFormed {
                    ind: store.render_name(rn),
                })
            }
        };
        let rv = match &info.kind {
            ConstantKind::Recursor(rv) => rv.clone(),
            _ => {
                return Err(KernelError::NestedIllFormed {
                    ind: store.render_name(rn),
                })
            }
        };
        let ty = self.restore(store, aux_env, info.ty, rec_map);
        let mut rules = Vec::new();
        for rule in &rv.rules {
            let rhs = self.restore(store, aux_env, rule.rhs, rec_map);
            let mut ctor = rule.ctor;
            if let Some(cinfo) = aux_env
                .find(rule.ctor)
                .and_then(ConstantInfo::as_constructor)
            {
                if let Some(nested) = self.nested_of(cinfo.induct) {
                    if let Some(i_name) = store.const_name(store.app_fn(nested)) {
                        ctor = store.name_replace_prefix(rule.ctor, cinfo.induct, i_name);
                    }
                }
            }
            rules.push(RecursorRule {
                ctor,
                num_fields: rule.num_fields,
                rhs,
            });
        }
        let major_induct = match self.nested_of(rv.major_induct) {
            Some(nested) => store
                .const_name(store.app_fn(nested))
                .unwrap_or(rv.major_induct),
            None => rv.major_induct,
        };
        Ok(ConstantInfo {
            name: new_name,
            level_params: info.level_params.clone(),
            ty,
            kind: ConstantKind::Recursor(RecursorInfo {
                all: all.to_vec(),
                rules,
                major_induct,
                ..rv
            }),
        })
    }
}
