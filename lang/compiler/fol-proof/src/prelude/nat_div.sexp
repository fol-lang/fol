; Natural subtraction, division, and remainder lemmas.
(namespace nat)

; ------------------------------------------------------------------ subtraction

(thm sub_zero () ((n nat)) (== (- n 0) n) rfl)

(thm zero_sub () ((n nat)) (== (- 0 n) 0)
  (ind n
    (is zero rfl)
    (is (succ k ih) (shw (== (pred (- 0 k)) 0)) (rew ih))))

(thm succ_sub_succ () ((n nat) (m nat)) (== (- (succ n) (succ m)) (- n m))
  (ind m
    (is zero rfl)
    (is (succ k ih) (shw (== (pred (- (succ n) (succ k))) (pred (- n k)))) (rew ih))))

(thm sub_self () ((n nat)) (== (- n n) 0)
  (ind n
    (is zero rfl)
    (is (succ k ih) (rew succ_sub_succ ih))))

(thm add_sub_cancel () ((n nat) (m nat)) (== (- (+ n m) m) n)
  (ind m
    (is zero rfl)
    (is (succ k ih) (rew add_succ succ_sub_succ ih))))

(thm add_sub_cancel_left () ((n nat) (m nat)) (== (- (+ n m) n) m)
  (rew add_comm)
  (rew add_sub_cancel))

(thm add_sub_add_right () ((n nat) (m nat) (k nat)) (== (- (+ n k) (+ m k)) (- n m))
  (ind k
    (is zero rfl)
    (is (succ j ih) (rew add_succ add_succ succ_sub_succ ih))))

(thm exists_of_le () ((n nat) (m nat)) (-> (<= n m) (exi ((d nat)) (== m (+ n d))))
  (fix h)
  (ind h
    (is refl (wit 0))
    (is (step k h2 ih)
      (cas ih (is (intro d hd) (wit (succ d)) (rew hd))))))

; ------------------------------------------------------------------ division

(fun divx () ((k nat) (f nat) (m nat)) nat
  ((@ rec (fn ((_ nat)) (-> nat nat)))
    (fn ((m nat)) zero)
    (fn ((_ nat) (ih (-> nat nat)) (m nat))
      (if (beq k zero) zero (if (ble k m) (succ (ih (- m k))) zero)))
    f m))

(fun modx () ((k nat) (f nat) (m nat)) nat
  ((@ rec (fn ((_ nat)) (-> nat nat)))
    (fn ((m nat)) m)
    (fn ((_ nat) (ih (-> nat nat)) (m nat))
      (if (beq k zero) m (if (ble k m) (ih (- m k)) m)))
    f m))

(thm div_divx () ((n nat) (k nat)) (== (/ n k) (divx k (succ n) n)) rfl)

(thm mod_modx () ((n nat) (k nat)) (== (% n k) (modx k (succ n) n)) rfl)

(thm divx_succ () ((k nat) (f nat) (m nat))
  (== (divx k (succ f) m) (if (beq k zero) zero (if (ble k m) (succ (divx k f (- m k))) zero)))
  rfl)

(thm modx_succ () ((k nat) (f nat) (m nat))
  (== (modx k (succ f) m) (if (beq k zero) m (if (ble k m) (modx k f (- m k)) m)))
  rfl)

(thm sub_add_cancel () ((k nat) (m nat)) (-> (<= k m) (== (+ (- m k) k) m))
  (fix h)
  (cas (exists_of_le k m h)
    (is (intro d hd) (rew hd add_sub_cancel_left add_comm))))

(thm divx_modx () ((k nat) (f nat))
  (all ((m nat)) (-> (< m f) (== (+ (* k (divx k f m)) (modx k f m)) m)))
  (ind f
    (is zero (fix m h) exf (app (not_succ_le_zero m)) (qed h))
    (is (succ g ih)
      (fix m h)
      (rew divx_succ modx_succ)
      spl
      (hav (:= hk (!= k zero) (ne_of_beq_eq_false k zero h_eq)))
      spl
      lia
      (hav (:= hle (<= k m) (le_of_ble_eq_true k m h_eq)))
      (hav (:= hs (== (+ (- m k) k) m) (sub_add_cancel k m hle)))
      (hav (:= hlt (< (- m k) g)))
      lia
      (hav (:= hi (== (+ (* k (divx k g (- m k))) (modx k g (- m k))) (- m k)) (ih (- m k) hlt)))
      (rew mul_succ)
      lia
      lia)))

(thm div_add_mod () ((n nat) (k nat)) (== (+ (* k (/ n k)) (% n k)) n)
  (rew div_divx mod_modx)
  (app (divx_modx k (succ n)))
  lia)

(thm modx_lt () ((k nat) (f nat)) (-> (< 0 k) (all ((m nat)) (-> (< m f) (< (modx k f m) k))))
  (fix hk)
  (ind f
    (is zero (fix m h) exf (app (not_succ_le_zero m)) (qed h))
    (is (succ g ih)
      (fix m h)
      (rew modx_succ)
      spl
      spl
      (hav (:= hn (not (<= k m)) (not_le_of_ble_eq_false k m h_eq)))
      lia
      (hav (:= hle (<= k m) (le_of_ble_eq_true k m h_eq)))
      (hav (:= hs (== (+ (- m k) k) m) (sub_add_cancel k m hle)))
      (app ih)
      lia
      (hav (:= e (== k zero) (eq_of_beq_eq_true k zero h_eq)))
      lia)))

(thm mod_lt () ((n nat) (k nat)) (-> (< 0 k) (< (% n k) k))
  (fix hk)
  (rew mod_modx)
  (app (modx_lt k (succ n) hk))
  lia)

(thm zero_mod () ((k nat)) (== (% 0 k) 0)
  (rew mod_modx modx_succ)
  spl
  spl
  rfl
  (unf modx)
  (rew zero_sub)
  rfl)
