//! Reads values from the registers they were copied from, and drops the copies
//! that nothing reads then.

use super::super::emit::RSP;
use super::alloc::NO_REG;
use super::code::{Arg, Base, Class, Code, Ins, Op, Val, NO_VAL};
use super::encode::registers_in;
use super::ssa::Order;

const REGISTERS: usize = 32;

/// The register that each register was copied from, if both hold the same.
type Origins = [u8; REGISTERS];

/// The registers of a whole copy: to and from.
fn copied(ins: &Ins, homes: &[u8]) -> Option<(u8, u8)> {
    let (Op::Mov, Arg::Val(from)) = (ins.op, ins.args[0]) else {
        return None;
    };
    let (to, from) = (homes[ins.def as usize], homes[from as usize]);
    (ins.bits >= 64 && to != NO_REG && from != NO_REG).then_some((to, from))
}

/// Follows the copies past an instruction.
fn pass(origins: &mut Origins, ins: &Ins, homes: &[u8]) {
    let copy = copied(ins, homes).map(|(to, from)| match origins[from as usize] {
        NO_REG => (to, from),
        first => (to, first),
    });
    if copy.is_some_and(|(to, from)| to == from) {
        return;
    }
    let mut set = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
    ins.each_def(|val| {
        if homes[val as usize] != NO_REG {
            set |= 1 << homes[val as usize];
        }
    });
    for (reg, origin) in origins.iter_mut().enumerate() {
        if set >> reg & 1 != 0 || (*origin != NO_REG && set >> *origin & 1 != 0) {
            *origin = NO_REG;
        }
    }
    if let Some((to, from)) = copy {
        origins[to as usize] = from;
    }
}

pub fn forward(code: &mut Code, homes: &mut Vec<u8>) {
    let order = Order::new(code);
    let before = origins_before(code, homes, &order);
    for &block in &order.blocks {
        let Some(mut origins) = before[block as usize] else {
            continue;
        };
        let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
        for ins in &mut body {
            let old = ins.clone();
            read_origins(code, homes, &origins, ins);
            pass(&mut origins, &old, homes);
        }
        code.blocks[block as usize].ins = body;
    }
    drop_unread(code, homes);
}

/// Finds out which copies hold at the start of each block, whichever way leads
/// there.
fn origins_before(code: &Code, homes: &[u8], order: &Order) -> Vec<Option<Origins>> {
    let mut before: Vec<Option<Origins>> = vec![None; code.blocks.len()];
    let mut after = before.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for &block in &order.blocks {
            let body = &code.blocks[block as usize];
            let ways = body.preds.iter().filter_map(|&pred| after[pred as usize]);
            let start = match body.preds.is_empty() {
                true => Some([NO_REG; REGISTERS]),
                false => ways.reduce(|mut one, two| {
                    for (origin, other) in one.iter_mut().zip(two) {
                        if *origin != other {
                            *origin = NO_REG;
                        }
                    }
                    one
                }),
            };
            let Some(mut origins) = start else { continue };
            if before[block as usize] == start {
                continue;
            }
            before[block as usize] = start;
            for ins in &body.ins {
                pass(&mut origins, ins, homes);
            }
            changed |= after[block as usize] != Some(origins);
            after[block as usize] = Some(origins);
        }
    }
    before
}

/// Lets an instruction read the first register of each copy, where its operand
/// can be in any register.
fn read_origins(code: &mut Code, homes: &mut Vec<u8>, origins: &Origins, ins: &mut Ins) {
    if matches!(ins.op, Op::Call | Op::Pick | Op::Table | Op::Wide(_)) {
        return;
    }
    let first = usize::from(ins.is_tied());
    let last = if matches!(ins.op, Op::Shift(_)) { 1 } else { 3 };
    let mut change = |val: &mut Val| {
        if *val == NO_VAL || homes[*val as usize] == NO_REG {
            return;
        }
        let origin = origins[homes[*val as usize] as usize];
        if origin == NO_REG || origin == RSP {
            return;
        }
        let class = if usize::from(origin) < REGISTERS / 2 {
            Class::Gpr
        } else {
            Class::Xmm
        };
        *val = code.fresh(class);
        homes.resize(*val as usize + 1, NO_REG);
        homes[*val as usize] = origin;
    };
    for (at, arg) in ins.args.iter_mut().enumerate() {
        match arg {
            Arg::Val(val) if (first..last).contains(&at) => change(val),
            Arg::Mem(mem) => {
                if let Base::Val(val) = &mut mem.base {
                    change(val);
                }
                change(&mut mem.index);
            }
            _ => {}
        }
    }
}

fn drop_unread(code: &mut Code, homes: &[u8]) {
    let live = registers_in(code, homes);
    for block in &mut code.blocks {
        let mut now = block
            .term
            .targets()
            .fold(0, |all, to| all | live[to as usize]);
        for ins in block.ins.iter_mut().rev() {
            if copied(ins, homes).is_some_and(|(to, from)| to == from || now >> to & 1 == 0) {
                *ins = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
                continue;
            }
            now &= !ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
            ins.each_def(|val| {
                if homes[val as usize] != NO_REG {
                    now &= !(1 << homes[val as usize]);
                }
            });
            ins.each_use(|val| {
                if homes[val as usize] != NO_REG {
                    now |= 1 << homes[val as usize];
                }
            });
        }
        block.ins.retain(|ins| ins.op != Op::Nop);
    }
}
