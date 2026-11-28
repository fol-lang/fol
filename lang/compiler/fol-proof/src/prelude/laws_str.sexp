; The `ord` and `eq` laws for `str`, for the instances in inst.sexp. The
; order is the lexicographic order on code points, `ltb` (str.sexp), with
; `a <= b` as `ltb(b, a) == false`; the lemmas on `lltb` are its laws on the
; character lists.
(namespace str)

(thm beq_refl () ((a str)) (== (beq a a) true)
  (qed (rel::str_beq_refl a)))

(thm beq_symm () ((a str) (b str)) (-> (== (beq a b) true) (== (beq b a) true))
  (fix h)
  (rew (rel::str_eq_of_beq a b h))
  (qed (beq_refl b)))

(thm beq_trans () ((a str) (b str) (c str))
  (-> (== (beq a b) true) (== (beq b c) true) (== (beq a c) true))
  (fix h1 h2)
  (rew (rel::str_eq_of_beq a b h1) (rel::str_eq_of_beq b c h2))
  (qed (beq_refl c)))

(thm lltb_cons () ((x chr) (xt (lst chr)) (y chr) (yt (lst chr)))
  (== (lltb (cons x xt) (cons y yt))
      (or (nat::ble (nat::succ (. x val)) (. y val)) (and (chr::beq x y) (lltb xt yt))))
  rfl)

(thm lltb_irrefl () ((xs (lst chr))) (== (lltb xs xs) false)
  (ind xs
    (is nil rfl)
    (is (cons x xt ih) (rew lltb_cons nat::ble_succ_self rel::chr_beq_refl ih))))

(thm lltb_asym () ((xs (lst chr)))
  (all ((ys (lst chr))) (-> (== (lltb xs ys) true) (== (lltb ys xs) false)))
  (ind xs
    (is nil
      (fix ys)
      (cas ys (is nil (fix h) abs) (is (cons y yt) (fix h) rfl)))
    (is (cons x xt ih)
      (fix ys)
      (cas ys
        (is nil (fix h) abs)
        (is (cons y yt)
          (fix h)
          (hav (:= e (== (or (nat::ble (nat::succ (. x val)) (. y val))
                             (and (chr::beq x y) (lltb xt yt))) true) h))
          (rew lltb_cons)
          (cas (bol::or_eq_true _ _ e)
            (is (inl lt)
              (hav (:= l _ (nat::le_of_ble_eq_true (nat::succ (. x val)) (. y val) lt)))
              (hav (:= n1 (not (<= (nat::succ (. y val)) (. x val)))))
              (fix k)
              lia
              (hav (:= n2 (not (== y x))))
              (fix k)
              (hav (:= kv _ (chr::val_eq y x k)))
              lia
              (rew (nat::ble_false (nat::succ (. y val)) (. x val) n1) (chr::beq_false y x n2)))
            (is (inr q)
              (cas (bol::and_eq_true _ _ q)
                (is (intro b1 b2)
                  (hav (:= exy _ (rel::chr_eq_of_beq x y b1)))
                  (rew :rev exy)
                  (rew nat::ble_succ_self rel::chr_beq_refl (ih yt b2)))))))))))

(thm lltb_antisymm () ((xs (lst chr)))
  (all ((ys (lst chr))) (-> (== (lltb xs ys) false) (== (lltb ys xs) false) (== xs ys)))
  (ind xs
    (is nil
      (fix ys)
      (cas ys (is nil (fix h1 h2) rfl) (is (cons y yt) (fix h1 h2) abs)))
    (is (cons x xt ih)
      (fix ys)
      (cas ys
        (is nil (fix h1 h2) abs)
        (is (cons y yt)
          (fix h1 h2)
          (hav (:= e1 (== (or (nat::ble (nat::succ (. x val)) (. y val))
                              (and (chr::beq x y) (lltb xt yt))) false) h1))
          (hav (:= e2 (== (or (nat::ble (nat::succ (. y val)) (. x val))
                              (and (chr::beq y x) (lltb yt xt))) false) h2))
          (cas (bol::or_eq_false _ _ e1)
            (is (intro a1 b1)
              (cas (bol::or_eq_false _ _ e2)
                (is (intro a2 b2)
                  (hav (:= exy _ (chr::tri x y a1 a2)))
                  (hav (:= eyx _ (chr::tri y x a2 a1)))
                  (hav (:= t1 _ (bol::and_eq_false _ _ b1 (chr::beq_of_eq x y exy))))
                  (hav (:= t2 _ (bol::and_eq_false _ _ b2 (chr::beq_of_eq y x eyx))))
                  (hav (:= et _ (ih yt t1 t2)))
                  (rew exy et))))))))))

(thm lltb_trans () ((xs (lst chr)))
  (all ((ys (lst chr)) (zs (lst chr)))
    (-> (== (lltb xs ys) true) (== (lltb ys zs) true) (== (lltb xs zs) true)))
  (ind xs
    (is nil
      (fix ys zs)
      (cas ys
        (is nil (fix h1 h2) abs)
        (is (cons y yt)
          (cas zs (is nil (fix h1 h2) abs) (is (cons z zt) (fix h1 h2) rfl)))))
    (is (cons x xt ih)
      (fix ys zs)
      (cas ys
        (is nil (fix h1 h2) abs)
        (is (cons y yt)
          (cas zs
            (is nil (fix h1 h2) abs)
            (is (cons z zt)
              (fix h1 h2)
              (hav (:= e1 (== (or (nat::ble (nat::succ (. x val)) (. y val))
                                  (and (chr::beq x y) (lltb xt yt))) true) h1))
              (hav (:= e2 (== (or (nat::ble (nat::succ (. y val)) (. z val))
                                  (and (chr::beq y z) (lltb yt zt))) true) h2))
              (rew lltb_cons)
              (cas (bol::or_eq_true _ _ e1)
                (is (inl l1)
                  (hav (:= p1 _ (nat::le_of_ble_eq_true (nat::succ (. x val)) (. y val) l1)))
                  (cas (bol::or_eq_true _ _ e2)
                    (is (inl l2)
                      (hav (:= p2 _ (nat::le_of_ble_eq_true (nat::succ (. y val)) (. z val) l2)))
                      (hav (:= q (<= (nat::succ (. x val)) (. z val))))
                      lia
                      (rew (nat::ble_true (nat::succ (. x val)) (. z val) q)))
                    (is (inr m2)
                      (cas (bol::and_eq_true _ _ m2)
                        (is (intro b2 c2)
                          (hav (:= v _ (chr::val_eq y z (rel::chr_eq_of_beq y z b2))))
                          (hav (:= q (<= (nat::succ (. x val)) (. z val))))
                          lia
                          (rew (nat::ble_true (nat::succ (. x val)) (. z val) q)))))))
                (is (inr m1)
                  (cas (bol::and_eq_true _ _ m1)
                    (is (intro b1 c1)
                      (hav (:= exy _ (rel::chr_eq_of_beq x y b1)))
                      (hav (:= v1 _ (chr::val_eq x y exy)))
                      (cas (bol::or_eq_true _ _ e2)
                        (is (inl l2)
                          (hav (:= p2 _ (nat::le_of_ble_eq_true (nat::succ (. y val)) (. z val) l2)))
                          (hav (:= q (<= (nat::succ (. x val)) (. z val))))
                          lia
                          (rew (nat::ble_true (nat::succ (. x val)) (. z val) q)))
                        (is (inr m2)
                          (cas (bol::and_eq_true _ _ m2)
                            (is (intro b2 c2)
                              (hav (:= eyz _ (rel::chr_eq_of_beq y z b2)))
                              (rew exy eyz)
                              (rew nat::ble_succ_self rel::chr_beq_refl (ih yt zt c1 c2)))))))))))))))))

(thm lt_trans () ((a str) (b str) (c str))
  (-> (== (ltb a b) true) (== (ltb b c) true) (== (ltb a c) true))
  (cas a (is (mk xs) (cas b (is (mk ys) (cas c (is (mk zs) (fix h1 h2)
    (qed (lltb_trans xs ys zs h1 h2)))))))))

(thm lt_asym () ((a str) (b str)) (-> (== (ltb a b) true) (== (ltb b a) false))
  (cas a (is (mk xs) (cas b (is (mk ys) (fix h) (qed (lltb_asym xs ys h)))))))

(thm le_refl () ((a str)) (== (ltb a a) false)
  (cas a (is (mk xs) (qed (lltb_irrefl xs)))))

(thm le_antisymm () ((a str) (b str)) (-> (== (ltb b a) false) (== (ltb a b) false) (== a b))
  (cas a (is (mk xs) (cas b (is (mk ys) (fix h1 h2) (rew (lltb_antisymm xs ys h2 h1)))))))

(thm le_trans () ((a str) (b str) (c str))
  (-> (== (ltb b a) false) (== (ltb c b) false) (== (ltb c a) false))
  (fix h1 h2)
  (cas (bol::cases (ltb c a))
    (is (inr f) (qed f))
    (is (inl t)
      exf
      (cas (bol::cases (ltb a b))
        (is (inl ab) (qed (bol::true_ne_false _ (lt_trans c a b t ab) h2)))
        (is (inr ab)
          (hav (:= eab _ (le_antisymm a b h1 ab)))
          (hav (:= tcb (== (ltb c b) true)))
          (rew :rev eab)
          (qed t)
          (qed (bol::true_ne_false _ tcb h2)))))))

(thm le_total () ((a str) (b str)) (or (== (ltb b a) false) (== (ltb a b) false))
  (cas (bol::cases (ltb a b))
    (is (inl t) lft (qed (lt_asym a b t)))
    (is (inr f) rgt (qed f))))
