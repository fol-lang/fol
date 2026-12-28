//! Leaves out references to texts that are given back before they matter.

use super::code::{Arg, Base, Code, Ins, Op, Term, Val};
use super::ssa::Order;

const TAKE: &str = "fol_rt_str_retain";
const GIVE: &str = "fol_rt_str_release";

/// The routines, by the start of their names, that give no text back and let
/// no other thread go on.
const QUIET: [&str; 13] = [
    "fol_rt_str_",
    "fol_rt_echo_",
    "fol_rt_write_",
    "fol_rt_eprintln_",
    "fol_rt_int_to_str",
    "fol_rt_float_to_str",
    "fol_rt_chr_",
    "fol_rt_byte_to_str",
    "fol_rt_parse_",
    "fol_rt_panic_",
    "fol_rt_vec_reserve",
    "__fol_rt_vec_grow",
    "__fol_rt_move",
];
const LOUD: [&str; 6] = [
    GIVE,
    "fol_rt_str_append",
    "fol_rt_str_pin",
    "fol_rt_eprintln_captured",
    "fol_rt_panic_captured",
    "fol_rt_panic_capture",
];

/// What an instruction means for the references to texts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    Take(Val),
    Give(Val),
    /// It may give any text back.
    Any,
    Same,
}

fn count_of(code: &Code, ins: &Ins) -> Count {
    if ins.op != Op::Call {
        return Count::Same;
    }
    let Arg::Symbol(id) = ins.args[0] else {
        return Count::Any;
    };
    let name = code.symbols[id as usize].as_str();
    let text = || match ins.fixed.as_ref().map(|fixed| fixed.uses.as_slice()) {
        Some(&[(_, text)]) => Some(text),
        _ => None,
    };
    match name {
        TAKE => text().map_or(Count::Any, Count::Take),
        GIVE => text().map_or(Count::Any, Count::Give),
        _ if LOUD.contains(&name) => Count::Any,
        _ if QUIET.iter().any(|start| name.starts_with(start)) => Count::Same,
        _ => Count::Any,
    }
}

/// Drops the calls that count references to literals, and those that take a
/// reference which every path gives back with nothing in between that could
/// have given back the last one.
pub fn cancel(code: &mut Code) -> bool {
    let mut changed = drop_literals(code);
    let calls = |ins: &Ins| ins.op == Op::Call;
    if !code.blocks.iter().any(|block| block.ins.iter().any(calls)) {
        return changed;
    }
    let order = Order::new(code);
    let mut again = true;
    while again {
        again = false;
        for &block in &order.blocks {
            let mut place = 0;
            while let Some(ins) = code.blocks[block as usize].ins.get(place) {
                let found = match count_of(code, ins) {
                    Count::Take(text) => gives_of(code, &order, (block, place), text),
                    _ => None,
                };
                let Some(mut gone) = found else {
                    place += 1;
                    continue;
                };
                gone.push((block, place));
                gone.sort_unstable();
                for &(block, place) in gone.iter().rev() {
                    code.blocks[block as usize].ins.remove(place);
                }
                (again, changed) = (true, true);
            }
        }
    }
    changed
}

fn drop_literals(code: &mut Code) -> bool {
    let mut literal = vec![false; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Lea, Arg::Mem(mem)) = (ins.op, ins.args[0]) {
            literal[ins.def as usize] = matches!(mem.base, Base::Symbol(id)
                if code.symbols[id as usize].starts_with(super::super::constants::PREFIX));
        }
    }
    let mut changed = false;
    for at in 0..code.blocks.len() {
        let mut body = std::mem::take(&mut code.blocks[at].ins);
        let before = body.len();
        body.retain(|ins| {
            !matches!(count_of(code, ins),
                Count::Take(text) | Count::Give(text) if literal[text as usize])
        });
        changed |= body.len() != before;
        code.blocks[at].ins = body;
    }
    changed
}

/// The places that give back the reference taken at `from`, if there is one on
/// every path and each of them runs once for each time it is taken.
fn gives_of(
    code: &Code,
    order: &Order,
    from: (u32, usize),
    text: Val,
) -> Option<Vec<(u32, usize)>> {
    const MOST: usize = 64;
    let mut gives = Vec::new();
    let mut seen = vec![from.0];
    let mut open = vec![(from.0, from.1 + 1)];
    while let Some((at, start)) = open.pop() {
        let block = &code.blocks[at as usize];
        let next = block.ins[start..]
            .iter()
            .map(|ins| count_of(code, ins))
            .position(|count| matches!(count, Count::Give(_) | Count::Any));
        if let Some(next) = next {
            let place = start + next;
            if count_of(code, &block.ins[place]) != Count::Give(text) {
                return None;
            }
            gives.push((at, place));
            continue;
        }
        if block.term == Term::Return || seen.len() > MOST {
            return None;
        }
        for to in block.term.targets() {
            if to == from.0 {
                return None;
            }
            if !seen.contains(&to) {
                seen.push(to);
                open.push((to, 0));
            }
        }
    }
    let once = |&(at, _): &(u32, usize)| {
        order.dominates(from.0, at) && (at == from.0 || !repeats(code, at, from.0))
    };
    (!gives.is_empty() && gives.iter().all(once)).then_some(gives)
}

/// Whether a block can run again before the one at `start` does.
fn repeats(code: &Code, at: u32, start: u32) -> bool {
    let mut seen = vec![false; code.blocks.len()];
    let mut open = vec![at];
    while let Some(block) = open.pop() {
        for to in code.blocks[block as usize].term.targets() {
            if to == at {
                return true;
            }
            if to != start && !std::mem::replace(&mut seen[to as usize], true) {
                open.push(to);
            }
        }
    }
    false
}
