//! Compiles the emitter's WebAssembly functions to Thumb-2.
//!
//! A frame holds, from the stack pointer up: outgoing stack arguments, the
//! WebAssembly locals, the routine's own frame, and spilled operands.

use super::decode::Operation;
use super::encode::*;
use super::homes::{Home, Lives};
use crate::direct::wasm::encode::{Body, Signature, Type};
use crate::direct::wasm::graph::Space;
use std::collections::BTreeSet;

pub(crate) const GLOBALS: &str = "__fol_globals";
pub(crate) const CONSTANTS: &str = "__fol_constants";
pub(super) const ROUTINES: &str = "__fol_routines";
const POOL: [Reg; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const SAVED: std::ops::Range<Reg> = 4..12;
/// The registers for locals, which calls leave alone.
const HOMES: [Reg; 8] = [4, 5, 6, 7, 8, 9, 10, 11];
const INLINE_BYTES: u32 = 16;
const UNCHECKED_LEAF: u32 = 256;
const TOO_MANY: &str = "an operation needs too many registers";

/// One 32-bit part of an operand and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Half {
    Const(u32),
    Reg(Reg),
    Slot(u32),
    Local(u32),
    Frame(u32),
    Global(u32),
    Constant(u32),
    Truth(Cond),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    One(Half),
    Two(Half, Half),
    Four([Half; 4]),
}

impl Value {
    fn halves(self) -> impl Iterator<Item = Half> {
        let parts = match self {
            Self::One(half) => [Some(half), None, None, None],
            Self::Two(low, high) => [Some(low), Some(high), None, None],
            Self::Four(parts) => parts.map(Some),
        };
        parts.into_iter().flatten()
    }

    fn halves_mut(&mut self) -> impl Iterator<Item = &mut Half> {
        let parts = match self {
            Self::One(half) => [Some(half), None, None, None],
            Self::Two(low, high) => [Some(low), Some(high), None, None],
            Self::Four(parts) => parts.each_mut().map(Some),
        };
        parts.into_iter().flatten()
    }

    fn of(parts: &[Half]) -> Self {
        match *parts {
            [one] => Self::One(one),
            [low, high] => Self::Two(low, high),
            _ => Self::Four(std::array::from_fn(|at| parts[at])),
        }
    }
}

/// The functions a body may call and the stack limit it checks.
pub(super) struct Environment<'a> {
    pub types: &'a [Signature],
    pub functions: &'a [(String, u32)],
    pub copy: u32,
    pub fill: u32,
    pub stack_limit: Option<&'a str>,
}

struct Control {
    end: Label,
    start: Option<Label>,
    otherwise: Option<Label>,
    height: usize,
    reached: bool,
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
    homes: Vec<(u32, Type)>,
    local_base: u32,
    frame_base: u32,
    spill_base: u32,
    spills: Vec<bool>,
    calls: bool,
    /// The place of the frame that its first byte holds.
    frame_start: i64,
    /// What the function gives.
    results: Vec<Type>,
    /// The place of what the caller passes on the stack.
    above: u32,
    /// The registers of the parts of locals.
    registers: Vec<Option<Home>>,
    /// The places of the others in the frame.
    slots: Vec<u32>,
    /// Whether a local may be read before it is set.
    early: Vec<bool>,
}

fn words(kind: Type) -> u32 {
    match kind {
        Type::I32 | Type::F32 => 1,
        Type::I64 | Type::F64 => 2,
        Type::V128 => 4,
    }
}

/// The first argument word of each value: words 0 to 3 are registers and the
/// others are on the stack.
fn argument_words(kinds: &[Type]) -> (Vec<u32>, u32) {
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

/// A function to compile.
pub(super) struct Source<'a> {
    pub name: &'a str,
    pub signature: &'a Signature,
    pub body: &'a Body,
    pub operations: Vec<Operation>,
}

/// Compiles one function body.
pub(super) fn compile(
    environment: &Environment<'_>,
    source: &Source<'_>,
) -> Result<Assembled, String> {
    // Fewer locals in registers leave more of them to operations.
    const MOST_HOMES: [usize; 4] = [8, 6, 4, 0];
    let mut result = Err(String::new());
    for most in MOST_HOMES {
        // Where the caller expects more results is known when the frame is.
        result = compile_at(environment, source, most, 0);
        if let Ok((code, above)) = result {
            if argument_words(&source.signature.results).1 == 0 {
                return Ok(code);
            }
            return Ok(compile_at(environment, source, most, above)?.0);
        }
        if !matches!(&result, Err(error) if error.starts_with(TOO_MANY)) {
            break;
        }
    }
    result.map(|(code, _)| code)
}

fn compile_at(
    environment: &Environment<'_>,
    source: &Source<'_>,
    most: usize,
    above: u32,
) -> Result<(Assembled, u32), String> {
    let (name, signature) = (source.name, source.signature);
    let operations = source.operations.clone();
    let mut homes = Vec::new();
    let mut next = 0u32;
    for &kind in signature.params.iter().chain(&source.body.locals) {
        homes.push((next, kind));
        next += words(kind);
    }
    let stacked = |kind: u32| {
        let kind = &environment.types[kind as usize];
        argument_words(&kind.params)
            .1
            .max(argument_words(&kind.results).1)
    };
    let outgoing = operations
        .iter()
        .map(|operation| match operation {
            Operation::Call(index) => stacked(environment.functions[*index as usize].1),
            Operation::CallIndirect(kind) => stacked(*kind),
            _ => 0,
        })
        .max()
        .unwrap_or(0);
    let lives = Lives::of(&operations, homes.len(), signature.params.len());
    let sizes: Vec<u32> = homes.iter().map(|&(_, kind)| words(kind)).collect();
    let mut registers: Vec<Option<Home>> = Vec::new();
    for (home, (_, kind)) in lives.homes(&sizes, &HOMES[..most]).into_iter().zip(&homes) {
        match home {
            Some(parts) => registers.extend(parts.into_iter().map(Some)),
            None => registers.extend((0..words(*kind)).map(|_| None)),
        }
    }
    let mut slots = Vec::new();
    let mut count = 0;
    for register in &registers {
        slots.push(count);
        count += u32::from(register.is_none());
    }
    let frame_base = (4 * (outgoing + count)).next_multiple_of(8);
    let frame = source.body.frame.clone();
    let own = (frame.end - frame.start) as u32;
    let mut compiler = Compiler {
        environment,
        operations,
        at: 0,
        code: Code::default(),
        stack: Vec::new(),
        held: Vec::new(),
        held_slots: Vec::new(),
        used: registers
            .iter()
            .flatten()
            .map(|home| home.register)
            .collect(),
        controls: Vec::new(),
        homes,
        local_base: 4 * outgoing,
        frame_base,
        spill_base: frame_base + own,
        spills: Vec::new(),
        calls: false,
        frame_start: frame.start,
        results: signature.results.clone(),
        above,
        registers,
        slots,
        early: lives.early,
    };
    compiler.body()?;
    compiler
        .finish(name, signature)
        .map_err(|error| format!("{error} in '{name}'"))
}

impl Compiler<'_> {
    fn body(&mut self) -> Result<(), String> {
        let exit = self.code.fresh();
        self.controls.push(Control {
            end: exit,
            start: None,
            otherwise: None,
            height: 0,
            reached: false,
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
    fn finish(mut self, name: &str, signature: &Signature) -> Result<(Assembled, u32), String> {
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
                let own = self.registers[(home + part) as usize].map(|home| home.register);
                let register = if word < 4 {
                    word as Reg
                } else {
                    let register = own.unwrap_or(R12);
                    self.stack_access(false, register, frame + pushed + 4 * (word - 4));
                    register
                };
                match own {
                    Some(own) => self.code.mov(own, register),
                    None => self.stack_access(true, register, self.local_place(home + part)),
                }
            }
        }
        self.clear_locals(signature.params.len());
        self.code.append(body);
        self.code.move_stack(frame as i32);
        *saved.last_mut().expect("the return address is saved") = PC;
        self.code.pop(&saved);
        Ok((self.code.assemble(name)?, frame + pushed))
    }

    /// Zeroes the locals that may be read before the body sets them.
    fn clear_locals(&mut self, params: usize) {
        for local in params..self.homes.len() {
            if !self.early[local] {
                continue;
            }
            let (home, kind) = self.homes[local];
            for word in home..home + words(kind) {
                match self.register_of(Half::Local(word)) {
                    Some(register) => self.code.constant_any(register, 0),
                    None => {
                        self.code.constant_any(R0, 0);
                        self.stack_access(true, R0, self.local_place(word));
                    }
                }
            }
        }
    }

    /// The place in the frame of a part of a local without a register.
    fn local_place(&self, word: u32) -> u32 {
        self.local_base + 4 * self.slots[word as usize]
    }

    /// The register that holds an operand or a local now.
    fn register_of(&self, half: Half) -> Option<Reg> {
        match half {
            Half::Reg(register) => Some(register),
            Half::Local(word) => self.registers[word as usize].map(|home| home.register),
            _ => None,
        }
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
        let at = self.at.saturating_sub(1);
        let halves = self.stack.iter().flat_map(|value| value.halves());
        self.held.contains(&register)
            || self
                .registers
                .iter()
                .flatten()
                .any(|home| home.register == register && home.covers(at))
            || halves
                .into_iter()
                .any(|half| self.register_of(half) == Some(register))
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
                    .ok_or(TOO_MANY)?;
                self.spill(index);
                POOL.into_iter()
                    .find(|&register| !self.live(register))
                    .ok_or(TOO_MANY)?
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
        for part in 0..4 {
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
            self.move_parts(index, |_, half| matches!(half, Half::Local(_)))?;
            self.spill(index);
            self.release();
        }
        Ok(())
    }

    /// Moves the chosen parts of a stack entry to registers of their own. Making
    /// room for one may move another part of the same entry.
    fn move_parts(
        &mut self,
        index: usize,
        is_chosen: impl Fn(&Self, Half) -> bool,
    ) -> Result<(), String> {
        for part in 0..4 {
            let at = |stack: &[Value]| stack[index].halves().nth(part);
            if !at(&self.stack).is_some_and(|half| is_chosen(self, half)) {
                continue;
            }
            let register = self.allocate()?;
            let Some(half) = at(&self.stack) else {
                continue;
            };
            self.load_into(register, half);
            if let Some(half) = self.stack[index].halves_mut().nth(part) {
                *half = Half::Reg(register);
            }
        }
        Ok(())
    }

    /// Turns a pending comparison below the top `kept` operands into a number.
    fn settle_truth(&mut self, kept: usize) -> Result<(), String> {
        for index in 0..self.stack.len().saturating_sub(kept) {
            self.move_parts(index, |_, half| matches!(half, Half::Truth(_)))?;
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
            if let Half::Slot(slot) = half {
                self.held_slots.push(slot);
            }
            self.held.extend(self.register_of(half));
        }
        Ok(value)
    }

    fn pop_one(&mut self) -> Result<Half, String> {
        match self.pop()? {
            Value::One(half) => Ok(half),
            _ => Err("expected a 32-bit operand".to_string()),
        }
    }

    fn pop_two(&mut self) -> Result<(Half, Half), String> {
        match self.pop()? {
            Value::Two(low, high) => Ok((low, high)),
            _ => Err("expected a 64-bit operand".to_string()),
        }
    }

    fn pop_four(&mut self) -> Result<[Half; 4], String> {
        match self.pop()? {
            Value::Four(parts) => Ok(parts),
            _ => Err("expected a vector".to_string()),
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
            Half::Local(word) => match self.register_of(half) {
                Some(register) => self.code.mov(target, register),
                None => self.stack_access(false, target, self.local_place(word)),
            },
            Half::Frame(offset) => self.stack_address(target, self.frame_base + offset),
            Half::Global(offset) => self.code.address(target, format!("{GLOBALS}+{offset}")),
            Half::Constant(offset) => self.code.address(target, format!("{CONSTANTS}+{offset}")),
            Half::Truth(cond) => self.code.truth(target, cond),
        }
    }

    /// Gives a register that holds a part and that the operation may change.
    fn register(&mut self, half: Half) -> Result<Reg, String> {
        if let Half::Reg(register) = half {
            return Ok(register);
        }
        let register = self.allocate()?;
        self.fill(register, half);
        Ok(register)
    }

    /// Puts a part into a register, which may change the flags if nothing waits
    /// for them.
    fn fill(&mut self, target: Reg, half: Half) {
        let mut waiting = self.stack.iter().flat_map(|value| value.halves());
        let waits = waiting.any(|half| matches!(half, Half::Truth(_)));
        match half {
            Half::Const(value) if value < 256 && !waits => self.code.constant_any(target, value),
            _ => self.load_into(target, half),
        }
    }

    /// Gives a register that holds a part, which the operation leaves alone.
    fn read(&mut self, half: Half) -> Result<Reg, String> {
        match self.register_of(half) {
            Some(register) => Ok(register),
            None => self.register(half),
        }
    }

    /// The registers of the local that the next operation sets, if the parts can go
    /// there at once. Each part is written before `later` ones are read.
    fn destination<const N: usize>(&mut self, later: [&[Half]; N]) -> Option<[Reg; N]> {
        let next = self.operations.get(self.at)?;
        let (Operation::Set(local) | Operation::Tee(local)) = next else {
            return None;
        };
        let (home, kind) = self.homes[*local as usize];
        if words(kind) as usize != N {
            return None;
        }
        let mut targets = [R0; N];
        for (part, target) in targets.iter_mut().enumerate() {
            *target = self.registers[home as usize + part]?.register;
            let halves = self.stack.iter().flat_map(|value| value.halves());
            let mut others = halves.chain(later[part].iter().copied());
            if others.any(|half| self.register_of(half) == Some(*target)) {
                return None;
            }
        }
        self.held.extend(targets);
        Some(targets)
    }

    /// A register for the result of an instruction that reads `sources`.
    fn target(&mut self, sources: &[Half]) -> Result<Reg, String> {
        if let Some([register]) = self.destination([&[]]) {
            return Ok(register);
        }
        self.reused(sources)
    }

    /// The same without looking at what comes next.
    fn reused(&mut self, sources: &[Half]) -> Result<Reg, String> {
        let own = sources.iter().find_map(|half| match half {
            Half::Reg(register) => Some(*register),
            _ => None,
        });
        own.map_or_else(|| self.allocate(), Ok)
    }

    fn binary(&mut self, op: Op, left: Half, right: Half) -> Result<Half, String> {
        let target = self.destination([&[]]).map(|[target]| target);
        self.binary_into(op, left, right, target)
    }

    fn binary_into(
        &mut self,
        op: Op,
        left: Half,
        right: Half,
        target: Option<Reg>,
    ) -> Result<Half, String> {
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
            (Op::Add, Half::Constant(offset), Half::Const(more)) => {
                return Ok(Half::Constant(offset.wrapping_add(more)))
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
        let place = |this: &mut Self, sources: &[Half]| match target {
            Some(target) => Ok(target),
            None => this.reused(sources),
        };
        if let Half::Const(value) = left {
            let op = if op == Op::Sub { Op::Rsb } else { op };
            if Code::holds(op, value) {
                let source = self.read(right)?;
                let target = place(self, &[right])?;
                self.code.op_constant(op, false, target, source, value);
                return Ok(Half::Reg(target));
            }
        }
        let first = self.read(left)?;
        if let Half::Const(value) = right {
            if Code::holds(op, value) {
                let target = place(self, &[left])?;
                self.code.op_constant(op, false, target, first, value);
                return Ok(Half::Reg(target));
            }
        }
        let second = self.read(right)?;
        let target = place(self, &[left, right])?;
        self.code.op(op, target, first, second);
        Ok(Half::Reg(target))
    }

    /// Adds or subtracts two pairs.
    fn long_sum(&mut self, add: bool) -> Result<(), String> {
        let mut right = self.pop_two()?;
        let mut left = self.pop_two()?;
        if add && matches!(left.0, Half::Const(_)) {
            std::mem::swap(&mut left, &mut right);
        }
        let (first, second) = if add {
            (Op::Add, Op::Adc)
        } else {
            (Op::Sub, Op::Sbc)
        };
        let small = |half: Half| match half {
            Half::Const(value) if expandable(value).is_some() => Some(value),
            _ => None,
        };
        let one = (self.read(left.0)?, self.read(left.1)?);
        let values = (small(right.0), small(right.1));
        let mut other = (R12, R12);
        if values.0.is_none() {
            other.0 = self.read(right.0)?;
        }
        if values.1.is_none() {
            other.1 = self.read(right.1)?;
        }
        let targets = self.destination([&[left.1, right.1], &[]]);
        let [low, high] = match targets {
            Some(targets) if targets[0] != one.1 && targets[0] != other.1 => targets,
            _ => [self.reused(&[left.0])?, self.reused(&[left.1])?],
        };
        match values.0 {
            Some(value) => {
                self.code.op_constant(first, true, low, one.0, value);
            }
            None => self.code.op_flags(first, low, one.0, other.0),
        }
        match values.1 {
            Some(value) => {
                self.code.op_constant(second, false, high, one.1, value);
            }
            None => self.code.op_flags(second, high, one.1, other.1),
        }
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    fn long_product(&mut self) -> Result<(), String> {
        let right = self.pop_two()?;
        let left = self.pop_two()?;
        let first = self.read(left.0)?;
        let second = self.read(right.0)?;
        let mut added = Vec::new();
        for (factor, part) in [(first, right.1), (second, left.1)] {
            if part != Half::Const(0) {
                added.push((factor, self.read(part)?));
            }
        }
        let is_used = |register: Reg| {
            added
                .iter()
                .any(|&(one, two)| one == register || two == register)
        };
        let targets = self.destination([&[], &[]]);
        let [low, high] = match targets {
            Some([low, high]) if !is_used(low) && !is_used(high) => [low, high],
            _ => [self.allocate()?, self.allocate()?],
        };
        self.code.multiply_long(low, high, first, second);
        for (factor, part) in added {
            self.code.multiply_add(high, factor, part, high);
        }
        self.two(Half::Reg(low), Half::Reg(high));
        Ok(())
    }

    fn compare_word(&mut self, cond: Cond, left: Half, right: Half) -> Result<Half, String> {
        if let (Half::Const(value), false) = (left, matches!(right, Half::Const(_))) {
            return self.compare_word(exchanged(cond), right, Half::Const(value));
        }
        let left = self.read(left)?;
        if let Half::Const(value) = right {
            if self.code.compare_constant(left, value) {
                return Ok(Half::Truth(cond));
            }
        }
        let right = self.read(right)?;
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
                let low = self.read(left.0)?;
                let high = self.read(left.1)?;
                self.code.op_flags(Op::Orr, R12, low, high);
                return Ok(Half::Truth(cond));
            }
            let sides = [(left.0, right.0), (left.1, right.1)];
            let mut others = [None; 2];
            let mut firsts = [R0; 2];
            for (at, (one, other)) in sides.into_iter().enumerate() {
                firsts[at] = self.read(one)?;
                others[at] = match other {
                    Half::Const(value) if expandable(value).is_some() => None,
                    _ => Some(self.read(other)?),
                };
            }
            for (at, (_, other)) in sides.into_iter().enumerate() {
                if at == 1 {
                    self.code.when(Cond::Eq);
                }
                match (others[at], other) {
                    (Some(other), _) => self.code.compare(firsts[at], other),
                    (None, Half::Const(value)) => {
                        self.code.compare_constant(firsts[at], value);
                    }
                    _ => {}
                }
            }
            return Ok(Half::Truth(cond));
        }
        let (cond, left, right) = match cond {
            Cond::Gt | Cond::Le | Cond::Hi | Cond::Ls => (exchanged(cond), right, left),
            _ => (cond, left, right),
        };
        let low = self.read(left.0)?;
        let high = self.read(left.1)?;
        let small = |half: Half| match half {
            Half::Const(value) if expandable(value).is_some() => Some(value),
            _ => None,
        };
        let right_low = match small(right.0) {
            Some(_) => R12,
            None => self.read(right.0)?,
        };
        let right_high = match small(right.1) {
            Some(_) => R12,
            None => self.read(right.1)?,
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
            let source = self.read(value)?;
            let target = self.target(&[value])?;
            self.code.shift(kind, target, source, amount);
            self.one(Half::Reg(target));
            return Ok(());
        }
        let source = self.read(value)?;
        let by = self.read(amount)?;
        self.code.op_constant(Op::And, false, R12, by, 31);
        let target = self.target(&[value, amount])?;
        self.code.shift_by(kind, target, source, R12);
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
        let is_left = kind == Shift::Lsl;
        let (near, far) = if is_left { (low, high) } else { (high, low) };
        let source = self.read(near)?;
        let targets = self.destination([&[], &[]]);
        let (near_to, far_to) = match targets {
            Some([low, high]) if is_left => (Some(low), Some(high)),
            Some([low, high]) => (Some(high), Some(low)),
            None => (None, None),
        };
        // The far part is written while the near one is still needed.
        let far_to = far_to.filter(|&register| register != source);
        let near_to = near_to.filter(|_| far_to.is_some());
        let (near, far) = if amount >= 32 {
            let far = match far_to {
                Some(register) => register,
                None => self.allocate()?,
            };
            self.code.shift(kind, far, source, amount - 32);
            let rest = if kind == Shift::Asr {
                let rest = match near_to {
                    Some(register) => register,
                    None => self.reused(&[near])?,
                };
                self.code.shift(Shift::Asr, rest, source, 31);
                Half::Reg(rest)
            } else {
                Half::Const(0)
            };
            (rest, Half::Reg(far))
        } else {
            let (inner, back) = if is_left {
                (Shift::Lsl, Shift::Lsr)
            } else {
                (Shift::Lsr, Shift::Lsl)
            };
            let from = self.read(far)?;
            let far = match far_to {
                Some(register) => register,
                None => self.reused(&[far])?,
            };
            self.code.shift(inner, far, from, amount);
            self.code
                .op_shifted(Op::Orr, false, far, far, source, (back, 32 - amount));
            let to = match near_to {
                Some(register) => register,
                None => self.reused(&[near])?,
            };
            self.code.shift(kind, to, source, amount);
            (Half::Reg(to), Half::Reg(far))
        };
        if is_left {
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
        params: &[Type],
        results: &[Type],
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
                let register = match self.register_of(half) {
                    Some(register) => register,
                    None => {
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
        let (places, _) = argument_words(results);
        let given: Vec<(u32, usize)> = places
            .into_iter()
            .zip(results.iter().map(|&kind| words(kind) as usize))
            .collect();
        let taken = given
            .iter()
            .flat_map(|&(place, count)| place..place + count as u32);
        self.held = taken
            .filter(|&word| word < 4)
            .map(|word| word as Reg)
            .collect();
        let mut values = Vec::new();
        for (place, count) in given {
            let mut parts = Vec::new();
            for word in place..place + count as u32 {
                if word < 4 {
                    parts.push(Half::Reg(word as Reg));
                    continue;
                }
                let register = self.allocate()?;
                self.code.load(Access::Word, register, SP, 4 * (word - 4));
                parts.push(Half::Reg(register));
            }
            values.push(Value::of(&parts));
        }
        self.stack.extend(values);
        self.release();
        Ok(())
    }

    /// Puts the results of the function where its caller expects them.
    fn give_back(&mut self, results: &[Type]) -> Result<(), String> {
        let first = self.stack.len().checked_sub(results.len());
        let values = self.stack.split_off(first.ok_or("a result is missing")?);
        let mut moves = Vec::new();
        for (value, place) in values.iter().zip(argument_words(results).0) {
            for (word, half) in (place..).zip(value.halves()) {
                if word < 4 {
                    moves.push((word as Reg, half));
                    continue;
                }
                let register = match self.register_of(half) {
                    Some(register) => register,
                    None => {
                        self.load_into(R12, half);
                        R12
                    }
                };
                self.stack_access(true, register, self.above + 4 * (word - 4));
            }
        }
        self.move_all(moves);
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
        for (_, half) in &mut moves {
            if let Some(register) = self.register_of(*half) {
                *half = Half::Reg(register);
            }
        }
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
            self.fill(target, half);
        }
    }

    /// Calls a support function that takes and returns 64-bit values.
    fn support(&mut self, name: &str, count: usize) -> Result<(), String> {
        self.call(Some(name), &vec![Type::I64; count], &[Type::I64])
    }

    /// Copies or clears a short, fixed number of bytes in place.
    fn small_copy(&mut self, copy: bool) -> Result<bool, String> {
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
        Ok((self.read(address)?, 0))
    }

    /// The register and offset of a memory operation.
    fn place(&mut self, address: Half, offset: u32, size: u32) -> Result<(Reg, u32), String> {
        let address = match address {
            Half::Frame(_) | Half::Global(_) | Half::Constant(_) | Half::Const(_) => {
                self.binary(Op::Add, address, Half::Const(offset))?
            }
            other => {
                if offset + size < 4096 {
                    return Ok((self.read(other)?, offset));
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

    /// Branches out of blocks.
    fn branch(&mut self, depth: u32) -> Result<(), String> {
        let target = self.way(depth)?;
        self.code.branch(target);
        Ok(())
    }

    /// The label that a branch out of blocks goes to.
    fn way(&mut self, depth: u32) -> Result<Label, String> {
        let index = self.depth(depth)?;
        let control = &mut self.controls[index];
        control.reached |= control.start.is_none();
        Ok(control.start.unwrap_or(control.end))
    }

    /// Skips what follows a jump, up to the end of its block.
    fn skip_unreachable(&mut self) {
        let mut depth = 0;
        while let Some(operation) = self.operations.get(self.at) {
            match operation {
                Operation::Block | Operation::Loop | Operation::If => depth += 1,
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

    /// Closes a block.
    fn end(&mut self, falls_through: bool) {
        let Some(control) = self.controls.pop() else {
            return;
        };
        let open_if = control.otherwise.is_some();
        if let Some(label) = control.otherwise {
            self.code.place(label);
        }
        self.code.place(control.end);
        self.stack.truncate(control.height);
        if !falls_through && !control.reached && !open_if && !self.controls.is_empty() {
            self.skip_unreachable();
        }
    }

    fn open(&mut self) -> Result<Control, String> {
        self.settle_for_block()?;
        Ok(Control {
            end: self.code.fresh(),
            start: None,
            otherwise: None,
            height: self.stack.len(),
            reached: false,
        })
    }

    fn open_loop(&mut self) -> Result<(), String> {
        let mut control = self.open()?;
        let start = self.code.fresh();
        self.code.place(start);
        control.start = Some(start);
        self.controls.push(control);
        Ok(())
    }

    /// Branches on the operand on top of the stack being true.
    fn branch_when(&mut self, holds: bool, target: Label) -> Result<(), String> {
        let cond = match self.pop_one()? {
            Half::Truth(cond) => cond,
            half => {
                let register = self.read(half)?;
                self.code.compare_constant(register, 0);
                Cond::Ne
            }
        };
        let cond = if holds { cond } else { cond.inverted() };
        self.code.branch_if(cond, target);
        Ok(())
    }

    fn select(&mut self) -> Result<(), String> {
        let cond = match self.pop_one()? {
            Half::Truth(cond) => cond,
            half => {
                let register = self.read(half)?;
                self.code.compare_constant(register, 0);
                Cond::Ne
            }
        };
        let second = self.pop()?;
        let first = self.pop()?;
        let others: Vec<Half> = second.halves().collect();
        let all: Vec<Half> = first.halves().chain(second.halves()).collect();
        let targets: Vec<Reg> = match others.len() {
            1 => self.destination([&all[1..]]).map(Vec::from),
            2 => self
                .destination([&[all[1], all[2], all[3]], &all[2..]])
                .map(Vec::from),
            _ => None,
        }
        .unwrap_or_default();
        let mut chosen = Vec::new();
        for (part, (kept, other)) in first.halves().zip(others).enumerate() {
            if kept == other {
                chosen.push(kept);
                continue;
            }
            let other = match self.register_of(other) {
                Some(register) => register,
                None => {
                    let register = self.allocate()?;
                    self.load_into(register, other);
                    register
                }
            };
            let used = |register: Reg| {
                chosen
                    .iter()
                    .any(|&one| self.register_of(one) == Some(register))
            };
            let wanted = targets.get(part).filter(|&&target| !used(target));
            let target = match (wanted, kept) {
                (Some(&target), _) => target,
                (None, Half::Reg(register)) => register,
                _ => self.allocate()?,
            };
            if Half::Reg(target) != kept {
                self.load_into(target, kept);
            }
            self.code.when(cond.inverted());
            self.code.mov(target, other);
            chosen.push(Half::Reg(target));
        }
        self.stack.push(Value::of(&chosen));
        Ok(())
    }

    fn set_local(&mut self, local: u32, keep: bool) -> Result<(), String> {
        let (home, kind) = self.homes[local as usize];
        let own = home..home + words(kind);
        let registers: Vec<Option<Reg>> = own
            .clone()
            .map(|word| self.registers[word as usize].map(|home| home.register))
            .collect();
        let value = self.pop()?;
        for index in 0..self.stack.len() {
            self.move_parts(index, |this, half| {
                let held = this.register_of(half);
                let is_own = matches!(half, Half::Local(word) if own.contains(&word));
                is_own || (held.is_some() && registers.contains(&held))
            })?;
        }
        let mut kept = Vec::new();
        let mut moves = Vec::new();
        for ((word, register), half) in own.zip(registers).zip(value.halves()) {
            match register {
                Some(register) => {
                    moves.push((register, half));
                    kept.push(match half {
                        Half::Const(_) | Half::Frame(_) => half,
                        _ => Half::Local(word),
                    });
                }
                None => {
                    let register = self.read(half)?;
                    self.stack_access(true, register, self.local_place(word));
                    kept.push(match half {
                        Half::Const(_) | Half::Frame(_) => half,
                        _ if self.register_of(half) == Some(register) => half,
                        _ => Half::Reg(register),
                    });
                }
            }
        }
        self.move_all(moves);
        if keep {
            self.stack.push(Value::of(&kept));
        }
        Ok(())
    }

    fn operation(&mut self, operation: Operation) -> Result<(), String> {
        let kept = match operation {
            Operation::Narrow(_)
            | Operation::Wide(_)
            | Operation::Quad(_)
            | Operation::Place(..)
            | Operation::Get(_)
            | Operation::Set(_)
            | Operation::Tee(_) => usize::MAX,
            Operation::If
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
            Operation::Block => {
                let control = self.open()?;
                self.controls.push(control);
            }
            Operation::Loop => self.open_loop()?,
            Operation::If => {
                let condition = match self.pop_one()? {
                    half @ (Half::Truth(_) | Half::Const(_)) => half,
                    half => {
                        let register = self.read(half)?;
                        self.code.compare_constant(register, 0);
                        Half::Truth(Cond::Ne)
                    }
                };
                self.release();
                let mut control = self.open()?;
                let otherwise = self.code.fresh();
                control.otherwise = Some(otherwise);
                self.controls.push(control);
                self.one(condition);
                self.branch_when(false, otherwise)?;
            }
            Operation::Else => {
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
                let target = self.way(depth)?;
                self.branch_when(true, target)?;
            }
            Operation::BranchTable(depths) => {
                let number = self.pop_one()?;
                let number = self.read(number)?;
                let (last, others) = depths.split_last().ok_or("a table without ways")?;
                for (value, &depth) in (0..).zip(others) {
                    let target = self.way(depth)?;
                    if !self.code.compare_constant(number, value) {
                        let value = self.read(Half::Const(value))?;
                        self.code.compare(number, value);
                    }
                    self.code.branch_if(Cond::Eq, target);
                }
                self.branch(*last)?;
                self.skip_unreachable();
            }
            Operation::Return => {
                let results = self.results.clone();
                self.give_back(&results)?;
                self.branch(self.controls.len() as u32 - 1)?;
                self.skip_unreachable();
            }
            Operation::Call(index) => {
                let environment = self.environment;
                let (name, kind) = &environment.functions[index as usize];
                let kind = &environment.types[*kind as usize];
                self.call(Some(name), &kind.params, &kind.results)?;
            }
            Operation::CallIndirect(kind) => {
                let environment = self.environment;
                let kind = &environment.types[kind as usize];
                self.call(None, &kind.params, &kind.results)?;
            }
            Operation::Drop => {
                self.pop()?;
            }
            Operation::Select => self.select()?,
            Operation::Get(local) => {
                let (home, kind) = self.homes[local as usize];
                match words(kind) {
                    1 => self.one(Half::Local(home)),
                    2 => self.two(Half::Local(home), Half::Local(home + 1)),
                    _ => {
                        let parts = std::array::from_fn(|part| Half::Local(home + part as u32));
                        self.stack.push(Value::Four(parts));
                    }
                }
            }
            Operation::Set(local) => self.set_local(local, false)?,
            Operation::Tee(local) => self.set_local(local, true)?,
            Operation::Place(space, offset) => self.one(match space {
                Space::Constants => Half::Constant(offset as u32),
                Space::Data => Half::Global(offset as u32),
                Space::Code => return Err("a function has no place".to_string()),
                Space::Frame => Half::Frame((offset - self.frame_start) as u32),
            }),
            Operation::Copy | Operation::Fill => {
                let is_copy = operation == Operation::Copy;
                let environment = self.environment;
                let index = if is_copy {
                    environment.copy
                } else {
                    environment.fill
                };
                let size = self.stack.pop().ok_or("a size is missing")?;
                let value = if is_copy { None } else { self.stack.pop() };
                self.stack.push(size);
                let is_plain = value.is_none_or(|value| value == Value::One(Half::Const(0)));
                if !is_plain || !self.small_copy(is_copy)? {
                    self.stack.pop();
                    self.stack.extend(value.into_iter().chain([size]));
                    let (name, _) = &environment.functions[index as usize];
                    self.call(Some(name), &[Type::I32; 3], &[])?;
                }
            }
            Operation::Whole { from_wide, wide } => {
                if !from_wide {
                    self.numeric(0xbb)?;
                }
                self.support("__fol_f64_to_int", 1)?;
                if !wide {
                    self.numeric(0xa7)?;
                }
            }
            Operation::LoadQuad(offset) => {
                let address = self.pop_one()?;
                let (base, offset) = self.place(address, offset, 16)?;
                let mut parts = [Half::Const(0); 4];
                for (at, part) in (0..).zip(&mut parts) {
                    let register = self.allocate()?;
                    self.code
                        .load(Access::Word, register, base, offset + 4 * at);
                    *part = Half::Reg(register);
                }
                self.stack.push(Value::Four(parts));
            }
            Operation::StoreQuad(offset) => {
                let value = self.pop()?;
                let address = self.pop_one()?;
                let (base, offset) = self.place(address, offset, 16)?;
                for (at, half) in (0..).zip(value.halves()) {
                    let register = self.read(half)?;
                    self.code
                        .store(Access::Word, register, base, offset + 4 * at);
                }
            }
            Operation::Quad(value) => {
                let parts = std::array::from_fn(|at| Half::Const((value >> (32 * at)) as u32));
                self.stack.push(Value::Four(parts));
            }
            Operation::Lane { wide, lane } => {
                let parts = self.pop_four()?;
                let lane = usize::from(lane);
                if wide {
                    self.two(parts[2 * lane], parts[2 * lane + 1]);
                } else {
                    self.one(parts[lane]);
                }
            }
            Operation::Replace { wide, lane } => {
                let value = self.pop()?;
                let mut parts = self.pop_four()?;
                let first = usize::from(lane) * if wide { 2 } else { 1 };
                for (part, half) in parts[first..].iter_mut().zip(value.halves()) {
                    *part = half;
                }
                self.stack.push(Value::Four(parts));
            }
            Operation::Splat { wide } => {
                let value = self.pop()?;
                let halves: Vec<Half> = value.halves().collect();
                let mut parts = [Half::Const(0); 4];
                let filled = if wide { 2 } else { 1 };
                for (at, part) in parts.iter_mut().enumerate() {
                    let half = halves[at % filled];
                    *part = match half {
                        Half::Reg(register) if at >= filled => {
                            let other = self.allocate()?;
                            self.code.mov(other, register);
                            Half::Reg(other)
                        }
                        _ => half,
                    };
                }
                self.stack.push(Value::Four(parts));
            }
            Operation::Shuffle(lanes) => {
                let right = self.pop_four()?;
                let left = self.pop_four()?;
                let from = [left, right].concat();
                let mut parts = [Half::Const(0); 4];
                for (part, lanes) in parts.iter_mut().zip(lanes.chunks(4)) {
                    *part = self.pick_bytes(&from, lanes)?;
                }
                self.stack.push(Value::Four(parts));
            }
            Operation::Bits(number) => {
                let right = self.pop_four()?;
                let left = self.pop_four()?;
                let mut parts = [Half::Const(0); 4];
                for (at, part) in parts.iter_mut().enumerate() {
                    let op = match number {
                        78 => Op::And,
                        79 => Op::Bic,
                        80 => Op::Orr,
                        _ => Op::Eor,
                    };
                    *part = match (op, right[at]) {
                        (Op::Bic, Half::Const(value)) => {
                            self.binary(Op::And, left[at], Half::Const(!value))?
                        }
                        (Op::Bic, other) => {
                            let target = self.register(left[at])?;
                            let other = self.register(other)?;
                            self.code.op_wide(Op::Bic, target, target, other);
                            Half::Reg(target)
                        }
                        (_, other) => self.binary(op, left[at], other)?,
                    };
                }
                self.stack.push(Value::Four(parts));
            }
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
                if wide && whole {
                    let [low, high] = match self.destination([&[], &[]]) {
                        Some([low, high]) if low != base => [low, high],
                        _ => [self.allocate()?, self.allocate()?],
                    };
                    self.code.load(access, low, base, offset);
                    self.code.load(Access::Word, high, base, offset + 4);
                    self.two(Half::Reg(low), Half::Reg(high));
                    return Ok(());
                }
                let low = self.target(&[])?;
                self.code.load(access, low, base, offset);
                if wide {
                    let is_signed = matches!(access, Access::SignedByte | Access::SignedHalf);
                    self.extend(Half::Reg(low), is_signed)?;
                } else {
                    self.one(Half::Reg(low));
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
                    let register = self.read(half)?;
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

    /// A word of four bytes of others, which stay as they are.
    fn pick_bytes(&mut self, from: &[Half], lanes: &[u8]) -> Result<Half, String> {
        let source = from[usize::from(lanes[0] / 4)];
        let first = lanes[0] & !3;
        let is_run =
            |step: fn(u8) -> u8| (0..4).all(|at| lanes[usize::from(at)] == first + step(at));
        if is_run(|at| at) && !matches!(source, Half::Reg(_)) {
            return Ok(source);
        }
        if let Half::Const(value) = source {
            if lanes
                .iter()
                .all(|lane| from[usize::from(lane / 4)] == source)
            {
                let bytes = value.to_le_bytes();
                let bytes = std::array::from_fn(|at| bytes[usize::from(lanes[at] & 3)]);
                return Ok(Half::Const(u32::from_le_bytes(bytes)));
            }
        }
        let target = self.allocate()?;
        if is_run(|at| at) {
            self.load_into(target, source);
        } else if is_run(|at| 3 - at) {
            let source = self.read(source)?;
            self.code.reverse_bytes(target, source);
        } else {
            self.code.constant(target, 0);
            for (at, lane) in (0..).zip(lanes) {
                let source = self.read(from[usize::from(lane / 4)])?;
                self.code
                    .shift(Shift::Lsr, R12, source, u32::from(lane & 3) * 8);
                self.code.op_constant(Op::And, false, R12, R12, 255);
                self.code
                    .op_shifted(Op::Orr, false, target, target, R12, (Shift::Lsl, at * 8));
            }
        }
        Ok(Half::Reg(target))
    }

    /// Pushes a word widened to 64 bits.
    fn extend(&mut self, low: Half, signed: bool) -> Result<(), String> {
        let high = if signed {
            let source = self.read(low)?;
            let high = match self.destination([&[], &[low]]) {
                Some([_, high]) if high != source => high,
                _ => self.allocate()?,
            };
            self.code.shift(Shift::Asr, high, source, 31);
            Half::Reg(high)
        } else {
            Half::Const(0)
        };
        self.two(low, high);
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
                let sources = [left, right];
                let first = self.read(left)?;
                let second = self.read(right)?;
                let target = self.target(&sources)?;
                if code == 0x6c {
                    self.code.multiply(target, first, second);
                } else {
                    self.code.divide(target, first, second);
                }
                self.one(Half::Reg(target));
            }
            0x67 | 0x68 | 0xc0 | 0xc1 => {
                let half = self.pop_one()?;
                let source = self.read(half)?;
                let target = self.target(&[half])?;
                match code {
                    0x67 => self.code.leading_zeros(target, source),
                    0x68 => {
                        self.code.reverse_bits(target, source);
                        self.code.leading_zeros(target, target);
                    }
                    _ => self.code.extend_sign(target, source, code == 0xc0),
                }
                self.one(Half::Reg(target));
            }
            0x69 => {
                self.numeric(0xad)?;
                self.numeric(0x7b)?;
                self.numeric(0xa7)?;
            }
            0x6d | 0x6f | 0x70 => {
                let right = self.pop_one()?;
                let left = self.pop_one()?;
                let right = self.read(right)?;
                let left = self.read(left)?;
                if code == 0x70 {
                    self.code.divide(R12, left, right);
                } else {
                    self.code.divide_signed(R12, left, right);
                }
                let target = self.target(&[])?;
                if code == 0x6d {
                    self.code.mov(target, R12);
                } else {
                    self.code.multiply_subtract(target, R12, right, left);
                }
                self.one(Half::Reg(target));
            }
            0x77 | 0x78 => {
                let amount = self.pop_one()?;
                let value = self.pop_one()?;
                let source = self.read(value)?;
                let amount = match amount {
                    Half::Const(value) => {
                        let value = if code == 0x77 {
                            value.wrapping_neg()
                        } else {
                            value
                        };
                        self.register(Half::Const(value & 31))?
                    }
                    half => {
                        let amount = self.register(half)?;
                        if code == 0x77 {
                            self.code.op_constant(Op::Rsb, false, amount, amount, 0);
                        }
                        amount
                    }
                };
                let target = self.target(&[value])?;
                self.code.rotate_right(target, source, amount);
                self.one(Half::Reg(target));
            }
            0x8b => {
                let value = self.pop_one()?;
                let value = self.binary(Op::And, value, Half::Const(!(1 << 31)))?;
                self.one(value);
            }
            0x91 => {
                self.numeric(0xbb)?;
                self.numeric(0x9f)?;
                self.demote()?;
            }
            0x9f => self.support("__fol_f64_sqrt", 1)?,
            0xb2 | 0xb7 => {
                self.numeric(0xac)?;
                self.numeric(code + 2)?;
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
                let targets = self.destination([&[left.1, right.1], &[]]);
                let low = self.binary_into(op, left.0, right.0, targets.map(|[low, _]| low))?;
                // A part that needs no work stays where it is.
                let kept = self.register_of(low);
                let high_to = targets
                    .map(|[_, high]| high)
                    .filter(|&high| Some(high) != kept);
                let high = self.binary_into(op, left.1, right.1, high_to)?;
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
                        self.extend(half, true)?;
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
