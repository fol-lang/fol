//! Which bits of which values a program needs.
//!
//! A function takes the registers whose first values it needs, and gives back those
//! that it changes and some caller needs. Both follow from each other, so the needs
//! of all functions grow together until nothing changes.

use super::graph::{Action, Block, Callee, End, Id, Need, Node, Var, LOW, REGISTERS};
use super::lift::Lift;
use super::{Fixed, Width};
use std::collections::BTreeSet;

pub type Registers = [Need; REGISTERS];

/// What a function takes and gives back, by registers.
#[derive(Clone, Default)]
pub struct Surface {
    pub takes: Registers,
    pub gives: Registers,
}

/// The needs of a program's functions.
pub struct Needs {
    /// What each block needs of the variables when it starts.
    pub blocks: Vec<Vec<Vec<Need>>>,
    /// Of the program's functions, and then of those that come from elsewhere.
    pub surfaces: Vec<Surface>,
    /// Of all functions that have an address.
    pub indirect: Surface,
}

/// What a block needs of its nodes.
pub struct BlockNeeds {
    pub nodes: Vec<Need>,
    pub first: Id,
}

impl BlockNeeds {
    pub fn of(&self, id: Id) -> Need {
        self.nodes[(id - self.first) as usize]
    }
}

pub fn stored(access: super::encode::Access) -> Need {
    use super::encode::Access;
    match access {
        Access::Int(1) => 1,
        Access::Int(2) => 3,
        Access::Int(4) | Access::V128 => LOW,
        Access::Int(_) => super::graph::ALL,
        Access::F32 | Access::F64 => 1,
    }
}

/// What a function gives a caller that needs some registers.
pub trait Calls {
    fn takes(&self, callee: &Callee) -> &Registers;
    fn give(&mut self, callee: &Callee, var: Var, need: Need);
}

/// Finds the needs within a block from what comes after it.
pub fn within(
    lift: &Lift,
    number: usize,
    after: &[Need],
    gives: &Registers,
    width: Width,
    calls: &mut dyn Calls,
) -> BlockNeeds {
    let block = &lift.blocks[number];
    let first = block.nodes.start;
    let mut nodes = vec![0; block.nodes.len()];
    let add = |nodes: &mut Vec<Need>, id: Id, need: Need| {
        nodes[(id - first) as usize] |= need;
    };
    for &(var, value) in &block.state {
        add(&mut nodes, value, after[usize::from(var)]);
        if matches!(block.end, End::Return) && usize::from(var) < REGISTERS {
            let is_given = lift.changes >> var & 1 != 0;
            if is_given {
                add(&mut nodes, value, gives[usize::from(var)]);
            }
        }
    }
    if let End::Branch(test, ..) | End::Switch(test, _) = block.end {
        add(&mut nodes, test, LOW);
    }
    let address = width.address_need();
    let pass = |nodes: &mut Vec<Need>, calls: &dyn Calls, callee: &Callee, state: &[Id]| {
        for (&value, &need) in state.iter().zip(calls.takes(callee)) {
            nodes[(value - first) as usize] |= need;
        }
        if let Callee::Address(at) = callee {
            nodes[(*at - first) as usize] |= LOW;
        }
    };
    for action in &block.actions {
        match action {
            Action::Load { .. } => {}
            Action::Store {
                access,
                base,
                value,
                ..
            } => {
                add(&mut nodes, *base, address);
                add(&mut nodes, *value, stored(*access));
            }
            Action::Call {
                callee,
                state,
                is_pure,
            } => {
                if !is_pure {
                    pass(&mut nodes, calls, callee, state);
                }
            }
            Action::Copy(to, from, count) => {
                [to, from, count]
                    .into_iter()
                    .for_each(|id| add(&mut nodes, *id, address));
            }
            Action::Fill(to, value, count) => {
                add(&mut nodes, *to, address);
                add(&mut nodes, *value, LOW);
                add(&mut nodes, *count, address);
            }
        }
    }
    for id in block.nodes.clone().rev() {
        let need = nodes[(id - first) as usize];
        if need == 0 {
            continue;
        }
        match lift.graph.node(id) {
            Node::Loaded(at, _) => {
                if let Action::Load { base, .. } = &block.actions[at as usize] {
                    nodes[(*base - first) as usize] |= address;
                }
            }
            Node::Result(at, var) => {
                if let Action::Call {
                    callee,
                    state,
                    is_pure,
                } = &block.actions[at as usize]
                {
                    calls.give(callee, var, need);
                    if *is_pure {
                        pass(&mut nodes, calls, callee, state);
                    }
                }
            }
            _ => lift.graph.uses(id, need, |used, need| {
                nodes[(used - first) as usize] |= need;
            }),
        }
    }
    BlockNeeds { nodes, first }
}

/// What the blocks after one need, and what the end of it reads.
pub fn after(lift: &Lift, blocks: &[Vec<Need>], number: usize) -> Vec<Need> {
    let mut all = vec![0; lift.vars];
    for to in lift.blocks[number].successors() {
        for (all, need) in all.iter_mut().zip(&blocks[to]) {
            *all |= need;
        }
    }
    all
}

struct Growing<'a> {
    surfaces: &'a mut Vec<Surface>,
    indirect: &'a mut Surface,
    changed: &'a mut BTreeSet<usize>,
    /// How many functions are translated.
    count: usize,
    is_indirect_changed: &'a mut bool,
}

impl Calls for Growing<'_> {
    fn takes(&self, callee: &Callee) -> &Registers {
        match callee {
            Callee::Function(index) => &self.surfaces[*index].takes,
            Callee::Address(_) => &self.indirect.takes,
        }
    }

    fn give(&mut self, callee: &Callee, var: Var, need: Need) {
        if matches!(callee, Callee::Function(index) if *index >= self.count) {
            return;
        }
        let var = usize::from(var);
        let gives = match callee {
            Callee::Function(index) => &mut self.surfaces[*index].gives,
            Callee::Address(_) => &mut self.indirect.gives,
        };
        if need & !gives[var] != 0 {
            gives[var] |= need;
            match callee {
                Callee::Function(index) => {
                    self.changed.insert(*index);
                }
                Callee::Address(_) => *self.is_indirect_changed = true,
            }
        }
    }
}

impl Needs {
    /// Finds the needs of all functions. `callers` tells who calls each, and
    /// `addressed` which have an address.
    pub fn of(
        lifts: &[Lift],
        fixed: &[Fixed],
        callers: &[BTreeSet<usize>],
        addressed: &[usize],
        width: Width,
        roots: &[(usize, Surface)],
    ) -> Self {
        let mut blocks: Vec<Vec<Vec<Need>>> = lifts
            .iter()
            .map(|lift| vec![vec![0; lift.vars]; lift.blocks.len()])
            .collect();
        let mut surfaces = vec![Surface::default(); lifts.len()];
        surfaces.extend(fixed.iter().map(|one| one.surface(width)));
        let mut indirect = Surface::default();
        for (index, surface) in roots {
            surfaces[*index].gives = surface.gives;
        }
        let orders: Vec<Vec<usize>> = lifts
            .iter()
            .map(|lift| {
                let next: Vec<Vec<usize>> = lift
                    .blocks
                    .iter()
                    .map(super::graph::Block::successors)
                    .collect();
                super::shape::order(&next, 0)
            })
            .collect();
        let calls_addresses: Vec<usize> = lifts
            .iter()
            .enumerate()
            .filter(|(_, lift)| {
                lift.blocks
                    .iter()
                    .flat_map(|block| &block.actions)
                    .any(|action| {
                        matches!(
                            action,
                            Action::Call {
                                callee: Callee::Address(_),
                                ..
                            }
                        )
                    })
            })
            .map(|(index, _)| index)
            .chain(
                fixed
                    .iter()
                    .enumerate()
                    .filter(|(_, one)| one.calls_addresses)
                    .map(|(index, _)| lifts.len() + index),
            )
            .collect();

        let mut pending: BTreeSet<usize> = (0..lifts.len()).collect();
        while let Some(index) = pending.pop_last() {
            if index >= lifts.len() {
                continue;
            }
            let lift = &lifts[index];
            let mut changed = BTreeSet::new();
            let mut is_indirect_changed = false;
            loop {
                let mut is_stable = true;
                for &number in orders[index].iter().rev() {
                    let mut out = after(lift, &blocks[index], number);
                    let gives = surfaces[index].gives;
                    let mut calls = Growing {
                        surfaces: &mut surfaces,
                        indirect: &mut indirect,
                        changed: &mut changed,
                        count: lifts.len(),
                        is_indirect_changed: &mut is_indirect_changed,
                    };
                    let found = within(lift, number, &out, &gives, width, &mut calls);
                    let block = &lift.blocks[number];
                    if matches!(block.end, End::Return) {
                        for var in 0..REGISTERS {
                            if lift.changes >> var & 1 != 0 {
                                out[var] |= gives[var];
                            }
                        }
                    }
                    for (var, _) in &block.state {
                        out[usize::from(*var)] = 0;
                    }
                    for id in block.nodes.clone() {
                        if let Node::Get(var) = lift.graph.node(id) {
                            out[usize::from(var)] |= found.of(id);
                        }
                    }
                    if blocks[index][number] != out {
                        blocks[index][number] = out;
                        is_stable = false;
                    }
                }
                if is_stable {
                    break;
                }
            }
            let mut takes = Registers::default();
            takes.copy_from_slice(&blocks[index][0][..REGISTERS]);
            if surfaces[index].takes != takes {
                surfaces[index].takes = takes;
                pending.extend(callers[index].iter().copied());
                if addressed.contains(&index) {
                    let mut is_new = false;
                    for (all, need) in indirect.takes.iter_mut().zip(takes) {
                        is_new |= need & !*all != 0;
                        *all |= need;
                    }
                    if is_new {
                        pending.extend(calls_addresses.iter().copied());
                    }
                }
            }
            if is_indirect_changed {
                for &one in addressed {
                    let gives = &mut surfaces[one].gives;
                    let before = *gives;
                    for (var, need) in indirect.gives.iter().enumerate() {
                        gives[var] |= need;
                    }
                    if *gives != before {
                        pending.insert(one);
                    }
                }
            }
            pending.extend(changed);
        }
        // What a function leaves alone it need not give back.
        for (surface, lift) in surfaces.iter_mut().zip(lifts) {
            for (var, need) in surface.gives.iter_mut().enumerate() {
                if lift.changes >> var & 1 == 0 {
                    *need = 0;
                }
            }
        }
        Self {
            blocks,
            surfaces,
            indirect,
        }
    }
}

/// Takes calls for ones without arguments.
struct Silent(Registers);

impl Calls for Silent {
    fn takes(&self, _: &Callee) -> &Registers {
        &self.0
    }

    fn give(&mut self, _: &Callee, _: Var, _: Need) {}
}

/// Follows an `Enter` block straight to the synthetic loop switch entry it selects.
fn switch_target(lift: &Lift, number: usize) -> Option<usize> {
    let block = &lift.blocks[number];
    let End::Jump(to) = block.end else {
        return None;
    };
    let target = &lift.blocks[to];
    if !target.actions.is_empty() || !target.state.is_empty() {
        return None;
    }
    let End::Switch(selector, ways) = &target.end else {
        return None;
    };
    let Node::Get(var) = lift.graph.node(*selector) else {
        return None;
    };
    let value = block
        .state
        .iter()
        .find_map(|&(set, id)| (set == var).then_some(id))?;
    let index = usize::try_from(lift.graph.constant(value)?).ok()?;
    ways.get(index).copied()
}

/// The registers that a function computes with although the call before promises
/// nothing about them, with the functions called.
pub fn undefined(lift: &Lift, width: Width) -> Vec<(Var, Callee)> {
    let next: Vec<Vec<usize>> = lift.blocks.iter().map(Block::successors).collect();
    let order = super::shape::order(&next, 0);
    let mut blocks = vec![vec![0; lift.vars]; lift.blocks.len()];
    let mut calls = Silent(Registers::default());
    let gives = Registers::default();
    let mut is_stable = false;
    let mut found = Vec::new();
    while !is_stable {
        is_stable = true;
        found.clear();
        for &number in order.iter().rev() {
            let block = &lift.blocks[number];
            let mut out = match switch_target(lift, number) {
                Some(to) => blocks[to].clone(),
                None => after(lift, &blocks, number),
            };
            let nodes = within(lift, number, &out, &gives, width, &mut calls);
            for (var, _) in &block.state {
                out[usize::from(*var)] = 0;
            }
            for id in block.nodes.clone() {
                let need = nodes.of(id);
                match lift.graph.node(id) {
                    Node::Get(var) => out[usize::from(var)] |= need,
                    Node::Undefined(at, var) if need != 0 => {
                        if let Action::Call { callee, .. } = &block.actions[at as usize] {
                            found.push((var, callee.clone()));
                        }
                    }
                    _ => {}
                }
            }
            if blocks[number] != out {
                blocks[number] = out;
                is_stable = false;
            }
        }
    }
    found
}
