; P3 gate: the P2 corpus re-proved with automation (`smp`, `lia`, `evl`, `clc`).
; Same statements, same order, namespace `aut`.
(namespace aut)

; ------------------------------------------------------------------ addition

(thm add_zero () ((n nat)) (== (+ n 0) n) lia)
(thm add_succ () ((n nat) (m nat)) (== (+ n (nat::succ m)) (nat::succ (+ n m))) lia)
(thm zero_add () ((n nat)) (== (+ 0 n) n) lia)
(thm succ_add () ((n nat) (m nat)) (== (+ (nat::succ n) m) (nat::succ (+ n m))) lia)
(thm add_comm () ((n nat) (m nat)) (== (+ n m) (+ m n)) lia)
(thm add_assoc () ((n nat) (m nat) (k nat)) (== (+ (+ n m) k) (+ n (+ m k))) lia)
(thm add_left_comm () ((n nat) (m nat) (k nat)) (== (+ n (+ m k)) (+ m (+ n k))) lia)
(thm add_right_comm () ((n nat) (m nat) (k nat)) (== (+ (+ n m) k) (+ (+ n k) m)) lia)
(thm add_one () ((n nat)) (== (+ n 1) (nat::succ n)) lia)
(thm succ_ne_zero () ((n nat)) (!= (nat::succ n) 0) lia)
(thm succ_inj () ((n nat) (m nat)) (-> (== (nat::succ n) (nat::succ m)) (== n m)) lia)
(thm add_cancel_left () ((k nat) (n nat) (m nat)) (-> (== (+ k n) (+ k m)) (== n m)) lia)

; ------------------------------------------------------------------ multiplication

(thm mul_zero () ((n nat)) (== (* n 0) 0) lia)
(thm mul_succ () ((n nat) (m nat)) (== (* n (nat::succ m)) (+ (* n m) n)) rfl)
(thm zero_mul () ((n nat)) (== (* 0 n) 0) lia)

(thm succ_mul () ((n nat) (m nat)) (== (* (nat::succ n) m) (+ (* n m) m))
  (ind m (is _ (smp mul_succ))))

(thm mul_comm () ((n nat) (m nat)) (== (* n m) (* m n))
  (ind m (is _ (smp mul_succ succ_mul))))

(thm mul_one () ((n nat)) (== (* n 1) n) lia)
(thm one_mul () ((n nat)) (== (* 1 n) n) lia)

(thm mul_add () ((n nat) (m nat) (k nat)) (== (* n (+ m k)) (+ (* n m) (* n k)))
  (ind k (is _ (smp add_succ mul_succ))))

(thm add_mul () ((n nat) (m nat) (k nat)) (== (* (+ n m) k) (+ (* n k) (* m k)))
  (ind k (is _ (smp mul_succ))))

(thm mul_assoc () ((n nat) (m nat) (k nat)) (== (* (* n m) k) (* n (* m k)))
  (ind k (is _ (smp mul_succ mul_add))))

(thm two_mul () ((n nat)) (== (* 2 n) (+ n n)) lia)

; ------------------------------------------------------------------ order

(thm le_refl () ((n nat)) (<= n n) lia)
(thm le_succ () ((n nat)) (<= n (nat::succ n)) lia)
(thm zero_le () ((n nat)) (<= 0 n) lia)
(thm le_trans () ((a nat) (b nat) (c nat)) (-> (<= a b) (<= b c) (<= a c)) lia)
(thm succ_le_succ () ((n nat) (m nat)) (-> (<= n m) (<= (nat::succ n) (nat::succ m))) lia)
(thm le_of_succ_le () ((n nat) (m nat)) (-> (<= (nat::succ n) m) (<= n m)) lia)
(thm le_of_succ_le_succ () ((n nat) (m nat)) (-> (<= (nat::succ n) (nat::succ m)) (<= n m)) lia)
(thm not_succ_le_zero () ((n nat)) (not (<= (nat::succ n) 0)) lia)
(thm le_add_right () ((n nat) (k nat)) (<= n (+ n k)) lia)
(thm not_succ_le_self () ((n nat)) (not (<= (nat::succ n) n)) lia)
(thm lt_irrefl () ((n nat)) (not (< n n)) lia)
(thm le_antisymm () ((n nat) (m nat)) (-> (<= n m) (<= m n) (== n m)) lia)
(thm lt_or_ge () ((n nat) (m nat)) (or (< n m) (<= m n)) lia)
(thm le_total () ((n nat) (m nat)) (or (<= n m) (<= m n)) lia)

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
    (cas hpq (is (intro hp hq) (trv))))))

(thm imp_trans () ((p prp) (q prp) (r prp)) (-> (-> p q) (-> q r) p r)
  (fix hpq hqr hp)
  (qed (hqr (hpq hp))))

(thm not_not_intro () ((p prp)) (-> p (not (not p)))
  (fix hp hnp) abs)

(thm contrapositive () ((p prp) (q prp)) (-> (-> p q) (not q) (not p))
  (fix h hnq hp)
  (qed (hnq (h hp))))

(thm iff_comm () ((p prp) (q prp)) (-> (<-> p q) (<-> q p))
  (fix h)
  (cas h (is (intro mp mpr) ctr (qed mpr) (qed mp))))

(thm false_elim () ((p prp)) (-> false p)
  (fix h) (cas h))

(thm exists_intro () () (exi ((n nat)) (== (+ n 2) 5))
  (wit 3))

(thm exists_elim () () (-> (exi ((n nat)) (== n 3)) (exi ((m nat)) (== (+ m 0) 3)))
  (fix h)
  (cas h (is (intro w hw) (wit w))))

(thm forall_spec () () (-> (all ((x nat)) (== (+ x 0) x)) (== (+ 5 0) 5))
  (fix h) evl)

(thm show_change () () (== (+ 2 2) 4) evl)

(thm trivial_true () () true trv)

(thm have_step () ((n nat)) (== (+ (+ n 0) 0) n) smp)

(thm gen_step () ((n nat) (m nat)) (== (+ (+ n m) 0) (+ n m)) smp)

(thm revert_step () ((n nat)) (-> (== n 0) (== (+ n n) 0)) lia)

(thm split_if () ((b bol)) (== (if b 1 1) 1)
  (cas b (is _ rfl)))

; ------------------------------------------------------------------ lists

(thm cat_nil (T) ((xs (lst T))) (== (lst::cat xs lst::nil) xs)
  (ind xs (is _ (smp lst::cat))))

(thm cat_assoc (T) ((xs (lst T)) (ys (lst T)) (zs (lst T)))
  (== (lst::cat (lst::cat xs ys) zs) (lst::cat xs (lst::cat ys zs)))
  (ind xs (is _ (smp lst::cat))))

(thm len_cat (T) ((xs (lst T)) (ys (lst T)))
  (== (lst::len (lst::cat xs ys)) (+ (lst::len xs) (lst::len ys)))
  (ind xs (is _ (smp lst::cat lst::len))))

(thm map_cat (T U) ((f (-> T U)) (xs (lst T)) (ys (lst T)))
  (== (lst::map f (lst::cat xs ys)) (lst::cat (lst::map f xs) (lst::map f ys)))
  (ind xs (is _ (smp lst::cat lst::map))))

(thm len_map (T U) ((f (-> T U)) (xs (lst T))) (== (lst::len (lst::map f xs)) (lst::len xs))
  (ind xs (is _ (smp lst::map lst::len))))

(thm map_id (T) ((xs (lst T))) (== (lst::map (fn ((x T)) x) xs) xs)
  (ind xs (is _ (smp lst::map))))

(thm map_map (T U V) ((f (-> U V)) (g (-> T U)) (xs (lst T)))
  (== (lst::map f (lst::map g xs)) (lst::map (fn ((x T)) (f (g x))) xs))
  (ind xs (is _ (smp lst::map))))

(thm rev_cat (T) ((xs (lst T)) (ys (lst T)))
  (== (lst::rev (lst::cat xs ys)) (lst::cat (lst::rev ys) (lst::rev xs)))
  (ind xs (is _ (smp lst::cat lst::rev cat_nil cat_assoc))))

(thm rev_rev (T) ((xs (lst T))) (== (lst::rev (lst::rev xs)) xs)
  (ind xs (is _ (smp lst::rev rev_cat))))

(thm len_rev (T) ((xs (lst T))) (== (lst::len (lst::rev xs)) (lst::len xs))
  (ind xs (is _ (smp lst::rev len_cat lst::len))))

(thm sum_cat () ((xs (lst nat)) (ys (lst nat)))
  (== (lst::sum (lst::cat xs ys)) (+ (lst::sum xs) (lst::sum ys)))
  (ind xs (is _ (smp lst::cat lst::sum))))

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
  (qed (even::step n)))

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
  (ind t (is _ (smp mirror))))

(thm size_mirror (T) ((t (tree T))) (== (size (mirror t)) (size t))
  (ind t (is _ (smp mirror size))))
