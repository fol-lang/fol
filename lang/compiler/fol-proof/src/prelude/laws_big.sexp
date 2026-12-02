; The `ord` and `eq` laws for `big`, for the instances in inst.sexp.
(namespace big)

(thm le_refl () ((a big)) (<= a a)
  lia)

(thm le_antisymm () ((a big) (b big)) (-> (<= a b) (<= b a) (== a b))
  (fix h1 h2)
  lia)

(thm le_trans () ((a big) (b big) (c big)) (-> (<= a b) (<= b c) (<= a c))
  (fix h1 h2)
  lia)

(thm le_total () ((a big) (b big)) (or (<= a b) (<= b a))
  lia)

(thm beq_refl () ((a big)) (== (beq a a) true)
  (cas a
    (is (ofNat m) (qed (rel::nat_beq_refl m)))
    (is (negSucc m) (qed (rel::nat_beq_refl m)))))

(thm beq_symm () ((a big) (b big)) (-> (== (beq a b) true) (== (beq b a) true))
  (fix h)
  (rew (eq_of_beq_eq_true a b h))
  (qed (beq_refl b)))

(thm beq_trans () ((a big) (b big) (c big))
  (-> (== (beq a b) true) (== (beq b c) true) (== (beq a c) true))
  (fix h1 h2)
  (rew (eq_of_beq_eq_true a b h1) (eq_of_beq_eq_true b c h2))
  (qed (beq_refl c)))
