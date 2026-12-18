//! The V5_LOGIC acceptance programs: family tree, reachability through a
//! relation parameter, `lonely`, and one rejected program per Q-code.

use std::collections::BTreeSet;

use fol_logic::error::{ArityKind, FixityViolation, InventionSite, UnsafeSite};
use fol_logic::plan::{Op, Version};
use fol_logic::{
    check, evaluate, query, reference, Answer, ArithOp, CheckError, CmpOp, ColumnType, EvalError,
    EvalOptions, Explanation, Expr, Functions, Inputs, IntType, Justification, Premise, Program,
    ProgramBuilder, RelId, Target, Term, Tuple, Value,
};

const STR: ColumnType = ColumnType::Str;
const INT: ColumnType = ColumnType::INT;

fn s(value: &str) -> Value {
    Value::str(value)
}

fn i(value: i64) -> Value {
    Value::int(value)
}

fn rows(items: &[&[Value]]) -> Answer {
    Answer::Rows(items.iter().map(|row| row.to_vec()).collect())
}

fn provenance() -> EvalOptions {
    EvalOptions {
        provenance: true,
        fuel: None,
    }
}

struct Family {
    program: Program,
    parent: RelId,
    grandparent: RelId,
    ancestor: RelId,
}

fn family() -> Family {
    let mut b = ProgramBuilder::new();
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

    Family {
        program: b.finish(),
        parent,
        grandparent,
        ancestor,
    }
}

#[test]
fn family_tree_answers_every_query_mode() {
    let family = family();
    let checked = check(&family.program).expect("family tree checks");
    let inputs = Inputs::new();
    let functions = Functions::new();
    let gp = Target::rel(family.grandparent);
    let anc = Target::rel(family.ancestor);
    let eval = evaluate(
        &checked,
        &inputs,
        &functions,
        &[gp.clone(), anc.clone()],
        EvalOptions::default(),
    )
    .expect("evaluates");

    assert_eq!(
        eval.query(&gp, &[Some(s("albert")), Some(s("carl"))])
            .unwrap(),
        Answer::Bool(true)
    );
    assert_eq!(
        eval.query(&gp, &[Some(s("carl")), Some(s("albert"))])
            .unwrap(),
        Answer::Bool(false)
    );
    assert_eq!(
        eval.query(&gp, &[Some(s("albert")), None]).unwrap(),
        rows(&[&[s("carl")], &[s("dora")], &[s("tom")]])
    );
    assert_eq!(
        eval.query(&anc, &[Some(s("albert")), None]).unwrap(),
        rows(&[
            &[s("betty")],
            &[s("bob")],
            &[s("carl")],
            &[s("dora")],
            &[s("eve")],
            &[s("tom")]
        ])
    );
    assert_eq!(
        eval.query(&anc, &[None, Some(s("eve"))]).unwrap(),
        rows(&[&[s("albert")], &[s("bob")], &[s("carl")]])
    );
    let Answer::Rows(all) = eval.query(&anc, &[None, None]).unwrap() else {
        panic!("free query returns rows");
    };
    assert_eq!(all.len(), 11);

    let oracle = reference::evaluate(&checked, &inputs, &functions, &[gp, anc]).unwrap();
    assert_eq!(oracle, eval.database());

    let ancestor = checked.component(family.ancestor).unwrap();
    assert!(ancestor.recursive);
    assert_eq!(ancestor.stratum, 0);
    assert!(!checked.component(family.grandparent).unwrap().recursive);
}

#[test]
fn family_tree_derivations_are_well_founded_and_verify() {
    let family = family();
    let checked = check(&family.program).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    let anc = Target::rel(family.ancestor);
    let eval = evaluate(
        &checked,
        &inputs,
        &functions,
        std::slice::from_ref(&anc),
        provenance(),
    )
    .unwrap();

    let Explanation::Holds {
        derivation,
        closed_world,
    } = eval.explain(&anc, &[s("albert"), s("eve")]).unwrap()
    else {
        panic!("albert is an ancestor of eve");
    };
    derivation
        .verify(&checked, &inputs, &functions, &closed_world)
        .expect("derivation verifies");
    // albert -> bob -> carl -> eve: three parent facts and three ancestor steps.
    assert_eq!(derivation.nodes.len(), 6);
    let root = derivation.root();
    assert_eq!(root.tuple, vec![s("albert"), s("eve")]);
    let Justification::Clause {
        clause, premises, ..
    } = &root.justification
    else {
        panic!("a derived tuple is justified by a clause");
    };
    let rules = checked.program().relation(family.ancestor).rules().unwrap();
    assert_eq!(rules.clauses[*clause].label.as_deref(), Some("step"));
    let Premise::Goal { node } = premises[0] else {
        panic!("first premise is the parent goal");
    };
    assert_eq!(derivation.nodes[node].target, Target::rel(family.parent));
    assert_eq!(
        derivation.nodes[node].justification,
        Justification::Fact { index: 0 }
    );
    assert!(
        closed_world.relations.is_empty(),
        "no negation, no closed world"
    );

    let mut tampered = derivation.clone();
    tampered.nodes[node].tuple = vec![s("albert"), s("betty")];
    assert!(tampered
        .verify(&checked, &inputs, &functions, &closed_world)
        .is_err());
}

#[test]
fn family_tree_refutes_with_a_closed_world() {
    let family = family();
    let checked = check(&family.program).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    let gp = Target::rel(family.grandparent);
    let eval = evaluate(
        &checked,
        &inputs,
        &functions,
        std::slice::from_ref(&gp),
        provenance(),
    )
    .unwrap();

    let Explanation::Absent { closed_world } =
        eval.explain(&gp, &[s("carl"), s("albert")]).unwrap()
    else {
        panic!("carl is not albert's grandparent");
    };
    assert_eq!(
        closed_world.relations.keys().cloned().collect::<Vec<_>>(),
        vec![Target::rel(family.parent), gp.clone()]
    );
    closed_world
        .verify_closed(&checked, &inputs, &functions)
        .expect("closed world is closed under the rules");
    assert!(!closed_world
        .get(&gp)
        .unwrap()
        .contains(&vec![s("carl"), s("albert")]));

    let mut tampered = closed_world.clone();
    tampered.relations.get_mut(&gp).unwrap().pop();
    assert!(tampered
        .verify_closed(&checked, &inputs, &functions)
        .is_err());
}

struct Reach {
    program: Program,
    reach: RelId,
    graph: RelId,
    from_one: RelId,
}

fn reach_program() -> Reach {
    let mut b = ProgramBuilder::new();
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
    Reach {
        program: b.finish(),
        reach,
        graph,
        from_one,
    }
}

fn closure(edges: &[(i64, i64)]) -> BTreeSet<Tuple> {
    let mut out: BTreeSet<(i64, i64)> = edges.iter().copied().collect();
    loop {
        let next: BTreeSet<(i64, i64)> = out
            .iter()
            .flat_map(|(a, m)| {
                edges
                    .iter()
                    .filter(move |(x, _)| x == m)
                    .map(move |(_, b)| (*a, *b))
            })
            .collect();
        let before = out.len();
        out.extend(next);
        if out.len() == before {
            return out.into_iter().map(|(a, b)| vec![i(a), i(b)]).collect();
        }
    }
}

#[test]
fn reachability_through_a_relation_parameter() {
    let program = reach_program();
    let checked = check(&program.program).expect("reach checks");
    let mut inputs = Inputs::new();
    let chain = [(10, 11), (11, 12), (12, 13), (20, 21)];
    let edges = inputs.add(vec![INT, INT], chain.map(|(x, y)| vec![i(x), i(y)]));
    let functions = Functions::new();

    let over_input = Target::with(program.reach, vec![edges.clone()]);
    let over_graph = Target::with(program.reach, vec![Target::rel(program.graph)]);
    let from_one = Target::rel(program.from_one);
    let roots = [over_input.clone(), from_one.clone()];
    let eval = evaluate(&checked, &inputs, &functions, &roots, provenance()).unwrap();

    assert_eq!(*eval.extension(&over_input).unwrap(), closure(&chain));
    assert_eq!(
        *eval.extension(&over_graph).unwrap(),
        closure(&[(1, 2), (2, 3), (3, 1), (4, 5)])
    );
    assert_eq!(
        eval.query(&over_input, &[Some(i(10)), None]).unwrap(),
        rows(&[&[i(11)], &[i(12)], &[i(13)]])
    );
    assert_eq!(
        eval.query(&from_one, &[None]).unwrap(),
        rows(&[&[i(1)], &[i(2)], &[i(3)]])
    );
    assert_eq!(
        eval.query(&over_input, &[Some(i(13)), Some(i(10))])
            .unwrap(),
        Answer::Bool(false)
    );
    // One instance per distinct relation argument.
    let reach_instances = eval
        .targets()
        .iter()
        .filter(
            |target| matches!(target, Target::Rel { relation, .. } if *relation == program.reach),
        )
        .count();
    assert_eq!(reach_instances, 2);
    assert_eq!(
        reference::evaluate(&checked, &inputs, &functions, &roots).unwrap(),
        eval.database()
    );

    let derivation = eval
        .derive(&over_input, &[i(10), i(13)])
        .unwrap()
        .expect("10 reaches 13");
    derivation
        .verify(&checked, &inputs, &functions, &Default::default())
        .unwrap();
    let inputs_used = derivation
        .nodes
        .iter()
        .filter(|node| node.justification == Justification::Input)
        .count();
    assert_eq!(inputs_used, 3);
}

#[test]
fn lonely_negates_through_a_relation_parameter() {
    let mut b = ProgramBuilder::new();
    let lonely = b.rules("lonely", &[("a", STR)]);
    let people = b.param(lonely, "people", &[("p", STR)]);
    let likes = b.param(lonely, "likes", &[("a", STR), ("b", STR)]);
    let mut c = b.clause(lonely);
    let [a] = c.heads();
    c.goal(people, [a]);
    c.absent(likes, [Term::Var(a), Term::Wildcard]);
    b.add(c);
    let program = b.finish();
    let checked = check(&program).expect("lonely checks");

    let mut inputs = Inputs::new();
    let people_in = inputs.add(vec![STR], ["ann", "bob", "cid"].map(|p| vec![s(p)]));
    let likes_in = inputs.add(
        vec![STR, STR],
        [("ann", "bob"), ("bob", "bob")].map(|(x, y)| vec![s(x), s(y)]),
    );
    let functions = Functions::new();
    let target = Target::with(lonely, vec![people_in, likes_in.clone()]);
    let eval = evaluate(
        &checked,
        &inputs,
        &functions,
        std::slice::from_ref(&target),
        provenance(),
    )
    .unwrap();
    assert_eq!(eval.query(&target, &[None]).unwrap(), rows(&[&[s("cid")]]));

    let Explanation::Holds {
        derivation,
        closed_world,
    } = eval.explain(&target, &[s("cid")]).unwrap()
    else {
        panic!("cid is lonely");
    };
    derivation
        .verify(&checked, &inputs, &functions, &closed_world)
        .unwrap();
    let Justification::Clause { premises, .. } = &derivation.root().justification else {
        panic!("clause");
    };
    assert_eq!(
        premises[1],
        Premise::Absent {
            target: likes_in.clone(),
            pattern: vec![Some(s("cid")), None],
        }
    );
    assert_eq!(
        closed_world.relations.keys().collect::<Vec<_>>(),
        vec![&likes_in]
    );
    assert!(derivation
        .verify(&checked, &inputs, &functions, &Default::default())
        .is_err());

    let Explanation::Absent { closed_world } = eval.explain(&target, &[s("ann")]).unwrap() else {
        panic!("ann likes someone");
    };
    closed_world
        .verify_closed(&checked, &inputs, &functions)
        .unwrap();
}

#[test]
fn negation_across_strata_reads_finished_relations() {
    let program = reach_program();
    let mut b = ProgramBuilder::from(program.program.clone());
    let node_rel = b.facts("node", &[("n", INT)], (1..=5).map(|n| vec![i(n)]));
    let unreachable = b.rules("unreachable", &[("b", INT)]);
    let mut c = b.clause(unreachable);
    let [x] = c.heads();
    c.goal(node_rel, [x]);
    c.absent(program.from_one, [x]);
    b.add(c);
    let program_with = b.finish();
    let checked = check(&program_with).unwrap();
    assert_eq!(checked.stratum(unreachable), 1);
    assert_eq!(checked.stratum(program.from_one), 0);
    let inputs = Inputs::new();
    let functions = Functions::new();
    let answer = query(
        &checked,
        &inputs,
        &functions,
        &Target::rel(unreachable),
        &[None],
    )
    .unwrap();
    assert_eq!(answer, rows(&[&[i(4)], &[i(5)]]));
}

#[test]
fn an_imported_relation_is_an_input_fact_base_for_both_engines() {
    let mut b = ProgramBuilder::new();
    let edge = b.import("edge", &[("a", INT), ("b", INT)]);
    let node = b.import("node", &[("n", INT)]);
    let reach = b.rules("reach", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(reach);
    let [x, y] = c.heads();
    c.goal(edge, [x, y]);
    b.add(c);
    let mut c = b.clause(reach);
    let [x, y] = c.heads();
    let m = c.exi("m", INT);
    c.goal(edge, [x, m]);
    c.goal(reach, [m, y]);
    b.add(c);
    let sink = b.rules("sink", &[("n", INT)]);
    let mut c = b.clause(sink);
    let [n] = c.heads();
    c.goal(node, [n]);
    c.absent(edge, [Term::Var(n), Term::Wildcard]);
    b.add(c);
    let checked = check(&b.finish()).unwrap();
    let functions = Functions::new();
    let mut inputs = Inputs::new();
    inputs.import(edge, [vec![i(1), i(2)], vec![i(2), i(3)]]);
    inputs.import(node, (1..=3).map(|n| vec![i(n)]));
    let roots = [Target::rel(reach), Target::rel(sink)];
    let eval = evaluate(&checked, &inputs, &functions, &roots, provenance()).unwrap();
    let database = reference::evaluate(&checked, &inputs, &functions, &roots).unwrap();
    for root in &roots {
        assert_eq!(eval.extension(root).unwrap(), &database[root]);
    }
    assert_eq!(eval.extension(&roots[0]).unwrap().len(), 3);
    assert_eq!(
        eval.extension(&roots[1]).unwrap(),
        &BTreeSet::from([vec![i(3)]])
    );

    let Explanation::Holds {
        derivation,
        closed_world,
    } = eval.explain(&roots[0], &[i(1), i(3)]).unwrap()
    else {
        panic!("1 reaches 3");
    };
    derivation
        .verify(&checked, &inputs, &functions, &closed_world)
        .expect("derivation verifies");
    assert!(derivation
        .nodes
        .iter()
        .any(|node| node.justification == Justification::Import));
    let Explanation::Absent { closed_world } = eval.explain(&roots[1], &[i(1)]).unwrap() else {
        panic!("1 has an outgoing edge");
    };
    closed_world
        .verify_closed(&checked, &inputs, &functions)
        .expect("the closed world holds the imported tuples");

    let mut missing = Inputs::new();
    missing.import(edge, [vec![i(1), i(2)]]);
    assert!(matches!(
        evaluate(&checked, &missing, &functions, &roots, provenance()),
        Err(EvalError::BadInput(_))
    ));
    let mut misplaced = inputs.clone();
    misplaced.import(reach, [vec![i(1), i(1)]]);
    assert!(matches!(
        evaluate(&checked, &misplaced, &functions, &roots, provenance()),
        Err(EvalError::BadInput(_))
    ));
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

fn rejected(program: &Program) -> Vec<CheckError> {
    match check(program) {
        Ok(_) => panic!(
            "program should be rejected:\n{}",
            fol_logic::render::program(program)
        ),
        Err(errors) => errors.0,
    }
}

fn codes(errors: &[CheckError]) -> Vec<&'static str> {
    errors
        .iter()
        .map(|error| error.code().unwrap_or("malformed"))
        .collect()
}

#[test]
fn q1001_unsafe_head_negation_comparison_and_binder() {
    let mut b = ProgramBuilder::new();
    let edges = edges_facts(&mut b);
    let head = b.rules("head", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(head);
    let [a, _] = c.heads();
    c.goal(edges, [Term::Var(a), Term::Wildcard]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1001"]);
    let CheckError::Unsafe(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(error.variable_name, "b");
    assert_eq!(error.site, UnsafeSite::Head);
    assert!(errors[0].to_string().contains("head column `b`"));

    let mut b = ProgramBuilder::new();
    let edges = edges_facts(&mut b);
    let node = node_facts(&mut b);
    let neg = b.rules("neg", &[("a", INT)]);
    let mut c = b.clause(neg);
    let [a] = c.heads();
    let x = c.exi("x", INT);
    c.goal(node, [a]);
    c.absent(edges, [a, x]);
    b.add(c);
    let cmp = b.rules("cmp", &[("a", INT)]);
    let mut c = b.clause(cmp);
    let [a] = c.heads();
    let y = c.exi("y", INT);
    c.goal(node, [a]);
    c.compare(CmpOp::Lt, Expr::var(a), Expr::var(y));
    b.add(c);
    let unused = b.rules("unused", &[("a", INT)]);
    let mut c = b.clause(unused);
    let [a] = c.heads();
    c.exi("z", INT);
    c.goal(node, [a]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1001", "Q1001", "Q1001"]);
    let sites: Vec<(String, UnsafeSite, String)> = errors
        .iter()
        .map(|error| match error {
            CheckError::Unsafe(e) => (e.variable_name.clone(), e.site, e.site_text.clone()),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        sites,
        [
            (
                "x".to_string(),
                UnsafeSite::Literal(1),
                "not edges(a, x)".to_string()
            ),
            ("y".to_string(), UnsafeSite::Literal(1), "a < y".to_string()),
            ("z".to_string(), UnsafeSite::Binder, "z: int".to_string()),
        ]
    );
}

#[test]
fn q1002_negation_inside_a_recursive_component_prints_the_cycle() {
    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let p = b.rules("p", &[("x", INT)]);
    let q = b.rules("q", &[("x", INT)]);
    let mut c = b.clause(p);
    let [x] = c.heads();
    c.goal(node, [x]);
    c.absent(q, [x]);
    b.add(c);
    let mut c = b.clause(q);
    let [x] = c.heads();
    c.goal(p, [x]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1002"]);
    let CheckError::NegationCycle(cycle) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(cycle.path, ["p", "q", "p"]);
    assert_eq!(cycle.negated_text, "not q(x)");
    assert!(cycle.cycle[0].negative && !cycle.cycle[1].negative);
    assert!(errors[0].to_string().contains("cycle: p -> not q -> p"));

    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let own = b.rules("own", &[("x", INT)]);
    let mut c = b.clause(own);
    let [x] = c.heads();
    c.goal(node, [x]);
    c.absent(own, [x]);
    b.add(c);
    let errors = rejected(&b.finish());
    let CheckError::NegationCycle(cycle) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(cycle.path, ["own", "own"]);
}

#[test]
fn q1002_sees_negation_through_a_relation_argument() {
    // p passes itself to q, and q reads that parameter under `not`.
    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let q = b.rules("q", &[("a", INT)]);
    let e = b.param(q, "e", &[("v", INT)]);
    let mut c = b.clause(q);
    let [a] = c.heads();
    c.goal(node, [a]);
    c.absent(e, [a]);
    b.add(c);
    let p = b.rules("p", &[("a", INT)]);
    let mut c = b.clause(p);
    let [a] = c.heads();
    c.goal_with(q, &[p], [a]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1002", "Q1004"]);
}

#[test]
fn q1003_computed_values_in_recursive_heads_and_goals() {
    let mut b = ProgramBuilder::new();
    let zero = b.facts("zero", &[("n", INT)], [vec![i(0)]]);
    let count = b.rules("count", &[("n", INT)]);
    let mut c = b.clause(count);
    let [n] = c.heads();
    c.goal(zero, [n]);
    b.add(c);
    let mut c = b.clause(count);
    let [n] = c.heads();
    let k = c.exi("k", INT);
    c.goal(count, [k]);
    let next = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(n), next);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1003"]);
    let CheckError::ValueInvention(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(error.variable_name, "n");
    assert_eq!(error.reaches, InventionSite::Head);
    assert_eq!(error.computed_text, "n == k + 1");
    assert_eq!(error.component_names, ["count"]);

    let mut b = ProgramBuilder::new();
    let edges = edges_facts(&mut b);
    let walk = b.rules("walk", &[("a", INT), ("b", INT)]);
    let mut c = b.clause(walk);
    let [a, bb] = c.heads();
    c.goal(edges, [a, bb]);
    b.add(c);
    let mut c = b.clause(walk);
    let [a, bb] = c.heads();
    let k = c.exi("k", INT);
    let j = c.exi("j", INT);
    c.goal(edges, [a, k]);
    let next = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(j), next);
    c.goal(walk, [j, bb]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1003"]);
    let CheckError::ValueInvention(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(error.variable_name, "j");
    assert_eq!(error.reaches, InventionSite::Goal(2));
    assert_eq!(error.reaches_text, "walk(j, b)");
}

#[test]
fn q1003_verdict_does_not_depend_on_literal_order() {
    // `b == 3` binds `b` without invention, so `b == k + 1` is a filter in
    // either order.
    for constant_first in [true, false] {
        let mut b = ProgramBuilder::new();
        let edges = edges_facts(&mut b);
        let r = b.rules("r", &[("a", INT), ("b", INT)]);
        let mut c = b.clause(r);
        let [a, bb] = c.heads();
        c.goal(edges, [a, bb]);
        b.add(c);
        let mut c = b.clause(r);
        let [a, bb] = c.heads();
        let k = c.exi("k", INT);
        c.goal(r, [a, k]);
        let next = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
        if constant_first {
            c.compare(CmpOp::Eq, Expr::var(bb), Expr::int(3));
            c.compare(CmpOp::Eq, Expr::var(bb), next);
        } else {
            c.compare(CmpOp::Eq, Expr::var(bb), next);
            c.compare(CmpOp::Eq, Expr::var(bb), Expr::int(3));
        }
        b.add(c);
        let program = b.finish();
        let errors = check(&program).err().map(|errors| errors.to_string());
        assert_eq!(errors, None, "constant first: {constant_first}");
    }
}

#[test]
fn q1003_allows_computation_outside_recursion_and_in_filters() {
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
    let program = b.finish();
    let checked = check(&program).expect("bounded computation is accepted");
    let functions = Functions::new();
    let inputs = Inputs::new();
    assert_eq!(
        query(
            &checked,
            &inputs,
            &functions,
            &Target::rel(succ),
            &[None, None]
        )
        .unwrap(),
        rows(&[&[i(1), i(3)], &[i(2), i(4)]])
    );
    assert_eq!(
        query(
            &checked,
            &inputs,
            &functions,
            &Target::rel(short),
            &[None, None]
        )
        .unwrap(),
        rows(&[&[i(1), i(2)], &[i(1), i(3)], &[i(2), i(3)]])
    );
}

#[test]
fn q1004_parameters_are_fixed_through_a_recursive_component() {
    let mut b = ProgramBuilder::new();
    let graph = edges_facts(&mut b);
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
    c.goal_with(reach, &[graph], [m, bb]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1004"]);
    let CheckError::ParamChanged(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(
        error.violation,
        FixityViolation::Changed {
            expected: Some(edges)
        }
    );
    assert_eq!(error.found_name, "edges");
    assert_eq!(error.slot_name, "edges");
    assert_eq!(error.goal_text, "reach(edges, m, b)");
    assert!(errors[0].to_string().contains("passes `edges` unchanged"));

    let mut b = ProgramBuilder::new();
    let node = node_facts(&mut b);
    let q = b.rules("q", &[("a", INT)]);
    let e = b.param(q, "e", &[("v", INT)]);
    let mut c = b.clause(q);
    let [a] = c.heads();
    c.goal(e, [a]);
    b.add(c);
    let p = b.rules("p", &[("a", INT)]);
    let mut c = b.clause(p);
    let [a] = c.heads();
    c.goal(node, [a]);
    b.add(c);
    let mut c = b.clause(p);
    let [a] = c.heads();
    c.goal_with(q, &[p], [a]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1004"]);
    let CheckError::ParamChanged(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(error.violation, FixityViolation::FromComponent);
    assert_eq!(error.found, p);
}

#[test]
fn q1005_goal_arity_and_relation_argument_count() {
    let family = family();
    let mut b = ProgramBuilder::from(family.program.clone());
    let bad = b.rules("bad", &[("a", STR)]);
    let mut c = b.clause(bad);
    let [a] = c.heads();
    c.goal(family.parent, [a]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1005"]);
    let CheckError::Arity(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(
        (error.kind, error.expected, error.found),
        (ArityKind::Columns, 2, 1)
    );
    assert!(errors[0]
        .to_string()
        .contains("`parent(a)` passes 1 argument, `parent` has 2 columns"));

    let reach = reach_program();
    let mut b = ProgramBuilder::from(reach.program.clone());
    let bad = b.rules("bad", &[("b", INT)]);
    let mut c = b.clause(bad);
    let [x] = c.heads();
    c.goal(reach.reach, [Term::int(1), Term::Var(x)]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["Q1005"]);
    let CheckError::Arity(error) = &errors[0] else {
        unreachable!()
    };
    assert_eq!(
        (error.kind, error.expected, error.found),
        (ArityKind::Params, 1, 0)
    );
}

#[test]
fn type_mismatches_are_front_end_contract_errors() {
    let family = family();
    let mut b = ProgramBuilder::from(family.program.clone());
    let bad = b.rules("bad", &[("a", STR)]);
    let mut c = b.clause(bad);
    let [a] = c.heads();
    c.goal(family.parent, [Term::Var(a), Term::int(5)]);
    b.add(c);
    let errors = rejected(&b.finish());
    assert_eq!(codes(&errors), ["malformed"]);
    assert!(errors[0]
        .to_string()
        .contains("passes `5` for column `c: str`"));
}

#[test]
fn undefined_arithmetic_fails_the_comparison() {
    let mut b = ProgramBuilder::new();
    let small = b.facts(
        "small",
        &[("v", ColumnType::Int(IntType::U8))],
        [vec![i(254)], vec![i(255)]],
    );
    let next = b.rules("next", &[("v", ColumnType::Int(IntType::U8))]);
    let mut c = b.clause(next);
    let [v] = c.heads();
    let k = c.exi("k", ColumnType::Int(IntType::U8));
    c.goal(small, [k]);
    let plus = c.arith(ArithOp::Add, Expr::var(k), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(v), plus);
    b.add(c);
    let ratio = b.rules("ratio", &[("v", INT)]);
    let mut c = b.clause(ratio);
    let [v] = c.heads();
    let k = c.exi("k", ColumnType::Int(IntType::U8));
    c.goal(small, [k]);
    let zero = Expr::arith(ArithOp::Sub, IntType::I64, Expr::int(3), Expr::int(3));
    let quotient = Expr::arith(ArithOp::Div, IntType::I64, Expr::int(10), zero);
    c.compare(CmpOp::Eq, Expr::var(v), quotient);
    b.add(c);
    let checked = check(&b.finish()).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    assert_eq!(
        query(&checked, &inputs, &functions, &Target::rel(next), &[None]).unwrap(),
        rows(&[&[i(255)]])
    );
    assert_eq!(
        query(&checked, &inputs, &functions, &Target::rel(ratio), &[None]).unwrap(),
        rows(&[])
    );
}

#[test]
fn pure_functions_are_callbacks_with_checked_results() {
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
    let checked = check(&b.finish()).unwrap();
    let inputs = Inputs::new();
    let target = Target::rel(doubled);

    let missing = Functions::new();
    assert!(matches!(
        query(&checked, &inputs, &missing, &target, &[None, None]),
        Err(EvalError::MissingFunction { .. })
    ));
    let mut functions = Functions::new();
    functions.push(|args| args[0].as_int().map(|x| Value::Int(x * 2)));
    assert_eq!(
        query(&checked, &inputs, &functions, &target, &[None, None]).unwrap(),
        rows(&[&[i(1), i(2)], &[i(2), i(4)], &[i(3), i(6)]])
    );
    let mut lying = Functions::new();
    lying.push(|_| Some(Value::str("no")));
    assert!(matches!(
        query(&checked, &inputs, &lying, &target, &[None, None]),
        Err(EvalError::FunctionContract { .. })
    ));
}

#[test]
fn fuel_bounds_elaboration_time_evaluation() {
    let family = family();
    let checked = check(&family.program).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    let options = EvalOptions {
        provenance: false,
        fuel: Some(3),
    };
    let result = evaluate(
        &checked,
        &inputs,
        &functions,
        &[Target::rel(family.ancestor)],
        options,
    );
    assert!(matches!(result, Err(EvalError::FuelExhausted { fuel: 3 })));
}

#[test]
fn fuel_persists_join_steps_and_novel_tuples_across_clauses() {
    let mut b = ProgramBuilder::new();
    let num = b.facts("num", &[("x", INT)], (0..200).map(|n| vec![i(n)]));
    let empty = b.rules("empty", &[("x", INT)]);
    for _ in 0..4 {
        let mut c = b.clause(empty);
        let [x] = c.heads();
        let y = c.exi("y", INT);
        c.goal(num, [x]);
        c.goal(num, [y]);
        c.compare(
            CmpOp::Lt,
            Expr::arith(ArithOp::Add, IntType::I64, Expr::var(x), Expr::var(y)),
            Expr::int(-1),
        );
        b.add(c);
    }
    let checked = check(&b.finish()).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    let result = evaluate(
        &checked,
        &inputs,
        &functions,
        &[Target::rel(empty)],
        EvalOptions {
            provenance: false,
            fuel: Some(1),
        },
    );
    assert!(matches!(result, Err(EvalError::FuelExhausted { fuel: 1 })));

    let mut b = ProgramBuilder::new();
    let num = b.facts("num", &[("x", INT)], (0..4).map(|n| vec![i(n)]));
    let out = b.rules("out", &[("x", INT)]);
    for offset in [0, 10] {
        let mut c = b.clause(out);
        let [x] = c.heads();
        let y = c.exi("y", INT);
        c.goal(num, [y]);
        c.compare(
            CmpOp::Eq,
            Expr::var(x),
            Expr::arith(ArithOp::Add, IntType::I64, Expr::var(y), Expr::int(offset)),
        );
        b.add(c);
    }
    let checked = check(&b.finish()).unwrap();
    let result = evaluate(
        &checked,
        &inputs,
        &functions,
        &[Target::rel(out)],
        EvalOptions {
            provenance: false,
            fuel: Some(5),
        },
    );
    assert!(matches!(result, Err(EvalError::FuelExhausted { fuel: 5 })));
}

#[test]
fn bad_queries_and_targets_are_reported() {
    let program = reach_program();
    let checked = check(&program.program).unwrap();
    let inputs = Inputs::new();
    let functions = Functions::new();
    let bare = Target::rel(program.reach);
    assert!(matches!(
        query(&checked, &inputs, &functions, &bare, &[None, None]),
        Err(EvalError::BadTarget(_))
    ));
    let over_graph = Target::with(program.reach, vec![Target::rel(program.graph)]);
    assert!(matches!(
        query(&checked, &inputs, &functions, &over_graph, &[None]),
        Err(EvalError::BadQuery(_))
    ));
    assert!(matches!(
        query(
            &checked,
            &inputs,
            &functions,
            &over_graph,
            &[Some(s("x")), None]
        ),
        Err(EvalError::BadQuery(_))
    ));
}

#[test]
fn plans_start_from_delta_and_probe_bound_columns() {
    let family = family();
    let checked = check(&family.program).unwrap();
    assert_eq!(checked.recursive_goals(family.ancestor, 1), [1]);
    let delta = checked.plan(family.ancestor, 1, Some(1));
    assert_eq!(
        delta.ops,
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
    let full = checked.plan(family.ancestor, 1, None);
    assert_eq!(
        full.ops,
        [
            Op::Join {
                literal: 0,
                version: Version::Full,
                bound: 0
            },
            Op::Join {
                literal: 1,
                version: Version::Full,
                bound: 0b01
            },
        ]
    );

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
    let checked = check(&b.finish()).unwrap();
    assert_eq!(
        checked.plan(r, 0, None).ops,
        [
            Op::Join {
                literal: 2,
                version: Version::Full,
                bound: 0
            },
            Op::Anti {
                literal: 0,
                bound: 0b01
            },
            Op::Assign {
                literal: 1,
                var: bb,
                side: fol_logic::check::Side::Lhs
            },
        ]
    );
}

#[test]
fn rendering_shows_the_surface_form() {
    let family = family();
    let text = fol_logic::render::program(&family.program);
    assert!(text.contains("log ancestor(a: str, d: str) = {"));
    assert!(text.contains("    step => exi m: str, parent(a, m) and ancestor(m, d);"));
    let reach = reach_program();
    let text = fol_logic::render::program(&reach.program);
    assert!(text.contains("log reach(edges: rel[int, int]; a: int, b: int) = {"));
    assert!(text.contains("exi m: int, edges(a, m) and reach(edges, m, b);"));
    let target = Target::with(reach.reach, vec![Target::Input(0)]);
    assert_eq!(
        fol_logic::render::target(&reach.program, &target),
        "reach[edges = input#0]"
    );
}
