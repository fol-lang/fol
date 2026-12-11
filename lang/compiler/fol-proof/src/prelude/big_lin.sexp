; Integers as differences of naturals, and truncating division.
(namespace big)

; ------------------------------------------------------------------ parts

(fun pos () ((a big)) nat (when a (is (ofNat m) m) (is (negSucc m) 0)))

(fun ngp () ((a big)) nat (when a (is (ofNat m) 0) (is (negSucc m) (nat::succ m))))

(fun nat_abs () ((a big)) nat (when a (is (ofNat m) m) (is (negSucc m) (nat::succ m))))

; ------------------------------------------------------------------ differences

(thm sub_add_add () ((m nat) (n nat) (k nat)) (== (subNatNat (+ m k) (+ n k)) (subNatNat m n))
  (unf subNatNat)
  (rew nat::add_sub_add_right nat::add_sub_add_right))

(thm sub_nat_nat_zero () ((x nat)) (== (subNatNat x 0) (ofNat x))
  (unf subNatNat)
  (rew nat::zero_sub))

(thm pair () ((a big)) (== a (subNatNat (pos a) (ngp a)))
  (cas a
    (is (ofNat m) (unf pos ngp) (rew sub_nat_nat_zero))
    (is (negSucc m) (unf pos ngp))))

(thm rep () ((p nat) (n nat) (q nat) (r nat)) (-> (== (+ p r) (+ q n)) (== (subNatNat p n) (subNatNat q r)))
  (fix h)
  (rew :rev (sub_add_add p n r))
  (rew h (nat::add_comm n r) (sub_add_add q r n)))

(thm canon_pos () ((p nat) (n nat) (d nat)) (-> (== (+ n d) p) (== (subNatNat p n) (ofNat d)))
  (fix h)
  (rew (rep p n d 0) sub_nat_nat_zero)
  lia)

(thm canon_neg () ((p nat) (n nat) (e nat)) (-> (== (+ p (nat::succ e)) n) (== (subNatNat p n) (negSucc e)))
  (fix h)
  (rew (rep p n 0 (nat::succ e)))
  lia)

(thm sub_nat_nat_add () ((n nat) (d nat)) (== (subNatNat (+ n d) n) (ofNat d))
  (app canon_pos) rfl)

(thm sub_nat_nat_neg () ((p nat) (x nat)) (== (subNatNat p (+ p x)) (negOfNat x))
  (cas x
    (is zero (rew (canon_pos p (+ p 0) 0)) lia)
    (is (succ e) (rew (canon_neg p (+ p (nat::succ e)) e)) rfl)))

(thm trich () ((p nat) (n nat))
  (or (exi ((d nat)) (== (+ n d) p)) (exi ((e nat)) (== (+ p (nat::succ e)) n)))
  (cas (nat::lt_or_ge p n)
    (is (inl h) rgt (cas (nat::exists_of_le (nat::succ p) n h) (is (intro e he) (wit e) lia)))
    (is (inr h) lft (cas (nat::exists_of_le n p h) (is (intro d hd) (wit d) lia)))))

(thm add_pair () ((p1 nat) (n1 nat) (p2 nat) (n2 nat))
  (== (+ (subNatNat p1 n1) (subNatNat p2 n2)) (subNatNat (+ p1 p2) (+ n1 n2)))
  (cas (trich p1 n1)
    (is (inl h1) (cas h1 (is (intro d1 hd1)
      (cas (trich p2 n2)
        (is (inl h2) (cas h2 (is (intro d2 hd2)
          (rew (canon_pos p1 n1 d1 hd1) (canon_pos p2 n2 d2 hd2) (canon_pos (+ p1 p2) (+ n1 n2) (+ d1 d2)))
          lia)))
        (is (inr h2) (cas h2 (is (intro e2 he2)
          (rew (canon_pos p1 n1 d1 hd1) (canon_neg p2 n2 e2 he2) (rep (+ p1 p2) (+ n1 n2) d1 (nat::succ e2)))
          lia)))))))
    (is (inr h1) (cas h1 (is (intro e1 he1)
      (cas (trich p2 n2)
        (is (inl h2) (cas h2 (is (intro d2 hd2)
          (rew (canon_neg p1 n1 e1 he1) (canon_pos p2 n2 d2 hd2) (rep (+ p1 p2) (+ n1 n2) d2 (nat::succ e1)))
          lia)))
        (is (inr h2) (cas h2 (is (intro e2 he2)
          (rew (canon_neg p1 n1 e1 he1) (canon_neg p2 n2 e2 he2) (canon_neg (+ p1 p2) (+ n1 n2) (nat::succ (+ e1 e2))))
          lia)))))))))

(thm neg_pair () ((p nat) (n nat)) (== (neg (subNatNat p n)) (subNatNat n p))
  (cas (trich p n)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p n d hd))
      (cas d
        (is zero (rew (canon_pos n p 0)) lia)
        (is (succ e) (rew (canon_neg n p e)) lia)))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p n e he) (canon_pos n p (nat::succ e)))
      lia)))))

(thm mul_pair () ((k nat) (p nat) (n nat)) (== (* (ofNat k) (subNatNat p n)) (subNatNat (* k p) (* k n)))
  (cas (trich p n)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p n d hd))
      (rew :rev hd)
      (rew nat::mul_add sub_nat_nat_add))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p n e he))
      (rew :rev he)
      (rew nat::mul_add sub_nat_nat_neg))))))

(thm mul_pair_neg () ((k nat) (p nat) (n nat))
  (== (* (negSucc k) (subNatNat p n)) (subNatNat (* (nat::succ k) n) (* (nat::succ k) p)))
  (cas (trich p n)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p n d hd))
      (rew :rev hd)
      (rew nat::mul_add sub_nat_nat_neg))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p n e he))
      (rew :rev he)
      (rew nat::mul_add sub_nat_nat_add))))))

(thm pair_mul () ((k nat) (p nat) (n nat)) (== (* (subNatNat p n) (ofNat k)) (subNatNat (* p k) (* n k)))
  (cas (trich p n)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p n d hd))
      (rew :rev hd)
      (rew nat::add_mul sub_nat_nat_add))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p n e he))
      (rew :rev he)
      (rew nat::add_mul sub_nat_nat_neg))))))

(thm pair_mul_neg () ((k nat) (p nat) (n nat))
  (== (* (subNatNat p n) (negSucc k)) (subNatNat (* n (nat::succ k)) (* p (nat::succ k))))
  (cas (trich p n)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p n d hd))
      (rew :rev hd)
      (rew nat::add_mul sub_nat_nat_neg))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p n e he))
      (rew :rev he)
      (rew nat::add_mul sub_nat_nat_add))))))

(thm sub_pair () ((p1 nat) (n1 nat) (p2 nat) (n2 nat))
  (== (- (subNatNat p1 n1) (subNatNat p2 n2)) (subNatNat (+ p1 n2) (+ n1 p2)))
  (shw (== (+ (subNatNat p1 n1) (neg (subNatNat p2 n2))) (subNatNat (+ p1 n2) (+ n1 p2))))
  (rew neg_pair add_pair))

(thm mul_pair2 () ((p1 nat) (n1 nat) (p2 nat) (n2 nat))
  (== (* (subNatNat p1 n1) (subNatNat p2 n2))
      (subNatNat (+ (* p1 p2) (* n1 n2)) (+ (* p1 n2) (* n1 p2))))
  (cas (trich p1 n1)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos p1 n1 d hd) (mul_pair d p2 n2)
           (rep (* d p2) (* d n2) (+ (* p1 p2) (* n1 n2)) (+ (* p1 n2) (* n1 p2))))
      (rew :rev hd)
      (rew nat::add_mul nat::add_mul)
      lia)))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg p1 n1 e he) (mul_pair_neg e p2 n2)
           (rep (* (nat::succ e) n2) (* (nat::succ e) p2) (+ (* p1 p2) (* n1 n2)) (+ (* p1 n2) (* n1 p2))))
      (rew :rev he)
      (rew nat::add_mul nat::add_mul)
      lia)))))

(thm of_nat_pair () ((x nat)) (== (ofNat x) (subNatNat x 0))
  (rew sub_nat_nat_zero))

(thm neg_succ_pair () ((x nat)) (== (negSucc x) (subNatNat 0 (nat::succ x))) rfl)

; ------------------------------------------------------------------ order and equality

(thm nonneg_pair () ((x nat) (y nat)) (<-> (NonNeg (subNatNat x y)) (<= y x))
  (cas (trich x y)
    (is (inl h) (cas h (is (intro d hd)
      (rew (canon_pos x y d hd))
      ctr
      (fix hn) lia
      (fix hl) (app NonNeg::mk))))
    (is (inr h) (cas h (is (intro e he)
      (rew (canon_neg x y e he))
      ctr
      (fix hn) exf (app (not_nonneg_negSucc e)) (qed hn)
      (fix hl) exf lia)))))

(thm le_pair () ((p1 nat) (n1 nat) (p2 nat) (n2 nat))
  (<-> (<= (subNatNat p1 n1) (subNatNat p2 n2)) (<= (+ p1 n2) (+ p2 n1)))
  (shw (<-> (NonNeg (+ (subNatNat p2 n2) (neg (subNatNat p1 n1)))) (<= (+ p1 n2) (+ p2 n1))))
  (rew neg_pair add_pair)
  ctr
  (fix h)
  (hav (:= h2 (<= (+ n2 p1) (+ p2 n1)) (iff::mp (nonneg_pair (+ p2 n1) (+ n2 p1)) h)))
  lia
  (fix h)
  (app (iff::mpr (nonneg_pair (+ p2 n1) (+ n2 p1))))
  lia)

(thm le_refl_pair () ((p nat) (n nat)) (<= (subNatNat p n) (subNatNat p n))
  (app (iff::mpr (le_pair p n p n)))
  lia)

(thm eq_pair () ((p1 nat) (n1 nat) (p2 nat) (n2 nat))
  (<-> (== (subNatNat p1 n1) (subNatNat p2 n2)) (== (+ p1 n2) (+ p2 n1)))
  ctr
  (fix h)
  (hav (:= l1 (<= (subNatNat p1 n1) (subNatNat p2 n2))))
  (rew h) (app le_refl_pair)
  (hav (:= l2 (<= (subNatNat p2 n2) (subNatNat p1 n1))))
  (rew h) (app le_refl_pair)
  (hav (:= a1 (<= (+ p1 n2) (+ p2 n1)) (iff::mp (le_pair p1 n1 p2 n2) l1)))
  (hav (:= a2 (<= (+ p2 n1) (+ p1 n2)) (iff::mp (le_pair p2 n2 p1 n1) l2)))
  lia
  (fix h)
  (qed (rep p1 n1 p2 n2 h)))

; ------------------------------------------------------------------ truncating division

(fun tdiv () ((a big) (b big)) big
  (when a
    (is (ofNat m)
      (when b
        (is (ofNat n) (ofNat (/ m n)))
        (is (negSucc n) (neg (ofNat (/ m (nat::succ n)))))))
    (is (negSucc m)
      (when b
        (is (ofNat n) (neg (ofNat (/ (nat::succ m) n))))
        (is (negSucc n) (ofNat (/ (nat::succ m) (nat::succ n))))))))

(fun tmod () ((a big) (b big)) big
  (when a
    (is (ofNat m) (ofNat (% m (nat_abs b))))
    (is (negSucc m) (neg (ofNat (% (nat::succ m) (nat_abs b)))))))

(thm tdiv_oo () ((m nat) (n nat)) (== (tdiv (ofNat m) (ofNat n)) (ofNat (/ m n))) rfl)
(thm tdiv_on () ((m nat) (n nat)) (== (tdiv (ofNat m) (negSucc n)) (neg (ofNat (/ m (nat::succ n))))) rfl)
(thm tdiv_no () ((m nat) (n nat)) (== (tdiv (negSucc m) (ofNat n)) (neg (ofNat (/ (nat::succ m) n)))) rfl)
(thm tdiv_nn () ((m nat) (n nat)) (== (tdiv (negSucc m) (negSucc n)) (ofNat (/ (nat::succ m) (nat::succ n)))) rfl)
(thm tmod_o () ((m nat) (b big)) (== (tmod (ofNat m) b) (ofNat (% m (nat_abs b)))) rfl)
(thm tmod_n () ((m nat) (b big)) (== (tmod (negSucc m) b) (neg (ofNat (% (nat::succ m) (nat_abs b))))) rfl)
(thm nat_abs_o () ((m nat)) (== (nat_abs (ofNat m)) m) rfl)
(thm nat_abs_n () ((m nat)) (== (nat_abs (negSucc m)) (nat::succ m)) rfl)

(thm tmod_def () ((a big) (b big)) (== (tmod a b) (- a (* b (tdiv a b))))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n)
          (rew tmod_o tdiv_oo nat_abs_o)
          (smp :exc of_nat_pair neg_succ_pair neg_pair add_pair sub_pair mul_pair2)
          (app rep)
          (hav (:= hd (== (+ (* n (/ m n)) (% m n)) m) (nat::div_add_mod m n)))
          lia)
        (is (negSucc n)
          (rew tmod_o tdiv_on nat_abs_n)
          (smp :exc of_nat_pair neg_succ_pair neg_pair add_pair sub_pair mul_pair2)
          (app rep)
          (hav (:= hd (== (+ (* (nat::succ n) (/ m (nat::succ n))) (% m (nat::succ n))) m)
                      (nat::div_add_mod m (nat::succ n))))
          lia)))
    (is (negSucc m)
      (cas b
        (is (ofNat n)
          (rew tmod_n tdiv_no nat_abs_o)
          (smp :exc of_nat_pair neg_succ_pair neg_pair add_pair sub_pair mul_pair2)
          (app rep)
          (hav (:= hd (== (+ (* n (/ (nat::succ m) n)) (% (nat::succ m) n)) (nat::succ m))
                      (nat::div_add_mod (nat::succ m) n)))
          lia)
        (is (negSucc n)
          (rew tmod_n tdiv_nn nat_abs_n)
          (smp :exc of_nat_pair neg_succ_pair neg_pair add_pair sub_pair mul_pair2)
          (app rep)
          (hav (:= hd (== (+ (* (nat::succ n) (/ (nat::succ m) (nat::succ n))) (% (nat::succ m) (nat::succ n))) (nat::succ m))
                      (nat::div_add_mod (nat::succ m) (nat::succ n))))
          lia)))))

(thm nat_abs_pos () ((b big)) (-> (!= b 0) (< 0 (nat_abs b)))
  (cas b
    (is (ofNat m)
      (cas m
        (is zero (fix h) exf (app h) rfl)
        (is (succ k) (fix h) (rew nat_abs_o) lia)))
    (is (negSucc m) (fix h) (rew nat_abs_n) lia)))

(thm nat_abs_neg_of_nat () ((x nat)) (== (nat_abs (neg (ofNat x))) x)
  (cas x
    (is zero rfl)
    (is (succ e) rfl)))

(thm nonneg_of_nat () ((x nat)) (<= 0 (ofNat x))
  (qed (NonNeg::mk x)))

(thm neg_of_nat_nonpos () ((x nat)) (<= (neg (ofNat x)) 0)
  (cas x
    (is zero evl)
    (is (succ e) (qed (NonNeg::mk (+ 0 (nat::succ e)))))))

(thm tmod_lt () ((a big) (b big)) (-> (!= b 0) (< (nat_abs (tmod a b)) (nat_abs b)))
  (fix h)
  (hav (:= hp (< 0 (nat_abs b)) (nat_abs_pos b h)))
  (cas a
    (is (ofNat m) (rew tmod_o nat_abs_o) (app nat::mod_lt) (qed hp))
    (is (negSucc m) (rew tmod_n nat_abs_neg_of_nat) (app nat::mod_lt) (qed hp))))

(thm tmod_nonneg () ((a big) (b big)) (-> (<= 0 a) (<= 0 (tmod a b)))
  (cas a
    (is (ofNat m) (fix h) (rew tmod_o) (app nonneg_of_nat))
    (is (negSucc m) (fix h) exf (app (not_nonneg_negSucc m)) (qed h))))

(thm tmod_nonpos () ((a big) (b big)) (-> (<= a 0) (<= (tmod a b) 0))
  (cas a
    (is (ofNat m)
      (cas m
        (is zero (fix h) (rew tmod_o nat::zero_mod) evl)
        (is (succ k) (fix h) exf (app (not_nonneg_negSucc k)) (qed h))))
    (is (negSucc m) (fix h) (rew tmod_n) (app neg_of_nat_nonpos))))

(thm nat_abs_nonneg () ((a big)) (-> (<= 0 a) (== (ofNat (nat_abs a)) a))
  (cas a
    (is (ofNat m) (fix h) (rew nat_abs_o))
    (is (negSucc m) (fix h) exf (app (not_nonneg_negSucc m)) (qed h))))

(thm nat_abs_nonpos () ((a big)) (-> (<= a 0) (== (ofNat (nat_abs a)) (neg a)))
  (cas a
    (is (ofNat m)
      (cas m
        (is zero (fix h) rfl)
        (is (succ k) (fix h) exf (app (not_nonneg_negSucc k)) (qed h))))
    (is (negSucc m) (fix h) (rew nat_abs_n))))

(thm mul_nonneg () ((a big) (b big)) (-> (<= 0 a) (<= 0 b) (<= 0 (* a b)))
  (cas a
    (is (ofNat m)
      (cas b
        (is (ofNat n) (fix ha hb) (qed (NonNeg::mk (* m n))))
        (is (negSucc n) (fix ha hb) exf (app (not_nonneg_negSucc n)) (qed hb))))
    (is (negSucc m) (fix ha hb) exf (app (not_nonneg_negSucc m)) (qed ha))))
