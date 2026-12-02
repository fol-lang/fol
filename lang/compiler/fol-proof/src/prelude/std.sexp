; The `eq` standard's projections: its boolean equality and its laws. The
; instances are in inst.sexp.

(def eqs.beq (u) (pi ((T (Type u) :i) (self (eqs.{u} T) :c)) (-> T T Bool))
  (fun ((T (Type u)) (self (eqs.{u} T))) (proj eqs 0 self)))

(theorem eqs.refl (u)
  (pi ((T (Type u) :i) (self (eqs.{u} T) :c) (a T))
    (Eq.{1} Bool (eqs.beq.{u} T self a a) Bool.true))
  (fun ((T (Type u)) (self (eqs.{u} T))) (proj eqs 1 self)))

(theorem eqs.symm (u)
  (pi ((T (Type u) :i) (self (eqs.{u} T) :c) (a T) (b T))
    (-> (Eq.{1} Bool (eqs.beq.{u} T self a b) Bool.true)
        (Eq.{1} Bool (eqs.beq.{u} T self b a) Bool.true)))
  (fun ((T (Type u)) (self (eqs.{u} T))) (proj eqs 2 self)))

(theorem eqs.trans (u)
  (pi ((T (Type u) :i) (self (eqs.{u} T) :c) (a T) (b T) (c T))
    (-> (Eq.{1} Bool (eqs.beq.{u} T self a b) Bool.true)
        (Eq.{1} Bool (eqs.beq.{u} T self b c) Bool.true)
        (Eq.{1} Bool (eqs.beq.{u} T self a c) Bool.true)))
  (fun ((T (Type u)) (self (eqs.{u} T))) (proj eqs 3 self)))
