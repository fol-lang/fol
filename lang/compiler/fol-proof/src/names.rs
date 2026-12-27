//! FOL names and kernel names.
//!
//! A FOL path maps to a kernel name by translating its first segment through
//! [`TYPE_TABLE`] and joining the segments with `.`: `nat::add_succ` is
//! `Nat.add_succ`, `even::step` is `even.step`, `std::logic::propext` is
//! `std.logic.propext`. Rendering applies the inverse.

use fol_kernel::{NameId, Store};
pub use fol_resolver::{is_loop_segment, loop_segment};

/// FOL namespace head ↔ kernel namespace head.
pub const TYPE_TABLE: &[(&str, &str)] = &[
    ("nat", "Nat"),
    ("big", "Int"),
    ("int", "Int64"),
    ("i8", "Int8"),
    ("i16", "Int16"),
    ("i32", "Int32"),
    ("i128", "Int128"),
    ("arch", "ISize"),
    ("u8", "UInt8"),
    ("u16", "UInt16"),
    ("u32", "UInt32"),
    ("u64", "UInt64"),
    ("u128", "UInt128"),
    ("uarch", "USize"),
    ("bol", "Bool"),
    ("str", "String"),
    ("chr", "Char"),
    ("lst", "List"),
    ("par", "Prod"),
    ("eq", "Eq"),
    ("iff", "Iff"),
    ("exi", "Exists"),
    ("and", "And"),
    ("or", "Or"),
    ("not", "Not"),
    ("tru", "True"),
    ("fls", "False"),
    ("dec", "Decidable"),
    ("lin", "Lin"),
];

pub fn kernel_path(segments: &[String]) -> String {
    let mut out = Vec::with_capacity(segments.len());
    for (i, s) in segments.iter().enumerate() {
        if i == 0 {
            match TYPE_TABLE.iter().find(|(f, _)| f == s) {
                Some((_, k)) => out.push((*k).to_string()),
                None => out.push(s.clone()),
            }
        } else {
            out.push(s.clone());
        }
    }
    out.join(".")
}

pub fn fol_path(kernel: &str) -> String {
    let mut parts: Vec<String> = kernel.split('.').map(str::to_string).collect();
    if let Some(first) = parts.first_mut() {
        if let Some((f, _)) = TYPE_TABLE.iter().find(|(_, k)| k == first) {
            *first = (*f).to_string();
        }
    }
    parts.join("::")
}

/// Kernel names the elaborator gives meaning to.
#[derive(Clone, Debug)]
pub struct Names {
    pub eq: NameId,
    pub eq_refl: NameId,
    pub eq_symm: NameId,
    pub eq_trans: NameId,
    pub eq_mpr: NameId,
    pub eq_mp: NameId,
    pub eq_rec: NameId,
    pub congr_arg: NameId,
    pub congr_fun: NameId,
    pub congr: NameId,
    pub and: NameId,
    pub and_intro: NameId,
    pub or: NameId,
    pub or_inl: NameId,
    pub or_inr: NameId,
    pub not: NameId,
    pub iff: NameId,
    pub iff_intro: NameId,
    pub iff_refl: NameId,
    pub exists: NameId,
    pub exists_intro: NameId,
    pub true_: NameId,
    pub true_intro: NameId,
    pub false_: NameId,
    pub false_elim: NameId,
    pub absurd: NameId,
    pub nat: NameId,
    pub nat_zero: NameId,
    pub nat_succ: NameId,
    pub nat_add: NameId,
    pub nat_sub: NameId,
    pub nat_mul: NameId,
    pub nat_div: NameId,
    pub nat_mod: NameId,
    pub nat_le: NameId,
    pub nat_lt: NameId,
    pub nat_le_refl: NameId,
    pub int: NameId,
    pub int_of_nat: NameId,
    pub int_neg_succ: NameId,
    pub int_neg: NameId,
    pub int_add: NameId,
    pub int_sub: NameId,
    pub int_mul: NameId,
    pub int_le: NameId,
    pub int_lt: NameId,
    pub int64: NameId,
    pub bool_: NameId,
    pub bool_true: NameId,
    pub bool_false: NameId,
    pub bool_and: NameId,
    pub bool_or: NameId,
    pub bool_not: NameId,
    pub bool_xor: NameId,
    pub list: NameId,
    pub list_nil: NameId,
    pub list_cons: NameId,
    pub decidable: NameId,
    pub decide: NameId,
    pub of_decide_eq_true: NameId,
    pub ite: NameId,
    pub ord: NameId,
    pub ord_le: NameId,
    pub ord_lt: NameId,
    pub xor: NameId,
    pub rew_target: NameId,
    /// Every integer width's kernel type with its model.
    pub widths: Vec<(NameId, crate::widths::Width)>,
}

impl Names {
    /// The width whose kernel type is `n`.
    pub fn width(&self, n: NameId) -> Option<crate::widths::Width> {
        self.widths.iter().find(|(k, _)| *k == n).map(|(_, w)| *w)
    }

    pub fn new(s: &mut Store) -> Names {
        Self::new_for(s, fol_types::IntWidth::DEFAULT_POINTER_WIDTH)
    }

    pub fn new_for(s: &mut Store, pointer_width: u16) -> Names {
        let widths = crate::widths::all_for(pointer_width)
            .into_iter()
            .map(|w| (s.name(w.kernel), w))
            .collect();
        let mut n = |t: &str| s.name(t);
        Names {
            widths,
            eq: n("Eq"),
            eq_refl: n("Eq.refl"),
            eq_symm: n("Eq.symm"),
            eq_trans: n("Eq.trans"),
            eq_mpr: n("Eq.mpr"),
            eq_mp: n("Eq.mp"),
            eq_rec: n("Eq.rec"),
            congr_arg: n("congrArg"),
            congr_fun: n("congrFun"),
            congr: n("congr"),
            and: n("And"),
            and_intro: n("And.intro"),
            or: n("Or"),
            or_inl: n("Or.inl"),
            or_inr: n("Or.inr"),
            not: n("Not"),
            iff: n("Iff"),
            iff_intro: n("Iff.intro"),
            iff_refl: n("Iff.refl"),
            exists: n("Exists"),
            exists_intro: n("Exists.intro"),
            true_: n("True"),
            true_intro: n("True.intro"),
            false_: n("False"),
            false_elim: n("False.elim"),
            absurd: n("absurd"),
            nat: n("Nat"),
            nat_zero: n("Nat.zero"),
            nat_succ: n("Nat.succ"),
            nat_add: n("Nat.add"),
            nat_sub: n("Nat.sub"),
            nat_mul: n("Nat.mul"),
            nat_div: n("Nat.div"),
            nat_mod: n("Nat.mod"),
            nat_le: n("Nat.le"),
            nat_lt: n("Nat.lt"),
            nat_le_refl: n("Nat.le.refl"),
            int: n("Int"),
            int_of_nat: n("Int.ofNat"),
            int_neg_succ: n("Int.negSucc"),
            int_neg: n("Int.neg"),
            int_add: n("Int.add"),
            int_sub: n("Int.sub"),
            int_mul: n("Int.mul"),
            int_le: n("Int.le"),
            int_lt: n("Int.lt"),
            int64: n("Int64"),
            bool_: n("Bool"),
            bool_true: n("Bool.true"),
            bool_false: n("Bool.false"),
            bool_and: n("Bool.and"),
            bool_or: n("Bool.or"),
            bool_not: n("Bool.not"),
            bool_xor: n("Bool.xor"),
            list: n("List"),
            list_nil: n("List.nil"),
            list_cons: n("List.cons"),
            decidable: n("Decidable"),
            decide: n("Decidable.decide"),
            of_decide_eq_true: n("of_decide_eq_true"),
            ite: n("ite"),
            ord: n("ord"),
            ord_le: n("ord.le"),
            ord_lt: n("ord.lt"),
            xor: n("Xor"),
            rew_target: n("Eq.rew_target"),
        }
    }
}
