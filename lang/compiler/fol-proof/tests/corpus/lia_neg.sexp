; `lia` must not prove these: each is false (or not linear-arithmetic valid).
(namespace bad)

(thm succ_le_self () ((x nat)) (<= (+ x 1) x) lia)
(thm wrong_dir () ((x nat) (y nat)) (-> (<= x y) (<= y x)) lia)
(thm strict_of_le () ((x nat) (y nat)) (-> (<= x y) (< x y)) lia)
(thm sum_too_small () ((x nat) (y nat)) (-> (== (+ x y) 10) (<= x 9)) lia)
(thm zero_only () ((x nat)) (== x 0) lia)
(thm half () ((x nat) (y nat)) (-> (<= (* 2 x) y) (<= (* 3 x) y)) lia)
(thm neq () ((x nat)) (!= x 3) lia)
(thm false_goal () ((x nat)) false lia)
