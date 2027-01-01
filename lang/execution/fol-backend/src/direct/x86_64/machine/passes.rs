//! Simplifies the values of a routine.

use super::code::{Alu, Arg, Base, Block, Class, Code, Cond, Ins, Mem, Op, Term, Val};
use super::code::{Reach, NO_VAL};
use super::region::{Kind, Regions};
use super::ssa::{loops, prune, rename, Order};
use crate::direct::x86_64::emit::RDI;
use fol_types::tables::{HashMap, HashSet};

/// How a value is made, without its operands in given registers.
#[derive(Clone, Copy)]
struct Made {
    op: Op,
    bits: u16,
    from: u16,
    args: [Arg; 3],
    /// Whether it is a truth value from the memory.
    is_flag: bool,
}

const UNKNOWN: Made = Made {
    op: Op::Nop,
    bits: 0,
    from: 0,
    args: [Arg::None; 3],
    is_flag: false,
};

fn made(ins: &Ins) -> Made {
    Made {
        op: ins.op,
        bits: ins.bits,
        from: ins.from,
        args: ins.args,
        is_flag: ins.kind.is_truth() && ins.op == Op::Zext && matches!(ins.args[0], Arg::Mem(_)),
    }
}

/// The blocks that read flags set before them.
pub fn flags_live_in(code: &Code) -> Vec<bool> {
    let mut wants = vec![false; code.blocks.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for (at, block) in code.blocks.iter().enumerate().rev() {
            if !wants[at] && flags_in(block, &wants, |_, _| {}) {
                wants[at] = true;
                changed = true;
            }
        }
    }
    wants
}

/// Walks a block from its end with whether the flags after each instruction
/// are read, and tells whether it reads the flags set before it.
fn flags_in(block: &Block, wants: &[bool], mut seen: impl FnMut(usize, bool)) -> bool {
    let mut live =
        matches!(block.term, Term::Branch(..)) || block.term.targets().any(|to| wants[to as usize]);
    for (at, ins) in block.ins.iter().enumerate().rev() {
        seen(at, live);
        live = ins.reads_flags() || live && !ins.sets_flags();
    }
    live
}

fn needed_in(block: &Block, wants: &[bool]) -> Vec<bool> {
    let mut needed = vec![false; block.ins.len()];
    flags_in(block, wants, |at, live| needed[at] = live);
    needed
}

/// For each instruction, whether something reads the flags it leaves.
pub fn flags_needed(code: &Code) -> Vec<Vec<bool>> {
    let wants = flags_live_in(code);
    code.blocks
        .iter()
        .map(|block| needed_in(block, &wants))
        .collect()
}

fn low(imm: i64, bits: u16) -> i64 {
    if bits >= 64 {
        imm
    } else {
        imm & ((1i64 << bits) - 1)
    }
}

fn signed(imm: i64, bits: u16) -> i64 {
    let rest = 64 - u32::from(bits.min(64));
    imm << rest >> rest
}

fn is_short(imm: i64) -> bool {
    i32::try_from(imm).is_ok()
}

/// Folds copies, constants and addresses. Tells whether anything changed.
pub fn simplify(code: &mut Code) -> bool {
    let order = Order::new(code);
    let needed = flags_needed(code);
    let mut simplifier = Simplifier {
        same: (0..code.values() as Val).collect(),
        made: vec![UNKNOWN; code.values()],
        changed: false,
    };
    for &block in &order.blocks {
        let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
        for (at, ins) in body.iter_mut().enumerate() {
            simplifier.visit(code, ins, needed[block as usize][at]);
        }
        code.blocks[block as usize].ins = body;
    }
    // The same constant from everywhere.
    for block in &mut code.blocks {
        // Dropped ones still stand between those that stay.
        let last = block.ins.iter().rposition(|ins| ins.is_phi());
        let phis = last.map_or(0, |last| last + 1);
        let mut constants = Vec::new();
        for phi in &mut block.ins[..phis] {
            let mut known: Option<Made> = None;
            let mut fits = phi.fixed.is_some();
            phi.each_use(|val| {
                let made = simplifier
                    .made
                    .get(val as usize)
                    .copied()
                    .unwrap_or(UNKNOWN);
                let is_constant = matches!((made.op, made.args[0]), (Op::Mov, Arg::Imm(_)));
                let same =
                    known.is_none_or(|other| (other.bits, other.args) == (made.bits, made.args));
                fits &= is_constant && same;
                known = Some(made);
            });
            if let (true, Some(made)) = (fits, known) {
                constants.push(Ins::new(Op::Mov, made.bits, phi.def, made.args));
                phi.op = Op::Nop;
                phi.fixed = None;
                simplifier.changed = true;
            }
        }
        block.ins.splice(phis..phis, constants);
    }
    let Simplifier { same, changed, .. } = simplifier;
    for block in &mut code.blocks {
        block.ins.retain(|ins| ins.op != Op::Nop);
        for ins in &mut block.ins {
            ins.each_use_mut(|val| *val = root(&same, *val));
        }
    }
    changed
}

/// Joins sums with the shifts and sums that only they read into one address
/// calculation. Tells whether anything changed.
pub fn join_sums(code: &mut Code) -> bool {
    let needed = flags_needed(code);
    let mut uses = vec![0u32; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| uses[val as usize] += 1);
    }
    let mut parts = Simplifier {
        same: Vec::new(),
        made: vec![UNKNOWN; code.values()],
        changed: false,
    };
    for (block, needed) in code.blocks.iter().zip(&needed) {
        for (ins, needed) in block.ins.iter().zip(needed) {
            let alone = ins.def != NO_VAL && uses[ins.def as usize] == 1;
            if alone && !needed && ins.fixed.is_none() && ins.bits == 64 {
                parts.made[ins.def as usize] = made(ins);
            }
        }
    }
    for (block, needed) in code.blocks.iter_mut().zip(&needed) {
        for (ins, needed) in block.ins.iter_mut().zip(needed) {
            let (Op::Alu(Alu::Add), 64, false, [Arg::Val(one), Arg::Val(two), _]) =
                (ins.op, ins.bits, *needed, ins.args)
            else {
                continue;
            };
            let ways = [(one, two), (two, one)].map(|(base, index)| {
                let mut sum = Mem {
                    base: Base::Val(base),
                    index,
                    scale: 1,
                    disp: 0,
                };
                let mut steps = 0;
                while steps < 8 && parts.fold_address_once(&mut sum) {
                    steps += 1;
                }
                (steps, sum)
            });
            let (steps, sum) = if ways[1].0 > ways[0].0 {
                ways[1]
            } else {
                ways[0]
            };
            if steps > 0 {
                ins.op = Op::Lea;
                ins.args = [Arg::Mem(sum), Arg::None, Arg::None];
                parts.changed = true;
            }
        }
    }
    parts.changed
}

fn root(same: &[Val], mut val: Val) -> Val {
    while val != NO_VAL && same[val as usize] != val {
        val = same[val as usize];
    }
    val
}

/// How far back the bits of a value are looked up.
const STEPS: u32 = 5;

struct Simplifier {
    /// The value that each one equals.
    same: Vec<Val>,
    made: Vec<Made>,
    changed: bool,
}

impl Simplifier {
    fn constant(&self, arg: Arg) -> Option<i64> {
        match arg {
            Arg::Imm(imm) => Some(imm),
            Arg::Val(val) => match self.made[val as usize] {
                Made {
                    op: Op::Mov,
                    args: [Arg::Imm(imm), ..],
                    ..
                } => Some(imm),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether only the lowest `bits` of the value can be set.
    fn fits(&self, val: Val, bits: u16) -> bool {
        let made = self.made[val as usize];
        match made.op {
            Op::Zext => made.from <= bits,
            Op::Mov => match made.args[0] {
                Arg::Imm(imm) => low(imm, bits) == imm,
                Arg::Mem(_) | Arg::Val(_) => made.bits == 32 && bits >= 32,
                _ => false,
            },
            Op::Alu(Alu::And) => {
                made.bits >= 32
                    && matches!(made.args[1], Arg::Imm(imm) if imm >= 0 && low(imm, bits) == imm)
                    || made.bits == 32 && bits >= 32
            }
            Op::Alu(_) | Op::Not | Op::Neg | Op::Shift(_) | Op::Mul | Op::Bit(_) | Op::Sext => {
                made.bits == 32 && bits >= 32
            }
            _ => false,
        }
    }

    /// The bits of a value that can be set, as far as a few steps tell.
    fn ones(&self, val: Val, steps: u32) -> i64 {
        let made = self.made[val as usize];
        let all = low(-1, made.bits.max(32));
        if steps == 0 || made.bits < 32 && !matches!(made.op, Op::Zext | Op::Insert) {
            return if made.bits == 32 { all } else { -1 };
        }
        let of = |arg: Arg| match arg {
            Arg::Imm(imm) => imm,
            Arg::Val(val) => self.ones(val, steps - 1),
            _ => -1,
        };
        match (made.op, made.args) {
            (Op::Zext, _) => low(-1, made.from),
            (Op::Mov, [arg, ..]) => of(arg) & all,
            (Op::Insert, [one, two, _]) if made.bits < 32 && one != Arg::None => {
                of(one) & !low(-1, made.bits) | low(of(two), made.bits)
            }
            (Op::Alu(Alu::And), [one, two, _]) => of(one) & of(two) & all,
            (Op::Alu(Alu::Or | Alu::Xor), [one, two, _]) => (of(one) | of(two)) & all,
            (Op::Shift("shl"), [one, Arg::Imm(by), _]) => of(one).wrapping_shl(by as u32) & all,
            (Op::Shift("shr"), [one, Arg::Imm(by), _]) => {
                (((of(one) & all) as u64) >> (by & 63)) as i64
            }
            (
                Op::Alu(_) | Op::Not | Op::Neg | Op::Shift(_) | Op::Mul | Op::Bit(_) | Op::Sext,
                _,
            ) => all,
            _ => -1,
        }
    }

    /// Leaves out a part of a value of which an operation keeps no bit.
    fn drop_part(&self, val: Val, kept: i64) -> Option<Val> {
        let made = self.made[val as usize];
        let (Op::Alu(Alu::Or), 64, [Arg::Val(one), Arg::Val(two), _]) =
            (made.op, made.bits, made.args)
        else {
            return None;
        };
        if self.ones(two, STEPS) & kept == 0 {
            return Some(one);
        }
        (self.ones(one, STEPS) & kept == 0).then_some(two)
    }

    fn visit(&mut self, code: &Code, ins: &mut Ins, flags: bool) {
        if ins.op == Op::Nop {
            return;
        }
        let same = &self.same;
        ins.each_use_mut(|val| *val = root(same, *val));
        for at in 0..3 {
            if let Arg::Mem(mem) = &mut ins.args[at] {
                self.changed |= self.fold_address(mem);
            }
        }
        if ins.is_phi() {
            self.visit_phi(ins);
            return;
        }
        // Several rules may apply one after the other.
        for _ in 0..4 {
            if !self.fold(code, ins, flags) {
                break;
            }
            self.changed = true;
        }
        if ins.def != NO_VAL && ins.op != Op::Nop {
            self.made[ins.def as usize] = made(ins);
        }
    }

    fn visit_phi(&mut self, ins: &mut Ins) {
        let mut only = NO_VAL;
        let mut mixed = false;
        let def = ins.def;
        ins.each_use(|val| {
            if val != def {
                mixed |= val == NO_VAL || only != NO_VAL && only != val;
                only = val;
            }
        });
        if !mixed && only != NO_VAL {
            self.replace(ins, only);
            self.changed = true;
        }
    }

    fn replace(&mut self, ins: &mut Ins, by: Val) {
        self.same[ins.def as usize] = by;
        ins.op = Op::Nop;
        ins.args = [Arg::None; 3];
        ins.fixed = None;
    }

    fn fold_address(&self, mem: &mut Mem) -> bool {
        let mut changed = false;
        for _ in 0..8 {
            if !self.fold_address_once(mem) {
                break;
            }
            changed = true;
        }
        changed
    }

    fn fold_address_once(&self, mem: &mut Mem) -> bool {
        if mem.index != NO_VAL {
            let made = self.made[mem.index as usize];
            let scale = i64::from(mem.scale);
            match (made.op, made.args) {
                (Op::Mov, [Arg::Imm(imm), ..]) => {
                    let disp = imm.wrapping_mul(scale).wrapping_add(mem.disp);
                    if is_short(disp) {
                        (mem.index, mem.scale, mem.disp) = (NO_VAL, 1, disp);
                        return true;
                    }
                }
                (Op::Shift("shl"), [Arg::Val(val), Arg::Imm(by), _]) if made.bits == 64 => {
                    if (0..=3).contains(&by) && scale << by <= 8 {
                        (mem.index, mem.scale) = (val, mem.scale << by);
                        return true;
                    }
                }
                (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(imm), _]) if made.bits == 64 => {
                    let disp = imm.wrapping_mul(scale).wrapping_add(mem.disp);
                    if is_short(disp) {
                        (mem.index, mem.disp) = (val, disp);
                        return true;
                    }
                }
                _ => {}
            }
        }
        let Base::Val(base) = mem.base else {
            return false;
        };
        let made = self.made[base as usize];
        match (made.op, made.args) {
            (Op::Lea, [Arg::Mem(inner), ..]) => {
                let disp = inner.disp + mem.disp;
                let one_index = inner.index == NO_VAL || mem.index == NO_VAL;
                // An address relative to the code takes no index.
                let fixed = matches!(inner.base, Base::Symbol(_)) && mem.index != NO_VAL;
                if !one_index || fixed || !is_short(disp) {
                    return false;
                }
                if inner.index != NO_VAL {
                    (mem.index, mem.scale) = (inner.index, inner.scale);
                }
                (mem.base, mem.disp) = (inner.base, disp);
                true
            }
            (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Imm(imm), _]) if made.bits == 64 => {
                let disp = mem.disp + imm;
                if !is_short(disp) {
                    return false;
                }
                (mem.base, mem.disp) = (Base::Val(val), disp);
                true
            }
            (Op::Alu(Alu::Add), [Arg::Val(val), Arg::Val(index), _])
                if made.bits == 64 && mem.index == NO_VAL =>
            {
                (mem.base, mem.index, mem.scale) = (Base::Val(val), index, 1);
                true
            }
            _ => false,
        }
    }

    /// Applies one rule to the instruction, if there is one.
    fn fold(&mut self, code: &Code, ins: &mut Ins, flags: bool) -> bool {
        let [first, second, third] = ins.args;
        let bits = ins.bits;
        let gpr = |arg: Arg| matches!(arg, Arg::Val(val) if code.class(val) == Class::Gpr);
        match ins.op {
            Op::Mov => {
                let Arg::Val(val) = first else {
                    return false;
                };
                let whole = match code.class(val) {
                    Class::Gpr => bits == 64 || self.fits(val, 32),
                    Class::Xmm => true,
                };
                if whole && code.class(val) == code.class(ins.def) {
                    self.replace(ins, val);
                    return true;
                }
                if let Some(imm) = self.constant(first) {
                    ins.args[0] = Arg::Imm(low(imm, bits));
                    ins.bits = 64;
                    return true;
                }
                false
            }
            Op::Insert if first == Arg::None => match second {
                Arg::Val(val) if gpr(second) => {
                    self.replace(ins, val);
                    true
                }
                Arg::Imm(imm) => {
                    *ins = Ins::new(
                        Op::Mov,
                        64,
                        ins.def,
                        [Arg::Imm(low(imm, bits)), Arg::None, Arg::None],
                    );
                    true
                }
                Arg::Mem(_) => {
                    *ins = Ins {
                        from: bits,
                        ..Ins::new(Op::Zext, 32, ins.def, [second, Arg::None, Arg::None])
                    };
                    true
                }
                _ => false,
            },
            Op::Zext | Op::Sext => self.fold_extension(ins),
            Op::Lea => match first {
                Arg::Mem(Mem {
                    base: Base::Val(val),
                    index: NO_VAL,
                    disp: 0,
                    ..
                }) => {
                    self.replace(ins, val);
                    true
                }
                _ => false,
            },
            Op::Store | Op::AluMem(_) => self.shorten(ins, 1),
            Op::Cmp | Op::Test => self.shorten(ins, 1),
            Op::Alu(kind) => {
                if let (Some(one), Some(two), false) =
                    (self.constant(first), self.constant(second), flags)
                {
                    let result = match kind {
                        Alu::Add => one.wrapping_add(two),
                        Alu::Sub => one.wrapping_sub(two),
                        Alu::And => one & two,
                        Alu::Or => one | two,
                        Alu::Xor => one ^ two,
                        Alu::Adc | Alu::Sbb => return false,
                    };
                    // The bits above a short operation stay as they were.
                    let rest = match bits {
                        32 | 64 => 0,
                        _ if (0..1 << 31).contains(&one) => one & !low(-1, bits),
                        _ => return false,
                    };
                    *ins = constant(ins.def, low(result, bits) | rest);
                    return true;
                }
                let swaps = matches!(kind, Alu::Add | Alu::And | Alu::Or | Alu::Xor);
                if let (Alu::And, Some(mask @ (0xff | 0xffff | 0xffff_ffff)), false) =
                    (kind, self.constant(second), flags || bits < 32)
                {
                    if gpr(first) && bits as u32 >= mask.count_ones() {
                        *ins = Ins {
                            from: mask.count_ones() as u16,
                            ..Ins::new(Op::Zext, 32, ins.def, [first, Arg::None, Arg::None])
                        };
                        return true;
                    }
                }
                // What is left of a number without its high part is its low part.
                if let (Alu::Sub, Arg::Val(whole), false) = (kind, second, flags || bits != 64) {
                    if let Made {
                        op: Op::Alu(Alu::And),
                        bits: 64,
                        args: [from, Arg::Imm(mask), _],
                        ..
                    } = self.made[whole as usize]
                    {
                        if from == first {
                            ins.op = Op::Alu(Alu::And);
                            ins.args[1] = Arg::Imm(!mask);
                            return true;
                        }
                    }
                }
                if let (Alu::And, Some(mask), Arg::Val(val), 64, false) =
                    (kind, self.constant(second), first, bits, flags)
                {
                    let ones = self.ones(val, STEPS);
                    if ones & !mask == 0 {
                        self.replace(ins, val);
                        return true;
                    }
                    if ones & mask == 0 {
                        *ins = constant(ins.def, 0);
                        return true;
                    }
                    if let Some(rest) = self.drop_part(val, mask) {
                        ins.args[0] = Arg::Val(rest);
                        return true;
                    }
                }
                if swaps && self.constant(first).is_some() && gpr(second) && bits >= 32 {
                    ins.args = [second, first, Arg::None];
                    return true;
                }
                if self.shorten(ins, 1) {
                    return true;
                }
                let nothing = match (kind, second) {
                    (Alu::Add | Alu::Sub | Alu::Or | Alu::Xor, Arg::Imm(0)) => true,
                    (Alu::And, Arg::Imm(imm)) => signed(imm, bits) == -1,
                    (Alu::And | Alu::Or, same) => same == first,
                    _ => false,
                };
                match first {
                    Arg::Val(val) if nothing && !flags && (bits == 64 || self.fits(val, 32)) => {
                        self.replace(ins, val);
                        true
                    }
                    _ => false,
                }
            }
            Op::Mul => {
                if third != Arg::None {
                    return false;
                }
                if let (Some(one), Some(two), false) =
                    (self.constant(first), self.constant(second), flags)
                {
                    *ins = constant(ins.def, low(one.wrapping_mul(two), bits));
                    return true;
                }
                if self.constant(first).is_some() && gpr(second) {
                    ins.args = [second, first, Arg::None];
                    return true;
                }
                if let (Arg::Val(val), Arg::Imm(imm), false) = (first, second, flags) {
                    if imm == 1 && (bits == 64 || self.fits(val, 32)) {
                        self.replace(ins, val);
                        return true;
                    }
                    if imm > 1 && imm.count_ones() == 1 {
                        ins.op = Op::Shift("shl");
                        ins.args[1] = Arg::Imm(i64::from(imm.trailing_zeros()));
                        return true;
                    }
                }
                self.shorten(ins, 1)
            }
            Op::Shift(kind) => {
                if let (Arg::Val(_), Some(by)) = (second, self.constant(second)) {
                    ins.args[1] = Arg::Imm(by & if bits == 64 { 63 } else { 31 });
                    return true;
                }
                let Arg::Imm(by) = second else {
                    return false;
                };
                if flags || bits < 32 {
                    return false;
                }
                if let Some(one) = self.constant(first) {
                    let result = match kind {
                        "shl" => low(one, bits).wrapping_shl(by as u32),
                        "shr" => ((low(one, bits) as u64) >> by) as i64,
                        "sar" => signed(one, bits) >> by,
                        _ => return false,
                    };
                    *ins = constant(ins.def, low(result, bits));
                    return true;
                }
                let Arg::Val(val) = first else {
                    return false;
                };
                if by == 0 && (bits == 64 || self.fits(val, 32)) {
                    self.replace(ins, val);
                    return true;
                }
                if kind != "shr" || bits != 64 || !(1..64).contains(&by) {
                    return false;
                }
                if let Some(rest) = self.drop_part(val, -1 << by) {
                    ins.args[0] = Arg::Val(rest);
                    return true;
                }
                // Up and down again by the same number of places.
                match self.made[val as usize] {
                    Made {
                        op: Op::Shift("shl"),
                        bits: 64,
                        args: [Arg::Val(inner), Arg::Imm(up), _],
                        ..
                    } if up == by && self.ones(inner, STEPS) as u64 >> (64 - by) == 0 => {
                        self.replace(ins, inner);
                        true
                    }
                    _ => false,
                }
            }
            Op::Call => match first {
                Arg::Val(val) => match self.made[val as usize] {
                    Made {
                        op: Op::Lea,
                        args:
                            [Arg::Mem(Mem {
                                base: Base::Symbol(id),
                                index: NO_VAL,
                                disp: 0,
                                ..
                            }), ..],
                        ..
                    } => {
                        ins.args[0] = Arg::Symbol(id);
                        true
                    }
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    /// Puts a constant into the instruction if it is short enough.
    fn shorten(&self, ins: &mut Ins, at: usize) -> bool {
        let Arg::Val(_) = ins.args[at] else {
            return false;
        };
        let Some(imm) = self.constant(ins.args[at]) else {
            return false;
        };
        let imm = signed(imm, ins.bits);
        if !is_short(imm) || ins.op == Op::Mul && ins.bits < 32 {
            return false;
        }
        ins.args[at] = Arg::Imm(imm);
        true
    }

    fn fold_extension(&mut self, ins: &mut Ins) -> bool {
        let Arg::Val(val) = ins.args[0] else {
            return false;
        };
        let zero = ins.op == Op::Zext;
        if let Some(imm) = self.constant(ins.args[0]) {
            let imm = if zero {
                low(imm, ins.from)
            } else {
                signed(imm, ins.from)
            };
            *ins = constant(ins.def, low(imm, ins.bits));
            return true;
        }
        if let (true, Some(rest)) = (zero, self.drop_part(val, low(-1, ins.from))) {
            ins.args[0] = Arg::Val(rest);
            return true;
        }
        let made = self.made[val as usize];
        let extended = made.op == Op::Sext && made.bits == 64 && made.from <= ins.from;
        if match zero {
            true => self.fits(val, ins.from),
            false => self.fits(val, ins.from - 1) || extended && ins.bits == 64,
        } {
            self.replace(ins, val);
            return true;
        }
        match (made.op, made.args) {
            (Op::Insert, [_, inner @ (Arg::Val(_) | Arg::Imm(_)), _]) if made.bits >= ins.from => {
                ins.args[0] = match inner {
                    Arg::Imm(imm) => {
                        let imm = if zero {
                            low(imm, ins.from)
                        } else {
                            signed(imm, ins.from)
                        };
                        *ins = constant(ins.def, low(imm, ins.bits));
                        return true;
                    }
                    other => other,
                };
                true
            }
            (Op::Zext, [inner @ Arg::Val(_), ..]) if made.from >= ins.from => {
                ins.args[0] = inner;
                true
            }
            _ => false,
        }
    }
}

fn constant(def: Val, imm: i64) -> Ins {
    Ins::new(Op::Mov, 64, def, [Arg::Imm(imm), Arg::None, Arg::None])
}

/// Finds how many of the lowest bits of each value matter, and forgets the
/// parts of partly replaced values that do not.
pub fn narrow(code: &mut Code) -> bool {
    let mut wide = vec![0u16; code.values()];
    let needed = flags_needed(code);
    let mut changed = true;
    while changed {
        changed = false;
        let all = code.blocks.iter().zip(&needed).rev();
        for (ins, &flags) in all.flat_map(|(block, flags)| block.ins.iter().zip(flags).rev()) {
            let result = match ins.op {
                // The operands of these matter as far as the result does.
                Op::Phi | Op::Mov | Op::Insert => wide[ins.def as usize],
                Op::Alu(Alu::And | Alu::Or | Alu::Xor | Alu::Add | Alu::Sub) | Op::Mul
                    if ins.bits >= 32 && !flags =>
                {
                    wide[ins.def as usize].max(1)
                }
                _ => 64,
            };
            let mut want = |val: Val, bits: u16| {
                if val != NO_VAL && wide[val as usize] < bits {
                    wide[val as usize] = bits;
                    changed = true;
                }
            };
            for (at, arg) in ins.args.iter().enumerate() {
                match arg {
                    Arg::Val(val) if ins.op == Op::Insert && at == 0 => {
                        if result > ins.bits {
                            want(*val, result);
                        }
                    }
                    Arg::Val(val) => want(*val, ins.use_bits(at).min(result)),
                    Arg::Mem(mem) => {
                        if let Base::Val(val) = mem.base {
                            want(val, 64);
                        }
                        want(mem.index, 64);
                    }
                    _ => {}
                }
            }
            if let Some(fixed) = &ins.fixed {
                let bits = if ins.is_phi() { result } else { 64 };
                fixed.uses.iter().for_each(|&(_, val)| want(val, bits));
            }
        }
    }
    let mut any = false;
    let mut cut = vec![false; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Zext, 32, Arg::Val(val)) = (ins.op, ins.from, ins.args[0]) {
            cut[val as usize] = wide[val as usize] <= 32;
        }
    }
    let all = code.blocks.iter_mut().zip(&needed);
    for (ins, &flags) in all.flat_map(|(block, flags)| block.ins.iter_mut().zip(flags)) {
        let is_whole = matches!(
            ins.op,
            Op::Alu(Alu::And | Alu::Or | Alu::Xor | Alu::Add | Alu::Sub) | Op::Mul
        );
        // Arithmetic that is cut to 32 bits right after needs no more of them.
        if is_whole && ins.bits == 64 && !flags && ins.def != NO_VAL && cut[ins.def as usize] {
            let loads = ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
            if !loads && ins.fixed.is_none() {
                ins.bits = 32;
                for arg in &mut ins.args {
                    if let Arg::Imm(imm) = arg {
                        *imm = signed(*imm, 32);
                    }
                }
                any = true;
            }
        }
        let bits = if matches!(ins.op, Op::Set(_)) {
            8
        } else {
            ins.bits
        };
        if matches!(ins.op, Op::Insert | Op::Set(_))
            && ins.args[0] != Arg::None
            && wide[ins.def as usize] <= bits
        {
            ins.args[0] = Arg::None;
            any = true;
        }
        if let (Op::Zext, Arg::Val(val)) = (ins.op, ins.args[0]) {
            if wide[ins.def as usize] <= ins.from {
                *ins = Ins::copy(ins.def, val);
                any = true;
            }
        }
    }
    any
}

/// Removes what has no use.
pub fn sweep(code: &mut Code) {
    let needed = flags_needed(code);
    let escaped = escaped(code);
    let mut read = vec![false; code.objects.len()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        for arg in &ins.args {
            if let Arg::Mem(mem) = arg {
                if let Base::Object(object) = mem.base {
                    read[object as usize] |= ins.op != Op::Store;
                }
            }
        }
    }
    let useless = |ins: &Ins| match (ins.op, ins.args[0]) {
        (Op::Store, Arg::Mem(mem)) => match mem.base {
            Base::Object(object) => {
                let known = &code.objects[object as usize];
                !escaped[object as usize]
                    && !read[object as usize]
                    && known.pinned.is_none()
                    && !known.incoming
            }
            _ => false,
        },
        _ => false,
    };
    let mut place = vec![(0u32, 0u32); code.values()];
    let mut live: Vec<Vec<bool>> = Vec::with_capacity(code.blocks.len());
    let mut open: Vec<(u32, u32)> = Vec::new();
    for (at, block) in code.blocks.iter().enumerate() {
        let mut keep = vec![false; block.ins.len()];
        for (index, ins) in block.ins.iter().enumerate() {
            ins.each_def(|val| place[val as usize] = (at as u32, index as u32));
            keep[index] = ins.has_effect() && !useless(ins)
                || ins.sets_flags() && needed[at][index]
                || matches!(ins.op, Op::AluMem(_));
            if keep[index] {
                open.push((at as u32, index as u32));
            }
        }
        live.push(keep);
    }
    while let Some((block, index)) = open.pop() {
        code.blocks[block as usize].ins[index as usize].each_use(|val| {
            if val == NO_VAL {
                return;
            }
            let (from, at) = place[val as usize];
            if !std::mem::replace(&mut live[from as usize][at as usize], true) {
                open.push((from, at));
            }
        });
    }
    for (block, keep) in code.blocks.iter_mut().zip(live) {
        let mut keep = keep.into_iter();
        block.ins.retain(|_| keep.next().unwrap_or(true));
    }
}

/// The pieces of the frame whose address gets away.
pub fn escaped(code: &Code) -> Vec<bool> {
    let mut away: Vec<bool> = code.objects.iter().map(|object| object.incoming).collect();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Lea, Arg::Mem(mem)) = (ins.op, ins.args[0]) {
            if let Base::Object(object) = mem.base {
                away[object as usize] = true;
            }
        }
    }
    away
}

/// A part of the frame that is always used as one value.
#[derive(Clone, Copy)]
struct Piece {
    object: u32,
    start: i64,
    bits: u16,
    whole: bool,
    vector: u32,
    general: u32,
    /// Whether some reads want only bits in the middle.
    shifted: bool,
    /// How often it is read whole, and how often a part is replaced.
    reads: u32,
    patches: u32,
    var: Val,
}

/// Whether the memory operand of the instruction is a vector register's.
pub fn is_vector_access(code: &Code, ins: &Ins) -> bool {
    let xmm = |val: Val| val != NO_VAL && code.class(val) == Class::Xmm;
    match ins.op {
        Op::Store => matches!(ins.args[1], Arg::Val(val) if xmm(val)),
        Op::Mov => xmm(ins.def),
        Op::FAlu(_) | Op::FCmp(_) => true,
        Op::Convert(name) => !matches!(name, "cvtsi2ss" | "cvtsi2sd" | "movd" | "movq"),
        _ => false,
    }
}

/// Turns the parts of the frame that only this code can see into values.
pub fn promote(code: &mut Code) -> Result<bool, String> {
    let escaped = escaped(code);
    let mut indexed = vec![false; code.objects.len()];
    let mut accesses: Vec<(u32, i64, u16, bool, u32, bool)> = Vec::new();
    // The reads that a shift can come before.
    let mut calm: HashSet<(u32, i64)> = HashSet::default();
    let mut busy: HashSet<(u32, i64)> = HashSet::default();
    let wants = flags_live_in(code);
    let mut changed_in_place: HashSet<(u32, i64)> = HashSet::default();
    for block in &code.blocks {
        let weight = 1 << (3 * block.depth.min(6));
        let mut waiting = matches!(block.term, Term::Branch(..))
            || block.term.targets().any(|to| wants[to as usize]);
        for ins in block.ins.iter().rev() {
            waiting = waiting && !ins.sets_flags() || ins.reads_flags();
            for arg in &ins.args {
                let Arg::Mem(mem) = arg else { continue };
                let Base::Object(object) = mem.base else {
                    continue;
                };
                indexed[object as usize] |= mem.index != NO_VAL;
                let vector = is_vector_access(code, ins);
                let writes = matches!(ins.op, Op::Store | Op::AluMem(_));
                accesses.push((object, mem.disp, ins.memory_bits(), vector, weight, writes));
                let changes = matches!(ins.op, Op::AluMem(_));
                let list = if waiting || changes || vector {
                    &mut busy
                } else {
                    &mut calm
                };
                list.insert((object, mem.disp));
                if changes {
                    changed_in_place.insert((object, mem.disp));
                }
            }
        }
    }
    let known = |object: u32| {
        let at = object as usize;
        !escaped[at] && !indexed[at] && code.objects[at].pinned.is_none()
    };
    accesses.retain(|access| known(access.0));
    accesses.sort_unstable_by_key(|&(object, start, bits, ..)| {
        (object, start, std::cmp::Reverse(bits))
    });
    let mut pieces: Vec<Piece> = Vec::new();
    for &(object, start, bits, vector, weight, writes) in &accesses {
        let (one, two) = if vector { (weight, 0) } else { (0, weight) };
        match pieces.last_mut() {
            Some(last)
                if last.object == object && start < last.start + i64::from(last.bits / 8) =>
            {
                let end = (start - last.start) * 8 + i64::from(bits);
                let inside = end <= i64::from(last.bits)
                    && !busy.contains(&(object, start))
                    && calm.contains(&(object, start));
                last.shifted |= start != last.start;
                let within = start != last.start && inside
                    || start == last.start
                        && (bits == last.bits || !(vector || writes && bits == 32) || inside);
                if writes && (start != last.start || bits == 32 && last.bits > 32) {
                    last.patches = last.patches.saturating_add(two);
                } else if !writes && end == i64::from(last.bits) && start == last.start {
                    last.reads = last.reads.saturating_add(two);
                }
                last.whole &= within && (bits == last.bits || last.vector == 0);
                last.vector = last.vector.saturating_add(one);
                last.general = last.general.saturating_add(two);
                last.bits = last.bits.max(end as u16);
            }
            _ => pieces.push(Piece {
                object,
                start,
                bits,
                whole: true,
                vector: one,
                general: two,
                shifted: false,
                reads: if writes { 0 } else { two },
                patches: 0,
                var: NO_VAL,
            }),
        }
    }
    // Narrow uses of a piece that turned out to be a vector.
    const MOST_PATCHES: u32 = 8;
    pieces.retain(|piece| {
        piece.whole
            && piece.patches <= piece.reads.saturating_mul(MOST_PATCHES)
            && (piece.bits <= 64 || piece.general == 0)
            && !(piece.vector > 0 && (piece.bits < 32 || piece.shifted))
    });
    if pieces.is_empty() {
        return Ok(false);
    }
    let mixed_narrow: Vec<bool> = pieces
        .iter()
        .map(|piece| {
            let from = accesses.partition_point(|a| (a.0, a.1) < (piece.object, piece.start));
            let here = accesses[from..]
                .iter()
                .take_while(|a| (a.0, a.1) == (piece.object, piece.start));
            piece.vector > 0
                && (here.clone().any(|a| a.2 != piece.bits)
                    || changed_in_place.contains(&(piece.object, piece.start)))
        })
        .collect();
    let mut keep = mixed_narrow.iter();
    pieces.retain(|_| !*keep.next().unwrap_or(&false));
    let mut start = Vec::new();
    for piece in &mut pieces {
        let class = super::ssa::class_for(piece.vector > piece.general);
        piece.var = code.fresh(class);
        start.push(match class {
            Class::Gpr => constant(piece.var, 0),
            Class::Xmm => Ins::new(Op::FZero, 128, piece.var, [Arg::None; 3]),
        });
    }
    let find = |mem: &Mem| {
        let Base::Object(object) = mem.base else {
            return None;
        };
        let after =
            pieces.partition_point(|piece| (piece.object, piece.start) <= (object, mem.disp));
        let piece = pieces[..after].last()?;
        let holds = piece.object == object && mem.disp < piece.start + i64::from(piece.bits / 8);
        holds.then_some(*piece)
    };
    for at in 0..code.blocks.len() {
        let body = std::mem::take(&mut code.blocks[at].ins);
        let mut out = Vec::with_capacity(body.len() + 8);
        let mut start = if at == 0 {
            std::mem::take(&mut start)
        } else {
            Vec::new()
        };
        for ins in body {
            let entry = ins.op == Op::Entry;
            use_piece(code, ins, &find, &mut out);
            if entry {
                out.append(&mut start);
            }
        }
        code.blocks[at].ins = out;
    }
    let vars: Vec<Val> = pieces.iter().map(|piece| piece.var).collect();
    rename(code, &vars)?;
    Ok(true)
}

/// Sets `bits` bits of a variable from the one at `from` on.
fn replace_part(code: &mut Code, var: Val, value: Arg, from: i64, bits: u16, out: &mut Vec<Ins>) {
    let mask = !(low(-1, bits) << from);
    let (rest, kept) = (code.fresh(Class::Gpr), code.fresh(Class::Gpr));
    out.push(constant(rest, mask));
    let args = [Arg::Val(var), Arg::Val(rest), Arg::None];
    out.push(Ins::new(Op::Alu(Alu::And), 64, kept, args));
    let part = code.fresh(Class::Gpr);
    if let Arg::Imm(imm) = value {
        out.push(constant(part, low(imm, bits) << from));
    } else {
        let low_part = code.fresh(Class::Gpr);
        out.push(Ins {
            from: bits,
            ..Ins::new(Op::Zext, 32, low_part, [value, Arg::None, Arg::None])
        });
        let args = [Arg::Val(low_part), Arg::Imm(from), Arg::None];
        out.push(Ins::new(Op::Shift("shl"), 64, part, args));
    }
    let args = [Arg::Val(kept), Arg::Val(part), Arg::None];
    out.push(Ins::new(Op::Alu(Alu::Or), 64, var, args));
}

/// Rewrites one access to a piece of the frame that became a variable.
fn use_piece(
    code: &mut Code,
    mut ins: Ins,
    find: &dyn Fn(&Mem) -> Option<Piece>,
    out: &mut Vec<Ins>,
) {
    let Some((at, piece, start)) = (0..3).find_map(|at| match &ins.args[at] {
        Arg::Mem(mem) => find(mem).map(|piece| (at, piece, mem.disp - piece.start)),
        _ => None,
    }) else {
        out.push(ins);
        return;
    };
    let var = piece.var;
    let class = code.class(var);
    let cross = if piece.bits == 32 { "movd" } else { "movq" };
    let bits = ins.bits;
    match ins.op {
        Op::Store => {
            let value = ins.args[1];
            let from = match value {
                Arg::Val(val) => code.class(val),
                _ => Class::Gpr,
            };
            let made = match (class, from, value) {
                (Class::Xmm, Class::Gpr, Arg::Imm(0)) => {
                    Ins::new(Op::FZero, 128, var, [Arg::None; 3])
                }
                (Class::Xmm, Class::Gpr, value) => {
                    let value = match value {
                        Arg::Imm(imm) => {
                            let fresh = code.fresh(Class::Gpr);
                            out.push(constant(fresh, low(imm, bits)));
                            Arg::Val(fresh)
                        }
                        other => other,
                    };
                    Ins::new(Op::Convert(cross), bits, var, [value, Arg::None, Arg::None])
                }
                (Class::Gpr, Class::Xmm, value) => {
                    Ins::new(Op::Convert(cross), bits, var, [value, Arg::None, Arg::None])
                }
                (Class::Gpr, _, Arg::Imm(imm)) if bits == piece.bits => {
                    constant(var, low(imm, bits))
                }
                (Class::Gpr, _, value) if start > 0 || bits == 32 && piece.bits > 32 => {
                    replace_part(code, var, value, start * 8, bits, out);
                    return;
                }
                (Class::Gpr, _, value) if bits < piece.bits => {
                    Ins::new(Op::Insert, bits, var, [Arg::Val(var), value, Arg::None])
                }
                (_, _, value) => Ins::new(
                    Op::Mov,
                    if class == Class::Xmm { 128 } else { 64 },
                    var,
                    [value, Arg::None, Arg::None],
                ),
            };
            out.push(made);
        }
        Op::AluMem(kind) => {
            ins.op = Op::Alu(kind);
            ins.args[0] = Arg::Val(var);
            ins.def = var;
            out.push(ins);
        }
        _ => {
            let wanted = if is_vector_access(code, &ins) {
                Class::Xmm
            } else {
                Class::Gpr
            };
            let mut value = var;
            if start > 0 {
                value = code.fresh(class);
                let args = [Arg::Val(var), Arg::Imm(start * 8), Arg::None];
                out.push(Ins::new(Op::Shift("shr"), 64, value, args));
            }
            if wanted != class {
                value = code.fresh(wanted);
                out.push(Ins::new(
                    Op::Convert(cross),
                    piece.bits,
                    value,
                    [Arg::Val(var), Arg::None, Arg::None],
                ));
            }
            ins.args[at] = Arg::Val(value);
            if ins.op == Op::Mov && wanted == Class::Xmm {
                ins.bits = 128;
            }
            out.push(ins);
        }
    }
}

/// What is known about where addresses lead.
pub struct Places {
    /// The pieces of the frame that addresses from elsewhere can lead to.
    kept: Vec<bool>,
    /// For each value the piece of the frame that its address lies in, if any.
    /// `MIXED` stands for one of several, all of which are kept.
    points: Vec<Val>,
    /// For each value the lent parameter it comes from, if it comes from one.
    /// `MIXED` may come from any.
    from: Vec<Val>,
    reached: Vec<(Val, Reach)>,
    regions: Regions,
}

const MIXED: Val = NO_VAL - 1;

fn join(one: Val, two: Val) -> Val {
    match (one, two) {
        (one, NO_VAL) => one,
        (NO_VAL, two) => two,
        (one, two) if one == two => one,
        _ => MIXED,
    }
}

impl Places {
    pub fn new(code: &Code) -> Self {
        let mut from = vec![NO_VAL; code.values()];
        let entry = code.blocks[0].ins.iter().find(|ins| ins.op == Op::Entry);
        let mut lent = Vec::new();
        for &(reg, val) in entry
            .iter()
            .flat_map(|ins| &ins.fixed)
            .flat_map(|f| &f.defs)
        {
            if reg < 16 && code.lent >> reg & 1 != 0 {
                from[val as usize] = val;
                lent.push(val);
            }
            // The result may lie in what a parameter leads to.
            if code.returns_into && reg == u16::from(RDI) {
                from[val as usize] = MIXED;
            }
        }
        let (points, kept) = Self::pieces(code);
        let slots = Slots::new(code, &points, &kept);
        while !lent.is_empty() && Self::follow(code, &slots, &points, &mut from) {}
        let places = Self {
            kept,
            points,
            from,
            reached: code.reached(),
            regions: Regions::new(code),
        };
        places.without_leaks(code, &slots, &lent)
    }

    /// Follows the addresses of the pieces of the frame.
    fn pieces(code: &Code) -> (Vec<Val>, Vec<bool>) {
        let mut points = vec![NO_VAL; code.values()];
        let mut kept: Vec<bool> = code
            .objects
            .iter()
            .map(|object| object.incoming || object.pinned.is_some())
            .collect();
        let is_piece = |ins: &Ins| {
            let start =
                |arg: &Arg| matches!(arg, Arg::Mem(mem) if matches!(mem.base, Base::Object(_)));
            ins.op == Op::Lea && start(&ins.args[0])
        };
        if !code
            .blocks
            .iter()
            .flat_map(|block| &block.ins)
            .any(is_piece)
        {
            return (points, kept);
        }
        let mut keep = |piece: Val| {
            if piece < MIXED {
                kept[piece as usize] = true;
            }
        };
        let mut changed = true;
        while changed {
            changed = false;
            for ins in code.blocks.iter().flat_map(|block| &block.ins) {
                let loads =
                    ins.op != Op::Lea && ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
                if written(ins).is_some() || matches!(ins.op, Op::Call | Op::Entry) {
                    continue;
                }
                let mut source = NO_VAL;
                let mut add = |piece: Val| {
                    let new = join(source, piece);
                    if new == MIXED {
                        keep(source);
                        keep(piece);
                    }
                    source = new;
                };
                if let (Op::Lea, Arg::Mem(mem)) = (ins.op, ins.args[0]) {
                    if let Base::Object(object) = mem.base {
                        add(object);
                    }
                }
                let see = |val: Val| {
                    if val != NO_VAL {
                        add(points[val as usize]);
                    }
                };
                if loads {
                    ins.each_operand(see);
                } else {
                    ins.each_use(see);
                }
                ins.each_def(|val| {
                    let old = points[val as usize];
                    let new = join(old, source);
                    if new == MIXED {
                        keep(old);
                        keep(source);
                    }
                    changed |= new != old;
                    points[val as usize] = new;
                });
            }
        }
        for ins in code.blocks.iter().flat_map(|block| &block.ins) {
            let forgets = ins.fixed.as_ref().is_some_and(|fixed| fixed.forgets);
            match (ins.op, ins.args[1]) {
                (Op::Call, _) if forgets => {}
                (Op::Call | Op::Return, _) => ins.each_use(|val| {
                    if val != NO_VAL {
                        keep(points[val as usize]);
                    }
                }),
                (Op::Store | Op::AluMem(_), Arg::Val(val)) => keep(points[val as usize]),
                _ => {}
            }
        }
        (points, kept)
    }

    /// Whether an address from a value can lie in the piece of the frame.
    fn reaches(&self, val: Val, object: u32) -> bool {
        self.kept[object as usize] || self.points[val as usize] == object
    }

    /// Whether a place found through an address can lie in the piece of the frame.
    fn leads_to(&self, mem: &Mem, object: u32) -> bool {
        self.kept[object as usize] || mem.values().any(|val| self.reaches(val, object))
    }

    /// The lent parameter that the address of a place comes from.
    fn origin(&self, mem: &Mem) -> Val {
        mem.values()
            .fold(NO_VAL, |known, val| join(known, self.from[val as usize]))
    }

    /// Whether nothing changes the memory while the routine runs.
    fn is_steady(&self, mem: &Mem) -> bool {
        reach(&self.reached, mem).is_some_and(|reach| reach.steady)
    }

    /// Whether the memory can be read at any time.
    pub fn is_readable(&self, mem: &Mem) -> bool {
        is_readable(&self.reached, mem)
    }

    /// Whether calls that get the given values leave the memory as it is.
    fn survives(&self, code: &Code, given: &[Val], mem: &Mem) -> bool {
        match mem.base {
            Base::Object(object) => {
                !self.kept[object as usize] && !given.iter().any(|&val| self.reaches(val, object))
            }
            Base::Symbol(id) => {
                code.symbols[id as usize].starts_with(super::super::constants::PREFIX)
            }
            _ => self.is_steady(mem),
        }
    }

    /// Whether a call that only moves the elements of a vector leaves the memory
    /// as it is.
    pub fn is_spared(&self, call: &Ins, (mem, bits): (&Mem, u16)) -> bool {
        const HEAD_BITS: u16 = 192;
        self.regions.moved(call).is_some_and(|(head, shape)| {
            self.regions.is_beside(mem, shape) || !may_alias(self, (&head, HEAD_BITS), (mem, bits))
        })
    }

    /// Whether one call leaves the memory as it is.
    pub fn outlives(&self, code: &Code, call: &Ins, given: &[Val], mem: &Mem) -> bool {
        if !matches!(mem.base, Base::Val(_)) {
            return self.survives(code, given, mem);
        }
        if self.is_steady(mem) {
            return true;
        }
        let lent = self.origin(mem);
        let forgets = call.fixed.as_ref().is_some_and(|fixed| fixed.forgets);
        forgets
            && lent < MIXED
            && given.iter().all(|&val| {
                let from = self.from[val as usize];
                from != lent && from != MIXED
            })
    }

    /// Follows the parameters through everything but calls and the memory that
    /// others can see.
    fn follow(code: &Code, slots: &Slots, points: &[Val], from: &mut [Val]) -> bool {
        let mut changed = false;
        for ins in code.blocks.iter().flat_map(|block| &block.ins) {
            if matches!(ins.op, Op::Call | Op::Entry) {
                continue;
            }
            let memory = ins.args.iter().find_map(|arg| match arg {
                Arg::Mem(mem) if ins.op != Op::Lea => Some(mem),
                _ => None,
            });
            if let Some(mem) = memory {
                let mut source = slots.source(points, from, mem, ins.memory_bits());
                ins.each_operand(|val| {
                    if val != NO_VAL {
                        source = join(source, from[val as usize]);
                    }
                });
                ins.each_def(|val| {
                    let new = join(from[val as usize], source);
                    changed |= new != from[val as usize];
                    from[val as usize] = new;
                });
                continue;
            }
            let mut source = NO_VAL;
            ins.each_use(|val| {
                let known = if val < MIXED {
                    from[val as usize]
                } else {
                    NO_VAL
                };
                source = join(source, known);
            });
            ins.each_def(|val| {
                let new = join(from[val as usize], source);
                changed |= new != from[val as usize];
                from[val as usize] = new;
            });
        }
        changed
    }

    /// Forgets the parameters whose address is stored, passed on or mixed
    /// with others.
    fn without_leaks(mut self, code: &Code, slots: &Slots, lent: &[Val]) -> Self {
        let mut leaked = Vec::new();
        for ins in code.blocks.iter().flat_map(|block| &block.ins) {
            match ins.op {
                Op::Call if ins.fixed.as_ref().is_some_and(|fixed| fixed.forgets) => {}
                Op::Call => ins.each_use(|val| leaked.push(self.from[val as usize])),
                Op::Store | Op::AluMem(_) => {
                    let private = matches!(ins.args[0], Arg::Mem(Mem { base: Base::Object(object), .. })
                        if slots.stores[object as usize].is_some());
                    if let (Arg::Val(val), false) = (ins.args[1], private) {
                        leaked.push(self.from[val as usize]);
                    }
                }
                Op::Phi | Op::Cmov(_) => {
                    let mut all_known = !ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
                    ins.each_use(|val| {
                        all_known &= val < MIXED && self.from[val as usize] != NO_VAL;
                    });
                    if !all_known {
                        ins.each_def(|val| leaked.push(self.from[val as usize]));
                    }
                }
                _ => {}
            }
        }
        if leaked.contains(&MIXED) {
            leaked.extend(lent);
        }
        for from in &mut self.from {
            if *from < MIXED && leaked.contains(from) {
                *from = MIXED;
            }
        }
        self
    }

    /// Whether an instruction reads or writes the given memory.
    pub fn touches(&self, ins: &Ins, mem: &Mem, bits: u16) -> bool {
        if ins.op == Op::Call {
            return true;
        }
        let reached = |arg: &Arg| match arg {
            Arg::Mem(place) if ins.op != Op::Lea => {
                may_alias(self, (place, ins.memory_bits()), (mem, bits))
            }
            _ => false,
        };
        ins.args.iter().any(reached)
    }

    /// Whether the addresses come from different lent parameters, or one from
    /// such a parameter and one from elsewhere.
    fn are_apart(&self, one: &Mem, two: &Mem) -> bool {
        let (one, two) = (self.origin(one), self.origin(two));
        one != two && one != MIXED && two != MIXED
    }
}

/// The pieces of the frame that only plain loads and stores of the routine
/// itself get at, with everything that is stored there.
struct Slots {
    stores: Vec<Option<Vec<(Mem, u16, Val)>>>,
}

impl Slots {
    fn new(code: &Code, points: &[Val], kept: &[bool]) -> Self {
        let mut stores: Vec<Option<Vec<(Mem, u16, Val)>>> =
            kept.iter().map(|kept| (!kept).then(Vec::new)).collect();
        for ins in code.blocks.iter().flat_map(|block| &block.ins) {
            let mut close = |piece: Val| {
                if piece < MIXED {
                    stores[piece as usize] = None;
                }
            };
            if ins.op == Op::Call {
                ins.each_use(|val| {
                    if val != NO_VAL {
                        close(points[val as usize]);
                    }
                });
            }
            let Some((mem, bits)) = written(ins) else {
                continue;
            };
            match mem.base {
                Base::Object(object) => {
                    let val = match ins.args[1] {
                        Arg::Val(val) => val,
                        _ => NO_VAL,
                    };
                    if let Some(stores) = &mut stores[object as usize] {
                        stores.push((mem, bits, val));
                    }
                }
                _ => mem.values().for_each(|val| close(points[val as usize])),
            }
        }
        Self { stores }
    }

    /// The lent parameter that a loaded value comes from.
    fn source(&self, points: &[Val], from: &[Val], mem: &Mem, bits: u16) -> Val {
        let tag = |val: Val| {
            if val == NO_VAL {
                NO_VAL
            } else {
                from[val as usize]
            }
        };
        let led = mem.values().map(|val| points[val as usize]);
        let (object, exact) = match (mem.base, led.fold(NO_VAL, join)) {
            (Base::Object(object), _) => (object, mem.index == NO_VAL),
            (_, object) if object < MIXED => (object, false),
            _ => return NO_VAL,
        };
        let Some(stores) = &self.stores[object as usize] else {
            return NO_VAL;
        };
        if stores.iter().all(|&(_, _, val)| tag(val) == NO_VAL) {
            return NO_VAL;
        }
        let end = |mem: &Mem, bits: u16| mem.disp + i64::from(bits / 8);
        let mut found = None;
        for (place, width, val) in stores {
            let apart = place.index == NO_VAL
                && (end(place, *width) <= mem.disp || end(mem, bits) <= place.disp);
            if exact && apart {
                continue;
            }
            let same = exact && (place, *width) == (mem, bits);
            let tag = tag(*val);
            if !same || found.is_some_and(|other| other != tag) {
                return MIXED;
            }
            found = Some(tag);
        }
        found.unwrap_or(NO_VAL)
    }
}

/// What is known about a place in memory that is there all the while.
fn reach(reached: &[(Val, Reach)], mem: &Mem) -> Option<Reach> {
    let leads = |&&(val, reach): &&(Val, Reach)| {
        mem.base == Base::Val(val) && (0..reach.size as i64).contains(&mem.disp)
    };
    let found = reached.iter().find(leads);
    found.filter(|_| mem.index == NO_VAL).map(|found| found.1)
}

/// Whether a place in memory can be read at any time.
pub fn is_readable(reached: &[(Val, Reach)], mem: &Mem) -> bool {
    let own = matches!(mem.base, Base::Object(_) | Base::Symbol(_));
    own && mem.index == NO_VAL || reach(reached, mem).is_some()
}

/// Whether two accesses can touch the same bytes.
pub fn may_alias(places: &Places, one: (&Mem, u16), two: (&Mem, u16)) -> bool {
    let ((a, a_bits), (b, b_bits)) = (one, two);
    let apart =
        || a.disp + i64::from(a_bits / 8) <= b.disp || b.disp + i64::from(b_bits / 8) <= a.disp;
    let same_index = a.index == b.index && a.scale == b.scale;
    let may_meet = match (a.base, b.base) {
        (Base::Object(x), Base::Object(y)) => x == y && !(same_index && apart()),
        (Base::Object(object), _) => places.leads_to(b, object),
        (_, Base::Object(object)) => places.leads_to(a, object),
        (Base::Symbol(x), Base::Symbol(y)) => x == y && !(same_index && apart()),
        (Base::Val(_) | Base::None, Base::Val(_) | Base::None) if places.are_apart(a, b) => false,
        (x, y) => !(x == y && same_index && apart()),
    };
    may_meet && !places.regions.are_apart(a, b) && !places.is_steady(a) && !places.is_steady(b)
}

/// The memory that an instruction writes.
pub fn written(ins: &Ins) -> Option<(Mem, u16)> {
    match (ins.op, ins.args[0]) {
        (Op::Store | Op::AluMem(_), Arg::Mem(mem)) => Some((mem, ins.bits)),
        _ => None,
    }
}

#[derive(Default, Clone)]
struct Writes {
    places: Vec<(Mem, u16)>,
    calls: bool,
    /// What the calls get.
    given: Vec<Val>,
    /// The calls that only move the elements of a vector.
    moves: Vec<Ins>,
}

impl Writes {
    fn of(ins: &[Ins]) -> Self {
        let calls = || ins.iter().filter(|ins| ins.op == Op::Call);
        let moves = |ins: &&Ins| matches!(ins.kind, Kind::Moves(_));
        Self {
            places: ins.iter().filter_map(written).collect(),
            calls: calls().any(|ins| !moves(&ins)),
            given: calls().filter(|ins| !moves(ins)).flat_map(given).collect(),
            moves: calls().filter(moves).cloned().collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.places.is_empty() && !self.calls && self.moves.is_empty()
    }

    fn touch(&self, code: &Code, places: &Places, mem: &Mem, bits: u16) -> bool {
        self.calls && !places.survives(code, &self.given, mem)
            || self.moves.iter().any(|call| {
                !places.is_spared(call, (mem, bits)) && !places.survives(code, &given(call), mem)
            })
            || self
                .places
                .iter()
                .any(|(place, width)| may_alias(places, (place, *width), (mem, bits)))
    }
}

/// The values that a call gets.
pub fn given(ins: &Ins) -> Vec<Val> {
    let mut given = Vec::new();
    if ins.op == Op::Call {
        ins.each_use(|val| {
            if val != NO_VAL {
                given.push(val);
            }
        });
    }
    given
}

type Known = Vec<(Mem, u16, Val)>;
type Key = (Op, u16, u16, [Arg; 3]);

/// What tells the results of pure operations apart. Sums with a number look
/// like addresses, and values that are numbers like these.
fn key_of(ins: &Ins, numbers: &[Option<i64>]) -> Key {
    let args = ins.args.map(|arg| match arg {
        Arg::Val(val) => numbers[val as usize].map_or(arg, Arg::Imm),
        _ => arg,
    });
    let by = match (ins.op, args[1]) {
        (Op::Alu(Alu::Add), Arg::Imm(by)) => Some(by),
        (Op::Alu(Alu::Sub), Arg::Imm(by)) => by.checked_neg(),
        _ => None,
    };
    if let (64, Some(disp), Arg::Val(val)) = (ins.bits, by, args[0]) {
        let sum = Mem {
            base: Base::Val(val),
            index: NO_VAL,
            scale: 1,
            disp,
        };
        return (Op::Lea, 64, 0, [Arg::Mem(sum), Arg::None, Arg::None]);
    }
    (ins.op, ins.bits, ins.from, args)
}

/// Reuses values that were computed or loaded before.
pub fn reuse(code: &mut Code) -> bool {
    const MOST_BLOCKS: usize = 128;
    const MOST_KNOWN: usize = 48;
    let order = Order::new(code);
    let needed = flags_needed(code);
    let places = Places::new(code);
    let writes: Vec<Writes> = code
        .blocks
        .iter()
        .map(|block| Writes::of(&block.ins))
        .collect();
    let children = order.children();
    let mut same: Vec<Val> = (0..code.values() as Val).collect();
    let mut table: HashMap<Key, Val> = HashMap::default();
    let mut numbers: Vec<Option<i64>> = vec![None; code.values()];
    let mut undo: Vec<(Key, Option<Val>)> = Vec::new();
    let mut known_at: Vec<Known> = vec![Vec::new(); code.blocks.len()];
    let mut changed = false;
    // The kinds of loads, and those that others take a value from.
    let mut kinds: HashMap<Val, Kind> = HashMap::default();
    let mut shared: HashSet<Val> = HashSet::default();
    let mut walk: Vec<(u32, Option<usize>)> = vec![(0, None)];
    // The last block for which each one was found to be on the way.
    let mut met = vec![u32::MAX; code.blocks.len()];
    let (mut open, mut on_the_way): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
    while let Some((block, leave)) = walk.pop() {
        if let Some(mark) = leave {
            for (key, old) in undo.drain(mark..).rev() {
                match old {
                    Some(old) => table.insert(key, old),
                    None => table.remove(&key),
                };
            }
            known_at[block as usize] = Vec::new();
            continue;
        }
        walk.push((block, Some(undo.len())));
        let above = order.idom[block as usize];
        let mut known = if block == 0 {
            Vec::new()
        } else {
            known_at[above as usize].clone()
        };
        // Forgets what the ways from the dominator to here may change.
        let preds = &code.blocks[block as usize].preds;
        if block != 0 && !(preds.len() == 1 && preds[0] == above) {
            let mut count = 1;
            open.clear();
            on_the_way.clear();
            open.extend(preds);
            while let Some(at) = open.pop().filter(|_| !known.is_empty()) {
                if at == above || met[at as usize] == block {
                    continue;
                }
                met[at as usize] = block;
                if !writes[at as usize].is_empty() {
                    on_the_way.push(at);
                }
                count += 1;
                if count > MOST_BLOCKS {
                    break;
                }
                open.extend(&code.blocks[at as usize].preds);
            }
            let few = count <= MOST_BLOCKS;
            known.retain(|(mem, bits, _)| {
                few && !on_the_way
                    .iter()
                    .any(|&at| writes[at as usize].touch(code, &places, mem, *bits))
            });
        }
        let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
        for (at, ins) in body.iter_mut().enumerate() {
            ins.each_use_mut(|val| *val = root(&same, *val));
            if ins.is_phi() {
                continue;
            }
            // Loads.
            let stores = written(ins);
            if stores.is_none() && ins.op != Op::Lea {
                let bits = ins.memory_bits();
                let vector = is_vector_access(code, ins);
                for arg in &mut ins.args {
                    let Arg::Mem(mem) = *arg else { continue };
                    let hit = known
                        .iter()
                        .rev()
                        .find(|(place, width, _)| *place == mem && *width == bits);
                    if let Some(&(_, _, val)) = hit {
                        if (code.class(val) == Class::Xmm) == vector {
                            if kinds
                                .get(&val)
                                .is_some_and(|&kind| kind != ins.kind.early())
                            {
                                shared.insert(val);
                            }
                            *arg = Arg::Val(val);
                            changed = true;
                        }
                    }
                }
                if let (Op::Mov | Op::Zext, Arg::Mem(mem)) = (ins.op, ins.args[0]) {
                    if ins.op == Op::Mov || ins.from < 64 {
                        known.push((mem, bits, ins.def));
                        if ins.kind.shared() != ins.kind {
                            kinds.insert(ins.def, ins.kind);
                        }
                    }
                }
            }
            if ins.op == Op::Call && !known.is_empty() {
                let given = given(ins);
                known.retain(|(mem, bits, _)| {
                    places.is_spared(ins, (mem, *bits)) || places.survives(code, &given, mem)
                });
            }
            if let Some((place, width)) = stores {
                known.retain(|(mem, bits, _)| !may_alias(&places, (&place, width), (mem, *bits)));
                if let (Op::Store, Arg::Val(val)) = (ins.op, ins.args[1]) {
                    known.push((place, width, val));
                }
            }
            if known.len() > MOST_KNOWN {
                known.remove(0);
            }
            // Everything else.
            let long = matches!((ins.op, ins.args[0]), (Op::Mov, Arg::Imm(imm)) if !is_short(imm));
            if let (Op::Mov, Arg::Imm(imm)) = (ins.op, ins.args[0]) {
                numbers[ins.def as usize] = Some(imm).filter(|_| ins.bits == 64);
            }
            if !(long || is_pure(ins)) {
                continue;
            }
            let key = key_of(ins, &numbers);
            let flags = ins.sets_flags() && needed[block as usize][at];
            match table.get(&key) {
                Some(_) if flags => {}
                Some(&val) => {
                    same[ins.def as usize] = val;
                    ins.op = Op::Nop;
                    ins.args = [Arg::None; 3];
                    changed = true;
                }
                None => {
                    undo.push((key, table.insert(key, ins.def)));
                }
            }
        }
        body.retain(|ins| ins.op != Op::Nop);
        code.blocks[block as usize].ins = body;
        known_at[block as usize] = known;
        walk.extend(children[block as usize].iter().map(|&child| (child, None)));
    }
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        ins.each_use_mut(|val| *val = root(&same, *val));
        if shared.contains(&ins.def) {
            ins.kind = ins.kind.shared();
        }
    }
    changed
}

/// Whether the result depends on the operands alone.
fn is_pure(ins: &Ins) -> bool {
    ins.def != NO_VAL
        && ins.fixed.is_none()
        && !ins.reads_flags()
        && !matches!(ins.op, Op::Phi | Op::Nop | Op::Mov)
        && (ins.op == Op::Lea || !ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_))))
}

/// Moves what stays the same in a loop to the block before it.
pub fn hoist(code: &mut Code) -> bool {
    let order = Order::new(code);
    let found = loops(code, &order);
    let places = Places::new(code);
    let mut home = vec![0u32; code.values()];
    for (at, block) in code.blocks.iter().enumerate() {
        for ins in &block.ins {
            ins.each_def(|val| home[val as usize] = at as u32);
        }
    }
    let mut inside = vec![u32::MAX; code.blocks.len()];
    let wants = flags_live_in(code);
    let mut changed = false;
    for (number, found) in found.iter().enumerate() {
        for &block in &found.blocks {
            inside[block as usize] = number as u32;
        }
        let is_inside = |inside: &[u32], block: u32| inside[block as usize] == number as u32;
        let outside: Vec<u32> = code.blocks[found.header as usize]
            .preds
            .iter()
            .copied()
            .filter(|&pred| !is_inside(&inside, pred))
            .collect();
        let [before] = outside[..] else { continue };
        let only_way = matches!(code.blocks[before as usize].term, Term::Jump(_));
        if !only_way || wants[found.header as usize] {
            continue;
        }
        let mut writes = Writes::default();
        for &block in &found.blocks {
            let more = Writes::of(&code.blocks[block as usize].ins);
            writes.places.extend(more.places);
            writes.calls |= more.calls;
            writes.given.extend(more.given);
            writes.moves.extend(more.moves);
        }
        // Blocks that every round runs before it can leave.
        let leaves: Vec<u32> = found
            .blocks
            .iter()
            .copied()
            .filter(|&block| {
                let targets = code.blocks[block as usize].term.targets();
                targets
                    .into_iter()
                    .any(|to| to == found.header || !is_inside(&inside, to))
            })
            .collect();
        let mut blocks = found.blocks.clone();
        blocks.sort_unstable_by_key(|&block| order.at[block as usize]);
        let mut touched: Vec<Mem> = Vec::new();
        for &block in &blocks {
            let always = leaves.iter().all(|&leave| order.dominates(block, leave));
            let needed = needed_in(&code.blocks[block as usize], &wants);
            let mut body = std::mem::take(&mut code.blocks[block as usize].ins);
            let mut moved = Vec::new();
            for (at, ins) in body.iter_mut().enumerate() {
                let mut fixed = true;
                ins.each_use(|val| {
                    fixed &= val != NO_VAL && !is_inside(&inside, home[val as usize]);
                });
                let place = ins.args.iter().find_map(|arg| match arg {
                    Arg::Mem(mem) if ins.op != Op::Lea => Some(*mem),
                    _ => None,
                });
                let reach = place.filter(|mem| matches!(mem.base, Base::Val(_)));
                if let (true, Some(reach)) = (always, reach) {
                    touched.push(reach);
                }
                let cheap = matches!((ins.op, ins.args[0]), (Op::Mov, Arg::Imm(imm)) if is_short(imm))
                    || matches!(
                        (ins.op, ins.args[0]),
                        (Op::Lea, Arg::Mem(Mem { index: NO_VAL, .. }))
                    );
                let plain = ins.def != NO_VAL
                    && ins.fixed.is_none()
                    && !ins.reads_flags()
                    && !(ins.sets_flags() && needed[at])
                    && !matches!(ins.op, Op::Phi | Op::Nop | Op::FZero);
                if !fixed || !plain || cheap {
                    continue;
                }
                if let Some(mem) = place {
                    let safe = always
                        || places.is_readable(&mem)
                        || reach.is_some_and(|mem| {
                            let is_near = |far: &Mem| {
                                let disp = far.disp;
                                disp >= mem.disp && *far == Mem { disp, ..mem }
                            };
                            mem.disp >= 0 && touched.iter().any(is_near)
                        });
                    if !safe || writes.touch(code, &places, &mem, ins.memory_bits()) {
                        continue;
                    }
                }
                home[ins.def as usize] = before;
                if !always {
                    ins.kind = ins.kind.early();
                }
                let gone = Ins::new(Op::Nop, 64, NO_VAL, [Arg::None; 3]);
                moved.push(std::mem::replace(ins, gone));
                changed = true;
            }
            body.retain(|ins| ins.op != Op::Nop);
            code.blocks[block as usize].ins = body;
            code.blocks[before as usize].ins.append(&mut moved);
        }
    }
    changed
}

/// Lets branches test the comparison itself instead of its stored result, and
/// decides the ones that always go one way.
pub fn fuse(code: &mut Code) -> bool {
    let mut made: Vec<Made> = vec![UNKNOWN; code.values()];
    // The comparison whose flags each `Set` reads.
    let mut compared: HashMap<Val, Ins> = HashMap::default();
    for block in &code.blocks {
        let mut last: Option<&Ins> = None;
        for ins in &block.ins {
            if let (Op::Set(_), Some(source)) = (ins.op, last) {
                compared.insert(ins.def, source.clone());
            }
            if ins.sets_flags() {
                let plain = !ins.args.iter().any(|arg| matches!(arg, Arg::Mem(_)));
                let repeats = matches!(ins.op, Op::Cmp | Op::Test | Op::FCmp(_)) && plain;
                last = repeats.then_some(ins);
            }
            if ins.def != NO_VAL {
                self::note(&mut made, ins);
            }
        }
    }
    let needed_in = flags_live_in(code);
    let mut changed = false;
    let mut folded = false;
    for at in 0..code.blocks.len() {
        let Term::Branch(cond, then, other) = code.blocks[at].term else {
            continue;
        };
        if needed_in[then as usize] || needed_in[other as usize] {
            continue;
        }
        let block = &mut code.blocks[at];
        let Some(place) = block.ins.iter().rposition(Ins::sets_flags) else {
            continue;
        };
        let read = block.ins[place + 1..].iter().any(Ins::reads_flags);
        let test = &block.ins[place];
        if let Some(over) = overflows(test, &made).filter(|_| matches!(cond.0, 0 | 1)) {
            block.term = Term::Jump(if over == (cond.0 == 0) { then } else { other });
            folded = true;
            changed = true;
            continue;
        }
        let [Arg::Val(val), against, _] = test.args else {
            continue;
        };
        let zero = match test.op {
            Op::Test => against == Arg::Val(val) || against == Arg::Imm(-1),
            Op::Cmp => against == Arg::Imm(0),
            _ => false,
        };
        // The place of a symbol is never zero.
        let is_symbol = |made: Made| matches!((made.op, made.args[0]), (Op::Mov, Arg::Symbol(_)));
        if zero && matches!(cond.0, 4 | 5) && is_symbol(made[val as usize]) {
            block.term = Term::Jump(if cond.0 == 5 { then } else { other });
            folded = true;
            changed = true;
            continue;
        }
        // Both sides known.
        let constant = |arg: Arg| match arg {
            Arg::Imm(imm) => Some(imm),
            Arg::Val(val) => match made[val as usize] {
                Made {
                    op: Op::Mov,
                    args: [Arg::Imm(imm), ..],
                    ..
                } => Some(imm),
                _ => None,
            },
            _ => None,
        };
        let sides = match test.op {
            Op::Cmp if against == Arg::Val(val) => (Some(0), Some(0)),
            _ => (constant(test.args[0]), constant(against)),
        };
        if let (Op::Test | Op::Cmp, (Some(one), Some(two))) = (test.op, sides) {
            if let Some(holds) = decide(test.op, test.bits, one, two, cond) {
                block.term = Term::Jump(if holds { then } else { other });
                folded = true;
                changed = true;
                continue;
            }
        }
        let one =
            (test.op, test.bits, against) == (Op::Cmp, 8, Arg::Imm(1)) && is_truth(&made, val);
        if !(zero || one) || read || !matches!(cond, Cond::E | Cond::NE) {
            continue;
        }
        // Looks through copies of the stored result.
        let mut source = val;
        let mut flip = (cond == Cond::E) == zero;
        for _ in 0..8 {
            let known = made[source as usize];
            source = match (known.op, known.args) {
                (Op::Zext, [Arg::Val(inner), ..]) => inner,
                (Op::Insert, [Arg::None, Arg::Val(inner), _]) => inner,
                (Op::Alu(Alu::And), [Arg::Val(inner), Arg::Imm(1), _])
                    if is_truth(&made, inner) =>
                {
                    inner
                }
                (Op::Alu(Alu::Xor), [Arg::Val(inner), Arg::Imm(1), _])
                    if is_truth(&made, inner) =>
                {
                    flip = !flip;
                    inner
                }
                _ => break,
            };
        }
        let known = made[source as usize];
        if known.is_flag && (one || source != val) {
            let args = [Arg::Val(source), Arg::Imm(0), Arg::None];
            block.ins[place] = Ins::new(Op::Cmp, 8, NO_VAL, args);
            block.term = Term::Branch(if flip { Cond::E } else { Cond::NE }, then, other);
            changed = true;
            continue;
        }
        let (Op::Set(cond), Arg::None, Some(origin)) =
            (known.op, known.args[0], compared.get(&source))
        else {
            // Bits that are all equal leave nothing after an exclusive or.
            let known = made[val as usize];
            if let (Op::Alu(Alu::Xor), [inner @ Arg::Val(_), Arg::Imm(imm), _]) =
                (known.op, known.args)
            {
                if zero && known.bits >= test.bits {
                    let args = [inner, Arg::Imm(signed(imm, test.bits)), Arg::None];
                    block.ins[place] = Ins::new(Op::Cmp, test.bits, NO_VAL, args);
                    changed = true;
                }
            }
            continue;
        };
        // A wider test must not see the unset bits.
        if test.bits > 8 && val == source {
            continue;
        }
        block.ins[place] = origin.clone();
        block.term = Term::Branch(if flip { cond.not() } else { cond }, then, other);
        changed = true;
    }
    if folded {
        prune(code);
    }
    changed
}

/// Whether an operation on constants overflows as a signed one.
fn overflows(ins: &Ins, made: &[Made]) -> Option<bool> {
    let constant = |arg: Arg| match arg {
        Arg::Imm(imm) => Some(signed(imm, ins.bits)),
        Arg::Val(val) => match made[val as usize] {
            Made {
                op: Op::Mov,
                args: [Arg::Imm(imm), ..],
                ..
            } => Some(signed(imm, ins.bits)),
            _ => None,
        },
        _ => None,
    };
    let (one, two) = (constant(ins.args[0]), constant(ins.args[1]));
    // Adding nothing never overflows.
    let nothing = matches!(ins.op, Op::Alu(Alu::Add | Alu::Sub)) && two == Some(0)
        || ins.op == Op::Mul && matches!(two, Some(0 | 1));
    if nothing {
        return Some(false);
    }
    let (one, two) = (one? as i128, two? as i128);
    let result = match ins.op {
        Op::Alu(Alu::Add) => one + two,
        Op::Alu(Alu::Sub) => one - two,
        Op::Mul => one * two,
        _ => return None,
    };
    let limit = 1i128 << (ins.bits - 1);
    Some(!(-limit..limit).contains(&result))
}

fn note(made_by: &mut [Made], ins: &Ins) {
    made_by[ins.def as usize] = made(ins);
}

/// Whether the lowest byte of the value is 0 or 1.
fn is_truth(made: &[Made], mut val: Val) -> bool {
    for _ in 0..8 {
        let known = made[val as usize];
        val = match (known.op, known.args) {
            _ if known.is_flag => return true,
            (Op::Set(_), _) => return true,
            (Op::Zext | Op::Mov, [Arg::Val(inner), ..]) => inner,
            (Op::Insert, [_, Arg::Val(inner), _]) => inner,
            (Op::Alu(Alu::Xor | Alu::And), [Arg::Val(inner), Arg::Imm(1), _]) => inner,
            _ => return false,
        };
    }
    false
}

/// Whether a condition holds after comparing two constants.
pub fn decide(op: Op, bits: u16, one: i64, two: i64, cond: Cond) -> Option<bool> {
    let (a, b) = (signed(one, bits), signed(two, bits));
    let (x, y) = (low(one, bits) as u64, low(two, bits) as u64);
    let positive = Cond(cond.0 & !1);
    let holds = if op == Op::Cmp {
        match positive.0 {
            2 => x < y,
            4 => x == y,
            6 => x <= y,
            12 => a < b,
            14 => a <= b,
            _ => return None,
        }
    } else {
        let both = a & b;
        match positive.0 {
            2 => false,
            4 | 6 => both == 0,
            8 | 12 => both < 0,
            14 => both <= 0,
            _ => return None,
        }
    };
    Some(holds == (cond.0 & 1 == 0))
}

/// Copies and clears neighbouring words two at a time.
pub fn pair(code: &mut Code) {
    let mut reads = vec![0u32; code.values()];
    let mut zero = vec![false; code.values()];
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        ins.each_use(|val| {
            if val != NO_VAL {
                reads[val as usize] += 1;
            }
        });
        if ins.def != NO_VAL {
            zero[ins.def as usize] = ins.op == Op::Mov && ins.args[0] == Arg::Imm(0);
        }
    }
    let follows = |one: &Mem, two: &Mem| {
        *two == Mem {
            disp: one.disp + 8,
            ..*one
        }
    };
    for at in 0..code.blocks.len() {
        let mut body = std::mem::take(&mut code.blocks[at].ins);
        let mut loads: HashMap<Val, usize> = HashMap::default();
        let mut gone = vec![false; body.len()];
        let mut clear = None;
        let mut place = 0;
        while place < body.len() {
            if let (Op::Mov, 64, Arg::Mem(_), Class::Gpr) = (
                body[place].op,
                body[place].bits,
                body[place].args[0],
                code.class(body[place].def),
            ) {
                loads.insert(body[place].def, place);
            }
            place += 1;
            let Some([one, two]) = body.get(place - 1..=place) else {
                continue;
            };
            let (Op::Store, 64, [Arg::Mem(to), what, _], Op::Store, 64, [Arg::Mem(next), more, _]) =
                (one.op, one.bits, one.args, two.op, two.bits, two.args)
            else {
                continue;
            };
            if !follows(&to, &next) {
                continue;
            }
            let is_zero = |arg: Arg| match arg {
                Arg::Imm(imm) => imm == 0,
                Arg::Val(val) => zero[val as usize],
                _ => false,
            };
            let store = |val| {
                Ins::new(
                    Op::Store,
                    128,
                    NO_VAL,
                    [Arg::Mem(to), Arg::Val(val), Arg::None],
                )
            };
            if is_zero(what) && is_zero(more) {
                let val = match clear {
                    Some((_, val)) => val,
                    None => {
                        let val = code.fresh(Class::Xmm);
                        clear = Some((place - 1, val));
                        val
                    }
                };
                body[place - 1] = store(val);
                gone[place] = true;
                place += 1;
                continue;
            }
            let (Arg::Val(what), Arg::Val(more)) = (what, more) else {
                continue;
            };
            let (Some(&first), Some(&second)) = (loads.get(&what), loads.get(&more)) else {
                continue;
            };
            let (Arg::Mem(from), Arg::Mem(after)) = (body[first].args[0], body[second].args[0])
            else {
                continue;
            };
            let once = reads[what as usize] == 1 && reads[more as usize] == 1;
            if !once || second != first + 1 || !follows(&from, &after) {
                continue;
            }
            let val = code.fresh(Class::Xmm);
            body[first] = Ins::new(Op::Mov, 128, val, [Arg::Mem(from), Arg::None, Arg::None]);
            gone[second] = true;
            body[place - 1] = store(val);
            gone[place] = true;
            place += 1;
        }
        let mut out = Vec::with_capacity(body.len() + 1);
        for (place, ins) in body.into_iter().enumerate() {
            if let Some((_, val)) = clear.filter(|&(first, _)| first == place) {
                out.push(Ins::new(Op::FZero, 128, val, [Arg::None; 3]));
            }
            if !gone[place] {
                out.push(ins);
            }
        }
        code.blocks[at].ins = out;
    }
    sweep(code);
}

/// Joins blocks with the only one that leads to them.
pub fn merge(code: &mut Code) {
    for at in 0..code.blocks.len() {
        while let Term::Jump(to) = code.blocks[at].term {
            let next = &code.blocks[to as usize];
            let has_phi = next.ins.first().is_some_and(|ins| ins.is_phi());
            if to as usize == at || to == 0 || next.preds.len() != 1 || has_phi {
                break;
            }
            let mut body = std::mem::take(&mut code.blocks[to as usize].ins);
            let term = std::mem::replace(&mut code.blocks[to as usize].term, Term::Trap);
            code.blocks[to as usize].preds.clear();
            code.blocks[at].ins.append(&mut body);
            code.blocks[at].term = term;
            for target in term.targets() {
                for pred in &mut code.blocks[target as usize].preds {
                    if *pred == to {
                        *pred = at as u32;
                    }
                }
            }
        }
    }
    prune(code);
}
