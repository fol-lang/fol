//! The kernel facade: an environment, its store, and declaration checking.

use crate::env::{ConstantInfo, ConstantKind, Declaration, Environment, InductiveDecl};
use crate::error::KernelError;
use crate::export::{Generated, GeneratedKind};
use crate::expr::ExprKind;
use crate::hash::FxSet;
use crate::inductive::{add_inductive, check_fresh, check_level_params, check_no_free};
use crate::primitive;
use crate::quot::add_quot;
use crate::store::{ExprId, LevelId, NameId, Store};
use crate::tc::{Limits, Result, TypeChecker, TypeCheckerCache};

#[derive(Clone, Default)]
pub struct Kernel {
    pub store: Store,
    pub env: Environment,
    pub limits: Limits,
}

impl Kernel {
    pub fn new() -> Kernel {
        Kernel::default()
    }

    pub fn with_limits(limits: Limits) -> Kernel {
        Kernel {
            limits,
            ..Kernel::default()
        }
    }

    /// A type checker over the current environment with the kernel's limits.
    pub fn checker(&mut self) -> TypeChecker<'_> {
        TypeChecker::new(&mut self.store, &self.env, self.limits)
    }

    /// Checks `decl` and adds it; the environment is unchanged on rejection.
    pub fn add(&mut self, decl: &Declaration) -> Result<()> {
        let limits = self.limits;
        self.add_with_limits(decl, limits)
    }

    pub fn add_with_limits(&mut self, decl: &Declaration, limits: Limits) -> Result<()> {
        let mut cache = TypeCheckerCache::default();
        self.add_with_limits_and_cache(decl, limits, &mut cache)
    }

    pub fn add_with_limits_and_cache(
        &mut self,
        decl: &Declaration,
        limits: Limits,
        cache: &mut TypeCheckerCache,
    ) -> Result<()> {
        match decl {
            Declaration::Quot => add_quot(&mut self.store, &mut self.env, limits),
            Declaration::Inductive(ind) => self.add_inductive_checked(ind, limits),
            Declaration::Axiom {
                name,
                level_params,
                ty,
            } => {
                let taken = std::mem::take(cache);
                let (res, returned) = {
                    let mut tc = self.header_with_cache(*name, level_params, *ty, limits, taken)?;
                    let r = primitive::check_constant(&mut tc, decl);
                    (r, tc.into_cache())
                };
                if res.is_ok() {
                    *cache = returned;
                }
                let flag = res?;
                self.insert(*name, level_params, *ty, ConstantKind::Axiom, flag);
                Ok(())
            }
            Declaration::Definition {
                name,
                level_params,
                ty,
                value,
                hints,
            } => {
                let taken = std::mem::take(cache);
                let (res, returned) = {
                    let mut tc = self.header_with_cache(*name, level_params, *ty, limits, taken)?;
                    let r = check_value(&mut tc, *name, *ty, *value)
                        .and_then(|()| primitive::check_constant(&mut tc, decl));
                    (r, tc.into_cache())
                };
                if res.is_ok() {
                    *cache = returned;
                }
                let flag = res?;
                let kind = ConstantKind::Definition {
                    value: *value,
                    hints: *hints,
                };
                self.insert(*name, level_params, *ty, kind, flag);
                Ok(())
            }
            Declaration::Theorem {
                name,
                level_params,
                ty,
                value,
            } => {
                let taken = std::mem::take(cache);
                let (res, returned) = {
                    let mut tc = self.header_with_cache(*name, level_params, *ty, limits, taken)?;
                    let r = (|| {
                        if !tc.is_prop(*ty)? {
                            return Err(KernelError::TheoremNotProp {
                                decl: tc.store.render_name(*name),
                            });
                        }
                        check_value(&mut tc, *name, *ty, *value)?;
                        primitive::check_constant(&mut tc, decl)?;
                        Ok(())
                    })();
                    (r, tc.into_cache())
                };
                if res.is_ok() {
                    *cache = returned;
                }
                res?;
                self.insert(
                    *name,
                    level_params,
                    *ty,
                    ConstantKind::Theorem { value: *value },
                    None,
                );
                Ok(())
            }
            Declaration::Opaque {
                name,
                level_params,
                ty,
                value,
            } => {
                let taken = std::mem::take(cache);
                let (res, returned) = {
                    let mut tc = self.header_with_cache(*name, level_params, *ty, limits, taken)?;
                    let r = check_value(&mut tc, *name, *ty, *value)
                        .and_then(|()| primitive::check_constant(&mut tc, decl));
                    (r, tc.into_cache())
                };
                if res.is_ok() {
                    *cache = returned;
                }
                let flag = res?;
                self.insert(
                    *name,
                    level_params,
                    *ty,
                    ConstantKind::Opaque { value: *value },
                    flag,
                );
                Ok(())
            }
        }
    }

    fn add_inductive_checked(&mut self, declaration: &InductiveDecl, limits: Limits) -> Result<()> {
        let checkpoint = self.env.checkpoint();
        add_inductive(&mut self.store, &mut self.env, declaration, limits)?;
        let mut tc = TypeChecker::new(&mut self.store, &self.env, limits);
        match primitive::check_inductive(&mut tc, declaration) {
            Err(error) => {
                self.env.rollback(checkpoint);
                Err(error)
            }
            Ok(is_primitive) => {
                if is_primitive {
                    primitive::mark_inductive(&self.store, &mut self.env, declaration);
                }
                Ok(())
            }
        }
    }

    /// Checks an inductive declaration and its block-scoped claims atomically.
    pub fn check_inductive_export(
        &mut self,
        declaration: &InductiveDecl,
        claims: &[Generated],
    ) -> std::result::Result<(), (Option<NameId>, KernelError)> {
        let checkpoint = self.env.checkpoint();
        let primitives = self.env.prims.clone();
        self.add_inductive_checked(declaration, self.limits)
            .map_err(|error| (declaration.types.first().map(|t| t.name), error))?;
        let mut unclaimed: FxSet<_> = self.env.names()[checkpoint..].iter().copied().collect();
        let outcome = claims.iter().try_for_each(|claim| {
            let check = if unclaimed.remove(&claim.name) {
                self.check_generated(claim)
            } else {
                Err(KernelError::GeneratedMismatch {
                    name: self.store.render_name(claim.name),
                    reason: "not a fresh generated constant of this inductive block".to_owned(),
                })
            };
            check.map_err(|error| (Some(claim.name), error))
        });
        if outcome.is_err() {
            self.env.rollback(checkpoint);
            self.env.prims = primitives;
        }
        outcome
    }

    /// Compares an export's claim about a generated constant with the one
    /// the kernel generated; nothing is added to the environment.
    pub fn check_generated(&mut self, g: &Generated) -> Result<()> {
        let decl = self.store.render_name(g.name);
        let fail = |reason: &str| KernelError::GeneratedMismatch {
            name: decl.clone(),
            reason: reason.to_string(),
        };
        let info = self
            .env
            .find(g.name)
            .cloned()
            .ok_or_else(|| fail("the kernel generated no such constant"))?;
        if info.level_params.len() != g.level_params.len() {
            return Err(fail("its universe parameters differ"));
        }
        let levels: Vec<LevelId> = info
            .level_params
            .iter()
            .map(|&p| self.store.level_param(p))
            .collect();
        let limits = self.limits;
        let mut tc = TypeChecker::new(&mut self.store, &self.env, limits)
            .with_level_params(&info.level_params);
        let same = |tc: &mut TypeChecker, claimed: ExprId, actual: ExprId| -> Result<bool> {
            if tc.store.has_loose_bvars(claimed) || tc.store.has_fvar(claimed) {
                return Ok(false);
            }
            let claimed = tc
                .store
                .instantiate_level_params(claimed, &g.level_params, &levels);
            if alpha_eq(tc.store, claimed, actual) {
                return Ok(true);
            }
            tc.is_def_eq(claimed, actual)
        };
        if !same(&mut tc, g.ty, info.ty)? {
            return Err(fail("its type differs"));
        }
        match (&g.kind, &info.kind) {
            (
                GeneratedKind::Inductive {
                    num_params,
                    num_indices,
                    all,
                    ctors,
                    num_nested,
                    is_rec,
                    is_reflexive,
                },
                ConstantKind::Inductive(i),
            ) => {
                let fields = [
                    (*num_params == i.num_params, "numParams"),
                    (*num_indices == i.num_indices, "numIndices"),
                    (*all == i.all, "all"),
                    (*ctors == i.ctors, "ctors"),
                    (*num_nested == i.num_nested, "numNested"),
                    (*is_rec == i.is_rec, "isRec"),
                    (*is_reflexive == i.is_reflexive, "isReflexive"),
                ];
                check_fields(&fields, &fail)
            }
            (
                GeneratedKind::Constructor {
                    induct,
                    cidx,
                    num_params,
                    num_fields,
                },
                ConstantKind::Constructor(c),
            ) => {
                let fields = [
                    (*induct == c.induct, "induct"),
                    (*cidx == c.cidx, "cidx"),
                    (*num_params == c.num_params, "numParams"),
                    (*num_fields == c.num_fields, "numFields"),
                ];
                check_fields(&fields, &fail)
            }
            (
                GeneratedKind::Recursor {
                    all,
                    num_params,
                    num_indices,
                    num_motives,
                    num_minors,
                    rules,
                    k,
                },
                ConstantKind::Recursor(r),
            ) => {
                let fields = [
                    (*all == r.all, "all"),
                    (*num_params == r.num_params, "numParams"),
                    (*num_indices == r.num_indices, "numIndices"),
                    (*num_motives == r.num_motives, "numMotives"),
                    (*num_minors == r.num_minors, "numMinors"),
                    (*k == r.k, "k"),
                    (rules.len() == r.rules.len(), "rules"),
                ];
                check_fields(&fields, &fail)?;
                for (&(ctor, nfields, rhs), rule) in rules.iter().zip(&r.rules) {
                    if ctor != rule.ctor || nfields != rule.num_fields {
                        return Err(fail("a rule names another constructor or field count"));
                    }
                    if !same(&mut tc, rhs, rule.rhs)? {
                        return Err(fail("a rule's right-hand side differs"));
                    }
                }
                Ok(())
            }
            (GeneratedKind::Quot(k), ConstantKind::Quot(q)) if k == q => Ok(()),
            _ => Err(fail("the kernel generated a different kind of constant")),
        }
    }

    /// Lean's `check_constant_val`: fresh name, distinct universe parameters, well-typed type.
    fn header_with_cache(
        &mut self,
        name: NameId,
        level_params: &[NameId],
        ty: ExprId,
        limits: Limits,
        cache: TypeCheckerCache,
    ) -> Result<TypeChecker<'_>> {
        check_fresh(&self.store, &self.env, name)?;
        check_level_params(&self.store, name, level_params)?;
        check_no_free(&self.store, name, ty)?;
        let mut tc = TypeChecker::with_cache(&mut self.store, &self.env, limits, cache)
            .with_level_params(level_params);
        let sort = tc.check(ty)?;
        tc.ensure_sort(sort)?;
        Ok(tc)
    }

    fn insert(
        &mut self,
        name: NameId,
        level_params: &[NameId],
        ty: ExprId,
        kind: ConstantKind,
        flag: Option<primitive::PrimFlag>,
    ) {
        self.env.insert(ConstantInfo {
            name,
            level_params: level_params.to_vec(),
            ty,
            kind,
        });
        if let Some(flag) = flag {
            primitive::apply_flag(&mut self.env, flag);
        }
    }
}

fn check_fields(fields: &[(bool, &str)], fail: &dyn Fn(&str) -> KernelError) -> Result<()> {
    match fields.iter().find(|(ok, _)| !ok) {
        Some((_, field)) => Err(fail(&format!("its field '{field}' differs"))),
        None => Ok(()),
    }
}

/// Structural equality up to binder names and binder information.
fn alpha_eq(store: &Store, a: ExprId, b: ExprId) -> bool {
    let mut seen = FxSet::default();
    let mut stack = vec![(a, b)];
    while let Some((x, y)) = stack.pop() {
        if x == y || !seen.insert((x, y)) {
            continue;
        }
        match (store.kind(x), store.kind(y)) {
            (ExprKind::App(f, a), ExprKind::App(g, b)) => stack.extend([(f, g), (a, b)]),
            (ExprKind::Lam(_, _, d, b), ExprKind::Lam(_, _, e, c))
            | (ExprKind::Pi(_, _, d, b), ExprKind::Pi(_, _, e, c)) => {
                stack.extend([(d, e), (b, c)])
            }
            (ExprKind::Let(_, t, v, b), ExprKind::Let(_, s, w, c)) => {
                stack.extend([(t, s), (v, w), (b, c)])
            }
            (ExprKind::Proj(s, i, e), ExprKind::Proj(t, j, f)) if s == t && i == j => {
                stack.push((e, f))
            }
            _ => return false,
        }
    }
    true
}

fn check_value(tc: &mut TypeChecker, name: NameId, ty: ExprId, value: ExprId) -> Result<()> {
    check_no_free(tc.store, name, value)?;
    let vt = tc.check(value)?;
    if !tc.is_def_eq(vt, ty)? {
        return Err(KernelError::DeclTypeMismatch {
            decl: tc.store.render_name(name),
            expected: tc.store.render(ty),
            got: tc.store.render(vt),
        });
    }
    Ok(())
}
