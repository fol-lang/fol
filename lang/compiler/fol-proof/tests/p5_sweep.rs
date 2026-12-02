//! The P5 positivity sweep: every accepted program of `fol-logic`'s
//! hand-written tests, and thousands of programs from a mirror of its
//! differential generator, translate into inductive blocks the kernel
//! accepts; on a sample of ground queries, `evl`'s verdict equals the
//! reference evaluator's, and the opposite verdict is refused. Half of the
//! queries pass each fact base a relation parameter reads as the relation
//! literal of its tuples.
//!
//! Fixed seeds. `FOL_P5_CASES` scales the generated case count.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use common::*;
use fol_logic::{
    check, reference, ArithOp, CheckedProgram, ClauseBuilder, CmpOp, ColumnType, Expr, FunId,
    Functions, Inputs, IntType, Program, ProgramBuilder, RelId, RelationKind, Target, Term, Tuple,
    Value, VarId,
};
use fol_proof::text::read_module;
use fol_proof::{FunctionModel, LogicFunctions, Session};

const INT: ColumnType = ColumnType::INT;
const STR: ColumnType = ColumnType::Str;
const STRINGS: [&str; 4] = ["a", "b", "c", "d"];

/// Kernel models of the generator's functions and of `double`.
const MODELS: &str = r#"
(namespace gen)
(fun mix () ((x big)) big (rel::tmod (+ (* x 3) 1) 7))
(fun max () ((x big) (y big)) big (if (<= x y) y x))
(fun inverse () ((x big)) big (rel::tdiv 12 x))
(fun inverse_ok () ((x big)) prp (!= x 0))
(fun width () ((s str)) big (lst::len (. s data)))
(fun double () ((x big)) big (* x 2))
"#;

fn model(value: &str, defined: Option<&str>) -> FunctionModel {
    FunctionModel {
        value: value.to_string(),
        defined: defined.map(str::to_string),
    }
}

fn gen_functions() -> Functions {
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

fn gen_models() -> LogicFunctions {
    LogicFunctions {
        models: vec![
            model("gen::mix", None),
            model("gen::max", None),
            model("gen::inverse", Some("gen::inverse_ok")),
            model("gen::width", None),
        ],
        engine: Arc::new(gen_functions),
    }
}

fn base_session() -> Session {
    let mut s = session();
    let m = read_module("models", MODELS).expect("models parse");
    let r = s.check_module(&m);
    assert_ok(&r);
    s
}

// ------------------------------------------------------------------ the generator (mirrored)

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

// ------------------------------------------------------------------ the hand-written programs (mirrored)

fn s(v: &str) -> Value {
    Value::str(v)
}

fn i(v: i64) -> Value {
    Value::int(v)
}

fn edges_facts(b: &mut ProgramBuilder) -> RelId {
    b.facts(
        "edges",
        &[("from", INT), ("to", INT)],
        [(1, 2), (2, 3)].map(|(x, y)| vec![i(x), i(y)]),
    )
}

fn node_facts(b: &mut ProgramBuilder) -> RelId {
    b.facts("node", &[("n", INT)], (1..=3).map(|n| vec![i(n)]))
}

fn family(b: &mut ProgramBuilder) {
    let pairs = [
        ("albert", "bob"),
        ("albert", "betty"),
        ("bob", "carl"),
        ("bob", "tom"),
        ("betty", "dora"),
        ("carl", "eve"),
    ];
    let parent = b.facts(
        "parent",
        &[("p", STR), ("c", STR)],
        pairs.iter().map(|(p, c)| vec![s(p), s(c)]),
    );
    let grandparent = b.rules("grandparent", &[("g", STR), ("c", STR)]);
    let mut c = b.clause(grandparent).label("via");
    let [g, ch] = c.heads();
    let p = c.exi("p", STR);
    c.goal(parent, [g, p]);
    c.goal(parent, [p, ch]);
    b.add(c);
    let ancestor = b.rules("ancestor", &[("a", STR), ("d", STR)]);
    let mut c = b.clause(ancestor).label("direct");
    let [a, d] = c.heads();
    c.goal(parent, [a, d]);
    b.add(c);
    let mut c = b.clause(ancestor).label("step");
    let [a, d] = c.heads();
    let m = c.exi("m", STR);
    c.goal(parent, [a, m]);
    c.goal(ancestor, [m, d]);
    b.add(c);
}

/// `reach` over `graph`, and `from_one`; returns `from_one`.
fn reach(b: &mut ProgramBuilder) -> RelId {
    let graph = b.facts(
        "graph",
        &[("from", INT), ("to", INT)],
        [(1, 2), (2, 3), (3, 1), (4, 5)].map(|(x, y)| vec![i(x), i(y)]),
    );
    let reach = b.rules("reach", &[("a", INT), ("b", INT)]);
    let edges = b.param(reach, "edges", &[("from", INT), ("to", INT)]);
    let mut c = b.clause(reach);
    let [a, bb] = c.heads();
    c.goal(edges, [a, bb]);
    b.add(c);
    let mut c = b.clause(reach);
    let [a, bb] = c.heads();
    let m = c.exi("m", INT);
    c.goal(edges, [a, m]);
    c.goal_with(reach, &[edges], [m, bb]);
    b.add(c);
    let from_one = b.rules("from_one", &[("b", INT)]);
    let mut c = b.clause(from_one);
    let [bb] = c.heads();
    c.goal_with(reach, &[graph], [Term::int(1), Term::Var(bb)]);
    b.add(c);
    from_one
}

/// Every accepted program of `fol-logic/tests/programs.rs`, with the
/// function models the ones calling functions need.
fn hand_written() -> Vec<(&'static str, Program, LogicFunctions)> {
    let mut out = Vec::new();
    let plain = LogicFunctions::default;

    let mut b = ProgramBuilder::new();
    family(&mut b);
    out.push(("family", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    reach(&mut b);
    out.push(("reach", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    let lonely = b.rules("lonely", &[("a", STR)]);
    let people = b.param(lonely, "people", &[("p", STR)]);
    let likes = b.param(lonely, "likes", &[("a", STR), ("b", STR)]);
    let mut c = b.clause(lonely);
    let [a] = c.heads();
    c.goal(people, [a]);
    c.absent(likes, [Term::Var(a), Term::Wildcard]);
    b.add(c);
    b.facts(
        "folk",
        &[("p", STR)],
        ["ann", "bob", "cid"].map(|p| vec![s(p)]),
    );
    b.facts(
        "fond",
        &[("a", STR), ("b", STR)],
        [("ann", "bob"), ("bob", "bob")].map(|(x, y)| vec![s(x), s(y)]),
    );
    out.push(("lonely", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    let from_one = reach(&mut b);
    let node_rel = b.facts("node", &[("n", INT)], (1..=5).map(|n| vec![i(n)]));
    let unreachable = b.rules("unreachable", &[("b", INT)]);
    let mut c = b.clause(unreachable);
    let [x] = c.heads();
    c.goal(node_rel, [x]);
    c.absent(from_one, [x]);
    b.add(c);
    out.push(("strata", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    let edges = edges_facts(&mut b);
    let succ = b.rules("succ", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(succ);
    let [a, bb] = c.heads();
    let k = c.exi("k", INT);
    c.goal(edges, [a, k]);
    let next = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(bb), next);
    b.add(c);
    let short = b.rules("short", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(short);
    let [a, bb] = c.heads();
    c.goal(edges, [a, bb]);
    b.add(c);
    let mut c = b.clause(short);
    let [a, bb] = c.heads();
    let m = c.exi("m", INT);
    c.goal(short, [a, m]);
    c.goal(edges, [m, bb]);
    let sum = c.arith(ArithOp::Add, Expr::var(a), Expr::var(bb));
    c.compare(CmpOp::Lt, sum, Expr::int(5));
    b.add(c);
    out.push(("bounded", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    let u8_ty = ColumnType::Int(IntType::U8);
    let small = b.facts("small", &[("v", u8_ty)], [vec![i(254)], vec![i(255)]]);
    let next = b.rules("next", &[("v", u8_ty)]);
    let mut c = b.clause(next);
    let [v] = c.heads();
    let k = c.exi("k", u8_ty);
    c.goal(small, [k]);
    let plus = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(v), plus);
    b.add(c);
    let ratio = b.rules("ratio", &[("v", INT)]);
    let mut c = b.clause(ratio);
    let [v] = c.heads();
    let k = c.exi("k", u8_ty);
    c.goal(small, [k]);
    let zero = Expr::arith(ArithOp::Sub, IntType::I64, Expr::int(3), Expr::int(3));
    let quotient = Expr::arith(ArithOp::Div, IntType::I64, Expr::int(10), zero);
    c.compare(CmpOp::Eq, Expr::var(v), quotient);
    b.add(c);
    out.push(("undefined", b.finish(), plain()));

    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let double = b.function("double", &[INT], INT);
    let doubled = b.rules("doubled", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(doubled);
    let [a, bb] = c.heads();
    c.goal(node, [a]);
    c.compare(
        CmpOp::Eq,
        Expr::var(bb),
        Expr::call(double, vec![Expr::var(a)]),
    );
    b.add(c);
    let doubling = LogicFunctions {
        models: vec![model("gen::double", None)],
        engine: Arc::new(|| {
            let mut f = Functions::new();
            f.push(|args| args[0].as_int().map(|x| Value::Int(x * 2)));
            f
        }),
    };
    out.push(("functions", b.finish(), doubling));

    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let edges = edges_facts(&mut b);
    let r = b.rules("r", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(r);
    let [a, bb] = c.heads();
    c.absent(edges, [Term::Var(a), Term::Wildcard]);
    c.compare(CmpOp::Eq, Expr::var(bb), Expr::var(a));
    c.goal(node, [a]);
    b.add(c);
    out.push(("plans", b.finish(), plain()));
    out
}

// ------------------------------------------------------------------ the sweep

#[derive(Default)]
struct Stats {
    programs: usize,
    rejected: usize,
    blocks: usize,
    recursive: usize,
    mutual: usize,
    queries: usize,
    holds: usize,
    absent: usize,
    /// Queries that pass a relation literal to a relation parameter.
    literal: usize,
    refused: usize,
    rechecked: usize,
}

/// One instance per rule set: its relation parameters bound to the first
/// fact bases with fitting columns.
fn query_targets(program: &Program) -> Vec<Target> {
    let mut out = Vec::new();
    'rels: for (index, rel) in program.relations.iter().enumerate() {
        let RelationKind::Rules(rules) = &rel.kind else {
            continue;
        };
        let mut params = Vec::new();
        for p in &rules.params {
            let cols = program.relation(*p).column_types();
            let fact = program.ids().find(|id| {
                matches!(program.relation(*id).kind, RelationKind::Facts(_))
                    && program.relation(*id).column_types() == cols
            });
            match fact {
                Some(f) => params.push(Target::rel(f)),
                None => continue 'rels,
            }
        }
        out.push(Target::with(RelId(index as u32), params));
    }
    out
}

fn render_value(v: &Value) -> String {
    match v {
        Value::Int(n) if *n < 0 => format!("(neg {})", n.unsigned_abs()),
        Value::Int(n) => n.to_string(),
        Value::Str(t) => format!("{t:?}"),
        Value::Bol(b) => b.to_string(),
        Value::Chr(c) => format!("{:?}", c.to_string()),
    }
}

/// The tuples of a fact base as a relation literal.
fn render_literal(tuples: &[Tuple]) -> String {
    let rows: Vec<String> = tuples
        .iter()
        .map(|t| {
            let vals: Vec<String> = t.iter().map(render_value).collect();
            format!("(seq {})", vals.join(" "))
        })
        .collect();
    format!("(seq {})", rows.join(" "))
}

/// `target` as a query head; with `literals`, a fact base passed to a
/// relation parameter is written as the relation literal of its tuples.
fn render_target(program: &Program, ns: &str, target: &Target, literals: bool) -> String {
    let Target::Rel { relation, params } = target else {
        unreachable!("queries name relations")
    };
    let mut out = format!("{ns}::{}", program.relation(*relation).name);
    for p in params {
        if let (true, Target::Rel { relation, params }) = (literals, p) {
            if let (RelationKind::Facts(tuples), true) =
                (&program.relation(*relation).kind, params.is_empty())
            {
                out.push(' ');
                out.push_str(&render_literal(tuples));
                continue;
            }
        }
        let inner = render_target(program, ns, p, literals);
        if matches!(p, Target::Rel { params, .. } if !params.is_empty()) {
            out.push_str(&format!(" ({inner})"));
        } else {
            out.push_str(&format!(" {inner}"));
        }
    }
    out
}

fn query_text(
    program: &Program,
    target: &Target,
    tuple: &Tuple,
    holds: bool,
    literals: bool,
) -> String {
    let mut q = render_target(program, "p", target, literals);
    for v in tuple {
        q.push(' ');
        q.push_str(&render_value(v));
    }
    if holds {
        format!("({q})")
    } else {
        format!("(not ({q}))")
    }
}

/// Mounts `program` in a copy of `base`, then decides `queries` ground
/// queries with `evl` against the reference evaluator; with `recheck`, the
/// whole session re-checks in a fresh kernel.
#[allow(clippy::too_many_arguments)]
fn sweep_one(
    base: &Session,
    label: &str,
    program: &Program,
    functions: &LogicFunctions,
    rng: &mut Rng,
    queries: usize,
    domain: i64,
    recheck: bool,
    stats: &mut Stats,
) {
    let checked: CheckedProgram = match check(program) {
        Ok(c) => c,
        Err(_) => {
            stats.rejected += 1;
            return;
        }
    };
    stats.programs += 1;
    let dump = || fol_logic::render::program(program);
    let mut s = base.clone();
    let report = s
        .mount_logic(&["p"], &checked, functions)
        .unwrap_or_else(|e| panic!("{label}: the kernel rejected a block: {e}\n{}", dump()));
    stats.blocks += report.blocks;
    stats.recursive += checked.components().iter().filter(|c| c.recursive).count();
    stats.mutual += checked
        .components()
        .iter()
        .filter(|c| c.relations.len() > 1)
        .count();
    if queries == 0 {
        return;
    }
    let targets = query_targets(program);
    if targets.is_empty() {
        return;
    }
    let engine = (functions.engine)();
    let db = reference::evaluate(&checked, &Inputs::new(), &engine, &targets)
        .unwrap_or_else(|e| panic!("{label}: reference failed: {e}\n{}", dump()));
    let inhabited: Vec<&Target> = targets.iter().filter(|t| !db[*t].is_empty()).collect();
    let mut text = String::new();
    let mut expected = Vec::new();
    for n in 0..queries {
        let target = if n % 2 == 0 && !inhabited.is_empty() {
            inhabited[rng.below(inhabited.len())]
        } else {
            &targets[rng.below(targets.len())]
        };
        let extension: &BTreeSet<Tuple> = &db[target];
        let Target::Rel { relation, .. } = target else {
            continue;
        };
        let cols = program.relation(*relation).column_types();
        let tuple: Tuple = if n % 2 == 0 && !extension.is_empty() {
            extension
                .iter()
                .nth(rng.below(extension.len()))
                .cloned()
                .unwrap_or_default()
        } else {
            cols.iter()
                .map(|ty| match ty {
                    ColumnType::Str => Value::str(STRINGS[rng.below(STRINGS.len())]),
                    _ => Value::int(rng.below(domain as usize + 2) as i64),
                })
                .collect()
        };
        let holds = extension.contains(&tuple);
        let literals = matches!(n % 4, 1 | 2);
        if literals && matches!(target, Target::Rel { params, .. } if !params.is_empty()) {
            stats.literal += 1;
        }
        let name = format!("q{n}");
        text.push_str(&format!(
            "(thm {name} () () {} evl)\n",
            query_text(program, target, &tuple, holds, literals)
        ));
        expected.push((name.clone(), holds));
        if n == 0 {
            let wrong = format!("w{n}");
            text.push_str(&format!(
                "(thm {wrong} () () {} evl)\n",
                query_text(program, target, &tuple, !holds, true)
            ));
        }
    }
    let m = read_module(label, &text).unwrap_or_else(|e| panic!("{label}: {e}\n{text}"));
    let r = s.check_module(&m);
    for (name, holds) in &expected {
        if !r.accepted.contains(name) {
            let why: Vec<String> = r
                .errors
                .iter()
                .filter(|e| e.decl == *name)
                .map(|e| e.to_string())
                .collect();
            panic!(
                "{label}: `evl` disagrees with the reference on {name} (holds: {holds}): {why:?}\n{text}\n{}",
                dump()
            );
        }
        stats.queries += 1;
        if *holds {
            stats.holds += 1;
        } else {
            stats.absent += 1;
        }
    }
    let refused: Vec<&fol_proof::ProofError> = r
        .errors
        .iter()
        .filter(|e| e.decl.starts_with('w'))
        .collect();
    assert_eq!(
        refused.len(),
        1,
        "{label}: the opposite verdict was not refused\n{text}"
    );
    assert!(
        refused[0].to_string().contains("is false"),
        "{label}: {}",
        refused[0]
    );
    stats.refused += 1;
    if recheck {
        s.recheck_fresh()
            .unwrap_or_else(|e| panic!("{label}: fresh re-check failed: {e}"));
        stats.rechecked += 1;
    }
}

fn cases(default: usize) -> usize {
    std::env::var("FOL_P5_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn generated_lane(name: &str, base_seed: u64, mode: Mode, count: usize, queries: usize) -> Stats {
    let base = base_session();
    let models = gen_models();
    let mut stats = Stats::default();
    for case in 0..count {
        let seed = base_seed.wrapping_mul(1_000_003).wrapping_add(case as u64);
        let mut rng = Rng(seed);
        let gen = Gen::new(&mut rng, mode);
        let domain = gen.domain;
        let program = gen.build();
        let q = if case % 4 == 0 { queries } else { 0 };
        sweep_one(
            &base,
            &format!("{name} seed {seed}"),
            &program,
            &models,
            &mut rng,
            q,
            domain,
            case % 80 == 0,
            &mut stats,
        );
    }
    eprintln!(
        "{name}: {} programs translated ({} rejected by the checker), {} blocks ({} recursive, {} mutual); {} ground queries agree with the reference ({} hold, {} absent, {} over relation literals), {} opposite verdicts refused; {} sessions re-checked fresh",
        stats.programs,
        stats.rejected,
        stats.blocks,
        stats.recursive,
        stats.mutual,
        stats.queries,
        stats.holds,
        stats.absent,
        stats.literal,
        stats.refused,
        stats.rechecked
    );
    stats
}

#[test]
fn hand_written_programs_translate_and_decide() {
    let base = base_session();
    let mut stats = Stats::default();
    let mut rng = Rng(7);
    let mut seen = BTreeMap::new();
    for (label, program, functions) in hand_written() {
        sweep_one(
            &base, label, &program, &functions, &mut rng, 8, 6, true, &mut stats,
        );
        seen.insert(label, ());
    }
    assert_eq!(seen.len(), 8);
    assert_eq!(stats.programs, 8);
    assert_eq!(stats.rejected, 0);
    assert!(stats.queries >= 48, "{} queries", stats.queries);
}

#[test]
fn generated_stratified_programs_lane_1() {
    let stats = generated_lane("stratified-1", 1, Mode::Stratified, cases(1000), 4);
    assert_eq!(stats.rejected, 0);
    assert!(stats.recursive > 0 && stats.mutual > 0 && stats.absent > 0 && stats.holds > 0);
    assert!(stats.literal > 0, "no query passed a relation literal");
}

#[test]
fn generated_stratified_programs_lane_2() {
    let stats = generated_lane("stratified-2", 2, Mode::Stratified, cases(1000), 4);
    assert_eq!(stats.rejected, 0);
}

#[test]
fn generated_stratified_programs_lane_3() {
    let stats = generated_lane("stratified-3", 3, Mode::Stratified, cases(1000), 4);
    assert_eq!(stats.rejected, 0);
}

#[test]
fn generated_unconstrained_programs() {
    let stats = generated_lane("unconstrained", 11, Mode::Unconstrained, cases(1000), 4);
    assert!(stats.programs > 0 && stats.rejected > 0);
}
