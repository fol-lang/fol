; The exec model reflection translates into: the three outcomes of a call,
; optional values, and recoverable carriers. Checked arithmetic is per width,
; in width.sexp: every checked operation takes the exact result and a
; continuation over the proofs that it fits, so a value is always an explicit
; term of its inputs.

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

; ------------------------------------------------------------------ containers

(def List.get_opt () (pi ((T Type :i) (l (List.{0} T)) (i Nat)) (opt T))
  (fun ((T Type) (l (List.{0} T)) (i Nat))
    (List.rec.{1,0} T (fun ((_ (List.{0} T))) (-> Nat (opt T)))
      (fun ((j Nat)) (opt.non T))
      (fun ((h T) (t (List.{0} T)) (ih (-> Nat (opt T))) (j Nat))
        (Nat.rec.{1} (fun ((_ Nat)) (opt T)) (opt.som T h) (fun ((k Nat) (_ (opt T))) (ih k)) j))
      l i)))
