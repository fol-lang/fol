//! Writes the values of a routine as instructions.

use super::super::emit::{
    call_from, inst0, inst1, inst2, inst3, label_item, reg16, reg32, reg64, reg8, reg_xmm, RSP,
};
use super::alloc::{kept, NO_REG};
use super::code::{Aim, Alu, Arg, Base, Class, Code, Ins, Mem, Op, Term, Val, NO_VAL, RCX, RDX};
use super::early::{self, Early};
use super::inline::InlineBody;
use super::passes::flags_needed;
use super::place;
use super::ssa::{loops, Order};
use asma::ir::{DataItem, FunctionItem, MemAddr, Operand, Reg, SymbolRef};

const PAGE: u64 = 4096;
const R11: u8 = 11;
/// How the names of routines start that only pass a call on.
const THUNK: &str = "__fol_cthunk_";
/// The share of a way that is taken nearly each time.
const USUAL: f32 = 0.8;

/// The order in which the blocks are written: blocks that often follow each
/// other stand together, and the ones that rarely run at the end.
pub fn layout(code: &Code, order: &Order, cold: &[bool], often: &[f32]) -> Vec<u32> {
    let count = code.blocks.len();
    let mut edges: Vec<(f32, u32, u32)> = Vec::with_capacity(2 * order.blocks.len());
    for &from in &order.blocks {
        for (to, weight) in super::alloc::ways(code, from, cold, often) {
            let next = match code.blocks[from as usize].term {
                Term::Entry(_, then, other) => match is_pick(code, from) {
                    true => then,
                    false if is_entry(code, other) => other,
                    false => continue,
                },
                _ => {
                    if to != 0 && to != from && cold[from as usize] == cold[to as usize] {
                        edges.push((weight, from, to));
                    }
                    continue;
                }
            };
            // The parts of a table stay together.
            if next == to {
                edges.push((f32::INFINITY, from, to));
            }
        }
    }
    let follows = edges.clone();
    let mut edges: Vec<(bool, f32, u32, u32)> = edges
        .into_iter()
        .map(|(weight, from, to)| {
            let is_usual = weight > often[from as usize] * USUAL;
            let leaps = !is_usual && leaps(code, order, cold, from, to);
            (leaps, weight, from, to)
        })
        .collect();
    edges.sort_by(|one, two| one.0.cmp(&two.0).then(two.1.total_cmp(&one.1)));
    let mut rows: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut row_of: Vec<u32> = (0..count as u32).collect();
    let all = order.blocks.iter();
    all.for_each(|&block| rows[block as usize].push(block));
    for (_, _, from, to) in edges {
        let (one, two) = (row_of[from as usize], row_of[to as usize]);
        let joins =
            rows[one as usize].last() == Some(&from) && rows[two as usize].first() == Some(&to);
        if one != two && joins {
            let more = std::mem::take(&mut rows[two as usize]);
            more.iter().for_each(|&block| row_of[block as usize] = one);
            rows[one as usize].extend(more);
        }
    }
    let through: Vec<u32> = (0..count as u32).map(|at| behind(code, at)).collect();
    insert_rows(&mut rows, &mut row_of, &follows, &through);
    let turns = Turns::new(code, cold, often);
    rows.iter_mut().for_each(|row| turns.turn(row));
    let first = row_of[0];
    let mut placed = std::mem::take(&mut rows[first as usize]);
    for wanted in [false, true] {
        for &block in &order.blocks {
            if cold[block as usize] == wanted {
                placed.append(&mut rows[row_of[block as usize] as usize]);
            }
        }
    }
    placed
}

/// Whether a way passes over blocks that lead to the same place.
fn leaps(code: &Code, order: &Order, cold: &[bool], from: u32, to: u32) -> bool {
    let place = |block: u32| order.at[block as usize];
    let is_between = |pred: u32| {
        pred != from
            && !cold[pred as usize]
            && place(pred) > place(from)
            && order.dominates(from, pred)
    };
    let end = behind(code, to);
    let preds = &code.blocks[end as usize].preds;
    place(end) > place(from) && preds.iter().any(|&pred| pred != to && is_between(pred))
}

/// Where a block leads that does nothing but copy values, or the block itself.
fn behind(code: &Code, block: u32) -> u32 {
    let from = &code.blocks[block as usize];
    match from.term {
        Term::Jump(to) if from.ins.iter().all(|ins| ins.op == Op::Mov) && from.ins.len() <= 2 => to,
        _ => block,
    }
}

/// Puts rows of blocks between two that stand next to each other, where that
/// spares more jumps than it needs.
fn insert_rows(
    rows: &mut [Vec<u32>],
    row_of: &mut [u32],
    edges: &[(f32, u32, u32)],
    through: &[u32],
) {
    const MOST_ROUNDS: usize = 8;
    let mut goes = vec![Vec::new(); rows.len()];
    let mut comes: Vec<Vec<u32>> = vec![Vec::new(); rows.len()];
    for &(weight, from, to) in edges {
        goes[from as usize].push((to, weight));
        comes[to as usize].push(from);
    }
    let weight = |from: u32, to: u32| {
        let ways = goes[from as usize].iter();
        ways.filter(|way| way.0 == to || way.0 == through[to as usize])
            .map(|way| way.1)
            .fold(0.0, f32::max)
    };
    for _ in 0..MOST_ROUNDS {
        let mut changed = false;
        for row in 0..rows.len() as u32 {
            let (Some(&start), Some(&end)) =
                (rows[row as usize].first(), rows[row as usize].last())
            else {
                continue;
            };
            if row_of[0] == row {
                continue;
            }
            // The places behind each block that leads here, and before each
            // that this row leads to.
            let behind = comes[start as usize].iter().copied();
            let before = goes[end as usize].iter().filter_map(|&(to, _)| {
                let other = &rows[row_of[to as usize] as usize];
                let at = other.iter().position(|&block| block == to)?;
                let before = other[..at].iter().rev();
                before.copied().find(|&block| through[block as usize] != to)
            });
            let mut best = (0.0, 0, 0);
            for from in behind.chain(before) {
                let other = row_of[from as usize];
                if other == row {
                    continue;
                }
                let blocks = &rows[other as usize];
                let Some(at) = blocks.iter().position(|&block| block == from) else {
                    continue;
                };
                let Some(&next) = blocks.get(at + 1) else {
                    continue;
                };
                let gain = weight(from, start) + weight(end, next) - weight(from, next);
                if gain > best.0 * 1.001 + 1e-6 {
                    best = (gain, other, at + 1);
                }
            }
            let (gain, other, at) = best;
            if gain > 0.0 {
                let blocks = std::mem::take(&mut rows[row as usize]);
                for &block in &blocks {
                    row_of[block as usize] = other;
                }
                rows[other as usize].splice(at..at, blocks);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// The ways between blocks, to weigh in which order loops are written.
struct Turns<'a> {
    code: &'a Code,
    ways: Vec<Vec<(u32, f32)>>,
}

impl<'a> Turns<'a> {
    fn new(code: &'a Code, cold: &[bool], often: &[f32]) -> Self {
        let blocks = 0..code.blocks.len() as u32;
        let ways = blocks.map(|at| super::alloc::ways(code, at, cold, often).collect());
        Self {
            code,
            ways: ways.collect(),
        }
    }

    /// What the end of a block costs before another one: ways that are taken
    /// and jumps that stand behind branches.
    fn cost(&self, block: u32, next: Option<u32>) -> f32 {
        const JUMP: f32 = 0.5;
        let is_next = |way: &&(u32, f32)| Some(way.0) == next;
        let ways = &self.ways[block as usize];
        let taken: f32 = ways
            .iter()
            .filter(|way| !is_next(way))
            .map(|way| way.1)
            .sum();
        let jumps = match self.code.blocks[block as usize].term {
            Term::Jump(_) => taken,
            Term::Branch(..) if !ways.iter().any(|way| is_next(&way)) => {
                ways.iter().map(|way| way.1).fold(f32::MAX, f32::min)
            }
            _ => 0.0,
        };
        taken + JUMP * jumps
    }

    /// Lets the loops in a row start at the block where that costs the least.
    fn turn(&self, row: &mut [u32]) {
        const LONGEST: usize = 64;
        for end in 1..row.len() {
            let Term::Jump(to) = self.code.blocks[row[end] as usize].term else {
                continue;
            };
            let least = end.saturating_sub(LONGEST);
            let Some(start) = (least..end).rev().find(|&at| row[at] == to) else {
                continue;
            };
            let is_table =
                |&at: &u32| matches!(self.code.blocks[at as usize].term, Term::Entry(..));
            let (before, after) = (start.checked_sub(1).map(|at| row[at]), row.get(end + 1));
            let around = row[start..=end].iter().chain(&before);
            if row[start] == 0 || around.into_iter().any(is_table) {
                continue;
            }
            let cost = |first: usize| {
                let turned = row[first..=end].iter().chain(&row[start..first]);
                let blocks: Vec<u32> = before.iter().chain(turned).chain(after).copied().collect();
                let pairs = blocks.windows(2);
                let last = after
                    .is_none()
                    .then(|| self.cost(blocks[blocks.len() - 1], None));
                pairs
                    .map(|pair| self.cost(pair[0], Some(pair[1])))
                    .sum::<f32>()
                    + last.unwrap_or(0.0)
            };
            let mut best = (cost(start), start);
            for first in start + 1..=end {
                let new = cost(first);
                if new < best.0 * 0.999 {
                    best = (new, first);
                }
            }
            row[start..=end].rotate_left(best.1 - start);
        }
    }
}

/// Whether a block ends with a jump into a table.
fn is_pick(code: &Code, block: u32) -> bool {
    let last = code.blocks[block as usize].ins.last();
    last.is_some_and(|ins| ins.op == Op::Pick)
}

fn is_entry(code: &Code, block: u32) -> bool {
    matches!(code.blocks[block as usize].term, Term::Entry(..)) && !is_pick(code, block)
}

/// Goes to the way that a register numbers, for code that becomes WebAssembly.
pub const JUMP_TABLE: &str = "jump_table";

struct Encoder<'a> {
    code: &'a Code,
    homes: &'a [u8],
    name: &'a str,
    /// Where the pieces of the frame lie above the stack pointer.
    offsets: Vec<i64>,
    saved: Vec<u8>,
    cold: &'a [bool],
    often: &'a [f32],
    frame: u64,
    /// Whether only faults make calls, which line up the stack themselves.
    lone_faults: bool,
    /// The block whose call takes the place of the routine, if it is the only one.
    last_call: Option<u32>,
    out: Vec<FunctionItem>,
    /// What seldom runs and stands behind the blocks.
    late: Vec<FunctionItem>,
    /// The label, the place and the ways of each table of jumps.
    tables: Vec<(String, usize, Vec<String>)>,
}

/// Writes the routine with its frame.
pub fn encode(
    code: &mut Code,
    homes: &[u8],
    order: &[u32],
    often: &[f32],
    name: &str,
) -> Result<Vec<FunctionItem>, String> {
    let loops = loops(code, &Order::new(code));
    raise_copies(code, homes);
    let order = &skip_empty(code, homes, order);
    let code = &*code;
    let cold = super::alloc::cold(code);
    let mut encoder = Encoder {
        code,
        homes,
        name,
        offsets: Vec::new(),
        saved: kept(homes, code),
        cold: &cold,
        often,
        frame: 0,
        lone_faults: false,
        last_call: None,
        out: Vec::new(),
        late: Vec::new(),
        tables: Vec::new(),
    };
    encoder.place_frame(often);
    let needed = flags_needed(code);
    let needs_frame = encoder.frame > 0 || !encoder.saved.is_empty();
    let early = needs_frame
        .then(|| early::find(code, homes, order))
        .flatten();
    let order = &match &early {
        Some(early) => encoder.leave_early(early, order, &needed),
        None => order.clone(),
    };
    encoder.enter();
    if let Some(early) = &early {
        for &(to, from) in &early.copies {
            encoder.two("mov", Operand::Reg(reg64(to)), Operand::Reg(reg64(from)));
        }
    }
    let mut targets = vec![false; code.blocks.len()];
    if let Some(early) = &early {
        encoder.jump("jmp".to_string(), early.rest, order.first().copied());
        targets[early.rest as usize] = order.first() != Some(&early.rest);
    }
    for (at, &block) in order.iter().enumerate() {
        let next = order.get(at + 1).copied();
        match code.blocks[block as usize].term {
            Term::Jump(to) => targets[to as usize] |= Some(to) != next,
            Term::Branch(_, then, other) => {
                targets[then as usize] |= Some(then) != next;
                targets[other as usize] |= Some(other) != next;
            }
            Term::Entry(_, then, _) => targets[then as usize] |= !is_entry(code, then),
            _ => {}
        }
    }
    let hot = place::hot_loops(code, order, &loops, often);
    let mut ranges = Vec::new();
    for (at, &block) in order.iter().enumerate() {
        let next = order.get(at + 1).copied();
        if hot[block as usize] == place::Hot::Start && code.aim == Aim::Machine {
            encoder.out.push(place::border());
        }
        let first = encoder.out.len();
        if targets[block as usize] {
            let label = encoder.label(block);
            encoder.out.push(label_item(label));
        }
        let is_fault = encoder.lone_faults && code.blocks[block as usize].term == Term::Trap;
        if is_fault {
            encoder.two("sub", Operand::Reg(reg64(RSP)), Operand::Imm(8));
        }
        encoder.body(block, &needed);
        match encoder.out.last_mut() {
            Some(FunctionItem::Inst(call)) if encoder.last_call == Some(block) => {
                call.mnemonic = "jmp".into();
            }
            _ => encoder.end(block, next),
        }
        if is_fault {
            // Never runs: tells the unwind tables that the stack is as before.
            encoder.two("add", Operand::Reg(reg64(RSP)), Operand::Imm(8));
        }
        if hot[block as usize] != place::Hot::No {
            ranges.push(first..encoder.out.len());
        }
    }
    let mut late = std::mem::take(&mut encoder.late);
    encoder.out.append(&mut late);
    let Encoder {
        out, mut tables, ..
    } = encoder;
    if code.aim != Aim::Machine {
        return Ok(out);
    }
    let (out, moved) = place::spread_jumps(out, &ranges)?;
    for (_, place, _) in &mut tables {
        *place += moved.partition_point(|at| at <= place);
    }
    fill_tables(out, &tables)
}

/// Writes the distances to the ways into the tables of jumps.
fn fill_tables(
    items: Vec<FunctionItem>,
    tables: &[(String, usize, Vec<String>)],
) -> Result<Vec<FunctionItem>, String> {
    if tables.is_empty() {
        return Ok(items);
    }
    let labels = tables
        .iter()
        .flat_map(|(start, _, ways)| std::iter::once(start).chain(ways));
    let (mut items, places) = place::offsets(items, labels)?;
    let mut places = places.into_iter();
    for (_, place, ways) in tables {
        let start = places.next().ok_or("no way to a table")?;
        for item in &mut items[*place..place + ways.len()] {
            let way = places.next().ok_or("no way out of a table")?;
            *item = FunctionItem::Data(DataItem::U32((way - start) as i32 as u32));
        }
    }
    Ok(items)
}

/// The registers that each block needs from before it.
pub fn registers_in(code: &Code, homes: &[u8]) -> Vec<u32> {
    let bit = |val: Val| match homes[val as usize] {
        NO_REG => 0,
        home => 1u32 << home,
    };
    // What each block leaves alone, and what it needs itself.
    let mut own = Vec::with_capacity(code.blocks.len());
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); code.blocks.len()];
    for (at, block) in code.blocks.iter().enumerate() {
        let (mut kept, mut needs) = (u32::MAX, 0);
        for ins in block.ins.iter().rev() {
            let mut gone = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
            ins.each_def(|val| gone |= bit(val));
            (kept, needs) = (kept & !gone, needs & !gone);
            ins.each_use(|val| needs |= bit(val));
        }
        own.push((kept, needs));
        for to in block.term.targets() {
            preds[to as usize].push(at as u32);
        }
    }
    let mut live: Vec<u32> = own.iter().map(|&(_, needs)| needs).collect();
    let mut open: Vec<u32> = (0..code.blocks.len() as u32).collect();
    while let Some(block) = open.pop() {
        for &pred in &preds[block as usize] {
            let (kept, _) = own[pred as usize];
            let now = live[pred as usize] | live[block as usize] & kept;
            if now != live[pred as usize] {
                live[pred as usize] = now;
                open.push(pred);
            }
        }
    }
    live
}

/// Moves the copies on one way out of a branch before the branch, where the
/// other way does not mind.
fn raise_copies(code: &mut Code, homes: &[u8]) {
    const MOST: usize = 4;
    let live = registers_in(code, homes);
    for at in 0..code.blocks.len() {
        let Term::Branch(_, then, other) = code.blocks[at].term else {
            continue;
        };
        for (way, away) in [(then, other), (other, then)] {
            let edge = &code.blocks[way as usize];
            let fits = way != away
                && way as usize != at
                && matches!(edge.term, Term::Jump(_))
                && edge.preds.len() == 1
                && (1..=MOST).contains(&edge.ins.len())
                && edge.ins.iter().all(|ins| {
                    if ins.op != Op::Mov || matches!(ins.args[0], Arg::Mem(_)) {
                        return false;
                    }
                    let home = homes[ins.def as usize];
                    let stays = matches!(ins.args[0], Arg::Val(from)
                        if homes[from as usize] == home && ins.bits >= 64);
                    stays || live[away as usize] >> home & 1 == 0
                });
            if fits {
                let copies = std::mem::take(&mut code.blocks[way as usize].ins);
                let place = test_place(&code.blocks[at].ins, &copies, homes);
                code.blocks[at].ins.splice(place..place, copies);
                break;
            }
        }
    }
}

/// Where copies can go: before the comparison at the end of a block if it does
/// not read what they change.
fn test_place(body: &[Ins], copies: &[Ins], homes: &[u8]) -> usize {
    let Some(test) = body.last() else {
        return 0;
    };
    let mut free = matches!(test.op, Op::Cmp | Op::Test);
    test.each_use(|val| {
        free &= !copies
            .iter()
            .any(|ins| homes[ins.def as usize] == homes[val as usize]);
    });
    body.len() - usize::from(free)
}

/// Leads jumps past the blocks that do nothing, and leaves those out.
fn skip_empty(code: &mut Code, homes: &[u8], order: &[u32]) -> Vec<u32> {
    let is_nothing = |ins: &Ins| match (ins.op, ins.args[0]) {
        (Op::Mov, Arg::Val(from)) => {
            ins.bits >= 64 && homes[from as usize] == homes[ins.def as usize]
        }
        (Op::Nop | Op::Phi, _) => true,
        _ => false,
    };
    let mut next: Vec<Option<u32>> = code
        .blocks
        .iter()
        .map(|block| match block.term {
            Term::Jump(to) if block.ins.iter().all(is_nothing) => Some(to),
            _ => None,
        })
        .collect();
    // Of empty blocks that only lead to each other, one stays.
    for start in 0..next.len() as u32 {
        let mut at = next[start as usize];
        for _ in 0..next.len() {
            match at {
                Some(block) if block != start => at = next[block as usize],
                _ => break,
            }
        }
        if at == Some(start) {
            next[start as usize] = None;
        }
    }
    let end = |mut block: u32| {
        for _ in 0..next.len() {
            match next[block as usize] {
                Some(to) => block = to,
                None => break,
            }
        }
        block
    };
    for block in &mut code.blocks {
        block.term.each_target_mut(|to| *to = end(*to));
        if let Term::Branch(_, then, other) = block.term {
            if then == other {
                block.term = Term::Jump(then);
            }
        }
    }
    let first = order.first().copied();
    let stays = |block: &&u32| Some(**block) == first || next[**block as usize].is_none();
    order.iter().filter(stays).copied().collect()
}

fn symbol(name: &str) -> SymbolRef {
    SymbolRef::plain(name.to_string())
}

fn general(id: u8, bits: u16) -> Reg {
    match bits {
        8 => reg8(id),
        16 => reg16(id),
        32 => reg32(id),
        _ => reg64(id),
    }
}

impl<'a> Encoder<'a> {
    fn label(&self, block: u32) -> String {
        format!(".L{}_m{block}", self.name)
    }

    /// The body that a call stands for.
    fn inlined(&self, ins: &Ins) -> Option<&'a InlineBody> {
        match ins.args[0] {
            Arg::Symbol(id) => self.code.inlines.get(&id),
            _ => None,
        }
    }

    fn place_frame(&mut self, often: &[f32]) {
        let objects = &self.code.objects;
        let mut used = vec![0f32; objects.len()];
        let mut calls = false;
        let mut faults = true;
        for (block, often) in self.code.blocks.iter().zip(often) {
            for ins in &block.ins {
                let is_call = ins.op == Op::Call && self.inlined(ins).is_none();
                calls |= is_call;
                faults &= !is_call || block.term == Term::Trap;
                for arg in &ins.args {
                    if let Arg::Mem(Mem {
                        base: Base::Object(object),
                        ..
                    }) = arg
                    {
                        used[*object as usize] += often;
                    }
                }
            }
        }
        // Pieces that are used often lie where short offsets reach them.
        let worth = |at: usize| used[at] / objects[at].size.max(8) as f32;
        let mut order: Vec<usize> = (0..objects.len()).filter(|&at| used[at] > 0.0).collect();
        order.sort_by(|&one, &two| worth(two).total_cmp(&worth(one)).then(one.cmp(&two)));
        self.offsets = vec![0; objects.len()];
        let pinned = objects.iter().filter(|object| object.pinned.is_some());
        let mut top = pinned.map(|object| object.size).max().unwrap_or(0);
        let mut wide = false;
        for at in order {
            let object = &objects[at];
            if object.incoming || object.pinned.is_some() {
                continue;
            }
            let align = if object.size >= 16 { 16 } else { 8 };
            wide |= align == 16;
            top = top.next_multiple_of(align);
            self.offsets[at] = top as i64;
            top += object.size;
        }
        let pushed = self.saved.len() as u64 * 8 + 8;
        self.frame = top.next_multiple_of(8);
        let is_bare = pushed == 8 && !wide && used.iter().all(|&used| used == 0.0);
        let is_bare = is_bare && top == 0;
        self.lone_faults = calls && faults && is_bare;
        if is_bare && self.name.starts_with(THUNK) {
            self.last_call = self.find_last_call();
        }
        let is_lined_up = self.lone_faults || self.last_call.is_some();
        let lines_up = calls && !is_lined_up || wide || top > 0;
        if lines_up && (self.frame + pushed) % 16 != 0 {
            self.frame += 8;
        }
        for (at, object) in objects.iter().enumerate() {
            if object.incoming {
                self.offsets[at] = (self.frame + pushed) as i64 - 16;
            }
        }
    }

    /// Finds the only call of the routine if nothing is left to do after it.
    fn find_last_call(&self) -> Option<u32> {
        let mut found = None;
        for (at, block) in self.code.blocks.iter().enumerate() {
            let is_call = |ins: &Ins| ins.op == Op::Call;
            let Some(place) = block.ins.iter().position(is_call) else {
                continue;
            };
            let is_done = |ins: &Ins| match (ins.op, ins.args[0]) {
                (Op::Return | Op::Nop, _) => true,
                (Op::Mov, Arg::Val(from)) => {
                    ins.bits >= 64 && self.homes[from as usize] == self.homes[ins.def as usize]
                }
                _ => false,
            };
            let ends = block.term == Term::Return && block.ins[place + 1..].iter().all(is_done);
            if !ends || self.inlined(&block.ins[place]).is_some() || found.is_some() {
                return None;
            }
            found = Some(at as u32);
        }
        found
    }

    /// Writes the start of the routine that needs no frame, and tells which
    /// blocks stand behind it.
    fn leave_early(&mut self, early: &'a Early, order: &[u32], needed: &[Vec<bool>]) -> Vec<u32> {
        let homes = self.homes;
        let mut left = vec![false; self.code.blocks.len()];
        for guard in &early.guards {
            left[guard.block as usize] = true;
            self.homes = &early.homes;
            self.body(guard.block, needed);
            let Some(exit) = &guard.exit else {
                continue;
            };
            let on = format!(".L{}_e{}", self.name, guard.block);
            let stay = format!("j{}", exit.cond.not().name());
            self.out.push(inst1(&stay, Operand::Label(on.clone())));
            self.homes = &exit.homes;
            exit.blocks
                .iter()
                .for_each(|&block| self.body(block, needed));
            self.out.push(inst0("ret"));
            self.out.push(label_item(on));
        }
        self.homes = homes;
        let exits = early.guards.iter().filter_map(|guard| guard.exit.as_ref());
        for &block in exits.flat_map(|exit| &exit.blocks) {
            let preds = &self.code.blocks[block as usize].preds;
            left[block as usize] = preds.iter().all(|&pred| left[pred as usize]);
        }
        let stays = |block: &&u32| !left[**block as usize];
        let mut order: Vec<u32> = order.iter().filter(stays).copied().collect();
        // What runs behind the frame stands first, up to where it goes on
        // elsewhere.
        let first = order.iter().position(|&block| block == early.rest);
        if let Some(first) = first {
            let row = order[first..].windows(2).position(|two| {
                let mut ways = self.code.blocks[two[0] as usize].term.targets();
                ways.all(|way| way != two[1])
            });
            let end = row.map_or(order.len(), |row| first + row + 1);
            order[..end].rotate_left(first);
        }
        order
    }

    fn body(&mut self, block: u32, needed: &[Vec<bool>]) {
        let code = self.code;
        for (at, ins) in code.blocks[block as usize].ins.iter().enumerate() {
            self.write(ins, needed[block as usize][at]);
        }
    }

    fn enter(&mut self) {
        self.save();
        let is_small = self.code.aim == Aim::Small;
        let pages = if is_small { 0 } else { self.frame / PAGE };
        if pages > 0 {
            self.probe(pages as i64);
        }
        self.make_room();
    }

    fn save(&mut self) {
        for &reg in &self.saved {
            self.out.push(inst1("push", Operand::Reg(reg64(reg))));
        }
    }

    fn make_room(&mut self) {
        if self.frame > 0 {
            let size = Operand::Imm(self.frame as i64);
            self.out.push(inst2("sub", Operand::Reg(reg64(RSP)), size));
        }
    }

    /// Touches the pages of a large frame from the top down. The unwind tables
    /// follow only additions to the stack pointer, which stays where it was.
    fn probe(&mut self, pages: i64) {
        let again = format!(".L{}_probe", self.name);
        let left = || Operand::Reg(reg64(R11));
        let below = |disp: i64| MemAddr {
            size_hint: Some(64),
            base: Some(reg64(RSP)),
            disp,
            ..MemAddr::default()
        };
        let stack = || Operand::Reg(reg64(RSP));
        let page = PAGE as i64;
        self.two("mov", left(), Operand::Imm(pages));
        self.out.push(label_item(again.clone()));
        self.two("lea", stack(), Operand::Mem(below(-page)));
        self.two("mov", Operand::Mem(below(0)), Operand::Imm(0));
        self.two("sub", left(), Operand::Imm(1));
        self.out.push(inst1("jne", Operand::Label(again)));
        self.two("lea", stack(), Operand::Mem(below(pages * page)));
    }

    fn leave(&mut self) {
        if self.frame > 0 {
            let size = Operand::Imm(self.frame as i64);
            self.out.push(inst2("add", Operand::Reg(reg64(RSP)), size));
        }
        for &reg in self.saved.iter().rev() {
            self.out.push(inst1("pop", Operand::Reg(reg64(reg))));
        }
        self.out.push(inst0("ret"));
    }

    fn end(&mut self, block: u32, next: Option<u32>) {
        let term = self.code.blocks[block as usize].term;
        match term {
            Term::Jump(to) if Some(to) != next && self.leaves_shortly(to) => {
                for ins in &self.code.blocks[to as usize].ins {
                    self.write(ins, false);
                }
                self.end(to, next);
            }
            Term::Jump(to) => self.jump("jmp".to_string(), to, next),
            Term::Branch(cond, then, other) if Some(then) == next => {
                self.jump(format!("j{}", cond.not().name()), other, None);
            }
            Term::Branch(cond, then, other) => {
                let runs = |wanted: u32| -> f32 {
                    let ways = super::alloc::ways(self.code, block, self.cold, self.often);
                    ways.filter(|(to, _)| *to == wanted)
                        .map(|(_, share)| share)
                        .sum()
                };
                let (cond, then, other) = match Some(other) != next && runs(then) < runs(other) {
                    true => (cond.not(), other, then),
                    false => (cond, then, other),
                };
                self.jump(format!("j{}", cond.name()), then, None);
                self.jump("jmp".to_string(), other, next);
            }
            Term::Entry(..) if is_pick(self.code, block) && self.code.aim == Aim::Module => {}
            Term::Entry(_, then, _) if is_pick(self.code, block) => {
                let start = self.label(then);
                self.out.push(label_item(start.clone()));
                self.tables.push((start, self.out.len(), Vec::new()));
            }
            Term::Entry(_, then, _) if self.code.aim == Aim::Module => {
                let to = Operand::Label(self.label(then));
                if let Some(FunctionItem::Inst(jump)) = self.out.last_mut() {
                    jump.operands.push(to);
                }
            }
            Term::Entry(_, then, _) => {
                let to = self.label(then);
                if let Some((.., ways)) = self.tables.last_mut() {
                    ways.push(to);
                    self.out.push(FunctionItem::Data(DataItem::U32(0)));
                }
            }
            Term::Return => {
                self.leave();
                if next.is_some() || !self.late.is_empty() {
                    // Never runs: tells the unwind tables that the frame of the
                    // blocks behind the return is still there.
                    self.save();
                    self.make_room();
                }
            }
            Term::Trap => self.out.push(inst0("ud2")),
        }
    }

    /// Whether a block does little more than to leave the routine.
    fn leaves_shortly(&self, block: u32) -> bool {
        const MOST_SET: usize = 1;
        const MOST_LEFT: usize = 2;
        let block = &self.code.blocks[block as usize];
        let sets = |ins: &&Ins| !matches!(ins.op, Op::Return | Op::Nop);
        block.term == Term::Return
            && block.ins.iter().filter(sets).all(|ins| ins.op == Op::Mov)
            && block.ins.iter().filter(sets).count() <= MOST_SET
            && self.saved.len() + usize::from(self.frame > 0) <= MOST_LEFT
    }

    fn jump(&mut self, name: String, to: u32, next: Option<u32>) {
        if Some(to) != next {
            let label = Operand::Label(self.label(to));
            self.out.push(inst1(&name, label));
        }
    }

    fn home(&self, val: Val) -> u8 {
        let home = self.homes[val as usize];
        debug_assert!(home != NO_REG);
        home & 15
    }

    fn is_vector(&self, val: Val) -> bool {
        self.code.class(val) == Class::Xmm
    }

    fn reg(&self, val: Val, bits: u16) -> Operand {
        let home = self.home(val);
        Operand::Reg(if self.is_vector(val) {
            reg_xmm(home)
        } else {
            general(home, bits)
        })
    }

    fn mem(&self, mem: &Mem, bits: Option<u16>) -> Operand {
        let mut addr = MemAddr {
            size_hint: bits,
            disp: mem.disp,
            scale: mem.scale,
            ..MemAddr::default()
        };
        match mem.base {
            Base::None => {}
            Base::Val(val) => addr.base = Some(reg64(self.home(val))),
            Base::Object(object) => {
                addr.base = Some(reg64(RSP));
                addr.disp += self.offsets[object as usize];
            }
            Base::Symbol(id) => {
                addr.symbol = Some(symbol(&self.code.symbols[id as usize]));
                addr.rip_relative = true;
            }
        }
        if mem.index != NO_VAL {
            addr.index = Some(reg64(self.home(mem.index)));
        }
        debug_assert!(i32::try_from(addr.disp).is_ok(), "a place is too far");
        Operand::Mem(addr)
    }

    fn arg(&self, arg: Arg, bits: u16) -> Operand {
        match arg {
            Arg::Val(val) => self.reg(val, bits),
            Arg::Imm(imm) => Operand::Imm(imm),
            Arg::Mem(mem) => self.mem(&mem, Some(bits)),
            Arg::Symbol(id) => Operand::Symbol(symbol(&self.code.symbols[id as usize])),
            Arg::None => Operand::Imm(0),
        }
    }

    /// Memory operands of vector instructions carry no width.
    fn vector_arg(&self, arg: Arg) -> Operand {
        match arg {
            Arg::Mem(mem) => self.mem(&mem, None),
            other => self.arg(other, 64),
        }
    }

    fn two(&mut self, name: &str, one: Operand, two: Operand) {
        self.out.push(match name {
            "divpd" if self.code.aim == Aim::Machine => packed(0x5e, one, two),
            "sqrtpd" if self.code.aim == Aim::Machine => packed(0x51, one, two),
            _ => inst2(name, one, two),
        });
    }

    fn write(&mut self, ins: &Ins, flags: bool) {
        let [first, second, third] = ins.args;
        let bits = ins.bits;
        match ins.op {
            Op::Mov => self.write_move(ins, flags),
            Op::Insert if first == Arg::None => match second {
                Arg::Val(val) => {
                    let (to, from) = (self.reg(ins.def, 32), self.reg(val, 32));
                    if to != from {
                        self.two("mov", to, from);
                    }
                }
                other => {
                    let (to, from) = (self.reg(ins.def, bits), self.arg(other, bits));
                    self.two("mov", to, from);
                }
            },
            Op::Insert => {
                let (to, from) = (self.reg(ins.def, bits), self.arg(second, bits));
                self.two("mov", to, from);
            }
            Op::Zext if ins.from == 32 => {
                let (to, from) = (self.reg(ins.def, 32), self.arg(first, 32));
                self.two("mov", to, from);
            }
            Op::Zext => {
                let (to, from) = (self.reg(ins.def, 32), self.arg(first, ins.from));
                self.two("movzx", to, from);
            }
            Op::Sext => {
                let name = if ins.from == 32 { "movsxd" } else { "movsx" };
                let (to, from) = (self.reg(ins.def, bits), self.arg(first, ins.from));
                self.two(name, to, from);
            }
            Op::Lea => {
                if let Arg::Mem(mem) = first {
                    let (to, from) = (self.reg(ins.def, 64), self.mem(&mem, None));
                    self.two("lea", to, from);
                }
            }
            Op::Store => {
                let vector = matches!(second, Arg::Val(val) if self.is_vector(val));
                if vector {
                    let (to, from) = (self.vector_arg(first), self.vector_arg(second));
                    self.two(vector_move(bits), to, from);
                } else {
                    let (to, from) = (self.arg(first, bits), self.arg(second, bits));
                    self.two("mov", to, from);
                }
            }
            Op::Alu(kind) => {
                let (to, from) = (self.reg(ins.def, bits), self.arg(second, bits));
                self.two(alu_name(kind), to, from);
            }
            Op::AluMem(kind) => {
                let (to, from) = (self.arg(first, bits), self.arg(second, bits));
                self.two(alu_name(kind), to, from);
            }
            Op::Turn => {
                let to = self.reg(ins.def, bits);
                self.out.push(inst1("bswap", to));
            }
            Op::Not | Op::Neg => {
                let name = if ins.op == Op::Not { "not" } else { "neg" };
                let to = self.reg(ins.def, bits);
                self.out.push(inst1(name, to));
            }
            Op::Shift(name) => {
                let to = self.reg(ins.def, bits);
                let by = match second {
                    Arg::Imm(imm) => Operand::Imm(imm),
                    _ => Operand::Reg(reg8(RCX)),
                };
                self.two(name, to, by);
            }
            Op::Mul => {
                let to = self.reg(ins.def, bits);
                if let Arg::Imm(imm) = second {
                    let from = self.arg(first, bits);
                    self.out.push(inst3("imul", to, from, Operand::Imm(imm)));
                } else {
                    let from = self.arg(second, bits);
                    self.two("imul", to, from);
                }
            }
            Op::Bit(name) => {
                let (to, from) = (self.reg(ins.def, bits), self.arg(second, bits));
                self.two(name, to, from);
            }
            Op::Cmp | Op::Test => {
                // The lowest bits are tested by the shortest instruction.
                let is_low = matches!(
                    (ins.op, first, second),
                    (Op::Test, Arg::Val(_), Arg::Imm(0..=127))
                );
                let bits = if is_low { 8 } else { bits };
                let mut name = if ins.op == Op::Cmp { "cmp" } else { "test" };
                let one = self.arg(first, bits);
                let mut two = self.arg(second, bits);
                if name == "cmp" && second == Arg::Imm(0) && matches!(first, Arg::Val(_)) {
                    name = "test";
                    two = one.clone();
                }
                self.two(name, one, two);
            }
            Op::Has => {
                let (set, number) = (self.arg(first, bits), self.arg(second, bits));
                self.two("bt", set, number);
            }
            Op::FCmp(name) => {
                let (one, two) = (self.vector_arg(first), self.vector_arg(second));
                self.two(name, one, two);
            }
            Op::Set(cond) => {
                let to = self.reg(ins.def, 8);
                self.out.push(inst1(&format!("set{}", cond.name()), to));
            }
            Op::Cmov(cond) => {
                let (to, from) = (self.reg(ins.def, bits), self.arg(second, bits));
                self.two(&format!("cmov{}", cond.name()), to, from);
            }
            Op::Wide("idiv") if bits == 64 => self.write_division(first),
            Op::Wide(name) => match first {
                Arg::None => self.out.push(inst0(name)),
                other => {
                    let operand = self.arg(other, bits);
                    self.out.push(inst1(name, operand));
                }
            },
            Op::FZero => {
                let to = self.reg(ins.def, 128);
                self.two("xorps", to.clone(), to);
            }
            Op::FAlu(name) => {
                let (to, from) = (self.reg(ins.def, 128), self.vector_arg(second));
                match third {
                    Arg::Imm(kind) => self.out.push(inst3(name, to, from, Operand::Imm(kind))),
                    _ => self.two(name, to, from),
                }
            }
            Op::Convert(name) => self.write_convert(name, ins),
            Op::Call if self.inlined(ins).is_some() => {
                let prefix = format!(".L{}_asm{}", self.name, self.out.len());
                if let Some(body) = self.inlined(ins) {
                    body.write(&prefix, &mut self.out);
                }
            }
            Op::Call => {
                let target = self.arg(first, 64);
                let place = ins.fixed.as_ref().and_then(|fixed| fixed.place);
                self.out.push(call_from(target, place));
            }
            Op::Pick => {
                let (Arg::Val(table), Arg::Val(number)) = (first, second) else {
                    return;
                };
                let (table, number) = (self.home(table), self.home(number));
                if self.code.aim == Aim::Module {
                    // The ways follow as operands.
                    let number = Operand::Reg(reg64(number));
                    self.out.push(inst1(JUMP_TABLE, number));
                    return;
                }
                let to = || Operand::Reg(reg64(table));
                // The table stands right after the jump.
                let short = if table & 7 == 5 { 5 } else { 4 };
                let after = short + 3 + if table < 8 { 2 } else { 3 };
                let near = MemAddr {
                    disp: after,
                    rip_relative: true,
                    ..MemAddr::default()
                };
                let place = MemAddr {
                    size_hint: Some(32),
                    base: Some(reg64(table)),
                    index: Some(reg64(number)),
                    scale: 4,
                    ..MemAddr::default()
                };
                let way = || Operand::Reg(reg64(number));
                self.two("lea", to(), Operand::Mem(near));
                self.two("movsxd", way(), Operand::Mem(place));
                self.two("add", to(), way());
                self.out.push(inst1("jmp", to()));
            }
            Op::Table | Op::Phi | Op::Entry | Op::Return | Op::Nop => {}
        }
    }

    /// Divides RAX, extended to RDX, in the short form if both numbers are
    /// small and not negative.
    fn write_division(&mut self, by: Arg) {
        let number = self.out.len();
        let (wide, done) = (
            format!(".L{}_wide{number}", self.name),
            format!(".L{}_done{number}", self.name),
        );
        // Both halves start out as the number.
        let high = || Operand::Reg(reg64(RDX));
        let long = self.arg(by, 64);
        self.two("or", high(), long.clone());
        self.two("shr", high(), Operand::Imm(32));
        self.out.push(inst1("jne", Operand::Label(wide.clone())));
        self.late.extend([
            label_item(wide),
            inst0("cqo"),
            inst1("idiv", long),
            inst1("jmp", Operand::Label(done.clone())),
        ]);
        let brief = self.arg(by, 32);
        self.out.push(inst1("div", brief));
        self.out.push(label_item(done));
    }

    fn write_move(&mut self, ins: &Ins, flags: bool) {
        let from = ins.args[0];
        if self.is_vector(ins.def) {
            let (to, value) = (self.reg(ins.def, 128), self.vector_arg(from));
            let name = match from {
                Arg::Val(_) => "movaps",
                _ => vector_move(ins.bits),
            };
            if to != value {
                self.two(name, to, value);
            }
            return;
        }
        match from {
            Arg::Imm(0) if !flags => {
                let to = self.reg(ins.def, 32);
                self.two("xor", to.clone(), to);
            }
            Arg::Imm(imm) => {
                let bits = if u32::try_from(imm).is_ok() { 32 } else { 64 };
                let to = self.reg(ins.def, bits);
                self.two("mov", to, Operand::Imm(imm));
            }
            Arg::Symbol(id) => {
                let mem = Mem {
                    base: Base::Symbol(id),
                    index: NO_VAL,
                    scale: 1,
                    disp: 0,
                };
                let (to, value) = (self.reg(ins.def, 64), self.mem(&mem, None));
                self.two("lea", to, value);
            }
            other => {
                let (to, value) = (self.reg(ins.def, ins.bits), self.arg(other, ins.bits));
                if ins.bits < 64 || to != value {
                    self.two("mov", to, value);
                }
            }
        }
    }

    fn write_convert(&mut self, name: &str, ins: &Ins) {
        let source = ins.args[0];
        let to = self.reg(ins.def, ins.bits);
        let from = match name {
            "cvtsi2ss" | "cvtsi2sd" | "movd" | "movq" => self.arg(source, ins.from),
            _ => self.vector_arg(source),
        };
        // These keep the rest of the register, so it is cleared first.
        if matches!(
            name,
            "cvtsi2ss" | "cvtsi2sd" | "cvtss2sd" | "cvtsd2ss" | "sqrtss" | "sqrtsd"
        ) && to != from
        {
            self.two("xorps", to.clone(), to.clone());
        }
        if let Arg::Imm(order) = ins.args[1] {
            self.out.push(inst3(name, to, from, Operand::Imm(order)));
            return;
        }
        self.two(name, to, from);
    }
}

/// An operation on both halves of a register that the assembler has no name
/// for, written like a product with another number in it.
fn packed(number: u8, to: Operand, from: Operand) -> FunctionItem {
    const PRODUCT: [u8; 2] = [0x0f, 0x59];
    let product = inst2("mulpd", to, from);
    let trial = super::super::make_asma_function("trial".to_string(), false, vec![product.clone()]);
    let Ok(trial) = asma::arch::assemble_function(&trial) else {
        return product;
    };
    let mut bytes = trial.bytes;
    if let Some(at) = bytes.windows(2).position(|part| part == PRODUCT) {
        bytes[at + 1] = number;
    }
    FunctionItem::Data(DataItem::Bytes(bytes))
}

fn vector_move(bits: u16) -> &'static str {
    match bits {
        32 => "movss",
        64 => "movsd",
        _ => "movups",
    }
}

fn alu_name(kind: Alu) -> &'static str {
    match kind {
        Alu::Add => "add",
        Alu::Or => "or",
        Alu::Adc => "adc",
        Alu::Sbb => "sbb",
        Alu::And => "and",
        Alu::Sub => "sub",
        Alu::Xor => "xor",
    }
}
