//! Drops the tests for negative numbers that floats cannot fail.

use super::code::{Arg, Code, Cond, Ins, Op, Term, NO_VAL};
use super::ssa::{prune, Order};

/// Whether a float that an instruction makes is never below zero. It may be
/// something that is not a number.
fn never_below_zero(ins: &Ins, known: &[bool]) -> bool {
    let holds = |arg: Arg| matches!(arg, Arg::Val(val) if known[val as usize]);
    if ins.fixed.is_some() {
        return false;
    }
    match (ins.op, ins.args) {
        (Op::FZero, _) => true,
        // Whole numbers with this sign bit are floats with the same sign.
        (Op::Mov, [Arg::Imm(imm), ..]) => ins.bits == 64 && imm >= 0,
        (Op::Mov, [from, ..]) => ins.bits == 64 && holds(from),
        (Op::Convert("movq" | "movaps"), [from, Arg::None, _]) => holds(from),
        (Op::Convert("sqrtsd"), _) => true,
        (Op::FAlu("mulsd"), [Arg::Val(one), Arg::Val(two), _]) if one == two => true,
        (Op::FAlu("mulsd" | "addsd"), [one, two, _]) => holds(one) && holds(two),
        _ => false,
    }
}

/// Decides the branches that compare zero with such a float.
pub fn settle(code: &mut Code) -> bool {
    let order = Order::new(code);
    let mut known = vec![false; code.values()];
    let mut zero = vec![false; code.values()];
    let mut decided = Vec::new();
    for &at in &order.blocks {
        let block = &code.blocks[at as usize];
        for ins in block.ins.iter().filter(|ins| ins.def != NO_VAL) {
            known[ins.def as usize] = never_below_zero(ins, &known);
            zero[ins.def as usize] = ins.op == Op::FZero;
        }
        let test = block.ins.iter().rev().find(|ins| ins.sets_flags());
        let (Some(test), Term::Branch(cond, then, other)) = (test, &block.term) else {
            continue;
        };
        let (Op::FCmp("ucomisd" | "comisd"), [Arg::Val(one), Arg::Val(two), _]) =
            (test.op, test.args)
        else {
            continue;
        };
        if zero[one as usize] && known[two as usize] {
            match cond {
                Cond(6) => decided.push((at, *then)),
                Cond(7) => decided.push((at, *other)),
                _ => {}
            }
        }
    }
    let changed = !decided.is_empty();
    for (at, to) in decided {
        code.blocks[at as usize].term = Term::Jump(to);
    }
    if changed {
        prune(code);
    }
    changed
}
