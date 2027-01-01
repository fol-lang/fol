//! Writes a loop that runs many rounds at once in vector registers in front of
//! the loop that runs them one by one. The new loop only takes rounds that stay
//! in the loop. A copy of the old loop runs the rounds behind them. The old loop
//! itself runs rows that are too short for blocks of rounds.

use super::arms::choose_in;
use super::code::{Aim, Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL};
use super::lanes::{read, repeated, Best, High, Id, Kind, Line, Mask, Node, Part, Plan, Step, Sum};
use super::passes::flags_live_in;
use super::shape::{add_input, set_all};
use super::ssa::{loops, prune, rename, split_edges, Loop, Order};
use fol_types::tables::HashMap;

const BELOW: Cond = Cond(2);
const AT_LEAST: Cond = Cond(3);
const ABOVE: Cond = Cond(7);
const NEGATIVE: Cond = Cond(8);
const LESS: Cond = Cond(12);
const GREATER: Cond = Cond(15);
const AT_MOST: Cond = Cond(14);
const AT_MOST_ABOVE_ZERO: Cond = Cond(6);

/// The bytes of a register.
const WIDTH: i64 = 16;

/// The most rounds before the sums of 32 bits are put away.
const MOST_ROUNDS: i64 = 1 << 20;
/// The same for sums of 16 bits, in blocks of rounds.
const MOST_BLOCKS: i64 = 128;
/// The most rounds that run again one by one if their result is in doubt.
const MOST_AGAIN: i64 = 1 << 8;

/// Widens the innermost loops whose rounds do not depend on each other.
pub fn widen(code: &mut Code) -> Result<bool, String> {
    const MOST_LOOPS: usize = 64;
    if matches!(code.aim, Aim::Small | Aim::Halves) {
        return Ok(false);
    }
    split_edges(code);
    prune(code);
    let order = Order::new(code);
    let headers: Vec<u32> = loops(code, &order).iter().map(|one| one.header).collect();
    let mut changed = 0;
    for header in headers {
        if changed == MOST_LOOPS {
            break;
        }
        if let Some((plan, sizes)) = find(code, header) {
            Writer::new(code, plan, sizes).write()?;
            changed += 1;
        }
    }
    Ok(changed > 0)
}

/// How the numbers that one part of a sum adds are collected.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    /// In numbers as wide as the sum, each of which may need some bits more. A
    /// number that is out of these bits casts doubt on the result.
    Whole {
        most_bits: Option<u32>,
        is_signed: bool,
    },
    /// Both halves of 64 bits on their own.
    Halves { is_signed: bool },
    /// As numbers of 16 bits.
    Bytes { is_signed: bool },
    /// By counting the set masks.
    Matches,
    /// By the number of rounds.
    Rounds,
}

/// How a loop is cut into blocks.
struct Sizes {
    /// The rounds of a block.
    rounds: i64,
    /// The rounds after which the sums are put away, if they have to be.
    chunk: Option<i64>,
    ways: Vec<Vec<Way>>,
}

fn find(code: &mut Code, header: u32) -> Option<(Plan, Sizes)> {
    const MOST_BLOCKS: usize = 24;
    const MOST_CODE: usize = 80;
    let order = Order::new(code);
    let all = loops(code, &order);
    let Loop { blocks, .. } = all.iter().find(|one| one.header == header)?;
    let holds_other = |one: &Loop| one.header != header && blocks.contains(&one.header);
    if blocks.len() > MOST_BLOCKS || all.iter().any(holds_other) {
        return None;
    }
    let [one, two] = code.blocks[header as usize].preds[..] else {
        return None;
    };
    let (before, latch) = match (blocks.contains(&one), blocks.contains(&two)) {
        (false, true) => (one, two),
        (true, false) => (two, one),
        _ => return None,
    };
    let size: usize = blocks
        .iter()
        .map(|&at| code.blocks[at as usize].ins.len())
        .sum();
    let is_entered = matches!(code.blocks[before as usize].term, Term::Jump(_));
    if size > MOST_CODE || !is_entered || flags_live_in(code)[header as usize] {
        return None;
    }
    let mut home = vec![(u32::MAX, 0); code.values()];
    for (at, block) in (0..).zip(&code.blocks) {
        for (place, ins) in (0..).zip(&block.ins) {
            ins.each_def(|val| home[val as usize] = (at, place));
        }
    }
    let mut blocks = blocks.clone();
    blocks.sort_unstable_by_key(|&block| order.at[block as usize]);
    let define = |val: Val| {
        let &(block, at) = home.get(val as usize)?;
        code.blocks.get(block as usize)?.ins.get(at as usize)
    };
    let constant = |val: Val| match define(val).map(|ins| (ins.op, ins.args[0])) {
        Some((Op::Mov, Arg::Imm(imm))) => Some(imm),
        _ => None,
    };
    let preds = &code.blocks[header as usize].preds;
    let input = |pred: u32| preds.iter().position(|&one| one == pred);
    let (first, again) = (input(before)?, input(latch)?);
    let head = code.blocks[header as usize].ins.iter();
    for phi in head.take_while(|ins| ins.is_phi()) {
        let uses = &phi.fixed.as_ref()?.uses;
        let grows = define(uses[again].1).is_some_and(|next| match (next.op, next.args) {
            _ if next.bits != 64 => false,
            (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(1), _]) => val == phi.def,
            (Op::Lea, [Arg::Mem(mem), ..]) => {
                mem.index == NO_VAL && mem.disp == 1 && mem.base == Base::Val(phi.def)
            }
            _ => false,
        });
        if !grows || code.class(phi.def) != Class::Gpr {
            continue;
        }
        let line = Line {
            header,
            before,
            latch,
            blocks: &blocks,
            counter: phi.def,
            start: constant(uses[first].1),
        };
        let plan = read(code, &order, &home, &line);
        if let Some(found) = plan.and_then(cut) {
            return Some(found);
        }
    }
    None
}

/// Chooses how many rounds a block has, or finds that blocks are no use.
fn cut(plan: Plan) -> Option<(Plan, Sizes)> {
    const MOST_PIECES: i64 = 8;
    let (least, most) = (plan.sizes().min()?, plan.sizes().max()?);
    let base = WIDTH / least;
    let wanted = match least {
        1 => 1,
        _ if !plan.stores.is_empty() => 2,
        _ => 4,
    };
    let fits = |times: &i64| base * times * most / WIDTH <= MOST_PIECES;
    let rounds = base * [wanted, 2, 1].into_iter().find(fits)?;
    if !has_rows(&plan, rounds) {
        return None;
    }
    let mut ways = Vec::new();
    let mut chunk = i64::MAX;
    if plan.bests.iter().any(may_fail) {
        chunk = MOST_AGAIN;
        if !plan.stores.is_empty() {
            return None;
        }
    }
    for (sum, check) in plan.sums.iter().zip(&plan.checks) {
        let found = ways_of(sum, *check)?;
        for (way, (part, _)) in found.iter().zip(&sum.parts) {
            let most = match (way, part) {
                (Way::Whole { most_bits, .. }, _) => match most_bits {
                    Some(bits) => {
                        let room = u32::from(sum.bits) - 2 - bits - (found.len() as u32 - 1);
                        MOST_AGAIN.min(1 << room)
                    }
                    None => i64::MAX,
                },
                (Way::Bytes { .. }, _) => MOST_BLOCKS * rounds,
                (Way::Matches, Part::Where(mask, _)) if mask.size == 1 => MOST_BLOCKS * rounds,
                _ => MOST_ROUNDS,
            };
            chunk = chunk.min(most);
        }
        let may_doubt =
            |way: &Way| matches!(way, Way::Whole { most_bits, .. } if most_bits.is_some());
        if found.iter().any(may_doubt) && !plan.stores.is_empty() {
            return None;
        }
        ways.push(found);
    }
    let sizes = Sizes {
        rounds,
        chunk: (chunk < i64::MAX).then_some(chunk),
        ways,
    };
    Some((plan, sizes))
}

/// Whether only a loop of single rounds can find the best number in some cases.
fn may_fail(best: &Best) -> bool {
    best.lanes.size > 1
}

/// Whether the comparisons of the counter can tell in front of the loop how many
/// rounds pass them, and a block of rounds may pass them.
fn has_rows(plan: &Plan, rounds: i64) -> bool {
    const FEW: i64 = 32;
    const FAR: i64 = 1 << 30;
    let mut count = 0;
    for step in &plan.steps {
        let &Step::Row(by, limit, cond) = step else {
            continue;
        };
        count += 1;
        let is_signed = matches!(cond, LESS | AT_MOST);
        if !is_signed && !matches!(cond, BELOW | AT_MOST_ABOVE_ZERO | Cond::NE) || by.abs() > FAR {
            return false;
        }
        let Some(start) = plan.start else {
            continue;
        };
        let near = start.abs() < FAR && (is_signed || start + by >= 0);
        let few = matches!(limit, Arg::Imm(imm) if imm < start + by + rounds.max(FEW + 1));
        if !near || few {
            return false;
        }
    }
    count > 0
}

fn ways_of(sum: &Sum, check: Option<Kind>) -> Option<Vec<Way>> {
    const MOST_CHECKED: usize = 2;
    const MOST_PARTS: usize = 4;
    let is_checked = check.is_some();
    let is_signed = check != Some(Kind::Unsigned);
    if sum.parts.len() > if is_checked { MOST_CHECKED } else { MOST_PARTS } {
        return None;
    }
    let most = match (is_checked, sum.bits) {
        (true, 32) => 1 << 9,
        _ => i64::from(i32::MAX),
    };
    let of = |&(part, minus): &(Part, bool)| {
        if !is_signed && minus {
            return None;
        }
        match part {
            Part::Where(_, by) | Part::Same(by) => {
                if by.abs() > most || !is_signed && by < 0 {
                    return None;
                }
                Some(match part {
                    Part::Where(..) => Way::Matches,
                    _ => Way::Rounds,
                })
            }
            Part::Lanes(lanes) if lanes.size * 8 == i64::from(sum.bits) => {
                let bits = if sum.bits == 64 { 47 } else { 21 };
                Some(Way::Whole {
                    most_bits: is_checked.then_some(bits),
                    is_signed,
                })
            }
            Part::Lanes(lanes) => {
                let extends = lanes.high == High::Sign;
                if extends && !is_signed {
                    return None;
                }
                match lanes.size {
                    1 => Some(Way::Bytes { is_signed: extends }),
                    4 => Some(Way::Halves { is_signed: extends }),
                    _ => None,
                }
            }
        }
    };
    sum.parts.iter().map(of).collect()
}

/// The registers that collect one part of a sum or a best number.
struct Store {
    vals: Vec<Val>,
    /// The bits that tell whether a number was out of reach.
    doubt: Option<Val>,
}

struct Writer<'a> {
    code: &'a mut Code,
    plan: Plan,
    sizes: Sizes,
    /// The blocks of the loop that runs the rounds behind the wide one. The
    /// first of them is its header.
    rest: Vec<u32>,
    /// The comparisons that tell whether enough rounds are left.
    limits: Vec<(u32, usize)>,
    /// What the phis of the loop get from in front of it.
    first: Vec<(Val, Val)>,
    vars: Vec<Val>,
    /// The block that is being written.
    at: u32,
    /// The block for what stays the same.
    setup: u32,
    /// The copies of what the loop makes anew in every round.
    copies: HashMap<Val, Val>,
    made: Vec<(Ins, Val)>,
    steady: HashMap<Id, Val>,
    /// The numbers of the block of rounds by node and register.
    known: HashMap<(Id, i64), Val>,
}

impl<'a> Writer<'a> {
    fn new(code: &'a mut Code, plan: Plan, sizes: Sizes) -> Self {
        let at = plan.before;
        Self {
            code,
            plan,
            sizes,
            rest: Vec::new(),
            limits: Vec::new(),
            first: Vec::new(),
            vars: Vec::new(),
            at,
            setup: 0,
            copies: HashMap::default(),
            made: Vec::new(),
            steady: HashMap::default(),
            known: HashMap::default(),
        }
    }

    fn emit(&mut self, op: Op, bits: u16, def: Val, args: [Arg; 3]) {
        let ins = Ins::new(op, bits, def, args);
        self.code.blocks[self.at as usize].ins.push(ins);
    }

    fn make(&mut self, class: Class, op: Op, bits: u16, args: [Arg; 2]) -> Val {
        let def = self.code.fresh(class);
        self.emit(op, bits, def, [args[0], args[1], Arg::None]);
        def
    }

    /// Works out a whole number.
    fn whole(&mut self, op: Op, args: [Arg; 2]) -> Val {
        self.make(Class::Gpr, op, 64, args)
    }

    fn two(&mut self, name: &'static str, one: Val, two: Val) -> Val {
        self.make(
            Class::Xmm,
            Op::FAlu(name),
            128,
            [Arg::Val(one), Arg::Val(two)],
        )
    }

    fn by(&mut self, name: &'static str, one: Val, by: i64) -> Val {
        self.make(
            Class::Xmm,
            Op::FAlu(name),
            128,
            [Arg::Val(one), Arg::Imm(by)],
        )
    }

    fn order(&mut self, name: &'static str, one: Val, order: i64) -> Val {
        let args = [Arg::Val(one), Arg::Imm(order)];
        self.make(Class::Xmm, Op::Convert(name), 128, args)
    }

    /// Moves the lowest bits between a vector register and a general one.
    fn cross(&mut self, val: Val, bits: u16) -> Val {
        let name = if bits == 64 { "movq" } else { "movd" };
        let (class, width) = match self.code.class(val) {
            Class::Gpr => (Class::Xmm, 128),
            Class::Xmm => (Class::Gpr, bits),
        };
        let def = self.code.fresh(class);
        let mut ins = Ins::new(
            Op::Convert(name),
            width,
            def,
            [Arg::Val(val), Arg::None, Arg::None],
        );
        ins.from = bits;
        self.code.blocks[self.at as usize].ins.push(ins);
        def
    }

    fn set(&mut self, var: Val, val: Val) {
        let bits = match self.code.class(var) {
            Class::Xmm => 128,
            Class::Gpr => 64,
        };
        self.emit(Op::Mov, bits, var, [Arg::Val(val), Arg::None, Arg::None]);
    }

    fn var(&mut self, class: Class) -> Val {
        let var = self.code.fresh(class);
        self.vars.push(var);
        var
    }

    fn open(&mut self) -> u32 {
        self.code.blocks.push(Block {
            ins: Vec::new(),
            term: Term::Trap,
            preds: Vec::new(),
            depth: 0,
        });
        self.code.blocks.len() as u32 - 1
    }

    /// Ends the block that is being written.
    fn go(&mut self, term: Term) {
        self.code.blocks[self.at as usize].term = term;
        for to in term.targets() {
            self.code.blocks[to as usize].preds.push(self.at);
        }
    }

    /// Goes on in a new block if the condition holds, and elsewhere if not.
    fn pass(&mut self, cond: Cond, other: u32) {
        let next = self.open();
        self.go(Term::Branch(cond, next, other));
        self.at = next;
    }

    /// Goes on in a new block if the condition holds, and to the old loop if not.
    /// The way to the old loop comes first, which makes it the one without a jump.
    fn guard_by(&mut self, cond: Cond) {
        let next = self.open();
        self.go(Term::Branch(cond.not(), self.plan.header, next));
        self.at = next;
    }

    fn copy_of(&self, val: Val) -> Val {
        self.copies.get(&val).copied().unwrap_or(val)
    }

    fn copy_mem(&self, mut mem: Mem) -> Mem {
        if let Base::Val(val) = &mut mem.base {
            *val = self.copy_of(*val);
        }
        mem
    }

    fn write(mut self) -> Result<(), String> {
        let (header, before) = (self.plan.header, self.plan.before);
        let head = &self.code.blocks[header as usize];
        let phis = head.ins.iter().take_while(|ins| ins.is_phi()).count();
        let inputs = |pred: u32| -> Vec<(Val, Val)> {
            let input = head.preds.iter().position(|&one| one == pred);
            let of = |phi: &Ins| Some(phi.fixed.as_ref()?.uses.get(input?)?.1);
            let phis = head.ins[..phis].iter();
            phis.map(|phi| (phi.def, of(phi).unwrap_or(NO_VAL)))
                .collect()
        };
        let (first, again) = (inputs(before), inputs(self.plan.latch));
        // From here on the phis are variables, which get new names in the end.
        set_all(self.code, before, &first);
        set_all(self.code, self.plan.latch, &again);
        let head = &mut self.code.blocks[header as usize];
        head.ins.drain(..phis);
        head.preds.retain(|&pred| pred != before);
        self.vars.extend(first.iter().map(|&(def, _)| def));
        self.first = first;

        let (first, old) = (self.code.blocks.len() as u32, self.work(&[before]));
        let end = self.guard();
        let new: Vec<u32> = (first..self.code.blocks.len() as u32).collect();
        let guard = self.work(&new) + self.work(&[before]) - old - self.made.len();
        self.copy_loop();
        self.setup = self.at;
        let (once, block) = self.blocks(end);
        self.wait(once + guard, block);
        prune(self.code);
        self.vars.sort_unstable();
        self.vars.dedup();
        rename(self.code, &self.vars)?;
        if self.plan.stores.is_empty() {
            self.join_loads();
        }
        // The best of fractions may run again in full, which a branch does faster.
        if !self.plan.bests.iter().any(|best| best.kind == Kind::Float) {
            choose_in(self.code, &self.rest);
        }
        Ok(())
    }

    /// Copies the loop for the rounds behind the blocks, so that the old one only
    /// runs when there are no blocks, and a short end of the routine behind it with
    /// it. Without a way to the old loop nothing is copied.
    fn copy_loop(&mut self) {
        const LONGEST_END: usize = 4;
        let (header, blocks) = (self.plan.header, self.plan.blocks.clone());
        self.rest.push(header);
        self.rest
            .extend(blocks.iter().filter(|&&block| block != header));
        if self.code.blocks[header as usize].preds.len() == 1 {
            return;
        }
        let first = self.code.blocks.len() as u32;
        let mut old = std::mem::take(&mut self.rest);
        for &block in &blocks {
            let to = self.code.blocks[block as usize].term.targets();
            old.extend(to.filter(|&to| {
                let end = &self.code.blocks[to as usize];
                let is_short = end.term == Term::Return && end.ins.len() <= LONGEST_END;
                is_short && end.preds.len() == 1
            }));
        }
        let copy_of = |block: u32| match old.iter().position(|&one| one == block) {
            Some(place) => first + place as u32,
            None => block,
        };
        for &block in &old {
            let mut copy = self.code.blocks[block as usize].clone();
            for to in copy.term.targets().filter(|to| !old.contains(to)) {
                add_input(&mut self.code.blocks[to as usize], block, copy_of(block));
            }
            for ins in &copy.ins {
                ins.each_def(|val| self.vars.push(val));
            }
            copy.term.each_target_mut(|to| *to = copy_of(*to));
            copy.preds.retain(|pred| old.contains(pred));
            copy.preds
                .iter_mut()
                .for_each(|pred| *pred = copy_of(*pred));
            self.code.blocks.push(copy);
        }
        self.rest = (first..first + blocks.len() as u32).collect();
    }

    /// Lets the loop behind the blocks, which stores nothing, load each number of
    /// a round once.
    fn join_loads(&mut self) {
        let header = self.rest[0];
        let mut known: Vec<(Ins, Val)> = Vec::new();
        let mut same: HashMap<Val, Val> = HashMap::default();
        let mut at = header;
        // The blocks that every round runs one after the other.
        let mut always = vec![header];
        while let Term::Branch(_, then, other) = self.code.blocks[at as usize].term {
            let is_next = |to: &u32| {
                let is_only = self.code.blocks[*to as usize].preds.len() == 1;
                is_only && self.rest.contains(to)
            };
            at = match (is_next(&then), is_next(&other)) {
                (true, false) => then,
                (false, true) => other,
                _ => break,
            };
            always.push(at);
        }
        for &block in &self.rest {
            for ins in &self.code.blocks[block as usize].ins {
                let is_load = matches!(ins.op, Op::Mov | Op::Zext | Op::Sext)
                    && matches!(ins.args[0], Arg::Mem(_));
                if !is_load {
                    continue;
                }
                let class = self.code.class(ins.def);
                let key = (class, ins.op, ins.bits, ins.from, ins.args);
                let like = |(one, val): &&(Ins, Val)| {
                    (self.code.class(*val), one.op, one.bits, one.from, one.args) == key
                };
                match known.iter().find(like) {
                    Some(&(_, val)) => {
                        same.insert(ins.def, val);
                    }
                    None if always.contains(&block) => known.push((ins.clone(), ins.def)),
                    None => {}
                }
            }
        }
        for &block in &self.rest {
            let block = &mut self.code.blocks[block as usize].ins;
            block.retain(|ins| ins.def == NO_VAL || !same.contains_key(&ins.def));
        }
        for block in &mut self.code.blocks {
            for ins in &mut block.ins {
                ins.each_use_mut(|val| *val = same.get(val).copied().unwrap_or(*val));
            }
        }
    }

    /// Goes to the old loop unless a block of rounds stays in it. Gives the
    /// counter after the last block that does.
    fn guard(&mut self) -> Val {
        let counter = self.plan.counter;
        let rounds = self.sizes.rounds;
        let mut left: Vec<Arg> = Vec::new();
        let mut rows: Vec<(i64, Arg, Cond)> = Vec::new();
        for step in std::mem::take(&mut self.plan.steps) {
            match step {
                Step::Make(ins) => self.copy_steady(&ins),
                Step::Row(by, limit, cond) => {
                    let limit = match limit {
                        Arg::Val(val) => Arg::Val(self.copy_of(val)),
                        other => other,
                    };
                    if !rows.contains(&(by, limit, cond)) {
                        let rest = self.rest_of_row(by, limit, cond, &rows);
                        if !left.contains(&rest) {
                            left.push(rest);
                        }
                        rows.push((by, limit, cond));
                    }
                }
                Step::Same(ins, cond) => {
                    let ins = self.copy_ins(&ins);
                    self.code.blocks[self.at as usize].ins.push(ins);
                    self.guard_by(cond);
                }
                Step::Fits(phi, lanes) => {
                    let best = self.first[phi].0;
                    let op = if lanes.high == High::Sign {
                        Op::Sext
                    } else {
                        Op::Zext
                    };
                    let same = self.code.fresh(Class::Gpr);
                    let args = [Arg::Val(best), Arg::None, Arg::None];
                    let mut ins = Ins::new(op, 64, same, args);
                    ins.from = lanes.size as u16 * 8;
                    self.code.blocks[self.at as usize].ins.push(ins);
                    self.emit(
                        Op::Cmp,
                        64,
                        NO_VAL,
                        [Arg::Val(same), Arg::Val(best), Arg::None],
                    );
                    self.guard_by(Cond::E);
                }
                Step::Apart(store, load) => self.check_apart(&store, &load),
            }
        }
        let mut least = match left[0] {
            Arg::Val(val) => val,
            other => self.whole(Op::Mov, [other, Arg::None]),
        };
        for &more in &left[1..] {
            let more = match more {
                Arg::Val(val) => val,
                other => self.whole(Op::Mov, [other, Arg::None]),
            };
            self.emit(
                Op::Cmp,
                64,
                NO_VAL,
                [Arg::Val(least), Arg::Val(more), Arg::None],
            );
            least = self.whole(Op::Cmov(ABOVE), [Arg::Val(least), Arg::Val(more)]);
        }
        let blocks = self.whole(Op::Alu(Alu::And), [Arg::Val(least), Arg::Imm(-rounds)]);
        match self.plan.start {
            Some(0) => blocks,
            Some(start) => self.whole(Op::Alu(Alu::Add), [Arg::Val(blocks), Arg::Imm(start)]),
            None => self.whole(Op::Alu(Alu::Add), [Arg::Val(blocks), Arg::Val(counter)]),
        }
    }

    /// Makes what stays the same once more in front of the loop.
    fn copy_steady(&mut self, ins: &Ins) {
        let mut copy = self.copy_ins(ins);
        let like = |one: &Ins| {
            (one.op, one.bits, one.from, one.args) == (copy.op, copy.bits, copy.from, copy.args)
        };
        let known = self
            .made
            .iter()
            .find(|(one, _)| like(one))
            .map(|&(_, val)| val);
        let val = known.unwrap_or_else(|| {
            let val = self.code.fresh(self.code.class(ins.def));
            copy.def = val;
            self.made.push((copy.clone(), val));
            self.code.blocks[self.at as usize].ins.push(copy);
            val
        });
        self.copies.insert(ins.def, val);
    }

    fn copy_ins(&mut self, ins: &Ins) -> Ins {
        let mut copy = ins.clone();
        copy.each_use_mut(|val| *val = self.copies.get(val).copied().unwrap_or(*val));
        if copy.def != NO_VAL {
            copy.def = self.code.fresh(self.code.class(ins.def));
        }
        copy
    }

    /// Goes to the old loop unless a block of rounds passes a comparison of the
    /// counter. Gives how many rounds do.
    fn rest_of_row(&mut self, by: i64, limit: Arg, cond: Cond, rows: &[(i64, Arg, Cond)]) -> Arg {
        let counter = self.plan.counter;
        let rounds = self.sizes.rounds;
        let is_signed = matches!(cond, LESS | AT_MOST);
        if let (Some(start), Arg::Imm(imm)) = (self.plan.start, limit) {
            return Arg::Imm(imm.wrapping_sub(start + by));
        }
        let limit = match limit {
            Arg::Imm(imm) if i32::try_from(imm).is_err() => {
                Arg::Val(self.whole(Op::Mov, [limit, Arg::None]))
            }
            other => other,
        };
        if let (Some(start), true) = (self.plan.start, cond != Cond::NE) {
            let from = start + by;
            let is_known = from >= 0 && rows.contains(&(by, limit, LESS));
            if !is_known {
                let args = [limit, Arg::Imm(from + rounds), Arg::None];
                self.limits
                    .push((self.at, self.code.blocks[self.at as usize].ins.len()));
                self.emit(Op::Cmp, 64, NO_VAL, args);
                self.guard_by(if is_signed { Cond(13) } else { AT_LEAST });
            }
            return match from {
                0 => limit,
                _ => Arg::Val(self.whole(Op::Alu(Alu::Add), [limit, Arg::Imm(-from)])),
            };
        }
        let mem = Mem {
            base: Base::Val(counter),
            index: NO_VAL,
            scale: 1,
            disp: by,
        };
        let from = match by {
            0 => counter,
            _ => self.whole(Op::Lea, [Arg::Mem(mem), Arg::None]),
        };
        self.emit(Op::Cmp, 64, NO_VAL, [Arg::Val(from), limit, Arg::None]);
        self.guard_by(cond);
        let limit = match limit {
            Arg::Val(val) => val,
            other => self.whole(Op::Mov, [other, Arg::None]),
        };
        let left = self.whole(Op::Alu(Alu::Sub), [Arg::Val(limit), Arg::Val(from)]);
        self.limits
            .push((self.at, self.code.blocks[self.at as usize].ins.len()));
        self.emit(
            Op::Cmp,
            64,
            NO_VAL,
            [Arg::Val(left), Arg::Imm(rounds), Arg::None],
        );
        self.guard_by(AT_LEAST);
        Arg::Val(left)
    }

    /// Goes to the old loop if a round of a block stores where a later round of
    /// it loads.
    fn check_apart(&mut self, store: &Mem, load: &Mem) {
        let base = |mem: Mem| match mem.base {
            Base::Val(val) => Arg::Val(val),
            _ => Arg::None,
        };
        let (from, to) = (base(self.copy_mem(*load)), base(self.copy_mem(*store)));
        let distance = self.whole(Op::Alu(Alu::Sub), [to, from]);
        let disp = store.disp - load.disp - 1;
        let less = self.whole(Op::Alu(Alu::Add), [Arg::Val(distance), Arg::Imm(disp)]);
        let size = i64::from(store.scale) * self.sizes.rounds;
        self.emit(
            Op::Cmp,
            64,
            NO_VAL,
            [Arg::Val(less), Arg::Imm(size - 1), Arg::None],
        );
        self.guard_by(AT_LEAST);
    }

    /// Writes the loop over the blocks of rounds and what follows it. Gives how
    /// many operations run once and how many in each block.
    fn blocks(&mut self, end: Val) -> (usize, usize) {
        let counter = self.plan.counter;
        let rounds = self.sizes.rounds;
        let start = self.var(Class::Gpr);
        let pieces = |size: i64| (rounds * size / WIDTH) as usize;
        let mut sums: Vec<Vec<Store>> = Vec::new();
        for (sum, ways) in self.plan.sums.clone().iter().zip(self.sizes.ways.clone()) {
            let of = |writer: &mut Self, (way, (part, _)): (Way, &(Part, bool))| {
                let count = match part {
                    Part::Lanes(lanes) => pieces(lanes.size),
                    Part::Where(mask, _) => pieces(mask.size),
                    Part::Same(_) => 0,
                };
                let may_doubt = matches!(
                    way,
                    Way::Whole {
                        most_bits: Some(_),
                        ..
                    }
                );
                Store {
                    vals: (0..count).map(|_| writer.var(Class::Xmm)).collect(),
                    doubt: may_doubt.then(|| writer.var(Class::Xmm)),
                }
            };
            sums.push(
                ways.into_iter()
                    .zip(&sum.parts)
                    .map(|one| of(self, one))
                    .collect(),
            );
        }

        // The head of a chunk of blocks.
        let (first, old) = (self.code.blocks.len(), self.work(&[self.setup]));
        let next = self.open();
        self.go(Term::Jump(next));
        self.at = next;
        for (sum, check) in self.plan.sums.clone().iter().zip(self.plan.checks.clone()) {
            self.check_room(sum, check);
        }
        self.set(start, counter);
        let bests = self.start_bests();
        for store in sums.iter().flatten() {
            for &var in store.vals.iter().chain(&store.doubt) {
                self.emit(Op::FZero, 128, var, [Arg::None; 3]);
            }
        }
        let stop = match self.sizes.chunk {
            None => end,
            Some(chunk) => {
                let left = self.whole(Op::Alu(Alu::Sub), [Arg::Val(end), Arg::Val(counter)]);
                let most = self.whole(Op::Mov, [Arg::Imm(chunk), Arg::None]);
                self.emit(
                    Op::Cmp,
                    64,
                    NO_VAL,
                    [Arg::Val(left), Arg::Val(most), Arg::None],
                );
                let some = self.whole(Op::Cmov(ABOVE), [Arg::Val(left), Arg::Val(most)]);
                self.whole(Op::Alu(Alu::Add), [Arg::Val(some), Arg::Val(counter)])
            }
        };
        let (body, done) = (self.open(), self.open());
        self.go(Term::Jump(body));
        self.at = body;
        let collects = !sums.is_empty() || !bests.is_empty();
        let stopped = match collects && !self.plan.stops.is_empty() {
            true => self.open(),
            false => self.rest[0],
        };
        let new =
            |writer: &Self| (first as u32..writer.code.blocks.len() as u32).collect::<Vec<_>>();
        let head = self.work(&new(self));
        self.round(&sums, &bests, stopped);
        let more = [Arg::Val(counter), Arg::Imm(rounds), Arg::None];
        self.emit(Op::Alu(Alu::Add), 64, counter, more);
        self.emit(
            Op::Cmp,
            64,
            NO_VAL,
            [Arg::Val(counter), Arg::Val(stop), Arg::None],
        );
        self.go(Term::Branch(Cond::NE, body, done));
        let block = self.work(&new(self)) - head;

        self.at = done;
        let back = self.open();
        self.put_away(&sums, &bests, start, back);
        let once = self.work(&new(self)) - block + self.work(&[self.setup]) - old;
        match self.sizes.chunk {
            None => self.go(Term::Jump(self.rest[0])),
            Some(_) => {
                self.emit(
                    Op::Cmp,
                    64,
                    NO_VAL,
                    [Arg::Val(counter), Arg::Val(end), Arg::None],
                );
                self.go(Term::Branch(Cond::NE, next, self.rest[0]));
            }
        }
        if stopped != self.rest[0] {
            self.at = stopped;
            self.emit(
                Op::Cmp,
                64,
                NO_VAL,
                [Arg::Val(counter), Arg::Val(start), Arg::None],
            );
            self.pass(Cond::NE, self.rest[0]);
            self.put_away(&sums, &bests, start, back);
            self.go(Term::Jump(self.rest[0]));
        }
        // Runs the rounds again whose results are in doubt.
        self.at = back;
        self.set(counter, start);
        self.go(Term::Jump(self.rest[0]));
        (once, block)
    }

    /// The operations of some blocks, where a comparison and the branch behind it
    /// are one. Copies are none, nor is what stays the same in all rounds.
    fn work(&self, blocks: &[u32]) -> usize {
        let counts = |ins: &&Ins| {
            let is_copy = ins.op == Op::Mov && matches!(ins.args[0], Arg::Val(_));
            !is_copy && !self.copies.contains_key(&ins.def)
        };
        let of = |&at: &u32| {
            let block = &self.code.blocks[at as usize];
            let is_one = |ins: &Ins| matches!(ins.op, Op::Cmp | Op::Test);
            let branches =
                matches!(block.term, Term::Branch(..)) && !block.ins.last().is_some_and(is_one);
            block.ins.iter().filter(counts).count() + usize::from(branches)
        };
        blocks.iter().map(of).sum()
    }

    /// The operations of the shortest way through a round of the old loop.
    fn round_work(&self) -> usize {
        let mut until: HashMap<u32, usize> = HashMap::default();
        for &block in &self.plan.blocks {
            let preds = self.code.blocks[block as usize].preds.iter();
            let before = preds.filter_map(|pred| until.get(pred)).min();
            let sum = before.copied().unwrap_or(0) + self.work(&[block]);
            until.insert(block, sum);
        }
        until.get(&self.plan.latch).copied().unwrap_or(0)
    }

    /// Lets the blocks begin only where enough rounds are left to make up for
    /// what runs once.
    fn wait(&mut self, once: usize, block: usize) {
        const MOST_BLOCKS: i64 = 8;
        const SPARED: i64 = 3;
        let rounds = self.sizes.rounds;
        let (old, once, block) = (self.round_work() as i64, once as i64, block as i64);
        let pays = |blocks: &i64| blocks * rounds * old >= once + blocks * block + SPARED;
        let least = rounds * (1..MOST_BLOCKS).find(pays).unwrap_or(MOST_BLOCKS);
        for &(at, place) in &self.limits {
            if let Arg::Imm(limit) = &mut self.code.blocks[at as usize].ins[place].args[1] {
                *limit += least - rounds;
            }
        }
    }

    /// Goes to the loop behind unless a chunk of blocks can not take a sum over its
    /// limits.
    fn check_room(&mut self, sum: &Sum, check: Option<Kind>) {
        let Some(kind) = check else { return };
        let total = self.first[sum.phi].0;
        let bits = sum.bits;
        if kind == Kind::Unsigned {
            let high = Arg::Imm(i64::from(bits) - 2);
            let args = [Arg::Val(total), high];
            let high = self.make(Class::Gpr, Op::Shift("shr"), bits, args);
            self.emit(
                Op::Test,
                bits,
                NO_VAL,
                [Arg::Val(high), Arg::Val(high), Arg::None],
            );
            self.pass(Cond::E, self.rest[0]);
            return;
        }
        // The two highest bits are the same.
        let twice = [Arg::Val(total), Arg::Val(total)];
        let twice = self.make(Class::Gpr, Op::Alu(Alu::Add), bits, twice);
        let args = [Arg::Val(twice), Arg::Val(total)];
        let differ = self.make(Class::Gpr, Op::Alu(Alu::Xor), bits, args);
        self.emit(
            Op::Test,
            bits,
            NO_VAL,
            [Arg::Val(differ), Arg::Val(differ), Arg::None],
        );
        self.pass(NEGATIVE.not(), self.rest[0]);
    }

    /// A register that holds the same number over and over.
    fn spread(&mut self, val: Val, size: i64) -> Val {
        let low = match (self.code.class(val), size) {
            (Class::Xmm, _) => val,
            (Class::Gpr, 8) => self.cross(val, 64),
            (Class::Gpr, _) => self.cross(val, 32),
        };
        match size {
            8 => self.two("unpcklpd", low, low),
            4 => self.order("pshufd", low, 0),
            _ => {
                let pairs = self.two("punpcklbw", low, low);
                let fours = self.two("punpcklwd", pairs, pairs);
                self.order("pshufd", fours, 0)
            }
        }
    }

    /// A register with 64 bits over and over, made in front of the loop.
    fn bits(&mut self, bits: i64) -> Val {
        let id = self.plan.node(Node::Bits(bits));
        self.steady(id)
    }

    fn steady(&mut self, id: Id) -> Val {
        if let Some(&val) = self.steady.get(&id) {
            return val;
        }
        let at = std::mem::replace(&mut self.at, self.setup);
        let val = match self.plan.nodes[id] {
            Node::Bits(0) => self.make(Class::Xmm, Op::FZero, 128, [Arg::None; 2]),
            Node::Bits(-1) => {
                let zero = self.bits(0);
                self.two("pcmpeqd", zero, zero)
            }
            Node::Bits(bits) => {
                let is_twice = repeated(bits, 4) == bits;
                let low = if is_twice {
                    i64::from(bits as u32)
                } else {
                    bits
                };
                let low = self.whole(Op::Mov, [Arg::Imm(low), Arg::None]);
                self.spread(low, if is_twice { 4 } else { 8 })
            }
            Node::Same(val, size) => self.spread(self.copy_of(val), size),
            _ => NO_VAL,
        };
        self.at = at;
        self.steady.insert(id, val);
        val
    }

    /// The numbers of one register of a node.
    fn numbers(&mut self, id: Id, piece: i64) -> Val {
        if let Some(&val) = self.known.get(&(id, piece)) {
            return val;
        }
        let val = match self.plan.nodes[id] {
            Node::Bits(_) | Node::Same(..) => return self.steady(id),
            Node::Load(mem) => {
                let mut mem = self.copy_mem(mem);
                mem.disp += piece * WIDTH;
                self.make(Class::Xmm, Op::Mov, 128, [Arg::Mem(mem), Arg::None])
            }
            Node::Two(name, one, two) => {
                let (one, two) = (self.numbers(one, piece), self.numbers(two, piece));
                self.two(name, one, two)
            }
            Node::By(name, one, by) => {
                let one = self.numbers(one, piece);
                self.by(name, one, by)
            }
            Node::Order(one, order) => {
                let one = self.numbers(one, piece);
                self.order("pshufd", one, order)
            }
            Node::Compare(name, one, two, kind) => {
                let (one, two) = (self.numbers(one, piece), self.numbers(two, piece));
                self.compare(name, one, two, kind)
            }
        };
        self.known.insert((id, piece), val);
        val
    }

    fn compare(&mut self, name: &'static str, one: Val, two: Val, kind: i64) -> Val {
        let def = self.code.fresh(Class::Xmm);
        let args = [Arg::Val(one), Arg::Val(two), Arg::Imm(kind)];
        self.emit(Op::FAlu(name), 128, def, args);
        def
    }

    fn pieces(&self, size: i64) -> i64 {
        self.sizes.rounds * size / WIDTH
    }

    /// Writes a block of rounds, which goes elsewhere before it changes anything
    /// if one of them leaves the loop.
    fn round(&mut self, sums: &[Vec<Store>], bests: &[Store], stopped: u32) {
        self.test_stops(stopped);
        let mut stored = Vec::new();
        for (mem, lanes) in self.plan.stores.clone() {
            for piece in 0..self.pieces(lanes.size) {
                let mut mem = self.copy_mem(mem);
                mem.disp += piece * WIDTH;
                stored.push((mem, self.numbers(lanes.id, piece)));
            }
        }
        let all = self.plan.sums.clone();
        for ((sum, ways), stores) in all.iter().zip(self.sizes.ways.clone()).zip(sums) {
            for ((&(part, _), way), store) in sum.parts.iter().zip(ways).zip(stores) {
                self.collect(part, way, store);
            }
        }
        for (best, store) in self.plan.bests.clone().iter().zip(bests) {
            for (piece, &var) in (0..).zip(&store.vals) {
                let next = self.numbers(best.lanes.id, piece);
                self.doubt_best(best, next, store);
                let kept = self.better(best, var, next);
                self.set(var, kept);
            }
        }
        for (mem, val) in stored {
            self.emit(
                Op::Store,
                128,
                NO_VAL,
                [Arg::Mem(mem), Arg::Val(val), Arg::None],
            );
        }
    }

    /// Goes elsewhere if one of the masks that leave the loop is set.
    fn test_stops(&mut self, stopped: u32) {
        let stops = self.plan.stops.clone();
        let mut groups: Vec<(i64, bool)> = stops.iter().map(|mask| (mask.size, mask.not)).collect();
        groups.sort_unstable();
        groups.dedup();
        for (size, not) in groups {
            let is_same = |mask: &&Mask| (mask.size, mask.not) == (size, not);
            let mut all = None;
            for mask in stops.iter().filter(is_same) {
                for piece in 0..self.pieces(size) {
                    let next = self.numbers(mask.id, piece);
                    let name = if not { "pand" } else { "por" };
                    all = Some(all.map_or(next, |all| self.two(name, all, next)));
                }
            }
            let Some(all) = all else { continue };
            let signs = match size {
                1 => 0xffff,
                4 => 0x8888,
                _ => 0x8080,
            };
            let found = self.signs(all, signs);
            let none = if not { signs } else { 0 };
            self.emit(
                Op::Cmp,
                32,
                NO_VAL,
                [Arg::Val(found), Arg::Imm(none), Arg::None],
            );
            self.pass(Cond::E, stopped);
        }
    }

    /// Some of the highest bits of all bytes.
    fn signs(&mut self, val: Val, which: i64) -> Val {
        let found = self.code.fresh(Class::Gpr);
        let args = [Arg::Val(val), Arg::None, Arg::None];
        let mut ins = Ins::new(Op::Convert("pmovmskb"), 32, found, args);
        ins.from = 128;
        self.code.blocks[self.at as usize].ins.push(ins);
        if which == 0xffff {
            return found;
        }
        let args = [Arg::Val(found), Arg::Imm(which)];
        self.make(Class::Gpr, Op::Alu(Alu::And), 32, args)
    }

    fn add_to(&mut self, name: &'static str, var: Val, val: Val) {
        let sum = self.two(name, var, val);
        self.set(var, sum);
    }

    /// Adds the numbers of a block to the registers that collect them.
    fn collect(&mut self, part: Part, way: Way, store: &Store) {
        let mut doubts: Option<Val> = None;
        for (piece, &var) in (0..).zip(&store.vals) {
            let (id, size) = match part {
                Part::Lanes(lanes) => (lanes.id, lanes.size),
                Part::Where(mask, _) => (self.plan.whole(mask), mask.size),
                Part::Same(_) => return,
            };
            let mut next = self.numbers(id, piece);
            let turned = |is_signed: bool| is_signed.then(|| repeated(1 << (size * 8 - 1), size));
            match way {
                Way::Whole {
                    most_bits,
                    is_signed,
                } => {
                    let add = if size == 8 { "paddq" } else { "paddd" };
                    if let Some(bits) = most_bits {
                        let seen = match is_signed {
                            true => {
                                let more = self.bits(repeated(1 << bits, size));
                                self.two(add, next, more)
                            }
                            false => next,
                        };
                        doubts = Some(doubts.map_or(seen, |all| self.two("por", all, seen)));
                    }
                    self.add_to(add, var, next);
                }
                Way::Halves { is_signed } => {
                    if let Some(sign) = turned(is_signed) {
                        let sign = self.bits(sign);
                        next = self.two("pxor", next, sign);
                    }
                    let low = self.bits(0xffff_ffff);
                    let (low, high) = (self.two("pand", next, low), self.by("psrlq", next, 32));
                    self.add_to("paddq", var, low);
                    self.add_to("paddq", var, high);
                }
                Way::Bytes { is_signed } => {
                    if let Some(sign) = turned(is_signed) {
                        let sign = self.bits(sign);
                        next = self.two("pxor", next, sign);
                    }
                    let zero = self.bits(0);
                    for name in ["punpcklbw", "punpckhbw"] {
                        let words = self.two(name, next, zero);
                        self.add_to("paddw", var, words);
                    }
                }
                Way::Matches => {
                    let name = match size {
                        1 => "psubb",
                        4 => "psubd",
                        _ => "psubq",
                    };
                    self.add_to(name, var, next);
                }
                Way::Rounds => {}
            }
        }
        if let (Some(all), Some(doubt)) = (doubts, store.doubt) {
            self.add_to("por", doubt, all);
        }
    }

    /// Folds the registers of a sum into one.
    fn fold(&mut self, name: &'static str, vals: &[Val]) -> Val {
        let mut all = vals[0];
        for &val in &vals[1..] {
            all = self.two(name, all, val);
        }
        all
    }

    /// The sum of the numbers of 32 or 64 bits in some registers.
    fn sum_up(&mut self, vals: &[Val], size: i64) -> Val {
        let name = if size == 8 { "paddq" } else { "paddd" };
        let all = self.fold(name, vals);
        let high = self.order("pshufd", all, 0xee);
        let mut all = self.two(name, all, high);
        if size == 4 {
            let high = self.order("pshufd", all, 0x55);
            all = self.two(name, all, high);
        }
        self.cross(all, size as u16 * 8)
    }

    /// The same for numbers of 16 bits without a sign.
    fn sum_up_words(&mut self, vals: &[Val]) -> Val {
        let zero = self.bits(0);
        let mut wide = Vec::new();
        for &val in vals {
            wide.push(self.two("punpcklwd", val, zero));
            wide.push(self.two("punpckhwd", val, zero));
        }
        self.sum_up(&wide, 4)
    }

    /// Goes elsewhere if a number was too far from zero.
    fn test_doubt(&mut self, doubt: Val, size: i64, bits: u32, back: u32) {
        let high = self.order("pshufd", doubt, 0xee);
        let mut all = self.two("por", doubt, high);
        if size == 4 {
            let high = self.order("pshufd", all, 0x55);
            all = self.two("por", all, high);
        }
        let width = size as u16 * 8;
        let all = self.cross(all, width);
        let args = [Arg::Val(all), Arg::Imm(i64::from(bits))];
        let above = self.make(Class::Gpr, Op::Shift("shr"), width, args);
        self.emit(
            Op::Test,
            width,
            NO_VAL,
            [Arg::Val(above), Arg::Val(above), Arg::None],
        );
        self.pass(Cond::E, back);
    }

    /// Adds what the registers have collected since `start` to the sums.
    fn put_away(&mut self, sums: &[Vec<Store>], bests: &[Store], start: Val, back: u32) {
        let counter = self.plan.counter;
        let all = self.plan.sums.clone();
        let ways = self.sizes.ways.clone();
        for ((sum, ways), stores) in all.iter().zip(&ways).zip(sums) {
            for (way, store) in ways.iter().zip(stores) {
                if let (
                    &Way::Whole {
                        most_bits: Some(bits),
                        is_signed,
                    },
                    Some(doubt),
                ) = (way, store.doubt)
                {
                    let bits = bits + u32::from(is_signed);
                    self.test_doubt(doubt, i64::from(sum.bits) / 8, bits, back);
                }
            }
        }
        // Nothing changes before all of it is certain.
        let mut done = Vec::new();
        for (best, store) in self.plan.bests.clone().iter().zip(bests) {
            let val = self.fold_best(best, store, back);
            done.push((self.first[best.phi].0, val));
        }
        if !sums.is_empty() {
            let rounds = self.whole(Op::Alu(Alu::Sub), [Arg::Val(counter), Arg::Val(start)]);
            for ((sum, ways), stores) in all.iter().zip(&ways).zip(sums) {
                let mut total = self.first[sum.phi].0;
                for ((&(part, minus), way), store) in sum.parts.iter().zip(ways).zip(stores) {
                    let more = self.collected(part, *way, store, rounds);
                    let kind = if minus { Alu::Sub } else { Alu::Add };
                    total = self.whole(Op::Alu(kind), [Arg::Val(total), Arg::Val(more)]);
                }
                if sum.bits == 32 {
                    total = self.extend(total, 4, sum.high);
                }
                done.push((self.first[sum.phi].0, total));
            }
        }
        for (var, val) in done {
            self.set(var, val);
        }
    }

    fn extend(&mut self, val: Val, size: i64, high: High) -> Val {
        let op = if high == High::Sign {
            Op::Sext
        } else {
            Op::Zext
        };
        let def = self.code.fresh(Class::Gpr);
        let mut ins = Ins::new(op, 64, def, [Arg::Val(val), Arg::None, Arg::None]);
        ins.from = size as u16 * 8;
        self.code.blocks[self.at as usize].ins.push(ins);
        def
    }

    /// What some rounds add to a sum.
    fn collected(&mut self, part: Part, way: Way, store: &Store, rounds: Val) -> Val {
        // Takes away what was added to each number to lose its sign.
        let settle = |writer: &mut Self, sum: Val, is_signed: bool, bits: i64| {
            if !is_signed {
                return sum;
            }
            let args = [Arg::Val(rounds), Arg::Imm(bits)];
            let more = writer.whole(Op::Shift("shl"), args);
            writer.whole(Op::Alu(Alu::Sub), [Arg::Val(sum), Arg::Val(more)])
        };
        let times = |writer: &mut Self, count: Val, by: i64| match by {
            1 => count,
            _ => writer.whole(Op::Mul, [Arg::Val(count), Arg::Imm(by)]),
        };
        match (part, way) {
            (Part::Lanes(lanes), Way::Bytes { is_signed }) => {
                let sum = self.sum_up_words(&store.vals);
                settle(self, sum, is_signed, lanes.size * 8 - 1)
            }
            (Part::Lanes(lanes), Way::Halves { is_signed }) => {
                let sum = self.sum_up(&store.vals, 8);
                settle(self, sum, is_signed, lanes.size * 8 - 1)
            }
            (Part::Lanes(lanes), _) => self.sum_up(&store.vals, lanes.size),
            (Part::Where(mask, by), _) => {
                let mut count = match mask.size {
                    1 => {
                        let zero = self.bits(0);
                        let mut words = Vec::new();
                        for &val in &store.vals {
                            words.push(self.two("punpcklbw", val, zero));
                            words.push(self.two("punpckhbw", val, zero));
                        }
                        let words = self.fold("paddw", &words);
                        self.sum_up_words(&[words])
                    }
                    size => self.sum_up(&store.vals, size),
                };
                if mask.not {
                    count = self.whole(Op::Alu(Alu::Sub), [Arg::Val(rounds), Arg::Val(count)]);
                }
                times(self, count, by)
            }
            (Part::Same(by), _) => times(self, rounds, by),
        }
    }

    /// Fills registers with the best numbers so far.
    fn start_bests(&mut self) -> Vec<Store> {
        let mut stores = Vec::new();
        for best in self.plan.bests.clone() {
            let mut from = self.first[best.phi].0;
            if best.kind != Kind::Float && best.lanes.size == 4 {
                from = self.keep_near(&best, from);
            }
            let same = self.spread(from, best.lanes.size);
            let vals = (0..self.pieces(best.lanes.size)).map(|_| self.var(Class::Xmm));
            let vals: Vec<Val> = vals.collect();
            for &var in &vals {
                self.set(var, same);
            }
            let may_doubt = best.kind != Kind::Float && best.lanes.size == 4;
            let store = Store {
                vals,
                doubt: may_doubt.then(|| self.var(Class::Xmm)),
            };
            if let Some(doubt) = store.doubt {
                self.emit(Op::FZero, 128, doubt, [Arg::None; 3]);
            }
            stores.push(store);
        }
        stores
    }

    /// The number closest to a value from which no number without doubt is so
    /// far that their difference overflows.
    fn keep_near(&mut self, best: &Best, val: Val) -> Val {
        let limits: &[(i64, Cond)] = match best.kind {
            Kind::Signed => &[((1 << 30) - 1, GREATER), (-(1 << 30), LESS)],
            _ => &[((1 << 31) - 1, ABOVE)],
        };
        let mut near = val;
        for &(limit, beyond) in limits {
            let limit = self.whole(Op::Mov, [Arg::Imm(limit), Arg::None]);
            self.emit(
                Op::Cmp,
                32,
                NO_VAL,
                [Arg::Val(near), Arg::Val(limit), Arg::None],
            );
            near = self.whole(Op::Cmov(beyond), [Arg::Val(near), Arg::Val(limit)]);
        }
        near
    }

    /// Notes whether numbers may be too far apart to compare by their difference.
    fn doubt_best(&mut self, best: &Best, val: Val, store: &Store) {
        let Some(doubt) = store.doubt else { return };
        let seen = match best.kind {
            Kind::Signed => {
                let more = self.bits(repeated(1 << 30, 4));
                self.two("paddd", val, more)
            }
            _ => val,
        };
        self.add_to("por", doubt, seen);
    }

    /// The better ones of two rows of numbers, the first ones if they are equal.
    fn better(&mut self, best: &Best, old: Val, new: Val) -> Val {
        const BEFORE: i64 = 1;
        if best.kind == Kind::Float {
            let (low, high) = if best.is_most { (old, new) } else { (new, old) };
            let wins = self.compare("cmppd", low, high, BEFORE);
            let won = self.two("pand", new, wins);
            let kept = self.two("pandn", wins, old);
            return self.two("por", won, kept);
        }
        if best.lanes.size == 1 {
            return self.two(if best.is_most { "pmaxub" } else { "pminub" }, old, new);
        }
        let (low, high) = if best.is_most { (old, new) } else { (new, old) };
        let gain = self.two("psubd", high, low);
        let is_loss = self.by("psrad", gain, 31);
        let gain = self.two("pandn", is_loss, gain);
        self.two(if best.is_most { "paddd" } else { "psubd" }, old, gain)
    }

    /// Compares the bits of a fraction with those of a zero of any sign.
    fn test_zero(&mut self, bits: Val) {
        let twice = self.whole(Op::Alu(Alu::Add), [Arg::Val(bits), Arg::Val(bits)]);
        let args = [Arg::Val(twice), Arg::Val(twice), Arg::None];
        self.emit(Op::Test, 64, NO_VAL, args);
    }

    /// The best number of all registers and the rounds before them.
    fn fold_best(&mut self, best: &Best, store: &Store, back: u32) -> Val {
        if let Some(doubt) = store.doubt {
            let found = self.signs(doubt, 0x8888);
            self.emit(
                Op::Test,
                32,
                NO_VAL,
                [Arg::Val(found), Arg::Val(found), Arg::None],
            );
            self.pass(Cond::E, back);
        }
        let mut all = store.vals[0];
        for &val in &store.vals[1..] {
            all = self.better(best, all, val);
        }
        let high = self.order("pshufd", all, 0xee);
        all = self.better(best, all, high);
        if best.kind == Kind::Float {
            // Which zero came first is left to the scalar loop, unless the best
            // number was a zero before, which no other zero replaces.
            let low = self.cross(all, 64);
            let old = self.first[best.phi].0;
            let is_whole = self.code.class(old) == Class::Gpr;
            let (next, check) = (self.open(), self.open());
            self.test_zero(low);
            self.go(Term::Branch(Cond::NE, next, check));
            self.at = check;
            let old = if is_whole { old } else { self.cross(old, 64) };
            self.test_zero(old);
            self.go(Term::Branch(Cond::E, next, back));
            self.at = next;
            return if is_whole { low } else { all };
        }
        let high = self.order("pshufd", all, 0x55);
        all = self.better(best, all, high);
        if best.lanes.size == 1 {
            let high = self.order("pshuflw", all, 0x55);
            all = self.better(best, all, high);
            let high = self.by("psrlw", all, 8);
            all = self.better(best, all, high);
        }
        let low = self.cross(all, 32);
        let low = self.extend(low, best.lanes.size, best.lanes.high);
        if best.lanes.size == 1 {
            return low;
        }
        let old = self.first[best.phi].0;
        let wins = match (best.kind, best.is_most) {
            (Kind::Signed, true) => LESS,
            (Kind::Signed, false) => GREATER,
            (_, true) => BELOW,
            (_, false) => ABOVE,
        };
        self.emit(
            Op::Cmp,
            32,
            NO_VAL,
            [Arg::Val(old), Arg::Val(low), Arg::None],
        );
        self.whole(Op::Cmov(wins), [Arg::Val(old), Arg::Val(low)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct::x86_64::machine::code::FIRST_VALUE;
    use crate::direct::x86_64::machine::lanes::Lanes;
    use crate::direct::x86_64::machine::passes::decide;

    fn plan(parts: Vec<(Part, bool)>, bits: u16, check: Option<Kind>) -> Plan {
        Plan {
            header: 1,
            before: 0,
            latch: 1,
            blocks: vec![1],
            counter: FIRST_VALUE,
            start: None,
            steps: vec![Step::Row(0, Arg::Val(FIRST_VALUE + 1), BELOW)],
            nodes: Vec::new(),
            stops: Vec::new(),
            stores: Vec::new(),
            sums: vec![Sum {
                phi: 0,
                bits,
                parts,
                high: High::Any,
            }],
            checks: vec![check],
            bests: Vec::new(),
        }
    }

    /// Blocks run only if no round stores to what a later round of them loads.
    #[test]
    fn rows_that_overlap_ahead_stay_in_the_old_loop() {
        const ROUNDS: i64 = 8;
        let (store, load) = (FIRST_VALUE + 2, FIRST_VALUE + 3);
        for (size, disp) in [(1, 0), (4, 0), (8, 0), (8, 16), (8, -24)] {
            let place = |base, disp| Mem {
                base: Base::Val(base),
                index: FIRST_VALUE,
                scale: size as u8,
                disp,
            };
            let code = guarded(ROUNDS, |writer| {
                writer.check_apart(&place(store, disp), &place(load, 0));
            });
            for distance in -200..200 {
                let holds = passes(&code, &[(store, 1 << 40), (load, (1 << 40) - distance)]);
                let meets = (0..ROUNDS).any(|round| {
                    let stored = distance + disp + round * size;
                    (round + 1..ROUNDS).any(|later| (stored - later * size).abs() < size)
                });
                let label = format!("{size} {disp} {distance}");
                assert!(!(meets && holds), "{label}");
                let is_far = (distance + disp).abs() >= ROUNDS * size;
                assert!(!is_far || holds, "{label}");
            }
        }
    }

    /// Blocks run only if the counter fits in all of their rounds.
    #[test]
    fn counters_near_the_largest_number_stay_in_the_old_loop() {
        const ROUNDS: i64 = 8;
        let counter = FIRST_VALUE;
        for by in [1, 2, 5] {
            let limit = i64::MAX - by + 1;
            let code = guarded(ROUNDS, |writer| {
                writer.rest_of_row(0, Arg::Imm(limit), LESS, &[]);
            });
            for left in 0..40 {
                let from = limit - left;
                assert_eq!(
                    passes(&code, &[(counter, from)]),
                    left >= ROUNDS,
                    "{by} {left}"
                );
            }
            assert!(passes(&code, &[(counter, 0)]));
        }
    }

    /// Blocks start where they are less work than the rounds they stand for, and
    /// where no number of blocks is, after the most blocks that are tried.
    #[test]
    fn blocks_wait_until_they_pay() {
        const ROUNDS: i64 = 8;
        for (once, block, least) in [(0, 1, 1), (6, 2, 2), (20, 4, 6), (20, 9, 8), (0, 99, 8)] {
            let code = guarded(ROUNDS, |writer| {
                // A round of the old loop is one operation.
                let args = [Arg::Val(FIRST_VALUE), Arg::Imm(1), Arg::None];
                let round = Ins::new(Op::Alu(Alu::Add), 64, FIRST_VALUE, args);
                writer.code.blocks[1].ins.push(round);
                writer.rest_of_row(0, Arg::Val(FIRST_VALUE + 1), LESS, &[]);
                writer.wait(once, block);
            });
            for size in 0..200 {
                let holds = passes(&code, &[(FIRST_VALUE, 0), (FIRST_VALUE + 1, size)]);
                assert_eq!(holds, size >= least * ROUNDS, "{once} {block} {size}");
            }
        }
    }

    /// Code with an empty loop in block 1 and some guard in front of it.
    fn guarded(rounds: i64, guard: impl Fn(&mut Writer)) -> Code {
        let block = Block {
            ins: Vec::new(),
            term: Term::Return,
            preds: Vec::new(),
            depth: 0,
        };
        let mut code = Code {
            blocks: vec![block.clone(), block],
            lent: 0,
            records: 0,
            reaches: Vec::new(),
            returns_into: false,
            objects: Vec::new(),
            symbols: Vec::new(),
            inlines: fol_types::tables::HashMap::default(),
            classes: vec![Class::Gpr; 4],
            aim: Aim::Machine,
        };
        let sizes = Sizes {
            rounds,
            chunk: None,
            ways: Vec::new(),
        };
        let mut writer = Writer::new(&mut code, plan(Vec::new(), 64, None), sizes);
        guard(&mut writer);
        code
    }

    /// Works out a guard with some values. Tells whether it goes on, and not to
    /// the loop.
    fn passes(code: &Code, values: &[(Val, i64)]) -> bool {
        let mut known: std::collections::HashMap<Val, i64> = values.iter().copied().collect();
        let mut at = 0;
        loop {
            let block = &code.blocks[at as usize];
            let mut compared = None;
            for ins in &block.ins {
                let [one, two] = [ins.args[0], ins.args[1]].map(|arg| match arg {
                    Arg::Val(val) => known[&val],
                    Arg::Imm(imm) => imm,
                    Arg::None => 0,
                    other => panic!("{other:?}"),
                });
                let made = match ins.op {
                    Op::Mov => one,
                    Op::Alu(Alu::Sub) => one.wrapping_sub(two),
                    Op::Alu(Alu::Add) => one.wrapping_add(two),
                    Op::Cmp => {
                        compared = Some((one, two));
                        continue;
                    }
                    other => panic!("{other:?}"),
                };
                known.insert(ins.def, made);
            }
            at = match (block.term, compared) {
                (Term::Branch(cond, then, other), Some((one, two))) => {
                    match decide(Op::Cmp, 64, one, two, cond).expect("a known result") {
                        true => then,
                        false => other,
                    }
                }
                (Term::Trap, _) => return true,
                (term, _) => panic!("{term:?}"),
            };
            if at == 1 {
                return false;
            }
        }
    }

    /// No chunk of rounds can take a checked sum further than a quarter of its
    /// range, or the numbers that count small ones over their limits.
    #[test]
    fn chunks_end_before_sums_grow_too_large() {
        let lanes = |size, high| Part::Lanes(Lanes { id: 0, size, high });
        let masked = |size, by| {
            let mask = Mask {
                id: 0,
                size,
                not: false,
                full: true,
            };
            Part::Where(mask, by)
        };
        let most = i64::from(i32::MAX);
        let parts = [
            lanes(8, High::Any),
            lanes(4, High::Sign),
            lanes(4, High::Zero),
            lanes(1, High::Sign),
            lanes(1, High::Zero),
            masked(1, 1),
            masked(4, most),
            masked(8, 1 << 9),
            Part::Same(most),
            Part::Same(1 << 9),
        ];
        let mut cuts = 0;
        for bits in [32, 64] {
            for kind in [Kind::Signed, Kind::Unsigned] {
                for one in parts {
                    for two in parts.into_iter().map(Some).chain([None]) {
                        let all: Vec<_> = [Some(one), two].into_iter().flatten().collect();
                        let pairs = all.iter().map(|&part| (part, false)).collect();
                        let Some((_, sizes)) = cut(plan(pairs, bits, Some(kind))) else {
                            continue;
                        };
                        let chunk = i128::from(sizes.chunk.expect("an end"));
                        assert_eq!(chunk % i128::from(sizes.rounds), 0);
                        let grows = |(way, part): (&Way, &Part)| match (way, part) {
                            (Way::Whole { most_bits, .. }, _) => 1 << most_bits.unwrap(),
                            (Way::Halves { .. }, _) => 1 << 32,
                            (Way::Bytes { .. }, _) => 255,
                            (_, Part::Where(_, by) | Part::Same(by)) => i128::from(*by),
                            (way, part) => panic!("{way:?} {part:?}"),
                        };
                        let all: i128 = sizes.ways[0].iter().zip(&all).map(grows).sum();
                        assert!(all * chunk <= 1 << (bits - 2), "{bits} {one:?} {two:?}");
                        let blocks = chunk / i128::from(sizes.rounds);
                        let bytes = [
                            Way::Bytes { is_signed: true },
                            Way::Bytes { is_signed: false },
                        ];
                        if sizes.ways[0].iter().any(|way| bytes.contains(way)) {
                            assert!(blocks * 2 * 255 < 1 << 16);
                        }
                        if matches!(one, Part::Where(mask, _) if mask.size == 1) {
                            assert!(blocks < 1 << 8);
                        }
                        cuts += 1;
                    }
                }
            }
        }
        assert!(cuts > 100, "{cuts} sums");
    }
}
