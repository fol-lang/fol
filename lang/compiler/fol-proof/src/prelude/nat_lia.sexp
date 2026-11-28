; Case facts `lia` adds for `nat` subtraction, remainder, and quotient atoms.
(namespace nat)

(thm sub_add_eq_zero () ((a nat) (d nat)) (== (- a (+ a d)) 0)
  (ind a
    (is zero (rew zero_add zero_sub))
    (is (succ k ih) (rew succ_add succ_sub_succ ih))))

(thm sub_eq_zero_of_le () ((a nat) (b nat)) (-> (<= a b) (== (- a b) 0))
  (fix h)
  (cas (exists_of_le a b h)
    (is (intro d hd) (rew hd) (app sub_add_eq_zero))))

(thm sub_cases () ((a nat) (b nat))
  (or (and (<= b a) (== (+ (- a b) b) a)) (and (< a b) (== (- a b) 0)))
  (cas (lt_or_ge a b)
    (is (inl h) rgt ctr (qed h) (app sub_eq_zero_of_le) (app le_of_lt) (qed h))
    (is (inr h) lft ctr (qed h) (app sub_add_cancel) (qed h))))

(thm mod_lt_of_ne () ((a nat) (b nat)) (-> (!= b 0) (< (% a b) b))
  (fix h) (app mod_lt) lia)
