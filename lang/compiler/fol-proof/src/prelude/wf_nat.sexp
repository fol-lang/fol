; Measures into `nat` are well-founded.
(namespace wf)

(thm lt_lt_succ () ((a nat) (b nat) (k nat)) (-> (< a b) (< b (nat::succ k)) (< a k)) lia)

(thm measure_acc (T) ((m (-> T nat)) (n nat))
  (all ((x T)) (-> (< (m x) n) (Acc (fn ((a T) (b T)) (< (m a) (m b))) x)))
  (ind n
    (is zero (fix x h) exf (app nat::not_succ_le_zero) (qed h))
    (is (succ k ih)
      (fix x h) (app Acc::intro) (fix y hy) (app ih)
      (app (lt_lt_succ (m y) (m x) k)) (qed hy) (qed h))))

(thm measure_wf (T) ((m (-> T nat)) (x T)) (Acc (fn ((a T) (b T)) (< (m a) (m b))) x)
  (app (measure_acc m (nat::succ (m x)) x)) (app nat::le_refl))
