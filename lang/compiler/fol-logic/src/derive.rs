//! Derivations for derived tuples and closed-world evidence for absent ones:
//! what `evl` turns into kernel terms. Both come with checkers that read only
//! the checked program and the evidence, never the engine's state.

use std::collections::{BTreeMap, BTreeSet};

use crate::check::CheckedProgram;
use crate::eval::instances::{goal_target, rules_of};
use crate::eval::solve::solutions;
use crate::eval::{
    check_pattern, matches, target_columns, Env, EvalError, Evaluation, Functions, Inputs, Target,
};
use crate::ir::{CmpOp, Literal, RelationKind, Term, Tuple, Value};
use crate::render;

/// A derivation as a DAG: every node's premises are earlier nodes, so the
/// nodes can be elaborated in order and shared sub-derivations appear once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derivation {
    pub nodes: Vec<DerivationNode>,
    pub root: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivationNode {
    pub target: Target,
    pub tuple: Tuple,
    pub justification: Justification,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Justification {
    /// The tuple at `index` of a fact base's literal list.
    Fact { index: usize },
    /// A tuple of a caller-supplied input relation.
    Input,
    /// A tuple of an imported relation, as supplied.
    Import,
    /// Clause `clause` of the target's rule set, with a value for every
    /// clause variable and one premise per body literal, in body order.
    Clause {
        clause: usize,
        bindings: Vec<Value>,
        premises: Vec<Premise>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Premise {
    /// A positive goal, proven by the earlier node `node`.
    Goal { node: usize },
    /// A negated goal: no tuple of `target` matches `pattern` (`None` = `_`).
    /// The closed world holds `target`'s extension.
    Absent {
        target: Target,
        pattern: Vec<Option<Value>>,
    },
    /// A comparison, with both sides evaluated.
    Compare { op: CmpOp, lhs: Value, rhs: Value },
}

/// The complete extension of a set of relations closed under dependency:
/// the finite facts the elaborator's case split enumerates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClosedWorld {
    pub relations: BTreeMap<Target, Vec<Tuple>>,
}

/// The evidence for one ground query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Explanation {
    /// The tuple holds; `closed_world` covers the derivation's absent
    /// premises.
    Holds {
        derivation: Derivation,
        closed_world: ClosedWorld,
    },
    /// The tuple does not hold; `closed_world` covers the queried relation
    /// and everything it depends on.
    Absent { closed_world: ClosedWorld },
}

fn term_value(term: &Term, bindings: &[Value]) -> Value {
    match term {
        Term::Var(var) => bindings[var.index()].clone(),
        Term::Const(value) => value.clone(),
        Term::Wildcard => unreachable!("checked positive goals have no wildcards"),
    }
}

fn pattern_of(args: &[Term], bindings: &[Value]) -> Vec<Option<Value>> {
    args.iter()
        .map(|arg| match arg {
            Term::Wildcard => None,
            other => Some(term_value(other, bindings)),
        })
        .collect()
}

impl Derivation {
    pub fn root(&self) -> &DerivationNode {
        &self.nodes[self.root]
    }

    /// Every target an absent premise refers to.
    pub fn absent_targets(&self) -> BTreeSet<Target> {
        self.nodes
            .iter()
            .filter_map(|node| match &node.justification {
                Justification::Clause { premises, .. } => Some(premises),
                _ => None,
            })
            .flatten()
            .filter_map(|premise| match premise {
                Premise::Absent { target, .. } => Some(target.clone()),
                _ => None,
            })
            .collect()
    }

    /// Re-checks every node against the rules, the facts, the inputs, and
    /// `closed_world` for absent premises.
    pub fn verify(
        &self,
        checked: &CheckedProgram,
        inputs: &Inputs,
        functions: &Functions,
        closed_world: &ClosedWorld,
    ) -> Result<(), String> {
        let program = checked.program();
        let env = Env::new(checked, functions).map_err(|error| error.to_string())?;
        if self.root >= self.nodes.len() {
            return Err("root is not a node".to_string());
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let fail = |why: &str| {
                Err(format!(
                    "node {index} {}{:?}: {why}",
                    render::target(program, &node.target),
                    node.tuple
                ))
            };
            match &node.justification {
                Justification::Fact { index: fact } => {
                    let Target::Rel { relation, params } = &node.target else {
                        return fail("an input is not a fact base");
                    };
                    let RelationKind::Facts(tuples) = &program.relation(*relation).kind else {
                        return fail("not a fact base");
                    };
                    if !params.is_empty() || tuples.get(*fact) != Some(&node.tuple) {
                        return fail("not the fact at that index");
                    }
                }
                Justification::Input => {
                    let Target::Input(input) = &node.target else {
                        return fail("not an input");
                    };
                    let present = inputs
                        .relations
                        .get(*input)
                        .is_some_and(|relation| relation.tuples.contains(&node.tuple));
                    if !present {
                        return fail("not in the input");
                    }
                }
                Justification::Import => {
                    let Target::Rel { relation, .. } = &node.target else {
                        return fail("an input is not an imported relation");
                    };
                    if program.relation(*relation).kind != RelationKind::Import {
                        return fail("not an imported relation");
                    }
                    let present = inputs
                        .imports
                        .get(relation)
                        .is_some_and(|tuples| tuples.contains(&node.tuple));
                    if !present {
                        return fail("not among the imported tuples");
                    }
                }
                Justification::Clause {
                    clause,
                    bindings,
                    premises,
                } => {
                    let Some((relation, rules, params)) = rules_of(program, &node.target) else {
                        return fail("not a rule set");
                    };
                    let Some(rule) = rules.clauses.get(*clause) else {
                        return fail("no such clause");
                    };
                    let typed = bindings.len() == rule.vars.len()
                        && rule
                            .vars
                            .iter()
                            .zip(bindings)
                            .all(|(var, value)| var.ty.admits(value));
                    if !typed {
                        return fail("bindings do not fit the clause variables");
                    }
                    let arity = program.relation(relation).arity();
                    if bindings[..arity] != node.tuple[..] || premises.len() != rule.body.len() {
                        return fail("head or premise count does not match the clause");
                    }
                    let options: Vec<Option<Value>> = bindings.iter().cloned().map(Some).collect();
                    for (literal, premise) in rule.body.iter().zip(premises) {
                        match (literal, premise) {
                            (Literal::Goal(goal), Premise::Goal { node: earlier }) => {
                                let Some(proof) =
                                    self.nodes.get(*earlier).filter(|_| *earlier < index)
                                else {
                                    return fail("a premise is not an earlier node");
                                };
                                let tuple: Tuple = goal
                                    .args
                                    .iter()
                                    .map(|arg| term_value(arg, bindings))
                                    .collect();
                                if proof.target != goal_target(program, rules, params, goal)
                                    || proof.tuple != tuple
                                {
                                    return fail("a premise proves a different goal");
                                }
                            }
                            (Literal::Not(goal), Premise::Absent { target, pattern }) => {
                                if *target != goal_target(program, rules, params, goal)
                                    || *pattern != pattern_of(&goal.args, bindings)
                                {
                                    return fail("an absent premise names a different goal");
                                }
                                let Some(extension) = closed_world.relations.get(target) else {
                                    return fail("an absent premise is outside the closed world");
                                };
                                if extension.iter().any(|tuple| matches(tuple, pattern)) {
                                    return fail("an absent premise matches a tuple");
                                }
                            }
                            (Literal::Compare(compare), Premise::Compare { op, lhs, rhs }) => {
                                let left = env
                                    .eval(&compare.lhs, &options)
                                    .map_err(|e| e.to_string())?;
                                let right = env
                                    .eval(&compare.rhs, &options)
                                    .map_err(|e| e.to_string())?;
                                if *op != compare.op
                                    || left.as_ref() != Some(lhs)
                                    || right.as_ref() != Some(rhs)
                                    || !op.holds(lhs.cmp(rhs))
                                {
                                    return fail("a comparison does not hold");
                                }
                            }
                            _ => return fail("a premise has the wrong kind"),
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl ClosedWorld {
    pub fn get(&self, target: &Target) -> Option<&[Tuple]> {
        self.relations.get(target).map(Vec::as_slice)
    }

    /// Checks that the closed world is closed: inputs, fact bases, and
    /// imported relations are exactly their tuples, every dependency of a rule
    /// set is present, and
    /// no clause derives a tuple outside its relation's extension. With the
    /// extensions of negated relations derivable, this bounds each rule set's
    /// least fixpoint by its listed extension.
    pub fn verify_closed(
        &self,
        checked: &CheckedProgram,
        inputs: &Inputs,
        functions: &Functions,
    ) -> Result<(), String> {
        let program = checked.program();
        let env = Env::new(checked, functions).map_err(|error| error.to_string())?;
        let sets: BTreeMap<&Target, BTreeSet<Tuple>> = self
            .relations
            .iter()
            .map(|(target, tuples)| (target, tuples.iter().cloned().collect()))
            .collect();
        for (target, extension) in &sets {
            let name = render::target(program, target);
            let literal: Option<BTreeSet<Tuple>> = match target {
                Target::Input(input) => Some(
                    inputs
                        .relations
                        .get(*input)
                        .ok_or_else(|| format!("{name}: no such input"))?
                        .tuples
                        .clone(),
                ),
                Target::Rel { relation, .. } => match &program.relation(*relation).kind {
                    RelationKind::Facts(tuples) => Some(tuples.iter().cloned().collect()),
                    RelationKind::Import => Some(
                        inputs
                            .imports
                            .get(relation)
                            .cloned()
                            .ok_or_else(|| format!("{name}: no imported tuples"))?,
                    ),
                    _ => None,
                },
            };
            if let Some(literal) = literal {
                if literal != *extension {
                    return Err(format!("{name}: extension differs from its literal tuples"));
                }
                continue;
            }
            let (relation, rules, params) =
                rules_of(program, target).ok_or_else(|| format!("{name}: not a relation"))?;
            let arity = program.relation(relation).arity();
            for (index, clause) in rules.clauses.iter().enumerate() {
                let mut reads = Vec::with_capacity(clause.body.len());
                for literal in &clause.body {
                    reads.push(match literal.goal() {
                        Some(goal) => {
                            let read = goal_target(program, rules, params, goal);
                            Some(sets.get(&read).ok_or_else(|| {
                                format!(
                                    "{name}: depends on {}, which is not in the closed world",
                                    render::target(program, &read)
                                )
                            })?)
                        }
                        None => None,
                    });
                }
                let mut escaped: Option<Tuple> = None;
                solutions(env, clause, &reads, &mut |bindings| {
                    let head: Tuple = bindings[..arity].iter().flatten().cloned().collect();
                    if escaped.is_none() && !extension.contains(&head) {
                        escaped = Some(head);
                    }
                    Ok(())
                })
                .map_err(|error| error.to_string())?;
                if let Some(head) = escaped {
                    return Err(format!(
                        "{name}: clause {index} derives {head:?} outside the closed world"
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Evaluation<'_> {
    fn require_tuple(&self, target: &Target, tuple: &[Value]) -> Result<(), EvalError> {
        let columns = target_columns(self.checked.program(), self.inputs, target)?;
        let pattern: Vec<Option<Value>> = tuple.iter().cloned().map(Some).collect();
        check_pattern(&columns, &pattern)
    }

    /// A derivation of `target(tuple)`, or `None` when it does not hold.
    /// Needs an evaluation run with provenance.
    pub fn derive(
        &self,
        target: &Target,
        tuple: &[Value],
    ) -> Result<Option<Derivation>, EvalError> {
        let provenance = self.provenance.as_ref().ok_or(EvalError::NoProvenance)?;
        self.require_tuple(target, tuple)?;
        let root = self.node(target)?;
        if !self.stores[root].tuples.contains(tuple) {
            return Ok(None);
        }
        let program = self.checked.program();
        let mut ids: BTreeMap<(usize, Tuple), usize> = BTreeMap::new();
        // Expanded but unfinished: the ancestors of whatever is on top.
        let mut open: BTreeSet<(usize, Tuple)> = BTreeSet::new();
        let mut nodes: Vec<DerivationNode> = Vec::new();
        let mut stack: Vec<(usize, Tuple, bool)> = vec![(root, tuple.to_vec(), false)];
        while let Some((node, tuple, expanded)) = stack.pop() {
            let key = (node, tuple);
            if ids.contains_key(&key) {
                continue;
            }
            if !expanded && open.contains(&key) {
                return Err(EvalError::CyclicProvenance(
                    self.graph.nodes[key.0].clone(),
                    key.1,
                ));
            }
            let (node, tuple) = key;
            let target = &self.graph.nodes[node];
            let Some((_, rules, _)) = rules_of(program, target) else {
                let justification = match target {
                    Target::Input(_) => Justification::Input,
                    Target::Rel { relation, .. } => match &program.relation(*relation).kind {
                        RelationKind::Facts(tuples) => Justification::Fact {
                            index: tuples
                                .iter()
                                .position(|fact| *fact == tuple)
                                .expect("fact-base tuples come from the literal"),
                        },
                        RelationKind::Import => Justification::Import,
                        _ => unreachable!("leaves are inputs, fact bases, or imports"),
                    },
                };
                ids.insert((node, tuple.clone()), nodes.len());
                nodes.push(DerivationNode {
                    target: target.clone(),
                    tuple,
                    justification,
                });
                continue;
            };
            let record = &provenance[node][&tuple];
            let clause = &rules.clauses[record.clause];
            let reads = &self.graph.goals[node][record.clause];
            let premise = |literal: usize, args: &[Term]| -> (usize, Tuple) {
                (
                    reads[literal].expect("goals resolve to nodes"),
                    args.iter()
                        .map(|arg| term_value(arg, &record.bindings))
                        .collect(),
                )
            };
            if !expanded {
                open.insert((node, tuple.clone()));
                stack.push((node, tuple.clone(), true));
                for (literal, body) in clause.body.iter().enumerate().rev() {
                    if let Literal::Goal(goal) = body {
                        let (read, args) = premise(literal, &goal.args);
                        if !ids.contains_key(&(read, args.clone())) {
                            stack.push((read, args, false));
                        }
                    }
                }
                continue;
            }
            let options: Vec<Option<Value>> = record.bindings.iter().cloned().map(Some).collect();
            let mut premises = Vec::with_capacity(clause.body.len());
            for (literal, body) in clause.body.iter().enumerate() {
                premises.push(match body {
                    Literal::Goal(goal) => Premise::Goal {
                        node: ids[&premise(literal, &goal.args)],
                    },
                    Literal::Not(goal) => Premise::Absent {
                        target: self.graph.nodes[reads[literal].expect("goals resolve to nodes")]
                            .clone(),
                        pattern: pattern_of(&goal.args, &record.bindings),
                    },
                    Literal::Compare(compare) => Premise::Compare {
                        op: compare.op,
                        lhs: self
                            .env
                            .eval(&compare.lhs, &options)?
                            .expect("recorded comparisons are defined"),
                        rhs: self
                            .env
                            .eval(&compare.rhs, &options)?
                            .expect("recorded comparisons are defined"),
                    },
                });
            }
            open.remove(&(node, tuple.clone()));
            ids.insert((node, tuple.clone()), nodes.len());
            nodes.push(DerivationNode {
                target: target.clone(),
                tuple,
                justification: Justification::Clause {
                    clause: record.clause,
                    bindings: record.bindings.clone(),
                    premises,
                },
            });
        }
        let root = ids[&(root, tuple.to_vec())];
        Ok(Some(Derivation { nodes, root }))
    }

    /// The extensions of `targets` and of everything they depend on.
    pub fn closed_world<'t>(
        &self,
        targets: impl IntoIterator<Item = &'t Target>,
    ) -> Result<ClosedWorld, EvalError> {
        let mut nodes = Vec::new();
        for target in targets {
            nodes.push(self.node(target)?);
        }
        let relations = self
            .graph
            .cone(nodes)
            .into_iter()
            .map(|node| {
                (
                    self.graph.nodes[node].clone(),
                    self.stores[node].tuples.iter().cloned().collect(),
                )
            })
            .collect();
        Ok(ClosedWorld { relations })
    }

    /// The derivation of a holding ground query, or the closed world that
    /// refutes it.
    pub fn explain(&self, target: &Target, tuple: &[Value]) -> Result<Explanation, EvalError> {
        match self.derive(target, tuple)? {
            Some(derivation) => {
                let absent = derivation.absent_targets();
                let closed_world = self.closed_world(&absent)?;
                Ok(Explanation::Holds {
                    derivation,
                    closed_world,
                })
            }
            None => Ok(Explanation::Absent {
                closed_world: self.closed_world([target])?,
            }),
        }
    }
}
