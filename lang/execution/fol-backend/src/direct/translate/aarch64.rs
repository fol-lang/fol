//! AArch64 code for the instructions the x86-64 emitters and the runtime use.
//!
//! Every x86-64 register has a fixed home. The stack pointer lives in x28, and
//! sp follows it downwards on 16-byte boundaries. Return addresses are pushed on
//! entry, so frames keep their x86-64 layout.

use super::boundary::{call_adapter, depth_mark, entry_adapter, CBoundary, CShape};
use super::depth::depths;
use super::flags::{condition, Carry, Flags, Kind, CF, SF, ZF};
use super::Ordering;
use crate::direct::x86_64::places::{mark, place_of};
use asma::arch::aarch64::bitmask::encode_bitmask_imm;
use asma::ir::{DataItem, Function, FunctionItem, Instruction, MemAddr, Operand, Reg, RegClass};
use asma::target::CallingConv;
use std::fmt::Write as _;

/// The home of each general register by its x86-64 number.
const HOMES: [u8; 16] = [8, 3, 2, 19, 28, 29, 1, 0, 4, 5, 9, 10, 20, 21, 22, 23];
const RSP: u8 = 4;
const RBP: u8 = 5;

/// Names of a condition's parts: any of them holds, or all of them do.
enum Test {
    Any(Vec<&'static str>),
    All(Vec<&'static str>),
    Never,
    Always,
    /// Zero, or not, of the flag register.
    Zero(bool),
    /// Sign, or not, of the flag register.
    Sign(bool),
}

pub struct Options<'a> {
    pub ordering: Ordering,
    /// Whether a symbol is translated code rather than native AArch64 code.
    pub translated: &'a dyn Fn(&str) -> bool,
    pub boundary: &'a CBoundary,
}

pub struct Translator<'a> {
    out: String,
    options: &'a Options<'a>,
    naked: bool,
    next_label: usize,
    live: u8,
    kind: Option<Kind>,
    /// Bytes on the stack above the return address, when they are known.
    depth: Option<i64>,
    /// Whether a conditional branch may not reach across the function.
    long: bool,
    /// The shape of the C call that comes next.
    c_call: Option<CShape>,
    adapters: Vec<String>,
}

type Translated<T> = Result<T, String>;

fn opposite(name: &str) -> &'static str {
    match name {
        "eq" => "ne",
        "ne" => "eq",
        "hs" => "lo",
        "lo" => "hs",
        "mi" => "pl",
        "pl" => "mi",
        "vs" => "vc",
        "vc" => "vs",
        "hi" => "ls",
        "ls" => "hi",
        "ge" => "lt",
        "lt" => "ge",
        "gt" => "le",
        _ => "gt",
    }
}

fn is_stack(mem: &MemAddr) -> bool {
    mem.base
        .as_ref()
        .is_some_and(|base| base.id == RSP || base.id == RBP)
}

fn gpr(reg: &Reg) -> Translated<u8> {
    if reg.class != RegClass::Gpr || reg.high_byte {
        return Err(format!("register {reg} has no home"));
    }
    HOMES
        .get(usize::from(reg.id))
        .copied()
        .ok_or_else(|| format!("register {reg} has no home"))
}

/// The home of a vector register, clear of the ones calls preserve.
fn vec_home(reg: &Reg) -> Translated<u8> {
    match reg.id {
        id @ 0..=7 => Ok(id),
        id @ 8..=15 => Ok(id + 8),
        _ => Err(format!("register {reg} has no home")),
    }
}

pub fn is_xmm(operand: &Operand) -> bool {
    matches!(operand, Operand::Reg(reg) if matches!(reg.class, RegClass::Vec | RegClass::Fp))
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

fn name(width: u16, id: u8) -> String {
    match (width, id) {
        (64, 31) => "xzr".to_string(),
        (_, 31) => "wzr".to_string(),
        (64, id) => format!("x{id}"),
        (_, id) => format!("w{id}"),
    }
}

const ZR: u8 = 31;
const FLAG: u8 = 15;
const ADDRESS: u8 = 16;
const SCRATCH: u8 = 17;

/// The most items of a function whose conditional branches all reach, at up to
/// thirteen instructions for each.
const LONG_FUNCTION: usize = 20_000;

macro_rules! put {
    ($self:ident, $($arg:tt)*) => {{
        $self.out.push_str("    ");
        let _ = writeln!($self.out, $($arg)*);
    }};
}

impl<'a> Translator<'a> {
    pub fn new(options: &'a Options<'a>) -> Self {
        Self {
            out: String::from(".arch aarch64\n.abi naked\n.section .text, align=16\n"),
            options,
            naked: false,
            next_label: 0,
            live: 0,
            kind: None,
            depth: None,
            long: false,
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

    pub fn function(&mut self, func: &Function) -> Translated<()> {
        let flags = Flags::of(&func.items);
        let depths = depths(&func.items);
        self.long = func.items.len() > LONG_FUNCTION;
        self.naked = func.sig.calling_conv == CallingConv::Naked;
        self.next_label = 0;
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
            let adapter = entry_adapter(&from_c, &entry.shape, &name, entry.export);
            self.adapters.push(adapter);
        }
        let _ = writeln!(self.out, "{export}fn {name}() {{");
        let pushes = func
            .items
            .iter()
            .take_while(|item| pushed_register(item).is_some())
            .count();
        self.push_registers(true, &func.items[..pushes])?;

        let mut index = pushes;
        while index < func.items.len() {
            self.live = flags.live_after[index];
            self.kind = flags.before[index].map(Kind::without_carry);
            self.depth = depths[index];
            index += match &func.items[index] {
                FunctionItem::Label { name, .. } => {
                    match self.options.boundary.marked(name) {
                        Some(shape) => self.c_call = Some(shape),
                        None => {
                            let _ = writeln!(self.out, "{name}:");
                        }
                    }
                    1
                }
                FunctionItem::Align { .. } => 1,
                FunctionItem::Data(_) => self.encoded(&func.items[index..])?,
                item @ FunctionItem::Inst(_) if pushed_register(item).is_some() => {
                    let count = func.items[index..]
                        .iter()
                        .take_while(|item| pushed_register(item).is_some())
                        .count();
                    self.push_registers(false, &func.items[index..index + count])?;
                    count
                }
                FunctionItem::Inst(inst) => {
                    self.instruction(inst, &func.items[..index])
                        .map_err(|error| {
                            let text = asma::syntax::format_instruction(inst);
                            format!("{}: {text}: {error}", func.name)
                        })?;
                    1
                }
            };
        }
        // The assembler wants an instruction that it knows behind each label.
        let is_known = |item: &FunctionItem| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic != "ud2");
        let is_label = |item: &FunctionItem| matches!(item, FunctionItem::Label { .. });
        let ends = [is_known as fn(&FunctionItem) -> bool, is_label];
        let [last_known, last_label] = ends.map(|is_it| func.items.iter().rposition(is_it));
        if last_label > last_known {
            put!(self, "brk #0");
        }
        self.out.push_str("}\n");
        Ok(())
    }

    /// Pushes registers, below the return address on entry.
    fn push_registers(&mut self, entry: bool, items: &[FunctionItem]) -> Translated<()> {
        let mut registers: Vec<u8> = if entry { vec![30] } else { Vec::new() };
        for reg in items.iter().filter_map(pushed_register) {
            registers.push(gpr(reg)?);
        }
        let size = registers.len() * 8;
        if size == 0 {
            return Ok(());
        }
        put!(self, "sub x28, x28, #{size}");
        self.lower_native_stack();
        for (slot, register) in registers.iter().rev().enumerate() {
            put!(self, "str x{register}, [x28, #{}]", slot * 8);
        }
        Ok(())
    }

    /// Keeps sp at or below the stack in use, where signal handlers start.
    fn lower_native_stack(&mut self) {
        // and sp, x28, #-16
        put!(self, ".u32 0x927cef9f");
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
                    let home = HOMES[usize::from(id)];
                    // mrs xN, tpidr_el0
                    put!(self, ".u32 {}", 0xd53b_d040_u32 | u32::from(home));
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
                    put!(self, "fmadd d0, d1, d0, d2");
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
            ("ldrb", "strb")
        } else {
            ("ldr", "str")
        };
        let value = if copies { 11 } else { 8 };
        let _ = writeln!(self.out, "{again}:");
        put!(self, "cbz x3, {done}");
        if copies {
            put!(self, "{load} w{value}, [x1], #{size}");
        }
        put!(self, "{store} w{value}, [x0], #{size}");
        put!(self, "sub x3, x3, #1");
        put!(self, "b {again}");
        let _ = writeln!(self.out, "{done}:");
    }

    fn mov_imm(&mut self, width: u16, id: u8, value: i64) {
        let value = if width == 64 {
            value as u64
        } else {
            u64::from(value as u32)
        };
        let halves = if width == 64 { 4 } else { 2 };
        let half = |at: u32| (value >> (at * 16)) & 0xffff;
        let ones = (0..halves).filter(|at| half(*at) == 0xffff).count();
        let register = name(width, id);
        let filler = if ones > halves as usize / 2 {
            0xffff
        } else {
            0
        };
        let mut started = false;
        for at in 0..halves {
            if half(at) == filler {
                continue;
            }
            let shift = at * 16;
            if started {
                put!(self, "movk {register}, #{}, lsl #{shift}", half(at));
            } else if filler == 0 {
                put!(self, "movz {register}, #{}, lsl #{shift}", half(at));
            } else {
                put!(
                    self,
                    "movn {register}, #{}, lsl #{shift}",
                    half(at) ^ 0xffff
                );
            }
            started = true;
        }
        if !started {
            let word = if filler == 0 { "movz" } else { "movn" };
            put!(self, "{word} {register}, #0");
        }
    }

    fn add_imm(&mut self, width: u16, dst: u8, src: u8, value: i64) {
        let (d, s) = (name(width, dst), name(width, src));
        let (word, size) = if value < 0 {
            ("sub", value.unsigned_abs())
        } else {
            ("add", value as u64)
        };
        if size == 0 {
            if dst != src {
                put!(self, "mov {d}, {s}");
            }
        } else if size < 4096 {
            put!(self, "{word} {d}, {s}, #{size}");
        } else if size < 1 << 24 {
            put!(self, "{word} {d}, {s}, #{}, lsl #12", size >> 12);
            if size & 0xfff != 0 {
                put!(self, "{word} {d}, {d}, #{}", size & 0xfff);
            }
        } else {
            self.mov_imm(width, SCRATCH, value);
            put!(self, "add {d}, {s}, {}", name(width, SCRATCH));
        }
    }

    fn symbol_address(&mut self, dst: u8, symbol: &str, offset: i64) {
        put!(self, "adrp x{dst}, @{symbol}");
        put!(self, "add x{dst}, x{dst}, lo12(@{symbol})");
        self.add_imm(64, dst, dst, offset);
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
                Some(base) => self.add_imm(64, dst, base, mem.disp),
                None => self.mov_imm(64, dst, mem.disp),
            }
            return Ok(());
        };
        let shift = mem.scale.trailing_zeros();
        let base = base.unwrap_or(ZR);
        put!(
            self,
            "add x{dst}, {}, x{}, lsl #{shift}",
            name(64, base),
            gpr(index)?
        );
        self.add_imm(64, dst, dst, mem.disp);
        Ok(())
    }

    /// The operand text of a memory access of `bytes`.
    fn place(&mut self, mem: &MemAddr, bytes: i64) -> Translated<String> {
        if let (Some(base), None, None) = (&mem.base, &mem.index, &mem.symbol) {
            let base = gpr(base)?;
            let scaled = mem.disp >= 0 && mem.disp % bytes == 0 && mem.disp / bytes < 4096;
            if mem.disp == 0 {
                return Ok(format!("[x{base}]"));
            }
            if scaled || (bytes < 16 && (-256..256).contains(&mem.disp)) {
                return Ok(format!("[x{base}, #{}]", mem.disp));
            }
        }
        self.address(ADDRESS, mem)?;
        Ok(format!("[x{ADDRESS}]"))
    }

    fn ordered(&self, mem: &MemAddr) -> bool {
        match self.options.ordering {
            Ordering::Symbols => mem.symbol.is_some(),
            Ordering::Shared => !is_stack(mem),
        }
    }

    /// Loads a value of up to 64 bits, extended with zeros.
    fn load(&mut self, dst: u8, mem: &MemAddr, width: u16) -> Translated<()> {
        let place = self.place(mem, i64::from(width / 8))?;
        match width {
            8 => put!(self, "ldrb w{dst}, {place}"),
            16 => put!(self, "ldrh w{dst}, {place}"),
            32 => put!(self, "ldr w{dst}, {place}"),
            64 => put!(self, "ldr x{dst}, {place}"),
            _ => return Err(format!("load of {width} bits")),
        }
        if self.ordered(mem) {
            put!(self, "dmb ishld");
        }
        Ok(())
    }

    fn store(&mut self, src: u8, mem: &MemAddr, width: u16) -> Translated<()> {
        let place = self.place(mem, i64::from(width / 8))?;
        if self.ordered(mem) {
            put!(self, "dmb ish");
        }
        match width {
            8 => put!(self, "strb {}, {place}", name(32, src)),
            16 => put!(self, "strh {}, {place}", name(32, src)),
            32 | 64 => put!(self, "str {}, {place}", name(width, src)),
            _ => return Err(format!("store of {width} bits")),
        }
        Ok(())
    }

    /// A register that holds an operand, with unspecified bits above a narrow
    /// one.
    fn read(&mut self, operand: &Operand, width: u16, scratch: u8) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) => gpr(reg),
            Operand::Mem(mem) => {
                self.load(scratch, mem, width)?;
                Ok(scratch)
            }
            Operand::Imm(0) => Ok(ZR),
            Operand::Imm(value) => {
                self.mov_imm(width.max(32), scratch, *value);
                Ok(scratch)
            }
            other => Err(format!("operand {other:?}")),
        }
    }

    /// Like read, with a narrow operand extended to 32 bits.
    fn read_wide(
        &mut self,
        operand: &Operand,
        width: u16,
        signed: bool,
        scratch: u8,
    ) -> Translated<u8> {
        let source = self.read(operand, width, scratch)?;
        if width >= 32 || (!signed && matches!(operand, Operand::Mem(_))) {
            return Ok(source);
        }
        self.extend(32, scratch, source, width, signed);
        Ok(scratch)
    }

    fn extend(&mut self, to: u16, dst: u8, src: u8, from: u16, signed: bool) {
        let word = if signed { "sbfx" } else { "ubfx" };
        put!(
            self,
            "{word} {}, {}, #0, #{from}",
            name(to, dst),
            name(to, src)
        );
    }

    fn write(&mut self, operand: &Operand, src: u8, width: u16) -> Translated<()> {
        match operand {
            Operand::Reg(reg) => {
                let dst = gpr(reg)?;
                if width < 32 {
                    // bfi xD, xS, #0, #width
                    let word = 0xb340_0000_u32
                        | (u32::from(width - 1) << 10)
                        | (u32::from(src) << 5)
                        | u32::from(dst);
                    put!(self, ".u32 {word}");
                } else if dst != src || width == 32 {
                    put!(self, "mov {}, {}", name(width, dst), name(width, src));
                }
                if dst == 28 {
                    self.lower_native_stack();
                }
                Ok(())
            }
            Operand::Mem(mem) => self.store(src, mem, width),
            other => Err(format!("destination {other:?}")),
        }
    }

    /// The register an operation may put its result into directly.
    fn target(operand: &Operand, width: u16, scratch: u8) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) if width >= 32 => gpr(reg),
            _ => Ok(scratch),
        }
    }

    fn finish_target(&mut self, operand: &Operand, result: u8, width: u16) -> Translated<()> {
        match operand {
            Operand::Reg(reg) if width >= 32 && gpr(reg)? == result => {
                if result == 28 {
                    self.lower_native_stack();
                }
                Ok(())
            }
            _ => self.write(operand, result, width),
        }
    }

    fn test(&self, condition: &str) -> Translated<Test> {
        let kind = self
            .kind
            .ok_or_else(|| "flags of unknown origin".to_string())?;
        let any = |names: &[&'static str]| Ok(Test::Any(names.to_vec()));
        let all = |names: &[&'static str]| Ok(Test::All(names.to_vec()));
        let carry = |carry: Option<Carry>, wanted: bool| {
            let carry = carry.ok_or_else(|| "carry of a comparison".to_string())?;
            Ok(match (carry, wanted) {
                (Carry::Set, true) | (Carry::Clear, false) => Test::Any(vec!["hs"]),
                (Carry::Set, false) | (Carry::Clear, true) => Test::Any(vec!["lo"]),
                (Carry::NotZero, true) => Test::Any(vec!["ne"]),
                (Carry::NotZero, false) => Test::Any(vec!["eq"]),
                (Carry::None, true) => Test::Never,
                (Carry::None, false) => Test::Always,
            })
        };
        match (kind, condition) {
            (Kind::Result(_), "e") => Ok(Test::Zero(true)),
            (Kind::Result(_), "ne") => Ok(Test::Zero(false)),
            (Kind::Result(_), "s") => Ok(Test::Sign(true)),
            (Kind::Result(_), "ns") => Ok(Test::Sign(false)),
            (Kind::Float, "p") => any(&["vs"]),
            (Kind::Float, "np") => any(&["vc"]),
            (Kind::Float, "b") => any(&["lt"]),
            (Kind::Float, "ae") => any(&["ge"]),
            (Kind::Float, "a") => any(&["gt"]),
            (Kind::Float, "be") => any(&["le"]),
            (Kind::Float, "e") => any(&["eq", "vs"]),
            (Kind::Float, "ne") => all(&["ne", "vc"]),
            (Kind::Product, "o") => any(&["ne"]),
            (Kind::Product, "no") => any(&["eq"]),
            (kind, "b") => carry(kind.carry(), true),
            (kind, "ae") => carry(kind.carry(), false),
            (Kind::Float | Kind::Product | Kind::Bit | Kind::Result(_), other) => {
                Err(format!("condition {other} after {kind:?}"))
            }
            (Kind::Sub, "be") => any(&["ls"]),
            (Kind::Sub, "a") => any(&["hi"]),
            (Kind::Add, "be") => any(&["hs", "eq"]),
            (Kind::Add, "a") => all(&["lo", "ne"]),
            (Kind::Logic, "be") => any(&["eq"]),
            (Kind::Logic, "a") => any(&["ne"]),
            (Kind::Logic, "o") => Ok(Test::Never),
            (Kind::Logic, "no") => Ok(Test::Always),
            (_, "o") => any(&["vs"]),
            (_, "no") => any(&["vc"]),
            (_, "e") => any(&["eq"]),
            (_, "ne") => any(&["ne"]),
            (_, "s") => any(&["mi"]),
            (_, "ns") => any(&["pl"]),
            (_, "l") => any(&["lt"]),
            (_, "ge") => any(&["ge"]),
            (_, "le") => any(&["le"]),
            (_, "g") => any(&["gt"]),
            (_, other) => Err(format!("condition {other}")),
        }
    }

    fn branch(&mut self, condition: &str, label: &str) -> Translated<()> {
        if !self.long {
            return self.near_branch(condition, label);
        }
        let (taken, skip) = (self.fresh_label(), self.fresh_label());
        self.near_branch(condition, &taken)?;
        put!(self, "b {skip}");
        let _ = writeln!(self.out, "{taken}:");
        put!(self, "b {label}");
        let _ = writeln!(self.out, "{skip}:");
        Ok(())
    }

    fn near_branch(&mut self, condition: &str, label: &str) -> Translated<()> {
        match self.test(condition)? {
            Test::Any(names) => names.iter().for_each(|name| put!(self, "b.{name} {label}")),
            Test::All(names) => {
                let skip = self.fresh_label();
                let (last, first) = names.split_last().expect("a condition has a part");
                for name in first {
                    put!(self, "b.{} {skip}", opposite(name));
                }
                put!(self, "b.{last} {label}");
                let _ = writeln!(self.out, "{skip}:");
            }
            Test::Never => {}
            Test::Always => put!(self, "b {label}"),
            Test::Zero(true) => put!(self, "cbz x{FLAG}, {label}"),
            Test::Zero(false) => put!(self, "cbnz x{FLAG}, {label}"),
            Test::Sign(set) => {
                put!(self, "lsr x{SCRATCH}, x{FLAG}, #63");
                let word = if set { "cbnz" } else { "cbz" };
                put!(self, "{word} x{SCRATCH}, {label}");
            }
        }
        Ok(())
    }

    /// Sets a register to one when a condition holds, else to zero.
    fn set(&mut self, condition: &str, dst: u8) -> Translated<()> {
        match self.test(condition)? {
            Test::Any(names) => {
                put!(self, "cset w{dst}, {}", names[0]);
                for name in &names[1..] {
                    put!(self, "csinc w{dst}, w{dst}, wzr, {}", opposite(name));
                }
            }
            Test::All(names) => {
                put!(self, "cset w{dst}, {}", names[0]);
                for name in &names[1..] {
                    put!(self, "csel w{dst}, w{dst}, wzr, {name}");
                }
            }
            Test::Never => put!(self, "mov w{dst}, wzr"),
            Test::Always => put!(self, "movz w{dst}, #1"),
            Test::Zero(set) => {
                // The high bit of clz is set for zero alone.
                put!(self, "clz x{dst}, x{FLAG}");
                put!(self, "lsr x{dst}, x{dst}, #6");
                if !set {
                    put!(self, "eor w{dst}, w{dst}, #1");
                }
            }
            Test::Sign(set) => {
                put!(self, "lsr x{dst}, x{FLAG}, #63");
                if !set {
                    put!(self, "eor w{dst}, w{dst}, #1");
                }
            }
        }
        Ok(())
    }

    fn select(&mut self, condition: &str, width: u16, dst: u8, src: u8) -> Translated<()> {
        let (d, s) = (name(width, dst), name(width, src));
        match self.test(condition)? {
            Test::Any(names) => {
                for name in names {
                    put!(self, "csel {d}, {s}, {d}, {name}");
                }
            }
            Test::All(names) => {
                let picked = name(width, SCRATCH);
                put!(self, "mov {picked}, {s}");
                for name in names {
                    put!(self, "csel {picked}, {picked}, {d}, {name}");
                }
                put!(self, "mov {d}, {picked}");
            }
            Test::Never => put!(self, "mov {d}, {d}"),
            Test::Always => put!(self, "mov {d}, {s}"),
            Test::Zero(_) | Test::Sign(_) => {
                // Blends under a mask of ones, which keeps NZCV.
                self.set(condition, SCRATCH)?;
                let (mask, part) = (name(width, SCRATCH), name(width, 13));
                put!(self, "neg {mask}, {mask}");
                put!(self, "and {part}, {s}, {mask}");
                put!(self, "bic {d}, {d}, {mask}");
                put!(self, "orr {d}, {d}, {part}");
            }
        }
        Ok(())
    }

    /// Puts the carry into C, plain or inverted.
    fn carry_into(&mut self, wanted: Carry) -> Translated<()> {
        let carry = self
            .kind
            .ok_or_else(|| "carry of unknown origin".to_string())?
            .carry();
        if carry == Some(wanted) {
            return Ok(());
        }
        self.set("b", SCRATCH)?;
        if wanted == Carry::Set {
            put!(self, "subs wzr, w{SCRATCH}, #1");
        } else {
            put!(self, "subs wzr, wzr, w{SCRATCH}");
        }
        Ok(())
    }

    /// Sets N and Z from a value and clears the rest.
    fn result_flags(&mut self, value: u8, width: u16) {
        if width < 32 {
            self.extend(32, SCRATCH, value, width, true);
            put!(self, "ands wzr, w{SCRATCH}, w{SCRATCH}");
        } else {
            let value = name(width, value);
            put!(self, "ands {}, {value}, {value}", name(width, ZR));
        }
    }

    /// Adds or subtracts, setting the flags of the operation's width. The result
    /// has unspecified bits above a narrow width.
    fn arithmetic(
        &mut self,
        word: &str,
        width: u16,
        dst: u8,
        left: u8,
        right: &Operand,
    ) -> Translated<()> {
        let flags = self.live != 0 || dst == ZR;
        if width < 32 {
            let right = self.read(right, width, 12)?;
            let shift = 32 - width;
            if flags {
                put!(self, "lsl w{FLAG}, {}, #{shift}", name(32, left));
                put!(self, "lsl w{SCRATCH}, {}, #{shift}", name(32, right));
                put!(self, "{word}s w{FLAG}, w{FLAG}, w{SCRATCH}");
                if dst != ZR {
                    put!(self, "lsr w{dst}, w{FLAG}, #{shift}");
                }
            } else {
                put!(
                    self,
                    "{word} w{dst}, {}, {}",
                    name(32, left),
                    name(32, right)
                );
            }
            return Ok(());
        }
        let suffix = if flags { "s" } else { "" };
        let (d, l) = (name(width, dst), name(width, left));
        if let Operand::Imm(value) = right {
            let value = if width == 32 {
                i64::from(*value as i32)
            } else {
                *value
            };
            if (0..4096).contains(&value) && left != ZR {
                put!(self, "{word}{suffix} {d}, {l}, #{value}");
                return Ok(());
            }
            if !flags && (-4095..0).contains(&value) {
                let other = if word == "add" { "sub" } else { "add" };
                put!(self, "{other} {d}, {l}, #{}", -value);
                return Ok(());
            }
        }
        let right = self.read(right, width, 12)?;
        put!(self, "{word}{suffix} {d}, {l}, {}", name(width, right));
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
        let wide = width.max(32);
        let (d, l) = (name(wide, dst), name(wide, left));
        let encodable = match right {
            Operand::Imm(value) => encode_bitmask_imm(*value as u64, wide == 64).map(|_| *value),
            _ => None,
        };
        match encodable {
            Some(value) if left != ZR => {
                let value = if wide == 32 {
                    i64::from(value as u32)
                } else {
                    value
                };
                put!(self, "{word} {d}, {l}, #{value}");
            }
            _ => {
                let right = self.read(right, width, 12)?;
                put!(self, "{word} {d}, {l}, {}", name(wide, right));
            }
        }
        Ok(())
    }

    /// Runs body on the value at an address until the new value, left in w11 or
    /// x11 by the body from the old one in w14 or x14, is stored atomically.
    fn atomically(
        &mut self,
        mem: &MemAddr,
        width: u16,
        body: impl FnOnce(&mut Self, &str) -> Translated<()>,
    ) -> Translated<()> {
        self.address(ADDRESS, mem)?;
        let (again, done) = (self.fresh_label(), self.fresh_label());
        let _ = writeln!(self.out, "{again}:");
        // ldaxr{b,h} and stlxr{b,h}
        let size = width.trailing_zeros() - 3;
        put!(
            self,
            ".u32 {}",
            0x085f_fc00_u32 | (size << 30) | (u32::from(ADDRESS) << 5) | 14
        );
        body(self, &done)?;
        put!(
            self,
            ".u32 {}",
            0x0800_fc00_u32 | (size << 30) | (7 << 16) | (u32::from(ADDRESS) << 5) | 11
        );
        put!(self, "cbnz w7, {again}");
        let _ = writeln!(self.out, "{done}:");
        put!(self, "dmb ish");
        Ok(())
    }

    fn locked(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        let wide = width.max(32);
        let (old, new) = (name(wide, 14), name(wide, 11));
        let Operand::Mem(mem) = &ops[0] else {
            return Err("lock without memory".to_string());
        };
        let word = inst.mnemonic.as_str();
        let one = Operand::Imm(1);
        let live = std::mem::take(&mut self.live);
        match word {
            "inc" | "dec" | "add" | "sub" | "and" | "or" | "xor" => {
                let operand = ops.get(1).unwrap_or(&one);
                let right = match operand {
                    Operand::Imm(value) => {
                        self.mov_imm(wide, 13, *value);
                        13
                    }
                    other => self.read(other, width, 13)?,
                };
                let right = name(wide, right);
                let action = match word {
                    "inc" | "add" => "add",
                    "dec" | "sub" => "sub",
                    "or" => "orr",
                    "xor" => "eor",
                    _ => "and",
                };
                self.atomically(mem, width, |this, _| {
                    put!(this, "{action} {new}, {old}, {right}");
                    Ok(())
                })?;
                if live != 0 {
                    if width < 32 || (live & CF != 0 && matches!(word, "inc" | "dec")) {
                        return Err("flags of a narrow locked operation".to_string());
                    }
                    let zero = name(wide, ZR);
                    match action {
                        "add" | "sub" => put!(self, "{action}s {zero}, {old}, {right}"),
                        _ => self.result_flags(11, width),
                    }
                }
            }
            "xadd" => {
                let Operand::Reg(reg) = &ops[1] else {
                    return Err("xadd without a register".to_string());
                };
                if live != 0 {
                    return Err("flags of xadd".to_string());
                }
                let right = name(wide, gpr(reg)?);
                self.atomically(mem, width, |this, _| {
                    put!(this, "add {new}, {old}, {right}");
                    Ok(())
                })?;
                self.write(&ops[1], 14, width)?;
            }
            "xchg" => {
                let source = self.read(&ops[1], width, 13)?;
                self.atomically(mem, width, |this, _| {
                    put!(this, "mov {new}, {}", name(wide, source));
                    Ok(())
                })?;
                self.write(&ops[1], 14, width)?;
            }
            "cmpxchg" => {
                let source = self.read(&ops[1], width, 13)?;
                if width < 32 {
                    return Err("narrow cmpxchg".to_string());
                }
                let expected = name(wide, HOMES[0]);
                let zero = name(wide, ZR);
                self.atomically(mem, width, |this, done| {
                    put!(this, "subs {zero}, {expected}, {old}");
                    put!(this, "b.ne {done}");
                    put!(this, "mov {new}, {}", name(wide, source));
                    Ok(())
                })?;
                put!(self, "csel x8, x8, x14, eq");
            }
            other => return Err(format!("lock {other}")),
        }
        Ok(())
    }

    fn shift(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(&ops[..1])?;
        let wide = width.max(32);
        let word = inst.mnemonic.as_str();
        let signed = word == "sar";
        if self.live != 0 && !matches!(ops[1], Operand::Imm(_)) {
            return Err("flags of a variable shift".to_string());
        }
        let left = self.read_wide(&ops[0], width, signed, 11)?;
        let result = Self::target(&ops[0], width, 11)?;
        let action = match word {
            "shl" | "sal" => "lsl",
            "shr" => "lsr",
            _ => "asr",
        };
        let (d, l) = (name(wide, result), name(wide, left));
        let count = match &ops[1] {
            Operand::Imm(value) => Some((*value as u32) & u32::from(wide - 1)),
            _ => None,
        };
        if self.live & CF != 0 {
            // The last bit shifted out, for a count that is not zero.
            let Some(count @ 1..) = count else {
                return Err("carry of a variable shift".to_string());
            };
            if self.live & !CF != 0 {
                return Err("carry and result of a shift".to_string());
            }
            let bit = if action == "lsl" {
                u32::from(width) - count
            } else {
                count - 1
            };
            put!(self, "ubfx {}, {l}, #{bit}, #1", name(wide, FLAG));
        }
        match count {
            Some(0) => put!(self, "mov {d}, {l}"),
            Some(count) => put!(self, "{action} {d}, {l}, #{count}"),
            None => {
                let count = self.read(&ops[1], 8, 12)?;
                put!(self, "{action} {d}, {l}, {}", name(wide, count));
            }
        }
        if self.live & CF != 0 {
            put!(self, "ands wzr, w{FLAG}, #1");
        } else if self.live != 0 {
            self.result_flags(result, width);
        }
        self.finish_target(&ops[0], result, width)
    }

    fn rotate(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(&ops[..1])?;
        if inst.mnemonic == "rcr" {
            if ops[1] != Operand::Imm(1) || width < 32 {
                return Err("rotation through the carry".to_string());
            }
            self.set("b", 13)?;
            let left = self.read(&ops[0], width, 11)?;
            let result = Self::target(&ops[0], width, 11)?;
            put!(self, "ands wzr, {}, #1", name(32, left));
            // extr result, carry, left, #1
            let base = if width == 64 {
                0x93c0_0400
            } else {
                0x1380_0400_u32
            };
            let word = base | (u32::from(left) << 16) | (13 << 5) | u32::from(result);
            put!(self, ".u32 {word}");
            return self.finish_target(&ops[0], result, width);
        }
        if self.live & CF != 0 {
            return Err("carry of a rotation".to_string());
        }
        let left_turn = inst.mnemonic == "rol";
        if width < 32 {
            let Operand::Imm(count) = ops[1] else {
                return Err("narrow variable rotation".to_string());
            };
            let count = count as u16 % width;
            let right = if left_turn { width - count } else { count } % width;
            let value = self.read_wide(&ops[0], width, false, 11)?;
            put!(self, "orr w11, w{value}, w{value}, lsl #{width}");
            put!(self, "lsr w11, w11, #{right}");
            return self.write(&ops[0], 11, width);
        }
        let left = self.read(&ops[0], width, 11)?;
        let result = Self::target(&ops[0], width, 11)?;
        let (d, l) = (name(width, result), name(width, left));
        match &ops[1] {
            Operand::Imm(count) => {
                let count = (*count as u16) % width;
                let right = if left_turn { width - count } else { count } % width;
                if right == 0 {
                    put!(self, "mov {d}, {l}");
                } else {
                    put!(self, "ror {d}, {l}, #{right}");
                }
            }
            other => {
                let count = self.read(other, 8, 12)?;
                if left_turn {
                    put!(self, "neg w{SCRATCH}, {}", name(32, count));
                    put!(self, "ror {d}, {l}, {}", name(width, SCRATCH));
                } else {
                    put!(self, "ror {d}, {l}, {}", name(width, count));
                }
            }
        }
        self.finish_target(&ops[0], result, width)
    }

    /// Replaces the low 16 bits of a register.
    fn set_low_half(&mut self, to: u8, from: u8) {
        let registers = u32::from(from) << 5 | u32::from(to);
        put!(self, ".u32 {}", 0xb340_0000_u32 | (15 << 10) | registers);
    }

    /// Clears Z when a product does not fit the width of its factors.
    fn mark_wide(&mut self, product: u8, width: u16, signed: bool) {
        if self.live != 0 {
            self.extend(64, SCRATCH, product, width, signed);
            let size = if width == 32 { 64 } else { 32 };
            let (product, low) = (name(size, product), name(size, SCRATCH));
            put!(self, "subs {}, {product}, {low}", name(size, ZR));
        }
    }

    fn multiply(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        if ops.len() == 1 {
            // rdx:rax = rax * operand
            let signed = inst.mnemonic == "imul";
            let right = self.read_wide(&ops[0], width, signed, 12)?;
            match width {
                64 => {
                    put!(self, "mov x11, x{right}");
                    let high = if signed { "smulh" } else { "umulh" };
                    put!(self, "{high} x2, x8, x11");
                    put!(self, "mul x8, x8, x11");
                    if self.live != 0 {
                        if signed {
                            put!(self, "asr x{SCRATCH}, x8, #63");
                            put!(self, "subs xzr, x2, x{SCRATCH}");
                        } else {
                            put!(self, "ands xzr, x2, x2");
                        }
                    }
                }
                32 => {
                    self.extend(64, 11, right, 32, signed);
                    self.extend(64, 13, HOMES[0], 32, signed);
                    put!(self, "mul x11, x13, x11");
                    self.mark_wide(11, 32, signed);
                    put!(self, "lsr x2, x11, #32");
                    put!(self, "mov w8, w11");
                }
                _ => {
                    self.extend(32, 11, HOMES[0], width, signed);
                    put!(self, "mul w11, w11, w{right}");
                    self.mark_wide(11, width, signed);
                    self.set_low_half(8, 11);
                    if width == 16 {
                        put!(self, "lsr w11, w11, #16");
                        self.set_low_half(2, 11);
                    }
                }
            }
            return Ok(());
        }
        let (left, right) = match ops.as_slice() {
            [left, right] => (left, right),
            [_, left, right] => (left, right),
            _ => return Err("multiplication".to_string()),
        };
        let left = self.read_wide(left, width, true, 11)?;
        let right = self.read_wide(right, width, true, 12)?;
        let result = Self::target(&ops[0], width, 13)?;
        if self.live == 0 {
            let wide = width.max(32);
            put!(
                self,
                "mul {}, {}, {}",
                name(wide, result),
                name(wide, left),
                name(wide, right)
            );
        } else if width == 64 {
            put!(
                self,
                "smulh x{SCRATCH}, {}, {}",
                name(64, left),
                name(64, right)
            );
            put!(
                self,
                "mul x{result}, {}, {}",
                name(64, left),
                name(64, right)
            );
            put!(self, "asr x{FLAG}, x{result}, #63");
            put!(self, "subs xzr, x{SCRATCH}, x{FLAG}");
        } else {
            self.extend(64, SCRATCH, left, 32, true);
            self.extend(64, FLAG, right, 32, true);
            put!(self, "mul x{SCRATCH}, x{SCRATCH}, x{FLAG}");
            self.extend(64, FLAG, SCRATCH, width, true);
            put!(self, "subs xzr, x{SCRATCH}, x{FLAG}");
            put!(self, "mov w{result}, w{SCRATCH}");
        }
        self.finish_target(&ops[0], result, width)
    }

    /// Divides rdx:rax, given what filled rdx.
    fn divide(&mut self, inst: &Instruction, earlier: &[FunctionItem]) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        let signed = inst.mnemonic == "idiv";
        let word = if signed { "sdiv" } else { "udiv" };
        let extended = earlier
            .iter()
            .rev()
            .find(|item| !loads_divisor(item))
            .is_some_and(|item| matches!(item, FunctionItem::Inst(inst) if inst.mnemonic == "cqo"));
        let divisor = self.read_wide(&ops[0], width, signed, 12)?;
        match width {
            64 if signed => {
                if !extended {
                    return Err("signed division of 128 bits".to_string());
                }
                put!(self, "mov x11, x{divisor}");
                put!(self, "sdiv x13, x8, x11");
                put!(self, "msub x2, x13, x11, x8");
                put!(self, "mov x8, x13");
            }
            64 => {
                let (long, done) = (self.fresh_label(), self.fresh_label());
                put!(self, "mov x11, x{divisor}");
                put!(self, "cbnz x2, {long}");
                put!(self, "udiv x13, x8, x11");
                put!(self, "msub x2, x13, x11, x8");
                put!(self, "mov x8, x13");
                put!(self, "b {done}");
                let _ = writeln!(self.out, "{long}:");
                put!(self, "bl @{LONG_DIVISION}");
                let _ = writeln!(self.out, "{done}:");
            }
            32 => {
                self.extend(64, 11, divisor, 32, signed);
                // The dividend is edx:eax.
                put!(self, "mov w13, w8");
                put!(self, "orr x13, x13, x2, lsl #32");
                put!(self, "{word} x14, x13, x11");
                put!(self, "msub x2, x14, x11, x13");
                put!(self, "mov w8, w14");
                put!(self, "mov w2, w2");
            }
            16 => {
                self.extend(32, 13, HOMES[0], 16, false);
                put!(self, "orr w13, w13, w2, lsl #16");
                put!(self, "{word} w14, w13, w{divisor}");
                put!(self, "msub w13, w14, w{divisor}, w13");
                self.set_low_half(8, 14);
                self.set_low_half(2, 13);
            }
            _ => {
                // al and ah are the quotient and remainder of ax.
                self.extend(32, 13, HOMES[0], 16, signed);
                put!(self, "{word} w14, w13, w{divisor}");
                put!(self, "msub w13, w14, w{divisor}, w13");
                put!(self, "ubfx w14, w14, #0, #8");
                put!(self, "orr w14, w14, w13, lsl #8");
                self.set_low_half(8, 14);
            }
        }
        Ok(())
    }

    fn bit_test(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let width = width_of(ops)?;
        if matches!((&ops[0], &ops[1]), (Operand::Mem(_), Operand::Reg(_))) {
            return Err("bit string in memory".to_string());
        }
        let (r, one) = (|id| name(width, id), name(width, 13));
        let value = self.read(&ops[0], width, 11)?;
        match &ops[1] {
            Operand::Imm(at) => {
                self.mov_imm(width, 13, 1_i64 << (at & i64::from(width - 1)));
            }
            other => {
                let at = self.read(other, width, 12)?;
                put!(self, "movz {one}, #1");
                put!(self, "lsl {one}, {one}, {}", r(at));
            }
        }
        if self.live & CF != 0 {
            put!(self, "ands {}, {}, {one}", r(ZR), r(value));
        }
        let action = match inst.mnemonic.as_str() {
            "bts" => "orr",
            "btr" => "bic",
            "btc" => "eor",
            _ => return Ok(()),
        };
        let result = Self::target(&ops[0], width, 11)?;
        put!(self, "{action} {}, {}, {one}", r(result), r(value));
        self.finish_target(&ops[0], result, width)
    }

    fn call(&mut self, operand: &Operand) -> Translated<()> {
        let mut shape = self.c_call.take();
        match operand {
            Operand::Symbol(symbol)
                if shape.is_none() && (self.options.translated)(&symbol.name) =>
            {
                put!(self, "bl @{}", self.symbol(&symbol.name));
                self.mark_depth();
                return Ok(());
            }
            Operand::Symbol(_) => {
                shape.get_or_insert_with(CShape::registers);
            }
            _ => {}
        }
        let target = match operand {
            Operand::Symbol(symbol) => Some(symbol.name.as_str()),
            other => {
                let target = self.read(other, 64, ADDRESS)?;
                if target != ADDRESS {
                    put!(self, "mov x{ADDRESS}, x{target}");
                }
                None
            }
        };
        match shape {
            Some(shape) if !shape.is_plain() => {
                let name = self.add_call_adapter(&shape, target);
                put!(self, "bl @{name}");
            }
            shape => {
                match target {
                    Some(target) => put!(self, "bl @{target}"),
                    None => put!(self, "blr x{ADDRESS}"),
                }
                if shape.is_some() {
                    put!(self, "mov x8, x0");
                    put!(self, "mov x2, x1");
                } else {
                    self.mark_depth();
                }
            }
        }
        Ok(())
    }

    fn mark_depth(&mut self) {
        let words = self.depth.and_then(|depth| u16::try_from(depth / 8).ok());
        if let Some(words) = words.filter(|_| !self.naked) {
            put!(self, ".u32 {}", depth_mark(words));
        }
    }

    fn add_call_adapter(&mut self, shape: &CShape, target: Option<&str>) -> String {
        let name = format!("__fol_to_c_{}", self.adapters.len());
        self.adapters.push(call_adapter(&name, shape, target));
        name
    }

    /// The name of a translated function; C knows an exported one by its own.
    fn symbol(&self, name: &str) -> String {
        match self.options.boundary.entries().get(name) {
            Some(entry) if entry.export => format!("{name}__translated"),
            _ => name.to_string(),
        }
    }

    fn return_address(&mut self) {
        put!(self, "ldr x30, [x28], #8");
    }

    fn jump(&mut self, operand: &Operand) -> Translated<()> {
        let shape = self.c_call.take();
        match operand {
            Operand::Label(label) => put!(self, "b {label}"),
            Operand::Symbol(symbol)
                if shape.is_none() && (self.options.translated)(&symbol.name) =>
            {
                self.return_address();
                put!(self, "b @{}", self.symbol(&symbol.name));
            }
            Operand::Symbol(symbol) => {
                let shape = shape.unwrap_or_else(CShape::registers);
                let name = self.add_call_adapter(&shape, Some(&symbol.name));
                self.return_address();
                put!(self, "b @{name}");
            }
            other => {
                let target = self.read(other, 64, ADDRESS)?;
                if !self.naked {
                    self.return_address();
                }
                put!(self, "br x{target}");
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
        if ops.iter().any(is_xmm) || matches!(word, "ucomisd" | "ucomiss") {
            return self.vector(inst);
        }
        if let Some(condition) = condition(word) {
            return match word.as_bytes()[0] {
                b'j' => match &ops[0] {
                    Operand::Label(label) => self.branch(condition, label),
                    Operand::Symbol(symbol) => {
                        let (taken, skip) = (self.fresh_label(), self.fresh_label());
                        self.branch(condition, &taken)?;
                        put!(self, "b {skip}");
                        let _ = writeln!(self.out, "{taken}:");
                        self.jump(&Operand::Symbol(symbol.clone()))?;
                        let _ = writeln!(self.out, "{skip}:");
                        Ok(())
                    }
                    other => Err(format!("jump to {other:?}")),
                },
                b's' => {
                    self.set(condition, 11)?;
                    self.write(&ops[0], 11, 8)
                }
                _ => {
                    let width = width_of(ops)?;
                    let source = self.read(&ops[1], width, 12)?;
                    let Operand::Reg(reg) = &ops[0] else {
                        return Err("cmov without a register".to_string());
                    };
                    self.select(condition, width.max(32), gpr(reg)?, source)
                }
            };
        }
        match word {
            "mov" | "movabs" => {
                let width = width_of(ops)?;
                if let (Operand::Reg(reg), Operand::Imm(value)) = (&ops[0], &ops[1]) {
                    if width >= 32 {
                        self.mov_imm(width, gpr(reg)?, *value);
                        return Ok(());
                    }
                }
                if let (Operand::Reg(reg), Operand::Mem(mem)) = (&ops[0], &ops[1]) {
                    if width >= 32 {
                        return self.load(gpr(reg)?, mem, width);
                    }
                }
                let source = self.read(&ops[1], width, 11)?;
                self.write(&ops[0], source, width)
            }
            "movzx" | "movsx" | "movsxd" => {
                let Operand::Reg(reg) = &ops[0] else {
                    return Err("extension without a register".to_string());
                };
                let from = width_of(&ops[1..])?;
                if let Operand::Reg(source) = &ops[1] {
                    if source.high_byte && word == "movzx" {
                        // The low register of the pair, from its second byte.
                        let home = HOMES[usize::from(source.id & 3)];
                        put!(self, "ubfx w{}, w{home}, #8, #8", gpr(reg)?);
                        return Ok(());
                    }
                }
                let source = self.read(&ops[1], from, 11)?;
                let signed = word != "movzx";
                let to = if reg.width < 32 { 32 } else { reg.width };
                if reg.width < 32 {
                    self.extend(to, 11, source, from, signed);
                    return self.write(&ops[0], 11, reg.width);
                }
                let dst = gpr(reg)?;
                if signed || !matches!(ops[1], Operand::Mem(_)) {
                    self.extend(to, dst, source, from, signed);
                } else {
                    put!(self, "mov w{dst}, w{source}");
                }
                Ok(())
            }
            "cbw" => {
                self.extend(32, 11, 8, 8, true);
                self.set_low_half(8, 11);
                Ok(())
            }
            "cwde" => {
                self.extend(32, 8, 8, 16, true);
                Ok(())
            }
            "cdqe" => {
                self.extend(64, 8, 8, 32, true);
                Ok(())
            }
            "cwd" => {
                self.extend(32, 11, 8, 16, true);
                put!(self, "asr w11, w11, #16");
                self.set_low_half(2, 11);
                Ok(())
            }
            "cdq" => {
                put!(self, "asr w2, w8, #31");
                Ok(())
            }
            "cqo" => {
                put!(self, "asr x2, x8, #63");
                Ok(())
            }
            "lea" => {
                let (Operand::Reg(reg), Operand::Mem(mem)) = (&ops[0], &ops[1]) else {
                    return Err("lea without an address".to_string());
                };
                let dst = gpr(reg)?;
                match &mem.symbol {
                    Some(symbol)
                        if self
                            .options
                            .boundary
                            .entries()
                            .get(&symbol.name)
                            .is_some_and(|entry| !entry.export) =>
                    {
                        self.symbol_address(dst, &c_entry_symbol(&symbol.name), 0);
                    }
                    _ => self.address(dst, mem)?,
                }
                if reg.width == 32 {
                    put!(self, "mov w{dst}, w{dst}");
                }
                if dst == 28 {
                    self.lower_native_stack();
                }
                Ok(())
            }
            "push" => {
                let source = self.read(&ops[0], 64, 11)?;
                put!(self, "sub x28, x28, #8");
                self.lower_native_stack();
                put!(self, "str {}, [x28]", name(64, source));
                Ok(())
            }
            "pop" => {
                let result = Self::target(&ops[0], 64, 11)?;
                put!(self, "ldr x{result}, [x28], #8");
                match &ops[0] {
                    Operand::Reg(_) => Ok(()),
                    other => self.write(other, result, 64),
                }
            }
            "cmp" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, 11)?;
                self.arithmetic("sub", width, ZR, left, &ops[1])
            }
            "add" | "sub" => {
                let width = width_of(ops)?;
                if let (Operand::Reg(reg), Operand::Imm(value)) = (&ops[0], &ops[1]) {
                    if reg.id == RSP && self.live == 0 {
                        let value = if word == "add" { *value } else { -*value };
                        self.add_imm(64, 28, 28, value);
                        if value < 0 {
                            self.lower_native_stack();
                        }
                        return Ok(());
                    }
                }
                let left = self.read(&ops[0], width, 11)?;
                let result = Self::target(&ops[0], width, 13)?;
                self.arithmetic(word, width, result, left, &ops[1])?;
                self.finish_target(&ops[0], result, width)
            }
            "adc" | "sbb" => {
                let width = width_of(ops)?;
                if width < 32 {
                    return Err("narrow addition with carry".to_string());
                }
                let left = self.read(&ops[0], width, 11)?;
                let right = self.read(&ops[1], width, 12)?;
                let result = Self::target(&ops[0], width, 13)?;
                let adds = word == "adc";
                self.carry_into(if adds { Carry::Set } else { Carry::Clear })?;
                // adcs or sbcs
                let encoding = if adds { 0x3a00_0000 } else { 0x7a00_0000_u32 }
                    | (u32::from(width == 64) << 31)
                    | (u32::from(right) << 16)
                    | (u32::from(left) << 5)
                    | u32::from(result);
                put!(self, ".u32 {encoding}");
                self.finish_target(&ops[0], result, width)
            }
            "inc" | "dec" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, 11)?;
                let result = Self::target(&ops[0], width, 13)?;
                let action = if word == "inc" { "add" } else { "sub" };
                if self.live & CF != 0 {
                    let wide = width.max(32);
                    put!(
                        self,
                        "{action} {}, {}, #1",
                        name(wide, result),
                        name(wide, left)
                    );
                    if self.live & (ZF | SF) != 0 {
                        self.extend(64, FLAG, result, width, true);
                    }
                } else {
                    self.arithmetic(action, width, result, left, &Operand::Imm(1))?;
                }
                self.finish_target(&ops[0], result, width)
            }
            "neg" => {
                let width = width_of(ops)?;
                let result = Self::target(&ops[0], width, 13)?;
                self.arithmetic("sub", width, result, ZR, &ops[0])?;
                self.finish_target(&ops[0], result, width)
            }
            "not" => {
                let width = width_of(ops)?;
                let wide = width.max(32);
                let source = self.read(&ops[0], width, 11)?;
                let result = Self::target(&ops[0], width, 11)?;
                put!(self, "mvn {}, {}", name(wide, result), name(wide, source));
                self.finish_target(&ops[0], result, width)
            }
            "test" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, 11)?;
                if ops[0] == ops[1] {
                    self.result_flags(left, width);
                } else if width < 32 {
                    self.logic("and", width, 13, left, &ops[1])?;
                    self.result_flags(13, width);
                } else {
                    self.logic("ands", width, ZR, left, &ops[1])?;
                }
                Ok(())
            }
            "and" | "or" | "xor" => {
                let width = width_of(ops)?;
                let result = Self::target(&ops[0], width, 13)?;
                if word == "xor" && ops[0] == ops[1] {
                    put!(
                        self,
                        "mov {}, {}",
                        name(width.max(32), result),
                        name(width.max(32), ZR)
                    );
                } else {
                    let left = self.read(&ops[0], width, 11)?;
                    let action = match word {
                        "and" => "and",
                        "or" => "orr",
                        _ => "eor",
                    };
                    self.logic(action, width, result, left, &ops[1])?;
                }
                if self.live != 0 {
                    self.result_flags(result, width);
                }
                self.finish_target(&ops[0], result, width)
            }
            "shl" | "sal" | "shr" | "sar" => self.shift(inst),
            "rol" | "ror" | "rcr" => self.rotate(inst),
            "mul" | "imul" => self.multiply(inst),
            "div" | "idiv" => self.divide(inst, earlier),
            "bt" | "bts" | "btr" | "btc" => self.bit_test(inst),
            "bswap" => {
                let width = width_of(ops)?;
                let register = self.read(&ops[0], width, 11)?;
                let register = name(width, register);
                put!(self, "rev {register}, {register}");
                Ok(())
            }
            "bsf" | "bsr" | "tzcnt" | "lzcnt" => {
                let width = width_of(ops)?;
                let source = self.read(&ops[1], width, 11)?;
                let result = Self::target(&ops[0], width, 13)?;
                let (d, s) = (name(width, result), name(width, source));
                let scans = matches!(word, "bsf" | "bsr");
                if self.live & !if scans { ZF } else { 0 } != 0 {
                    return Err("flags of a bit count".to_string());
                }
                // A scan of zero leaves its target alone.
                let kept = self.read(&ops[0], width, 14)?;
                if scans {
                    put!(self, "mov x14, x{kept}");
                    put!(self, "ands {}, {s}, {s}", name(width, ZR));
                }
                if matches!(word, "bsf" | "tzcnt") {
                    put!(self, "rbit {d}, {s}");
                    put!(self, "clz {d}, {d}");
                } else {
                    put!(self, "clz {d}, {s}");
                    if word == "bsr" {
                        put!(self, "eor {d}, {d}, #{}", width - 1);
                    }
                }
                if scans {
                    put!(self, "csel {d}, {d}, {}, ne", name(width, 14));
                }
                self.finish_target(&ops[0], result, width)
            }
            "popcnt" => {
                let width = width_of(ops)?;
                if self.live != 0 {
                    return Err("flags of a bit count".to_string());
                }
                let source = self.read_wide(&ops[1], width, false, 11)?;
                if width == 64 {
                    put!(self, "fmov d24, x{source}");
                } else {
                    put!(self, "fmov s24, w{source}");
                }
                put!(self, "cnt v24.8b, v24.8b");
                put!(self, "addv b24, v24.8b");
                put!(self, "fmov w11, s24");
                self.write(&ops[0], 11, width)
            }
            "xchg" => {
                let width = width_of(ops)?;
                let left = self.read(&ops[0], width, 11)?;
                put!(self, "mov x13, x{left}");
                let right = self.read(&ops[1], width, 12)?;
                self.write(&ops[0], right, width)?;
                self.write(&ops[1], 13, width)
            }
            "call" => {
                if let Some(place) = place_of(inst) {
                    self.next_label += 1;
                    put!(self, "{}:", mark(self.next_label, place));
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
                put!(self, ".u32 0");
                Ok(())
            }
            "syscall" => {
                put!(self, "bl @{SYSTEM_CALL}");
                Ok(())
            }
            "pause" => {
                // yield
                put!(self, ".u32 0xd503203f");
                Ok(())
            }
            // No x86-64 extension exists here.
            "cpuid" => {
                for register in [8, 19, 3, 2] {
                    put!(self, "mov w{register}, wzr");
                }
                Ok(())
            }
            "xgetbv" => {
                put!(self, "mov w8, wzr");
                put!(self, "mov w2, wzr");
                Ok(())
            }
            other => Err(format!("instruction {other}")),
        }
    }

    /// A vector register that holds an operand of `bytes`.
    fn read_vector(&mut self, operand: &Operand, bytes: i64, scratch: u8) -> Translated<u8> {
        match operand {
            Operand::Reg(reg) => vec_home(reg),
            Operand::Mem(mem) => {
                let place = self.place(mem, bytes)?;
                let bank = match bytes {
                    4 => 's',
                    8 => 'd',
                    _ => 'q',
                };
                put!(self, "ldr {bank}{scratch}, {place}");
                if self.ordered(mem) {
                    put!(self, "dmb ishld");
                }
                Ok(scratch)
            }
            other => Err(format!("vector operand {other:?}")),
        }
    }

    fn store_vector(&mut self, src: u8, mem: &MemAddr, bytes: i64) -> Translated<()> {
        let place = self.place(mem, bytes)?;
        if self.ordered(mem) {
            put!(self, "dmb ish");
        }
        let bank = match bytes {
            4 => 's',
            8 => 'd',
            _ => 'q',
        };
        put!(self, "str {bank}{src}, {place}");
        Ok(())
    }

    /// Moves between registers of either file and memory.
    fn move_vector(&mut self, ops: &[Operand], bytes: i64, keeps_rest: bool) -> Translated<()> {
        let (bank, width) = match bytes {
            4 => ('s', 32),
            8 => ('d', 64),
            _ => ('q', 128),
        };
        match (&ops[0], &ops[1]) {
            (Operand::Reg(dst), Operand::Reg(src)) => {
                match (dst.class == RegClass::Gpr, src.class == RegClass::Gpr) {
                    (true, _) => {
                        put!(
                            self,
                            "fmov {}, {bank}{}",
                            name(width, gpr(dst)?),
                            vec_home(src)?
                        )
                    }
                    (_, true) => {
                        put!(
                            self,
                            "fmov {bank}{}, {}",
                            vec_home(dst)?,
                            name(width, gpr(src)?)
                        )
                    }
                    _ => {
                        let (dst, src) = (vec_home(dst)?, vec_home(src)?);
                        if bytes == 16 {
                            put!(self, "orr v{dst}.16b, v{src}.16b, v{src}.16b");
                        } else if keeps_rest {
                            // ins vD.t[0], vS.t[0]
                            let size = if bytes == 4 { 4 } else { 8_u32 };
                            let word =
                                0x6e00_0400 | (size << 16) | (u32::from(src) << 5) | u32::from(dst);
                            put!(self, ".u32 {word}");
                        } else {
                            put!(self, "fmov {bank}{dst}, {bank}{src}");
                        }
                    }
                }
                Ok(())
            }
            (Operand::Reg(dst), Operand::Mem(_)) => {
                let dst = vec_home(dst)?;
                self.read_vector(&ops[1], bytes, dst)?;
                Ok(())
            }
            (Operand::Mem(mem), Operand::Reg(src)) => self.store_vector(vec_home(src)?, mem, bytes),
            _ => Err("vector move".to_string()),
        }
    }

    fn three_same(&mut self, encoding: u32, ops: &[Operand], swapped: bool) -> Translated<()> {
        let Operand::Reg(dst) = &ops[0] else {
            return Err("vector result".to_string());
        };
        let dst = vec_home(dst)?;
        let right = self.read_vector(&ops[1], 16, 24)?;
        let (n, m) = if swapped { (right, dst) } else { (dst, right) };
        let word = encoding | (u32::from(m) << 16) | (u32::from(n) << 5) | u32::from(dst);
        put!(self, ".u32 {word}");
        Ok(())
    }

    /// Compares the floats of two registers by the number of the comparison.
    fn compare_floats(&mut self, ops: &[Operand], double: bool) -> Translated<()> {
        let size = if double { 0x0040_0000 } else { 0 };
        match ops.get(2) {
            // fcmgt and fcmge with the operands the other way around
            Some(Operand::Imm(1)) => self.three_same(0x6ea0_e400 | size, ops, true),
            Some(Operand::Imm(2)) => self.three_same(0x6e20_e400 | size, ops, true),
            Some(Operand::Imm(3)) => {
                let Operand::Reg(dst) = &ops[0] else {
                    return Err("vector result".to_string());
                };
                let dst = vec_home(dst)?;
                let right = self.read_vector(&ops[1], 16, 24)?;
                // fcmeq of each register with itself
                for (to, from) in [(25, right), (dst, dst)] {
                    let from = u32::from(from);
                    let word = 0x4e20_e400 | size | (from << 16) | (from << 5) | u32::from(to);
                    put!(self, ".u32 {word}");
                }
                // and vD, vD, v25; not vD, vD
                let dst = u32::from(dst);
                put!(self, ".u32 {}", 0x4e39_1c00 | (dst << 5) | dst);
                put!(self, ".u32 {}", 0x6e20_5800 | (dst << 5) | dst);
                Ok(())
            }
            other => Err(format!("comparison {other:?} of floats")),
        }
    }

    fn vector(&mut self, inst: &Instruction) -> Translated<()> {
        let ops = &inst.operands;
        let word = inst.mnemonic.as_str();
        let double = word.ends_with('d');
        let (bank, bytes) = if double { ('d', 8) } else { ('s', 4) };
        let vector = |operand: &Operand| match operand {
            Operand::Reg(reg) => vec_home(reg),
            other => Err(format!("vector operand {other:?}")),
        };
        match word {
            "movdqu" | "movdqa" | "movups" | "movaps" | "movupd" | "movapd" => {
                self.move_vector(ops, 16, false)
            }
            "movq" => self.move_vector(ops, 8, false),
            "movd" => self.move_vector(ops, 4, false),
            "movsd" => self.move_vector(ops, 8, true),
            "movss" => self.move_vector(ops, 4, true),
            "addsd" | "subsd" | "mulsd" | "divsd" | "addss" | "subss" | "mulss" | "divss" => {
                let dst = vector(&ops[0])?;
                let right = self.read_vector(&ops[1], bytes, 24)?;
                let action = &word[..3];
                put!(self, "f{action} {bank}{dst}, {bank}{dst}, {bank}{right}");
                Ok(())
            }
            "minsd" | "maxsd" | "minss" | "maxss" => {
                if self.live != 0 {
                    return Err("flags across a choice of numbers".to_string());
                }
                let dst = vector(&ops[0])?;
                let right = self.read_vector(&ops[1], bytes, 24)?;
                // The second number is the result unless the first is beyond it.
                put!(self, "fcmp {bank}{dst}, {bank}{right}");
                let first = if word.starts_with("min") { "mi" } else { "gt" };
                put!(
                    self,
                    "fcsel {bank}{dst}, {bank}{dst}, {bank}{right}, {first}"
                );
                Ok(())
            }
            "sqrtsd" | "sqrtss" => {
                let dst = vector(&ops[0])?;
                let source = self.read_vector(&ops[1], bytes, 24)?;
                put!(self, "fsqrt {bank}{dst}, {bank}{source}");
                Ok(())
            }
            "sqrtpd" => {
                let dst = vector(&ops[0])?;
                let source = self.read_vector(&ops[1], 16, 24)?;
                // fsqrt vD.2d, vS.2d
                let word = 0x6ee1_f800_u32 | (u32::from(source) << 5) | u32::from(dst);
                put!(self, ".u32 {word}");
                Ok(())
            }
            "addpd" => self.three_same(0x4e60_d400, ops, false),
            "subpd" => self.three_same(0x4ee0_d400, ops, false),
            "mulpd" => self.three_same(0x6e60_dc00, ops, false),
            "divpd" => self.three_same(0x6e60_fc00, ops, false),
            "addps" => self.three_same(0x4e20_d400, ops, false),
            "subps" => self.three_same(0x4ea0_d400, ops, false),
            "mulps" => self.three_same(0x6e20_dc00, ops, false),
            "divps" => self.three_same(0x6e20_fc00, ops, false),
            "unpcklpd" => self.three_same(0x4ec0_3800, ops, false),
            "unpckhpd" => self.three_same(0x4ec0_7800, ops, false),
            "cmppd" | "cmpps" => self.compare_floats(ops, double),
            "andnpd" | "andnps" | "pandn" => self.three_same(0x4e60_1c00, ops, true),
            "ucomisd" | "ucomiss" | "comisd" | "comiss" => {
                let left = vector(&ops[0])?;
                let right = self.read_vector(&ops[1], bytes, 24)?;
                put!(self, "fcmp {bank}{left}, {bank}{right}");
                Ok(())
            }
            "cvtsd2ss" | "cvtss2sd" => {
                let (from, to, bytes) = if word == "cvtsd2ss" {
                    ('d', 's', 8)
                } else {
                    ('s', 'd', 4)
                };
                let dst = vector(&ops[0])?;
                let source = self.read_vector(&ops[1], bytes, 24)?;
                put!(self, "fcvt {to}{dst}, {from}{source}");
                Ok(())
            }
            "cvtsi2sd" | "cvtsi2ss" => {
                let dst = vector(&ops[0])?;
                let width = width_of(&ops[1..])?;
                let source = self.read(&ops[1], width, 11)?;
                put!(self, "scvtf {bank}{dst}, {}", name(width, source));
                Ok(())
            }
            "cvttsd2si" | "cvttss2si" => self.truncate(ops, word == "cvttsd2si"),
            "xorpd" | "xorps" | "pxor" => self.three_same(0x6e20_1c00, ops, false),
            "andpd" | "andps" | "pand" => self.three_same(0x4e20_1c00, ops, false),
            "orpd" | "orps" | "por" => self.three_same(0x4ea0_1c00, ops, false),
            "paddb" => self.three_same(0x4e20_8400, ops, false),
            "paddw" => self.three_same(0x4e60_8400, ops, false),
            "paddd" => self.three_same(0x4ea0_8400, ops, false),
            "paddq" => self.three_same(0x4ee0_8400, ops, false),
            "psubb" => self.three_same(0x6e20_8400, ops, false),
            "psubw" => self.three_same(0x6e60_8400, ops, false),
            "psubd" => self.three_same(0x6ea0_8400, ops, false),
            "psubq" => self.three_same(0x6ee0_8400, ops, false),
            "pminub" => self.three_same(0x6e20_6c00, ops, false),
            "pmaxub" => self.three_same(0x6e20_6400, ops, false),
            "pmullw" => self.three_same(0x4e60_9c00, ops, false),
            "pcmpeqb" => self.three_same(0x6e20_8c00, ops, false),
            "pcmpeqd" => self.three_same(0x6ea0_8c00, ops, false),
            "pcmpgtb" => self.three_same(0x4e20_3400, ops, false),
            "punpcklbw" => self.three_same(0x4e00_3800, ops, false),
            "punpckhbw" => self.three_same(0x4e00_7800, ops, false),
            "punpcklwd" => self.three_same(0x4e40_3800, ops, false),
            "punpckhwd" => self.three_same(0x4e40_7800, ops, false),
            "packuswb" => {
                let dst = vector(&ops[0])?;
                let right = self.read_vector(&ops[1], 16, 24)?;
                // sqxtun v25.8b, vD.8h; sqxtun2 v25.16b, vR.8h
                put!(
                    self,
                    ".u32 {}",
                    0x2e21_2800_u32 | (u32::from(dst) << 5) | 25
                );
                put!(
                    self,
                    ".u32 {}",
                    0x6e21_2800_u32 | (u32::from(right) << 5) | 25
                );
                put!(self, "orr v{dst}.16b, v25.16b, v25.16b");
                Ok(())
            }
            "psrlw" | "psllw" => {
                let dst = vector(&ops[0])?;
                let Operand::Imm(count) = ops[1] else {
                    return Err("variable vector shift".to_string());
                };
                let count = count as u32;
                // ushr or shl on halfwords
                let encoding = if word == "psrlw" {
                    0x6f00_0400 | ((32 - count) << 16)
                } else {
                    0x4f00_5400 | ((16 + count) << 16)
                };
                let register = u32::from(dst);
                put!(self, ".u32 {}", encoding | (register << 5) | register);
                Ok(())
            }
            "psrad" | "psrlq" => {
                let dst = u32::from(vector(&ops[0])?);
                let Operand::Imm(count) = ops[1] else {
                    return Err("variable vector shift".to_string());
                };
                // sshr on words or ushr on double words
                let (encoding, width) = match word {
                    "psrad" => (0x4f00_0400_u32, 32),
                    _ => (0x6f00_0400, 64),
                };
                if !(1..width).contains(&count) {
                    return Err("vector shift past the end".to_string());
                }
                let amount = ((2 * width - count) as u32) << 16;
                put!(self, ".u32 {}", encoding | amount | (dst << 5) | dst);
                Ok(())
            }
            "pshufd" | "pshuflw" => {
                let dst = vector(&ops[0])?;
                let source = self.read_vector(&ops[1], 16, 24)?;
                let Operand::Imm(order) = ops[2] else {
                    return Err("shuffle without an order".to_string());
                };
                put!(self, "orr v25.16b, v{source}.16b, v{source}.16b");
                if word == "pshuflw" && source != dst {
                    put!(self, "orr v{dst}.16b, v{source}.16b, v{source}.16b");
                }
                let (size, unit) = if word == "pshufd" { (4, 4) } else { (2, 2_u32) };
                for lane in 0..4_u32 {
                    let from = ((order as u32) >> (lane * 2)) & 3;
                    // ins vD.t[lane], v25.t[from]
                    let into = (lane * unit * 2 + size) << 16;
                    let out_of = (from * unit) << 11;
                    let word = 0x6e00_0400 | into | out_of | (25 << 5) | u32::from(dst);
                    put!(self, ".u32 {word}");
                }
                Ok(())
            }
            "pmovmskb" => {
                let source = vector(&ops[1])?;
                let Operand::Reg(dst) = &ops[0] else {
                    return Err("mask without a register".to_string());
                };
                let dst = gpr(dst)?;
                // Gathers the sign bits by shifting them together.
                put!(
                    self,
                    ".u32 {}",
                    0x6f09_0400_u32 | (u32::from(source) << 5) | 24
                );
                for (right, from) in [(0x6f19_1400_u32, 24), (0x6f32_1400, 24), (0x6f64_1400, 24)] {
                    // usra v24.8h, #7; usra v24.4s, #14; usra v24.2d, #28
                    put!(self, ".u32 {}", right | (from << 5) | 24);
                }
                // umov wD, v24.b[0]; umov w11, v24.b[8]
                put!(
                    self,
                    ".u32 {}",
                    0x0e01_3c00_u32 | (24 << 5) | u32::from(dst)
                );
                put!(self, ".u32 {}", 0x0e11_3c00_u32 | (24 << 5) | 11);
                put!(self, "orr w{dst}, w{dst}, w11, lsl #8");
                Ok(())
            }
            other => Err(format!("vector instruction {other}")),
        }
    }

    /// Converts a float to an integer; the smallest one stands for values that
    /// do not fit.
    fn truncate(&mut self, ops: &[Operand], double: bool) -> Translated<()> {
        let Operand::Reg(dst) = &ops[0] else {
            return Err("conversion without a register".to_string());
        };
        if self.live != 0 {
            return Err("flags across a conversion".to_string());
        }
        let (bank, bytes) = if double { ('d', 8) } else { ('s', 4) };
        let source = self.read_vector(&ops[1], bytes, 24)?;
        let result = gpr(dst)?;
        put!(self, "fcvtzs x11, {bank}{source}");
        self.mov_imm(
            64,
            12,
            if dst.width == 64 {
                i64::MIN
            } else {
                0x8000_0000
            },
        );
        if dst.width == 64 {
            put!(self, "mvn x13, x12");
        } else {
            self.extend(64, 13, 11, 32, true);
        }
        put!(self, "subs xzr, x11, x13");
        let fits = if dst.width == 64 { "ne" } else { "eq" };
        put!(self, "csel x11, x11, x12, {fits}");
        put!(self, "fcmp {bank}{source}, {bank}{source}");
        let r = |id| name(dst.width, id);
        put!(self, "csel {}, {}, {}, vc", r(result), r(11), r(12));
        Ok(())
    }
}

/// Divides x2:x8 by x11 into the quotient x8 and the remainder x2.
pub const LONG_DIVISION: &str = "__fol_native_udiv128";
/// Performs an x86-64 Linux system call.
pub const SYSTEM_CALL: &str = "__fol_native_syscall";

/// The native entry of a translated function.
pub fn c_entry_symbol(name: &str) -> String {
    format!("{name}__from_c")
}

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

fn pushed_register(item: &FunctionItem) -> Option<&Reg> {
    match item {
        FunctionItem::Inst(inst) if inst.mnemonic == "push" => match &inst.operands[0] {
            Operand::Reg(reg) if reg.id != RSP => Some(reg),
            _ => None,
        },
        _ => None,
    }
}
