; Integer (`big`) lemmas behind the decision procedures of decide_int.sexp.
(namespace big)

(thm not_nonneg_negSucc () ((n nat)) (not (NonNeg (negSucc n)))
  (fix h) (cas h))

(fun beq () ((a big) (b big)) bol
  (when a
    (is (ofNat m) (when b (is (ofNat n) (nat::beq m n)) (is (negSucc n) false)))
    (is (negSucc m) (when b (is (ofNat n) false) (is (negSucc n) (nat::beq m n))))))

(thm eq_of_beq_eq_true () ((a big) (b big)) (-> (== (beq a b) true) (== a b))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n) (fix h) (rew (nat::eq_of_beq_eq_true m n h)))
        (is (negSucc n) (fix h) abs)))
    (is (negSucc m)
      (cas b
        (is (ofNat n) (fix h) abs)
        (is (negSucc n) (fix h) (rew (nat::eq_of_beq_eq_true m n h)))))))

(thm ne_of_beq_eq_false () ((a big) (b big)) (-> (== (beq a b) false) (!= a b))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n) (fix h e) (app (nat::ne_of_beq_eq_false m n h)) (cas e (is refl rfl)))
        (is (negSucc n) (fix h e) abs)))
    (is (negSucc m)
      (cas b
        (is (ofNat n) (fix h e) abs)
        (is (negSucc n) (fix h e) (app (nat::ne_of_beq_eq_false m n h)) (cas e (is refl rfl)))))))
