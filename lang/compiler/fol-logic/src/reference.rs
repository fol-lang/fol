//! The reference evaluator: the oracle the semi-naive engine must agree with.
//!
//! Deliberately naive. Strata come from relaxing instance dependencies
//! rather than from components, and each stratum re-solves every clause over
//! whole relations, with no plan and no index, until nothing changes.

use std::collections::BTreeSet;

use crate::check::CheckedProgram;
use crate::eval::instances::{rules_of, InstanceGraph};
use crate::eval::solve::solutions;
use crate::eval::{Database, Env, EvalError, Functions, Inputs, Target};
use crate::ir::{Tuple, Value};

/// Evaluates `roots` and their dependencies.
pub fn evaluate(
    checked: &CheckedProgram,
    inputs: &Inputs,
    functions: &Functions,
    roots: &[Target],
) -> Result<Database, EvalError> {
    evaluate_with_fuel(checked, inputs, functions, roots, None)
}

/// [`evaluate`], stopping after `fuel` derived tuples.
pub fn evaluate_with_fuel(
    checked: &CheckedProgram,
    inputs: &Inputs,
    functions: &Functions,
    roots: &[Target],
    fuel: Option<u64>,
) -> Result<Database, EvalError> {
    let env = Env::new(checked, functions)?;
    let program = checked.program();
    let graph = InstanceGraph::build(checked, inputs, roots)?;
    let count = graph.nodes.len();
    let mut extension: Vec<BTreeSet<Tuple>> = (0..count)
        .map(|node| graph.base(program, inputs, node))
        .collect();

    let mut stratum = vec![0usize; count];
    for _ in 0..=count {
        let mut changed = false;
        for node in 0..count {
            for dep in &graph.deps[node] {
                let need = stratum[dep.node] + usize::from(dep.negative);
                if stratum[node] < need {
                    stratum[node] = need;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut spent = 0u64;
    let top = stratum.iter().copied().max().unwrap_or(0);
    for level in 0..=top {
        let members: Vec<usize> = (0..count)
            .filter(|node| stratum[*node] == level && graph.is_rules(program, *node))
            .collect();
        loop {
            let mut changed = false;
            for &node in &members {
                let (relation, rules, _) =
                    rules_of(program, &graph.nodes[node]).expect("rule-set node");
                let arity = program.relation(relation).arity();
                for (index, clause) in rules.clauses.iter().enumerate() {
                    let reads: Vec<Option<&BTreeSet<Tuple>>> = graph.goals[node][index]
                        .iter()
                        .map(|read| read.map(|read| &extension[read]))
                        .collect();
                    let mut derived: Vec<Tuple> = Vec::new();
                    solutions(env, clause, &reads, &mut |bindings: &[Option<Value>]| {
                        derived.push(bindings[..arity].iter().flatten().cloned().collect());
                        Ok(())
                    })?;
                    for tuple in derived {
                        if extension[node].insert(tuple) {
                            changed = true;
                            spent += 1;
                            if let Some(fuel) = fuel.filter(|fuel| spent > *fuel) {
                                return Err(EvalError::FuelExhausted { fuel });
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
    Ok(graph.nodes.into_iter().zip(extension).collect())
}
