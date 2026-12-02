//! The rule IR: relations with typed columns, clauses, literals, and terms.
//!
//! The front end lowers `rel` bindings and `log` declarations into a
//! [`Program`]. [`crate::check`] validates it and returns the
//! [`crate::CheckedProgram`] that the engines and the proof bridge read.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

/// Index of a relation in [`Program::relations`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelId(pub u32);

impl RelId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a variable in [`Clause::vars`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VarId(pub u32);

impl VarId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Index of a pure function in [`Program::functions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FunId(pub u32);

impl FunId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Integer column widths. Values are stored as `i128`; arithmetic is checked
/// against the width's range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntType {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
}

impl IntType {
    pub const fn min(self) -> i128 {
        match self {
            Self::I8 => i8::MIN as i128,
            Self::I16 => i16::MIN as i128,
            Self::I32 => i32::MIN as i128,
            Self::I64 => i64::MIN as i128,
            Self::I128 => i128::MIN,
            Self::U8 | Self::U16 | Self::U32 | Self::U64 => 0,
        }
    }

    pub const fn max(self) -> i128 {
        match self {
            Self::I8 => i8::MAX as i128,
            Self::I16 => i16::MAX as i128,
            Self::I32 => i32::MAX as i128,
            Self::I64 => i64::MAX as i128,
            Self::I128 => i128::MAX,
            Self::U8 => u8::MAX as i128,
            Self::U16 => u16::MAX as i128,
            Self::U32 => u32::MAX as i128,
            Self::U64 => u64::MAX as i128,
        }
    }

    pub const fn contains(self, value: i128) -> bool {
        value >= self.min() && value <= self.max()
    }

    pub const fn spelling(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "int",
            Self::I128 => "i128",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
        }
    }
}

/// The type of one relation column, variable, or expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColumnType {
    Int(IntType),
    Bol,
    Chr,
    Str,
}

impl ColumnType {
    /// FOL's `int`.
    pub const INT: Self = Self::Int(IntType::I64);

    /// Whether `value` is a member of this type.
    pub fn admits(self, value: &Value) -> bool {
        match (self, value) {
            (Self::Int(ty), Value::Int(v)) => ty.contains(*v),
            (Self::Bol, Value::Bol(_))
            | (Self::Chr, Value::Chr(_))
            | (Self::Str, Value::Str(_)) => true,
            _ => false,
        }
    }

    pub fn spelling(self) -> &'static str {
        match self {
            Self::Int(ty) => ty.spelling(),
            Self::Bol => "bol",
            Self::Chr => "chr",
            Self::Str => "str",
        }
    }
}

impl fmt::Display for ColumnType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.spelling())
    }
}

/// A column value. Every column type is totally ordered, so tuples are too.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    Bol(bool),
    Int(i128),
    Chr(char),
    Str(Arc<str>),
}

impl Value {
    pub fn int(value: impl Into<i128>) -> Self {
        Self::Int(value.into())
    }

    pub fn str(value: &str) -> Self {
        Self::Str(Arc::from(value))
    }

    pub fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bol(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Int(value.into())
    }
}

impl From<char> for Value {
    fn from(value: char) -> Self {
        Self::Chr(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::str(value)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bol(v) => write!(f, "{v}"),
            Self::Int(v) => write!(f, "{v}"),
            Self::Chr(v) => write!(f, "'{}'", v.escape_default()),
            Self::Str(v) => write!(f, "\"{}\"", v.escape_default()),
        }
    }
}

/// One row of a relation, in column order.
pub type Tuple = Vec<Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: ColumnType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelationKind {
    /// A constant fact base (`con` relation) given by its literal tuples.
    Facts(Vec<Tuple>),
    /// A relation parameter of the rule set `owner`, supplied per query.
    Param { owner: RelId },
    /// A rule set (`log`).
    Rules(Rules),
    /// A relation another package declares, read as an input fact base
    /// whose tuples the caller supplies in [`crate::Inputs::imports`].
    Import,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rules {
    /// The relation parameters, in declaration order. Each is a
    /// [`RelationKind::Param`] relation owned by this rule set.
    pub params: Vec<RelId>,
    /// A tuple belongs to the relation when any clause holds for it.
    pub clauses: Vec<Clause>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub name: String,
    pub columns: Vec<Column>,
    pub kind: RelationKind,
}

impl Relation {
    pub fn arity(&self) -> usize {
        self.columns.len()
    }

    pub fn column_types(&self) -> Vec<ColumnType> {
        self.columns.iter().map(|column| column.ty).collect()
    }

    pub fn rules(&self) -> Option<&Rules> {
        match &self.kind {
            RelationKind::Rules(rules) => Some(rules),
            _ => None,
        }
    }

    /// The relation parameters; empty for facts and parameters.
    pub fn params(&self) -> &[RelId] {
        self.rules().map_or(&[], |rules| rules.params.as_slice())
    }
}

/// A clause-local variable. The first `arity` variables of a clause are the
/// head columns, in column order; the rest are `exi` binders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    /// `None` for the anonymous variable a positive-goal `_` becomes.
    pub name: Option<String>,
    pub ty: ColumnType,
}

/// One clause of a rule set: a conjunction of literals over its variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    pub label: Option<String>,
    pub vars: Vec<Var>,
    pub body: Vec<Literal>,
}

impl Clause {
    pub fn var(&self, id: VarId) -> &Var {
        &self.vars[id.index()]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal {
    Goal(Goal),
    Not(Goal),
    Compare(Compare),
}

impl Literal {
    /// Every variable the literal mentions, in order of appearance.
    pub fn vars(&self) -> Vec<VarId> {
        let mut out = Vec::new();
        match self {
            Self::Goal(goal) | Self::Not(goal) => {
                for arg in &goal.args {
                    if let Term::Var(var) = arg {
                        out.push(*var);
                    }
                }
            }
            Self::Compare(compare) => {
                compare.lhs.collect_vars(&mut out);
                compare.rhs.collect_vars(&mut out);
            }
        }
        out
    }

    pub fn goal(&self) -> Option<&Goal> {
        match self {
            Self::Goal(goal) | Self::Not(goal) => Some(goal),
            Self::Compare(_) => None,
        }
    }
}

/// A relation goal `r(args)`. `rel_args` are the relation arguments passed to
/// a rule set's relation parameters; they are empty for facts and parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub relation: RelId,
    pub rel_args: Vec<RelId>,
    pub args: Vec<Term>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Var(VarId),
    Const(Value),
    /// `_`: an anonymous existential in a positive goal, or "any value" under
    /// `not`.
    Wildcard,
}

impl From<VarId> for Term {
    fn from(var: VarId) -> Self {
        Self::Var(var)
    }
}

impl From<Value> for Term {
    fn from(value: Value) -> Self {
        Self::Const(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    pub const ALL: [Self; 6] = [Self::Eq, Self::Ne, Self::Lt, Self::Le, Self::Gt, Self::Ge];

    pub fn holds(self, ordering: Ordering) -> bool {
        match self {
            Self::Eq => ordering == Ordering::Equal,
            Self::Ne => ordering != Ordering::Equal,
            Self::Lt => ordering == Ordering::Less,
            Self::Le => ordering != Ordering::Greater,
            Self::Gt => ordering == Ordering::Greater,
            Self::Ge => ordering != Ordering::Less,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }
}

/// A comparison between two expressions of the same type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compare {
    pub op: CmpOp,
    pub lhs: Expr,
    pub rhs: Expr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    /// Truncating division.
    Div,
    /// Remainder with the sign of the dividend.
    Rem,
}

impl ArithOp {
    pub const ALL: [Self; 5] = [Self::Add, Self::Sub, Self::Mul, Self::Div, Self::Rem];

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
        }
    }

    /// The checked result, or `None` when it overflows `ty` or divides by
    /// zero.
    pub fn apply(self, ty: IntType, lhs: i128, rhs: i128) -> Option<i128> {
        let value = match self {
            Self::Add => lhs.checked_add(rhs),
            Self::Sub => lhs.checked_sub(rhs),
            Self::Mul => lhs.checked_mul(rhs),
            Self::Div => lhs.checked_div(rhs),
            Self::Rem => lhs.checked_rem(rhs),
        }?;
        ty.contains(value).then_some(value)
    }
}

/// An expression over bound variables. An expression that overflows, divides
/// by zero, or calls a function that has no result is undefined, and the
/// comparison holding it does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Var(VarId),
    Const(Value),
    Neg {
        ty: IntType,
        operand: Box<Expr>,
    },
    Arith {
        op: ArithOp,
        ty: IntType,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        function: FunId,
        args: Vec<Expr>,
    },
}

impl Expr {
    pub fn var(var: VarId) -> Self {
        Self::Var(var)
    }

    pub fn int(value: i64) -> Self {
        Self::Const(Value::int(value))
    }

    pub fn arith(op: ArithOp, ty: IntType, lhs: Expr, rhs: Expr) -> Self {
        Self::Arith {
            op,
            ty,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        }
    }

    pub fn call(function: FunId, args: Vec<Expr>) -> Self {
        Self::Call { function, args }
    }

    pub fn collect_vars(&self, out: &mut Vec<VarId>) {
        match self {
            Self::Var(var) => out.push(*var),
            Self::Const(_) => {}
            Self::Neg { operand, .. } => operand.collect_vars(out),
            Self::Arith { lhs, rhs, .. } => {
                lhs.collect_vars(out);
                rhs.collect_vars(out);
            }
            Self::Call { args, .. } => {
                for arg in args {
                    arg.collect_vars(out);
                }
            }
        }
    }

    pub fn vars(&self) -> Vec<VarId> {
        let mut out = Vec::new();
        self.collect_vars(&mut out);
        out
    }

    pub fn as_var(&self) -> Option<VarId> {
        match self {
            Self::Var(var) => Some(*var),
            _ => None,
        }
    }
}

/// The signature of a pure `fun` callable inside clauses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSig {
    pub name: String,
    pub params: Vec<ColumnType>,
    pub result: ColumnType,
    /// The `fun` returns `opt[result]`; a call that returns `nil` is
    /// undefined, as a call that breaks is.
    pub optional: bool,
}

/// Every relation and function a set of rules can reach.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    pub relations: Vec<Relation>,
    pub functions: Vec<FunctionSig>,
}

impl Program {
    pub fn relation(&self, id: RelId) -> &Relation {
        &self.relations[id.index()]
    }

    pub fn function(&self, id: FunId) -> &FunctionSig {
        &self.functions[id.index()]
    }

    /// The relation named `name`, if any.
    pub fn find(&self, name: &str) -> Option<RelId> {
        self.relations
            .iter()
            .position(|relation| relation.name == name)
            .map(|index| RelId(index as u32))
    }

    pub fn ids(&self) -> impl Iterator<Item = RelId> {
        (0..self.relations.len() as u32).map(RelId)
    }
}
