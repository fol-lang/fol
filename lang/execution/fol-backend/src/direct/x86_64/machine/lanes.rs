//! Finds out what a loop does in each round when several rounds run side by side
//! in vector registers.

use super::code::{Alu, Arg, Base, Code, Cond, Ins, Mem, Op, Reach, Term, Val, NO_VAL};
use super::passes::{is_readable, may_alias, Places};
use super::ssa::Order;
use fol_types::tables::HashMap;

/// The number of a node.
pub type Id = usize;

/// How one number of each round comes about. A register holds the numbers of
/// neighbouring rounds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Node {
    /// The place of the number in the first round.
    Load(Mem),
    /// A register with the same 64 bits in both halves.
    Bits(i64),
    /// A value that stays the same, with its size in bytes.
    Same(Val, i64),
    /// An operation on two numbers.
    Two(&'static str, Id, Id),
    /// A shift by a constant.
    By(&'static str, Id, i64),
    /// The parts of 32 bits of a register in another order.
    Order(Id, i64),
    /// A comparison of floats by its number.
    Compare(&'static str, Id, Id, i64),
}

/// Ones or zeros for each round.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mask {
    pub id: Id,
    pub size: i64,
    /// Whether it stands for the opposite.
    pub not: bool,
    /// Whether all bits tell the same and not only the highest one.
    pub full: bool,
}

/// What the bits of a general register above a number hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum High {
    Zero,
    Sign,
    Any,
}

/// Numbers of the rounds with their size in bytes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Lanes {
    pub id: Id,
    pub size: i64,
    pub high: High,
}

/// What a round adds to a sum.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Lanes(Lanes),
    /// A number where the mask is set.
    Where(Mask, i64),
    Same(i64),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Sum {
    /// The place of its phi.
    pub phi: usize,
    pub bits: u16,
    /// The parts, and whether each one is subtracted.
    pub parts: Vec<(Part, bool)>,
    /// What the bits above a sum of 32 bits hold in the end.
    pub high: High,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Signed,
    Unsigned,
    Float,
}

/// The least or the greatest number so far.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Best {
    pub phi: usize,
    pub lanes: Lanes,
    pub kind: Kind,
    pub is_most: bool,
}

/// The rounds in which something happens.
#[derive(Clone, Copy, PartialEq, Debug)]
enum When {
    Always,
    Mask(Mask),
    /// Where a number is better than the best one so far, or where it is not.
    Better(Best, bool),
}

#[derive(Clone, PartialEq, Debug)]
enum Known {
    /// The counter with a constant added.
    Row(i64),
    /// The same in every round.
    Fixed(Arg),
    Lanes(Lanes),
    Sum(Sum),
    Best(Best),
    Nothing,
}

/// What the flags tell.
#[derive(Clone, Debug)]
enum Flags {
    Nothing,
    /// An instruction that does the same in every round.
    Fixed(Ins),
    /// A comparison of the counter with what stays the same.
    Row(i64, Arg),
    /// An addition to the counter and how far its result is from the counter.
    Ahead(i64),
    /// A comparison of two numbers with the same bits above them.
    Two(Lanes, Lanes, bool),
    Floats(Lanes, Lanes),
    /// A comparison of a number with the best one so far.
    Against(Best),
    /// An addition or subtraction: its operands and its result.
    Result(Alu, Id, Id, Id, i64),
    Grown(usize),
}

/// What a flag says about the rounds.
enum Truth {
    Fixed(Ins),
    Row(i64, Arg),
    /// The counter with a number added overflows, or it does not.
    Ahead(i64, bool),
    When(When),
    /// A sum overflows, or it does not.
    Grown(usize, bool, bool),
}

/// What has to happen before the first round, in this order.
#[derive(Clone, Debug)]
pub enum Step {
    /// Makes a value that stays the same.
    Make(Ins),
    /// Goes on if the counter plus the number passes the comparison.
    Row(i64, Arg, Cond),
    /// Goes on if the flags of the instruction pass.
    Same(Ins, Cond),
    /// Goes on if the best number so far fills its register like a new one.
    Fits(usize, Lanes),
    /// Goes on if no round stores to the first place what a later one reads from
    /// the second.
    Apart(Mem, Mem),
}

/// A loop whose rounds can run side by side.
pub struct Plan {
    pub header: u32,
    pub before: u32,
    pub latch: u32,
    pub blocks: Vec<u32>,
    pub counter: Val,
    /// The constant that the counter starts with, if it is one.
    pub start: Option<i64>,
    pub steps: Vec<Step>,
    pub nodes: Vec<Node>,
    /// The masks that are set where a round leaves the loop.
    pub stops: Vec<Mask>,
    pub stores: Vec<(Mem, Lanes)>,
    pub sums: Vec<Sum>,
    /// How each sum is checked for an overflow, if it is.
    pub checks: Vec<Option<Kind>>,
    pub bests: Vec<Best>,
}

struct Access {
    mem: Mem,
    size: i64,
    at: usize,
}

struct Reader<'a> {
    code: &'a Code,
    order: &'a Order,
    /// Where values are made.
    home: &'a [(u32, u32)],
    blocks: &'a [u32],
    reached: Vec<(Val, Reach)>,
    plan: Plan,
    known: HashMap<Val, Known>,
    when: HashMap<u32, When>,
    edges: HashMap<(u32, u32), When>,
    /// Whether a round may have left the loop for a fault.
    may_leave: bool,
    /// Whether a round may have left the loop or gone another way because of
    /// numbers.
    may_differ: bool,
    checks: HashMap<usize, Kind>,
    /// How many parts each sum gets in all ways of a round.
    grown: HashMap<usize, usize>,
    loads: Vec<Access>,
    stores: Vec<Access>,
    fixed_loads: Vec<(Mem, u16)>,
    time: usize,
}

/// A loop with one way in and one way back.
pub struct Line<'a> {
    pub header: u32,
    pub before: u32,
    pub latch: u32,
    /// The blocks in an order in which each one comes after those before it.
    pub blocks: &'a [u32],
    pub counter: Val,
    pub start: Option<i64>,
}

/// Reads a loop, or finds that its rounds depend on each other.
pub fn read(code: &Code, order: &Order, home: &[(u32, u32)], line: &Line) -> Option<Plan> {
    let mut reader = Reader {
        code,
        order,
        home,
        blocks: line.blocks,
        reached: code.reached(),
        plan: Plan {
            header: line.header,
            before: line.before,
            latch: line.latch,
            blocks: line.blocks.to_vec(),
            counter: line.counter,
            start: line.start,
            steps: Vec::new(),
            nodes: Vec::new(),
            stops: Vec::new(),
            stores: Vec::new(),
            sums: Vec::new(),
            checks: Vec::new(),
            bests: Vec::new(),
        },
        known: HashMap::default(),
        when: HashMap::default(),
        edges: HashMap::default(),
        may_leave: false,
        may_differ: false,
        checks: HashMap::default(),
        grown: HashMap::default(),
        loads: Vec::new(),
        stores: Vec::new(),
        fixed_loads: Vec::new(),
        time: 0,
    };
    let phis = || {
        let head = code.blocks[line.header as usize].ins.iter();
        head.take_while(|ins| ins.is_phi()).enumerate()
    };
    for (phi, ins) in phis() {
        let start = match ins.def == line.counter {
            true => Known::Row(0),
            false => Known::Sum(Sum {
                phi,
                bits: 0,
                parts: Vec::new(),
                high: High::Any,
            }),
        };
        reader.known.insert(ins.def, start);
    }
    for &at in line.blocks {
        reader.block(at)?;
    }
    let back = code.blocks[line.header as usize].preds.iter();
    let back = back.clone().position(|&pred| pred == line.latch)?;
    for (phi, ins) in phis().filter(|(_, ins)| ins.def != line.counter) {
        let &(_, next) = ins.fixed.as_ref()?.uses.get(back)?;
        let check = reader.checks.get(&phi).copied();
        match reader.value(Arg::Val(next)) {
            Known::Sum(sum) if sum.phi == phi => {
                // A test of a result that the sum does not keep would be lost.
                let grown = reader.grown.get(&phi).copied().unwrap_or(0);
                if check.is_some() && grown != sum.parts.len() {
                    return None;
                }
                if !sum.parts.is_empty() {
                    reader.plan.checks.push(check);
                    reader.plan.sums.push(sum);
                }
            }
            Known::Best(best) if best.phi == phi && check.is_none() => {
                if best.kind != Kind::Float {
                    reader.plan.steps.push(Step::Fits(phi, best.lanes));
                }
                reader.plan.bests.push(best);
            }
            _ => return None,
        }
    }
    reader.order_accesses()?;
    Some(reader.plan)
}

/// The number that fills `bits` with the lowest ones of a constant.
fn cut(imm: i64, bits: u16) -> i64 {
    match bits {
        64 => imm,
        _ => imm << (64 - bits) >> (64 - bits),
    }
}

/// The 64 bits that hold a number of some bytes over and over.
pub fn repeated(imm: i64, size: i64) -> i64 {
    match size {
        1 => i64::from(imm as u8).wrapping_mul(0x0101_0101_0101_0101),
        4 => i64::from(imm as u32).wrapping_mul(0x1_0000_0001),
        _ => imm,
    }
}

/// Whether an instruction only makes a value of its operands.
fn is_plain(ins: &Ins) -> bool {
    let plain = match ins.op {
        Op::Mov | Op::Zext | Op::Sext | Op::Lea | Op::Not | Op::Neg | Op::Shift(_) => true,
        Op::Mul | Op::Turn | Op::FZero | Op::Convert(_) => true,
        Op::Alu(kind) => !matches!(kind, Alu::Adc | Alu::Sbb),
        _ => false,
    };
    plain && ins.def != NO_VAL && ins.fixed.is_none()
}

impl Reader<'_> {
    fn is_inside(&self, block: u32) -> bool {
        self.blocks.contains(&block)
    }

    fn define(&self, val: Val) -> Option<&Ins> {
        let &(block, at) = self.home.get(val as usize)?;
        self.code.blocks.get(block as usize)?.ins.get(at as usize)
    }

    fn value(&self, arg: Arg) -> Known {
        let Arg::Val(val) = arg else {
            return match arg {
                Arg::Imm(_) => Known::Fixed(arg),
                _ => Known::Nothing,
            };
        };
        if let Some(known) = self.known.get(&val) {
            return known.clone();
        }
        match self.home.get(val as usize) {
            Some(&(block, _)) if self.is_inside(block) => Known::Nothing,
            _ => Known::Fixed(self.constant(val).map_or(arg, Arg::Imm)),
        }
    }

    /// The constant that a value always is.
    fn constant(&self, val: Val) -> Option<i64> {
        let ins = self.define(val)?;
        match (ins.op, ins.args[0]) {
            (Op::Mov, Arg::Imm(imm)) if ins.fixed.is_none() => Some(imm),
            _ => None,
        }
    }

    fn node(&mut self, node: Node) -> Id {
        self.plan.node(node)
    }

    fn two(&mut self, name: &'static str, one: Id, two: Id) -> Id {
        self.node(Node::Two(name, one, two))
    }

    fn block(&mut self, at: u32) -> Option<()> {
        let when = self.when_of(at)?;
        self.when.insert(at, when);
        let code = self.code;
        let block = &code.blocks[at as usize];
        let mut flags = Flags::Nothing;
        let is_header = at == self.plan.header;
        for ins in &block.ins {
            self.time += 1;
            if ins.is_phi() {
                if !is_header {
                    let known = self.join(at, ins)?;
                    self.known.insert(ins.def, known);
                }
                continue;
            }
            let known = self.visit(ins, when, &mut flags)?;
            if ins.def != NO_VAL {
                self.known.insert(ins.def, known);
            }
        }
        self.leave(at, block.term, when, &flags)
    }

    /// The rounds that get to a block.
    fn when_of(&mut self, at: u32) -> Option<When> {
        if at == self.plan.header {
            return Some(When::Always);
        }
        let above = self.order.idom[at as usize];
        if self.always_meets(above, at) {
            return self.when.get(&above).copied();
        }
        let preds = &self.code.blocks[at as usize].preds;
        let mut known: Option<When> = None;
        for &pred in preds {
            let next = *self.edges.get(&(pred, at))?;
            known = Some(match (known, next) {
                (None, next) => next,
                (Some(When::Mask(one)), When::Mask(two)) => When::Mask(self.either(one, two)?),
                _ => return None,
            });
        }
        known
    }

    /// Whether every way from one block through the loop leads to another.
    fn always_meets(&self, from: u32, to: u32) -> bool {
        let (mut open, mut seen) = (vec![from], vec![from]);
        while let Some(at) = open.pop() {
            for next in self.code.blocks[at as usize].term.targets() {
                if next == self.plan.header {
                    return false;
                }
                if next != to && self.is_inside(next) && !seen.contains(&next) {
                    seen.push(next);
                    open.push(next);
                }
            }
        }
        true
    }

    /// A mask whose bits say all the same, without the opposite.
    fn whole(&mut self, mask: Mask) -> Id {
        let id = self.plan.whole(mask);
        if !mask.not {
            return id;
        }
        let ones = self.node(Node::Bits(-1));
        self.two("pxor", id, ones)
    }

    fn both(&mut self, one: Mask, two: Mask) -> Option<Mask> {
        if one.size != two.size {
            return None;
        }
        let (id, not) = match (one.not, two.not) {
            (false, false) => (self.two("pand", one.id, two.id), false),
            (true, true) => (self.two("por", one.id, two.id), true),
            (true, false) => (self.two("pandn", one.id, two.id), false),
            (false, true) => (self.two("pandn", two.id, one.id), false),
        };
        let full = one.full && two.full;
        Some(Mask {
            id,
            not,
            full,
            ..one
        })
    }

    fn either(&mut self, one: Mask, two: Mask) -> Option<Mask> {
        let not = |mask: Mask| Mask {
            not: !mask.not,
            ..mask
        };
        self.both(not(one), not(two)).map(not)
    }

    fn narrow(&mut self, when: When, more: When) -> Option<When> {
        match (when, more) {
            (When::Always, more) => Some(more),
            (When::Mask(one), When::Mask(two)) => self.both(one, two).map(When::Mask),
            _ => None,
        }
    }

    fn leave(&mut self, at: u32, term: Term, when: When, flags: &Flags) -> Option<()> {
        let (cond, then, other) = match term {
            Term::Jump(to) => {
                self.edges.insert((at, to), when);
                return Some(());
            }
            Term::Branch(cond, then, other) if then != other => (cond, then, other),
            _ => return None,
        };
        let (stays, leaves) = (self.is_inside(then), self.is_inside(other));
        let inner = match (stays, leaves) {
            (true, false) => Some((then, cond)),
            (false, true) => Some((other, cond.not())),
            _ => None,
        };
        match (self.truth(flags, cond)?, inner) {
            (Truth::Fixed(ins), Some((to, cond))) if !self.may_differ => {
                self.plan.steps.push(Step::Same(ins, cond));
                self.edges.insert((at, to), when);
            }
            (Truth::Row(by, limit), Some((to, cond))) => {
                self.plan.steps.push(Step::Row(by, limit, cond));
                self.edges.insert((at, to), when);
            }
            (Truth::Ahead(by, overflows), Some((to, _))) if overflows == (to != then) => {
                self.keep_below(by)?;
                self.edges.insert((at, to), when);
            }
            (Truth::Grown(phi, is_signed, grows), Some((to, _))) if grows == (to != then) => {
                let kind = if is_signed {
                    Kind::Signed
                } else {
                    Kind::Unsigned
                };
                if *self.checks.entry(phi).or_insert(kind) != kind {
                    return None;
                }
                self.may_leave = true;
                self.edges.insert((at, to), when);
            }
            (Truth::When(When::Mask(mask)), Some((to, _))) => {
                let mask = Mask {
                    not: mask.not ^ (to == then),
                    ..mask
                };
                let When::Mask(mask) = self.narrow(when, When::Mask(mask))? else {
                    return None;
                };
                self.plan.stops.push(mask);
                self.may_leave = true;
                self.may_differ |= !matches!(flags, Flags::Result(..));
                self.edges.insert((at, to), when);
            }
            (Truth::When(more), None) => {
                let other_way = match more {
                    When::Mask(mask) => When::Mask(Mask {
                        not: !mask.not,
                        ..mask
                    }),
                    When::Better(best, holds) => When::Better(best, !holds),
                    When::Always => return None,
                };
                self.may_differ = true;
                let ways = [(then, more), (other, other_way)];
                for (to, more) in ways {
                    let when = self.narrow(when, more)?;
                    self.edges.insert((at, to), when);
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Makes sure that the counter with a number added fits in every round.
    fn keep_below(&mut self, by: i64) -> Option<()> {
        const LESS: Cond = Cond(12);
        const FAR: i64 = 1 << 30;
        if !(0..FAR).contains(&by) {
            return None;
        }
        // A counter that is less than another number has room for one more.
        let is_less = |step: &Step| matches!(step, Step::Row(0, _, LESS));
        if by > 1 || by == 1 && !self.plan.steps.iter().any(is_less) {
            let limit = Arg::Imm(i64::MAX - by + 1);
            self.plan.steps.push(Step::Row(0, limit, LESS));
        }
        Some(())
    }

    /// What a value is where several ways meet.
    fn join(&mut self, at: u32, phi: &Ins) -> Option<Known> {
        let preds = &self.code.blocks[at as usize].preds;
        let inputs = &phi.fixed.as_ref()?.uses;
        let mut ways = Vec::with_capacity(preds.len());
        for (pred, &(_, val)) in preds.iter().zip(inputs) {
            let when = *self.edges.get(&(*pred, at))?;
            ways.push((when, self.value(Arg::Val(val))));
        }
        let (_, first) = ways.first()?;
        if ways.iter().all(|(_, known)| known == first) {
            return Some(first.clone());
        }
        let sums = ways.iter().map(|(when, known)| match known {
            Known::Sum(sum) => Some((*when, sum.clone())),
            _ => None,
        });
        if let Some(sums) = sums.collect::<Option<Vec<_>>>() {
            return Some(self.merge(&sums).map_or(Known::Nothing, Known::Sum));
        }
        match <[_; 2]>::try_from(ways) {
            Ok([one, two]) => self.choose(one, two),
            Err(_) => Some(Known::Nothing),
        }
    }

    /// One sum for several ways, each of which adds its own parts.
    fn merge(&mut self, ways: &[(When, Sum)]) -> Option<Sum> {
        let (_, first) = ways.first()?;
        let same = |at: usize| {
            let part = first.parts.get(at);
            part.is_some() && ways.iter().all(|(_, sum)| sum.parts.get(at) == part)
        };
        let same = (0..).take_while(|&at| same(at)).count();
        let (_, longest) = ways.iter().max_by_key(|(_, sum)| sum.parts.len())?;
        let mut merged = longest.clone();
        for (when, sum) in ways {
            let is_like = (sum.bits, sum.high) == (merged.bits, merged.high);
            if sum.phi != merged.phi || sum.bits != 0 && !is_like {
                return None;
            }
            for &(part, minus) in &sum.parts[same..] {
                let When::Mask(mask) = *when else {
                    return None;
                };
                let part = self.only_where(part, mask)?;
                merged.parts.push((part, minus));
            }
        }
        // The masked parts stand behind those of the way that was copied.
        merged.parts.drain(same..longest.parts.len());
        Some(merged)
    }

    /// A value that is one of two, each in its rounds.
    fn choose(&mut self, one: (When, Known), two: (When, Known)) -> Option<Known> {
        if one.1 == two.1 {
            return Some(one.1);
        }
        match (one, two) {
            ((When::Better(best, first), a), (When::Better(..), b)) => {
                let (new, old) = if matches!(a, Known::Lanes(_)) {
                    ((a, first), b)
                } else {
                    ((b, !first), a)
                };
                let is_old = matches!(&old, Known::Sum(sum) if sum.phi == best.phi
                    && sum.parts.is_empty());
                let (Known::Lanes(lanes), true) = (new.0, is_old) else {
                    return Some(Known::Nothing);
                };
                if lanes != best.lanes || best.kind == Kind::Float && !new.1 {
                    return Some(Known::Nothing);
                }
                Some(Known::Best(Best {
                    lanes,
                    is_most: best.is_most == new.1,
                    ..best
                }))
            }
            ((one, Known::Sum(a)), (two, Known::Sum(b))) => {
                let merged = self.merge(&[(one, a), (two, b)]);
                Some(merged.map_or(Known::Nothing, Known::Sum))
            }
            ((When::Mask(mask), a), (When::Mask(_), b)) => {
                Some(self.pick(mask, &a, &b).unwrap_or(Known::Nothing))
            }
            _ => Some(Known::Nothing),
        }
    }

    /// The first number where the mask is set and the second one elsewhere.
    fn pick(&mut self, mask: Mask, one: &Known, two: &Known) -> Option<Known> {
        let (one, two) = self.level(one, two, 0)?;
        if one.size != mask.size {
            return None;
        }
        let whole = self.whole(mask);
        let differ = self.two("pxor", one.id, two.id);
        let chosen = self.two("pand", differ, whole);
        let id = self.two("pxor", chosen, two.id);
        Some(Known::Lanes(Lanes { id, ..one }))
    }

    /// What a part adds if only some rounds add it.
    fn only_where(&mut self, part: Part, mask: Mask) -> Option<Part> {
        match part {
            Part::Same(by) => Some(Part::Where(mask, by)),
            Part::Where(other, by) => Some(Part::Where(self.both(mask, other)?, by)),
            Part::Lanes(lanes) if lanes.size == mask.size => {
                let whole = self.whole(mask);
                let id = self.two("pand", lanes.id, whole);
                Some(Part::Lanes(Lanes { id, ..lanes }))
            }
            Part::Lanes(_) => None,
        }
    }

    /// Makes numbers of one size of two operands that are compared or chosen from,
    /// of which one has lanes. All `bits` of both follow from them in the same way.
    fn level(&mut self, one: &Known, two: &Known, bits: u16) -> Option<(Lanes, Lanes)> {
        match (one, two) {
            (Known::Lanes(a), Known::Lanes(b)) => {
                let is_same = a.size == b.size && (a.high == b.high || a.size == 8);
                let is_exact = a.size * 8 == i64::from(bits);
                (is_same && (is_exact || a.size == 8 || a.high != High::Any) || {
                    a.size == b.size && is_exact
                })
                .then_some((*a, *b))
            }
            (Known::Lanes(a), Known::Fixed(arg)) => Some((*a, self.spread(*arg, *a, bits)?)),
            (Known::Fixed(arg), Known::Lanes(b)) => Some((self.spread(*arg, *b, bits)?, *b)),
            _ => None,
        }
    }

    /// The same number for every round next to other ones.
    fn spread(&mut self, arg: Arg, like: Lanes, bits: u16) -> Option<Lanes> {
        let size = like.size as u16 * 8;
        let fits = size == 64 || size == bits || self.fills(arg, size, like.high);
        let node = match arg {
            Arg::Imm(imm) => Node::Bits(repeated(imm, like.size)),
            Arg::Val(val) => Node::Same(val, like.size),
            _ => return None,
        };
        let id = fits.then(|| self.node(node))?;
        Some(Lanes { id, ..like })
    }

    /// Whether the bits of a register above a number follow from it.
    fn fills(&self, arg: Arg, size: u16, high: High) -> bool {
        match arg {
            Arg::Imm(imm) => match high {
                High::Zero => (0..1i64 << size).contains(&imm),
                High::Sign => cut(imm, size) == imm,
                High::Any => false,
            },
            Arg::Val(val) => self.define(val).is_some_and(|ins| {
                let is_cut = match high {
                    High::Zero => ins.op == Op::Zext || ins.op == Op::Mov && ins.bits == 32,
                    High::Sign => ins.op == Op::Sext && ins.bits == 64,
                    High::Any => false,
                };
                let from = if ins.op == Op::Mov { 32 } else { ins.from };
                is_cut && from == size
            }),
            _ => false,
        }
    }

    /// A place by its first round if the rounds use one after the other, or one
    /// that stays the same.
    fn place(&self, mem: &Mem, size: i64) -> Option<(Mem, bool)> {
        let known = |val: Val| match val {
            NO_VAL => Known::Fixed(Arg::None),
            val => self.value(Arg::Val(val)),
        };
        let base = match mem.base {
            Base::Val(val) => known(val),
            _ => Known::Fixed(Arg::None),
        };
        let counter = self.plan.counter;
        let disp = |by: i64, scale: i64| mem.disp.checked_add(by.checked_mul(scale)?);
        let place = match (base, known(mem.index)) {
            (Known::Fixed(_), Known::Fixed(_)) => return Some((*mem, false)),
            (Known::Fixed(_), Known::Row(by)) => Mem {
                index: counter,
                disp: disp(by, i64::from(mem.scale))?,
                ..*mem
            },
            (Known::Row(by), Known::Fixed(_)) if mem.scale == 1 && mem.index != NO_VAL => Mem {
                base: Base::Val(mem.index),
                index: counter,
                scale: 1,
                disp: disp(by, 1)?,
            },
            _ => return None,
        };
        let is_near = place.disp.unsigned_abs() < 1 << 30;
        (i64::from(place.scale) == size && is_near).then_some((place, true))
    }

    fn load(&mut self, mem: Mem, size: i64, high: High) -> Option<Lanes> {
        let has_known = self
            .loads
            .iter()
            .any(|one| one.mem == mem && one.size == size);
        if (self.may_differ || self.now_differs()) && !has_known || !matches!(size, 1 | 4 | 8) {
            return None;
        }
        self.loads.push(Access {
            mem,
            size,
            at: self.time,
        });
        let id = self.node(Node::Load(mem));
        Some(Lanes { id, size, high })
    }

    /// Whether only some rounds get to the block that is being read.
    fn now_differs(&self) -> bool {
        self.when.values().any(|when| *when != When::Always)
    }

    /// The operand of an operation, which may be a place in memory.
    fn operand(&mut self, arg: Arg, bits: u16) -> Known {
        let Arg::Mem(mem) = arg else {
            return self.value(arg);
        };
        let size = i64::from(bits / 8);
        match self.place(&mem, size) {
            Some((mem, true)) => {
                let high = if bits == 32 { High::Zero } else { High::Any };
                let lanes = self.load(mem, size, high);
                lanes.map_or(Known::Nothing, Known::Lanes)
            }
            _ => Known::Nothing,
        }
    }

    /// Reads an instruction whose operands all stay the same.
    fn make(&mut self, ins: &Ins) -> Option<Known> {
        let mem = ins.args.iter().find_map(|arg| match arg {
            Arg::Mem(mem) if ins.op != Op::Lea => Some(*mem),
            _ => None,
        });
        if let Some(mem) = mem {
            let is_early = self.may_leave || self.may_differ || self.now_differs();
            if is_early && !is_readable(&self.reached, &mem) {
                return None;
            }
            self.fixed_loads.push((mem, ins.memory_bits()));
        }
        self.plan.steps.push(Step::Make(ins.clone()));
        Some(Known::Fixed(match (ins.op, ins.args[0]) {
            (Op::Mov, Arg::Imm(imm)) => Arg::Imm(imm),
            _ => Arg::Val(ins.def),
        }))
    }

    fn visit(&mut self, ins: &Ins, when: When, flags: &mut Flags) -> Option<Known> {
        let mut is_fixed = ins.fixed.is_none() && !ins.reads_flags();
        ins.each_use(|val| is_fixed &= matches!(self.value(Arg::Val(val)), Known::Fixed(_)));
        let before = match ins.sets_flags() {
            true => std::mem::replace(flags, Flags::Nothing),
            false => flags.clone(),
        };
        if is_fixed && is_plain(ins) {
            if ins.sets_flags() {
                *flags = Flags::Fixed(ins.clone());
            }
            return self.make(ins);
        }
        let [first, second, _] = ins.args;
        let known = match ins.op {
            Op::Cmp | Op::Test | Op::FCmp(_) => {
                let is_loaded = ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
                *flags = match is_fixed && !is_loaded {
                    true => Flags::Fixed(ins.clone()),
                    false => self.compare(ins),
                };
                Known::Nothing
            }
            Op::Store => {
                self.store(ins, when)?;
                Known::Nothing
            }
            Op::Mov | Op::Zext | Op::Sext => self.extend(ins),
            Op::Lea => match first {
                Arg::Mem(mem) if mem.index == NO_VAL => match mem.base {
                    Base::Val(val) => self.step(self.value(Arg::Val(val)), mem.disp),
                    _ => Known::Nothing,
                },
                _ => Known::Nothing,
            },
            Op::Alu(kind) => self.alu(kind, ins, flags),
            Op::Not => match self.value(first) {
                Known::Lanes(lanes) if lanes.size * 8 == i64::from(ins.bits) => {
                    let ones = self.node(Node::Bits(-1));
                    let id = self.two("pxor", lanes.id, ones);
                    Known::Lanes(Lanes {
                        id,
                        high: after(ins.bits),
                        ..lanes
                    })
                }
                _ => Known::Nothing,
            },
            Op::FAlu(name) => self.float(name, ins),
            Op::Convert("movq") => match self.value(first) {
                Known::Lanes(lanes) if lanes.size == 8 => Known::Lanes(lanes),
                Known::Sum(sum) if sum.parts.is_empty() => Known::Sum(sum),
                _ => Known::Nothing,
            },
            Op::Cmov(cond) if ins.bits == 64 => {
                let (kept, moved) = (self.value(first), self.operand(second, ins.bits));
                match self.truth(&before, cond) {
                    Some(Truth::When(when)) => {
                        let other = match when {
                            When::Mask(mask) => When::Mask(Mask {
                                not: !mask.not,
                                ..mask
                            }),
                            When::Better(best, holds) => When::Better(best, !holds),
                            When::Always => return None,
                        };
                        self.choose((when, moved), (other, kept))?
                    }
                    _ => Known::Nothing,
                }
            }
            _ if ins.has_effect() => return None,
            _ => Known::Nothing,
        };
        Some(known)
    }

    fn step(&self, known: Known, by: i64) -> Known {
        match known {
            Known::Row(at) => at.checked_add(by).map_or(Known::Nothing, Known::Row),
            _ => Known::Nothing,
        }
    }

    fn store(&mut self, ins: &Ins, when: When) -> Option<()> {
        let (Arg::Mem(mem), size) = (ins.args[0], i64::from(ins.bits / 8)) else {
            return None;
        };
        let (mem, true) = self.place(&mem, size)? else {
            return None;
        };
        if when != When::Always || !matches!(size, 1 | 4 | 8) {
            return None;
        }
        let lanes = match self.value(ins.args[1]) {
            Known::Lanes(lanes) if lanes.size == size => lanes,
            Known::Fixed(arg) => {
                let like = Lanes {
                    id: 0,
                    size,
                    high: High::Any,
                };
                self.spread(arg, like, ins.bits)?
            }
            _ => return None,
        };
        self.stores.push(Access {
            mem,
            size,
            at: self.time,
        });
        self.plan.stores.push((mem, lanes));
        Some(())
    }

    /// Reads a copy, a load or an extension.
    fn extend(&mut self, ins: &Ins) -> Known {
        let (from, high) = match ins.op {
            Op::Zext => (ins.from, High::Zero),
            Op::Sext if ins.bits == 64 => (ins.from, High::Sign),
            Op::Sext => return Known::Nothing,
            _ => (
                ins.bits,
                if ins.bits == 32 {
                    High::Zero
                } else {
                    High::Any
                },
            ),
        };
        let size = i64::from(from / 8);
        if let Arg::Mem(mem) = ins.args[0] {
            let Some((mem, true)) = self.place(&mem, size) else {
                return Known::Nothing;
            };
            let lanes = self.load(mem, size, high);
            return lanes.map_or(Known::Nothing, Known::Lanes);
        }
        let known = self.value(ins.args[0]);
        if ins.op == Op::Mov && ins.bits >= 64 {
            return known;
        }
        match known {
            Known::Lanes(lanes) if lanes.size == size => Known::Lanes(Lanes { high, ..lanes }),
            Known::Lanes(lanes) if lanes.size < size => match (lanes.high, ins.op) {
                (High::Zero, _) | (High::Sign, Op::Sext) => Known::Lanes(lanes),
                _ => Known::Nothing,
            },
            Known::Sum(sum) if sum.bits == 32 && from == 32 => Known::Sum(Sum { high, ..sum }),
            _ => Known::Nothing,
        }
    }

    fn alu(&mut self, kind: Alu, ins: &Ins, flags: &mut Flags) -> Known {
        let [first, second, _] = ins.args;
        let (one, two) = (self.value(first), self.operand(second, ins.bits));
        let adds = matches!(kind, Alu::Add | Alu::Sub);
        if let (&Known::Row(from), &Known::Fixed(Arg::Imm(by)), true, 64) =
            (&one, &two, adds, ins.bits)
        {
            let by = if kind == Alu::Add {
                Some(by)
            } else {
                by.checked_neg()
            };
            let next = by.map_or(Known::Nothing, |by| self.step(one, by));
            if let Known::Row(to) = next {
                if 0 <= from && from <= to {
                    *flags = Flags::Ahead(to);
                }
            }
            return next;
        }
        match (one, two) {
            (Known::Sum(sum), other) if adds => {
                self.grow(sum, &other, kind == Alu::Sub, ins, flags)
            }
            (other, Known::Sum(sum)) if kind == Alu::Add => {
                self.grow(sum, &other, false, ins, flags)
            }
            (one, two) => {
                let size = i64::from(ins.bits / 8);
                let fits = |known: &Known| match known {
                    Known::Lanes(lanes) => lanes.size == size,
                    Known::Fixed(_) => true,
                    _ => false,
                };
                let all_fixed = matches!((&one, &two), (Known::Fixed(_), Known::Fixed(_)));
                if !fits(&one) || !fits(&two) || all_fixed {
                    return Known::Nothing;
                }
                self.work(kind, &one, &two, ins.bits, flags)
            }
        }
    }

    /// Adds, subtracts or joins the bits of two numbers of the same size.
    fn work(&mut self, kind: Alu, one: &Known, two: &Known, bits: u16, flags: &mut Flags) -> Known {
        let Some((one, two)) = self.level(one, two, bits) else {
            return Known::Nothing;
        };
        let size = one.size;
        let name = match (kind, size) {
            (Alu::Add, 1) => "paddb",
            (Alu::Add, 4) => "paddd",
            (Alu::Add, 8) => "paddq",
            (Alu::Sub, 1) => "psubb",
            (Alu::Sub, 4) => "psubd",
            (Alu::Sub, 8) => "psubq",
            (Alu::And, _) => "pand",
            (Alu::Or, _) => "por",
            (Alu::Xor, _) => "pxor",
            _ => return Known::Nothing,
        };
        let id = self.two(name, one.id, two.id);
        if matches!(kind, Alu::Add | Alu::Sub) {
            *flags = Flags::Result(kind, one.id, two.id, id, size);
        }
        let high = after(bits);
        Known::Lanes(Lanes { id, size, high })
    }

    /// Adds to a sum or subtracts from it.
    fn grow(&mut self, sum: Sum, by: &Known, minus: bool, ins: &Ins, flags: &mut Flags) -> Known {
        let bits = ins.bits;
        let part = match *by {
            Known::Lanes(lanes) => {
                let is_whole = lanes.size * 8 == i64::from(bits);
                let is_small = lanes.size * 8 < i64::from(bits) && lanes.high != High::Any;
                if !is_whole && !is_small {
                    return Known::Nothing;
                }
                Part::Lanes(lanes)
            }
            Known::Fixed(Arg::Imm(by)) => Part::Same(cut(by, bits)),
            _ => return Known::Nothing,
        };
        if !matches!(bits, 32 | 64) || sum.bits != 0 && sum.bits != bits {
            return Known::Nothing;
        }
        *self.grown.entry(sum.phi).or_insert(0) += 1;
        *flags = Flags::Grown(sum.phi);
        let mut parts = sum.parts;
        parts.push((part, minus));
        Known::Sum(Sum {
            bits,
            parts,
            high: after(bits),
            ..sum
        })
    }

    fn float(&mut self, name: &'static str, ins: &Ins) -> Known {
        let name = match name {
            "addss" => "addps",
            "subss" => "subps",
            "mulss" => "mulps",
            _ => return Known::Nothing,
        };
        let (one, two) = (self.value(ins.args[0]), self.operand(ins.args[1], 32));
        match self.level(&one, &two, 32) {
            Some((one, two)) if one.size == 4 => Known::Lanes(Lanes {
                id: self.two(name, one.id, two.id),
                ..one
            }),
            _ => Known::Nothing,
        }
    }

    fn compare(&mut self, ins: &Ins) -> Flags {
        let [first, second, _] = ins.args;
        let bits = ins.bits;
        let (one, two) = (self.operand(first, bits), self.operand(second, bits));
        let (one, two) = match (ins.op, one, two) {
            (Op::Test, one, two) if one != two => return Flags::Nothing,
            (Op::Test, one, _) => (one, Known::Fixed(Arg::Imm(0))),
            (_, one, two) => (one, two),
        };
        let is_float = matches!(ins.op, Op::FCmp(_));
        match (&one, &two) {
            (Known::Row(by), Known::Fixed(limit)) if bits == 64 => Flags::Row(*by, *limit),
            (Known::Sum(sum), Known::Lanes(lanes)) | (Known::Lanes(lanes), Known::Sum(sum))
                if sum.parts.is_empty() =>
            {
                let is_first = matches!(one, Known::Lanes(_));
                let kind = match lanes.high {
                    _ if is_float => Kind::Float,
                    _ if lanes.size * 8 == i64::from(bits) => Kind::Signed,
                    High::Zero => Kind::Unsigned,
                    High::Sign => Kind::Signed,
                    High::Any => return Flags::Nothing,
                };
                Flags::Against(Best {
                    phi: sum.phi,
                    lanes: *lanes,
                    kind,
                    is_most: is_first,
                })
            }
            _ => match self.level(&one, &two, bits) {
                Some((one, two)) if is_float => Flags::Floats(one, two),
                Some((one, two)) => {
                    let is_cut = one.size * 8 < i64::from(bits) && one.high == High::Zero;
                    match one.size * 8 <= i64::from(bits) {
                        true => Flags::Two(one, two, is_cut),
                        false => Flags::Nothing,
                    }
                }
                None => Flags::Nothing,
            },
        }
    }

    /// What a condition says after an instruction.
    fn truth(&mut self, flags: &Flags, cond: Cond) -> Option<Truth> {
        let name = cond.name();
        let mask = match flags {
            Flags::Nothing => return None,
            Flags::Fixed(ins) => return Some(Truth::Fixed(ins.clone())),
            Flags::Row(by, limit) => return Some(Truth::Row(*by, *limit)),
            Flags::Ahead(by) => {
                let overflows = name == "o";
                return (overflows || name == "no").then_some(Truth::Ahead(*by, overflows));
            }
            Flags::Grown(phi) => {
                let (is_signed, grows) = match name {
                    "o" | "no" => (true, name == "o"),
                    "b" | "ae" => (false, name == "b"),
                    _ => return None,
                };
                return Some(Truth::Grown(*phi, is_signed, grows));
            }
            Flags::Against(best) => return self.beats(best, cond),
            &Flags::Two(one, two, is_cut) => self.test(one, two, cond, is_cut)?,
            &Flags::Floats(one, two) => self.test_floats(one, two, name)?,
            &Flags::Result(kind, one, two, result, size) => {
                let mut mask = match name {
                    "o" | "no" => {
                        let (with, other) = match kind {
                            Alu::Add => (two, result),
                            _ => (result, two),
                        };
                        // The sign of the result has to follow from the operands.
                        let left = self.two("pxor", one, result);
                        let right =
                            self.two("pxor", if kind == Alu::Add { with } else { one }, other);
                        Mask {
                            id: self.two("pand", left, right),
                            size,
                            not: false,
                            full: false,
                        }
                    }
                    "b" | "ae" if kind == Alu::Add => self.is_below(result, one, size),
                    "b" | "ae" => self.is_below(one, two, size),
                    _ => return None,
                };
                mask.not ^= cond.0 & 1 != 0;
                mask
            }
        };
        Some(Truth::When(When::Mask(mask)))
    }

    /// Reads a comparison of a number, or of the best one, with the other.
    fn beats(&mut self, best: &Best, cond: Cond) -> Option<Truth> {
        let is_first = best.is_most;
        let cond = if is_first { cond } else { cond.swapped()? };
        let size = best.lanes.size;
        let (is_most, kind) = match (cond.name(), best.kind) {
            ("a", Kind::Float) if is_first => (true, Kind::Float),
            ("b", Kind::Float) if !is_first => (false, Kind::Float),
            (_, Kind::Float) => return None,
            ("g" | "ge", kind) => (true, kind),
            ("l" | "le", kind) => (false, kind),
            ("a" | "ae", _) => (true, Kind::Unsigned),
            ("b" | "be", _) => (false, Kind::Unsigned),
            _ => return None,
        };
        let fits = match kind {
            Kind::Float => size == 8,
            Kind::Signed => size == 4,
            Kind::Unsigned => size != 8,
        };
        let best = Best {
            kind,
            is_most,
            ..*best
        };
        let fits = fits && (kind == Kind::Float || size == 8 || best.lanes.high != High::Any);
        fits.then_some(Truth::When(When::Better(best, true)))
    }

    /// Where a number without a sign is less than another.
    fn is_below(&mut self, one: Id, two: Id, size: i64) -> Mask {
        if size == 1 {
            let most = self.two("pmaxub", one, two);
            return Mask {
                id: self.two("pcmpeqb", most, one),
                size,
                not: true,
                full: true,
            };
        }
        let least = repeated(1 << (size * 8 - 1), size);
        let turned = [one, two].map(|id| match self.plan.nodes[id] {
            Node::Bits(bits) => self.node(Node::Bits(bits ^ least)),
            _ => {
                let least = self.node(Node::Bits(least));
                self.two("pxor", id, least)
            }
        });
        self.is_less(turned[0], turned[1], size)
    }

    /// Where a number with a sign is less than another.
    fn is_less(&mut self, one: Id, two: Id, size: i64) -> Mask {
        let mask = |id, full| Mask {
            id,
            size,
            not: false,
            full,
        };
        if size == 1 {
            return mask(self.two("pcmpgtb", two, one), true);
        }
        if self.plan.nodes[two] == Node::Bits(0) {
            return mask(one, false);
        }
        // The sign of the difference, turned around where it overflows.
        let less = self.two(if size == 4 { "psubd" } else { "psubq" }, one, two);
        let (differ, turned) = (self.two("pxor", two, one), self.two("pxor", less, one));
        let over = self.two("pand", differ, turned);
        mask(self.two("pxor", over, less), false)
    }

    fn test(&mut self, one: Lanes, two: Lanes, cond: Cond, is_cut: bool) -> Option<Mask> {
        let (a, b, size) = (one.id, two.id, one.size);
        let (is_swapped, no) = match cond.name() {
            "l" | "b" | "s" => (false, false),
            "ge" | "ae" | "ns" => (false, true),
            "g" | "a" => (true, false),
            "le" | "be" => (true, true),
            "e" | "ne" => {
                let name = if size == 1 { "pcmpeqb" } else { "pcmpeqd" };
                let mut id = self.two(name, a, b);
                if size == 8 {
                    let other = self.node(Node::Order(id, 0xb1));
                    id = self.two("pand", id, other);
                }
                return Some(Mask {
                    id,
                    size,
                    not: cond == Cond::NE,
                    full: true,
                });
            }
            _ => return None,
        };
        if matches!(cond.name(), "s" | "ns") && self.plan.nodes[b] != Node::Bits(0) {
            return None;
        }
        let (a, b) = if is_swapped { (b, a) } else { (a, b) };
        let is_signed = !matches!(cond.name(), "a" | "ae" | "b" | "be") && !is_cut;
        let mut mask = match is_signed {
            true => self.is_less(a, b, size),
            false => self.is_below(a, b, size),
        };
        mask.not ^= no;
        Some(mask)
    }

    fn test_floats(&mut self, one: Lanes, two: Lanes, cond: &str) -> Option<Mask> {
        const LESS: i64 = 1;
        const AT_MOST: i64 = 2;
        const UNORDERED: i64 = 3;
        let name = if one.size == 8 { "cmppd" } else { "cmpps" };
        let (a, b) = (one.id, two.id);
        let (node, not) = match cond {
            "a" => (Node::Compare(name, b, a, LESS), false),
            "be" => (Node::Compare(name, b, a, LESS), true),
            "ae" => (Node::Compare(name, b, a, AT_MOST), false),
            "b" => (Node::Compare(name, b, a, AT_MOST), true),
            "p" => (Node::Compare(name, a, b, UNORDERED), false),
            "np" => (Node::Compare(name, a, b, UNORDERED), true),
            _ => return None,
        };
        let id = self.node(node);
        Some(Mask {
            id,
            size: one.size,
            not,
            full: true,
        })
    }

    /// Makes sure that the rounds of a block can load all at once before they
    /// store, or adds what has to be known for that.
    fn order_accesses(&mut self) -> Option<()> {
        const MOST_PAIRS: usize = 4;
        if self.stores.is_empty() {
            return Some(());
        }
        const FAR: i64 = 256;
        let places = Places::new(self.code);
        let bits = |size: i64| size as u16 * 8;
        let mut apart = Vec::new();
        for (number, store) in self.stores.iter().enumerate() {
            let place = (&store.mem, bits(store.size));
            let mut fixed = self.fixed_loads.iter();
            if fixed.any(|(mem, width)| may_alias(&places, place, (mem, *width))) {
                return None;
            }
            for other in &self.stores[..number] {
                let far = store.mem.disp - other.mem.disp;
                let fits = match store.mem.base == other.mem.base {
                    true => store.size == other.size && (far == 0 || far.abs() >= FAR),
                    false => !may_alias(&places, place, (&other.mem, bits(other.size))),
                };
                if !fits {
                    return None;
                }
            }
            for load in &self.loads {
                // How far behind the load of the same round the store lies.
                let behind = store.mem.disp - load.mem.disp;
                if store.mem.base == load.mem.base {
                    let is_before = behind <= -store.size || behind <= 0 && load.at < store.at;
                    if store.size != load.size || !is_before && behind < FAR {
                        return None;
                    }
                } else if may_alias(&places, place, (&load.mem, bits(load.size))) {
                    let has_base = |mem: &Mem| matches!(mem.base, Base::Val(_));
                    let is_plain = has_base(&store.mem) && has_base(&load.mem);
                    if !is_plain || store.size != load.size || load.at > store.at {
                        return None;
                    }
                    if !apart.contains(&(store.mem, load.mem)) {
                        apart.push((store.mem, load.mem));
                    }
                }
            }
        }
        if apart.len() > MOST_PAIRS {
            return None;
        }
        let steps = apart
            .into_iter()
            .map(|(store, load)| Step::Apart(store, load));
        self.plan.steps.extend(steps);
        Some(())
    }
}

/// What an operation of a width leaves above its result.
fn after(bits: u16) -> High {
    match bits {
        32 => High::Zero,
        _ => High::Any,
    }
}

impl Plan {
    /// The sizes of the numbers that the rounds load, store and add up.
    pub fn sizes(&self) -> impl Iterator<Item = i64> + '_ {
        let sums = self.sums.iter().flat_map(|sum| &sum.parts);
        let sums = sums.filter_map(|(part, _)| match part {
            Part::Lanes(lanes) => Some(lanes.size),
            Part::Where(mask, _) => Some(mask.size),
            Part::Same(_) => None,
        });
        let stores = self.stores.iter().map(|(_, lanes)| lanes.size);
        let stops = self.stops.iter().map(|mask| mask.size);
        let bests = self.bests.iter().map(|best| best.lanes.size);
        sums.chain(stores).chain(stops).chain(bests)
    }

    /// The number of a node, which is added if it is new.
    pub fn node(&mut self, node: Node) -> Id {
        let known = self.nodes.iter().position(|one| *one == node);
        known.unwrap_or_else(|| {
            self.nodes.push(node);
            self.nodes.len() - 1
        })
    }

    /// Spreads what a mask tells over all bits of each number. Whether the mask
    /// stands for the opposite is left to the reader.
    pub fn whole(&mut self, mask: Mask) -> Id {
        match mask.size {
            _ if mask.full => mask.id,
            1 => {
                let zero = self.node(Node::Bits(0));
                self.node(Node::Two("pcmpgtb", zero, mask.id))
            }
            size => {
                let id = self.node(Node::By("psrad", mask.id, 31));
                match size {
                    8 => self.node(Node::Order(id, 0xf5)),
                    _ => id,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{read, Line, Mask, Node, Plan};
    use crate::direct::x86_64::machine::code::*;
    use crate::direct::x86_64::machine::passes::decide;
    use crate::direct::x86_64::machine::ssa::Order;

    const X: Val = FIRST_VALUE;
    const Y: Val = FIRST_VALUE + 1;
    const LIMIT: Val = FIRST_VALUE + 2;
    const COUNTER: Val = FIRST_VALUE + 3;
    const START: Val = FIRST_VALUE + 4;
    const NEXT: Val = FIRST_VALUE + 5;
    const ONE: Val = FIRST_VALUE + 6;
    const TWO: Val = FIRST_VALUE + 7;
    const RESULT: Val = FIRST_VALUE + 8;

    /// Reads a loop that ends where the condition holds after an operation on
    /// numbers of two rows.
    fn plan(op: Op, bits: u16, cond: Cond) -> Plan {
        let values = |one, two| [Arg::Val(one), Arg::Val(two), Arg::None];
        let load = |def, row| {
            let mem = Mem {
                base: Base::Val(row),
                index: COUNTER,
                scale: (bits / 8) as u8,
                disp: 0,
            };
            Ins::new(Op::Mov, bits, def, [Arg::Mem(mem), Arg::None, Arg::None])
        };
        let mut phi = Ins::new(Op::Phi, 64, COUNTER, [Arg::None; 3]);
        phi.fixed = Some(Box::new(Fixed {
            uses: vec![(0, START), (0, NEXT)],
            ..Fixed::default()
        }));
        let def = if op == Op::Cmp { NO_VAL } else { RESULT };
        let more = [Arg::Val(COUNTER), Arg::Imm(1), Arg::None];
        let blocks = [
            (vec![], Term::Jump(1), vec![]),
            (
                vec![phi, Ins::new(Op::Cmp, 64, NO_VAL, values(COUNTER, LIMIT))],
                Term::Branch(Cond(2), 2, 4),
                vec![0, 3],
            ),
            (
                vec![
                    load(ONE, X),
                    load(TWO, Y),
                    Ins::new(op, bits, def, values(ONE, TWO)),
                ],
                Term::Branch(cond, 4, 3),
                vec![1],
            ),
            (
                vec![Ins::new(Op::Alu(Alu::Add), 64, NEXT, more)],
                Term::Jump(1),
                vec![2],
            ),
            (vec![], Term::Return, vec![1, 2]),
        ];
        let blocks = blocks.map(|(ins, term, preds)| Block {
            ins,
            term,
            preds,
            depth: 0,
        });
        let code = Code {
            blocks: blocks.to_vec(),
            lent: 0,
            records: 0,
            reaches: Vec::new(),
            returns_into: false,
            objects: Vec::new(),
            symbols: Vec::new(),
            inlines: fol_types::tables::HashMap::default(),
            classes: vec![Class::Gpr; 9],
            aim: Aim::Machine,
        };
        let mut home = vec![(u32::MAX, 0); code.values()];
        for (at, block) in (0..).zip(&code.blocks) {
            for (place, ins) in (0..).zip(&block.ins) {
                ins.each_def(|val| home[val as usize] = (at, place));
            }
        }
        let line = Line {
            header: 1,
            before: 0,
            latch: 3,
            blocks: &[1, 2, 3],
            counter: COUNTER,
            start: None,
        };
        read(&code, &Order::new(&code), &home, &line).expect("rounds that run side by side")
    }

    /// Works on all numbers of some bytes in two registers.
    fn each(one: u128, two: u128, size: u32, work: impl Fn(u64, u64) -> u64) -> u128 {
        let bits = size * 8;
        let low = u128::MAX >> (128 - bits);
        (0..128 / bits).fold(0, |all, at| {
            let of = |from: u128| (from >> (at * bits) & low) as u64;
            all | (u128::from(work(of(one), of(two))) & low) << (at * bits)
        })
    }

    /// What a register of a node holds when two rows hold `x` and `y`.
    fn held(plan: &Plan, id: usize, x: u128, y: u128) -> u128 {
        let of = |id| held(plan, id, x, y);
        let all = |holds: bool| if holds { u64::MAX } else { 0 };
        let order = |from: u128, order: i64| {
            (0..4).fold(0, |all, at| {
                let part = from >> ((order as u32 >> (2 * at) & 3) * 32) & 0xffff_ffff;
                all | part << (32 * at)
            })
        };
        match plan.nodes[id] {
            Node::Load(mem) if mem.base == Base::Val(X) => x,
            Node::Load(_) => y,
            Node::Bits(bits) => u128::from(bits as u64) * ((1 << 64) + 1),
            Node::Order(one, by) => order(of(one), by),
            Node::By("psrad", one, by) => each(of(one), 0, 4, |one, _| {
                (i64::from(one as u32 as i32) >> by) as u64
            }),
            Node::Two(name, one, two) => {
                let (one, two) = (of(one), of(two));
                let size = match name.as_bytes()[name.len() - 1] {
                    b'b' => 1,
                    b'd' if name != "pand" => 4,
                    _ => 8,
                };
                match name {
                    "pand" => one & two,
                    "pandn" => !one & two,
                    "por" => one | two,
                    "pxor" => one ^ two,
                    "paddb" | "paddd" | "paddq" => each(one, two, size, u64::wrapping_add),
                    "psubb" | "psubd" | "psubq" => each(one, two, size, u64::wrapping_sub),
                    "pcmpeqb" | "pcmpeqd" => each(one, two, size, |one, two| all(one == two)),
                    "pcmpgtb" => each(one, two, 1, |one, two| all(one as i8 > two as i8)),
                    "pmaxub" => each(one, two, 1, u64::max),
                    other => panic!("{other}"),
                }
            }
            other => panic!("{other:?}"),
        }
    }

    /// Checks in which rounds a loop ends, for numbers next to all limits.
    fn check(op: Op, conds: &[u8], ends: impl Fn(i64, i64, u16, Cond) -> bool) {
        let near = [-3i64, -2, -1, 0, 1, 2, 3, 100];
        for bits in [8u16, 32, 64] {
            let size = u32::from(bits) / 8;
            let least = i64::MIN >> (64 - bits);
            let numbers = near.iter().flat_map(|&by| [by, least.wrapping_add(by)]);
            let numbers: Vec<i64> = numbers.map(|x| x << (64 - bits) >> (64 - bits)).collect();
            let row = |one: i64, two: i64| {
                each(0, 0, 16 / (16 / size), |_, _| 0)
                    | (0..16 / size).fold(0, |all, at| {
                        let number = if at % 2 == 0 { one } else { two };
                        let low = u128::from(number as u64) & (u128::MAX >> (128 - size * 8));
                        all | low << (at * size * 8)
                    })
            };
            for &cond in conds {
                let cond = Cond(cond);
                let plan = plan(op, bits, cond);
                let [mask] = plan.stops[..] else {
                    panic!("{op:?} {bits} {cond:?}: {} masks", plan.stops.len());
                };
                for &x in &numbers {
                    for &y in &numbers {
                        let is_set = |mask: Mask, at: u32| {
                            let id = held(&plan, mask.id, row(x, y), row(y, x));
                            (id >> ((at + 1) * size * 8 - 1) & 1 == 1) != mask.not
                        };
                        let label = format!("{op:?} {bits} {cond:?} {x} {y}");
                        assert_eq!(is_set(mask, 0), ends(x, y, bits, cond), "{label}");
                        assert_eq!(is_set(mask, 1), ends(y, x, bits, cond), "{label}");
                        let whole = plan.nodes.len();
                        let mut more = Plan {
                            nodes: plan.nodes.clone(),
                            stops: Vec::new(),
                            stores: Vec::new(),
                            sums: Vec::new(),
                            checks: Vec::new(),
                            bests: Vec::new(),
                            steps: Vec::new(),
                            blocks: Vec::new(),
                            ..plan
                        };
                        let id = more.whole(mask);
                        assert!(more.nodes.len() <= whole + 2);
                        let all = held(&more, id, row(x, y), row(y, x));
                        let same = each(all, 0, size, |one, _| {
                            u64::from(one == 0 || one == u64::MAX >> (64 - size * 8))
                        });
                        assert_eq!(same, each(0, 0, size, |_, _| 1), "{label}");
                    }
                }
            }
        }
    }

    #[test]
    fn masks_agree_with_every_comparison() {
        let conds = [2, 3, 4, 5, 6, 7, 12, 13, 14, 15];
        check(Op::Cmp, &conds, |x, y, bits, cond| {
            decide(Op::Cmp, bits, x, y, cond).unwrap()
        });
    }

    #[test]
    fn masks_find_every_overflow() {
        for kind in [Alu::Add, Alu::Sub] {
            check(Op::Alu(kind), &[0, 1, 2, 3], |x, y, bits, cond| {
                let (x, y) = (i128::from(x), i128::from(y));
                let is_signed = cond.0 < 2;
                let of = |number: i128| match is_signed {
                    true => number,
                    false => number & ((1 << bits) - 1),
                };
                let exact = match kind {
                    Alu::Add => of(x) + of(y),
                    _ => of(x) - of(y),
                };
                let (least, most) = match is_signed {
                    true => (-1 << (bits - 1), (1 << (bits - 1)) - 1),
                    false => (0, (1 << bits) - 1),
                };
                (least..=most).contains(&exact) == (cond.0 & 1 != 0)
            });
        }
    }
}
