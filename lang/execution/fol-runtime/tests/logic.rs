//! `fol_runtime::logic` driven the way emitted clause plans drive it, checked
//! against `fol-logic`'s reference evaluator on the same facts.

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use fol_logic::plan::{Op, Version};
use fol_logic::{
    check, reference, ColumnType, Functions, Inputs, ProgramBuilder, RelId, Target, Term, Value,
};
use fol_runtime::logic::{Index, Recursive, RecursiveIndex, Relation};
use fol_runtime::memo::FolStr;

const INT: ColumnType = ColumnType::INT;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> i64 {
        (self.next() % bound) as i64
    }
}

fn random_edges(seed: u64, nodes: u64, count: usize) -> Relation<(i64, i64)> {
    let mut rng = Rng(seed);
    let mut edges = Relation::new();
    while edges.len() < count {
        edges.add((rng.below(nodes), rng.below(nodes)));
    }
    edges
}

/// `reach(a, b) :- edges(a, b).` and
/// `reach(a, b) :- edges(a, m) and reach(m, b).`, whose delta plan scans
/// `reach`'s delta and probes `edges` on its second column.
fn reach_linear(edges: &Relation<(i64, i64)>) -> Relation<(i64, i64)> {
    let edges_by_to = Index::of(edges, |edge: &(i64, i64)| edge.1);
    let mut reach = Recursive::new();
    for &(a, b) in edges {
        reach.insert((a, b));
    }
    while reach.advance() {
        for &(m, b) in reach.recent() {
            for &(a, _) in edges_by_to.get(&m) {
                reach.insert((a, b));
            }
        }
    }
    reach.complete()
}

/// `path(x, z) :- edges(x, z).` and `path(x, z) :- path(x, y) and path(y, z).`
/// Delta at the first goal probes the full second; delta at the second goal
/// probes the old first.
fn path_nonlinear(edges: &Relation<(i64, i64)>) -> Relation<(i64, i64)> {
    let mut path = Recursive::new();
    let mut by_from = RecursiveIndex::new(|edge: &(i64, i64)| edge.0);
    let mut by_to = RecursiveIndex::new(|edge: &(i64, i64)| edge.1);
    for &edge in edges {
        path.insert(edge);
    }
    while path.advance() {
        by_from.track(&path);
        by_to.track(&path);
        for &(x, y) in path.recent() {
            for &(_, z) in by_from.full(&y) {
                path.insert((x, z));
            }
        }
        for &(y, z) in path.recent() {
            for &(x, _) in by_to.old(&y) {
                path.insert((x, z));
            }
        }
    }
    path.complete()
}

type Pairs = Relation<(i64, i64)>;

/// `odd(a, b) :- edges(a, b).`, `odd(a, b) :- edges(a, m) and even(m, b).`,
/// `even(a, b) :- edges(a, m) and odd(m, b).`: one component, two members.
fn odd_even(edges: &Pairs) -> (Pairs, Pairs) {
    let edges_by_to = Index::of(edges, |edge: &(i64, i64)| edge.1);
    let mut odd = Recursive::new();
    let mut even = Recursive::new();
    for &edge in edges {
        odd.insert(edge);
    }
    while odd.advance() | even.advance() {
        for &(m, b) in even.recent() {
            for &(a, _) in edges_by_to.get(&m) {
                odd.insert((a, b));
            }
        }
        for &(m, b) in odd.recent() {
            for &(a, _) in edges_by_to.get(&m) {
                even.insert((a, b));
            }
        }
    }
    (odd.complete(), even.complete())
}

struct Closures {
    program: fol_logic::Program,
    reach: RelId,
    path: RelId,
    odd: RelId,
    even: RelId,
}

fn closures(edges: &Relation<(i64, i64)>) -> Closures {
    let mut b = ProgramBuilder::new();
    let facts = b.facts(
        "edges",
        &[("from", INT), ("to", INT)],
        edges
            .iter()
            .map(|&(x, y)| vec![Value::int(x), Value::int(y)]),
    );
    let binary = [("a", INT), ("b", INT)];

    let reach = b.rules("reach", &binary);
    let mut c = b.clause(reach);
    let [x, y] = c.heads();
    c.goal(facts, [x, y]);
    b.add(c);
    let mut c = b.clause(reach);
    let [x, y] = c.heads();
    let m = c.exi("m", INT);
    c.goal(facts, [x, m]);
    c.goal(reach, [m, y]);
    b.add(c);

    let path = b.rules("path", &binary);
    let mut c = b.clause(path);
    let [x, z] = c.heads();
    c.goal(facts, [x, z]);
    b.add(c);
    let mut c = b.clause(path);
    let [x, z] = c.heads();
    let y = c.exi("y", INT);
    c.goal(path, [x, y]);
    c.goal(path, [y, z]);
    b.add(c);

    let odd = b.rules("odd", &binary);
    let even = b.rules("even", &binary);
    let mut c = b.clause(odd);
    let [x, y] = c.heads();
    c.goal(facts, [x, y]);
    b.add(c);
    for (head, other) in [(odd, even), (even, odd)] {
        let mut c = b.clause(head);
        let [x, y] = c.heads();
        let m = c.exi("m", INT);
        c.goal(facts, [x, m]);
        c.goal(other, [m, y]);
        b.add(c);
    }
    Closures {
        program: b.finish(),
        reach,
        path,
        odd,
        even,
    }
}

fn as_pairs(tuples: &BTreeSet<Vec<Value>>) -> Relation<(i64, i64)> {
    tuples
        .iter()
        .map(|tuple| {
            let int = |value: &Value| value.as_int().expect("int column") as i64;
            (int(&tuple[0]), int(&tuple[1]))
        })
        .collect()
}

#[test]
fn generated_style_closures_match_the_reference_evaluator() {
    for (seed, nodes, count) in [(7, 12, 20), (8, 30, 45), (9, 40, 70), (10, 5, 25)] {
        let edges = random_edges(seed, nodes, count);
        let closures = closures(&edges);
        let checked = check(&closures.program).expect("closure program checks");
        let roots = [
            Target::rel(closures.reach),
            Target::rel(closures.path),
            Target::rel(closures.odd),
            Target::rel(closures.even),
        ];
        let oracle = reference::evaluate(&checked, &Inputs::new(), &Functions::new(), &roots)
            .expect("reference evaluates");
        let expected = |relation: RelId| as_pairs(&oracle[&Target::rel(relation)]);

        assert_eq!(
            reach_linear(&edges),
            expected(closures.reach),
            "seed {seed}"
        );
        assert_eq!(
            path_nonlinear(&edges),
            expected(closures.path),
            "seed {seed}"
        );
        let (odd, even) = odd_even(&edges);
        assert_eq!(odd, expected(closures.odd), "seed {seed}");
        assert_eq!(even, expected(closures.even), "seed {seed}");
        assert_eq!(reach_linear(&edges), path_nonlinear(&edges));
    }
}

#[test]
fn the_hand_written_loops_follow_the_clause_plans() {
    let closures = closures(&random_edges(1, 4, 4));
    let checked = check(&closures.program).unwrap();
    assert_eq!(
        checked.plan(closures.reach, 1, Some(1)).ops,
        [
            Op::Join {
                literal: 1,
                version: Version::Delta,
                bound: 0
            },
            Op::Join {
                literal: 0,
                version: Version::Full,
                bound: 0b10
            },
        ]
    );
    assert_eq!(
        checked.plan(closures.path, 1, Some(0)).ops,
        [
            Op::Join {
                literal: 0,
                version: Version::Delta,
                bound: 0
            },
            Op::Join {
                literal: 1,
                version: Version::Full,
                bound: 0b01
            },
        ]
    );
    assert_eq!(
        checked.plan(closures.path, 1, Some(1)).ops,
        [
            Op::Join {
                literal: 1,
                version: Version::Delta,
                bound: 0
            },
            Op::Join {
                literal: 0,
                version: Version::Old,
                bound: 0b10
            },
        ]
    );
}

#[test]
fn antijoins_match_the_reference_evaluator() {
    let people: Relation<FolStr> = ["ann", "bob", "cid", "dee"]
        .into_iter()
        .map(FolStr::from)
        .collect();
    let likes: Relation<(FolStr, FolStr)> = [("ann", "bob"), ("bob", "bob"), ("dee", "ann")]
        .into_iter()
        .map(|(a, b)| (FolStr::from(a), FolStr::from(b)))
        .collect();

    // `lonely(a) :- people(a) and not likes(a, _).`
    let likes_by_a = Index::of(&likes, |pair: &(FolStr, FolStr)| pair.0.clone());
    let mut lonely = Relation::new();
    for a in &people {
        if !likes_by_a.contains_key(a) {
            lonely.add(a.clone());
        }
    }

    let mut b = ProgramBuilder::new();
    let rule = b.rules("lonely", &[("a", ColumnType::Str)]);
    let people_param = b.param(rule, "people", &[("p", ColumnType::Str)]);
    let likes_param = b.param(
        rule,
        "likes",
        &[("a", ColumnType::Str), ("b", ColumnType::Str)],
    );
    let mut c = b.clause(rule);
    let [a] = c.heads();
    c.goal(people_param, [a]);
    c.absent(likes_param, [Term::Var(a), Term::Wildcard]);
    b.add(c);
    let checked = check(&b.finish()).unwrap();
    let mut inputs = Inputs::new();
    let people_in = inputs.add(
        vec![ColumnType::Str],
        people.iter().map(|p| vec![Value::str(p.as_str())]),
    );
    let likes_in = inputs.add(
        vec![ColumnType::Str, ColumnType::Str],
        likes
            .iter()
            .map(|(x, y)| vec![Value::str(x.as_str()), Value::str(y.as_str())]),
    );
    let target = Target::with(rule, vec![people_in, likes_in]);
    let oracle = reference::evaluate(
        &checked,
        &inputs,
        &Functions::new(),
        std::slice::from_ref(&target),
    )
    .unwrap();
    let expected: Relation<FolStr> = oracle[&target]
        .iter()
        .map(|tuple| match &tuple[0] {
            Value::Str(text) => FolStr::from(&**text),
            other => panic!("string column held {other:?}"),
        })
        .collect();
    assert_eq!(lonely, expected);
    assert_eq!(lonely.into_set().len(), 1);
}

/// The same closure as [`reach_linear`], written directly over hash sets and
/// adjacency vectors: the baseline the runtime is measured against.
fn reach_baseline(edges: &Relation<(i64, i64)>, nodes: usize) -> HashSet<(i64, i64)> {
    let mut predecessors: Vec<Vec<i64>> = vec![Vec::new(); nodes];
    for &(a, m) in edges {
        predecessors[m as usize].push(a);
    }
    let mut known: HashSet<(i64, i64)> = edges.iter().copied().collect();
    let mut delta: Vec<(i64, i64)> = known.iter().copied().collect();
    while !delta.is_empty() {
        let mut next = Vec::new();
        for &(m, b) in &delta {
            for &a in &predecessors[m as usize] {
                if known.insert((a, b)) {
                    next.push((a, b));
                }
            }
        }
        delta = next;
    }
    known
}

#[test]
fn transitive_closure_over_ten_thousand_edges() {
    // Debug builds run a tenth of the graph; `cargo test --release` runs the
    // 10,000-edge budget case.
    let (nodes, count, budget) = if cfg!(debug_assertions) {
        (300, 1_000, Duration::from_secs(60))
    } else {
        (1_000, 10_000, Duration::from_secs(10))
    };
    let edges = random_edges(2026, nodes as u64, count);

    let started = Instant::now();
    let reach = reach_linear(&edges);
    let runtime = started.elapsed();

    let started = Instant::now();
    let baseline = reach_baseline(&edges, nodes);
    let hand = started.elapsed();

    eprintln!(
        "transitive closure: {count} edges over {nodes} nodes -> {} tuples; fol_runtime::logic {runtime:?}, hand-written loop {hand:?}",
        reach.len()
    );
    assert_eq!(reach.len(), baseline.len());
    assert!(reach.iter().all(|pair| baseline.contains(pair)));
    assert!(
        runtime < budget,
        "closure took {runtime:?}, budget {budget:?}"
    );
}
