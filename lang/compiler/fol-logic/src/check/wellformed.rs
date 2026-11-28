//! Structure, ids, types, and goal arity (Q1005).

use crate::error::{ArityKind, ArityMismatch, CheckError, LiteralRef, Malformed};
use crate::ir::{
    Clause, ColumnType, Compare, Expr, Goal, Literal, Program, RelId, Relation, RelationKind,
    Rules, Term, Value,
};
use crate::plan::MAX_ARITY;
use crate::render;

struct Sink<'p> {
    program: &'p Program,
    errors: Vec<CheckError>,
}

impl Sink<'_> {
    fn malformed(
        &mut self,
        relation: Option<RelId>,
        clause: Option<usize>,
        literal: Option<usize>,
        message: String,
    ) {
        let prefix = match relation.and_then(|id| self.program.relations.get(id.index())) {
            Some(rel) => match clause {
                Some(clause) => format!("`{}` clause {clause}: ", rel.name),
                None => format!("`{}`: ", rel.name),
            },
            None => String::new(),
        };
        self.errors.push(CheckError::Malformed(Malformed {
            relation,
            clause,
            literal,
            message: format!("{prefix}{message}"),
        }));
    }
}

pub(crate) fn check(program: &Program) -> Vec<CheckError> {
    let mut sink = Sink {
        program,
        errors: Vec::new(),
    };
    for (index, relation) in program.relations.iter().enumerate() {
        let id = RelId(index as u32);
        if relation.arity() > MAX_ARITY {
            sink.malformed(
                Some(id),
                None,
                None,
                format!(
                    "{} columns exceed the limit of {MAX_ARITY}",
                    relation.arity()
                ),
            );
            continue;
        }
        match &relation.kind {
            RelationKind::Facts(tuples) => check_facts(&mut sink, id, relation, tuples),
            RelationKind::Import => {}
            RelationKind::Param { owner } => check_param(&mut sink, id, *owner),
            RelationKind::Rules(rules) => {
                check_params(&mut sink, id, rules);
                for (index, clause) in rules.clauses.iter().enumerate() {
                    check_clause(&mut sink, id, relation, rules, index, clause);
                }
            }
        }
    }
    sink.errors
}

fn check_facts(sink: &mut Sink, id: RelId, relation: &Relation, tuples: &[Vec<Value>]) {
    for (index, tuple) in tuples.iter().enumerate() {
        if tuple.len() != relation.arity() {
            sink.malformed(
                Some(id),
                None,
                None,
                format!(
                    "fact {index} has {} values for {} columns",
                    tuple.len(),
                    relation.arity()
                ),
            );
            continue;
        }
        for (column, value) in relation.columns.iter().zip(tuple) {
            if !column.ty.admits(value) {
                sink.malformed(
                    Some(id),
                    None,
                    None,
                    format!(
                        "fact {index} holds {value} in column `{}: {}`",
                        column.name, column.ty
                    ),
                );
            }
        }
    }
}

fn check_param(sink: &mut Sink, id: RelId, owner: RelId) {
    let owned = sink
        .program
        .relations
        .get(owner.index())
        .and_then(Relation::rules)
        .is_some_and(|rules| rules.params.iter().filter(|param| **param == id).count() == 1);
    if !owned {
        sink.malformed(
            Some(id),
            None,
            None,
            "is a relation parameter its owner does not list exactly once".to_string(),
        );
    }
}

fn check_params(sink: &mut Sink, id: RelId, rules: &Rules) {
    for (slot, param) in rules.params.iter().enumerate() {
        let valid =
            sink.program.relations.get(param.index()).is_some_and(
                |rel| matches!(rel.kind, RelationKind::Param { owner } if owner == id),
            );
        if !valid {
            sink.malformed(
                Some(id),
                None,
                None,
                format!("relation parameter {slot} is not a parameter owned by this rule set"),
            );
        }
    }
}

fn check_clause(
    sink: &mut Sink,
    id: RelId,
    relation: &Relation,
    rules: &Rules,
    index: usize,
    clause: &Clause,
) {
    if clause.vars.len() < relation.arity() {
        sink.malformed(
            Some(id),
            Some(index),
            None,
            format!(
                "declares {} variables, fewer than its {} head columns",
                clause.vars.len(),
                relation.arity()
            ),
        );
        return;
    }
    for (column, var) in relation.columns.iter().zip(&clause.vars) {
        if column.ty != var.ty {
            sink.malformed(
                Some(id),
                Some(index),
                None,
                format!(
                    "head variable for column `{}: {}` has type {}",
                    column.name, column.ty, var.ty
                ),
            );
        }
    }
    for (literal_index, literal) in clause.body.iter().enumerate() {
        let at = LiteralRef {
            relation: id,
            clause: index,
            literal: literal_index,
        };
        match literal {
            Literal::Goal(goal) | Literal::Not(goal) => check_goal(sink, at, rules, clause, goal),
            Literal::Compare(compare) => check_compare(sink, at, clause, compare),
        }
    }
}

fn check_goal(sink: &mut Sink, at: LiteralRef, rules: &Rules, clause: &Clause, goal: &Goal) {
    let program = sink.program;
    let here = (Some(at.relation), Some(at.clause), Some(at.literal));
    let Some(callee) = program.relations.get(goal.relation.index()) else {
        sink.malformed(
            here.0,
            here.1,
            here.2,
            format!("goal on unknown relation {}", goal.relation.0),
        );
        return;
    };
    let text = render::goal(program, clause, goal);
    if matches!(callee.kind, RelationKind::Param { .. }) && !rules.params.contains(&goal.relation) {
        sink.malformed(
            here.0,
            here.1,
            here.2,
            format!("`{text}` reads a relation parameter of another rule set"),
        );
    }
    let slots = callee.params();
    if goal.rel_args.len() != slots.len() {
        sink.errors.push(CheckError::Arity(arity(
            program,
            at,
            goal,
            &text,
            ArityKind::Params,
        )));
    } else {
        for (slot, (arg, param)) in goal.rel_args.iter().zip(slots).enumerate() {
            check_rel_arg(sink, at, rules, &text, slot, *arg, *param);
        }
    }
    if goal.args.len() != callee.arity() {
        sink.errors.push(CheckError::Arity(arity(
            program,
            at,
            goal,
            &text,
            ArityKind::Columns,
        )));
        return;
    }
    for (column, arg) in callee.columns.iter().zip(&goal.args) {
        let fits = match arg {
            Term::Var(var) => match clause.vars.get(var.index()) {
                Some(declared) => declared.ty == column.ty,
                None => {
                    sink.malformed(
                        here.0,
                        here.1,
                        here.2,
                        format!("`{text}` uses unknown variable {}", var.0),
                    );
                    continue;
                }
            },
            Term::Const(value) => column.ty.admits(value),
            Term::Wildcard => true,
        };
        if !fits {
            sink.malformed(
                here.0,
                here.1,
                here.2,
                format!(
                    "`{text}` passes `{}` for column `{}: {}`",
                    render::term(clause, arg),
                    column.name,
                    column.ty
                ),
            );
        }
    }
}

fn arity(
    program: &Program,
    at: LiteralRef,
    goal: &Goal,
    text: &str,
    kind: ArityKind,
) -> ArityMismatch {
    let callee = program.relation(goal.relation);
    let (expected, found) = match kind {
        ArityKind::Columns => (callee.arity(), goal.args.len()),
        ArityKind::Params => (callee.params().len(), goal.rel_args.len()),
    };
    ArityMismatch {
        at,
        relation_name: program.relation(at.relation).name.clone(),
        callee: goal.relation,
        callee_name: callee.name.clone(),
        kind,
        expected,
        found,
        goal_text: text.to_string(),
    }
}

fn check_rel_arg(
    sink: &mut Sink,
    at: LiteralRef,
    rules: &Rules,
    text: &str,
    slot: usize,
    arg: RelId,
    param: RelId,
) {
    let program = sink.program;
    let here = (Some(at.relation), Some(at.clause), Some(at.literal));
    let Some(passed) = program.relations.get(arg.index()) else {
        sink.malformed(
            here.0,
            here.1,
            here.2,
            format!("`{text}` passes unknown relation {}", arg.0),
        );
        return;
    };
    match &passed.kind {
        RelationKind::Param { .. } if !rules.params.contains(&arg) => sink.malformed(
            here.0,
            here.1,
            here.2,
            format!("`{text}` passes a relation parameter of another rule set"),
        ),
        RelationKind::Rules(inner) if !inner.params.is_empty() => sink.malformed(
            here.0,
            here.1,
            here.2,
            format!(
                "`{text}` passes `{}`, which takes relation parameters of its own",
                passed.name
            ),
        ),
        _ => {}
    }
    let Some(slot_relation) = program.relations.get(param.index()) else {
        return;
    };
    if passed.column_types() != slot_relation.column_types() {
        sink.malformed(
            here.0,
            here.1,
            here.2,
            format!(
                "`{text}` passes `{}` for parameter {slot} `{}` with different column types",
                passed.name, slot_relation.name
            ),
        );
    }
}

/// An expression's type; an integer literal fits any integer type it is in
/// range for.
#[derive(Debug, Clone, Copy)]
enum Ty {
    Known(ColumnType),
    IntLiteral(i128),
}

fn expect(found: Ty, want: ColumnType) -> Result<(), String> {
    match (found, want) {
        (Ty::Known(ty), want) if ty == want => Ok(()),
        (Ty::IntLiteral(value), ColumnType::Int(int)) if int.contains(value) => Ok(()),
        (Ty::IntLiteral(value), want) => Err(format!("{value} does not fit {want}")),
        (Ty::Known(ty), want) => Err(format!("expected {want}, found {ty}")),
    }
}

fn type_of(program: &Program, clause: &Clause, expr: &Expr) -> Result<Ty, String> {
    match expr {
        Expr::Var(var) => clause
            .vars
            .get(var.index())
            .map(|declared| Ty::Known(declared.ty))
            .ok_or_else(|| format!("unknown variable {}", var.0)),
        Expr::Const(Value::Int(value)) => Ok(Ty::IntLiteral(*value)),
        Expr::Const(Value::Bol(_)) => Ok(Ty::Known(ColumnType::Bol)),
        Expr::Const(Value::Chr(_)) => Ok(Ty::Known(ColumnType::Chr)),
        Expr::Const(Value::Str(_)) => Ok(Ty::Known(ColumnType::Str)),
        Expr::Neg { ty, operand } => {
            expect(type_of(program, clause, operand)?, ColumnType::Int(*ty))?;
            Ok(Ty::Known(ColumnType::Int(*ty)))
        }
        Expr::Arith { ty, lhs, rhs, .. } => {
            expect(type_of(program, clause, lhs)?, ColumnType::Int(*ty))?;
            expect(type_of(program, clause, rhs)?, ColumnType::Int(*ty))?;
            Ok(Ty::Known(ColumnType::Int(*ty)))
        }
        Expr::Call { function, args } => {
            let sig = program
                .functions
                .get(function.index())
                .ok_or_else(|| format!("unknown function {}", function.0))?;
            if args.len() != sig.params.len() {
                return Err(format!(
                    "`{}` takes {} arguments, {} given",
                    sig.name,
                    sig.params.len(),
                    args.len()
                ));
            }
            for (arg, param) in args.iter().zip(&sig.params) {
                expect(type_of(program, clause, arg)?, *param)?;
            }
            Ok(Ty::Known(sig.result))
        }
    }
}

fn check_compare(sink: &mut Sink, at: LiteralRef, clause: &Clause, compare: &Compare) {
    let program = sink.program;
    let sides = type_of(program, clause, &compare.lhs)
        .and_then(|lhs| type_of(program, clause, &compare.rhs).map(|rhs| (lhs, rhs)));
    let verdict = sides.and_then(|sides| match sides {
        (Ty::Known(lhs), rhs) => expect(rhs, lhs),
        (lhs, Ty::Known(rhs)) => expect(lhs, rhs),
        (Ty::IntLiteral(_), Ty::IntLiteral(_)) => Ok(()),
    });
    if let Err(problem) = verdict {
        let text = render::literal(program, clause, &Literal::Compare(compare.clone()));
        sink.malformed(
            Some(at.relation),
            Some(at.clause),
            Some(at.literal),
            format!("`{text}`: {problem}"),
        );
    }
}
