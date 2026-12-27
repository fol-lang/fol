//! Runs two rounds of a loop at once while two are left, so that their results
//! can be worked out in pairs. The loop itself does the rest.

use super::code::{Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val, NO_VAL};
use super::shape::{add_input, set_all};
use super::ssa::{loops, prune, rename, split_edges, Order};

/// A loop that is one way from its header to its end, with ways out of it.
struct Line {
    header: u32,
    before: u32,
    latch: u32,
    /// The blocks on the way.
    blocks: Vec<u32>,
    tests: Vec<Test>,
    counter: Val,
    /// Whether the tests stand at the end of a round and look at the counter of
    /// the next one, which the loop is only entered for.
    looks_ahead: bool,
    /// Whether the tests of the second round can wait until no two rounds are
    /// left.
    tests_last: bool,
    /// The stored places and read places that have to lie apart so that both
    /// rounds can read before either stores, if the loop allows that.
    apart: Option<Vec<(Mem, Mem)>>,
}

/// A comparison of the counter with something the loop does not change.
struct Test {
    block: u32,
    compare: Ins,
    cond: Cond,
    /// Whether the loop goes on when the condition holds.
    goes_on: bool,
}

/// Writes a loop of two rounds in front of each loop that stores numbers it
/// calculated.
pub fn pair(code: &mut Code) -> Result<bool, String> {
    const MOST_LOOPS: usize = 16;
    split_edges(code);
    prune(code);
    let order = Order::new(code);
    let headers: Vec<u32> = loops(code, &order).iter().map(|one| one.header).collect();
    let mut changed = false;
    for &header in headers.iter().take(MOST_LOOPS) {
        if let Some(line) = find(code, header) {
            write(code, &line)?;
            changed = true;
        }
    }
    Ok(changed)
}

fn find(code: &mut Code, header: u32) -> Option<Line> {
    const MOST_CODE: usize = 40;
    let order = Order::new(code);
    let all = loops(code, &order);
    let found = all.iter().find(|one| one.header == header)?;
    let holds_other =
        |one: &super::ssa::Loop| one.header != header && found.blocks.contains(&one.header);
    if all.iter().any(holds_other) {
        return None;
    }
    let is_inside = |block: u32| found.blocks.contains(&block);
    let [one, two] = code.blocks[header as usize].preds[..] else {
        return None;
    };
    let (before, latch) = match (is_inside(one), is_inside(two)) {
        (false, true) => (one, two),
        (true, false) => (two, one),
        _ => return None,
    };
    if !matches!(code.blocks[before as usize].term, Term::Jump(_)) {
        return None;
    }
    let mut blocks = vec![header];
    let mut ways = Vec::new();
    loop {
        let at = *blocks.last()?;
        let next = match code.blocks[at as usize].term {
            Term::Jump(to) => to,
            Term::Branch(cond, then, other) => {
                let goes_on = is_inside(then);
                if goes_on == is_inside(other) {
                    return None;
                }
                ways.push((at, cond, goes_on));
                if goes_on {
                    then
                } else {
                    other
                }
            }
            _ => return None,
        };
        if next == header {
            break;
        }
        if blocks.contains(&next) || !is_inside(next) {
            return None;
        }
        blocks.push(next);
    }
    if blocks.len() != found.blocks.len() || ways.is_empty() {
        return None;
    }
    let body = || {
        let blocks = blocks.iter();
        blocks.flat_map(|&block| &code.blocks[block as usize].ins)
    };
    let is_pairable = body().any(|ins| stores_result(code, body(), ins));
    if body().count() > MOST_CODE || body().any(|ins| ins.op == Op::Call) || !is_pairable {
        return None;
    }

    let mut inside = vec![false; code.values()];
    body().for_each(|ins| ins.each_def(|val| inside[val as usize] = true));
    let (counter, next) = counter(code, header, latch)?;
    let first_way = blocks.iter().position(|&block| block == ways[0].0)?;
    let stores_late = blocks[first_way + 1..].iter().any(|&block| {
        let ins = &code.blocks[block as usize].ins;
        ins.iter().any(Ins::writes_memory)
    });
    let tests = ways.into_iter().map(|(block, cond, goes_on)| {
        let ins = &code.blocks[block as usize].ins;
        let compare = ins.iter().rev().find(|ins| ins.sets_flags())?;
        let is_fixed = match compare.args[1] {
            Arg::Imm(_) => true,
            Arg::Val(val) => !inside[val as usize],
            _ => false,
        };
        let is_test = compare.op == Op::Cmp && compare.bits == 64 && is_fixed;
        is_test.then(|| Test {
            block,
            compare: compare.clone(),
            cond,
            goes_on,
        })
    });
    let tests: Vec<Test> = tests.collect::<Option<_>>()?;
    let all_test = |val: Val| {
        let mut tests = tests.iter();
        tests.all(|test| test.compare.args[0] == Arg::Val(val))
    };
    let looks_ahead = all_test(next);
    if !looks_ahead && !all_test(counter) {
        return None;
    }
    // A way out behind the reads may not lose what the first round stores.
    let apart = (!looks_ahead || !stores_late)
        .then(|| reads_first(code, body(), &inside, counter))
        .flatten();
    // What follows the loop may only read values that the next round keeps.
    let head = code.blocks[header as usize].ins.iter();
    let carried: Vec<Val> = head
        .take_while(|ins| ins.is_phi())
        .map(|ins| ins.def)
        .collect();
    let outside = (0u32..).zip(&code.blocks);
    let mut outside = outside.filter(|(at, _)| !blocks.contains(at));
    let reads_carried = outside.any(|(_, block)| {
        let mut found = false;
        let ins = block.ins.iter();
        ins.for_each(|ins| ins.each_use(|val| found |= carried.contains(&val)));
        found
    });
    Some(Line {
        header,
        before,
        latch,
        tests,
        counter,
        blocks,
        looks_ahead,
        tests_last: looks_ahead && !stores_late && !reads_carried,
        apart,
    })
}

/// The places of a loop that both of its rounds may read before either stores,
/// if a store and a read of different rows are apart. `None` if they never may.
fn reads_first<'a>(
    code: &Code,
    body: impl Iterator<Item = &'a Ins>,
    inside: &[bool],
    counter: Val,
) -> Option<Vec<(Mem, Mem)>> {
    const MOST_PAIRS: usize = 4;
    let is_row = |mem: &Mem| {
        let is_fixed = matches!(mem.base, Base::Val(base) if !inside[base as usize]);
        is_fixed && mem.index == counter && i64::from(mem.scale) == WORD
    };
    let (mut reads, mut stores): (Vec<Mem>, Vec<Mem>) = (Vec::new(), Vec::new());
    for ins in body.filter(|ins| ins.op != Op::Lea) {
        let Some(mem) = ins.args.iter().find_map(|arg| match arg {
            Arg::Mem(mem) => Some(*mem),
            _ => None,
        }) else {
            continue;
        };
        if !is_row(&mem) || i64::from(ins.memory_bits()) != 8 * WORD {
            return None;
        }
        match (ins.op, ins.args[1]) {
            (Op::Store, Arg::Val(val)) if code.class(val) == Class::Xmm => stores.push(mem),
            _ if ins.writes_memory() || !stores.is_empty() => return None,
            _ => reads.push(mem),
        }
    }
    let mut apart = Vec::new();
    for store in &stores {
        for read in &reads {
            if store.base != read.base {
                apart.push((*store, *read));
            } else if (read.disp + WORD - store.disp).abs() < WORD {
                return None;
            }
        }
    }
    apart.dedup();
    (apart.len() <= MOST_PAIRS).then_some(apart)
}

/// The bytes from one number of a row to the next.
const WORD: i64 = 8;

/// Whether an instruction stores a number of 64 bits that the loop worked out.
fn stores_result<'a>(code: &Code, mut body: impl Iterator<Item = &'a Ins>, store: &Ins) -> bool {
    let (Op::Store, 64, [Arg::Mem(_), Arg::Val(val), _]) = (store.op, store.bits, store.args)
    else {
        return false;
    };
    code.class(val) == Class::Xmm && body.any(|ins| ins.def == val && matches!(ins.op, Op::FAlu(_)))
}

/// The value that starts anywhere and grows by one in each round, with the one
/// it has in the next round.
fn counter(code: &Code, header: u32, latch: u32) -> Option<(Val, Val)> {
    let head = &code.blocks[header as usize];
    let input = head.preds.iter().position(|&pred| pred == latch)?;
    let define = |val: Val| {
        let all = code.blocks.iter().flat_map(|block| &block.ins);
        all.clone().find(|ins| ins.def == val)
    };
    let phis = head.ins.iter().take_while(|ins| ins.is_phi());
    phis.filter(|phi| code.class(phi.def) == Class::Gpr)
        .find_map(|phi| {
            let &(_, next) = phi.fixed.as_ref()?.uses.get(input)?;
            let next = define(next).filter(|_| next != NO_VAL)?;
            let grows = match (next.op, next.args) {
                (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(1), _]) => val == phi.def,
                (Op::Lea, [Arg::Mem(mem), ..]) => {
                    mem.index == NO_VAL && mem.disp == 1 && mem.base == Base::Val(phi.def)
                }
                _ => false,
            };
            (grows && next.bits == 64).then_some((phi.def, next.def))
        })
}

fn write(code: &mut Code, line: &Line) -> Result<(), String> {
    let mut vars: Vec<Val> = Vec::new();
    let head = &code.blocks[line.header as usize];
    let phis = head.ins.iter().take_while(|ins| ins.is_phi()).count();
    let input_of = |pred: u32| head.preds.iter().position(|&one| one == pred);
    let inputs = |pred: u32| -> Vec<(Val, Val)> {
        let input = input_of(pred).unwrap_or(0);
        let of = |phi: &Ins| {
            phi.fixed
                .as_ref()
                .and_then(|fixed| fixed.uses.get(input).copied())
        };
        let phis = head.ins[..phis].iter();
        phis.map(|phi| (phi.def, of(phi).map_or(NO_VAL, |(_, val)| val)))
            .collect()
    };
    let (first, again) = (inputs(line.before), inputs(line.latch));
    // From here on the values of the loop are variables, which get new names in
    // the end.
    set_all(code, line.before, &first);
    set_all(code, line.latch, &again);
    code.blocks[line.header as usize].ins.drain(..phis);
    for &block in &line.blocks {
        for ins in &code.blocks[block as usize].ins {
            ins.each_def(|val| vars.push(val));
        }
    }
    vars.extend(first.iter().map(|&(def, _)| def));

    let depth = code.blocks[line.header as usize].depth;
    let checks = code.blocks.len() as u32;
    let mut last = line.before;
    for (store, read) in line.apart.iter().flatten() {
        let at = code.blocks.len() as u32;
        let check = check_apart(code, store, read, [at + 1, line.header], last);
        code.blocks.push(check);
        code.blocks[line.header as usize].preds.push(at);
        last = at;
    }
    let guards = code.blocks.len() as u32;
    let ahead_of = if line.looks_ahead { 1..2i64 } else { 0..2 };
    let count = (ahead_of.end - ahead_of.start) as u32 * line.tests.len() as u32;
    let copies = guards + count;
    for ahead in ahead_of {
        for test in &line.tests {
            let at = code.blocks.len() as u32;
            let (then, other) = match test.goes_on {
                true => (at + 1, line.header),
                false => (line.header, at + 1),
            };
            let ins = compare_ahead(code, line, test, ahead);
            code.blocks.push(Block {
                ins,
                term: Term::Branch(test.cond, then, other),
                preds: vec![last],
                depth,
            });
            code.blocks[line.header as usize].preds.push(at);
            last = at;
        }
    }
    let size = line.blocks.len() as u32;
    let copy_of = |block: u32, round: u32| {
        let place = line.blocks.iter().position(|&one| one == block);
        place.map_or(block, |place| copies + round * size + place as u32)
    };
    // Where the second round goes on.
    let again = if line.tests_last {
        copies + 2 * size
    } else {
        guards
    };
    let mut held = Vec::new();
    for round in 0..2 {
        for (place, &block) in line.blocks.iter().enumerate() {
            let mut copy = code.blocks[block as usize].clone();
            if line.apart.is_some() {
                if round == 0 {
                    copy.ins = hold_stores(code, copy.ins, line.counter, &mut held);
                } else if let Some(at) = copy.ins.iter().position(|ins| ins.op == Op::Store) {
                    copy.ins.splice(at..at, held.drain(..));
                }
            }
            let next = match line.blocks.get(place + 1) {
                Some(&next) => copy_of(next, round),
                None if round == 0 => copy_of(line.header, 1),
                None => again,
            };
            // The tests in front stand for all but those of the second round
            // that look at the round after it.
            copy.term = match copy.term {
                Term::Branch(cond, then, other)
                    if line.looks_ahead && !line.tests_last && round == 1 =>
                {
                    let goes_on = line.blocks.contains(&then);
                    let leaves = if goes_on { other } else { then };
                    let at = code.blocks.len() as u32;
                    add_input(&mut code.blocks[leaves as usize], block, at);
                    match goes_on {
                        true => Term::Branch(cond, next, leaves),
                        false => Term::Branch(cond, leaves, next),
                    }
                }
                _ => Term::Jump(next),
            };
            copy.preds = vec![match place {
                0 if round == 0 => last,
                0 => copy_of(line.latch, 0),
                _ => copy_of(line.blocks[place - 1], round),
            }];
            code.blocks.push(copy);
        }
    }
    let end = copy_of(line.latch, 1);
    match line.tests_last {
        true => test_last(code, line, copies, end),
        false => code.blocks[guards as usize].preds.push(end),
    }
    let preds = &mut code.blocks[line.header as usize].preds;
    preds.retain(|&pred| pred != line.before);
    code.blocks[line.before as usize].term = Term::Jump(checks);

    prune(code);
    vars.sort_unstable();
    vars.dedup();
    rename(code, &vars)
}

/// The comparison of a test for some rounds ahead.
fn compare_ahead(code: &mut Code, line: &Line, test: &Test, ahead: i64) -> Vec<Ins> {
    let mut compare = test.compare.clone();
    compare.args[0] = Arg::Val(line.counter);
    if ahead == 0 {
        return vec![compare];
    }
    let next = code.fresh(Class::Gpr);
    let mem = Mem {
        base: Base::Val(line.counter),
        index: NO_VAL,
        scale: 1,
        disp: ahead,
    };
    compare.args[0] = Arg::Val(next);
    let args = [Arg::Mem(mem), Arg::None, Arg::None];
    vec![Ins::new(Op::Lea, 64, next, args), compare]
}

/// Goes from the end of two rounds back to `rounds` while two more are left, and
/// then on to a single one or out of the loop.
fn test_last(code: &mut Code, line: &Line, rounds: u32, end: u32) {
    let depth = code.blocks[line.header as usize].depth;
    let first = code.blocks.len() as u32;
    let count = line.tests.len() as u32;
    let single = first + count;
    let mut last = end;
    for (number, test) in (0..).zip(&line.tests) {
        let at = first + number;
        let next = if number + 1 == count { rounds } else { at + 1 };
        let ins = compare_ahead(code, line, test, 1);
        let (then, other) = if test.goes_on {
            (next, single)
        } else {
            (single, next)
        };
        code.blocks.push(Block {
            ins,
            term: Term::Branch(test.cond, then, other),
            preds: vec![last],
            depth,
        });
        last = at;
    }
    code.blocks[rounds as usize].preds.push(last);
    let mut before: Vec<u32> = (first..single).collect();
    for (number, test) in (0..).zip(&line.tests) {
        let at = single + number;
        let next = if number + 1 == count {
            line.header
        } else {
            at + 1
        };
        let Term::Branch(_, then, other) = code.blocks[test.block as usize].term else {
            continue;
        };
        let leaves = if test.goes_on { other } else { then };
        let ins = compare_ahead(code, line, test, 0);
        let (then, other) = if test.goes_on {
            (next, leaves)
        } else {
            (leaves, next)
        };
        code.blocks.push(Block {
            ins,
            term: Term::Branch(test.cond, then, other),
            preds: std::mem::replace(&mut before, vec![at]),
            depth: 0,
        });
        add_input(&mut code.blocks[leaves as usize], test.block, at);
    }
    code.blocks[line.header as usize].preds.append(&mut before);
}

/// A block that goes on to the first way if what one round stores lies apart
/// from what the next one reads.
fn check_apart(code: &mut Code, store: &Mem, read: &Mem, ways: [u32; 2], before: u32) -> Block {
    const ABOVE: Cond = Cond(7);
    let base = |mem: &Mem| match mem.base {
        Base::Val(val) => Arg::Val(val),
        _ => Arg::None,
    };
    let [distance, moved] = [Class::Gpr; 2].map(|class| code.fresh(class));
    let from_start = Mem {
        base: Base::Val(distance),
        index: NO_VAL,
        scale: 1,
        disp: store.disp - read.disp - WORD + (WORD - 1),
    };
    let ins = [
        (Op::Alu(Alu::Sub), distance, [base(store), base(read)]),
        (Op::Lea, moved, [Arg::Mem(from_start), Arg::None]),
        (Op::Cmp, NO_VAL, [Arg::Val(moved), Arg::Imm(2 * (WORD - 1))]),
    ];
    Block {
        ins: ins
            .map(|(op, def, [one, two])| Ins::new(op, 64, def, [one, two, Arg::None]))
            .into(),
        term: Term::Branch(ABOVE, ways[0], ways[1]),
        preds: vec![before],
        depth: 0,
    }
}

/// Takes the stores out of a round and keeps what they need for later.
fn hold_stores(code: &mut Code, body: Vec<Ins>, counter: Val, held: &mut Vec<Ins>) -> Vec<Ins> {
    let mut left = Vec::with_capacity(body.len());
    for mut ins in body {
        let (Op::Store, [Arg::Mem(mut mem), Arg::Val(val), _]) = (ins.op, ins.args) else {
            left.push(ins);
            continue;
        };
        let (index, kept) = (code.fresh(Class::Gpr), code.fresh(Class::Xmm));
        for (bits, def, from) in [(64, index, counter), (128, kept, val)] {
            let args = [Arg::Val(from), Arg::None, Arg::None];
            left.push(Ins::new(Op::Mov, bits, def, args));
        }
        mem.index = index;
        ins.args = [Arg::Mem(mem), Arg::Val(kept), Arg::None];
        held.push(ins);
    }
    left
}
