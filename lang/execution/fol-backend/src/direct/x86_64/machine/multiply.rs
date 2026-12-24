//! Multiplies by small constants without a multiplication.

use super::code::{Arg, Base, Class, Code, Ins, Mem, Op};
use super::passes::flags_needed;

/// The scale and the shift that together multiply by a constant.
fn parts(by: i64) -> Option<(u8, i64)> {
    const MOST_SHIFTED: u32 = 3;
    let shift = by.trailing_zeros();
    let scale = match by >> shift.min(63) {
        3 => 2,
        5 => 4,
        9 => 8,
        _ => return None,
    };
    (shift <= MOST_SHIFTED).then_some((scale, i64::from(shift)))
}

/// Replaces products with constants by sums of a number and its multiple.
pub fn by_constants(code: &mut Code) -> bool {
    let needed = flags_needed(code);
    let mut changed = false;
    for (at, needed) in needed.iter().enumerate() {
        let body = std::mem::take(&mut code.blocks[at].ins);
        let mut out = Vec::with_capacity(body.len());
        for (place, mut ins) in body.into_iter().enumerate() {
            let found = match (ins.op, ins.bits, ins.args) {
                (Op::Mul, 64, [Arg::Val(val), Arg::Imm(by), Arg::None]) if !needed[place] => {
                    parts(by).map(|parts| (val, parts))
                }
                _ => None,
            };
            let Some((val, (scale, shift))) = found else {
                out.push(ins);
                continue;
            };
            let sum = Arg::Mem(Mem {
                base: Base::Val(val),
                index: val,
                scale,
                disp: 0,
            });
            if shift == 0 {
                ins.op = Op::Lea;
                ins.args = [sum, Arg::None, Arg::None];
            } else {
                let odd = code.fresh(Class::Gpr);
                out.push(Ins::new(Op::Lea, 64, odd, [sum, Arg::None, Arg::None]));
                ins.op = Op::Shift("shl");
                ins.args = [Arg::Val(odd), Arg::Imm(shift), Arg::None];
            }
            out.push(ins);
            changed = true;
        }
        code.blocks[at].ins = out;
    }
    changed
}
