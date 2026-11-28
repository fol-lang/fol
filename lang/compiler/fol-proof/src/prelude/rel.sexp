; Boolean equality on `chr` and `str` agrees with `==`: the lemmas behind
; `chr::decEq` and `str::decEq` in decide_str.sexp.
(namespace rel)

(thm nat_beq_refl () ((n nat)) (== (nat::beq n n) true)
  (ind n
    (is zero rfl)
    (is (succ k ih) (qed ih))))

(thm chr_beq_refl () ((a chr)) (== (chr::beq a a) true)
  (cas a (is (mk m) (qed (nat_beq_refl m)))))

(thm chr_eq_of_beq () ((a chr) (b chr)) (-> (== (chr::beq a b) true) (== a b))
  (cas a (is (mk m) (cas b (is (mk n) (fix h) (rew (nat::eq_of_beq_eq_true m n h)))))))

(thm chr_ne_of_beq () ((a chr) (b chr)) (-> (== (chr::beq a b) false) (!= a b))
  (fix h e)
  (app bol::false_ne_true)
  (rew :rev h)
  (rew e)
  (qed (chr_beq_refl b)))

(thm lbeq_cons () ((x chr) (xt (lst chr)) (y chr) (yt (lst chr)))
  (== (str::lbeq (cons x xt) (cons y yt)) (and (chr::beq x y) (str::lbeq xt yt)))
  rfl)

(thm lbeq_refl () ((xs (lst chr))) (== (str::lbeq xs xs) true)
  (ind xs
    (is nil rfl)
    (is (cons x xt ih) (rew lbeq_cons (chr_beq_refl x)) (qed ih))))

(thm lbeq_eq () ((xs (lst chr)) (ys (lst chr))) (-> (== (str::lbeq xs ys) true) (== xs ys))
  (rvt ys)
  (ind xs
    (is nil (fix ys) (cas ys (is nil (fix h) rfl) (is (cons y yt) (fix h) abs)))
    (is (cons x xt ih)
      (fix ys)
      (cas ys
        (is nil (fix h) abs)
        (is (cons y yt)
          (rew lbeq_cons)
          (cas (chr::beq x y)
            (is false (fix h) abs)
            (is true (fix h) (rew (chr_eq_of_beq x y h_eq) (ih yt h)))))))))

(thm str_beq_refl () ((a str)) (== (str::beq a a) true)
  (cas a (is (mk xs) (qed (lbeq_refl xs)))))

(thm str_eq_of_beq () ((a str) (b str)) (-> (== (str::beq a b) true) (== a b))
  (cas a (is (mk xs) (cas b (is (mk ys) (fix h) (rew (lbeq_eq xs ys h)))))))

(thm str_ne_of_beq () ((a str) (b str)) (-> (== (str::beq a b) false) (!= a b))
  (fix h e)
  (app bol::false_ne_true)
  (rew :rev h)
  (rew e)
  (qed (str_beq_refl b)))
