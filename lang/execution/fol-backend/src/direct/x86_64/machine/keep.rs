//! Keeps what loops only read from the frame in registers that they leave
//! alone.

use super::alloc::NO_REG;
use super::code::{Arg, Base, Class, Code, Ins, Mem, Op, Term, NO_VAL, RSP};
use super::encode::registers_in;
use super::ssa::{loops, Loop, Order};
use fol_types::tables::HashMap;

/// The general registers, except the one that leads to the frame.
const GENERAL: u32 = 0xffff & !(1 << RSP);

/// The registers that each block reads, sets or passes on.
fn registers(code: &Code, homes: &[u8]) -> Vec<u32> {
    let mut taken = registers_in(code, homes);
    for (block, taken) in code.blocks.iter().zip(&mut taken) {
        for ins in &block.ins {
            let mut add = |val: u32| {
                if homes[val as usize] != NO_REG {
                    *taken |= 1 << homes[val as usize];
                }
            };
            ins.each_use(&mut add);
            ins.each_def(&mut add);
            if let Some(fixed) = &ins.fixed {
                *taken |= fixed.clobbers;
                for &(reg, _) in fixed.uses.iter().chain(&fixed.defs) {
                    *taken |= 1u32.checked_shl(u32::from(reg)).unwrap_or(0);
                }
            }
        }
    }
    taken
}

/// How often a loop reads each place in the frame that it does not write.
fn reads(code: &Code, found: &Loop, often: &[f32], first: u32) -> Vec<(f32, u32)> {
    let mut reads: HashMap<u32, f32> = HashMap::default();
    let mut written = Vec::new();
    for &block in &found.blocks {
        for ins in &code.blocks[block as usize].ins {
            for (at, arg) in ins.args.iter().enumerate() {
                let Arg::Mem(mem) = arg else { continue };
                let slot = match mem.base {
                    Base::Object(slot) if slot >= first => slot,
                    _ => continue,
                };
                let writes = at == 0 && ins.writes_memory();
                if writes || code.objects[slot as usize].size != 8 {
                    written.push(slot);
                }
                *reads.entry(slot).or_default() += often[block as usize];
            }
        }
    }
    let mut reads: Vec<(f32, u32)> = reads.into_iter().map(|(slot, sum)| (sum, slot)).collect();
    reads.retain(|(_, slot)| !written.contains(slot));
    reads.sort_by(|one, two| two.0.total_cmp(&one.0).then(one.1.cmp(&two.1)));
    reads
}

/// Loads the places from the given one on before the loops that read them.
pub fn keep(code: &mut Code, homes: &mut Vec<u8>, often: &[f32], first: usize) {
    if code.objects.len() == first {
        return;
    }
    let order = Order::new(code);
    let loops = loops(code, &order);
    let mut taken = registers(code, homes);
    let used = taken.iter().fold(0, |all, regs| all | regs);
    let usable = GENERAL & (used | super::code::CALL_CLOBBERS);
    for found in &loops {
        let preds = &code.blocks[found.header as usize].preds;
        let outside = |pred: &&u32| !found.blocks.contains(*pred);
        let before: Vec<u32> = preds.iter().filter(outside).copied().collect();
        let mut busy = 0;
        for &block in &found.blocks {
            busy |= taken[block as usize];
        }
        let mut cost = 0.0;
        let mut plain = !before.is_empty();
        for &pred in &before {
            let term = code.blocks[pred as usize].term;
            plain &= matches!(term, Term::Jump(_) | Term::Branch(..));
            cost += often[pred as usize];
            busy |= taken[pred as usize];
            for to in term.targets() {
                busy |= taken[to as usize];
            }
        }
        if !plain {
            continue;
        }
        for (sum, slot) in reads(code, found, often, first as u32) {
            let free = usable & !busy;
            if free == 0 || sum <= cost * 1.5 {
                break;
            }
            let reg = free.trailing_zeros();
            busy |= 1 << reg;
            for &block in found.blocks.iter().chain(&before) {
                taken[block as usize] |= 1 << reg;
            }
            let from = Arg::Mem(Mem {
                base: Base::Object(slot),
                index: NO_VAL,
                scale: 1,
                disp: 0,
            });
            for &pred in &before {
                let val = code.fresh(Class::Gpr);
                homes.resize(val as usize + 1, NO_REG);
                homes[val as usize] = reg as u8;
                let load = Ins::new(Op::Mov, 64, val, [from, Arg::None, Arg::None]);
                code.blocks[pred as usize].ins.push(load);
            }
        }
    }
}
