//! Compiles the emitter's WebAssembly functions to Thumb-2.
//!
//! A frame holds, from the stack pointer up: outgoing stack arguments, the
//! WebAssembly locals, the routine's own frame, and spilled operands.

use super::decode::{decode, Operation};
use super::encode::*;
use crate::direct::wasm32::encode::{FuncType, ValType};
use std::collections::BTreeSet;

pub(crate) const GLOBALS: &str = "__fol_globals";
pub(super) const ROUTINES: &str = "__fol_routines";
const POOL: [Reg; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const SAVED: std::ops::Range<Reg> = 4..12;
const INLINE_BYTES: u32 = 16;
const UNCHECKED_LEAF: u32 = 256;

/// One 32-bit part of an operand and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Half {
    Const(u32),
    Reg(Reg),
    Slot(u32),
    Local(u32),
    Frame(u32),
    Global(u32),
    Truth(Cond),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    One(Half),
    Two(Half, Half),
}

impl Value {
    fn halves(self) -> impl Iterator<Item = Half> {
        let (first, second) = match self {
            Self::One(half) => (half, None),
            Self::Two(low, high) => (low, Some(high)),
        };
        std::iter::once(first).chain(second)
    }

    fn halves_mut(&mut self) -> impl Iterator<Item = &mut Half> {
        let (first, second) = match self {
            Self::One(half) => (half, None),
            Self::Two(low, high) => (low, Some(high)),
        };
        std::iter::once(first).chain(second)
    }
}

/// The functions a body may call and the stack limit it checks.
pub(super) struct Environment<'a> {
    pub types: &'a [FuncType],
    pub functions: &'a [(String, u32)],
    pub copy: u32,
    pub clear: u32,
    pub stack_limit: Option<&'a str>,
}

struct Control {
    end: Label,
    start: Option<Label>,
    otherwise: Option<Label>,
    height: usize,
    result: Option<ValType>,
    reached: bool,
    cases: Vec<Label>,
}

struct Compiler<'a> {
    environment: &'a Environment<'a>,
    operations: Vec<Operation>,
    at: usize,
    code: Code,
    stack: Vec<Value>,
    held: Vec<Reg>,
    held_slots: Vec<u32>,
    used: BTreeSet<Reg>,
    controls: Vec<Control>,
    homes: Vec<(u32, ValType)>,
    local_base: u32,
    frame_base: u32,
    spill_base: u32,
    spills: Vec<bool>,
    dispatch: Option<u32>,
    entry_case: Option<u32>,
    frame_local: Option<u32>,
    calls: bool,
}

fn words(kind: ValType) -> u32 {
    match kind {
        ValType::I32 | ValType::F32 => 1,
        ValType::I64 | ValType::F64 => 2,
    }
}

/// The first argument word of each value: words 0 to 3 are registers and the
/// others are on the stack.
fn argument_words(kinds: &[ValType]) -> (Vec<u32>, u32) {
    let mut next = 0u32;
    let places = kinds
        .iter()
        .map(|&kind| {
            let place = next.next_multiple_of(words(kind));
            next = place + words(kind);
            place
        })
        .collect();
    (places, next.saturating_sub(4))
}

const COMPARISONS: [Cond; 10] = [
    Cond::Eq,
    Cond::Ne,
    Cond::Lt,
    Cond::Lo,
    Cond::Gt,
    Cond::Hi,
    Cond::Le,
    Cond::Ls,
    Cond::Ge,
    Cond::Hs,
];

/// The same comparison with its operands exchanged.
fn exchanged(cond: Cond) -> Cond {
    match cond {
        Cond::Lt => Cond::Gt,
        Cond::Gt => Cond::Lt,
        Cond::Le => Cond::Ge,
        Cond::Ge => Cond::Le,
        Cond::Lo => Cond::Hi,
        Cond::Hi => Cond::Lo,
        Cond::Ls => Cond::Hs,
        Cond::Hs => Cond::Ls,
        other => other,
    }
}

/// Compiles one function body.
pub(super) fn compile(
    environment: &Environment<'_>,
    name: &str,
    signature: &FuncType,
    body: &[u8],
) -> Result<Assembled, String> {
    let (extra, operations) = decode(body)?;
    let mut homes = Vec::new();
    let mut next = 0u32;
    for &kind in signature.params.iter().chain(&extra) {
        homes.push((next, kind));
        next += words(kind);
    }
    let outgoing = operations
        .iter()
        .map(|operation| match operation {
            Operation::Call(index) => {
                let (_, kind) = environment.functions[*index as usize];
                argument_words(&environment.types[kind as usize].params).1
            }
            Operation::CallIndirect(kind) => {
                argument_words(&environment.types[*kind as usize].params).1
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0);
    let reserved = operations.iter().find_map(|operation| match operation {
        Operation::Reserve(size) => Some(*size),
        _ => None,
    });
    let frame_local = operations.windows(2).find_map(|pair| match pair {
        [Operation::Reserve(_), Operation::Set(local)] => Some(*local),
        _ => None,
    });
    let frame_base = (4 * (outgoing + next)).next_multiple_of(8);
    let mut compiler = Compiler {
        environment,
        dispatch: dispatch_local(&operations),
        operations,
        at: 0,
        code: Code::default(),
        stack: Vec::new(),
        held: Vec::new(),
        held_slots: Vec::new(),
        used: BTreeSet::new(),
        controls: Vec::new(),
        homes,
        local_base: 4 * outgoing,
        frame_base,
        spill_base: frame_base + reserved.unwrap_or(0),
        spills: Vec::new(),
        entry_case: None,
        frame_local,
        calls: reserved.is_some_and(|size| size > INLINE_BYTES),
    };
    compiler.body(signature)?;
    compiler
        .finish(name, signature, reserved)
        .map_err(|error| format!("{error} in '{name}'"))
}

/// Tells for each local whether a read may come before every write. A write in
/// a block counts for the rest of that block only.
fn read_early(operations: &[Operation], count: usize) -> Vec<bool> {
    let mut early = vec![false; count];
    let mut written = vec![false; count];
    let mut outer = Vec::new();
    for operation in operations {
        match operation {
            Operation::Block(_) | Operation::Loop | Operation::If(_) => outer.push(written.clone()),
            Operation::Else => {
                if let Some(before) = outer.last() {
                    written.clone_from(before);
                }
            }
            Operation::End => {
                if let Some(before) = outer.pop() {
                    written = before;
                }
            }
            Operation::Get(local) => early[*local as usize] |= !written[*local as usize],
            Operation::Set(local) | Operation::Tee(local) => written[*local as usize] = true,
            _ => {}
        }
    }
    early
}

/// The local that a dispatch loop reads to choose its next block.
fn dispatch_local(operations: &[Operation]) -> Option<u32> {
    let local = operations.windows(2).find_map(|pair| match pair {
        [Operation::Get(local), Operation::BranchTable(_)] => Some(*local),
        _ => None,
    })?;
    let reads = operations
        .iter()
        .filter(|operation| **operation == Operation::Get(local))
        .count();
    (reads == 1).then_some(local)
}

impl Compiler<'_> {
    fn body(&mut self, signature: &FuncType) -> Result<(), String> {
        let exit = self.code.fresh();
        self.controls.push(Control {
            end: exit,
            start: None,
            otherwise: None,
            height: 0,
            result: signature.results.first().copied(),
            reached: false,
            cases: Vec::new(),
        });
        while self.at < self.operations.len() {
            let operation = self.operations[self.at].clone();
            self.at += 1;
            self.release();
            self.operation(operation)?;
        }
        Ok(())
    }

    /// Adds the entry and exit code around the compiled body.
    fn finish(
        mut self,
        name: &str,
        signature: &FuncType,
        reserved: Option<u32>,
    ) -> Result<Assembled, String> {
        let mut saved: Vec<Reg> = self
            .used
            .iter()
            .copied()
            .filter(|register| SAVED.contains(register))
            .collect();
        let pushed = 4 * (saved.len() as u32 + 1);
        let locals = self.spill_base + 4 * self.spills.len() as u32;
        let frame = (locals + pushed).next_multiple_of(8) - pushed;

        let body = std::mem::take(&mut self.code);
        let mut entry = body.sibling();
        saved.push(LR);
        entry.push(&saved);
        if let Some(limit) = self.environment.stack_limit {
            if self.calls || frame + pushed > UNCHECKED_LEAF {
                let fits = entry.fresh();
                if frame < 4096 {
                    entry.offset(R12, SP, -(frame as i32));
                } else {
                    entry.constant(R12, frame);
                    entry.op_wide(Op::Sub, R12, SP, R12);
                }
                entry.address(LR, limit);
                entry.compare(R12, LR);
                entry.branch_if(Cond::Hs, fits);
                entry.trap();
                entry.place(fits);
            }
        }
        entry.move_stack(-(frame as i32));
        self.code = entry;

        let (places, _) = argument_words(&signature.params);
        for (index, &place) in places.iter().enumerate() {
            let (home, kind) = self.homes[index];
            for part in 0..words(kind) {
                let word = place + part;
                let register = if word < 4 {
                    word as Reg
                } else {
                    let offset = frame + pushed + 4 * (word - 4);
                    self.stack_access(false, R12, offset);
                    R12
                };
                self.stack_access(true, register, self.local_base + 4 * (home + part));
            }
        }
        self.clear_locals(signature.params.len());
        if let Some(size) = reserved {
            self.clear_frame(size);
        }
        self.code.append(body);
        self.code.move_stack(frame as i32);
        *saved.last_mut().expect("the return address is saved") = PC;
        self.code.pop(&saved);
        self.code.assemble(name)
    }

    /// Zeroes the locals that may be read before the body sets them.
    fn clear_locals(&mut self, params: usize) {
        let mut cleared = false;
        let early = read_early(&self.operations, self.homes.len());
        for local in params as u32..self.homes.len() as u32 {
            if !early[local as usize] || Some(local) == self.frame_local {
                continue;
            }
            if !cleared {
                self.code.constant_any(R0, 0);
                cleared = true;
            }
            let (home, kind) = self.homes[local as usize];
            for part in 0..words(kind) {
                self.stack_access(true, R0, self.local_base + 4 * (home + part));
            }
        }
    }

    fn clear_frame(&mut self, size: u32) {
        if size <= INLINE_BYTES {
            self.code.constant_any(R0, 0);
            for word in 0..size / 4 {
                self.stack_access(true, R0, self.frame_base + 4 * word);
            }
            return;
        }
        self.stack_address(R0, self.frame_base);
        self.code.constant_any(R1, size);
        let (name, _) = &self.environment.functions[self.environment.clear as usize];
        self.code.call(name.clone());
    }

    /// Loads or stores a word of the frame at any distance.
    fn stack_access(&mut self, store: bool, register: Reg, offset: u32) {
        let (base, offset) = if offset < 4096 {
            (SP, offset)
        } else {
            let base = if store && register == R12 { LR } else { R12 };
            self.code.constant(base, offset & !0xfff);
            self.code.op_wide(Op::Add, base, SP, base);
            (base, offset & 0xfff)
        };
        if store {
            self.code.store(Access::Word, register, base, offset);
        } else {
            self.code.load(Access::Word, register, base, offset);
        }
    }

    fn stack_address(&mut self, target: Reg, offset: u32) {
        if offset < 4096 {
            self.code.offset(target, SP, offset as i32);
        } else {
            self.code.constant(target, offset);
            self.code.op_wide(Op::Add, target, SP, target);
        }
    }

    /// Frees the places of the operands taken so far.
    fn release(&mut self) {
        self.held.clear();
        self.held_slots.clear();
    }

    fn live(&self, register: Reg) -> bool {
        self.held.contains(&register)
            || self
                .stack
                .iter()
                .flat_map(|value| value.halves())
                .any(|half| half == Half::Reg(register))
    }

    /// Picks a free register, spilling the oldest operand when none is left.
    fn allocate(&mut self) -> Result<Reg, String> {
        let register = match POOL.into_iter().find(|&register| !self.live(register)) {
            Some(register) => register,
            None => {
                let index = self
                    .stack
                    .iter()
                    .position(|value| value.halves().any(|half| matches!(half, Half::Reg(_))))
                    .ok_or("an operation needs too many registers")?;
                self.spill(index);
                POOL.into_iter()
                    .find(|&register| !self.live(register))
                    .ok_or("an operation needs too many registers")?
            }
        };
        self.held.push(register);
        self.used.insert(register);
        Ok(register)
    }

    fn free_slot(&mut self) -> u32 {
        let taken = |slot: u32, stack: &[Value]| {
            stack
                .iter()
                .flat_map(|value| value.halves())
                .any(|half| half == Half::Slot(slot))
        };
        let slot = (0..)
            .find(|slot| !self.held_slots.contains(slot) && !taken(*slot, &self.stack))
            .unwrap_or(0);
        if slot as usize >= self.spills.len() {
            self.spills.resize(slot as usize + 1, true);
        }
        slot
    }

    /// Moves the registers of a stack entry to the frame.
    fn spill(&mut self, index: usize) {
        for part in 0..2 {
            let half = self.stack[index].halves().nth(part);
            if let Some(Half::Reg(register)) = half {
                let slot = self.free_slot();
                self.stack_access(true, register, self.spill_base + 4 * slot);
                if let Some(half) = self.stack[index].halves_mut().nth(part) {
                    *half = Half::Slot(slot);
                }
            }
        }
    }

    /// Gives every operand a place that inner blocks leave alone.
    fn settle_for_block(&mut self) -> Result<(), String> {
        for index in 0..self.stack.len() {
            let mut value = self.stack[index];
            for half in value.halves_mut() {
                if matches!(half, Half::Local(_)) {
                    *half = Half::Reg(self.register(*half)?);
                }
            }
            self.stack[index] = value;
            self.spill(index);
            self.release();
        }
        Ok(())
    }

    /// Turns a pending comparison below the top `kept` operands into a number.
    fn settle_truth(&mut self, kept: usize) -> Result<(), String> {
        for index in 0..self.stack.len().saturating_sub(kept) {
            let mut value = self.stack[index];
            for half in value.halves_mut() {
                if let Half::Truth(cond) = *half {
                    let register = self.allocate()?;
                    self.code.truth(register, cond);
                    *half = Half::Reg(register);
                }
            }
            self.stack[index] = value;
        }
        Ok(())
    }

    /// Turns a pending comparison into a number and leaves other parts alone.
    fn steady(&mut self, half: Half) -> Result<Half, String> {
        match half {
            Half::Truth(_) => Ok(Half::Reg(self.register(half)?)),
            other => Ok(other),
        }
    }

    fn pop(&mut self) -> Result<Value, String> {
        let value = self.stack.pop().ok_or("an operand is missing")?;
        for half in value.halves() {
            match half {
                Half::Reg(register) => self.held.push(register),
                Half::Slot(slot) => self.held_slots.push(slot),
                _ => {}
            }
        }
        Ok(value)
    }

    fn pop_one(&mut self) -> Result<Half, String> {
        match self.pop()? {
            Value::One(half) => Ok(half),
            Value::Two(..) => Err("expected a 32-bit operand".to_string()),
        }
    }

    fn pop_two(&mut self) -> Result<(Half, Half), String> {
        match self.pop()? {
            Value::Two(low, high) => Ok((low, high)),
            Value::One(_) => Err("expected a 64-bit operand".to_string()),
        }
    }

    fn one(&mut self, half: Half) {
        self.stack.push(Value::One(half));
    }

    fn two(&mut self, low: Half, high: Half) {
        self.stack.push(Value::Two(low, high));
    }

    /// Puts a part into a given register without changing the flags.
    fn load_into(&mut self, target: Reg, half: Half) {
        match half {
            Half::Const(value) => self.code.constant(target, value),
            Half::Reg(register) => self.code.mov(target, register),
            Half::Slot(slot) => {
                self.stack_access(false, target, self.spill_base + 4 * slot);
            }
            Half::Local(word) => {
                self.stack_access(false, target, self.local_base + 4 * word);
            }
            Half::Frame(offset) => self.stack_address(target, self.frame_base + offset),
            Half::Global(offset) => self.code.address(target, format!("{GLOBALS}+{offset}")),
            Half::Truth(cond) => self.code.truth(target, cond),
        }
    }

    /// Gives a register that holds a part and that the operation may change.
    fn register(&mut self, half: Half) -> Result<Reg, String> {
        if let Half::Reg(register) = half {
            return Ok(register);
        }
        let register = self.allocate()?;
        match half {
            Half::Const(value) if value < 256 => self.code.constant_any(register, value),
            _ => self.load_into(register, half),
        }
        Ok(register)
    }

    fn binary(&mut self, op: Op, left: Half, right: Half) -> Result<Half, String> {
        if let (Half::Const(left), Half::Const(right)) = (left, right) {
            return Ok(Half::Const(match op {
                Op::And => left & right,
                Op::Orr => left | right,
                Op::Eor => left ^ right,
                Op::Add => left.wrapping_add(right),
                Op::Sub => left.wrapping_sub(right),
                _ => return Err("an operation cannot be folded".to_string()),
            }));
        }
        match (op, left, right) {
            (Op::Add, Half::Frame(offset), Half::Const(more)) => {
                return Ok(Half::Frame(offset.wrapping_add(more)))
            }
            (Op::Add, Half::Global(offset), Half::Const(more)) => {
                return Ok(Half::Global(offset.wrapping_add(more)))
            }
            (Op::Add | Op::Orr | Op::Eor | Op::Sub, other, Half::Const(0))
            | (Op::Add | Op::Orr | Op::Eor, Half::Const(0), other)
            | (Op::And, other, Half::Const(u32::MAX))
            | (Op::And, Half::Const(u32::MAX), other) => return Ok(other),
            (Op::And, _, Half::Const(0)) | (Op::And, Half::Const(0), _) => {
                return Ok(Half::Const(0))
            }
            _ => {}
        }
        if let Half::Const(value) = left {
            let target = self.register(right)?;
            let op = if op == Op::Sub { Op::Rsb } else { op };
            if self.code.op_constant(op, false, target, target, value) {
                return Ok(Half::Reg(target));
            }
        }
        let target = self.register(left)?;
        if let Half::Const(value) = right {
            if self.code.op_constant(op, false, target, target, value) {
                return Ok(Half::Reg(target));
            }
        }
        let right = self.register(right)?;
        self.code.op(op, target, target, right);
        Ok(Half::Reg(target))
    }

    /// Adds or subtracts two pairs.
    fn long_sum(&mut self, add: bool) -> Result<(), String> {
        let mut right = self.pop_two()?;
        let mut left = self.pop_two()?;
        if add && matches!(left.0, Half::Const(_)) {
            std::mem::swap(&mut left, &mut right);
        }
        let ((left_low, left_high), (right_low, right_high)) = (left, right);
        let (first, second) = if add {
            (Op::Add, Op::Adc)
        } else {
            (Op::Sub, Op::Sbc)
        };
        let low = self.register(left_low)?;
        let high = self.register(left_high)?;
        let small = |half: Half| match half {
            Half::Const(value) if expandable(value).is_some() => Some(value),
            _ => None,
        };
        let low_value = small(right_low);
        let high_value = small(right_high);
        let low_register = match low_value {
            Some(_) => R12,
            None => self.register(right_low)?,
        };
        let high_register = match high_value {
            Some(_) => R12,
            None => self.register(right_high)?,
        };
        match low_value {
            Some(value) => {
                self.code.op_constant(first, true, low, low, value);
            }
            None => self.code.op_flags(first, low, low, low_register),
        }
        match high_value {
            Some(value) => {
                self.code.op_constant(second, false, high, high, value);
            }
            None => self.code.op_flags(second, high, high, high_register),
        }
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    fn long_product(&mut self) -> Result<(), String> {
        let right = self.pop_two()?;
        let left = self.pop_two()?;
        let first = self.register(left.0)?;
        let second = self.register(right.0)?;
        let low = self.allocate()?;
        let high = self.allocate()?;
        self.code.multiply_long(low, high, first, second);
        for (factor, part) in [(first, right.1), (second, left.1)] {
            if part != Half::Const(0) {
                let part = self.register(part)?;
                self.code.multiply_add(high, factor, part, high);
            }
        }
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    fn compare_word(&mut self, cond: Cond, left: Half, right: Half) -> Result<Half, String> {
        if let (Half::Const(value), false) = (left, matches!(right, Half::Const(_))) {
            return self.compare_word(exchanged(cond), right, Half::Const(value));
        }
        let left = self.register(left)?;
        if let Half::Const(value) = right {
            if self.code.compare_constant(left, value) {
                return Ok(Half::Truth(cond));
            }
        }
        let right = self.register(right)?;
        self.code.compare(left, right);
        Ok(Half::Truth(cond))
    }

    fn compare_long(
        &mut self,
        cond: Cond,
        left: (Half, Half),
        right: (Half, Half),
    ) -> Result<Half, String> {
        let equality = matches!(cond, Cond::Eq | Cond::Ne);
        if left.1 == Half::Const(0) && right.1 == Half::Const(0) {
            let unsigned = match cond {
                Cond::Lt => Cond::Lo,
                Cond::Gt => Cond::Hi,
                Cond::Le => Cond::Ls,
                Cond::Ge => Cond::Hs,
                other => other,
            };
            return self.compare_word(unsigned, left.0, right.0);
        }
        if equality {
            if right == (Half::Const(0), Half::Const(0)) {
                let low = self.register(left.0)?;
                let high = self.register(left.1)?;
                self.code.op_flags(Op::Orr, low, low, high);
                return Ok(Half::Truth(cond));
            }
            let sides = [left.0, left.1, right.0, right.1];
            let mut registers = [0; 4];
            for (register, side) in registers.iter_mut().zip(sides) {
                *register = self.register(side)?;
            }
            self.code.compare(registers[0], registers[2]);
            self.code.when(Cond::Eq);
            self.code.compare(registers[1], registers[3]);
            return Ok(Half::Truth(cond));
        }
        let (cond, left, right) = match cond {
            Cond::Gt | Cond::Le | Cond::Hi | Cond::Ls => (exchanged(cond), right, left),
            _ => (cond, left, right),
        };
        let low = self.register(left.0)?;
        let high = self.register(left.1)?;
        let small = |half: Half| match half {
            Half::Const(value) if expandable(value).is_some() => Some(value),
            _ => None,
        };
        let right_low = match small(right.0) {
            Some(_) => R12,
            None => self.register(right.0)?,
        };
        let right_high = match small(right.1) {
            Some(_) => R12,
            None => self.register(right.1)?,
        };
        match small(right.0) {
            Some(value) => {
                self.code.compare_constant(low, value);
            }
            None => self.code.compare(low, right_low),
        }
        match small(right.1) {
            Some(value) => {
                self.code.op_constant(Op::Sbc, true, R12, high, value);
            }
            None => self.code.op_flags(Op::Sbc, R12, high, right_high),
        }
        Ok(Half::Truth(cond))
    }

    fn shift_word(&mut self, kind: Shift) -> Result<(), String> {
        let amount = self.pop_one()?;
        let value = self.pop_one()?;
        if let Half::Const(amount) = amount {
            let amount = amount & 31;
            if let (Half::Const(value), Shift::Lsl) = (value, kind) {
                self.one(Half::Const(value << amount));
                return Ok(());
            }
            let target = self.register(value)?;
            self.code.shift(kind, target, target, amount);
            self.one(Half::Reg(target));
            return Ok(());
        }
        let target = self.register(value)?;
        let amount = self.register(amount)?;
        self.code.op_constant(Op::And, false, amount, amount, 31);
        self.code.shift_by(kind, target, target, amount);
        self.one(Half::Reg(target));
        Ok(())
    }

    fn shift_long(&mut self, kind: Shift) -> Result<(), String> {
        let (amount, _) = self.pop_two()?;
        let (low, high) = self.pop_two()?;
        if let Half::Const(amount) = amount {
            return self.shift_long_by(kind, low, high, amount & 63);
        }
        let low = self.register(low)?;
        let high = self.register(high)?;
        let amount = self.register(amount)?;
        let other = self.allocate()?;
        let code = &mut self.code;
        code.op_constant(Op::And, false, amount, amount, 63);
        code.op_constant(Op::Rsb, false, R12, amount, 32);
        match kind {
            Shift::Lsl => {
                code.shift_by(Shift::Lsl, high, high, amount);
                code.shift_by(Shift::Lsr, other, low, R12);
                code.op(Op::Orr, high, high, other);
                code.offset(R12, amount, -32);
                code.shift_by(Shift::Lsl, other, low, R12);
                code.op(Op::Orr, high, high, other);
                code.shift_by(Shift::Lsl, low, low, amount);
            }
            Shift::Lsr => {
                code.shift_by(Shift::Lsr, low, low, amount);
                code.shift_by(Shift::Lsl, other, high, R12);
                code.op(Op::Orr, low, low, other);
                code.offset(R12, amount, -32);
                code.shift_by(Shift::Lsr, other, high, R12);
                code.op(Op::Orr, low, low, other);
                code.shift_by(Shift::Lsr, high, high, amount);
            }
            Shift::Asr => {
                code.shift_by(Shift::Lsr, low, low, amount);
                code.shift_by(Shift::Lsl, other, high, R12);
                code.op(Op::Orr, low, low, other);
                code.op_constant(Op::Sub, true, R12, amount, 32);
                code.shift_by(Shift::Asr, other, high, R12);
                code.when(Cond::Ge);
                code.mov(low, other);
                code.shift_by(Shift::Asr, high, high, amount);
            }
        }
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    fn shift_long_by(
        &mut self,
        kind: Shift,
        low: Half,
        high: Half,
        amount: u32,
    ) -> Result<(), String> {
        if amount == 0 {
            self.two(low, high);
            return Ok(());
        }
        let (near, far) = if kind == Shift::Lsl {
            (low, high)
        } else {
            (high, low)
        };
        let back = if kind == Shift::Lsl {
            Shift::Lsr
        } else {
            Shift::Lsl
        };
        let near = self.register(near)?;
        let (near, far) = if amount >= 32 {
            let far = near;
            let rest = if kind == Shift::Asr {
                let rest = self.allocate()?;
                self.code.shift(Shift::Asr, rest, near, 31);
                Half::Reg(rest)
            } else {
                Half::Const(0)
            };
            self.code.shift(kind, far, near, amount - 32);
            (rest, Half::Reg(far))
        } else {
            let far = self.register(far)?;
            let inner = if kind == Shift::Lsl {
                Shift::Lsl
            } else {
                Shift::Lsr
            };
            self.code.shift(inner, far, far, amount);
            self.code
                .op_shifted(Op::Orr, false, far, far, near, (back, 32 - amount));
            self.code.shift(kind, near, near, amount);
            (Half::Reg(near), Half::Reg(far))
        };
        if kind == Shift::Lsl {
            self.two(near, far);
        } else {
            self.two(far, near);
        }
        Ok(())
    }

    /// Rotates a pair by swapping its parts for 32 and shifting for the rest.
    fn rotate_long(&mut self, left: bool) -> Result<(), String> {
        let (amount, _) = self.pop_two()?;
        let (low, high) = self.pop_two()?;
        let low = self.register(low)?;
        let high = self.register(high)?;
        let amount = self.register(amount)?;
        let first = self.allocate()?;
        let second = self.allocate()?;
        let code = &mut self.code;
        if !left {
            code.op_constant(Op::Rsb, false, amount, amount, 0);
        }
        code.op_constant(Op::And, true, R12, amount, 32);
        code.mov(first, low);
        code.when(Cond::Ne);
        code.mov(low, high);
        code.when(Cond::Ne);
        code.mov(high, first);
        code.op_constant(Op::And, false, amount, amount, 31);
        code.op_constant(Op::Rsb, false, R12, amount, 32);
        code.shift_by(Shift::Lsr, first, high, R12);
        code.shift_by(Shift::Lsr, second, low, R12);
        code.shift_by(Shift::Lsl, low, low, amount);
        code.shift_by(Shift::Lsl, high, high, amount);
        code.op(Op::Orr, low, low, first);
        code.op(Op::Orr, high, high, second);
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    /// Counts zeros from the top, or from the bottom.
    fn count_zeros(&mut self, leading: bool) -> Result<(), String> {
        let (low, high) = self.pop_two()?;
        let low = self.register(low)?;
        let high = self.register(high)?;
        let (near, far) = if leading { (high, low) } else { (low, high) };
        if !leading {
            self.code.reverse_bits(near, near);
            self.code.reverse_bits(far, far);
        }
        self.code.leading_zeros(far, far);
        self.code.compare_constant(near, 0);
        self.code.leading_zeros(near, near);
        self.code.when(Cond::Eq);
        self.code.offset(near, far, 32);
        self.two(Half::Reg(near), Half::Const(0));
        Ok(())
    }

    /// Moves the arguments to where the callee expects them and calls it.
    fn call(
        &mut self,
        target: Option<&str>,
        params: &[ValType],
        result: Option<ValType>,
    ) -> Result<(), String> {
        self.calls = true;
        if target.is_none() {
            let index = self.pop_one()?;
            let index = self.register(index)?;
            self.code.address(LR, ROUTINES);
            self.code.load_indexed(LR, LR, index);
        }
        let first = self
            .stack
            .len()
            .checked_sub(params.len())
            .ok_or("an argument is missing")?;
        let arguments = self.stack.split_off(first);
        for index in 0..self.stack.len() {
            self.spill_beside(index, &arguments);
        }

        let (places, _) = argument_words(params);
        let mut moves = Vec::new();
        for (value, place) in arguments.iter().zip(places) {
            for (part, half) in value.halves().enumerate() {
                let word = place + part as u32;
                if word < 4 {
                    moves.push((word as Reg, half));
                    continue;
                }
                let register = match half {
                    Half::Reg(register) => register,
                    _ => {
                        self.load_into(R12, half);
                        R12
                    }
                };
                self.code.store(Access::Word, register, SP, 4 * (word - 4));
            }
        }
        self.move_all(moves);
        match target {
            Some(name) => self.code.call(name),
            None => self.code.call_register(LR),
        }
        self.release();
        match result.map(words) {
            Some(1) => self.one(Half::Reg(R0)),
            Some(_) => self.two(Half::Reg(R0), Half::Reg(R1)),
            None => {}
        }
        Ok(())
    }

    /// Spills an entry while the call's arguments still use their slots.
    fn spill_beside(&mut self, index: usize, arguments: &[Value]) {
        let kept = self.stack.len();
        self.stack.extend_from_slice(arguments);
        self.spill(index);
        self.stack.truncate(kept);
    }

    /// Does a set of register loads at once, breaking cycles through r12.
    fn move_all(&mut self, mut moves: Vec<(Reg, Half)>) {
        let (registers, others): (Vec<_>, Vec<_>) = moves
            .drain(..)
            .partition(|(_, half)| matches!(half, Half::Reg(_)));
        let mut pending: Vec<(Reg, Half)> = registers
            .into_iter()
            .filter(|&(target, half)| half != Half::Reg(target))
            .collect();
        while !pending.is_empty() {
            let ready = pending.iter().position(|&(target, _)| {
                pending.iter().all(|&(_, half)| half != Half::Reg(target))
            });
            match ready {
                Some(index) => {
                    let (target, half) = pending.remove(index);
                    self.load_into(target, half);
                }
                None => {
                    let blocked = pending[0].1;
                    self.load_into(R12, blocked);
                    pending[0].1 = Half::Reg(R12);
                }
            }
        }
        for (target, half) in others {
            self.load_into(target, half);
        }
    }

    /// Calls a support function that takes and returns 64-bit values.
    fn support(&mut self, name: &str, count: usize) -> Result<(), String> {
        self.call(Some(name), &vec![ValType::I64; count], Some(ValType::I64))
    }

    /// Copies or clears a short, fixed number of bytes in place.
    fn small_move(&mut self, index: u32) -> Result<bool, String> {
        let copy = index == self.environment.copy;
        if !copy && index != self.environment.clear {
            return Ok(false);
        }
        let Some(Value::One(Half::Const(size))) = self.stack.last().copied() else {
            return Ok(false);
        };
        if size > INLINE_BYTES {
            return Ok(false);
        }
        self.pop()?;
        let source = if copy { Some(self.pop_one()?) } else { None };
        let target = self.pop_one()?;
        if size == 0 {
            return Ok(true);
        }
        let source = source.map(|source| self.base(source, size)).transpose()?;
        let target = self.base(target, size)?;
        let value = if copy {
            self.allocate()?
        } else {
            self.register(Half::Const(0))?
        };
        let mut at = 0;
        while at < size {
            let (access, step) = match size - at {
                4.. => (Access::Word, 4),
                2..=3 => (Access::Half, 2),
                _ => (Access::Byte, 1),
            };
            if let Some((base, offset)) = source {
                self.code.load(access, value, base, offset + at);
            }
            self.code.store(access, value, target.0, target.1 + at);
            at += step;
        }
        Ok(true)
    }

    /// A register and offset for an address, with room for `size` more bytes.
    fn base(&mut self, address: Half, size: u32) -> Result<(Reg, u32), String> {
        if let Half::Frame(offset) = address {
            let offset = self.frame_base + offset;
            if offset + size < 4096 {
                return Ok((SP, offset));
            }
        }
        Ok((self.register(address)?, 0))
    }

    /// The register and offset of a memory operation.
    fn place(&mut self, address: Half, offset: u32, size: u32) -> Result<(Reg, u32), String> {
        let address = match address {
            Half::Frame(_) | Half::Global(_) | Half::Const(_) => {
                self.binary(Op::Add, address, Half::Const(offset))?
            }
            other => {
                if offset + size < 4096 {
                    return Ok((self.register(other)?, offset));
                }
                self.binary(Op::Add, other, Half::Const(offset))?
            }
        };
        self.base(address, size)
    }

    fn depth(&self, depth: u32) -> Result<usize, String> {
        (self.controls.len() - 1)
            .checked_sub(depth as usize)
            .ok_or_else(|| "a branch leaves the function".to_string())
    }

    /// Branches out of blocks, carrying the target's result.
    fn branch(&mut self, depth: u32) -> Result<(), String> {
        let index = self.depth(depth)?;
        let control = &mut self.controls[index];
        let (target, carries) = match control.start {
            Some(start) => (start, false),
            None => {
                control.reached = true;
                (control.end, control.result.is_some())
            }
        };
        if carries {
            let value = *self.stack.last().ok_or("a block result is missing")?;
            self.deliver(value);
        }
        self.code.branch(target);
        Ok(())
    }

    fn deliver(&mut self, value: Value) {
        let moves = value
            .halves()
            .enumerate()
            .map(|(index, half)| (index as Reg, half))
            .collect();
        self.move_all(moves);
    }

    /// Skips what follows a jump, up to the end of its block.
    fn skip_unreachable(&mut self) {
        let mut depth = 0;
        while let Some(operation) = self.operations.get(self.at) {
            match operation {
                Operation::Block(_) | Operation::Loop | Operation::If(_) => depth += 1,
                Operation::Else if depth == 0 => {
                    self.at += 1;
                    self.otherwise();
                    return;
                }
                Operation::End if depth == 0 => {
                    self.at += 1;
                    self.end(false);
                    return;
                }
                Operation::End => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
    }

    fn otherwise(&mut self) {
        let control = self.controls.last_mut().expect("else follows if");
        let label = control.otherwise.take();
        self.stack.truncate(control.height);
        if let Some(label) = label {
            self.code.place(label);
        }
    }

    /// Closes a block. Its result is in r0 and r1 afterwards.
    fn end(&mut self, falls_through: bool) {
        let Some(control) = self.controls.pop() else {
            return;
        };
        if falls_through && control.result.is_some() {
            if let Some(&value) = self.stack.last() {
                self.deliver(value);
            }
        }
        let open_if = control.otherwise.is_some();
        if let Some(label) = control.otherwise {
            self.code.place(label);
        }
        self.code.place(control.end);
        self.stack.truncate(control.height);
        match control.result.map(words) {
            Some(1) => self.one(Half::Reg(R0)),
            Some(_) => self.two(Half::Reg(R0), Half::Reg(R1)),
            None => {}
        }
        if !falls_through && !control.reached && !open_if && !self.controls.is_empty() {
            self.skip_unreachable();
        }
    }

    fn open(&mut self, result: Option<ValType>) -> Result<Control, String> {
        self.settle_for_block()?;
        Ok(Control {
            end: self.code.fresh(),
            start: None,
            otherwise: None,
            height: self.stack.len(),
            result,
            reached: false,
            cases: Vec::new(),
        })
    }

    /// Opens a loop. A dispatch loop starts at its first case, and its cases
    /// are reached by direct branches.
    fn open_loop(&mut self) -> Result<(), String> {
        let mut control = self.open(None)?;
        let blocks = self.operations[self.at..]
            .iter()
            .take_while(|operation| matches!(operation, Operation::Block(None)))
            .count();
        let table = self.at + blocks;
        let targets = match self.operations.get(table..table + 2) {
            Some([Operation::Get(local), Operation::BranchTable(targets)])
                if Some(*local) == self.dispatch =>
            {
                targets.clone()
            }
            _ => {
                let start = self.code.fresh();
                self.code.place(start);
                control.start = Some(start);
                self.controls.push(control);
                return Ok(());
            }
        };
        let labels: Vec<Label> = (0..blocks).map(|_| self.code.fresh()).collect();
        control.cases = targets
            .iter()
            .map(|&depth| {
                (blocks - 1)
                    .checked_sub(depth as usize)
                    .map(|index| labels[index])
                    .ok_or_else(|| "a dispatch case is outside its loop".to_string())
            })
            .collect::<Result<_, _>>()?;
        control.start = Some(Label(0));
        let entry = self
            .entry_case
            .take()
            .and_then(|case| control.cases.get(case as usize))
            .copied()
            .ok_or("a dispatch loop has no first case")?;
        self.controls.push(control);
        for label in labels {
            let mut inner = self.open(None)?;
            inner.end = label;
            inner.reached = true;
            self.controls.push(inner);
        }
        self.at = table + 2;
        self.code.branch(entry);
        self.skip_unreachable();
        Ok(())
    }

    /// Handles the store that chooses the next case of the dispatch loop.
    fn choose_case(&mut self) -> Result<(), String> {
        let value = self.pop_one()?;
        let Some(Operation::Branch(depth)) = self.operations.get(self.at).cloned() else {
            let Half::Const(case) = value else {
                return Err("a dispatch loop has no fixed first case".to_string());
            };
            self.entry_case = Some(case);
            return Ok(());
        };
        let Half::Const(case) = value else {
            return Err("a dispatch case is not fixed".to_string());
        };
        self.at += 1;
        let label = self.case(depth, case)?;
        self.code.branch(label);
        self.skip_unreachable();
        Ok(())
    }

    fn case(&self, depth: u32, case: u32) -> Result<Label, String> {
        self.controls[self.depth(depth)?]
            .cases
            .get(case as usize)
            .copied()
            .ok_or_else(|| "a dispatch case is missing".to_string())
    }

    /// Branches on the operand on top of the stack being true.
    fn branch_when(&mut self, holds: bool, target: Label) -> Result<(), String> {
        let cond = match self.pop_one()? {
            Half::Truth(cond) => cond,
            half => {
                let register = self.register(half)?;
                self.code.compare_constant(register, 0);
                Cond::Ne
            }
        };
        let cond = if holds { cond } else { cond.inverted() };
        self.code.branch_if(cond, target);
        Ok(())
    }

    fn select(&mut self) -> Result<(), String> {
        let next = self.operations.get(self.at..self.at + 2);
        let threaded = match (next, self.stack.as_slice()) {
            (
                Some([Operation::Set(local), Operation::Branch(depth)]),
                [.., Value::One(Half::Const(first)), Value::One(Half::Const(second)), _],
            ) if Some(*local) == self.dispatch => Some((*depth, *first, *second)),
            _ => None,
        };
        if let Some((depth, first, second)) = threaded {
            let first = self.case(depth, first)?;
            let second = self.case(depth, second)?;
            self.branch_when(true, first)?;
            self.pop()?;
            self.pop()?;
            self.code.branch(second);
            self.at += 2;
            self.skip_unreachable();
            return Ok(());
        }
        let cond = match self.pop_one()? {
            Half::Truth(cond) => cond,
            half => {
                let register = self.register(half)?;
                self.code.compare_constant(register, 0);
                Cond::Ne
            }
        };
        let second = self.pop()?;
        let first = self.pop()?;
        let mut chosen = Vec::new();
        for (kept, other) in first.halves().zip(second.halves()) {
            let target = match kept {
                Half::Reg(register) => register,
                _ => {
                    let register = self.allocate()?;
                    self.load_into(register, kept);
                    register
                }
            };
            let other = match other {
                Half::Reg(register) => register,
                _ => {
                    let register = self.allocate()?;
                    self.load_into(register, other);
                    register
                }
            };
            self.code.when(cond.inverted());
            self.code.mov(target, other);
            chosen.push(Half::Reg(target));
        }
        match chosen[..] {
            [half] => self.one(half),
            [low, high] => self.two(low, high),
            _ => {}
        }
        Ok(())
    }

    fn set_local(&mut self, local: u32, keep: bool) -> Result<(), String> {
        if Some(local) == self.frame_local {
            self.pop()?;
            return Ok(());
        }
        if Some(local) == self.dispatch && !keep {
            return self.choose_case();
        }
        let (home, _) = self.homes[local as usize];
        let mut value = self.pop()?;
        for index in 0..self.stack.len() {
            let mut entry = self.stack[index];
            for half in entry.halves_mut() {
                if matches!(half, Half::Local(word) if *word == home || *word == home + 1) {
                    *half = Half::Reg(self.register(*half)?);
                }
            }
            self.stack[index] = entry;
        }
        for (part, half) in value.halves_mut().enumerate() {
            let register = self.register(*half)?;
            self.stack_access(true, register, self.local_base + 4 * (home + part as u32));
            if !matches!(half, Half::Const(_) | Half::Frame(_)) {
                *half = Half::Reg(register);
            }
        }
        if keep {
            self.stack.push(value);
        }
        Ok(())
    }

    fn operation(&mut self, operation: Operation) -> Result<(), String> {
        let kept = match operation {
            Operation::Narrow(_) | Operation::Wide(_) => usize::MAX,
            Operation::If(_)
            | Operation::BranchIf(_)
            | Operation::Select
            | Operation::Drop
            | Operation::Numeric(0x45 | 0x50 | 0xa7 | 0xad) => 1,
            Operation::Numeric(0x46 | 0x47 | 0x51 | 0x52) => 2,
            _ => 0,
        };
        self.settle_truth(kept)?;
        match operation {
            Operation::Unreachable => {
                self.code.trap();
                self.skip_unreachable();
            }
            Operation::Block(result) => {
                let control = self.open(result)?;
                self.controls.push(control);
            }
            Operation::Loop => self.open_loop()?,
            Operation::If(result) => {
                let condition = match self.pop_one()? {
                    half @ (Half::Truth(_) | Half::Const(_)) => half,
                    half => {
                        let register = self.register(half)?;
                        self.code.compare_constant(register, 0);
                        Half::Truth(Cond::Ne)
                    }
                };
                self.release();
                let mut control = self.open(result)?;
                let otherwise = self.code.fresh();
                control.otherwise = Some(otherwise);
                self.controls.push(control);
                self.one(condition);
                self.branch_when(false, otherwise)?;
            }
            Operation::Else => {
                let control = self.controls.last().ok_or("else without if")?;
                if control.result.is_some() {
                    let value = *self.stack.last().ok_or("a block result is missing")?;
                    self.deliver(value);
                }
                let control = self.controls.last_mut().ok_or("else without if")?;
                control.reached = true;
                let end = control.end;
                self.code.branch(end);
                self.otherwise();
            }
            Operation::End => self.end(true),
            Operation::Branch(depth) => {
                self.branch(depth)?;
                self.skip_unreachable();
            }
            Operation::BranchIf(depth) => {
                let index = self.depth(depth)?;
                let control = &self.controls[index];
                if control.result.is_some() && control.start.is_none() {
                    let past = self.code.fresh();
                    self.branch_when(false, past)?;
                    self.branch(depth)?;
                    self.code.place(past);
                } else {
                    let target = control.start.unwrap_or(control.end);
                    self.controls[index].reached |= control.start.is_none();
                    self.branch_when(true, target)?;
                }
            }
            Operation::BranchTable(_) => {
                return Err("a branch table is outside a dispatch loop".to_string())
            }
            Operation::Return => {
                self.branch(self.controls.len() as u32 - 1)?;
                self.skip_unreachable();
            }
            Operation::Call(index) => {
                if !self.small_move(index)? {
                    let environment = self.environment;
                    let (name, kind) = &environment.functions[index as usize];
                    let kind = &environment.types[*kind as usize];
                    self.call(Some(name), &kind.params, kind.results.first().copied())?;
                }
            }
            Operation::CallIndirect(kind) => {
                let environment = self.environment;
                let kind = &environment.types[kind as usize];
                self.call(None, &kind.params, kind.results.first().copied())?;
            }
            Operation::Drop => {
                self.pop()?;
            }
            Operation::Select => self.select()?,
            Operation::Get(local) if Some(local) == self.frame_local => {
                self.one(Half::Frame(0));
            }
            Operation::Get(local) => {
                let (home, kind) = self.homes[local as usize];
                match words(kind) {
                    1 => self.one(Half::Local(home)),
                    _ => self.two(Half::Local(home), Half::Local(home + 1)),
                }
            }
            Operation::Set(local) => self.set_local(local, false)?,
            Operation::Tee(local) => self.set_local(local, true)?,
            Operation::GlobalGet(_) => {
                return Err("a WebAssembly global is not available".to_string())
            }
            Operation::GlobalSet(_) => {
                self.pop()?;
            }
            Operation::Reserve(_) => self.one(Half::Frame(0)),
            Operation::Address(offset) => self.one(Half::Global(offset)),
            Operation::Function(index) => {
                let register = self.allocate()?;
                let (name, _) = &self.environment.functions[index as usize];
                self.code.address(register, name.clone());
                self.one(Half::Reg(register));
            }
            Operation::Load {
                access,
                wide,
                whole,
                offset,
            } => {
                let size = if wide && whole { 8 } else { 4 };
                let address = self.pop_one()?;
                let (base, offset) = self.place(address, offset, size)?;
                let low = self.allocate()?;
                self.code.load(access, low, base, offset);
                if !wide {
                    self.one(Half::Reg(low));
                } else if whole {
                    let high = self.allocate()?;
                    self.code.load(Access::Word, high, base, offset + 4);
                    self.two(Half::Reg(low), Half::Reg(high));
                } else {
                    self.extend(
                        low,
                        matches!(access, Access::SignedByte | Access::SignedHalf),
                    )?;
                }
            }
            Operation::Store {
                access,
                wide,
                offset,
            } => {
                let value = self.pop()?;
                let address = self.pop_one()?;
                let (base, offset) = self.place(address, offset, if wide { 8 } else { 4 })?;
                for (part, half) in value.halves().enumerate() {
                    let register = self.register(half)?;
                    self.code
                        .store(access, register, base, offset + 4 * part as u32);
                }
            }
            Operation::Narrow(value) => self.one(Half::Const(value)),
            Operation::Wide(value) => {
                self.two(Half::Const(value as u32), Half::Const((value >> 32) as u32));
            }
            Operation::Numeric(code) => self.numeric(code)?,
        }
        Ok(())
    }

    /// Pushes a word widened to 64 bits.
    fn extend(&mut self, low: Reg, signed: bool) -> Result<(), String> {
        let high = if signed {
            let high = self.allocate()?;
            self.code.shift(Shift::Asr, high, low, 31);
            Half::Reg(high)
        } else {
            Half::Const(0)
        };
        self.two(Half::Reg(low), high);
        Ok(())
    }

    fn numeric(&mut self, code: u8) -> Result<(), String> {
        const ZERO: (Half, Half) = (Half::Const(0), Half::Const(0));
        match code {
            0x45 => {
                let half = self.pop_one()?;
                let truth = match half {
                    Half::Truth(cond) => Half::Truth(cond.inverted()),
                    half => self.compare_word(Cond::Eq, half, Half::Const(0))?,
                };
                self.one(truth);
            }
            0x46..=0x4f => {
                let cond = COMPARISONS[usize::from(code - 0x46)];
                let right = self.pop_one()?;
                let left = self.pop_one()?;
                let truth = match (left, right) {
                    (Half::Truth(held), Half::Const(0)) if code == 0x47 => Half::Truth(held),
                    (Half::Truth(held), Half::Const(0)) => Half::Truth(held.inverted()),
                    _ => {
                        let (left, right) = (self.steady(left)?, self.steady(right)?);
                        self.compare_word(cond, left, right)?
                    }
                };
                self.one(truth);
            }
            0x50..=0x52 => {
                let right = if code == 0x50 { ZERO } else { self.pop_two()? };
                let left = self.pop_two()?;
                let cond = if code == 0x52 { Cond::Ne } else { Cond::Eq };
                let truth = match (left, right) {
                    ((Half::Truth(held), Half::Const(0)), ZERO) if code == 0x52 => {
                        Half::Truth(held)
                    }
                    ((Half::Truth(held), Half::Const(0)), ZERO) => Half::Truth(held.inverted()),
                    _ => {
                        let left = (self.steady(left.0)?, left.1);
                        let right = (self.steady(right.0)?, right.1);
                        self.compare_long(cond, left, right)?
                    }
                };
                self.one(truth);
            }
            0x53..=0x5a => {
                let right = self.pop_two()?;
                let left = self.pop_two()?;
                let cond = COMPARISONS[usize::from(code - 0x51)];
                let truth = self.compare_long(cond, left, right)?;
                self.one(truth);
            }
            0x5b..=0x60 => {
                self.promote_pair()?;
                self.compare_floats(code - 0x5b)?;
            }
            0x61..=0x66 => self.compare_floats(code - 0x61)?,
            0x6a | 0x6b | 0x71 | 0x72 | 0x73 => {
                let op = match code {
                    0x6a => Op::Add,
                    0x6b => Op::Sub,
                    0x71 => Op::And,
                    0x72 => Op::Orr,
                    _ => Op::Eor,
                };
                let right = self.pop_one()?;
                let left = self.pop_one()?;
                let result = self.binary(op, left, right)?;
                self.one(result);
            }
            0x6c | 0x6e => {
                let right = self.pop_one()?;
                let left = self.pop_one()?;
                if let (0x6c, Half::Const(left), Half::Const(right)) = (code, left, right) {
                    self.one(Half::Const(left.wrapping_mul(right)));
                    return Ok(());
                }
                let right = self.register(right)?;
                let left = self.register(left)?;
                if code == 0x6c {
                    self.code.multiply(left, left, right);
                } else {
                    self.code.divide(left, left, right);
                }
                self.one(Half::Reg(left));
            }
            0x74 => self.shift_word(Shift::Lsl)?,
            0x75 => self.shift_word(Shift::Asr)?,
            0x76 => self.shift_word(Shift::Lsr)?,
            0x79 => self.count_zeros(true)?,
            0x7a => self.count_zeros(false)?,
            0x7b => self.support("__fol_popcount", 1)?,
            0x7c => self.long_sum(true)?,
            0x7d => self.long_sum(false)?,
            0x7e => self.long_product()?,
            0x7f => self.support("__fol_div_s", 2)?,
            0x80 => self.support("__fol_div_u", 2)?,
            0x81 => self.support("__fol_rem_s", 2)?,
            0x82 => self.support("__fol_rem_u", 2)?,
            0x83..=0x85 => {
                let op = [Op::And, Op::Orr, Op::Eor][usize::from(code - 0x83)];
                let right = self.pop_two()?;
                let left = self.pop_two()?;
                let low = self.binary(op, left.0, right.0)?;
                let high = self.binary(op, left.1, right.1)?;
                self.two(low, high);
            }
            0x86 => self.shift_long(Shift::Lsl)?,
            0x87 => self.shift_long(Shift::Asr)?,
            0x88 => self.shift_long(Shift::Lsr)?,
            0x89 => self.rotate_long(true)?,
            0x8a => self.rotate_long(false)?,
            0x8c => {
                let value = self.pop_one()?;
                let value = self.binary(Op::Eor, value, Half::Const(1 << 31))?;
                self.one(value);
            }
            0x92..=0x95 => {
                self.promote_pair()?;
                self.float_arithmetic(code - 0x92)?;
                self.demote()?;
            }
            0x99 | 0x9a => {
                let (low, high) = self.pop_two()?;
                let high = if code == 0x99 {
                    self.binary(Op::And, high, Half::Const(!(1 << 31)))?
                } else {
                    self.binary(Op::Eor, high, Half::Const(1 << 31))?
                };
                self.two(low, high);
            }
            0xa0..=0xa3 => self.float_arithmetic(code - 0xa0)?,
            0xa7 => {
                let (low, _) = self.pop_two()?;
                self.one(low);
            }
            0xac => {
                let half = self.pop_one()?;
                match half {
                    Half::Const(value) => {
                        self.two(half, Half::Const(((value as i32) >> 31) as u32));
                    }
                    _ => {
                        let low = self.register(half)?;
                        self.extend(low, true)?;
                    }
                }
            }
            0xad => {
                let half = self.pop_one()?;
                self.two(half, Half::Const(0));
            }
            0xb0 | 0xb1 => self.support("__fol_f64_to_int", 1)?,
            0xb4 => {
                self.support("__fol_int_to_f32", 1)?;
                self.numeric(0xa7)?;
            }
            0xb5 => {
                self.support("__fol_uint_to_f32", 1)?;
                self.numeric(0xa7)?;
            }
            0xb6 => self.demote()?,
            0xb9 => self.support("__fol_int_to_f64", 1)?,
            0xba => self.support("__fol_uint_to_f64", 1)?,
            0xbb => {
                self.numeric(0xad)?;
                self.support("__fol_f32_to_f64", 1)?;
            }
            0xbc..=0xbf => {}
            other => return Err(format!("operation {other:#x} is not available")),
        }
        Ok(())
    }

    fn demote(&mut self) -> Result<(), String> {
        self.support("__fol_f64_to_f32", 1)?;
        self.numeric(0xa7)
    }

    /// Widens the two 32-bit floats on top of the stack.
    fn promote_pair(&mut self) -> Result<(), String> {
        let top = self.stack.len() - 1;
        for _ in 0..2 {
            self.numeric(0xbb)?;
            self.stack.swap(top, top - 1);
        }
        Ok(())
    }

    fn float_arithmetic(&mut self, which: u8) -> Result<(), String> {
        let name = [
            "__fol_f64_add",
            "__fol_f64_sub",
            "__fol_f64_mul",
            "__fol_f64_div",
        ];
        self.support(name[usize::from(which)], 2)
    }

    /// Compares two 64-bit floats: equal, not equal, below, above, at most,
    /// at least. The support function gives 0, 1, 2 or 3 for equal, below,
    /// above and unordered.
    fn compare_floats(&mut self, which: u8) -> Result<(), String> {
        self.support("__fol_f64_compare", 2)?;
        let (order, _) = self.pop_two()?;
        let truth = match which {
            0 => self.compare_word(Cond::Eq, order, Half::Const(0))?,
            1 => self.compare_word(Cond::Ne, order, Half::Const(0))?,
            2 => self.compare_word(Cond::Eq, order, Half::Const(1))?,
            3 => self.compare_word(Cond::Eq, order, Half::Const(2))?,
            4 => self.compare_word(Cond::Ls, order, Half::Const(1))?,
            _ => {
                let order = self.binary(Op::And, order, Half::Const(1))?;
                self.compare_word(Cond::Eq, order, Half::Const(0))?
            }
        };
        self.one(truth);
        Ok(())
    }
}
