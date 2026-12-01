//! The P5 gate: logicals as inductive predicates. Ground queries over `con`
//! relations are decided by `evl` in both directions, and rule properties
//! are proven for every fact base.

mod common;

use common::*;
use fol_logic::{check, CheckedProgram, ColumnType, ProgramBuilder, Value};
use fol_proof::text::read_module;
use fol_proof::{LogicFunctions, ProofErrorKind, Session, VerdictCache};

const STR: ColumnType = ColumnType::Str;
const INT: ColumnType = ColumnType::INT;

fn strs(rows: &[&[&str]]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|r| r.iter().map(|s| Value::str(s)).collect())
        .collect()
}

fn ints(rows: &[[i64; 2]]) -> Vec<Vec<Value>> {
    rows.iter()
        .map(|r| r.iter().map(|v| Value::from(*v)).collect())
        .collect()
}

const PARENTS: &[&[&str]] = &[
    &["albert", "bob"],
    &["albert", "betty"],
    &["bob", "carl"],
    &["bob", "tom"],
    &["carl", "dave"],
];

/// `parent` facts, `grandparent`, and `ancestor` with `direct`/`step`.
fn family() -> CheckedProgram {
    family_of(PARENTS)
}

fn family_of(parents: &[&[&str]]) -> CheckedProgram {
    let mut b = ProgramBuilder::new();
    let parent = b.facts("parent", &[("p", STR), ("c", STR)], strs(parents));
    let gp = b.rules("grandparent", &[("g", STR), ("c", STR)]);
    let mut c = b.clause(gp).label("via");
    let [g, ch] = c.heads();
    let p = c.exi("p", STR);
    c.goal(parent, [g, p]);
    c.goal(parent, [p, ch]);
    b.add(c);
    let anc = b.rules("ancestor", &[("a", STR), ("d", STR)]);
    let mut c = b.clause(anc).label("direct");
    let [a, d] = c.heads();
    c.goal(parent, [a, d]);
    b.add(c);
    let mut c = b.clause(anc).label("step");
    let [a, d] = c.heads();
    let m = c.exi("m", STR);
    c.goal(parent, [a, m]);
    c.goal(anc, [m, d]);
    b.add(c);
    check(&b.finish()).expect("the family program checks")
}

/// `reach(edges: rel[int, int]; a, b: int)` and a `con` edge set.
fn graph() -> CheckedProgram {
    let mut b = ProgramBuilder::new();
    b.facts(
        "edge",
        &[("from", INT), ("to", INT)],
        ints(&[[1, 2], [2, 3], [3, 4], [5, 6]]),
    );
    let reach = b.rules("reach", &[("a", INT), ("b", INT)]);
    let edges = b.param(reach, "edges", &[("from", INT), ("to", INT)]);
    let mut c = b.clause(reach).label("base");
    let [x, y] = c.heads();
    c.goal(edges, [x, y]);
    b.add(c);
    let mut c = b.clause(reach).label("step");
    let [x, y] = c.heads();
    let m = c.exi("m", INT);
    c.goal(edges, [x, m]);
    c.goal_with(reach, &[edges], [m, y]);
    b.add(c);
    check(&b.finish()).expect("the graph program checks")
}

const LITERALS: &str = r#"
(thm lit_r13 () () (g::reach (seq (seq 1 2) (seq 2 3)) 1 3) evl)
(thm lit_not_r21 () () (not (g::reach (seq (seq 1 2)) 2 1)) evl)
(thm lit_again () () (and (g::reach (seq (seq 1 2) (seq 2 3)) 2 3) (not (g::reach (seq (seq 2 3) (seq 1 2)) 3 1))) evl)
(thm lit_mixed () () (not (g::reach (seq (seq 7 8)) 1 4)) evl)
"#;

#[test]
fn relation_literals_are_fact_tables_the_engine_reads() {
    let mut s = mounted(&[("g", graph())]);
    let r = run(&mut s, "literals", LITERALS);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 4);
    let tables = s
        .engine
        .emitted
        .iter()
        .filter_map(fol_kernel::Declaration::name)
        .map(|n| s.engine.render_name(n))
        .filter(|n| n.starts_with("rel.lit_") && n.ends_with(".facts"))
        .count();
    assert_eq!(tables, 3, "one table per distinct set of tuples");
    s.recheck_fresh().expect("fresh kernel re-check");
    for (name, prop) in [
        ("f1", "(g::reach (seq (seq 1 2) (seq 2 3)) 3 1)"),
        ("f2", "(not (g::reach (seq (seq 1 2) (seq 2 3)) 1 3))"),
    ] {
        let r = run(&mut s, name, &format!("(thm {name} () () {prop} evl)"));
        assert_eq!(r.errors.len(), 1, "{name}: `{prop}` must not be proven");
        let shown = r.errors[0].to_string();
        assert!(shown.contains("is false"), "{name}: {shown}");
    }
    let r = run(
        &mut s,
        "open",
        "(thm open () ((x big)) (g::reach (seq (seq x 2)) x 2) evl)",
    );
    assert_eq!(r.errors.len(), 1);
    let shown = r.errors[0].to_string();
    assert!(
        shown.starts_with("V1007") && shown.contains("constants only"),
        "{shown}"
    );
}

/// `dating(likes; a, b)` and `lonely(people; likes; a)`.
fn people() -> CheckedProgram {
    let mut b = ProgramBuilder::new();
    b.facts(
        "likes",
        &[("a", STR), ("b", STR)],
        strs(&[&["ann", "bob"], &["bob", "ann"], &["carl", "ann"]]),
    );
    b.facts(
        "people",
        &[("p", STR)],
        strs(&[&["ann"], &["bob"], &["carl"], &["dora"]]),
    );
    let dating = b.rules("dating", &[("a", STR), ("b", STR)]);
    let lk = b.param(dating, "likes", &[("a", STR), ("b", STR)]);
    let mut c = b.clause(dating).label("duo");
    let [x, y] = c.heads();
    c.goal(lk, [x, y]);
    c.goal(lk, [y, x]);
    b.add(c);
    let lonely = b.rules("lonely", &[("a", STR)]);
    let pp = b.param(lonely, "people", &[("p", STR)]);
    let lk = b.param(lonely, "likes", &[("a", STR), ("b", STR)]);
    let mut c = b.clause(lonely);
    let [x] = c.heads();
    c.goal(pp, [x]);
    c.absent(lk, [fol_logic::Term::Var(x), fol_logic::Term::Wildcard]);
    b.add(c);
    check(&b.finish()).expect("the people program checks")
}

fn mounted(programs: &[(&str, CheckedProgram)]) -> Session {
    let mut s = session();
    for (ns, p) in programs {
        let r = s
            .mount_logic(&[ns], p, &LogicFunctions::default())
            .unwrap_or_else(|e| panic!("mounting `{ns}`: {e}"));
        assert!(r.blocks > 0, "{ns}: no inductive block");
    }
    s
}

fn run(s: &mut Session, file: &str, text: &str) -> fol_proof::ModuleReport {
    let m = read_module(file, text).unwrap_or_else(|e| panic!("{file}: {e}"));
    s.check_module(&m)
}

const FAMILY: &str = r#"
(thm parent_fact () () (fam::parent "albert" "bob") evl)
(thm not_parent () () (not (fam::parent "bob" "albert")) evl)
(thm carl () () (fam::grandparent "albert" "carl") evl)
(thm not_reverse () () (not (fam::grandparent "carl" "albert")) evl)
(thm deep () () (fam::ancestor "albert" "dave") evl)
(thm not_ancestor () () (not (fam::ancestor "dave" "albert")) evl)
(thm both () () (and (fam::ancestor "bob" "dave") (not (fam::ancestor "tom" "bob"))) evl)
(thm via_by_hand () () (fam::grandparent "bob" "dave")
  (app (fam::grandparent::via "carl")) evl evl)
"#;

#[test]
fn family_tree_ground_queries() {
    let mut s = mounted(&[("fam", family())]);
    let r = run(&mut s, "family", FAMILY);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 8);
    for name in [
        "fam.grandparent.ext",
        "fam.grandparent.sound",
        "fam.ancestor.ext",
        "fam.ancestor.sound",
    ] {
        let n = s.engine.k.store.name(name);
        assert!(s.engine.k.env.contains(n), "{name} was not declared");
    }
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn false_ground_queries_are_refused() {
    let mut s = mounted(&[("fam", family()), ("g", graph())]);
    for (name, prop) in [
        ("f1", r#"(fam::grandparent "carl" "albert")"#),
        ("f2", r#"(not (fam::grandparent "albert" "carl"))"#),
        ("f3", r#"(fam::ancestor "dave" "albert")"#),
        ("f4", r#"(fam::parent "bob" "albert")"#),
        ("f5", "(g::reach g::edge 4 1)"),
        ("f6", "(not (g::reach g::edge 1 4))"),
    ] {
        let r = run(&mut s, name, &format!("(thm {name} () () {prop} evl)"));
        assert_eq!(r.errors.len(), 1, "{name}: `{prop}` must not be proven");
        let shown = r.errors[0].to_string();
        assert!(shown.contains("is false"), "{name}: {shown}");
    }
}

const GRAPH: &str = r#"
(thm r14 () () (g::reach g::edge 1 4) evl)
(thm r56 () () (g::reach g::edge 5 6) evl)
(thm not_r41 () () (not (g::reach g::edge 4 1)) evl)
(thm not_r16 () () (not (g::reach g::edge 1 6)) evl)
(thm not_r77 () () (not (g::reach g::edge 7 7)) evl)
(thm reach_trans () ((edges (rel int int)) (a big) (b big) (c big))
  (-> (g::reach edges a b) (g::reach edges b c) (g::reach edges a c))
  (fix h1 h2)
  (ind h1
    (is (base x y e) (qed (g::reach::step x c y e h2)))
    (is (step x y m e r ih) (qed (g::reach::step x c m e (ih h2))))))
(thm reach_edge () ((edges (rel int int)) (a int) (b int)) (-> (edges a b) (g::reach edges a b))
  (fix e) (app g::reach::base) (qed e))
"#;

#[test]
fn ground_queries_bind_foreign_named_fact_tables() {
    let columns = &[("from", INT), ("to", INT)];
    let mut facts = ProgramBuilder::new();
    facts.facts("other_direction", columns, ints(&[[4, 3], [3, 1]]));
    for i in 0..5 {
        facts.facts(&format!("table{i}"), columns, ints(&[[i, i]]));
    }
    facts.facts("connected", columns, ints(&[[1, 2], [2, 4]]));
    let facts = check(&facts.finish()).expect("foreign facts check");
    let mut s = mounted(&[("routes", graph())]);
    let mounted_facts = s
        .mount_logic(&["facts"], &facts, &LogicFunctions::default())
        .expect("foreign fact tables mount");
    assert_eq!(mounted_facts.blocks, 0);
    let claims = r#"
(thm reaches () () (routes::reach facts::connected 1 4) evl)
(thm no_reverse () () (not (routes::reach facts::connected 4 1)) evl)
(thm reaches_reversed () () (routes::reach facts::other_direction 4 1) evl)
(thm no_forward () () (not (routes::reach facts::other_direction 1 4)) evl)
(thm same_named_instance () () (not (routes::reach facts::connected 1 3)) evl)
"#;
    let result = run(&mut s, "cross_mount", claims);
    assert_ok(&result);
    assert_eq!(result.accepted.len(), 5);
    for name in &result.accepted {
        assert!(s.axioms_of(name).unwrap().is_empty());
    }
    s.recheck_fresh().expect("fresh kernel re-check");
    let bad = run(
        &mut s,
        "cross_mount",
        "(thm from_another_snapshot () () (routes::reach facts::other_direction 1 4) evl)",
    );
    assert_eq!(bad.errors.len(), 1);
    assert!(bad.errors[0].to_string().contains("is false"));
}

#[test]
fn reachability_ground_queries_and_transitivity() {
    let mut s = mounted(&[("g", graph())]);
    let r = run(&mut s, "graph", GRAPH);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 7);
    assert!(s.axioms_of("reach_trans").unwrap().is_empty());
    s.recheck_fresh().expect("fresh kernel re-check");
}

const PEOPLE: &str = r#"
(thm dating_sym () ((likes (rel str str)) (a str) (b str))
  (-> (d::dating likes a b) (d::dating likes b a))
  (fix h)
  (cas h (is (duo ab ba) ctr (qed ba) (qed ab))))
(thm ann_bob () () (d::dating d::likes "ann" "bob") evl)
(thm not_carl_ann () () (not (d::dating d::likes "carl" "ann")) evl)
(thm dora () () (d::lonely d::people d::likes "dora") evl)
(thm not_ann () () (not (d::lonely d::people d::likes "ann")) evl)
(thm not_zed () () (not (d::lonely d::people d::likes "zed")) evl)
"#;

#[test]
fn dating_symmetry_and_lonely() {
    let mut s = mounted(&[("d", people())]);
    let r = run(&mut s, "people", PEOPLE);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 6);
    assert_eq!(r.tactic_counts["dating_sym"], 5);
    s.recheck_fresh().expect("fresh kernel re-check");
}

/// Every column model and comparison: `chr` and `bol` order, `str` order,
/// `i8` range checks on `+` and negation, truncating `/` and `%`.
fn columns() -> CheckedProgram {
    use fol_logic::{ArithOp, CmpOp, Expr, IntType};
    let chr = ColumnType::Chr;
    let bol = ColumnType::Bol;
    let i8t = ColumnType::Int(IntType::I8);
    let mut b = ProgramBuilder::new();
    let letters = b.facts(
        "letters",
        &[("c", chr), ("up", bol)],
        [('a', false), ('B', true), ('c', false)]
            .map(|(c, u)| vec![Value::from(c), Value::from(u)]),
    );
    let words = b.facts(
        "words",
        &[("w", STR)],
        ["apple", "banana", "cherry"].map(|w| vec![Value::str(w)]),
    );
    let small = b.facts(
        "small",
        &[("v", i8t)],
        [-128i64, -1, 0, 5, 127].map(|v| vec![Value::from(v)]),
    );
    let dom = b.facts(
        "dom",
        &[("v", INT)],
        (-4i64..=4).map(|v| vec![Value::from(v)]),
    );
    let lower = b.rules("lower", &[("c", chr)]);
    let mut c = b.clause(lower);
    let [x] = c.heads();
    c.goal(
        letters,
        [
            fol_logic::Term::Var(x),
            fol_logic::Term::Const(Value::from(false)),
        ],
    );
    c.compare(CmpOp::Lt, Expr::var(x), Expr::Const(Value::from('z')));
    b.add(c);
    let before = b.rules("before", &[("a", STR), ("b", STR)]);
    let mut c = b.clause(before);
    let [x, y] = c.heads();
    c.goal(words, [x]);
    c.goal(words, [y]);
    c.compare(CmpOp::Lt, Expr::var(x), Expr::var(y));
    b.add(c);
    let shift = b.rules("shift", &[("v", i8t), ("w", i8t)]);
    let mut c = b.clause(shift);
    let [v, w] = c.heads();
    c.goal(small, [v]);
    let next = c.arith(ArithOp::Add, Expr::var(v), Expr::int(1));
    c.compare(CmpOp::Eq, Expr::var(w), next);
    b.add(c);
    let negated = b.rules("negated", &[("v", i8t), ("w", i8t)]);
    let mut c = b.clause(negated);
    let [v, w] = c.heads();
    c.goal(small, [v]);
    let neg = Expr::Neg {
        ty: IntType::I8,
        operand: Box::new(Expr::var(v)),
    };
    c.compare(CmpOp::Eq, Expr::var(w), neg);
    b.add(c);
    let halves = b.rules("halves", &[("v", INT), ("q", INT), ("r", INT)]);
    let mut c = b.clause(halves);
    let [v, q, r] = c.heads();
    c.goal(dom, [v]);
    let quo = c.arith(ArithOp::Div, Expr::var(v), Expr::int(-3));
    let rem = c.arith(ArithOp::Rem, Expr::var(v), Expr::int(-3));
    c.compare(CmpOp::Eq, Expr::var(q), quo);
    c.compare(CmpOp::Eq, rem, Expr::var(r));
    c.compare(CmpOp::Ge, Expr::var(v), Expr::var(q));
    b.add(c);
    let flag = b.rules("flag", &[("b", bol)]);
    let mut c = b.clause(flag);
    let [x] = c.heads();
    let l = c.exi("l", chr);
    c.goal(letters, [l, x]);
    c.compare(CmpOp::Gt, Expr::var(x), Expr::Const(Value::from(false)));
    b.add(c);
    check(&b.finish()).expect("the column program checks")
}

fn render(v: &Value) -> String {
    match v {
        Value::Int(n) if *n < 0 => format!("(neg {})", n.unsigned_abs()),
        Value::Int(n) => n.to_string(),
        Value::Str(s) => format!("{s:?}"),
        Value::Bol(b) => b.to_string(),
        Value::Chr(c) => format!("(chr::ofNat {})", *c as u32),
    }
}

#[test]
fn every_column_model_agrees_with_the_reference() {
    use fol_logic::{reference, Functions, Inputs, Target};
    let checked = columns();
    let program = checked.program().clone();
    let targets: Vec<Target> = ["lower", "before", "shift", "negated", "halves", "flag"]
        .iter()
        .map(|n| Target::rel(program.find(n).expect("declared")))
        .collect();
    let db = reference::evaluate(&checked, &Inputs::new(), &Functions::new(), &targets)
        .expect("reference");
    let chars = ['a', 'B', 'c', 'z'].map(Value::from);
    let strs = ["apple", "banana", "cherry", "aardvark"].map(Value::str);
    let i8s = [-128i64, -127, -1, 0, 1, 5, 6, 127, 128].map(Value::from);
    let int = (-5i64..=5).map(Value::from).collect::<Vec<_>>();
    let bols = [false, true].map(Value::from);
    let mut cases: Vec<(Target, Vec<Value>)> = Vec::new();
    for c in &chars {
        cases.push((targets[0].clone(), vec![c.clone()]));
    }
    for a in &strs {
        for b in &strs {
            cases.push((targets[1].clone(), vec![a.clone(), b.clone()]));
        }
    }
    for t in [&targets[2], &targets[3]] {
        for v in &i8s {
            for w in &i8s {
                cases.push((t.clone(), vec![v.clone(), w.clone()]));
            }
        }
    }
    for v in &int {
        for q in [-2i64, -1, 0, 1, 2].map(Value::from) {
            for r in [-1i64, 0, 1, 2].map(Value::from) {
                cases.push((targets[4].clone(), vec![v.clone(), q.clone(), r]));
            }
        }
    }
    for b in &bols {
        cases.push((targets[5].clone(), vec![b.clone()]));
    }
    let mut text = String::new();
    let mut holds = 0;
    for (n, (t, tuple)) in cases.iter().enumerate() {
        let Target::Rel { relation, .. } = t else {
            unreachable!()
        };
        let mut q = format!("col::{}", program.relation(*relation).name);
        for v in tuple {
            q.push(' ');
            q.push_str(&render(v));
        }
        if db[t].contains(tuple) {
            holds += 1;
            text.push_str(&format!("(thm q{n} () () ({q}) evl)\n"));
        } else {
            text.push_str(&format!("(thm q{n} () () (not ({q})) evl)\n"));
        }
    }
    assert!(holds >= 15, "{holds} holding cases");
    let mut s = mounted(&[("col", checked)]);
    let r = run(&mut s, "columns", &text);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), cases.len());
    s.recheck_fresh().expect("fresh kernel re-check");
}

/// `even` and `odd` over a `con` successor relation: one mutual block.
fn parity() -> CheckedProgram {
    let mut b = ProgramBuilder::new();
    let next = b.facts(
        "next",
        &[("m", INT), ("n", INT)],
        ints(&[[0, 1], [1, 2], [2, 3], [3, 4]]),
    );
    let zero = b.facts("zero", &[("n", INT)], [vec![Value::from(0i64)]]);
    let even = b.rules("even", &[("n", INT)]);
    let odd = b.rules("odd", &[("n", INT)]);
    let mut c = b.clause(even).label("base");
    let [n] = c.heads();
    c.goal(zero, [n]);
    b.add(c);
    let mut c = b.clause(even).label("step");
    let [n] = c.heads();
    let m = c.exi("m", INT);
    c.goal(next, [m, n]);
    c.goal(odd, [m]);
    b.add(c);
    let mut c = b.clause(odd).label("step");
    let [n] = c.heads();
    let m = c.exi("m", INT);
    c.goal(next, [m, n]);
    c.goal(even, [m]);
    b.add(c);
    check(&b.finish()).expect("the parity program checks")
}

#[test]
fn mutual_blocks_decide_both_ways() {
    let p = parity();
    assert_eq!(p.components().len(), 1);
    let mut s = mounted(&[("par", p)]);
    let r = run(
        &mut s,
        "parity",
        r#"
(thm e4 () () (par::even 4) evl)
(thm o3 () () (par::odd 3) evl)
(thm not_e3 () () (not (par::even 3)) evl)
(thm not_o4 () () (not (par::odd 4)) evl)
(thm not_e9 () () (not (par::even 9)) evl)
(thm o1_by_hand () () (par::odd 1)
  (app (par::odd::step 1 0)) evl (app par::even::base) evl)
"#,
    );
    assert_ok(&r);
    s.recheck_fresh().expect("fresh kernel re-check");
}

const PARITY_PROOFS: &str = r#"
(thm parity_ind ()
  ((P (-> big prp))
   (hz (all ((n big)) (-> (par::zero n) (P n))))
   (hs (all ((m big) (n big)) (-> (par::next m n) (P m) (P n))))
   (n big))
  (-> (par::even n) (P n))
  (fix h)
  (ind h (:= odd _ (fn ((k big)) (P k)))
    (is (base k z) (qed (hz k z)))
    (is (even::step k m e o ih) (qed (hs m k e ih)))
    (is (odd::step k m e v ih) (qed (hs m k e ih)))))
(thm odd_ind ()
  ((P (-> big prp)) (Q (-> big prp))
   (hz (all ((n big)) (-> (par::zero n) (P n))))
   (hp (all ((m big) (n big)) (-> (par::next m n) (Q m) (P n))))
   (hq (all ((m big) (n big)) (-> (par::next m n) (P m) (Q n))))
   (n big))
  (-> (par::odd n) (Q n))
  (fix h)
  (ind h (:= even _ (fn ((k big)) (P k))) (:= odd _ (fn ((k big)) (Q k)))
    (is (base k z) (qed (hz k z)))
    (is (even::step k m e o ih) (qed (hp m k e ih)))
    (is (odd::step k m e v ih) (qed (hq m k e ih)))))
(thm even_split () ((n big))
  (-> (par::even n) (or (par::zero n) (exi ((m big)) (and (par::next m n) (par::odd m)))))
  (fix h)
  (cas h
    (is (base k z) lft (qed z))
    (is (step k m e o) rgt (wit m))))
"#;

#[test]
fn mutual_blocks_take_cases_and_induction() {
    let mut s = mounted(&[("par", parity())]);
    let r = run(&mut s, "parity_proofs", PARITY_PROOFS);
    assert_ok(&r);
    assert_eq!(r.accepted.len(), 3);
    assert!(s.axioms_of("parity_ind").unwrap().is_empty());
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_mutual_motive_that_cannot_be_inferred_names_the_block() {
    let mut s = mounted(&[("par", parity())]);
    for (name, proof) in [
        (
            "no_motive",
            "(ind h (is (base k z) (qed (hz k z))) (is (step k m e o ih) (qed (hs m k e ih))))",
        ),
        (
            "not_a_member",
            "(ind h (:= zero _ (fn ((k big)) (P k))) (is (base k z) (qed (hz k z))))",
        ),
        (
            "cas_takes_no_motive",
            "(cas h (:= odd _ (fn ((k big)) (P k))) (is (base k z) (qed (hz k z))))",
        ),
    ] {
        let text = format!(
            "(thm {name} () ((P (-> big prp)) (hz (all ((n big)) (-> (par::zero n) (P n)))) \
             (hs (all ((m big) (n big)) (-> (par::next m n) (P m) (P n)))) (n big)) \
             (-> (par::even n) (P n)) (fix h) {proof})"
        );
        let r = run(&mut s, name, &text);
        assert_eq!(r.errors.len(), 1, "{name}: must be refused");
        let shown = r.errors[0].to_string();
        assert!(shown.starts_with("V1004"), "{name}: {shown}");
        match name {
            "no_motive" => assert!(
                shown.contains("mutual block `even`, `odd`") && shown.contains("motive for `odd`"),
                "{shown}"
            ),
            "not_a_member" => assert!(shown.contains("not a member"), "{shown}"),
            _ => assert!(shown.contains("`cas` takes one term"), "{shown}"),
        }
    }
}

/// `big(n) = node(n) and f(n) == 1`, with the kernel model of `f` given by
/// `model` and the engine's `f` returning `engine_says`.
fn lying(model: &str, engine_says: i64) -> (Session, CheckedProgram, LogicFunctions) {
    let mut b = ProgramBuilder::new();
    let node = b.facts(
        "node",
        &[("n", INT)],
        ints(&[[1, 0], [2, 0]])
            .into_iter()
            .map(|t| vec![t[0].clone()]),
    );
    let f = b.function("f", &[INT], INT);
    let big = b.rules("big", &[("n", INT)]);
    let mut c = b.clause(big);
    let [n] = c.heads();
    c.goal(node, [n]);
    c.compare(
        fol_logic::CmpOp::Eq,
        fol_logic::Expr::call(f, vec![fol_logic::Expr::var(n)]),
        fol_logic::Expr::int(1),
    );
    b.add(c);
    let checked = check(&b.finish()).expect("checks");
    let mut s = session();
    let m = read_module(
        "models",
        &format!("(namespace lie) (fun f () ((x big)) big {model})"),
    )
    .expect("parses");
    assert_ok(&s.check_module(&m));
    let functions = LogicFunctions {
        models: vec![fol_proof::FunctionModel {
            value: "lie::f".to_string(),
            defined: None,
        }],
        engine: std::sync::Arc::new(move || {
            let mut t = fol_logic::Functions::new();
            t.push(move |_| Some(Value::from(engine_says)));
            t
        }),
    };
    (s, checked, functions)
}

#[test]
fn the_engine_is_never_trusted() {
    for (model, says) in [("0", 1), ("1", 0)] {
        let (mut s, checked, functions) = lying(model, says);
        s.mount_logic(&["lie"], &checked, &functions)
            .expect("mounts");
        for prop in ["(lie::big 1)", "(not (lie::big 1))"] {
            let r = run(&mut s, "lie", &format!("(thm t () () {prop} evl)"));
            assert_eq!(
                r.errors.len(),
                1,
                "model {model}, engine {says}: `{prop}` was proven from a lying engine"
            );
            let shown = r.errors[0].to_string();
            assert!(
                shown.contains("lie::f(1)") && shown.contains("is false"),
                "{shown}"
            );
        }
    }
    let (mut s, checked, functions) = lying("1", 1);
    s.mount_logic(&["lie"], &checked, &functions)
        .expect("mounts");
    let r = run(
        &mut s,
        "honest",
        "(thm t () () (lie::big 1) evl) (thm u () () (not (lie::big 3)) evl)",
    );
    assert_ok(&r);
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn a_function_without_a_model_is_reported() {
    let (mut s, checked, _) = lying("1", 1);
    let e = s
        .mount_logic(&["lie"], &checked, &LogicFunctions::default())
        .expect_err("no model for `f`");
    assert!(e.to_string().contains("no kernel model"), "{e}");
}

#[test]
fn verdicts_are_cached_by_the_mounted_program() {
    let m = read_module(
        "cached",
        r#"(thm carl () () (fam::grandparent "albert" "carl") evl)"#,
    )
    .expect("parses");
    let mut cache = VerdictCache::default();
    let mut s = mounted(&[("fam", family())]);
    let r = s.check_module_cached(&m, Some(&mut cache));
    assert_ok(&r);
    assert!(r.cached.is_empty());
    let mut s = mounted(&[("fam", family())]);
    let r = s.check_module_cached(&m, Some(&mut cache));
    assert_ok(&r);
    assert_eq!(r.cached, ["carl"]);
    s.recheck_fresh().expect("fresh kernel re-check");
    let mut s = mounted(&[("fam", family_of(&PARENTS[..2]))]);
    let r = s.check_module_cached(&m, Some(&mut cache));
    assert!(
        r.cached.is_empty(),
        "a changed fact base must not hit the cache"
    );
    assert_eq!(r.errors.len(), 1, "albert is no longer carl's grandparent");
}

#[test]
fn mounting_reports_every_block() {
    let mut s = session();
    let r = s
        .mount_logic(&["fam"], &family(), &LogicFunctions::default())
        .expect("mounts");
    assert_eq!(r.blocks, 2);
    for name in [
        "fam.parent.facts",
        "fam.parent",
        "fam.parent.dec",
        "fam.grandparent",
        "fam.ancestor",
    ] {
        assert!(
            r.declarations.iter().any(|d| d == name),
            "{name}: {:?}",
            r.declarations
        );
    }
    let again = s.mount_logic(&["fam"], &family(), &LogicFunctions::default());
    match again {
        Err(e) => assert!(matches!(e.kind, ProofErrorKind::Elaboration { .. })),
        Ok(_) => panic!("a second mount under the same namespace must fail"),
    }
}
