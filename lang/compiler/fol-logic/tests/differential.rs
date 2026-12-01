//! Differential suite: random programs and fact bases, the semi-naive engine
//! against the naive reference on every relation, on random query patterns,
//! and through independently verified derivations and closed worlds.
//!
//! Fixed seeds. `FOL_LOGIC_CASES` scales the per-test case count.

use std::collections::BTreeSet;

use fol_logic::{
    check, evaluate, reference, Answer, ArithOp, ClauseBuilder, CmpOp, ColumnType, Database,
    EvalOptions, Explanation, Expr, FunId, Functions, Inputs, Program, ProgramBuilder, RelId,
    RelationKind, Target, Term, Tuple, Value, VarId,
};

const INT: ColumnType = ColumnType::INT;
const STR: ColumnType = ColumnType::Str;
const STRINGS: [&str; 4] = ["a", "b", "c", "d"];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn range(&mut self, low: usize, high: usize) -> usize {
        low + self.below(high - low + 1)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Programs are stratified and safe by construction, or unconstrained and
/// left to the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Stratified,
    Unconstrained,
}

struct Functionset {
    mix: FunId,
    max: FunId,
    inverse: FunId,
    width: FunId,
}

struct Gen<'r> {
    rng: &'r mut Rng,
    mode: Mode,
    b: ProgramBuilder,
    domain: i64,
    strings: usize,
    dom_int: RelId,
    dom_str: RelId,
    facts: Vec<RelId>,
    groups: Vec<Vec<RelId>>,
    functions: Functionset,
}

impl<'r> Gen<'r> {
    fn new(rng: &'r mut Rng, mode: Mode) -> Self {
        let domain = rng.range(3, 6) as i64;
        let strings = rng.range(2, 3);
        let mut b = ProgramBuilder::new();
        let dom_int = b.facts(
            "dom_int",
            &[("v", INT)],
            (0..domain).map(|v| vec![Value::int(v)]),
        );
        let dom_str = b.facts(
            "dom_str",
            &[("v", STR)],
            STRINGS[..strings].iter().map(|v| vec![Value::str(v)]),
        );
        let functions = Functionset {
            mix: b.function("mix", &[INT], INT),
            max: b.function("max", &[INT, INT], INT),
            inverse: b.function("inverse", &[INT], INT),
            width: b.function("width", &[STR], INT),
        };
        Self {
            rng,
            mode,
            b,
            domain,
            strings,
            dom_int,
            dom_str,
            facts: Vec::new(),
            groups: Vec::new(),
            functions,
        }
    }

    fn column_type(&mut self) -> ColumnType {
        if self.rng.chance(20) {
            STR
        } else {
            INT
        }
    }

    fn columns(&mut self, low: usize, high: usize) -> Vec<ColumnType> {
        let arity = self.rng.range(low, high);
        (0..arity).map(|_| self.column_type()).collect()
    }

    fn value(&mut self, ty: ColumnType) -> Value {
        match ty {
            ColumnType::Str => Value::str(STRINGS[self.rng.below(self.strings)]),
            _ => Value::int(self.rng.below(self.domain as usize) as i64),
        }
    }

    fn tuples(&mut self, columns: &[ColumnType], high: usize) -> Vec<Tuple> {
        let count = self.rng.range(0, high);
        (0..count)
            .map(|_| columns.iter().map(|ty| self.value(*ty)).collect())
            .collect()
    }

    fn relation_columns(&self, id: RelId) -> Vec<ColumnType> {
        self.b.program().relation(id).column_types()
    }

    fn params(&self, id: RelId) -> Vec<RelId> {
        self.b.program().relation(id).params().to_vec()
    }

    /// In unconstrained mode, occasionally take a choice the stratified
    /// generator never makes.
    fn wild(&mut self) -> bool {
        self.mode == Mode::Unconstrained && self.rng.chance(7)
    }

    fn build(mut self) -> Program {
        for index in 0..self.rng.range(2, 4) {
            let columns = self.columns(1, 3);
            let named: Vec<(String, ColumnType)> = columns
                .iter()
                .enumerate()
                .map(|(c, ty)| (format!("c{c}"), *ty))
                .collect();
            let cols: Vec<(&str, ColumnType)> =
                named.iter().map(|(n, t)| (n.as_str(), *t)).collect();
            let tuples = self.tuples(&columns, 9);
            let id = self.b.facts(&format!("f{index}"), &cols, tuples);
            self.facts.push(id);
        }
        let edges = self.domain as usize * 2;
        let tuples = self.tuples(&[INT, INT], edges);
        let edge = self.b.facts("edge", &[("from", INT), ("to", INT)], tuples);
        self.facts.push(edge);
        let group_count = self.rng.range(2, 4);
        for group in 0..group_count {
            let size = self.rng.range(1, 3);
            let signature: Vec<Vec<ColumnType>> = if self.rng.chance(35) {
                (0..self.rng.range(1, 2))
                    .map(|_| self.columns(1, 2))
                    .collect()
            } else {
                Vec::new()
            };
            let mut members = Vec::new();
            for member in 0..size {
                let columns = self.columns(1, 3);
                let named: Vec<(String, ColumnType)> = columns
                    .iter()
                    .enumerate()
                    .map(|(c, ty)| (format!("h{c}"), *ty))
                    .collect();
                let cols: Vec<(&str, ColumnType)> =
                    named.iter().map(|(n, t)| (n.as_str(), *t)).collect();
                let id = self.b.rules(&format!("r{group}_{member}"), &cols);
                for (slot, param) in signature.iter().enumerate() {
                    let pnamed: Vec<(String, ColumnType)> = param
                        .iter()
                        .enumerate()
                        .map(|(c, ty)| (format!("p{c}"), *ty))
                        .collect();
                    let pcols: Vec<(&str, ColumnType)> =
                        pnamed.iter().map(|(n, t)| (n.as_str(), *t)).collect();
                    self.b.param(id, &format!("e{slot}"), &pcols);
                }
                members.push(id);
            }
            self.groups.push(members);
        }
        for group in 0..self.groups.len() {
            for member in self.groups[group].clone() {
                let transitive = self.relation_columns(member) == [INT, INT] && self.rng.chance(45);
                if transitive {
                    self.transitive(member, group, edge);
                }
                for _ in 0..self.rng.range(usize::from(!transitive), 2) {
                    self.clause(member, group);
                }
            }
        }
        self.b.finish()
    }

    /// A closure-shaped pair of clauses over `edge` or a binary parameter:
    /// right-linear, left-linear, or nonlinear, possibly through another
    /// member of the group.
    fn transitive(&mut self, member: RelId, group: usize, edge: RelId) {
        let own = self.params(member);
        let partners: Vec<RelId> = self.groups[group]
            .iter()
            .copied()
            .filter(|other| self.relation_columns(*other) == [INT, INT])
            .collect();
        let other = self.rng.pick(&partners);
        let binary: Vec<RelId> = own
            .iter()
            .copied()
            .filter(|param| self.relation_columns(*param) == [INT, INT])
            .collect();
        let source = if !binary.is_empty() && self.rng.chance(50) {
            self.rng.pick(&binary)
        } else {
            edge
        };
        let mut c = self.b.clause(member);
        let [a, b] = c.heads();
        c.goal(source, [a, b]);
        self.b.add(c);
        let mut c = self.b.clause(member);
        let [a, b] = c.heads();
        let m = c.exi("m", INT);
        if self.mode == Mode::Unconstrained && self.rng.chance(25) {
            c.goal_with(other, &own, [a, m]);
            let next = c.arith(ArithOp::Add, Expr::var(m), Expr::int(1));
            c.compare(CmpOp::Eq, Expr::var(b), next);
            if self.rng.chance(50) {
                c.compare(CmpOp::Lt, Expr::var(m), Expr::int(self.domain));
            }
            self.b.add(c);
            return;
        }
        match self.rng.below(3) {
            0 => {
                c.goal(source, [a, m]);
                c.goal_with(other, &own, [m, b]);
            }
            1 => {
                c.goal_with(other, &own, [a, m]);
                c.goal(source, [m, b]);
            }
            _ => {
                c.goal_with(other, &own, [a, m]);
                c.goal_with(member, &own, [m, b]);
            }
        }
        self.b.add(c);
    }

    /// A relation argument of `columns` that `caller` in `group` may pass.
    fn rel_arg(&mut self, caller: RelId, group: usize, columns: &[ColumnType]) -> Option<RelId> {
        let mut candidates: Vec<RelId> = self
            .facts
            .iter()
            .copied()
            .chain(self.params(caller))
            .collect();
        let lowest = if self.wild() {
            self.groups.len()
        } else {
            group
        };
        for lower in &self.groups[..lowest] {
            candidates.extend(
                lower
                    .iter()
                    .copied()
                    .filter(|id| self.params(*id).is_empty()),
            );
        }
        let fitting: Vec<RelId> = candidates
            .into_iter()
            .filter(|id| self.relation_columns(*id) == columns)
            .collect();
        (!fitting.is_empty()).then(|| self.rng.pick(&fitting))
    }

    /// A goal `caller` may use: relation, relation arguments, columns, and
    /// whether it reads the caller's own group.
    fn goal(
        &mut self,
        caller: RelId,
        group: usize,
        negated: bool,
    ) -> Option<(RelId, Vec<RelId>, Vec<ColumnType>, bool)> {
        let own = self.params(caller);
        let reachable: Vec<usize> = if self.wild() {
            (0..self.groups.len()).collect()
        } else if negated {
            (0..group).collect()
        } else {
            (0..=group).collect()
        };
        let roll = self.rng.below(100);
        let (relation, same) = if roll < 30 || reachable.is_empty() {
            (self.rng.pick(&self.facts), false)
        } else if roll < 45 && !own.is_empty() {
            (self.rng.pick(&own), false)
        } else {
            let target = if reachable.contains(&group) && self.rng.chance(40) {
                group
            } else {
                self.rng.pick(&reachable)
            };
            (self.rng.pick(&self.groups[target]), target == group)
        };
        let slots = self.params(relation);
        let mut rel_args = Vec::new();
        if same && !self.wild() {
            rel_args = own.clone();
            if rel_args.len() != slots.len() {
                return None;
            }
        } else {
            for slot in slots {
                let columns = self.relation_columns(slot);
                rel_args.push(self.rel_arg(caller, group, &columns)?);
            }
        }
        Some((relation, rel_args, self.relation_columns(relation), same))
    }

    fn bound_of(vars: &[(ColumnType, bool)], ty: ColumnType) -> Vec<VarId> {
        vars.iter()
            .enumerate()
            .filter(|(_, (t, bound))| *t == ty && *bound)
            .map(|(index, _)| VarId(index as u32))
            .collect()
    }

    fn clause(&mut self, relation: RelId, group: usize) {
        let mut c = self.b.clause(relation);
        let mut vars: Vec<(ColumnType, bool)> = self
            .relation_columns(relation)
            .into_iter()
            .map(|ty| (ty, false))
            .collect();
        let arity = vars.len();
        let mut recursive = false;
        let mut exi = 0;
        for _ in 0..self.rng.range(1, 3) {
            let Some((goal, rel_args, columns, same)) = self.goal(relation, group, false) else {
                continue;
            };
            recursive |= same;
            let mut args = Vec::new();
            for ty in columns {
                let existing: Vec<VarId> = vars
                    .iter()
                    .enumerate()
                    .filter(|(_, (t, _))| *t == ty)
                    .map(|(index, _)| VarId(index as u32))
                    .collect();
                let roll = self.rng.below(100);
                let arg = if roll < 50 && !existing.is_empty() {
                    Term::Var(self.rng.pick(&existing))
                } else if roll < 77 {
                    exi += 1;
                    let var = c.exi(&format!("x{exi}"), ty);
                    vars.push((ty, false));
                    Term::Var(var)
                } else if roll < 89 {
                    Term::Const(self.value(ty))
                } else {
                    Term::Wildcard
                };
                if let Term::Var(var) = arg {
                    vars[var.index()].1 = true;
                }
                args.push(arg);
            }
            c.goal_with(goal, &rel_args, args);
        }
        let computing = !recursive || self.wild();
        for head in 0..arity {
            if vars[head].1 {
                continue;
            }
            let ty = vars[head].0;
            let var = VarId(head as u32);
            let ints = Self::bound_of(&vars, INT);
            let same = Self::bound_of(&vars, ty);
            let roll = self.rng.below(100);
            if computing && ty == INT && !ints.is_empty() && roll < 35 {
                let from = Expr::var(self.rng.pick(&ints));
                let expr = match self.rng.below(3) {
                    0 => c.arith(ArithOp::Add, from, Expr::int(1)),
                    1 => Expr::call(self.functions.mix, vec![from]),
                    _ => Expr::call(self.functions.inverse, vec![from]),
                };
                c.compare(CmpOp::Eq, Expr::var(var), expr);
            } else if !same.is_empty() && roll < 55 {
                c.compare(CmpOp::Eq, Expr::var(var), Expr::var(self.rng.pick(&same)));
            } else if roll < 65 {
                let value = self.value(ty);
                c.compare(CmpOp::Eq, Expr::Const(value), Expr::var(var));
            } else {
                let dom = if ty == STR {
                    self.dom_str
                } else {
                    self.dom_int
                };
                c.goal(dom, [var]);
            }
            vars[head].1 = true;
        }
        for _ in 0..self.rng.range(0, 2) {
            let inventing_equality = !recursive || self.wild();
            self.filter(&mut c, &vars, inventing_equality);
        }
        if self.wild() {
            let var = c.exi("loose", INT);
            vars.push((INT, false));
            c.compare(CmpOp::Lt, Expr::var(var), Expr::int(2));
        }
        for _ in 0..self.rng.range(0, 2) {
            if !self.rng.chance(60) {
                continue;
            }
            let Some((goal, rel_args, columns, _)) = self.goal(relation, group, true) else {
                continue;
            };
            let args: Vec<Term> = columns
                .iter()
                .map(|ty| {
                    let bound = Self::bound_of(&vars, *ty);
                    let roll = self.rng.below(100);
                    if roll < 60 && !bound.is_empty() {
                        Term::Var(self.rng.pick(&bound))
                    } else if roll < 80 {
                        Term::Const(self.value(*ty))
                    } else {
                        Term::Wildcard
                    }
                })
                .collect();
            c.absent_with(goal, &rel_args, args);
        }
        self.b.add(c);
    }

    /// A comparison over bound variables. Without `inventing_equality`, an
    /// operator or call side is compared with `<=` where `==` was drawn.
    fn filter(
        &mut self,
        c: &mut ClauseBuilder,
        vars: &[(ColumnType, bool)],
        inventing_equality: bool,
    ) {
        let ints = Self::bound_of(vars, INT);
        let strs = Self::bound_of(vars, STR);
        let mut op = self.rng.pick(&CmpOp::ALL);
        if !strs.is_empty() && self.rng.chance(25) {
            let lhs = Expr::var(self.rng.pick(&strs));
            let rhs = if self.rng.chance(50) {
                Expr::var(self.rng.pick(&strs))
            } else {
                Expr::Const(self.value(STR))
            };
            if self.rng.chance(30) {
                let width = Expr::call(self.functions.width, vec![lhs]);
                c.compare(op, width, Expr::int(1));
            } else {
                c.compare(op, lhs, rhs);
            }
            return;
        }
        if ints.is_empty() {
            return;
        }
        let x = Expr::var(self.rng.pick(&ints));
        let y = Expr::var(self.rng.pick(&ints));
        let lhs = match self.rng.below(6) {
            0 => x,
            1 => c.arith(ArithOp::Add, x, y),
            2 => c.arith(ArithOp::Rem, x, Expr::int(2)),
            3 => c.arith(ArithOp::Div, x, y),
            4 => Expr::call(self.functions.max, vec![x, y]),
            _ => c.arith(ArithOp::Sub, x, Expr::int(1)),
        };
        let rhs = if self.rng.chance(50) {
            Expr::var(self.rng.pick(&ints))
        } else {
            Expr::int(self.rng.below(self.domain as usize) as i64)
        };
        if op == CmpOp::Eq && lhs.as_var().is_none() && !inventing_equality {
            op = CmpOp::Le;
        }
        c.compare(op, lhs, rhs);
    }
}

fn functions() -> Functions {
    let mut table = Functions::new();
    table.push(|args| args[0].as_int().map(|x| Value::Int((x * 3 + 1) % 7)));
    table.push(|args| Some(args[0].clone().max(args[1].clone())));
    table.push(|args| {
        let x = args[0].as_int()?;
        (x != 0).then(|| Value::Int(12 / x))
    });
    table.push(|args| match &args[0] {
        Value::Str(text) => Some(Value::Int(text.len() as i128)),
        _ => None,
    });
    table
}

/// One target per parameterless rule set, and one or two instantiations of
/// each parameterized one over fresh inputs or fitting fact bases.
fn roots(
    program: &Program,
    rng: &mut Rng,
    inputs: &mut Inputs,
    domain: i64,
    strings: usize,
) -> Vec<Target> {
    let mut roots = Vec::new();
    for (index, relation) in program.relations.iter().enumerate() {
        let RelationKind::Rules(rules) = &relation.kind else {
            continue;
        };
        let id = RelId(index as u32);
        if rules.params.is_empty() {
            roots.push(Target::rel(id));
            continue;
        }
        for _ in 0..rng.range(1, 2) {
            let mut params = Vec::new();
            for param in &rules.params {
                let columns = program.relation(*param).column_types();
                let facts: Vec<RelId> = program
                    .ids()
                    .filter(|other| {
                        matches!(program.relation(*other).kind, RelationKind::Facts(_))
                            && program.relation(*other).column_types() == columns
                    })
                    .collect();
                if !facts.is_empty() && rng.chance(30) {
                    params.push(Target::rel(rng.pick(&facts)));
                } else {
                    let count = rng.range(0, 8);
                    let tuples: Vec<Tuple> = (0..count)
                        .map(|_| {
                            columns
                                .iter()
                                .map(|ty| match ty {
                                    ColumnType::Str => Value::str(STRINGS[rng.below(strings)]),
                                    _ => Value::int(rng.below(domain as usize) as i64),
                                })
                                .collect()
                        })
                        .collect();
                    params.push(inputs.add(columns, tuples));
                }
            }
            roots.push(Target::with(id, params));
        }
    }
    roots
}

/// The answer to a pattern, computed here rather than by the library.
fn expected_answer(extension: &BTreeSet<Tuple>, pattern: &[Option<Value>]) -> Answer {
    let mut out = BTreeSet::new();
    for tuple in extension {
        let mut keep = true;
        let mut free = Vec::new();
        for (value, wanted) in tuple.iter().zip(pattern) {
            match wanted {
                Some(wanted) if wanted != value => keep = false,
                Some(_) => {}
                None => free.push(value.clone()),
            }
        }
        if keep {
            out.insert(free);
        }
    }
    if pattern.iter().all(Option::is_some) {
        Answer::Bool(!out.is_empty())
    } else {
        Answer::Rows(out)
    }
}

#[derive(Default)]
struct Stats {
    cases: usize,
    accepted: usize,
    rejected: usize,
    recursive_components: usize,
    negations: usize,
    parameterized: usize,
    tuples: usize,
    queries: usize,
    derivations: usize,
    derivation_nodes: usize,
    largest_derivation: usize,
    refutations: usize,
    reordered: usize,
}

/// The program with every clause list and clause body in a random order.
fn shuffled(program: &Program, rng: &mut Rng) -> Program {
    fn shuffle<T>(items: &mut [T], rng: &mut Rng) {
        for index in (1..items.len()).rev() {
            items.swap(index, rng.below(index + 1));
        }
    }
    let mut out = program.clone();
    for relation in &mut out.relations {
        if let RelationKind::Rules(rules) = &mut relation.kind {
            shuffle(&mut rules.clauses, rng);
            for clause in &mut rules.clauses {
                shuffle(&mut clause.body, rng);
            }
        }
    }
    out
}

fn negation_count(program: &Program) -> usize {
    program
        .relations
        .iter()
        .filter_map(|relation| relation.rules())
        .flat_map(|rules| &rules.clauses)
        .flat_map(|clause| &clause.body)
        .filter(|literal| matches!(literal, fol_logic::Literal::Not(_)))
        .count()
}

fn run_case(seed: u64, mode: Mode, stats: &mut Stats) {
    let mut rng = Rng(seed);
    let gen = Gen::new(&mut rng, mode);
    let domain = gen.domain;
    let strings = gen.strings;
    let program = gen.build();
    stats.cases += 1;
    let checked = match check(&program) {
        Ok(checked) => checked,
        Err(errors) => {
            assert_eq!(
                mode,
                Mode::Unconstrained,
                "seed {seed}: generated stratified program rejected: {errors}\n{}",
                fol_logic::render::program(&program)
            );
            assert!(
                errors.errors().iter().all(|error| error.code().is_some()),
                "seed {seed}: well-formed program got a contract error: {errors}"
            );
            let codes: BTreeSet<&str> = errors.codes().into_iter().collect();
            let reordered = check(&shuffled(&program, &mut rng))
                .err()
                .map(|errors| errors.codes().into_iter().collect::<BTreeSet<_>>());
            assert_eq!(
                reordered,
                Some(codes),
                "seed {seed}: reordering changed the verdict\n{}",
                fol_logic::render::program(&program)
            );
            stats.rejected += 1;
            return;
        }
    };
    stats.accepted += 1;
    stats.recursive_components += checked.components().iter().filter(|c| c.recursive).count();
    stats.negations += negation_count(&program);

    let mut inputs = Inputs::new();
    let roots = roots(&program, &mut rng, &mut inputs, domain, strings);
    stats.parameterized += roots
        .iter()
        .filter(|root| matches!(root, Target::Rel { params, .. } if !params.is_empty()))
        .count();
    let functions = functions();
    let dump = || {
        format!(
            "seed {seed}\n{}\nroots: {:?}\ninputs: {:?}",
            fol_logic::render::program(&program),
            roots,
            inputs
        )
    };
    // Fuel above any terminating generated program's size; semi-naive first.
    let fuel = Some(200_000);
    let options = EvalOptions {
        provenance: true,
        fuel,
    };
    let eval = evaluate(&checked, &inputs, &functions, &roots, options)
        .unwrap_or_else(|error| panic!("semi-naive failed: {error}\n{}", dump()));
    let oracle: Database =
        reference::evaluate_with_fuel(&checked, &inputs, &functions, &roots, fuel)
            .unwrap_or_else(|error| panic!("reference failed: {error}\n{}", dump()));
    let database = eval.database();
    if database != oracle {
        for (target, expected) in &oracle {
            let found = database.get(target);
            if found != Some(expected) {
                panic!(
                    "engines disagree on {}: reference {expected:?}, semi-naive {found:?}\n{}",
                    fol_logic::render::target(&program, target),
                    dump()
                );
            }
        }
        panic!("engines evaluated different targets\n{}", dump());
    }

    if rng.chance(50) {
        let reordered = shuffled(&program, &mut rng);
        let rechecked = check(&reordered).unwrap_or_else(|errors| {
            panic!("reordering changed the verdict: {errors}\n{}", dump())
        });
        let again = evaluate(
            &rechecked,
            &inputs,
            &functions,
            &roots,
            EvalOptions::default(),
        )
        .expect("reordered program evaluates");
        assert_eq!(
            again.database(),
            oracle,
            "reordering changed answers\n{}",
            dump()
        );
        stats.reordered += 1;
    }

    for (target, extension) in &oracle {
        stats.tuples += extension.len();
        let columns = match target {
            Target::Input(index) => inputs.relations[*index].columns.clone(),
            Target::Rel { relation, .. } => program.relation(*relation).column_types(),
        };
        let samples: Vec<&Tuple> = extension.iter().collect();
        for _ in 0..3 {
            let pattern: Vec<Option<Value>> = columns
                .iter()
                .enumerate()
                .map(|(column, ty)| {
                    if !rng.chance(50) {
                        return None;
                    }
                    if !samples.is_empty() && rng.chance(70) {
                        Some(samples[rng.below(samples.len())][column].clone())
                    } else {
                        Some(match ty {
                            ColumnType::Str => Value::str(STRINGS[rng.below(strings)]),
                            _ => Value::int(rng.below(domain as usize + 2) as i64),
                        })
                    }
                })
                .collect();
            let answer = eval.query(target, &pattern).expect("pattern fits");
            assert_eq!(
                answer,
                expected_answer(extension, &pattern),
                "query {pattern:?} on {target:?}\n{}",
                dump()
            );
            stats.queries += 1;
        }

        for _ in 0..2 {
            if samples.is_empty() {
                break;
            }
            let tuple = samples[rng.below(samples.len())];
            let Explanation::Holds {
                derivation,
                closed_world,
            } = eval.explain(target, tuple).expect("explains")
            else {
                panic!(
                    "{tuple:?} is in {target:?} but has no derivation\n{}",
                    dump()
                );
            };
            assert_eq!(derivation.root().tuple, *tuple);
            assert_eq!(derivation.root().target, *target);
            if let Err(why) = derivation.verify(&checked, &inputs, &functions, &closed_world) {
                panic!(
                    "derivation of {tuple:?} in {target:?} rejected: {why}\n{}",
                    dump()
                );
            }
            for (world, tuples) in &closed_world.relations {
                let reference: Vec<Tuple> = oracle[world].iter().cloned().collect();
                assert_eq!(*tuples, reference, "closed world of {world:?}\n{}", dump());
            }
            stats.derivations += 1;
            stats.derivation_nodes += derivation.nodes.len();
            stats.largest_derivation = stats.largest_derivation.max(derivation.nodes.len());
        }

        let absent: Tuple = columns
            .iter()
            .map(|ty| match ty {
                ColumnType::Str => Value::str(STRINGS[rng.below(strings)]),
                _ => Value::int(rng.below(domain as usize + 1) as i64),
            })
            .collect();
        if !extension.contains(&absent) && rng.chance(40) {
            let Explanation::Absent { closed_world } =
                eval.explain(target, &absent).expect("explains")
            else {
                panic!(
                    "{absent:?} is not in {target:?} but was derived\n{}",
                    dump()
                );
            };
            if let Err(why) = closed_world.verify_closed(&checked, &inputs, &functions) {
                panic!(
                    "closed world for {absent:?} in {target:?} rejected: {why}\n{}",
                    dump()
                );
            }
            assert!(!closed_world
                .get(target)
                .expect("queried target listed")
                .contains(&absent));
            for (world, tuples) in &closed_world.relations {
                assert_eq!(*tuples, oracle[world].iter().cloned().collect::<Vec<_>>());
            }
            stats.refutations += 1;
        }
    }
}

fn cases(default: usize) -> usize {
    std::env::var("FOL_LOGIC_CASES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(default)
}

fn run_lane(name: &str, base: u64, mode: Mode, count: usize) -> Stats {
    let offset = match std::env::var("FOL_LOGIC_CASE_OFFSET") {
        Ok(value) => value
            .parse::<u64>()
            .expect("FOL_LOGIC_CASE_OFFSET must be an unsigned integer"),
        Err(std::env::VarError::NotPresent) => 0,
        Err(error) => panic!("FOL_LOGIC_CASE_OFFSET: {error}"),
    };
    assert!(
        count > 0
            && offset
                .checked_add(count as u64)
                .is_some_and(|end| end <= 1_000_003),
        "logic lane range must stay inside its seed partition"
    );
    let start = base * 1_000_003 + offset;
    let mut stats = Stats::default();
    for case in 0..count {
        run_case(start + case as u64, mode, &mut stats);
    }
    if offset != 0 {
        eprintln!("{name}: seed range {start}..{}", start + count as u64);
    }
    eprintln!(
        "{name}: {} cases, {} accepted, {} rejected; {} recursive components, {} negations, {} parameterized roots; {} tuples, {} queries, {} derivations ({} nodes, largest {}), {} refutations, {} reordered",
        stats.cases,
        stats.accepted,
        stats.rejected,
        stats.recursive_components,
        stats.negations,
        stats.parameterized,
        stats.tuples,
        stats.queries,
        stats.derivations,
        stats.derivation_nodes,
        stats.largest_derivation,
        stats.refutations,
        stats.reordered
    );
    stats
}

#[test]
fn stratified_programs_lane_1() {
    let stats = run_lane("stratified-1", 1, Mode::Stratified, cases(1500));
    assert!(stats.recursive_components > 0 && stats.negations > 0 && stats.parameterized > 0);
}

#[test]
fn stratified_programs_lane_2() {
    run_lane("stratified-2", 2, Mode::Stratified, cases(1500));
}

#[test]
fn stratified_programs_lane_3() {
    run_lane("stratified-3", 3, Mode::Stratified, cases(1500));
}

#[test]
fn stratified_programs_lane_4() {
    run_lane("stratified-4", 4, Mode::Stratified, cases(1500));
}

#[test]
fn unconstrained_programs_lane_1() {
    let stats = run_lane("unconstrained-1", 11, Mode::Unconstrained, cases(1500));
    assert!(stats.accepted > 0 && stats.rejected > 0);
}

#[test]
fn unconstrained_programs_lane_2() {
    run_lane("unconstrained-2", 12, Mode::Unconstrained, cases(1500));
}
