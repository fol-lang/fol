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

(fun ble () ((a big) (b big)) bol
  (when a
    (is (ofNat m) (when b (is (ofNat n) (nat::ble m n)) (is (negSucc n) false)))
    (is (negSucc m) (when b (is (ofNat n) true) (is (negSucc n) (nat::ble n m))))))

(thm sub_succ_succ_nat () ((n nat) (m nat)) (== (- (nat::succ n) (nat::succ m)) (- n m))
  (ind m
    (is zero rfl)
    (is (succ k ih) (shw (== (nat::pred (- (nat::succ n) (nat::succ k))) (nat::pred (- n k)))) (rew ih))))

(thm sub_eq_zero_of_le_nat () ((m nat) (n nat)) (-> (<= m n) (== (- m n) 0))
  (fix h)
  (ind h
    (is refl (ind m (is zero rfl) (is (succ k ih) (rew sub_succ_succ_nat ih))))
    (is (step k h2 ih) (shw (== (nat::pred (- m k)) 0)) (rew ih))))

(thm sub_succ_of_lt_nat () ((m nat) (n nat)) (-> (< n m) (exi ((k nat)) (== (- m n) (nat::succ k))))
  (rvt m)
  (ind n
    (is zero (fix m h)
      (cas m
        (is zero exf (app (nat::not_succ_le_zero 0)) (qed h))
        (is (succ j) (wit j))))
    (is (succ j ih) (fix m h)
      (cas m
        (is zero exf (app (nat::not_succ_le_zero (nat::succ j))) (qed h))
        (is (succ p)
          (hav (:= hp (< j p) (nat::le_of_succ_le_succ (nat::succ j) p h)))
          (hav (:= he (exi ((k nat)) (== (- p j) (nat::succ k))) (ih p hp)))
          (cas he (is (intro k hk) (wit k) (rew sub_succ_succ_nat hk))))))))

(thm le_of_ble_eq_true () ((a big) (b big)) (-> (== (ble a b) true) (<= a b))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n)
          (fix h)
          (hav (:= hle (<= m n) (nat::le_of_ble_eq_true m n h)))
          (hav (:= hz (== (- m n) 0) (sub_eq_zero_of_le_nat m n hle)))
          (cas m
            (is zero (shw (NonNeg (ofNat (+ n 0)))) (app NonNeg::mk))
            (is (succ j)
              (shw (NonNeg (subNatNat n (nat::succ j))))
              (unf subNatNat)
              (rew hz)
              (app NonNeg::mk))))
        (is (negSucc n) (fix h) abs)))
    (is (negSucc m)
      (cas b
        (is (ofNat n)
          (fix h)
          (shw (NonNeg (ofNat (+ n (nat::succ m)))))
          (app NonNeg::mk))
        (is (negSucc n)
          (fix h)
          (hav (:= hle (<= n m) (nat::le_of_ble_eq_true n m h)))
          (hav (:= hz (== (- (nat::succ n) (nat::succ m)) 0)
            (sub_eq_zero_of_le_nat (nat::succ n) (nat::succ m) (nat::succ_le_succ n m hle))))
          (shw (NonNeg (subNatNat (nat::succ m) (nat::succ n))))
          (unf subNatNat)
          (rew hz)
          (app NonNeg::mk))))))

(thm lt_of_not_le_nat () ((m nat) (n nat)) (-> (not (<= m n)) (< n m))
  (fix h)
  (cas (nat::lt_or_ge n m)
    (is (inl h2) (qed h2))
    (is (inr h2) exf (app h) (qed h2))))

(thm not_le_of_ble_eq_false () ((a big) (b big)) (-> (== (ble a b) false) (not (<= a b)))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n)
          (fix h hle)
          (hav (:= hnle (not (<= m n)) (nat::not_le_of_ble_eq_false m n h)))
          (hav (:= hlt (< n m) (lt_of_not_le_nat m n hnle)))
          (hav (:= hpos (exi ((k nat)) (== (- m n) (nat::succ k))) (sub_succ_of_lt_nat m n hlt)))
          (cas hpos (is (intro k hk)
            (cas m
              (is zero (app (nat::not_succ_le_zero n)) (qed hlt))
              (is (succ j)
                (rvt hle)
                (shw (-> (NonNeg (subNatNat n (nat::succ j))) false))
                (unf subNatNat)
                (rew hk)
                (fix hneg)
                (app (not_nonneg_negSucc k))
                (qed hneg))))))
        (is (negSucc n)
          (fix h hle)
          (cas m
            (is zero (app (not_nonneg_negSucc n)) (qed hle))
            (is (succ j) (app (not_nonneg_negSucc (nat::succ (+ n j)))) (qed hle))))))
    (is (negSucc m)
      (cas b
        (is (ofNat n) (fix h) abs)
        (is (negSucc n)
          (fix h hle)
          (hav (:= hnle (not (<= n m)) (nat::not_le_of_ble_eq_false n m h)))
          (hav (:= hlt (< m n) (lt_of_not_le_nat n m hnle)))
          (hav (:= hpos (exi ((k nat)) (== (- (nat::succ n) (nat::succ m)) (nat::succ k)))
            (sub_succ_of_lt_nat (nat::succ n) (nat::succ m) (nat::succ_le_succ (nat::succ m) n hlt))))
          (cas hpos (is (intro k hk)
            (rvt hle)
            (shw (-> (NonNeg (subNatNat (nat::succ m) (nat::succ n))) false))
            (unf subNatNat)
            (rew hk)
            (fix hneg)
            (app (not_nonneg_negSucc k))
            (qed hneg))))))))
