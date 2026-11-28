; Wrong proofs. Each case: (case NAME CODE "substring of the message" DECL...).
; Every case runs in a fresh prelude session; its last declaration must fail
; with CODE, and the message (which carries the goals) must contain the text.

(case wrong_tactic V1004 "|- 0 + n == n"
  (thm t () ((n nat)) (== (+ 0 n) n) rfl))

(case unsolved_after_ind V1002 "|- 0 + nat::succ(n) == nat::succ(n)"
  (thm t () ((n nat)) (== (+ 0 n) n) (ind n)))

(case unsolved_arm V1002 "ih: 0 + k == k"
  (thm t () ((n nat)) (== (+ 0 n) n)
    (ind n (is zero rfl) (is (succ k ih) (rew nat::add_succ)))))

(case missing_arm V1004 "missing arm `is succ`"
  (thm t () ((n nat)) (== (+ 0 n) n) (ind n (is zero rfl))))

(case wrong_qed_term V1004 "type mismatch"
  (thm t () ((p prp) (q prp)) (-> p q p) (fix hp hq) (qed hq)))

(case qed_with_holes V1004 "has holes"
  (thm t () () (exi ((n nat)) (== n 1)) (qed (exi::intro _ _))))

(case lia_false_goal V1004 "no linear certificate"
  (thm t () ((x nat)) (<= (+ x 1) x) lia))

(case evl_false V1004 "is false"
  (thm t () () (== (+ 2 2) 5) evl))

(case undefined_lemma V1004 "unknown name `nat::no_such_lemma`"
  (thm t () ((n nat)) (== n n) (app nat::no_such_lemma)))

(case undefined_name_in_statement V1007 "unknown name `foo`"
  (thm t () () (== foo 1) rfl))

(case rewrite_not_found V1004 "did not find"
  (thm t () ((n nat)) (== n n) (rew nat::add_succ)))

(case nothing_to_introduce V1004 "nothing to introduce"
  (thm t () ((n nat)) (== n n) (fix h)))

(case unknown_tactic V1004 "unknown tactic `foo`"
  (thm t () ((n nat)) (== n n) foo))

(case not_a_case V1004 "is not a case"
  (thm t () ((n nat)) (== n n) (cas n (is zero rfl) (is (succ k) rfl) (is blah rfl))))

(case no_goals V1004 "no goals left"
  (thm t () ((n nat)) (== n n) rfl rfl))

(case fuel V1005 "fuel"
  (thm t () ((n nat)) (== (+ 0 n) n) (:lim 20)
    (ind n (is zero rfl) (is (succ k ih) (rew nat::add_succ ih)))))

(case non_positive_log V1006 "non-positive"
  (log bad () ((n nat)) (mk (not (bad n)))))

(case non_positive_typ V1006 "non-positive"
  (typ bad () ent (con mk (f (-> bad nat)))))

(case non_structural_fun V1007 "not structural"
  (fun loop () ((n nat)) nat (when n (is zero 0) (is (succ k) (loop n))))
  )

(case recursion_without_when V1007 "must start with `when`"
  (fun loop () ((n nat)) nat (+ (loop n) 1)))

(case measure_does_not_decrease V1007 "could not prove the measure decreases"
  (fun f () ((n nat)) nat (if (== n 0) 0 (f n)) (:dec n)))

(case empty_proof V1002 "|- n == n"
  (thm t () ((n nat)) (== n n)))

(case duplicate_declaration V1007 "already declared"
  (thm t () ((n nat)) (== n n) rfl)
  (thm t () ((n nat)) (== n n) rfl))

(case when_not_exhaustive V1007 "does not cover every constructor"
  (fun f () ((n nat)) nat (when n (is zero 0))))

(case abs_without_contradiction V1004 "no contradiction"
  (thm t () ((p prp)) (-> p p) (fix h) abs))

(case app_does_not_apply V1004 "does not apply"
  (thm t () ((n nat)) (<= n 0) (app nat::le::step)))
