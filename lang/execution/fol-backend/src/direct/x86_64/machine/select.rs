//! Replaces branches by comparisons of ranges and by conditional moves.

use super::code::{Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL};
use super::passes::{flags_live_in, flags_needed, sweep};
use super::ssa::{loops, prune, Order};
use super::table::HashMap;

const BE: Cond = Cond(6);

/// The least or the greatest number that passes a comparison.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Limit {
    Least(i64),
    Greatest(i64),
}

/// What a comparison with a constant lets through, and whether it takes signs
/// into account.
fn limit(cond: Cond, imm: i64) -> Option<(Limit, bool)> {
    let limit = match cond.name() {
        "ge" | "ae" => Limit::Least(imm),
        "le" | "be" => Limit::Greatest(imm),
        "g" => Limit::Least(imm.checked_add(1)?),
        "l" => Limit::Greatest(imm.checked_sub(1)?),
        "a" if imm != -1 => Limit::Least(imm.wrapping_add(1)),
        "b" if imm != 0 => Limit::Greatest(imm.wrapping_sub(1)),
        _ => return None,
    };
    Some((limit, matches!(cond.name(), "ge" | "le" | "g" | "l")))
}

/// The block that a way leads to past an empty one, and the block before it.
fn through(code: &Code, from: u32, to: u32) -> (u32, u32) {
    let block = &code.blocks[to as usize];
    match block.term {
        Term::Jump(next) if block.ins.is_empty() && block.preds.len() == 1 => (next, to),
        _ => (to, from),
    }
}

/// The block that a way leads to past all empty ones, and the last before it.
pub fn end_of(code: &Code, mut from: u32, mut to: u32) -> (u32, u32) {
    const MOST: usize = 64;
    for _ in 0..MOST {
        let block = &code.blocks[to as usize];
        match block.term {
            Term::Jump(next) if block.ins.is_empty() => (from, to) = (to, next),
            _ => break,
        }
    }
    (to, from)
}

/// What the phis of a block read when it is entered from `pred`.
pub fn inputs(block: &Block, pred: u32) -> Option<Vec<Val>> {
    let mut places = (0..block.preds.len()).filter(|&at| block.preds[at] == pred);
    let place = places.next()?;
    if places.next().is_some() {
        return None;
    }
    let phis = block.ins.iter().take_while(|ins| ins.op == Op::Phi);
    phis.map(|phi| Some(phi.fixed.as_ref()?.uses.get(place)?.1))
        .collect()
}

/// The value and the constant that the end of a block compares.
fn compared(block: &Block) -> Option<(Val, i64, u16)> {
    let ins = block.ins.last().filter(|ins| ins.op == Op::Cmp)?;
    match ins.args {
        [Arg::Val(val), Arg::Imm(imm), _] => Some((val, imm, ins.bits)),
        _ => None,
    }
}

/// Moves operations down to the only test of their result in the next block,
/// so that they can set the flags for it.
pub fn lower_tested(code: &mut Code) {
    let order = Order::new(code);
    let needed = flags_needed(code);
    let mut uses: Vec<Vec<(u32, u32)>> = vec![Vec::new(); code.values()];
    let mut made = vec![(0u32, 0u32); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for (index, ins) in block.ins.iter().enumerate() {
            let is_phi = ins.op == Op::Phi;
            let inputs = ins
                .fixed
                .iter()
                .flat_map(|fixed| &fixed.uses)
                .filter(|_| is_phi);
            for (&(_, val), &pred) in inputs.zip(&block.preds) {
                if val != NO_VAL {
                    uses[val as usize].push((pred, u32::MAX));
                }
            }
            if !is_phi {
                ins.each_use(|val| {
                    if val != NO_VAL {
                        uses[val as usize].push((at as u32, index as u32));
                    }
                });
            }
            ins.each_def(|val| made[val as usize] = (at as u32, index as u32));
        }
    }
    let mut touched = vec![false; code.blocks.len()];
    for at in 0..code.blocks.len() as u32 {
        let block = &code.blocks[at as usize];
        let (&[pred], Term::Branch(..)) = (&block.preds[..], block.term) else {
            continue;
        };
        let Some(place) = block.ins.iter().rposition(Ins::sets_flags) else {
            continue;
        };
        let test = &block.ins[place];
        let val = match (test.op, test.args) {
            (Op::Test, [Arg::Val(one), Arg::Val(two), _]) if one == two => one,
            (Op::Cmp, [Arg::Val(val), Arg::Imm(0), _]) => val,
            _ => continue,
        };
        let (from, index) = made[val as usize];
        let ins = &code.blocks[from as usize].ins[index as usize];
        let moves = from == pred
            && pred != at
            && !touched[from as usize]
            && !touched[at as usize]
            && matches!(ins.op, Op::Alu(Alu::And | Alu::Or | Alu::Xor))
            && ins.bits == test.bits
            && ins.args.iter().all(|arg| !matches!(arg, Arg::Mem(_)))
            && !needed[from as usize][index as usize];
        let is_after = |&(to, index): &(u32, u32)| match to == at {
            true => index as usize >= place,
            false => order.dominates(at, to),
        };
        if moves && uses[val as usize].iter().all(is_after) {
            let ins = code.blocks[from as usize].ins.remove(index as usize);
            code.blocks[at as usize].ins.insert(place, ins);
            touched[from as usize] = true;
            touched[at as usize] = true;
        }
    }
}

/// Tests with one comparison whether a value lies between two constants.
pub fn join_tests(code: &mut Code) {
    for at in 0..code.blocks.len() as u32 {
        while let Some((test, stay, leave, after)) = both_tests(code, at) {
            let (val, least, span, bits) = test;
            let block = &mut code.blocks[at as usize];
            block.ins.pop();
            let mut from = val;
            if least != 0 {
                from = code.fresh(Class::Gpr);
                let address = Arg::Mem(Mem {
                    base: Base::Val(val),
                    index: NO_VAL,
                    scale: 1,
                    disp: least.wrapping_neg(),
                });
                let args = match bits {
                    64 => [address, Arg::None, Arg::None],
                    _ => [Arg::Val(val), Arg::Imm(least), Arg::None],
                };
                let op = if bits == 64 {
                    Op::Lea
                } else {
                    Op::Alu(Alu::Sub)
                };
                code.blocks[at as usize]
                    .ins
                    .push(Ins::new(op, bits, from, args));
            }
            let block = &mut code.blocks[at as usize];
            let args = [Arg::Val(from), Arg::Imm(span), Arg::None];
            block.ins.push(Ins::new(Op::Cmp, bits, NO_VAL, args));
            block.term = Term::Branch(BE, after, leave);
            for pred in &mut code.blocks[after as usize].preds {
                if *pred == stay {
                    *pred = at;
                }
            }
            code.blocks[stay as usize].term = Term::Trap;
        }
    }
    prune(code);
}

/// Tests with one mask whether a value lies in one of several ranges.
pub fn join_sets(code: &mut Code) {
    for at in 0..code.blocks.len() as u32 {
        let Some(set) = set_at(code, at) else {
            continue;
        };
        let count = code.blocks.len() as u32;
        let (inside, outside) = (count, count + 1);
        let number = code.fresh(Class::Gpr);
        let mask = code.fresh(Class::Gpr);
        let (op, by) = match set.from {
            0 => (Op::Mov, Arg::None),
            from => (Op::Alu(Alu::Add), Arg::Imm(-from)),
        };
        // The distances that later tests took may be read further on.
        let mut distances = Vec::new();
        for &block in &set.rest {
            let block = &mut code.blocks[block as usize];
            block.ins.pop();
            distances.append(&mut block.ins);
            block.term = Term::Trap;
        }
        let first = &mut code.blocks[at as usize];
        let limit = [Arg::Val(number), Arg::Imm(set.span), Arg::None];
        let args = [Arg::Val(set.val), by, Arg::None];
        first.ins.pop();
        first.ins.append(&mut distances);
        first.ins.push(Ins::new(op, set.bits, number, args));
        first.ins.push(Ins::new(Op::Cmp, set.bits, NO_VAL, limit));
        first.term = Term::Branch(BE, inside, outside);
        let depth = first.depth;
        let constant = [Arg::Imm(set.mask as i64), Arg::None, Arg::None];
        let numbers = [Arg::Val(mask), Arg::Val(number), Arg::None];
        code.blocks.push(Block {
            ins: vec![
                Ins::new(Op::Mov, 64, mask, constant),
                Ins::new(Op::Has, 64, NO_VAL, numbers),
            ],
            term: Term::Branch(Cond(2), set.hit, outside),
            preds: vec![at],
            depth,
        });
        code.blocks.push(Block {
            ins: Vec::new(),
            term: Term::Jump(set.miss),
            preds: vec![at, inside],
            depth,
        });
        let last = set.rest[set.rest.len() - 1];
        for (block, old, new) in [(set.hit, at, inside), (set.miss, last, outside)] {
            for pred in &mut code.blocks[block as usize].preds {
                if *pred == old {
                    *pred = new;
                }
            }
        }
    }
    sweep(code);
    prune(code);
}

/// Tests of one value that follow each other and lead to the same place.
struct Set {
    val: Val,
    bits: u16,
    from: i64,
    span: i64,
    mask: u64,
    /// The blocks of the tests after the first one.
    rest: Vec<u32>,
    hit: u32,
    miss: u32,
}

/// The end of a block as a test for a range: the value with the ends of the
/// range, the way for the numbers in it and the way for the others.
fn range_test(block: &Block) -> Option<(Span, u32, u32)> {
    let (val, imm, bits) = compared(block)?;
    let Term::Branch(cond, then, other) = block.term else {
        return None;
    };
    let (most, inside, outside) = match cond.name() {
        "e" => (None, then, other),
        "ne" => (None, other, then),
        "be" => (Some(imm), then, other),
        "a" => (Some(imm), other, then),
        "b" => (Some(imm.checked_sub(1)?), then, other),
        "ae" => (Some(imm.checked_sub(1)?), other, then),
        _ => return None,
    };
    let (mut least, span) = match most {
        Some(most) => (0, most),
        None => (imm, 0),
    };
    let before = block.ins.len().checked_sub(2).map(|at| &block.ins[at]);
    let base = before.filter(|ins| ins.def == val && ins.op == Op::Lea && ins.bits == bits);
    let mut from = val;
    if let Some((base, disp)) = base.and_then(|ins| match ins.args[0] {
        Arg::Mem(Mem {
            base: Base::Val(base),
            index: NO_VAL,
            disp,
            ..
        }) => Some((base, disp)),
        _ => None,
    }) {
        from = base;
        least = least.checked_sub(disp)?;
    }
    (span >= 0 && bits == 64).then_some(((from, least, span, bits), inside, outside))
}

fn reads_flags(block: &Block) -> bool {
    let mut touching = block.ins.iter();
    let first = touching.find(|ins| ins.reads_flags() || ins.sets_flags());
    first.is_some_and(Ins::reads_flags)
}

/// Finds such tests from a block on.
fn set_at(code: &Code, at: u32) -> Option<Set> {
    const WIDTH: i64 = 64;
    /// The fewest tests that are worth it when none is for a range.
    const FEWEST: usize = 3;
    let ((val, least, span, bits), hit, mut miss) = range_test(&code.blocks[at as usize])?;
    let (to, pred) = end_of(code, at, hit);
    let taken = inputs(&code.blocks[to as usize], pred)?;
    let mut ranges = vec![(least, span)];
    let mut rest = Vec::new();
    let (mut from, mut most) = (least, least.checked_add(span)?);
    loop {
        let block = &code.blocks[miss as usize];
        let Some(((other, least, span, width), hit, next)) = range_test(block) else {
            break;
        };
        let own = 1 + usize::from(other != val || compared(block)?.0 != val);
        let plain = block.ins.len() == own && block.preds.len() == 1 && miss != at;
        let (end, pred) = end_of(code, miss, hit);
        let same = end == to && inputs(&code.blocks[end as usize], pred)? == taken;
        let ends = (from.min(least), most.max(least.checked_add(span)?));
        let fits = ends.1.checked_sub(ends.0)? < WIDTH;
        if !plain || other != val || width != bits || !same || !fits || next == at {
            break;
        }
        (from, most) = ends;
        ranges.push((least, span));
        rest.push(miss);
        miss = next;
    }
    let has_range = ranges.iter().any(|&(_, span)| span > 0);
    if rest.is_empty() || !has_range && ranges.len() < FEWEST {
        return None;
    }
    let from = if from >= 0 && most < WIDTH { 0 } else { from };
    let span = most - from;
    let reads = |block: u32| reads_flags(&code.blocks[block as usize]);
    if !(0..WIDTH).contains(&span)
        || i32::try_from(from.wrapping_neg()).is_err()
        || reads(to)
        || reads(miss)
    {
        return None;
    }
    let bits_of = |&(least, span): &(i64, i64)| (u64::MAX >> (WIDTH - 1 - span)) << (least - from);
    Some(Set {
        val,
        bits,
        from,
        span,
        mask: ranges.iter().map(bits_of).fold(0, |all, one| all | one),
        rest,
        hit,
        miss,
    })
}

type Span = (Val, i64, i64, u16);

/// Finds two tests that leave to the same place, as the value with the ends of
/// what passes, the block of the second one, the way out and the way on.
fn both_tests(code: &Code, at: u32) -> Option<(Span, u32, u32, u32)> {
    let first = &code.blocks[at as usize];
    let reads_flags = |to: u32| {
        let read = code.blocks[to as usize]
            .ins
            .iter()
            .find(|ins| ins.reads_flags() || ins.sets_flags());
        read.is_some_and(Ins::reads_flags)
    };
    let (val, one, bits) = compared(first)?;
    let Term::Branch(cond, then, other) = first.term else {
        return None;
    };
    for (stay, leave, cond) in [(then, other, cond), (other, then, cond.not())] {
        let second = &code.blocks[stay as usize];
        let plain = second.ins.len() == 1 && second.preds.len() == 1 && stay != leave;
        let Some((same, two, width)) = compared(second).filter(|_| plain) else {
            continue;
        };
        let Term::Branch(next, then, other) = second.term else {
            continue;
        };
        if same != val || width != bits || !matches!(bits, 32 | 64) {
            continue;
        }
        for (after, out, next) in [(then, other, next), (other, then, next.not())] {
            let ((to, pred), (end, last)) = (through(code, at, leave), through(code, stay, out));
            let target = &code.blocks[to as usize];
            if to != end || after == out || after == at || reads_flags(to) || reads_flags(after) {
                continue;
            }
            let (Some(old), Some(new)) = (inputs(target, pred), inputs(target, last)) else {
                continue;
            };
            let limits = (limit(cond, one), limit(next, two));
            let (Some((a, signed)), Some((b, other_signed))) = limits else {
                continue;
            };
            let (least, most) = match (a, b) {
                (Limit::Least(least), Limit::Greatest(most)) => (least, most),
                (Limit::Greatest(most), Limit::Least(least)) => (least, most),
                _ => continue,
            };
            let span = most.wrapping_sub(least);
            let short = |imm: i64| i32::try_from(imm).is_ok();
            let same_half = (least < 0) == (most < 0);
            let same_kind = signed == other_signed
                && (signed || same_half)
                && (bits == 64 || least >= 0 && most >= 0);
            if old == new
                && same_kind
                && least <= most
                && span >= 0
                && short(span)
                && short(least.wrapping_neg())
            {
                return Some(((val, least, span, bits), stay, leave, after));
            }
        }
    }
    None
}

/// Chooses between two values with a conditional move where a branch did
/// nothing else.
pub fn choose(code: &mut Code) {
    for at in 0..code.blocks.len() as u32 {
        let Some(choice) = choice_at(code, at) else {
            continue;
        };
        let Choice {
            side,
            next,
            cond,
            phi,
            one,
            two,
        } = choice;
        let mut set = std::mem::take(&mut code.blocks[side as usize].ins);
        code.blocks[side as usize].term = Term::Trap;
        let def = code.fresh(Class::Gpr);
        let block = &mut code.blocks[at as usize];
        let place = block.ins.iter().rposition(Ins::sets_flags).unwrap_or(0);
        set.extend(block.ins.drain(place..));
        block.ins.append(&mut set);
        let args = [Arg::Val(one), Arg::Val(two), Arg::None];
        block.ins.push(Ins::new(Op::Cmov(cond), 64, def, args));
        block.term = Term::Jump(next);
        let (join, pred) = through(code, at, next);
        let join = &mut code.blocks[join as usize];
        let input = join.preds.iter().position(|&from| from == pred);
        let uses = join.ins[phi].fixed.as_mut().map(|fixed| &mut fixed.uses);
        if let (Some(input), Some(uses)) = (input, uses) {
            uses[input].1 = def;
        }
    }
    prune(code);
}

/// Sets the constants that conditional moves in a loop choose once before it.
pub fn share_constants(code: &mut Code) {
    let order = Order::new(code);
    let found = loops(code, &order);
    let wants = flags_live_in(code);
    let mut constants: HashMap<Val, i64> = HashMap::default();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Mov, Arg::Imm(imm), 32..) = (ins.op, ins.args[0], ins.bits) {
            constants.insert(ins.def, imm);
        }
    }
    let mut done = vec![false; code.blocks.len()];
    for found in &found {
        // Only loops without others in them.
        let inner = !found.blocks.iter().any(|&block| done[block as usize]);
        found
            .blocks
            .iter()
            .for_each(|&block| done[block as usize] = true);
        let header = &code.blocks[found.header as usize];
        let mut outside = header
            .preds
            .iter()
            .filter(|pred| !found.blocks.contains(pred));
        let (Some(&before), None) = (outside.next(), outside.next()) else {
            continue;
        };
        let calls = |&block: &u32| {
            let block = &code.blocks[block as usize];
            block.term != Term::Trap && block.ins.iter().any(|ins| ins.op == Op::Call)
        };
        let only_way = matches!(code.blocks[before as usize].term, Term::Jump(_));
        if !inner || !only_way || wants[found.header as usize] || found.blocks.iter().any(calls) {
            continue;
        }
        let mut shared: Vec<(i64, Val)> = Vec::new();
        for &block in &found.blocks {
            let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
            for ins in body.iter_mut().filter(|ins| matches!(ins.op, Op::Cmov(_))) {
                for arg in &mut ins.args {
                    let Arg::Val(val) = arg else { continue };
                    let Some(&imm) = constants.get(val) else {
                        continue;
                    };
                    let known = shared.iter().find(|(other, _)| *other == imm);
                    *val = match known {
                        Some(&(_, shared)) => shared,
                        None => {
                            let new = code.fresh(Class::Gpr);
                            shared.push((imm, new));
                            new
                        }
                    };
                }
            }
            code.blocks[block as usize].ins = body;
        }
        for (imm, val) in shared {
            let args = [Arg::Imm(imm), Arg::None, Arg::None];
            let set = Ins::new(Op::Mov, 64, val, args);
            code.blocks[before as usize].ins.push(set);
        }
    }
    sweep(code);
}

struct Choice {
    /// The block that only makes the other value.
    side: u32,
    /// The way on.
    next: u32,
    /// When the block at the side is taken.
    cond: Cond,
    phi: usize,
    one: Val,
    two: Val,
}

fn choice_at(code: &Code, at: u32) -> Option<Choice> {
    let block = &code.blocks[at as usize];
    let Term::Branch(cond, then, other) = block.term else {
        return None;
    };
    block.ins.iter().rev().find(|ins| ins.sets_flags())?;
    for (side, next, cond) in [(then, other, cond), (other, then, cond.not())] {
        let aside = &code.blocks[side as usize];
        let Term::Jump(join) = aside.term else {
            continue;
        };
        let is_constant = |ins: &Ins| matches!((ins.op, ins.args[0]), (Op::Mov, Arg::Imm(_)));
        let (to, pred) = through(code, at, next);
        if aside.preds.len() != 1 || aside.ins.len() > 1 || !aside.ins.iter().all(is_constant) {
            continue;
        }
        if to != join || next == side || join == at {
            continue;
        }
        let target = &code.blocks[join as usize];
        let (Some(one), Some(two)) = (inputs(target, pred), inputs(target, side)) else {
            continue;
        };
        let mut apart = (0..one.len()).filter(|&phi| one[phi] != two[phi]);
        let (Some(phi), None) = (apart.next(), apart.next()) else {
            continue;
        };
        let (one, two) = (one[phi], two[phi]);
        let whole = |val: Val| val != NO_VAL && code.class(val) == Class::Gpr;
        if whole(one) && whole(two) {
            return Some(Choice {
                side,
                next,
                cond,
                phi,
                one,
                two,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{limit, Limit};
    use crate::direct::x86_64::machine::code::{Cond, Op};
    use crate::direct::x86_64::machine::passes::decide;

    #[test]
    fn limits_let_the_same_numbers_through() {
        let numbers = [i64::MIN, -3, -2, -1, 0, 1, 2, 3, i64::MAX];
        for cond in [2, 3, 6, 7, 12, 13, 14, 15].map(Cond) {
            for imm in numbers {
                let Some((limit, signed)) = limit(cond, imm) else {
                    continue;
                };
                for number in numbers {
                    let order = |a: i64, b: i64| match signed {
                        true => a <= b,
                        false => a as u64 <= b as u64,
                    };
                    let passes = match limit {
                        Limit::Least(least) => order(least, number),
                        Limit::Greatest(most) => order(number, most),
                    };
                    let holds = decide(Op::Cmp, 64, number, imm, cond);
                    assert_eq!(holds, Some(passes), "{number} {cond:?} {imm}");
                }
            }
        }
    }
}
