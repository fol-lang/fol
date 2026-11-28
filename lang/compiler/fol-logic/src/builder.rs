//! Incremental construction of a [`Program`].

use crate::ir::{
    ArithOp, Clause, CmpOp, Column, ColumnType, Compare, Expr, FunId, FunctionSig, Goal, IntType,
    Literal, Program, RelId, Relation, RelationKind, Rules, Term, Tuple, Value, Var, VarId,
};

impl Term {
    pub fn int(value: i64) -> Self {
        Self::Const(Value::int(value))
    }

    pub fn str(value: &str) -> Self {
        Self::Const(Value::str(value))
    }
}

/// Builds a [`Program`] relation by relation and clause by clause. Relations
/// are declared before their clauses, so mutual recursion needs no ordering.
#[derive(Debug, Default)]
pub struct ProgramBuilder {
    program: Program,
}

fn columns(columns: &[(&str, ColumnType)]) -> Vec<Column> {
    columns
        .iter()
        .map(|(name, ty)| Column {
            name: (*name).to_string(),
            ty: *ty,
        })
        .collect()
}

/// Continues building an existing program.
impl From<Program> for ProgramBuilder {
    fn from(program: Program) -> Self {
        Self { program }
    }
}

impl ProgramBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn push(&mut self, relation: Relation) -> RelId {
        let id = RelId(self.program.relations.len() as u32);
        self.program.relations.push(relation);
        id
    }

    /// Declares a constant fact base.
    pub fn facts(
        &mut self,
        name: &str,
        cols: &[(&str, ColumnType)],
        tuples: impl IntoIterator<Item = Tuple>,
    ) -> RelId {
        self.push(Relation {
            name: name.to_string(),
            columns: columns(cols),
            kind: RelationKind::Facts(tuples.into_iter().collect()),
        })
    }

    /// Declares a relation of another package, read as an input fact base.
    pub fn import(&mut self, name: &str, cols: &[(&str, ColumnType)]) -> RelId {
        self.push(Relation {
            name: name.to_string(),
            columns: columns(cols),
            kind: RelationKind::Import,
        })
    }

    /// Declares a rule set with no clauses yet.
    pub fn rules(&mut self, name: &str, cols: &[(&str, ColumnType)]) -> RelId {
        self.push(Relation {
            name: name.to_string(),
            columns: columns(cols),
            kind: RelationKind::Rules(Rules::default()),
        })
    }

    /// Appends a relation parameter to the rule set `owner`.
    ///
    /// # Panics
    /// When `owner` is not a rule set.
    pub fn param(&mut self, owner: RelId, name: &str, cols: &[(&str, ColumnType)]) -> RelId {
        let id = self.push(Relation {
            name: name.to_string(),
            columns: columns(cols),
            kind: RelationKind::Param { owner },
        });
        match &mut self.program.relations[owner.index()].kind {
            RelationKind::Rules(rules) => rules.params.push(id),
            _ => panic!("relation parameter owner must be a rule set"),
        }
        id
    }

    pub fn function(&mut self, name: &str, params: &[ColumnType], result: ColumnType) -> FunId {
        self.push_function(name, params, result, false)
    }

    /// A function returning `opt[result]`.
    pub fn optional_function(
        &mut self,
        name: &str,
        params: &[ColumnType],
        result: ColumnType,
    ) -> FunId {
        self.push_function(name, params, result, true)
    }

    fn push_function(
        &mut self,
        name: &str,
        params: &[ColumnType],
        result: ColumnType,
        optional: bool,
    ) -> FunId {
        let id = FunId(self.program.functions.len() as u32);
        self.program.functions.push(FunctionSig {
            name: name.to_string(),
            params: params.to_vec(),
            result,
            optional,
        });
        id
    }

    /// Starts a clause of `relation`, with one head variable per column.
    pub fn clause(&self, relation: RelId) -> ClauseBuilder {
        let vars = self
            .program
            .relation(relation)
            .columns
            .iter()
            .map(|column| Var {
                name: Some(column.name.clone()),
                ty: column.ty,
            })
            .collect();
        ClauseBuilder {
            relation,
            results: self
                .program
                .functions
                .iter()
                .map(|function| function.result)
                .collect(),
            clause: Clause {
                label: None,
                vars,
                body: Vec::new(),
            },
        }
    }

    /// Appends a finished clause to its rule set.
    ///
    /// # Panics
    /// When the clause's relation is not a rule set.
    pub fn add(&mut self, clause: ClauseBuilder) {
        match &mut self.program.relations[clause.relation.index()].kind {
            RelationKind::Rules(rules) => rules.clauses.push(clause.clause),
            _ => panic!("clauses belong to rule sets"),
        }
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn finish(self) -> Program {
        self.program
    }
}

/// One clause under construction. Head variables exist from the start.
#[derive(Debug, Clone)]
pub struct ClauseBuilder {
    relation: RelId,
    results: Vec<ColumnType>,
    clause: Clause,
}

impl ClauseBuilder {
    pub fn label(mut self, label: &str) -> Self {
        self.clause.label = Some(label.to_string());
        self
    }

    /// The head variable for `column`.
    pub fn head(&self, column: usize) -> VarId {
        VarId(column as u32)
    }

    /// The first `N` head variables.
    pub fn heads<const N: usize>(&self) -> [VarId; N] {
        std::array::from_fn(|column| VarId(column as u32))
    }

    /// Declares `exi name: ty`.
    pub fn exi(&mut self, name: &str, ty: ColumnType) -> VarId {
        let id = VarId(self.clause.vars.len() as u32);
        self.clause.vars.push(Var {
            name: Some(name.to_string()),
            ty,
        });
        id
    }

    pub fn goal<T: Into<Term>>(&mut self, relation: RelId, args: impl IntoIterator<Item = T>) {
        self.goal_with(relation, &[], args);
    }

    /// A goal on a rule set that takes relation arguments.
    pub fn goal_with<T: Into<Term>>(
        &mut self,
        relation: RelId,
        rel_args: &[RelId],
        args: impl IntoIterator<Item = T>,
    ) {
        self.clause.body.push(Literal::Goal(Goal {
            relation,
            rel_args: rel_args.to_vec(),
            args: args.into_iter().map(Into::into).collect(),
        }));
    }

    /// `not relation(args)`.
    pub fn absent<T: Into<Term>>(&mut self, relation: RelId, args: impl IntoIterator<Item = T>) {
        self.absent_with(relation, &[], args);
    }

    pub fn absent_with<T: Into<Term>>(
        &mut self,
        relation: RelId,
        rel_args: &[RelId],
        args: impl IntoIterator<Item = T>,
    ) {
        self.clause.body.push(Literal::Not(Goal {
            relation,
            rel_args: rel_args.to_vec(),
            args: args.into_iter().map(Into::into).collect(),
        }));
    }

    pub fn compare(&mut self, op: CmpOp, lhs: Expr, rhs: Expr) {
        self.clause
            .body
            .push(Literal::Compare(Compare { op, lhs, rhs }));
    }

    /// `lhs op rhs`, typed by the first operand whose integer type is known
    /// (`int` when neither is).
    pub fn arith(&self, op: ArithOp, lhs: Expr, rhs: Expr) -> Expr {
        let ty = self
            .int_type(&lhs)
            .or_else(|| self.int_type(&rhs))
            .unwrap_or(IntType::I64);
        Expr::arith(op, ty, lhs, rhs)
    }

    fn int_type(&self, expr: &Expr) -> Option<IntType> {
        let ty = match expr {
            Expr::Var(var) => self.clause.vars.get(var.index())?.ty,
            Expr::Const(_) => return None,
            Expr::Neg { ty, .. } | Expr::Arith { ty, .. } => return Some(*ty),
            Expr::Call { function, .. } => *self.results.get(function.index())?,
        };
        match ty {
            ColumnType::Int(int) => Some(int),
            _ => None,
        }
    }

    pub fn finish(self) -> (RelId, Clause) {
        (self.relation, self.clause)
    }
}
