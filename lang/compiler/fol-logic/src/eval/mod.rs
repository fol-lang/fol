//! Evaluation inputs, outputs, and the expression semantics both engines
//! share.

pub(crate) mod instances;
pub(crate) mod seminaive;
pub(crate) mod solve;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::check::CheckedProgram;
use crate::ir::{ColumnType, Compare, Expr, FunId, Program, RelId, RelationKind, Tuple, Value};

pub use seminaive::Evaluation;

/// A concrete relation: a caller-supplied input, a fact base, or a rule set
/// with every relation parameter bound to a concrete relation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// [`Inputs::relations`]`[index]`.
    Input(usize),
    Rel {
        relation: RelId,
        params: Vec<Target>,
    },
}

impl Target {
    /// A fact base or a rule set without relation parameters.
    pub fn rel(relation: RelId) -> Self {
        Self::Rel {
            relation,
            params: Vec::new(),
        }
    }

    /// A rule set instantiated with relation arguments.
    pub fn with(relation: RelId, params: Vec<Target>) -> Self {
        Self::Rel { relation, params }
    }
}

/// A relation the caller supplies at evaluation time, such as a `var[mut]`
/// relation passed as a relation argument.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputRelation {
    pub columns: Vec<ColumnType>,
    pub tuples: BTreeSet<Tuple>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inputs {
    pub relations: Vec<InputRelation>,
    /// The tuples of each [`RelationKind::Import`] relation.
    pub imports: BTreeMap<RelId, BTreeSet<Tuple>>,
}

impl Inputs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Supplies the tuples of the imported relation `relation`.
    pub fn import(&mut self, relation: RelId, tuples: impl IntoIterator<Item = Tuple>) {
        self.imports.insert(relation, tuples.into_iter().collect());
    }

    /// Adds an input relation and returns the target that names it.
    pub fn add(
        &mut self,
        columns: Vec<ColumnType>,
        tuples: impl IntoIterator<Item = Tuple>,
    ) -> Target {
        self.relations.push(InputRelation {
            columns,
            tuples: tuples.into_iter().collect(),
        });
        Target::Input(self.relations.len() - 1)
    }
}

/// A pure function: `None` means undefined for these arguments.
pub type PureFn = dyn Fn(&[Value]) -> Option<Value>;

/// Implementations for [`Program::functions`], by [`FunId`].
#[derive(Default)]
pub struct Functions {
    table: Vec<Box<PureFn>>,
}

impl Functions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, function: impl Fn(&[Value]) -> Option<Value> + 'static) -> FunId {
        self.table.push(Box::new(function));
        FunId(self.table.len() as u32 - 1)
    }

    pub fn get(&self, id: FunId) -> Option<&PureFn> {
        self.table.get(id.index()).map(|function| &**function)
    }

    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
}

impl fmt::Debug for Functions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Functions({})", self.table.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvalOptions {
    /// Record one derivation per tuple, for [`Evaluation::derive`].
    pub provenance: bool,
    /// Stop with [`EvalError::FuelExhausted`] after this many derived tuples
    /// (elaboration-time `evl` budget).
    pub fuel: Option<u64>,
}

/// A query result: `Bool` when every column is bound, otherwise the distinct
/// values of the free columns, in column order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Bool(bool),
    Rows(BTreeSet<Tuple>),
}

/// The extension of every evaluated relation.
pub type Database = BTreeMap<Target, BTreeSet<Tuple>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    BadTarget(String),
    BadInput(String),
    BadQuery(String),
    MissingFunction {
        function: FunId,
        name: String,
    },
    /// A function returned a value outside its declared result type.
    FunctionContract {
        function: FunId,
        name: String,
        value: Value,
    },
    FuelExhausted {
        fuel: u64,
    },
    NotEvaluated(Target),
    NoProvenance,
    /// Recorded provenance is not well-founded: an engine bug.
    CyclicProvenance(Target, Tuple),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadTarget(message) => write!(f, "bad target: {message}"),
            Self::BadInput(message) => write!(f, "bad input relation: {message}"),
            Self::BadQuery(message) => write!(f, "bad query: {message}"),
            Self::MissingFunction { name, .. } => write!(f, "no implementation for `{name}`"),
            Self::FunctionContract { name, value, .. } => {
                write!(f, "`{name}` returned {value}, outside its result type")
            }
            Self::FuelExhausted { fuel } => write!(f, "evaluation used its fuel of {fuel} tuples"),
            Self::NotEvaluated(target) => write!(f, "{target:?} was not evaluated"),
            Self::NoProvenance => f.write_str("evaluation ran without provenance"),
            Self::CyclicProvenance(target, tuple) => {
                write!(
                    f,
                    "the derivation of {tuple:?} in {target:?} depends on itself"
                )
            }
        }
    }
}

impl std::error::Error for EvalError {}

/// Evaluates `expr` over `bindings` (`None` = unbound) with the engines'
/// semantics; `Ok(None)` when it is undefined.
pub fn eval_expr(
    checked: &CheckedProgram,
    functions: &Functions,
    expr: &Expr,
    bindings: &[Option<Value>],
) -> Result<Option<Value>, EvalError> {
    Env::new(checked, functions)?.eval(expr, bindings)
}

/// Expression semantics over a binding of clause variables.
#[derive(Clone, Copy)]
pub(crate) struct Env<'a> {
    pub program: &'a Program,
    pub functions: &'a Functions,
}

impl<'a> Env<'a> {
    pub fn new(checked: &'a CheckedProgram, functions: &'a Functions) -> Result<Self, EvalError> {
        let program = checked.program();
        if let Some(missing) = program.functions.get(functions.len()) {
            return Err(EvalError::MissingFunction {
                function: FunId(functions.len() as u32),
                name: missing.name.clone(),
            });
        }
        Ok(Self { program, functions })
    }

    /// `Ok(None)` when the expression is undefined.
    pub fn eval(
        &self,
        expr: &Expr,
        bindings: &[Option<Value>],
    ) -> Result<Option<Value>, EvalError> {
        Ok(match expr {
            Expr::Var(var) => bindings[var.index()].clone(),
            Expr::Const(value) => Some(value.clone()),
            Expr::Neg { ty, operand } => self
                .eval(operand, bindings)?
                .and_then(|value| value.as_int())
                .and_then(i128::checked_neg)
                .filter(|value| ty.contains(*value))
                .map(Value::Int),
            Expr::Arith { op, ty, lhs, rhs } => {
                let lhs = self.eval(lhs, bindings)?.and_then(|value| value.as_int());
                let rhs = self.eval(rhs, bindings)?.and_then(|value| value.as_int());
                match (lhs, rhs) {
                    (Some(lhs), Some(rhs)) => op.apply(*ty, lhs, rhs).map(Value::Int),
                    _ => None,
                }
            }
            Expr::Call { function, args } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    match self.eval(arg, bindings)? {
                        Some(value) => values.push(value),
                        None => return Ok(None),
                    }
                }
                let sig = self.program.function(*function);
                let implementation =
                    self.functions
                        .get(*function)
                        .ok_or_else(|| EvalError::MissingFunction {
                            function: *function,
                            name: sig.name.clone(),
                        })?;
                match implementation(&values) {
                    Some(value) if !sig.result.admits(&value) => {
                        return Err(EvalError::FunctionContract {
                            function: *function,
                            name: sig.name.clone(),
                            value,
                        })
                    }
                    result => result,
                }
            }
        })
    }

    /// Whether the comparison holds; an undefined side means it does not.
    pub fn compare(
        &self,
        compare: &Compare,
        bindings: &[Option<Value>],
    ) -> Result<bool, EvalError> {
        let lhs = self.eval(&compare.lhs, bindings)?;
        let rhs = self.eval(&compare.rhs, bindings)?;
        Ok(match (lhs, rhs) {
            (Some(lhs), Some(rhs)) => compare.op.holds(lhs.cmp(&rhs)),
            _ => false,
        })
    }
}

/// The column types of a target, validating it along the way.
pub(crate) fn target_columns(
    program: &Program,
    inputs: &Inputs,
    target: &Target,
) -> Result<Vec<ColumnType>, EvalError> {
    match target {
        Target::Input(index) => inputs
            .relations
            .get(*index)
            .map(|input| input.columns.clone())
            .ok_or_else(|| EvalError::BadTarget(format!("no input relation {index}"))),
        Target::Rel { relation, params } => {
            let rel = program
                .relations
                .get(relation.index())
                .ok_or_else(|| EvalError::BadTarget(format!("no relation {}", relation.0)))?;
            match &rel.kind {
                RelationKind::Param { .. } => {
                    return Err(EvalError::BadTarget(format!(
                        "`{}` is a relation parameter, not a relation",
                        rel.name
                    )))
                }
                RelationKind::Import if !inputs.imports.contains_key(relation) => {
                    return Err(EvalError::BadInput(format!(
                        "no tuples were supplied for the imported relation `{}`",
                        rel.name
                    )))
                }
                RelationKind::Facts(_) | RelationKind::Rules(_) | RelationKind::Import => {}
            }
            let slots = rel.params();
            if params.len() != slots.len() {
                return Err(EvalError::BadTarget(format!(
                    "`{}` takes {} relation arguments, {} given",
                    rel.name,
                    slots.len(),
                    params.len()
                )));
            }
            for (param, slot) in params.iter().zip(slots) {
                let passed = target_columns(program, inputs, param)?;
                let wanted = program.relation(*slot).column_types();
                if passed != wanted {
                    return Err(EvalError::BadTarget(format!(
                        "relation argument for `{}` of `{}` has columns {passed:?}, not {wanted:?}",
                        program.relation(*slot).name,
                        rel.name
                    )));
                }
            }
            Ok(rel.column_types())
        }
    }
}

/// Checks a query pattern against the target's columns.
pub(crate) fn check_pattern(
    columns: &[ColumnType],
    pattern: &[Option<Value>],
) -> Result<(), EvalError> {
    if columns.len() != pattern.len() {
        return Err(EvalError::BadQuery(format!(
            "{} arguments for {} columns",
            pattern.len(),
            columns.len()
        )));
    }
    for (column, (ty, value)) in columns.iter().zip(pattern).enumerate() {
        if let Some(value) = value {
            if !ty.admits(value) {
                return Err(EvalError::BadQuery(format!(
                    "{value} does not fit column {column}: {ty}"
                )));
            }
        }
    }
    Ok(())
}

/// Whether `tuple` agrees with every bound position of `pattern`.
pub fn matches(tuple: &[Value], pattern: &[Option<Value>]) -> bool {
    tuple
        .iter()
        .zip(pattern)
        .all(|(value, wanted)| wanted.as_ref().is_none_or(|wanted| wanted == value))
}

/// Answers a query pattern (`None` = `_`) over a finished extension.
pub fn answer(extension: &BTreeSet<Tuple>, pattern: &[Option<Value>]) -> Answer {
    if pattern.iter().all(Option::is_some) {
        let tuple: Tuple = pattern.iter().flatten().cloned().collect();
        return Answer::Bool(extension.contains(&tuple));
    }
    let rows = extension
        .iter()
        .filter(|tuple| matches(tuple, pattern))
        .map(|tuple| {
            tuple
                .iter()
                .zip(pattern)
                .filter(|(_, wanted)| wanted.is_none())
                .map(|(value, _)| value.clone())
                .collect()
        })
        .collect();
    Answer::Rows(rows)
}
