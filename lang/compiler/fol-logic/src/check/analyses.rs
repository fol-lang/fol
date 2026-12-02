//! Safety (Q1001), parameter fixity (Q1004), and value invention (Q1003).

use super::binding::analyze;
use super::graph::Graph;
use crate::error::{
    CheckError, ClauseRef, FixityViolation, InventionSite, LiteralRef, ParamChanged, UnsafeSite,
    UnsafeVariable, ValueInvention,
};
use crate::ir::{Literal, Program, RelId, RelationKind, Term, VarId};
use crate::render;

fn rule_sets(program: &Program) -> impl Iterator<Item = (RelId, &crate::ir::Rules)> {
    program
        .relations
        .iter()
        .enumerate()
        .filter_map(|(index, relation)| match &relation.kind {
            RelationKind::Rules(rules) => Some((RelId(index as u32), rules)),
            _ => None,
        })
}

/// Q1001. Returns the clauses that have an unsafe variable.
pub(crate) fn safety(program: &Program, errors: &mut Vec<CheckError>) -> Vec<ClauseRef> {
    let mut unsafe_clauses = Vec::new();
    for (id, rules) in rule_sets(program) {
        let relation = program.relation(id);
        for (index, clause) in rules.clauses.iter().enumerate() {
            let binding = analyze(clause, |_| true);
            let mut reported = vec![false; clause.vars.len()];
            let mut report = |var: VarId, site: UnsafeSite, site_text: String| {
                if binding.bound[var.index()] || reported[var.index()] {
                    return;
                }
                reported[var.index()] = true;
                errors.push(CheckError::Unsafe(UnsafeVariable {
                    at: ClauseRef {
                        relation: id,
                        clause: index,
                    },
                    relation_name: relation.name.clone(),
                    variable: var,
                    variable_name: render::var(clause, var),
                    site,
                    site_text,
                }));
            };
            for column in 0..relation.arity() {
                report(
                    VarId(column as u32),
                    UnsafeSite::Head,
                    render::head(program, id),
                );
            }
            for (literal_index, literal) in clause.body.iter().enumerate() {
                if matches!(literal, Literal::Goal(_)) {
                    continue;
                }
                let text = render::literal(program, clause, literal);
                for var in literal.vars() {
                    report(var, UnsafeSite::Literal(literal_index), text.clone());
                }
            }
            for var in relation.arity()..clause.vars.len() {
                let declared = &clause.vars[var];
                let text = format!(
                    "{}: {}",
                    render::var(clause, VarId(var as u32)),
                    declared.ty
                );
                report(VarId(var as u32), UnsafeSite::Binder, text);
            }
            if reported.iter().any(|flag| *flag) {
                unsafe_clauses.push(ClauseRef {
                    relation: id,
                    clause: index,
                });
            }
        }
    }
    unsafe_clauses
}

/// Q1004: inside a recursive component, every recursive goal passes the
/// caller's own relation parameters unchanged, and no relation argument
/// depends on the caller's component.
pub(crate) fn fixity(program: &Program, graph: &Graph, errors: &mut Vec<CheckError>) {
    for (id, rules) in rule_sets(program) {
        for (clause_index, clause) in rules.clauses.iter().enumerate() {
            for (literal_index, literal) in clause.body.iter().enumerate() {
                let Some(goal) = literal.goal() else {
                    continue;
                };
                let callee = program.relation(goal.relation);
                let recursive = graph.same_component(id, goal.relation) && graph.is_recursive(id);
                for (slot, arg) in goal.rel_args.iter().enumerate() {
                    let violation = if recursive {
                        let expected = rules.params.get(slot).copied();
                        (expected != Some(*arg)).then_some(FixityViolation::Changed { expected })
                    } else {
                        graph
                            .same_component(id, *arg)
                            .then_some(FixityViolation::FromComponent)
                    };
                    let Some(violation) = violation else {
                        continue;
                    };
                    let expected_name = match violation {
                        FixityViolation::Changed {
                            expected: Some(expected),
                        } => Some(program.relation(expected).name.clone()),
                        _ => None,
                    };
                    errors.push(CheckError::ParamChanged(ParamChanged {
                        at: LiteralRef {
                            relation: id,
                            clause: clause_index,
                            literal: literal_index,
                        },
                        relation_name: program.relation(id).name.clone(),
                        callee: goal.relation,
                        callee_name: callee.name.clone(),
                        slot,
                        slot_name: program.relation(callee.params()[slot]).name.clone(),
                        found: *arg,
                        found_name: program.relation(*arg).name.clone(),
                        expected_name,
                        violation,
                        goal_text: render::literal(program, clause, literal),
                    }));
                }
            }
        }
    }
}

/// Q1003: in a clause with a recursive goal, a computed value may not be a
/// head column, nor an argument of a recursive goal. Recursive goals do not
/// count as binders for the goal-argument rule, so `j == k + 1 and r(j)` is
/// caught the same way `r(k + 1)` is.
pub(crate) fn invention(
    program: &Program,
    graph: &Graph,
    skip: &[ClauseRef],
    errors: &mut Vec<CheckError>,
) {
    for (id, rules) in rule_sets(program) {
        if !graph.is_recursive(id) {
            continue;
        }
        let component = &graph.components[graph.component[id.index()]];
        let relation = program.relation(id);
        for (index, clause) in rules.clauses.iter().enumerate() {
            let at = ClauseRef {
                relation: id,
                clause: index,
            };
            let in_component = |relation: RelId| graph.same_component(id, relation);
            let recursive_goals: Vec<usize> = clause
                .body
                .iter()
                .enumerate()
                .filter_map(|(literal_index, literal)| match literal {
                    Literal::Goal(goal) if in_component(goal.relation) => Some(literal_index),
                    _ => None,
                })
                .collect();
            if recursive_goals.is_empty() || skip.contains(&at) {
                continue;
            }
            let mut found: Vec<(VarId, usize, InventionSite, String)> = Vec::new();

            let full = analyze(clause, |_| true);
            for (column, computed) in full.computed.iter().enumerate().take(relation.arity()) {
                if *computed {
                    let (by, _) =
                        full.assigned_by[column].expect("computed variables are assigned");
                    found.push((
                        VarId(column as u32),
                        by,
                        InventionSite::Head,
                        render::head(program, id),
                    ));
                }
            }

            let outside = analyze(clause, |goal| !in_component(goal.relation));
            for literal_index in &recursive_goals {
                let Literal::Goal(goal) = &clause.body[*literal_index] else {
                    continue;
                };
                for arg in &goal.args {
                    let Term::Var(var) = arg else {
                        continue;
                    };
                    if outside.computed[var.index()] {
                        let (by, _) = outside.assigned_by[var.index()]
                            .expect("computed variables are assigned");
                        found.push((
                            *var,
                            by,
                            InventionSite::Goal(*literal_index),
                            render::literal(program, clause, &clause.body[*literal_index]),
                        ));
                    }
                }
            }

            found.dedup_by(|a, b| a.0 == b.0 && a.2 == b.2);
            for (var, by, reaches, reaches_text) in found {
                errors.push(CheckError::ValueInvention(ValueInvention {
                    at,
                    relation_name: relation.name.clone(),
                    variable: var,
                    variable_name: render::var(clause, var),
                    computed_by: by,
                    computed_text: render::literal(program, clause, &clause.body[by]),
                    reaches,
                    reaches_text,
                    component: component.clone(),
                    component_names: component
                        .iter()
                        .map(|member| program.relation(*member).name.clone())
                        .collect(),
                }));
            }
        }
    }
}
