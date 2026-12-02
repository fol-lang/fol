//! The logicals bridge (`plan/FINISHED/V5_PROOF.md` 5.10): a checked
//! `fol-logic` program mounted as kernel declarations, and `evl` on its ground
//! queries.
//!
//! - A `con` relation `F` is `F.facts` (its tuples as a list), the predicate
//!   `F(x..) = rel::Mem(tuple(x..), F.facts)`, and the instance `F.dec`.
//! - A component is one (mutual) inductive block: a rule set per type, a
//!   constructor per clause (its label, or `c<i>`), an argument per body
//!   literal. Relation parameters, and the leading columns every recursive
//!   goal passes unchanged, are inductive parameters; other columns are
//!   indices.
//! - `evl` turns an engine derivation into a constructor term, and refutes
//!   an absent tuple through `R.sound`, an induction showing every derivable
//!   tuple is in the closed-world extension `R.ext`.
//! - A relation literal passed to a relation parameter is an anonymous fact
//!   table, declared as a `con` relation is; the engine reads it as an input
//!   relation.
//! - A relation of a dependency is the dependency's own predicate, mounted
//!   first; the engine reads its extension as an input, and its tuples and
//!   closed world come from the dependency's mount.
//!
//! Column models: `int` of every width is `big`, `bol` is `Bool`, `chr` is
//! `Char`, `str` is `String`; tuples are nested pairs, `rel::Unit` when empty.
//! A clause-callable exec `fun` is modelled from its reflected definition
//! (`exec`).

mod decide;
mod exec;
mod model;
mod proof;
mod surface;
mod translate;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use fol_kernel::hash::FxMap;
use fol_kernel::{ExprId, NameId, Store};
use fol_logic::{CheckedProgram, ColumnType, Functions, RelId, Target, Tuple};

use crate::engine::with_big_stack;
use crate::error::ProofError;
use crate::session::Session;

pub use exec::exec_engine;

/// The kernel model of a pure function: FOL paths of a ghost definition
/// and, for a partial function, of its domain predicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionModel {
    pub value: String,
    pub defined: Option<String>,
}

/// Kernel models of a program's functions by `FunId`, and the engine's
/// implementations, which only propose answers the kernel then checks.
#[derive(Clone)]
pub struct LogicFunctions {
    pub models: Vec<FunctionModel>,
    pub engine: Arc<dyn Fn() -> Functions + Send + Sync>,
}

impl Default for LogicFunctions {
    fn default() -> Self {
        LogicFunctions {
            models: Vec::new(),
            engine: Arc::new(Functions::new),
        }
    }
}

/// What mounting a program declared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MountReport {
    /// Kernel names of the declarations, in order.
    pub declarations: Vec<String>,
    /// Inductive blocks the kernel accepted, one per component.
    pub blocks: usize,
}

/// A finite list of tuples as a kernel constant, with its cons cells.
#[derive(Clone, Debug)]
pub(crate) struct FinList {
    pub cols: Vec<ColumnType>,
    pub ty: ExprId,
    pub list: ExprId,
    pub elems: Vec<ExprId>,
    /// `suffixes[i]` is the list of `elems[i..]`.
    pub suffixes: Vec<ExprId>,
    pub tuples: Vec<Tuple>,
}

#[derive(Clone, Debug)]
pub(crate) enum RelNames {
    Facts {
        pred: NameId,
        dec: NameId,
        fin: Arc<FinList>,
    },
    Rules {
        pred: NameId,
        ctors: Vec<NameId>,
        /// Leading columns that are inductive parameters.
        column_params: usize,
    },
    Param,
    /// A relation of a dependency: relation `rel` of mount `mount`, whose
    /// predicate is `pred`.
    Import {
        pred: NameId,
        mount: usize,
        rel: RelId,
    },
}

impl RelNames {
    pub(crate) fn pred(&self) -> Option<NameId> {
        match self {
            RelNames::Facts { pred, .. }
            | RelNames::Rules { pred, .. }
            | RelNames::Import { pred, .. } => Some(*pred),
            RelNames::Param => None,
        }
    }
}

pub(crate) struct MountData {
    pub checked: CheckedProgram,
    pub rels: Vec<RelNames>,
    /// Per function: the model constant and its domain predicate.
    pub funs: Vec<Option<(ExprId, Option<ExprId>)>>,
    pub engine: Arc<dyn Fn() -> Functions + Send + Sync>,
    /// Declaration position of each component.
    pub position: Vec<usize>,
}

impl MountData {
    /// Whether a clause of `owner` can name `rel`: `rel` is not a rule set,
    /// or its block is declared no later than the owner's.
    pub(crate) fn mentionable(&self, owner: RelId, rel: RelId) -> bool {
        match (
            self.checked.component_index(owner),
            self.checked.component_index(rel),
        ) {
            (Some(o), Some(r)) => self.position[r] <= self.position[o],
            _ => true,
        }
    }
}

/// The closed-world extension of one rule-set instance and its soundness
/// theorem `all x.., R(x..) -> rel::Mem(tuple(x..), R.ext)`.
#[derive(Clone, Debug)]
pub(crate) struct World {
    pub fin: Arc<FinList>,
    pub sound: NameId,
}

#[derive(Clone)]
pub struct Mount {
    pub(crate) data: Arc<MountData>,
    /// By engine target and the kernel predicates of its parameters.
    pub(crate) worlds: BTreeMap<(Target, Vec<ExprId>), World>,
    /// The extensions of relations a dependent mount imports.
    pub(crate) extensions: BTreeMap<RelId, Arc<BTreeSet<Tuple>>>,
}

/// A relation literal of a proposition: an anonymous fact table, declared
/// as a `con` relation is (`F.facts`, `F`, `F.dec`). The engine reads it as
/// the input relation of the same index.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    pub pred: NameId,
    pub fin: Arc<FinList>,
}

/// Every mounted program of a session.
#[derive(Clone, Default)]
pub struct Bridge {
    pub(crate) mounts: Vec<Mount>,
    /// Predicate constant to its mount and relation.
    pub(crate) by_const: FxMap<NameId, (usize, RelId)>,
    /// The relation literals elaborated so far.
    pub(crate) tables: Vec<Table>,
    /// Predicate constant of a relation literal to its index in `tables`.
    pub(crate) table_by_const: FxMap<NameId, usize>,
}

/// The `Decidable` equality instance of a column model or tuple component,
/// by the type's constant (`""` when there is none).
pub fn dec_eq_name(store: &Store, ty: NameId) -> &'static str {
    match store.render_name(ty).as_str() {
        "String" => "String.decEq",
        "Char" => "Char.decEq",
        "rel.Unit" => "rel.Unit.decEq",
        _ => "",
    }
}

impl Session {
    /// Declares `checked` under `namespace`; theorems name its relations as
    /// `ns::r`. `Ok` means the kernel accepted every inductive block.
    pub fn mount_logic(
        &mut self,
        namespace: &[&str],
        checked: &CheckedProgram,
        functions: &LogicFunctions,
    ) -> Result<MountReport, ProofError> {
        let ns: Vec<String> = namespace.iter().map(|s| s.to_string()).collect();
        let namespaces = vec![ns; checked.program().relations.len()];
        self.mount_logic_in(&namespaces, checked, functions)
    }

    /// [`Session::mount_logic`] with one namespace per relation (`RelId`).
    pub fn mount_logic_in(
        &mut self,
        namespaces: &[Vec<String>],
        checked: &CheckedProgram,
        functions: &LogicFunctions,
    ) -> Result<MountReport, ProofError> {
        let engine = &mut self.engine;
        with_big_stack(move || engine.mount_logic(namespaces, checked, functions))
    }
}
