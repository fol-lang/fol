//! Joins tests for zero that lead to the same place into one.

use super::arms::is_light;
use super::code::{Alu, Arg, Class, Code, Cond, Ins, Op, Reach, Term, Val, NO_VAL};
use super::passes::flags_live_in;
use super::select::{end_of, inputs};
use super::ssa::{prune, Order};

/// A value that the end of a block compares with zero.
#[derive(Clone, Copy)]
struct Test {
    val: Val,
    bits: u16,
    /// Where a value other than zero leads, and where zero does.
    some: u32,
    none: u32,
    /// The place of the comparison, unless the flags are those of the value.
    place: Option<usize>,
}

/// What is known about the higher bits of a value.
#[derive(Clone, Copy, Default)]
struct Shown {
    /// From which bit on all of them are zero, if that is known.
    clear: Option<u16>,
    /// Whether the value is 0 or 1.
    is_flag: bool,
}

/// Two blocks in a row whose tests can be one.
struct Pair {
    next: u32,
    first: Test,
    second: Test,
    /// How the two values are joined, and in how many bits.
    kind: Alu,
    bits: u16,
}

/// Lets two blocks in a row test for zero at once, where one way out of both
/// leads to the same place and the second one can run early.
pub fn unite(code: &mut Code) -> bool {
    const MOST_JOINED: usize = 6;
    let reached = code.reached();
    let wants = flags_live_in(code);
    let mut shown = vec![Shown::default(); code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if ins.def != NO_VAL {
            shown[ins.def as usize] = show(ins);
        }
    }
    let mut changed = false;
    for at in Order::new(code).blocks {
        for _ in 0..MOST_JOINED {
            let Some(pair) = pair_at(code, at, &reached, &shown) else {
                break;
            };
            let ends = [&pair.first, &pair.second].map(|test| [test.some, test.none]);
            if ends.iter().flatten().any(|&to| wants[to as usize]) {
                break;
            }
            let (def, known) = (code.fresh(Class::Gpr), known_of(&pair, &shown));
            shown.push(known);
            apply(code, at, pair, def);
            changed = true;
        }
    }
    if changed {
        prune(code);
    }
    changed
}

fn show(ins: &Ins) -> Shown {
    let clear = match ins.op {
        Op::Zext if ins.bits >= 32 => Some(ins.from),
        Op::Mov | Op::Alu(_) | Op::Shift(_) | Op::Lea if ins.bits == 32 => Some(32),
        _ => None,
    };
    let loads = matches!(ins.args[0], Arg::Mem(_));
    Shown {
        clear,
        is_flag: ins.kind.is_truth() && loads && clear.is_some(),
    }
}

fn test_of(code: &Code, at: u32) -> Option<Test> {
    let block = &code.blocks[at as usize];
    let Term::Branch(cond, then, other) = block.term else {
        return None;
    };
    let last = block.ins.len().checked_sub(1)?;
    let ins = &block.ins[last];
    let (val, place) = match (ins.op, ins.args) {
        (Op::Test, [Arg::Val(one), Arg::Val(two), _]) if one == two => (one, Some(last)),
        (Op::Cmp, [Arg::Val(val), Arg::Imm(0), _]) => (val, Some(last)),
        (Op::Alu(Alu::Or | Alu::And), [_, Arg::Val(_) | Arg::Imm(_), _]) => (ins.def, None),
        _ => return None,
    };
    let (some, none) = match cond {
        Cond::NE => (then, other),
        Cond::E => (other, then),
        _ => return None,
    };
    (some != none).then_some(Test {
        val,
        bits: ins.bits,
        some,
        none,
        place,
    })
}

/// The block after this one whose test can happen together with that of this
/// one. Any value other than zero shows in both together, and that none is zero
/// only does if both are truth values.
fn pair_at(code: &Code, at: u32, reached: &[(Val, Reach)], shown: &[Shown]) -> Option<Pair> {
    const MOST_WORK: usize = 2;
    let first = test_of(code, at)?;
    let is_next = |to: u32| to != at && to != 0 && code.blocks[to as usize].preds.len() == 1;
    let either = is_next(first.none)
        .then(|| test_of(code, first.none))
        .flatten();
    let both = is_next(first.some)
        .then(|| test_of(code, first.some))
        .flatten();
    let is_flag = |test: &Test| shown[test.val as usize].is_flag;
    let meet = |next: u32, one: u32, two: u32| {
        let (one, two) = (end_of(code, at, one), end_of(code, next, two));
        let end = &code.blocks[one.0 as usize];
        one.0 == two.0 && inputs(end, one.1).is_some_and(|from| Some(from) == inputs(end, two.1))
    };
    let (next, second, kind) = match (either, both) {
        (Some(second), _) if meet(first.none, first.some, second.some) => {
            (first.none, second, Alu::Or)
        }
        (_, Some(second))
            if is_flag(&first) && is_flag(&second) && meet(first.some, first.none, second.none) =>
        {
            (first.some, second, Alu::And)
        }
        _ => return None,
    };
    let block = &code.blocks[next as usize];
    let work = &block.ins[..second.place.unwrap_or(block.ins.len())];
    let light = work.len() <= MOST_WORK
        && work
            .iter()
            .all(|ins| !ins.reads_flags() && is_light(code, ins, reached));
    if !light {
        return None;
    }
    let bits = width(&first, &second, shown)?;
    Some(Pair {
        next,
        first,
        second,
        kind,
        bits,
    })
}

/// In how many bits two values can be joined.
fn width(one: &Test, two: &Test, shown: &[Shown]) -> Option<u16> {
    let bits = match one.bits.max(two.bits) {
        wide if one.bits == two.bits => wide,
        wide => wide.max(32),
    };
    let fits = |test: &Test| {
        let clear = shown[test.val as usize].clear;
        test.bits == bits || clear.is_some_and(|from| from <= test.bits)
    };
    (fits(one) && fits(two)).then_some(bits)
}

/// What is known about the value that a pair is joined to.
fn known_of(pair: &Pair, shown: &[Shown]) -> Shown {
    let (one, two) = (
        shown[pair.first.val as usize],
        shown[pair.second.val as usize],
    );
    Shown {
        clear: (pair.bits == 32).then_some(32),
        is_flag: one.is_flag && two.is_flag,
    }
}

/// Moves the second test into the first block and joins the values to `def`.
fn apply(code: &mut Code, at: u32, pair: Pair, def: Val) {
    let Pair {
        next,
        first,
        second,
        kind,
        bits,
    } = pair;
    let mut work = std::mem::take(&mut code.blocks[next as usize].ins);
    work.truncate(second.place.unwrap_or(work.len()));
    work.iter_mut().for_each(|ins| ins.kind = ins.kind.early());
    code.blocks[next as usize].term = Term::Trap;
    let block = &mut code.blocks[at as usize];
    block.ins.truncate(first.place.unwrap_or(block.ins.len()));
    block.ins.append(&mut work);
    let args = [Arg::Val(first.val), Arg::Val(second.val), Arg::None];
    block.ins.push(Ins::new(Op::Alu(kind), bits, def, args));
    let on = match kind {
        Alu::Or => second.none,
        _ => second.some,
    };
    block.term = match kind {
        Alu::Or => Term::Branch(Cond::NE, first.some, on),
        _ => Term::Branch(Cond::E, first.none, on),
    };
    let preds = &mut code.blocks[on as usize].preds;
    preds
        .iter_mut()
        .filter(|pred| **pred == next)
        .for_each(|pred| *pred = at);
}
