//! Low-level RISC-V 64 `asma` instruction builders and emission helpers.

use super::super::layout::{TypeLayout, ValueClass};
use asma::arch::riscv64::regs::{fpr, gpr};
use asma::ir::{FunctionItem, Instruction, MemAddr, Operand, Reg, RelocModifier, SymbolRef};
use asma::target::Arch;

pub const ZERO: u8 = 0;
pub const RA: u8 = 1;
pub const SP: u8 = 2;
pub const T0: u8 = 5;
pub const T1: u8 = 6;
pub const T2: u8 = 7;
pub const S0: u8 = 8;
pub const S1: u8 = 9;
pub const A0: u8 = 10;
pub const A1: u8 = 11;
pub const A2: u8 = 12;
pub const A3: u8 = 13;
pub const A4: u8 = 14;
pub const A5: u8 = 15;
pub const A6: u8 = 16;
pub const A7: u8 = 17;
pub const S2: u8 = 18;
pub const T3: u8 = 28;
pub const T4: u8 = 29;
pub const T5: u8 = 30;
pub const T6: u8 = 31;

pub const LP64D_GPR_ARGS: [u8; 8] = [A0, A1, A2, A3, A4, A5, A6, A7];

pub const FT0: u8 = 0;
pub const FT1: u8 = 1;
pub const FT2: u8 = 2;
pub const FA0: u8 = 10;
pub const FA1: u8 = 11;
pub const FA2: u8 = 12;
pub const FA3: u8 = 13;
pub const FA4: u8 = 14;
pub const FA5: u8 = 15;
pub const FA6: u8 = 16;
pub const FA7: u8 = 17;

pub const LP64D_FPR_ARGS: [u8; 8] = [FA0, FA1, FA2, FA3, FA4, FA5, FA6, FA7];

pub const RV64_CALLEE_SAVED_BYTES: u64 = 32;
const PROBE_BYTES: u64 = 0x8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatCmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub fn rgpr(id: u8) -> Reg {
    gpr(id)
}

pub fn rfpr(id: u8) -> Reg {
    fpr(id)
}

pub fn mem_base(base: Reg, disp: i64) -> MemAddr {
    MemAddr {
        base: Some(base),
        disp,
        ..MemAddr::default()
    }
}

pub fn inst(mnemonic: &str, operands: Vec<Operand>) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::Riscv64, mnemonic, operands))
}

pub fn label_item(name: impl Into<String>) -> FunctionItem {
    FunctionItem::Label {
        name: name.into(),
        span: None,
    }
}

fn disp_fits_12(disp: i64) -> bool {
    (-2048..=2047).contains(&disp)
}

pub struct FnBuilder {
    pub items: Vec<FunctionItem>,
    pub fn_name: String,
    pub epilogue_label: String,
    next_lbl: usize,
    next_pcrel: usize,
}

impl FnBuilder {
    pub fn new(fn_name: impl Into<String>) -> Self {
        let fn_name = fn_name.into();
        let epilogue_label = format!(".L{fn_name}_epilogue");
        Self {
            items: Vec::with_capacity(64),
            fn_name,
            epilogue_label,
            next_lbl: 0,
            next_pcrel: 0,
        }
    }

    pub fn fresh_label(&mut self, prefix: &str) -> String {
        let id = self.next_lbl;
        self.next_lbl += 1;
        format!(".L{}_{prefix}_{id}", self.fn_name)
    }

    fn fresh_pcrel_anchor(&mut self) -> String {
        let id = self.next_pcrel;
        self.next_pcrel += 1;
        format!("__fol_pcrel_{}_{id}", self.fn_name)
    }

    pub fn label(&mut self, name: impl Into<String>) {
        self.items.push(label_item(name));
    }

    pub fn emit0(&mut self, mnemonic: &str) {
        self.items.push(inst(mnemonic, Vec::new()));
    }

    pub fn emit1(&mut self, mnemonic: &str, a: Operand) {
        self.items.push(inst(mnemonic, vec![a]));
    }

    pub fn emit2(&mut self, mnemonic: &str, a: Operand, b: Operand) {
        self.items.push(inst(mnemonic, vec![a, b]));
    }

    pub fn emit3(&mut self, mnemonic: &str, a: Operand, b: Operand, c: Operand) {
        self.items.push(inst(mnemonic, vec![a, b, c]));
    }

    /// Saves `(ra, s0, s1, s2)` in a 32-byte header with `s0 = caller sp`, then allocates `frame_size`.
    pub fn emit_prologue(&mut self, frame_size: u64) {
        debug_assert_eq!(frame_size % 16, 0);
        self.emit3(
            "addi",
            Operand::Reg(rgpr(SP)),
            Operand::Reg(rgpr(SP)),
            Operand::Imm(-(RV64_CALLEE_SAVED_BYTES as i64)),
        );
        self.emit2(
            "sd",
            Operand::Reg(rgpr(RA)),
            Operand::Mem(mem_base(rgpr(SP), 24)),
        );
        self.emit2(
            "sd",
            Operand::Reg(rgpr(S0)),
            Operand::Mem(mem_base(rgpr(SP), 16)),
        );
        self.emit2(
            "sd",
            Operand::Reg(rgpr(S1)),
            Operand::Mem(mem_base(rgpr(SP), 8)),
        );
        self.emit2(
            "sd",
            Operand::Reg(rgpr(S2)),
            Operand::Mem(mem_base(rgpr(SP), 0)),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(S0)),
            Operand::Reg(rgpr(SP)),
            Operand::Imm(RV64_CALLEE_SAVED_BYTES as i64),
        );
        // A large frame touches the stack in steps, so that it meets the guard.
        let steps = frame_size / PROBE_BYTES;
        if steps > 0 {
            let again = self.fresh_label("probe");
            self.emit_mov_u64(T5, steps);
            self.emit_mov_u64(T6, PROBE_BYTES);
            self.label(again.clone());
            self.emit3(
                "sub",
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(T6)),
            );
            self.store_gpr_to_mem(SP, 0, ZERO, 8);
            self.emit3(
                "addi",
                Operand::Reg(rgpr(T5)),
                Operand::Reg(rgpr(T5)),
                Operand::Imm(-1),
            );
            self.b_short("bne", T5, ZERO, again);
        }
        self.emit_sub_sp(frame_size % PROBE_BYTES);
    }

    /// Single unified epilogue restoring `sp`, `(s2, s1, s0, ra)`, and returning.
    pub fn emit_epilogue(&mut self, frame_size: u64) {
        debug_assert_eq!(frame_size % 16, 0);
        self.label(self.epilogue_label.clone());
        if frame_size <= 8128 {
            self.emit_add_sp(frame_size);
        } else {
            self.emit3(
                "addi",
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(S0)),
                Operand::Imm(-(RV64_CALLEE_SAVED_BYTES as i64)),
            );
        }
        self.emit2(
            "ld",
            Operand::Reg(rgpr(S2)),
            Operand::Mem(mem_base(rgpr(SP), 0)),
        );
        self.emit2(
            "ld",
            Operand::Reg(rgpr(S1)),
            Operand::Mem(mem_base(rgpr(SP), 8)),
        );
        self.emit2(
            "ld",
            Operand::Reg(rgpr(S0)),
            Operand::Mem(mem_base(rgpr(SP), 16)),
        );
        self.emit2(
            "ld",
            Operand::Reg(rgpr(RA)),
            Operand::Mem(mem_base(rgpr(SP), 24)),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(SP)),
            Operand::Reg(rgpr(SP)),
            Operand::Imm(RV64_CALLEE_SAVED_BYTES as i64),
        );
        self.emit0("ret");
    }

    pub fn emit_sub_sp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_eq!(bytes % 16, 0);
        if bytes <= 8128 {
            let mut rem = bytes;
            while rem > 0 {
                let chunk = rem.min(2032);
                self.emit3(
                    "addi",
                    Operand::Reg(rgpr(SP)),
                    Operand::Reg(rgpr(SP)),
                    Operand::Imm(-(chunk as i64)),
                );
                rem -= chunk;
            }
        } else {
            self.emit_mov_i64(T6, -(bytes as i64));
            self.emit3(
                "add",
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(T6)),
            );
        }
    }

    pub fn emit_add_sp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_eq!(bytes % 16, 0);
        if bytes <= 8128 {
            let mut rem = bytes;
            while rem > 0 {
                let chunk = rem.min(2032);
                self.emit3(
                    "addi",
                    Operand::Reg(rgpr(SP)),
                    Operand::Reg(rgpr(SP)),
                    Operand::Imm(chunk as i64),
                );
                rem -= chunk;
            }
        } else {
            self.emit_mov_u64(T6, bytes);
            self.emit3(
                "add",
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(T6)),
            );
        }
    }

    pub fn mov_rr(&mut self, dst: u8, src: u8) {
        if dst != src {
            self.emit2("mv", Operand::Reg(rgpr(dst)), Operand::Reg(rgpr(src)));
        }
    }

    pub fn emit_mov_u64(&mut self, dst: u8, val: u64) {
        self.emit2("li", Operand::Reg(rgpr(dst)), Operand::Imm(val as i64));
    }

    pub fn emit_mov_i64(&mut self, dst: u8, val: i64) {
        self.emit2("li", Operand::Reg(rgpr(dst)), Operand::Imm(val));
    }

    /// Loads PC-relative address of `sym` into `dst` via `auipc` + `addi` with a local anchor.
    pub fn emit_sym_addr(&mut self, dst: u8, sym: impl Into<String>) {
        let target = sym.into();
        let anchor = self.fresh_pcrel_anchor();
        self.emit2(
            "auipc",
            Operand::Reg(rgpr(dst)),
            Operand::Symbol(SymbolRef {
                name: target,
                addend: 0,
                modifier: RelocModifier::PcrelHi,
            }),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(dst)),
            Operand::Reg(rgpr(dst)),
            Operand::Symbol(SymbolRef {
                name: anchor,
                addend: 0,
                modifier: RelocModifier::PcrelLo,
            }),
        );
    }

    /// Computes `dst = s0 + fp_offset` for any signed 64-bit offset.
    pub fn emit_frame_addr(&mut self, dst: u8, fp_offset: i64) {
        debug_assert_ne!(dst, S0);
        if fp_offset == 0 {
            self.mov_rr(dst, S0);
        } else if disp_fits_12(fp_offset) {
            self.emit3(
                "addi",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(S0)),
                Operand::Imm(fp_offset),
            );
        } else {
            self.emit_mov_i64(dst, fp_offset);
            self.emit3(
                "add",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(S0)),
                Operand::Reg(rgpr(dst)),
            );
        }
    }

    /// Computes `dst = base + disp`. Clobbers `T6` only when `dst == base` and `disp` exceeds 12 bits.
    pub fn emit_base_addr(&mut self, dst: u8, base: u8, disp: i64) {
        if disp == 0 {
            self.mov_rr(dst, base);
        } else if disp_fits_12(disp) {
            self.emit3(
                "addi",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(base)),
                Operand::Imm(disp),
            );
        } else if dst != base {
            self.emit_mov_i64(dst, disp);
            self.emit3(
                "add",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(base)),
                Operand::Reg(rgpr(dst)),
            );
        } else {
            debug_assert_ne!(base, T6);
            self.emit_mov_i64(T6, disp);
            self.emit3(
                "add",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(base)),
                Operand::Reg(rgpr(T6)),
            );
        }
    }

    pub fn emit_sp_addr(&mut self, dst: u8, disp: i64) {
        if disp == 0 {
            self.mov_rr(dst, SP);
        } else if disp_fits_12(disp) {
            self.emit3(
                "addi",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(SP)),
                Operand::Imm(disp),
            );
        } else {
            self.emit_mov_i64(dst, disp);
            self.emit3(
                "add",
                Operand::Reg(rgpr(dst)),
                Operand::Reg(rgpr(SP)),
                Operand::Reg(rgpr(dst)),
            );
        }
    }

    pub fn emit_trap(&mut self) {
        self.emit0("ebreak");
    }

    pub fn j_label(&mut self, lbl: impl Into<String>) {
        self.emit1("j", Operand::Label(lbl.into()));
    }

    pub fn b_short(&mut self, mnem: &str, rs1: u8, rs2: u8, lbl: impl Into<String>) {
        self.emit3(
            mnem,
            Operand::Reg(rgpr(rs1)),
            Operand::Reg(rgpr(rs2)),
            Operand::Label(lbl.into()),
        );
    }

    /// Long-range conditional branch (`±1 MB`) via inverted short branch over `j target`.
    pub fn b_far(&mut self, mnem: &str, rs1: u8, rs2: u8, target: impl Into<String>) {
        let inv = match mnem {
            "beq" => "bne",
            "bne" => "beq",
            "blt" => "bge",
            "bge" => "blt",
            "bltu" => "bgeu",
            "bgeu" => "bltu",
            other => panic!("unexpected branch mnemonic '{other}'"),
        };
        let skip = self.fresh_label("bfar");
        self.b_short(inv, rs1, rs2, skip.clone());
        self.j_label(target);
        self.label(skip);
    }

    pub fn call_sym(&mut self, sym: impl Into<String>) {
        self.emit1("call", Operand::Symbol(SymbolRef::plain(sym)));
    }

    pub fn jalr_reg(&mut self, reg: u8) {
        self.emit3(
            "jalr",
            Operand::Reg(rgpr(RA)),
            Operand::Reg(rgpr(reg)),
            Operand::Imm(0),
        );
    }

    /// Sign- or zero-extends `src` in `dst` to match the canonical 64-bit form of `layout`.
    pub fn emit_canonicalize_gpr(&mut self, dst: u8, src: u8, layout: TypeLayout) {
        match layout.class {
            ValueClass::Int {
                bits: 8,
                signed: true,
            } => {
                self.emit3(
                    "slli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(56),
                );
                self.emit3(
                    "srai",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(dst)),
                    Operand::Imm(56),
                );
            }
            ValueClass::Int {
                bits: 16,
                signed: true,
            } => {
                self.emit3(
                    "slli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(48),
                );
                self.emit3(
                    "srai",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(dst)),
                    Operand::Imm(48),
                );
            }
            ValueClass::Int {
                bits: 32,
                signed: true,
            } => {
                self.emit3(
                    "addiw",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(0),
                );
            }
            ValueClass::Int {
                bits: 8,
                signed: false,
            }
            | ValueClass::Bool => {
                self.emit3(
                    "andi",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(0xff),
                );
            }
            ValueClass::Int {
                bits: 16,
                signed: false,
            } => {
                self.emit3(
                    "slli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(48),
                );
                self.emit3(
                    "srli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(dst)),
                    Operand::Imm(48),
                );
            }
            ValueClass::Int {
                bits: 32,
                signed: false,
            }
            | ValueClass::Char => {
                self.emit3(
                    "slli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(src)),
                    Operand::Imm(32),
                );
                self.emit3(
                    "srli",
                    Operand::Reg(rgpr(dst)),
                    Operand::Reg(rgpr(dst)),
                    Operand::Imm(32),
                );
            }
            _ => self.mov_rr(dst, src),
        }
    }

    fn resolve_mem(&mut self, base: u8, disp: i64) -> MemAddr {
        if disp_fits_12(disp) {
            mem_base(rgpr(base), disp)
        } else {
            self.emit_base_addr(T6, base, disp);
            mem_base(rgpr(T6), 0)
        }
    }

    pub fn load_from_mem(&mut self, dst: u8, base: u8, disp: i64, layout: TypeLayout) {
        if layout.is_zero_sized() {
            return;
        }
        let addr = self.resolve_mem(base, disp);
        let mnem = match layout.class {
            ValueClass::Int {
                bits: 8,
                signed: true,
            } => "lb",
            ValueClass::Int {
                bits: 16,
                signed: true,
            } => "lh",
            ValueClass::Int {
                bits: 32,
                signed: true,
            } => "lw",
            ValueClass::Int {
                bits: 8,
                signed: false,
            }
            | ValueClass::Bool => "lbu",
            ValueClass::Int {
                bits: 16,
                signed: false,
            } => "lhu",
            ValueClass::Int {
                bits: 32,
                signed: false,
            }
            | ValueClass::Char => "lwu",
            _ => "ld",
        };
        self.emit2(mnem, Operand::Reg(rgpr(dst)), Operand::Mem(addr));
    }

    pub fn load_u64_from_mem(&mut self, dst: u8, base: u8, disp: i64) {
        let addr = self.resolve_mem(base, disp);
        self.emit2("ld", Operand::Reg(rgpr(dst)), Operand::Mem(addr));
    }

    pub fn load_u8_from_mem(&mut self, dst: u8, base: u8, disp: i64) {
        let addr = self.resolve_mem(base, disp);
        self.emit2("lbu", Operand::Reg(rgpr(dst)), Operand::Mem(addr));
    }

    pub fn store_gpr_to_mem(&mut self, base: u8, disp: i64, src: u8, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_ne!(src, T6);
        let addr = self.resolve_mem(base, disp);
        let mnem = match bytes {
            1 => "sb",
            2 => "sh",
            4 => "sw",
            _ => "sd",
        };
        self.emit2(mnem, Operand::Reg(rgpr(src)), Operand::Mem(addr));
    }

    pub fn store_gpr_to_sp(&mut self, disp: i64, src: u8, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_ne!(src, T6);
        let addr = if disp_fits_12(disp) {
            mem_base(rgpr(SP), disp)
        } else {
            self.emit_sp_addr(T6, disp);
            mem_base(rgpr(T6), 0)
        };
        let mnem = match bytes {
            1 => "sb",
            2 => "sh",
            4 => "sw",
            _ => "sd",
        };
        self.emit2(mnem, Operand::Reg(rgpr(src)), Operand::Mem(addr));
    }

    pub fn load_fp_from_mem(&mut self, dst_fp: u8, base: u8, disp: i64, bits: u16) {
        let addr = self.resolve_mem(base, disp);
        let mnem = if bits == 32 { "flw" } else { "fld" };
        self.emit2(mnem, Operand::Reg(rfpr(dst_fp)), Operand::Mem(addr));
    }

    pub fn store_fp_to_mem(&mut self, base: u8, disp: i64, src_fp: u8, bits: u16) {
        let addr = self.resolve_mem(base, disp);
        let mnem = if bits == 32 { "fsw" } else { "fsd" };
        self.emit2(mnem, Operand::Reg(rfpr(src_fp)), Operand::Mem(addr));
    }

    pub fn store_fp_to_sp(&mut self, disp: i64, src_fp: u8, bits: u16) {
        let addr = if disp_fits_12(disp) {
            mem_base(rgpr(SP), disp)
        } else {
            self.emit_sp_addr(T6, disp);
            mem_base(rgpr(T6), 0)
        };
        let mnem = if bits == 32 { "fsw" } else { "fsd" };
        self.emit2(mnem, Operand::Reg(rfpr(src_fp)), Operand::Mem(addr));
    }

    /// Copies `size` bytes from `[src_reg]` to `[dst_reg]`.
    /// Clobbers `T3`, `T4`, `T5`, `T6`. Preserves `A0..A7`, `S0..S2`, `T0..T2`, and FP regs.
    pub fn emit_copy_bytes(&mut self, dst_reg: u8, src_reg: u8, size: u64) {
        if size == 0 || dst_reg == src_reg {
            return;
        }
        if dst_reg == T5 && src_reg == T4 {
            self.mov_rr(T6, T4);
            self.mov_rr(T4, T5);
            self.mov_rr(T5, T6);
        } else if dst_reg == T5 {
            self.mov_rr(T4, dst_reg);
            self.mov_rr(T5, src_reg);
        } else {
            self.mov_rr(T5, src_reg);
            self.mov_rr(T4, dst_reg);
        }

        if size <= 64 {
            let mut off = 0i64;
            let mut rem = size;
            while rem >= 8 {
                self.emit2(
                    "ld",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T5), off)),
                );
                self.emit2(
                    "sd",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "lwu",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T5), off)),
                );
                self.emit2(
                    "sw",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "lhu",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T5), off)),
                );
                self.emit2(
                    "sh",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "lbu",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T5), off)),
                );
                self.emit2(
                    "sb",
                    Operand::Reg(rgpr(T6)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
            }
            return;
        }

        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("cpy");
        self.emit_mov_u64(T3, qwords);
        self.label(loop_lbl.clone());
        self.emit2(
            "ld",
            Operand::Reg(rgpr(T6)),
            Operand::Mem(mem_base(rgpr(T5), 0)),
        );
        self.emit2(
            "sd",
            Operand::Reg(rgpr(T6)),
            Operand::Mem(mem_base(rgpr(T4), 0)),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(T5)),
            Operand::Reg(rgpr(T5)),
            Operand::Imm(8),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(T4)),
            Operand::Reg(rgpr(T4)),
            Operand::Imm(8),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rgpr(T3)),
            Operand::Imm(-1),
        );
        self.b_short("bne", T3, ZERO, loop_lbl);

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "lwu",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T5), off)),
            );
            self.emit2(
                "sw",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "lhu",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T5), off)),
            );
            self.emit2(
                "sh",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "lbu",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T5), off)),
            );
            self.emit2(
                "sb",
                Operand::Reg(rgpr(T6)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
        }
    }

    /// Zeroes `size` bytes at `[dst_reg]`. Clobbers `T4`, `T5`.
    pub fn emit_zero_bytes(&mut self, dst_reg: u8, size: u64) {
        if size == 0 {
            return;
        }
        self.mov_rr(T4, dst_reg);
        if size <= 64 {
            let mut off = 0i64;
            let mut rem = size;
            while rem >= 8 {
                self.emit2(
                    "sd",
                    Operand::Reg(rgpr(ZERO)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "sw",
                    Operand::Reg(rgpr(ZERO)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "sh",
                    Operand::Reg(rgpr(ZERO)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "sb",
                    Operand::Reg(rgpr(ZERO)),
                    Operand::Mem(mem_base(rgpr(T4), off)),
                );
            }
            return;
        }

        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("zero");
        self.emit_mov_u64(T5, qwords);
        self.label(loop_lbl.clone());
        self.emit2(
            "sd",
            Operand::Reg(rgpr(ZERO)),
            Operand::Mem(mem_base(rgpr(T4), 0)),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(T4)),
            Operand::Reg(rgpr(T4)),
            Operand::Imm(8),
        );
        self.emit3(
            "addi",
            Operand::Reg(rgpr(T5)),
            Operand::Reg(rgpr(T5)),
            Operand::Imm(-1),
        );
        self.b_short("bne", T5, ZERO, loop_lbl);

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "sw",
                Operand::Reg(rgpr(ZERO)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "sh",
                Operand::Reg(rgpr(ZERO)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "sb",
                Operand::Reg(rgpr(ZERO)),
                Operand::Mem(mem_base(rgpr(T4), off)),
            );
        }
    }

    /// Compares `lhs_fp` and `rhs_fp` with IEEE-754 NaN semantics, writing 0/1 to `dst_gpr`.
    pub fn emit_float_cmp(
        &mut self,
        dst_gpr: u8,
        lhs_fp: u8,
        rhs_fp: u8,
        bits: u16,
        op: FloatCmpOp,
    ) {
        let sfx = if bits == 32 { "s" } else { "d" };
        match op {
            FloatCmpOp::Eq => {
                self.emit3(
                    &format!("feq.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(lhs_fp)),
                    Operand::Reg(rfpr(rhs_fp)),
                );
            }
            FloatCmpOp::Ne => {
                self.emit3(
                    &format!("feq.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(lhs_fp)),
                    Operand::Reg(rfpr(rhs_fp)),
                );
                self.emit3(
                    "xori",
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Imm(1),
                );
            }
            FloatCmpOp::Lt => {
                self.emit3(
                    &format!("flt.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(lhs_fp)),
                    Operand::Reg(rfpr(rhs_fp)),
                );
            }
            FloatCmpOp::Le => {
                self.emit3(
                    &format!("fle.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(lhs_fp)),
                    Operand::Reg(rfpr(rhs_fp)),
                );
            }
            FloatCmpOp::Gt => {
                self.emit3(
                    &format!("flt.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(rhs_fp)),
                    Operand::Reg(rfpr(lhs_fp)),
                );
            }
            FloatCmpOp::Ge => {
                self.emit3(
                    &format!("fle.{sfx}"),
                    Operand::Reg(rgpr(dst_gpr)),
                    Operand::Reg(rfpr(rhs_fp)),
                    Operand::Reg(rfpr(lhs_fp)),
                );
            }
        }
    }

    /// Converts `f64` in `src_fp` to a truncated saturating integer in `dst_gpr` (NaN -> 0).
    /// Clobbers `T3`, `T4`, `FT1`, `FT2`.
    pub fn emit_f64_to_int_trunc(&mut self, dst_gpr: u8, src_fp: u8, signed: bool) {
        let not_nan = self.fresh_label("f2i_ok");
        let done = self.fresh_label("f2i_done");

        // NaN -> 0.
        self.emit3(
            "feq.d",
            Operand::Reg(rgpr(T3)),
            Operand::Reg(rfpr(src_fp)),
            Operand::Reg(rfpr(src_fp)),
        );
        self.b_short("bne", T3, ZERO, not_nan.clone());
        self.emit_mov_u64(dst_gpr, 0);
        self.j_label(done.clone());
        self.label(not_nan);

        if signed {
            let not_lo = self.fresh_label("f2i_nlo");
            let not_hi = self.fresh_label("f2i_nhi");
            let neg_adj = self.fresh_label("f2i_neg");

            // Saturate <= -2^63 to i64::MIN.
            self.emit_mov_u64(T3, 0xc3e0_0000_0000_0000);
            self.emit2("fmv.d.x", Operand::Reg(rfpr(FT1)), Operand::Reg(rgpr(T3)));
            self.emit3(
                "fle.d",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(src_fp)),
                Operand::Reg(rfpr(FT1)),
            );
            self.b_short("beq", T3, ZERO, not_lo.clone());
            self.emit_mov_i64(dst_gpr, i64::MIN);
            self.j_label(done.clone());
            self.label(not_lo);

            // Saturate >= +2^63 to i64::MAX.
            self.emit_mov_u64(T3, 0x43e0_0000_0000_0000);
            self.emit2("fmv.d.x", Operand::Reg(rfpr(FT1)), Operand::Reg(rgpr(T3)));
            self.emit3(
                "fle.d",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rfpr(src_fp)),
            );
            self.b_short("beq", T3, ZERO, not_hi.clone());
            self.emit_mov_i64(dst_gpr, i64::MAX);
            self.j_label(done.clone());
            self.label(not_hi);

            // Round via DYN then adjust by +/-1 if RNE rounded away from zero.
            self.emit2(
                "fcvt.l.d",
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rfpr(src_fp)),
            );
            self.emit2(
                "fcvt.d.l",
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rgpr(dst_gpr)),
            );
            self.emit2("fmv.d.x", Operand::Reg(rfpr(FT2)), Operand::Reg(rgpr(ZERO)));
            self.emit3(
                "flt.d",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(src_fp)),
                Operand::Reg(rfpr(FT2)),
            );
            self.b_short("bne", T3, ZERO, neg_adj.clone());
            // Non-negative: if src_fp < FT1, decrement.
            self.emit3(
                "flt.d",
                Operand::Reg(rgpr(T4)),
                Operand::Reg(rfpr(src_fp)),
                Operand::Reg(rfpr(FT1)),
            );
            self.emit3(
                "sub",
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(T4)),
            );
            self.j_label(done.clone());
            self.label(neg_adj);
            // Negative: if FT1 < src_fp, increment.
            self.emit3(
                "flt.d",
                Operand::Reg(rgpr(T4)),
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rfpr(src_fp)),
            );
            self.emit3(
                "add",
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(T4)),
            );
        } else {
            let not_lo = self.fresh_label("f2u_nlo");
            let not_hi = self.fresh_label("f2u_nhi");

            // Saturate <= 0.0 to 0.
            self.emit2("fmv.d.x", Operand::Reg(rfpr(FT1)), Operand::Reg(rgpr(ZERO)));
            self.emit3(
                "fle.d",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(src_fp)),
                Operand::Reg(rfpr(FT1)),
            );
            self.b_short("beq", T3, ZERO, not_lo.clone());
            self.emit_mov_u64(dst_gpr, 0);
            self.j_label(done.clone());
            self.label(not_lo);

            // Saturate >= 2^64 to u64::MAX.
            self.emit_mov_u64(T3, 0x43f0_0000_0000_0000);
            self.emit2("fmv.d.x", Operand::Reg(rfpr(FT1)), Operand::Reg(rgpr(T3)));
            self.emit3(
                "fle.d",
                Operand::Reg(rgpr(T3)),
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rfpr(src_fp)),
            );
            self.b_short("beq", T3, ZERO, not_hi.clone());
            self.emit_mov_u64(dst_gpr, u64::MAX);
            self.j_label(done.clone());
            self.label(not_hi);

            // Non-negative in range: convert via DYN then decrement if src_fp < FT1.
            self.emit2(
                "fcvt.lu.d",
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rfpr(src_fp)),
            );
            self.emit2(
                "fcvt.d.lu",
                Operand::Reg(rfpr(FT1)),
                Operand::Reg(rgpr(dst_gpr)),
            );
            self.emit3(
                "flt.d",
                Operand::Reg(rgpr(T4)),
                Operand::Reg(rfpr(src_fp)),
                Operand::Reg(rfpr(FT1)),
            );
            self.emit3(
                "sub",
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(dst_gpr)),
                Operand::Reg(rgpr(T4)),
            );
        }
        self.label(done);
    }
}
