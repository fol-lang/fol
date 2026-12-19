//! Declarations, constant information, and the environment that holds them.

use std::sync::Arc;

use crate::hash::{FxMap, FxSet};
use crate::store::{ExprId, NameId};

/// Reducibility hints guiding lazy delta reduction.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Hints {
    Opaque,
    Abbrev,
    /// A regular definition with its definitional height.
    Regular(u32),
}

impl Hints {
    pub fn is_regular(self) -> bool {
        matches!(self, Hints::Regular(_))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QuotKind {
    Type,
    Mk,
    Lift,
    Ind,
}

#[derive(Clone, Debug)]
pub struct InductiveInfo {
    pub num_params: u32,
    pub num_indices: u32,
    /// Every type of the user-written mutual block, in order.
    pub all: Vec<NameId>,
    pub ctors: Vec<NameId>,
    /// Number of auxiliary types introduced for nested occurrences.
    pub num_nested: u32,
    pub is_rec: bool,
    pub is_reflexive: bool,
}

#[derive(Clone, Debug)]
pub struct ConstructorInfo {
    pub induct: NameId,
    pub cidx: u32,
    pub num_params: u32,
    pub num_fields: u32,
}

#[derive(Clone, Debug)]
pub struct RecursorRule {
    pub ctor: NameId,
    pub num_fields: u32,
    pub rhs: ExprId,
}

#[derive(Clone, Debug)]
pub struct RecursorInfo {
    pub all: Vec<NameId>,
    pub num_params: u32,
    pub num_indices: u32,
    pub num_motives: u32,
    pub num_minors: u32,
    pub rules: Vec<RecursorRule>,
    /// Supports K-like reduction.
    pub k: bool,
    /// The inductive type of the major premise.
    pub major_induct: NameId,
}

impl RecursorInfo {
    pub fn major_idx(&self) -> usize {
        (self.num_params + self.num_motives + self.num_minors + self.num_indices) as usize
    }
}

#[derive(Clone, Debug)]
pub enum ConstantKind {
    Axiom,
    Definition { value: ExprId, hints: Hints },
    Theorem { value: ExprId },
    Opaque { value: ExprId },
    Quot(QuotKind),
    Inductive(InductiveInfo),
    Constructor(ConstructorInfo),
    Recursor(RecursorInfo),
}

#[derive(Clone, Debug)]
pub struct ConstantInfo {
    pub name: NameId,
    pub level_params: Vec<NameId>,
    pub ty: ExprId,
    pub kind: ConstantKind,
}

impl ConstantInfo {
    /// The value delta reduction may unfold: definitions and theorems.
    pub fn value(&self) -> Option<ExprId> {
        match self.kind {
            ConstantKind::Definition { value, .. } | ConstantKind::Theorem { value } => Some(value),
            _ => None,
        }
    }

    pub fn hints(&self) -> Hints {
        match self.kind {
            ConstantKind::Definition { hints, .. } => hints,
            _ => Hints::Opaque,
        }
    }

    pub fn as_inductive(&self) -> Option<&InductiveInfo> {
        match &self.kind {
            ConstantKind::Inductive(info) => Some(info),
            _ => None,
        }
    }

    pub fn as_constructor(&self) -> Option<&ConstructorInfo> {
        match &self.kind {
            ConstantKind::Constructor(info) => Some(info),
            _ => None,
        }
    }

    pub fn as_recursor(&self) -> Option<&RecursorInfo> {
        match &self.kind {
            ConstantKind::Recursor(info) => Some(info),
            _ => None,
        }
    }
}

/// One type of an inductive block with its constructors.
#[derive(Clone, Debug)]
pub struct InductiveType {
    pub name: NameId,
    pub ty: ExprId,
    pub ctors: Vec<(NameId, ExprId)>,
}

/// A (possibly mutual, possibly nested) inductive block.
#[derive(Clone, Debug)]
pub struct InductiveDecl {
    pub level_params: Vec<NameId>,
    pub num_params: u32,
    pub types: Vec<InductiveType>,
}

/// What a client submits to the kernel.
#[derive(Clone, Debug)]
pub enum Declaration {
    Axiom {
        name: NameId,
        level_params: Vec<NameId>,
        ty: ExprId,
    },
    Definition {
        name: NameId,
        level_params: Vec<NameId>,
        ty: ExprId,
        value: ExprId,
        hints: Hints,
    },
    Theorem {
        name: NameId,
        level_params: Vec<NameId>,
        ty: ExprId,
        value: ExprId,
    },
    Opaque {
        name: NameId,
        level_params: Vec<NameId>,
        ty: ExprId,
        value: ExprId,
    },
    /// The quotient package: `Quot`, `Quot.mk`, `Quot.lift`, `Quot.ind`.
    Quot,
    Inductive(InductiveDecl),
}

impl Declaration {
    /// The declared name; the first type's name for an inductive block.
    pub fn name(&self) -> Option<NameId> {
        match self {
            Declaration::Axiom { name, .. }
            | Declaration::Definition { name, .. }
            | Declaration::Theorem { name, .. }
            | Declaration::Opaque { name, .. } => Some(*name),
            Declaration::Quot => None,
            Declaration::Inductive(decl) => decl.types.first().map(|t| t.name),
        }
    }
}

/// Which primitive declarations have been validated, enabling literals and acceleration.
#[derive(Clone, Debug, Default)]
pub struct Primitives {
    pub nat: bool,
    pub bool_: bool,
    pub list: bool,
    /// `String` is `String.mk : List Char → String`.
    pub string: bool,
    pub char_of_nat: bool,
    /// `String.ofList : List Char → String` is declared.
    pub string_of_list: bool,
    /// `Nat.bitwise` is Lean core's definition.
    pub nat_bitwise: bool,
    pub nat_ops: FxSet<NameId>,
}

impl Primitives {
    pub fn string_literals(&self) -> bool {
        self.nat && self.char_of_nat && (self.string || self.string_of_list)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Environment {
    constants: FxMap<NameId, Arc<ConstantInfo>>,
    order: Vec<NameId>,
    quot: bool,
    prims_epoch: u64,
    pub(crate) prims: Primitives,
}

impl Environment {
    pub fn new() -> Environment {
        Environment::default()
    }

    pub fn find(&self, name: NameId) -> Option<&ConstantInfo> {
        self.constants.get(&name).map(Arc::as_ref)
    }

    pub fn contains(&self, name: NameId) -> bool {
        self.constants.contains_key(&name)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Constant names in the order they were added.
    pub fn names(&self) -> &[NameId] {
        &self.order
    }

    pub fn quot_initialized(&self) -> bool {
        self.quot
    }

    pub fn primitives(&self) -> &Primitives {
        &self.prims
    }

    pub fn prims_epoch(&self) -> u64 {
        self.prims_epoch
    }

    pub(crate) fn bump_prims_epoch(&mut self) {
        self.prims_epoch = self.prims_epoch.wrapping_add(1);
    }

    pub(crate) fn set_quot_initialized(&mut self) {
        self.quot = true;
        self.bump_prims_epoch();
    }

    pub(crate) fn insert(&mut self, info: ConstantInfo) {
        let name = info.name;
        if self.constants.insert(name, Arc::new(info)).is_none() {
            self.order.push(name);
        }
    }

    pub(crate) fn checkpoint(&self) -> usize {
        self.order.len()
    }

    /// Removes every constant added after `checkpoint`.
    pub(crate) fn rollback(&mut self, checkpoint: usize) {
        if self.order.len() > checkpoint {
            self.bump_prims_epoch();
        }
        while self.order.len() > checkpoint {
            if let Some(name) = self.order.pop() {
                self.constants.remove(&name);
            }
        }
    }

    /// True for a single-constructor, index-free, non-recursive inductive type.
    pub fn is_structure_like(&self, name: NameId) -> bool {
        match self.find(name).and_then(ConstantInfo::as_inductive) {
            Some(info) => info.ctors.len() == 1 && info.num_indices == 0 && !info.is_rec,
            None => false,
        }
    }
}
