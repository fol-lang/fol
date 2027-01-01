//! Unwind rows that follow the control flow of a function. The assembler derives
//! them in the order of the instructions, which loses the frame after a return
//! that other code comes behind.

use super::super::translate::flags::successors;
use super::encode::encode;
use asma::diag::AsmaError;
use asma::ir::{
    AssembledFunction, CfiOp, Function, FunctionItem, Instruction, Operand, Reg, RegClass,
};
use fol_types::tables::HashMap;

const RBP: u8 = 5;
/// Registers that a function saves, with their DWARF numbers.
const SAVED: [(u8, u8); 6] = [(3, 3), (5, 6), (12, 12), (13, 13), (14, 14), (15, 15)];
const DWARF_RBP: u8 = 6;
const DWARF_RSP: u8 = 7;

/// Where the frame starts and which registers lie in it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Row {
    /// Bytes from the base to the caller's frame.
    size: u64,
    /// Whether the base is rbp and not rsp.
    by_rbp: bool,
    /// Bytes from each saved register to the caller's frame, or zero.
    saved: [u64; SAVED.len()],
}

const ENTRY: Row = Row {
    size: 8,
    by_rbp: false,
    saved: [0; SAVED.len()],
};

fn slot(reg: &Reg) -> Option<usize> {
    SAVED.iter().position(|(id, _)| *id == reg.id)
}

fn is_wide(reg: &Reg) -> bool {
    reg.class == RegClass::Gpr && reg.width == 64
}

fn after(inst: &Instruction, before: Row) -> Row {
    let mut row = before;
    match (inst.mnemonic.as_str(), inst.operands.as_slice()) {
        ("push", [Operand::Reg(reg)]) if is_wide(reg) && !row.by_rbp => {
            row.size += 8;
            if let Some(slot) = slot(reg).filter(|&slot| row.saved[slot] == 0) {
                row.saved[slot] = row.size;
            }
        }
        ("pop", [Operand::Reg(reg)]) if is_wide(reg) && row.by_rbp => {
            if reg.id == RBP {
                row.leave();
            }
        }
        ("pop", [Operand::Reg(reg)]) if is_wide(reg) && row.size >= 16 => {
            if let Some(slot) = slot(reg).filter(|&slot| row.saved[slot] == row.size) {
                row.saved[slot] = 0;
            }
            row.size -= 8;
        }
        ("mov", [Operand::Reg(to), Operand::Reg(from)])
            if is_wide(to) && to.id == RBP && is_wide(from) && from.is_sp =>
        {
            row.by_rbp = true;
        }
        ("sub", [Operand::Reg(reg), Operand::Imm(by)]) if reg.is_sp && *by > 0 && !row.by_rbp => {
            row.size += *by as u64;
        }
        ("add", [Operand::Reg(reg), Operand::Imm(by)])
            if reg.is_sp && *by > 0 && !row.by_rbp && row.size >= 8 + *by as u64 =>
        {
            row.size -= *by as u64;
        }
        ("leave", []) if row.by_rbp => row.leave(),
        _ => {}
    }
    row
}

impl Row {
    fn leave(&mut self) {
        self.by_rbp = false;
        self.size = 8;
        self.saved = ENTRY.saved;
    }

    /// Adds the instructions that turn this row into the next one.
    fn change_to(&self, next: &Row, offset: u32, ops: &mut Vec<CfiOp>) {
        if (self.size, self.by_rbp) != (next.size, next.by_rbp) {
            ops.push(CfiOp::DefCfa {
                offset,
                reg: if next.by_rbp { DWARF_RBP } else { DWARF_RSP },
                cfa_offset: next.size,
            });
        }
        for (slot, (_, reg)) in SAVED.iter().enumerate() {
            match next.saved[slot] {
                at if at == self.saved[slot] => {}
                0 => ops.push(CfiOp::Restore { offset, reg: *reg }),
                at => ops.push(CfiOp::RegOffset {
                    offset,
                    reg: *reg,
                    cfa_rel: -(at as i64),
                }),
            }
        }
    }
}

/// The row before each item, where control can reach it, or none if every row
/// follows from the item before.
fn rows(items: &[FunctionItem]) -> Option<Vec<Option<Row>>> {
    let mut instructions = items.iter().filter_map(|item| match item {
        FunctionItem::Inst(inst) => Some(inst),
        _ => None,
    });
    let is_plain = instructions.by_ref().all(|inst| successors(inst).1);
    if is_plain || instructions.next().is_none() {
        return None;
    }

    let labels: HashMap<&str, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            FunctionItem::Label { name, .. } => Some((name.as_str(), index)),
            _ => None,
        })
        .collect();
    let mut known = vec![None; items.len() + 1];
    known[0] = Some(ENTRY);
    let mut pending = vec![0];
    while let Some(index) = pending.pop() {
        let (Some(item), Some(before)) = (items.get(index), known[index]) else {
            continue;
        };
        let (row, target, falls) = match item {
            FunctionItem::Inst(inst) => {
                let (label, falls) = successors(inst);
                let target = label.first().and_then(|name| labels.get(*name).copied());
                (after(inst, before), target, falls)
            }
            _ => (before, None, true),
        };
        for next in target.into_iter().chain(falls.then_some(index + 1)) {
            if known[next].is_none() {
                known[next] = Some(row);
                pending.push(next);
            }
        }
    }
    Some(known)
}

/// Assembles a function that goes on after a return or a jump, with unwind rows
/// that follow its control flow, or returns none for any other function.
pub fn assemble(function: &Function) -> Result<Option<AssembledFunction>, AsmaError> {
    let Some(rows) = rows(&function.items) else {
        return Ok(None);
    };
    let Some(code) = encode(function)? else {
        return Ok(None);
    };
    let mut cfi_ops = Vec::new();
    let mut now = ENTRY;
    for (row, at) in rows.iter().zip(&code.starts).take(function.items.len()) {
        if let Some(row) = row {
            now.change_to(row, *at as u32, &mut cfi_ops);
            now = *row;
        }
    }
    Ok(Some(AssembledFunction {
        name: function.name.clone(),
        export: function.export,
        arch: function.arch,
        bytes: code.bytes,
        relocations: code.relocations,
        cfi_ops,
    }))
}
