//! Unwind rows that follow the control flow of a function. The assembler derives
//! them in the order of the instructions, which loses the frame after a return
//! that other code comes behind.

use super::super::translate::flags::successors;
use asma::arch::x86_64::encode::encode_inst;
use asma::ir::{
    AssembledModule, CfiOp, DataItem, Function, FunctionItem, Instruction, Module, Operand, Reg,
    RegClass, SectionKind,
};
use std::collections::HashMap;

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
                let target = label.and_then(|name| labels.get(name).copied());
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

/// Bytes that an item takes at an offset of the function's code.
fn length(item: &FunctionItem, at: usize, code: &[u8]) -> Option<usize> {
    let padding = |align: u64| at.next_multiple_of(align.max(1) as usize) - at;
    Some(match item {
        FunctionItem::Label { .. } => 0,
        FunctionItem::Align { bytes, .. } => padding(*bytes),
        FunctionItem::Data(data) => match data {
            DataItem::Label { .. } => 0,
            DataItem::Align(align) => padding(*align),
            DataItem::Bytes(bytes) => bytes.len(),
            DataItem::U8(_) => 1,
            DataItem::U16(_) => 2,
            DataItem::U32(_) => 4,
            DataItem::U64(_) => 8,
            DataItem::Zero(count) => *count,
            DataItem::Ascii(text) => text.len(),
        },
        FunctionItem::Inst(inst) => {
            let is_jump = inst.mnemonic.starts_with('j')
                && matches!(inst.operands.first(), Some(Operand::Label(_)));
            match code.get(at)? {
                0x70..=0x7f | 0xeb if is_jump => 2,
                0xe9 if is_jump => 5,
                0x0f if is_jump => 6,
                _ => encode_inst(inst, true, &HashMap::new()).ok()?.bytes.len(),
            }
        }
    })
}

fn flow_ops(function: &Function, code: &[u8]) -> Option<Vec<CfiOp>> {
    let rows = rows(&function.items)?;
    let mut ops = Vec::new();
    let mut now = ENTRY;
    let mut at = 0;
    for (item, row) in function.items.iter().zip(&rows) {
        if let Some(row) = row {
            now.change_to(row, at as u32, &mut ops);
            now = *row;
        }
        at += length(item, at, code)?;
    }
    (at == code.len()).then_some(ops)
}

/// Sets the unwind rows of the functions that go on after a return or a jump.
pub fn follow_flow(module: &Module, assembled: &mut AssembledModule) {
    for (section, assembled) in module.sections.iter().zip(&mut assembled.sections) {
        if section.kind != SectionKind::Text {
            continue;
        }
        let mut unwinds = assembled.unwinds.iter_mut();
        let first = assembled.symbols.len() - section.functions.len();
        for (function, symbol) in section.functions.iter().zip(&assembled.symbols[first..]) {
            if symbol.size == 0 {
                continue;
            }
            let Some(unwind) = unwinds.next() else {
                break;
            };
            let start = symbol.offset as usize;
            let code = &assembled.bytes[start..start + symbol.size as usize];
            if let Some(ops) = flow_ops(function, code) {
                unwind.ops = ops;
            }
        }
    }
}
