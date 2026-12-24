//! The order of the blocks and the renaming of variables to values.

use super::code::{
    Arg, Block, Class, Code, Ins, Op, Term, Val, CALL_CLOBBERS, FIRST_VALUE, NO_VAL,
};

/// Sets of small numbers, one row for each block.
pub struct Rows {
    words: usize,
    bits: Vec<u64>,
}

impl Rows {
    pub fn new(rows: usize, columns: usize) -> Self {
        let words = columns.div_ceil(64);
        Self {
            words,
            bits: vec![0; rows * words],
        }
    }

    pub fn row(&self, row: usize) -> &[u64] {
        &self.bits[row * self.words..(row + 1) * self.words]
    }

    pub fn has(&self, row: usize, column: usize) -> bool {
        self.bits[row * self.words + column / 64] >> (column % 64) & 1 != 0
    }

    pub fn put(&mut self, row: usize, column: usize) {
        self.bits[row * self.words + column / 64] |= 1 << (column % 64);
    }

    pub fn each(&self, row: usize, mut seen: impl FnMut(usize)) {
        for (at, &word) in self.row(row).iter().enumerate() {
            let mut rest = word;
            while rest != 0 {
                seen(at * 64 + rest.trailing_zeros() as usize);
                rest &= rest - 1;
            }
        }
    }

    /// Adds what is needed at the start of `next` to what `block` must keep.
    pub fn join_live(&mut self, block: usize, next: usize, sets: &Self, needs: &Self) -> bool {
        let mut changed = false;
        for word in 0..self.words {
            let at = next * self.words + word;
            let more = needs.bits[at] | self.bits[at] & !sets.bits[at];
            let old = &mut self.bits[block * self.words + word];
            changed |= more & !*old != 0;
            *old |= more;
        }
        changed
    }

    /// Adds some bits to a row and tells whether any were new.
    pub fn add(&mut self, row: usize, more: &[u64]) -> bool {
        let start = row * self.words;
        let mut changed = false;
        for (old, more) in self.bits[start..start + self.words].iter_mut().zip(more) {
            changed |= more & !*old != 0;
            *old |= more;
        }
        changed
    }

    /// Adds to a row what `from` has in a row of its own and `without` lacks.
    pub fn add_row(&mut self, to: usize, from: &Self, row: usize, without: Option<&Self>) -> bool {
        let mut changed = false;
        for word in 0..self.words {
            let mask = without.map_or(0, |other| other.bits[row * self.words + word]);
            let more = from.bits[row * self.words + word] & !mask;
            let old = &mut self.bits[to * self.words + word];
            changed |= more & !*old != 0;
            *old |= more;
        }
        changed
    }
}

/// The blocks in reverse postorder with their dominators.
pub struct Order {
    pub blocks: Vec<u32>,
    /// The place of each block in `blocks`.
    pub at: Vec<u32>,
    pub idom: Vec<u32>,
}

const NOWHERE: u32 = u32::MAX;

impl Order {
    pub fn new(code: &Code) -> Self {
        let count = code.blocks.len();
        let mut state = vec![0u8; count];
        let mut blocks = Vec::with_capacity(count);
        let mut open = vec![0u32];
        while let Some(&block) = open.last() {
            let next = code.blocks[block as usize]
                .term
                .targets()
                .nth(state[block as usize] as usize);
            state[block as usize] += 1;
            match next {
                Some(to) if state[to as usize] == 0 => open.push(to),
                Some(_) => {}
                None => {
                    blocks.push(block);
                    open.pop();
                }
            }
        }
        blocks.reverse();
        let mut at = vec![NOWHERE; count];
        for (place, &block) in blocks.iter().enumerate() {
            at[block as usize] = place as u32;
        }
        let mut order = Self {
            blocks,
            at,
            idom: vec![NOWHERE; count],
        };
        order.idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for place in 1..order.blocks.len() {
                let block = order.blocks[place] as usize;
                let mut best = NOWHERE;
                for &pred in &code.blocks[block].preds {
                    if order.at[pred as usize] == NOWHERE || order.idom[pred as usize] == NOWHERE {
                        continue;
                    }
                    best = match best {
                        NOWHERE => pred,
                        other => order.meet(other, pred),
                    };
                }
                changed |= order.idom[block] != best;
                order.idom[block] = best;
            }
        }
        order
    }

    fn meet(&self, mut one: u32, mut two: u32) -> u32 {
        while one != two {
            while self.at[one as usize] > self.at[two as usize] {
                one = self.idom[one as usize];
            }
            while self.at[two as usize] > self.at[one as usize] {
                two = self.idom[two as usize];
            }
        }
        one
    }

    pub fn dominates(&self, above: u32, mut below: u32) -> bool {
        while self.at[below as usize] > self.at[above as usize] {
            below = self.idom[below as usize];
        }
        above == below
    }

    /// The blocks right below each one in the dominator tree.
    pub fn children(&self) -> Vec<Vec<u32>> {
        let mut children = vec![Vec::new(); self.idom.len()];
        for &block in self.blocks.iter().skip(1) {
            children[self.idom[block as usize] as usize].push(block);
        }
        children
    }
}

/// A loop: its first block and all of its blocks.
pub struct Loop {
    pub header: u32,
    pub blocks: Vec<u32>,
}

/// Finds the loops, outer ones after the ones they contain, and notes how
/// deep in them each block lies.
pub fn loops(code: &mut Code, order: &Order) -> Vec<Loop> {
    let mut found = Vec::new();
    for block in &mut code.blocks {
        block.depth = 0;
    }
    let mut mark = vec![NOWHERE; code.blocks.len()];
    for &header in order.blocks.iter().rev() {
        let latches: Vec<u32> = code.blocks[header as usize]
            .preds
            .iter()
            .copied()
            .filter(|&pred| order.dominates(header, pred))
            .collect();
        if latches.is_empty() {
            continue;
        }
        let mut blocks = vec![header];
        mark[header as usize] = header;
        let mut open = latches;
        while let Some(block) = open.pop() {
            if mark[block as usize] == header {
                continue;
            }
            mark[block as usize] = header;
            blocks.push(block);
            open.extend(&code.blocks[block as usize].preds);
        }
        for &block in &blocks {
            code.blocks[block as usize].depth += 1;
        }
        found.push(Loop { header, blocks });
    }
    found.sort_by_key(|found| found.blocks.len());
    found
}

/// Whether each value is set once and ahead of its uses, with the phis at the
/// starts of their blocks, and whether the blocks know what leads to them.
pub fn is_sound(code: &Code) -> bool {
    let order = Order::new(code);
    let mut home = vec![NOWHERE; code.values()];
    let mut sound = true;
    let mut ways = vec![0; code.blocks.len()];
    for &at in &order.blocks {
        for to in code.blocks[at as usize].term.targets() {
            ways[to as usize] += 1;
            sound &= code.blocks[to as usize].preds.contains(&at);
        }
    }
    for &at in &order.blocks {
        let preds = &code.blocks[at as usize].preds;
        let reached = |pred: &&u32| order.at[**pred as usize] != NOWHERE;
        sound &= preds.iter().filter(reached).count() == ways[at as usize];
    }
    for &at in &order.blocks {
        let body = &code.blocks[at as usize].ins;
        let phis = body.iter().take_while(|ins| ins.op == Op::Phi).count();
        sound &= body[phis..].iter().all(|ins| ins.op != Op::Phi);
        for ins in body {
            ins.each_def(|val| {
                if val >= FIRST_VALUE && val != NO_VAL {
                    sound &= home[val as usize] == NOWHERE;
                    home[val as usize] = at;
                }
            });
        }
    }
    let reaches = |val: Val, at: u32| {
        let from = home.get(val as usize).copied().unwrap_or(NOWHERE);
        from == NOWHERE || order.at[at as usize] == NOWHERE || order.dominates(from, at)
    };
    let mut seen = vec![false; code.values()];
    for &at in &order.blocks {
        let block = &code.blocks[at as usize];
        for ins in &block.ins {
            if ins.op == Op::Phi {
                for &(input, val) in ins.fixed.iter().flat_map(|fixed| &fixed.uses) {
                    let from = block.preds.get(input as usize);
                    sound &= from.is_some_and(|&from| reaches(val, from));
                }
                let inputs = ins
                    .fixed
                    .iter()
                    .map(|fixed| fixed.uses.len())
                    .sum::<usize>();
                sound &= inputs == block.preds.len();
            } else {
                ins.each_use(|val| {
                    let here = home.get(val as usize) == Some(&at);
                    sound &= reaches(val, at) && (!here || seen[val as usize]);
                });
            }
            ins.each_def(|val| {
                if val != NO_VAL {
                    seen[val as usize] = true;
                }
            });
        }
    }
    sound
}

/// Removes the blocks that nothing reaches, and their inputs to phis.
pub fn prune(code: &mut Code) {
    let count = code.blocks.len();
    let mut seen = vec![false; count];
    let mut open = vec![0u32];
    seen[0] = true;
    while let Some(block) = open.pop() {
        for to in code.blocks[block as usize].term.targets() {
            if !std::mem::replace(&mut seen[to as usize], true) {
                open.push(to);
            }
        }
    }
    // Drops the inputs whose edge is gone, then numbers the blocks anew.
    let mut edges: Vec<Vec<u32>> = vec![Vec::new(); count];
    for (from, block) in code
        .blocks
        .iter()
        .enumerate()
        .filter(|(from, _)| seen[*from])
    {
        for to in block.term.targets() {
            edges[to as usize].push(from as u32);
        }
    }
    for block in 0..count {
        let left = std::mem::take(&mut edges[block]);
        if !seen[block] || left.len() == code.blocks[block].preds.len() {
            continue;
        }
        let old = std::mem::take(&mut code.blocks[block].preds);
        let mut rest = left;
        let keep: Vec<bool> = old
            .iter()
            .map(|pred| match rest.iter().position(|other| other == pred) {
                Some(at) => {
                    rest.swap_remove(at);
                    true
                }
                None => false,
            })
            .collect();
        code.blocks[block].preds = keep_only(&old, &keep);
        for ins in &mut code.blocks[block].ins {
            if ins.op != Op::Phi {
                break;
            }
            if let Some(fixed) = &mut ins.fixed {
                fixed.uses = keep_only(&fixed.uses, &keep);
                for (at, input) in fixed.uses.iter_mut().enumerate() {
                    input.0 = at as u16;
                }
            }
        }
    }
    let mut number = vec![0u32; count];
    let mut next = 0;
    for block in 0..count {
        number[block] = next;
        next += u32::from(seen[block]);
    }
    let mut kept = seen.iter();
    code.blocks.retain(|_| *kept.next().unwrap_or(&false));
    for block in &mut code.blocks {
        block.term.each_target_mut(|to| *to = number[*to as usize]);
        for pred in &mut block.preds {
            *pred = number[*pred as usize];
        }
    }
}

fn keep_only<T: Clone>(items: &[T], keep: &[bool]) -> Vec<T> {
    let kept = items.iter().zip(keep).filter(|(_, keep)| **keep);
    kept.map(|(item, _)| item.clone()).collect()
}

/// Gives every setting of a variable a value of its own. `vars` lists the
/// variables; reading one that was never set is an error.
pub fn rename(code: &mut Code, vars: &[Val]) -> Result<(), String> {
    let order = Order::new(code);
    let count = code.blocks.len();
    let first = code.values() as Val;
    let mut slot = vec![NOWHERE; code.values()];
    for (at, &var) in vars.iter().enumerate() {
        slot[var as usize] = at as u32;
    }
    let slot_of = |val: Val| slot.get(val as usize).copied().filter(|&at| at != NOWHERE);
    let killed = |ins: &Ins, seen: &mut dyn FnMut(u32)| {
        let clobbers = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
        let mut rest = clobbers;
        while rest != 0 {
            if let Some(at) = slot_of(rest.trailing_zeros()) {
                seen(at);
            }
            rest &= rest - 1;
        }
    };

    // Which variables each block needs from before it.
    let mut needs = Rows::new(count, vars.len());
    let mut sets = Rows::new(count, vars.len());
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            let mut reads = |val| {
                if let Some(var) = slot_of(val) {
                    if !sets.has(at, var as usize) {
                        needs.put(at, var as usize);
                    }
                }
            };
            if ins.op != Op::Phi {
                ins.each_use(&mut reads);
            }
            ins.each_def(|val| {
                if let Some(var) = slot_of(val) {
                    sets.put(at, var as usize);
                }
            });
            killed(ins, &mut |var| sets.put(at, var as usize));
        }
    }
    // Phis read their inputs at the end of the blocks before them.
    for block in &code.blocks {
        for phi in block.ins.iter().take_while(|ins| ins.op == Op::Phi) {
            for &(input, val) in phi.fixed.iter().flat_map(|fixed| &fixed.uses) {
                let from = block.preds[input as usize] as usize;
                if let Some(var) = slot_of(val) {
                    if !sets.has(from, var as usize) {
                        needs.put(from, var as usize);
                    }
                }
            }
        }
    }
    let mut live = Rows::new(count, vars.len());
    for at in 0..count {
        live.add_row(at, &needs, at, None);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &block in order.blocks.iter().rev() {
            for to in code.blocks[block as usize].term.targets() {
                // What a successor needs and this block does not set.
                let words = live.words;
                for word in 0..words {
                    let more = live.bits[to as usize * words + word]
                        & !sets.bits[block as usize * words + word];
                    let old = &mut live.bits[block as usize * words + word];
                    changed |= more & !*old != 0;
                    *old |= more;
                }
            }
        }
    }

    // Phis where different settings meet.
    let mut frontier: Vec<Vec<u32>> = vec![Vec::new(); count];
    for &block in &order.blocks {
        let preds = &code.blocks[block as usize].preds;
        if preds.len() < 2 {
            continue;
        }
        for &pred in preds {
            let mut at = pred;
            while at != order.idom[block as usize] {
                if frontier[at as usize].last() != Some(&block) {
                    frontier[at as usize].push(block);
                }
                at = order.idom[at as usize];
            }
        }
    }
    let mut phis: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut placed = Rows::new(count, vars.len());
    let mut open: Vec<(u32, u32)> = Vec::new();
    for block in 0..count {
        sets.each(block, |var| open.push((block as u32, var as u32)));
    }
    while let Some((block, var)) = open.pop() {
        for &to in &frontier[block as usize] {
            let (row, column) = (to as usize, var as usize);
            if live.has(row, column) && !placed.has(row, column) {
                placed.put(row, column);
                phis[row].push(var);
                if !sets.has(row, column) {
                    open.push((to, var));
                }
            }
        }
    }
    for (at, vars_here) in phis.iter_mut().enumerate() {
        vars_here.sort_unstable();
        let inputs = code.blocks[at].preds.len();
        let made: Vec<Ins> = vars_here
            .iter()
            .map(|&var| phi_of(vars[var as usize], inputs))
            .collect();
        code.blocks[at].ins.splice(0..0, made);
    }

    // Walks down the dominator tree with the current value of each variable.
    let children = order.children();
    let mut current: Vec<Val> = vec![NO_VAL; vars.len()];
    let mut undo: Vec<(u32, Val)> = Vec::new();
    let mut harmless: Vec<bool> = Vec::new();
    let mut walk: Vec<(u32, Option<usize>)> = vec![(0, None)];
    while let Some((block, leave)) = walk.pop() {
        if let Some(mark) = leave {
            for (var, old) in undo.drain(mark..).rev() {
                current[var as usize] = old;
            }
            continue;
        }
        walk.push((block, Some(undo.len())));
        let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
        let new_phis = phis[block as usize].len();
        for (at, ins) in body.iter_mut().enumerate() {
            if at >= new_phis && ins.op != Op::Phi {
                rename_uses(ins, &slot, &current)?;
            }
            let spares = at < new_phis && is_kept(ins.def);
            killed(ins, &mut |var| {
                undo.push((var, current[var as usize]));
                current[var as usize] = NO_VAL;
            });
            ins.each_def_mut(|val| {
                if let Some(&var) = slot.get(*val as usize).filter(|&&var| var != NOWHERE) {
                    let class = code.class(*val);
                    *val = code.fresh(class);
                    undo.push((var, current[var as usize]));
                    current[var as usize] = *val;
                }
            });
            if spares {
                harmless.resize(code.values(), false);
                harmless[ins.def as usize] = true;
            }
        }
        code.blocks[block as usize].ins = body;
        let term = code.blocks[block as usize].term;
        for to in term.targets() {
            let target = &mut code.blocks[to as usize];
            for (at, _) in target
                .preds
                .iter()
                .enumerate()
                .filter(|(_, &pred)| pred == block)
            {
                let fresh = &phis[to as usize];
                for (phi, ins) in target.ins.iter_mut().enumerate() {
                    if ins.op != Op::Phi {
                        break;
                    }
                    let Some(fixed) = &mut ins.fixed else { break };
                    let input = &mut fixed.uses[at].1;
                    match fresh.get(phi) {
                        Some(&var) => *input = current[var as usize],
                        None => {
                            let var = slot.get(*input as usize).filter(|&&var| var != NOWHERE);
                            if let Some(&var) = var {
                                *input = current[var as usize];
                            }
                        }
                    }
                }
            }
        }
        walk.extend(children[block as usize].iter().map(|&child| (child, None)));
    }
    refuse_unset(code, &harmless, first)
}

/// Whether the variable is a register that calls leave alone.
fn is_kept(var: Val) -> bool {
    var < 16 && CALL_CLOBBERS >> var & 1 == 0
}

fn phi_of(var: Val, inputs: usize) -> Ins {
    let mut phi = Ins::new(Op::Phi, 64, var, [Arg::None; 3]);
    phi.fixed = Some(Box::new(super::code::Fixed {
        uses: (0..inputs).map(|at| (at as u16, NO_VAL)).collect(),
        ..Default::default()
    }));
    phi
}

/// Replaces the variables that an instruction reads by their current values.
fn rename_uses(ins: &mut Ins, slot: &[u32], current: &[Val]) -> Result<(), String> {
    let value = |val: Val| match slot.get(val as usize) {
        Some(&var) if var != NOWHERE => current[var as usize],
        _ => val,
    };
    if let (Op::Insert | Op::Set(_), Arg::Val(val)) = (ins.op, ins.args[0]) {
        if value(val) == NO_VAL {
            ins.args[0] = Arg::None;
        }
    }
    // Saving a register that was never set stores nothing of use.
    if let (Op::Store, Arg::Val(val)) = (ins.op, ins.args[1]) {
        if is_kept(val) && value(val) == NO_VAL {
            ins.args[1] = Arg::Imm(0);
        }
    }
    if let Some(fixed) = ins.fixed.as_mut().filter(|fixed| fixed.guessed) {
        fixed.uses.retain(|&(_, val)| value(val) != NO_VAL);
    }
    let mut unset = false;
    ins.each_use_mut(|val| {
        *val = value(*val);
        unset |= *val == NO_VAL;
    });
    if unset {
        return Err(format!("unset register in {:?}", ins.op));
    }
    Ok(())
}

/// Makes sure that nothing reads a value that is unset on some path.
/// The phis of `harmless` may be, as well as those from before `first`.
fn refuse_unset(code: &mut Code, harmless: &[bool], first: Val) -> Result<(), String> {
    let mut unset = vec![false; code.values()];
    let mut changed = true;
    let mut any = false;
    while changed {
        changed = false;
        for ins in code.blocks.iter().flat_map(|block| &block.ins) {
            let may_be = harmless.get(ins.def as usize) == Some(&true);
            if ins.op != Op::Phi || unset[ins.def as usize] || may_be {
                continue;
            }
            let is_old = ins.def < first;
            let mut open = false;
            ins.each_use(|val| {
                open |= val == NO_VAL && !is_old || unset.get(val as usize) == Some(&true)
            });
            if open {
                unset[ins.def as usize] = true;
                changed = true;
                any = true;
            }
        }
    }
    if !any {
        return Ok(());
    }
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        if ins.op == Op::Phi {
            continue;
        }
        if let (Op::Insert | Op::Set(_), Arg::Val(val)) = (ins.op, ins.args[0]) {
            if unset[val as usize] {
                ins.args[0] = Arg::None;
            }
        }
        if let Some(fixed) = ins.fixed.as_mut().filter(|fixed| fixed.guessed) {
            fixed.uses.retain(|&(_, val)| !unset[val as usize]);
        }
        let mut read = false;
        ins.each_use(|val| read |= unset[val as usize]);
        if read {
            return Err(format!("register set on some paths in {:?}", ins.op));
        }
    }
    Ok(())
}

/// Puts a block on every edge from a block with two ways out to one with
/// several ways in, and before each loop.
pub fn split_edges(code: &mut Code) {
    for block in 0..code.blocks.len() {
        let Term::Branch(cond, mut then, mut other) = code.blocks[block].term else {
            continue;
        };
        for to in [&mut then, &mut other] {
            if code.blocks[*to as usize].preds.len() < 2 {
                continue;
            }
            let fresh = code.blocks.len() as u32;
            let depth = code.blocks[*to as usize]
                .depth
                .min(code.blocks[block].depth);
            code.blocks.push(Block {
                ins: Vec::new(),
                term: Term::Jump(*to),
                preds: vec![block as u32],
                depth,
            });
            let preds = &mut code.blocks[*to as usize].preds;
            if let Some(at) = preds.iter().position(|&pred| pred == block as u32) {
                preds[at] = fresh;
            }
            *to = fresh;
        }
        code.blocks[block].term = Term::Branch(cond, then, other);
    }
}

/// The class of the values that hold a piece of memory.
pub fn class_for(vector: bool) -> Class {
    if vector {
        Class::Xmm
    } else {
        Class::Gpr
    }
}
