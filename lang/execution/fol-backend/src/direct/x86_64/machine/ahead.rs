//! Runs tests whose outcome no round of a loop changes once, before the loop.

use super::code::{Arg, Block, Code, Ins, Op, Term, Val, NO_VAL};
use super::passes::flags_live_in;
use super::ssa::{loops, Order};

/// Moves the tests for faults at the start of loops to the block before them.
pub fn tests(code: &mut Code) -> bool {
    let order = Order::new(code);
    let found = loops(code, &order);
    let wants = flags_live_in(code);
    let mut home = vec![0u32; code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_def(|val| home[val as usize] = at as u32);
        }
    }
    let mut inside = vec![u32::MAX; code.blocks.len()];
    let mut changed = false;
    for (number, found) in found.iter().enumerate() {
        for &block in &found.blocks {
            inside[block as usize] = number as u32;
        }
        let is_inside = |block: u32| inside.get(block as usize) == Some(&(number as u32));
        let header = &code.blocks[found.header as usize];
        let mut outside = header.preds.iter().filter(|&&pred| !is_inside(pred));
        let (Some(&before), None) = (outside.next(), outside.next()) else {
            continue;
        };
        let Term::Branch(cond, then, other) = header.term else {
            continue;
        };
        // Blocks made on the way are left to the next time.
        if then.max(other) as usize >= wants.len() {
            continue;
        }
        let is_fault = |to: u32| code.blocks[to as usize].term == Term::Trap;
        let (fault, stay) = match (is_fault(then), is_fault(other)) {
            (true, false) => (then, other),
            (false, true) => (other, then),
            _ => continue,
        };
        let only_way = matches!(code.blocks[before as usize].term, Term::Jump(_));
        let reads = [found.header, then, other];
        if !only_way || reads.iter().any(|&block| wants[block as usize]) {
            continue;
        }
        let Some(place) = header.ins.iter().rposition(Ins::sets_flags) else {
            continue;
        };
        let is_known = |val: Val| val != NO_VAL && !is_inside(home[val as usize]);
        if !can_go(header, place, is_known) || !can_follow(code, fault, is_known) {
            continue;
        }
        let fresh = code.blocks.len() as u32;
        code.blocks.push(Block {
            ins: Vec::new(),
            term: Term::Jump(found.header),
            preds: vec![before],
            depth: code.blocks[before as usize].depth,
        });
        let header = &mut code.blocks[found.header as usize];
        let test = header.ins.remove(place);
        header.term = Term::Jump(stay);
        replace(&mut header.preds, before, fresh);
        replace(&mut code.blocks[fault as usize].preds, found.header, before);
        let way = |to: u32| if to == fault { to } else { fresh };
        let before = &mut code.blocks[before as usize];
        before.ins.push(test);
        before.term = Term::Branch(cond, way(then), way(other));
        changed = true;
    }
    changed
}

fn replace(preds: &mut [u32], old: u32, new: u32) {
    if let Some(pred) = preds.iter_mut().find(|pred| **pred == old) {
        *pred = new;
    }
}

/// Whether the test at the given place can run before the rest of its block.
fn can_go(block: &Block, place: usize, is_known: impl Fn(Val) -> bool) -> bool {
    let test = &block.ins[place];
    let mut fits = matches!(test.op, Op::Cmp | Op::Test | Op::FCmp(_)) && test.fixed.is_none();
    fits &= !test.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
    test.each_use(|val| fits &= is_known(val));
    let acts = |ins: &Ins| ins.op != Op::Phi && ins.has_effect();
    fits && !block.ins.iter().any(acts) && !block.ins[place + 1..].iter().any(Ins::reads_flags)
}

/// Whether a fault needs nothing that is made in the loop.
fn can_follow(code: &Code, fault: u32, is_known: impl Fn(Val) -> bool) -> bool {
    let mut made: Vec<Val> = Vec::new();
    let mut fits = true;
    for ins in &code.blocks[fault as usize].ins {
        fits &= ins.op != Op::Phi;
        ins.each_use(|val| fits &= made.contains(&val) || is_known(val));
        ins.each_def(|val| made.push(val));
    }
    fits
}
