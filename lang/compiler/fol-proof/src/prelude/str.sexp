; Characters and strings (the kernel models of `chr` and `str`), and the
; relation toolkit of the logicals bridge: tuples as nested pairs, list
; membership `rel.Mem`, `rel.Forall` over a list, and truncating division.

; ------------------------------------------------------------------ chr and str

(inductive () 0 (Char Type (Char.mk (pi ((val Nat)) Char))))

(def Char.ofNat () (-> Nat Char) (fun ((n Nat)) (Char.mk n)))

(inductive () 0 (String Type (String.mk (pi ((data (List.{0} Char))) String))))

(def Char.beq () (-> Char Char Bool)
  (fun ((a Char) (b Char)) (Nat.beq (proj Char 0 a) (proj Char 0 b))))

(def String.lbeq () (-> (List.{0} Char) (List.{0} Char) Bool)
  (fun ((xs (List.{0} Char)))
    (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) (-> (List.{0} Char) Bool))
      (fun ((ys (List.{0} Char)))
        (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) Bool) Bool.true
          (fun ((_ Char) (_ (List.{0} Char)) (_ Bool)) Bool.false) ys))
      (fun ((x Char) (_ (List.{0} Char)) (ih (-> (List.{0} Char) Bool)) (ys (List.{0} Char)))
        (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) Bool) Bool.false
          (fun ((y Char) (yt (List.{0} Char)) (_ Bool)) (Bool.and (Char.beq x y) (ih yt))) ys))
      xs)))

(def String.beq () (-> String String Bool)
  (fun ((a String) (b String)) (String.lbeq (proj String 0 a) (proj String 0 b))))

; Lexicographic order on code points (the order of `str` values).
(def String.lltb () (-> (List.{0} Char) (List.{0} Char) Bool)
  (fun ((xs (List.{0} Char)))
    (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) (-> (List.{0} Char) Bool))
      (fun ((ys (List.{0} Char)))
        (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) Bool) Bool.false
          (fun ((_ Char) (_ (List.{0} Char)) (_ Bool)) Bool.true) ys))
      (fun ((x Char) (_ (List.{0} Char)) (ih (-> (List.{0} Char) Bool)) (ys (List.{0} Char)))
        (List.rec.{1,0} Char (fun ((_ (List.{0} Char))) Bool) Bool.false
          (fun ((y Char) (yt (List.{0} Char)) (_ Bool))
            (Bool.or (Nat.ble (Nat.succ (proj Char 0 x)) (proj Char 0 y))
              (Bool.and (Char.beq x y) (ih yt))))
          ys))
      xs)))

(def String.ltb () (-> String String Bool)
  (fun ((a String) (b String)) (String.lltb (proj String 0 a) (proj String 0 b))))

; ------------------------------------------------------------------ orders of the column types

(def rel.lt_str () (-> String String Prop)
  (fun ((a String) (b String)) (Eq.{1} Bool (String.ltb a b) Bool.true)))

(def rel.le_str () (-> String String Prop)
  (fun ((a String) (b String)) (Eq.{1} Bool (String.ltb b a) Bool.false)))

(def rel.lt_chr () (-> Char Char Prop)
  (fun ((a Char) (b Char)) (Nat.lt (proj Char 0 a) (proj Char 0 b))))

(def rel.le_chr () (-> Char Char Prop)
  (fun ((a Char) (b Char)) (Nat.le (proj Char 0 a) (proj Char 0 b))))

(def rel.lt_bol () (-> Bool Bool Prop)
  (fun ((a Bool) (b Bool)) (And (Eq.{1} Bool a Bool.false) (Eq.{1} Bool b Bool.true))))

(def rel.le_bol () (-> Bool Bool Prop)
  (fun ((a Bool) (b Bool)) (Or (Eq.{1} Bool a Bool.false) (Eq.{1} Bool b Bool.true))))

; ------------------------------------------------------------------ truncating division

(def rel.tdiv () (-> Int Int Int)
  (fun ((a Int) (b Int))
    (Int.rec.{1} (fun ((_ Int)) Int)
      (fun ((m Nat))
        (Int.rec.{1} (fun ((_ Int)) Int)
          (fun ((n Nat)) (Int.ofNat (Nat.div m n)))
          (fun ((n Nat)) (Int.neg (Int.ofNat (Nat.div m (Nat.succ n)))))
          b))
      (fun ((m Nat))
        (Int.rec.{1} (fun ((_ Int)) Int)
          (fun ((n Nat)) (Int.neg (Int.ofNat (Nat.div (Nat.succ m) n))))
          (fun ((n Nat)) (Int.ofNat (Nat.div (Nat.succ m) (Nat.succ n))))
          b))
      a)))

(def rel.tmod () (-> Int Int Int)
  (fun ((a Int) (b Int)) (Int.sub a (Int.mul b (rel.tdiv a b)))))

; ------------------------------------------------------------------ tuples, membership, Forall

(inductive () 0 (rel.Unit Type (rel.Unit.unit rel.Unit)))

(inductive (u) 2
  (rel.Mem (pi ((α (Type u) :i) (a α)) (-> (List.{u} α) Prop))
    (rel.Mem.head (pi ((α (Type u) :i) (a α :i) (l (List.{u} α)))
      (rel.Mem.{u} α a (List.cons.{u} α a l))))
    (rel.Mem.tail (pi ((α (Type u) :i) (a α :i) (b α) (l (List.{u} α)) (h (rel.Mem.{u} α a l)))
      (rel.Mem.{u} α a (List.cons.{u} α b l))))))

(def rel.Forall (u) (pi ((α (Type u) :i) (P (-> α Prop)) (l (List.{u} α))) Prop)
  (fun ((α (Type u)) (P (-> α Prop)) (l (List.{u} α)))
    (List.rec.{1,u} α (fun ((_ (List.{u} α))) Prop) True
      (fun ((x α) (_ (List.{u} α)) (ih Prop)) (And (P x) ih)) l)))

(theorem rel.Forall.mem (u)
  (pi ((α (Type u) :i) (P (-> α Prop)) (l (List.{u} α)) (h (rel.Forall.{u} α P l)) (a α)
       (m (rel.Mem.{u} α a l)))
    (P a))
  (fun ((α (Type u)) (P (-> α Prop)) (l (List.{u} α)) (h (rel.Forall.{u} α P l)) (a α)
        (m (rel.Mem.{u} α a l)))
    (rel.Mem.rec.{u} α a
      (fun ((l (List.{u} α)) (_ (rel.Mem.{u} α a l))) (-> (rel.Forall.{u} α P l) (P a)))
      (fun ((l (List.{u} α)) (f (rel.Forall.{u} α P (List.cons.{u} α a l))))
        (And.left (P a) (rel.Forall.{u} α P l) f))
      (fun ((b α) (l (List.{u} α)) (_ (rel.Mem.{u} α a l)) (ih (-> (rel.Forall.{u} α P l) (P a)))
            (f (rel.Forall.{u} α P (List.cons.{u} α b l))))
        (ih (And.right (P b) (rel.Forall.{u} α P l) f)))
      l m h)))

(theorem rel.Mem.nil_elim (u)
  (pi ((α (Type u) :i) (a α) (m (rel.Mem.{u} α a (List.nil.{u} α)))) False)
  (fun ((α (Type u)) (a α) (m (rel.Mem.{u} α a (List.nil.{u} α))))
    (rel.Mem.rec.{u} α a
      (fun ((l (List.{u} α)) (_ (rel.Mem.{u} α a l)))
        (List.rec.{1,u} α (fun ((_ (List.{u} α))) Prop) False
          (fun ((_ α) (_ (List.{u} α)) (_ Prop)) True) l))
      (fun ((l (List.{u} α))) True.intro)
      (fun ((b α) (l (List.{u} α)) (_ (rel.Mem.{u} α a l))
            (_ (List.rec.{1,u} α (fun ((_ (List.{u} α))) Prop) False
                 (fun ((_ α) (_ (List.{u} α)) (_ Prop)) True) l)))
        True.intro)
      (List.nil.{u} α) m)))

(theorem rel.Mem.cons_elim (u)
  (pi ((α (Type u) :i) (a α) (b α) (l (List.{u} α)) (m (rel.Mem.{u} α a (List.cons.{u} α b l))))
    (Or (Eq.{u+1} α a b) (rel.Mem.{u} α a l)))
  (fun ((α (Type u)) (a α) (b α) (l (List.{u} α)) (m (rel.Mem.{u} α a (List.cons.{u} α b l))))
    (rel.Mem.rec.{u} α a
      (fun ((k (List.{u} α)) (_ (rel.Mem.{u} α a k)))
        (List.rec.{1,u} α (fun ((_ (List.{u} α))) Prop) True
          (fun ((c α) (t (List.{u} α)) (_ Prop)) (Or (Eq.{u+1} α a c) (rel.Mem.{u} α a t))) k))
      (fun ((t (List.{u} α)))
        (Or.inl (Eq.{u+1} α a a) (rel.Mem.{u} α a t) (Eq.refl.{u+1} α a)))
      (fun ((c α) (t (List.{u} α)) (h (rel.Mem.{u} α a t))
            (_ (List.rec.{1,u} α (fun ((_ (List.{u} α))) Prop) True
                 (fun ((d α) (s (List.{u} α)) (_ Prop)) (Or (Eq.{u+1} α a d) (rel.Mem.{u} α a s))) t)))
        (Or.inr (Eq.{u+1} α a c) (rel.Mem.{u} α a t) h))
      (List.cons.{u} α b l) m)))

; `P a` from `a = b` and `P b`: substitution of a computed value.
(theorem rel.subst (u)
  (pi ((α (Sort u) :i) (P (-> α Prop)) (a α :i) (b α :i) (e (Eq.{u} α a b)) (pb (P b))) (P a))
  (fun ((α (Sort u)) (P (-> α Prop)) (a α) (b α) (e (Eq.{u} α a b)) (pb (P b)))
    (Eq.rec.{0,u} α b (fun ((x α) (_ (Eq.{u} α b x))) (P x)) pb a (Eq.symm.{u} α a b e))))

(theorem rel.Prod.fst_eq ()
  (pi ((α Type :i) (β Type :i) (a1 α :i) (a2 α :i) (b1 β :i) (b2 β :i)
       (e (Eq.{1} (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2))))
    (Eq.{1} α a1 a2))
  (fun ((α Type) (β Type) (a1 α) (a2 α) (b1 β) (b2 β)
        (e (Eq.{1} (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2))))
    (congrArg.{1,1} (Prod.{0,0} α β) α (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2)
      (fun ((p (Prod.{0,0} α β))) (proj Prod 0 p)) e)))

(theorem rel.Prod.snd_eq ()
  (pi ((α Type :i) (β Type :i) (a1 α :i) (a2 α :i) (b1 β :i) (b2 β :i)
       (e (Eq.{1} (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2))))
    (Eq.{1} β b1 b2))
  (fun ((α Type) (β Type) (a1 α) (a2 α) (b1 β) (b2 β)
        (e (Eq.{1} (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2))))
    (congrArg.{1,1} (Prod.{0,0} α β) β (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2)
      (fun ((p (Prod.{0,0} α β))) (proj Prod 1 p)) e)))

(theorem rel.Prod.ext ()
  (pi ((α Type :i) (β Type :i) (a1 α :i) (a2 α :i) (b1 β :i) (b2 β :i)
       (ea (Eq.{1} α a1 a2)) (eb (Eq.{1} β b1 b2)))
    (Eq.{1} (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1 b1) (Prod.mk.{0,0} α β a2 b2)))
  (fun ((α Type) (β Type) (a1 α) (a2 α) (b1 β) (b2 β) (ea (Eq.{1} α a1 a2)) (eb (Eq.{1} β b1 b2)))
    (congr.{1,1} β (Prod.{0,0} α β) (Prod.mk.{0,0} α β a1) (Prod.mk.{0,0} α β a2) b1 b2
      (congrArg.{1,1} α (-> β (Prod.{0,0} α β)) a1 a2 (Prod.mk.{0,0} α β) ea)
      eb)))
