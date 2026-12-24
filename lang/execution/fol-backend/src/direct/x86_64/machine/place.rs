//! Places the jumps of loops where the processor keeps their instructions in
//! decoded form.

use super::super::emit::{inst1, label_item};
use super::code::{Code, Op};
use super::ssa::Loop;
use asma::ir::{DataItem, FunctionItem, Operand};
use std::ops::Range;

/// The distance of the borders that a jump must not cross or end at.
const WAY: usize = 32;

#[derive(Clone, Copy, PartialEq)]
pub enum Hot {
    No,
    /// The first block of a loop in the code.
    Start,
    Yes,
}

pub fn border() -> FunctionItem {
    FunctionItem::Align {
        bytes: WAY as u64,
        span: None,
    }
}

/// The blocks of short loops without others inside that usually run in each
/// round.
pub fn hot_loops(code: &Code, order: &[u32], loops: &[Loop], often: &[f32]) -> Vec<Hot> {
    const MOST: usize = 100;
    let mut place = vec![usize::MAX; code.blocks.len()];
    for (at, &block) in order.iter().enumerate() {
        place[block as usize] = at;
    }
    let mut hot = vec![Hot::No; code.blocks.len()];
    for found in loops {
        let is_inside = |other: &Loop| {
            other.blocks.len() < found.blocks.len()
                && other
                    .blocks
                    .iter()
                    .all(|block| found.blocks.contains(block))
        };
        if loops.iter().any(is_inside) {
            continue;
        }
        let most = found.blocks.iter().map(|&block| often[block as usize]);
        let most = most.fold(0.0, f32::max);
        let usual = found.blocks.iter().copied().filter(|&block| {
            place[block as usize] != usize::MAX && often[block as usize] > most * 0.1
        });
        let usual: Vec<u32> = usual.collect();
        let body = usual
            .iter()
            .flat_map(|&block| &code.blocks[block as usize].ins);
        let size = body.clone().count() + usual.len();
        if size > MOST || body.clone().any(|ins| ins.op == Op::Call) {
            continue;
        }
        let first = usual.iter().min_by_key(|&&block| place[block as usize]);
        for &block in &usual {
            let new = if Some(&block) == first {
                Hot::Start
            } else {
                Hot::Yes
            };
            if hot[block as usize] != Hot::Start {
                hot[block as usize] = new;
            }
        }
    }
    hot
}

/// Finds out where labels lie, by jumps to them that are put behind the
/// routine for that.
pub fn offsets<'a>(
    mut items: Vec<FunctionItem>,
    labels: impl Iterator<Item = &'a String>,
) -> Result<(Vec<FunctionItem>, Vec<i64>), String> {
    const MARK: [u8; 16] = *b"\x0ftable\xffof\xffjumps\x0f";
    let count = items.len();
    items.push(FunctionItem::Data(DataItem::Bytes(MARK.to_vec())));
    items.extend(labels.map(|label| inst1("jmp", Operand::Label(label.clone()))));
    let jumps = items.len() - count - 1;
    let trial = super::super::make_asma_function("trial".to_string(), false, items);
    let bytes = asma::arch::assemble_function(&trial)
        .map_err(|error| error.to_string())?
        .bytes;
    let mark = bytes.windows(MARK.len()).rposition(|part| part == MARK);
    let mut at = mark.ok_or("no mark behind the routine")? + MARK.len();
    let mut places = Vec::with_capacity(jumps);
    for _ in 0..jumps {
        let (size, by) = match bytes.get(at..) {
            Some([0xeb, by, ..]) => (2, i64::from(*by as i8)),
            Some([0xe9, a, b, c, d, ..]) => (5, i64::from(i32::from_le_bytes([*a, *b, *c, *d]))),
            _ => return Err("no jump behind the routine".to_string()),
        };
        at += size;
        places.push(at as i64 + by);
    }
    let mut items = trial.items;
    items.truncate(count);
    Ok((items, places))
}

/// An instruction or more of the given length that do nothing.
fn filler(mut bytes: usize) -> FunctionItem {
    const LONGEST: usize = 9;
    const FILLERS: [&[u8]; LONGEST] = [
        &[0x90],
        &[0x66, 0x90],
        &[0x0f, 0x1f, 0x00],
        &[0x0f, 0x1f, 0x40, 0x00],
        &[0x0f, 0x1f, 0x44, 0x00, 0x00],
        &[0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00],
        &[0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00],
        &[0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0x66, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
    ];
    let mut all = Vec::with_capacity(bytes);
    while bytes > 0 {
        let size = bytes.min(LONGEST);
        all.extend_from_slice(FILLERS[size - 1]);
        bytes -= size;
    }
    FunctionItem::Data(DataItem::Bytes(all))
}

/// Whether an instruction means the same with a segment in front of it that
/// the processor passes over, and has room for some.
fn stretches(item: &FunctionItem) -> bool {
    const NAMES: [&str; 28] = [
        "mov", "movzx", "movsx", "movsxd", "lea", "add", "sub", "and", "or", "xor", "imul", "cmp",
        "test", "shl", "shr", "sar", "inc", "dec", "neg", "not", "movsd", "movss", "addsd",
        "subsd", "mulsd", "divsd", "movaps", "movups",
    ];
    let FunctionItem::Inst(inst) = item else {
        return false;
    };
    let is_imm = |operand: &Operand| matches!(operand, Operand::Imm(_));
    let has_imm = inst.operands.iter().any(is_imm);
    let fits = inst.operands.iter().all(|operand| match operand {
        Operand::Reg(_) | Operand::Imm(_) => true,
        Operand::Mem(mem) => !has_imm && mem.symbol.is_none() && !mem.rip_relative,
        _ => false,
    });
    fits && !inst.lock && inst.raw_bytes.is_empty() && NAMES.contains(&inst.mnemonic.as_str())
}

/// Fills up the bytes before an item. The instructions that run right before
/// it take as many as they can.
fn stretch(
    items: &[FunctionItem],
    before: usize,
    mut bytes: usize,
    fill: &mut Vec<(usize, FunctionItem)>,
) {
    const PASSED_OVER: u8 = 0x2e;
    const MOST: usize = 5;
    let run = items[..before].iter().rposition(|item| !stretches(item));
    let first = run.map_or(0, |at| at + 1);
    let mut longer = Vec::new();
    for at in (first..before).rev() {
        let size = bytes.min(MOST);
        if size == 0 {
            break;
        }
        let prefix = DataItem::Bytes(vec![PASSED_OVER; size]);
        longer.push((at, FunctionItem::Data(prefix)));
        bytes -= size;
    }
    fill.extend(longer.into_iter().rev());
    if bytes > 0 {
        fill.push((before, filler(bytes)));
    }
}

/// Whether the processor may join the instruction with a jump after it.
fn joins(item: &FunctionItem) -> bool {
    let FunctionItem::Inst(inst) = item else {
        return false;
    };
    let name = inst.mnemonic.as_str();
    matches!(name, "cmp" | "test" | "add" | "sub" | "and" | "inc" | "dec")
}

fn is_jump(item: &FunctionItem) -> bool {
    matches!(item, FunctionItem::Inst(inst) if inst.mnemonic.starts_with('j'))
}

/// Keeps the jumps in the given parts of a routine off the borders. Tells
/// before which of the old items something was put.
pub fn spread_jumps(
    items: Vec<FunctionItem>,
    parts: &[Range<usize>],
) -> Result<(Vec<FunctionItem>, Vec<usize>), String> {
    // The items whose start and end matter: jumps and what fills up to borders.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for at in parts.iter().cloned().flatten() {
        if is_jump(&items[at]) {
            let joined = at > 0 && joins(&items[at - 1]);
            spans.push((at - usize::from(joined), at + 1));
        }
    }
    if spans.is_empty() {
        return Ok((items, Vec::new()));
    }
    let borders = items.iter().enumerate();
    let borders = borders.filter(|(_, item)| matches!(item, FunctionItem::Align { .. }));
    spans.extend(borders.map(|(at, _)| (at, at + 1)));
    spans.sort_unstable();
    let labels: Vec<String> = (0..2 * spans.len())
        .map(|at| format!(".Lplace_{at}"))
        .collect();
    let mut marked = Vec::with_capacity(items.len() + labels.len());
    let mut open = 0;
    let mut close = 0;
    for (at, item) in items.iter().enumerate() {
        while close < open && spans[close].1 <= at {
            marked.push(label_item(labels[2 * close + 1].clone()));
            close += 1;
        }
        while open < spans.len() && spans[open].0 == at {
            marked.push(label_item(labels[2 * open].clone()));
            open += 1;
        }
        marked.push(item.clone());
    }
    for at in close..open {
        marked.push(label_item(labels[2 * at + 1].clone()));
    }
    let (_, places) = offsets(marked, labels.iter())?;
    let mut fill: Vec<(usize, FunctionItem)> = Vec::new();
    let mut shift = 0;
    for (at, &(first, _)) in spans.iter().enumerate() {
        let (start, end) = (places[2 * at] as usize, places[2 * at + 1] as usize);
        let now = start + shift;
        if let FunctionItem::Align { bytes, .. } = &items[first] {
            let next = now.next_multiple_of(*bytes as usize);
            if next > now {
                fill.push((first, filler(next - now)));
            }
            shift = next - end;
            continue;
        }
        if now / WAY != (end + shift) / WAY {
            let room = WAY - now % WAY;
            stretch(&items, first, room, &mut fill);
            shift += room;
        }
    }
    let mut out = Vec::with_capacity(items.len() + fill.len());
    let mut fill = fill.into_iter().peekable();
    let mut moved = Vec::new();
    for (at, item) in items.into_iter().enumerate() {
        if let Some((_, filler)) = fill.next_if(|(place, _)| *place == at) {
            out.push(filler);
            moved.push(at);
        }
        out.push(item);
    }
    Ok((out, moved))
}
