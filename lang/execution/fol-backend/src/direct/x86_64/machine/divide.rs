//! Divides by constants without a division.

use super::code::{Alu, Arg, Class, Code, Cond, Fixed, Ins, Op, Term, Val, NO_VAL, RAX, RDX};
use super::equal::{put_first, replace_behind, users};
use super::passes::{flags_live_in, flags_needed};
use super::ssa::Order;
use fol_types::tables::HashMap;

/// Replaces divisions of 64-bit numbers by constants.
pub fn by_constants(code: &mut Code) -> bool {
    let mut constants: HashMap<Val, i64> = HashMap::default();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Mov, Arg::Imm(imm)) = (ins.op, ins.args[0]) {
            constants.insert(ins.def, imm);
        }
    }
    let mut shifts: HashMap<Val, (&'static str, Arg, i64)> = HashMap::default();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if let (Op::Shift(kind), Arg::Imm(by), 64) = (ins.op, ins.args[1], ins.bits) {
            shifts.insert(ins.def, (kind, ins.args[0], by));
        }
    }
    let needed = flags_needed(code);
    let matched = matched(code);
    let mut changed = false;
    for (at, needed) in needed.iter().enumerate() {
        let body = std::mem::take(&mut code.blocks[at].ins);
        let mut out = Vec::with_capacity(body.len());
        for (place, ins) in body.into_iter().enumerate() {
            if let Some((number, most)) = nudged(&ins, &shifts).filter(|_| !needed[place]) {
                let mut writer = Writer {
                    code,
                    out: &mut out,
                };
                let sum = writer.nudge(number, most);
                out.push(Ins::copy(ins.def, sum));
                changed = true;
                continue;
            }
            let Some(division) = read(&ins, &constants) else {
                out.push(ins);
                continue;
            };
            let mut writer = Writer {
                code,
                out: &mut out,
            };
            writer.divide(&division, matched[division.rest as usize]);
            changed = true;
        }
        code.blocks[at].ins = out;
    }
    changed
}

/// The number whose lowest bits are zero on a way out of a block, how many of
/// them are, and that way.
fn whole_way(code: &Code, at: u32, made: &HashMap<Val, (Op, [Arg; 3])>) -> Option<(Val, u32, u32)> {
    let block = &code.blocks[at as usize];
    let Term::Branch(Cond(cond @ (4 | 5)), then, other) = block.term else {
        return None;
    };
    let test = block.ins.iter().rev().find(|ins| ins.sets_flags())?;
    let masked = |val: Val| match made.get(&val) {
        Some((Op::Alu(Alu::And), [Arg::Val(number), Arg::Imm(mask), _])) => Some((*number, *mask)),
        _ => None,
    };
    let (number, mask) = match (test.op, test.args) {
        (Op::Test | Op::Alu(Alu::And), [Arg::Val(number), Arg::Imm(mask), _]) => (number, mask),
        (Op::Test, [Arg::Val(val), Arg::Val(same), _]) if val == same => masked(val)?,
        (Op::Cmp, [Arg::Val(val), Arg::Imm(0), _]) => masked(val)?,
        _ => return None,
    };
    let bits = mask.trailing_ones();
    let way = if cond == 4 { then } else { other };
    let is_known = mask > 0
        && bits < u32::from(test.bits)
        && then != other
        && code.blocks[way as usize].preds[..] == [at];
    is_known.then_some((number, bits, way))
}

/// Divides numbers by powers of two with a shift alone, where a test has shown
/// that nothing is left over.
pub fn exactly(code: &mut Code) -> bool {
    let mut made: HashMap<Val, (Op, [Arg; 3])> = HashMap::default();
    let mut shifts = Vec::new();
    for ins in code.blocks.iter().flat_map(|block| &block.ins) {
        if ins.bits != 64 || ins.def == NO_VAL {
            continue;
        }
        made.insert(ins.def, (ins.op, ins.args));
        let is_part = |by| (1..=62).contains(&by);
        if let (Op::Shift("sar"), [Arg::Val(val), Arg::Imm(by), _]) = (ins.op, ins.args) {
            if is_part(by) {
                shifts.push((ins.def, val, by as u32));
            }
        }
    }
    if shifts.is_empty() {
        return false;
    }
    // Whether a value is the number, or the number with less than one part of
    // the division added.
    let rounds = |val: Val, number: Val, by: u32| {
        let is_number = |arg: Arg| arg == Arg::Val(number);
        let most = (1i64 << by) - 1;
        let raised = |arg: Arg| match arg {
            Arg::Val(val) => matches!(made.get(&val), Some((Op::Alu(Alu::Add), [one, two, _]))
                if is_number(*one) && *two == Arg::Imm(most)),
            _ => false,
        };
        let sign = |arg: Arg| match arg {
            Arg::Val(val) => matches!(made.get(&val), Some((Op::Shift("shr"), [one, two, _]))
                if is_number(*one) && *two == Arg::Imm(63)),
            _ => false,
        };
        match made.get(&val) {
            Some((Op::Alu(Alu::Add), [one, two, _])) => {
                is_number(*one) && sign(*two) || is_number(*two) && sign(*one)
            }
            Some((Op::Cmov(_), [one, two, _])) => {
                raised(*one) && is_number(*two) || raised(*two) && is_number(*one)
            }
            _ => false,
        }
    };
    let order = Order::new(code);
    let ways: Vec<_> = order
        .blocks
        .iter()
        .filter_map(|&at| whole_way(code, at, &made))
        .collect();
    let users = users(code);
    let mut changed = false;
    for (number, bits, way) in ways {
        for &(quotient, val, by) in &shifts {
            if by > bits || !rounds(val, number, by) {
                continue;
            }
            let exact = code.fresh(Class::Gpr);
            let behind = &users[quotient as usize];
            if replace_behind(code, &order, behind, way, (quotient, exact)) {
                let args = [Arg::Val(number), Arg::Imm(i64::from(by)), Arg::None];
                put_first(code, way, Ins::new(Op::Shift("sar"), 64, exact, args));
                changed = true;
            }
        }
    }
    changed
}

/// What a value is only compared with, to find out whether it is the same.
#[derive(Clone, Copy, PartialEq)]
enum Matched {
    Nothing,
    Zero,
    Positive,
    Other,
}

/// Finds the values that are only looked at to find out whether they equal a
/// constant.
fn matched(code: &Code) -> Vec<Matched> {
    let mut found = vec![Matched::Nothing; code.values()];
    let wants = flags_live_in(code);
    let is_match = |cond: Cond| matches!(cond.0, 4 | 5);
    for block in &code.blocks {
        for (at, ins) in block.ins.iter().enumerate() {
            let kind = match (ins.op, ins.bits, ins.args) {
                (Op::Cmp, 64, [Arg::Val(_), Arg::Imm(0), _]) => Matched::Zero,
                (Op::Cmp, 64, [Arg::Val(_), Arg::Imm(1..), _]) => Matched::Positive,
                (Op::Test, 64, [Arg::Val(one), Arg::Val(two), _]) if one == two => Matched::Zero,
                _ => Matched::Other,
            };
            let rest = &block.ins[at + 1..];
            let end = rest.iter().position(Ins::sets_flags);
            let mut readers = rest[..end.unwrap_or(rest.len())]
                .iter()
                .filter(|ins| ins.reads_flags());
            let mut fits = readers.all(|ins| match ins.op {
                Op::Set(cond) | Op::Cmov(cond) => is_match(cond),
                _ => false,
            });
            if end.is_none() {
                fits &= matches!(block.term, Term::Branch(cond, ..) if is_match(cond));
                fits &= !block.term.targets().any(|to| wants[to as usize]);
            }
            let kind = if fits { kind } else { Matched::Other };
            ins.each_use(|val| {
                if val != NO_VAL {
                    let known = &mut found[val as usize];
                    *known = match *known {
                        Matched::Nothing => kind,
                        same if same == kind => same,
                        _ => Matched::Other,
                    };
                }
            });
        }
    }
    found
}

/// Lets signed divisions start with the number in both halves, which the code
/// for them expects.
pub fn share_number(code: &mut Code) {
    for ins in code.blocks.iter_mut().flat_map(|block| &mut block.ins) {
        if ins.op != Op::Wide("idiv") || ins.bits != 64 {
            continue;
        }
        if let Some(fixed) = &mut ins.fixed {
            let low = fixed.uses.iter().find(|(reg, _)| *reg == u16::from(RAX));
            if let Some(&(_, number)) = low {
                for (reg, val) in &mut fixed.uses {
                    if *reg == u16::from(RDX) {
                        *val = number;
                    }
                }
            }
        }
    }
}

/// The number and what the sum adds to it if it is negative, for sums that
/// get this from the sign.
fn nudged(ins: &Ins, shifts: &HashMap<Val, (&'static str, Arg, i64)>) -> Option<(Val, i64)> {
    let (Op::Alu(Alu::Add), [Arg::Val(one), Arg::Val(two), _], 64) = (ins.op, ins.args, ins.bits)
    else {
        return None;
    };
    [(one, two), (two, one)]
        .into_iter()
        .find_map(|(number, nudge)| {
            let &("shr", Arg::Val(sign), by @ 1..=62) = shifts.get(&nudge)? else {
                return None;
            };
            let signs = shifts.get(&sign) == Some(&("sar", Arg::Val(number), 63));
            signs.then_some((number, i64::MAX >> (by - 1)))
        })
}

struct Division {
    signed: bool,
    number: Val,
    by: i64,
    quotient: Val,
    rest: Val,
}

fn read(ins: &Ins, constants: &HashMap<Val, i64>) -> Option<Division> {
    let signed = match ins.op {
        Op::Wide("idiv") => true,
        Op::Wide("div") => false,
        _ => return None,
    };
    let Arg::Val(by) = ins.args[0] else {
        return None;
    };
    let by = *constants.get(&by)?;
    let fixed = ins.fixed.as_ref()?;
    let find = |list: &[(u16, Val)], reg: u8| {
        list.iter()
            .find(|(at, _)| *at == u16::from(reg))
            .map(|&(_, val)| val)
    };
    let high = find(&fixed.uses, RDX)?;
    if ins.bits != 64 || by.unsigned_abs() < 2 || by == i64::MIN || !signed && by < 0 {
        return None;
    }
    if !signed && constants.get(&high) != Some(&0) {
        return None;
    }
    Some(Division {
        signed,
        number: find(&fixed.uses, RAX)?,
        by,
        quotient: find(&fixed.defs, RAX)?,
        rest: find(&fixed.defs, RDX)?,
    })
}

struct Writer<'a> {
    code: &'a mut Code,
    out: &'a mut Vec<Ins>,
}

impl Writer<'_> {
    fn add(&mut self, op: Op, one: Arg, two: Arg) -> Val {
        let def = self.code.fresh(Class::Gpr);
        self.out.push(Ins::new(op, 64, def, [one, two, Arg::None]));
        def
    }

    fn constant(&mut self, imm: i64) -> Val {
        self.add(Op::Mov, Arg::Imm(imm), Arg::None)
    }

    fn shift(&mut self, kind: &'static str, val: Val, by: u32) -> Val {
        if by == 0 {
            return val;
        }
        self.add(Op::Shift(kind), Arg::Val(val), Arg::Imm(i64::from(by)))
    }

    fn alu(&mut self, kind: Alu, one: Val, two: Val) -> Val {
        self.add(Op::Alu(kind), Arg::Val(one), Arg::Val(two))
    }

    /// The high half of a product.
    fn high(&mut self, name: &'static str, val: Val, factor: i64) -> Val {
        let factor = self.constant(factor);
        let (low, high) = (self.code.fresh(Class::Gpr), self.code.fresh(Class::Gpr));
        let args = [Arg::Val(factor), Arg::None, Arg::None];
        let mut product = Ins::new(Op::Wide(name), 64, NO_VAL, args);
        product.fixed = Some(Box::new(Fixed {
            uses: vec![(u16::from(RAX), val)],
            defs: vec![(u16::from(RAX), low), (u16::from(RDX), high)],
            ..Fixed::default()
        }));
        self.out.push(product);
        high
    }

    fn divide(&mut self, division: &Division, matched: Matched) {
        let number = division.number;
        let size = division.by.unsigned_abs();
        if division.signed && size.is_power_of_two() {
            return self.halve(division, size.trailing_zeros(), matched);
        }
        let quotient = if division.signed {
            self.signed(number, division.by)
        } else {
            self.unsigned(number, size)
        };
        self.out.push(Ins::copy(division.quotient, quotient));
        let back = if size.is_power_of_two() {
            let shifted = self.shift("shl", quotient, size.trailing_zeros());
            if division.by < 0 {
                self.add(Op::Neg, Arg::Val(shifted), Arg::None)
            } else {
                shifted
            }
        } else if i32::try_from(division.by).is_ok() {
            self.add(Op::Mul, Arg::Val(quotient), Arg::Imm(division.by))
        } else {
            let by = self.constant(division.by);
            self.add(Op::Mul, Arg::Val(quotient), Arg::Val(by))
        };
        let rest = self.alu(Alu::Sub, number, back);
        self.out.push(Ins::copy(division.rest, rest));
    }

    /// Adds to a number if it is negative.
    fn nudge(&mut self, number: Val, by: i64) -> Val {
        let by = self.constant(by);
        let raised = self.alu(Alu::Add, number, by);
        let args = [Arg::Val(number), Arg::Val(number), Arg::None];
        self.out.push(Ins::new(Op::Test, 64, NO_VAL, args));
        let positive = Op::Cmov(Cond(9));
        self.add(positive, Arg::Val(raised), Arg::Val(number))
    }

    /// Divides a signed number by a power of two or its opposite.
    fn halve(&mut self, division: &Division, bits: u32, matched: Matched) {
        let number = division.number;
        let even = if bits == 1 {
            let sign = self.shift("shr", number, 63);
            self.alu(Alu::Add, number, sign)
        } else {
            self.nudge(number, i64::MAX >> (63 - bits))
        };
        let mut quotient = self.shift("sar", even, bits);
        if division.by < 0 {
            quotient = self.add(Op::Neg, Arg::Val(quotient), Arg::None);
        }
        self.out.push(Ins::copy(division.quotient, quotient));
        // The lowest bits tell whether anything is left, and with the sign
        // whether it is a positive number.
        let low = !(-1i64 << bits);
        let rest = match matched {
            Matched::Zero => {
                let mask = self.constant(low);
                self.alu(Alu::And, number, mask)
            }
            Matched::Positive => {
                let mask = self.constant(low | i64::MIN);
                self.alu(Alu::And, number, mask)
            }
            _ => {
                let mask = self.constant(!low);
                let whole = self.alu(Alu::And, even, mask);
                self.alu(Alu::Sub, number, whole)
            }
        };
        self.out.push(Ins::copy(division.rest, rest));
    }

    fn signed(&mut self, number: Val, by: i64) -> Val {
        let (factor, shift) = signed_factor(by);
        let mut high = self.high("imul", number, factor);
        if by > 0 && factor < 0 {
            high = self.alu(Alu::Add, high, number);
        } else if by < 0 && factor > 0 {
            high = self.alu(Alu::Sub, high, number);
        }
        let result = self.shift("sar", high, shift);
        let sign = self.shift("shr", result, 63);
        self.alu(Alu::Add, result, sign)
    }

    fn unsigned(&mut self, number: Val, by: u64) -> Val {
        if by.is_power_of_two() {
            return self.shift("shr", number, by.trailing_zeros());
        }
        let (factor, shift, long) = unsigned_factor(by);
        let high = self.high("mul", number, factor as i64);
        if !long {
            return self.shift("shr", high, shift);
        }
        let left = self.alu(Alu::Sub, number, high);
        let half = self.shift("shr", left, 1);
        let sum = self.alu(Alu::Add, half, high);
        self.shift("shr", sum, shift - 1)
    }
}

/// The factor and shift that divide a signed number.
fn signed_factor(by: i64) -> (i64, u32) {
    const TOP: u128 = 1 << 63;
    let size = u128::from(by.unsigned_abs());
    let limit = TOP + u128::from(by < 0);
    let most = limit - 1 - limit % size;
    let mut power = 63;
    loop {
        power += 1;
        let whole = 1u128 << power;
        if whole > most * (size - whole % size) {
            let factor = (whole / size + 1) as u64 as i64;
            let factor = if by < 0 {
                factor.wrapping_neg()
            } else {
                factor
            };
            return (factor, power - 64);
        }
    }
}

/// The factor and shift that divide a number without sign, and whether the
/// factor has one bit more than fits.
fn unsigned_factor(by: u64) -> (u64, u32, bool) {
    let size = u128::from(by);
    let bits = 64 - (by - 1).leading_zeros();
    // Tries the shorter factor first.
    for shift in 0..bits {
        let whole = 1u128 << (64 + shift);
        let factor = whole.div_ceil(size);
        if factor < 1 << 64 && factor * size - whole <= 1u128 << shift {
            return (factor as u64, shift, false);
        }
    }
    let rest = (1u128 << 64) / size;
    let left = (1u128 << 64) % size;
    // The quotient of 2 to the power 64 + bits, one bit at a time.
    let (mut factor, mut left) = (rest, left);
    for _ in 0..bits {
        left *= 2;
        factor *= 2;
        if left >= size {
            left -= size;
            factor += 1;
        }
    }
    ((factor + 1) as u64, bits, true)
}

#[cfg(test)]
mod tests {
    use super::{signed_factor, unsigned_factor};

    #[test]
    fn factors_divide_like_the_processor() {
        let edges = [
            0,
            1,
            2,
            3,
            6,
            7,
            9,
            10,
            99,
            1 << 31,
            (1 << 32) + 5,
            i64::MAX - 1,
            i64::MAX,
        ];
        let divisors = [
            3,
            5,
            6,
            7,
            9,
            10,
            11,
            13,
            25,
            60,
            100,
            641,
            1000,
            1_000_003,
            i64::MAX,
        ];
        for by in divisors.into_iter().flat_map(|by| [by, -by]) {
            let (factor, shift) = signed_factor(by);
            for number in edges
                .into_iter()
                .flat_map(|n| [n, -n, by.wrapping_add(n), i64::MIN])
            {
                let mut high = ((i128::from(factor) * i128::from(number)) >> 64) as i64;
                if by > 0 && factor < 0 {
                    high = high.wrapping_add(number);
                } else if by < 0 && factor > 0 {
                    high = high.wrapping_sub(number);
                }
                let result = (high >> shift) + ((high >> shift) as u64 >> 63) as i64;
                assert_eq!(result, number / by, "{number} / {by}");
            }
        }
        for by in divisors {
            let by = by as u64;
            let (factor, shift, long) = unsigned_factor(by);
            for number in edges
                .into_iter()
                .flat_map(|n| [n as u64, !(n as u64), by + n as u64])
            {
                let high = ((u128::from(factor) * u128::from(number)) >> 64) as u64;
                let result = if long {
                    (((number - high) >> 1) + high) >> (shift - 1)
                } else {
                    high >> shift
                };
                assert_eq!(result, number / by, "{number} / {by}");
            }
        }
    }
}
