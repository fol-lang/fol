//! Works out what both ways of a branch make and chooses between the results,
//! where that is little.

use super::code::{Alu, Arg, Class, Code, Cond, Ins, Op, Reach, Term, Val, NO_VAL};
use super::passes::{flags_live_in, is_readable};
use super::select::inputs;
use super::ssa::prune;

/// One way from a branch to the block where both meet.
struct Way {
    /// The block between them, if there is one.
    arm: Option<u32>,
    /// The block from which the way enters the last one.
    pred: u32,
    join: u32,
}

struct Choice {
    kept: Way,
    other: Way,
    /// The inputs that differ, as the number of the phi and what it reads when
    /// the condition fails and when it holds.
    picks: Vec<(usize, Val, Val)>,
    cond: Cond,
}

/// Replaces branches by conditional moves where the ways between them and the
/// place where they meet do only a few operations that cannot fault.
pub fn choose(code: &mut Code) -> bool {
    let all: Vec<u32> = (0..code.blocks.len() as u32).collect();
    choose_in(code, &all)
}

/// Does the same for the branches at the ends of some blocks.
pub fn choose_in(code: &mut Code, blocks: &[u32]) -> bool {
    let reached = code.reached();
    let wants = flags_live_in(code);
    let mut changed = false;
    for &at in blocks {
        let found = choice_at(code, at, &reached);
        let Some(choice) = found.filter(|choice| !wants[choice.kept.join as usize]) else {
            continue;
        };
        apply(code, at, choice);
        changed = true;
    }
    if changed {
        prune(code);
    }
    changed
}

fn apply(code: &mut Code, at: u32, choice: Choice) {
    let Choice {
        kept,
        other,
        picks,
        cond,
    } = choice;
    let mut made = Vec::new();
    for arm in [kept.arm, other.arm].into_iter().flatten() {
        let arm = &mut code.blocks[arm as usize];
        arm.ins
            .iter_mut()
            .for_each(|ins| ins.kind = ins.kind.early());
        made.append(&mut arm.ins);
        arm.term = Term::Trap;
    }
    let chosen: Vec<Val> = picks.iter().map(|_| code.fresh(Class::Gpr)).collect();
    let block = &mut code.blocks[at as usize];
    let place = block.ins.iter().rposition(Ins::sets_flags).unwrap_or(0);
    made.extend(block.ins.drain(place..));
    block.ins.append(&mut made);
    for (&def, &(_, one, two)) in chosen.iter().zip(&picks) {
        let args = [Arg::Val(one), Arg::Val(two), Arg::None];
        block.ins.push(Ins::new(Op::Cmov(cond), 64, def, args));
    }
    block.term = Term::Jump(kept.join);
    let join = &mut code.blocks[kept.join as usize];
    let Some(input) = join.preds.iter().position(|&pred| pred == kept.pred) else {
        return;
    };
    join.preds[input] = at;
    for (&def, &(phi, ..)) in chosen.iter().zip(&picks) {
        if let Some(fixed) = &mut join.ins[phi].fixed {
            fixed.uses[input].1 = def;
        }
    }
}

fn way(code: &Code, at: u32, to: u32) -> Way {
    let block = &code.blocks[to as usize];
    match block.term {
        Term::Jump(join) if block.preds.len() == 1 && join != to => Way {
            arm: Some(to),
            pred: to,
            join,
        },
        _ => Way {
            arm: None,
            pred: at,
            join: to,
        },
    }
}

/// Whether an operation only makes a value and takes about one step.
pub fn is_light(code: &Code, ins: &Ins, reached: &[(Val, Reach)]) -> bool {
    let quick = match ins.op {
        Op::Mov | Op::Zext | Op::Sext | Op::Lea | Op::Insert => true,
        Op::Set(_) | Op::Cmov(_) | Op::Cmp | Op::Test | Op::Shift(_) => true,
        Op::Alu(kind) => !matches!(kind, Alu::Adc | Alu::Sbb),
        _ => false,
    };
    let reads = |arg: &Arg| match arg {
        Arg::Mem(mem) => ins.op == Op::Lea || is_readable(reached, mem),
        _ => true,
    };
    let general = ins.def == NO_VAL || code.class(ins.def) == Class::Gpr;
    quick && general && ins.fixed.is_none() && ins.args.iter().all(reads)
}

/// Counts the operations between a branch and the place where its ways meet,
/// if all of them can happen before the branch.
fn work(code: &Code, at: u32, arm: u32, reached: &[(Val, Reach)]) -> Option<usize> {
    let block = &code.blocks[at as usize];
    let place = block.ins.iter().rposition(Ins::sets_flags)?;
    let tail = &block.ins[place..];
    let stores = tail.iter().any(Ins::writes_memory);
    let (mut count, mut flags) = (0, false);
    for ins in &code.blocks[arm as usize].ins {
        let loads = ins.op != Op::Lea && ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
        let mut early = !(loads && stores) && (flags || !ins.reads_flags());
        ins.each_use(|val| {
            tail.iter()
                .for_each(|ins| ins.each_def(|def| early &= def != val));
        });
        if !early || !is_light(code, ins, reached) {
            return None;
        }
        flags |= ins.sets_flags();
        count += usize::from(!matches!((ins.op, ins.args[0]), (Op::Mov, Arg::Imm(_))));
    }
    Some(count)
}

fn choice_at(code: &Code, at: u32, reached: &[(Val, Reach)]) -> Option<Choice> {
    const MOST_WORK: usize = 2;
    const MOST_PICKS: usize = 1;
    let Term::Branch(cond, then, other) = code.blocks[at as usize].term else {
        return None;
    };
    let (then, other) = (way(code, at, then), way(code, at, other));
    if then.join != other.join || then.pred == other.pred || then.join == at {
        return None;
    }
    let mut total = 0;
    for arm in [then.arm, other.arm].into_iter().flatten() {
        total += work(code, at, arm, reached)?;
    }
    let join = &code.blocks[then.join as usize];
    let (taken, left) = (inputs(join, then.pred)?, inputs(join, other.pred)?);
    let all = left.into_iter().zip(taken).enumerate();
    let picks: Vec<(usize, Val, Val)> = all
        .filter(|(_, (left, taken))| left != taken)
        .map(|(phi, (left, taken))| (phi, left, taken))
        .collect();
    let whole = |val: Val| val != NO_VAL && code.class(val) == Class::Gpr;
    let fits = picks.iter().all(|&(_, one, two)| whole(one) && whole(two));
    if total > MOST_WORK || picks.len() > MOST_PICKS || !fits {
        return None;
    }
    let (kept, other) = match then.arm {
        None => (then, other),
        _ => (other, then),
    };
    Some(Choice {
        kept,
        other,
        picks,
        cond,
    })
}
