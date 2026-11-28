; The `ord` and `eq` laws for `int` (the 64-bit `Int64` values), for the
; instances in inst.sexp. Both compare the `val` fields; antisymmetry, whose
; conclusion is equality of `Int64` values, is in inst.sexp.
(namespace int)

(thm le_refl () ((a int)) (<= a a)
  lia)

(thm le_trans () ((a int) (b int) (c int)) (-> (<= a b) (<= b c) (<= a c))
  (fix h1 h2)
  lia)

(thm le_total () ((a int) (b int)) (or (<= a b) (<= b a))
  lia)

(thm beq_refl () ((a int)) (== (big::beq (. a val) (. a val)) true)
  (qed (big::beq_refl (. a val))))

(thm beq_symm () ((a int) (b int))
  (-> (== (big::beq (. a val) (. b val)) true) (== (big::beq (. b val) (. a val)) true))
  (fix h)
  (qed (big::beq_symm (. a val) (. b val) h)))

(thm beq_trans () ((a int) (b int) (c int))
  (-> (== (big::beq (. a val) (. b val)) true) (== (big::beq (. b val) (. c val)) true)
      (== (big::beq (. a val) (. c val)) true))
  (fix h1 h2)
  (qed (big::beq_trans (. a val) (. b val) (. c val) h1 h2)))
