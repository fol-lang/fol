//! Places the jumps of loops where the processor keeps their instructions in
//! decoded form.

use super::super::emit::{inst1, label_item};
use super::code::{Code, Op};
use super::ssa::Loop;
use asma::ir::{DataItem, FunctionItem, Module, Operand};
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

/// The bytes whose instructions the processor keeps together.
pub const WINDOW: u64 = 64;

pub fn border() -> FunctionItem {
    FunctionItem::Align {
        bytes: WINDOW,
        span: None,
    }
}

/// The blocks of short loops without others inside that usually run in each
/// round. Loops that run far less often than the routine are left out.
pub fn hot_loops(code: &Code, order: &[u32], loops: &[Loop], often: &[f32]) -> Vec<Hot> {
    const MOST: usize = 100;
    const LEAST: f32 = 0.1;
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
        if most < LEAST {
            continue;
        }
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

/// Where the instructions start that have to stay together with the jump at a
/// place: one that it may join, or those that find the table behind it.
fn start_of(items: &[FunctionItem], jump: usize) -> usize {
    const BEFORE_JUMP: usize = 3;
    let finds_table = |at: &usize| {
        let FunctionItem::Inst(inst) = &items[*at] else {
            return false;
        };
        let mut places = inst.operands.iter().filter_map(|operand| match operand {
            Operand::Mem(mem) => Some(mem),
            _ => None,
        });
        places.any(|mem| mem.rip_relative && mem.symbol.is_none())
    };
    let is_joined = |at: &usize| joins(&items[*at]);
    let table = jump.checked_sub(BEFORE_JUMP).filter(finds_table);
    table
        .or(jump.checked_sub(1).filter(is_joined))
        .unwrap_or(jump)
}

/// Fills the room before the borders of a routine with long instructions.
pub fn fill_borders(items: &mut Vec<FunctionItem>) {
    if let Ok((filled, _)) = spread_jumps(items.clone(), &[]) {
        *items = filled;
    }
}

/// Starts the routines of an assembly file where the borders inside them hold.
pub fn keep_borders(module: &mut Module) {
    const WIDEST: u64 = 4096;
    let start = module.arch.code_alignment();
    for section in &mut module.sections {
        let items = section.functions.iter().flat_map(|one| &one.items);
        let borders = items.filter_map(|item| match item {
            FunctionItem::Align { bytes, .. } => Some(*bytes),
            _ => None,
        });
        let fits = |bytes: &u64| bytes.is_power_of_two() && *bytes <= WIDEST;
        let widest = borders.filter(fits).max().unwrap_or(0);
        for function in &mut section.functions {
            if widest > start {
                let span = None;
                function.items.push(FunctionItem::Align {
                    bytes: widest,
                    span,
                });
            }
            fill_borders(&mut function.items);
        }
        section.align = section.align.max(widest);
    }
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
            spans.push((start_of(&items, at), at + 1));
        }
    }
    let borders = items.iter().enumerate();
    let borders = borders.filter(|(_, item)| matches!(item, FunctionItem::Align { .. }));
    spans.extend(borders.map(|(at, _)| (at, at + 1)));
    if spans.is_empty() {
        return Ok((items, Vec::new()));
    }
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
    let mut rooms: Vec<(usize, usize)> = Vec::new();
    let mut shift = 0;
    for (at, &(first, _)) in spans.iter().enumerate() {
        let (start, end) = (places[2 * at] as usize, places[2 * at + 1] as usize);
        let now = start + shift;
        if let FunctionItem::Align { bytes, .. } = &items[first] {
            let next = now.next_multiple_of((*bytes).max(1) as usize);
            rooms.push((first, next - now));
            shift = next - end;
            continue;
        }
        if now / WAY != (end + shift) / WAY {
            let room = WAY - now % WAY;
            stretch(&items, first, room, &mut fill);
            shift += room;
        }
    }
    settle_rooms(&items, &fill, &mut rooms)?;
    let is_open = |&&(_, bytes): &&(usize, usize)| bytes > 0;
    let rooms = rooms.iter().filter(is_open);
    fill.extend(rooms.map(|&(at, bytes)| (at, filler(bytes))));
    fill.sort_by_key(|&(at, _)| at);
    let moved = fill.iter().map(|&(at, _)| at).collect();
    Ok((filled(&items, &fill), moved))
}

/// The items with others put before some of them.
fn filled(items: &[FunctionItem], fill: &[(usize, FunctionItem)]) -> Vec<FunctionItem> {
    let mut out = Vec::with_capacity(items.len() + fill.len());
    let mut fill = fill.iter().peekable();
    for (at, item) in items.iter().enumerate() {
        while let Some((_, filler)) = fill.next_if(|(place, _)| *place == at) {
            out.push(filler.clone());
        }
        out.push(item.clone());
    }
    out
}

/// Fits the room before each border to what lies before it, since jumps get
/// longer when something is put between them and their targets.
fn settle_rooms(
    items: &[FunctionItem],
    fill: &[(usize, FunctionItem)],
    rooms: &mut [(usize, usize)],
) -> Result<(), String> {
    const ROUNDS: usize = 4;
    let labels: Vec<String> = (0..2 * rooms.len())
        .map(|at| format!(".Lroom_{at}"))
        .collect();
    for _ in 0..ROUNDS {
        let ends = rooms.iter().zip(labels.chunks(2));
        let ends = ends.map(|(&(at, _), labels)| (at + 1, label_item(labels[1].clone())));
        let mut all: Vec<(usize, FunctionItem)> = ends.collect();
        all.extend_from_slice(fill);
        for (&(at, bytes), labels) in rooms.iter().zip(labels.chunks(2)) {
            if bytes > 0 {
                all.push((at, filler(bytes)));
            }
            all.push((at, label_item(labels[0].clone())));
        }
        all.sort_by_key(|&(at, _)| at);
        let end = all.partition_point(|&(at, _)| at < items.len());
        let last = all.split_off(end);
        let mut trial = filled(items, &all);
        trial.extend(last.into_iter().map(|(_, item)| item));
        let (_, places) = offsets(trial, labels.iter())?;
        let mut settled = true;
        for (room, ends) in rooms.iter_mut().zip(places.chunks(2)) {
            let FunctionItem::Align { bytes, .. } = &items[room.0] else {
                continue;
            };
            let missing = (ends[1] - ends[0]) as usize;
            settled &= missing == 0;
            room.1 = (room.1 + missing) % (*bytes).max(1) as usize;
        }
        if settled {
            break;
        }
    }
    Ok(())
}
