; The `ord` and `eq` laws for `bol`, for the instances in inst.sexp:
; `false` is below `true`.
(namespace bol)

(fun le () ((a bol) (b bol)) bol (when a (is true b) (is false true)))

(fun beq () ((a bol) (b bol)) bol (when a (is true b) (is false (not b))))

(thm le_refl () ((a bol)) (== (le a a) true)
  (cas a (is true rfl) (is false rfl)))

(thm le_antisymm () ((a bol) (b bol)) (-> (== (le a b) true) (== (le b a) true) (== a b))
  (cas a
    (is true (cas b (is true (fix h1 h2) rfl) (is false (fix h1 h2) abs)))
    (is false (cas b (is true (fix h1 h2) abs) (is false (fix h1 h2) rfl)))))

(thm le_trans () ((a bol) (b bol) (c bol))
  (-> (== (le a b) true) (== (le b c) true) (== (le a c) true))
  (cas a
    (is false (fix h1 h2) rfl)
    (is true (cas b (is false (fix h1 h2) abs) (is true (fix h1 h2) (qed h2))))))

(thm le_total () ((a bol) (b bol)) (or (== (le a b) true) (== (le b a) true))
  (cas a
    (is false lft rfl)
    (is true rgt (cas b (is true rfl) (is false rfl)))))

(thm beq_refl () ((a bol)) (== (beq a a) true)
  (cas a (is true rfl) (is false rfl)))

(thm eq_of_beq () ((a bol) (b bol)) (-> (== (beq a b) true) (== a b))
  (cas a
    (is true (cas b (is true (fix h) rfl) (is false (fix h) abs)))
    (is false (cas b (is true (fix h) abs) (is false (fix h) rfl)))))

(thm beq_symm () ((a bol) (b bol)) (-> (== (beq a b) true) (== (beq b a) true))
  (fix h)
  (rew (eq_of_beq a b h))
  (qed (beq_refl b)))

(thm beq_trans () ((a bol) (b bol) (c bol))
  (-> (== (beq a b) true) (== (beq b c) true) (== (beq a c) true))
  (fix h1 h2)
  (rew (eq_of_beq a b h1) (eq_of_beq b c h2))
  (qed (beq_refl c)))

; Case analysis on boolean results, for the `str` order in laws_str.sexp.

(thm cases () ((b bol)) (or (== b true) (== b false))
  (cas b (is true lft rfl) (is false rgt rfl)))

(thm true_ne_false () ((b bol)) (-> (== b true) (== b false) false)
  (cas b (is true (fix h1 h2) abs) (is false (fix h1 h2) abs)))

(thm or_eq_true () ((a bol) (b bol)) (-> (== (or a b) true) (or (== a true) (== b true)))
  (cas a (is true (fix h) lft rfl) (is false (fix h) rgt (qed h))))

(thm or_eq_false () ((a bol) (b bol)) (-> (== (or a b) false) (and (== a false) (== b false)))
  (cas a (is true (fix h) abs) (is false (fix h) ctr rfl (qed h))))

(thm and_eq_true () ((a bol) (b bol)) (-> (== (and a b) true) (and (== a true) (== b true)))
  (cas a (is true (fix h) ctr rfl (qed h)) (is false (fix h) abs)))

(thm and_eq_false () ((a bol) (b bol)) (-> (== (and a b) false) (== a true) (== b false))
  (cas a (is true (fix h1 h2) (qed h1)) (is false (fix h1 h2) abs)))
