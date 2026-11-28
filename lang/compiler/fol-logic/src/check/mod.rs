//! The checker: validates a [`Program`] and produces the stratified
//! [`CheckedProgram`].

mod analyses;
pub(crate) mod binding;
mod graph;
mod wellformed;

use crate::error::CheckErrors;
use crate::ir::{Goal, Literal, Program, RelId, RelationKind, Term, Var, VarId};
use crate::plan::{plan_clause, ClausePlan};

pub use binding::{assignable, Side};

/// A strongly connected component of rule sets: the unit the engines iterate
/// to a fixpoint and the proof bridge reads as one (mutual) inductive block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Component {
    pub relations: Vec<RelId>,
    /// More than one member, or a member with a goal on itself.
    pub recursive: bool,
    /// The minimal stratum: negation only reads strictly lower strata.
    pub stratum: usize,
}

/// A program that passed every analysis. Positive-goal `_` arguments are
/// replaced by anonymous clause variables, so every clause variable is bound
/// by a solution and a derivation records a value for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedProgram {
    program: Program,
    components: Vec<Component>,
    component_of: Vec<Option<usize>>,
}

impl CheckedProgram {
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Components of rule sets, each after every component it depends on.
    pub fn components(&self) -> &[Component] {
        &self.components
    }

    pub fn component_index(&self, relation: RelId) -> Option<usize> {
        self.component_of.get(relation.index()).copied().flatten()
    }

    pub fn component(&self, relation: RelId) -> Option<&Component> {
        self.component_index(relation)
            .map(|index| &self.components[index])
    }

    /// The stratum of a rule set; facts and parameters are stratum 0.
    pub fn stratum(&self, relation: RelId) -> usize {
        self.component(relation)
            .map_or(0, |component| component.stratum)
    }

    /// Whether a goal inside a clause of `relation` is recursive: its relation
    /// is in the same recursive component.
    pub fn is_recursive_goal(&self, relation: RelId, goal: &Goal) -> bool {
        match (
            self.component_index(relation),
            self.component_index(goal.relation),
        ) {
            (Some(own), Some(other)) => own == other && self.components[own].recursive,
            _ => false,
        }
    }

    /// The body indices of the recursive positive goals of a clause.
    pub fn recursive_goals(&self, relation: RelId, clause: usize) -> Vec<usize> {
        let Some(rules) = self.program.relation(relation).rules() else {
            return Vec::new();
        };
        rules.clauses[clause]
            .body
            .iter()
            .enumerate()
            .filter_map(|(index, literal)| match literal {
                Literal::Goal(goal) if self.is_recursive_goal(relation, goal) => Some(index),
                _ => None,
            })
            .collect()
    }

    /// The plan for a clause: `delta` names the recursive goal that reads
    /// only last round's new tuples, or `None` for a full evaluation.
    pub fn plan(&self, relation: RelId, clause: usize, delta: Option<usize>) -> ClausePlan {
        plan_clause(
            &self.program,
            relation,
            clause,
            &self.recursive_goals(relation, clause),
            delta,
        )
    }
}

/// Runs every analysis. On success the result is what the engines and the
/// proof bridge consume; on failure every error found is returned.
pub fn check(program: &Program) -> Result<CheckedProgram, CheckErrors> {
    let errors = wellformed::check(program);
    if !errors.is_empty() {
        return Err(CheckErrors(errors));
    }
    let program = normalize(program);
    let graph = graph::Graph::build(&program);
    let mut errors = Vec::new();
    let unsafe_clauses = analyses::safety(&program, &mut errors);
    graph.negation_cycles(&program, &mut errors);
    analyses::fixity(&program, &graph, &mut errors);
    analyses::invention(&program, &graph, &unsafe_clauses, &mut errors);
    if !errors.is_empty() {
        return Err(CheckErrors(errors));
    }

    let strata = graph.strata();
    let mut components = Vec::new();
    let mut component_of = vec![None; program.relations.len()];
    for (index, members) in graph.components.iter().enumerate() {
        let rules: Vec<RelId> = members
            .iter()
            .copied()
            .filter(|member| program.relation(*member).rules().is_some())
            .collect();
        if rules.is_empty() {
            continue;
        }
        for member in &rules {
            component_of[member.index()] = Some(components.len());
        }
        components.push(Component {
            relations: rules,
            recursive: graph.recursive[index],
            stratum: strata[index],
        });
    }
    Ok(CheckedProgram {
        program,
        components,
        component_of,
    })
}

/// Replaces each positive-goal `_` with a fresh anonymous variable.
fn normalize(program: &Program) -> Program {
    let columns: Vec<_> = program
        .relations
        .iter()
        .map(|relation| relation.column_types())
        .collect();
    let mut out = program.clone();
    for relation in &mut out.relations {
        let RelationKind::Rules(rules) = &mut relation.kind else {
            continue;
        };
        for clause in &mut rules.clauses {
            for literal in &mut clause.body {
                let Literal::Goal(goal) = literal else {
                    continue;
                };
                for (column, arg) in goal.args.iter_mut().enumerate() {
                    if *arg == Term::Wildcard {
                        *arg = Term::Var(VarId(clause.vars.len() as u32));
                        clause.vars.push(Var {
                            name: None,
                            ty: columns[goal.relation.index()][column],
                        });
                    }
                }
            }
        }
    }
    out
}
