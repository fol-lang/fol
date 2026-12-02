; A Lean-core-shaped subset, compiled to core.export by tests/corpus.rs.
; Regenerate with FOL_KERNEL_CORPUS_UPDATE=1 cargo test -p fol-kernel --test corpus.

; ------------------------------------------------------------------ Eq

(inductive (u) 2
  (Eq (pi ((α (Sort u)) (a α)) (-> α Prop))
    (Eq.refl (pi ((α (Sort u)) (a α)) (Eq.{u} α a a)))))

(theorem Eq.symm (u)
  (pi ((α (Sort u)) (a α) (b α) (h (Eq.{u} α a b))) (Eq.{u} α b a))
  (fun ((α (Sort u)) (a α) (b α) (h (Eq.{u} α a b)))
    (Eq.rec.{0,u} α a (fun ((x α) (_ (Eq.{u} α a x))) (Eq.{u} α x a)) (Eq.refl.{u} α a) b h)))

(theorem Eq.trans (u)
  (pi ((α (Sort u)) (a α) (b α) (c α) (h1 (Eq.{u} α a b)) (h2 (Eq.{u} α b c))) (Eq.{u} α a c))
  (fun ((α (Sort u)) (a α) (b α) (c α) (h1 (Eq.{u} α a b)) (h2 (Eq.{u} α b c)))
    (Eq.rec.{0,u} α b (fun ((x α) (_ (Eq.{u} α b x))) (Eq.{u} α a x)) h1 c h2)))

(theorem congrArg (u v)
  (pi ((α (Sort u)) (β (Sort v)) (f (-> α β)) (a α) (b α) (h (Eq.{u} α a b)))
    (Eq.{v} β (f a) (f b)))
  (fun ((α (Sort u)) (β (Sort v)) (f (-> α β)) (a α) (b α) (h (Eq.{u} α a b)))
    (Eq.rec.{0,u} α a (fun ((x α) (_ (Eq.{u} α a x))) (Eq.{v} β (f a) (f x)))
      (Eq.refl.{v} β (f a)) b h)))

; Large elimination from the syntactic subsingleton Eq.
(def cast (u)
  (pi ((α (Sort u)) (β (Sort u)) (h (Eq.{u+1} (Sort u) α β)) (a α)) β)
  (fun ((α (Sort u)) (β (Sort u)) (h (Eq.{u+1} (Sort u) α β)) (a α))
    (Eq.rec.{u,u+1} (Sort u) α (fun ((x (Sort u)) (_ (Eq.{u+1} (Sort u) α x))) x) a β h)))

(def id (u) (pi ((α (Sort u)) (a α)) α) (fun ((α (Sort u)) (a α)) a) :abbrev)

; ------------------------------------------------------------------ propositions

(inductive () 0 (True Prop (True.intro True)))

(inductive () 0 (False Prop))

(def False.elim (u) (pi ((C (Sort u)) (h False)) C)
  (fun ((C (Sort u)) (h False)) (False.rec.{u} (fun ((_ False)) C) h)))

(def Not () (-> Prop Prop) (fun ((a Prop)) (-> a False)))

(inductive () 2
  (And (-> Prop Prop Prop)
    (And.intro (pi ((a Prop) (b Prop)) (-> a b (And a b))))))

(theorem And.left () (pi ((a Prop) (b Prop) (h (And a b))) a)
  (fun ((a Prop) (b Prop) (h (And a b))) (And.rec.{0} a b (fun ((_ (And a b))) a) (fun ((x a) (y b)) x) h)))

(theorem And.right () (pi ((a Prop) (b Prop) (h (And a b))) b)
  (fun ((a Prop) (b Prop) (h (And a b))) (proj And 1 h)))

(inductive () 2
  (Or (-> Prop Prop Prop)
    (Or.inl (pi ((a Prop) (b Prop)) (-> a (Or a b))))
    (Or.inr (pi ((a Prop) (b Prop)) (-> b (Or a b))))))

(theorem Or.elim () (pi ((a Prop) (b Prop) (c Prop) (h (Or a b)) (l (-> a c)) (r (-> b c))) c)
  (fun ((a Prop) (b Prop) (c Prop) (h (Or a b)) (l (-> a c)) (r (-> b c)))
    (Or.rec a b (fun ((_ (Or a b))) c) l r h)))

(inductive () 2
  (Iff (-> Prop Prop Prop)
    (Iff.intro (pi ((a Prop) (b Prop)) (-> (-> a b) (-> b a) (Iff a b))))))

(theorem Iff.refl () (pi ((a Prop)) (Iff a a))
  (fun ((a Prop)) (Iff.intro a a (fun ((h a)) h) (fun ((h a)) h))))

(inductive (u) 2
  (Exists (pi ((α (Sort u))) (-> (-> α Prop) Prop))
    (Exists.intro (pi ((α (Sort u)) (p (-> α Prop)) (w α) (h (p w))) (Exists.{u} α p)))))

(theorem Exists.elim (u)
  (pi ((α (Sort u)) (p (-> α Prop)) (b Prop) (h (Exists.{u} α p)) (k (pi ((a α)) (-> (p a) b)))) b)
  (fun ((α (Sort u)) (p (-> α Prop)) (b Prop) (h (Exists.{u} α p)) (k (pi ((a α)) (-> (p a) b))))
    (Exists.rec.{u} α p (fun ((_ (Exists.{u} α p))) b) k h)))

(theorem not_false () (Not False) (fun ((h False)) h))

(theorem or_true () (Or True False) (Or.inl True False True.intro))

(theorem and_comm_demo () (pi ((a Prop) (b Prop) (h (And a b))) (And b a))
  (fun ((a Prop) (b Prop) (h (And a b)))
    (And.intro b a (And.right a b h) (And.left a b h))))

; Proof irrelevance: any two proofs of a proposition are definitionally equal.
(theorem proof_irrel () (pi ((p Prop) (h1 p) (h2 p)) (Eq.{0} p h1 h2))
  (fun ((p Prop) (h1 p) (h2 p)) (Eq.refl.{0} p h1)))

(axiom propext () (pi ((a Prop) (b Prop)) (-> (Iff a b) (Eq.{1} Prop a b))))

; ------------------------------------------------------------------ Nat and Bool

(inductive () 0 (Nat Type (Nat.zero Nat) (Nat.succ (-> Nat Nat))))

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

; The non-structural operations, in the kernel's fuel-bounded reference shape.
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

(def Nat.log2 () (-> Nat Nat)
  (fun ((x Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat))
      (fun ((n Nat)) Nat.zero)
      (fun ((_ Nat) (ih (-> Nat Nat)) (n Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat) Nat.zero (Nat.succ (ih (Nat.div n 2))) (Nat.ble 2 n)))
      (Nat.succ x) x)))

(def Nat.land () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat Nat))
      (fun ((n Nat) (m Nat)) Nat.zero)
      (fun ((_ Nat) (ih (-> Nat Nat Nat)) (n Nat) (m Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Bool.rec.{1} (fun ((_ Bool)) Nat)
            ((fun ((r Nat))
               (Bool.rec.{1} (fun ((_ Bool)) Nat) (Nat.add r r) (Nat.succ (Nat.add r r))
                 (Bool.rec.{1} (fun ((_ Bool)) Bool) Bool.false (Nat.beq (Nat.mod m 2) 1) (Nat.beq (Nat.mod n 2) 1))))
             (ih (Nat.div n 2) (Nat.div m 2)))
            Nat.zero
            (Nat.beq m Nat.zero))
          Nat.zero
          (Nat.beq n Nat.zero)))
      (Nat.succ (Nat.add x y)) x y)))

(def Nat.lor () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat Nat))
      (fun ((n Nat) (m Nat)) Nat.zero)
      (fun ((_ Nat) (ih (-> Nat Nat Nat)) (n Nat) (m Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Bool.rec.{1} (fun ((_ Bool)) Nat)
            ((fun ((r Nat))
               (Bool.rec.{1} (fun ((_ Bool)) Nat) (Nat.add r r) (Nat.succ (Nat.add r r))
                 (Bool.rec.{1} (fun ((_ Bool)) Bool) (Nat.beq (Nat.mod m 2) 1) Bool.true (Nat.beq (Nat.mod n 2) 1))))
             (ih (Nat.div n 2) (Nat.div m 2)))
            n
            (Nat.beq m Nat.zero))
          m
          (Nat.beq n Nat.zero)))
      (Nat.succ (Nat.add x y)) x y)))

(def Nat.xor () (-> Nat Nat Nat)
  (fun ((x Nat) (y Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat Nat))
      (fun ((n Nat) (m Nat)) Nat.zero)
      (fun ((_ Nat) (ih (-> Nat Nat Nat)) (n Nat) (m Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Bool.rec.{1} (fun ((_ Bool)) Nat)
            ((fun ((r Nat))
               (Bool.rec.{1} (fun ((_ Bool)) Nat) (Nat.add r r) (Nat.succ (Nat.add r r))
                 (Bool.rec.{1} (fun ((_ Bool)) Bool)
                   (Nat.beq (Nat.mod m 2) 1)
                   (Bool.rec.{1} (fun ((_ Bool)) Bool) Bool.true Bool.false (Nat.beq (Nat.mod m 2) 1))
                   (Nat.beq (Nat.mod n 2) 1))))
             (ih (Nat.div n 2) (Nat.div m 2)))
            n
            (Nat.beq m Nat.zero))
          m
          (Nat.beq n Nat.zero)))
      (Nat.succ (Nat.add x y)) x y)))

(def Nat.shiftLeft () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) (-> Nat Nat))
      (fun ((k Nat)) k)
      (fun ((_ Nat) (ih (-> Nat Nat)) (k Nat)) (ih (Nat.mul 2 k)))
      m n)))

(def Nat.shiftRight () (-> Nat Nat Nat)
  (fun ((n Nat) (m Nat))
    (Nat.rec.{1} (fun ((_ Nat)) Nat) n (fun ((_ Nat) (ih Nat)) (Nat.div ih 2)) m)))

(def double () (-> Nat Nat)
  (fun ((n Nat)) (Nat.rec.{1} (fun ((_ Nat)) Nat) Nat.zero (fun ((_ Nat) (ih Nat)) (Nat.succ (Nat.succ ih))) n)))

; Proved by Nat.rec and Eq.refl; the successor case needs ι-reduction under a binder.
(theorem Nat.zero_add () (pi ((n Nat)) (Eq.{1} Nat (Nat.add Nat.zero n) n))
  (fun ((n Nat))
    (Nat.rec.{0} (fun ((k Nat)) (Eq.{1} Nat (Nat.add Nat.zero k) k))
      (Eq.refl.{1} Nat Nat.zero)
      (fun ((k Nat) (ih (Eq.{1} Nat (Nat.add Nat.zero k) k)))
        (congrArg.{1,1} Nat Nat Nat.succ (Nat.add Nat.zero k) k ih))
      n)))

(theorem Nat.add_succ () (pi ((n Nat) (m Nat)) (Eq.{1} Nat (Nat.add n (Nat.succ m)) (Nat.succ (Nat.add n m))))
  (fun ((n Nat) (m Nat)) (Eq.refl.{1} Nat (Nat.succ (Nat.add n m)))))

; ι-reduction of a user recursor on a literal.
(theorem double_three () (Eq.{1} Nat (double 3) 6) (Eq.refl.{1} Nat 6))

; Literal acceleration: 2^64 + 1 computed, not unfolded.
(theorem two_pow_64_succ () (Eq.{1} Nat (Nat.add (Nat.pow 2 64) 1) 18446744073709551617)
  (Eq.refl.{1} Nat 18446744073709551617))

(theorem mul_big () (Eq.{1} Nat (Nat.mul 123456789123456789 987654321987654321) 121932631356500531347203169112635269)
  (Eq.refl.{1} Nat 121932631356500531347203169112635269))

(theorem sub_trunc () (Eq.{1} Nat (Nat.sub 3 5) 0) (Eq.refl.{1} Nat 0))

(theorem div_mod () (Eq.{1} Nat (Nat.add (Nat.mul (Nat.div 1000003 7) 7) (Nat.mod 1000003 7)) 1000003)
  (Eq.refl.{1} Nat 1000003))

(theorem div_zero () (Eq.{1} Nat (Nat.div 42 0) 0) (Eq.refl.{1} Nat 0))

(theorem gcd_demo () (Eq.{1} Nat (Nat.gcd 1071 462) 21) (Eq.refl.{1} Nat 21))

(theorem log2_demo () (Eq.{1} Nat (Nat.log2 1048576) 20) (Eq.refl.{1} Nat 20))

(theorem land_demo () (Eq.{1} Nat (Nat.land 12 10) 8) (Eq.refl.{1} Nat 8))

(theorem lor_demo () (Eq.{1} Nat (Nat.lor 12 10) 14) (Eq.refl.{1} Nat 14))

(theorem xor_demo () (Eq.{1} Nat (Nat.xor 12 10) 6) (Eq.refl.{1} Nat 6))

(theorem shl_demo () (Eq.{1} Nat (Nat.shiftLeft 1 100) 1267650600228229401496703205376)
  (Eq.refl.{1} Nat 1267650600228229401496703205376))

(theorem shr_demo () (Eq.{1} Nat (Nat.shiftRight 1024 3) 128) (Eq.refl.{1} Nat 128))

(theorem beq_demo () (Eq.{1} Bool (Nat.beq 100 100) Bool.true) (Eq.refl.{1} Bool Bool.true))

(theorem ble_demo () (Eq.{1} Bool (Nat.ble 5 3) Bool.false) (Eq.refl.{1} Bool Bool.false))

(theorem succ_lit () (Eq.{1} Nat (Nat.succ (Nat.succ 40)) 42) (Eq.refl.{1} Nat 42))

(theorem let_demo () (Eq.{1} Nat (let x Nat 5 (Nat.add x x)) 10) (Eq.refl.{1} Nat 10))

(theorem id_demo () (Eq.{1} Nat (id.{1} Nat 7) 7) (Eq.refl.{1} Nat 7))

(theorem exists_three () (Exists.{1} Nat (fun ((n Nat)) (Eq.{1} Nat n 3)))
  (Exists.intro.{1} Nat (fun ((n Nat)) (Eq.{1} Nat n 3)) 3 (Eq.refl.{1} Nat 3)))

; η for functions.
(theorem fun_eta () (pi ((f (-> Nat Nat))) (Eq.{1} (-> Nat Nat) (fun ((x Nat)) (f x)) f))
  (fun ((f (-> Nat Nat))) (Eq.refl.{1} (-> Nat Nat) f)))

; K-like reduction: Eq.rec on a proof that is not a constructor.
(theorem eq_rec_k () (pi ((h (Eq.{1} Nat 1 1)))
    (Eq.{1} Nat (Eq.rec.{1,1} Nat 1 (fun ((x Nat) (_ (Eq.{1} Nat 1 x))) Nat) 5 1 h) 5))
  (fun ((h (Eq.{1} Nat 1 1))) (Eq.refl.{1} Nat 5)))

; Large elimination from a Prop structure whose fields are all propositions.
(def And.toNat () (pi ((a Prop) (b Prop)) (-> (And a b) Nat))
  (fun ((a Prop) (b Prop) (h (And a b))) (And.rec.{1} a b (fun ((_ (And a b))) Nat) (fun ((x a) (y b)) 7) h)))

; ι on a constructor; a variable proof stays stuck (no η for Prop structures).
(theorem and_to_nat () (Eq.{1} Nat (And.toNat True True (And.intro True True True.intro True.intro)) 7)
  (Eq.refl.{1} Nat 7))

; ------------------------------------------------------------------ structures

(inductive (u v) 2
  (Prod (-> (Type u) (Type v) (Type (max u v)))
    (Prod.mk (pi ((α (Type u)) (β (Type v))) (-> α β (Prod.{u,v} α β))))))

(def Prod.fst (u v) (pi ((α (Type u)) (β (Type v))) (-> (Prod.{u,v} α β) α))
  (fun ((α (Type u)) (β (Type v)) (p (Prod.{u,v} α β))) (proj Prod 0 p)))

(def Prod.snd (u v) (pi ((α (Type u)) (β (Type v))) (-> (Prod.{u,v} α β) β))
  (fun ((α (Type u)) (β (Type v)) (p (Prod.{u,v} α β))) (proj Prod 1 p)))

; Structure η.
(theorem Prod.eta (u v)
  (pi ((α (Type u)) (β (Type v)) (p (Prod.{u,v} α β)))
    ((@ Eq (succ (max u v))) (Prod.{u,v} α β) p
      (Prod.mk.{u,v} α β (Prod.fst.{u,v} α β p) (Prod.snd.{u,v} α β p))))
  (fun ((α (Type u)) (β (Type v)) (p (Prod.{u,v} α β)))
    ((@ Eq.refl (succ (max u v))) (Prod.{u,v} α β) p)))

(theorem Prod.fst_mk () (Eq.{1} Nat (Prod.fst.{0,0} Nat Bool (Prod.mk.{0,0} Nat Bool 3 Bool.true)) 3)
  (Eq.refl.{1} Nat 3))

(inductive () 0 (Point Type (Point.mk (-> Nat Nat Point))))

(theorem Point.eta () (pi ((p Point)) (Eq.{1} Point (Point.mk (proj Point 0 p) (proj Point 1 p)) p))
  (fun ((p Point)) (Eq.refl.{1} Point p)))

(inductive () 0 (Unit Type (Unit.unit Unit)))

; Unit-like types: any two inhabitants are definitionally equal.
(theorem Unit.ext () (pi ((a Unit) (b Unit)) (Eq.{1} Unit a b))
  (fun ((a Unit) (b Unit)) (Eq.refl.{1} Unit a)))

; ------------------------------------------------------------------ List and strings

(inductive (u) 1
  (List (-> (Type u) (Type u))
    (List.nil (pi ((α (Type u))) (List.{u} α)))
    (List.cons (pi ((α (Type u))) (-> α (List.{u} α) (List.{u} α))))))

(def List.length (u) (pi ((α (Type u))) (-> (List.{u} α) Nat))
  (fun ((α (Type u)) (l (List.{u} α)))
    (List.rec.{1,u} α (fun ((_ (List.{u} α))) Nat) Nat.zero
      (fun ((h α) (t (List.{u} α)) (ih Nat)) (Nat.succ ih)) l)))

(theorem length_three ()
  (Eq.{1} Nat (List.length.{0} Nat (List.cons.{0} Nat 1 (List.cons.{0} Nat 2 (List.cons.{0} Nat 3 (List.nil.{0} Nat))))) 3)
  (Eq.refl.{1} Nat 3))

(inductive () 0 (Char Type (Char.mk (-> Nat Char))))

(def Char.ofNat () (-> Nat Char) (fun ((n Nat)) (Char.mk n)))

(inductive () 0 (String Type (String.mk (-> (List.{0} Char) String))))

; String literal expansion to String.mk of a character list.
(theorem str_expand ()
  (Eq.{1} String "hi"
    (String.mk (List.cons.{0} Char (Char.ofNat 104) (List.cons.{0} Char (Char.ofNat 105) (List.nil.{0} Char)))))
  (Eq.refl.{1} String "hi"))

(theorem str_length () (Eq.{1} Nat (List.length.{0} Char (proj String 0 "kernel")) 6) (Eq.refl.{1} Nat 6))

; ------------------------------------------------------------------ quotients

(quot)

(axiom Quot.sound (u)
  (pi ((α (Sort u)) (r (-> α α Prop)) (a α) (b α))
    (-> (r a b) (Eq.{u} (Quot.{u} α r) (Quot.mk.{u} α r a) (Quot.mk.{u} α r b)))))

(theorem quot_lift_mk ()
  (pi ((r (-> Nat Nat Prop)) (h (pi ((a Nat) (b Nat)) (-> (r a b) (Eq.{1} Nat (double a) (double b))))))
    (Eq.{1} Nat (Quot.lift.{1,1} Nat r Nat double h (Quot.mk.{1} Nat r 3)) 6))
  (fun ((r (-> Nat Nat Prop)) (h (pi ((a Nat) (b Nat)) (-> (r a b) (Eq.{1} Nat (double a) (double b))))))
    (Eq.refl.{1} Nat 6)))

(theorem quot_ind_demo ()
  (pi ((r (-> Nat Nat Prop)) (q (Quot.{1} Nat r))) True)
  (fun ((r (-> Nat Nat Prop)) (q (Quot.{1} Nat r)))
    (Quot.ind.{1} Nat r (fun ((_ (Quot.{1} Nat r))) True) (fun ((a Nat)) True.intro) q)))

; ------------------------------------------------------------------ mutual and nested

(inductive () 0
  (Even (-> Nat Prop)
    (Even.zero (Even Nat.zero))
    (Even.succ (pi ((n Nat)) (-> (Odd n) (Even (Nat.succ n))))))
  (Odd (-> Nat Prop)
    (Odd.succ (pi ((n Nat)) (-> (Even n) (Odd (Nat.succ n)))))))

(theorem even_two () (Even 2) (Even.succ 1 (Odd.succ 0 Even.zero)))

; The mutual recursor, with one motive per type of the block.
(theorem Even.odd_succ () (pi ((n Nat) (h (Even n))) (Odd (Nat.succ n)))
  (fun ((n Nat) (h (Even n)))
    (Even.rec (fun ((k Nat) (_ (Even k))) (Odd (Nat.succ k))) (fun ((k Nat) (_ (Odd k))) (Even (Nat.succ k)))
      (Odd.succ Nat.zero Even.zero)
      (fun ((k Nat) (_ (Odd k)) (ih (Even (Nat.succ k)))) (Odd.succ (Nat.succ k) ih))
      (fun ((k Nat) (_ (Even k)) (ih (Odd (Nat.succ k)))) (Even.succ (Nat.succ k) ih))
      n h)))

; A rose tree nested through List.
(inductive (u) 1
  (Rose (-> (Type u) (Type u))
    (Rose.node (pi ((α (Type u))) (-> α (List.{u} (Rose.{u} α)) (Rose.{u} α))))))

(def Rose.size (u) (pi ((α (Type u))) (-> (Rose.{u} α) Nat))
  (fun ((α (Type u)) (t (Rose.{u} α)))
    (Rose.rec.{1,u} α (fun ((_ (Rose.{u} α))) Nat) (fun ((_ (List.{u} (Rose.{u} α)))) Nat)
      (fun ((a α) (cs (List.{u} (Rose.{u} α))) (ih Nat)) (Nat.succ ih))
      Nat.zero
      (fun ((hd (Rose.{u} α)) (tl (List.{u} (Rose.{u} α))) (ih1 Nat) (ih2 Nat)) (Nat.add ih1 ih2))
      t)))

(theorem Rose.size_demo ()
  (Eq.{1} Nat
    (Rose.size.{0} Nat
      (Rose.node.{0} Nat 1
        (List.cons.{0} (Rose.{0} Nat) (Rose.node.{0} Nat 2 (List.nil.{0} (Rose.{0} Nat)))
          (List.cons.{0} (Rose.{0} Nat) (Rose.node.{0} Nat 3 (List.nil.{0} (Rose.{0} Nat)))
            (List.nil.{0} (Rose.{0} Nat))))))
    3)
  (Eq.refl.{1} Nat 3))

; Nested through two existing types at once: a list of pairs.
(inductive () 0 (Trie Type (Trie.node (-> (List.{0} (Prod.{0,0} Nat Trie)) Trie))))

(def Trie.count () (-> Trie Nat)
  (fun ((t Trie))
    (Trie.rec.{1} (fun ((_ Trie)) Nat) (fun ((_ (List.{0} (Prod.{0,0} Nat Trie)))) Nat) (fun ((_ (Prod.{0,0} Nat Trie))) Nat)
      (fun ((cs (List.{0} (Prod.{0,0} Nat Trie))) (ih Nat)) (Nat.succ ih))
      Nat.zero
      (fun ((hd (Prod.{0,0} Nat Trie)) (tl (List.{0} (Prod.{0,0} Nat Trie))) (ih1 Nat) (ih2 Nat)) (Nat.add ih1 ih2))
      (fun ((k Nat) (sub Trie) (ih Nat)) ih)
      t)))

(theorem Trie.count_demo ()
  (Eq.{1} Nat
    (Trie.count
      (Trie.node
        (List.cons.{0} (Prod.{0,0} Nat Trie) (Prod.mk.{0,0} Nat Trie 1 (Trie.node (List.nil.{0} (Prod.{0,0} Nat Trie))))
          (List.cons.{0} (Prod.{0,0} Nat Trie) (Prod.mk.{0,0} Nat Trie 2 (Trie.node (List.nil.{0} (Prod.{0,0} Nat Trie))))
            (List.nil.{0} (Prod.{0,0} Nat Trie))))))
    3)
  (Eq.refl.{1} Nat 3))

; ------------------------------------------------------------------ reflexive and accessible

; A reflexive inductive: a constructor takes a function into the type.
(inductive () 0 (Ord Type (Ord.zero Ord) (Ord.lim (-> (-> Nat Ord) Ord))))

(def Ord.depth0 () (-> Ord Nat)
  (fun ((o Ord))
    (Ord.rec.{1} (fun ((_ Ord)) Nat) Nat.zero (fun ((f (-> Nat Ord)) (ih (-> Nat Nat))) (Nat.succ (ih 0))) o)))

(theorem Ord.depth0_demo ()
  (Eq.{1} Nat (Ord.depth0 (Ord.lim (fun ((n Nat)) (Ord.lim (fun ((m Nat)) Ord.zero))))) 2)
  (Eq.refl.{1} Nat 2))

; Large elimination from Prop: the only data field occurs in the result's indices.
(inductive (u) 2
  (Acc (pi ((α (Sort u)) (r (-> α α Prop))) (-> α Prop))
    (Acc.intro (pi ((α (Sort u)) (r (-> α α Prop)) (x α) (h (pi ((y α)) (-> (r y x) (Acc.{u} α r y)))))
      (Acc.{u} α r x)))))

(def Acc.rank_bound (u) (pi ((α (Sort u)) (r (-> α α Prop)) (x α) (h (Acc.{u} α r x))) Nat)
  (fun ((α (Sort u)) (r (-> α α Prop)) (x α) (h (Acc.{u} α r x)))
    (Acc.rec.{1,u} α r (fun ((y α) (_ (Acc.{u} α r y))) Nat)
      (fun ((y α) (hy (pi ((z α)) (-> (r z y) (Acc.{u} α r z)))) (ih (pi ((z α)) (-> (r z y) Nat)))) 0)
      x h)))
