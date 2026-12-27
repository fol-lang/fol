//! The query API: goals at a position, axioms, fingerprints, the verdict
//! cache, determinism, and the fresh-kernel re-check.

mod common;

use common::*;
use fol_proof::text::read_module;
use fol_proof::VerdictCache;

const ZERO_ADD: &str = r#"
(thm zero_add () ((n nat)) (== (+ 0 n) n)
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew nat::add_succ ih))))
"#;

#[test]
fn goals_at_a_tactic_position() {
    let (s, r) = check_text("goals", ZERO_ADD);
    assert_ok(&r);
    let at = ZERO_ADD.find("(rew nat::add_succ").unwrap() as u32 + 2;
    let goals = s.goals_at("zero_add", at).expect("a trace");
    assert_eq!(goals.len(), 1);
    let g = &goals[0];
    assert_eq!(g.target, "0 + nat::succ(k) == nat::succ(k)");
    assert!(
        g.hyps
            .contains(&("ih".to_string(), "0 + k == k".to_string())),
        "{:?}",
        g.hyps
    );
    let first = ZERO_ADD.find("(ind n").unwrap() as u32 + 1;
    let g0 = s.goals_at("zero_add", first).expect("a trace");
    assert_eq!(g0[0].render(), "n: nat\n|- 0 + n == n");
    let rfl = ZERO_ADD.find("rfl").unwrap() as u32;
    let gz = s.goals_at("zero_add", rfl).expect("a trace");
    assert_eq!(gz[0].target, "0 + 0 == 0");
}

#[test]
fn goals_are_recorded_for_failed_proofs() {
    let text = "(thm t () ((n nat)) (== (+ 0 n) n) (ind n (is zero rfl) (is (succ k ih) rfl)))";
    let (s, r) = check_text("fail", text);
    assert_eq!(r.errors.len(), 1);
    let at = text.rfind("rfl").unwrap() as u32;
    let g = s.goals_at("t", at).expect("a trace");
    assert_eq!(g[0].target, "0 + nat::succ(k) == nat::succ(k)");
}

#[test]
fn axioms_are_reported() {
    let text = r#"
(thm em () ((p prp)) (or p (not p)) :axm)
(thm uses_em () ((p prp)) (or (not p) p)
  (cas (em p) (is (inl h) rgt (qed h)) (is (inr h) lft (qed h))))
(thm clean () ((n nat)) (== (+ n 0) n) rfl)
(thm by_lia () ((a nat) (b nat)) (-> (< a b) (<= a b)) lia)
(thm uses_propext () ((p prp) (q prp)) (-> (<-> p q) q p)
  (fix h hq) (rew h) (qed hq))
"#;
    let (s, r) = check_text("axioms", text);
    assert_ok(&r);
    assert_eq!(s.axioms_of("em").unwrap(), vec!["em".to_string()]);
    assert_eq!(s.axioms_of("uses_em").unwrap(), vec!["em".to_string()]);
    assert!(s.axioms_of("clean").unwrap().is_empty());
    assert!(s.axioms_of("by_lia").unwrap().is_empty());
    assert_eq!(
        s.axioms_of("uses_propext").unwrap(),
        vec!["std::logic::propext".to_string()]
    );
}

#[test]
fn the_logic_axioms_exist() {
    let s = session();
    for a in [
        "std.logic.propext",
        "std.logic.quot_sound",
        "std.logic.choice",
    ] {
        let n = s.engine.k.store.clone().name(a);
        let info = s
            .engine
            .k
            .env
            .find(n)
            .unwrap_or_else(|| panic!("{a} missing"));
        assert!(matches!(info.kind, fol_kernel::ConstantKind::Axiom), "{a}");
    }
}

#[test]
fn cache_skips_unchanged_theorems_and_rechecks_changed_ones() {
    let text = r#"
(thm a1 () ((n nat)) (== (+ 0 n) n) lia)
(thm a2 () ((n nat)) (== (+ (+ 0 n) 0) n) (rew a1))
(thm a3 () ((n nat)) (<= n (+ n 1)) lia)
"#;
    let m = read_module("cache", text).unwrap();
    let mut cache = VerdictCache::new();
    let mut s1 = session();
    let r1 = s1.check_module_cached(&m, Some(&mut cache));
    assert_ok(&r1);
    assert!(r1.cached.is_empty());
    assert_eq!(cache.len(), 3);
    let restored = VerdictCache::from_text(&cache.to_text()).expect("cache text round-trips");
    assert_eq!(restored, cache);
    let mut cache2 = restored;
    let mut s2 = session();
    let r2 = s2.check_module_cached(&m, Some(&mut cache2));
    assert_ok(&r2);
    assert_eq!(r2.cached.len(), 3);
    s2.recheck_fresh()
        .expect("replayed theorems re-check from scratch");
    let changed = text.replace(
        "(thm a1 () ((n nat)) (== (+ 0 n) n) lia)",
        "(thm a1 () ((n nat)) (== (+ 0 n) n) (rew nat::zero_add))",
    );
    let m2 = read_module("cache", &changed).unwrap();
    let mut s3 = session();
    let r3 = s3.check_module_cached(&m2, Some(&mut cache2));
    assert_ok(&r3);
    assert_eq!(
        r3.cached,
        vec!["a2".to_string(), "a3".to_string()],
        "a2 depends on what a1 states, not on its proof"
    );
    s3.recheck_fresh()
        .expect("replayed theorems re-check from scratch");

    let restated = text.replace(
        "(thm a1 () ((n nat)) (== (+ 0 n) n) lia)",
        "(thm a1 () ((n nat)) (<= (+ 0 n) n) lia)",
    );
    let m3 = read_module("cache", &restated).unwrap();
    let r4 = session().check_module_cached(&m3, Some(&mut cache2));
    assert!(r4.cached.iter().all(|name| name == "a3"), "{r4:?}");
    assert!(!r4.accepted.contains(&"a2".to_string()), "{r4:?}");
}

#[test]
fn fingerprints_ignore_spans_but_not_content() {
    let a = read_module("f", "(thm t () ((n nat)) (== n n) rfl)").unwrap();
    let b = read_module("f", "   (thm t ()   ((n nat))   (== n n)   rfl)").unwrap();
    let c = read_module("f", "(thm t () ((n nat)) (== n (+ n 0)) rfl)").unwrap();
    let s = session();
    let fa = fol_proof::fingerprint_decl(&s.engine, &[], &a.decls[0]);
    let fb = fol_proof::fingerprint_decl(&s.engine, &[], &b.decls[0]);
    let fc = fol_proof::fingerprint_decl(&s.engine, &[], &c.decls[0]);
    assert_eq!(fa, fb);
    assert_ne!(fa, fc);
}

#[test]
fn checking_is_deterministic() {
    let (s1, r1) = check_corpus("p2_core.sexp");
    let (s2, r2) = check_corpus("p2_core.sexp");
    assert_ok(&r1);
    assert_ok(&r2);
    assert_eq!(s1.export(), s2.export());
}

#[test]
fn int_promotes_to_big_in_propositions() {
    let text = "(thm int_succ () ((x int)) (< x (+ x 1)) :axm)\n(thm mixed () ((n nat) (z big)) (<= z (+ z n)) :axm)";
    let (s, r) = check_text("int", text);
    assert_ok(&r);
    let mut st = s.engine.k.store.clone();
    let n = st.name("int_succ");
    let ty = s.engine.k.env.find(n).unwrap().ty;
    assert_eq!(s.engine.show_raw(ty), "all x: int, x < x + 1");
    let raw = s.engine.k.store.render(ty);
    assert!(raw.contains("Int.lt") && raw.contains("Int64"), "{raw}");
    let m = st.name("mixed");
    let ty2 = s.engine.k.env.find(m).unwrap().ty;
    assert!(s.engine.k.store.render(ty2).contains("Int.ofNat"));
}

#[test]
fn evl_and_lia_never_admit_false_statements() {
    let text = "(thm f1 () () (== (+ 2 2) 5) evl)\n(thm f2 () ((x nat)) (< x x) lia)\n(thm f3 () () (< 3 3) evl)";
    let (_, r) = check_text("false", text);
    assert!(r.accepted.is_empty());
    assert_eq!(r.errors.len(), 3);
}

#[test]
fn int_range_hypotheses_are_fields() {
    let text = r#"
(thm lo () ((x int)) (<= (: (neg 9223372036854775808) big) x) (qed (. x lo)))
(thm hi () ((x int)) (<= x (: 9223372036854775807 big)) (qed (. x hi)))
"#;
    let (_, r) = check_text("range", text);
    assert_ok(&r);
}

#[test]
fn generic_parameters_render_as_types() {
    let text = "(thm t (T) ((xs (lst T))) (== xs xs) (fix))";
    let (s, r) = check_text("render", text);
    assert_eq!(r.errors.len(), 1);
    let g = s
        .goals_at("t", text.find("(fix").unwrap() as u32 + 1)
        .unwrap();
    assert_eq!(g[0].render(), "T: typ\nxs: lst[T]\n|- xs == xs");
}
