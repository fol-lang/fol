//! 64-bit RISC-V code for the instructions the x86-64 emitters and the runtime
//! use.
//!
//! Every x86-64 register has a fixed home, and rsp is sp itself. Return addresses
//! are pushed on entry, so frames keep their x86-64 layout and ra is free inside
//! a function. There are no flags here: an instruction whose flags are read keeps
//! its operands, moved to the top of the registers when they are narrow, and each
//! condition becomes one comparison of registers.

use super::aarch64::c_entry_symbol;
use super::boundary::{CBoundary, CShape};
use super::flags::{condition, Carry, Flags, Kind, CF, SF, ZF};
use super::{lp64d, Ordering};
use crate::direct::x86_64::places::{mark, place_of};
use asma::diag::AsmaError;
use asma::ir::{
    DataItem, Function, FunctionItem, Instruction, MemAddr, Operand, Reg, RegClass, RelocModifier,
    SymbolRef,
};
use asma::target::{CallingConv, TargetSpec};
use fol_types::tables::HashMap;
use std::fmt::Write as _;

/// The home of each general register by its x86-64 number.
const HOMES: [u8; 16] = [16, 13, 12, 9, 2, 8, 11, 10, 14, 15, 17, 28, 18, 19, 20, 21];
const RSP: u8 = 4;
const RBP: u8 = 5;

const ZERO: u8 = 0;
const RA: u8 = 1;
const SP: u8 = 2;
const RAX: u8 = HOMES[0];
const RDX: u8 = HOMES[2];
const RCX: u8 = HOMES[1];
/// Holds the address of a memory operand.
const ADDRESS: u8 = 5;
/// Hold what a condition computes.
const TEST: [u8; 2] = [6, RA];
/// Hold operands and results.
const LEFT: u8 = 7;
const RIGHT: u8 = 29;
/// Hold the operands of the last instruction whose flags are read.
const FLAGS: (u8, u8) = (30, 31);
/// Holds a result whose carry is an earlier one.
const RESULT: u8 = 22;
/// Hold values across the work of one instruction.
const SPARE: [u8; 5] = [23, 24, 25, 26, 27];
/// Floating-point registers that hold operands, and compared numbers.
const FLOAT: u8 = 26;
const COMPARED: (u8, u8) = (28, 29);

type Translated<T> = Result<T, String>;

/// A comparison that holds when its branch is taken.
#[derive(Clone, Copy)]
struct Compare {
    word: &'static str,
    left: u8,
    right: u8,
}

fn compare(word: &'static str, left: u8, right: u8) -> Compare {
    Compare { word, left, right }
}

impl Compare {
    fn opposite(self) -> Self {
        let word = match self.word {
            "beq" => "bne",
            "bne" => "beq",
            "blt" => "bge",
            "bge" => "blt",
            "bltu" => "bgeu",
            _ => "bltu",
        };
        Self { word, ..self }
    }
}

/// A line of a function before the distances of its branches are known.
enum Line {
    Text(String, usize),
    Label(String),
    Branch(Compare, String),
}

pub struct Options<'a> {
    pub ordering: Ordering,
    /// Whether a symbol is translated code rather than native code.
    pub translated: &'a dyn Fn(&str) -> bool,
    pub boundary: &'a CBoundary,
}

pub struct Translator<'a> {
    out: String,
    lines: Vec<Line>,
    options: &'a Options<'a>,
    naked: bool,
    next_label: usize,
    live: u8,
    kind: Option<Kind>,
    /// Whether the next instruction alone reads the flags of this one.
    is_fused: bool,
    /// The registers that hold the operands of the flags.
    pair: (u8, u8),
    depth: Option<i64>,
    /// The registers that have zeros above 32 bits, by their bits.
    clean: u32,
    /// The shape of the C call that comes next.
    c_call: Option<CShape>,
    adapters: Vec<String>,
}

fn is_stack(mem: &MemAddr) -> bool {
    let base = mem.base.as_ref();
    base.is_some_and(|base| base.id == RSP || base.id == RBP)
}

fn gpr(reg: &Reg) -> Translated<u8> {
    let home = HOMES.get(usize::from(reg.id)).copied();
    home.filter(|_| reg.class == RegClass::Gpr && !reg.high_byte)
        .ok_or_else(|| format!("register {reg} has no home"))
}

/// The home of the low half of a vector register.
fn low(reg: &Reg) -> Translated<u8> {
    match reg.id {
        id @ 0..=7 => Ok(id + 10),
        id @ 8..=15 => Ok(id - 8),
        _ => Err(format!("register {reg} has no home")),
    }
}

/// The home of its high half, which only the first eight have.
fn high(reg: &Reg) -> Translated<u8> {
    match reg.id {
        id @ 0..=7 => Ok(id + 18),
        _ => Err(format!("the high half of {reg} has no home")),
    }
}

fn width_of(operands: &[Operand]) -> Translated<u16> {
    let register = operands.iter().find_map(|operand| match operand {
        Operand::Reg(reg) if reg.class == RegClass::Gpr => Some(reg.width),
        _ => None,
    });
    let memory = operands.iter().find_map(|operand| match operand {
        Operand::Mem(mem) => mem.size_hint,
        _ => None,
    });
    register
        .or(memory)
        .ok_or_else(|| "an operand has no size".to_string())
}

fn fits(value: i64) -> bool {
    (-2048..2048).contains(&value)
}

macro_rules! put {
    ($self:ident, $($arg:tt)*) => {
        $self.lines.push(Line::Text(format!($($arg)*), 4))
    };
}

impl<'a> Translator<'a> {
    pub fn new(options: &'a Options<'a>) -> Self {
        Self {
            out: String::from(".arch riscv64\n.abi naked\n.section .text, align=16\n"),
            lines: Vec::new(),
            options,
            naked: false,
            next_label: 0,
            live: 0,
            kind: None,
            is_fused: false,
            pair: FLAGS,
            depth: None,
            clean: 0,
            c_call: None,
            adapters: Vec::new(),
        }
    }

    pub fn finish(mut self) -> String {
        for adapter in &self.adapters {
            self.out.push_str(adapter);
        }
        self.out
    }

    fn fresh_label(&mut self) -> String {
        self.next_label += 1;
        format!(".Lt{}", self.next_label)
    }

    fn label(&mut self, name: impl Into<String>) {
        self.lines.push(Line::Label(name.into()));
    }

    fn branch_to(&mut self, compare: Compare, label: &str) {
        self.lines.push(Line::Branch(compare, label.to_string()));
    }

    pub fn function(&mut self, func: &Function) -> Translated<()> {
        let flags = Flags::of(&func.items);
        let depths = super::depth::depths(&func.items);
        self.naked = func.sig.calling_conv == CallingConv::Naked;
        self.next_label = 0;
        self.lines.clear();
        self.clean = 0;
        let native = self.options.boundary.entries().get(&func.name);
        let export = if func.export && native.is_none() {
            ".export "
        } else {
            ""
        };
        let name = self.symbol(&func.name);
        if let Some(entry) = native {
            let from_c = if entry.export {
                func.name.clone()
            } else {
                c_entry_symbol(&func.name)
            };
            let adapter = lp64d::entry_adapter(&from_c, &entry.shape, &name, entry.export);
            self.adapters.push(adapter);
        }
        let _ = writeln!(self.out, "{export}fn {name}() {{");
        put!(self, "addi x2, x2, -8");
        put!(self, "sd x1, 0(x2)");

        let mut index = 0;
        while index < func.items.len() {
            self.live = flags.live_after[index];
            self.kind = flags.before[index];
            self.depth = depths[index];
            self.is_fused = func.items.get(index + 1).is_some_and(|next| {
                let reads =
                    matches!(next, FunctionItem::Inst(inst) if condition(&inst.mnemonic).is_some());
                reads && flags.live_after[index + 1] == 0
            });
            let reads_flags = self.pair;
            index += match &func.items[index] {
                FunctionItem::Label { name, .. } => {
                    match self.options.boundary.marked(name) {
                        Some(shape) => self.c_call = Some(shape),
                        None => {
                            self.label(name.clone());
                            self.clean = 0;
                        }
                    }
                    1
                }
                FunctionItem::Align { .. } => 1,
                FunctionItem::Data(_) => {
                    self.clean = 0;
                    self.encoded(&func.items[index..])?
                }
                FunctionItem::Inst(inst) => {
                    let earlier = &func.items[..index];
                    self.instruction(inst, earlier).map_err(|error| {
                        let text = asma::syntax::format_instruction(inst);
                        format!("{}: {text}: {error}", func.name)
                    })?;
                    self.clean = self.clean_after(inst);
                    1
                }
            };
            // Operands left in place serve the next instruction alone.
            if self.pair == reads_flags {
                self.pair = FLAGS;
            }
        }
        put!(self, "ebreak");
        self.write_lines();
        self.out.push_str("}\n");
        Ok(())
    }

    /// Writes the lines, with a jump for each branch that does not reach.
    fn write_lines(&mut self) {
        const REACH: i64 = 4000;
        let lines = std::mem::take(&mut self.lines);
        let mut is_far = vec![false; lines.len()];
        loop {
            let mut at = 0_i64;
            let mut places = Vec::with_capacity(lines.len());
            let mut labels: HashMap<&str, i64> = HashMap::default();
            for (line, is_far) in lines.iter().zip(&is_far) {
                places.push(at);
                at += match line {
                    Line::Text(_, size) => *size as i64,
                    Line::Branch(..) => 4 + 4 * i64::from(*is_far),
                    Line::Label(name) => {
                        labels.insert(name, at);
                        0
                    }
                };
            }
            let mut changed = false;
            for (number, line) in lines.iter().enumerate() {
                let Line::Branch(_, label) = line else {
                    continue;
                };
                let distance = labels.get(label.as_str()).map(|to| to - places[number]);
                if !is_far[number] && distance.is_none_or(|distance| distance.abs() > REACH) {
                    is_far[number] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (line, is_far) in lines.iter().zip(is_far) {
            let _ = match line {
                Line::Text(text, _) => writeln!(self.out, "    {text}"),
                Line::Label(name) => writeln!(self.out, "{name}:"),
                Line::Branch(one, label) if is_far => {
                    let skip = self.fresh_label();
                    let other = one.opposite();
                    let (word, left, right) = (other.word, other.left, other.right);
                    let _ = writeln!(self.out, "    {word} x{left}, x{right}, {skip}");
                    writeln!(self.out, "    j {label}\n{skip}:")
                }
                Line::Branch(one, label) => {
                    let (word, left, right) = (one.word, one.left, one.right);
                    writeln!(self.out, "    {word} x{left}, x{right}, {label}")
                }
            };
        }
    }

    /// Instructions the source spells as bytes. Returns the items they span.
    fn encoded(&mut self, items: &[FunctionItem]) -> Translated<usize> {
        let mut bytes = Vec::new();
        let mut count = 0;
        for item in items {
            match item {
                FunctionItem::Data(DataItem::U8(byte)) => bytes.push(*byte),
                FunctionItem::Data(DataItem::Bytes(more)) => bytes.extend(more),
                _ => break,
            }
            count += 1;
        }
        let mut rest = bytes.as_slice();
        while !rest.is_empty() {
            rest = match rest {
                // mov r64, fs:[0]
                [0x64, rex @ (0x48 | 0x4c), 0x8b, modrm, 0x25, 0, 0, 0, 0, rest @ ..] => {
                    let id = ((modrm >> 3) & 7) | if *rex == 0x4c { 8 } else { 0 };
                    put!(self, "mv x{}, x4", HOMES[usize::from(id)]);
                    rest
                }
                [0xf3, 0xa4, rest @ ..] => {
                    self.repeated(1, true);
                    rest
                }
                [0xf3, 0xaa, rest @ ..] => {
                    self.repeated(1, false);
                    rest
                }
                [0xf3, 0xab, rest @ ..] => {
                    self.repeated(4, false);
                    rest
                }
                // vfmadd213sd xmm0, xmm1, xmm2
                [0xc4, 0xe2, 0xf1, 0xa9, 0xc2, rest @ ..] => {
                    put!(self, "fmadd.d f10, f11, f10, f12");
                    rest
                }
                _ => return Err(format!("encoded instruction {rest:02x?}")),
            };
        }
        Ok(count)
    }

    /// A string instruction that copies or stores rcx elements upwards.
    fn repeated(&mut self, size: u8, copies: bool) {
        let (again, done) = (self.fresh_label(), self.fresh_label());
        let (load, store) = if size == 1 {
            ("lbu", "sb")
        } else {
            ("lw", "sw")
        };
        let (from, to) = (HOMES[6], HOMES[7]);
        let value = if copies { LEFT } else { RAX };
        self.label(again.clone());
        self.branch_to(compare("beq", RCX, ZERO), &done);
        if copies {
            put!(self, "{load} x{value}, 0(x{from})");
            put!(self, "addi x{from}, x{from}, {size}");
        }
        put!(self, "{store} x{value}, 0(x{to})");
        put!(self, "addi x{to}, x{to}, {size}");
        put!(self, "addi x{RCX}, x{RCX}, -1");
        put!(self, "j {again}");
        self.label(done);
    }

    fn mov(&mut self, dst: u8, src: u8) {
        if dst != src {
            put!(self, "mv x{dst}, x{src}");
        }
    }

    fn mov_imm(&mut self, dst: u8, value: i64) {
        let size = match value {
            value if fits(value) => 4,
            value if i32::try_from(value).is_ok() => 8,
            _ => 32,
        };
        self.lines
            .push(Line::Text(format!("li x{dst}, {value}"), size));
    }

    fn add_imm(&mut self, dst: u8, src: u8, value: i64) {
        if value == 0 {
            self.mov(dst, src);
        } else if fits(value) {
            put!(self, "addi x{dst}, x{src}, {value}");
        } else {
            self.mov_imm(TEST[0], value);
            put!(self, "add x{dst}, x{src}, x{}", TEST[0]);
        }
    }

    /// The clean registers after an instruction. One of 32 bits clears the rest of
    /// the register that it writes.
    fn clean_after(&self, inst: &Instruction) -> u32 {
        let bit = |reg: &Reg| gpr(reg).map_or(0, |home| 1 << home);
        let written = |at: usize| match inst.operands.get(at) {
            Some(Operand::Reg(reg)) => Some(reg),
            _ => None,
        };
        match inst.mnemonic.as_str() {
            "cmp" | "test" | "push" | "bt" | "jmp" | "nop" => return self.clean,
            word if word.starts_with('j') => return self.clean,
            "call" | "syscall" | "cpuid" | "xgetbv" | "cmpxchg" => return 0,
            "mul" | "div" | "idiv" | "imul" if inst.operands.len() == 1 => {
                return self.clean & !(1 << RAX | 1 << RDX);
            }
            "cbw" | "cwde" | "cdqe" => return self.clean & !(1 << RAX),
            "cwd" | "cdq" | "cqo" => return self.clean & !(1 << RDX),
            _ => {}
        }
        let mut clean = self.clean;
        for reg in [0, 1].into_iter().filter_map(written) {
            let is_second = inst.operands.first() != Some(&Operand::Reg(reg.clone()));
            if is_second && !matches!(inst.mnemonic.as_str(), "xchg" | "xadd") {
                continue;
            }
            match reg.width {
                32 => clean |= bit(reg),
                64 => clean &= !bit(reg),
                _ => {}
            }
        }
        clean
    }

    /// Whether an operand of 32 bits has zeros above them when it was read.
    fn is_clean(&self, operand: &Operand) -> bool {
        match operand {
            Operand::Reg(reg) => gpr(reg).is_ok_and(|home| self.has_zeros_above(home)),
            Operand::Mem(_) => true,
            _ => false,
        }
    }

    fn has_zeros_above(&self, register: u8) -> bool {
        register == ZERO || self.clean >> register & 1 == 1
    }

    /// Clears the bits of a value above a width.
    fn clear_above(&mut self, dst: u8, src: u8, width: u16) {
        match width {
            64 => self.mov(dst, src),
            8 => put!(self, "andi x{dst}, x{src}, 255"),
            _ => {
                put!(self, "slli x{dst}, x{src}, {}", 64 - width);
                put!(self, "srli x{dst}, x{dst}, {}", 64 - width);
            }
        }
    }

    fn extend_sign(&mut self, dst: u8, src: u8, width: u16) {
        match width {
            64 => self.mov(dst, src),
            32 => put!(self, "addiw x{dst}, x{src}, 0"),
            _ => {
                put!(self, "slli x{dst}, x{src}, {}", 64 - width);
                put!(self, "srai x{dst}, x{dst}, {}", 64 - width);
            }
        }
    }

    fn symbol_address(&mut self, dst: u8, symbol: &str, offset: i64) {
        self.lines
            .push(Line::Text(format!("la x{dst}, @{symbol}"), 8));
        self.add_imm(dst, dst, offset);
    }

    /// Puts the address of a memory operand into a register.
    fn address(&mut self, dst: u8, mem: &MemAddr) -> Translated<()> {
        if let Some(symbol) = &mem.symbol {
            if !mem.rip_relative || mem.base.is_some() || mem.index.is_some() {
                return Err("absolute symbol address".to_string());
            }
            self.symbol_address(dst, &symbol.name, mem.disp + symbol.addend);
            return Ok(());
        }
        let base = mem.base.as_ref().map(gpr).transpose()?;
        let Some(index) = &mem.index else {
            match base {
                Some(base) => self.add_imm(dst, base, mem.disp),
                None => self.mov_imm(dst, mem.disp),
            }
            return Ok(());
        };
        let index = gpr(index)?;
        let shift = mem.scale.trailing_zeros();
        let scaled = if shift == 0 { index } else { ADDRESS };
        if shift > 0 {
            put!(self, "slli x{ADDRESS}, x{index}, {shift}");
        }
        put!(self, "add x{dst}, x{}, x{scaled}", base.unwrap_or(ZERO));
        self.add_imm(dst, dst, mem.disp);
        Ok(())
    }

    /// The operand text of a memory access, with room for `more` bytes behind it.
    fn place(&mut self, mem: &MemAddr, more: i64) -> Translated<(u8, i64)> {
        if let (Some(base), None, None) = (&mem.base, &mem.index, &mem.symbol) {
            if fits(mem.disp) && fits(mem.disp + more) {
                return Ok((gpr(base)?, mem.disp));
            }
        }
        if let (Some(_), Some(_), None, true) = (
            &mem.base,
            &mem.index,
            &mem.symbol,
            fits(mem.disp) && fits(mem.disp + more),
        ) {
            let bare = MemAddr {
                disp: 0,
                ..mem.clone()
            };
            self.address(ADDRESS, &bare)?;
            return Ok((ADDRESS, mem.disp));
        }
        self.address(ADDRESS, mem)?;
        Ok((ADDRESS, 0))
    }

    fn ordered(&self, mem: &MemAddr) -> bool {
        match self.options.ordering {
            Ordering::Symbols => mem.symbol.is_some(),
            Ordering::Shared => !is_stack(mem),
        }
    }

    /// Loads a value of up to 64 bits, extended with zeros.
    fn load(&mut self, dst: u8, mem: &MemAddr, width: u16) -> Translated<()> {
        let (base, disp) = self.place(mem, 0)?;
        let word = match width {
            8 => "lbu",
            16 => "lhu",
            32 => "lwu",
            64 => "ld",
            _ => return Err(format!("load of {width} bits")),
        };
        put!(self, "{word} x{dst}, {disp}(x{base})");
        if self.ordered(mem) {
            put!(self, "fence");
        }
        Ok(())
    }

    fn store(&mut self, src: u8, mem: &MemAddr, width: u16) -> Translated<()> {
        let (base, disp) = self.place(mem, 0)?;
        if self.ordered(mem) {
            put!(self, "fence");
        }
        let word = match width {
            8 => "sb",
            16 => "sh",
            32 => "sw",
            64 => "sd",
            _ => return Err(format!("store of {width} bits")),
        };
        put!(self, "{word} x{src}, {disp}(x{base})");
        Ok(())
    }

    /// A register that holds an operand, which may have anything above its width in
    /// a register and has zeros there otherwise.
    fn read(&mut self, operand: &Operand, width: u16, scratch: u8) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) if reg.high_byte => {
                put!(
                    self,
                    "srli x{scratch}, x{}, 8",
                    HOMES[usize::from(reg.id & 3)]
                );
                Ok(scratch)
            }
            Operand::Reg(reg) => gpr(reg),
            Operand::Mem(mem) => {
                self.load(scratch, mem, width)?;
                Ok(scratch)
            }
            Operand::Imm(0) => Ok(ZERO),
            Operand::Imm(value) => {
                let value = if width == 64 {
                    *value
                } else {
                    i64::from(*value as u32)
                };
                self.mov_imm(scratch, value);
                Ok(scratch)
            }
            other => Err(format!("operand {other:?}")),
        }
    }

    /// Like read, with the operand extended to 64 bits.
    fn read_wide(
        &mut self,
        operand: &Operand,
        width: u16,
        signed: bool,
        scratch: u8,
    ) -> Translated<u8> {
        let source = self.read(operand, width, scratch)?;
        if width == 64 || source == ZERO {
            return Ok(source);
        }
        if signed {
            self.extend_sign(scratch, source, width);
        } else if self.is_clean(operand) && (width == 32 || matches!(operand, Operand::Mem(_))) {
            return Ok(source);
        } else {
            self.clear_above(scratch, source, width);
        }
        Ok(scratch)
    }

    /// Writes a result that may have anything above its width.
    fn write(&mut self, operand: &Operand, src: u8, width: u16) -> Translated<()> {
        match operand {
            Operand::Reg(reg) => {
                let dst = gpr(reg)?;
                if width >= 32 {
                    if width == 32 && HOMES.contains(&src) && self.has_zeros_above(src) {
                        self.mov(dst, src);
                    } else {
                        self.clear_above(dst, src, width);
                    }
                    return Ok(());
                }
                let [_, kept, part, ..] = SPARE;
                self.clear_above(part, src, width);
                if width == 8 {
                    put!(self, "andi x{kept}, x{dst}, -256");
                } else {
                    put!(self, "srli x{kept}, x{dst}, {width}");
                    put!(self, "slli x{kept}, x{kept}, {width}");
                }
                put!(self, "or x{dst}, x{kept}, x{part}");
                Ok(())
            }
            Operand::Mem(mem) => self.store(src, mem, width),
            other => Err(format!("destination {other:?}")),
        }
    }

    /// The register an operation may put its result into directly.
    fn target(operand: &Operand, width: u16) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) if width >= 32 => gpr(reg),
            _ => Ok(LEFT),
        }
    }

    /// Ends an operation whose result is in its target. A clean one has zeros
    /// above 32 bits.
    fn settle(&mut self, operand: &Operand, result: u8, width: u16, clean: bool) -> Translated<()> {
        match operand {
            Operand::Reg(reg) if width >= 32 && gpr(reg)? == result => {
                if width == 32 && !clean {
                    self.clear_above(result, result, 32);
                }
                Ok(())
            }
            _ => self.write(operand, result, width),
        }
    }

    /// Keeps the operands of an addition, subtraction or comparison that puts its
    /// result into `dst`.
    fn keep(&mut self, left: u8, right: u8, width: u16, dst: u8) {
        if width < 64 {
            for (to, from) in [(FLAGS.0, left), (FLAGS.1, right)] {
                put!(self, "slli x{to}, x{from}, {}", 64 - width);
            }
            self.pair = FLAGS;
            return;
        }
        let stays = |one: u8, is_fused: bool| is_fused && (one == ZERO || one != dst);
        let mut pair = FLAGS;
        if stays(left, self.is_fused) {
            pair.0 = left;
        } else {
            self.mov(FLAGS.0, left);
        }
        if stays(right, self.is_fused) {
            pair.1 = right;
        } else {
            self.mov(FLAGS.1, right);
        }
        self.pair = pair;
    }

    /// Keeps a result for its flags.
    fn keep_result(&mut self, value: u8, width: u16) {
        self.pair = FLAGS;
        if width < 64 {
            put!(self, "slli x{}, x{value}, {}", FLAGS.0, 64 - width);
        } else if self.is_fused {
            self.pair.0 = value;
        } else {
            self.mov(FLAGS.0, value);
        }
    }

    /// Puts whether an addition or subtraction overflowed into two registers that
    /// differ then.
    fn overflow(&mut self, left: u8, right: u8, adds: bool) -> Compare {
        let [one, two] = TEST;
        let word = if adds { "add" } else { "sub" };
        put!(self, "{word} x{one}, x{left}, x{right}");
        put!(self, "slt x{one}, x{one}, x{left}");
        if adds {
            put!(self, "slti x{two}, x{right}, 0");
        } else {
            put!(self, "slt x{two}, x0, x{right}");
        }
        compare("bne", one, two)
    }

    fn carry(&mut self, carry: Option<Carry>) -> Translated<Compare> {
        let (left, right) = self.pair;
        let [one, _] = TEST;
        Ok(match carry.ok_or("carry of a comparison")? {
            Carry::Set => {
                put!(self, "add x{one}, x{left}, x{right}");
                compare("bltu", one, left)
            }
            Carry::Clear => compare("bltu", left, right),
            Carry::NotZero => compare("bne", left, ZERO),
            Carry::None => compare("bne", ZERO, ZERO),
        })
    }

    /// The comparison that holds when a condition does.
    fn test(&mut self, condition: &str) -> Translated<Compare> {
        let negated = match condition {
            "ne" => Some("e"),
            "ae" => Some("b"),
            "a" => Some("be"),
            "ns" => Some("s"),
            "no" => Some("o"),
            "np" => Some("p"),
            "ge" => Some("l"),
            "g" => Some("le"),
            _ => None,
        };
        if let Some(other) = negated {
            return Ok(self.test(other)?.opposite());
        }
        let kind = self.kind.ok_or("flags of unknown origin")?;
        let (left, right) = self.pair;
        let [one, two] = TEST;
        let right = if kind == Kind::Logic { ZERO } else { right };
        Ok(match (kind, condition) {
            (Kind::Result(_), "e") => compare("beq", RESULT, ZERO),
            (Kind::Result(_), "s") => compare("blt", RESULT, ZERO),
            (Kind::Product, "o") => compare("bne", left, ZERO),
            (Kind::Float, condition) => self.test_float(condition)?,
            (Kind::Logic, "o") => compare("bne", ZERO, ZERO),
            (kind, "b") => self.carry(kind.carry())?,
            (Kind::AddCarry | Kind::SubCarry, condition) => self.test_carried(condition)?,
            (Kind::Sub | Kind::Logic, condition) => match condition {
                "e" => compare("beq", left, right),
                "be" => compare("bgeu", right, left),
                "l" => compare("blt", left, right),
                "le" => compare("bge", right, left),
                "s" if right == ZERO => compare("blt", left, ZERO),
                "s" => {
                    put!(self, "sub x{one}, x{left}, x{right}");
                    compare("blt", one, ZERO)
                }
                "o" => self.overflow(left, right, false),
                other => return Err(format!("condition {other}")),
            },
            (Kind::Add, "o") => self.overflow(left, right, true),
            (Kind::Add, "e") => {
                put!(self, "add x{one}, x{left}, x{right}");
                compare("beq", one, ZERO)
            }
            (Kind::Add, "s") => {
                put!(self, "add x{one}, x{left}, x{right}");
                compare("blt", one, ZERO)
            }
            (Kind::Add, "be") => {
                put!(self, "add x{one}, x{left}, x{right}");
                put!(self, "sltu x{two}, x{one}, x{left}");
                put!(self, "sltiu x{one}, x{one}, 1");
                put!(self, "or x{one}, x{one}, x{two}");
                compare("bne", one, ZERO)
            }
            (Kind::Add, "l" | "le") => {
                // The sign of the sum, unless it overflowed.
                self.overflow(left, right, true);
                put!(self, "xor x{one}, x{one}, x{two}");
                put!(self, "add x{two}, x{left}, x{right}");
                put!(self, "slti x{two}, x{two}, 0");
                put!(self, "xor x{one}, x{one}, x{two}");
                if condition == "le" {
                    put!(self, "add x{two}, x{left}, x{right}");
                    put!(self, "seqz x{two}, x{two}");
                    put!(self, "or x{one}, x{one}, x{two}");
                }
                compare("bne", one, ZERO)
            }
            (kind, other) => return Err(format!("condition {other} after {kind:?}")),
        })
    }

    /// Compares the numbers kept, of which one may be no number.
    fn test_float(&mut self, condition: &str) -> Translated<Compare> {
        let (left, right) = COMPARED;
        let [one, two] = TEST;
        Ok(match condition {
            // Unordered numbers count as below and equal.
            "b" => {
                put!(self, "fle.d x{one}, f{right}, f{left}");
                compare("beq", one, ZERO)
            }
            "be" => {
                put!(self, "flt.d x{one}, f{right}, f{left}");
                compare("beq", one, ZERO)
            }
            "e" => {
                put!(self, "flt.d x{one}, f{left}, f{right}");
                put!(self, "flt.d x{two}, f{right}, f{left}");
                put!(self, "or x{one}, x{one}, x{two}");
                compare("beq", one, ZERO)
            }
            "p" => {
                put!(self, "feq.d x{one}, f{left}, f{left}");
                put!(self, "feq.d x{two}, f{right}, f{right}");
                put!(self, "and x{one}, x{one}, x{two}");
                compare("beq", one, ZERO)
            }
            other => return Err(format!("condition {other} of numbers")),
        })
    }

    /// Sets a register to one when a comparison holds, else to zero.
    fn set(&mut self, dst: u8, one: Compare) {
        let (left, right) = (one.left, one.right);
        match one.word {
            "beq" | "bne" => {
                let mut value = left;
                if right != ZERO {
                    put!(self, "xor x{dst}, x{left}, x{right}");
                    value = dst;
                }
                let word = if one.word == "beq" { "seqz" } else { "snez" };
                put!(self, "{word} x{dst}, x{value}");
            }
            word => {
                let less = if word.ends_with('u') { "sltu" } else { "slt" };
                put!(self, "{less} x{dst}, x{left}, x{right}");
                if word.starts_with("bge") {
                    put!(self, "xori x{dst}, x{dst}, 1");
                }
            }
        }
    }

    /// The carry as zero or one.
    fn carry_value(&mut self, dst: u8) -> Translated<()> {
        let test = self.test("b")?;
        self.set(dst, test);
        Ok(())
    }

    /// Adds or subtracts, and keeps the operands if their flags are read.
    fn arithmetic(
        &mut self,
        adds: bool,
        width: u16,
        dst: u8,
        left: u8,
        right: &Operand,
    ) -> Translated<()> {
        let word = if adds { "add" } else { "sub" };
        if let (Operand::Imm(value), 0) = (right, self.live) {
            let value = if adds { *value } else { value.wrapping_neg() };
            let value = if width == 32 {
                i64::from(value as i32)
            } else {
                value
            };
            self.add_imm(dst, left, value);
            return Ok(());
        }
        let right = self.read(right, width, RIGHT)?;
        if self.live != 0 {
            self.keep(left, right, width, dst);
        }
        if dst != ZERO {
            put!(self, "{word} x{dst}, x{left}, x{right}");
        }
        Ok(())
    }

    fn logic(
        &mut self,
        word: &str,
        width: u16,
        dst: u8,
        left: u8,
        right: &Operand,
    ) -> Translated<()> {
        if let Operand::Imm(value) = right {
            // A narrow or positive number needs no clean bits above.
            if fits(*value) && (width != 32 || *value >= 0 || word == "and") {
                put!(self, "{word}i x{dst}, x{left}, {value}");
                return Ok(());
            }
        }
        let right = self.read(right, width, RIGHT)?;
        put!(self, "{word} x{dst}, x{left}, x{right}");
        Ok(())
    }

    fn locked(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        let Operand::Mem(mem) = &ops[0] else {
            return Err("lock without memory".to_string());
        };
        if width < 32 {
            return Err("narrow atomic operation".to_string());
        }
        let size = if width == 64 { 'd' } else { 'w' };
        let [value, old, ..] = SPARE;
        let word = inst.mnemonic.as_str();
        let one = Operand::Imm(1);
        match word {
            "inc" | "dec" | "add" | "sub" | "and" | "or" | "xor" | "xadd" => {
                let right = self.read(ops.get(1).unwrap_or(&one), width, RIGHT)?;
                let action = match word {
                    "and" | "or" | "xor" => word,
                    _ => "add",
                };
                let mut operand = right;
                if matches!(word, "dec" | "sub") {
                    put!(self, "neg x{value}, x{right}");
                    operand = value;
                }
                self.address(ADDRESS, mem)?;
                put!(
                    self,
                    "amo{action}.{size}.aqrl x{old}, x{operand}, 0(x{ADDRESS})"
                );
                if self.live != 0 {
                    if self.live & CF != 0 && matches!(word, "inc" | "dec") {
                        return Err("carry across a locked operation".to_string());
                    }
                    let fused = std::mem::take(&mut self.is_fused);
                    if action == "add" {
                        self.keep(old, right, width, ZERO);
                    } else {
                        put!(self, "{action} x{old}, x{old}, x{operand}");
                        self.keep_result(old, width);
                    }
                    self.is_fused = fused;
                }
                if word == "xadd" {
                    self.write(&ops[1], old, width)?;
                }
            }
            "xchg" => {
                let source = self.read(&ops[1], width, RIGHT)?;
                self.address(ADDRESS, mem)?;
                put!(self, "amoswap.{size}.aqrl x{old}, x{source}, 0(x{ADDRESS})");
                self.write(&ops[1], old, width)?;
            }
            "cmpxchg" => {
                let source = self.read(&ops[1], width, RIGHT)?;
                self.address(ADDRESS, mem)?;
                let [again, other, done] = [(); 3].map(|()| self.fresh_label());
                // The word comes extended with its sign.
                self.extend_sign(LEFT, RAX, width);
                self.label(again.clone());
                put!(self, "lr.{size}.aqrl x{old}, 0(x{ADDRESS})");
                self.branch_to(compare("bne", old, LEFT), &other);
                put!(self, "sc.{size}.aqrl x{value}, x{source}, 0(x{ADDRESS})");
                self.branch_to(compare("bne", value, ZERO), &again);
                put!(self, "j {done}");
                // Only another value than the expected one goes into rax.
                self.label(other);
                self.clear_above(RAX, old, width);
                self.label(done);
                put!(self, "fence");
                if self.live != 0 {
                    self.pair = FLAGS;
                    self.mov(FLAGS.0, LEFT);
                    self.mov(FLAGS.1, old);
                }
            }
            other => return Err(format!("lock {other}")),
        }
        Ok(())
    }

    fn shift(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(&ops[..1])?;
        let word = inst.mnemonic.as_str();
        let signed = word == "sar";
        if self.live != 0 && !matches!(ops[1], Operand::Imm(_)) {
            return Err("flags of a variable shift".to_string());
        }
        let left = self.read_wide(&ops[0], width, signed, LEFT)?;
        let result = Self::target(&ops[0], width)?;
        let action = match word {
            "shl" | "sal" => "sll",
            "shr" => "srl",
            _ => "sra",
        };
        let mask = if width == 64 { 63 } else { 31 };
        let count = match &ops[1] {
            Operand::Imm(value) => Some(*value as u32 & mask),
            _ => None,
        };
        if self.live & CF != 0 {
            let Some(count @ 1..) = count else {
                return Err("carry of a variable shift".to_string());
            };
            if self.live & !CF != 0 {
                return Err("carry and result of a shift".to_string());
            }
            let bit = if action == "sll" {
                u32::from(width) - count
            } else {
                count - 1
            };
            put!(self, "srli x{}, x{left}, {bit}", FLAGS.0);
            put!(self, "andi x{}, x{}, 1", FLAGS.0, FLAGS.0);
            self.pair = FLAGS;
        }
        match count {
            Some(0) => self.mov(result, left),
            Some(count) => put!(self, "{action}i x{result}, x{left}, {count}"),
            None => {
                let mut count = self.read(&ops[1], 8, RIGHT)?;
                if width < 64 {
                    put!(self, "andi x{RIGHT}, x{count}, 31");
                    count = RIGHT;
                }
                put!(self, "{action} x{result}, x{left}, x{count}");
            }
        }
        if self.live & !CF != 0 {
            self.keep_result(result, width);
        }
        self.settle(&ops[0], result, width, action == "srl")
    }

    fn rotate(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(&ops[..1])?;
        let [value, part, count, ..] = SPARE;
        let left = self.read_wide(&ops[0], width, false, LEFT)?;
        if inst.mnemonic == "rcr" {
            if ops[1] != Operand::Imm(1) || width < 32 {
                return Err("rotation through the carry".to_string());
            }
            self.carry_value(value)?;
            put!(self, "andi x{}, x{left}, 1", FLAGS.0);
            self.pair = FLAGS;
            put!(self, "slli x{value}, x{value}, {}", width - 1);
            put!(self, "srli x{part}, x{left}, 1");
            put!(self, "or x{value}, x{value}, x{part}");
            return self.write(&ops[0], value, width);
        }
        if self.live & CF != 0 {
            return Err("carry of a rotation".to_string());
        }
        let to_left = inst.mnemonic == "rol";
        let (toward, back) = if to_left {
            ("sll", "srl")
        } else {
            ("srl", "sll")
        };
        match &ops[1] {
            Operand::Imm(by) => {
                let by = *by as u16 % width;
                if by == 0 {
                    return self.write(&ops[0], left, width);
                }
                put!(self, "{toward}i x{value}, x{left}, {by}");
                put!(self, "{back}i x{part}, x{left}, {}", width - by);
            }
            other if width >= 32 => {
                let by = self.read(other, 8, RIGHT)?;
                put!(self, "andi x{count}, x{by}, {}", width - 1);
                put!(self, "{toward} x{value}, x{left}, x{count}");
                put!(self, "neg x{count}, x{count}");
                put!(self, "andi x{count}, x{count}, {}", width - 1);
                put!(self, "{back} x{part}, x{left}, x{count}");
            }
            _ => return Err("narrow variable rotation".to_string()),
        }
        put!(self, "or x{value}, x{value}, x{part}");
        self.write(&ops[0], value, width)
    }

    fn multiply(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        let [product, high, ..] = SPARE;
        if ops.len() == 1 {
            // rdx:rax = rax * operand
            let signed = inst.mnemonic == "imul";
            let right = self.read_wide(&ops[0], width, signed, RIGHT)?;
            if width == 64 {
                let word = if signed { "mulh" } else { "mulhu" };
                put!(self, "{word} x{high}, x{RAX}, x{right}");
                put!(self, "mul x{RAX}, x{RAX}, x{right}");
                self.mov(RDX, high);
                if self.live != 0 {
                    self.pair = FLAGS;
                    if signed {
                        put!(self, "srai x{}, x{RAX}, 63", FLAGS.0);
                        put!(self, "xor x{}, x{}, x{high}", FLAGS.0, FLAGS.0);
                    } else {
                        self.mov(FLAGS.0, high);
                    }
                }
                return Ok(());
            }
            let mut left = RAX;
            if signed {
                self.extend_sign(LEFT, RAX, width);
                left = LEFT;
            } else if width < 32 || !self.has_zeros_above(RAX) {
                self.clear_above(LEFT, RAX, width);
                left = LEFT;
            }
            put!(self, "mul x{product}, x{left}, x{right}");
            self.mark_wide(product, width, signed);
            let half = |id: u8, bits: u16| {
                Operand::Reg(Reg::gpr(asma::target::Arch::X86_64, id, bits, "half"))
            };
            match width {
                8 => self.write(&half(0, 16), product, 16)?,
                _ => {
                    put!(self, "srli x{high}, x{product}, {width}");
                    self.mov(SPARE[4], high);
                    self.write(&half(0, width), product, width)?;
                    self.write(&half(2, width), SPARE[4], width)?;
                }
            }
            return Ok(());
        }
        let (left, right) = match ops.as_slice() {
            [left, right] | [_, left, right] => (left, right),
            _ => return Err("multiplication".to_string()),
        };
        let signed = self.live != 0;
        let left = self.read_wide(left, width, signed, LEFT)?;
        let right = match right {
            Operand::Imm(value) if *value != 0 => {
                self.mov_imm(RIGHT, *value);
                RIGHT
            }
            other => self.read_wide(other, width, signed, RIGHT)?,
        };
        if width == 64 && self.live != 0 {
            put!(self, "mulh x{high}, x{left}, x{right}");
        }
        let result = Self::target(&ops[0], width)?;
        put!(self, "mul x{result}, x{left}, x{right}");
        if width == 64 && self.live != 0 {
            put!(self, "srai x{}, x{result}, 63", FLAGS.0);
            put!(self, "xor x{}, x{}, x{high}", FLAGS.0, FLAGS.0);
            self.pair = FLAGS;
        } else {
            self.mark_wide(result, width, true);
        }
        self.settle(&ops[0], result, width, false)
    }

    /// Keeps whether a product does not fit the width of its factors.
    fn mark_wide(&mut self, product: u8, width: u16, signed: bool) {
        if self.live != 0 {
            if signed {
                self.extend_sign(FLAGS.0, product, width);
            } else {
                self.clear_above(FLAGS.0, product, width);
            }
            put!(self, "xor x{}, x{}, x{product}", FLAGS.0, FLAGS.0);
            self.pair = FLAGS;
        }
    }

    /// Divides rdx:rax, given what filled rdx.
    fn divide(&mut self, inst: &Instruction, earlier: &[FunctionItem]) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        let signed = inst.mnemonic == "idiv";
        let (div, rem) = if signed {
            ("div", "rem")
        } else {
            ("divu", "remu")
        };
        let [quotient, whole, ..] = SPARE;
        let before = earlier.iter().rev().find(|item| !loads_divisor(item));
        let is_extended = before
            .is_some_and(|item| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == "cqo"));
        let divisor = self.read_wide(&ops[0], width, signed, RIGHT)?;
        if width == 64 {
            if signed && !is_extended {
                return Err("signed division of 128 bits".to_string());
            }
            self.mov(RIGHT, divisor);
            let (long, done) = (self.fresh_label(), self.fresh_label());
            if !signed {
                self.branch_to(compare("bne", RDX, ZERO), &long);
            }
            put!(self, "{div} x{quotient}, x{RAX}, x{RIGHT}");
            put!(self, "{rem} x{RDX}, x{RAX}, x{RIGHT}");
            self.mov(RAX, quotient);
            if !signed {
                put!(self, "j {done}");
                self.label(long);
                self.native(LONG_DIVISION);
                self.label(done);
            }
            return Ok(());
        }
        // The dividend is in two halves, but for bytes, where ax holds it.
        if width == 8 {
            if signed {
                self.extend_sign(whole, RAX, 16);
            } else {
                self.clear_above(whole, RAX, 16);
            }
        } else {
            self.clear_above(whole, RAX, width);
            put!(self, "slli x{quotient}, x{RDX}, {}", 64 - width);
            put!(self, "srli x{quotient}, x{quotient}, {}", 64 - 2 * width);
            put!(self, "or x{whole}, x{whole}, x{quotient}");
            if signed && width == 16 {
                self.extend_sign(whole, whole, 32);
            }
        }
        put!(self, "{div} x{quotient}, x{whole}, x{divisor}");
        put!(self, "{rem} x{whole}, x{whole}, x{divisor}");
        let part = |id: u8, bits: u16| {
            Operand::Reg(Reg::gpr(asma::target::Arch::X86_64, id, bits, "part"))
        };
        if width == 8 {
            self.clear_above(LEFT, quotient, 8);
            put!(self, "slli x{whole}, x{whole}, 8");
            put!(self, "or x{LEFT}, x{LEFT}, x{whole}");
            return self.write(&part(0, 16), LEFT, 16);
        }
        self.mov(SPARE[3], whole);
        self.write(&part(0, width), quotient, width)?;
        self.write(&part(2, width), SPARE[3], width)
    }

    fn bit_test(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        if matches!((&ops[0], &ops[1]), (Operand::Mem(_), Operand::Reg(_))) {
            return Err("bit string in memory".to_string());
        }
        let clean = self.is_clean(&ops[0]);
        let value = self.read(&ops[0], width, LEFT)?;
        let [bit, at, ..] = SPARE;
        match &ops[1] {
            Operand::Imm(place) => self.mov_imm(at, place & i64::from(width - 1)),
            other => {
                let place = self.read(other, width, RIGHT)?;
                put!(self, "andi x{at}, x{place}, {}", width - 1);
            }
        }
        if self.live & CF != 0 {
            put!(self, "srl x{}, x{value}, x{at}", FLAGS.0);
            put!(self, "andi x{}, x{}, 1", FLAGS.0, FLAGS.0);
            self.pair = FLAGS;
        }
        let action = match inst.mnemonic.as_str() {
            "bts" => "or",
            "btr" => "and",
            "btc" => "xor",
            _ => return Ok(()),
        };
        put!(self, "addi x{bit}, x0, 1");
        put!(self, "sll x{bit}, x{bit}, x{at}");
        if action == "and" {
            put!(self, "not x{bit}, x{bit}");
        }
        let result = Self::target(&ops[0], width)?;
        put!(self, "{action} x{result}, x{value}, x{bit}");
        self.settle(&ops[0], result, width, clean)
    }

    /// Calls a native helper, which keeps all registers but its own.
    fn native(&mut self, name: &str) {
        self.lines.push(Line::Text(format!("call @{name}"), 8));
    }

    /// Counts bits of LEFT with a native helper.
    fn count_bits(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        let width = width_of(ops)?;
        let is_scan = matches!(word, "bsf" | "bsr");
        if self.live & !if is_scan { ZF } else { 0 } != 0 {
            return Err("flags of a bit count".to_string());
        }
        let source = self.read_wide(&ops[1], width, false, LEFT)?;
        self.mov(LEFT, source);
        if self.live != 0 {
            self.pair = FLAGS;
            self.mov(FLAGS.0, LEFT);
        }
        let done = self.fresh_label();
        if is_scan {
            // A scan of zero leaves its target alone.
            self.branch_to(compare("beq", LEFT, ZERO), &done);
        }
        self.native(match word {
            "bsf" | "tzcnt" => TRAILING_ZEROS,
            "bsr" | "lzcnt" => LEADING_ZEROS,
            _ => ONES,
        });
        match word {
            "bsr" => put!(self, "xori x{LEFT}, x{LEFT}, 63"),
            "lzcnt" if width < 64 => put!(self, "addi x{LEFT}, x{LEFT}, -{}", 64 - width),
            "tzcnt" if width < 64 => {
                let fits = self.fresh_label();
                self.mov_imm(RIGHT, i64::from(width));
                self.branch_to(compare("bgeu", RIGHT, LEFT), &fits);
                self.mov(LEFT, RIGHT);
                self.label(fits);
            }
            _ => {}
        }
        self.write(&ops[0], LEFT, width)?;
        self.label(done);
        Ok(())
    }

    fn call(&mut self, operand: &Operand) -> Translated<()> {
        let mut shape = self.c_call.take();
        let target = match operand {
            Operand::Symbol(symbol) => {
                if shape.is_none() && (self.options.translated)(&symbol.name) {
                    self.native(&self.symbol(&symbol.name));
                    self.mark_depth();
                    return Ok(());
                }
                shape.get_or_insert_with(CShape::registers);
                Some(symbol.name.as_str())
            }
            other => {
                let target = self.read(other, 64, ADDRESS)?;
                self.mov(ADDRESS, target);
                None
            }
        };
        match shape {
            Some(shape) if !lp64d::is_plain(&shape) => {
                let name = self.add_adapter(&shape, target);
                self.native(&name);
            }
            shape => {
                match target {
                    Some(target) => self.native(target),
                    None => put!(self, "jalr x1, x{ADDRESS}, 0"),
                }
                if shape.is_some() {
                    self.mov(RAX, 10);
                    self.mov(RDX, 11);
                } else {
                    self.mark_depth();
                }
            }
        }
        Ok(())
    }

    fn add_adapter(&mut self, shape: &CShape, target: Option<&str>) -> String {
        let name = format!("__fol_to_c_{}", self.adapters.len());
        self.adapters
            .push(lp64d::call_adapter(&name, shape, target));
        name
    }

    /// The name of a translated function; C knows an exported one by its own.
    fn symbol(&self, name: &str) -> String {
        match self.options.boundary.entries().get(name) {
            Some(entry) if entry.export => format!("{name}__translated"),
            _ => name.to_string(),
        }
    }

    /// Tells the words up to the next return address in an instruction that does
    /// nothing.
    fn mark_depth(&mut self) {
        let words = self.depth.and_then(|depth| u16::try_from(depth / 8).ok());
        if let Some(words) = words.filter(|_| !self.naked) {
            put!(self, "lui x0, {words}");
        }
    }

    fn return_address(&mut self) {
        put!(self, "ld x1, 0(x2)");
        put!(self, "addi x2, x2, 8");
    }

    fn jump(&mut self, operand: &Operand) -> Translated<()> {
        let is_c = self.c_call.is_some();
        match operand {
            Operand::Label(label) => put!(self, "j {label}"),
            Operand::Symbol(symbol) if !is_c && (self.options.translated)(&symbol.name) => {
                self.return_address();
                let text = format!("tail @{}", self.symbol(&symbol.name));
                self.lines.push(Line::Text(text, 8));
            }
            Operand::Symbol(symbol) => {
                let shape = self.c_call.take().unwrap_or_else(CShape::registers);
                // The adapter finds stacked arguments where the caller left them.
                let name = self.add_adapter(&shape, Some(&symbol.name));
                self.return_address();
                self.lines.push(Line::Text(format!("tail @{name}"), 8));
            }
            other => {
                let target = self.read(other, 64, ADDRESS)?;
                self.mov(ADDRESS, target);
                if !self.naked {
                    self.return_address();
                }
                put!(self, "jr x{ADDRESS}");
            }
        }
        Ok(())
    }

    fn instruction(&mut self, inst: &Instruction, earlier: &[FunctionItem]) -> Translated<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        if inst.lock
            || (word == "xchg" && matches!(ops[0], Operand::Mem(_)))
            || matches!(word, "cmpxchg" | "xadd")
        {
            return self.locked(inst);
        }
        if word == "xchg" && matches!(ops[1], Operand::Mem(_)) {
            let mut swapped = inst.clone();
            swapped.operands.swap(0, 1);
            return self.locked(&swapped);
        }
        if ops.iter().any(super::aarch64::is_xmm) {
            return self.vector(inst);
        }
        if let Some(condition) = condition(word) {
            return self.conditional(inst, condition);
        }
        match word {
            "mov" | "movabs" => {
                let width = width_of(ops)?;
                if let (Operand::Reg(reg), Operand::Imm(value)) = (&ops[0], &ops[1]) {
                    if width >= 32 {
                        let value = if width == 32 {
                            i64::from(*value as u32)
                        } else {
                            *value
                        };
                        self.mov_imm(gpr(reg)?, value);
                        return Ok(());
                    }
                }
                if let (Operand::Reg(reg), Operand::Mem(mem)) = (&ops[0], &ops[1]) {
                    if width >= 32 {
                        return self.load(gpr(reg)?, mem, width);
                    }
                }
                let source = self.read(&ops[1], width, LEFT)?;
                self.write(&ops[0], source, width)
            }
            "movzx" | "movsx" | "movsxd" => {
                let to = width_of(&ops[..1])?;
                let from = width_of(&ops[1..])?;
                let source = self.read_wide(&ops[1], from, word != "movzx", LEFT)?;
                self.write(&ops[0], source, to)
            }
            "cbw" => {
                self.extend_sign(LEFT, RAX, 8);
                let ax = Reg::gpr(asma::target::Arch::X86_64, 0, 16, "ax");
                self.write(&Operand::Reg(ax), LEFT, 16)
            }
            "cwde" => {
                self.extend_sign(RAX, RAX, 16);
                self.clear_above(RAX, RAX, 32);
                Ok(())
            }
            "cdqe" => {
                self.extend_sign(RAX, RAX, 32);
                Ok(())
            }
            "cwd" | "cdq" => {
                let width = if word == "cwd" { 16 } else { 32 };
                self.extend_sign(LEFT, RAX, width);
                put!(self, "srai x{LEFT}, x{LEFT}, 63");
                let dst = Reg::gpr(asma::target::Arch::X86_64, 2, width, "rdx");
                self.write(&Operand::Reg(dst), LEFT, width)
            }
            "cqo" => {
                put!(self, "srai x{RDX}, x{RAX}, 63");
                Ok(())
            }
            "lea" => {
                let (Operand::Reg(reg), Operand::Mem(mem)) = (&ops[0], &ops[1]) else {
                    return Err("lea without an address".to_string());
                };
                let dst = gpr(reg)?;
                let entries = self.options.boundary.entries();
                let entry = mem
                    .symbol
                    .as_ref()
                    .filter(|symbol| entries.get(&symbol.name).is_some_and(|entry| !entry.export));
                match entry {
                    Some(symbol) => self.symbol_address(dst, &c_entry_symbol(&symbol.name), 0),
                    None => self.address(dst, mem)?,
                }
                self.clear_above(dst, dst, reg.width);
                Ok(())
            }
            "push" => {
                let source = self.read(&ops[0], 64, LEFT)?;
                if source == SP {
                    self.mov(LEFT, SP);
                }
                let source = if source == SP { LEFT } else { source };
                put!(self, "addi x2, x2, -8");
                put!(self, "sd x{source}, 0(x2)");
                Ok(())
            }
            "pop" => {
                let result = Self::target(&ops[0], 64)?;
                put!(self, "ld x{result}, 0(x2)");
                put!(self, "addi x2, x2, 8");
                self.settle(&ops[0], result, 64, true)
            }
            "cmp" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, LEFT)?;
                self.arithmetic(false, width, ZERO, left, &ops[1])
            }
            "add" | "sub" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, LEFT)?;
                let result = Self::target(&ops[0], width)?;
                self.arithmetic(word == "add", width, result, left, &ops[1])?;
                self.settle(&ops[0], result, width, false)
            }
            "adc" | "sbb" => self.with_carry(ops, word == "adc"),
            "inc" | "dec" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, LEFT)?;
                let result = Self::target(&ops[0], width)?;
                let step = if word == "inc" { 1 } else { -1 };
                if self.live & CF != 0 {
                    put!(self, "addi x{result}, x{left}, {step}");
                    if self.live & (ZF | SF) != 0 {
                        put!(self, "slli x{RESULT}, x{result}, {}", 64 - width);
                    }
                } else {
                    self.arithmetic(step > 0, width, result, left, &Operand::Imm(1))?;
                }
                self.settle(&ops[0], result, width, false)
            }
            "neg" => {
                let width = width_of(ops)?;
                let result = Self::target(&ops[0], width)?;
                self.arithmetic(false, width, result, ZERO, &ops[0])?;
                self.settle(&ops[0], result, width, false)
            }
            "not" => {
                let width = width_of(ops)?;
                let source = self.read(&ops[0], width, LEFT)?;
                let result = Self::target(&ops[0], width)?;
                put!(self, "not x{result}, x{source}");
                self.settle(&ops[0], result, width, false)
            }
            "test" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, LEFT)?;
                if ops[0] == ops[1] {
                    self.keep_result(left, width);
                } else {
                    self.logic("and", width, LEFT, left, &ops[1])?;
                    self.keep_result(LEFT, width);
                }
                Ok(())
            }
            "and" | "or" | "xor" => {
                let width = width_of(ops)?;
                let result = Self::target(&ops[0], width)?;
                // Zeros above stay with zeros above, and `and` needs them in one
                // operand only.
                let are_zero = |operand: &Operand| match operand {
                    Operand::Imm(value) => *value >= 0 || word != "and",
                    other => self.is_clean(other),
                };
                let (one, two) = (are_zero(&ops[0]), are_zero(&ops[1]));
                let clean = match word {
                    "and" => one || two,
                    "xor" if ops[0] == ops[1] => true,
                    _ => one && two,
                };
                if word == "xor" && ops[0] == ops[1] {
                    self.mov(result, ZERO);
                } else {
                    let left = self.read(&ops[0], width, LEFT)?;
                    self.logic(word, width, result, left, &ops[1])?;
                }
                if self.live != 0 {
                    self.keep_result(result, width);
                }
                self.settle(&ops[0], result, width, clean)
            }
            "shl" | "sal" | "shr" | "sar" => self.shift(inst),
            "rol" | "ror" | "rcr" => self.rotate(inst),
            "mul" | "imul" => self.multiply(inst),
            "div" | "idiv" => self.divide(inst, earlier),
            "bt" | "bts" | "btr" | "btc" => self.bit_test(inst),
            "bswap" => {
                let width = width_of(ops)?;
                let source = self.read(&ops[0], width, LEFT)?;
                self.mov(LEFT, source);
                self.native(SWAP_BYTES);
                if width < 64 {
                    put!(self, "srli x{LEFT}, x{LEFT}, {}", 64 - width);
                }
                self.write(&ops[0], LEFT, width)
            }
            "bsf" | "bsr" | "tzcnt" | "lzcnt" | "popcnt" => self.count_bits(inst),
            "xchg" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, LEFT)?;
                self.mov(SPARE[0], left);
                let right = self.read(&ops[1], width, RIGHT)?;
                self.write(&ops[0], right, width)?;
                self.write(&ops[1], SPARE[0], width)
            }
            "call" => {
                if let Some(place) = place_of(inst) {
                    self.next_label += 1;
                    let name = mark(self.next_label, place);
                    self.label(name);
                }
                self.call(&ops[0])
            }
            "jmp" => self.jump(&ops[0]),
            "ret" => {
                self.return_address();
                put!(self, "ret");
                Ok(())
            }
            "ud2" => {
                put!(self, "ebreak");
                Ok(())
            }
            "syscall" => {
                self.native(SYSTEM_CALL);
                Ok(())
            }
            "pause" => {
                put!(self, "nop");
                Ok(())
            }
            // No x86-64 extension exists here.
            "cpuid" => {
                for register in [0, 3, 1, 2] {
                    self.mov(HOMES[register], ZERO);
                }
                Ok(())
            }
            "xgetbv" => {
                self.mov(RAX, ZERO);
                self.mov(RDX, ZERO);
                Ok(())
            }
            other => Err(format!("instruction {other}")),
        }
    }

    fn conditional(&mut self, inst: &Instruction, condition: &str) -> Translated<()> {
        let ops = &inst.operands;
        match inst.mnemonic.as_bytes()[0] {
            b'j' => {
                let test = self.test(condition)?;
                match &ops[0] {
                    Operand::Label(label) => {
                        self.branch_to(test, label);
                        Ok(())
                    }
                    other => {
                        let skip = self.fresh_label();
                        self.branch_to(test.opposite(), &skip);
                        self.jump(other)?;
                        self.label(skip);
                        Ok(())
                    }
                }
            }
            b's' => {
                let test = self.test(condition)?;
                self.set(SPARE[0], test);
                self.write(&ops[0], SPARE[0], 8)
            }
            _ => {
                let width = width_of(ops)?;
                let source = self.read(&ops[1], width, SPARE[0])?;
                let test = self.test(condition)?;
                let skip = self.fresh_label();
                self.branch_to(test.opposite(), &skip);
                self.write(&ops[0], source, width)?;
                self.label(skip);
                // The rest of the register goes also when it keeps its value.
                if let Operand::Reg(reg) = &ops[0] {
                    let dst = gpr(reg)?;
                    if width == 32 && !self.has_zeros_above(dst) {
                        self.clear_above(dst, dst, 32);
                    }
                }
                Ok(())
            }
        }
    }

    /// Puts zeros above each of the four low bytes of a register, or above each of
    /// its two low halfwords.
    fn spread(&mut self, half: u8, are_bytes: bool) {
        let [part, mask] = TEST;
        self.clear_above(half, half, 32);
        let steps = [(16, 0x0000_ffff_0000_ffff), (8, 0x00ff_00ff_00ff_00ff)];
        for (by, bits) in steps.into_iter().take(1 + usize::from(are_bytes)) {
            put!(self, "slli x{part}, x{half}, {by}");
            put!(self, "or x{half}, x{half}, x{part}");
            self.mov_imm(mask, bits);
            put!(self, "and x{half}, x{half}, x{mask}");
        }
    }

    /// One of the four halfwords of a register, extended.
    fn lane(&mut self, to: u8, from: u8, lane: i64, signed: bool) {
        put!(self, "slli x{to}, x{from}, {}", 48 - 16 * lane);
        let word = if signed { "srai" } else { "srli" };
        put!(self, "{word} x{to}, x{to}, 48");
    }

    /// Narrows the signed halfwords of two registers to bytes, limited to what a
    /// byte without a sign holds, into the first.
    fn pack_bytes(&mut self, first: u8, second: u8) {
        let [value, limit] = TEST;
        self.mov(LEFT, ZERO);
        self.mov_imm(limit, 255);
        for lane in 0..8 {
            let from = if lane < 4 { first } else { second };
            self.lane(value, from, lane & 3, true);
            let (above, below) = (self.fresh_label(), self.fresh_label());
            self.branch_to(compare("bge", value, ZERO), &above);
            self.mov(value, ZERO);
            self.label(above);
            self.branch_to(compare("bge", limit, value), &below);
            self.mov(value, limit);
            self.label(below);
            put!(self, "slli x{value}, x{value}, {}", 8 * lane);
            put!(self, "or x{LEFT}, x{LEFT}, x{value}");
        }
        self.mov(first, LEFT);
    }

    /// Adds or subtracts with the carry. For its flags the result is kept at the
    /// top of a register, and the two operands become numbers that give the same
    /// carry as the operands of any addition or subtraction do. The lowest bit of
    /// the first tells whether the operation overflowed.
    fn with_carry(&mut self, ops: &[Operand], adds: bool) -> Translated<()> {
        let width = width_of(ops)?;
        let up = 64 - width;
        let [carry, left, right, sum, part] = SPARE;
        self.carry_value(carry)?;
        let one = self.read(&ops[0], width, LEFT)?;
        let two = self.read(&ops[1], width, RIGHT)?;
        for (to, from) in [(left, one), (right, two), (carry, carry)] {
            if up == 0 {
                self.mov(to, from);
            } else {
                put!(self, "slli x{to}, x{from}, {up}");
            }
        }
        let word = if adds { "add" } else { "sub" };
        put!(self, "{word} x{part}, x{left}, x{right}");
        put!(self, "{word} x{sum}, x{part}, x{carry}");
        if self.live != 0 {
            let (first, second) = FLAGS;
            if adds {
                put!(self, "sltu x{second}, x{part}, x{left}");
                put!(self, "sltu x{part}, x{sum}, x{part}");
            } else {
                put!(self, "sltu x{second}, x{left}, x{right}");
                put!(self, "sltu x{part}, x{part}, x{carry}");
            }
            put!(self, "or x{second}, x{second}, x{part}");
            put!(self, "slli x{second}, x{second}, 1");
            // An overflow changes the sign that both operands of an addition have,
            // or the first of two that differ.
            put!(self, "xor x{part}, x{left}, x{right}");
            if adds {
                put!(self, "not x{part}, x{part}");
            }
            put!(self, "xor x{left}, x{left}, x{sum}");
            put!(self, "and x{part}, x{part}, x{left}");
            put!(self, "srli x{first}, x{part}, 63");
            // Zero or one is less than two, and carries when two more than is left
            // up to zero is added.
            if adds {
                put!(self, "sub x{first}, x{first}, x{second}");
            }
            self.mov(RESULT, sum);
            self.pair = FLAGS;
        }
        if up > 0 {
            put!(self, "srli x{sum}, x{sum}, {up}");
        }
        self.write(&ops[0], sum, width)
    }

    /// The comparison for the flags that with_carry keeps.
    fn test_carried(&mut self, condition: &str) -> Translated<Compare> {
        let [one, two] = TEST;
        match condition {
            "e" => return Ok(compare("beq", RESULT, ZERO)),
            "s" => return Ok(compare("blt", RESULT, ZERO)),
            "o" => put!(self, "andi x{one}, x{}, 1", FLAGS.0),
            "be" => {
                let test = self.carry(self.kind.and_then(Kind::carry))?;
                self.set(one, test);
            }
            "l" | "le" => {
                put!(self, "andi x{one}, x{}, 1", FLAGS.0);
                put!(self, "slti x{two}, x{RESULT}, 0");
                put!(self, "xor x{one}, x{one}, x{two}");
            }
            other => return Err(format!("condition {other}")),
        }
        if matches!(condition, "be" | "le") {
            put!(self, "seqz x{two}, x{RESULT}");
            put!(self, "or x{one}, x{one}, x{two}");
        }
        Ok(compare("bne", one, ZERO))
    }

    /// A floating-point register that holds an operand of `bytes`.
    fn read_float(&mut self, operand: &Operand, bytes: i64, scratch: u8) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) => low(reg),
            Operand::Mem(mem) => {
                let (base, disp) = self.place(mem, 0)?;
                let word = if bytes == 4 { "flw" } else { "fld" };
                put!(self, "{word} f{scratch}, {disp}(x{base})");
                if self.ordered(mem) {
                    put!(self, "fence");
                }
                Ok(scratch)
            }
            other => Err(format!("vector operand {other:?}")),
        }
    }

    /// A register that holds an operand in the form its operations take. A number of
    /// 32 bits needs ones above it.
    fn read_number(&mut self, operand: &Operand, bytes: i64, scratch: u8) -> Translated<u8> {
        let source = self.read_float(operand, bytes, scratch)?;
        if bytes == 8 || source == scratch {
            return Ok(source);
        }
        put!(self, "fmv.x.w x{}, f{source}", TEST[0]);
        put!(self, "fmv.w.x f{scratch}, x{}", TEST[0]);
        Ok(scratch)
    }

    /// Both halves of an operand in general registers.
    fn read_halves(&mut self, operand: &Operand, to: (u8, u8)) -> Translated<()> {
        match operand {
            Operand::Reg(reg) => {
                put!(self, "fmv.x.d x{}, f{}", to.0, low(reg)?);
                put!(self, "fmv.x.d x{}, f{}", to.1, high(reg)?);
            }
            Operand::Mem(mem) => {
                let (base, disp) = self.place(mem, 8)?;
                put!(self, "ld x{}, {disp}(x{base})", to.0);
                put!(self, "ld x{}, {}(x{base})", to.1, disp + 8);
                if self.ordered(mem) {
                    put!(self, "fence");
                }
            }
            other => return Err(format!("vector operand {other:?}")),
        }
        Ok(())
    }

    fn write_halves(&mut self, reg: &Reg, from: (u8, u8)) -> Translated<()> {
        put!(self, "fmv.d.x f{}, x{}", low(reg)?, from.0);
        put!(self, "fmv.d.x f{}, x{}", high(reg)?, from.1);
        Ok(())
    }

    /// Moves 16 bytes between vector registers and memory.
    fn move_whole(&mut self, ops: &[Operand]) -> Translated<()> {
        match (&ops[0], &ops[1]) {
            (Operand::Reg(dst), Operand::Reg(src)) => {
                put!(self, "fmv.d f{}, f{}", low(dst)?, low(src)?);
                if dst.id < 8 && src.id < 8 {
                    put!(self, "fmv.d f{}, f{}", high(dst)?, high(src)?);
                }
                Ok(())
            }
            (Operand::Reg(dst), Operand::Mem(mem)) => {
                let (base, disp) = self.place(mem, 8)?;
                put!(self, "fld f{}, {disp}(x{base})", low(dst)?);
                put!(self, "fld f{}, {}(x{base})", high(dst)?, disp + 8);
                if self.ordered(mem) {
                    put!(self, "fence");
                }
                Ok(())
            }
            (Operand::Mem(mem), Operand::Reg(src)) => {
                let (base, disp) = self.place(mem, 8)?;
                if self.ordered(mem) {
                    put!(self, "fence");
                }
                put!(self, "fsd f{}, {disp}(x{base})", low(src)?);
                put!(self, "fsd f{}, {}(x{base})", high(src)?, disp + 8);
                Ok(())
            }
            _ => Err("vector move".to_string()),
        }
    }

    /// Moves 4 or 8 bytes between registers of either file and memory.
    fn move_part(&mut self, ops: &[Operand], bytes: i64, keeps_rest: bool) -> Translated<()> {
        let width = bytes as u16 * 8;
        let view = if bytes == 4 { "w" } else { "d" };
        match (&ops[0], &ops[1]) {
            (Operand::Reg(dst), Operand::Reg(src)) if dst.class == RegClass::Gpr => {
                put!(self, "fmv.x.{view} x{LEFT}, f{}", low(src)?);
                self.write(&ops[0], LEFT, width)
            }
            (Operand::Reg(dst), Operand::Reg(src)) if src.class == RegClass::Gpr => {
                put!(self, "fmv.d.x f{}, x{}", low(dst)?, gpr(src)?);
                self.clear_high(dst)
            }
            (Operand::Reg(dst), Operand::Reg(src)) => {
                put!(self, "fmv.d f{}, f{}", low(dst)?, low(src)?);
                if keeps_rest {
                    return Ok(());
                }
                self.clear_high(dst)
            }
            (Operand::Reg(dst), Operand::Mem(mem)) => {
                if bytes == 4 {
                    self.load(LEFT, mem, 32)?;
                    put!(self, "fmv.d.x f{}, x{LEFT}", low(dst)?);
                } else {
                    self.read_float(&ops[1], bytes, low(dst)?)?;
                }
                self.clear_high(dst)
            }
            (Operand::Mem(mem), Operand::Reg(src)) => {
                let (base, disp) = self.place(mem, 0)?;
                if self.ordered(mem) {
                    put!(self, "fence");
                }
                let word = if bytes == 4 { "fsw" } else { "fsd" };
                put!(self, "{word} f{}, {disp}(x{base})", low(src)?);
                Ok(())
            }
            _ => Err("vector move".to_string()),
        }
    }

    fn clear_high(&mut self, reg: &Reg) -> Translated<()> {
        if reg.id < 8 {
            put!(self, "fmv.d.x f{}, x0", high(reg)?);
        }
        Ok(())
    }

    /// Applies an operation of general registers to both halves of two vectors.
    fn halves(&mut self, ops: &[Operand], action: impl Fn(&mut Self, u8, u8)) -> Translated<()> {
        let Operand::Reg(dst) = &ops[0] else {
            return Err("vector result".to_string());
        };
        let [a, b, c, d, _] = SPARE;
        if ops[0] == ops[1] && dst.id >= 8 {
            // Clearing a register is the only use of one without a high half.
            put!(self, "fmv.x.d x{a}, f{}", low(dst)?);
            action(self, a, a);
            put!(self, "fmv.d.x f{}, x{a}", low(dst)?);
            return Ok(());
        }
        self.read_halves(&ops[1], (c, d))?;
        self.read_halves(&ops[0], (a, b))?;
        action(self, a, c);
        action(self, b, d);
        self.write_halves(dst, (a, b))
    }

    /// Applies a floating-point operation to both halves of two vectors.
    fn packed(&mut self, ops: &[Operand], word: &str) -> Translated<()> {
        let Operand::Reg(dst) = &ops[0] else {
            return Err("vector result".to_string());
        };
        let (to, other) = ((low(dst)?, high(dst)?), (FLOAT, FLOAT + 1));
        let from = match &ops[1] {
            Operand::Reg(src) => (low(src)?, high(src)?),
            Operand::Mem(mem) => {
                let (base, disp) = self.place(mem, 8)?;
                put!(self, "fld f{}, {disp}(x{base})", other.0);
                put!(self, "fld f{}, {}(x{base})", other.1, disp + 8);
                other
            }
            _ => return Err("vector operand".to_string()),
        };
        if word == "fsqrt" {
            put!(self, "fsqrt.d f{}, f{}", to.0, from.0);
            put!(self, "fsqrt.d f{}, f{}", to.1, from.1);
        } else {
            put!(self, "{word}.d f{0}, f{0}, f{1}", to.0, from.0);
            put!(self, "{word}.d f{0}, f{0}, f{1}", to.1, from.1);
        }
        Ok(())
    }

    fn vector(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        let is_double = word.ends_with('d');
        let (size, bytes) = if is_double { ('d', 8) } else { ('s', 4) };
        let home = |operand: &Operand| match operand {
            Operand::Reg(reg) => low(reg),
            other => Err(format!("vector operand {other:?}")),
        };
        match word {
            "movdqu" | "movdqa" | "movups" | "movaps" | "movupd" | "movapd" => self.move_whole(ops),
            "movq" => self.move_part(ops, 8, false),
            "movd" => self.move_part(ops, 4, false),
            "movsd" => self.move_part(ops, 8, true),
            "movss" => self.move_part(ops, 4, true),
            "addsd" | "subsd" | "mulsd" | "divsd" | "addss" | "subss" | "mulss" | "divss" => {
                let dst = home(&ops[0])?;
                let right = self.read_number(&ops[1], bytes, FLOAT)?;
                let left = self.read_number(&ops[0], bytes, FLOAT + 1)?;
                put!(self, "f{}.{size} f{dst}, f{left}, f{right}", &word[..3]);
                Ok(())
            }
            "minsd" | "maxsd" | "minss" | "maxss" => {
                let dst = home(&ops[0])?;
                let right = self.read_number(&ops[1], bytes, FLOAT)?;
                let left = self.read_number(&ops[0], bytes, FLOAT + 1)?;
                // The second number is the result unless the first is beyond it.
                let (one, two) = if word.starts_with("min") {
                    (left, right)
                } else {
                    (right, left)
                };
                let kept = self.fresh_label();
                put!(self, "flt.{size} x{}, f{one}, f{two}", TEST[0]);
                self.branch_to(compare("bne", TEST[0], ZERO), &kept);
                put!(self, "fmv.{size} f{dst}, f{right}");
                self.label(kept);
                Ok(())
            }
            "sqrtsd" | "sqrtss" => {
                let dst = home(&ops[0])?;
                let source = self.read_number(&ops[1], bytes, FLOAT)?;
                put!(self, "fsqrt.{size} f{dst}, f{source}");
                Ok(())
            }
            "ucomisd" | "ucomiss" | "comisd" | "comiss" => {
                let right = self.read_number(&ops[1], bytes, FLOAT)?;
                let left = self.read_number(&ops[0], bytes, FLOAT + 1)?;
                for (to, from) in [(COMPARED.0, left), (COMPARED.1, right)] {
                    let word = if is_double { "fmv.d" } else { "fcvt.d.s" };
                    put!(self, "{word} f{to}, f{from}");
                }
                Ok(())
            }
            "cvtsd2ss" => {
                let dst = home(&ops[0])?;
                let source = self.read_float(&ops[1], 8, FLOAT)?;
                put!(self, "fcvt.s.d f{dst}, f{source}");
                Ok(())
            }
            "cvtss2sd" => {
                let dst = home(&ops[0])?;
                let source = self.read_number(&ops[1], 4, FLOAT)?;
                put!(self, "fcvt.d.s f{dst}, f{source}");
                Ok(())
            }
            "cvtsi2sd" | "cvtsi2ss" => {
                let dst = home(&ops[0])?;
                let width = width_of(&ops[1..])?;
                let source = self.read_wide(&ops[1], width, true, LEFT)?;
                put!(self, "fcvt.{size}.l f{dst}, x{source}");
                Ok(())
            }
            "cvttsd2si" | "cvttss2si" => self.truncate(ops, word == "cvttsd2si"),
            "addpd" => self.packed(ops, "fadd"),
            "subpd" => self.packed(ops, "fsub"),
            "mulpd" => self.packed(ops, "fmul"),
            "divpd" => self.packed(ops, "fdiv"),
            "sqrtpd" => self.packed(ops, "fsqrt"),
            "xorpd" | "xorps" | "pxor" => {
                self.halves(ops, |this, a, b| put!(this, "xor x{a}, x{a}, x{b}"))
            }
            "andpd" | "andps" | "pand" => {
                self.halves(ops, |this, a, b| put!(this, "and x{a}, x{a}, x{b}"))
            }
            "orpd" | "orps" | "por" => {
                self.halves(ops, |this, a, b| put!(this, "or x{a}, x{a}, x{b}"))
            }
            "andnpd" | "andnps" => self.halves(ops, |this, a, b| {
                put!(this, "not x{a}, x{a}");
                put!(this, "and x{a}, x{a}, x{b}");
            }),
            "pcmpeqb" => self.halves(ops, |this, a, b| {
                // Bytes of ones where the difference is zero.
                let [one, two] = TEST;
                put!(this, "xor x{a}, x{a}, x{b}");
                this.mov_imm(one, 0x7f7f_7f7f_7f7f_7f7f);
                put!(this, "and x{two}, x{a}, x{one}");
                put!(this, "add x{two}, x{two}, x{one}");
                put!(this, "or x{a}, x{a}, x{two}");
                put!(this, "or x{a}, x{a}, x{one}");
                put!(this, "not x{a}, x{a}");
                put!(this, "srli x{a}, x{a}, 7");
                put!(this, "slli x{two}, x{a}, 8");
                put!(this, "sub x{a}, x{two}, x{a}");
            }),
            "paddb" => self.halves(ops, |this, a, b| {
                let [one, two] = TEST;
                put!(this, "xor x{two}, x{a}, x{b}");
                this.mov_imm(one, 0x7f7f_7f7f_7f7f_7f7f);
                put!(this, "and x{a}, x{a}, x{one}");
                put!(this, "and x{b}, x{b}, x{one}");
                put!(this, "add x{a}, x{a}, x{b}");
                put!(this, "not x{one}, x{one}");
                put!(this, "and x{two}, x{two}, x{one}");
                put!(this, "xor x{a}, x{a}, x{two}");
            }),
            "pcmpgtb" => self.halves(ops, |this, a, b| {
                // Whether b is less than a, both moved so that the least byte is
                // zero: the borrows of a difference without carries between bytes.
                let [high, other] = TEST;
                this.mov_imm(high, HIGH_BITS);
                put!(this, "xor x{a}, x{a}, x{high}");
                put!(this, "xor x{b}, x{b}, x{high}");
                put!(this, "or x{other}, x{b}, x{high}");
                put!(this, "not x{LEFT}, x{high}");
                put!(this, "and x{LEFT}, x{a}, x{LEFT}");
                put!(this, "sub x{other}, x{other}, x{LEFT}");
                // The high bit of each byte is clear where the rest borrows.
                put!(this, "not x{other}, x{other}");
                put!(this, "not x{LEFT}, x{b}");
                put!(this, "xor x{RIGHT}, x{a}, x{b}");
                put!(this, "not x{RIGHT}, x{RIGHT}");
                put!(this, "and x{RIGHT}, x{RIGHT}, x{other}");
                put!(this, "and x{a}, x{a}, x{LEFT}");
                put!(this, "or x{a}, x{a}, x{RIGHT}");
                put!(this, "and x{a}, x{a}, x{high}");
                put!(this, "srli x{a}, x{a}, 7");
                put!(this, "slli x{other}, x{a}, 8");
                put!(this, "sub x{a}, x{other}, x{a}");
            }),
            "psrlw" | "psllw" => {
                let (Operand::Reg(dst), Operand::Imm(count)) = (&ops[0], &ops[1]) else {
                    return Err("variable vector shift".to_string());
                };
                let [a, b, mask, ..] = SPARE;
                let is_right = word == "psrlw";
                let kept = match (is_right, u32::try_from(*count)) {
                    (true, Ok(count @ 0..=15)) => 0xffff >> count,
                    (false, Ok(count @ 0..=15)) => (0xffff << count) & 0xffff,
                    _ => 0_u64,
                };
                let shift = if is_right { "srli" } else { "slli" };
                self.read_halves(&ops[0], (a, b))?;
                self.mov_imm(mask, (kept * 0x0001_0001_0001_0001) as i64);
                for half in [a, b] {
                    put!(self, "{shift} x{half}, x{half}, {}", count & 63);
                    put!(self, "and x{half}, x{half}, x{mask}");
                }
                self.write_halves(dst, (a, b))
            }
            "pshufd" => {
                let (Operand::Reg(dst), Operand::Imm(order)) = (&ops[0], &ops[2]) else {
                    return Err("shuffle without an order".to_string());
                };
                let [a, b, c, d, _] = SPARE;
                self.read_halves(&ops[1], (a, b))?;
                for (to, lanes) in [(c, order & 15), (d, (order >> 4) & 15)] {
                    for (part, lane) in [(to, lanes & 3), (TEST[0], lanes >> 2)] {
                        let half = if lane < 2 { a } else { b };
                        if lane & 1 == 0 {
                            put!(self, "slli x{part}, x{half}, 32");
                            put!(self, "srli x{part}, x{part}, 32");
                        } else {
                            put!(self, "srli x{part}, x{half}, 32");
                        }
                    }
                    put!(self, "slli x{0}, x{0}, 32", TEST[0]);
                    put!(self, "or x{to}, x{to}, x{}", TEST[0]);
                }
                self.write_halves(dst, (c, d))
            }
            "punpcklbw" | "punpckhbw" | "punpcklwd" | "punpckhwd" => {
                let Operand::Reg(dst) = &ops[0] else {
                    return Err("vector result".to_string());
                };
                let [a, b, c, d, _] = SPARE;
                self.read_halves(&ops[1], (c, d))?;
                self.read_halves(&ops[0], (a, b))?;
                if word.starts_with("punpckh") {
                    self.mov(a, b);
                    self.mov(c, d);
                }
                put!(self, "srli x{b}, x{a}, 32");
                put!(self, "srli x{d}, x{c}, 32");
                let are_bytes = word.ends_with("bw");
                for half in [a, b, c, d] {
                    self.spread(half, are_bytes);
                }
                for (to, from) in [(a, c), (b, d)] {
                    let size = if are_bytes { 8 } else { 16 };
                    put!(self, "slli x{from}, x{from}, {size}");
                    put!(self, "or x{to}, x{to}, x{from}");
                }
                self.write_halves(dst, (a, b))
            }
            "pcmpeqd" => self.halves(ops, |this, a, b| {
                let [one, two] = TEST;
                put!(this, "xor x{one}, x{a}, x{b}");
                put!(this, "srli x{two}, x{one}, 32");
                put!(this, "addiw x{one}, x{one}, 0");
                // Ones where a half is zero.
                for half in [one, two] {
                    put!(this, "snez x{half}, x{half}");
                    put!(this, "addi x{half}, x{half}, -1");
                }
                put!(this, "slli x{two}, x{two}, 32");
                put!(this, "slli x{one}, x{one}, 32");
                put!(this, "srli x{one}, x{one}, 32");
                put!(this, "or x{a}, x{one}, x{two}");
            }),
            "pshuflw" => {
                let (Operand::Reg(dst), Operand::Imm(order)) = (&ops[0], &ops[2]) else {
                    return Err("shuffle without an order".to_string());
                };
                let [a, b, c, ..] = SPARE;
                self.read_halves(&ops[1], (a, b))?;
                self.mov(c, ZERO);
                for lane in 0..4 {
                    let from = (order >> (2 * lane)) & 3;
                    self.lane(TEST[0], a, from, false);
                    put!(self, "slli x{0}, x{0}, {1}", TEST[0], 16 * lane);
                    put!(self, "or x{c}, x{c}, x{}", TEST[0]);
                }
                self.write_halves(dst, (c, b))
            }
            "paddw" | "psubw" | "pmullw" => {
                let action = match word {
                    "paddw" => "add",
                    "psubw" => "sub",
                    _ => "mul",
                };
                self.halves(ops, |this, a, b| {
                    let [one, two] = TEST;
                    this.mov(LEFT, ZERO);
                    for lane in 0..4 {
                        this.lane(one, a, lane, false);
                        this.lane(two, b, lane, false);
                        put!(this, "{action} x{one}, x{one}, x{two}");
                        put!(this, "slli x{one}, x{one}, 48");
                        put!(this, "srli x{one}, x{one}, {}", 48 - 16 * lane);
                        put!(this, "or x{LEFT}, x{LEFT}, x{one}");
                    }
                    this.mov(a, LEFT);
                })
            }
            "packuswb" => {
                let Operand::Reg(dst) = &ops[0] else {
                    return Err("vector result".to_string());
                };
                let [a, b, c, d, _] = SPARE;
                self.read_halves(&ops[1], (c, d))?;
                self.read_halves(&ops[0], (a, b))?;
                self.pack_bytes(a, b);
                self.pack_bytes(c, d);
                self.write_halves(dst, (a, c))
            }
            "unpcklpd" => {
                let (Operand::Reg(dst), Operand::Reg(src)) = (&ops[0], &ops[1]) else {
                    return Err("shuffle in memory".to_string());
                };
                put!(self, "fmv.d f{}, f{}", high(dst)?, low(src)?);
                Ok(())
            }
            "unpckhpd" => {
                let (Operand::Reg(dst), Operand::Reg(src)) = (&ops[0], &ops[1]) else {
                    return Err("shuffle in memory".to_string());
                };
                put!(self, "fmv.d f{}, f{}", low(dst)?, high(dst)?);
                put!(self, "fmv.d f{}, f{}", high(dst)?, high(src)?);
                Ok(())
            }
            "pmovmskb" => {
                let [a, b, ..] = SPARE;
                let [one, _] = TEST;
                self.read_halves(&ops[1], (a, b))?;
                for half in [a, b] {
                    // Gathers the sign bits in the highest byte.
                    self.mov_imm(one, 0x0101_0101_0101_0101);
                    put!(self, "srli x{half}, x{half}, 7");
                    put!(self, "and x{half}, x{half}, x{one}");
                    self.mov_imm(one, 0x0102_0408_1020_4080);
                    put!(self, "mul x{half}, x{half}, x{one}");
                    put!(self, "srli x{half}, x{half}, 56");
                }
                put!(self, "slli x{b}, x{b}, 8");
                put!(self, "or x{a}, x{a}, x{b}");
                self.write(&ops[0], a, 32)
            }
            other => Err(format!("vector instruction {other}")),
        }
    }

    /// Converts a float to an integer; the smallest one stands for values that
    /// do not fit.
    fn truncate(&mut self, ops: &[Operand], is_double: bool) -> Translated<()> {
        let width = width_of(&ops[..1])?;
        let bytes = if is_double { 8 } else { 4 };
        let source = self.read_number(&ops[1], bytes, FLOAT)?;
        let [result, limit, ..] = SPARE;
        let done = self.fresh_label();
        // fcvt.l.d or fcvt.l.s toward zero
        let encoding = if is_double {
            0xc220_1053_u32
        } else {
            0xc020_1053
        };
        let registers = u32::from(source) << 15 | u32::from(result) << 7;
        put!(self, ".u32 {}", encoding | registers);
        // What is too great, or no number, gives the greatest number.
        self.mov_imm(limit, if width == 64 { i64::MIN } else { -0x8000_0000 });
        if width == 64 {
            put!(self, "not x{LEFT}, x{limit}");
            self.branch_to(compare("bne", result, LEFT), &done);
        } else {
            put!(self, "addiw x{LEFT}, x{result}, 0");
            self.branch_to(compare("beq", result, LEFT), &done);
        }
        self.mov(result, limit);
        self.label(done);
        self.write(&ops[0], result, width)
    }
}

/// Divides rdx:rax by x29 into the quotient rax and the remainder rdx.
pub const LONG_DIVISION: &str = "__fol_native_udiv128";
/// Performs an x86-64 Linux system call.
pub const SYSTEM_CALL: &str = "__fol_native_syscall";
/// Change x7 alone, and x5, x6 and x29.
const TRAILING_ZEROS: &str = "__fol_native_ctz";
const LEADING_ZEROS: &str = "__fol_native_clz";
const ONES: &str = "__fol_native_ones";
const SWAP_BYTES: &str = "__fol_native_swap";

/// The high bit of each byte.
const HIGH_BITS: i64 = 0x8080_8080_8080_8080_u64 as i64;

/// Whether an item only moves a constant into a register other than rax and rdx.
fn loads_divisor(item: &FunctionItem) -> bool {
    match item {
        FunctionItem::Inst(inst) if inst.mnemonic == "mov" => matches!(
            inst.operands.as_slice(),
            [Operand::Reg(reg), Operand::Imm(_)] if reg.id != 0 && reg.id != 2
        ),
        _ => false,
    }
}

/// Turns each `la` into the pair of instructions that computes an address. The
/// second finds its distance through the first, by a symbol there.
pub fn expand_addresses(function: &mut Function) {
    let mut count = 0;
    let mut items = Vec::with_capacity(function.items.len());
    for item in std::mem::take(&mut function.items) {
        let FunctionItem::Inst(inst) = &item else {
            items.push(item);
            continue;
        };
        let ("la", [target, Operand::Symbol(symbol)]) =
            (inst.mnemonic.as_str(), inst.operands.as_slice())
        else {
            items.push(item);
            continue;
        };
        count += 1;
        let part = |mnemonic: &str, operands: Vec<Operand>| {
            FunctionItem::Inst(Instruction {
                mnemonic: mnemonic.to_string(),
                operands,
                ..inst.clone()
            })
        };
        let near = |name: String, modifier: RelocModifier| {
            Operand::Symbol(SymbolRef {
                name,
                modifier,
                ..symbol.clone()
            })
        };
        let anchor = format!("{ANCHOR}{}_{count}", function.name);
        let first = near(symbol.name.clone(), RelocModifier::PcrelHi);
        let second = near(anchor, RelocModifier::PcrelLo);
        items.push(part("auipc", vec![target.clone(), first]));
        items.push(part("addi", vec![target.clone(), target.clone(), second]));
    }
    function.items = items;
}

/// What the names of the symbols at the first instruction of a pair start with.
pub const ANCHOR: &str = "__fol_pcrel_";

/// Defines the symbols by which the second instruction of each pair finds the
/// first.
fn define_anchors(module: &mut asma::ir::AssembledModule) {
    use asma::ir::{DefinedSymbol, RelocKind};
    for section in &mut module.sections {
        let anchors = section.relocations.iter().filter(|relocation| {
            relocation.kind == RelocKind::RiscvPcrelLo12I && relocation.symbol.starts_with(ANCHOR)
        });
        let anchors = anchors.map(|relocation| DefinedSymbol {
            name: relocation.symbol.clone(),
            offset: relocation.offset - 4,
            size: 0,
            export: false,
            is_function: false,
        });
        let anchors: Vec<_> = anchors.collect();
        section.symbols.extend(anchors);
    }
}

/// The object of a module that was prepared for RISC-V.
pub fn emit_object(module: &mut asma::ir::AssembledModule) -> Result<Vec<u8>, AsmaError> {
    // The word of an ELF header that tells how numbers are passed: those of 64 bits
    // in registers of their own.
    const FLAGS_AT: usize = 48;
    const NUMBERS_IN_REGISTERS: u8 = 4;
    define_anchors(module);
    let mut object = asma::object::emit_object(module, TargetSpec::RISCV64_ELF)?;
    object[FLAGS_AT] |= NUMBERS_IN_REGISTERS;
    Ok(object)
}
