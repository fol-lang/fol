//! Typed facts about logicals: `log` signatures, query sites, and the checked
//! rule IR (`fol_logic::CheckedProgram`) a package's rule sets lower into.

use std::collections::BTreeMap;

use fol_logic::{CheckedProgram, ColumnType, FunId, IntType, RelId};
use fol_resolver::{PackageIdentity, SymbolId};

use crate::{BuiltinType, CheckedType, CheckedTypeId, TypeTable};

/// One parameter of a `log` declaration, in declaration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogParam {
    /// An input fact base, `edges: rel[int, int]`.
    Relation {
        symbol: SymbolId,
        name: String,
        type_id: CheckedTypeId,
    },
    /// A column of the relation the `log` defines.
    Column {
        symbol: SymbolId,
        name: String,
        type_id: CheckedTypeId,
    },
}

impl LogParam {
    pub fn symbol(&self) -> SymbolId {
        match self {
            Self::Relation { symbol, .. } | Self::Column { symbol, .. } => *symbol,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Relation { name, .. } | Self::Column { name, .. } => name,
        }
    }

    pub fn type_id(&self) -> CheckedTypeId {
        match self {
            Self::Relation { type_id, .. } | Self::Column { type_id, .. } => *type_id,
        }
    }

    pub fn is_relation(&self) -> bool {
        matches!(self, Self::Relation { .. })
    }
}

/// The header of a `log`: its parameters, and the relation type its columns
/// form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSignature {
    pub name: String,
    pub params: Vec<LogParam>,
    /// `rel[...]` over the column parameters.
    pub relation_type: CheckedTypeId,
}

impl LogSignature {
    pub fn columns(&self) -> impl Iterator<Item = &LogParam> {
        self.params.iter().filter(|param| !param.is_relation())
    }

    pub fn relation_params(&self) -> impl Iterator<Item = &LogParam> {
        self.params.iter().filter(|param| param.is_relation())
    }

    pub fn arity(&self) -> usize {
        self.columns().count()
    }
}

/// What a query or goal names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicTarget {
    /// A `log` rule set.
    Rules(SymbolId),
    /// A `rel[...]` value: a binding, parameter, or global.
    Value(SymbolId),
}

/// The role of one argument at a query site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryArg {
    /// A relation argument for a relation parameter of the queried `log`.
    Relation,
    /// A bound column value.
    Bound,
    /// `_`: an output column.
    Free,
}

/// A relation query from ordinary code, `r(args)`. Fully bound it is a `bol`;
/// with one `_` it is a `set[T]`, with several a `rel[...]` in the free
/// columns' order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedLogicQuery {
    pub target: LogicTarget,
    /// One role per call argument, in argument order.
    pub args: Vec<QueryArg>,
    pub result_type: CheckedTypeId,
}

impl TypedLogicQuery {
    /// Bit `c` set for each free column `c`.
    pub fn free_mask(&self) -> u64 {
        self.args
            .iter()
            .filter(|arg| !matches!(arg, QueryArg::Relation))
            .enumerate()
            .filter(|(_, arg)| matches!(arg, QueryArg::Free))
            .fold(0, |mask, (column, _)| mask | (1 << column))
    }
}

/// A relation of a dependency that a mounted symbol stands for: the
/// dependency, and the relation in the dependency's table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedRelation {
    pub package: PackageIdentity,
    pub relation: RelId,
    /// The relation is a rule set (`log`), not a fact base.
    pub rules: bool,
    /// The rule set's relation parameters.
    pub params: usize,
}

/// A package's rule sets as the checked rule IR, plus the way back from IR ids
/// to source symbols. This is what the runtime lowering and the proof bridge
/// read; neither re-derives rules from the AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedLogic {
    checked: CheckedProgram,
    relations: BTreeMap<SymbolId, RelId>,
    relation_symbols: Vec<SymbolId>,
    functions: Vec<SymbolId>,
    imports: BTreeMap<RelId, ImportedRelation>,
}

impl TypedLogic {
    pub(crate) fn new(
        checked: CheckedProgram,
        relation_symbols: Vec<SymbolId>,
        functions: Vec<SymbolId>,
        imports: BTreeMap<RelId, ImportedRelation>,
    ) -> Self {
        let relations = relation_symbols
            .iter()
            .enumerate()
            .map(|(index, symbol)| (*symbol, RelId(index as u32)))
            .collect();
        Self {
            checked,
            relations,
            relation_symbols,
            functions,
            imports,
        }
    }

    /// The dependency relation each [`fol_logic::RelationKind::Import`]
    /// relation reads.
    pub fn imports(&self) -> &BTreeMap<RelId, ImportedRelation> {
        &self.imports
    }

    /// The checked rule IR: relations, clauses, components, and strata.
    pub fn checked(&self) -> &CheckedProgram {
        &self.checked
    }

    /// The relation a `log`, a `con` relation, or a relation parameter
    /// lowered to.
    pub fn relation_of(&self, symbol: SymbolId) -> Option<RelId> {
        self.relations.get(&symbol).copied()
    }

    /// The symbol a relation came from.
    pub fn symbol_of(&self, relation: RelId) -> Option<SymbolId> {
        self.relation_symbols.get(relation.index()).copied()
    }

    /// The `fun` a clause-callable function stands for.
    pub fn function_symbol(&self, function: FunId) -> Option<SymbolId> {
        self.functions.get(function.index()).copied()
    }

    pub fn function_symbols(&self) -> &[SymbolId] {
        &self.functions
    }
}

/// The rule-IR column type of a checked type: an ordered scalar, or `None`.
pub fn column_type(table: &TypeTable, type_id: CheckedTypeId) -> Option<ColumnType> {
    use fol_types::IntWidth;
    Some(match table.get(type_id)? {
        CheckedType::Builtin(BuiltinType::Int(width)) => ColumnType::Int(match width {
            IntWidth::I8 => IntType::I8,
            IntWidth::I16 => IntType::I16,
            IntWidth::I32 => IntType::I32,
            IntWidth::I64 => IntType::I64,
            IntWidth::I128 => IntType::I128,
            IntWidth::U8 => IntType::U8,
            IntWidth::U16 => IntType::U16,
            IntWidth::U32 => IntType::U32,
            IntWidth::U64 => IntType::U64,
            IntWidth::Arch | IntWidth::UArch | IntWidth::U128 => return None,
        }),
        CheckedType::Builtin(BuiltinType::Bool) => ColumnType::Bol,
        CheckedType::Builtin(BuiltinType::Char(_)) => ColumnType::Chr,
        CheckedType::Builtin(BuiltinType::Str) => ColumnType::Str,
        _ => return None,
    })
}
