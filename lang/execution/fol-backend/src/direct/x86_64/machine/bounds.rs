//! Finds between which numbers values lie, and decides the branches that this
//! settles.

use super::code::{Alu, Arg, Base, Block, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL, RAX, RDX};
use super::passes::flags_live_in;
use super::region::{Kind, Shape};
use super::ssa::{prune, split_edges, Order};
use fol_types::tables::HashMap;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// The least and the greatest value, read as signed 64-bit numbers.
type Range = (i64, i64);

const FULL: Range = (i64::MIN, i64::MAX);
const LOW_HALF: Range = (0, u32::MAX as i64);

/// A comparison that held on the way to a block.
type Fact = (Cond, Arg, Arg, u16);

/// What a value is less than, and by which kind of comparison.
type Below = (Cond, Arg);

/// Decides branches and conditional moves by the ranges of values.
/// The last time, comparisons whose flags are there already go too.
pub fn decide_branches(code: &mut Code, last: bool) -> bool {
    const MOST: usize = 80;
    const EXACT: usize = 2;
    const STEPPED: usize = 7;
    const PLAIN: usize = 12;
    split_edges(code);
    let order = Order::new(code);
    let plan = Plan::new(code, &order);
    let steps = steps_of(code);
    let mut assumed = vec![None; plan.phis];
    let mut stable = false;
    for round in 0..MOST {
        let aim = if round < PLAIN { Aim::Ranges } else { Aim::Far };
        let seen = Walk::new(&plan, &assumed, aim).run().seen;
        stable = true;
        for (old, new) in assumed.iter_mut().zip(seen) {
            let grown = join(*old, new);
            if grown != *old {
                stable = false;
                *old = match (*old, grown) {
                    (Some(old), Some(new)) if round >= EXACT => {
                        let steps = if round < STEPPED { &steps[..] } else { &[] };
                        Some(widen(old, new, steps))
                    }
                    _ => grown,
                };
            }
        }
        if stable {
            break;
        }
    }
    if !stable {
        return false;
    }
    let (closer, below) = tighten(&plan, assumed);
    let merged = merged_facts(code, &order, below);
    let Walk {
        decided,
        chosen,
        repeated,
        ..
    } = Walk::new(&plan, &closer, Aim::Ways).knowing(&merged).run();
    let wanted = flags_live_in(code);
    for (block, at) in repeated.into_iter().filter(|_| last) {
        let body = &code.blocks[block as usize];
        if !body.term.targets().any(|to| wanted[to as usize]) {
            code.blocks[block as usize].ins[at] = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
        }
    }
    let changed = !decided.is_empty() || !chosen.is_empty();
    for (block, at, side) in chosen {
        let ins = &mut code.blocks[block as usize].ins[at];
        let args = [ins.args[side], Arg::None, Arg::None];
        *ins = Ins::new(Op::Mov, ins.bits, ins.def, args);
    }
    for (block, to) in decided {
        code.blocks[block as usize].term = Term::Jump(to);
    }
    if last {
        for block in &mut code.blocks {
            block.ins.retain(|ins| ins.op != Op::Nop);
        }
    }
    if changed {
        prune(code);
    }
    changed
}

/// Finds closer ranges of the phis, and what the phis are less than. Whatever
/// goes in, only ranges come out that their inputs stay in.
fn tighten(
    plan: &Plan<'_>,
    mut known: Vec<Option<Range>>,
) -> (Vec<Option<Range>>, BTreeMap<Val, Vec<Below>>) {
    const STEPS: usize = 3;
    const REPAIRS: usize = 4;
    let first = Walk::new(plan, &known, Aim::Limits).run();
    let (mut next, mut below) = (first.seen, first.below);
    for _ in 0..STEPS {
        if next == known {
            break;
        }
        let mut found = None;
        for _ in 0..REPAIRS {
            let walk = Walk::new(plan, &next, Aim::Limits).run();
            let (seen, limits) = (walk.seen, walk.below);
            let mut holds = true;
            for ((new, seen), old) in next.iter_mut().zip(&seen).zip(&known) {
                if join(*new, *seen) != *new {
                    *new = *old;
                    holds = false;
                }
            }
            if holds {
                found = Some((seen, limits));
                break;
            }
        }
        let Some((seen, limits)) = found else {
            break;
        };
        known = std::mem::replace(&mut next, seen);
        below = limits;
    }
    (known, below)
}

/// The facts about phis that hold whichever way their blocks were reached, by
/// block. The other side of each comparison has to be the same on all ways.
fn merged_facts(code: &Code, order: &Order, below: BTreeMap<Val, Vec<Below>>) -> Vec<Vec<Fact>> {
    let mut home = vec![0u32; code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_def(|val| home[val as usize] = at as u32);
        }
    }
    let mut facts = vec![Vec::new(); code.blocks.len()];
    for (phi, limits) in below {
        let block = home[phi as usize];
        for (cond, limit) in limits {
            let same = match limit {
                Arg::Val(val) => {
                    let from = home[val as usize];
                    from != block && order.dominates(from, block)
                }
                _ => false,
            };
            if same {
                facts[block as usize].push((cond, Arg::Val(phi), limit, 64));
            }
        }
    }
    facts
}

fn join(one: Option<Range>, two: Option<Range>) -> Option<Range> {
    match (one, two) {
        (Some(one), Some(two)) => Some((one.0.min(two.0), one.1.max(two.1))),
        (one, two) => one.or(two),
    }
}

/// The numbers next to which loops may end.
fn steps_of(code: &Code) -> Vec<i64> {
    let mut steps = Vec::new();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Cmp, Arg::Imm(imm @ 1..)) = (ins.op, ins.args[1]) {
            steps.extend([imm - 1, imm]);
        }
    }
    steps.sort_unstable();
    steps.dedup();
    steps
}

/// Lets a range grow far at once, so that it settles soon.
fn widen(old: Range, new: Range, steps: &[i64]) -> Range {
    let low = match new.0 {
        low if low >= old.0 => old.0,
        0.. => 0,
        _ => i64::MIN,
    };
    let next = steps.partition_point(|&step| step < new.1);
    let high = match new.1 > old.1 {
        true => steps.get(next).copied().unwrap_or(i64::MAX),
        false => old.1,
    };
    (low, high)
}

/// The range of a result, or everything if it can wrap around.
fn exact(low: i128, high: i128) -> Range {
    match (i64::try_from(low), i64::try_from(high)) {
        (Ok(low), Ok(high)) => (low, high),
        _ => FULL,
    }
}

/// What a walk is made for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aim {
    /// The ranges of phis only.
    Ranges,
    /// The same, with what the walk found on the way to a phi.
    Far,
    /// Also what the inputs of phis are less than.
    Limits,
    /// The branches and comparisons that the ranges settle.
    Ways,
}

/// What all walks through the same code share.
struct Plan<'a> {
    code: &'a Code,
    children: Vec<Vec<u32>>,
    /// The number of each value that is a phi.
    number: Vec<u32>,
    phis: usize,
    /// The values that are the lesser of two others, read with signs.
    lesser: HashMap<Val, [Arg; 2]>,
    room: RefCell<Room>,
}

/// Lists by value that one walk hands on to the next one.
#[derive(Default)]
struct Room {
    now: Vec<Option<Range>>,
    offsets: Vec<Option<(Val, i64)>>,
    facts: Facts,
}

impl<'a> Plan<'a> {
    fn new(code: &'a Code, order: &Order) -> Self {
        let mut number = vec![u32::MAX; code.values()];
        let mut phis = 0;
        for block in &code.blocks {
            for phi in block.ins.iter().filter(|ins| ins.is_phi()) {
                number[phi.def as usize] = phis;
                phis += 1;
            }
        }
        let room = Room {
            now: vec![None; code.values()],
            offsets: vec![None; code.values()],
            facts: Facts {
                last: vec![Facts::NONE; code.values()],
                ..Facts::default()
            },
        };
        Self {
            code,
            children: order.children(),
            number,
            phis: phis as usize,
            lesser: lesser_of(code),
            room: RefCell::new(room),
        }
    }
}

/// Finds the conditional moves that choose the lesser of what was compared.
fn lesser_of(code: &Code) -> HashMap<Val, [Arg; 2]> {
    let mut lesser = HashMap::default();
    for block in &code.blocks {
        let mut test = None;
        for ins in &block.ins {
            if let (Op::Cmov(cond), 64, Some((one, two))) = (ins.op, ins.bits, test) {
                let [other, taken, _] = ins.args;
                let is_lesser = match cond.name() {
                    "l" | "le" => (taken, other) == (one, two),
                    "g" | "ge" => (taken, other) == (two, one),
                    _ => false,
                };
                if is_lesser {
                    lesser.insert(ins.def, [one, two]);
                }
            }
            if ins.sets_flags() {
                test = compared(ins).filter(|_| ins.bits == 64);
            }
        }
    }
    lesser
}

/// The comparisons that hold on the way to a block, and those among them that
/// say something about a value.
#[derive(Default)]
struct Facts {
    list: Vec<Fact>,
    /// The values that each fact is about, with the fact before it for each.
    links: Vec<[(Val, u32); 4]>,
    /// The last fact for each value.
    last: Vec<u32>,
    /// The facts that some value is above a number.
    above: Vec<u32>,
}

impl Facts {
    const NONE: u32 = u32::MAX;

    /// Adds a fact, which is also about the values that its own lie next to.
    fn push(&mut self, fact: Fact, offsets: &[Option<(Val, i64)>]) {
        let at = self.list.len() as u32;
        let mut links = [(NO_VAL, Self::NONE); 4];
        for (side, arg) in [fact.1, fact.2].into_iter().enumerate() {
            let Arg::Val(val) = arg else {
                continue;
            };
            let next_to = offsets[val as usize].map_or(NO_VAL, |(from, _)| from);
            for (way, val) in [val, next_to].into_iter().enumerate() {
                if val != NO_VAL && links.iter().all(|&(known, _)| known != val) {
                    links[side * 2 + way] = (val, self.last[val as usize]);
                    self.last[val as usize] = at;
                }
            }
        }
        let turned = fact.0.swapped().is_some_and(|cond| cond.0 == L);
        if turned && fact.3 == 64 && matches!(fact.2, Arg::Imm(_)) {
            self.above.push(at);
        }
        self.list.push(fact);
        self.links.push(links);
    }

    fn truncate(&mut self, len: usize) {
        while self.list.len() > len {
            self.list.pop();
            for (val, before) in self.links.pop().into_iter().flatten() {
                if val != NO_VAL {
                    self.last[val as usize] = before;
                }
            }
        }
        while self.above.last().is_some_and(|&at| at as usize >= len) {
            self.above.pop();
        }
    }

    /// The numbers of the facts about a value, the last one first.
    fn numbers(&self, val: Val) -> impl Iterator<Item = u32> + '_ {
        let known = |at: u32| Some(at).filter(|&at| at != Self::NONE);
        std::iter::successors(known(self.last[val as usize]), move |&at| {
            let links = &self.links[at as usize];
            let link = links.iter().find(|(about, _)| *about == val)?;
            known(link.1)
        })
    }

    fn about(&self, val: Val) -> impl Iterator<Item = &Fact> + '_ {
        self.numbers(val).map(|at| &self.list[at as usize])
    }
}

struct Walk<'a> {
    plan: &'a Plan<'a>,
    code: &'a Code,
    aim: Aim,
    /// The ranges on the way to the current block.
    now: Vec<Option<Range>>,
    /// The ranges of the phis by their number.
    assumed: &'a [Option<Range>],
    /// What the inputs of each phi can be, by the number of the phi.
    seen: Vec<Option<Range>>,
    undo: Vec<(Val, Option<Range>)>,
    facts: Facts,
    /// The operations that did not overflow on the way, and how often each
    /// one is among them.
    fitted: Vec<(Op, [Arg; 3], u16)>,
    fits: HashMap<(Op, [Arg; 3], u16), u32>,
    decided: Vec<(u32, u32)>,
    /// The conditional moves that always choose the same operand.
    chosen: Vec<(u32, usize, usize)>,
    /// The comparisons with zero that follow an operation with the same flags.
    repeated: Vec<(u32, usize)>,
    /// The values that are another one plus a constant.
    offsets: Vec<Option<(Val, i64)>>,
    /// What all inputs of a phi were found to be less than.
    below: BTreeMap<Val, Vec<Below>>,
    /// The facts that hold from the start of each block.
    merged: &'a [Vec<Fact>],
}

impl<'a> Walk<'a> {
    fn new(plan: &'a Plan<'a>, assumed: &'a [Option<Range>], aim: Aim) -> Self {
        let Room {
            now,
            offsets,
            facts,
        } = plan.room.take();
        Self {
            plan,
            code: plan.code,
            aim,
            now,
            assumed,
            seen: vec![None; plan.phis],
            undo: Vec::new(),
            facts,
            fitted: Vec::new(),
            fits: HashMap::default(),
            decided: Vec::new(),
            chosen: Vec::new(),
            repeated: Vec::new(),
            offsets,
            below: BTreeMap::new(),
            merged: &[],
        }
    }

    fn knowing(mut self, merged: &'a [Vec<Fact>]) -> Self {
        self.merged = merged;
        self
    }

    /// What a value is known to be less than at this point.
    fn limits_of(&self, val: Val) -> Vec<Below> {
        let constant = match self.now[val as usize] {
            Some((low, high)) if low == high => Some(low),
            _ => None,
        };
        let is_it = |arg: Arg| match arg {
            Arg::Val(other) => other == val,
            Arg::Imm(imm) => constant.is_some_and(|constant| constant <= imm),
            _ => false,
        };
        let less = |cond: Cond| matches!(cond.0, B | L);
        let mut numbers: Vec<u32> = self.facts.numbers(val).collect();
        if constant.is_some() {
            numbers.extend(&self.facts.above);
            numbers.sort_unstable();
            numbers.dedup();
        } else {
            numbers.reverse();
        }
        let facts = numbers.iter().map(|&at| &self.facts.list[at as usize]);
        let limits = facts
            .filter(|fact| fact.3 == 64)
            .filter_map(|&(cond, a, b, _)| {
                if less(cond) && a == Arg::Val(val) {
                    return Some((cond, b));
                }
                let turned = cond.swapped()?;
                let fits = turned.0 == L || b == Arg::Val(val);
                (less(turned) && fits && is_it(b)).then_some((turned, a))
            });
        limits.collect()
    }

    fn run(mut self) -> Self {
        let children = &self.plan.children;
        let mut open = vec![(0u32, 0usize, 0usize, 0usize, 0usize)];
        self.visit(0);
        while let Some((block, next, undo, facts, fitted)) = open.pop() {
            if let Some(&child) = children[block as usize].get(next) {
                open.push((block, next + 1, undo, facts, fitted));
                let (facts, fitted) = (self.facts.list.len(), self.fitted.len());
                open.push((child, 0, self.undo.len(), facts, fitted));
                self.enter(child);
                self.visit(child);
                continue;
            }
            while self.undo.len() > undo {
                let Some((val, old)) = self.undo.pop() else {
                    break;
                };
                self.now[val as usize] = old;
            }
            self.facts.truncate(facts);
            for old in self.fitted.drain(fitted..) {
                if let Some(count) = self.fits.get_mut(&old) {
                    *count -= 1;
                }
            }
        }
        self.facts.truncate(0);
        self.plan.room.replace(Room {
            now: std::mem::take(&mut self.now),
            offsets: std::mem::take(&mut self.offsets),
            facts: std::mem::take(&mut self.facts),
        });
        self
    }

    /// Takes in what the branch to a block says.
    fn enter(&mut self, block: u32) {
        let [pred] = self.code.blocks[block as usize].preds[..] else {
            return;
        };
        let from = &self.code.blocks[pred as usize];
        let Term::Branch(cond, then, other) = from.term else {
            return;
        };
        if then == other {
            return;
        }
        let cond = if then == block { cond } else { cond.not() };
        let Some(test) = from.ins.iter().rev().find(|ins| ins.sets_flags()) else {
            return;
        };
        let loads = test.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
        if cond.0 == 1 && test.def != NO_VAL && !loads {
            let operation = (test.op, self.settled(test.args), test.bits);
            self.fitted.push(operation);
            *self.fits.entry(operation).or_default() += 1;
        }
        if cond.0 == 1 && test.def != NO_VAL && test.bits == 64 {
            if let Some((low, high)) = self.result(test) {
                let (least, most) = (i128::from(i64::MIN), i128::from(i64::MAX));
                let range = (
                    low.clamp(least, most) as i64,
                    high.clamp(least, most) as i64,
                );
                self.set(test.def, Some(range));
                self.narrow_input(test, range);
            }
            return;
        }
        let Some((one, two)) = compared(test) else {
            return;
        };
        if !matches!(one, Arg::Mem(_)) && !matches!(two, Arg::Mem(_)) {
            self.facts.push((cond, one, two, test.bits), &self.offsets);
        }
        let (Some(a), Some(b)) = (self.operand(one, test.bits), self.operand(two, test.bits))
        else {
            // Nothing gets here before both sides are known.
            for arg in [one, two] {
                if let (Arg::Val(val), 64) = (arg, test.bits) {
                    self.set(val, None);
                }
            }
            return;
        };
        let (a, b) = refine(cond, a, b);
        for (arg, range) in [(one, a), (two, b)] {
            if let Arg::Val(val) = arg {
                self.set(val, range);
            }
        }
    }

    /// Takes in what a sum that fits says about its first operand.
    fn narrow_input(&mut self, test: &Ins, sum: Range) {
        let Some((val, by)) = offset_of(test) else {
            return;
        };
        let Some((low, high)) = self.now[val as usize] else {
            return;
        };
        let range = (
            low.max(sum.0.saturating_sub(by)),
            high.min(sum.1.saturating_sub(by)),
        );
        if range.0 <= range.1 {
            self.set(val, Some(range));
        }
    }

    /// The value that an operand lies above by a constant, without wrapping.
    fn origin(&self, arg: Arg) -> Option<(Val, i64)> {
        let Arg::Val(val) = arg else {
            return None;
        };
        let Some((from, by)) = self.offsets[val as usize] else {
            return Some((val, 0));
        };
        let (low, high) = self.now[from as usize]?;
        let fits = low.checked_add(by).is_some() && high.checked_add(by).is_some();
        Some(if fits { (from, by) } else { (val, 0) })
    }

    /// Whether a value is never above another one, read with signs.
    fn is_at_most(&self, one: Arg, two: Arg) -> bool {
        const DEEPEST: usize = 4;
        let mut open = vec![one];
        for _ in 0..DEEPEST {
            if open.contains(&two) {
                return true;
            }
            let lesser = open.iter().filter_map(|arg| match arg {
                Arg::Val(val) => self.plan.lesser.get(val),
                _ => None,
            });
            open = lesser.flatten().copied().collect();
        }
        false
    }

    /// Whether a known comparison of a value nearby shows that `one` is less.
    fn is_less(&self, test: &Ins, cond: Cond, one: Arg, two: Arg) -> Option<bool> {
        let asked = cond.0 & !1;
        if test.bits != 64 || !matches!(asked, B | L) {
            return None;
        }
        let (from, by) = self.origin(one)?;
        let (low, _) = self.now[from as usize]?;
        if asked == B && low.checked_add(by)? < 0 {
            return None;
        }
        let limit = self.operand(two, 64)?;
        // Below a number that is not negative, both kinds of less are the same.
        let same = |known: u8| match (known, asked) {
            (L, B) => true,
            (B, L) => limit.0 >= 0,
            _ => known == asked,
        };
        let shown = self.facts.about(from).any(|&(known, a, b, bits)| {
            let (known, a, b) = match known.swapped() {
                Some(turned) if a == two || turned.0 == L => (turned, b, a),
                _ => (known, a, b),
            };
            bits == 64
                && same(known.0)
                && (b == two || known.0 == L && self.is_at_most(b, two))
                && self
                    .origin(a)
                    .is_some_and(|(other, more)| other == from && more >= by)
        });
        shown.then_some(cond.0 & 1 == 0)
    }

    fn set(&mut self, val: Val, range: Option<Range>) {
        self.undo.push((val, self.now[val as usize]));
        self.now[val as usize] = range;
    }

    fn visit(&mut self, block: u32) {
        let body = &self.code.blocks[block as usize];
        if let Some(facts) = self.merged.get(block as usize) {
            for &fact in facts {
                self.facts.push(fact, &self.offsets);
            }
        }
        let mut test = None;
        for (at, ins) in body.ins.iter().enumerate() {
            if ins.is_phi() {
                let number = self.plan.number[ins.def as usize] as usize;
                let found = match self.aim {
                    Aim::Far => self.seen[number],
                    _ => None,
                };
                self.now[ins.def as usize] = join(self.assumed[number], found);
            } else if let (Op::Cmov(cond), Some(test)) = (ins.op, test) {
                let chosen = self.holds(test, cond);
                self.chosen
                    .extend(chosen.map(|second| (block, at, usize::from(second))));
                self.now[ins.def as usize] = self.range_of_choice(ins, test, cond, chosen);
            } else if ins.def != NO_VAL {
                self.now[ins.def as usize] = self.range_of(ins);
                self.offsets[ins.def as usize] = offset_of(ins);
            }
            let is_last = self.aim == Aim::Ways;
            if test.is_some_and(|before| is_last && self.repeats(before, ins, body, at)) {
                self.repeated.push((block, at));
            }
            if ins.sets_flags() {
                test = Some(ins);
            }
            if let Some(fixed) = ins.fixed.as_ref().filter(|_| !ins.is_phi()) {
                for &(reg, val) in &fixed.defs {
                    self.now[val as usize] = self.range_of_wide(ins, reg);
                }
            }
        }
        if self.aim == Aim::Ways {
            self.settle(block);
        }
        for to in body.term.targets() {
            let next = &self.code.blocks[to as usize];
            for phi in next.ins.iter().take_while(|ins| ins.is_phi()) {
                let inputs = phi.fixed.iter().flat_map(|fixed| &fixed.uses);
                for &(input, val) in inputs {
                    if next.preds[input as usize] == block {
                        let range = if val == NO_VAL {
                            Some(FULL)
                        } else {
                            self.now[val as usize]
                        };
                        let number = self.plan.number[phi.def as usize];
                        let seen = &mut self.seen[number as usize];
                        *seen = join(*seen, range);
                        if val != NO_VAL && phi.bits == 64 && self.aim == Aim::Limits {
                            let limits = self.limits_of(val);
                            self.below
                                .entry(phi.def)
                                .and_modify(|below| below.retain(|limit| limits.contains(limit)))
                                .or_insert(limits);
                        }
                    }
                }
            }
        }
    }

    /// The range of what a division leaves in a register.
    fn range_of_wide(&self, ins: &Ins, reg: u16) -> Option<Range> {
        let input = |wanted: u8| {
            let uses = ins.fixed.iter().flat_map(|fixed| &fixed.uses);
            let mut found = uses.filter(|(at, _)| *at == u16::from(wanted));
            found.next().and_then(|&(_, val)| self.now[val as usize])
        };
        let Op::Wide(name @ ("cqo" | "idiv" | "div")) = ins.op else {
            return Some(FULL);
        };
        let number = input(RAX)?;
        if number.0 < 0 || ins.bits != 64 {
            return Some(FULL);
        }
        if name == "cqo" {
            return Some((0, 0));
        }
        if input(RDX)? != (0, 0) {
            return Some(FULL);
        }
        let by = self.operand(ins.args[0], 64).unwrap_or(FULL);
        let positive = by.0 > 0;
        Some(match reg == u16::from(RAX) {
            true if positive || name == "div" => (0, number.1),
            true => (-number.1, number.1),
            false if positive => (0, number.1.min(by.1 - 1)),
            false => (0, number.1),
        })
    }

    /// Whether an instruction compares the result of the one that set the flags
    /// with zero, and what reads them sees no difference.
    fn repeats(&self, before: &Ins, ins: &Ins, body: &Block, at: usize) -> bool {
        let same = matches!(compared(ins), Some((Arg::Val(val), Arg::Imm(0))) if val == before.def);
        if !same || before.bits != ins.bits || ins.bits < 32 {
            return false;
        }
        let exact = match before.op {
            Op::Alu(Alu::And | Alu::Or | Alu::Xor) => return true,
            Op::Alu(Alu::Add | Alu::Sub) => self.result(before).is_some_and(|(low, high)| {
                let limit = 1i128 << (ins.bits - 1);
                low >= -limit && high < limit
            }),
            _ => return false,
        };
        let fits = |cond: Cond| match cond.0 {
            4 | 5 | 8 | 9 => true,
            12..=15 => exact,
            _ => false,
        };
        let mut open = true;
        for ins in &body.ins[at + 1..] {
            if ins.reads_flags() && !matches!(ins.op, Op::Set(cond) | Op::Cmov(cond) if fits(cond))
            {
                return false;
            }
            if ins.sets_flags() {
                open = false;
                break;
            }
        }
        match body.term {
            Term::Branch(cond, ..) => !open || fits(cond),
            _ => true,
        }
    }

    /// Notes which way the branch of a block goes, if that is known.
    fn settle(&mut self, block: u32) {
        let body = &self.code.blocks[block as usize];
        let Term::Branch(cond, then, other) = body.term else {
            return;
        };
        let Some(test) = body.ins.iter().rev().find(|ins| ins.sets_flags()) else {
            return;
        };
        if let Some(holds) = self.holds(test, cond) {
            self.decided.push((block, if holds { then } else { other }));
        }
    }

    fn holds(&self, test: &Ins, cond: Cond) -> Option<bool> {
        if cond.0 < 2 {
            let asked = (test.op, self.settled(test.args), test.bits);
            if self.fits.get(&asked).is_some_and(|&count| count > 0) {
                return Some(cond.0 == 1);
            }
            let (low, high) = self.result(test)?;
            let limit = 1i128 << (test.bits - 1);
            let fits = low >= -limit && high < limit;
            return fits.then_some(cond.0 == 1);
        }
        let (one, two) = compared(test)?;
        let about = [one, two].into_iter().find_map(|arg| match arg {
            Arg::Val(val) => Some(val),
            _ => None,
        });
        let mut facts = about.into_iter().flat_map(|val| self.facts.about(val));
        let implied = facts.find_map(|&(known, a, b, bits)| {
            let known = match (a, b) {
                _ if bits != test.bits => return None,
                (a, b) if (a, b) == (one, two) => known,
                (a, b) if (b, a) == (one, two) => known.swapped()?,
                _ => return None,
            };
            implies(known, cond)
        });
        let implied = implied.or_else(|| self.is_less(test, cond, one, two));
        if implied.is_some() {
            return implied;
        }
        let (a, b) = (self.operand(one, test.bits)?, self.operand(two, test.bits)?);
        settled(cond, a, b)
    }

    /// The range of a conditional move.
    fn range_of_choice(
        &self,
        ins: &Ins,
        test: &Ins,
        cond: Cond,
        chosen: Option<bool>,
    ) -> Option<Range> {
        let range = |at: usize, cond: Cond| {
            if chosen == Some(at == 0) {
                return None;
            }
            let Arg::Val(val) = ins.args[at] else {
                return Some(FULL);
            };
            let plain = self.now[val as usize];
            let Some((one, two)) = compared(test).filter(|_| cond.0 >= 2) else {
                return plain;
            };
            let sides = (self.operand(one, test.bits), self.operand(two, test.bits));
            let (Some(a), Some(b)) = sides else {
                return plain;
            };
            let (a, b) = refine(cond, a, b);
            match ins.args[at] {
                arg if arg == one => a,
                arg if arg == two => b,
                _ => plain,
            }
        };
        if ins.bits != 64 {
            return Some(FULL);
        }
        join(range(0, cond.not()), range(1, cond))
    }

    /// The operands with numbers in place of values that can only be one.
    fn settled(&self, args: [Arg; 3]) -> [Arg; 3] {
        args.map(|arg| match arg {
            Arg::Val(val) => match self.now[val as usize] {
                Some((low, high)) if low == high => Arg::Imm(low),
                _ => arg,
            },
            _ => arg,
        })
    }

    /// The range of an operand of a comparison. Narrow ones have to look the
    /// same with and without sign.
    fn operand(&self, arg: Arg, bits: u16) -> Option<Range> {
        let range = match arg {
            Arg::Imm(imm) => Some((imm, imm)),
            Arg::Val(val) => self.now[val as usize],
            _ if bits == 64 => Some(FULL),
            _ => None,
        }?;
        let fits = bits == 64 || bits == 32 && range.0 >= 0 && range.1 <= i64::from(i32::MAX);
        fits.then_some(range)
    }

    /// The range of a sum, difference or product without wrapping.
    fn result(&self, ins: &Ins) -> Option<(i128, i128)> {
        let (a, b) = (
            self.operand(ins.args[0], ins.bits)?,
            self.operand(ins.args[1], ins.bits)?,
        );
        let wide = |(low, high): Range| (i128::from(low), i128::from(high));
        let (a, b) = (wide(a), wide(b));
        match ins.op {
            Op::Alu(Alu::Add) => Some((a.0 + b.0, a.1 + b.1)),
            Op::Alu(Alu::Sub) => Some((a.0 - b.1, a.1 - b.0)),
            Op::Mul => {
                let ends = [a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1];
                Some((*ends.iter().min()?, *ends.iter().max()?))
            }
            _ => None,
        }
    }

    fn address(&self, mem: &Mem) -> Option<Range> {
        let part = |val: Val| self.now[val as usize];
        let base = match mem.base {
            Base::None => (0, 0),
            Base::Val(val) => part(val)?,
            _ => return Some(FULL),
        };
        let index = if mem.index == NO_VAL {
            (0, 0)
        } else {
            part(mem.index)?
        };
        let at = |base: i64, index: i64| {
            i128::from(base) + i128::from(index) * i128::from(mem.scale) + i128::from(mem.disp)
        };
        Some(exact(at(base.0, index.0), at(base.1, index.1)))
    }

    /// The range of the whole register that an instruction sets.
    fn range_of(&self, ins: &Ins) -> Option<Range> {
        let all = match ins.bits {
            32 => LOW_HALF,
            _ => FULL,
        };
        if ins.bits != 64 && ins.bits != 32 {
            return Some(match (ins.op, ins.args[0]) {
                (Op::Set(_), Arg::None) => (0, 1),
                _ => FULL,
            });
        }
        let within = |range: Range| {
            let inside = range.0 >= all.0 && range.1 <= all.1;
            if inside {
                range
            } else {
                all
            }
        };
        let input = |at: usize| match ins.args[at] {
            Arg::Imm(imm) if ins.bits == 32 => {
                let imm = i64::from(imm as u32);
                Some((imm, imm))
            }
            Arg::Imm(imm) => Some((imm, imm)),
            Arg::Val(val) => self.now[val as usize],
            _ => Some(FULL),
        };
        let range = match ins.op {
            Op::Mov => match (ins.kind, ins.args[0]) {
                (Kind::Count(shape) | Kind::EarlyCount(shape), Arg::Mem(_)) if ins.bits == 64 => {
                    count_of(shape)
                }
                _ => within(input(0)?),
            },
            Op::Lea => match ins.args[0] {
                Arg::Mem(mem) => within(self.address(&mem)?),
                _ => all,
            },
            Op::Zext if ins.kind.is_truth() && matches!(ins.args[0], Arg::Mem(_)) => (0, 1),
            Op::Zext => {
                let most = match ins.from {
                    8 | 16 | 32 => (1i64 << ins.from) - 1,
                    _ => return Some(all),
                };
                match input(0)? {
                    (low, high) if low >= 0 && high <= most => (low, high),
                    _ => (0, most),
                }
            }
            Op::Sext if ins.bits == 64 && matches!(ins.from, 8 | 16 | 32) => {
                let most = (1i64 << (ins.from - 1)) - 1;
                match input(0)? {
                    (low, high) if low >= 0 && high <= most => (low, high),
                    _ => (-most - 1, most),
                }
            }
            Op::Set(_) if ins.args[0] == Arg::None => (0, 1),
            Op::Alu(Alu::And) => {
                let tops = [input(0)?, input(1)?]
                    .into_iter()
                    .filter(|range| range.0 >= 0);
                tops.map(|range| (0, range.1)).min().unwrap_or(all)
            }
            Op::Alu(Alu::Or | Alu::Xor) => {
                let (a, b) = (input(0)?, input(1)?);
                let most = a.1.max(b.1);
                if a.0 >= 0 && b.0 >= 0 {
                    let least = if ins.op == Op::Alu(Alu::Or) {
                        a.0.max(b.0)
                    } else {
                        0
                    };
                    (least, (((most as u64) + 1).next_power_of_two() - 1) as i64)
                } else {
                    all
                }
            }
            Op::Alu(Alu::Add | Alu::Sub) | Op::Mul if ins.bits == 64 => {
                let (low, high) = self.result(ins)?;
                exact(low, high)
            }
            Op::Alu(Alu::Add | Alu::Sub) | Op::Mul => match self.result(ins) {
                Some((low, high)) => within(exact(low, high)),
                None => all,
            },
            Op::Shift(kind) => {
                let (low, high) = input(0)?;
                let Arg::Imm(by) = ins.args[1] else {
                    return Some(all);
                };
                let by = (by & i64::from(ins.bits - 1)) as u32;
                match kind {
                    "shr" if low >= 0 && within((low, high)) == (low, high) => {
                        (low >> by, high >> by)
                    }
                    "shr" if by > 0 && ins.bits == 64 => (0, (u64::MAX >> by) as i64),
                    "sar" if ins.bits == 64 => (low >> by, high >> by),
                    "shl" => within(exact(i128::from(low) << by, i128::from(high) << by)),
                    _ => all,
                }
            }
            _ => all,
        };
        Some(range)
    }
}

/// How many elements a vector can have. Those with a size lie in the memory.
fn count_of(shape: Shape) -> Range {
    const ADDRESS_BITS: u32 = 56;
    let Shape(_, size) = shape;
    match size {
        0 => (0, i64::MAX),
        _ => (0, 1 << ADDRESS_BITS),
    }
}

/// The value and the constant whose sum an instruction makes.
fn offset_of(ins: &Ins) -> Option<(Val, i64)> {
    if ins.bits != 64 {
        return None;
    }
    match (ins.op, ins.args) {
        (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(by), _]) => Some((val, by)),
        (Op::Alu(Alu::Sub), [Arg::Val(val), Arg::Imm(by), _]) => Some((val, by.checked_neg()?)),
        (Op::Lea, [Arg::Mem(mem), ..]) if mem.index == NO_VAL => match mem.base {
            Base::Val(val) => Some((val, mem.disp)),
            _ => None,
        },
        _ => None,
    }
}

/// The two sides that an instruction compares.
fn compared(test: &Ins) -> Option<(Arg, Arg)> {
    match (test.op, test.args) {
        (Op::Cmp, [one, two, _]) => Some((one, two)),
        (Op::Test, [Arg::Val(one), Arg::Val(two), _]) if one == two => {
            Some((Arg::Val(one), Arg::Imm(0)))
        }
        (Op::Test, [Arg::Val(one), Arg::Imm(-1), _]) => Some((Arg::Val(one), Arg::Imm(0))),
        _ => None,
    }
}

const B: u8 = 2;
const E: u8 = 4;
const BE: u8 = 6;
const S: u8 = 8;
const L: u8 = 12;
const LE: u8 = 14;

/// Narrows two ranges by a comparison of their values.
fn refine(cond: Cond, a: Range, b: Range) -> (Option<Range>, Option<Range>) {
    let both = a.0 >= 0 && b.0 >= 0;
    let less = |a: Range, b: Range, gap: i64| {
        let high = a.1.min(b.1.saturating_sub(gap));
        let low = b.0.max(a.0.saturating_add(gap));
        ((a.0, high), (low, b.1))
    };
    let (a, b) = match (cond.0 & !1, cond.0 & 1 == 0) {
        (L | S, true) => less(a, b, 1),
        (LE, true) => less(a, b, 0),
        (B, true) if b.0 >= 0 => less((a.0.max(0), a.1), b, 1),
        (BE, true) if b.0 >= 0 => less((a.0.max(0), a.1), b, 0),
        (L | S, false) => swap(less(b, a, 0)),
        (LE, false) => swap(less(b, a, 1)),
        (B, false) if both => swap(less(b, a, 0)),
        (BE, false) if both => swap(less(b, a, 1)),
        (E, true) => {
            let same = (a.0.max(b.0), a.1.min(b.1));
            (same, same)
        }
        (E, false) => (without(a, b), without(b, a)),
        _ => (a, b),
    };
    let real = |range: Range| (range.0 <= range.1).then_some(range);
    (real(a), real(b))
}

fn swap((one, two): (Range, Range)) -> (Range, Range) {
    (two, one)
}

/// The range without the only value of another at one of its ends.
fn without(range: Range, other: Range) -> Range {
    match other {
        (only, high) if only != high => range,
        (only, _) if only == range.0 => (range.0.saturating_add(1), range.1),
        (only, _) if only == range.1 => (range.0, range.1.saturating_sub(1)),
        _ => range,
    }
}

/// Whether a comparison always or never holds.
fn settled(cond: Cond, a: Range, b: Range) -> Option<bool> {
    let both = a.0 >= 0 && b.0 >= 0;
    let apart = a.1 < b.0 || b.1 < a.0;
    let decide = |yes: bool, no: bool| match (yes, no) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    };
    let holds = match cond.0 & !1 {
        L | S => decide(a.1 < b.0, a.0 >= b.1),
        LE => decide(a.1 <= b.0, a.0 > b.1),
        B if both => decide(a.1 < b.0, a.0 >= b.1),
        BE if both => decide(a.1 <= b.0, a.0 > b.1),
        B | BE if a.1 < 0 && b.0 >= 0 => Some(false),
        E => decide(a == b && a.0 == a.1, apart),
        _ => None,
    }?;
    Some(holds == (cond.0 & 1 == 0))
}

/// Whether one comparison of the same values decides another.
pub fn implies(known: Cond, asked: Cond) -> Option<bool> {
    let yes = |known: Cond, asked: Cond| {
        known == asked
            || matches!(
                (known.0, asked.0),
                (L, LE)
                    | (B, BE)
                    | (L | B, 5)
                    | (15 | 7, 5)
                    | (15, 13)
                    | (7, 3)
                    | (E, LE | BE | 13 | 3)
            )
    };
    if yes(known, asked) {
        return Some(true);
    }
    yes(known, asked.not()).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::{implies, lesser_of, refine, settled, Range};
    use crate::direct::x86_64::machine::code::{Aim, Arg, Block, Class, Code, Cond, Ins, Op, Term};
    use crate::direct::x86_64::machine::code::{FIRST_VALUE, NO_VAL};
    use crate::direct::x86_64::machine::passes::decide;

    const CONDS: [u8; 10] = [2, 3, 4, 5, 6, 7, 12, 13, 14, 15];

    fn values(range: Range) -> impl Iterator<Item = i64> {
        range.0..=range.1
    }

    #[test]
    fn ranges_agree_with_every_comparison() {
        let ends = -3..=3;
        let ranges: Vec<Range> = ends
            .clone()
            .flat_map(|low| (low..=3).map(move |high| (low, high)))
            .collect();
        for &a in &ranges {
            for &b in &ranges {
                for cond in CONDS.map(Cond) {
                    let known = settled(cond, a, b);
                    let (left, right) = refine(cond, a, b);
                    for x in values(a) {
                        for y in values(b) {
                            let holds = decide(Op::Cmp, 64, x, y, cond).unwrap();
                            assert!(
                                known.is_none_or(|known| known == holds),
                                "{cond:?} {a:?} {b:?}"
                            );
                            if holds {
                                assert!(left.is_some_and(|(low, high)| low <= x && x <= high));
                                assert!(right.is_some_and(|(low, high)| low <= y && y <= high));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_choice_is_the_lesser_only_if_it_always_is() {
        let (one, two, chosen) = (FIRST_VALUE, FIRST_VALUE + 1, FIRST_VALUE + 2);
        let args = |a, b| [Arg::Val(a), Arg::Val(b), Arg::None];
        for cond in CONDS.map(Cond) {
            for (other, taken) in [(one, two), (two, one)] {
                let code = Code {
                    blocks: vec![Block {
                        ins: vec![
                            Ins::new(Op::Cmp, 64, NO_VAL, args(one, two)),
                            Ins::new(Op::Cmov(cond), 64, chosen, args(other, taken)),
                        ],
                        term: Term::Return,
                        preds: Vec::new(),
                        depth: 0,
                    }],
                    lent: 0,
                    records: 0,
                    reaches: Vec::new(),
                    returns_into: false,
                    objects: Vec::new(),
                    symbols: Vec::new(),
                    inlines: fol_types::tables::HashMap::default(),
                    classes: vec![Class::Gpr; 3],
                    aim: Aim::Machine,
                };
                let pairs = (-3..=3).flat_map(|x| (-3..=3).map(move |y| (x, y)));
                let always = pairs.into_iter().all(|(x, y): (i64, i64)| {
                    let takes = decide(Op::Cmp, 64, x, y, cond) == Some(true);
                    let of = |val| if val == one { x } else { y };
                    of(if takes { taken } else { other }) == x.min(y)
                });
                let found = lesser_of(&code).contains_key(&chosen);
                assert_eq!(found, always, "{cond:?} {other} {taken}");
            }
        }
    }

    #[test]
    fn known_comparisons_decide_only_what_follows() {
        for known in CONDS.map(Cond) {
            for asked in CONDS.map(Cond) {
                let Some(answer) = implies(known, asked) else {
                    continue;
                };
                for (x, y) in (-3..=3).flat_map(|x| (-3..=3).map(move |y| (x, y))) {
                    if decide(Op::Cmp, 64, x, y, known) == Some(true) {
                        assert_eq!(decide(Op::Cmp, 64, x, y, asked), Some(answer));
                    }
                }
            }
        }
    }
}
