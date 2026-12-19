//! The semi-naive engine: instance components in dependency order, each
//! iterated with old/delta/full versions, indexed joins keyed by bound-column
//! masks, and antijoins for `not`.

use std::collections::{btree_set, BTreeMap, BTreeSet, HashMap, HashSet};

use super::instances::{rules_of, InstanceGraph};
use super::{
    answer, check_pattern, target_columns, Answer, Database, Env, EvalError, EvalOptions,
    Functions, Inputs, Target,
};
use crate::check::CheckedProgram;
use crate::ir::{Clause, Literal, RelId, Term, Tuple, Value};
use crate::plan::{bit, full_mask, plan_clause, ClausePlan, Mask, Op, Version};
use crate::scc::tarjan;

/// How a tuple was first derived: the clause and every variable's value.
#[derive(Debug, Clone)]
pub(crate) struct Provenance {
    pub clause: usize,
    pub bindings: Vec<Value>,
}

fn project(mask: Mask, tuple: &[Value]) -> Tuple {
    tuple
        .iter()
        .enumerate()
        .filter(|(column, _)| mask & bit(*column) != 0)
        .map(|(_, value)| value.clone())
        .collect()
}

/// A relation's tuples and its indexes, one per bound-column mask in use.
#[derive(Debug, Default, Clone)]
pub(crate) struct Store {
    pub tuples: BTreeSet<Tuple>,
    items: Vec<Tuple>,
    indexes: HashMap<Mask, HashMap<Tuple, Vec<usize>>>,
}

pub(crate) enum Matches<'s> {
    All(btree_set::Iter<'s, Tuple>),
    One(Option<&'s Tuple>),
    Group {
        items: &'s [Tuple],
        indices: std::slice::Iter<'s, usize>,
    },
}

impl<'s> Iterator for Matches<'s> {
    type Item = &'s Tuple;

    fn next(&mut self) -> Option<&'s Tuple> {
        match self {
            Self::All(iter) => iter.next(),
            Self::One(tuple) => tuple.take(),
            Self::Group { items, indices } => indices.next().map(|&idx| &items[idx]),
        }
    }
}

impl Store {
    fn new(tuples: BTreeSet<Tuple>) -> Self {
        Self {
            tuples,
            items: Vec::new(),
            indexes: HashMap::new(),
        }
    }

    fn insert(&mut self, tuple: Tuple) -> bool {
        if self.tuples.contains(&tuple) {
            return false;
        }
        if !self.indexes.is_empty() {
            let idx = self.items.len();
            for (mask, index) in &mut self.indexes {
                index.entry(project(*mask, &tuple)).or_default().push(idx);
            }
            self.items.push(tuple.clone());
        }
        self.tuples.insert(tuple)
    }

    fn ensure(&mut self, mask: Mask, arity: usize) {
        if mask == 0 || mask == full_mask(arity) || self.indexes.contains_key(&mask) {
            return;
        }
        if self.items.is_empty() && !self.tuples.is_empty() {
            self.items.extend(self.tuples.iter().cloned());
        }
        let mut index: HashMap<Tuple, Vec<usize>> = HashMap::with_capacity(self.items.len());
        for (idx, tuple) in self.items.iter().enumerate() {
            index.entry(project(mask, tuple)).or_default().push(idx);
        }
        self.indexes.insert(mask, index);
    }

    fn matching<'s>(&'s self, mask: Mask, arity: usize, key: &[Value]) -> Matches<'s> {
        if mask == full_mask(arity) {
            return Matches::One(self.tuples.get(key));
        }
        if mask == 0 {
            return Matches::All(self.tuples.iter());
        }
        debug_assert!(
            self.indexes.contains_key(&mask),
            "indexes are built before probing"
        );
        let group = self
            .indexes
            .get(&mask)
            .and_then(|index| index.get(key))
            .map_or(&[][..], Vec::as_slice);
        Matches::Group {
            items: &self.items,
            indices: group.iter(),
        }
    }
}

struct Derived {
    tuple: Tuple,
    clause: usize,
    bindings: Vec<Value>,
}

/// Runs one clause plan over a binding, depth first.
struct Exec<'e> {
    env: Env<'e>,
    clause: &'e Clause,
    clause_index: usize,
    plan: &'e ClausePlan,
    goal_nodes: &'e [Option<usize>],
    stores: &'e [Store],
    deltas: &'e BTreeMap<usize, Store>,
    head_node: usize,
    head_arity: usize,
    keep_bindings: bool,
    fuel: Option<u64>,
    spent: u64,
    join_steps: &'e mut u64,
    novel: &'e mut HashSet<(usize, Tuple)>,
    key_pool: Vec<Tuple>,
    out: Vec<Derived>,
}

impl<'e> Exec<'e> {
    fn sources(&self, node: usize, version: Version) -> [Option<&'e Store>; 2] {
        let stores = self.stores;
        let deltas = self.deltas;
        match version {
            Version::Full => [Some(&stores[node]), deltas.get(&node)],
            Version::Old => [Some(&stores[node]), None],
            Version::Delta => [deltas.get(&node), None],
        }
    }

    fn fill_key(&self, literal: usize, mask: Mask, bindings: &[Option<Value>], out: &mut Tuple) {
        out.clear();
        let goal = self.clause.body[literal].goal().expect("goal literal");
        for (column, arg) in goal.args.iter().enumerate() {
            if mask & bit(column) != 0 {
                let value = match arg {
                    Term::Const(value) => value.clone(),
                    Term::Var(var) => bindings[var.index()]
                        .clone()
                        .expect("masked variables are bound"),
                    Term::Wildcard => unreachable!("wildcards are never masked"),
                };
                out.push(value);
            }
        }
    }

    fn run(&mut self, step: usize, bindings: &mut [Option<Value>]) -> Result<(), EvalError> {
        let plan = self.plan;
        let clause = self.clause;
        let Some(op) = plan.ops.get(step) else {
            let tuple: Tuple = bindings[..self.head_arity]
                .iter()
                .map(|value| value.clone().expect("safe clauses bind the head"))
                .collect();
            if self.stores[self.head_node].tuples.contains(&tuple)
                || self
                    .deltas
                    .get(&self.head_node)
                    .is_some_and(|delta| delta.tuples.contains(&tuple))
            {
                return Ok(());
            }
            if let Some(fuel) = self.fuel {
                if self.novel.insert((self.head_node, tuple.clone()))
                    && self.spent.saturating_add(self.novel.len() as u64) > fuel
                {
                    return Err(EvalError::FuelExhausted { fuel });
                }
            }
            let all = if self.keep_bindings {
                bindings
                    .iter()
                    .map(|value| value.clone().expect("safe clauses bind every variable"))
                    .collect()
            } else {
                Vec::new()
            };
            self.out.push(Derived {
                tuple,
                clause: self.clause_index,
                bindings: all,
            });
            return Ok(());
        };
        match *op {
            Op::Join {
                literal,
                version,
                bound,
            } => {
                let goal = clause.body[literal].goal().expect("joins read goals");
                let node = self.goal_nodes[literal].expect("goals resolve to nodes");
                let arity = goal.args.len();
                let mut key = std::mem::take(&mut self.key_pool[step]);
                self.fill_key(literal, bound, bindings, &mut key);
                let mut newly = Vec::new();
                let mut err = None;
                'outer: for store in self.sources(node, version).into_iter().flatten() {
                    for tuple in store.matching(bound, arity, &key) {
                        if let Some(fuel) = self.fuel {
                            *self.join_steps = self.join_steps.saturating_add(1);
                            if *self.join_steps > fuel.saturating_mul(4096).max(65_536) {
                                err = Some(EvalError::FuelExhausted { fuel });
                                break 'outer;
                            }
                        }
                        let mut fits = true;
                        for (column, arg) in goal.args.iter().enumerate() {
                            if bound & bit(column) != 0 {
                                continue;
                            }
                            if let Term::Var(var) = arg {
                                match &bindings[var.index()] {
                                    Some(value) if *value != tuple[column] => {
                                        fits = false;
                                        break;
                                    }
                                    Some(_) => {}
                                    None => {
                                        bindings[var.index()] = Some(tuple[column].clone());
                                        newly.push(var.index());
                                    }
                                }
                            }
                        }
                        if fits {
                            if let Err(e) = self.run(step + 1, bindings) {
                                for var in newly.drain(..) {
                                    bindings[var] = None;
                                }
                                err = Some(e);
                                break 'outer;
                            }
                        }
                        for var in newly.drain(..) {
                            bindings[var] = None;
                        }
                    }
                }
                self.key_pool[step] = key;
                if let Some(e) = err {
                    return Err(e);
                }
                Ok(())
            }
            Op::Filter { literal } => {
                let Literal::Compare(compare) = &clause.body[literal] else {
                    unreachable!("filters read comparisons");
                };
                if self.env.compare(compare, bindings)? {
                    self.run(step + 1, bindings)?;
                }
                Ok(())
            }
            Op::Assign { literal, var, side } => {
                let Literal::Compare(compare) = &clause.body[literal] else {
                    unreachable!("assignments read comparisons");
                };
                if let Some(value) = self.env.eval(side.source(compare), bindings)? {
                    bindings[var.index()] = Some(value);
                    self.run(step + 1, bindings)?;
                    bindings[var.index()] = None;
                }
                Ok(())
            }
            Op::Anti { literal, bound } => {
                let goal = clause.body[literal].goal().expect("antijoins read goals");
                let node = self.goal_nodes[literal].expect("goals resolve to nodes");
                let mut key = std::mem::take(&mut self.key_pool[step]);
                self.fill_key(literal, bound, bindings, &mut key);
                let present = self.stores[node]
                    .matching(bound, goal.args.len(), &key)
                    .next()
                    .is_some();
                self.key_pool[step] = key;
                if !present {
                    self.run(step + 1, bindings)?;
                }
                Ok(())
            }
        }
    }
}

type PlanKey = (RelId, usize, Option<usize>, Vec<usize>);

struct Engine<'a, 'g> {
    env: Env<'a>,
    graph: &'g InstanceGraph,
    plans: BTreeMap<PlanKey, ClausePlan>,
    keep_bindings: bool,
    fuel: Option<u64>,
    spent: u64,
    join_steps: u64,
}

impl Engine<'_, '_> {
    fn spend(&mut self) -> Result<(), EvalError> {
        self.spent += 1;
        match self.fuel {
            Some(fuel) if self.spent > fuel => Err(EvalError::FuelExhausted { fuel }),
            _ => Ok(()),
        }
    }

    /// Body indices of goals that read a member of the current component.
    fn recursive_literals(
        &self,
        node: usize,
        clause: usize,
        member: &BTreeSet<usize>,
    ) -> Vec<usize> {
        let program = self.env.program;
        let (_, rules, _) = rules_of(program, &self.graph.nodes[node]).expect("rule-set node");
        rules.clauses[clause]
            .body
            .iter()
            .enumerate()
            .filter_map(|(index, literal)| match literal {
                Literal::Goal(_) => self.graph.goals[node][clause][index]
                    .filter(|target| member.contains(target))
                    .map(|_| index),
                _ => None,
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn run_clause(
        &mut self,
        node: usize,
        relation: RelId,
        clause_index: usize,
        recursive: &[usize],
        delta: Option<usize>,
        stores: &mut [Store],
        deltas: &mut BTreeMap<usize, Store>,
        pending_novel: &mut HashSet<(usize, Tuple)>,
    ) -> Result<Vec<Derived>, EvalError> {
        let program = self.env.program;
        let plan = self
            .plans
            .entry((relation, clause_index, delta, recursive.to_vec()))
            .or_insert_with(|| plan_clause(program, relation, clause_index, recursive, delta))
            .clone();
        let clause = &program
            .relation(relation)
            .rules()
            .expect("rule-set node")
            .clauses[clause_index];
        let goal_nodes = &self.graph.goals[node][clause_index];
        for op in &plan.ops {
            let (literal, version, mask) = match *op {
                Op::Join {
                    literal,
                    version,
                    bound,
                } => (literal, version, bound),
                Op::Anti { literal, bound } => (literal, Version::Old, bound),
                Op::Filter { .. } | Op::Assign { .. } => continue,
            };
            let target = goal_nodes[literal].expect("goals resolve to nodes");
            let arity = clause.body[literal]
                .goal()
                .map_or(0, |goal| goal.args.len());
            if version != Version::Delta {
                stores[target].ensure(mask, arity);
            }
            if version != Version::Old {
                if let Some(delta) = deltas.get_mut(&target) {
                    delta.ensure(mask, arity);
                }
            }
        }
        let mut exec = Exec {
            env: self.env,
            clause,
            clause_index,
            plan: &plan,
            goal_nodes,
            stores,
            deltas,
            head_node: node,
            head_arity: program.relation(relation).arity(),
            keep_bindings: self.keep_bindings,
            fuel: self.fuel,
            spent: self.spent,
            join_steps: &mut self.join_steps,
            novel: pending_novel,
            key_pool: vec![Vec::new(); plan.ops.len()],
            out: Vec::new(),
        };
        let mut bindings = vec![None; clause.vars.len()];
        exec.run(0, &mut bindings)?;
        Ok(exec.out)
    }

    fn component(
        &mut self,
        members: &[usize],
        stores: &mut [Store],
        provenance: &mut Option<Vec<BTreeMap<Tuple, Provenance>>>,
    ) -> Result<(), EvalError> {
        let program = self.env.program;
        let graph = self.graph;
        let member: BTreeSet<usize> = members.iter().copied().collect();
        let recursive = members.len() > 1
            || graph.deps[members[0]]
                .iter()
                .any(|dep| dep.node == members[0]);
        let mut deltas: BTreeMap<usize, Store> = BTreeMap::new();
        let mut next: BTreeMap<usize, Vec<Derived>> = BTreeMap::new();
        let mut pending_novel: HashSet<(usize, Tuple)> = HashSet::new();

        for &node in members {
            let (relation, rules, _) =
                rules_of(program, &graph.nodes[node]).expect("rule-set node");
            for clause in 0..rules.clauses.len() {
                let literals = self.recursive_literals(node, clause, &member);
                if !literals.is_empty() {
                    continue;
                }
                let derived = self.run_clause(
                    node,
                    relation,
                    clause,
                    &[],
                    None,
                    stores,
                    &mut deltas,
                    &mut pending_novel,
                )?;
                next.entry(node).or_default().extend(derived);
            }
        }

        if !recursive {
            let node = members[0];
            for derived in next.remove(&node).unwrap_or_default() {
                if stores[node].tuples.contains(&derived.tuple) {
                    continue;
                }
                self.spend()?;
                if let Some(provenance) = provenance.as_mut() {
                    provenance[node].insert(
                        derived.tuple.clone(),
                        Provenance {
                            clause: derived.clause,
                            bindings: derived.bindings,
                        },
                    );
                }
                stores[node].insert(derived.tuple);
            }
            return Ok(());
        }

        loop {
            let mut progressed = false;
            for &node in members {
                if let Some(delta) = deltas.remove(&node) {
                    for tuple in delta.tuples {
                        stores[node].insert(tuple);
                    }
                }
                let mut fresh = BTreeSet::new();
                for derived in next.remove(&node).unwrap_or_default() {
                    if stores[node].tuples.contains(&derived.tuple)
                        || fresh.contains(&derived.tuple)
                    {
                        continue;
                    }
                    self.spend()?;
                    if let Some(provenance) = provenance.as_mut() {
                        provenance[node].insert(
                            derived.tuple.clone(),
                            Provenance {
                                clause: derived.clause,
                                bindings: derived.bindings,
                            },
                        );
                    }
                    fresh.insert(derived.tuple);
                }
                progressed |= !fresh.is_empty();
                deltas.insert(node, Store::new(fresh));
            }
            pending_novel.clear();
            if !progressed {
                return Ok(());
            }
            for &node in members {
                let (relation, rules, _) =
                    rules_of(program, &graph.nodes[node]).expect("rule-set node");
                for clause in 0..rules.clauses.len() {
                    let literals = self.recursive_literals(node, clause, &member);
                    for &delta in &literals {
                        let derived = self.run_clause(
                            node,
                            relation,
                            clause,
                            &literals,
                            Some(delta),
                            stores,
                            &mut deltas,
                            &mut pending_novel,
                        )?;
                        next.entry(node).or_default().extend(derived);
                    }
                }
            }
        }
    }
}

/// A finished semi-naive evaluation of some targets and everything they
/// depend on. Answers queries and, with provenance, derivations.
pub struct Evaluation<'a> {
    pub(crate) checked: &'a CheckedProgram,
    pub(crate) inputs: &'a Inputs,
    pub(crate) env: Env<'a>,
    pub(crate) graph: InstanceGraph,
    pub(crate) stores: Vec<Store>,
    pub(crate) provenance: Option<Vec<BTreeMap<Tuple, Provenance>>>,
}

impl<'a> Evaluation<'a> {
    /// Evaluates `roots` and their dependencies to a fixpoint.
    pub fn run(
        checked: &'a CheckedProgram,
        inputs: &'a Inputs,
        functions: &'a Functions,
        roots: &[Target],
        options: EvalOptions,
    ) -> Result<Self, EvalError> {
        let env = Env::new(checked, functions)?;
        let program = checked.program();
        let graph = InstanceGraph::build(checked, inputs, roots)?;
        let mut stores: Vec<Store> = (0..graph.nodes.len())
            .map(|node| Store::new(graph.base(program, inputs, node)))
            .collect();
        let mut provenance = options
            .provenance
            .then(|| vec![BTreeMap::new(); graph.nodes.len()]);
        let succ: Vec<Vec<usize>> = graph
            .deps
            .iter()
            .map(|deps| deps.iter().map(|dep| dep.node).collect())
            .collect();
        let mut engine = Engine {
            env,
            graph: &graph,
            plans: BTreeMap::new(),
            keep_bindings: options.provenance,
            fuel: options.fuel,
            spent: 0,
            join_steps: 0,
        };
        for component in tarjan(&succ) {
            let members: Vec<usize> = component
                .into_iter()
                .filter(|node| graph.is_rules(program, *node))
                .collect();
            if !members.is_empty() {
                engine.component(&members, &mut stores, &mut provenance)?;
            }
        }
        Ok(Self {
            checked,
            inputs,
            env,
            graph,
            stores,
            provenance,
        })
    }

    pub fn checked(&self) -> &'a CheckedProgram {
        self.checked
    }

    /// Every evaluated relation, roots and dependencies.
    pub fn targets(&self) -> &[Target] {
        &self.graph.nodes
    }

    pub(crate) fn node(&self, target: &Target) -> Result<usize, EvalError> {
        self.graph
            .index
            .get(target)
            .copied()
            .ok_or_else(|| EvalError::NotEvaluated(target.clone()))
    }

    pub fn extension(&self, target: &Target) -> Result<&BTreeSet<Tuple>, EvalError> {
        Ok(&self.stores[self.node(target)?].tuples)
    }

    pub fn database(&self) -> Database {
        self.graph
            .nodes
            .iter()
            .cloned()
            .zip(self.stores.iter().map(|store| store.tuples.clone()))
            .collect()
    }

    /// Answers `target(pattern)`, `None` marking a free column.
    pub fn query(&self, target: &Target, pattern: &[Option<Value>]) -> Result<Answer, EvalError> {
        let columns = target_columns(self.checked.program(), self.inputs, target)?;
        check_pattern(&columns, pattern)?;
        Ok(answer(self.extension(target)?, pattern))
    }
}
