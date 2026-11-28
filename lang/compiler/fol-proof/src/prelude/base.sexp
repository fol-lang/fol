; The prelude's base: kernel declarations in the raw syntax of `raw.rs`.
; Types and operations the kernel validates (Nat, Bool, List, the Nat
; operations) keep exactly their primitive shapes.

; ------------------------------------------------------------------ equality

(inductive (u) 2
  (Eq (pi ((α (Sort u) :i) (a α)) (-> α Prop))
    (Eq.refl (pi ((α (Sort u) :i) (a α)) (Eq.{u} α a a)))))

(theorem Eq.symm (u)
  (pi ((α (Sort u) :i) (a α :i) (b α :i) (h (Eq.{u} α a b))) (Eq.{u} α b a))
  (fun ((α (Sort u)) (a α) (b α) (h (Eq.{u} α a b)))
    (Eq.rec.{0,u} α a (fun ((x α) (_ (Eq.{u} α a x))) (Eq.{u} α x a)) (Eq.refl.{u} α a) b h)))

(theorem Eq.trans (u)
  (pi ((α (Sort u) :i) (a α :i) (b α :i) (c α :i) (h1 (Eq.{u} α a b)) (h2 (Eq.{u} α b c))) (Eq.{u} α a c))
  (fun ((α (Sort u)) (a α) (b α) (c α) (h1 (Eq.{u} α a b)) (h2 (Eq.{u} α b c)))
    (Eq.rec.{0,u} α b (fun ((x α) (_ (Eq.{u} α b x))) (Eq.{u} α a x)) h1 c h2)))

(theorem congrArg (u v)
  (pi ((α (Sort u) :i) (β (Sort v) :i) (a α :i) (b α :i) (f (-> α β)) (h (Eq.{u} α a b)))
    (Eq.{v} β (f a) (f b)))
  (fun ((α (Sort u)) (β (Sort v)) (a α) (b α) (f (-> α β)) (h (Eq.{u} α a b)))
    (Eq.rec.{0,u} α a (fun ((x α) (_ (Eq.{u} α a x))) (Eq.{v} β (f a) (f x)))
      (Eq.refl.{v} β (f a)) b h)))

(theorem congrFun (u v)
  (pi ((α (Sort u) :i) (β (-> α (Sort v)) :i) (f (pi ((x α)) (β x)) :i) (g (pi ((x α)) (β x)) :i)
       (h ((@ Eq (imax u v)) (pi ((x α)) (β x)) f g)) (a α))
    (Eq.{v} (β a) (f a) (g a)))
  (fun ((α (Sort u)) (β (-> α (Sort v))) (f (pi ((x α)) (β x))) (g (pi ((x α)) (β x)))
        (h ((@ Eq (imax u v)) (pi ((x α)) (β x)) f g)) (a α))
    ((@ Eq.rec 0 (imax u v)) (pi ((x α)) (β x)) f
      (fun ((k (pi ((x α)) (β x))) (_ ((@ Eq (imax u v)) (pi ((x α)) (β x)) f k))) (Eq.{v} (β a) (f a) (k a)))
      (Eq.refl.{v} (β a) (f a)) g h)))

(theorem congr (u v)
  (pi ((α (Sort u) :i) (β (Sort v) :i) (f (-> α β) :i) (g (-> α β) :i) (a α :i) (b α :i)
       (h1 ((@ Eq (imax u v)) (-> α β) f g)) (h2 (Eq.{u} α a b)))
    (Eq.{v} β (f a) (g b)))
  (fun ((α (Sort u)) (β (Sort v)) (f (-> α β)) (g (-> α β)) (a α) (b α)
        (h1 ((@ Eq (imax u v)) (-> α β) f g)) (h2 (Eq.{u} α a b)))
    (Eq.rec.{0,u} α a (fun ((x α) (_ (Eq.{u} α a x))) (Eq.{v} β (f a) (g x)))
      (congrFun.{u,v} α (fun ((_ α)) β) f g h1 a) b h2)))

(def Eq.mp (u) (pi ((α (Sort u) :i) (β (Sort u) :i) (h (Eq.{u+1} (Sort u) α β)) (a α)) β)
  (fun ((α (Sort u)) (β (Sort u)) (h (Eq.{u+1} (Sort u) α β)) (a α))
    (Eq.rec.{u,u+1} (Sort u) α (fun ((x (Sort u)) (_ (Eq.{u+1} (Sort u) α x))) x) a β h)))

(def Eq.mpr (u) (pi ((α (Sort u) :i) (β (Sort u) :i) (h (Eq.{u+1} (Sort u) α β)) (b β)) α)
  (fun ((α (Sort u)) (β (Sort u)) (h (Eq.{u+1} (Sort u) α β)) (b β))
    (Eq.rec.{u,u+1} (Sort u) β (fun ((x (Sort u)) (_ (Eq.{u+1} (Sort u) β x))) x) b α
      (Eq.symm.{u+1} (Sort u) α β h))))

; ------------------------------------------------------------------ connectives

(inductive () 0 (True Prop (True.intro True)))

(inductive () 0 (False Prop))

(def False.elim (u) (pi ((C (Sort u) :i) (h False)) C)
  (fun ((C (Sort u)) (h False)) (False.rec.{u} (fun ((_ False)) C) h)))

(def Not () (-> Prop Prop) (fun ((a Prop)) (-> a False)))

(def absurd (u) (pi ((a Prop :i) (b (Sort u) :i) (h1 a) (h2 (Not a))) b)
  (fun ((a Prop) (b (Sort u)) (h1 a) (h2 (Not a))) (False.elim.{u} b (h2 h1))))

(inductive () 2
  (And (-> Prop Prop Prop)
    (And.intro (pi ((a Prop :i) (b Prop :i) (left a) (right b)) (And a b)))))

(theorem And.left () (pi ((a Prop :i) (b Prop :i) (h (And a b))) a)
  (fun ((a Prop) (b Prop) (h (And a b))) (proj And 0 h)))

(theorem And.right () (pi ((a Prop :i) (b Prop :i) (h (And a b))) b)
  (fun ((a Prop) (b Prop) (h (And a b))) (proj And 1 h)))

(inductive () 2
  (Or (-> Prop Prop Prop)
    (Or.inl (pi ((a Prop :i) (b Prop :i) (h a)) (Or a b)))
    (Or.inr (pi ((a Prop :i) (b Prop :i) (h b)) (Or a b)))))

(theorem Or.elim () (pi ((a Prop :i) (b Prop :i) (c Prop :i) (h (Or a b)) (l (-> a c)) (r (-> b c))) c)
  (fun ((a Prop) (b Prop) (c Prop) (h (Or a b)) (l (-> a c)) (r (-> b c)))
    (Or.rec a b (fun ((_ (Or a b))) c) l r h)))

(inductive () 2
  (Iff (-> Prop Prop Prop)
    (Iff.intro (pi ((a Prop :i) (b Prop :i) (mp (-> a b)) (mpr (-> b a))) (Iff a b)))))

(theorem Iff.mp () (pi ((a Prop :i) (b Prop :i) (h (Iff a b)) (x a)) b)
  (fun ((a Prop) (b Prop) (h (Iff a b)) (x a)) ((proj Iff 0 h) x)))

(theorem Iff.mpr () (pi ((a Prop :i) (b Prop :i) (h (Iff a b)) (x b)) a)
  (fun ((a Prop) (b Prop) (h (Iff a b)) (x b)) ((proj Iff 1 h) x)))

(theorem Iff.refl () (pi ((a Prop)) (Iff a a))
  (fun ((a Prop)) (Iff.intro a a (fun ((h a)) h) (fun ((h a)) h))))

(inductive (u) 2
  (Exists (pi ((α (Sort u) :i)) (-> (-> α Prop) Prop))
    (Exists.intro (pi ((α (Sort u) :i) (p (-> α Prop) :i) (w α) (h (p w))) (Exists.{u} α p)))))

(theorem Exists.elim (u)
  (pi ((α (Sort u) :i) (p (-> α Prop) :i) (b Prop :i) (h (Exists.{u} α p)) (k (pi ((a α)) (-> (p a) b)))) b)
  (fun ((α (Sort u)) (p (-> α Prop)) (b Prop) (h (Exists.{u} α p)) (k (pi ((a α)) (-> (p a) b))))
    (Exists.rec.{u} α p (fun ((_ (Exists.{u} α p))) b) k h)))

(def Xor () (-> Prop Prop Prop)
  (fun ((a Prop) (b Prop)) (Or (And a (Not b)) (And (Not a) b))))

(inductive (u) 1
  (Nonempty (-> (Sort u) Prop)
    (Nonempty.intro (pi ((α (Sort u) :i) (val α)) (Nonempty.{u} α)))))

; ------------------------------------------------------------------ naturals and booleans

(inductive () 0 (Nat Type (Nat.zero Nat) (Nat.succ (pi ((n Nat)) Nat))))

(inductive () 0 (Bool Type (Bool.false Bool) (Bool.true Bool)))

(def Nat.pred () (-> Nat Nat)
  (fun ((n Nat)) (Nat.rec.{1} (fun ((_ Nat)) Nat) Nat.zero (fun ((k Nat) (_ Nat)) k) n)))

(def Nat.add () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Nat) n (fun ((_ Nat) (ih Nat)) (Nat.succ ih)) m)))

(def Nat.sub () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Nat) n (fun ((_ Nat) (ih Nat)) (Nat.pred ih)) m)))

(def Nat.mul () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Nat) Nat.zero (fun ((_ Nat) (ih Nat)) (Nat.add ih n)) m)))

(def Nat.pow () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Nat) (Nat.succ Nat.zero) (fun ((_ Nat) (ih Nat)) (Nat.mul ih n)) m)))

(def Nat.beq () (-> Nat Nat Bool)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Bool))
      (fun ((m Nat)) (Nat.rec.{1} (fun ((_ Nat)) Bool) Bool.true (fun ((_ Nat) (_ Bool)) Bool.false) m))
      (fun ((_ Nat) (ih (-> Nat Bool)) (m Nat))
        (Nat.rec.{1} (fun ((_ Nat)) Bool) Bool.false (fun ((k Nat) (_ Bool)) (ih k)) m))
      n m)))

(def Nat.ble () (-> Nat Nat Bool)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Bool))
      (fun ((m Nat)) Bool.true)
      (fun ((_ Nat) (ih (-> Nat Bool)) (m Nat))
        (Nat.rec.{1} (fun ((_ Nat)) Bool) Bool.false (fun ((k Nat) (_ Bool)) (ih k)) m))
      n m)))

(def Nat.div () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat))
      (fun ((n Nat)) Nat.zero)
      (fun ((_ Nat) (ih (-> Nat Nat)) (n Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Bool.rec.{1} (fun ((_ Bool)) Nat) Nat.zero (Nat.succ (ih (Nat.sub n y))) (Nat.ble y n))
          Nat.zero
          (Nat.beq y Nat.zero)))
      (Nat.succ x) x)))

(def Nat.mod () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat))
      (fun ((n Nat)) n)
      (fun ((_ Nat) (ih (-> Nat Nat)) (n Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Bool.rec.{1} (fun ((_ Bool)) Nat) n (ih (Nat.sub n y)) (Nat.ble y n))
          n
          (Nat.beq y Nat.zero)))
      (Nat.succ x) x)))

(def Nat.gcd () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat Nat))
      (fun ((a Nat) (b Nat)) b)
      (fun ((_ Nat) (ih (-> Nat Nat Nat)) (a Nat) (b Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat) (ih (Nat.mod b a) a) b (Nat.beq a Nat.zero)))
      (Nat.succ x) x y)))

(inductive () 1
  (Nat.le (-> Nat Nat Prop)
    (Nat.le.refl (pi ((n Nat :i)) (Nat.le n n)))
    (Nat.le.step (pi ((n Nat :i) (m Nat :i) (h (Nat.le n m))) (Nat.le n (Nat.succ m))))))

(def Nat.lt () (-> Nat Nat Prop) (fun ((n Nat) (m Nat)) (Nat.le (Nat.succ n) m)))

(def Bool.and () (-> Bool Bool Bool)
  (fun ((a Bool) (b Bool)) (Bool.rec.{1} (fun ((_ Bool)) Bool) Bool.false b a)))

(def Bool.or () (-> Bool Bool Bool)
  (fun ((a Bool) (b Bool)) (Bool.rec.{1} (fun ((_ Bool)) Bool) b Bool.true a)))

(def Bool.not () (-> Bool Bool)
  (fun ((a Bool)) (Bool.rec.{1} (fun ((_ Bool)) Bool) Bool.true Bool.false a)))

(def Bool.xor () (-> Bool Bool Bool)
  (fun ((a Bool) (b Bool)) (Bool.rec.{1} (fun ((_ Bool)) Bool) b (Bool.not b) a)))

(theorem Bool.false_ne_true () (-> (Eq.{1} Bool Bool.false Bool.true) False)
  (fun ((h (Eq.{1} Bool Bool.false Bool.true)))
    (Eq.mp.{0} True False
      (congrArg.{1,1} Bool Prop Bool.false Bool.true
        (fun ((b Bool)) (Bool.rec.{1} (fun ((_ Bool)) Prop) True False b)) h)
      True.intro)))

; ------------------------------------------------------------------ lists and pairs

(inductive (u) 1
  (List (-> (Type u) (Type u))
    (List.nil (pi ((α (Type u) :i)) (List.{u} α)))
    (List.cons (pi ((α (Type u) :i) (head α) (tail (List.{u} α))) (List.{u} α)))))

(inductive (u v) 2
  (Prod (-> (Type u) (Type v) (Type (max u v)))
    (Prod.mk (pi ((α (Type u) :i) (β (Type v) :i) (fst α) (snd β)) (Prod.{u,v} α β)))))

; ------------------------------------------------------------------ integers

(inductive () 0 (Int Type (Int.ofNat (pi ((n Nat)) Int)) (Int.negSucc (pi ((n Nat)) Int))))

(def Int.negOfNat () (-> Nat Int)
  (fun ((n Nat)) (Nat.rec.{1} (fun ((_ Nat)) Int) (Int.ofNat Nat.zero) (fun ((m Nat) (_ Int)) (Int.negSucc m)) n)))

(def Int.neg () (-> Int Int)
  (fun ((a Int)) (Int.rec.{1} (fun ((_ Int)) Int) (fun ((n Nat)) (Int.negOfNat n)) (fun ((n Nat)) (Int.ofNat (Nat.succ n))) a)))

(def Int.subNatNat () (-> Nat Nat Int)
  (fun ((m Nat) (n Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Int) (Int.ofNat (Nat.sub m n)) (fun ((k Nat) (_ Int)) (Int.negSucc k)) (Nat.sub n m))))

(def Int.add () (-> Int Int Int)
  (fun ((a Int) (b Int))
    (Int.rec.{1} (fun ((_ Int)) Int)
      (fun ((m Nat)) (Int.rec.{1} (fun ((_ Int)) Int)
        (fun ((n Nat)) (Int.ofNat (Nat.add m n)))
        (fun ((n Nat)) (Int.subNatNat m (Nat.succ n))) b))
      (fun ((m Nat)) (Int.rec.{1} (fun ((_ Int)) Int)
        (fun ((n Nat)) (Int.subNatNat n (Nat.succ m)))
        (fun ((n Nat)) (Int.negSucc (Nat.succ (Nat.add m n)))) b))
      a)))

(def Int.mul () (-> Int Int Int)
  (fun ((a Int) (b Int))
    (Int.rec.{1} (fun ((_ Int)) Int)
      (fun ((m Nat)) (Int.rec.{1} (fun ((_ Int)) Int)
        (fun ((n Nat)) (Int.ofNat (Nat.mul m n)))
        (fun ((n Nat)) (Int.negOfNat (Nat.mul m (Nat.succ n)))) b))
      (fun ((m Nat)) (Int.rec.{1} (fun ((_ Int)) Int)
        (fun ((n Nat)) (Int.negOfNat (Nat.mul (Nat.succ m) n)))
        (fun ((n Nat)) (Int.ofNat (Nat.mul (Nat.succ m) (Nat.succ n)))) b))
      a)))

(def Int.sub () (-> Int Int Int) (fun ((a Int) (b Int)) (Int.add a (Int.neg b))))

(inductive () 0
  (Int.NonNeg (-> Int Prop)
    (Int.NonNeg.mk (pi ((n Nat)) (Int.NonNeg (Int.ofNat n))))))

(def Int.le () (-> Int Int Prop) (fun ((a Int) (b Int)) (Int.NonNeg (Int.sub b a))))

(def Int.lt () (-> Int Int Prop) (fun ((a Int) (b Int)) (Int.le (Int.add a (Int.ofNat 1)) b)))

(inductive () 0
  (Int64 Type
    (Int64.mk (pi ((val Int)
                   (lo (Int.le (Int.neg (Int.ofNat 9223372036854775808)) val))
                   (hi (Int.le val (Int.ofNat 9223372036854775807))))
      Int64))))

; Two `int` values with the same `val` are equal: η, and the range fields
; are proofs.
(theorem Int64.ext ()
  (pi ((a Int64) (b Int64) (h (Eq.{1} Int (proj Int64 0 a) (proj Int64 0 b)))) (Eq.{1} Int64 a b))
  (fun ((a Int64) (b Int64) (h (Eq.{1} Int (proj Int64 0 a) (proj Int64 0 b))))
    (Eq.rec.{0,1} Int (proj Int64 0 a)
      (fun ((v Int) (_ (Eq.{1} Int (proj Int64 0 a) v)))
        (pi ((lo (Int.le (Int.neg (Int.ofNat 9223372036854775808)) v))
             (hi (Int.le v (Int.ofNat 9223372036854775807))))
          (Eq.{1} Int64 a (Int64.mk v lo hi))))
      (fun ((lo (Int.le (Int.neg (Int.ofNat 9223372036854775808)) (proj Int64 0 a)))
            (hi (Int.le (proj Int64 0 a) (Int.ofNat 9223372036854775807))))
        (Eq.refl.{1} Int64 a))
      (proj Int64 0 b) h (proj Int64 1 b) (proj Int64 2 b))))

; ------------------------------------------------------------------ decidability

(inductive () 1
  (Decidable (-> Prop Type)
    (Decidable.isFalse (pi ((p Prop :i) (h (Not p))) (Decidable p)))
    (Decidable.isTrue (pi ((p Prop :i) (h p)) (Decidable p)))))

(def Decidable.decide () (pi ((p Prop) (h (Decidable p) :c)) Bool)
  (fun ((p Prop) (h (Decidable p)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) Bool) (fun ((_ (Not p))) Bool.false) (fun ((_ p)) Bool.true) h)))

(theorem of_decide_eq_true ()
  (pi ((p Prop) (h (Decidable p)) (e (Eq.{1} Bool (Decidable.decide p h) Bool.true))) p)
  (fun ((p Prop) (h (Decidable p)) (e (Eq.{1} Bool (Decidable.decide p h) Bool.true)))
    (Decidable.rec.{0} p (fun ((d (Decidable p))) (-> (Eq.{1} Bool (Decidable.decide p d) Bool.true) p))
      (fun ((hn (Not p)) (e2 (Eq.{1} Bool Bool.false Bool.true))) (False.elim.{0} p (Bool.false_ne_true e2)))
      (fun ((hp p) (e2 (Eq.{1} Bool Bool.true Bool.true))) hp)
      h e)))

(def ite (u) (pi ((α (Sort u) :i) (c Prop) (h (Decidable c) :c) (t α) (e α)) α)
  (fun ((α (Sort u)) (c Prop) (h (Decidable c)) (t α) (e α))
    (Decidable.rec.{u} c (fun ((_ (Decidable c))) α) (fun ((_ (Not c))) e) (fun ((_ c)) t) h)))

(def instDecidableTrue () (Decidable True) (Decidable.isTrue True True.intro))

(def instDecidableFalse () (Decidable False) (Decidable.isFalse False (fun ((h False)) h)))

(def instDecidableNot () (pi ((p Prop) (d (Decidable p))) (Decidable (Not p)))
  (fun ((p Prop) (d (Decidable p)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) (Decidable (Not p)))
      (fun ((hn (Not p))) (Decidable.isTrue (Not p) hn))
      (fun ((hp p)) (Decidable.isFalse (Not p) (fun ((hn (Not p))) (hn hp))))
      d)))

(def instDecidableAnd () (pi ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q))) (Decidable (And p q)))
  (fun ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) (Decidable (And p q)))
      (fun ((hnp (Not p))) (Decidable.isFalse (And p q) (fun ((h (And p q))) (hnp (And.left p q h)))))
      (fun ((hp p))
        (Decidable.rec.{1} q (fun ((_ (Decidable q))) (Decidable (And p q)))
          (fun ((hnq (Not q))) (Decidable.isFalse (And p q) (fun ((h (And p q))) (hnq (And.right p q h)))))
          (fun ((hq q)) (Decidable.isTrue (And p q) (And.intro p q hp hq)))
          dq))
      dp)))

(def instDecidableOr () (pi ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q))) (Decidable (Or p q)))
  (fun ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) (Decidable (Or p q)))
      (fun ((hnp (Not p)))
        (Decidable.rec.{1} q (fun ((_ (Decidable q))) (Decidable (Or p q)))
          (fun ((hnq (Not q))) (Decidable.isFalse (Or p q) (fun ((h (Or p q))) (Or.elim p q False h hnp hnq))))
          (fun ((hq q)) (Decidable.isTrue (Or p q) (Or.inr p q hq)))
          dq))
      (fun ((hp p)) (Decidable.isTrue (Or p q) (Or.inl p q hp)))
      dp)))

(def instDecidableImp () (pi ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q))) (Decidable (-> p q)))
  (fun ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) (Decidable (-> p q)))
      (fun ((hnp (Not p))) (Decidable.isTrue (-> p q) (fun ((hp p)) (False.elim.{0} q (hnp hp)))))
      (fun ((hp p))
        (Decidable.rec.{1} q (fun ((_ (Decidable q))) (Decidable (-> p q)))
          (fun ((hnq (Not q))) (Decidable.isFalse (-> p q) (fun ((f (-> p q))) (hnq (f hp)))))
          (fun ((hq q)) (Decidable.isTrue (-> p q) (fun ((_ p)) hq)))
          dq))
      dp)))

(def instDecidableIff () (pi ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q))) (Decidable (Iff p q)))
  (fun ((p Prop) (q Prop) (dp (Decidable p)) (dq (Decidable q)))
    (Decidable.rec.{1} p (fun ((_ (Decidable p))) (Decidable (Iff p q)))
      (fun ((hnp (Not p)))
        (Decidable.rec.{1} q (fun ((_ (Decidable q))) (Decidable (Iff p q)))
          (fun ((hnq (Not q))) (Decidable.isTrue (Iff p q)
            (Iff.intro p q (fun ((hp p)) (False.elim.{0} q (hnp hp))) (fun ((hq q)) (False.elim.{0} p (hnq hq))))))
          (fun ((hq q)) (Decidable.isFalse (Iff p q) (fun ((h (Iff p q))) (hnp (Iff.mpr p q h hq)))))
          dq))
      (fun ((hp p))
        (Decidable.rec.{1} q (fun ((_ (Decidable q))) (Decidable (Iff p q)))
          (fun ((hnq (Not q))) (Decidable.isFalse (Iff p q) (fun ((h (Iff p q))) (hnq (Iff.mp p q h hp)))))
          (fun ((hq q)) (Decidable.isTrue (Iff p q) (Iff.intro p q (fun ((_ p)) hq) (fun ((_ q)) hp))))
          dq))
      dp)))

(def Bool.decEq () (pi ((a Bool) (b Bool)) (Decidable (Eq.{1} Bool a b)))
  (fun ((a Bool) (b Bool))
    (Bool.rec.{1} (fun ((x Bool)) (Decidable (Eq.{1} Bool x b)))
      (Bool.rec.{1} (fun ((y Bool)) (Decidable (Eq.{1} Bool Bool.false y)))
        (Decidable.isTrue (Eq.{1} Bool Bool.false Bool.false) (Eq.refl.{1} Bool Bool.false))
        (Decidable.isFalse (Eq.{1} Bool Bool.false Bool.true) Bool.false_ne_true)
        b)
      (Bool.rec.{1} (fun ((y Bool)) (Decidable (Eq.{1} Bool Bool.true y)))
        (Decidable.isFalse (Eq.{1} Bool Bool.true Bool.false)
          (fun ((h (Eq.{1} Bool Bool.true Bool.false)))
            (Bool.false_ne_true (Eq.symm.{1} Bool Bool.true Bool.false h))))
        (Decidable.isTrue (Eq.{1} Bool Bool.true Bool.true) (Eq.refl.{1} Bool Bool.true))
        b)
      a)))

; ------------------------------------------------------------------ standards

; A lawful `ord` is a total order: its `le` with proofs that it is reflexive,
; antisymmetric, transitive, and total. A lawful `eq` is a boolean equality
; that is reflexive, symmetric, and transitive. The instances, with the laws
; proved for each built-in type, are in inst.sexp.

(inductive (u) 1
  (ord (-> (Type u) (Type u))
    (ord.mk (pi ((T (Type u) :i) (le (-> T T Prop))
                 (refl (pi ((a T)) (le a a)))
                 (antisymm (pi ((a T) (b T)) (-> (le a b) (le b a) (Eq.{u+1} T a b))))
                 (trans (pi ((a T) (b T) (c T)) (-> (le a b) (le b c) (le a c))))
                 (total (pi ((a T) (b T)) (Or (le a b) (le b a)))))
      (ord.{u} T)))))

(def ord.le (u) (pi ((T (Type u) :i) (self (ord.{u} T) :c)) (-> T T Prop))
  (fun ((T (Type u)) (self (ord.{u} T))) (proj ord 0 self)))

(def ord.lt (u) (pi ((T (Type u) :i) (self (ord.{u} T) :c)) (-> T T Prop))
  (fun ((T (Type u)) (self (ord.{u} T)) (a T) (b T))
    (And (ord.le.{u} T self a b) (Not (ord.le.{u} T self b a)))))

(theorem ord.refl (u)
  (pi ((T (Type u) :i) (self (ord.{u} T) :c) (a T)) (ord.le.{u} T self a a))
  (fun ((T (Type u)) (self (ord.{u} T))) (proj ord 1 self)))

(theorem ord.antisymm (u)
  (pi ((T (Type u) :i) (self (ord.{u} T) :c) (a T) (b T))
    (-> (ord.le.{u} T self a b) (ord.le.{u} T self b a) (Eq.{u+1} T a b)))
  (fun ((T (Type u)) (self (ord.{u} T))) (proj ord 2 self)))

(theorem ord.trans (u)
  (pi ((T (Type u) :i) (self (ord.{u} T) :c) (a T) (b T) (c T))
    (-> (ord.le.{u} T self a b) (ord.le.{u} T self b c) (ord.le.{u} T self a c)))
  (fun ((T (Type u)) (self (ord.{u} T))) (proj ord 3 self)))

(theorem ord.total (u)
  (pi ((T (Type u) :i) (self (ord.{u} T) :c) (a T) (b T))
    (Or (ord.le.{u} T self a b) (ord.le.{u} T self b a)))
  (fun ((T (Type u)) (self (ord.{u} T))) (proj ord 4 self)))

(inductive (u) 1
  (eqs (-> (Type u) (Type u))
    (eqs.mk (pi ((T (Type u) :i) (beq (-> T T Bool))
                 (refl (pi ((a T)) (Eq.{1} Bool (beq a a) Bool.true)))
                 (symm (pi ((a T) (b T))
                   (-> (Eq.{1} Bool (beq a b) Bool.true) (Eq.{1} Bool (beq b a) Bool.true))))
                 (trans (pi ((a T) (b T) (c T))
                   (-> (Eq.{1} Bool (beq a b) Bool.true) (Eq.{1} Bool (beq b c) Bool.true)
                       (Eq.{1} Bool (beq a c) Bool.true)))))
      (eqs.{u} T)))))

; ------------------------------------------------------------------ std::logic axioms

(axiom std.logic.propext () (pi ((a Prop :i) (b Prop :i) (h (Iff a b))) (Eq.{1} Prop a b)))

(axiom std.logic.choice (u) (pi ((α (Sort u) :i) (h (Nonempty.{u} α))) α))

(quot)

(axiom std.logic.quot_sound (u)
  (pi ((α (Sort u) :i) (r (-> α α Prop) :i) (a α :i) (b α :i) (h (r a b)))
    (Eq.{u} (Quot.{u} α r) (Quot.mk.{u} α r a) (Quot.mk.{u} α r b))))
