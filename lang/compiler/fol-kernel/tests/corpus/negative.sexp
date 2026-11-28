; One case per kernel rule. Each case compiles to negative/<name>.export and is
; checked on top of core.export (or an empty environment with :base-empty); the
; first declaration the kernel rejects must violate the named rule.

(case non_positive positivity
  (inductive () 0 (Bad Type (Bad.mk (-> (-> Bad Nat) Bad)))))

(case nested_non_positive positivity
  (inductive () 1 (Neg (-> Type Type) (Neg.mk (pi ((α Type)) (-> (-> α Nat) (Neg α))))))
  (inductive () 0 (Bad Type (Bad.mk (-> (Neg Bad) Bad)))))

(case invalid_occurrence invalid-occurrence
  (inductive () 1 (Bad (-> Type Type) (Bad.mk (pi ((α Type)) (-> (Bad Nat) (Bad α)))))))

(case ctor_universe_too_big ctor-universe
  (inductive () 0 (Big Type (Big.mk (-> Type Big)))))

(case ctor_returns_other_type ctor-result
  (inductive () 0 (C Type (C.mk Nat))))

(case ctor_param_mismatch ctor-param-mismatch
  (inductive () 1 (D (-> Nat Type) (D.mk (pi ((b Bool)) (D 0))))))

(case mutual_universe_mismatch mutual-universe-mismatch
  (inductive () 0 (A Type (A.mk A)) (B Prop (B.mk B))))

(case duplicate_constructor duplicate-constructor
  (inductive () 0 (E Type (E.a E) (E.a E))))

(case ctor_named_like_recursor duplicate-declaration
  (inductive () 0 (G Type (G.rec G))))

(case mutual_duplicate_type duplicate-declaration
  (inductive () 0 (H Type (H.a H)) (H Type (H.b H))))

(case too_few_params inductive-num-params
  (inductive () 2 (F (-> Type Type) (F.mk (pi ((α Type)) (F α))))))

(case nested_param_with_local nested-local
  (inductive () 0 (T (Type 1) (T.mk (pi ((α Type)) (-> (Prod.{0,0} α T) T))))))

(case ill_typed_definition decl-type-mismatch
  (def bad () Nat Bool.true))

(case defeq_failure decl-type-mismatch
  (theorem two_add_two_five () (Eq.{1} Nat (Nat.add 2 2) 5) (Eq.refl.{1} Nat 4)))

(case opaque_does_not_unfold decl-type-mismatch
  (opaque secret () Nat 42)
  (theorem secret_is_42 () (Eq.{1} Nat secret 42) (Eq.refl.{1} Nat 42)))

(case prop_structure_no_eta decl-type-mismatch
  (theorem and_to_nat_var () (pi ((h (And True True))) (Eq.{1} Nat (And.toNat True True h) 7))
    (fun ((h (And True True))) (Eq.refl.{1} Nat 7))))

(case theorem_not_prop theorem-not-prop
  (theorem bad () Nat 0))

(case wrong_recursor_minor app-type-mismatch
  (def bad_pred () (-> Nat Nat)
    (fun ((n Nat)) (Nat.rec.{1} (fun ((_ Nat)) Nat) Nat.zero (fun ((k Nat)) k) n))))

(case large_elim_from_prop app-type-mismatch
  (def Exists.choose_bad () (pi ((p (-> Nat Prop)) (h (Exists.{1} Nat p))) Nat)
    (fun ((p (-> Nat Prop)) (h (Exists.{1} Nat p)))
      (Exists.rec.{1} Nat p (fun ((_ (Exists.{1} Nat p))) Nat) (fun ((w Nat) (_ (p w))) w) h))))

(case large_elim_universe_arg level-arg-count
  (def Or.toNat_bad () (pi ((a Prop) (b Prop)) (-> (Or a b) Nat))
    (fun ((a Prop) (b Prop) (h (Or a b)))
      (Or.rec.{1} a b (fun ((_ (Or a b))) Nat) (fun ((x a)) 0) (fun ((y b)) 1) h))))

(case duplicate_level_params duplicate-level-param
  (def bad (u u) (Sort (succ u)) (Sort u)))

(case undeclared_level_param undefined-level-param
  (def bad (u) (Sort (succ (succ v))) (Sort (succ v))))

(case duplicate_declaration duplicate-declaration
  (inductive () 0 (Nat Type (Nat.zero Nat))))

(case unknown_constant unknown-constant
  (def bad () Nat (Nat.frobnicate 1)))

(case invalid_projection invalid-proj
  (def bad () (-> Nat Nat) (fun ((n Nat)) (proj Nat 0 n))))

; `Sort (imax 1 0)` is `Prop` only up to normalization (lean4#14613).
(case proj_of_imax_prop invalid-proj
  (inductive () 0
    (ImaxDummy Prop (ImaxDummy.intro ImaxDummy))
    (ImaxProp (Sort (imax 1 0)) (ImaxProp.mk (-> Bool ImaxProp))))
  (def imaxProjBool () (-> ImaxProp Bool) (fun ((p ImaxProp)) (proj ImaxProp 0 p)) :abbrev))

(case let_type_mismatch let-type-mismatch
  (def bad () Nat (let x Bool 5 0)))

(case not_a_type type-expected
  (axiom bad () 5))

(case not_a_function function-expected
  (def bad () Nat (5 5)))

(case loose_bound_variable decl-loose-bvar
  (axiom bad () (bvar 0)))

(case quot_without_eq quot-eq :base-empty
  (quot))

(case literal_without_nat literal-type-missing :base-empty
  (axiom Nat () Type)
  (def five () Nat 5))

(case nat_with_wrong_shape primitive :base-empty
  (inductive () 0 (Nat Type (Nat.zero Nat))))

(case nat_add_wrong primitive :base-empty
  (inductive () 0 (Nat Type (Nat.zero Nat) (Nat.succ (-> Nat Nat))))
  (inductive () 0 (Bool Type (Bool.false Bool) (Bool.true Bool)))
  (def Nat.add () (-> Nat Nat Nat) (fun ((x Nat) (y Nat)) x)))

(case fuel_exhausted fuel :fuel 600
  (theorem slow () (Eq.{1} Nat (double 100) 200) (Eq.refl.{1} Nat 200)))

(case recursion_too_deep depth
  (theorem deep () (Eq.{1} Nat (double 5000) 10000) (Eq.refl.{1} Nat 10000)))
