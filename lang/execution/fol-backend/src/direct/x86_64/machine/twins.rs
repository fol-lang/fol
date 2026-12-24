//! Works out two square roots or quotients at once that do not need each other.

use super::code::{Arg, Class, Code, Ins, Op, Val};
use super::passes::sweep;
use super::table::HashMap;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Two instructions that become one, the lower half first.
type Twins = (usize, usize);

fn is_slow(ins: &Ins) -> bool {
    matches!(ins.op, Op::FAlu("divsd") | Op::Convert("sqrtsd"))
}

/// The operation on both halves of a register that an instruction can be a
/// half of.
fn whole(ins: &Ins) -> Option<Op> {
    let count = match ins.op {
        Op::Convert(_) => 1,
        _ => 2,
    };
    let from_values = ins.args[..count]
        .iter()
        .all(|arg| matches!(arg, Arg::Val(_)));
    if !from_values || ins.fixed.is_some() || ins.bits != 64 {
        return None;
    }
    Some(match ins.op {
        Op::FAlu("addsd") => Op::FAlu("addpd"),
        Op::FAlu("subsd") => Op::FAlu("subpd"),
        Op::FAlu("mulsd") => Op::FAlu("mulpd"),
        Op::FAlu("divsd") => Op::FAlu("divpd"),
        Op::Convert("sqrtsd") => Op::Convert("sqrtpd"),
        _ => return None,
    })
}

struct Body<'a> {
    ins: &'a [Ins],
    made: HashMap<Val, usize>,
    /// The instructions that each one has to come after.
    before: Vec<Vec<usize>>,
}

impl<'a> Body<'a> {
    fn new(ins: &'a [Ins]) -> Self {
        let mut made = HashMap::default();
        let mut before: Vec<Vec<usize>> = Vec::with_capacity(ins.len());
        let (mut wall, mut flags, mut memory) = (None, None, None);
        for (at, one) in ins.iter().enumerate() {
            let mut needs: Vec<usize> = Vec::new();
            if one.op != Op::Phi {
                one.each_use(|val| needs.extend(made.get(&val)));
            }
            let loads = one.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
            if one.fixed.is_some() && one.op != Op::Phi || one.has_effect() && one.op != Op::Store {
                needs.extend(wall.map_or(0, |wall| wall)..at);
                wall = Some(at);
            } else {
                needs.extend(wall);
            }
            if one.sets_flags() || one.reads_flags() {
                needs.extend(flags.replace(at));
            }
            if loads || one.writes_memory() {
                needs.extend(memory.replace(at));
            }
            needs.sort_unstable();
            needs.dedup();
            before.push(needs);
            one.each_def(|val| {
                made.insert(val, at);
            });
        }
        Self { ins, made, before }
    }

    /// The operands that two like instructions take, in pairs.
    fn operands(&self, one: usize, two: usize) -> Vec<(Val, Val)> {
        let (first, second) = (&self.ins[one], &self.ins[two]);
        match (first.args, second.args) {
            ([Arg::Val(a), Arg::Val(b), _], [Arg::Val(c), Arg::Val(d), _]) => {
                let fits = |x: Val, y: Val| usize::from(x == y || self.alike(x, y).is_some());
                let swaps = matches!(first.op, Op::FAlu("addsd" | "mulsd"));
                if swaps && fits(a, d) + fits(b, c) > fits(a, c) + fits(b, d) {
                    vec![(a, d), (b, c)]
                } else {
                    vec![(a, c), (b, d)]
                }
            }
            ([Arg::Val(a), ..], [Arg::Val(c), ..]) => vec![(a, c)],
            _ => Vec::new(),
        }
    }

    /// Where two values are made, if one operation can make both.
    fn alike(&self, one: Val, two: Val) -> Option<Twins> {
        let (one, two) = (*self.made.get(&one)?, *self.made.get(&two)?);
        let (first, second) = (whole(&self.ins[one])?, whole(&self.ins[two])?);
        (one != two && first == second).then_some((one, two))
    }

    /// Adds two instructions and those that make their operands.
    fn grow(&self, pair: Twins, found: &mut Vec<Twins>) {
        let taken = |at: usize| found.iter().any(|&(one, two)| at == one || at == two);
        if taken(pair.0) || taken(pair.1) {
            return;
        }
        found.push(pair);
        for (one, two) in self.operands(pair.0, pair.1) {
            if let Some(pair) = self.alike(one, two) {
                self.grow(pair, found);
            }
        }
    }

    /// An order in which both halves of all twins can happen at once. Twins
    /// stand under the number of the one that comes first.
    fn order(&self, twins: &[Twins]) -> Option<Vec<usize>> {
        let count = self.ins.len();
        let mut place: Vec<usize> = (0..count).collect();
        for &(one, two) in twins {
            place[one.max(two)] = one.min(two);
        }
        let mut left = vec![0u32; count];
        let mut after: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (at, needs) in self.before.iter().enumerate() {
            for &need in needs {
                let (from, to) = (place[need], place[at]);
                if from == to {
                    return None;
                }
                after[from].push(to);
                left[to] += 1;
            }
        }
        let ready = (0..count).filter(|&at| place[at] == at && left[at] == 0);
        let mut ready: BinaryHeap<Reverse<usize>> = ready.map(Reverse).collect();
        let mut out = Vec::with_capacity(count);
        while let Some(Reverse(at)) = ready.pop() {
            out.push(at);
            for &to in &after[at] {
                left[to] -= 1;
                if left[to] == 0 {
                    ready.push(Reverse(to));
                }
            }
        }
        (out.len() + twins.len() == count).then_some(out)
    }

    /// The twins to join and the order for them.
    fn choose(&self) -> Option<(Vec<Twins>, Vec<usize>)> {
        const FAR: usize = 96;
        const TRIES: usize = 4;
        let slow: Vec<usize> = (0..self.ins.len())
            .filter(|&at| is_slow(&self.ins[at]) && whole(&self.ins[at]).is_some())
            .collect();
        let mut best = None;
        let mut twins: Vec<Twins> = Vec::new();
        for (index, &one) in slow.iter().enumerate().rev() {
            let is_taken = |at: usize| twins.iter().any(|&(a, b)| at == a || at == b);
            if is_taken(one) {
                continue;
            }
            let others = slow[..index].iter().rev().copied();
            let others = others.filter(|&two| {
                one - two <= FAR && self.ins[two].op == self.ins[one].op && !is_taken(two)
            });
            for two in others.take(TRIES).collect::<Vec<_>>() {
                let mut more = twins.clone();
                self.grow((two, one), &mut more);
                if let Some(order) = self.order(&more) {
                    twins = more.clone();
                    best = Some((more, order));
                    break;
                }
            }
        }
        best
    }
}

/// The instructions of a block with its twins joined.
fn joined(code: &mut Code, at: usize) -> Option<Vec<Ins>> {
    const MOST: usize = 600;
    let old = std::mem::take(&mut code.blocks[at].ins);
    let few = old.iter().filter(|ins| is_slow(ins)).count() < 2;
    let body = Body::new(if few || old.len() > MOST { &[] } else { &old });
    let Some((twins, order)) = body.choose() else {
        code.blocks[at].ins = old;
        return None;
    };
    let mut wide: HashMap<(Val, Val), Val> = HashMap::default();
    let mut out = Vec::with_capacity(old.len());
    for at in order {
        let Some(&(one, two)) = twins.iter().find(|&&(one, two)| one.min(two) == at) else {
            out.push(old[at].clone());
            continue;
        };
        let mut args = [Arg::None; 3];
        for (arg, pair) in args.iter_mut().zip(body.operands(one, two)) {
            let val = *wide.entry(pair).or_insert_with(|| {
                let val = code.fresh(Class::Xmm);
                let halves = [Arg::Val(pair.0), Arg::Val(pair.1), Arg::None];
                out.push(Ins::new(Op::FAlu("unpcklpd"), 128, val, halves));
                val
            });
            *arg = Arg::Val(val);
        }
        let both = code.fresh(Class::Xmm);
        let (low, high) = (old[one].def, old[two].def);
        let op = whole(&old[one]).unwrap_or(old[one].op);
        out.push(Ins::new(op, 128, both, args));
        out.push(Ins::copy(low, both));
        let halves = [Arg::Val(both), Arg::Val(both), Arg::None];
        out.push(Ins::new(Op::FAlu("unpckhpd"), 128, high, halves));
        wide.insert((low, high), both);
    }
    Some(out)
}

/// Joins square roots and quotients, and what leads to them.
pub fn join(code: &mut Code) -> bool {
    let mut changed = false;
    for at in 0..code.blocks.len() {
        if let Some(body) = joined(code, at) {
            code.blocks[at].ins = body;
            changed = true;
        }
    }
    if changed {
        sweep(code);
    }
    changed
}
