//! Reads values from the registers that still hold them instead of the frame.

use super::alloc::NO_REG;
use super::code::{Arg, Base, Class, Code, Ins, Op, Val};
use super::ssa::Order;

const REGISTERS: usize = 32;
const NOTHING: u32 = u32::MAX;

/// The slot whose value each register holds.
type Held = [u32; REGISTERS];

/// The slots for values that got no register: every object from the first on.
struct Slots {
    first: u32,
    bits: Vec<u16>,
}

impl Slots {
    /// The slot that an operand of an instruction reaches into.
    fn at(&self, arg: Arg) -> Option<u32> {
        match arg {
            Arg::Mem(mem) => match mem.base {
                Base::Object(object) if object >= self.first => Some(object),
                _ => None,
            },
            _ => None,
        }
    }

    fn bits(&self, slot: u32) -> u16 {
        self.bits[(slot - self.first) as usize]
    }

    /// Follows what the registers hold past an instruction.
    fn pass(&self, held: &mut Held, ins: &Ins, homes: &[u8]) {
        let home = |val: Val| homes[val as usize];
        let taken = match (ins.op, ins.args[0]) {
            (Op::Mov, Arg::Val(from)) if home(from) != NO_REG => {
                let slot = held[home(from) as usize];
                (slot != NOTHING && ins.bits >= self.bits(slot)).then_some(slot)
            }
            (Op::Mov, arg) => self.at(arg).filter(|&slot| ins.bits == self.bits(slot)),
            _ => None,
        };
        if let Some(fixed) = &ins.fixed {
            for (reg, slot) in held.iter_mut().enumerate() {
                let set = fixed.defs.iter().any(|def| usize::from(def.0) == reg);
                if set || fixed.clobbers >> reg & 1 != 0 {
                    *slot = NOTHING;
                }
            }
        }
        ins.each_def(|val| {
            if home(val) != NO_REG {
                held[home(val) as usize] = taken.unwrap_or(NOTHING);
            }
        });
        if !matches!(ins.op, Op::Store | Op::AluMem(_)) {
            return;
        }
        let Some(slot) = self.at(ins.args[0]) else {
            return;
        };
        let stored = match ins.args[1] {
            Arg::Val(val) if ins.op == Op::Store && ins.bits == self.bits(slot) => home(val),
            _ => NO_REG,
        };
        for (reg, known) in held.iter_mut().enumerate() {
            if reg == usize::from(stored) {
                *known = slot;
            } else if *known == slot {
                *known = NOTHING;
            }
        }
    }
}

/// Uses registers instead of the slots from the first one on where both hold
/// the same.
pub fn recall(code: &mut Code, homes: &mut Vec<u8>, first: usize) {
    if code.objects.len() == first {
        return;
    }
    store_constants(code, first as u32);
    let slots = Slots {
        first: first as u32,
        bits: code.objects[first..]
            .iter()
            .map(|object| object.size as u16 * 8)
            .collect(),
    };
    let order = Order::new(code);
    let before = held_before(code, homes, &slots, &order);
    for &block in &order.blocks {
        let Some(mut held) = before[block as usize] else {
            continue;
        };
        let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
        for ins in &mut body {
            use_registers(code, homes, &slots, &held, ins);
            slots.pass(&mut held, ins, homes);
        }
        body.retain(|ins| ins.op != Op::Nop);
        code.blocks[block as usize].ins = body;
    }
}

/// Finds out what the registers hold at the start of each block, whichever way
/// leads there.
fn held_before(code: &Code, homes: &[u8], slots: &Slots, order: &Order) -> Vec<Option<Held>> {
    let mut before: Vec<Option<Held>> = vec![None; code.blocks.len()];
    let mut after = before.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for &block in &order.blocks {
            let body = &code.blocks[block as usize];
            let ways = body.preds.iter().filter_map(|&pred| after[pred as usize]);
            let start = match body.preds.is_empty() {
                true => Some([NOTHING; REGISTERS]),
                false => ways.reduce(|mut one, two| {
                    for (slot, other) in one.iter_mut().zip(two) {
                        if *slot != other {
                            *slot = NOTHING;
                        }
                    }
                    one
                }),
            };
            let Some(mut held) = start else { continue };
            if before[block as usize] == start {
                continue;
            }
            before[block as usize] = start;
            for ins in &body.ins {
                slots.pass(&mut held, ins, homes);
            }
            changed |= after[block as usize] != Some(held);
            after[block as usize] = Some(held);
        }
    }
    before
}

/// Replaces the slots that an instruction reads, and drops loads and stores
/// that change nothing.
fn use_registers(code: &mut Code, homes: &mut Vec<u8>, slots: &Slots, held: &Held, ins: &mut Ins) {
    let writes = matches!(ins.op, Op::Store | Op::AluMem(_));
    for at in 0..ins.args.len() {
        let Some(slot) = slots.at(ins.args[at]) else {
            continue;
        };
        if writes && at == 0 {
            let same = matches!(ins.args[1], Arg::Val(val)
                if homes[val as usize] != NO_REG && held[homes[val as usize] as usize] == slot);
            if same && ins.op == Op::Store && ins.bits == slots.bits(slot) {
                *ins = Ins::new(Op::Nop, 64, super::code::NO_VAL, [Arg::None; 3]);
                return;
            }
            continue;
        }
        let own = match ins.op {
            Op::Mov => homes[ins.def as usize],
            _ => NO_REG,
        };
        let whole = ins.memory_bits() == slots.bits(slot);
        if whole && own != NO_REG && held[own as usize] == slot {
            *ins = Ins::new(Op::Nop, 64, super::code::NO_VAL, [Arg::None; 3]);
            return;
        }
        let Some(reg) = held.iter().position(|&known| known == slot) else {
            continue;
        };
        let class = if reg < REGISTERS / 2 {
            Class::Gpr
        } else {
            Class::Xmm
        };
        let val = code.fresh(class);
        homes.resize(val as usize + 1, NO_REG);
        homes[val as usize] = reg as u8;
        ins.args[at] = Arg::Val(val);
    }
}

/// Writes constants to the slots without a register between.
fn store_constants(code: &mut Code, first: u32) {
    let mut uses = vec![0u32; code.values()];
    let mut sets = uses.clone();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| uses[val as usize] += 1);
        ins.each_def(|val| sets[val as usize] += 1);
    }
    for block in &mut code.blocks {
        for at in 1..block.ins.len() {
            let [set, store] = &mut block.ins[at - 1..=at] else {
                continue;
            };
            let (Op::Mov, Arg::Imm(imm)) = (set.op, set.args[0]) else {
                continue;
            };
            let whole = if set.bits == 32 {
                imm & 0xffff_ffff
            } else {
                imm
            };
            let on_slot = matches!(store.args[0], Arg::Mem(mem)
                if matches!(mem.base, Base::Object(object) if object >= first));
            let val = set.def;
            let alone = uses[val as usize] == 1 && sets[val as usize] == 1;
            let fits = set.bits >= 32 && i32::try_from(whole).is_ok();
            if store.op == Op::Store
                && store.bits == 64
                && store.args[1] == Arg::Val(val)
                && on_slot
                && alone
                && fits
            {
                store.args[1] = Arg::Imm(whole);
                set.op = Op::Nop;
                set.def = super::code::NO_VAL;
                set.args = [Arg::None; 3];
            }
        }
        block.ins.retain(|ins| ins.op != Op::Nop);
    }
}
