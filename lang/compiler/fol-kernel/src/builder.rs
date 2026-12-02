//! Named-binder construction of kernel terms through free variables.

use crate::expr::BinderInfo;
use crate::store::{ExprId, LevelId, Store};

pub struct Builder<'s> {
    pub store: &'s mut Store,
}

impl<'s> Builder<'s> {
    pub fn new(store: &'s mut Store) -> Builder<'s> {
        Builder { store }
    }

    /// A fresh explicit local of type `ty`.
    pub fn local(&mut self, name: &str, ty: ExprId) -> ExprId {
        let n = self.store.name(name);
        self.store.mk_local(n, ty, BinderInfo::Default)
    }

    /// A fresh implicit local of type `ty`.
    pub fn implicit(&mut self, name: &str, ty: ExprId) -> ExprId {
        let n = self.store.name(name);
        self.store.mk_local(n, ty, BinderInfo::Implicit)
    }

    pub fn pi(&mut self, fvars: &[ExprId], body: ExprId) -> ExprId {
        self.store.mk_pi_fvars(fvars, body)
    }

    pub fn lam(&mut self, fvars: &[ExprId], body: ExprId) -> ExprId {
        self.store.mk_lambda_fvars(fvars, body)
    }

    pub fn arrow(&mut self, a: ExprId, b: ExprId) -> ExprId {
        self.store.mk_arrow(a, b)
    }

    pub fn cnst(&mut self, name: &str, levels: &[LevelId]) -> ExprId {
        let n = self.store.name(name);
        self.store.mk_const(n, levels)
    }

    pub fn app(&mut self, f: ExprId, args: &[ExprId]) -> ExprId {
        self.store.mk_apps(f, args)
    }

    pub fn sort(&mut self, l: LevelId) -> ExprId {
        self.store.mk_sort(l)
    }

    pub fn prop(&self) -> ExprId {
        self.store.mk_prop()
    }

    pub fn param(&mut self, name: &str) -> LevelId {
        let n = self.store.name(name);
        self.store.level_param(n)
    }

    pub fn nat_lit(&mut self, n: u64) -> ExprId {
        self.store.mk_nat_lit(crate::nat::Nat::from_u64(n))
    }
}
