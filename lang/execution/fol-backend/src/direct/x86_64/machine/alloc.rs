//! Chooses a register or a place in the frame for every value.

use super::code::{
    Alu, Arg, Base, Class, Code, Cond, Ins, Mem, Object, Op, Term, Val, FIRST_VALUE, NO_VAL, RCX,
};
use super::passes::flags_needed;
use super::ssa::{split_edges, Order, Rows};
use fol_types::tables::HashMap;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

pub const NO_REG: u8 = u8::MAX;
/// The registers in the order they are tried: first the ones that calls lose.
const GENERAL: [u8; 15] = [0, 1, 2, 6, 7, 8, 9, 10, 11, 3, 5, 12, 13, 14, 15];

type Span = (u32, u32);

/// Splits the operations into what the processor can do: phis become copies,
/// and operands in given registers are copied there.
pub fn lower(code: &mut Code) {
    split_edges(code);
    let needed = flags_needed(code);
    let mut reads = vec![0u32; code.values()];
    // The phi in the innermost loop that takes each value in.
    let mut goal = vec![NO_VAL; code.values()];
    let mut depth = vec![0u32; code.values()];
    for block in &code.blocks {
        for ins in &block.ins {
            ins.each_use(|val| {
                if val == NO_VAL {
                    return;
                }
                reads[val as usize] += 1;
                if ins.is_phi() && block.depth >= depth[val as usize] {
                    goal[val as usize] = ins.def;
                    depth[val as usize] = block.depth;
                }
            });
        }
    }
    // The phi whose register each value can stay in, and the reads still to come.
    let mut root = vec![NO_VAL; code.values()];
    let mut left = reads.clone();
    // The copies that phis need at the end of each block.
    let mut at_end: Vec<Vec<Ins>> = vec![Vec::new(); code.blocks.len()];
    for (block, needed) in needed.iter().enumerate() {
        let preds = code.blocks[block].preds.clone();
        let body = std::mem::take(&mut code.blocks[block].ins);
        let mut out = Vec::with_capacity(body.len() * 2);
        for (at, mut ins) in body.into_iter().enumerate() {
            if ins.is_phi() {
                let class = code.class(ins.def);
                let web = code.fresh(class);
                for &(input, val) in ins.fixed.iter().flat_map(|fixed| &fixed.uses) {
                    if val != NO_VAL {
                        at_end[preds[input as usize] as usize].push(copy(class, web, val));
                    }
                }
                out.push(copy(class, ins.def, web));
                root[ins.def as usize] = ins.def;
                continue;
            }
            ins.each_use(|val| {
                if val != NO_VAL {
                    left[val as usize] -= 1;
                }
            });
            let stays = |val: Val, goal: Val| root[val as usize] == goal && left[val as usize] == 0;
            untie(&mut ins, needed[at], &reads, &goal, stays);
            if let (true, Arg::Val(first), true) = (ins.is_tied(), ins.args[0], ins.def != NO_VAL) {
                root[ins.def as usize] = root[first as usize];
            }
            let mut after = Vec::new();
            if let (Op::Shift(_), Arg::Val(count)) = (ins.op, ins.args[1]) {
                out.push(Ins::copy(u32::from(RCX), count));
                ins.args[1] = Arg::Val(u32::from(RCX));
            }
            if let Some(given) = &mut ins.fixed {
                for (reg, val) in &mut given.uses {
                    let reg = u32::from(*reg);
                    out.push(copy(code.class(reg), reg, *val));
                    *val = reg;
                }
                for (reg, val) in &mut given.defs {
                    let reg = u32::from(*reg);
                    after.push(copy(code.class(reg), *val, reg));
                    *val = reg;
                }
            }
            if ins.is_tied() {
                if let Arg::Val(first) = ins.args[0] {
                    out.push(copy(code.class(ins.def), ins.def, first));
                    ins.args[0] = Arg::Val(ins.def);
                }
            }
            out.push(ins);
            out.append(&mut after);
        }
        code.blocks[block].ins = out;
    }
    for (block, mut copies) in code.blocks.iter_mut().zip(at_end) {
        block.ins.append(&mut copies);
    }
}

fn copy(class: Class, def: Val, from: Val) -> Ins {
    let bits = if class == Class::Xmm { 128 } else { 64 };
    Ins::new(Op::Mov, bits, def, [Arg::Val(from), Arg::None, Arg::None])
}

/// Picks the form of an operation that spares a copy.
fn untie(
    ins: &mut Ins,
    flags: bool,
    reads: &[u32],
    goal: &[Val],
    stays: impl Fn(Val, Val) -> bool,
) {
    let [first, second, _] = ins.args;
    let swaps = match ins.op {
        Op::Alu(Alu::Add | Alu::And | Alu::Or | Alu::Xor) | Op::Mul => ins.bits >= 32,
        Op::FAlu("addsd" | "addss" | "mulsd" | "mulss" | "addpd" | "mulpd") => true,
        Op::FAlu("paddb" | "paddw" | "paddd" | "paddq" | "pand" | "por" | "pxor") => true,
        Op::FAlu("pcmpeqb" | "pcmpeqd" | "pmaxub" | "pminub") => true,
        _ => false,
    };
    if let (true, Arg::Val(one), Arg::Val(two)) = (swaps, first, second) {
        let goal = goal[ins.def as usize];
        let better = reads[one as usize] > 1 && reads[two as usize] == 1;
        let leads = |val: Val| goal != NO_VAL && stays(val, goal);
        if goal != one && !leads(one) && (goal == two || leads(two) || better) {
            ins.args = [second, first, Arg::None];
        }
    }
    let Arg::Val(base) = ins.args[0] else { return };
    if flags || ins.bits != 64 || reads[base as usize] < 2 {
        return;
    }
    let (index, scale, disp, base) = match (ins.op, ins.args[1]) {
        (Op::Alu(Alu::Add), Arg::Val(index)) => (index, 1, 0, Base::Val(base)),
        (Op::Alu(Alu::Add), Arg::Imm(imm)) => (NO_VAL, 1, imm, Base::Val(base)),
        (Op::Alu(Alu::Sub), Arg::Imm(imm)) if imm > i64::from(i32::MIN) => {
            (NO_VAL, 1, -imm, Base::Val(base))
        }
        (Op::Shift("shl"), Arg::Imm(by @ 1..=3)) => (base, 1 << by, 0, Base::None),
        _ => return,
    };
    ins.op = Op::Lea;
    ins.args = [
        Arg::Mem(Mem {
            base,
            index,
            scale,
            disp,
        }),
        Arg::None,
        Arg::None,
    ];
}

/// Which blocks only lead to a fault.
pub fn cold(code: &Code) -> Vec<bool> {
    let mut cold: Vec<bool> = code
        .blocks
        .iter()
        .map(|block| block.term == Term::Trap)
        .collect();
    let mut changed = true;
    while changed {
        changed = false;
        for (at, block) in code.blocks.iter().enumerate() {
            let mut targets = block.term.targets().peekable();
            if !cold[at] && targets.peek().is_some() && targets.all(|to| cold[to as usize]) {
                cold[at] = true;
                changed = true;
            }
        }
    }
    cold
}

/// How likely a condition holds at the end of a block: numbers are seldom
/// negative, equal to a constant or above a great one, and flags in the memory
/// and single bits are seldom set.
fn likely(body: &[Ins], cond: Cond) -> f32 {
    const SELDOM: f32 = 0.35;
    const HARDLY: f32 = 0.1;
    const GREAT: i64 = 4096;
    let Some(test) = body.iter().rev().find(|ins| ins.sets_flags()) else {
        return 0.5;
    };
    let is_flag = |arg: Arg| match arg {
        Arg::Val(val) => body.iter().any(|ins| ins.def == val && ins.kind.is_truth()),
        _ => test.kind.is_truth(),
    };
    let is_bit = matches!((test.op, test.args[1]), (Op::Test, Arg::Imm(_)));
    if is_bit || test.bits == 8 && is_flag(test.args[0]) {
        let is_one = matches!((test.op, test.args[1]), (Op::Cmp, Arg::Imm(1)));
        return match cond.0 ^ u8::from(is_one) {
            4 => 1.0 - SELDOM,
            5 => SELDOM,
            _ => 0.5,
        };
    }
    let with_zero = match (test.op, test.args) {
        (Op::Test, [one, two, _]) => one == two,
        (Op::Cmp, [_, Arg::Imm(0), _]) => true,
        _ => false,
    };
    let with_number = with_zero || matches!((test.op, test.args[1]), (Op::Cmp, Arg::Imm(_)));
    let with_great = matches!((test.op, test.args[1]), (Op::Cmp, Arg::Imm(GREAT..)));
    match cond.name() {
        "l" | "le" | "b" | "be" if with_great => 1.0 - HARDLY,
        "g" | "ge" | "a" | "ae" if with_great => HARDLY,
        "e" if with_number && test.bits > 8 => SELDOM,
        "ne" if with_number && test.bits > 8 => 1.0 - SELDOM,
        "l" | "s" | "le" if with_zero && test.bits > 8 => SELDOM,
        "ge" | "ns" | "g" if with_zero && test.bits > 8 => 1.0 - SELDOM,
        "b" | "be" if with_number && test.bits > 8 => SELDOM,
        "ae" | "a" if with_number && test.bits > 8 => 1.0 - SELDOM,
        _ => 0.5,
    }
}

/// Whether a block makes room in a full container.
fn grows(code: &Code, block: u32) -> bool {
    let is_growing = |ins: &Ins| match (ins.op, ins.args[0]) {
        (Op::Call, Arg::Symbol(id)) => code.symbols[id as usize].ends_with("_grow"),
        _ => false,
    };
    code.blocks[block as usize].ins.iter().any(is_growing)
}

/// Whether all that follows a way within a loop soon leads back to where the
/// loop begins.
fn turns_back(code: &Code, from: u32, to: u32, cold: &[bool]) -> bool {
    const MOST_STEPS: usize = 12;
    let depth = code.blocks[from as usize].depth;
    let begins = |&pred: &u32| code.blocks[pred as usize].depth < depth;
    let mut open = vec![to];
    for _ in 0..MOST_STEPS {
        let Some(at) = open.pop() else {
            return true;
        };
        let block = &code.blocks[at as usize];
        if depth == 0 || block.depth != depth || block.term.targets().next().is_none() {
            return false;
        }
        let is_start = |at: u32| code.blocks[at as usize].preds.iter().any(begins);
        let is_last = |to: u32| match code.blocks[to as usize].term {
            _ if code.blocks[to as usize].depth != depth => false,
            _ if is_start(to) => true,
            Term::Jump(next) => is_start(next),
            _ => false,
        };
        if !is_start(at) && !block.term.targets().any(is_last) {
            let goes_on = |to: &u32| !cold[*to as usize];
            open.extend(block.term.targets().filter(goes_on));
        }
    }
    open.is_empty()
}

/// The ways out of a block and how often they are taken.
pub fn ways(
    code: &Code,
    block: u32,
    cold: &[bool],
    often: &[f32],
) -> impl Iterator<Item = (u32, f32)> {
    const TURNING: f32 = 0.75;
    let from = &code.blocks[block as usize];
    let share = |to: u32| match cold[to as usize] {
        true => 0.001,
        false if matches!(from.term, Term::Entry(..)) => 1.0,
        false if grows(code, to) => 0.02,
        false if code.blocks[to as usize].depth < from.depth => 0.1,
        false => 1.0,
    };
    let mut ways: Vec<(u32, f32)> = from.term.targets().map(|to| (to, share(to))).collect();
    if let Term::Branch(cond, then, other) = from.term {
        let picks = |to: u32| {
            code.blocks[to as usize]
                .ins
                .last()
                .is_some_and(|ins| ins.op == Op::Pick)
        };
        let guess = match (picks(then), picks(other)) {
            (true, _) => 0.95,
            (_, true) => 0.05,
            _ => {
                let guess = likely(&from.ins, cond);
                let is_range = matches!(cond.name(), "b" | "be" | "a" | "ae");
                let turns = |to| is_range && turns_back(code, block, to, cold);
                match (turns(then), turns(other)) {
                    (true, false) => TURNING,
                    (false, true) => 1.0 - TURNING,
                    _ => guess,
                }
            }
        };
        ways[0].1 *= guess;
        ways[1].1 *= 1.0 - guess;
    }
    if let Term::Entry(parts, ..) = from.term {
        for (way, part) in ways.iter_mut().zip(parts) {
            way.1 *= f32::from(part);
        }
    }
    let all: f32 = ways.iter().map(|(_, share)| share).sum::<f32>().max(1e-6);
    let often = often[block as usize];
    ways.into_iter()
        .map(move |(to, share)| (to, often * share / all))
}

/// How often each block runs for one run of the routine, roughly.
pub fn frequencies(code: &Code, order: &Order, cold: &[bool]) -> Vec<f32> {
    const ROUNDS: f32 = 10.0;
    const MOST: f32 = 1e7;
    let mut often = vec![0f32; code.blocks.len()];
    often[0] = 1.0;
    for (place, &block) in order.blocks.iter().enumerate() {
        let from = &code.blocks[block as usize];
        let entered = from
            .preds
            .iter()
            .any(|&pred| order.at[pred as usize] as usize >= place);
        if entered {
            often[block as usize] = (often[block as usize] * ROUNDS).min(MOST);
        }
        let mine = often[block as usize].max(1e-4);
        often[block as usize] = mine;
        for (to, more) in ways(code, block, cold, &often) {
            if order.at[to as usize] as usize > place {
                often[to as usize] += more;
            }
        }
    }
    often
}

/// Merges a list of spans into another one, or says that they overlap and
/// leaves both as they are.
fn join(one: &mut Vec<Span>, two: &mut Vec<Span>) -> bool {
    const FEW: usize = 8;
    if one.len() < two.len() {
        std::mem::swap(one, two);
        let fits = join(one, two);
        if !fits {
            std::mem::swap(one, two);
        }
        return fits;
    }
    if two.len() * FEW > one.len() {
        let Some(joined) = join_all(one, two) else {
            return false;
        };
        *one = joined;
        two.clear();
        return true;
    }
    let place = |spans: &[Span], start: u32| spans.partition_point(|span| span.0 < start);
    let fits = two.iter().all(|&(start, end)| {
        let at = place(one, start);
        one.get(at).is_none_or(|next| end <= next.0)
            && at.checked_sub(1).is_none_or(|at| one[at].1 <= start)
    });
    for &(start, end) in two.iter().filter(|_| fits) {
        let at = place(one, start);
        let after = one.get(at).is_some_and(|next| next.0 == end);
        let before = at > 0 && one[at - 1].1 == start;
        match (before, after) {
            (true, true) => one[at - 1].1 = one.remove(at).1,
            (true, false) => one[at - 1].1 = end,
            (false, true) => one[at].0 = start,
            (false, false) => one.insert(at, (start, end)),
        }
    }
    if fits {
        two.clear();
    }
    fits
}

/// Merges two lists of spans, or says that they overlap.
fn join_all(one: &[Span], two: &[Span]) -> Option<Vec<Span>> {
    let mut out: Vec<Span> = Vec::with_capacity(one.len() + two.len());
    let (mut a, mut b) = (one.iter().peekable(), two.iter().peekable());
    loop {
        let next = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) if x.0 <= y.0 => a.next(),
            (_, Some(_)) => b.next(),
            (Some(_), None) => a.next(),
            (None, None) => return Some(out),
        };
        let &(start, end) = next?;
        match out.last_mut() {
            Some(last) if start < last.1 => return None,
            Some(last) if start == last.1 => last.1 = end,
            _ => out.push((start, end)),
        }
    }
}

/// The spans that a register is taken for, by their start.
#[derive(Default)]
struct Taken(BTreeMap<u32, u32>);

impl Taken {
    fn is_free(&self, spans: &[Span]) -> bool {
        spans.iter().all(|&(start, end)| {
            self.0
                .range(..end)
                .next_back()
                .is_none_or(|(_, &until)| until <= start)
        })
    }

    fn take(&mut self, spans: &[Span]) {
        self.0.extend(spans.iter().copied());
    }
}

/// What is known about a value when registers are given out.
struct Range {
    spans: Vec<Span>,
    /// How often it is used.
    weight: f32,
    /// How many places use it.
    places: f32,
}

/// The time that passes until each block, where each place takes as long as it
/// runs often.
struct Clock {
    starts: Vec<u32>,
    times: Vec<(f64, f32)>,
}

impl Clock {
    fn new(code: &Code, layout: &[u32], often: &[f32]) -> Self {
        let mut clock = Self {
            starts: Vec::with_capacity(layout.len()),
            times: Vec::with_capacity(layout.len()),
        };
        let (mut next, mut time) = (1u32, 0.0);
        for &block in layout {
            let places = code.blocks[block as usize].ins.len() as u32 + 1;
            let often = match code.blocks[block as usize].term {
                Term::Entry(..) => 0.0,
                _ => often[block as usize],
            };
            clock.starts.push(next * 4);
            clock.times.push((time, often));
            time += f64::from(places * 4) * f64::from(often);
            next += places;
        }
        clock
    }

    fn at(&self, place: u32) -> f64 {
        let block = self.starts.partition_point(|&start| start <= place).max(1) - 1;
        let (time, often) = self.times[block];
        time + f64::from(place.saturating_sub(self.starts[block])) * f64::from(often)
    }

    fn length(&self, span: Span) -> f32 {
        (self.at(span.1) - self.at(span.0)) as f32
    }
}

#[derive(PartialEq)]
struct Turn(f32, Val);

impl Eq for Turn {}

impl Ord for Turn {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0).then(other.1.cmp(&self.1))
    }
}

impl PartialOrd for Turn {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// How far a value has been broken up.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd)]
enum Level {
    Whole,
    /// It is saved around calls.
    Saved,
    /// It stands for a value in the frame within one block.
    Piece,
    /// It is used right away.
    Brief,
}

/// What the rounds of giving out registers know about the values.
struct Progress {
    levels: Vec<Level>,
    /// The places in the frame that values were given.
    slots: HashMap<Val, Mem>,
}

/// Values that got no register, with what they share a place with.
struct Group {
    values: Vec<Val>,
    spans: Vec<Span>,
    weight: f32,
    /// Whether only one place sets them.
    once: bool,
}

/// How the values of a group are set.
#[derive(Clone, Copy, Default)]
struct Setting {
    places: u32,
    often: f32,
    /// Whether it costs no more to set them again than to load them.
    cheap: bool,
}

/// Finds out how the values of each group are set, other than from each other.
fn settings(code: &Code, often: &[f32], groups: &[Group]) -> Vec<Setting> {
    let mut group_of = vec![u32::MAX; code.values()];
    for (at, group) in groups.iter().enumerate() {
        for &val in &group.values {
            group_of[val as usize] = at as u32;
        }
    }
    let start = Setting {
        cheap: true,
        ..Setting::default()
    };
    let mut found = vec![start; groups.len()];
    for (block, often) in code.blocks.iter().zip(often) {
        for ins in &block.ins {
            ins.each_def(|val| {
                let group = group_of[val as usize];
                if group != u32::MAX
                    && !is_copy_within(ins, |from| group_of[from as usize] == group)
                {
                    let setting = &mut found[group as usize];
                    setting.places += 1;
                    setting.often += often;
                    setting.cheap &= is_cheap(ins);
                }
            });
        }
    }
    for (setting, group) in found.iter_mut().zip(groups) {
        setting.cheap &= group.values.len() == 1 && setting.places == 1;
    }
    found
}

fn is_copy_within(ins: &Ins, is_within: impl Fn(Val) -> bool) -> bool {
    ins.op == Op::Mov && ins.bits >= 64 && matches!(ins.args[0], Arg::Val(from) if is_within(from))
}

/// Whether an instruction can run again instead of a load of its result.
fn is_cheap(ins: &Ins) -> bool {
    match (ins.op, ins.args[0]) {
        (Op::Mov, Arg::Imm(_)) | (Op::FZero, _) => true,
        (Op::Lea, Arg::Mem(mem)) => mem.index == NO_VAL && !matches!(mem.base, Base::Val(_)),
        _ => false,
    }
}

/// Gives each value a register, moving values to the frame until all fit.
pub fn allocate(code: &mut Code, layout: &[u32], often: &[f32]) -> Result<Vec<u8>, String> {
    const MOST_ROUNDS: usize = 24;
    let mut progress = Progress {
        levels: vec![Level::Whole; code.values()],
        slots: HashMap::default(),
    };
    for _ in 0..MOST_ROUNDS {
        let lost = match give(code, layout, often, &progress.levels) {
            Ok(homes) => return Ok(homes),
            Err(lost) if lost.is_empty() => return Err("out of registers".into()),
            Err(lost) => lost,
        };
        let calls = call_places(code, layout, often);
        let (mut around, mut moved) = (Vec::new(), Vec::new());
        let settings = settings(code, often, &lost);
        for (mut group, setting) in lost.into_iter().zip(settings) {
            let whole = |&val: &Val| progress.levels[val as usize] == Level::Whole;
            let runs = crossed(&calls, &group.spans);
            group.once = setting.places == 1;
            let cost = match group.once {
                true => runs + setting.often,
                false => 2.0 * runs,
            };
            let fits = !setting.cheap && group.values.iter().all(whole);
            if fits && runs > 0.0 && cost < group.weight * 0.8 {
                around.push(group);
            } else {
                moved.push(group);
            }
        }
        if !around.is_empty() {
            save_around_calls(code, layout, &around, &mut progress);
        }
        if !moved.is_empty() {
            spill(code, layout, &moved, &mut progress);
        }
    }
    Err("too many rounds of spilling".into())
}

/// The places of the calls and how often they run.
fn call_places(code: &Code, layout: &[u32], often: &[f32]) -> Vec<(u32, f32)> {
    let mut places = Vec::new();
    let mut next = 1u32;
    for &block in layout {
        let body = &code.blocks[block as usize].ins;
        for (at, ins) in body.iter().enumerate() {
            if ins.is_full_call() {
                places.push(((next + at as u32) * 4, often[block as usize]));
            }
        }
        next += body.len() as u32 + 1;
    }
    places
}

/// How often calls run while a value is held.
fn crossed(calls: &[(u32, f32)], spans: &[Span]) -> f32 {
    let mut sum = 0.0;
    for &(start, end) in spans {
        let from = calls.partition_point(|&(place, _)| place < start);
        let inside = calls[from..]
            .iter()
            .take_while(|&&(place, _)| place + 2 < end);
        sum += inside.map(|&(_, often)| often).sum::<f32>();
    }
    sum
}

/// Keeps values in the frame while calls run, and in a register otherwise.
fn save_around_calls(code: &mut Code, layout: &[u32], groups: &[Group], progress: &mut Progress) {
    let mut column = vec![u32::MAX; code.values()];
    let mut values = Vec::new();
    let mut once = Vec::new();
    for group in groups {
        let slot = new_slot(code, group.values[0]);
        once.extend(group.values.iter().map(|_| group.once));
        for &val in &group.values {
            column[val as usize] = values.len() as u32;
            values.push((val, slot));
            progress.levels[val as usize] = Level::Saved;
            progress.slots.insert(val, slot);
        }
    }
    let number_of = |val: Val| Some(column[val as usize]).filter(|&at| at != u32::MAX);
    let live_out = live_out(code, layout, values.len(), &number_of);
    store_once(code, &values, &once, &number_of);
    for block in 0..code.blocks.len() {
        if !code.blocks[block].ins.iter().any(|ins| ins.is_full_call()) {
            continue;
        }
        let body = std::mem::take(&mut code.blocks[block].ins);
        // The values that are needed after each call.
        let mut live: Vec<u32> = Vec::new();
        live_out.each(block, |at| live.push(at as u32));
        let mut across: Vec<Vec<u32>> = Vec::new();
        let ends: Vec<u32> = live.clone();
        for ins in body.iter().rev() {
            ins.each_def(|val| {
                if let Some(at) = number_of(val) {
                    live.retain(|&other| other != at);
                }
            });
            if ins.is_full_call() {
                across.push(live.clone());
            }
            ins.each_use(|val| {
                if let Some(at) = number_of(val).filter(|at| !live.contains(at)) {
                    live.push(at);
                }
            });
        }
        let mut out = Vec::with_capacity(body.len() + 8);
        // The values that are only in the frame, and the ones also there.
        let mut away: Vec<u32> = Vec::new();
        let mut stored: Vec<u32> = Vec::new();
        let bits = |code: &Code, val: Val| match code.class(val) {
            Class::Xmm => 128,
            Class::Gpr => 64,
        };
        let load = |code: &Code, at: u32| {
            let (val, slot) = values[at as usize];
            Ins::new(
                Op::Mov,
                bits(code, val),
                val,
                [Arg::Mem(slot), Arg::None, Arg::None],
            )
        };
        for ins in body {
            ins.each_use(|val| {
                if let Some(place) = away.iter().position(|&at| Some(at) == number_of(val)) {
                    out.push(load(code, away.swap_remove(place)));
                }
            });
            if ins.is_full_call() {
                for at in across.pop().unwrap_or_default() {
                    let (val, slot) = values[at as usize];
                    if !once[at as usize] && !stored.contains(&at) {
                        let args = [Arg::Mem(slot), Arg::Val(val), Arg::None];
                        out.push(Ins::new(Op::Store, bits(code, val), NO_VAL, args));
                        stored.push(at);
                    }
                    if !away.contains(&at) {
                        away.push(at);
                    }
                }
            }
            ins.each_def(|val| {
                let at = number_of(val);
                away.retain(|&other| Some(other) != at);
                stored.retain(|&other| Some(other) != at);
            });
            out.push(ins);
        }
        for at in away.into_iter().filter(|at| ends.contains(at)) {
            out.push(load(code, at));
        }
        code.blocks[block].ins = out;
    }
}

/// Stores the values that one place sets right there.
fn store_once(
    code: &mut Code,
    values: &[(Val, Mem)],
    once: &[bool],
    number_of: &dyn Fn(Val) -> Option<u32>,
) {
    for block in 0..code.blocks.len() {
        let mut stores = Vec::new();
        for (at, ins) in code.blocks[block].ins.iter().enumerate() {
            ins.each_def(|val| {
                let Some(number) = number_of(val).filter(|&number| once[number as usize]) else {
                    return;
                };
                let slot = values[number as usize].1;
                let same =
                    |from| number_of(from).is_some_and(|from| values[from as usize].1 == slot);
                if !is_copy_within(ins, same) {
                    let bits = if code.class(val) == Class::Xmm {
                        128
                    } else {
                        64
                    };
                    let args = [Arg::Mem(slot), Arg::Val(val), Arg::None];
                    stores.push((at, Ins::new(Op::Store, bits, NO_VAL, args)));
                }
            });
        }
        for (at, store) in stores.into_iter().rev() {
            code.blocks[block].ins.insert(at + 1, store);
        }
    }
}

fn new_slot(code: &mut Code, val: Val) -> Mem {
    let size = if code.class(val) == Class::Xmm { 16 } else { 8 };
    code.objects.push(Object {
        size,
        pinned: None,
        incoming: false,
    });
    Mem {
        base: Base::Object(code.objects.len() as u32 - 1),
        index: NO_VAL,
        scale: 1,
        disp: 0,
    }
}

fn find(parent: &mut [Val], mut val: Val) -> Val {
    while parent[val as usize] != val {
        parent[val as usize] = parent[parent[val as usize] as usize];
        val = parent[val as usize];
    }
    val
}

/// Tries to give every value a register, or lists the ones that got none.
/// in groups that share a place.
fn give(
    code: &Code,
    layout: &[u32],
    often: &[f32],
    levels: &[Level],
) -> Result<Vec<u8>, Vec<Group>> {
    let mut ranges = ranges(code, layout, often);
    let is_brief = |val: Val| levels[val as usize] == Level::Brief;
    let mut parent: Vec<Val> = (0..code.values() as Val).collect();

    // Values that are copies of each other share a place where they can.
    let mut copies: Vec<(f32, Val, Val)> = Vec::new();
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            if let (Op::Mov, 64 | 128, Arg::Val(from)) = (ins.op, ins.bits, ins.args[0]) {
                copies.push((often[at], ins.def, from));
            }
        }
    }
    copies.sort_by(|one, two| two.0.total_cmp(&one.0));
    let mut hints: HashMap<Val, Vec<(Val, f32)>> = HashMap::default();
    for &(weight, def, from) in &copies {
        let (one, two) = (find(&mut parent, def), find(&mut parent, from));
        if one == two {
            continue;
        }
        let given = one < FIRST_VALUE || two < FIRST_VALUE;
        let level = levels[one as usize];
        if !given && level == levels[two as usize] && level < Level::Piece {
            let mut spans = std::mem::take(&mut ranges[one as usize].spans);
            let mut others = std::mem::take(&mut ranges[two as usize].spans);
            let fits = join(&mut spans, &mut others);
            ranges[one as usize].spans = spans;
            ranges[two as usize].spans = others;
            if fits {
                ranges[one as usize].weight += ranges[two as usize].weight;
                ranges[one as usize].places += ranges[two as usize].places;
                parent[two as usize] = one;
                continue;
            }
        }
        hints.entry(one).or_default().push((two, weight));
        hints.entry(two).or_default().push((one, weight));
    }
    // Widening a byte takes no time where it also changes the register.
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            if let (Op::Zext, 8, Arg::Val(from)) = (ins.op, ins.from, ins.args[0]) {
                let (one, two) = (find(&mut parent, ins.def), find(&mut parent, from));
                if one != two {
                    hints.entry(one).or_default().push((two, -often[at] / 2.0));
                    hints.entry(two).or_default().push((one, -often[at] / 2.0));
                }
            }
        }
    }
    let mut wishes: HashMap<Val, Vec<(Val, f32)>> = HashMap::default();
    for (val, list) in hints {
        wishes
            .entry(find(&mut parent, val))
            .or_default()
            .extend(list);
    }

    for val in 0..code.values() as Val {
        parent[val as usize] = find(&mut parent, val);
    }

    let mut taken: Vec<Taken> = (0..32).map(|_| Taken::default()).collect();
    for reg in 0..32 {
        taken[reg].take(&ranges[reg].spans);
    }
    let mut homes = vec![NO_REG; code.values()];
    for (reg, home) in homes.iter_mut().enumerate().take(32) {
        *home = reg as u8;
    }
    let clock = Clock::new(code, layout, often);
    let mut turns = BinaryHeap::new();
    for val in FIRST_VALUE..code.values() as Val {
        let range = &ranges[val as usize];
        if parent[val as usize] != val || range.spans.is_empty() {
            continue;
        }
        let length: f32 = range.spans.iter().map(|&span| clock.length(span)).sum();
        let urgency = if is_brief(val) {
            f32::INFINITY
        } else {
            range.weight / (length + 16.0 * range.weight / range.places)
        };
        turns.push(Turn(urgency, val));
    }
    let mut used = 0u32;
    let mut spilled = Vec::new();
    while let Some(Turn(_, val)) = turns.pop() {
        let spans = &ranges[val as usize].spans;
        let mut wish = [0.0f32; 32];
        for &(other, weight) in wishes.get(&val).into_iter().flatten() {
            let home = homes[parent[other as usize] as usize];
            if let Some(sum) = wish.get_mut(home as usize) {
                *sum += weight;
            }
        }
        let (general, vector): (&[u8], _) = match code.class(val) {
            Class::Gpr => (&GENERAL, 16..16),
            Class::Xmm => (&[], 16..32),
        };
        let choices = general.iter().copied().chain(vector);
        let mut best: Option<(f32, u8)> = None;
        for reg in choices {
            if !taken[reg as usize].is_free(spans) {
                continue;
            }
            // A register that must be saved costs something when first used.
            let saved = super::code::CALL_CLOBBERS >> reg & 1 == 0;
            let cost = if saved && used >> reg & 1 == 0 {
                0.5
            } else {
                0.0
            };
            let gain = wish[reg as usize] - cost;
            if best.is_none_or(|(known, _)| gain > known) {
                best = Some((gain, reg));
            }
        }
        match best {
            Some((_, reg)) => {
                taken[reg as usize].take(spans);
                used |= 1 << reg;
                homes[val as usize] = reg;
            }
            None if is_brief(val) => return Err(Vec::new()),
            None => spilled.push(val),
        }
    }
    if spilled.is_empty() {
        for val in FIRST_VALUE..code.values() as Val {
            homes[val as usize] = homes[parent[val as usize] as usize];
        }
        return Ok(homes);
    }
    let mut groups: HashMap<Val, Vec<Val>> = HashMap::default();
    spilled.iter().for_each(|&val| {
        groups.insert(val, Vec::new());
    });
    for val in FIRST_VALUE..code.values() as Val {
        if let Some(group) = groups.get_mut(&parent[val as usize]) {
            group.push(val);
        }
    }
    let lost = spilled.into_iter().map(|val| Group {
        values: groups.remove(&val).unwrap_or_default(),
        spans: std::mem::take(&mut ranges[val as usize].spans),
        weight: ranges[val as usize].weight,
        once: false,
    });
    Err(lost.collect())
}

/// The numbered values that are needed after each block.
fn live_out(
    code: &Code,
    layout: &[u32],
    columns: usize,
    number_of: &dyn Fn(Val) -> Option<u32>,
) -> Rows {
    let count = code.blocks.len();
    let mut needs = Rows::new(count, columns);
    let mut sets = Rows::new(count, columns);
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_use(|val| {
                if let Some(column) = number_of(val) {
                    if !sets.has(at, column as usize) {
                        needs.put(at, column as usize);
                    }
                }
            });
            ins.each_def(|val| {
                if let Some(column) = number_of(val) {
                    sets.put(at, column as usize);
                }
            });
        }
    }
    let mut live_out = Rows::new(count, columns);
    // The blocks after which something may have changed.
    let mut stale = vec![true; count];
    let mut changed = true;
    while changed {
        changed = false;
        for &block in layout.iter().rev() {
            if !std::mem::take(&mut stale[block as usize]) {
                continue;
            }
            let mut more = false;
            for to in code.blocks[block as usize].term.targets() {
                more |= live_out.join_live(block as usize, to as usize, &sets, &needs);
            }
            for &pred in code.blocks[block as usize].preds.iter().filter(|_| more) {
                stale[pred as usize] = true;
                changed = true;
            }
        }
    }
    live_out
}

/// When each value is needed.
fn ranges(code: &Code, layout: &[u32], often: &[f32]) -> Vec<Range> {
    let count = code.blocks.len();
    // Values that more than one block uses.
    let mut home = vec![u32::MAX; code.values()];
    let mut number = vec![u32::MAX; code.values()];
    let mut shared: Vec<Val> = Vec::new();
    for (at, block) in code.blocks.iter().enumerate() {
        let mut meet = |val: Val| {
            let known = &mut home[val as usize];
            if *known == u32::MAX {
                *known = at as u32;
            } else if *known != at as u32 && number[val as usize] == u32::MAX {
                number[val as usize] = shared.len() as u32;
                shared.push(val);
            }
        };
        for ins in &block.ins {
            ins.each_use(&mut meet);
            ins.each_def(&mut meet);
        }
    }
    let number_of = |val: Val| Some(number[val as usize]).filter(|&at| at != u32::MAX);
    let live_out = live_out(code, layout, shared.len(), &number_of);
    let mut ranges: Vec<Range> = (0..code.values())
        .map(|_| Range {
            spans: Vec::new(),
            weight: 0.0,
            places: 0.0,
        })
        .collect();
    let mut starts = Vec::with_capacity(count);
    let mut next = 1u32;
    for &block in layout {
        starts.push(next);
        next += code.blocks[block as usize].ins.len() as u32 + 1;
    }
    // Goes through the code backwards, so the spans come out in reverse.
    let mut until = vec![0u32; code.values()];
    for (place, &block) in layout.iter().enumerate().rev() {
        let body = &code.blocks[block as usize].ins;
        let first = starts[place] * 4;
        let last = (starts[place] + body.len() as u32) * 4 + 3;
        let weight = often[block as usize];
        let mut open: Vec<Val> = Vec::new();
        live_out.each(block as usize, |column| {
            let val = shared[column];
            until[val as usize] = last + 1;
            open.push(val);
        });
        for (at, ins) in body.iter().enumerate().rev() {
            let here = (starts[place] + at as u32) * 4;
            ins.each_def(|val| {
                let end = std::mem::take(&mut until[val as usize]).max(here + 3);
                add_span(&mut ranges[val as usize].spans, (here + 2, end));
                ranges[val as usize].weight += weight;
                ranges[val as usize].places += 1.0;
            });
            let mut lost = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
            while lost != 0 {
                let reg = lost.trailing_zeros();
                add_span(&mut ranges[reg as usize].spans, (here + 1, here + 3));
                lost &= lost - 1;
            }
            ins.each_use(|val| {
                if until[val as usize] == 0 {
                    until[val as usize] = here + 1;
                    open.push(val);
                }
                ranges[val as usize].weight += weight;
                ranges[val as usize].places += 1.0;
            });
        }
        for val in open {
            let end = std::mem::take(&mut until[val as usize]);
            if end != 0 {
                add_span(&mut ranges[val as usize].spans, (first, end));
            }
        }
    }
    for range in &mut ranges {
        range.spans.reverse();
    }
    ranges
}

/// Adds a span that starts no later than the ones before it.
fn add_span(spans: &mut Vec<Span>, span: Span) {
    match spans.last_mut() {
        Some(last) if span.1 >= last.0 => {
            last.0 = last.0.min(span.0);
            last.1 = last.1.max(span.1);
        }
        _ => spans.push(span),
    }
}

/// Where the values live that got no register.
struct Spilled {
    /// The part of the frame, or how to make the value again.
    slot: HashMap<Val, Mem>,
    again: HashMap<Val, Ins>,
}

/// Moves values to the frame, or makes them again where they are used.
fn spill(code: &mut Code, layout: &[u32], groups: &[Group], progress: &mut Progress) {
    let mut lost = vec![false; code.values()];
    for &val in groups.iter().flat_map(|group| &group.values) {
        lost[val as usize] = true;
    }
    let mut again: HashMap<Val, Option<Ins>> = HashMap::default();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_def(|val| {
            if !lost[val as usize] {
                return;
            }
            let made = is_cheap(ins).then(|| ins.clone());
            let several = again.contains_key(&val);
            again.insert(val, if several { None } else { made });
        });
    }
    let mut spilled = Spilled {
        slot: HashMap::default(),
        again: HashMap::default(),
    };
    let mut same: HashMap<Val, Val> = HashMap::default();
    for group in groups {
        let mut shared = None;
        for &val in &group.values {
            if let Some(Some(made)) = again.remove(&val) {
                spilled.again.insert(val, made);
                continue;
            }
            if let Some(&slot) = progress.slots.get(&val) {
                spilled.slot.insert(val, slot);
                continue;
            }
            match shared {
                Some(first) => {
                    same.insert(val, first);
                }
                None => {
                    shared = Some(val);
                    spilled.slot.insert(val, new_slot(code, val));
                }
            }
        }
    }
    // Values that share a place are one from here on.
    if !same.is_empty() {
        let rename = |val: &mut Val| *val = same.get(val).copied().unwrap_or(*val);
        for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
            ins.each_use_mut(rename);
            ins.each_def_mut(rename);
        }
    }
    let levels = &progress.levels;
    let whole: HashMap<Val, bool> = spilled
        .slot
        .keys()
        .map(|&val| (val, levels[val as usize] < Level::Piece))
        .collect();
    let is_whole = |val: Val| whole.get(&val) == Some(&true);
    let mut later = wanted_later(code, layout, &is_whole);
    let mut ends: Vec<Vec<(Val, Val)>> = vec![Vec::new(); code.blocks.len()];
    for &block in layout {
        let block = block as usize;
        let body = std::mem::take(&mut code.blocks[block].ins);
        let (first, later) = std::mem::take(&mut later[block]);
        let mut pieces = match code.blocks[block].preds[..] {
            [pred] => ends[pred as usize].clone(),
            _ => Vec::new(),
        };
        pieces.retain(|(val, _)| first.contains(val));
        let body = use_pieces(
            code,
            body,
            &spilled,
            &is_whole,
            later,
            &mut pieces,
            progress,
        );
        ends[block] = pieces;
        let mut out = Vec::with_capacity(body.len() + 16);
        for ins in body {
            reload(code, ins, &spilled, &mut out);
        }
        code.blocks[block].ins = out;
        progress.levels.resize(code.values(), Level::Brief);
    }
}

/// The values that are used again before the next call: at the start of a
/// block, and after each of its instructions, the last one first.
type Wanted = (Vec<Val>, Vec<Vec<Val>>);

/// Finds for each block which values it or the blocks that only it leads to
/// use again.
fn wanted_later(code: &Code, layout: &[u32], is_whole: &dyn Fn(Val) -> bool) -> Vec<Wanted> {
    let cold = cold(code);
    let mut all: Vec<Wanted> = vec![(Vec::new(), Vec::new()); code.blocks.len()];
    for &block in layout.iter().rev() {
        let block = block as usize;
        let mut wanted: Vec<Val> = Vec::new();
        for to in code.blocks[block].term.targets().map(|to| to as usize) {
            if code.blocks[to].preds.len() == 1 && (!cold[to] || cold[block]) {
                let more = all[to].0.iter().filter(|val| !wanted.contains(val));
                let more: Vec<Val> = more.copied().collect();
                wanted.extend(more);
            }
        }
        let body = &code.blocks[block].ins;
        let mut later: Vec<Vec<Val>> = Vec::with_capacity(body.len());
        for ins in body.iter().rev() {
            let mut more = Vec::new();
            ins.each_def(|val| {
                if let Some(at) = wanted.iter().position(|&other| other == val) {
                    wanted.swap_remove(at);
                    more.push(val);
                }
            });
            if ins.is_full_call() {
                wanted.clear();
            }
            ins.each_use(|val| {
                if is_whole(val) {
                    if !wanted.contains(&val) {
                        wanted.push(val);
                    } else if ins.def != val && !more.contains(&val) {
                        more.push(val);
                    }
                }
            });
            later.push(more);
        }
        all[block] = (wanted, later);
    }
    all
}

/// Lets the uses of a value in the frame share one register up to the next
/// call.
fn use_pieces(
    code: &mut Code,
    body: Vec<Ins>,
    spilled: &Spilled,
    is_whole: &dyn Fn(Val) -> bool,
    mut later: Vec<Vec<Val>>,
    pieces: &mut Vec<(Val, Val)>,
    progress: &mut Progress,
) -> Vec<Ins> {
    let mut out = Vec::with_capacity(body.len() + 16);
    for mut ins in body {
        let more = later.pop().unwrap_or_default();
        let def = ins.def;
        // A value and its own place in the frame, or another in that place.
        let own = match (ins.op, ins.args) {
            (Op::Mov, [Arg::Mem(slot), ..]) => spilled.slot.get(&def) == Some(&slot),
            (Op::Store, [Arg::Mem(slot), Arg::Val(val), _]) => {
                spilled.slot.get(&val) == Some(&slot)
            }
            (Op::Mov, [Arg::Val(from), ..]) if ins.bits >= 64 => {
                let from = spilled.slot.get(&from);
                from.is_some() && from == spilled.slot.get(&def)
            }
            _ => false,
        };
        if own {
            if def != NO_VAL && ins.args[0] != Arg::Val(def) {
                pieces.retain(|(known, _)| *known != def);
            }
            continue;
        }
        ins.each_use_mut(|val| {
            if !is_whole(*val) {
                return;
            }
            let old = *val;
            if let Some(&(_, piece)) = pieces.iter().find(|(known, _)| *known == old) {
                *val = piece;
            } else if more.contains(&old) {
                let class = code.class(old);
                let piece = code.fresh(class);
                progress.levels.resize(code.values(), Level::Piece);
                let slot = spilled.slot[&old];
                progress.slots.insert(piece, slot);
                let bits = if class == Class::Xmm { 128 } else { 64 };
                out.push(Ins::new(
                    Op::Mov,
                    bits,
                    piece,
                    [Arg::Mem(slot), Arg::None, Arg::None],
                ));
                pieces.push((old, piece));
                *val = piece;
            }
        });
        if ins.is_full_call() {
            pieces.clear();
        }
        let mut store = None;
        if def != NO_VAL && is_whole(def) {
            let known = pieces.iter().position(|(known, _)| *known == def);
            if known.is_some() || more.contains(&def) {
                let class = code.class(def);
                let tied = ins.is_tied();
                let piece = match known {
                    Some(at) if tied => pieces[at].1,
                    _ => {
                        let fresh = code.fresh(class);
                        progress.levels.resize(code.values(), Level::Piece);
                        progress.slots.insert(fresh, spilled.slot[&def]);
                        fresh
                    }
                };
                pieces.retain(|(known, _)| *known != def);
                pieces.push((def, piece));
                ins.def = piece;
                let bits = if class == Class::Xmm { 128 } else { 64 };
                let args = [Arg::Mem(spilled.slot[&def]), Arg::Val(piece), Arg::None];
                store = Some(Ins::new(Op::Store, bits, NO_VAL, args));
            }
        }
        out.push(ins);
        out.extend(store);
    }
    out
}

fn is_spill(spilled: &Spilled, val: Val) -> bool {
    spilled.slot.contains_key(&val) || spilled.again.contains_key(&val)
}

/// Rewrites an instruction whose operands may live in the frame.
fn reload(code: &mut Code, mut ins: Ins, spilled: &Spilled, out: &mut Vec<Ins>) {
    let mut any = false;
    ins.each_use(|val| any |= is_spill(spilled, val));
    ins.each_def(|val| any |= is_spill(spilled, val));
    if !any {
        out.push(ins);
        return;
    }
    if ins.def != NO_VAL && spilled.again.contains_key(&ins.def) {
        return;
    }
    // Loads and stores of a value's own place.
    let own = match (ins.op, ins.args) {
        (Op::Mov, [Arg::Mem(slot), ..]) => spilled.slot.get(&ins.def) == Some(&slot),
        (Op::Store, [Arg::Mem(slot), Arg::Val(val), _]) => spilled.slot.get(&val) == Some(&slot),
        _ => false,
    };
    if own {
        return;
    }
    if let (Op::Mov, Arg::Val(from)) = (ins.op, ins.args[0]) {
        let slots = (spilled.slot.get(&ins.def), spilled.slot.get(&from));
        if slots.0.is_some() && slots.0 == slots.1 && ins.bits >= 64 {
            return;
        }
    }
    let width = |code: &Code, val: Val| {
        if code.class(val) == Class::Xmm {
            128
        } else {
            64
        }
    };
    let has_mem = ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));

    // A copy to the frame, or an operation right on it.
    if let Some(&slot) = spilled.slot.get(&ins.def).filter(|_| ins.def != NO_VAL) {
        let bits = width(code, ins.def);
        let short = |arg: Arg| match arg {
            Arg::Imm(imm) => i32::try_from(imm).is_ok(),
            Arg::Val(val) => !is_spill(spilled, val),
            _ => false,
        };
        let on_frame = match ins.op {
            Op::Mov if ins.bits == bits && short(ins.args[0]) => Some((Op::Store, ins.args[0])),
            Op::Alu(kind)
                if ins.bits == 64 && ins.args[0] == Arg::Val(ins.def) && short(ins.args[1]) =>
            {
                Some((Op::AluMem(kind), ins.args[1]))
            }
            _ => None,
        };
        if let Some((op, value)) = on_frame {
            out.push(Ins::new(
                op,
                bits,
                NO_VAL,
                [Arg::Mem(slot), value, Arg::None],
            ));
            return;
        }
    }
    // One operand can be read from the frame directly.
    let can_read = match ins.op {
        Op::Mov => Some(0),
        Op::Zext | Op::Sext => Some(0),
        Op::Convert(name) if !matches!(name, "movd" | "movq" | "pmovmskb") => Some(0),
        Op::Alu(_) | Op::Mul | Op::FAlu(_) | Op::FCmp(_) | Op::Cmov(_) => Some(1),
        Op::Cmp if matches!(ins.args[1], Arg::Imm(_)) => Some(0),
        Op::Cmp => Some(1),
        Op::Test if matches!(ins.args[1], Arg::Imm(_)) => Some(0),
        _ => None,
    };
    if let (Some(at), false) = (can_read, has_mem) {
        if let Arg::Val(val) = ins.args[at] {
            let alone = (0..3).all(|other| other == at || ins.args[other] != Arg::Val(val));
            if let (Some(&slot), true, true) = (spilled.slot.get(&val), alone, ins.def != val) {
                ins.args[at] = Arg::Mem(slot);
            }
        }
    }
    let mut fresh: Vec<(Val, Val)> = Vec::new();
    let mut load = Vec::new();
    ins.each_use_mut(|val| {
        if !is_spill(spilled, *val) {
            return;
        }
        if let Some(&(_, known)) = fresh.iter().find(|(old, _)| old == val) {
            *val = known;
            return;
        }
        let class = code.class(*val);
        let made = code.fresh(class);
        load.push(match (spilled.again.get(val), spilled.slot.get(val)) {
            (Some(again), _) => Ins {
                def: made,
                ..again.clone()
            },
            (_, Some(&slot)) => {
                let bits = if class == Class::Xmm { 128 } else { 64 };
                Ins::new(Op::Mov, bits, made, [Arg::Mem(slot), Arg::None, Arg::None])
            }
            _ => return,
        });
        fresh.push((*val, made));
        *val = made;
    });
    let mut store = None;
    if let Some(&slot) = spilled.slot.get(&ins.def).filter(|_| ins.def != NO_VAL) {
        let class = code.class(ins.def);
        let made = match fresh.iter().find(|(old, _)| *old == ins.def) {
            Some(&(_, known)) => known,
            None => code.fresh(class),
        };
        let bits = if class == Class::Xmm { 128 } else { 64 };
        ins.def = made;
        store = Some(Ins::new(
            Op::Store,
            bits,
            NO_VAL,
            [Arg::Mem(slot), Arg::Val(made), Arg::None],
        ));
    }
    out.append(&mut load);
    out.push(ins);
    out.extend(store);
}

/// The registers that a routine has to keep for its caller.
pub fn kept(homes: &[u8], code: &Code) -> Vec<u8> {
    let mut used = 0u32;
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_def(|val| {
            if homes[val as usize] != NO_REG {
                used |= 1 << homes[val as usize];
            }
        });
    }
    let keep = |reg: &u8| super::code::CALL_CLOBBERS >> *reg & 1 == 0 && used >> *reg & 1 != 0;
    GENERAL.into_iter().filter(keep).collect()
}
