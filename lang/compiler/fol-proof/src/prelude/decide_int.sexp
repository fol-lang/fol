; Decision procedures for integers, built on the lemmas of int.sexp.

(def Int.decEq () (pi ((a Int) (b Int)) (Decidable (Eq.{1} Int a b)))
  (fun ((a Int) (b Int))
    (Bool.rec.{1} (fun ((x Bool)) (-> (Eq.{1} Bool (Int.beq a b) x) (Decidable (Eq.{1} Int a b))))
      (fun ((h (Eq.{1} Bool (Int.beq a b) Bool.false)))
        (Decidable.isFalse (Eq.{1} Int a b) (Int.ne_of_beq_eq_false a b h)))
      (fun ((h (Eq.{1} Bool (Int.beq a b) Bool.true)))
        (Decidable.isTrue (Eq.{1} Int a b) (Int.eq_of_beq_eq_true a b h)))
      (Int.beq a b) (Eq.refl.{1} Bool (Int.beq a b)))))

(def Int.decNonneg () (pi ((x Int)) (Decidable (Int.NonNeg x)))
  (fun ((x Int))
    (Int.rec.{1} (fun ((y Int)) (Decidable (Int.NonNeg y)))
      (fun ((n Nat)) (Decidable.isTrue (Int.NonNeg (Int.ofNat n)) (Int.NonNeg.mk n)))
      (fun ((n Nat)) (Decidable.isFalse (Int.NonNeg (Int.negSucc n)) (Int.not_nonneg_negSucc n)))
      x)))

(def Int.decLe () (pi ((a Int) (b Int)) (Decidable (Int.le a b)))
  (fun ((a Int) (b Int))
    (Bool.rec.{1} (fun ((x Bool)) (-> (Eq.{1} Bool (Int.ble a b) x) (Decidable (Int.le a b))))
      (fun ((h (Eq.{1} Bool (Int.ble a b) Bool.false)))
        (Decidable.isFalse (Int.le a b) (Int.not_le_of_ble_eq_false a b h)))
      (fun ((h (Eq.{1} Bool (Int.ble a b) Bool.true)))
        (Decidable.isTrue (Int.le a b) (Int.le_of_ble_eq_true a b h)))
      (Int.ble a b) (Eq.refl.{1} Bool (Int.ble a b)))))

(def Int.decLt () (pi ((a Int) (b Int)) (Decidable (Int.lt a b)))
  (fun ((a Int) (b Int)) (Int.decLe (Int.add a (Int.ofNat 1)) b)))
