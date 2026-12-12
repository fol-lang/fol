; The built-in instances of the lawful `ord` and `eq` standards: each order
; and boolean equality with its laws, proved in laws_*.sexp. Every integer
; width's instances are in width.sexp.

(def ord_nat () (ord.{0} Nat)
  (ord.mk.{0} Nat Nat.le Nat.le_refl Nat.le_antisymm Nat.le_trans Nat.le_total Nat.decLe))

(def ord_big () (ord.{0} Int)
  (ord.mk.{0} Int Int.le Int.le_refl Int.le_antisymm Int.le_trans Int.le_total Int.decLe))

(def ord_bol () (ord.{0} Bool)
  (ord.mk.{0} Bool (fun ((a Bool) (b Bool)) (Eq.{1} Bool (Bool.le a b) Bool.true))
    Bool.le_refl Bool.le_antisymm Bool.le_trans Bool.le_total
    (fun ((a Bool) (b Bool)) (Bool.decEq (Bool.le a b) Bool.true))))

(def ord_chr () (ord.{0} Char)
  (ord.mk.{0} Char (fun ((a Char) (b Char)) (Nat.le (proj Char 0 a) (proj Char 0 b)))
    Char.le_refl Char.le_antisymm Char.le_trans Char.le_total
    (fun ((a Char) (b Char)) (Nat.decLe (proj Char 0 a) (proj Char 0 b)))))

(def ord_str () (ord.{0} String)
  (ord.mk.{0} String (fun ((a String) (b String)) (Eq.{1} Bool (String.ltb b a) Bool.false))
    String.le_refl String.le_antisymm String.le_trans String.le_total
    (fun ((a String) (b String)) (Bool.decEq (String.ltb b a) Bool.false))))

(def eqs_nat () (eqs.{0} Nat)
  (eqs.mk.{0} Nat Nat.beq Nat.beq_refl Nat.beq_symm Nat.beq_trans))

(def eqs_big () (eqs.{0} Int)
  (eqs.mk.{0} Int Int.beq Int.beq_refl Int.beq_symm Int.beq_trans))

(def eqs_bol () (eqs.{0} Bool)
  (eqs.mk.{0} Bool Bool.beq Bool.beq_refl Bool.beq_symm Bool.beq_trans))

(def eqs_chr () (eqs.{0} Char)
  (eqs.mk.{0} Char Char.beq Char.beq_refl Char.beq_symm Char.beq_trans))

(def eqs_str () (eqs.{0} String)
  (eqs.mk.{0} String String.beq String.beq_refl String.beq_symm String.beq_trans))
