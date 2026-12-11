; Bit-level lemmas over `Nat.bit_op` for the `bv` automation tactic.
(namespace nat)

(thm bit_op_zero () ((f (-> bol bol bol)) (a nat) (b nat))
  (== (bit_op 0 f a b) 0)
  rfl)

(thm bit_op_succ () ((k nat) (f (-> bol bol bol)) (a nat) (b nat))
  (== (bit_op (succ k) f a b)
      (+ (if (f (beq (% a 2) 1) (beq (% b 2) 1)) 1 0)
         (* 2 (bit_op k f (/ a 2) (/ b 2)))))
  rfl)

(thm bit_op_and_le_left () ((k nat))
  (all ((a nat) (b nat)) (<= (bit_op k bol::and a b) a))
  (ind k
    (is zero (fix a b) (rew bit_op_zero) lia)
    (is (succ k ih)
      (fix a b)
      (rew bit_op_succ)
      (hav (:= hih (<= (bit_op k bol::and (/ a 2) (/ b 2)) (/ a 2)) (ih (/ a 2) (/ b 2))))
      (hav (:= hdm (== (+ (* 2 (/ a 2)) (% a 2)) a) (div_add_mod a 2)))
      (cas (beq (% a 2) 1)
        (is false (shw (<= (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) a)) lia)
        (is true
          (hav (:= ha (== (% a 2) 1) (eq_of_beq_eq_true (% a 2) 1 h_eq)))
          (cas (beq (% b 2) 1)
            (is false (shw (<= (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) a)) lia)
            (is true (shw (<= (+ 1 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) a)) lia)))))))

(thm bit_op_and_le_right () ((k nat))
  (all ((a nat) (b nat)) (<= (bit_op k bol::and a b) b))
  (ind k
    (is zero (fix a b) (rew bit_op_zero) lia)
    (is (succ k ih)
      (fix a b)
      (rew bit_op_succ)
      (hav (:= hih (<= (bit_op k bol::and (/ a 2) (/ b 2)) (/ b 2)) (ih (/ a 2) (/ b 2))))
      (hav (:= hdm (== (+ (* 2 (/ b 2)) (% b 2)) b) (div_add_mod b 2)))
      (cas (beq (% a 2) 1)
        (is false (shw (<= (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) b)) lia)
        (is true
          (cas (beq (% b 2) 1)
            (is false (shw (<= (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) b)) lia)
            (is true
              (hav (:= hb (== (% b 2) 1) (eq_of_beq_eq_true (% b 2) 1 h_eq)))
              (shw (<= (+ 1 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) b))
              lia)))))))

(thm bit_op_lt_pow () ((k nat) (f (-> bol bol bol)))
  (all ((a nat) (b nat)) (< (bit_op k f a b) (pow 2 k)))
  (ind k
    (is zero (fix a b) (rew bit_op_zero) evl)
    (is (succ k ih)
      (fix a b)
      (rew bit_op_succ)
      (shw (< (+ (if (f (beq (% a 2) 1) (beq (% b 2) 1)) 1 0)
                 (* 2 (bit_op k f (/ a 2) (/ b 2))))
              (* (pow 2 k) 2)))
      (hav (:= hih (< (bit_op k f (/ a 2) (/ b 2)) (pow 2 k)) (ih (/ a 2) (/ b 2))))
      (cas (f (beq (% a 2) 1) (beq (% b 2) 1))
        (is false (shw (< (+ 0 (* 2 (bit_op k f (/ a 2) (/ b 2)))) (* (pow 2 k) 2))) lia)
        (is true (shw (< (+ 1 (* 2 (bit_op k f (/ a 2) (/ b 2)))) (* (pow 2 k) 2))) lia)))))

(thm bit_op_and_zero_right () ((k nat))
  (all ((a nat)) (== (bit_op k bol::and a 0) 0))
  (ind k
    (is zero (fix a) rfl)
    (is (succ k ih)
      (fix a)
      (rew bit_op_succ)
      (cas (beq (% a 2) 1)
        (is false (shw (== (+ 0 (* 2 (bit_op k bol::and (/ a 2) 0))) 0)) (rew (ih (/ a 2))))
        (is true (shw (== (+ 0 (* 2 (bit_op k bol::and (/ a 2) 0))) 0)) (rew (ih (/ a 2))))))))

(thm bit_op_or_zero_right () ((k nat))
  (all ((a nat)) (-> (< a (pow 2 k)) (== (bit_op k bol::or a 0) a)))
  (ind k
    (is zero (fix a h) (rew bit_op_zero) (hav (:= h1 (< a 1) h)) lia)
    (is (succ k ih)
      (fix a h)
      (rew bit_op_succ)
      (hav (:= hdm (== (+ (* 2 (/ a 2)) (% a 2)) a) (div_add_mod a 2)))
      (hav (:= hp (< a (* (pow 2 k) 2)) h))
      (hav (:= hlt (< (/ a 2) (pow 2 k))))
      lia
      (hav (:= hih (== (bit_op k bol::or (/ a 2) 0) (/ a 2)) (ih (/ a 2) hlt)))
      (cas (beq (% a 2) 1)
        (is false
          (hav (:= ha (!= (% a 2) 1) (ne_of_beq_eq_false (% a 2) 1 h_eq)))
          (shw (== (+ 0 (* 2 (bit_op k bol::or (/ a 2) 0))) a))
          lia)
        (is true
          (hav (:= ha (== (% a 2) 1) (eq_of_beq_eq_true (% a 2) 1 h_eq)))
          (shw (== (+ 1 (* 2 (bit_op k bol::or (/ a 2) 0))) a))
          lia)))))

(thm bit_op_and_even_right () ((k nat) (a nat) (b nat))
  (-> (== (% b 2) 0)
      (== (bit_op (succ k) bol::and a b) (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))))
  (fix hb)
  (rew bit_op_succ hb)
  (cas (beq (% a 2) 1)
    (is false (shw (== (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) (* 2 (bit_op k bol::and (/ a 2) (/ b 2))))) lia)
    (is true (shw (== (+ 0 (* 2 (bit_op k bol::and (/ a 2) (/ b 2)))) (* 2 (bit_op k bol::and (/ a 2) (/ b 2))))) lia)))

(thm mod_eq_of_lt () ((a nat) (b nat)) (-> (< a b) (== (% a b) a))
  (fix h)
  (rew mod_modx modx_succ)
  spl
  spl
  rfl
  (hav (:= hle (<= b a) (le_of_ble_eq_true b a h_eq)))
  lia
  (hav (:= he (== b 0) (eq_of_beq_eq_true b 0 h_eq)))
  lia)
