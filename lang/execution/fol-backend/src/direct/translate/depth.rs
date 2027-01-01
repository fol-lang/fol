//! The stack depth at every item of a function.

use super::flags::successors;
use asma::ir::{FunctionItem, Instruction, Operand};
use fol_types::tables::HashMap;

const RSP: u8 = 4;
const RBP: u8 = 5;

/// Bytes below the return address of rsp and, while it points to the stack, rbp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depths {
    pub rsp: Option<i64>,
    pub rbp: Option<i64>,
}

fn is_reg(operand: &Operand, id: u8) -> bool {
    matches!(operand, Operand::Reg(reg) if reg.id == id && !super::aarch64::is_xmm(operand))
}

fn after(inst: &Instruction, before: Depths) -> Depths {
    let Depths { rsp, rbp } = before;
    let ops = &inst.operands;
    let moved = |by: i64| rsp.map(|depth| depth + by);
    match (inst.mnemonic.as_str(), ops.as_slice()) {
        ("push", _) => Depths { rsp: moved(8), rbp },
        ("pop", [target]) => Depths {
            rsp: moved(-8).filter(|_| !is_reg(target, RSP)),
            rbp: rbp.filter(|_| !is_reg(target, RBP)),
        },
        ("leave", _) => Depths {
            rsp: rbp.map(|depth| depth - 8),
            rbp: None,
        },
        ("cmp" | "test", _) => before,
        ("sub", [target, Operand::Imm(by)]) if is_reg(target, RSP) => Depths {
            rsp: moved(*by),
            rbp,
        },
        ("add", [target, Operand::Imm(by)]) if is_reg(target, RSP) => Depths {
            rsp: moved(-*by),
            rbp,
        },
        ("mov", [target, source]) if is_reg(target, RSP) => Depths {
            rsp: rbp.filter(|_| is_reg(source, RBP)),
            rbp,
        },
        ("mov", [target, source]) if is_reg(target, RBP) => Depths {
            rsp,
            rbp: rsp.filter(|_| is_reg(source, RSP)),
        },
        ("lea", [target, Operand::Mem(mem)]) if is_reg(target, RSP) => {
            let base = match &mem.base {
                Some(base) if mem.index.is_none() && base.id == RSP => rsp,
                Some(base) if mem.index.is_none() && base.id == RBP => rbp,
                _ => None,
            };
            Depths {
                rsp: base.map(|depth| depth - mem.disp),
                rbp,
            }
        }
        (_, [target, ..]) if is_reg(target, RSP) => Depths { rsp: None, rbp },
        (_, [target, ..]) if is_reg(target, RBP) => Depths { rsp, rbp: None },
        _ => before,
    }
}

/// The bytes between rsp and the return address before each item, where they are
/// the same on every way there.
pub fn frames(items: &[FunctionItem]) -> Vec<Option<Depths>> {
    let labels: HashMap<&str, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            FunctionItem::Label { name, .. } => Some((name.as_str(), index)),
            _ => None,
        })
        .collect();
    let mut known: Vec<Option<Depths>> = vec![None; items.len() + 1];
    known[0] = Some(Depths {
        rsp: Some(0),
        rbp: None,
    });
    let mut pending = vec![0_usize];
    while let Some(index) = pending.pop() {
        let (Some(item), Some(before)) = (items.get(index), known[index]) else {
            continue;
        };
        let (after, ways, falls) = match item {
            FunctionItem::Inst(inst) => {
                let (ways, falls) = successors(inst);
                let ways = ways.iter().filter_map(|name| labels.get(name).copied());
                (after(inst, before), ways.collect(), falls)
            }
            _ => (before, Vec::new(), true),
        };
        for next in ways.into_iter().chain(falls.then_some(index + 1)) {
            let joined = match known[next] {
                None => after,
                Some(other) => Depths {
                    rsp: other.rsp.filter(|_| other.rsp == after.rsp),
                    rbp: other.rbp.filter(|_| other.rbp == after.rbp),
                },
            };
            if known[next] != Some(joined) {
                known[next] = Some(joined);
                pending.push(next);
            }
        }
    }
    known.truncate(items.len());
    known
}

/// The same for rsp alone.
pub fn depths(items: &[FunctionItem]) -> Vec<Option<i64>> {
    let frames = frames(items).into_iter();
    frames.map(|depths| depths?.rsp).collect()
}
