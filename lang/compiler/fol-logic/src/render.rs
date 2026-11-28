//! FOL-syntax rendering of IR fragments, for diagnostics.

use crate::eval::Target;
use crate::ir::{ArithOp, Clause, Expr, Goal, Literal, Program, RelId, RelationKind, Term, VarId};

pub fn var(clause: &Clause, var: VarId) -> String {
    match clause.vars.get(var.index()) {
        Some(declared) => declared.name.clone().unwrap_or_else(|| "_".to_string()),
        None => format!("?{}", var.0),
    }
}

pub fn term(clause: &Clause, term: &Term) -> String {
    match term {
        Term::Var(id) => var(clause, *id),
        Term::Const(value) => value.to_string(),
        Term::Wildcard => "_".to_string(),
    }
}

fn relation_name(program: &Program, id: RelId) -> String {
    program
        .relations
        .get(id.index())
        .map_or_else(|| format!("?rel{}", id.0), |relation| relation.name.clone())
}

pub fn goal(program: &Program, clause: &Clause, goal: &Goal) -> String {
    let args: Vec<String> = goal
        .rel_args
        .iter()
        .map(|id| relation_name(program, *id))
        .chain(goal.args.iter().map(|arg| term(clause, arg)))
        .collect();
    format!(
        "{}({})",
        relation_name(program, goal.relation),
        args.join(", ")
    )
}

fn precedence(expr: &Expr) -> u8 {
    match expr {
        Expr::Arith {
            op: ArithOp::Add | ArithOp::Sub,
            ..
        } => 1,
        Expr::Arith { .. } => 2,
        Expr::Neg { .. } => 3,
        _ => 4,
    }
}

pub fn expr(program: &Program, clause: &Clause, expr: &Expr) -> String {
    match expr {
        Expr::Var(id) => var(clause, *id),
        Expr::Const(value) => value.to_string(),
        Expr::Neg { operand, .. } => {
            let inner = self::expr(program, clause, operand);
            if precedence(operand) < 4 {
                format!("-({inner})")
            } else {
                format!("-{inner}")
            }
        }
        Expr::Arith { op, lhs, rhs, .. } => {
            let own = precedence(expr);
            let left = self::expr(program, clause, lhs);
            let right = self::expr(program, clause, rhs);
            let left = if precedence(lhs) < own {
                format!("({left})")
            } else {
                left
            };
            let right = if precedence(rhs) <= own {
                format!("({right})")
            } else {
                right
            };
            format!("{left} {} {right}", op.symbol())
        }
        Expr::Call { function, args } => {
            let name = program
                .functions
                .get(function.index())
                .map_or_else(|| format!("?fun{}", function.0), |sig| sig.name.clone());
            let args: Vec<String> = args
                .iter()
                .map(|arg| self::expr(program, clause, arg))
                .collect();
            format!("{name}({})", args.join(", "))
        }
    }
}

pub fn literal(program: &Program, clause: &Clause, literal: &Literal) -> String {
    match literal {
        Literal::Goal(g) => goal(program, clause, g),
        Literal::Not(g) => format!("not {}", goal(program, clause, g)),
        Literal::Compare(compare) => format!(
            "{} {} {}",
            expr(program, clause, &compare.lhs),
            compare.op.symbol(),
            expr(program, clause, &compare.rhs)
        ),
    }
}

/// `name(col, ...)` with relation parameters first.
pub fn head(program: &Program, id: RelId) -> String {
    let Some(relation) = program.relations.get(id.index()) else {
        return relation_name(program, id);
    };
    let args: Vec<String> = relation
        .params()
        .iter()
        .map(|param| relation_name(program, *param))
        .chain(relation.columns.iter().map(|column| column.name.clone()))
        .collect();
    format!("{}({})", relation.name, args.join(", "))
}

/// The clause as written in a `log` body, without the trailing `;`.
pub fn clause(program: &Program, id: RelId, clause: &Clause) -> String {
    let arity = program
        .relations
        .get(id.index())
        .map_or(0, |relation| relation.arity());
    let binders: Vec<String> = clause
        .vars
        .iter()
        .skip(arity)
        .filter_map(|declared| {
            declared
                .name
                .as_ref()
                .map(|name| format!("{name}: {}", declared.ty))
        })
        .collect();
    let body: Vec<String> = clause
        .body
        .iter()
        .map(|lit| literal(program, clause, lit))
        .collect();
    let mut out = String::new();
    if let Some(label) = &clause.label {
        out.push_str(label);
        out.push_str(" => ");
    }
    if !binders.is_empty() {
        out.push_str("exi ");
        out.push_str(&binders.join(", "));
        out.push_str(", ");
    }
    if body.is_empty() {
        out.push_str("true");
    } else {
        out.push_str(&body.join(" and "));
    }
    out
}

/// Every relation as FOL-like source: fact bases as literals, rule sets as
/// clause lists.
pub fn program(program: &Program) -> String {
    let mut out = String::new();
    for (index, relation) in program.relations.iter().enumerate() {
        let id = RelId(index as u32);
        let columns: Vec<String> = relation
            .columns
            .iter()
            .map(|column| format!("{}: {}", column.name, column.ty))
            .collect();
        match &relation.kind {
            RelationKind::Facts(tuples) => {
                let rows: Vec<String> = tuples
                    .iter()
                    .map(|tuple| {
                        let values: Vec<String> = tuple.iter().map(ToString::to_string).collect();
                        format!("{{ {} }}", values.join(", "))
                    })
                    .collect();
                out.push_str(&format!(
                    "con {}: rel[{}] = {{ {} }};\n",
                    relation.name,
                    columns.join(", "),
                    rows.join(", ")
                ));
            }
            RelationKind::Param { .. } => {}
            RelationKind::Import => {
                out.push_str(&format!(
                    "con {}: rel[{}] = <imported>;\n",
                    relation.name,
                    columns.join(", ")
                ));
            }
            RelationKind::Rules(rules) => {
                let params: Vec<String> = rules
                    .params
                    .iter()
                    .map(|param| {
                        let types: Vec<&str> = program
                            .relation(*param)
                            .columns
                            .iter()
                            .map(|column| column.ty.spelling())
                            .collect();
                        format!(
                            "{}: rel[{}]; ",
                            program.relation(*param).name,
                            types.join(", ")
                        )
                    })
                    .collect();
                out.push_str(&format!(
                    "log {}({}{}) = {{\n",
                    relation.name,
                    params.concat(),
                    columns.join(", ")
                ));
                for rule in &rules.clauses {
                    out.push_str(&format!("    {};\n", clause(program, id, rule)));
                }
                out.push_str("};\n");
            }
        }
    }
    out
}

/// `name`, or `name[param = target, ...]` for an instantiated rule set.
pub fn target(program: &Program, target: &Target) -> String {
    match target {
        Target::Input(index) => format!("input#{index}"),
        Target::Rel { relation, params } => {
            let name = relation_name(program, *relation);
            if params.is_empty() {
                return name;
            }
            let slots = program
                .relations
                .get(relation.index())
                .map(|rel| rel.params().to_vec())
                .unwrap_or_default();
            let bound: Vec<String> = params
                .iter()
                .enumerate()
                .map(|(slot, bound)| {
                    let slot_name = slots
                        .get(slot)
                        .map_or_else(|| format!("#{slot}"), |id| relation_name(program, *id));
                    format!("{slot_name} = {}", self::target(program, bound))
                })
                .collect();
            format!("{name}[{}]", bound.join(", "))
        }
    }
}
