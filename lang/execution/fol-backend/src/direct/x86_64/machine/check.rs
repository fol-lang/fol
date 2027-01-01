//! Checks that no register is read after another value took it.

use super::super::emit::RSP;
use super::alloc::NO_REG;
use super::code::{Arg, Code, Ins, Op, Val, FIRST_VALUE, NO_VAL};
use super::ssa::Order;

const REGISTERS: usize = 32;
/// Larger routines are not checked.
const MOST_VALUES: usize = 20_000;

/// The values that each register holds. They are the same after copies.
type Holds = Vec<Vec<Val>>;

fn home(homes: &[u8], val: Val) -> usize {
    match homes.get(val as usize) {
        _ if val == NO_VAL => REGISTERS,
        Some(&NO_REG) | None => REGISTERS,
        Some(&reg) => usize::from(reg),
    }
}

/// Follows an instruction, and tells whether all that it reads was there.
fn step(holds: &mut Holds, ins: &Ins, homes: &[u8]) -> bool {
    let has = |holds: &Holds, val: Val| {
        let reg = home(homes, val);
        reg == REGISTERS || val == u32::from(RSP) || holds[reg].contains(&val)
    };
    let mut copy = None;
    let mut sound = true;
    match (ins.op, ins.args[0]) {
        (Op::Mov, Arg::Val(from)) if ins.bits >= 64 => {
            let held = has(holds, from) && home(homes, from) != REGISTERS;
            copy = Some(match held {
                true => holds[home(homes, from)].clone(),
                false => Vec::new(),
            });
        }
        _ => ins.each_use(|val| sound &= val == NO_VAL || has(holds, val)),
    }
    let mut lost = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
    while lost != 0 {
        holds[lost.trailing_zeros() as usize].clear();
        lost &= lost - 1;
    }
    ins.each_def(|val| {
        for held in holds.iter_mut() {
            held.retain(|&other| other != val);
        }
        let reg = home(homes, val);
        if reg != REGISTERS {
            holds[reg] = copy.clone().unwrap_or_default();
            holds[reg].retain(|&other| other != val);
            holds[reg].push(val);
        }
    });
    if let (Some(copy), true) = (&copy, ins.def != NO_VAL) {
        let reg = home(homes, ins.def);
        if copy.is_empty() && reg != REGISTERS {
            holds[reg].clear();
        }
    }
    sound
}

/// Whether every value is still in its register wherever it is read.
pub fn keeps_values(code: &Code, homes: &[u8]) -> bool {
    if code.values() > MOST_VALUES {
        return true;
    }
    let order = Order::new(code);
    let mut before: Vec<Option<Holds>> = vec![None; code.blocks.len()];
    let start = (0..FIRST_VALUE.min(REGISTERS as Val)).map(|reg| vec![reg]);
    before[0] = Some(start.collect());
    let mut changed = true;
    while changed {
        changed = false;
        for &block in &order.blocks {
            let Some(mut holds) = before[block as usize].clone() else {
                continue;
            };
            let body = &code.blocks[block as usize];
            for ins in &body.ins {
                step(&mut holds, ins, homes);
            }
            for to in body.term.targets() {
                let Some(old) = &mut before[to as usize] else {
                    before[to as usize] = Some(holds.clone());
                    changed = true;
                    continue;
                };
                for (old, new) in old.iter_mut().zip(&holds) {
                    let count = old.len();
                    old.retain(|val| new.contains(val));
                    changed |= old.len() != count;
                }
            }
        }
    }
    order.blocks.iter().all(|&block| {
        let Some(mut holds) = before[block as usize].clone() else {
            return true;
        };
        let body = &code.blocks[block as usize].ins;
        body.iter().all(|ins| step(&mut holds, ins, homes))
    })
}

#[cfg(test)]
mod tests {
    use super::super::code::{Aim, Alu, Block, Class, Term};
    use super::*;
    use fol_types::tables::HashMap;

    #[test]
    fn two_values_in_one_register_are_found() {
        let (one, two, sum) = (FIRST_VALUE, FIRST_VALUE + 1, FIRST_VALUE + 2);
        let set = |def, imm| Ins::new(Op::Mov, 64, def, [Arg::Imm(imm), Arg::None, Arg::None]);
        let both = [Arg::Val(one), Arg::Val(two), Arg::None];
        let code = Code {
            blocks: vec![Block {
                ins: vec![
                    set(one, 1),
                    set(two, 2),
                    Ins::new(Op::Alu(Alu::Add), 64, sum, both),
                ],
                term: Term::Return,
                preds: Vec::new(),
                depth: 0,
            }],
            lent: 0,
            records: 0,
            reaches: Vec::new(),
            returns_into: false,
            objects: Vec::new(),
            symbols: Vec::new(),
            inlines: HashMap::default(),
            classes: vec![Class::Gpr; 3],
            aim: Aim::Machine,
        };
        let homes = |last: [u8; 3]| -> Vec<u8> { (0..FIRST_VALUE as u8).chain(last).collect() };
        assert!(keeps_values(&code, &homes([1, 2, 1])));
        assert!(!keeps_values(&code, &homes([1, 1, 1])));
    }
}
