//! Lets operations read memory themselves instead of a register loaded before.

use super::code::{Alu, Arg, Class, Code, Ins, Op, Term, Val, NO_VAL};

/// Whether the operands of an operation can trade places.
fn swaps(op: Op) -> bool {
    matches!(
        op,
        Op::Alu(Alu::Add | Alu::And | Alu::Or | Alu::Xor)
            | Op::Mul
            | Op::FAlu("addsd" | "addss" | "mulsd" | "mulss")
    )
}

/// The width of the memory that the second operand can lie in.
fn reads(ins: &Ins) -> Option<u16> {
    match ins.op {
        Op::Alu(_) | Op::Mul | Op::Cmov(_) | Op::Cmp if ins.bits >= 32 => Some(ins.bits),
        Op::Cmp if ins.bits == 8 => Some(8),
        Op::FAlu(name) | Op::FCmp(name) if name.ends_with("sd") => Some(64),
        Op::FAlu(name) | Op::FCmp(name) if name.ends_with("ss") => Some(32),
        _ => None,
    }
}

/// The operation with the loaded value replaced by its place.
fn folded(user: &Ins, val: Val, load: &Ins) -> Option<Ins> {
    let place = load.args[0];
    let [first, second, third] = user.args;
    let mut ins = user.clone();
    let width = match load.op {
        Op::Zext => load.from,
        _ => load.bits,
    };
    if user.op == Op::Test && first == second && user.bits == width {
        ins.op = Op::Cmp;
        ins.args = [place, Arg::Imm(0), Arg::None];
        return Some(ins);
    }
    if reads(user) != Some(width) || third != Arg::None || user.fixed.is_some() {
        return None;
    }
    ins.args = match (first, second) {
        (Arg::Val(one), Arg::Val(two)) if two == val && one != val => [first, place, third],
        (Arg::Val(one), Arg::Val(two)) if one == val && two != val => match user.op {
            Op::Cmp => [place, second, third],
            op if swaps(op) => [second, place, third],
            _ => return None,
        },
        (Arg::Val(one), Arg::Imm(_)) if one == val && user.op == Op::Cmp => [place, second, third],
        _ => return None,
    };
    Some(ins)
}

/// Folds loads into the only operation that needs them. Faults that follow it
/// load the value again.
pub fn loads(code: &mut Code) {
    let mut uses: Vec<Vec<(u32, u32)>> = vec![Vec::new(); code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for (index, ins) in block.ins.iter().enumerate() {
            ins.each_use(|val| {
                if val != NO_VAL && uses[val as usize].last() != Some(&(at as u32, index as u32)) {
                    uses[val as usize].push((at as u32, index as u32));
                }
            });
        }
    }
    // Operations that only set flags do not need a register for the result.
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        let op = match ins.op {
            Op::Alu(Alu::And) => Op::Test,
            Op::Alu(Alu::Sub) => Op::Cmp,
            _ => continue,
        };
        if ins.bits >= 32 && uses[ins.def as usize].is_empty() {
            ins.op = op;
            ins.def = NO_VAL;
        }
    }
    for at in 0..code.blocks.len() {
        if code.blocks[at].term == Term::Trap {
            continue;
        }
        for index in 0..code.blocks[at].ins.len() {
            let load = &code.blocks[at].ins[index];
            let plain = load.fixed.is_none() && load.def != NO_VAL;
            let whole = load.op == Op::Mov && load.bits >= 32;
            let byte = load.op == Op::Zext && load.from == 8;
            if !plain || !matches!(load.args[0], Arg::Mem(_)) || !whole && !byte {
                continue;
            }
            let load = load.clone();
            let Some((user, mut ins, faults)) = target(code, at as u32, index, &load, &uses) else {
                continue;
            };
            if load.kind.is_truth() {
                ins.kind = load.kind;
            }
            code.blocks[at].ins[user] = ins;
            code.blocks[at].ins[index].op = Op::Nop;
            code.blocks[at].ins[index].args = [Arg::None; 3];
            code.blocks[at].ins[index].def = NO_VAL;
            for fault in faults {
                let class = code.class(load.def);
                let again = code.fresh(class);
                let mut load = load.clone();
                let block = &mut code.blocks[fault as usize];
                for ins in &mut block.ins {
                    ins.each_use_mut(|used| {
                        if *used == load.def {
                            *used = again;
                        }
                    });
                }
                load.def = again;
                block.ins.insert(0, load);
            }
        }
    }
    for block in &mut code.blocks {
        block.ins.retain(|ins| ins.op != Op::Nop);
    }
}

/// Finds the operation that takes a load in, as its place and its new form,
/// and the faults that need the value too.
fn target(
    code: &Code,
    at: u32,
    index: usize,
    load: &Ins,
    uses: &[Vec<(u32, u32)>],
) -> Option<(usize, Ins, Vec<u32>)> {
    let block = &code.blocks[at as usize];
    let mut user = None;
    let mut faults: Vec<u32> = Vec::new();
    for &(from, place) in &uses[load.def as usize] {
        let other = &code.blocks[from as usize];
        if from == at {
            if user.replace(place as usize).is_some() {
                return None;
            }
        } else if other.term == Term::Trap && other.preds[..] == [at] {
            if faults.last() != Some(&from) {
                faults.push(from);
            }
        } else {
            return None;
        }
    }
    let user = user.filter(|&user| user > index)?;
    let last = if faults.is_empty() {
        user
    } else {
        block.ins.len()
    };
    if block.ins[index + 1..last].iter().any(Ins::writes_memory) {
        return None;
    }
    // Faults have to come after a comparison alone.
    let is_test = matches!(block.ins[user].op, Op::Cmp | Op::Test | Op::FCmp(_));
    if !faults.is_empty() && !is_test {
        return None;
    }
    let ins = folded(&block.ins[user], load.def, load)?;
    (code.class(load.def) == class_of(&ins)).then_some((user, ins, faults))
}

/// The class of the registers that an operation works on.
fn class_of(ins: &Ins) -> Class {
    match ins.op {
        Op::FAlu(_) | Op::FCmp(_) => Class::Xmm,
        _ => Class::Gpr,
    }
}

/// Moves floats between memory and their registers without a stop on the way.
pub fn floats(code: &mut Code) {
    let mut uses = vec![0u32; code.values()];
    let mut turned = vec![0u32; code.values()];
    let mut stored = vec![0u32; code.values()];
    let mut source = vec![NO_VAL; code.values()];
    let is_cross = |ins: &Ins| {
        matches!(ins.op, Op::Convert("movq")) && ins.fixed.is_none() && ins.args[1] == Arg::None
    };
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| {
            if val != NO_VAL {
                uses[val as usize] += 1;
            }
        });
        match (ins.op, ins.args) {
            (Op::Convert(_), [Arg::Val(from), ..]) if is_cross(ins) => {
                match (code.class(from), code.class(ins.def)) {
                    (Class::Gpr, Class::Xmm) => turned[from as usize] += 1,
                    (Class::Xmm, Class::Gpr) => source[ins.def as usize] = from,
                    _ => {}
                }
            }
            (Op::Store, [_, Arg::Val(val), _]) if ins.bits == 64 => stored[val as usize] += 1,
            _ => {}
        }
    }
    let mut direct = vec![NO_VAL; code.values()];
    for at in 0..code.blocks.len() {
        for index in 0..code.blocks[at].ins.len() {
            let ins = &code.blocks[at].ins[index];
            let is_load = matches!((ins.op, ins.args[0]), (Op::Mov, Arg::Mem(_)));
            if !is_load || ins.bits != 64 || ins.fixed.is_some() {
                continue;
            }
            let val = ins.def as usize;
            if turned[val] > 0 && turned[val] == uses[val] {
                let float = code.fresh(Class::Xmm);
                direct[val] = float;
                code.blocks[at].ins[index].def = float;
            }
        }
    }
    let mut known = vec![NO_VAL; code.values()];
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        match (ins.op, ins.args) {
            (Op::Convert(_), [Arg::Val(from), ..]) if is_cross(ins) => {
                let float = direct[from as usize];
                if float != NO_VAL {
                    known[ins.def as usize] = float;
                    *ins = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
                }
            }
            (Op::Store, [_, Arg::Val(val), _]) if ins.bits == 64 => {
                let from = source[val as usize];
                if from != NO_VAL && stored[val as usize] == uses[val as usize] {
                    ins.args[1] = Arg::Val(from);
                }
            }
            _ => {}
        }
    }
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        ins.each_use_mut(|val| {
            if *val != NO_VAL && known[*val as usize] != NO_VAL {
                *val = known[*val as usize];
            }
        });
    }
}
