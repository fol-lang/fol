; False `big`/`int` goals `lia` must refuse.
(namespace zn)

(thm f_nonpos () ((x big)) (<= x 0) lia)
(thm f_strict () ((x big) (y big)) (-> (<= x y) (< x y)) lia)
(thm f_below_max () ((x int)) (< x 9223372036854775807) lia)
(thm f_floor_neg () ((x big)) (<= (* 2 (/ x 2)) x) lia)
(thm f_neg_neg () ((x big)) (-> (< x 0) (< (neg x) 0)) lia)
(thm f_sum_fits () ((x int) (y int)) (<= (+ x y) 9223372036854775807) lia)
(thm f_even () ((x big)) (== (% x 2) 0) lia)
(thm f_ne_lt () ((x big) (y big)) (-> (!= x y) (< x y)) lia)
(thm f_abs_id () ((x big)) (== (big::nat_abs x) x) lia)
(thm f_rem_pos () ((x big) (y big)) (-> (!= y 0) (<= 0 (% x y))) lia)
