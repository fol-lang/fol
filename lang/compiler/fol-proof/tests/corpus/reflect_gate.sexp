; The P4 gate: theorems about reflected exec routines (std::nums and the
; basic fixture), with breaks and reports.

(thm half_sum_breaks () () (.brk (basic::half_sum 9223372036854775807 1)) evl)

(thm half_sum_four_six () () (== (basic::half_sum 4 6) 5) evl)

(thm half_sum_le () ((a int) (b int))
  (-> (and (<= 0 a) (<= a b) (<= b 1000000)) (<= (basic::half_sum a b) b))
  (fix h) (unf basic::half_sum) lia)

(thm safe_div_reports () () (.rpt (basic::safe_div 1 0) 7) evl)

(thm safe_div_zero () ((a int)) (.rpt (basic::safe_div a 0) 7)
  (unf basic::safe_div) lia)

(thm safe_div_two () ((a int)) (.ret (basic::safe_div a 2))
  (unf basic::safe_div) lia)

(thm clamp_in_range () ((v int) (lo int) (hi int))
  (-> (<= lo hi) (and (<= lo (std::nums::clamp_int v lo hi)) (<= (std::nums::clamp_int v lo hi) hi)))
  (fix h) (unf std::nums::clamp_int) lia)

(thm clamp_id () ((v int) (lo int) (hi int))
  (-> (and (<= lo v) (<= v hi)) (== (std::nums::clamp_int v lo hi) v))
  (fix h) (unf std::nums::clamp_int) lia)

(thm clamp_swap () ((v int) (lo int) (hi int))
  (== (std::nums::clamp_int v lo hi) (std::nums::clamp_int v hi lo))
  (unf std::nums::clamp_int) lia)

(thm clamp_ret () ((v int) (lo int) (hi int)) (.ret (std::nums::clamp_int v lo hi))
  (unf std::nums::clamp_int))

(thm sign_pos () ((v int)) (-> (> v 0) (== (std::nums::sign_int v) 1))
  (fix h) (unf std::nums::sign_int) lia)

(thm sign_neg () ((v int)) (-> (< v 0) (== (std::nums::sign_int v) (neg 1)))
  (fix h) (unf std::nums::sign_int) lia)

(thm sign_zero () () (== (std::nums::sign_int 0) 0) evl)

(thm sign_range () ((v int))
  (and (<= (neg 1) (std::nums::sign_int v)) (<= (std::nums::sign_int v) 1))
  (unf std::nums::sign_int) lia)

(thm is_even_ret () ((v int)) (.ret (std::nums::is_even v))
  (unf std::nums::is_even) lia)

(thm is_even_iff () ((v int)) (<-> (std::nums::is_even v) (== (% v 2) 0))
  (unf std::nums::is_even) lia)

(thm is_even_four () () (std::nums::is_even 4) evl)

(thm is_even_seven () () (not (std::nums::is_even 7)) evl)

(thm is_even_min () () (std::nums::is_even (neg 9223372036854775808)) evl)

(thm gcd_84_36 () () (== (std::nums::gcd 84 36) 12) evl)

(thm gcd_neg () () (== (std::nums::gcd (neg 48) 18) 6) evl)

(thm gcd_min () () (== (std::nums::gcd (neg 9223372036854775808) 6) 2) evl)
(thm gcd_min_breaks () () (.brk (std::nums::gcd (neg 9223372036854775808) 0)) evl)

(thm gcd_loop_nonneg () ((n nat))
  (all ((a int) (b int))
    (-> (< (big::nat_abs b) n) (<= 0 a) (<= 0 b) (<= 0 (std::nums::gcd::loop_b a b))))
  (ind n
    (is zero (fix a b h1 h2 h3) exf lia)
    (is (succ k ih) (fix a b h1 h2 h3) (unf std::nums::gcd::loop_b) lia)))

(thm gcd_loop_nonneg2 () ((a int) (b int))
  (-> (<= 0 a) (<= 0 b) (<= 0 (std::nums::gcd::loop_b a b)))
  (fix h2 h3) (hav (:= L _ (gcd_loop_nonneg (nat::succ (big::nat_abs b))))) lia)

(thm gcd_nonneg () ((x int) (y int))
  (-> (!= x (neg 9223372036854775808)) (!= y (neg 9223372036854775808)) (<= 0 (std::nums::gcd x y)))
  (fix h1 h2) (hav (:= L _ gcd_loop_nonneg2)) (unf std::nums::gcd) lia)

(thm gcd_zero_right () ((x int))
  (-> (!= x (neg 9223372036854775808))
      (or (== (std::nums::gcd x 0) x) (== (std::nums::gcd x 0) (neg x))))
  (fix h) (unf std::nums::gcd) lia)
