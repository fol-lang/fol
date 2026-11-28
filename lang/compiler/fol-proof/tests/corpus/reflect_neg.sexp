; False theorems about reflected code: every one must be refused.

(thm half_sum_le_unbounded () ((a int) (b int))
  (-> (and (<= 0 a) (<= a b)) (<= (basic::half_sum a b) b))
  (fix h) (unf basic::half_sum) lia)

(thm half_sum_max_returns () () (.ret (basic::half_sum 9223372036854775807 1)) evl)

(thm sign_five_zero () () (== (std::nums::sign_int 5) 0) evl)

(thm safe_div_zero_returns () ((a int)) (.ret (basic::safe_div a 0))
  (unf basic::safe_div) lia)

(thm gcd_min_returns () () (.ret (std::nums::gcd (neg 9223372036854775808) 1)) evl)

(thm every_int_even () ((v int)) (std::nums::is_even v)
  (unf std::nums::is_even) lia)

(thm clamp_below_low () ((v int) (lo int) (hi int)) (<= (std::nums::clamp_int v lo hi) lo)
  (unf std::nums::clamp_int) lia)

(thm safe_div_reports_eight () () (.rpt (basic::safe_div 1 0) 8) evl)
