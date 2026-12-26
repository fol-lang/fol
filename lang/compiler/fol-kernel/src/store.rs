//! The interning arena that owns every name, level, and expression.
//!
//! Every node is hash-consed: structurally equal nodes share one id, so id
//! equality is structural equality (binder names and binder info included).

use std::sync::Arc;

use crate::expr::{BinderInfo, ExprKind, ExprNode, LocalDecl, RewriteScratch};
use crate::hash::FxMap;
use crate::level::{LevelKind, LevelNode};
use crate::name::NameKind;
use crate::nat::Nat;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
        pub struct $name(pub(crate) u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(
    /// An interned hierarchical name; `NameId::default()` is the anonymous name.
    NameId
);
id_type!(
    /// An interned universe level.
    LevelId
);
id_type!(
    /// An interned list of universe levels.
    LevelsId
);
id_type!(
    /// An interned expression.
    ExprId
);
id_type!(
    /// An interned string (name components and string literals).
    StrId
);
id_type!(
    /// An interned natural-number literal value.
    NatId
);
id_type!(
    /// A free variable; its declaration lives in the store's local table.
    FVarId
);

/// Names, levels, and constants the kernel gives meaning to.
#[derive(Default, Clone)]
pub struct WellKnown {
    pub nat: NameId,
    pub nat_zero: NameId,
    pub nat_succ: NameId,
    pub nat_pred: NameId,
    pub nat_add: NameId,
    pub nat_sub: NameId,
    pub nat_mul: NameId,
    pub nat_div: NameId,
    pub nat_mod: NameId,
    pub nat_gcd: NameId,
    pub nat_beq: NameId,
    pub nat_ble: NameId,
    pub nat_pow: NameId,
    pub nat_land: NameId,
    pub nat_lor: NameId,
    pub nat_xor: NameId,
    pub nat_shift_left: NameId,
    pub nat_shift_right: NameId,
    pub nat_log2: NameId,
    pub bool_: NameId,
    pub bool_false: NameId,
    pub bool_true: NameId,
    pub string: NameId,
    pub string_mk: NameId,
    pub char_: NameId,
    pub char_of_nat: NameId,
    pub list: NameId,
    pub list_nil: NameId,
    pub list_cons: NameId,
    pub eq: NameId,
    pub eq_refl: NameId,
    pub quot: NameId,
    pub quot_mk: NameId,
    pub quot_lift: NameId,
    pub quot_ind: NameId,
    pub string_of_list: NameId,
    pub nat_bitwise: NameId,
    pub zero: LevelId,
    pub one: LevelId,
    pub no_levels: LevelsId,
    pub prop: ExprId,
    pub nat_ty: ExprId,
    pub nat_zero_c: ExprId,
    pub nat_succ_c: ExprId,
    pub bool_ty: ExprId,
    pub bool_true_c: ExprId,
    pub bool_false_c: ExprId,
    pub string_ty: ExprId,
}

#[derive(Clone)]
pub struct Store {
    pub(crate) strings: Vec<Arc<str>>,
    pub(crate) string_map: FxMap<Arc<str>, StrId>,
    pub(crate) names: Vec<NameKind>,
    pub(crate) name_map: FxMap<NameKind, NameId>,
    pub(crate) levels: Vec<LevelNode>,
    pub(crate) level_map: FxMap<LevelKind, LevelId>,
    pub(crate) level_lists: Vec<Arc<[LevelId]>>,
    pub(crate) level_list_map: FxMap<Arc<[LevelId]>, LevelsId>,
    pub(crate) nats: Vec<Nat>,
    pub(crate) nat_map: FxMap<Nat, NatId>,
    pub(crate) exprs: Vec<ExprNode>,
    pub(crate) expr_map: FxMap<ExprKind, ExprId>,
    pub(crate) app_map: FxMap<(ExprId, ExprId), ExprId>,
    pub(crate) locals: Vec<LocalDecl>,
    pub(crate) scratch: RewriteScratch,
    pub wk: WellKnown,
}

pub struct StoreCheckpoint {
    strings: usize,
    names: usize,
    levels: usize,
    level_lists: usize,
    nats: usize,
    exprs: usize,
    locals: usize,
}

impl Default for Store {
    fn default() -> Self {
        Store::new()
    }
}

impl Store {
    pub fn checkpoint(&self) -> StoreCheckpoint {
        StoreCheckpoint {
            strings: self.strings.len(),
            names: self.names.len(),
            levels: self.levels.len(),
            level_lists: self.level_lists.len(),
            nats: self.nats.len(),
            exprs: self.exprs.len(),
            locals: self.locals.len(),
        }
    }

    /// Discards interned nodes and locals allocated since a checkpoint from this store.
    /// IDs issued since the checkpoint must not have escaped into retained state.
    pub fn discard_since(&mut self, mark: StoreCheckpoint) {
        for node in self.exprs.drain(mark.exprs..) {
            match node.kind {
                ExprKind::App(func, arg) => self.app_map.remove(&(func, arg)),
                kind => self.expr_map.remove(&kind),
            };
        }
        self.locals.truncate(mark.locals);
        for value in self.nats.drain(mark.nats..) {
            self.nat_map.remove(&value);
        }
        for value in self.level_lists.drain(mark.level_lists..) {
            self.level_list_map.remove(&value);
        }
        for node in self.levels.drain(mark.levels..) {
            self.level_map.remove(&node.kind);
        }
        for value in self.names.drain(mark.names..) {
            self.name_map.remove(&value);
        }
        for value in self.strings.drain(mark.strings..) {
            self.string_map.remove(&value);
        }
    }

    pub fn new() -> Store {
        let mut store = Store {
            strings: Vec::new(),
            string_map: FxMap::default(),
            names: Vec::new(),
            name_map: FxMap::default(),
            levels: Vec::new(),
            level_map: FxMap::default(),
            level_lists: Vec::new(),
            level_list_map: FxMap::default(),
            nats: Vec::new(),
            nat_map: FxMap::default(),
            exprs: Vec::new(),
            expr_map: FxMap::default(),
            app_map: FxMap::default(),
            locals: Vec::new(),
            scratch: RewriteScratch::default(),
            wk: WellKnown::default(),
        };
        let anonymous = store.intern_name(NameKind::Anonymous);
        debug_assert_eq!(anonymous, NameId(0));
        store.wk = store.build_well_known();
        store
    }

    fn build_well_known(&mut self) -> WellKnown {
        let n = |s: &mut Store, text: &str| s.name(text);
        let mut wk = WellKnown {
            nat: n(self, "Nat"),
            nat_zero: n(self, "Nat.zero"),
            nat_succ: n(self, "Nat.succ"),
            nat_pred: n(self, "Nat.pred"),
            nat_add: n(self, "Nat.add"),
            nat_sub: n(self, "Nat.sub"),
            nat_mul: n(self, "Nat.mul"),
            nat_div: n(self, "Nat.div"),
            nat_mod: n(self, "Nat.mod"),
            nat_gcd: n(self, "Nat.gcd"),
            nat_beq: n(self, "Nat.beq"),
            nat_ble: n(self, "Nat.ble"),
            nat_pow: n(self, "Nat.pow"),
            nat_land: n(self, "Nat.land"),
            nat_lor: n(self, "Nat.lor"),
            nat_xor: n(self, "Nat.xor"),
            nat_shift_left: n(self, "Nat.shiftLeft"),
            nat_shift_right: n(self, "Nat.shiftRight"),
            nat_log2: n(self, "Nat.log2"),
            bool_: n(self, "Bool"),
            bool_false: n(self, "Bool.false"),
            bool_true: n(self, "Bool.true"),
            string: n(self, "String"),
            string_mk: n(self, "String.mk"),
            char_: n(self, "Char"),
            char_of_nat: n(self, "Char.ofNat"),
            list: n(self, "List"),
            list_nil: n(self, "List.nil"),
            list_cons: n(self, "List.cons"),
            eq: n(self, "Eq"),
            eq_refl: n(self, "Eq.refl"),
            quot: n(self, "Quot"),
            quot_mk: n(self, "Quot.mk"),
            quot_lift: n(self, "Quot.lift"),
            quot_ind: n(self, "Quot.ind"),
            string_of_list: n(self, "String.ofList"),
            nat_bitwise: n(self, "Nat.bitwise"),
            ..WellKnown::default()
        };
        wk.zero = self.intern_level(LevelKind::Zero);
        wk.one = self.intern_level(LevelKind::Succ(wk.zero));
        wk.no_levels = self.levels_list(&[]);
        wk.prop = self.intern_expr(ExprKind::Sort(wk.zero));
        let c =
            |s: &mut Store, name: NameId, ls: LevelsId| s.intern_expr(ExprKind::Const(name, ls));
        wk.nat_ty = c(self, wk.nat, wk.no_levels);
        wk.nat_zero_c = c(self, wk.nat_zero, wk.no_levels);
        wk.nat_succ_c = c(self, wk.nat_succ, wk.no_levels);
        wk.bool_ty = c(self, wk.bool_, wk.no_levels);
        wk.bool_true_c = c(self, wk.bool_true, wk.no_levels);
        wk.bool_false_c = c(self, wk.bool_false, wk.no_levels);
        wk.string_ty = c(self, wk.string, wk.no_levels);
        wk
    }

    pub fn intern_str(&mut self, text: &str) -> StrId {
        if let Some(&id) = self.string_map.get(text) {
            return id;
        }
        let id = StrId(self.strings.len() as u32);
        let shared: Arc<str> = Arc::from(text);
        self.strings.push(Arc::clone(&shared));
        self.string_map.insert(shared, id);
        id
    }

    pub fn str(&self, id: StrId) -> &str {
        &self.strings[id.index()]
    }

    pub fn intern_nat(&mut self, value: Nat) -> NatId {
        if let Some(&id) = self.nat_map.get(&value) {
            return id;
        }
        let id = NatId(self.nats.len() as u32);
        self.nats.push(value.clone());
        self.nat_map.insert(value, id);
        id
    }

    pub fn nat(&self, id: NatId) -> &Nat {
        &self.nats[id.index()]
    }

    pub fn levels_list(&mut self, levels: &[LevelId]) -> LevelsId {
        if let Some(&id) = self.level_list_map.get(levels) {
            return id;
        }
        let id = LevelsId(self.level_lists.len() as u32);
        let shared: Arc<[LevelId]> = Arc::from(levels);
        self.level_lists.push(Arc::clone(&shared));
        self.level_list_map.insert(shared, id);
        id
    }

    pub fn levels(&self, id: LevelsId) -> &[LevelId] {
        &self.level_lists[id.index()]
    }

    /// Number of expression nodes interned so far.
    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    pub fn mk_local(&mut self, name: NameId, ty: ExprId, info: BinderInfo) -> ExprId {
        self.push_local(LocalDecl {
            name,
            ty,
            value: None,
            info,
        })
    }

    /// A let-bound free variable: `whnf` unfolds it to `value`.
    pub fn mk_let_local(&mut self, name: NameId, ty: ExprId, value: ExprId) -> ExprId {
        self.push_local(LocalDecl {
            name,
            ty,
            value: Some(value),
            info: BinderInfo::Default,
        })
    }

    fn push_local(&mut self, decl: LocalDecl) -> ExprId {
        let id = FVarId(self.locals.len() as u32);
        self.locals.push(decl);
        self.mk_fvar(id)
    }

    pub fn local(&self, id: FVarId) -> Option<&LocalDecl> {
        self.locals.get(id.index())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discarded_suffix_restores_every_index_without_touching_the_prefix() {
        let mut store = Store::new();
        let base = store.name("Base");
        let base_expr = store.mk_const(base, &[]);
        let original = store.expr_count();
        let mark = store.checkpoint();
        let discarded = store.name("Temporary");
        let level = store.level_param(discarded);
        let c = store.mk_const(discarded, &[level]);
        let nat = store.mk_nat_lit(Nat::from_u64(42));
        let app = store.mk_app(c, nat);
        let local = store.mk_local(discarded, c, BinderInfo::Default);
        assert_eq!(store.kind(app), ExprKind::App(c, nat));
        assert_eq!(store.expr_count(), original + 4);
        store.discard_since(mark);
        assert_eq!(store.name("Base"), base);
        assert_eq!(store.mk_const(base, &[]), base_expr);
        assert_eq!(store.expr_count(), original);

        let replacement = store.name("Replacement");
        let level = store.level_param(replacement);
        let c2 = store.mk_const(replacement, &[level]);
        let nat2 = store.mk_nat_lit(Nat::from_u64(43));
        let app2 = store.mk_app(c2, nat2);
        let local2 = store.mk_local(replacement, c2, BinderInfo::Default);
        assert_eq!(
            (discarded, c, nat, app, local),
            (replacement, c2, nat2, app2, local2)
        );
        let restored = store.name("Temporary");
        let level = store.level_param(restored);
        let c3 = store.mk_const(restored, &[level]);
        let nat3 = store.mk_nat_lit(Nat::from_u64(42));
        assert_ne!(store.mk_app(c3, nat3), app2);
        assert_eq!(store.render_name(restored), "Temporary");
    }
}
