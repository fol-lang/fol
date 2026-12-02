//! Naive clause solving: nested scans over whole relations, then every
//! remaining literal resolved over the complete binding. No plan, no index.

use std::collections::BTreeSet;

use super::{Env, EvalError};
use crate::check::assignable;
use crate::ir::{Clause, Goal, Literal, Term, Tuple, Value};

/// Receives one complete binding of the clause variables.
pub(crate) type Emit<'e> = dyn FnMut(&[Option<Value>]) -> Result<(), EvalError> + 'e;

/// Calls `emit` with every binding of the clause variables that satisfies the
/// body, reading each goal's relation from `sets[literal]`.
pub(crate) fn solutions(
    env: Env,
    clause: &Clause,
    sets: &[Option<&BTreeSet<Tuple>>],
    emit: &mut Emit,
) -> Result<(), EvalError> {
    let positives: Vec<usize> = clause
        .body
        .iter()
        .enumerate()
        .filter_map(|(index, literal)| matches!(literal, Literal::Goal(_)).then_some(index))
        .collect();
    let mut bindings = vec![None; clause.vars.len()];
    descend(env, clause, sets, &positives, &mut bindings, emit)
}

fn unify(
    goal: &Goal,
    tuple: &[Value],
    bindings: &mut [Option<Value>],
    newly: &mut Vec<usize>,
) -> bool {
    for (arg, value) in goal.args.iter().zip(tuple) {
        match arg {
            Term::Const(constant) => {
                if constant != value {
                    return false;
                }
            }
            Term::Var(var) => match &bindings[var.index()] {
                Some(bound) if bound != value => return false,
                Some(_) => {}
                None => {
                    bindings[var.index()] = Some(value.clone());
                    newly.push(var.index());
                }
            },
            Term::Wildcard => {}
        }
    }
    true
}

fn descend(
    env: Env,
    clause: &Clause,
    sets: &[Option<&BTreeSet<Tuple>>],
    positives: &[usize],
    bindings: &mut Vec<Option<Value>>,
    emit: &mut Emit,
) -> Result<(), EvalError> {
    let Some((&literal, rest)) = positives.split_first() else {
        return finish(env, clause, sets, bindings, emit);
    };
    let Literal::Goal(goal) = &clause.body[literal] else {
        unreachable!("positives index goals");
    };
    let set = sets[literal].expect("every goal has a relation");
    let mut newly = Vec::new();
    for tuple in set {
        if unify(goal, tuple, bindings, &mut newly) {
            descend(env, clause, sets, rest, bindings, emit)?;
        }
        for var in newly.drain(..) {
            bindings[var] = None;
        }
    }
    Ok(())
}

fn finish(
    env: Env,
    clause: &Clause,
    sets: &[Option<&BTreeSet<Tuple>>],
    bindings: &[Option<Value>],
    emit: &mut Emit,
) -> Result<(), EvalError> {
    let mut bindings = bindings.to_vec();
    let mut done: Vec<bool> = clause
        .body
        .iter()
        .map(|literal| matches!(literal, Literal::Goal(_)))
        .collect();
    loop {
        let mut progress = false;
        for (index, literal) in clause.body.iter().enumerate() {
            if done[index] {
                continue;
            }
            let ready = literal
                .vars()
                .iter()
                .all(|var| bindings[var.index()].is_some());
            match literal {
                Literal::Goal(_) => continue,
                Literal::Compare(compare) if ready => {
                    if !env.compare(compare, &bindings)? {
                        return Ok(());
                    }
                }
                Literal::Compare(compare) => {
                    let bound: Vec<bool> = bindings.iter().map(Option::is_some).collect();
                    let Some((var, side)) = assignable(compare, &bound) else {
                        continue;
                    };
                    match env.eval(side.source(compare), &bindings)? {
                        Some(value) => bindings[var.index()] = Some(value),
                        None => return Ok(()),
                    }
                }
                Literal::Not(goal) if ready => {
                    let set = sets[index].expect("every goal has a relation");
                    let mut scratch = bindings.clone();
                    let mut newly = Vec::new();
                    let found = set.iter().any(|tuple| {
                        let hit = unify(goal, tuple, &mut scratch, &mut newly);
                        for var in newly.drain(..) {
                            scratch[var] = None;
                        }
                        hit
                    });
                    if found {
                        return Ok(());
                    }
                }
                Literal::Not(_) => continue,
            }
            done[index] = true;
            progress = true;
        }
        if !progress {
            break;
        }
    }
    debug_assert!(done.iter().all(|flag| *flag), "checked clauses are safe");
    if done.iter().all(|flag| *flag) {
        emit(&bindings)?;
    }
    Ok(())
}
