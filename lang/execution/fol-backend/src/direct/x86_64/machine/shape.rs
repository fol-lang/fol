//! Changes which way the code goes from block to block.

use super::bounds::implies;
use super::code::{Aim, Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL};
use super::passes::{flags_live_in, flags_needed};
use super::select::{end_of, inputs};
use super::ssa::{loops, prune, rename, split_edges, Loop, Order};
use asma::diag::Span;
use fol_types::tables::HashSet;

/// Which blocks are copied to the ends of the ones before them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Copies {
    /// All that may become simpler, also in front of loops.
    All,
    /// The same, but not in front of loops.
    Inside,
    /// Only those whose branch a branch before them has settled.
    Settled,
}

/// Copies small blocks that end in a branch to the ends of the blocks before
/// them where the branch is likely to become simpler there. Loops come to test
/// at their end.
pub fn thread(code: &mut Code, which: Copies) -> Result<bool, String> {
    const MOST_COPIED: usize = 8;
    const MOST_COPIES: usize = 400;
    split_edges(code);
    tell_ways(code);
    let order = Order::new(code);
    let found = loops(code, &order);
    let mut heads: Vec<bool> = vec![false; code.blocks.len()];
    let mut starts = vec![false; code.blocks.len()];
    for found in &found {
        starts[found.header as usize] = true;
        let header = &code.blocks[found.header as usize];
        heads[found.header as usize] = header
            .term
            .targets()
            .any(|to| code.blocks[to as usize].depth < header.depth);
    }
    let mut made: Vec<Option<(Op, [Arg; 3])>> = vec![None; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if ins.def != NO_VAL {
            made[ins.def as usize] = Some((ins.op, ins.args));
        }
    }
    let is_known = |val: Val| {
        val != NO_VAL
            && matches!(
                made[val as usize],
                Some((Op::Mov, [Arg::Imm(_), ..]) | (Op::Set(_), _) | (Op::Phi, _))
                    | Some((Op::Zext | Op::Alu(Alu::And | Alu::Xor), _))
            )
    };
    let mut changed: HashSet<Val> = HashSet::default();
    let mut copies = 0;
    let mut touched = vec![false; code.blocks.len()];
    for at in 1..code.blocks.len() {
        let block = &code.blocks[at];
        let Term::Branch(..) = block.term else {
            continue;
        };
        let phis = block.ins.iter().take_while(|ins| ins.is_phi()).count();
        let rest = &block.ins[phis..];
        let small = rest.len() <= MOST_COPIED
            && rest
                .iter()
                .all(|ins| ins.fixed.is_none() && !ins.writes_memory() && !takes_row(ins));
        if !small || touched[at] || copies > MOST_COPIES || block.preds.len() < 2 {
            continue;
        }
        // Loops do not test at their end for a fault that is left at the start.
        let is_fault = |to: u32| code.blocks[to as usize].term == Term::Trap;
        if starts[at] && block.term.targets().any(is_fault) {
            continue;
        }
        // What the branch looks at.
        let mut asked: Vec<Val> = Vec::new();
        for ins in rest.iter().rev() {
            let wanted = ins.sets_flags() && asked.is_empty();
            if wanted || ins.def != NO_VAL && asked.contains(&ins.def) {
                ins.each_use(|val| asked.push(val));
            }
        }
        let deciding: Vec<usize> = (0..phis)
            .filter(|&phi| asked.contains(&block.ins[phi].def))
            .collect();
        let preds = block.preds.clone();
        let chosen: Vec<usize> = (0..preds.len())
            .filter(|&input| {
                let from = preds[input] as usize;
                let simpler = deciding.iter().any(|&phi| {
                    let fixed = block.ins[phi].fixed.as_ref();
                    fixed.is_some_and(|fixed| is_known(fixed.uses[input].1))
                });
                let is_back = order.dominates(at as u32, preds[input]);
                let latch = heads[at] && is_back;
                let gains = which != Copies::Settled && (simpler || latch);
                (which == Copies::All || is_back || !starts[at])
                    && from != at
                    && !touched[from]
                    && matches!(code.blocks[from].term, Term::Jump(_))
                    && (gains || is_settled(code, &order, at, input))
            })
            .collect();
        if chosen.is_empty() {
            continue;
        }
        let block = code.blocks[at].clone();
        for &input in &chosen {
            copy_into(code, &block, phis, input, preds[input], &mut changed);
            touched[preds[input] as usize] = true;
            copies += 1;
        }
        touched[at] = true;
        block
            .term
            .targets()
            .for_each(|to| touched[to as usize] = true);
        drop_inputs(&mut code.blocks[at], &chosen);
    }
    if changed.is_empty() && copies == 0 {
        return Ok(false);
    }
    super::ssa::prune(code);
    let mut vars: Vec<Val> = changed.into_iter().collect();
    vars.sort_unstable();
    rename(code, &vars)?;
    Ok(true)
}

/// Whether a branch on the way to a block already tells which way the block
/// goes after one of those before it.
fn is_settled(code: &Code, order: &Order, at: usize, input: usize) -> bool {
    const MOST_STEPS: usize = 32;
    let test_of = |block: &Block| {
        let test = block.ins.iter().rposition(Ins::sets_flags)?;
        let Term::Branch(cond, then, other) = block.term else {
            return None;
        };
        let ins = &block.ins[test];
        let fits = matches!(ins.op, Op::Cmp | Op::Test) && then != other;
        let plain = !ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
        (fits && plain).then_some((cond, then, ins.op, ins.args, ins.bits))
    };
    let block = &code.blocks[at];
    let Some((asked, _, op, mut args, bits)) = test_of(block) else {
        return false;
    };
    for arg in &mut args {
        let Arg::Val(val) = arg else {
            continue;
        };
        let made = block.ins.iter().find(|ins| ins.def == *val);
        *val = match made.map(|ins| (ins.is_phi(), ins.fixed.as_ref())) {
            None => *val,
            Some((true, Some(fixed))) if fixed.uses[input].1 != NO_VAL => fixed.uses[input].1,
            _ => return false,
        };
    }
    let mut below = block.preds[input];
    for _ in 0..MOST_STEPS {
        let above = order.idom[below as usize];
        if above == below {
            break;
        }
        if code.blocks[below as usize].preds[..] == [above] {
            let known = test_of(&code.blocks[above as usize]);
            let same = known.filter(|known| (known.2, known.3, known.4) == (op, args, bits));
            if let Some((cond, then, ..)) = same {
                let cond = if then == below { cond } else { cond.not() };
                if implies(cond, asked).is_some() {
                    return true;
                }
            }
        }
        below = above;
    }
    false
}

/// Gives the ways that leave a routine at its start an end of their own.
pub fn part_exits(code: &mut Code) -> Result<bool, String> {
    const MOST: usize = 4;
    const LONGEST: usize = 4;
    split_edges(code);
    let mut changed: HashSet<Val> = HashSet::default();
    let mut parted = false;
    let mut at = 0u32;
    for _ in 0..MOST {
        let on = match code.blocks[at as usize].term {
            Term::Jump(to) => to,
            Term::Branch(_, then, other) => {
                let end_of = |way: u32| {
                    let edge = &code.blocks[way as usize];
                    let Term::Jump(next) = edge.term else {
                        return None;
                    };
                    // Ways may meet in an empty block before the end.
                    let (last, end) = match &code.blocks[next as usize] {
                        meet if meet.ins.is_empty() => match meet.term {
                            Term::Jump(end) => (next, end),
                            _ => (way, next),
                        },
                        _ => (way, next),
                    };
                    let block = &code.blocks[end as usize];
                    let phis = block.ins.iter().take_while(|ins| ins.is_phi()).count();
                    let is_small = edge.ins.len() + block.ins.len() - phis <= LONGEST;
                    let input = block.preds.iter().position(|&pred| pred == last)?;
                    (is_small && block.term == Term::Return).then_some((next, end, phis, input))
                };
                let (way, on) = match (end_of(then), end_of(other)) {
                    (Some(_), _) => (then, other),
                    (None, Some(_)) => (other, then),
                    // One of the ways may leave the routine a branch later.
                    _ => {
                        let leaves = |way: u32| {
                            let block = &code.blocks[way as usize];
                            let mut ends = block.term.targets().map(end_of);
                            let is_branch = matches!(block.term, Term::Branch(..));
                            is_branch && block.preds.len() == 1 && ends.any(|end| end.is_some())
                        };
                        at = match (leaves(then), leaves(other)) {
                            (true, false) => then,
                            (false, true) => other,
                            _ => break,
                        };
                        continue;
                    }
                };
                let Some((next, end, phis, input)) = end_of(way) else {
                    break;
                };
                let block = code.blocks[end as usize].clone();
                if block.preds.len() > 1 || next != end {
                    copy_into(code, &block, phis, input, way, &mut changed);
                    match next == end {
                        true => drop_inputs(&mut code.blocks[end as usize], &[input]),
                        false => code.blocks[next as usize].preds.retain(|&pred| pred != way),
                    }
                    parted = true;
                }
                on
            }
            _ => break,
        };
        if code.blocks[on as usize].preds.len() != 1 {
            break;
        }
        at = on;
    }
    if parted {
        prune(code);
        let mut vars: Vec<Val> = changed.into_iter().collect();
        vars.sort_unstable();
        rename(code, &vars)?;
    }
    Ok(parted)
}

/// Gives a joining block the constant that a truth value has on a way into it,
/// where the branch onto that way was taken for that value.
fn tell_ways(code: &mut Code) {
    for at in 0..code.blocks.len() {
        let Term::Branch(cond, then, other) = code.blocks[at].term else {
            continue;
        };
        let known = decided(&code.blocks[at].ins, cond);
        if known.is_empty() || then == other {
            continue;
        }
        for (way, taken) in [(then, true), (other, false)] {
            let Term::Jump(join) = code.blocks[way as usize].term else {
                continue;
            };
            if code.blocks[way as usize].preds.len() != 1 {
                continue;
            }
            let from = &code.blocks[join as usize];
            let Some(input) = from.preds.iter().position(|&pred| pred == way) else {
                continue;
            };
            let phis = from.ins.iter().take_while(|ins| ins.is_phi()).count();
            for phi in 0..phis {
                let given = |code: &mut Code| {
                    let fixed = code.blocks[join as usize].ins[phi].fixed.as_mut()?;
                    let given = &mut fixed.uses[input].1;
                    let (_, when) = known.iter().find(|(val, _)| val == given)?;
                    Some((*given, i64::from(*when == taken)))
                };
                let Some((_, truth)) = given(code) else {
                    continue;
                };
                let fresh = code.fresh(Class::Gpr);
                let args = [Arg::Imm(truth), Arg::None, Arg::None];
                let set = Ins::new(Op::Mov, 64, fresh, args);
                code.blocks[way as usize].ins.push(set);
                if let Some(fixed) = &mut code.blocks[join as usize].ins[phi].fixed {
                    fixed.uses[input].1 = fresh;
                }
            }
        }
    }
}

/// The truth values that the branch at the end of a block settles, and whether
/// they are true when it is taken.
fn decided(body: &[Ins], cond: Cond) -> Vec<(Val, bool)> {
    let mut known: Vec<(Val, bool)> = Vec::new();
    let Some(test) = body.iter().rposition(|ins| ins.sets_flags()) else {
        return known;
    };
    let (is, is_not) = (Cond(4), Cond(5));
    let ins = &body[test];
    let is_truth = |val: Val| {
        let made = body.iter().find(|ins| ins.def == val);
        made.is_some_and(|ins| matches!(ins.op, Op::Set(_)) && ins.args[0] == Arg::None)
    };
    if let (Op::Test, Arg::Val(one), Arg::Val(two)) = (ins.op, ins.args[0], ins.args[1]) {
        if one == two && (cond == is || cond == is_not) && is_truth(one) {
            known.push((one, cond == is_not));
        }
    }
    let same = |other: &Ins| {
        matches!(ins.op, Op::Cmp | Op::Test)
            && (other.op, other.bits, other.args) == (ins.op, ins.bits, ins.args)
    };
    let quiet = body.iter().all(|ins| !ins.writes_memory());
    let mut flags = None;
    for (at, other) in body.iter().enumerate() {
        if let (Op::Set(set), Some(from), Arg::None) = (other.op, flags, other.args[0]) {
            if from == test || quiet && same(&body[from]) {
                if set == cond {
                    known.push((other.def, true));
                } else if set.0 == cond.0 ^ 1 {
                    known.push((other.def, false));
                }
            }
        }
        if other.sets_flags() {
            flags = Some(at);
        }
    }
    // Copies and wider forms of these are settled as well.
    for ins in body {
        if let (Op::Zext | Op::Mov, Arg::Val(val)) = (ins.op, ins.args[0]) {
            if let Some(&(_, when)) = known.iter().find(|(known, _)| *known == val) {
                known.push((ins.def, when));
            }
        }
    }
    known
}

/// Adds a copy of the block to the end of one before it. The values it makes
/// are then set in more than one place.
fn copy_into(
    code: &mut Code,
    block: &Block,
    phis: usize,
    input: usize,
    from: u32,
    changed: &mut HashSet<Val>,
) {
    let at = match code.blocks[from as usize].term {
        Term::Jump(at) => at,
        _ => return,
    };
    let mut body = Vec::with_capacity(block.ins.len() + phis);
    let mut set = Vec::with_capacity(phis);
    for phi in &block.ins[..phis] {
        changed.insert(phi.def);
        let val = phi
            .fixed
            .as_ref()
            .map_or(NO_VAL, |fixed| fixed.uses[input].1);
        if val == NO_VAL {
            continue;
        }
        let class = code.class(phi.def);
        let bits = if class == super::code::Class::Xmm {
            128
        } else {
            64
        };
        let copy = |def, val| Ins::new(Op::Mov, bits, def, [Arg::Val(val), Arg::None, Arg::None]);
        let held = code.fresh(class);
        body.push(copy(held, val));
        set.push(copy(phi.def, held));
    }
    body.append(&mut set);
    for ins in &block.ins[phis..] {
        ins.each_def(|val| {
            changed.insert(val);
        });
        body.push(ins.clone());
    }
    code.blocks[from as usize].ins.append(&mut body);
    code.blocks[from as usize].term = block.term;
    for to in block.term.targets() {
        add_input(&mut code.blocks[to as usize], at, from);
    }
}

/// Gives the phis of a block the same input from `more` as from `like`.
pub(super) fn add_input(block: &mut Block, like: u32, more: u32) {
    let Some(place) = block.preds.iter().position(|&pred| pred == like) else {
        return;
    };
    block.preds.push(more);
    let input = block.preds.len() as u16 - 1;
    for ins in block.ins.iter_mut().take_while(|ins| ins.is_phi()) {
        if let Some(fixed) = &mut ins.fixed {
            let val = fixed.uses[place].1;
            fixed.uses.push((input, val));
        }
    }
}

/// Removes some of the ways into a block.
pub fn drop_inputs(block: &mut Block, gone: &[usize]) {
    let mut input = 0;
    block.preds.retain(|_| {
        input += 1;
        !gone.contains(&(input - 1))
    });
    for ins in block.ins.iter_mut().take_while(|ins| ins.is_phi()) {
        if let Some(fixed) = &mut ins.fixed {
            fixed
                .uses
                .retain(|(input, _)| !gone.contains(&(*input as usize)));
            for (at, input) in fixed.uses.iter_mut().enumerate() {
                input.0 = at as u16;
            }
        }
    }
}

/// A row of blocks that compare one value with constants.
struct Chain {
    val: Val,
    bits: u16,
    blocks: Vec<u32>,
    /// The constants, by the block that compares with them.
    cases: Vec<(i64, u32)>,
    other: u32,
}

/// Replaces rows of comparisons of one value by a search.
pub fn search(code: &mut Code) {
    const FEWEST: usize = 6;
    let mut used = vec![false; code.blocks.len()];
    let order = Order::new(code);
    for &first in &order.blocks {
        if used[first as usize] {
            continue;
        }
        let Some(chain) = follow(code, first, &used) else {
            continue;
        };
        if chain.cases.len() < FEWEST {
            continue;
        }
        chain
            .blocks
            .iter()
            .for_each(|&block| used[block as usize] = true);
        plant(code, chain);
    }
    code.link_like_before();
    prune(code);
}

/// The comparison and the ways at the end of a block.
fn case_of(code: &Code, block: u32) -> Option<(Val, u16, i64, u32, u32)> {
    let block = &code.blocks[block as usize];
    let ins = block.ins.last().filter(|ins| ins.op == Op::Cmp)?;
    let (Arg::Val(val), Arg::Imm(imm)) = (ins.args[0], ins.args[1]) else {
        return None;
    };
    match block.term {
        Term::Branch(Cond::E, then, other) => Some((val, ins.bits, imm, then, other)),
        Term::Branch(Cond::NE, then, other) => Some((val, ins.bits, imm, other, then)),
        _ => None,
    }
}

fn follow(code: &Code, first: u32, used: &[bool]) -> Option<Chain> {
    let (val, bits, imm, _, mut next) = case_of(code, first)?;
    let mut chain = Chain {
        val,
        bits,
        blocks: vec![first],
        cases: vec![(imm, first)],
        other: next,
    };
    loop {
        let block = &code.blocks[next as usize];
        let plain = block.ins.len() == 1 && block.preds.len() == 1 && !used[next as usize];
        let Some((other_val, other_bits, imm, then, other)) = case_of(code, next) else {
            break;
        };
        let known = chain.cases.iter().any(|&(case, _)| case == imm);
        if !plain || other_val != val || other_bits != bits || known || then == other {
            break;
        }
        chain.blocks.push(next);
        chain.cases.push((imm, next));
        next = other;
    }
    chain.other = next;
    Some(chain)
}

fn plant(code: &mut Code, chain: Chain) {
    let Chain {
        val,
        bits,
        blocks,
        mut cases,
        other,
    } = chain;
    let first = blocks[0];
    let last = blocks[blocks.len() - 1];
    // The comparison of the first block moves to one of its own.
    let head = code.blocks.len() as u32;
    let (term, depth) = {
        let block = &mut code.blocks[first as usize];
        (block.term, block.depth)
    };
    let compare = code.blocks[first as usize].ins.pop();
    code.blocks.push(Block {
        ins: compare.into_iter().collect(),
        term,
        preds: vec![first],
        depth,
    });
    for to in term.targets() {
        rename_pred(&mut code.blocks[to as usize], first, head);
    }
    cases[0].1 = head;
    let last = if last == first { head } else { last };
    // All that match nothing meet before the block for them.
    let miss = code.blocks.len() as u32;
    code.blocks.push(Block {
        ins: Vec::new(),
        term: Term::Jump(other),
        preds: Vec::new(),
        depth,
    });
    rename_pred(&mut code.blocks[other as usize], last, miss);
    let signed = |imm: i64| imm << (64 - bits) >> (64 - bits);
    cases.sort_unstable_by_key(|&(imm, _)| signed(imm));
    let root = sift(code, &cases, miss, val, bits, depth)
        .or_else(|| spread(code, &cases, miss, val, bits, depth))
        .unwrap_or_else(|| grow(code, &cases, miss, depth));
    code.blocks[first as usize].term = Term::Jump(root);
}

/// A block, what its phis read, and the cases that lead there with their blocks.
type Way = (u32, Vec<Val>, Vec<(i64, u32)>);

/// Tests all cases that lead to the same place with one mask.
fn sift(
    code: &mut Code,
    cases: &[(i64, u32)],
    miss: u32,
    val: Val,
    bits: u16,
    depth: u32,
) -> Option<u32> {
    /// The fewest cases that are worth it for one, two and three places.
    const FEWEST: [usize; 3] = [3, 5, 6];
    const WIDTH: i64 = 64;
    let (least, most) = (cases.first()?.0, cases.last()?.0);
    let from = if least >= 0 && most < WIDTH { 0 } else { least };
    let span = most.checked_sub(from)?;
    if bits < 32 || span >= WIDTH || i32::try_from(from.wrapping_neg()).is_err() {
        return None;
    }
    let mut ways: Vec<Way> = Vec::new();
    for &(case, block) in cases {
        let (.., hit, _) = case_of(code, block)?;
        let (to, pred) = end_of(code, block, hit);
        let taken = inputs(&code.blocks[to as usize], pred)?;
        match ways.iter_mut().find(|way| (way.0, &way.1) == (to, &taken)) {
            Some(way) => way.2.push((case, block)),
            None => ways.push((to, taken, vec![(case, block)])),
        }
    }
    if cases.len() < *FEWEST.get(ways.len() - 1)? {
        return None;
    }
    // The place with the most cases is tested first.
    ways.sort_by_key(|way| way.2.len());
    let number = code.fresh(Class::Gpr);
    let mut next = miss;
    for (_, _, members) in ways {
        let (_, keeper) = members[0];
        let (.., hit, _) = case_of(code, keeper)?;
        if members.len() == 1 {
            code.blocks[keeper as usize].term = Term::Branch(Cond::E, hit, next);
            next = keeper;
            continue;
        }
        let mut set = 0;
        for (case, block) in members {
            set |= 1 << (case - from);
            code.blocks[block as usize].ins.clear();
            code.blocks[block as usize].term = Term::Trap;
        }
        code.blocks[keeper as usize].term = Term::Jump(hit);
        let mask = code.fresh(Class::Gpr);
        let number = [Arg::Val(mask), Arg::Val(number), Arg::None];
        code.blocks.push(Block {
            ins: vec![
                Ins::new(Op::Mov, 64, mask, [Arg::Imm(set), Arg::None, Arg::None]),
                Ins::new(Op::Has, 64, NO_VAL, number),
            ],
            term: Term::Branch(Cond(2), keeper, next),
            preds: Vec::new(),
            depth,
        });
        next = code.blocks.len() as u32 - 1;
    }
    let (op, by) = match from {
        0 => (Op::Mov, Arg::None),
        _ => (Op::Alu(Alu::Add), Arg::Imm(-from)),
    };
    let limit = [Arg::Val(number), Arg::Imm(span), Arg::None];
    code.blocks.push(Block {
        ins: vec![
            Ins::new(op, bits, number, [Arg::Val(val), by, Arg::None]),
            Ins::new(Op::Cmp, bits, NO_VAL, limit),
        ],
        term: Term::Branch(Cond(7), miss, next),
        preds: Vec::new(),
        depth,
    });
    Some(code.blocks.len() as u32 - 1)
}

/// Builds a table of jumps for cases that lie close together.
fn spread(
    code: &mut Code,
    cases: &[(i64, u32)],
    miss: u32,
    val: Val,
    bits: u16,
    depth: u32,
) -> Option<u32> {
    const FEWEST: usize = 8;
    const MOST: i64 = 512;
    let (least, most) = (cases.first()?.0, cases.last()?.0);
    let from = if (0..=4).contains(&least) { 0 } else { least };
    let count = most.checked_sub(from)?.checked_add(1)?;
    if bits < 32 || cases.len() < FEWEST || count > MOST || count > 3 * cases.len() as i64 {
        return None;
    }
    let from = i32::try_from(from).ok().filter(|from| *from > i32::MIN)?;
    // The blocks of the comparisons lead on to what they found.
    let mut hits = vec![miss; count as usize];
    for &(case, block) in cases {
        let (.., hit, _) = case_of(code, block)?;
        code.blocks[block as usize].ins.clear();
        code.blocks[block as usize].term = Term::Jump(hit);
        hits[(case - i64::from(from)) as usize] = block;
    }
    let mut add = |ins: Vec<Ins>, term: Term| {
        code.blocks.push(Block {
            ins,
            term,
            preds: Vec::new(),
            depth,
        });
        code.blocks.len() as u32 - 1
    };
    let mut next = miss;
    for (at, &hit) in hits.iter().enumerate().rev() {
        let rest = (hits.len() - 1 - at) as u16;
        next = add(Vec::new(), Term::Entry([1, rest], hit, next));
    }
    let start = next;
    let number = code.fresh(Class::Gpr);
    let table = code.fresh(Class::Gpr);
    let own = |op, def, args| Ins::new(op, 64, def, args);
    let pick = vec![
        own(Op::Table, table, [Arg::None; 3]),
        own(
            Op::Pick,
            NO_VAL,
            [Arg::Val(table), Arg::Val(number), Arg::None],
        ),
    ];
    let block = |ins, term| Block {
        ins,
        term,
        preds: Vec::new(),
        depth,
    };
    code.blocks
        .push(block(pick, Term::Entry([1, 0], start, miss)));
    let pick = code.blocks.len() as u32 - 1;
    let (op, by) = match from {
        0 => (Op::Mov, Arg::None),
        _ => (Op::Alu(Alu::Add), Arg::Imm(-i64::from(from))),
    };
    let limit = [Arg::Val(number), Arg::Imm(count), Arg::None];
    let check = vec![
        Ins::new(op, bits, number, [Arg::Val(val), by, Arg::None]),
        Ins::new(Op::Cmp, bits, NO_VAL, limit),
    ];
    code.blocks
        .push(block(check, Term::Branch(Cond(3), miss, pick)));
    Some(code.blocks.len() as u32 - 1)
}

/// Builds the search among some cases and returns its first block.
fn grow(code: &mut Code, cases: &[(i64, u32)], miss: u32, depth: u32) -> u32 {
    if cases.is_empty() {
        return miss;
    }
    let middle = cases.len() / 2;
    let (_, block) = cases[middle];
    let hit = match case_of(code, block) {
        Some((_, _, _, hit, _)) => hit,
        None => miss,
    };
    let less = grow(code, &cases[..middle], miss, depth);
    let more = grow(code, &cases[middle + 1..], miss, depth);
    let next = if less == more {
        less
    } else {
        // Reads the flags of the comparison before it.
        code.blocks.push(Block {
            ins: Vec::new(),
            term: Term::Branch(Cond(12), less, more),
            preds: Vec::new(),
            depth,
        });
        code.blocks.len() as u32 - 1
    };
    code.blocks[block as usize].term = Term::Branch(Cond::E, hit, next);
    block
}

fn rename_pred(block: &mut Block, old: u32, new: u32) {
    if let Some(pred) = block.preds.iter_mut().find(|pred| **pred == old) {
        *pred = new;
    }
}

/// Whether an instruction loads or stores a whole register of a row.
fn takes_row(ins: &Ins) -> bool {
    let is_row = |arg: &Arg| matches!(arg, Arg::Mem(mem) if mem.index != NO_VAL);
    ins.bits == 128 && matches!(ins.op, Op::Mov | Op::Store) && ins.args.iter().any(is_row)
}

/// Whether some blocks hold such an instruction.
fn takes_many(code: &Code, blocks: &[u32]) -> bool {
    let mut blocks = blocks.iter();
    blocks.any(|&block| code.blocks[block as usize].ins.iter().any(takes_row))
}

/// Writes out loops that run a small, known number of times.
pub fn unroll(code: &mut Code) -> Result<bool, String> {
    const MOST_ROUNDS: usize = 32;
    const MOST_WIDE: usize = 2;
    let most_code = if code.aim == Aim::Small { 16 } else { 1200 };
    split_edges(code);
    let order = Order::new(code);
    let found = loops(code, &order);
    let mut home = vec![u32::MAX; code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_def(|val| home[val as usize] = at as u32);
        }
    }
    for found in &found {
        let size: usize = found
            .blocks
            .iter()
            .map(|&block| code.blocks[block as usize].ins.len() + 1)
            .sum();
        let most = match takes_many(code, &found.blocks) {
            true => MOST_WIDE,
            false => MOST_ROUNDS,
        };
        let Some((test, rounds)) =
            rounds_of(code, &order, found.header, &found.blocks, &home, most)
        else {
            continue;
        };
        if rounds * size > most_code {
            continue;
        }
        write_out(code, found.header, test, &found.blocks, rounds, None)?;
        return Ok(true);
    }
    Ok(false)
}

/// Writes two rounds of short loops after each other when the number of rounds
/// is known. Only one of the two tests whether the loop ends.
pub fn double(code: &mut Code) -> Result<bool, String> {
    const FEWEST_ROUNDS: usize = 8;
    const MOST_ROUNDS: usize = 1 << 14;
    const MOST_CODE: usize = 40;
    const MOST_LOOPS: usize = 32;
    split_edges(code);
    prune(code);
    let order = Order::new(code);
    let headers: Vec<u32> = loops(code, &order).iter().map(|one| one.header).collect();
    let mut changed = false;
    for &header in headers.iter().take(MOST_LOOPS) {
        let order = Order::new(code);
        let all = loops(code, &order);
        let Some(found) = all.iter().find(|one| one.header == header) else {
            continue;
        };
        let holds_other = |one: &Loop| one.header != header && found.blocks.contains(&one.header);
        let body = found
            .blocks
            .iter()
            .flat_map(|&block| &code.blocks[block as usize].ins);
        let is_short = body.clone().count() <= MOST_CODE;
        // Values that some way into a phi leaves unset would spread.
        let is_open = |ins: &Ins| {
            let set = ins.fixed.iter().flat_map(|fixed| &fixed.uses);
            ins.is_phi() && set.filter(|(_, val)| *val != NO_VAL).count() < 2
        };
        if !is_short
            || takes_many(code, &found.blocks)
            || body.clone().any(|ins| ins.op == Op::Call || is_open(ins))
            || all.iter().any(holds_other)
        {
            continue;
        }
        let mut home = vec![u32::MAX; code.values()];
        for (at, block) in code.blocks.iter().enumerate() {
            for ins in &block.ins {
                ins.each_def(|val| home[val as usize] = at as u32);
            }
        }
        let counted = rounds_of(code, &order, header, &found.blocks, &home, MOST_ROUNDS);
        if let Some((test, rounds @ FEWEST_ROUNDS..)) = counted {
            let kept = (rounds - 1) % 2;
            write_out(code, header, test, &found.blocks, 2, Some(kept))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// The block that ends a loop and the number of rounds it starts.
fn rounds_of(
    code: &Code,
    order: &Order,
    header: u32,
    blocks: &[u32],
    home: &[u32],
    most: usize,
) -> Option<(u32, usize)> {
    let head = &code.blocks[header as usize];
    let [one, two] = head.preds[..] else {
        return None;
    };
    let latch = match (blocks.contains(&one), blocks.contains(&two)) {
        (true, false) => 0,
        (false, true) => 1,
        _ => return None,
    };
    let is_jump = |block: u32| matches!(code.blocks[block as usize].term, Term::Jump(_));
    if !head.preds.iter().all(|&pred| is_jump(pred)) {
        return None;
    }
    blocks
        .iter()
        .filter(|&&test| order.dominates(test, head.preds[latch]))
        .find_map(|&test| {
            let rounds = rounds_until(code, header, latch, blocks, home, test, most)?;
            Some((test, rounds))
        })
}

/// The number of rounds after which a test leaves the loop.
fn rounds_until(
    code: &Code,
    header: u32,
    latch: usize,
    blocks: &[u32],
    home: &[u32],
    test: u32,
    most: usize,
) -> Option<usize> {
    let head = &code.blocks[header as usize];
    let before = 1 - latch;
    let block = &code.blocks[test as usize];
    let Term::Branch(cond, then, other) = block.term else {
        return None;
    };
    let stays = match (blocks.contains(&then), blocks.contains(&other)) {
        (true, false) => true,
        (false, true) => false,
        _ => return None,
    };
    let compare = block.ins.iter().rev().find(|ins| ins.sets_flags())?;
    let (Op::Cmp, Arg::Val(tested), Arg::Imm(limit)) =
        (compare.op, compare.args[0], compare.args[1])
    else {
        return None;
    };
    let define = |val: Val| {
        let at = home[val as usize];
        let ins = code.blocks.get(at as usize)?.ins.iter();
        ins.clone().find(|ins| ins.def == val)
    };
    // The counter and what is added to it in each round.
    let step_of = |ins: &Ins| match (ins.op, ins.args) {
        (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(imm), _]) if ins.bits == 64 => {
            Some((val, imm))
        }
        (Op::Alu(Alu::Sub), [Arg::Val(val), Arg::Imm(imm), _]) if ins.bits == 64 => {
            Some((val, -imm))
        }
        (Op::Lea, [Arg::Mem(mem), ..]) if mem.index == NO_VAL => match mem.base {
            super::code::Base::Val(val) => Some((val, mem.disp)),
            _ => None,
        },
        _ => None,
    };
    let (counter, ahead) = match define(tested) {
        Some(ins) if ins.is_phi() => (tested, 0),
        Some(ins) => step_of(ins)?,
        None => return None,
    };
    let phi = head
        .ins
        .iter()
        .take_while(|ins| ins.is_phi())
        .find(|ins| ins.def == counter)?;
    let inputs = &phi.fixed.as_ref()?.uses;
    let start = define(inputs[before].1)?;
    let (Op::Mov, Arg::Imm(start)) = (start.op, start.args[0]) else {
        return None;
    };
    let (stepped, step) = step_of(define(inputs[latch].1)?)?;
    if stepped != counter || compare.bits != 64 {
        return None;
    }
    let mut now = start;
    for round in 1..=most {
        let holds = super::passes::decide(Op::Cmp, 64, now.wrapping_add(ahead), limit, cond)?;
        if holds != stays {
            return Some(round);
        }
        now = now.wrapping_add(step);
    }
    None
}

/// Puts the rounds of a loop one after the other. They repeat when one of them
/// is given that keeps its test.
fn write_out(
    code: &mut Code,
    header: u32,
    test: u32,
    blocks: &[u32],
    rounds: usize,
    kept: Option<usize>,
) -> Result<(), String> {
    let mut vars: Vec<Val> = Vec::new();
    for &block in blocks {
        for ins in &code.blocks[block as usize].ins {
            ins.each_def(|val| vars.push(val));
        }
    }
    let head = &code.blocks[header as usize];
    let phis = head.ins.iter().take_while(|ins| ins.is_phi()).count();
    let entering = usize::from(blocks.contains(&head.preds[0]));
    let (before, latch) = (head.preds[entering], head.preds[1 - entering]);
    let inputs = |input: usize| -> Vec<(Val, Val)> {
        let of = |phi: &Ins| {
            phi.fixed
                .iter()
                .flat_map(|fixed| &fixed.uses)
                .nth(input)
                .copied()
        };
        let phis = head.ins[..phis].iter();
        phis.map(|phi| (phi.def, of(phi).map_or(NO_VAL, |(_, val)| val)))
            .collect()
    };
    let (first, again) = (inputs(entering), inputs(1 - entering));
    let Term::Branch(_, then, other) = code.blocks[test as usize].term else {
        return Err("loop without a test".into());
    };
    let (stay, leave) = if blocks.contains(&then) {
        (then, other)
    } else {
        (other, then)
    };

    set_all(code, before, &first);
    code.blocks[header as usize].ins.drain(..phis);
    code.blocks[header as usize].preds = vec![before];
    set_all(code, latch, &again);
    for ins in &code.blocks[latch as usize].ins {
        ins.each_def(|val| vars.push(val));
    }
    let originals: Vec<Block> = blocks
        .iter()
        .map(|&block| code.blocks[block as usize].clone())
        .collect();
    let first_copy = code.blocks.len() as u32;
    let copy_of = |block: u32, round: usize| {
        let place = blocks.iter().position(|&other| other == block);
        match place {
            Some(place) if round > 0 => first_copy + ((round - 1) * blocks.len() + place) as u32,
            _ => block,
        }
    };
    if kept.is_some() {
        code.blocks[header as usize]
            .preds
            .push(copy_of(latch, rounds - 1));
    }
    for round in 0..rounds {
        for (&block, original) in blocks.iter().zip(&originals) {
            let at = copy_of(block, round);
            if round > 0 {
                let mut copy = original.clone();
                copy.term.each_target_mut(|to| *to = copy_of(*to, round));
                copy.preds
                    .iter_mut()
                    .for_each(|pred| *pred = copy_of(*pred, round));
                code.blocks.push(copy);
                for to in original.term.targets().collect::<Vec<_>>() {
                    if !blocks.contains(&to) {
                        add_input(&mut code.blocks[to as usize], block, at);
                    }
                }
            }
            let is_last = round + 1 == rounds;
            if block == test && kept != Some(round) {
                let is_last = is_last && kept.is_none();
                let to = if is_last { leave } else { copy_of(stay, round) };
                code.blocks[at as usize].term = Term::Jump(to);
            }
            if block == latch {
                code.blocks[at as usize].term = match is_last {
                    true if kept.is_some() => Term::Jump(header),
                    true => Term::Trap,
                    false => Term::Jump(copy_of(header, round + 1)),
                };
            }
            if block == header && round > 0 {
                code.blocks[at as usize].preds = vec![copy_of(latch, round - 1)];
            }
        }
    }
    super::ssa::prune(code);
    vars.sort_unstable();
    vars.dedup();
    rename(code, &vars)
}

/// Sets variables at the end of a block, all at the same time.
pub(super) fn set_all(code: &mut Code, block: u32, pairs: &[(Val, Val)]) {
    let mut held = Vec::with_capacity(pairs.len());
    for &(def, val) in pairs.iter().filter(|(_, val)| *val != NO_VAL) {
        let class = code.class(def);
        let bits = if class == super::code::Class::Xmm {
            128
        } else {
            64
        };
        let fresh = code.fresh(class);
        let copy = |def, val| Ins::new(Op::Mov, bits, def, [Arg::Val(val), Arg::None, Arg::None]);
        code.blocks[block as usize].ins.push(copy(fresh, val));
        held.push(copy(def, fresh));
    }
    code.blocks[block as usize].ins.append(&mut held);
}

/// Moves results that only one way out of a branch needs onto that way.
pub fn sink_results(code: &mut Code) {
    let order = Order::new(code);
    let wants = flags_live_in(code);
    let needed = flags_needed(code);
    let mut users: Vec<Vec<u32>> = vec![Vec::new(); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            // A phi reads its values at the ends of the blocks before it.
            if let (Op::Phi, Some(fixed)) = (ins.op, &ins.fixed) {
                for &(input, val) in fixed.uses.iter().filter(|(_, val)| *val != NO_VAL) {
                    users[val as usize].push(block.preds[input as usize]);
                }
                continue;
            }
            ins.each_use(|val| {
                if val != NO_VAL {
                    users[val as usize].push(at as u32);
                }
            });
        }
    }
    for &at in &order.blocks {
        let Term::Branch(_, then, other) = code.blocks[at as usize].term else {
            continue;
        };
        let ways = [then, other];
        // What came here from above stands before the rest and sets no flags.
        let added = code.blocks[at as usize].ins.len() - needed[at as usize].len();
        let is_needed = |index: usize| index >= added && needed[at as usize][index - added];
        for index in (0..code.blocks[at as usize].ins.len()).rev() {
            let ins = &code.blocks[at as usize].ins[index];
            let is_plain = matches!(
                ins.op,
                Op::Alu(_)
                    | Op::Shift(_)
                    | Op::Mul
                    | Op::Lea
                    | Op::Neg
                    | Op::Not
                    | Op::Zext
                    | Op::Sext
            );
            let reads = ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
            let stays = !is_plain
                || ins.def == NO_VAL
                || ins.fixed.is_some()
                || ins.reads_flags()
                || ins.op != Op::Lea && reads
                || ins.sets_flags() && is_needed(index);
            if stays || users[ins.def as usize].is_empty() {
                continue;
            }
            let down = ways.into_iter().find(|&way| {
                code.blocks[way as usize].preds[..] == [at]
                    && !wants[way as usize]
                    && users[ins.def as usize]
                        .iter()
                        .all(|&user| order.dominates(way, user))
            });
            let Some(way) = down else {
                continue;
            };
            let gone = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
            let ins = std::mem::replace(&mut code.blocks[at as usize].ins[index], gone);
            ins.each_use(|val| {
                let mut places = users[val as usize].iter_mut();
                if let Some(place) = places.find(|place| **place == at) {
                    *place = way;
                }
            });
            let body = &mut code.blocks[way as usize].ins;
            let first = body.iter().take_while(|ins| ins.is_phi()).count();
            body.insert(first, ins);
        }
        code.blocks[at as usize].ins.retain(|ins| ins.op != Op::Nop);
    }
}

/// Lets equal faults of one source place that read nothing share one block.
pub fn share_faults(code: &mut Code) {
    let mut known: Vec<(Arg, Option<Span>, u32)> = Vec::new();
    for at in 1..code.blocks.len() {
        let block = &code.blocks[at];
        let [call] = &block.ins[..] else {
            continue;
        };
        let is_bare = call
            .fixed
            .as_ref()
            .is_none_or(|fixed| fixed.uses.is_empty());
        let is_fault = block.term == Term::Trap && call.op == Op::Call && is_bare;
        if !is_fault || !matches!(call.args[0], Arg::Symbol(_)) {
            continue;
        }
        let place = call.fixed.as_ref().and_then(|fixed| fixed.place);
        let same = |(target, from, _): &&(Arg, Option<Span>, u32)| {
            *target == call.args[0] && *from == place
        };
        let Some(&(_, _, first)) = known.iter().find(same) else {
            known.push((call.args[0], place, at as u32));
            continue;
        };
        for pred in std::mem::take(&mut code.blocks[at].preds) {
            if code.blocks[first as usize].preds.contains(&pred) {
                code.blocks[at].preds.push(pred);
                continue;
            }
            let term = &mut code.blocks[pred as usize].term;
            term.each_target_mut(|to| {
                if *to == at as u32 {
                    *to = first;
                }
            });
            code.blocks[first as usize].preds.push(pred);
        }
    }
    prune(code);
}

/// Moves what only rare blocks need to where they need it.
pub fn sink(code: &mut Code) {
    const SELDOM: f32 = 0.1;
    let order = Order::new(code);
    super::ssa::loops(code, &order);
    let cold = super::alloc::cold(code);
    let often = super::alloc::frequencies(code, &order, &cold);
    let mut home = vec![u32::MAX; code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            let cheap = match (ins.op, ins.args[0]) {
                (Op::Lea, _) => true,
                (Op::Mov | Op::Zext | Op::Sext, arg) => !matches!(arg, Arg::Mem(_)),
                _ => false,
            };
            if cheap && ins.def != NO_VAL && ins.fixed.is_none() && !cold[at] {
                home[ins.def as usize] = at as u32;
            }
        }
    }
    let mut users: Vec<Vec<u32>> = vec![Vec::new(); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_use(|val| {
                if val == NO_VAL || home[val as usize] == u32::MAX {
                    return;
                }
                let usual = often[home[val as usize] as usize];
                let is_rare = cold[at] || often[at] < usual * SELDOM;
                if ins.is_phi() || !is_rare {
                    home[val as usize] = u32::MAX;
                } else if users[val as usize].last() != Some(&(at as u32)) {
                    users[val as usize].push(at as u32);
                }
            });
        }
    }
    for val in 0..users.len() {
        if home[val] == u32::MAX {
            continue;
        }
        let from = &code.blocks[home[val] as usize].ins;
        let Some(source) = from.iter().find(|ins| ins.def == val as Val).cloned() else {
            continue;
        };
        for user in std::mem::take(&mut users[val]) {
            let mut ins = source.clone();
            let fresh = code.fresh(code.class(val as Val));
            ins.def = fresh;
            let block = &mut code.blocks[user as usize];
            for user in &mut block.ins {
                user.each_use_mut(|used| {
                    if *used == val as Val {
                        *used = fresh;
                    }
                });
            }
            let first = block.ins.iter().take_while(|ins| ins.is_phi()).count();
            block.ins.insert(first, ins);
        }
    }
    super::passes::sweep(code);
}

/// Moves loads down to the branches that use what they load.
pub fn sink_loads(code: &mut Code) -> bool {
    let order = Order::new(code);
    let cold = super::alloc::cold(code);
    let children = order.children();
    super::ssa::loops(code, &order);
    let mut users: Vec<Vec<u32>> = vec![Vec::new(); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            let inputs = ins.fixed.iter().filter(|_| ins.is_phi());
            for &(input, val) in inputs.flat_map(|fixed| &fixed.uses) {
                if val != NO_VAL {
                    users[val as usize].push(block.preds[input as usize]);
                }
            }
            if !ins.is_phi() {
                ins.each_use(|val| users[val as usize].push(at as u32));
            }
        }
    }
    let writes = |block: &Block| block.ins.iter().any(Ins::writes_memory);
    let bars: Vec<bool> = code.blocks.iter().map(writes).collect();
    let mut changed = false;
    for &block in &order.blocks {
        for at in (0..code.blocks[block as usize].ins.len()).rev() {
            let ins = &code.blocks[block as usize].ins[at];
            if ins.writes_memory() {
                break;
            }
            let loads = matches!(ins.op, Op::Mov | Op::Zext | Op::Sext)
                && matches!(ins.args[0], Arg::Mem(_))
                && ins.fixed.is_none();
            if !loads {
                continue;
            }
            let val = ins.def;
            let mut descent = Descent {
                code,
                order: &order,
                cold: &cold,
                children: &children,
                users: users[val as usize].clone(),
                targets: Vec::new(),
                spares: false,
                bars: &bars,
                reach: 24,
            };
            let fits = !descent.users.is_empty() && descent.go(block, true) && descent.spares;
            let targets = descent.targets;
            let in_table = |&to: &u32| matches!(code.blocks[to as usize].term, Term::Entry(..));
            if !fits || targets.contains(&block) || targets.iter().any(in_table) {
                continue;
            }
            changed = true;
            let gone = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
            let load = std::mem::replace(&mut code.blocks[block as usize].ins[at], gone);
            let mut readers = std::mem::take(&mut users[val as usize]);
            readers.sort_unstable();
            readers.dedup();
            for to in targets {
                let fresh = code.fresh(code.class(val));
                let mut mine = Vec::new();
                for &reader in readers
                    .iter()
                    .filter(|&&reader| order.dominates(to, reader))
                {
                    replace_uses(code, reader, val, fresh);
                    mine.push(reader);
                }
                users.resize(code.values(), Vec::new());
                users[fresh as usize] = mine;
                let copy = Ins {
                    def: fresh,
                    ..load.clone()
                };
                copy.each_use(|used| users[used as usize].push(to));
                let body = &mut code.blocks[to as usize].ins;
                let phis = body.iter().take_while(|ins| ins.is_phi()).count();
                body.insert(phis, copy);
            }
        }
        code.blocks[block as usize]
            .ins
            .retain(|ins| ins.op != Op::Nop);
    }
    changed
}

/// Moves the clearing of parts of the frame down to the branches that use them.
pub fn sink_clears(code: &mut Code) {
    let order = Order::new(code);
    let cold = super::alloc::cold(code);
    let children = order.children();
    super::ssa::loops(code, &order);
    let object_of = |arg: &Arg| match arg {
        Arg::Mem(Mem {
            base: Base::Object(object),
            ..
        }) => Some(*object),
        _ => None,
    };
    let clears = |ins: &Ins| ins.op == Op::Store && ins.args[1] == Arg::Imm(0);
    let mut users: Vec<Vec<u32>> = vec![Vec::new(); code.objects.len()];
    let mut cleared: Vec<Vec<(u32, usize)>> = vec![Vec::new(); code.objects.len()];
    for &at in &order.blocks {
        for (place, ins) in code.blocks[at as usize].ins.iter().enumerate() {
            for object in ins.args.iter().filter_map(object_of) {
                let object = object as usize;
                let home = cleared[object].first().map_or(at, |&(home, _)| home);
                if users[object].is_empty() && home == at && clears(ins) {
                    cleared[object].push((at, place));
                } else if users[object].last() != Some(&at) {
                    users[object].push(at);
                }
            }
        }
    }
    let mut gone: Vec<(u32, usize)> = Vec::new();
    let mut added: Vec<(u32, Ins)> = Vec::new();
    for (object, users) in users.into_iter().enumerate() {
        let Some(&(home, _)) = cleared[object].first() else {
            continue;
        };
        let special = &code.objects[object];
        let apart = special.pinned.is_none() && !special.incoming;
        if !apart || users.is_empty() || users.iter().any(|&user| !order.dominates(home, user)) {
            continue;
        }
        let mut bars = vec![false; code.blocks.len()];
        users.iter().for_each(|&user| bars[user as usize] = true);
        let mut descent = Descent {
            code,
            order: &order,
            cold: &cold,
            children: &children,
            users,
            targets: Vec::new(),
            spares: false,
            bars: &bars,
            reach: 400,
        };
        let fits = descent.go(home, true) && descent.spares;
        let in_table = |to: &u32| matches!(code.blocks[*to as usize].term, Term::Entry(..));
        if !fits || descent.targets.iter().any(|to| *to == home || in_table(to)) {
            continue;
        }
        for to in descent.targets {
            for &(home, place) in &cleared[object] {
                added.push((to, code.blocks[home as usize].ins[place].clone()));
            }
        }
        gone.append(&mut cleared[object]);
    }
    gone.sort_unstable();
    for (block, place) in gone.into_iter().rev() {
        code.blocks[block as usize].ins.remove(place);
    }
    for (block, ins) in added.into_iter().rev() {
        let body = &mut code.blocks[block as usize].ins;
        let phis = body.iter().take_while(|ins| ins.is_phi()).count();
        body.insert(phis, ins);
    }
}

/// The way of a load down the branches.
struct Descent<'a> {
    code: &'a Code,
    order: &'a Order,
    cold: &'a [bool],
    children: &'a [Vec<u32>],
    /// The blocks that need what is loaded.
    users: Vec<u32>,
    targets: Vec<u32>,
    /// Whether some way does without the load.
    spares: bool,
    /// The blocks that nothing may move past, and how many are looked at.
    bars: &'a [bool],
    reach: usize,
}

impl Descent<'_> {
    /// Finds the blocks to load in below a block, or says that there are none.
    fn go(&mut self, block: u32, is_first: bool) -> bool {
        const MOST: usize = 128;
        let stops = self.users.contains(&block) || !is_first && self.bars[block as usize];
        let mut ways: Vec<u32> = Vec::new();
        let mut reaches_all = !stops;
        for &user in self.users.iter().filter(|_| !stops) {
            let mut way = user;
            while self.order.idom[way as usize] != block {
                way = self.order.idom[way as usize];
            }
            if !ways.contains(&way) {
                reaches_all &= self.is_open(block, way);
                ways.push(way);
            }
        }
        if !reaches_all {
            self.targets.push(block);
            return !is_first && self.targets.len() <= MOST;
        }
        let below = &self.children[block as usize];
        self.spares |= below
            .iter()
            .any(|to| !ways.contains(to) && !self.cold[*to as usize]);
        ways.into_iter().all(|way| {
            let mine: Vec<u32> = self.users.to_vec();
            let users = mine
                .into_iter()
                .filter(|&user| self.order.dominates(way, user));
            let users: Vec<u32> = users.collect();
            let all = std::mem::replace(&mut self.users, users);
            let fits = self.go(way, false);
            self.users = all;
            fits
        })
    }

    /// Whether nothing is in the way between two blocks, the first of which
    /// is right above the other in the dominator tree.
    fn is_open(&self, above: u32, below: u32) -> bool {
        let blocks = &self.code.blocks;
        if blocks[below as usize].depth > blocks[above as usize].depth {
            return false;
        }
        let mut seen = vec![above];
        let mut open = blocks[below as usize].preds.clone();
        while let Some(block) = open.pop() {
            if seen.contains(&block) {
                continue;
            }
            let body = &blocks[block as usize];
            if seen.len() > self.reach || block == below || self.bars[block as usize] {
                return false;
            }
            seen.push(block);
            open.extend(&body.preds);
        }
        true
    }
}

/// Lets a block, and the phis after it, read another value.
fn replace_uses(code: &mut Code, block: u32, old: Val, new: Val) {
    let change = |val: &mut Val| {
        if *val == old {
            *val = new;
        }
    };
    let body = code.blocks[block as usize].ins.iter_mut();
    body.filter(|ins| !ins.is_phi())
        .for_each(|ins| ins.each_use_mut(change));
    for to in code.blocks[block as usize]
        .term
        .targets()
        .collect::<Vec<_>>()
    {
        let Block { ins, preds, .. } = &mut code.blocks[to as usize];
        for phi in ins.iter_mut().take_while(|ins| ins.is_phi()) {
            for (input, val) in phi.fixed.iter_mut().flat_map(|fixed| &mut fixed.uses) {
                if preds[*input as usize] == block {
                    change(val);
                }
            }
        }
    }
}
