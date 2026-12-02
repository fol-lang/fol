; False goals near the parity corpus: tightening must not prove them.
(namespace pan)

(thm f_double () ((x nat)) (-> (== (* 2 x) 4) (== x 3)) lia)
(thm f_even () ((n nat)) (!= (+ n n) 2) lia)
(thm f_strip () ((x nat) (y nat))
  (-> (<= (+ (* 3 y) 1) (* 3 x)) (<= (* 3 x) (+ (* 3 y) 3)) false) lia)
(thm f_half_up () ((x nat)) (-> (<= 3 (* 2 x)) (<= 3 x)) lia)
(thm f_mod_even () ((n nat) (k nat)) (-> (== (% n 2) 0) (!= n (* 2 k))) lia)
(thm f_b_double () ((x big)) (-> (== (* 2 x) (neg 4)) (== x 2)) lia)
(thm f_b_even () ((n big)) (!= (+ n n) (neg 2)) lia)
(thm f_i_even () ((n int)) (!= (+ n n) 2) lia)
