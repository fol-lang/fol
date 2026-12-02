//! The relation dependency graph, its components, strata, and Q1002.

use std::collections::VecDeque;

use crate::error::{CheckError, DependencyEdge, EdgeKind, LiteralRef, NegationCycle};
use crate::ir::{Literal, Program, RelId, RelationKind};
use crate::render;
use crate::scc::tarjan;

/// How a rule set reads one of its relation parameters, directly or through
/// the rule sets it passes the parameter to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SlotUse {
    Unused,
    Positive,
    Negative,
}

pub(crate) struct Graph {
    /// Outgoing edges per relation.
    pub edges: Vec<Vec<DependencyEdge>>,
    /// Component index per relation.
    pub component: Vec<usize>,
    /// Components, each after every component it depends on.
    pub components: Vec<Vec<RelId>>,
    pub recursive: Vec<bool>,
}

fn slot_uses(program: &Program) -> Vec<Vec<SlotUse>> {
    let mut uses: Vec<Vec<SlotUse>> = program
        .relations
        .iter()
        .map(|relation| vec![SlotUse::Unused; relation.params().len()])
        .collect();
    loop {
        let mut progress = false;
        for (index, relation) in program.relations.iter().enumerate() {
            let RelationKind::Rules(rules) = &relation.kind else {
                continue;
            };
            for (slot, param) in rules.params.iter().enumerate() {
                let mut strongest = uses[index][slot];
                for literal in rules.clauses.iter().flat_map(|clause| &clause.body) {
                    let (goal, negated) = match literal {
                        Literal::Goal(goal) => (goal, false),
                        Literal::Not(goal) => (goal, true),
                        Literal::Compare(_) => continue,
                    };
                    let mut found = if goal.relation == *param {
                        SlotUse::Positive
                    } else {
                        SlotUse::Unused
                    };
                    for (callee_slot, arg) in goal.rel_args.iter().enumerate() {
                        if arg == param {
                            found = found.max(uses[goal.relation.index()][callee_slot]);
                        }
                    }
                    if negated && found != SlotUse::Unused {
                        found = SlotUse::Negative;
                    }
                    strongest = strongest.max(found);
                }
                if strongest != uses[index][slot] {
                    uses[index][slot] = strongest;
                    progress = true;
                }
            }
        }
        if !progress {
            return uses;
        }
    }
}

impl Graph {
    pub fn build(program: &Program) -> Self {
        let uses = slot_uses(program);
        let mut edges: Vec<Vec<DependencyEdge>> = vec![Vec::new(); program.relations.len()];
        for (index, relation) in program.relations.iter().enumerate() {
            let RelationKind::Rules(rules) = &relation.kind else {
                continue;
            };
            let from = RelId(index as u32);
            for (clause_index, clause) in rules.clauses.iter().enumerate() {
                for (literal_index, literal) in clause.body.iter().enumerate() {
                    let (goal, negated) = match literal {
                        Literal::Goal(goal) => (goal, false),
                        Literal::Not(goal) => (goal, true),
                        Literal::Compare(_) => continue,
                    };
                    let via = LiteralRef {
                        relation: from,
                        clause: clause_index,
                        literal: literal_index,
                    };
                    edges[index].push(DependencyEdge {
                        from,
                        to: goal.relation,
                        negative: negated,
                        via,
                        kind: EdgeKind::Goal,
                    });
                    for (slot, arg) in goal.rel_args.iter().enumerate() {
                        let used = uses[goal.relation.index()][slot];
                        if used == SlotUse::Unused {
                            continue;
                        }
                        edges[index].push(DependencyEdge {
                            from,
                            to: *arg,
                            negative: negated || used == SlotUse::Negative,
                            via,
                            kind: EdgeKind::Argument {
                                callee: goal.relation,
                                slot,
                            },
                        });
                    }
                }
            }
        }
        let succ: Vec<Vec<usize>> = edges
            .iter()
            .map(|out| out.iter().map(|edge| edge.to.index()).collect())
            .collect();
        let raw = tarjan(&succ);
        let mut component = vec![0; program.relations.len()];
        for (index, members) in raw.iter().enumerate() {
            for member in members {
                component[*member] = index;
            }
        }
        let recursive = raw
            .iter()
            .map(|members| {
                members.len() > 1
                    || edges[members[0]]
                        .iter()
                        .any(|edge| edge.to.index() == members[0])
            })
            .collect();
        let components = raw
            .into_iter()
            .map(|members| members.into_iter().map(|m| RelId(m as u32)).collect())
            .collect();
        Self {
            edges,
            component,
            components,
            recursive,
        }
    }

    pub fn same_component(&self, a: RelId, b: RelId) -> bool {
        self.component[a.index()] == self.component[b.index()]
    }

    pub fn is_recursive(&self, relation: RelId) -> bool {
        self.recursive[self.component[relation.index()]]
    }

    /// The minimal stratum of each component: one more than the strongest
    /// negative dependency below it.
    pub fn strata(&self) -> Vec<usize> {
        let mut strata = vec![0; self.components.len()];
        for (index, members) in self.components.iter().enumerate() {
            let mut stratum = 0;
            for member in members {
                for edge in &self.edges[member.index()] {
                    let target = self.component[edge.to.index()];
                    if target != index {
                        stratum = stratum.max(strata[target] + usize::from(edge.negative));
                    }
                }
            }
            strata[index] = stratum;
        }
        strata
    }

    /// Q1002: every negative edge inside a component, with the cycle it
    /// closes. One error per negated literal.
    pub fn negation_cycles(&self, program: &Program, errors: &mut Vec<CheckError>) {
        let mut reported: Vec<LiteralRef> = Vec::new();
        for out in &self.edges {
            for edge in out {
                if !edge.negative
                    || !self.same_component(edge.from, edge.to)
                    || reported.contains(&edge.via)
                {
                    continue;
                }
                reported.push(edge.via);
                let mut cycle = vec![*edge];
                cycle.extend(self.path(edge.to, edge.from));
                let mut path = vec![program.relation(edge.from).name.clone()];
                path.extend(
                    cycle
                        .iter()
                        .map(|step| program.relation(step.to).name.clone()),
                );
                let clause = &program
                    .relation(edge.via.relation)
                    .rules()
                    .expect("rule set")
                    .clauses[edge.via.clause];
                errors.push(CheckError::NegationCycle(NegationCycle {
                    negation: edge.via,
                    negated_text: render::literal(program, clause, &clause.body[edge.via.literal]),
                    cycle,
                    path,
                }));
            }
        }
    }

    /// A shortest path of edges from `from` to `to` inside their component.
    fn path(&self, from: RelId, to: RelId) -> Vec<DependencyEdge> {
        if from == to {
            return Vec::new();
        }
        let component = self.component[from.index()];
        let mut parent: Vec<Option<DependencyEdge>> = vec![None; self.edges.len()];
        let mut seen = vec![false; self.edges.len()];
        seen[from.index()] = true;
        let mut queue = VecDeque::from([from]);
        while let Some(node) = queue.pop_front() {
            for edge in &self.edges[node.index()] {
                let next = edge.to.index();
                if seen[next] || self.component[next] != component {
                    continue;
                }
                seen[next] = true;
                parent[next] = Some(*edge);
                if edge.to == to {
                    let mut steps = Vec::new();
                    let mut cursor = to;
                    while let Some(step) = parent[cursor.index()] {
                        steps.push(step);
                        if step.from == from {
                            break;
                        }
                        cursor = step.from;
                    }
                    steps.reverse();
                    return steps;
                }
                queue.push_back(edge.to);
            }
        }
        Vec::new()
    }
}
