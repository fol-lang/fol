//! Registers for the locals of a function.

use super::decode::Operation;
use super::encode::Reg;

/// A register that holds a local from one operation to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Home {
    pub register: Reg,
    pub start: usize,
    pub end: usize,
}

impl Home {
    pub fn covers(&self, at: usize) -> bool {
        (self.start..=self.end).contains(&at)
    }
}

/// Where the locals of a function live.
pub(super) struct Lives {
    /// The first and the last operation that each local matters to.
    spans: Vec<Option<(usize, usize)>>,
    /// How much a register for each saves.
    weights: Vec<u64>,
    /// Whether a read may come before every write.
    pub early: Vec<bool>,
}

/// The operations that may follow each one.
fn successors(operations: &[Operation]) -> Vec<Vec<usize>> {
    let count = operations.len();
    let mut ends = vec![count; count];
    let mut others = vec![None; count];
    let mut open = Vec::new();
    for (at, operation) in operations.iter().enumerate() {
        match operation {
            Operation::Block | Operation::Loop | Operation::If => open.push(at),
            Operation::Else => {
                if let Some(&start) = open.last() {
                    others[start] = Some(at);
                }
            }
            Operation::End => {
                if let Some(start) = open.pop() {
                    ends[start] = at;
                    if let Some(other) = others[start] {
                        ends[other] = at;
                    }
                }
            }
            _ => {}
        }
    }
    let mut next = vec![Vec::new(); count];
    for (at, operation) in operations.iter().enumerate() {
        let target = |depth: u32| {
            let start = open.len().checked_sub(depth as usize + 1);
            match start.map(|index| open[index]) {
                Some(start) if operations[start] == Operation::Loop => start,
                Some(start) => ends[start],
                None => count,
            }
        };
        let after = at + 1;
        next[at] = match operation {
            Operation::Branch(depth) => vec![target(*depth)],
            Operation::BranchIf(depth) => vec![target(*depth), after],
            Operation::BranchTable(depths) => depths.iter().map(|depth| target(*depth)).collect(),
            Operation::Return | Operation::Unreachable => Vec::new(),
            Operation::If => vec![others[at].map_or(ends[at], |other| other + 1), after],
            Operation::Else => vec![ends[at]],
            _ => vec![after],
        };
        next[at].retain(|&to| to < count);
        match operation {
            Operation::Block | Operation::Loop | Operation::If => open.push(at),
            Operation::End => {
                open.pop();
            }
            _ => {}
        }
    }
    next
}

impl Lives {
    pub fn of(operations: &[Operation], locals: usize, params: usize) -> Self {
        const LOOP: u64 = 8;
        const DEEPEST: u32 = 6;
        let words = locals.div_ceil(64);
        let next = successors(operations);
        let mut live = vec![0_u64; (operations.len() + 1) * words];
        let mut row = vec![0_u64; words];
        let mut is_stable = false;
        while !is_stable {
            is_stable = true;
            for (at, operation) in operations.iter().enumerate().rev() {
                row.fill(0);
                for &to in &next[at] {
                    for (all, more) in row.iter_mut().zip(&live[to * words..]) {
                        *all |= more;
                    }
                }
                match operation {
                    Operation::Set(local) | Operation::Tee(local) => {
                        row[*local as usize / 64] &= !(1 << (local % 64));
                    }
                    Operation::Get(local) => row[*local as usize / 64] |= 1 << (local % 64),
                    _ => {}
                }
                let known = &mut live[at * words..(at + 1) * words];
                if known != row {
                    known.copy_from_slice(&row);
                    is_stable = false;
                }
            }
        }

        let mut spans: Vec<Option<(usize, usize)>> = vec![None; locals];
        let mut weights = vec![0; locals];
        let mut note = |local: usize, at: usize| {
            let span = spans[local].get_or_insert((at, at));
            span.0 = span.0.min(at);
            span.1 = span.1.max(at);
        };
        let mut open = Vec::new();
        for (at, operation) in operations.iter().enumerate() {
            match operation {
                Operation::Block | Operation::Loop | Operation::If => {
                    open.push(*operation == Operation::Loop);
                }
                Operation::End => {
                    open.pop();
                }
                Operation::Get(local) | Operation::Set(local) | Operation::Tee(local) => {
                    let depth = open.iter().filter(|&&is_loop| is_loop).count() as u32;
                    weights[*local as usize] += LOOP.pow(depth.min(DEEPEST));
                    note(*local as usize, at);
                }
                _ => {}
            }
            for (index, &bits) in live[at * words..(at + 1) * words].iter().enumerate() {
                let mut bits = bits;
                while bits != 0 {
                    note(index * 64 + bits.trailing_zeros() as usize, at);
                    bits &= bits - 1;
                }
            }
        }
        for span in spans[..params].iter_mut().flatten() {
            span.0 = 0;
        }
        let early = (0..locals)
            .map(|local| {
                live.get(local / 64)
                    .is_some_and(|bits| bits >> (local % 64) & 1 != 0)
            })
            .collect();
        Self {
            spans,
            weights,
            early,
        }
    }

    /// Gives registers to the locals that gain most. A local has as many parts as
    /// `sizes` tells, and no part of one without registers for all.
    pub fn homes(&self, sizes: &[u32], registers: &[Reg]) -> Vec<Option<Vec<Home>>> {
        let mut order: Vec<usize> = (0..sizes.len()).collect();
        let gain = |local: usize| match self.spans[local] {
            Some((start, end)) => (self.weights[local] << 16) / (end - start + 16) as u64,
            None => 0,
        };
        order.sort_by_key(|&local| (std::cmp::Reverse(gain(local)), local));
        let mut taken: Vec<Vec<(usize, usize)>> = vec![Vec::new(); registers.len()];
        let mut homes = vec![None; sizes.len()];
        for local in order {
            let Some((start, end)) = self.spans[local] else {
                continue;
            };
            let is_free = |spans: &Vec<(usize, usize)>| {
                spans.iter().all(|&(from, to)| end < from || to < start)
            };
            let free: Vec<usize> = (0..registers.len())
                .filter(|&index| is_free(&taken[index]))
                .take(sizes[local] as usize)
                .collect();
            if free.len() < sizes[local] as usize {
                continue;
            }
            let mut parts = Vec::new();
            for index in free {
                taken[index].push((start, end));
                parts.push(Home {
                    register: registers[index],
                    start,
                    end,
                });
            }
            homes[local] = Some(parts);
        }
        homes
    }
}
