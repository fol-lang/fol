; One integer width, instantiated per width by widths.rs: `@K@` is the kernel
; type, `@F@` its FOL spelling, and `@LO@`..`@HI@` its range. A value is its
; `Int` with the range as two proof fields; arithmetic on it is checked
; against the range, and its `ord` and `eq` laws are those of `big` on the
; `val` field.

(inductive () 0
  (@K@ Type
    (@K@.mk (pi ((val Int)
                 (lo (Int.le @LO@ val))
                 (hi (Int.le val @HI@)))
      @K@))))

; Two values with the same `val` are equal: eta, and the range fields are proofs.
(theorem @K@.ext ()
  (pi ((a @K@) (b @K@) (h (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b)))) (Eq.{1} @K@ a b))
  (fun ((a @K@) (b @K@) (h (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b))))
    (Eq.rec.{0,1} Int (proj @K@ 0 a)
      (fun ((v Int) (_ (Eq.{1} Int (proj @K@ 0 a) v)))
        (pi ((lo (Int.le @LO@ v))
             (hi (Int.le v @HI@)))
          (Eq.{1} @K@ a (@K@.mk v lo hi))))
      (fun ((lo (Int.le @LO@ (proj @K@ 0 a)))
            (hi (Int.le (proj @K@ 0 a) @HI@)))
        (Eq.refl.{1} @K@ a))
      (proj @K@ 0 b) h (proj @K@ 1 b) (proj @K@ 2 b))))

; `k` applied to the range proofs of `v`, or a break when `v` is out of range.
(def @K@.chk () (pi ((U Type :i) (E Type :i) (v Int)
    (k (pi ((h1 (Int.le @LO@ v)) (h2 (Int.le v @HI@))) (out U E))))
    (out U E))
  (fun ((U Type) (E Type) (v Int)
        (k (pi ((h1 (Int.le @LO@ v)) (h2 (Int.le v @HI@))) (out U E))))
    (Decidable.rec.{1} (Int.le @LO@ v)
      (fun ((_ (Decidable (Int.le @LO@ v)))) (out U E))
      (fun ((_ (Not (Int.le @LO@ v)))) (out.brk U E))
      (fun ((h1 (Int.le @LO@ v)))
        (Decidable.rec.{1} (Int.le v @HI@)
          (fun ((_ (Decidable (Int.le v @HI@)))) (out U E))
          (fun ((_ (Not (Int.le v @HI@)))) (out.brk U E))
          (fun ((h2 (Int.le v @HI@))) (k h1 h2))
          (Int.decLe v @HI@)))
      (Int.decLe @LO@ v))))

; `som` of the value of `v` when it is in range, `non` otherwise.
(def @K@.fit () (-> Int (opt @K@))
  (fun ((v Int))
    (Decidable.rec.{1} (Int.le @LO@ v)
      (fun ((_ (Decidable (Int.le @LO@ v)))) (opt @K@))
      (fun ((_ (Not (Int.le @LO@ v)))) (opt.non @K@))
      (fun ((h1 (Int.le @LO@ v)))
        (Decidable.rec.{1} (Int.le v @HI@)
          (fun ((_ (Decidable (Int.le v @HI@)))) (opt @K@))
          (fun ((_ (Not (Int.le v @HI@)))) (opt.non @K@))
          (fun ((h2 (Int.le v @HI@))) (opt.som @K@ (@K@.mk v h1 h2)))
          (Int.decLe v @HI@)))
      (Int.decLe @LO@ v))))

; `k` when the divisor is not zero, a break otherwise.
(def @K@.nz () (pi ((U Type :i) (E Type :i) (b @K@) (k (-> (Not (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0))) (out U E)))) (out U E))
  (fun ((U Type) (E Type) (b @K@) (k (-> (Not (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0))) (out U E))))
    (Decidable.rec.{1} (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0))
      (fun ((_ (Decidable (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0))))) (out U E))
      (fun ((h (Not (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0))))) (k h))
      (fun ((_ (Eq.{1} Int (proj @K@ 0 b) (Int.ofNat 0)))) (out.brk U E))
      (Int.decEq (proj @K@ 0 b) (Int.ofNat 0)))))

; signed
; `k`, or a break for the remainder of the least value by `-1`.
(def @K@.nov () (pi ((U Type :i) (E Type :i) (a @K@) (b @K@) (k (out U E))) (out U E))
  (fun ((U Type) (E Type) (a @K@) (b @K@) (k (out U E)))
    (Decidable.rec.{1} (Eq.{1} Int (proj @K@ 0 a) @LO@)
      (fun ((_ (Decidable (Eq.{1} Int (proj @K@ 0 a) @LO@)))) (out U E))
      (fun ((_ (Not (Eq.{1} Int (proj @K@ 0 a) @LO@)))) k)
      (fun ((_ (Eq.{1} Int (proj @K@ 0 a) @LO@)))
        (Decidable.rec.{1} (Eq.{1} Int (proj @K@ 0 b) (Int.neg (Int.ofNat 1)))
          (fun ((_ (Decidable (Eq.{1} Int (proj @K@ 0 b) (Int.neg (Int.ofNat 1)))))) (out U E))
          (fun ((_ (Not (Eq.{1} Int (proj @K@ 0 b) (Int.neg (Int.ofNat 1)))))) k)
          (fun ((_ (Eq.{1} Int (proj @K@ 0 b) (Int.neg (Int.ofNat 1))))) (out.brk U E))
          (Int.decEq (proj @K@ 0 b) (Int.neg (Int.ofNat 1)))))
      (Int.decEq (proj @K@ 0 a) @LO@))))
; end signed

(def @K@.min () (-> @K@ @K@ @K@)
  (fun ((a @K@) (b @K@))
    (Decidable.rec.{1} (Int.lt (proj @K@ 0 a) (proj @K@ 0 b))
      (fun ((_ (Decidable (Int.lt (proj @K@ 0 a) (proj @K@ 0 b))))) @K@)
      (fun ((_ (Not (Int.lt (proj @K@ 0 a) (proj @K@ 0 b))))) b)
      (fun ((_ (Int.lt (proj @K@ 0 a) (proj @K@ 0 b)))) a)
      (Int.decLt (proj @K@ 0 a) (proj @K@ 0 b)))))

(def @K@.max () (-> @K@ @K@ @K@)
  (fun ((a @K@) (b @K@))
    (Decidable.rec.{1} (Int.lt (proj @K@ 0 b) (proj @K@ 0 a))
      (fun ((_ (Decidable (Int.lt (proj @K@ 0 b) (proj @K@ 0 a))))) @K@)
      (fun ((_ (Not (Int.lt (proj @K@ 0 b) (proj @K@ 0 a))))) b)
      (fun ((_ (Int.lt (proj @K@ 0 b) (proj @K@ 0 a)))) a)
      (Int.decLt (proj @K@ 0 b) (proj @K@ 0 a)))))

(def @K@.decEq () (pi ((a @K@) (b @K@)) (Decidable (Eq.{1} @K@ a b)))
  (fun ((a @K@) (b @K@))
    (Decidable.rec.{1} (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b))
      (fun ((_ (Decidable (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b))))) (Decidable (Eq.{1} @K@ a b)))
      (fun ((n (Not (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b)))))
        (Decidable.isFalse (Eq.{1} @K@ a b)
          (fun ((e (Eq.{1} @K@ a b)))
            (n (congrArg.{1,1} @K@ Int a b (fun ((x @K@)) (proj @K@ 0 x)) e)))))
      (fun ((e (Eq.{1} Int (proj @K@ 0 a) (proj @K@ 0 b))))
        (Decidable.isTrue (Eq.{1} @K@ a b) (@K@.ext a b e)))
      (Int.decEq (proj @K@ 0 a) (proj @K@ 0 b)))))

; The `ord` and `eq` laws, through the `val` field.
(theorem @K@.le_refl () (pi ((a @K@)) (Int.le (proj @K@ 0 a) (proj @K@ 0 a)))
  (fun ((a @K@)) (Int.le_refl (proj @K@ 0 a))))

(theorem @K@.le_antisymm ()
  (pi ((a @K@) (b @K@))
    (-> (Int.le (proj @K@ 0 a) (proj @K@ 0 b)) (Int.le (proj @K@ 0 b) (proj @K@ 0 a))
        (Eq.{1} @K@ a b)))
  (fun ((a @K@) (b @K@)
        (h1 (Int.le (proj @K@ 0 a) (proj @K@ 0 b))) (h2 (Int.le (proj @K@ 0 b) (proj @K@ 0 a))))
    (@K@.ext a b (Int.le_antisymm (proj @K@ 0 a) (proj @K@ 0 b) h1 h2))))

(theorem @K@.le_trans ()
  (pi ((a @K@) (b @K@) (c @K@))
    (-> (Int.le (proj @K@ 0 a) (proj @K@ 0 b)) (Int.le (proj @K@ 0 b) (proj @K@ 0 c))
        (Int.le (proj @K@ 0 a) (proj @K@ 0 c))))
  (fun ((a @K@) (b @K@) (c @K@))
    (Int.le_trans (proj @K@ 0 a) (proj @K@ 0 b) (proj @K@ 0 c))))

(theorem @K@.le_total ()
  (pi ((a @K@) (b @K@))
    (Or (Int.le (proj @K@ 0 a) (proj @K@ 0 b)) (Int.le (proj @K@ 0 b) (proj @K@ 0 a))))
  (fun ((a @K@) (b @K@)) (Int.le_total (proj @K@ 0 a) (proj @K@ 0 b))))

(theorem @K@.beq_refl ()
  (pi ((a @K@)) (Eq.{1} Bool (Int.beq (proj @K@ 0 a) (proj @K@ 0 a)) Bool.true))
  (fun ((a @K@)) (Int.beq_refl (proj @K@ 0 a))))

(theorem @K@.beq_symm ()
  (pi ((a @K@) (b @K@))
    (-> (Eq.{1} Bool (Int.beq (proj @K@ 0 a) (proj @K@ 0 b)) Bool.true)
        (Eq.{1} Bool (Int.beq (proj @K@ 0 b) (proj @K@ 0 a)) Bool.true)))
  (fun ((a @K@) (b @K@)) (Int.beq_symm (proj @K@ 0 a) (proj @K@ 0 b))))

(theorem @K@.beq_trans ()
  (pi ((a @K@) (b @K@) (c @K@))
    (-> (Eq.{1} Bool (Int.beq (proj @K@ 0 a) (proj @K@ 0 b)) Bool.true)
        (Eq.{1} Bool (Int.beq (proj @K@ 0 b) (proj @K@ 0 c)) Bool.true)
        (Eq.{1} Bool (Int.beq (proj @K@ 0 a) (proj @K@ 0 c)) Bool.true)))
  (fun ((a @K@) (b @K@) (c @K@))
    (Int.beq_trans (proj @K@ 0 a) (proj @K@ 0 b) (proj @K@ 0 c))))

(def ord_@F@ () (ord.{0} @K@)
  (ord.mk.{0} @K@ (fun ((a @K@) (b @K@)) (Int.le (proj @K@ 0 a) (proj @K@ 0 b)))
    @K@.le_refl @K@.le_antisymm @K@.le_trans @K@.le_total
    (fun ((a @K@) (b @K@)) (Int.decLe (proj @K@ 0 a) (proj @K@ 0 b)))))

(def eqs_@F@ () (eqs.{0} @K@)
  (eqs.mk.{0} @K@ (fun ((a @K@) (b @K@)) (Int.beq (proj @K@ 0 a) (proj @K@ 0 b)))
    @K@.beq_refl @K@.beq_symm @K@.beq_trans))

; Two's-complement bit-pattern conversions, wrapping/saturating arithmetic,
; and bitwise operations for this width.
(def @K@.mod_nat () (-> Int Nat)
  (fun ((v Int))
    (Int.rec.{1} (fun ((_ Int)) Nat)
      (fun ((n Nat)) (Nat.mod n @MOD@))
      (fun ((n Nat))
        (Bool.rec.{1} (fun ((_ Bool)) Nat)
          (Nat.sub @MOD@ (Nat.mod (Nat.succ n) @MOD@))
          Nat.zero
          (Nat.beq (Nat.mod (Nat.succ n) @MOD@) Nat.zero)))
      v)))

(def @K@.to_bits () (-> @K@ Nat)
  (fun ((a @K@)) (@K@.mod_nat (proj @K@ 0 a))))

; signed
(def @K@.from_bits () (-> Nat Int)
  (fun ((u Nat))
    (Decidable.rec.{1} (Nat.le @HALF@ (Nat.mod u @MOD@))
      (fun ((_ (Decidable (Nat.le @HALF@ (Nat.mod u @MOD@))))) Int)
      (fun ((_ (Not (Nat.le @HALF@ (Nat.mod u @MOD@)))))
        (Int.ofNat (Nat.mod u @MOD@)))
      (fun ((_ (Nat.le @HALF@ (Nat.mod u @MOD@))))
        (Int.sub (Int.ofNat (Nat.mod u @MOD@)) (Int.ofNat @MOD@)))
      (Nat.decLe @HALF@ (Nat.mod u @MOD@)))))
; end signed

; unsigned
(def @K@.from_bits () (-> Nat Int)
  (fun ((u Nat)) (Int.ofNat (Nat.mod u @MOD@))))
; end unsigned

(def @K@.wrap_int () (-> Int Int)
  (fun ((v Int)) (@K@.from_bits (@K@.mod_nat v))))

(def @K@.sat_int () (-> Int Int)
  (fun ((v Int))
    (Decidable.rec.{1} (Int.lt v @LO@)
      (fun ((_ (Decidable (Int.lt v @LO@)))) Int)
      (fun ((_ (Not (Int.lt v @LO@))))
        (Decidable.rec.{1} (Int.lt @HI@ v)
          (fun ((_ (Decidable (Int.lt @HI@ v)))) Int)
          (fun ((_ (Not (Int.lt @HI@ v)))) v)
          (fun ((_ (Int.lt @HI@ v))) @HI@)
          (Int.decLt @HI@ v)))
      (fun ((_ (Int.lt v @LO@))) @LO@)
      (Int.decLt v @LO@))))

(def @K@.bit_and_int () (-> @K@ @K@ Int)
  (fun ((a @K@) (b @K@))
    (@K@.from_bits (Nat.bit_op @BITS@ Bool.and (@K@.to_bits a) (@K@.to_bits b)))))

(def @K@.bit_or_int () (-> @K@ @K@ Int)
  (fun ((a @K@) (b @K@))
    (@K@.from_bits (Nat.bit_op @BITS@ Bool.or (@K@.to_bits a) (@K@.to_bits b)))))

(def @K@.bit_xor_int () (-> @K@ @K@ Int)
  (fun ((a @K@) (b @K@))
    (@K@.from_bits (Nat.bit_op @BITS@ Bool.xor (@K@.to_bits a) (@K@.to_bits b)))))

(def @K@.bit_not_int () (-> @K@ Int)
  (fun ((a @K@))
    (@K@.from_bits (Nat.sub @MAXU@ (@K@.to_bits a)))))

(def @K@.shl_int () (-> @K@ Nat Int)
  (fun ((a @K@) (s Nat))
    (@K@.from_bits (Nat.mul (@K@.to_bits a) (Nat.pow 2 s)))))

; signed
(def @K@.shr_int () (-> @K@ Nat Int)
  (fun ((a @K@) (s Nat))
    (Int.rec.{1} (fun ((_ Int)) Int)
      (fun ((n Nat)) (Int.ofNat (Nat.div n (Nat.pow 2 s))))
      (fun ((n Nat))
        (Int.neg (Int.ofNat (Nat.div (Nat.add n (Nat.pow 2 s)) (Nat.pow 2 s)))))
      (proj @K@ 0 a))))
; end signed

; unsigned
(def @K@.shr_int () (-> @K@ Nat Int)
  (fun ((a @K@) (s Nat))
    (Int.ofNat (Nat.div (@K@.to_bits a) (Nat.pow 2 s)))))
; end unsigned

(def @K@.ushr_int () (-> @K@ Nat Int)
  (fun ((a @K@) (s Nat))
    (@K@.from_bits (Nat.div (@K@.to_bits a) (Nat.pow 2 s)))))
