; Decision procedures for naturals, built on the lemmas of nat.sexp.

(def Nat.decEq () (pi ((n Nat) (m Nat)) (Decidable (Eq.{1} Nat n m)))
  (fun ((n Nat) (m Nat))
    (Bool.rec.{1} (fun ((b Bool)) (-> (Eq.{1} Bool (Nat.beq n m) b) (Decidable (Eq.{1} Nat n m))))
      (fun ((h (Eq.{1} Bool (Nat.beq n m) Bool.false)))
        (Decidable.isFalse (Eq.{1} Nat n m) (Nat.ne_of_beq_eq_false n m h)))
      (fun ((h (Eq.{1} Bool (Nat.beq n m) Bool.true)))
        (Decidable.isTrue (Eq.{1} Nat n m) (Nat.eq_of_beq_eq_true n m h)))
      (Nat.beq n m) (Eq.refl.{1} Bool (Nat.beq n m)))))

(def Nat.decLe () (pi ((n Nat) (m Nat)) (Decidable (Nat.le n m)))
  (fun ((n Nat) (m Nat))
    (Bool.rec.{1} (fun ((b Bool)) (-> (Eq.{1} Bool (Nat.ble n m) b) (Decidable (Nat.le n m))))
      (fun ((h (Eq.{1} Bool (Nat.ble n m) Bool.false)))
        (Decidable.isFalse (Nat.le n m) (Nat.not_le_of_ble_eq_false n m h)))
      (fun ((h (Eq.{1} Bool (Nat.ble n m) Bool.true)))
        (Decidable.isTrue (Nat.le n m) (Nat.le_of_ble_eq_true n m h)))
      (Nat.ble n m) (Eq.refl.{1} Bool (Nat.ble n m)))))

(def Nat.decLt () (pi ((n Nat) (m Nat)) (Decidable (Nat.lt n m)))
  (fun ((n Nat) (m Nat)) (Nat.decLe (Nat.succ n) m)))
