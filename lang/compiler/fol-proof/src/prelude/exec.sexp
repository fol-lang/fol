; The exec model reflection translates into: the three outcomes of a call,
; optional values, recoverable carriers, and checked 64-bit arithmetic.
; Every checked operation takes the exact result and a continuation over the
; proofs that it fits, so a value is always an explicit term of its inputs.

(inductive () 0 (nvr Type))

(inductive () 0 (unt Type (unt.mk unt)))

(inductive () 2
  (out (-> Type Type Type)
    (out.ret (pi ((T Type :i) (E Type :i) (v T)) (out T E)))
    (out.rpt (pi ((T Type :i) (E Type :i) (e E)) (out T E)))
    (out.brk (pi ((T Type :i) (E Type :i)) (out T E)))))

(inductive () 1
  (opt (-> Type Type)
    (opt.non (pi ((T Type :i)) (opt T)))
    (opt.som (pi ((T Type :i) (v T)) (opt T)))))

(inductive () 2
  (res (-> Type Type Type)
    (res.ok (pi ((T Type :i) (E Type :i) (v T)) (res T E)))
    (res.err (pi ((T Type :i) (E Type :i) (e E)) (res T E)))))

; ------------------------------------------------------------------ outcomes

(def out.then () (pi ((T Type :i) (F Type :i) (U Type :i) (E Type :i) (o (out T F)) (k (-> T (out U E)))) (out U E))
  (fun ((T Type) (F Type) (U Type) (E Type) (o (out T F)) (k (-> T (out U E))))
    (out.rec.{1} T F (fun ((_ (out T F))) (out U E)) k (fun ((e F)) (out.brk U E)) (out.brk U E) o)))

(def out.catch () (pi ((T Type :i) (F Type :i) (U Type :i) (E Type :i) (o (out T F)) (k (-> (res T F) (out U E)))) (out U E))
  (fun ((T Type) (F Type) (U Type) (E Type) (o (out T F)) (k (-> (res T F) (out U E))))
    (out.rec.{1} T F (fun ((_ (out T F))) (out U E))
      (fun ((v T)) (k (res.ok T F v))) (fun ((e F)) (k (res.err T F e))) (out.brk U E) o)))

(def out.holds () (pi ((T Type :i) (E Type :i) (o (out T E)) (p (-> T Prop))) Prop)
  (fun ((T Type) (E Type) (o (out T E)) (p (-> T Prop)))
    (out.rec.{1} T E (fun ((_ (out T E))) Prop) p (fun ((e E)) False) False o)))

(def out.reports () (pi ((T Type :i) (E Type :i) (o (out T E)) (p (-> E Prop))) Prop)
  (fun ((T Type) (E Type) (o (out T E)) (p (-> E Prop)))
    (out.rec.{1} T E (fun ((_ (out T E))) Prop) (fun ((v T)) False) p False o)))

(def out.is_ret () (pi ((T Type :i) (E Type :i) (o (out T E))) Bool)
  (fun ((T Type) (E Type) (o (out T E)))
    (out.rec.{1} T E (fun ((_ (out T E))) Bool) (fun ((v T)) Bool.true) (fun ((e E)) Bool.false) Bool.false o)))

(def out.is_brk () (pi ((T Type :i) (E Type :i) (o (out T E))) Bool)
  (fun ((T Type) (E Type) (o (out T E)))
    (out.rec.{1} T E (fun ((_ (out T E))) Bool) (fun ((v T)) Bool.false) (fun ((e E)) Bool.false) Bool.true o)))

(def opt.bind () (pi ((T Type :i) (U Type :i) (E Type :i) (o (opt T)) (k (-> T (out U E)))) (out U E))
  (fun ((T Type) (U Type) (E Type) (o (opt T)) (k (-> T (out U E))))
    (opt.rec.{1} T (fun ((_ (opt T))) (out U E)) (out.brk U E) k o)))

(def opt.is_som () (pi ((T Type :i) (o (opt T))) Bool)
  (fun ((T Type) (o (opt T))) (opt.rec.{1} T (fun ((_ (opt T))) Bool) Bool.false (fun ((v T)) Bool.true) o)))

(def res.bind () (pi ((T Type :i) (F Type :i) (U Type :i) (E Type :i) (r (res T F)) (k (-> T (out U E)))) (out U E))
  (fun ((T Type) (F Type) (U Type) (E Type) (r (res T F)) (k (-> T (out U E))))
    (res.rec.{1} T F (fun ((_ (res T F))) (out U E)) k (fun ((e F)) (out.brk U E)) r)))

(def res.bind_err () (pi ((T Type :i) (F Type :i) (U Type :i) (E Type :i) (r (res T F)) (k (-> F (out U E)))) (out U E))
  (fun ((T Type) (F Type) (U Type) (E Type) (r (res T F)) (k (-> F (out U E))))
    (res.rec.{1} T F (fun ((_ (res T F))) (out U E)) (fun ((v T)) (out.brk U E)) k r)))

(def res.is_err () (pi ((T Type :i) (F Type :i) (r (res T F))) Bool)
  (fun ((T Type) (F Type) (r (res T F)))
    (res.rec.{1} T F (fun ((_ (res T F))) Bool) (fun ((v T)) Bool.false) (fun ((e F)) Bool.true) r)))

(theorem of_decide_eq_false ()
  (pi ((p Prop) (h (Decidable p)) (e (Eq.{1} Bool (Decidable.decide p h) Bool.false))) (Not p))
  (fun ((p Prop) (h (Decidable p)) (e (Eq.{1} Bool (Decidable.decide p h) Bool.false)))
    (Decidable.rec.{0} p (fun ((d (Decidable p))) (-> (Eq.{1} Bool (Decidable.decide p d) Bool.false) (Not p)))
      (fun ((hn (Not p)) (e2 (Eq.{1} Bool Bool.false Bool.false))) hn)
      (fun ((hp p) (e2 (Eq.{1} Bool Bool.true Bool.false)))
        (False.elim.{0} (Not p) (Bool.false_ne_true (Eq.symm.{1} Bool Bool.true Bool.false e2))))
      h e)))


(theorem decide_eq_true ()
  (pi ((p Prop) (h (Decidable p)) (hp p)) (Eq.{1} Bool (Decidable.decide p h) Bool.true))
  (fun ((p Prop) (h (Decidable p)) (hp p))
    (Decidable.rec.{0} p (fun ((d (Decidable p))) (Eq.{1} Bool (Decidable.decide p d) Bool.true))
      (fun ((hn (Not p))) (False.elim.{0} (Eq.{1} Bool Bool.false Bool.true) (hn hp)))
      (fun ((q p)) (Eq.refl.{1} Bool Bool.true))
      h)))

(theorem decide_eq_false ()
  (pi ((p Prop) (h (Decidable p)) (hn (Not p))) (Eq.{1} Bool (Decidable.decide p h) Bool.false))
  (fun ((p Prop) (h (Decidable p)) (hn (Not p)))
    (Decidable.rec.{0} p (fun ((d (Decidable p))) (Eq.{1} Bool (Decidable.decide p d) Bool.false))
      (fun ((q (Not p))) (Eq.refl.{1} Bool Bool.false))
      (fun ((hp p)) (False.elim.{0} (Eq.{1} Bool Bool.true Bool.false) (hn hp)))
      h)))
; ------------------------------------------------------------------ checked int

(def Int64.chk () (pi ((U Type :i) (E Type :i) (v Int)
    (k (pi ((h1 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)) (h2 (Int.le v (Int.ofNat 9223372036854775807)))) (out U E))))
    (out U E))
  (fun ((U Type) (E Type) (v Int)
        (k (pi ((h1 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)) (h2 (Int.le v (Int.ofNat 9223372036854775807)))) (out U E))))
    (Decidable.rec.{1} (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)
      (fun ((_ (Decidable (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)))) (out U E))
      (fun ((_ (Not (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)))) (out.brk U E))
      (fun ((h1 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)))
        (Decidable.rec.{1} (Int.le v (Int.ofNat 9223372036854775807))
          (fun ((_ (Decidable (Int.le v (Int.ofNat 9223372036854775807))))) (out U E))
          (fun ((_ (Not (Int.le v (Int.ofNat 9223372036854775807))))) (out.brk U E))
          (fun ((h2 (Int.le v (Int.ofNat 9223372036854775807)))) (k h1 h2))
          (Int.decLe v (Int.ofNat 9223372036854775807))))
      (Int.decLe (Int.neg (Int.ofNat 9223372036854775808)) v))))

(def Int64.nz () (pi ((U Type :i) (E Type :i) (b Int64) (k (-> (Not (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0))) (out U E)))) (out U E))
  (fun ((U Type) (E Type) (b Int64) (k (-> (Not (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0))) (out U E))))
    (Decidable.rec.{1} (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0))
      (fun ((_ (Decidable (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0))))) (out U E))
      (fun ((h (Not (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0))))) (k h))
      (fun ((_ (Eq.{1} Int (proj Int64 0 b) (Int.ofNat 0)))) (out.brk U E))
      (Int.decEq (proj Int64 0 b) (Int.ofNat 0)))))

(def Int64.nov () (pi ((U Type :i) (E Type :i) (a Int64) (b Int64) (k (out U E))) (out U E))
  (fun ((U Type) (E Type) (a Int64) (b Int64) (k (out U E)))
    (Decidable.rec.{1} (Eq.{1} Int (proj Int64 0 a) (Int.neg (Int.ofNat 9223372036854775808)))
      (fun ((_ (Decidable (Eq.{1} Int (proj Int64 0 a) (Int.neg (Int.ofNat 9223372036854775808)))))) (out U E))
      (fun ((_ (Not (Eq.{1} Int (proj Int64 0 a) (Int.neg (Int.ofNat 9223372036854775808)))))) k)
      (fun ((_ (Eq.{1} Int (proj Int64 0 a) (Int.neg (Int.ofNat 9223372036854775808)))))
        (Decidable.rec.{1} (Eq.{1} Int (proj Int64 0 b) (Int.neg (Int.ofNat 1)))
          (fun ((_ (Decidable (Eq.{1} Int (proj Int64 0 b) (Int.neg (Int.ofNat 1)))))) (out U E))
          (fun ((_ (Not (Eq.{1} Int (proj Int64 0 b) (Int.neg (Int.ofNat 1)))))) k)
          (fun ((_ (Eq.{1} Int (proj Int64 0 b) (Int.neg (Int.ofNat 1))))) (out.brk U E))
          (Int.decEq (proj Int64 0 b) (Int.neg (Int.ofNat 1)))))
      (Int.decEq (proj Int64 0 a) (Int.neg (Int.ofNat 9223372036854775808))))))

(def Int64.min () (-> Int64 Int64 Int64)
  (fun ((a Int64) (b Int64))
    (Decidable.rec.{1} (Int.lt (proj Int64 0 a) (proj Int64 0 b))
      (fun ((_ (Decidable (Int.lt (proj Int64 0 a) (proj Int64 0 b))))) Int64)
      (fun ((_ (Not (Int.lt (proj Int64 0 a) (proj Int64 0 b))))) b)
      (fun ((_ (Int.lt (proj Int64 0 a) (proj Int64 0 b)))) a)
      (Int.decLt (proj Int64 0 a) (proj Int64 0 b)))))

(def Int64.max () (-> Int64 Int64 Int64)
  (fun ((a Int64) (b Int64))
    (Decidable.rec.{1} (Int.lt (proj Int64 0 b) (proj Int64 0 a))
      (fun ((_ (Decidable (Int.lt (proj Int64 0 b) (proj Int64 0 a))))) Int64)
      (fun ((_ (Not (Int.lt (proj Int64 0 b) (proj Int64 0 a))))) b)
      (fun ((_ (Int.lt (proj Int64 0 b) (proj Int64 0 a)))) a)
      (Int.decLt (proj Int64 0 b) (proj Int64 0 a)))))

(def Int64.decEq () (pi ((a Int64) (b Int64)) (Decidable (Eq.{1} Int64 a b)))
  (fun ((a Int64) (b Int64))
    (Int64.rec.{1} (fun ((x Int64)) (Decidable (Eq.{1} Int64 x b)))
      (fun ((v Int) (l1 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)) (h1 (Int.le v (Int.ofNat 9223372036854775807))))
        (Int64.rec.{1} (fun ((y Int64)) (Decidable (Eq.{1} Int64 (Int64.mk v l1 h1) y)))
          (fun ((w Int) (l2 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) w)) (h2 (Int.le w (Int.ofNat 9223372036854775807))))
            (Decidable.rec.{1} (Eq.{1} Int v w)
              (fun ((_ (Decidable (Eq.{1} Int v w)))) (Decidable (Eq.{1} Int64 (Int64.mk v l1 h1) (Int64.mk w l2 h2))))
              (fun ((n (Not (Eq.{1} Int v w))))
                (Decidable.isFalse (Eq.{1} Int64 (Int64.mk v l1 h1) (Int64.mk w l2 h2))
                  (fun ((e (Eq.{1} Int64 (Int64.mk v l1 h1) (Int64.mk w l2 h2))))
                    (n (congrArg.{1,1} Int64 Int (Int64.mk v l1 h1) (Int64.mk w l2 h2) (fun ((x Int64)) (proj Int64 0 x)) e)))))
              (fun ((e (Eq.{1} Int v w)))
                (Eq.rec.{1,1} Int v
                  (fun ((x Int) (_ (Eq.{1} Int v x)))
                    (pi ((l3 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) x)) (h3 (Int.le x (Int.ofNat 9223372036854775807))))
                      (Decidable (Eq.{1} Int64 (Int64.mk v l1 h1) (Int64.mk x l3 h3)))))
                  (fun ((l3 (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v)) (h3 (Int.le v (Int.ofNat 9223372036854775807))))
                    (Decidable.isTrue (Eq.{1} Int64 (Int64.mk v l1 h1) (Int64.mk v l3 h3)) (Eq.refl.{1} Int64 (Int64.mk v l1 h1))))
                  w e l2 h2))
              (Int.decEq v w)))
          b))
      a)))

; ------------------------------------------------------------------ containers

(def List.get_opt () (pi ((T Type :i) (l (List.{0} T)) (i Nat)) (opt T))
  (fun ((T Type) (l (List.{0} T)) (i Nat))
    (List.rec.{1,0} T (fun ((_ (List.{0} T))) (-> Nat (opt T)))
      (fun ((j Nat)) (opt.non T))
      (fun ((h T) (t (List.{0} T)) (ih (-> Nat (opt T))) (j Nat))
        (Nat.rec.{1} (fun ((_ Nat)) (opt T)) (opt.som T h) (fun ((k Nat) (_ (opt T))) (ih k)) j))
      l i)))
