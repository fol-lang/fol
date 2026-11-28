; Linear arithmetic over `nat` by reflection. `lia` reifies hypotheses as
; `cnstr` lists over an atom environment and finds multipliers; `sound` turns
; a certificate the kernel evaluates with `check` into a proof of `false`, and
; `run_sound` does the same for one that first derives constraints by cuts.
(namespace lin)

(typ expr () ent
  (con lit (n nat))
  (con var (i nat))
  (con add (a expr) (b expr))
  (con mul (k nat) (a expr))
  (con mulr (a expr) (k nat))
  (con suc (a expr))
  (con vec (p (lst nat))))

(typ cnstr () ent
  (con le (a expr) (b expr)))

(fun get () ((env (lst nat)) (i nat)) nat
  (when env
    (is nil 0)
    (is (cons h t) (when i (is zero h) (is (succ j) (get t j))))))

(fun hd () ((env (lst nat))) nat (when env (is nil 0) (is (cons h t) h)))

(fun tl () ((env (lst nat))) (lst nat) (when env (is nil nil) (is (cons h t) t)))

(fun vden () ((env (lst nat)) (p (lst nat))) nat
  (when p (is nil 0) (is (cons a t) (+ (* a (hd env)) (vden (tl env) t)))))

(fun den () ((env (lst nat)) (e expr)) nat
  (when e
    (is (lit n) n)
    (is (var i) (get env i))
    (is (add a b) (+ (den env a) (den env b)))
    (is (mul k a) (* k (den env a)))
    (is (mulr a k) (* (den env a) k))
    (is (suc a) (nat::succ (den env a)))
    (is (vec p) (vden env p))))

(fun unit () ((i nat)) (lst nat)
  (when i (is zero (seq 1)) (is (succ j) (cons 0 (unit j)))))

(fun padd () ((p (lst nat)) (q (lst nat))) (lst nat)
  (when p
    (is nil q)
    (is (cons a t) (when q (is nil (cons a t)) (is (cons b u) (cons (+ a b) (padd t u)))))))

(fun scale () ((k nat) (p (lst nat))) (lst nat)
  (when p (is nil nil) (is (cons a t) (cons (* k a) (scale k t)))))

(fun cst () ((e expr)) nat
  (when e
    (is (lit n) n)
    (is (var i) 0)
    (is (add a b) (+ (cst a) (cst b)))
    (is (mul k a) (* k (cst a)))
    (is (mulr a k) (* k (cst a)))
    (is (suc a) (+ (cst a) 1))
    (is (vec p) 0)))

(fun coe () ((e expr)) (lst nat)
  (when e
    (is (lit n) nil)
    (is (var i) (unit i))
    (is (add a b) (padd (coe a) (coe b)))
    (is (mul k a) (scale k (coe a)))
    (is (mulr a k) (scale k (coe a)))
    (is (suc a) (coe a))
    (is (vec p) p)))

(fun ple () ((p (lst nat)) (q (lst nat))) bol
  (when p
    (is nil true)
    (is (cons a t) (when q (is nil false) (is (cons b u) (and (nat::ble a b) (ple t u)))))))

(fun holds () ((env (lst nat)) (cs (lst cnstr))) prp
  (when cs
    (is nil true)
    (is (cons c t) (and (when c (is (le a b) (<= (den env a) (den env b)))) (holds env t)))))

(fun lhs () ((c cnstr)) expr (when c (is (le a b) a)))

(fun rhs () ((c cnstr)) expr (when c (is (le a b) b)))

(fun suml () ((ls (lst nat)) (cs (lst cnstr)) (z expr)) expr
  (when ls
    (is nil z)
    (is (cons k t) (when cs (is nil z) (is (cons c u) (add (mul k (lhs c)) (suml t u z)))))))

(fun sumr () ((ls (lst nat)) (cs (lst cnstr)) (z expr)) expr
  (when ls
    (is nil z)
    (is (cons k t) (when cs (is nil z) (is (cons c u) (add (mul k (rhs c)) (sumr t u z)))))))

(fun check () ((cs (lst cnstr)) (ls (lst nat)) (z expr)) bol
  (and (ple (coe (sumr ls cs z)) (coe (suml ls cs z)))
       (nat::ble (+ (cst (sumr ls cs z)) 1) (cst (suml ls cs z)))))

(thm and_true () ((a bol) (b bol)) (-> (== (and a b) true) (and (== a true) (== b true)))
  (cas a
    (is false (fix h) abs)
    (is true (cas b (is false (fix h) abs) (is true (fix h) ctr rfl rfl)))))

(thm vden_padd () ((p (lst nat)) (q (lst nat)) (env (lst nat)))
  (== (vden env (padd p q)) (+ (vden env p) (vden env q)))
  (rvt q env)
  (ind p
    (is nil (fix q env) (unf padd vden) (rew nat::zero_add))
    (is (cons a t ih)
      (fix q env)
      (cas q
        (is nil (unf padd vden))
        (is (cons b u) (unf padd vden) (rew ih nat::add_mul nat::add_add_add_comm))))))

(thm vden_scale () ((k nat) (p (lst nat)) (env (lst nat)))
  (== (vden env (scale k p)) (* k (vden env p)))
  (rvt env)
  (ind p
    (is nil (fix env) rfl)
    (is (cons a t ih) (fix env) (unf scale vden) (rew ih nat::mul_add nat::mul_assoc))))

(thm vden_unit () ((i nat) (env (lst nat))) (== (vden env (unit i)) (get env i))
  (rvt env)
  (ind i
    (is zero (fix env) (cas env (is nil rfl) (is (cons h t) (unf unit vden hd get) (rew nat::one_mul))))
    (is (succ j ih)
      (fix env)
      (cas env
        (is nil (unf unit vden tl) (rew ih))
        (is (cons h t) (unf unit vden tl get) (rew ih nat::zero_mul nat::zero_add))))))

(thm den_norm () ((env (lst nat)) (e expr)) (== (den env e) (+ (cst e) (vden env (coe e))))
  (ind e
    (is (lit n) (unf den cst coe))
    (is (var i) (unf den cst coe) (rew vden_unit nat::zero_add))
    (is (add a b iha ihb) (unf den cst coe) (rew iha ihb vden_padd nat::add_add_add_comm))
    (is (mul k a ih) (unf den cst coe) (rew ih vden_scale nat::mul_add))
    (is (mulr a k ih) (unf den cst coe) (rew ih vden_scale nat::mul_comm nat::mul_add))
    (is (suc a ih) (unf den cst coe) (rew ih nat::add_right_comm))
    (is (vec p) (unf den cst coe) (rew nat::zero_add))))

(thm vden_mono () ((p (lst nat)) (q (lst nat)) (env (lst nat)))
  (-> (== (ple p q) true) (<= (vden env p) (vden env q)))
  (rvt q env)
  (ind p
    (is nil (fix q env h) (unf vden) (app nat::zero_le))
    (is (cons a t ih)
      (fix q env)
      (cas q
        (is nil (fix h) abs)
        (is (cons b u)
          (fix h)
          (cas (and_true (nat::ble a b) (ple t u) h)
            (is (intro h1 h2)
              (unf vden)
              (app nat::add_le_add)
              (app nat::mul_le_mul_right) (app nat::le_of_ble_eq_true) (qed h1)
              (app ih) (qed h2))))))))

(thm comb_le () ((ls (lst nat)) (cs (lst cnstr)) (z expr) (env (lst nat)))
  (-> (holds env cs) (<= (den env (suml ls cs z)) (den env (sumr ls cs z))))
  (rvt cs)
  (ind ls
    (is nil (fix cs h) (unf suml sumr))
    (is (cons k t ih)
      (fix cs)
      (cas cs
        (is nil (fix h) (unf suml sumr))
        (is (cons c u)
          (fix h)
          (cas h
            (is (intro hc hu)
              (cas c
                (is (le a b)
                  (unf suml sumr lhs rhs den)
                  (app nat::add_le_add)
                  (app nat::mul_le_mul_left) (qed hc)
                  (app ih) (qed hu))))))))))

(thm sound () ((env (lst nat)) (cs (lst cnstr)) (ls (lst nat)) (z expr))
  (-> (== (check cs ls z) true) (holds env cs) false)
  (fix hc hh)
  (cas (and_true (ple (coe (sumr ls cs z)) (coe (suml ls cs z)))
                 (nat::ble (+ (cst (sumr ls cs z)) 1) (cst (suml ls cs z))) hc)
    (is (intro h1 h2)
      (app (nat::lin_contra (cst (suml ls cs z)) (vden env (coe (suml ls cs z)))
                            (cst (sumr ls cs z)) (vden env (coe (sumr ls cs z)))))
      (rew :rev (den_norm env (suml ls cs z)) (den_norm env (sumr ls cs z)))
      (app comb_le) (qed hh)
      (app vden_mono) (qed h1)
      (app nat::le_of_ble_eq_true) (qed h2))))

; ------------------------------------------------------------------ cuts

(thm cut_arith () ((ca nat) (va nat) (cb nat) (vb nat) (g nat) (x nat) (y nat) (u nat) (v nat))
  (-> (<= (+ ca va) (+ cb vb))
      (<= (+ vb (* g u)) (+ va (* g v)))
      (<= (+ (+ cb (* g x)) 1) (+ (+ (* g y) g) ca))
      (<= (+ x u) (+ y v)))
  (fix h1 h2 h3)
  (app nat::le_by_contra)
  (fix h4)
  (hav (:= h5 (<= (+ (+ (* g y) (* g v)) g) (+ (* g x) (* g u)))))
  (rew :rev (nat::mul_add g y v) (nat::mul_add g x u) (nat::mul_succ g (+ y v)))
  (app nat::mul_le_mul_left) (qed h4)
  lia)

(fun cut_ok () ((cs (lst cnstr)) (ls (lst nat)) (g nat) (c cnstr) (z expr)) bol
  (and (ple (padd (coe (sumr ls cs z)) (scale g (coe (lhs c))))
            (padd (coe (suml ls cs z)) (scale g (coe (rhs c)))))
       (nat::ble (+ (+ (cst (sumr ls cs z)) (* g (cst (lhs c)))) 1)
                 (+ (+ (* g (cst (rhs c))) g) (cst (suml ls cs z))))))

(thm cut_sound () ((env (lst nat)) (cs (lst cnstr)) (ls (lst nat)) (g nat) (c cnstr) (z expr))
  (-> (== (cut_ok cs ls g c z) true) (holds env cs) (holds env (cons c cs)))
  (cas c
    (is (le a b)
      (fix hc hh)
      (cas (and_true (ple (padd (coe (sumr ls cs z)) (scale g (coe a)))
                          (padd (coe (suml ls cs z)) (scale g (coe b))))
                     (nat::ble (+ (+ (cst (sumr ls cs z)) (* g (cst a))) 1)
                               (+ (+ (* g (cst b)) g) (cst (suml ls cs z))))
                     hc)
        (is (intro h1 h2)
          (hav (:= hab (<= (den env a) (den env b))))
          (rew (den_norm env a) (den_norm env b))
          (app (cut_arith (cst (suml ls cs z)) (vden env (coe (suml ls cs z)))
                          (cst (sumr ls cs z)) (vden env (coe (sumr ls cs z)))
                          g (cst a) (cst b) (vden env (coe a)) (vden env (coe b))))
          (rew :rev (den_norm env (suml ls cs z)) (den_norm env (sumr ls cs z)))
          (app comb_le) (qed hh)
          (rew :rev (vden_scale g (coe a) env) (vden_scale g (coe b) env)
                    (vden_padd (coe (sumr ls cs z)) (scale g (coe a)) env)
                    (vden_padd (coe (suml ls cs z)) (scale g (coe b)) env))
          (app vden_mono) (qed h1)
          (app nat::le_of_ble_eq_true) (qed h2)
          ctr (qed hab) (qed hh))))))

(typ step () ent
  (con cut (ls (lst nat)) (g nat) (c cnstr)))

(fun run () ((cs (lst cnstr)) (st (lst step)) (ls (lst nat)) (z expr)) bol
  (when st
    (is nil (check cs ls z))
    (is (cons s t)
      (when s (is (cut ks g c) (and (cut_ok cs ks g c z) (run (cons c cs) t ls z)))))))

(thm run_sound () ((env (lst nat)) (st (lst step)) (cs (lst cnstr)) (ls (lst nat)) (z expr))
  (-> (== (run cs st ls z) true) (holds env cs) false)
  (rvt cs)
  (ind st
    (is nil (fix cs hr hh) (qed (sound env cs ls z hr hh)))
    (is (cons s t ih)
      (fix cs)
      (cas s
        (is (cut ks g c)
          (fix hr hh)
          (cas (and_true (cut_ok cs ks g c z) (run (cons c cs) t ls z) hr)
            (is (intro h1 h2)
              (qed (ih (cons c cs) h2 (cut_sound env cs ks g c z h1 hh))))))))))
