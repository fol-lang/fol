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

(thm nonneg_of_pos () ((a big)) (-> (< 0 a) (<= 0 a))
  (fix h) lia)

(thm pos_of_one_le () ((a big)) (-> (<= 1 a) (< 0 a))
  (fix h) lia)

(thm tmod_lt_of_nonneg_pos () ((a big) (b big))
  (-> (<= 0 a) (< 0 b) (< (tmod a b) b))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n)
          (fix _ hb)
          (rew tmod_o nat_abs_o)
          (hav (:= hn (< 0 n))) lia
          (hav (:= hlt (< (% m n) n) (nat::mod_lt m n hn)))
          lia)
        (is (negSucc n) (fix _ hb) exf lia)))
    (is (negSucc m) (fix ha _) exf (app (not_nonneg_negSucc m)) (qed ha))))
