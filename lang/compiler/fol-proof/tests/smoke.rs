mod common;

use common::*;

#[test]
fn prelude_loads() {
    let s = session();
    assert!(s.prelude_len > 50);
}

#[test]
fn simple_theorems() {
    let (_, r) = check_text(
        "smoke",
        r#"
(thm t1 () ((n nat)) (== (+ n 0) n) rfl)
(thm t2 () ((p prp) (q prp)) (-> (and p q) (and q p))
  (fix h)
  (cas h (is (intro hp hq) ctr (qed hq) (qed hp))))
(thm t3 () () (== (+ 2 2) 4) rfl)
"#,
    );
    assert_ok(&r);
}

#[test]
fn lia_smoke() {
    let (_, r) = check_text(
        "lia",
        r#"
(thm l1 () ((x nat) (y nat)) (-> (<= x y) (<= x (+ y 1))) lia)
(thm l2 () ((x nat)) (< x (+ x 1)) lia)
(thm l3 () ((a nat) (b nat)) (-> (< a b) (<= (+ a 1) b)) lia)
(thm l4 () ((x nat) (y nat)) (-> (== (+ x y) 10) (<= x 10)) lia)
(thm l5 () ((x nat)) (-> (!= x 0) (>= x 1)) lia)
(thm l6 () ((x nat) (y nat)) (-> (<= (* 2 x) y) (<= x y)) lia)
"#,
    );
    assert_ok(&r);
}

#[test]
fn evl_smoke() {
    let (_, r) = check_text(
        "evl",
        r#"
(thm e1 () () (== (+ 2 3) 5) evl)
(thm e2 () () (and (<= 3 7) (not (== 4 5))) evl)
(thm e3 () () (< 99 100) evl)
"#,
    );
    assert_ok(&r);
}

#[test]
fn smp_clc_smoke() {
    let (_, r) = check_text(
        "smp",
        r#"
(thm s1 () ((n nat)) (== (+ (* 1 n) 0) n) smp)
(thm s2 (T) ((xs (lst T))) (== (lst::cat (lst::cat xs lst::nil) lst::nil) xs) smp)
(thm s3 () ((a nat) (b nat)) (-> (== a b) (== (+ a 0) b)) (fix h) (smp h))
(thm c1 () ((a nat) (b nat) (c nat)) (-> (== a b) (<= b c) (<= a c))
  (fix h1 h2)
  (clc (step (== a b) (qed h1)) (step (<= _ c) (qed h2))))
"#,
    );
    assert_ok(&r);
}

#[test]
fn ghost_decls_smoke() {
    let (s, r) = check_text(
        "ghost",
        r#"
(log even () ((n nat))
  (zero (== n 0))
  (step (exi ((k nat)) (and (== n (+ k 2)) (even k)))))
(thm even_four () () (even 4)
  (app even::step) (app even::step) (app even::zero))
(thm not_even_one () () (not (even 1))
  (fix h) (cas h))
(thm even_inv () ((n nat)) (-> (even (+ n 2)) (even n))
  (fix h) (cas h (is (step k hk) (qed hk))))
(typ tree (T) ent
  (con leaf)
  (con node (l (tree T)) (v T) (r (tree T))))
(fun size (T) ((t (tree T))) nat
  (when t (is leaf 0) (is (node l v r) (+ (+ (size l) 1) (size r)))))
(fun mirror (T) ((t (tree T))) (tree T)
  (when t (is leaf leaf) (is (node l v r) (node (mirror r) v (mirror l)))))
(thm size_mirror (T) ((t (tree T))) (== (size (mirror t)) (size t))
  (ind t
    (is leaf rfl)
    (is (node l v r ihl ihr) (unf mirror size) (rew ihl ihr) lia)))
(typ point () rec (x nat) (y nat))
(thm point_x () ((a nat) (b nat)) (== (. (point::mk a b) x) a) rfl)
(thm point_eta () ((p point)) (== (point::mk (. p x) (. p y)) p) rfl)
"#,
    );
    assert_ok(&r);
    let n = s.engine.k.store.clone().name("even.step");
    let ty = s.engine.k.env.find(n).map(|c| s.engine.show_raw(c.ty));
    assert_eq!(ty.as_deref(), Some("all k: nat, even(k) -> even(k + 2)"));
}

#[test]
fn standards_and_options_smoke() {
    let (_, r) = check_text(
        "std",
        r#"
(thm le_refl_gen ((T ord)) ((a T)) (-> (<= a a) (<= a a)) (fix h) asm)
(thm ord_at_nat () ((n nat)) (-> (<= n n) (<= n n)) (app le_refl_gen))
(thm exc_only () ((n nat)) (== (+ (* 1 n) 0) n) (smp :exc nat::add_zero nat::one_mul))
(thm big_lit () () (== (: 3 big) (+ (: 1 big) (: 2 big))) rfl)
"#,
    );
    assert_ok(&r);
}

#[test]
fn evl_on_big() {
    let (_, r) = check_text(
        "evlbig",
        r#"
(thm b1 () () (< (: (neg 3) big) 2) evl)
(thm b2 () () (== (+ (: 7 big) (neg 9)) (neg 2)) evl)
(thm b3 () () (not (<= (: 5 big) (neg 5))) evl)
(thm b4 () () (!= (: (neg 1) big) 1) evl)
"#,
    );
    assert_ok(&r);
    let (_, bad) = check_text("evlbig_bad", "(thm b5 () () (< (: 3 big) (neg 3)) evl)");
    assert_eq!(bad.errors.len(), 1);
}

#[test]
fn eq_standard_smoke() {
    let (_, r) = check_text(
        "eqstd",
        r#"
(thm refl_gen ((T eq)) ((a T)) (-> (== a a) (== a a)) (fix h) asm)
(thm at_big () ((z big)) (-> (== z z) (== z z)) (app refl_gen))
(thm beq_big () () (== (eqs::beq (: 3 big) 3) true) rfl)
"#,
    );
    assert_ok(&r);
}
