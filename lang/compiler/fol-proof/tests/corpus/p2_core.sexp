; P2 gate: `nat` and `lst` lemmas proved with the core tactics only.
; Each lemma depends only on the prelude's definitions and on lemmas earlier
; in this file (which shadow the prelude's own copies inside `cor`).
(namespace cor)

; ------------------------------------------------------------------ addition

(thm add_zero () ((n nat)) (== (+ n 0) n) rfl)

(thm add_succ () ((n nat) (m nat)) (== (+ n (nat::succ m)) (nat::succ (+ n m))) rfl)

(thm zero_add () ((n nat)) (== (+ 0 n) n)
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew add_succ ih))))

(thm succ_add () ((n nat) (m nat)) (== (+ (nat::succ n) m) (nat::succ (+ n m)))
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

(thm add_one () ((n nat)) (== (+ n 1) (nat::succ n)) rfl)

(thm succ_ne_zero () ((n nat)) (!= (nat::succ n) 0)
  (fix h) abs)

(thm succ_inj () ((n nat) (m nat)) (-> (== (nat::succ n) (nat::succ m)) (== n m))
  (fix h)
  (cas h (is refl rfl)))

(thm add_cancel_left () ((k nat) (n nat) (m nat)) (-> (== (+ k n) (+ k m)) (== n m))
  (ind k
    (is zero (fix h) (rew :rev (zero_add n) (zero_add m)) (qed h))
    (is (succ j ih) (fix h) (app ih) (app succ_inj) (rew :rev succ_add succ_add) (qed h))))

; ------------------------------------------------------------------ multiplication

(thm mul_zero () ((n nat)) (== (* n 0) 0) rfl)

(thm mul_succ () ((n nat) (m nat)) (== (* n (nat::succ m)) (+ (* n m) n)) rfl)

(thm zero_mul () ((n nat)) (== (* 0 n) 0)
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew mul_succ ih))))

(thm succ_mul () ((n nat) (m nat)) (== (* (nat::succ n) m) (+ (* n m) m))
  (ind m
    (is zero rfl)
    (is (succ k ih) (rew mul_succ mul_succ ih add_succ add_succ add_right_comm))))

(thm mul_comm () ((n nat) (m nat)) (== (* n m) (* m n))
  (ind m
    (is zero (rew zero_mul))
    (is (succ k ih) (rew mul_succ succ_mul ih))))

(thm mul_one () ((n nat)) (== (* n 1) n)
  (rew (mul_succ n 0) mul_zero zero_add))

(thm one_mul () ((n nat)) (== (* 1 n) n)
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

(thm two_mul () ((n nat)) (== (* 2 n) (+ n n))
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew mul_succ ih add_succ succ_add add_succ))))

; ------------------------------------------------------------------ order

(thm le_refl () ((n nat)) (<= n n) rfl)

(thm le_succ () ((n nat)) (<= n (nat::succ n))
  (app nat::le::step) rfl)

(thm zero_le () ((n nat)) (<= 0 n)
  (ind n
    (is zero rfl)
    (is (succ k ih) (app nat::le::step) (qed ih))))

(thm le_trans () ((a nat) (b nat) (c nat)) (-> (<= a b) (<= b c) (<= a c))
  (fix h1 h2)
  (ind h2
    (is refl (qed h1))
    (is (step m h ih) (app nat::le::step) (qed ih))))

(thm succ_le_succ () ((n nat) (m nat)) (-> (<= n m) (<= (nat::succ n) (nat::succ m)))
  (fix h)
  (ind h
    (is refl rfl)
    (is (step k h2 ih) (app nat::le::step) (qed ih))))

(thm le_of_succ_le () ((n nat) (m nat)) (-> (<= (nat::succ n) m) (<= n m))
  (fix h)
  (app (le_trans n (nat::succ n) m))
  (app le_succ)
  (asm))

(thm le_of_succ_le_succ () ((n nat) (m nat)) (-> (<= (nat::succ n) (nat::succ m)) (<= n m))
  (fix h)
  (cas h
    (is refl rfl)
    (is (step k h2) (app le_of_succ_le) (qed h2))))

(thm not_succ_le_zero () ((n nat)) (not (<= (nat::succ n) 0))
  (fix h) (cas h))

(thm le_add_right () ((n nat) (k nat)) (<= n (+ n k))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew add_succ) (app nat::le::step) (qed ih))))

(thm not_succ_le_self () ((n nat)) (not (<= (nat::succ n) n))
  (ind n
    (is zero (app not_succ_le_zero))
    (is (succ k ih) (fix h) (app ih) (app le_of_succ_le_succ) (qed h))))

(thm lt_irrefl () ((n nat)) (not (< n n))
  (app not_succ_le_self))

(thm le_antisymm () ((n nat) (m nat)) (-> (<= n m) (<= m n) (== n m))
  (fix h1)
  (ind h1
    (is refl (fix h) rfl)
    (is (step k h2 ih)
      (fix h3)
      exf
      (app (not_succ_le_self k))
      (app (le_trans (nat::succ k) n k))
      (qed h3)
      (qed h2))))

(thm lt_or_ge () ((n nat) (m nat)) (or (< n m) (<= m n))
  (ind m
    (is zero rgt (app zero_le))
    (is (succ k ih)
      (cas ih
        (is (inl h) lft (app nat::le::step) (qed h))
        (is (inr h)
          (cas h
            (is refl lft rfl)
            (is (step j h2) rgt (app succ_le_succ) (qed h2))))))))

(thm le_total () ((n nat) (m nat)) (or (<= n m) (<= m n))
  (cas (lt_or_ge n m)
    (is (inl h) lft (app le_of_succ_le) (asm))
    (is (inr h) rgt (asm))))

; ------------------------------------------------------------------ logic

(thm and_swap () ((p prp) (q prp)) (-> (and p q) (and q p))
  (fix h)
  (cas h (is (intro hp hq) ctr (qed hq) (qed hp))))

(thm or_comm () ((p prp) (q prp)) (-> (or p q) (or q p))
  (fix h)
  (cas h
    (is (inl hp) rgt (qed hp))
    (is (inr hq) lft (qed hq))))

(thm and_assoc () ((p prp) (q prp) (r prp)) (-> (and (and p q) r) (and p (and q r)))
  (fix h)
  (cas h (is (intro hpq hr)
    (cas hpq (is (intro hp hq) ctr asm ctr asm asm)))))

(thm imp_trans () ((p prp) (q prp) (r prp)) (-> (-> p q) (-> q r) p r)
  (fix hpq hqr hp)
  (app hqr) (app hpq) asm)

(thm not_not_intro () ((p prp)) (-> p (not (not p)))
  (fix hp hnp) abs)

(thm contrapositive () ((p prp) (q prp)) (-> (-> p q) (not q) (not p))
  (fix h hnq hp)
  (app hnq) (app h) asm)

(thm iff_comm () ((p prp) (q prp)) (-> (<-> p q) (<-> q p))
  (fix h)
  (cas h (is (intro mp mpr) ctr (qed mpr) (qed mp))))

(thm false_elim () ((p prp)) (-> false p)
  (fix h) exf asm)

(thm exists_intro () () (exi ((n nat)) (== (+ n 2) 5))
  (wit 3))

(thm exists_elim () () (-> (exi ((n nat)) (== n 3)) (exi ((m nat)) (== (+ m 0) 3)))
  (fix h)
  (cas h (is (intro w hw) (wit w))))

(thm forall_spec () () (-> (all ((x nat)) (== (+ x 0) x)) (== (+ 5 0) 5))
  (fix h)
  (spc (h 5))
  asm)

(thm show_change () () (== (+ 2 2) 4)
  (shw (== 4 4))
  rfl)

(thm trivial_true () () true trv)

(thm have_step () ((n nat)) (== (+ (+ n 0) 0) n)
  (hav (:= h (== (+ n 0) n) (add_zero n)))
  (rew h h))

(thm gen_step () ((n nat) (m nat)) (== (+ (+ n m) 0) (+ n m))
  (gen (:= k _ (+ n m)))
  rfl)

(thm revert_step () ((n nat)) (-> (== n 0) (== (+ n n) 0))
  (fix h)
  (rvt h)
  (fix h2)
  (rew h2))

(thm split_if () ((b bol)) (== (if b 1 1) 1)
  spl rfl rfl)

; ------------------------------------------------------------------ lists

(thm cat_nil (T) ((xs (lst T))) (== (lst::cat xs lst::nil) xs)
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::cat) (rew ih))))

(thm cat_assoc (T) ((xs (lst T)) (ys (lst T)) (zs (lst T)))
  (== (lst::cat (lst::cat xs ys) zs) (lst::cat xs (lst::cat ys zs)))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::cat) (rew ih))))

(thm len_cat (T) ((xs (lst T)) (ys (lst T)))
  (== (lst::len (lst::cat xs ys)) (+ (lst::len xs) (lst::len ys)))
  (ind xs
    (is nil (unf lst::cat lst::len) (rew zero_add))
    (is (cons h t ih) (unf lst::cat lst::len) (rew ih add_right_comm))))

(thm map_cat (T U) ((f (-> T U)) (xs (lst T)) (ys (lst T)))
  (== (lst::map f (lst::cat xs ys)) (lst::cat (lst::map f xs) (lst::map f ys)))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::cat lst::map) (rew ih))))

(thm len_map (T U) ((f (-> T U)) (xs (lst T))) (== (lst::len (lst::map f xs)) (lst::len xs))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::map lst::len) (rew ih))))

(thm map_id (T) ((xs (lst T))) (== (lst::map (fn ((x T)) x) xs) xs)
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::map) (rew ih))))

(thm map_map (T U V) ((f (-> U V)) (g (-> T U)) (xs (lst T)))
  (== (lst::map f (lst::map g xs)) (lst::map (fn ((x T)) (f (g x))) xs))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::map) (rew ih))))

(thm rev_cat (T) ((xs (lst T)) (ys (lst T)))
  (== (lst::rev (lst::cat xs ys)) (lst::cat (lst::rev ys) (lst::rev xs)))
  (ind xs
    (is nil (unf lst::cat lst::rev) (rew cat_nil))
    (is (cons h t ih) (unf lst::cat lst::rev) (rew ih cat_assoc))))

(thm rev_rev (T) ((xs (lst T))) (== (lst::rev (lst::rev xs)) xs)
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::rev) (rew rev_cat ih))))

(thm len_rev (T) ((xs (lst T))) (== (lst::len (lst::rev xs)) (lst::len xs))
  (ind xs
    (is nil rfl)
    (is (cons h t ih) (unf lst::rev) (rew len_cat ih))))

(thm sum_cat () ((xs (lst nat)) (ys (lst nat)))
  (== (lst::sum (lst::cat xs ys)) (+ (lst::sum xs) (lst::sum ys)))
  (ind xs
    (is nil (unf lst::cat lst::sum) (rew zero_add))
    (is (cons h t ih) (unf lst::cat lst::sum) (rew ih add_assoc))))

; ------------------------------------------------------------------ ghost declarations

(log even () ((n nat))
  (zero (== n 0))
  (step (exi ((k nat)) (and (== n (+ k 2)) (even k)))))

(thm even_four () () (even 4)
  (app even::step)
  (app even::step)
  (app even::zero))

(thm not_even_one () () (not (even 1))
  (fix h) (cas h))

(thm even_add_two () ((n nat)) (-> (even n) (even (+ n 2)))
  (fix h) (app even::step) (qed h))

(typ tree (T) ent
  (con leaf)
  (con node (l (tree T)) (v T) (r (tree T))))

(fun size (T) ((t (tree T))) nat
  (when t
    (is leaf 0)
    (is (node l v r) (+ (+ (size l) 1) (size r)))))

(fun mirror (T) ((t (tree T))) (tree T)
  (when t
    (is leaf leaf)
    (is (node l v r) (node (mirror r) v (mirror l)))))

(thm mirror_mirror (T) ((t (tree T))) (== (mirror (mirror t)) t)
  (ind t
    (is leaf rfl)
    (is (node l v r ihl ihr) (unf mirror) (rew ihl ihr))))

(thm size_mirror (T) ((t (tree T))) (== (size (mirror t)) (size t))
  (ind t
    (is leaf rfl)
    (is (node l v r ihl ihr)
      (unf mirror size)
      (rew ihl ihr (add_right_comm (size r) 1 (size l)) (add_right_comm (size l) 1 (size r))
           (add_comm (size r) (size l))))))
