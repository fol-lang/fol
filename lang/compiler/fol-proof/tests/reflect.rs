//! The P4 gate: theorems about reflected exec routines, false ones refused,
//! `show`, V1003, and `[dec = m]` ghost recursion.

mod common;
mod rsupport;

use std::collections::BTreeMap;

use fol_proof::reflect::eval::{eval, Outcome, Value};
use fol_proof::reflect::{ReflectOptions, Reflector};
use fol_proof::text::read_module;
use fol_proof::Session;

const GATE_ROUTINES: &[&str] = &[
    "basic::half_sum",
    "basic::safe_div",
    "std::nums::clamp_int",
    "std::nums::sign_int",
    "std::nums::is_even",
    "std::nums::gcd",
];

fn reflected_session(ws: &fol_lower::LoweredWorkspace) -> (Session, Reflector<'_>) {
    let opts =
        ReflectOptions::read("(dec std::nums::gcd 0 (big::nat_abs b))").expect("measures read");
    let mut s = common::session();
    let mut r = Reflector::new(ws, opts);
    for p in GATE_ROUTINES {
        r.reflect(&mut s, p).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
    (s, r)
}

fn basic() -> fol_lower::LoweredWorkspace {
    let dir = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/basic");
    rsupport::lower_path(&dir).expect("the basic fixture lowers")
}

#[test]
fn the_gate_theorems_check() {
    let ws = basic();
    let (mut s, _) = reflected_session(&ws);
    let text = common::read_corpus("reflect_gate.sexp");
    let m = read_module("reflect_gate.sexp", &text).expect("the gate corpus reads");
    let r = s.check_module(&m);
    common::assert_ok(&r);
    assert_eq!(r.accepted.len(), m.decls.len());
    for name in [
        "half_sum_breaks",
        "half_sum_le",
        "safe_div_reports",
        "clamp_in_range",
        "sign_range",
        "is_even_iff",
        "gcd_nonneg",
        "gcd_loop_nonneg",
    ] {
        assert!(
            r.accepted.iter().any(|a| a == name),
            "{name} is in the gate"
        );
    }
    s.recheck_fresh().expect("fresh kernel re-check");
}

#[test]
fn false_theorems_about_exec_code_are_refused() {
    let ws = basic();
    let (mut s, _) = reflected_session(&ws);
    let text = common::read_corpus("reflect_neg.sexp");
    let m = read_module("reflect_neg.sexp", &text).expect("the corpus reads");
    let r = s.check_module(&m);
    assert!(
        r.accepted.is_empty(),
        "accepted a false theorem: {:?}",
        r.accepted
    );
    assert_eq!(r.errors.len(), m.decls.len());
    for e in &r.errors {
        assert!(matches!(e.code(), "V1004" | "V1002"), "{e}");
    }
}

#[test]
fn show_prints_the_reflected_definition() {
    let ws = basic();
    let (mut s, r) = reflected_session(&ws);
    let gcd = r.show(&mut s, "std::nums::gcd").expect("gcd is reflected");
    assert!(
        gcd.contains("fun std::nums::gcd(left: int, right: int): int = {"),
        "{gcd}"
    );
    assert!(gcd.contains("check .abs(left) fits int;"), "{gcd}");
    assert!(
        gcd.contains("fun std::nums::gcd::loop_b(a: int, b: int): int = {"),
        "{gcd}"
    );
    assert!(
        gcd.contains("tail std::nums::gcd::loop_b(b, (a % b));"),
        "{gcd}"
    );
    let div = r
        .show(&mut s, "basic::safe_div")
        .expect("safe_div is reflected");
    assert!(
        div.contains("fun basic::safe_div(a: int, b: int): int / int = {"),
        "{div}"
    );
    assert!(div.contains("report 7;"), "{div}");
    assert!(div.contains("check (a / b) fits int;"), "{div}");
}

#[test]
fn unreflectable_routines_are_v1003() {
    let dir = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/v1003");
    let ws = rsupport::lower_path(&dir).expect("the fixture lowers");
    let mut s = common::session();
    let mut r = Reflector::new(&ws, ReflectOptions::default());
    let cases = [
        ("v1003::bump", "flt"),
        ("v1003::shout", "`.echo`"),
        ("v1003::counts", "loop 0 over (i)"),
        ("v1003::uses_bump", "call of `v1003::bump`"),
    ];
    for (path, construct) in cases {
        let e = r.reflect(&mut s, path).expect_err(path).to_proof_error();
        assert_eq!(e.code(), "V1003", "{e}");
        assert!(e.message().contains(construct), "{path}: {}", e.message());
    }
    let opts = ReflectOptions::read("(dec v1003::counts 0 (big::nat_abs (- n i)))").expect("reads");
    let mut r = Reflector::new(&ws, opts);
    r.reflect(&mut s, "v1003::counts")
        .expect("a measured loop reflects");
}

#[test]
fn wrong_loop_measures_report_the_goal() {
    let dir = rsupport::repo_root().join("lang/compiler/fol-proof/tests/reflect_fixtures/v1003");
    let ws = rsupport::lower_path(&dir).expect("the fixture lowers");
    let mut s = common::session();
    let opts = ReflectOptions::read("(dec v1003::counts 0 (big::nat_abs i))").expect("reads");
    let mut r = Reflector::new(&ws, opts);
    let e = r
        .reflect(&mut s, "v1003::counts")
        .expect_err("|i| grows")
        .to_proof_error();
    assert_eq!(e.code(), "V1003");
    assert!(
        e.message()
            .contains("could not prove the measure decreases"),
        "{}",
        e.message()
    );
    assert!(e.message().contains("|- "), "{}", e.message());
}

/// A routine of `n` sequential `if`s, each assigning in its `then` branch.
fn sequential_ifs(n: usize) -> String {
    let mut src = String::from("fun[exp] steps(x: int): int = {\n    var[mut] y: int = x;\n");
    for k in 1..=n {
        src.push_str(&format!("    if (y > {k}) {{ y = y - {k}; }} else {{}};\n"));
    }
    src.push_str("    return y;\n};\n\nfun[] main(): int = {\n    return steps(0);\n};\n");
    src
}

/// The size of `root` as a tree: a shared subterm counts at every occurrence.
fn tree_size(store: &fol_kernel::Store, root: fol_kernel::ExprId) -> u128 {
    use fol_kernel::ExprKind as K;
    let kids = |e| match store.kind(e) {
        K::App(f, a) => vec![f, a],
        K::Lam(_, _, d, b) | K::Pi(_, _, d, b) => vec![d, b],
        K::Let(_, t, v, b) => vec![t, v, b],
        K::Proj(_, _, x) => vec![x],
        _ => Vec::new(),
    };
    let mut size: BTreeMap<fol_kernel::ExprId, u128> = BTreeMap::new();
    let mut stack = vec![(root, false)];
    while let Some((e, ready)) = stack.pop() {
        if size.contains_key(&e) {
            continue;
        }
        if ready {
            let n = 1 + kids(e).iter().map(|k| size[k]).sum::<u128>();
            size.insert(e, n);
        } else {
            stack.push((e, true));
            stack.extend(kids(e).into_iter().map(|k| (k, false)));
        }
    }
    size[&root]
}

#[test]
fn joins_are_bound_once_so_the_reflected_term_grows_linearly() {
    let mut sizes = Vec::new();
    for n in [4usize, 8, 16] {
        let temp = fol_testkit::TempFixture::new("reflect_joins");
        let dir = temp.join("joins");
        std::fs::create_dir_all(&dir).expect("fixture directory");
        std::fs::write(dir.join("main.fol"), sequential_ifs(n)).expect("fixture writes");
        let ws = rsupport::lower_path(&dir).expect("the fixture lowers");
        let mut s = common::session();
        let mut r = Reflector::new(&ws, ReflectOptions::default());
        let f = r
            .reflect(&mut s, "joins::steps")
            .unwrap_or_else(|e| panic!("{n} ifs: {e}"));
        let value = match s.engine.find(f.kernel).map(|i| i.kind.clone()) {
            Some(fol_kernel::ConstantKind::Definition { value, .. }) => value,
            other => panic!("not a definition: {other:?}"),
        };
        sizes.push(tree_size(&s.engine.k.store, value));
        let start = 1000;
        let want = start - (n * (n + 1) / 2) as i128;
        let got = eval(&mut s.engine, &f, &[Value::Int(start)]).expect("evaluates");
        assert_eq!(got, Outcome::Ret(Value::Int(want)), "{n} ifs");
        let shown = r.show(&mut s, "joins::steps").expect("shows");
        assert_eq!(shown.matches("join join").count(), n - 1, "{shown}");
        s.recheck_fresh().expect("fresh kernel re-check");
    }
    let (d1, d2) = (sizes[1] - sizes[0], sizes[2] - sizes[1]);
    println!("term sizes at 4, 8, 16 ifs: {sizes:?}");
    assert!(
        d2 <= 2 * d1 + d1 / 8 && 2 * d1 <= d2 + d1 / 8,
        "the size grows linearly with the ifs: {sizes:?}"
    );
}

#[test]
fn dec_measures_define_well_founded_ghost_functions() {
    let (s, r) = common::check_corpus("wf.sexp");
    common::assert_ok(&r);
    assert!(r.accepted.iter().any(|a| a == "wfc::ggcd_84_36"));
    s.recheck_fresh().expect("fresh kernel re-check");
    let (_, bad) = common::check_corpus("wf_neg.sexp");
    assert!(bad.accepted.is_empty());
    let e = &bad.errors[0];
    assert!(
        e.message()
            .contains("could not prove the measure decreases"),
        "{e}"
    );
    assert!(e.message().contains("|- n < n"), "{e}");
}
