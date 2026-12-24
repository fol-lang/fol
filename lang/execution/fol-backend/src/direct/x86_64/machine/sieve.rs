//! Replaces blocks that only compare one value with constants by a search.

use super::code::{Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL};
use super::ssa::Order;
use super::table::HashMap;
use std::collections::BTreeSet;

/// A comparison of a value, moved by some distance, with a constant.
#[derive(Clone, Copy)]
struct Test {
    val: Val,
    bits: u16,
    by: i64,
    limit: i64,
    cond: Cond,
}

/// Blocks that one way leads into and that only look at one value.
struct Group {
    val: Val,
    bits: u16,
    root: u32,
    /// The blocks, and the comparison of those that have one.
    members: HashMap<u32, Option<Test>>,
}

/// From the first value of a span up to the next span, the way to go.
type Way = (i64, u32);

pub fn sieve(code: &mut Code) {
    const FEWEST: usize = 6;
    let mut uses = vec![0u32; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| uses[val as usize] += 1);
    }
    let mut used = vec![false; code.blocks.len()];
    let mut any = false;
    for root in Order::new(code).blocks {
        if used[root as usize] {
            continue;
        }
        let Some(group) = gather(code, root, &uses, &used) else {
            continue;
        };
        let tests: Vec<&Test> = group.members.values().flatten().collect();
        let ranges = tests.iter().any(|test| test.cond.0 >> 1 != 2);
        if tests.len() < FEWEST || !ranges {
            continue;
        }
        if replace(code, &group) {
            let known = group.members.keys().filter(|&&at| at != root);
            known.for_each(|&at| used[at as usize] = true);
            any = true;
        }
    }
    if any {
        code.link_like_before();
    }
}

/// Reads a block that does nothing but compare.
fn test_of(code: &Code, block: &Block, uses: &[u32]) -> Option<Test> {
    let Term::Branch(cond, then, other) = block.term else {
        return None;
    };
    let (moved, compare) = match &block.ins[..] {
        [compare] => (None, compare),
        [moved, compare] => (Some(moved), compare),
        _ => return None,
    };
    let (mut val, limit) = match (compare.op, compare.args) {
        (Op::Cmp, [Arg::Val(val), Arg::Imm(limit), _]) => (val, limit),
        (Op::Test, [Arg::Val(val), Arg::Val(same), _]) if val == same => (val, 0),
        _ => return None,
    };
    let bits = compare.bits;
    if then == other || !matches!(cond.0, 2..=7 | 12..=15) || !matches!(bits, 32 | 64) {
        return None;
    }
    let mut by = 0;
    if let Some(moved) = moved {
        if moved.def != val || uses[val as usize] != 1 || moved.bits != bits {
            return None;
        }
        (val, by) = match (moved.op, moved.args) {
            (Op::Lea, [Arg::Mem(mem), ..]) if mem.index == NO_VAL => match mem.base {
                Base::Val(from) => (from, mem.disp),
                _ => return None,
            },
            (Op::Alu(Alu::Add), [Arg::Val(from), Arg::Imm(by), _]) => (from, by),
            (Op::Alu(Alu::Sub), [Arg::Val(from), Arg::Imm(by), _]) => (from, -by),
            _ => return None,
        };
    }
    (code.class(val) == Class::Gpr).then_some(Test {
        val,
        bits,
        by,
        limit,
        cond,
    })
}

/// Collects the blocks behind `root` that nothing else leads into.
fn gather(code: &Code, root: u32, uses: &[u32], used: &[bool]) -> Option<Group> {
    const MOST: usize = 256;
    let first = test_of(code, &code.blocks[root as usize], uses)?;
    let mut group = Group {
        val: first.val,
        bits: first.bits,
        root,
        members: HashMap::from_iter([(root, Some(first))]),
    };
    let mut open = vec![root];
    while let Some(at) = open.pop() {
        for to in code.blocks[at as usize].term.targets() {
            let block = &code.blocks[to as usize];
            let inside = |pred: &u32| group.members.contains_key(pred);
            if inside(&to)
                || to as usize >= used.len()
                || used[to as usize]
                || !block.preds.iter().all(inside)
                || group.members.len() >= MOST
            {
                continue;
            }
            let test = test_of(code, block, uses);
            let fits = match test {
                Some(test) => test.val == group.val && test.bits == group.bits,
                None => block.ins.is_empty() && matches!(block.term, Term::Jump(_)),
            };
            if fits {
                group.members.insert(to, test);
                open.push(to);
            }
        }
    }
    Some(group)
}

/// Cuts a number to the size of the value.
fn cut(number: i64, bits: u16) -> i64 {
    number << (64 - bits) >> (64 - bits)
}

impl Test {
    fn holds(&self, val: i64) -> bool {
        let one = cut(val.wrapping_add(self.by), self.bits);
        let two = cut(self.limit, self.bits);
        let holds = match self.cond.0 >> 1 {
            1 => (one as u64) < two as u64,
            2 => one == two,
            3 => one as u64 <= two as u64,
            6 => one < two,
            _ => one <= two,
        };
        holds == (self.cond.0 & 1 == 0)
    }

    /// The values from which on the comparison may turn out differently.
    fn borders(&self) -> [i64; 4] {
        let start = 0i64.wrapping_sub(self.by);
        let half = 1i64 << (self.bits - 1);
        let limit = start.wrapping_add(self.limit);
        [
            start,
            start.wrapping_add(half),
            limit,
            limit.wrapping_add(1),
        ]
        .map(|border| cut(border, self.bits))
    }
}

impl Group {
    /// The way out of the blocks for a value: the last block and the next one.
    fn way_out(&self, code: &Code, val: i64) -> (u32, u32) {
        let mut at = self.root;
        loop {
            let test = self.members.get(&at).copied().flatten();
            let to = match (code.blocks[at as usize].term, test) {
                (Term::Branch(_, then, other), Some(test)) => match test.holds(val) {
                    true => then,
                    false => other,
                },
                (Term::Jump(to), _) => to,
                _ => return (at, at),
            };
            if !self.members.contains_key(&to) {
                return (at, to);
            }
            at = to;
        }
    }

    /// The ways from the blocks to others.
    fn exits(&self, code: &Code) -> BTreeSet<(u32, u32)> {
        let mut exits = BTreeSet::new();
        for &at in self.members.keys() {
            let targets = code.blocks[at as usize].term.targets();
            exits.extend(
                targets
                    .filter(|to| !self.members.contains_key(to))
                    .map(|to| (at, to)),
            );
        }
        exits
    }
}

/// What the phis of a block get from one before it.
fn given(code: &Code, (from, to): (u32, u32)) -> Vec<Val> {
    let block = &code.blocks[to as usize];
    let phis = block.ins.iter().take_while(|ins| ins.op == Op::Phi);
    let input = block.preds.iter().position(|&pred| pred == from);
    phis.filter_map(|ins| Some(ins.fixed.as_ref()?.uses[input?].1))
        .collect()
}

fn replace(code: &mut Code, group: &Group) -> bool {
    let least = cut(1i64 << (group.bits - 1), group.bits);
    let mut borders = BTreeSet::from([least]);
    let tests: Vec<Test> = group.members.values().flatten().copied().collect();
    borders.extend(tests.iter().flat_map(Test::borders));
    // Ways that lead to the same place with the same values are one.
    let mut kinds: Vec<(u32, Vec<Val>)> = Vec::new();
    let mut taken = BTreeSet::new();
    let mut ways: Vec<Way> = Vec::new();
    for border in borders {
        let exit = group.way_out(code, border);
        taken.insert(exit);
        let kind = (exit.1, given(code, exit));
        let place = kinds.iter().position(|known| *known == kind);
        let place = place.unwrap_or_else(|| {
            kinds.push(kind);
            kinds.len() - 1
        }) as u32;
        if ways.last().is_none_or(|&(_, last)| last != place) {
            ways.push((border, place));
        }
    }
    let exits = group.exits(code);
    let short = |&(start, _): &Way| i32::try_from(start).is_ok();
    let depth = ways.len().ilog2() as usize + 1;
    if taken != exits || !ways[1..].iter().all(short) || tests.len() <= 2 * depth {
        return false;
    }
    // Each kind of way gets a block that stands for it.
    let first = code.blocks.len() as u32;
    let level = code.blocks[group.root as usize].depth;
    for (to, _) in &kinds {
        add(code, Vec::new(), Term::Jump(*to), level);
    }
    let mut known = vec![false; kinds.len()];
    for exit in exits {
        let kind = (exit.1, given(code, exit));
        let Some(place) = kinds.iter().position(|known| *known == kind) else {
            continue;
        };
        let target = &mut code.blocks[exit.1 as usize];
        let Some(input) = target.preds.iter().position(|&pred| pred == exit.0) else {
            continue;
        };
        if known[place] {
            super::shape::drop_inputs(target, &[input]);
        } else {
            target.preds[input] = first + place as u32;
            known[place] = true;
        }
    }
    for &at in group.members.keys() {
        code.blocks[at as usize].ins.clear();
        code.blocks[at as usize].term = Term::Trap;
    }
    ways.iter_mut().for_each(|way| way.1 += first);
    let start = plant(code, group, &ways, level);
    code.blocks[group.root as usize].term = Term::Jump(start);
    true
}

fn add(code: &mut Code, ins: Vec<Ins>, term: Term, depth: u32) -> u32 {
    code.blocks.push(Block {
        ins,
        term,
        preds: Vec::new(),
        depth,
    });
    code.blocks.len() as u32 - 1
}

/// Builds the search among some spans and returns its first block.
fn plant(code: &mut Code, group: &Group, ways: &[Way], depth: u32) -> u32 {
    let compare = |val: Val, limit: i64| {
        let args = [Arg::Val(val), Arg::Imm(limit), Arg::None];
        Ins::new(Op::Cmp, group.bits, NO_VAL, args)
    };
    match *ways {
        [(_, only)] => return only,
        [(_, out), (start, inside), (end, same)] if out == same => {
            let most = end - start - 1;
            if most == 0 {
                let body = vec![compare(group.val, start)];
                return add(code, body, Term::Branch(Cond::E, inside, out), depth);
            }
            if i32::try_from(most).is_ok() && i32::try_from(-start).is_ok() {
                let moved = code.fresh(Class::Gpr);
                let place = Mem {
                    base: Base::Val(group.val),
                    index: NO_VAL,
                    scale: 1,
                    disp: -start,
                };
                let args = [Arg::Mem(place), Arg::None, Arg::None];
                let body = vec![
                    Ins::new(Op::Lea, group.bits, moved, args),
                    compare(moved, most),
                ];
                return add(code, body, Term::Branch(Cond(6), inside, out), depth);
            }
        }
        _ => {}
    }
    // Halves that start and end the same way take fewer steps.
    let middle = ways.len() / 2;
    let whole = |half: &[Way]| half.first().map(|way| way.1) == half.last().map(|way| way.1);
    let worth = |&at: &usize| {
        let (less, more) = ways.split_at(at);
        usize::from(whole(less)) + usize::from(whole(more))
    };
    let near = [middle + 1, middle.saturating_sub(1), middle];
    let fits = near.into_iter().filter(|&at| at > 0 && at < ways.len());
    let at = fits.max_by_key(worth).unwrap_or(middle);
    let less = plant(code, group, &ways[..at], depth);
    let more = plant(code, group, &ways[at..], depth);
    let body = vec![compare(group.val, ways[at].0)];
    add(code, body, Term::Branch(Cond(12), less, more), depth)
}
