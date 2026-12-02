; The `ord` and `eq` laws for `nat`, for the instances in inst.sexp.
(namespace nat)

(thm le_total () ((a nat) (b nat)) (or (<= a b) (<= b a))
  lia)

(thm beq_refl () ((a nat)) (== (beq a a) true)
  (qed (rel::nat_beq_refl a)))

(thm beq_symm () ((a nat) (b nat)) (-> (== (beq a b) true) (== (beq b a) true))
  (fix h)
  (rew (eq_of_beq_eq_true a b h))
  (qed (beq_refl b)))

(thm beq_trans () ((a nat) (b nat) (c nat))
  (-> (== (beq a b) true) (== (beq b c) true) (== (beq a c) true))
  (fix h1 h2)
  (rew (eq_of_beq_eq_true a b h1) (eq_of_beq_eq_true b c h2))
  (qed (beq_refl c)))

; `ble` against the order, for the `str` order in laws_str.sexp.

(thm ble_succ_self () ((n nat)) (== (ble (succ n) n) false)
  (ind n (is zero rfl) (is (succ k ih) (qed ih))))

(thm ble_true () ((n nat) (m nat)) (-> (<= n m) (== (ble n m) true))
  (fix h)
  (cas (bol::cases (ble n m))
    (is (inl t) (qed t))
    (is (inr f) exf (app (not_le_of_ble_eq_false n m f)) (qed h))))

(thm ble_false () ((n nat) (m nat)) (-> (not (<= n m)) (== (ble n m) false))
  (fix h)
  (cas (bol::cases (ble n m))
    (is (inl t) exf (app h) (qed (le_of_ble_eq_true n m t)))
    (is (inr f) (qed f))))
