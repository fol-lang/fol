; The `ord` and `eq` laws for `chr`, for the instances in inst.sexp: the
; order of code points.
(namespace chr)

(thm le_refl () ((a chr)) (<= (. a val) (. a val))
  (qed (nat::le_refl (. a val))))

(thm le_antisymm () ((a chr) (b chr))
  (-> (<= (. a val) (. b val)) (<= (. b val) (. a val)) (== a b))
  (cas a
    (is (mk m)
      (cas b
        (is (mk n) (fix h1 h2) (rew (nat::le_antisymm m n h1 h2)))))))

(thm le_trans () ((a chr) (b chr) (c chr))
  (-> (<= (. a val) (. b val)) (<= (. b val) (. c val)) (<= (. a val) (. c val)))
  (fix h1 h2)
  (qed (nat::le_trans (. a val) (. b val) (. c val) h1 h2)))

(thm le_total () ((a chr) (b chr)) (or (<= (. a val) (. b val)) (<= (. b val) (. a val)))
  (qed (nat::le_total (. a val) (. b val))))

(thm beq_refl () ((a chr)) (== (beq a a) true)
  (qed (rel::chr_beq_refl a)))

(thm beq_symm () ((a chr) (b chr)) (-> (== (beq a b) true) (== (beq b a) true))
  (fix h)
  (rew (rel::chr_eq_of_beq a b h))
  (qed (beq_refl b)))

(thm beq_trans () ((a chr) (b chr) (c chr))
  (-> (== (beq a b) true) (== (beq b c) true) (== (beq a c) true))
  (fix h1 h2)
  (rew (rel::chr_eq_of_beq a b h1) (rel::chr_eq_of_beq b c h2))
  (qed (beq_refl c)))

; Equality of code points, for the `str` order in laws_str.sexp.

(thm ext () ((x chr) (y chr)) (-> (== (. x val) (. y val)) (== x y))
  (cas x (is (mk m) (cas y (is (mk n) (fix h) (hav (:= e (== m n) h)) (rew e))))))

(thm val_eq () ((x chr) (y chr)) (-> (== x y) (== (. x val) (. y val)))
  (fix h) (rew h))

(thm beq_of_eq () ((x chr) (y chr)) (-> (== x y) (== (beq x y) true))
  (fix h) (rew h) (qed (rel::chr_beq_refl y)))

(thm beq_false () ((x chr) (y chr)) (-> (not (== x y)) (== (beq x y) false))
  (fix h)
  (cas (bol::cases (beq x y))
    (is (inl t) exf (app h) (qed (rel::chr_eq_of_beq x y t)))
    (is (inr f) (qed f))))

(thm tri () ((x chr) (y chr))
  (-> (== (nat::ble (nat::succ (. x val)) (. y val)) false)
      (== (nat::ble (nat::succ (. y val)) (. x val)) false)
      (== x y))
  (fix h1 h2)
  (app ext)
  (hav (:= a _ (nat::not_le_of_ble_eq_false (nat::succ (. x val)) (. y val) h1)))
  (hav (:= b _ (nat::not_le_of_ble_eq_false (nat::succ (. y val)) (. x val) h2)))
  lia)
