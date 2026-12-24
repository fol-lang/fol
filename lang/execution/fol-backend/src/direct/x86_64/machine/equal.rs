//! Uses what a comparison tells about a value behind it.

use super::code::{Arg, Code, Cond, Ins, Op, Term, Val, NO_VAL};
use super::ssa::Order;

/// Whether the lowest `bits` are all that can be set in what an instruction
/// makes.
fn fits(ins: &Ins, bits: u16) -> bool {
    match ins.op {
        Op::Zext => ins.from <= bits,
        Op::Mov => ins.bits == 32 && bits >= 32,
        Op::Alu(_) | Op::Not | Op::Neg | Op::Shift(_) | Op::Mul => ins.bits == 32 && bits >= 32,
        _ => false,
    }
}

/// The value and the constant that are equal on a way out of a block, and
/// that way.
fn equal_way(code: &Code, at: u32, narrow: &[u16]) -> Option<(Val, i64, u32)> {
    let block = &code.blocks[at as usize];
    let Term::Branch(Cond(cond @ (4 | 5)), then, other) = block.term else {
        return None;
    };
    let test = block.ins.iter().rev().find(|ins| ins.sets_flags())?;
    let (val, imm) = match (test.op, test.args) {
        (Op::Cmp, [Arg::Val(val), Arg::Imm(imm), _]) => (val, imm),
        (Op::Test, [Arg::Val(val), Arg::Val(same), _]) if val == same => (val, 0),
        _ => return None,
    };
    let way = if cond == 4 { then } else { other };
    let narrow = narrow.get(val as usize).copied().unwrap_or(u16::MAX);
    let whole = test.bits == 64 || narrow <= test.bits && imm >= 0;
    let is_known = whole && then != other && code.blocks[way as usize].preds[..] == [at];
    is_known.then_some((val, imm, way))
}

/// Replaces values by the constants that they were found equal to.
pub fn settle(code: &mut Code) -> bool {
    let order = Order::new(code);
    let mut narrow = vec![u16::MAX; code.values()];
    let mut users: Vec<Vec<u32>> = vec![Vec::new(); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            if ins.def != NO_VAL {
                let widths = [8, 16, 32].into_iter();
                narrow[ins.def as usize] = widths
                    .into_iter()
                    .find(|&bits| fits(ins, bits))
                    .unwrap_or(u16::MAX);
            }
            ins.each_use(|val| {
                if val != NO_VAL && users[val as usize].last() != Some(&(at as u32)) {
                    users[val as usize].push(at as u32);
                }
            });
        }
    }
    let mut changed = false;
    for &at in &order.blocks {
        let Some((val, imm, way)) = equal_way(code, at, &narrow) else {
            continue;
        };
        if val as usize >= users.len() {
            continue;
        }
        let class = code.class(val);
        let mut known = NO_VAL;
        for user in users[val as usize].clone() {
            let preds = code.blocks[user as usize].preds.clone();
            let inside = order.dominates(way, user);
            for index in 0..code.blocks[user as usize].ins.len() {
                let ins = &code.blocks[user as usize].ins[index];
                let is_phi = ins.op == Op::Phi;
                let mut hit = false;
                if let (true, Some(fixed)) = (is_phi, &ins.fixed) {
                    hit = fixed.uses.iter().any(|&(input, used)| {
                        used == val && order.dominates(way, preds[input as usize])
                    });
                } else if inside {
                    ins.each_use(|used| hit |= used == val);
                }
                if !hit {
                    continue;
                }
                if known == NO_VAL {
                    known = code.fresh(class);
                }
                let ins = &mut code.blocks[user as usize].ins[index];
                if let (true, Some(fixed)) = (is_phi, &mut ins.fixed) {
                    for (input, used) in &mut fixed.uses {
                        if *used == val && order.dominates(way, preds[*input as usize]) {
                            *used = known;
                        }
                    }
                } else {
                    ins.each_use_mut(|used| {
                        if *used == val {
                            *used = known;
                        }
                    });
                }
            }
        }
        if known != NO_VAL {
            let body = &mut code.blocks[way as usize].ins;
            let first = body.iter().take_while(|ins| ins.op == Op::Phi).count();
            let args = [Arg::Imm(imm), Arg::None, Arg::None];
            body.insert(first, Ins::new(Op::Mov, 64, known, args));
            changed = true;
        }
    }
    changed
}
