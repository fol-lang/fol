; `[dec = m]` well-founded recursion for ghost functions.
(namespace wfc)

(fun cnt () ((n nat)) nat (if (== n 0) 0 (+ (cnt (- n 1)) 1)) (:dec n))

(thm cnt_zero () () (== (cnt 0) 0) evl)
(thm cnt_five () () (== (cnt 5) 5) evl)

(thm cnt_succ () ((n nat)) (== (cnt (+ n 1)) (+ (cnt n) 1))
  (unf cnt))

(fun ggcd () ((a nat) (b nat)) nat (if (== b 0) a (ggcd b (% a b))) (:dec b))

(thm ggcd_84_36 () () (== (ggcd 84 36) 12) evl)

(fun half_down () ((x big)) big (if (<= x 1) 0 (+ (half_down (- x 2)) 1)) (:dec (big::nat_abs x)))

(thm half_down_seven () () (== (half_down 7) 3) evl)
