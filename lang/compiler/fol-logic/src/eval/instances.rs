//! The instance graph: every concrete relation an evaluation reaches, with
//! relation parameters substituted.

use std::collections::{BTreeMap, BTreeSet};

use super::{target_columns, EvalError, Inputs, Target};
use crate::check::CheckedProgram;
use crate::ir::{Goal, Literal, Program, RelId, RelationKind, Rules, Tuple};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Dep {
    pub node: usize,
    pub negative: bool,
}

pub(crate) struct InstanceGraph {
    pub nodes: Vec<Target>,
    pub index: BTreeMap<Target, usize>,
    pub deps: Vec<Vec<Dep>>,
    /// For a rule-set node: per clause, per body literal, the node its goal
    /// reads (`None` for comparisons).
    pub goals: Vec<Vec<Vec<Option<usize>>>>,
}

/// The concrete relation a relation reference names inside an instance of
/// `rules` whose parameters are bound to `params`.
pub(crate) fn resolve(
    program: &Program,
    rules: &Rules,
    params: &[Target],
    relation: RelId,
) -> Target {
    match program.relation(relation).kind {
        RelationKind::Param { .. } => {
            let slot = rules
                .params
                .iter()
                .position(|param| *param == relation)
                .expect("checked goals read their own parameters");
            params[slot].clone()
        }
        _ => Target::rel(relation),
    }
}

/// The concrete relation a goal reads inside an instance.
pub(crate) fn goal_target(
    program: &Program,
    rules: &Rules,
    params: &[Target],
    goal: &Goal,
) -> Target {
    match program.relation(goal.relation).kind {
        RelationKind::Rules(_) => Target::with(
            goal.relation,
            goal.rel_args
                .iter()
                .map(|arg| resolve(program, rules, params, *arg))
                .collect(),
        ),
        _ => resolve(program, rules, params, goal.relation),
    }
}

/// The rule set behind a target, with its parameter bindings.
pub(crate) fn rules_of<'p>(
    program: &'p Program,
    target: &'p Target,
) -> Option<(RelId, &'p Rules, &'p [Target])> {
    match target {
        Target::Rel { relation, params } => program
            .relation(*relation)
            .rules()
            .map(|rules| (*relation, rules, params.as_slice())),
        Target::Input(_) => None,
    }
}

impl InstanceGraph {
    pub fn build(
        checked: &CheckedProgram,
        inputs: &Inputs,
        roots: &[Target],
    ) -> Result<Self, EvalError> {
        let program = checked.program();
        for (index, input) in inputs.relations.iter().enumerate() {
            for tuple in &input.tuples {
                let fits = tuple.len() == input.columns.len()
                    && input
                        .columns
                        .iter()
                        .zip(tuple)
                        .all(|(ty, value)| ty.admits(value));
                if !fits {
                    return Err(EvalError::BadInput(format!(
                        "input {index} holds {tuple:?}, outside its columns {:?}",
                        input.columns
                    )));
                }
            }
        }
        for (relation, tuples) in &inputs.imports {
            let Some(rel) = program.relations.get(relation.index()) else {
                return Err(EvalError::BadInput(format!(
                    "tuples were supplied for unknown relation {}",
                    relation.0
                )));
            };
            if rel.kind != RelationKind::Import {
                return Err(EvalError::BadInput(format!(
                    "tuples were supplied for `{}`, which is not imported",
                    rel.name
                )));
            }
            let columns = rel.column_types();
            for tuple in tuples {
                let fits = tuple.len() == columns.len()
                    && columns
                        .iter()
                        .zip(tuple)
                        .all(|(ty, value)| ty.admits(value));
                if !fits {
                    return Err(EvalError::BadInput(format!(
                        "the imported relation `{}` holds {tuple:?}, outside its columns {columns:?}",
                        rel.name
                    )));
                }
            }
        }
        let mut graph = Self {
            nodes: Vec::new(),
            index: BTreeMap::new(),
            deps: Vec::new(),
            goals: Vec::new(),
        };
        for root in roots {
            target_columns(program, inputs, root)?;
            graph.intern(root.clone());
        }
        let mut cursor = 0;
        while cursor < graph.nodes.len() {
            let target = graph.nodes[cursor].clone();
            if let Some((_, rules, params)) = rules_of(program, &target) {
                let mut clauses = Vec::with_capacity(rules.clauses.len());
                for clause in &rules.clauses {
                    let mut literals = Vec::with_capacity(clause.body.len());
                    for literal in &clause.body {
                        let (goal, negative) = match literal {
                            Literal::Goal(goal) => (goal, false),
                            Literal::Not(goal) => (goal, true),
                            Literal::Compare(_) => {
                                literals.push(None);
                                continue;
                            }
                        };
                        let node = graph.intern(goal_target(program, rules, params, goal));
                        graph.deps[cursor].push(Dep { node, negative });
                        literals.push(Some(node));
                    }
                    clauses.push(literals);
                }
                graph.goals[cursor] = clauses;
            }
            cursor += 1;
        }
        for target in &graph.nodes {
            if let Target::Rel { relation, .. } = target {
                let rel = program.relation(*relation);
                if rel.kind == RelationKind::Import && !inputs.imports.contains_key(relation) {
                    return Err(EvalError::BadInput(format!(
                        "no tuples were supplied for the imported relation `{}`",
                        rel.name
                    )));
                }
            }
        }
        Ok(graph)
    }

    fn intern(&mut self, target: Target) -> usize {
        if let Some(node) = self.index.get(&target) {
            return *node;
        }
        let node = self.nodes.len();
        self.index.insert(target.clone(), node);
        self.nodes.push(target);
        self.deps.push(Vec::new());
        self.goals.push(Vec::new());
        node
    }

    /// The literal extension of an input, a fact base, or an imported
    /// relation; empty for rule sets.
    pub fn base(&self, program: &Program, inputs: &Inputs, node: usize) -> BTreeSet<Tuple> {
        match &self.nodes[node] {
            Target::Input(index) => inputs.relations[*index].tuples.clone(),
            Target::Rel { relation, .. } => match &program.relation(*relation).kind {
                RelationKind::Facts(tuples) => tuples.iter().cloned().collect(),
                RelationKind::Import => inputs.imports.get(relation).cloned().unwrap_or_default(),
                _ => BTreeSet::new(),
            },
        }
    }

    pub fn is_rules(&self, program: &Program, node: usize) -> bool {
        rules_of(program, &self.nodes[node]).is_some()
    }

    /// `nodes` and everything they depend on, in node order.
    pub fn cone(&self, nodes: impl IntoIterator<Item = usize>) -> Vec<usize> {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack: Vec<usize> = nodes.into_iter().collect();
        while let Some(node) = stack.pop() {
            if seen[node] {
                continue;
            }
            seen[node] = true;
            stack.extend(self.deps[node].iter().map(|dep| dep.node));
        }
        (0..self.nodes.len()).filter(|node| seen[*node]).collect()
    }
}
