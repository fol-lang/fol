//! Keeps in registers what is known to lie in memory, over the places where
//! ways meet and around loops.

use super::code::{Arg, Base, Class, Code, Ins, Mem, Op, Term, Val, NO_VAL};
use super::passes::{given, is_vector_access, written, Places};
use super::ssa::{loops, rename, split_edges, Order};
use fol_types::tables::{HashMap, HashSet};

type Key = (Mem, u16);

/// What a block does to a place in memory, seen from its end.
#[derive(Clone, Copy, PartialEq)]
enum Leaves {
    /// The instruction that last loaded or stored the value.
    Value(u32),
    Unknown,
    Untouched,
}

/// An access or a call.
struct Event {
    at: u32,
    key: Option<Key>,
    writes: bool,
}

struct Carrier<'a> {
    code: &'a Code,
    places: Places,
    events: Vec<Vec<Event>>,
    /// The block that sets each value.
    home: Vec<u32>,
}

/// The place that an instruction reads or writes as a whole number.
fn key_of(code: &Code, ins: &Ins) -> Option<Key> {
    let reads = matches!(
        ins.op,
        Op::Mov | Op::Zext | Op::Sext | Op::Cmp | Op::Test | Op::Alu(_)
    );
    if !(reads || ins.op == Op::Store) || is_vector_access(code, ins) {
        return None;
    }
    ins.args.iter().find_map(|arg| match arg {
        Arg::Mem(mem) if mem.base != Base::None => Some((*mem, ins.memory_bits())),
        _ => None,
    })
}

impl Carrier<'_> {
    fn changes(&self, event: &Event, block: u32, key: &Key) -> bool {
        if !event.writes {
            return false;
        }
        let ins = &self.code.blocks[block as usize].ins[event.at as usize];
        if ins.op == Op::Call {
            return !self.places.is_spared(ins, (&key.0, key.1))
                && !self.places.outlives(self.code, ins, &given(ins), &key.0);
        }
        written(ins).is_some_and(|(mem, bits)| {
            super::passes::may_alias(&self.places, (&mem, bits), (&key.0, key.1))
        })
    }

    /// What is left at the place by the first `count` events of a block.
    fn leaves(&self, block: u32, count: usize, key: &Key) -> Leaves {
        for event in self.events[block as usize][..count].iter().rev() {
            if event.key.as_ref() == Some(key) {
                return Leaves::Value(event.at);
            }
            if self.changes(event, block, key) {
                return Leaves::Unknown;
            }
        }
        let is_here = |val: Val| val != NO_VAL && self.home[val as usize] == block;
        match key.0.base {
            Base::Val(val) if is_here(val) => Leaves::Unknown,
            _ if is_here(key.0.index) => Leaves::Unknown,
            _ => Leaves::Untouched,
        }
    }
}

/// Where the value of a place comes from and goes to.
struct Plan {
    key: Key,
    reads: Vec<(u32, u32)>,
    sources: Vec<(u32, u32)>,
    loads: Vec<u32>,
}

/// Replaces loads by values that were loaded or stored before on the usual
/// ways, and loads them again at the end of the other ones.
pub fn carry(code: &mut Code) -> Result<bool, String> {
    const MOST_PLACES: usize = 4000;
    split_edges(code);
    let order = Order::new(code);
    loops(code, &order);
    let cold = super::alloc::cold(code);
    let often = super::alloc::frequencies(code, &order, &cold);
    let plans = {
        let carrier = Carrier::new(code);
        let mut wanted: HashMap<Key, Vec<(u32, u32)>> = HashMap::default();
        let mut keys: Vec<Key> = Vec::new();
        let mut met: HashSet<Key> = HashSet::default();
        for &block in &order.blocks {
            met.clear();
            for (nth, event) in carrier.events[block as usize].iter().enumerate() {
                let is_first = event.key.is_some_and(|key| met.insert(key));
                let Some(key) = event.key.filter(|_| is_first && !event.writes) else {
                    continue;
                };
                if carrier.leaves(block, nth, &key) == Leaves::Untouched {
                    let reads = wanted.entry(key).or_default();
                    if reads.is_empty() {
                        keys.push(key);
                    }
                    reads.push((block, event.at));
                }
            }
        }
        keys.truncate(MOST_PLACES);
        let mut work = Work::new(code.blocks.len());
        let plan = |key: Key| carrier.plan(key, &wanted[&key], &order, &often, &mut work);
        keys.into_iter().filter_map(plan).collect::<Vec<Plan>>()
    };
    if plans.is_empty() {
        return Ok(false);
    }
    let mut vars = Vec::new();
    let mut before: HashMap<(u32, u32), Vec<Ins>> = HashMap::default();
    let mut after: HashMap<(u32, u32), Vec<Ins>> = HashMap::default();
    let mut ends: HashMap<u32, Vec<Ins>> = HashMap::default();
    for plan in plans {
        let var = code.fresh(Class::Gpr);
        vars.push(var);
        let set = |arg| Ins::new(Op::Mov, 64, var, [arg, Arg::None, Arg::None]);
        let (mem, bits) = plan.key;
        let load = || {
            let args = [Arg::Mem(mem), Arg::None, Arg::None];
            let mut load = Ins::new(Op::Mov, bits, var, args);
            if bits < 32 {
                load.op = Op::Zext;
                load.bits = 32;
                load.from = bits;
            }
            load
        };
        let replace = |code: &mut Code, block: u32, at: u32| {
            for arg in &mut code.blocks[block as usize].ins[at as usize].args {
                if matches!(arg, Arg::Mem(_)) {
                    *arg = Arg::Val(var);
                }
            }
        };
        let done: HashSet<(u32, u32)> = plan.reads.iter().copied().collect();
        for &(block, at) in &plan.sources {
            if done.contains(&(block, at)) {
                continue;
            }
            let ins = &mut code.blocks[block as usize].ins[at as usize];
            ins.kind = ins.kind.shared();
            let copy = match ins.op {
                Op::Store => set(ins.args[1]),
                Op::Mov | Op::Zext | Op::Sext => set(Arg::Val(ins.def)),
                _ => {
                    before.entry((block, at)).or_default().push(load());
                    replace(code, block, at);
                    continue;
                }
            };
            after.entry((block, at)).or_default().push(copy);
        }
        for &(block, at) in &plan.reads {
            replace(code, block, at);
        }
        for block in plan.loads {
            ends.entry(block).or_default().push(load());
        }
    }
    for at in 0..code.blocks.len() as u32 {
        let body = std::mem::take(&mut code.blocks[at as usize].ins);
        let mut new = Vec::with_capacity(body.len());
        for (place, ins) in body.into_iter().enumerate() {
            let place = (at, place as u32);
            new.extend(before.remove(&place).into_iter().flatten());
            new.push(ins);
            new.extend(after.remove(&place).into_iter().flatten());
        }
        new.extend(ends.remove(&at).into_iter().flatten());
        code.blocks[at as usize].ins = new;
    }
    rename(code, &vars)?;
    Ok(true)
}

/// Notes about each block for the place at hand.
struct Work {
    wants: Vec<u32>,
    is_wanted: Vec<bool>,
    seen: Vec<u32>,
    is_seen: Vec<bool>,
    left: Vec<Leaves>,
    brings: Vec<bool>,
    barred: Vec<bool>,
    /// The blocks that may still be looked at for all places together.
    budget: usize,
}

impl Work {
    fn new(count: usize) -> Self {
        const MOST_LOOKS: usize = 1_500_000;
        Self {
            wants: Vec::new(),
            is_wanted: vec![false; count],
            seen: Vec::new(),
            is_seen: vec![false; count],
            left: vec![Leaves::Unknown; count],
            brings: vec![false; count],
            barred: vec![false; count],
            budget: MOST_LOOKS,
        }
    }

    fn start(&mut self) {
        for block in self.wants.drain(..) {
            self.is_wanted[block as usize] = false;
            self.brings[block as usize] = false;
            self.barred[block as usize] = false;
        }
        for block in self.seen.drain(..) {
            self.is_seen[block as usize] = false;
        }
    }

    fn want(&mut self, block: u32) {
        if !self.is_wanted[block as usize] {
            self.is_wanted[block as usize] = true;
            self.wants.push(block);
        }
    }

    /// Whether the value is known at the end of a block.
    fn brought_by(&self, block: u32) -> bool {
        match self.left[block as usize] {
            Leaves::Value(_) => self.is_seen[block as usize],
            Leaves::Untouched => self.brings[block as usize],
            Leaves::Unknown => false,
        }
    }
}

impl<'a> Carrier<'a> {
    fn new(code: &'a Code) -> Self {
        let mut home = vec![u32::MAX; code.values()];
        let mut events = Vec::with_capacity(code.blocks.len());
        for (at, block) in code.blocks.iter().enumerate() {
            let mut found = Vec::new();
            for (place, ins) in block.ins.iter().enumerate() {
                ins.each_def(|val| home[val as usize] = at as u32);
                let key = key_of(code, ins);
                let writes = ins.op == Op::Call || ins.writes_memory();
                if key.is_some() || writes {
                    found.push(Event {
                        at: place as u32,
                        key,
                        writes,
                    });
                }
            }
            events.push(found);
        }
        Self {
            code,
            places: Places::new(code),
            events,
            home,
        }
    }

    fn plan(
        &self,
        key: Key,
        reads: &[(u32, u32)],
        order: &Order,
        often: &[f32],
        work: &mut Work,
    ) -> Option<Plan> {
        const TRIES: usize = 12;
        self.look_back(&key, reads, order, work)?;
        for _ in 0..TRIES {
            // The blocks to which some way brings the value.
            let mut changed = true;
            while changed {
                changed = false;
                for &block in &work.wants {
                    if work.brings[block as usize] || work.barred[block as usize] {
                        continue;
                    }
                    let preds = &self.code.blocks[block as usize].preds;
                    if preds.iter().any(|&pred| work.brought_by(pred)) {
                        work.brings[block as usize] = true;
                        changed = true;
                    }
                }
            }
            let mut plan = Plan {
                key,
                reads: Vec::new(),
                sources: Vec::new(),
                loads: Vec::new(),
            };
            let mut gain = 0.0;
            for &(block, at) in reads {
                if work.brings[block as usize] {
                    plan.reads.push((block, at));
                    gain += often[block as usize];
                }
            }
            if plan.reads.is_empty() {
                return None;
            }
            let mut all = 0.0;
            let mut bad = Vec::new();
            for &block in work
                .wants
                .iter()
                .filter(|&&block| work.brings[block as usize])
            {
                let mut cost = 0.0;
                let mut fits = true;
                for &pred in &self.code.blocks[block as usize].preds {
                    if order.at[pred as usize] == u32::MAX {
                        fits = false;
                        continue;
                    }
                    if work.brought_by(pred) {
                        if let Leaves::Value(at) = work.left[pred as usize] {
                            plan.sources.push((pred, at));
                        }
                        continue;
                    }
                    let jumps = matches!(self.code.blocks[pred as usize].term, Term::Jump(_));
                    fits &= jumps && self.is_safe(&key, pred, block, reads, order);
                    plan.loads.push(pred);
                    cost += often[pred as usize];
                }
                if !fits || cost > often[block as usize] * 0.7 {
                    bad.push(block);
                }
                all += cost;
            }
            if bad.is_empty() {
                plan.sources.sort_unstable();
                plan.sources.dedup();
                return (all < gain * 0.7).then_some(plan);
            }
            // Tries again without the blocks that cost too much.
            for block in bad {
                work.barred[block as usize] = true;
            }
            for &block in &work.wants {
                work.brings[block as usize] = false;
            }
        }
        None
    }

    /// Collects the blocks at whose start the value is wanted, and what the
    /// blocks before them leave.
    fn look_back(
        &self,
        key: &Key,
        reads: &[(u32, u32)],
        order: &Order,
        work: &mut Work,
    ) -> Option<()> {
        work.start();
        for &(block, _) in reads {
            work.want(block);
        }
        let mut next = 0;
        while next < work.wants.len() {
            for &pred in &self.code.blocks[work.wants[next] as usize].preds {
                if work.is_seen[pred as usize] || order.at[pred as usize] == u32::MAX {
                    continue;
                }
                work.budget = work.budget.checked_sub(1)?;
                let count = self.events[pred as usize].len();
                let leaves = match self.leaves(pred, count, key) {
                    Leaves::Untouched if pred == 0 => Leaves::Unknown,
                    leaves => leaves,
                };
                work.is_seen[pred as usize] = true;
                work.seen.push(pred);
                work.left[pred as usize] = leaves;
                if leaves == Leaves::Untouched {
                    work.want(pred);
                }
            }
            next += 1;
        }
        Some(())
    }

    /// Whether the place can be loaded at the end of a block.
    fn is_safe(&self, key: &Key, at: u32, to: u32, reads: &[(u32, u32)], order: &Order) -> bool {
        let parts = match (key.0.base, key.0.index) {
            (Base::Val(base), NO_VAL) => [Some(base), None],
            (Base::Val(base), index) => [Some(base), Some(index)],
            (_, NO_VAL) => return true,
            (_, index) => [Some(index), None],
        };
        let homes = parts.iter().flatten().map(|&val| self.home[val as usize]);
        let mut homes = homes.collect::<Vec<u32>>();
        if homes
            .iter()
            .any(|&home| home == u32::MAX || !order.dominates(home, at))
        {
            return false;
        }
        homes.sort_unstable_by_key(|&home| order.at[home as usize]);
        let Some(&home) = homes.last() else {
            return false;
        };
        if self.places.is_readable(&key.0) || reads.iter().any(|&(block, _)| block == to) {
            return true;
        }
        // A place further on in the same memory was used before.
        let used = |block: u32| {
            self.events[block as usize].iter().any(|event| {
                event.key.is_some_and(|(mem, _)| {
                    let same = Mem {
                        disp: mem.disp,
                        ..key.0
                    };
                    mem == same && key.0.disp >= 0 && mem.disp >= key.0.disp
                })
            })
        };
        let mut above = at;
        loop {
            if used(above) {
                return true;
            }
            if above == home || above == 0 {
                return false;
            }
            above = order.idom[above as usize];
        }
    }
}
