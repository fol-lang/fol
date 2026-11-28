; Case facts `lia` adds for remainder, quotient, and absolute-value atoms.
(namespace big)

(thm nat_abs_cases () ((x big))
  (or (and (<= 0 x) (== (ofNat (nat_abs x)) x)) (and (<= x 0) (== (ofNat (nat_abs x)) (neg x))))
  (cas x
    (is (ofNat m) lft ctr (app nonneg_of_nat) rfl)
    (is (negSucc m) rgt ctr (qed (neg_of_nat_nonpos (nat::succ m))) rfl)))

(thm negSucc_lt_zero () ((m nat)) (< (negSucc m) 0) lia)

(thm tmod_sign () ((a big) (b big))
  (or (and (<= 0 a) (<= 0 (tmod a b))) (and (< a 0) (<= (tmod a b) 0)))
  (cas a
    (is (ofNat m) lft ctr (app nonneg_of_nat) (app tmod_nonneg) (app nonneg_of_nat))
    (is (negSucc m) rgt ctr
      (qed (negSucc_lt_zero m))
      (app tmod_nonpos) (qed (neg_of_nat_nonpos (nat::succ m))))))
