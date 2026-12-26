//! Finds operations that together only move the bytes of a number.

use super::code::{Alu, Arg, Code, Ins, Op, Val, NO_VAL};
use super::passes::flags_needed;

/// Which byte of the source each byte is, or one of the marks below.
type Order = [u8; 8];

const ZERO: u8 = 8;
const UNKNOWN: u8 = 9;
const SAME: Order = [0, 1, 2, 3, 4, 5, 6, 7];
const TURNED: Order = [7, 6, 5, 4, 3, 2, 1, 0];
const HALF_TURNED: Order = [3, 2, 1, 0, ZERO, ZERO, ZERO, ZERO];

/// Replaces operations that turn the bytes of a number around.
pub fn turn(code: &mut Code) -> bool {
    let needed = flags_needed(code);
    let mut known: Vec<Option<(Val, Order)>> = vec![None; code.values()];
    let mut constants: Vec<Option<i64>> = vec![None; code.values()];
    let mut changed = false;
    for (block, needed) in code.blocks.iter_mut().zip(&needed) {
        for (ins, &flags) in block.ins.iter_mut().zip(needed) {
            if ins.def == NO_VAL {
                continue;
            }
            if let (Op::Mov, Arg::Imm(imm)) = (ins.op, ins.args[0]) {
                constants[ins.def as usize] = Some(imm);
            }
            let Some((from, order)) = moved(ins, &known, &constants) else {
                continue;
            };
            known[ins.def as usize] = Some((from, order));
            let bits = match order {
                TURNED => 64,
                HALF_TURNED => 32,
                _ => continue,
            };
            if !flags && ins.op == Op::Alu(Alu::Or) {
                *ins = Ins::new(
                    Op::Turn,
                    bits,
                    ins.def,
                    [Arg::Val(from), Arg::None, Arg::None],
                );
                changed = true;
            }
        }
    }
    changed
}

/// How an instruction places the bytes of a value.
fn moved(
    ins: &Ins,
    known: &[Option<(Val, Order)>],
    constants: &[Option<i64>],
) -> Option<(Val, Order)> {
    let input = |at: usize| match ins.args[at] {
        Arg::Val(val) => Some(known[val as usize].unwrap_or((val, SAME))),
        _ => None,
    };
    let number = |at: usize| match ins.args[at] {
        Arg::Imm(imm) => Some(imm),
        Arg::Val(val) => constants[val as usize],
        _ => None,
    };
    // A narrow operation reads the lowest bytes and clears the others.
    let width = match ins.op {
        Op::Zext => usize::from(ins.from / 8),
        _ if matches!(ins.bits, 32 | 64) => usize::from(ins.bits / 8),
        _ => return None,
    };
    let cut = |order: Order| each(|byte| Some(if byte < width { order[byte] } else { ZERO }));
    let (from, order) = input(0)?;
    let order = cut(order)?;
    let placed = match ins.op {
        Op::Zext | Op::Mov => order,
        Op::Shift(kind) => {
            let by = number(1).filter(|by| by % 8 == 0 && (0..8 * width as i64).contains(by))?;
            let by = by as usize / 8;
            let at = |byte: usize| match kind {
                "shl" if byte < by => Some(ZERO),
                "shl" => Some(order[byte - by]),
                "shr" if byte + by >= width => Some(ZERO),
                "sar" if byte + by >= width => Some(UNKNOWN),
                "shr" | "sar" => Some(order[byte + by]),
                _ => None,
            };
            each(at)?
        }
        Op::Alu(Alu::And) => {
            let mask = number(1)?.to_le_bytes();
            each(|byte| match mask[byte] {
                0 => Some(ZERO),
                0xff => Some(order[byte]),
                _ => None,
            })?
        }
        Op::Alu(Alu::Or) => {
            let (other, second) = input(1)?;
            let second = cut(second)?;
            if other != from {
                return None;
            }
            each(|byte| match (order[byte], second[byte]) {
                (ZERO, one) | (one, ZERO) => Some(one),
                _ => Some(UNKNOWN),
            })?
        }
        _ => return None,
    };
    Some((from, cut(placed)?))
}

fn each(at: impl Fn(usize) -> Option<u8>) -> Option<Order> {
    let mut order = [UNKNOWN; 8];
    for (byte, place) in order.iter_mut().enumerate() {
        *place = at(byte)?;
    }
    Some(order)
}
