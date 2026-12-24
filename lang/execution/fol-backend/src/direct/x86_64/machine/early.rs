//! Finds the ways out of a routine that need no frame.

use super::alloc::NO_REG;
use super::code::{Arg, Base, Code, Cond, Ins, Op, Term, CALL_CLOBBERS};
use super::passes::flags_live_in;

/// The blocks that lead out of a routine, and where the values are in them.
pub struct Exit {
    pub cond: Cond,
    pub blocks: Vec<u32>,
    pub homes: Vec<u8>,
}

/// A block that runs before the frame is made.
pub struct Guard {
    pub block: u32,
    pub exit: Option<Exit>,
}

/// The start of a routine that runs without a frame.
pub struct Early {
    pub guards: Vec<Guard>,
    /// The block behind the frame.
    pub rest: u32,
    /// Where the values are before the frame is made.
    pub homes: Vec<u8>,
    /// The registers that get their values once their old ones are saved.
    pub copies: Vec<(u8, u8)>,
}

#[derive(Clone)]
struct State {
    homes: Vec<u8>,
    copies: Vec<(u8, u8)>,
    /// The registers that stand for ones that are not saved yet.
    lent: u32,
}

fn is_free(home: u8) -> bool {
    home != NO_REG && CALL_CLOBBERS >> home & 1 != 0
}

impl State {
    /// Follows an instruction if it can run without a frame.
    fn follow(&mut self, ins: &Ins) -> Option<()> {
        if ins.op == Op::Nop {
            return Some(());
        }
        let in_frame =
            |arg: &Arg| matches!(arg, Arg::Mem(mem) if matches!(mem.base, Base::Object(_)));
        if matches!(ins.op, Op::Call | Op::Pick | Op::Phi) || ins.args.iter().any(in_frame) {
            return None;
        }
        let mut fits = true;
        ins.each_use(|val| fits &= is_free(self.homes[val as usize]));
        if !fits {
            return None;
        }
        if let (Op::Mov, Arg::Val(from)) = (ins.op, ins.args[0]) {
            let (to, from) = (self.homes[ins.def as usize], self.homes[from as usize]);
            if ins.bits >= 64 && !is_free(to) {
                self.homes[ins.def as usize] = from;
                if self.copies.last() != Some(&(to, from)) {
                    self.copies.push((to, from));
                }
                self.lent |= 1 << from;
                return Some(());
            }
        }
        let mut changed = ins.fixed.as_ref().map_or(0, |fixed| fixed.clobbers);
        ins.each_def(|val| {
            let home = self.homes[val as usize];
            fits &= is_free(home);
            changed |= if home == NO_REG { 0 } else { 1 << home };
        });
        (fits && changed & self.lent == 0).then_some(())
    }

    /// Follows the blocks from `at` to the end of the routine, if they are few.
    fn leave(&mut self, code: &Code, mut at: u32) -> Option<Vec<u32>> {
        const MOST: usize = 3;
        const LONGEST: usize = 8;
        let mut blocks = Vec::new();
        let mut length = 0;
        while blocks.len() < MOST {
            let block = &code.blocks[at as usize];
            length += block.ins.len();
            if length > LONGEST {
                return None;
            }
            block.ins.iter().try_for_each(|ins| self.follow(ins))?;
            blocks.push(at);
            match block.term {
                Term::Return => return Some(blocks),
                Term::Jump(to) => at = to,
                _ => return None,
            }
        }
        None
    }
}

/// Finds the blocks at the start of a routine that decide whether to leave it.
pub fn find(code: &Code, homes: &[u8], order: &[u32]) -> Option<Early> {
    const MOST: usize = 4;
    let mut state = State {
        homes: homes.to_vec(),
        copies: Vec::new(),
        lent: 0,
    };
    // The last of them stands for all blocks that go to a block.
    let mut comes_from = vec![(0, 0); code.blocks.len()];
    for &from in order {
        for to in code.blocks[from as usize].term.targets() {
            let (count, last) = &mut comes_from[to as usize];
            (*count, *last) = (*count + 1, from);
        }
    }
    let mut guards: Vec<Guard> = Vec::new();
    let mut found = None;
    let mut at = 0;
    while guards.len() < MOST {
        let expected = guards.last().map_or((0, 0), |guard| (1, guard.block));
        if comes_from[at as usize] != expected {
            break;
        }
        let block = &code.blocks[at as usize];
        let mut next = state.clone();
        if block
            .ins
            .iter()
            .try_for_each(|ins| next.follow(ins))
            .is_none()
        {
            break;
        }
        let (exit, to) = match block.term {
            Term::Jump(to) => (None, to),
            Term::Branch(cond, then, other) => {
                let ways = [(cond, then, other), (cond.not(), other, then)];
                let mut ways = ways.into_iter().filter_map(|(cond, out, on)| {
                    let mut state = next.clone();
                    let blocks = state.leave(code, out)?;
                    let homes = state.homes;
                    let exit = Exit {
                        cond,
                        blocks,
                        homes,
                    };
                    Some((exit, on))
                });
                match ways.next() {
                    Some((exit, on)) => (Some(exit), on),
                    None => break,
                }
            }
            _ => break,
        };
        let is_way_out = exit.is_some();
        guards.push(Guard { block: at, exit });
        state = next;
        at = to;
        if is_way_out {
            found = Some((guards.len(), at, state.clone()));
        }
    }
    let (count, rest, state) = found?;
    guards.truncate(count);
    let inside = |block: u32| guards.iter().any(|guard| guard.block == block);
    if inside(rest) || flags_live_in(code)[rest as usize] {
        return None;
    }
    Some(Early {
        guards,
        rest,
        homes: state.homes,
        copies: state.copies,
    })
}
