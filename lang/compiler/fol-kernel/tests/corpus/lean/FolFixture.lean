namespace FolFixture

mutual
  inductive Even : Nat → Prop
    | zero : Even 0
    | succ {n : Nat} : Odd n → Even (n + 1)
  inductive Odd : Nat → Prop
    | succ {n : Nat} : Even n → Odd (n + 1)
end

theorem even_two : Even 2 := .succ (.succ .zero)

inductive Rose (α : Type) where
  | node : α → List (Rose α) → Rose α

def Rose.label {α : Type} : Rose α → α
  | .node a _ => a

structure Point where
  x : Nat
  y : Nat

def Point.swap (p : Point) : Point := ⟨p.y, p.x⟩

theorem swap_swap (p : Point) : p.swap.swap = p := rfl

theorem gcd_val : Nat.gcd 1071 462 = 21 := by decide

theorem div_val : 123456789123456789 / 1000 = 123456789123456 := by decide

theorem mod_val : 2 ^ 64 % 1000007 = 919788 := by decide

theorem land_val : Nat.land 61680 65280 = 61440 := by decide

theorem xor_val : Nat.xor 12 10 = 6 := by decide

theorem shift_val : (1 <<< 70) >>> 68 = 4 := by decide

theorem str_val : "ab" = String.ofList ['a', 'b'] := rfl

theorem quot_val : Quot.mk (fun _ _ : Nat => True) 1 = Quot.mk (fun _ _ : Nat => True) 1 := rfl

end FolFixture
