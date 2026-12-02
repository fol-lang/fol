; Natural-number lemmas, proved with the core tactics.
(namespace nat)

(thm add_zero () ((n nat)) (== (+ n 0) n) :smp rfl)
(thm add_succ () ((n nat) (m nat)) (== (+ n (succ m)) (succ (+ n m))) rfl)
(thm add_one () ((n nat)) (== (+ n 1) (succ n)) rfl)

(thm zero_add () ((n nat)) (== (+ 0 n) n) :smp
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew add_succ ih))))

(thm succ_add () ((n nat) (m nat)) (== (+ (succ n) m) (succ (+ n m)))
  (ind m
    (is zero rfl)
    (is (succ k ih) (rew add_succ add_succ ih))))

(thm add_comm () ((n nat) (m nat)) (== (+ n m) (+ m n))
  (ind m
    (is zero (rew zero_add))
    (is (succ k ih) (rew add_succ succ_add ih))))

(thm add_assoc () ((n nat) (m nat) (k nat)) (== (+ (+ n m) k) (+ n (+ m k)))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew add_succ add_succ add_succ ih))))

(thm add_left_comm () ((n nat) (m nat) (k nat)) (== (+ n (+ m k)) (+ m (+ n k)))
  (rew :rev add_assoc)
  (rew (add_comm n m))
  (rew add_assoc))

(thm add_right_comm () ((n nat) (m nat) (k nat)) (== (+ (+ n m) k) (+ (+ n k) m))
  (rew add_assoc (add_comm m k))
  (rew :rev add_assoc))

(thm succ_ne_zero () ((n nat)) (!= (succ n) 0)
  (fix h) abs)

(thm succ_inj () ((n nat) (m nat)) (-> (== (succ n) (succ m)) (== n m))
  (fix h)
  (qed (congrArg pred h)))

(thm mul_zero () ((n nat)) (== (* n 0) 0) :smp rfl)
(thm mul_succ () ((n nat) (m nat)) (== (* n (succ m)) (+ (* n m) n)) rfl)

(thm zero_mul () ((n nat)) (== (* 0 n) 0) :smp
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew mul_succ ih))))

(thm succ_mul () ((n nat) (m nat)) (== (* (succ n) m) (+ (* n m) m))
  (ind m
    (is zero rfl)
    (is (succ k ih)
      (rew mul_succ mul_succ ih add_succ add_succ add_right_comm))))

(thm mul_comm () ((n nat) (m nat)) (== (* n m) (* m n))
  (ind m
    (is zero (rew zero_mul))
    (is (succ k ih) (rew mul_succ succ_mul ih))))

(thm mul_one () ((n nat)) (== (* n 1) n) :smp
  (rew (mul_succ n 0) mul_zero zero_add))

(thm one_mul () ((n nat)) (== (* 1 n) n) :smp
  (rew mul_comm mul_one))

(thm mul_add () ((n nat) (m nat) (k nat)) (== (* n (+ m k)) (+ (* n m) (* n k)))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew add_succ mul_succ mul_succ ih add_assoc))))

(thm add_mul () ((n nat) (m nat) (k nat)) (== (* (+ n m) k) (+ (* n k) (* m k)))
  (rew mul_comm mul_add (mul_comm k n) (mul_comm k m)))

(thm mul_assoc () ((n nat) (m nat) (k nat)) (== (* (* n m) k) (* n (* m k)))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew mul_succ mul_succ ih mul_add))))

(thm mul_left_comm () ((n nat) (m nat) (k nat)) (== (* n (* m k)) (* m (* n k)))
  (rew :rev mul_assoc)
  (rew (mul_comm n m))
  (rew mul_assoc))

; ------------------------------------------------------------------ order

(thm le_refl () ((n nat)) (<= n n) rfl)

(thm le_succ () ((n nat)) (<= n (succ n))
  (app le::step) rfl)

(thm zero_le () ((n nat)) (<= 0 n)
  (ind n
    (is zero rfl)
    (is (succ k ih) (app le::step) (qed ih))))

(thm le_trans () ((a nat) (b nat) (c nat)) (-> (<= a b) (<= b c) (<= a c))
  (fix h1 h2)
  (ind h2
    (is refl (qed h1))
    (is (step m h ih) (app le::step) (qed ih))))

(thm succ_le_succ () ((n nat) (m nat)) (-> (<= n m) (<= (succ n) (succ m)))
  (fix h)
  (ind h
    (is refl rfl)
    (is (step k h2 ih) (app le::step) (qed ih))))

(thm le_of_succ_le () ((n nat) (m nat)) (-> (<= (succ n) m) (<= n m))
  (fix h)
  (ind h
    (is refl (app le_succ))
    (is (step k h2 ih) (app le::step) (qed ih))))

(thm le_of_succ_le_succ () ((n nat) (m nat)) (-> (<= (succ n) (succ m)) (<= n m))
  (fix h)
  (cas h
    (is refl rfl)
    (is (step k h2) (app le_of_succ_le) (qed h2))))

(thm not_succ_le_zero () ((n nat)) (-> (<= (succ n) 0) false)
  (fix h) (cas h))

(thm not_succ_le_self () ((n nat)) (not (<= (succ n) n))
  (ind n
    (is zero (fix h) (app not_succ_le_zero) (qed h))
    (is (succ k ih) (fix h) (app ih) (app le_of_succ_le_succ) (qed h))))

(thm lt_irrefl () ((n nat)) (not (< n n))
  (app not_succ_le_self))

(thm le_add_right () ((n nat) (k nat)) (<= n (+ n k))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew add_succ) (app le::step) (qed ih))))

(thm le_add_left () ((n nat) (k nat)) (<= n (+ k n))
  (rew add_comm) (app le_add_right))

(thm add_le_add_left () ((n nat) (m nat) (k nat)) (-> (<= n m) (<= (+ k n) (+ k m)))
  (fix h)
  (ind h
    (is refl rfl)
    (is (step j h2 ih) (rew add_succ) (app le::step) (qed ih))))

(thm add_le_add_right () ((n nat) (m nat) (k nat)) (-> (<= n m) (<= (+ n k) (+ m k)))
  (fix h)
  (rew (add_comm n k) (add_comm m k))
  (app add_le_add_left) (qed h))

(thm add_le_add () ((a nat) (b nat) (c nat) (d nat)) (-> (<= a b) (<= c d) (<= (+ a c) (+ b d)))
  (fix h1 h2)
  (app (le_trans (+ a c) (+ b c) (+ b d)))
  (app add_le_add_right) (qed h1)
  (app add_le_add_left) (qed h2))

(thm mul_le_mul_left () ((a nat) (b nat) (k nat)) (-> (<= a b) (<= (* k a) (* k b)))
  (fix h)
  (ind h
    (is refl rfl)
    (is (step j h2 ih)
      (rew mul_succ)
      (app (le_trans (* k a) (* k j) (+ (* k j) k)))
      (qed ih)
      (app le_add_right))))

(thm le_antisymm () ((n nat) (m nat)) (-> (<= n m) (<= m n) (== n m))
  (fix h1)
  (ind h1
    (is refl (fix h) rfl)
    (is (step k h2 ih)
      (fix h3)
      exf
      (app (not_succ_le_self k))
      (app (le_trans (succ k) n k))
      (qed h3)
      (qed h2))))

(thm lt_or_ge () ((n nat) (m nat)) (or (< n m) (<= m n))
  (ind m
    (is zero rgt (app zero_le))
    (is (succ k ih)
      (cas ih
        (is (inl h) lft (app le::step) (qed h))
        (is (inr h)
          (cas h
            (is refl lft rfl)
            (is (step j h2) rgt (app succ_le_succ) (qed h2))))))))

(thm not_le () ((n nat) (m nat)) (-> (not (<= n m)) (< m n))
  (fix h)
  (cas (lt_or_ge m n)
    (is (inl h2) (qed h2))
    (is (inr h2) exf (app h) (qed h2))))

(thm le_of_lt () ((n nat) (m nat)) (-> (< n m) (<= n m))
  (fix h) (app le_of_succ_le) (qed h))

; ------------------------------------------------------------------ boolean comparisons

(thm eq_of_beq_eq_true () ((n nat) (m nat)) (-> (== (beq n m) true) (== n m))
  (rvt m)
  (ind n
    (is zero (fix m) (cas m (is zero (fix h) rfl) (is (succ k) (fix h) abs)))
    (is (succ k ih)
      (fix m)
      (cas m
        (is zero (fix h) abs)
        (is (succ j) (fix h) (hav (:= e (== k j) (ih j h))) (rew e))))))

(thm ne_of_beq_eq_false () ((n nat) (m nat)) (-> (== (beq n m) false) (!= n m))
  (rvt m)
  (ind n
    (is zero (fix m) (cas m (is zero (fix h) abs) (is (succ k) (fix h e) abs)))
    (is (succ k ih)
      (fix m)
      (cas m
        (is zero (fix h e) abs)
        (is (succ j) (fix h e) (app (ih j h)) (app succ_inj) (qed e))))))

(thm le_of_ble_eq_true () ((n nat) (m nat)) (-> (== (ble n m) true) (<= n m))
  (rvt m)
  (ind n
    (is zero (fix m h) (app zero_le))
    (is (succ k ih)
      (fix m)
      (cas m
        (is zero (fix h) abs)
        (is (succ j) (fix h) (app succ_le_succ) (app ih) (qed h))))))

(thm not_le_of_ble_eq_false () ((n nat) (m nat)) (-> (== (ble n m) false) (not (<= n m)))
  (rvt m)
  (ind n
    (is zero (fix m h) abs)
    (is (succ k ih)
      (fix m)
      (cas m
        (is zero (fix h hle) (app not_succ_le_zero) (qed hle))
        (is (succ j) (fix h hle) (app (ih j h)) (app le_of_succ_le_succ) (qed hle))))))

; ------------------------------------------------------------------ for `lia`

(thm add_add_add_comm () ((a nat) (b nat) (c nat) (d nat)) (== (+ (+ a b) (+ c d)) (+ (+ a c) (+ b d)))
  (rew add_assoc add_assoc (add_left_comm b c d)))

(thm le_zero () ((n nat)) (-> (<= n 0) (== n 0))
  (fix h) (cas h (is refl rfl)))

(thm le_of_eq () ((a nat) (b nat)) (-> (== a b) (<= a b))
  (fix h) (rew h))

(thm ge_of_eq () ((a nat) (b nat)) (-> (== a b) (<= b a))
  (fix h) (rew h))

(thm not_lt () ((a nat) (b nat)) (-> (not (< a b)) (<= b a))
  (fix h)
  (cas (lt_or_ge a b)
    (is (inl h2) exf (app h) (qed h2))
    (is (inr h2) (qed h2))))

(thm lt_or_gt_of_ne () ((a nat) (b nat)) (-> (!= a b) (or (< a b) (< b a)))
  (fix h)
  (cas (lt_or_ge a b)
    (is (inl h2) lft (qed h2))
    (is (inr h2)
      (cas h2
        (is refl exf (app h) rfl)
        (is (step k h3) rgt (app succ_le_succ) (qed h3))))))

(thm le_by_contra () ((a nat) (b nat)) (-> (-> (< b a) false) (<= a b))
  (fix h)
  (cas (lt_or_ge b a)
    (is (inl h2) exf (app h) (qed h2))
    (is (inr h2) (qed h2))))

(thm mul_le_mul_right () ((a nat) (b nat) (k nat)) (-> (<= a b) (<= (* a k) (* b k)))
  (fix h)
  (rew (mul_comm a k) (mul_comm b k))
  (app mul_le_mul_left) (qed h))

(thm lin_contra () ((cl nat) (vl nat) (cr nat) (vr nat))
  (-> (<= (+ cl vl) (+ cr vr)) (<= vr vl) (<= (+ cr 1) cl) false)
  (fix h1 h2 h3)
  (app (not_succ_le_self (+ cr vr)))
  (app (le_trans (succ (+ cr vr)) (+ cl vl) (+ cr vr)))
  (hav (:= e (== (+ (+ cr 1) vr) (succ (+ cr vr)))))
  (rew add_right_comm)
  (rew :rev e)
  (app add_le_add) (qed h3) (qed h2)
  (qed h1))
