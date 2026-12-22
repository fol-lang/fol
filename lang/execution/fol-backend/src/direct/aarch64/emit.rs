//! Low-level AArch64 `asma` instruction builders and emission helpers.

use super::super::layout::{TypeLayout, ValueClass};
use asma::arch::aarch64::regs::{dreg, sreg, wreg, xreg, xreg_sp};
use asma::ir::{
    CondCode, FunctionItem, Instruction, MemAddr, MemIndexMode, Operand, Reg, RelocModifier,
    ShiftKind, SymbolRef,
};
use asma::target::Arch;

pub const X0: u8 = 0;
pub const X1: u8 = 1;
pub const X2: u8 = 2;
pub const X3: u8 = 3;
pub const X4: u8 = 4;
pub const X5: u8 = 5;
pub const X6: u8 = 6;
pub const X7: u8 = 7;
pub const X8: u8 = 8;
pub const X9: u8 = 9;
pub const X10: u8 = 10;
pub const X11: u8 = 11;
pub const X12: u8 = 12;
pub const X13: u8 = 13;
pub const X14: u8 = 14;
pub const X15: u8 = 15;
pub const X19: u8 = 19;
pub const X20: u8 = 20;
pub const X29: u8 = 29;
pub const X30: u8 = 30;
pub const XZR: u8 = 31;

pub const AAPCS_GPR_ARGS: [u8; 8] = [X0, X1, X2, X3, X4, X5, X6, X7];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatCmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub fn rx(id: u8) -> Reg {
    xreg(id)
}

pub fn rw(id: u8) -> Reg {
    wreg(id)
}

pub fn rx_sp() -> Reg {
    xreg_sp(31)
}

pub fn rd(id: u8) -> Reg {
    dreg(id)
}

pub fn rs(id: u8) -> Reg {
    sreg(id)
}

pub fn rfp(id: u8, bits: u16) -> Reg {
    if bits == 32 {
        sreg(id)
    } else {
        dreg(id)
    }
}

pub fn mem_base(base: Reg, disp: i64) -> MemAddr {
    MemAddr {
        base: Some(base),
        disp,
        index_mode: MemIndexMode::Offset,
        ..MemAddr::default()
    }
}

pub fn mem_pre(base: Reg, disp: i64) -> MemAddr {
    MemAddr {
        base: Some(base),
        disp,
        index_mode: MemIndexMode::PreIndex,
        ..MemAddr::default()
    }
}

pub fn mem_post(base: Reg, disp: i64) -> MemAddr {
    MemAddr {
        base: Some(base),
        disp,
        index_mode: MemIndexMode::PostIndex,
        ..MemAddr::default()
    }
}

pub fn inst(mnemonic: &str, operands: Vec<Operand>) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::Aarch64, mnemonic, operands))
}

pub fn label_item(name: impl Into<String>) -> FunctionItem {
    FunctionItem::Label {
        name: name.into(),
        span: None,
    }
}

fn disp_fits_ldst(disp: i64, scale: i64) -> bool {
    (-256..=255).contains(&disp) || (disp >= 0 && disp % scale == 0 && (disp / scale) <= 0xfff)
}

pub struct FnBuilder {
    pub items: Vec<FunctionItem>,
    pub fn_name: String,
    pub epilogue_label: String,
    next_lbl: usize,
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
        }
    }

    pub fn fresh_label(&mut self, prefix: &str) -> String {
        let id = self.next_lbl;
        self.next_lbl += 1;
        format!(".L{}_{prefix}_{id}", self.fn_name)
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

    pub fn emit4(&mut self, mnemonic: &str, a: Operand, b: Operand, c: Operand, d: Operand) {
        self.items.push(inst(mnemonic, vec![a, b, c, d]));
    }

    pub fn emit_prologue(&mut self, frame_size: u64) {
        debug_assert_eq!(frame_size % 16, 0);
        self.emit3(
            "stp",
            Operand::Reg(rx(X29)),
            Operand::Reg(rx(X30)),
            Operand::Mem(mem_pre(rx_sp(), -16)),
        );
        self.emit2("mov", Operand::Reg(rx(X29)), Operand::Reg(rx_sp()));
        self.emit3(
            "stp",
            Operand::Reg(rx(X19)),
            Operand::Reg(rx(X20)),
            Operand::Mem(mem_pre(rx_sp(), -16)),
        );
        self.emit_sub_sp(frame_size);
    }

    pub fn emit_epilogue(&mut self, frame_size: u64) {
        debug_assert_eq!(frame_size % 16, 0);
        self.label(self.epilogue_label.clone());
        self.emit_add_sp(frame_size);
        self.emit3(
            "ldp",
            Operand::Reg(rx(X19)),
            Operand::Reg(rx(X20)),
            Operand::Mem(mem_post(rx_sp(), 16)),
        );
        self.emit3(
            "ldp",
            Operand::Reg(rx(X29)),
            Operand::Reg(rx(X30)),
            Operand::Mem(mem_post(rx_sp(), 16)),
        );
        self.emit0("ret");
    }

    pub fn emit_sub_sp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_eq!(bytes % 16, 0);
        if bytes <= 16320 {
            let mut rem = bytes;
            while rem > 0 {
                let chunk = rem.min(4080);
                self.emit3(
                    "sub",
                    Operand::Reg(rx_sp()),
                    Operand::Reg(rx_sp()),
                    Operand::Imm(chunk as i64),
                );
                rem -= chunk;
            }
        } else {
            self.emit2("mov", Operand::Reg(rx(X15)), Operand::Reg(rx_sp()));
            self.emit_mov_u64(X14, bytes);
            self.emit3(
                "sub",
                Operand::Reg(rx(X15)),
                Operand::Reg(rx(X15)),
                Operand::Reg(rx(X14)),
            );
            self.emit2("mov", Operand::Reg(rx_sp()), Operand::Reg(rx(X15)));
        }
    }

    pub fn emit_add_sp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_eq!(bytes % 16, 0);
        if bytes <= 16320 {
            let mut rem = bytes;
            while rem > 0 {
                let chunk = rem.min(4080);
                self.emit3(
                    "add",
                    Operand::Reg(rx_sp()),
                    Operand::Reg(rx_sp()),
                    Operand::Imm(chunk as i64),
                );
                rem -= chunk;
            }
        } else {
            self.emit2("mov", Operand::Reg(rx(X15)), Operand::Reg(rx_sp()));
            self.emit_mov_u64(X14, bytes);
            self.emit3(
                "add",
                Operand::Reg(rx(X15)),
                Operand::Reg(rx(X15)),
                Operand::Reg(rx(X14)),
            );
            self.emit2("mov", Operand::Reg(rx_sp()), Operand::Reg(rx(X15)));
        }
    }

    pub fn mov_rr(&mut self, dst: u8, src: u8) {
        if dst != src {
            self.emit2("mov", Operand::Reg(rx(dst)), Operand::Reg(rx(src)));
        }
    }

    pub fn emit_mov_u64(&mut self, dst: u8, val: u64) {
        if val == 0 {
            self.emit2("movz", Operand::Reg(rx(dst)), Operand::Imm(0));
            return;
        }
        let mut first = true;
        for chunk in 0..4u8 {
            let shift = chunk * 16;
            let part = ((val >> shift) & 0xffff) as i64;
            if part == 0 {
                continue;
            }
            let mnem = if first {
                first = false;
                "movz"
            } else {
                "movk"
            };
            if shift == 0 {
                self.emit2(mnem, Operand::Reg(rx(dst)), Operand::Imm(part));
            } else {
                self.emit3(
                    mnem,
                    Operand::Reg(rx(dst)),
                    Operand::Imm(part),
                    Operand::Shift {
                        kind: ShiftKind::Lsl,
                        amount: shift,
                    },
                );
            }
        }
    }

    pub fn emit_mov_i64(&mut self, dst: u8, val: i64) {
        self.emit_mov_u64(dst, val as u64);
    }

    pub fn emit_adrp_sym(&mut self, dst: u8, sym: impl Into<String>) {
        let name = sym.into();
        self.emit2(
            "adrp",
            Operand::Reg(rx(dst)),
            Operand::Symbol(SymbolRef::plain(name.clone())),
        );
        self.emit3(
            "add",
            Operand::Reg(rx(dst)),
            Operand::Reg(rx(dst)),
            Operand::Symbol(SymbolRef {
                name,
                addend: 0,
                modifier: RelocModifier::Lo12,
            }),
        );
    }

    /// Computes `dst = x29 + fp_offset` for any 64-bit signed offset.
    pub fn emit_frame_addr(&mut self, dst: u8, fp_offset: i64) {
        debug_assert_ne!(dst, X29);
        if fp_offset == 0 {
            self.mov_rr(dst, X29);
        } else if (1..=0xfff).contains(&fp_offset) {
            self.emit3(
                "add",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(X29)),
                Operand::Imm(fp_offset),
            );
        } else if (-0xfff..=-1).contains(&fp_offset) {
            self.emit3(
                "sub",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(X29)),
                Operand::Imm(-fp_offset),
            );
        } else {
            self.emit_mov_i64(dst, fp_offset);
            self.emit3(
                "add",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(X29)),
                Operand::Reg(rx(dst)),
            );
        }
    }

    /// Computes `dst = base + disp` for any regular GPR `base` (not SP).
    /// Clobbers `X15` only when `dst == base` and `|disp| > 4095`.
    pub fn emit_base_addr(&mut self, dst: u8, base: u8, disp: i64) {
        if disp == 0 {
            self.mov_rr(dst, base);
        } else if (1..=0xfff).contains(&disp) {
            self.emit3(
                "add",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(base)),
                Operand::Imm(disp),
            );
        } else if (-0xfff..=-1).contains(&disp) {
            self.emit3(
                "sub",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(base)),
                Operand::Imm(-disp),
            );
        } else if dst != base {
            self.emit_mov_i64(dst, disp);
            self.emit3(
                "add",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(base)),
                Operand::Reg(rx(dst)),
            );
        } else {
            debug_assert_ne!(base, X15);
            self.emit_mov_i64(X15, disp);
            self.emit3(
                "add",
                Operand::Reg(rx(dst)),
                Operand::Reg(rx(base)),
                Operand::Reg(rx(X15)),
            );
        }
    }

    pub fn emit_sp_addr(&mut self, dst: u8, disp: i64) {
        self.emit2("mov", Operand::Reg(rx(dst)), Operand::Reg(rx_sp()));
        if disp != 0 {
            self.emit_base_addr(dst, dst, disp);
        }
    }

    pub fn emit_trap(&mut self) {
        self.emit1("brk", Operand::Imm(1));
    }

    pub fn b_label(&mut self, lbl: impl Into<String>) {
        self.emit1("b", Operand::Label(lbl.into()));
    }

    pub fn b_cond(&mut self, cc: CondCode, lbl: impl Into<String>) {
        self.emit1(&format!("b.{}", cc.as_str()), Operand::Label(lbl.into()));
    }

    pub fn cbz(&mut self, reg: u8, lbl: impl Into<String>) {
        self.emit2("cbz", Operand::Reg(rx(reg)), Operand::Label(lbl.into()));
    }

    pub fn cbnz(&mut self, reg: u8, lbl: impl Into<String>) {
        self.emit2("cbnz", Operand::Reg(rx(reg)), Operand::Label(lbl.into()));
    }

    pub fn bl_sym(&mut self, sym: impl Into<String>) {
        self.emit1("bl", Operand::Symbol(SymbolRef::plain(sym)));
    }

    pub fn blr_reg(&mut self, reg: u8) {
        self.emit1("blr", Operand::Reg(rx(reg)));
    }

    pub fn emit_canonicalize_gpr(&mut self, dst: u8, src: u8, layout: TypeLayout) {
        match layout.class {
            ValueClass::Int {
                bits: 8,
                signed: true,
            } => {
                self.emit4(
                    "sbfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(8),
                );
            }
            ValueClass::Int {
                bits: 16,
                signed: true,
            } => {
                self.emit4(
                    "sbfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(16),
                );
            }
            ValueClass::Int {
                bits: 32,
                signed: true,
            } => {
                self.emit4(
                    "sbfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(32),
                );
            }
            ValueClass::Int {
                bits: 8,
                signed: false,
            }
            | ValueClass::Bool => {
                self.emit4(
                    "ubfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(8),
                );
            }
            ValueClass::Int {
                bits: 16,
                signed: false,
            } => {
                self.emit4(
                    "ubfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(16),
                );
            }
            ValueClass::Int {
                bits: 32,
                signed: false,
            }
            | ValueClass::Char => {
                self.emit4(
                    "ubfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(src)),
                    Operand::Imm(0),
                    Operand::Imm(32),
                );
            }
            _ => self.mov_rr(dst, src),
        }
    }

    fn resolve_mem(&mut self, base: u8, disp: i64, scale: i64) -> MemAddr {
        if disp_fits_ldst(disp, scale) {
            mem_base(rx(base), disp)
        } else {
            self.emit_base_addr(X15, base, disp);
            mem_base(rx(X15), 0)
        }
    }

    pub fn load_from_mem(&mut self, dst: u8, base: u8, disp: i64, layout: TypeLayout) {
        if layout.is_zero_sized() {
            return;
        }
        match layout.class {
            ValueClass::Int {
                bits: 8,
                signed: true,
            } => {
                let addr = self.resolve_mem(base, disp, 1);
                self.emit2("ldrb", Operand::Reg(rw(dst)), Operand::Mem(addr));
                self.emit4(
                    "sbfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(dst)),
                    Operand::Imm(0),
                    Operand::Imm(8),
                );
            }
            ValueClass::Int {
                bits: 16,
                signed: true,
            } => {
                let addr = self.resolve_mem(base, disp, 2);
                self.emit2("ldrh", Operand::Reg(rw(dst)), Operand::Mem(addr));
                self.emit4(
                    "sbfx",
                    Operand::Reg(rx(dst)),
                    Operand::Reg(rx(dst)),
                    Operand::Imm(0),
                    Operand::Imm(16),
                );
            }
            ValueClass::Int {
                bits: 32,
                signed: true,
            } => {
                let addr = self.resolve_mem(base, disp, 4);
                self.emit2("ldrsw", Operand::Reg(rx(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 8,
                signed: false,
            }
            | ValueClass::Bool => {
                let addr = self.resolve_mem(base, disp, 1);
                self.emit2("ldrb", Operand::Reg(rw(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 16,
                signed: false,
            } => {
                let addr = self.resolve_mem(base, disp, 2);
                self.emit2("ldrh", Operand::Reg(rw(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 32,
                signed: false,
            }
            | ValueClass::Char => {
                let addr = self.resolve_mem(base, disp, 4);
                self.emit2("ldr", Operand::Reg(rw(dst)), Operand::Mem(addr));
            }
            _ => {
                let addr = self.resolve_mem(base, disp, 8);
                self.emit2("ldr", Operand::Reg(rx(dst)), Operand::Mem(addr));
            }
        }
    }

    pub fn load_u64_from_mem(&mut self, dst: u8, base: u8, disp: i64) {
        let addr = self.resolve_mem(base, disp, 8);
        self.emit2("ldr", Operand::Reg(rx(dst)), Operand::Mem(addr));
    }

    pub fn load_u8_from_mem(&mut self, dst: u8, base: u8, disp: i64) {
        let addr = self.resolve_mem(base, disp, 1);
        self.emit2("ldrb", Operand::Reg(rw(dst)), Operand::Mem(addr));
    }

    pub fn store_gpr_to_mem(&mut self, base: u8, disp: i64, src: u8, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_ne!(src, X15);
        match bytes {
            1 => {
                let addr = self.resolve_mem(base, disp, 1);
                self.emit2("strb", Operand::Reg(rw(src)), Operand::Mem(addr));
            }
            2 => {
                let addr = self.resolve_mem(base, disp, 2);
                self.emit2("strh", Operand::Reg(rw(src)), Operand::Mem(addr));
            }
            4 => {
                let addr = self.resolve_mem(base, disp, 4);
                self.emit2("str", Operand::Reg(rw(src)), Operand::Mem(addr));
            }
            _ => {
                let addr = self.resolve_mem(base, disp, 8);
                self.emit2("str", Operand::Reg(rx(src)), Operand::Mem(addr));
            }
        }
    }

    pub fn store_gpr_to_sp(&mut self, disp: i64, src: u8, bytes: u64) {
        if bytes == 0 {
            return;
        }
        debug_assert_ne!(src, X15);
        let scale = match bytes {
            1 => 1,
            2 => 2,
            4 => 4,
            _ => 8,
        };
        let addr = if disp_fits_ldst(disp, scale) {
            mem_base(rx_sp(), disp)
        } else {
            self.emit_sp_addr(X15, disp);
            mem_base(rx(X15), 0)
        };
        match bytes {
            1 => self.emit2("strb", Operand::Reg(rw(src)), Operand::Mem(addr)),
            2 => self.emit2("strh", Operand::Reg(rw(src)), Operand::Mem(addr)),
            4 => self.emit2("str", Operand::Reg(rw(src)), Operand::Mem(addr)),
            _ => self.emit2("str", Operand::Reg(rx(src)), Operand::Mem(addr)),
        }
    }

    pub fn load_fp_from_mem(&mut self, dst_fp: u8, base: u8, disp: i64, bits: u16) {
        let scale = if bits == 32 { 4 } else { 8 };
        let addr = self.resolve_mem(base, disp, scale);
        self.emit2("ldr", Operand::Reg(rfp(dst_fp, bits)), Operand::Mem(addr));
    }

    pub fn store_fp_to_mem(&mut self, base: u8, disp: i64, src_fp: u8, bits: u16) {
        let scale = if bits == 32 { 4 } else { 8 };
        let addr = self.resolve_mem(base, disp, scale);
        self.emit2("str", Operand::Reg(rfp(src_fp, bits)), Operand::Mem(addr));
    }

    pub fn store_fp_to_sp(&mut self, disp: i64, src_fp: u8, bits: u16) {
        let scale = if bits == 32 { 4 } else { 8 };
        let addr = if disp_fits_ldst(disp, scale) {
            mem_base(rx_sp(), disp)
        } else {
            self.emit_sp_addr(X15, disp);
            mem_base(rx(X15), 0)
        };
        self.emit2("str", Operand::Reg(rfp(src_fp, bits)), Operand::Mem(addr));
    }

    /// Copies `size` bytes from `[src_reg]` to `[dst_reg]`.
    /// Clobbers `X12`, `X13`, `X14`, `X15`. Preserves `X0..X11`, `X19`, `X20`, and FP regs.
    pub fn emit_copy_bytes(&mut self, dst_reg: u8, src_reg: u8, size: u64) {
        if size == 0 || dst_reg == src_reg {
            return;
        }
        if dst_reg == X14 && src_reg == X13 {
            self.mov_rr(X15, X13);
            self.mov_rr(X13, X14);
            self.mov_rr(X14, X15);
        } else if dst_reg == X14 {
            self.mov_rr(X13, dst_reg);
            self.mov_rr(X14, src_reg);
        } else {
            self.mov_rr(X14, src_reg);
            self.mov_rr(X13, dst_reg);
        }

        if size <= 64 {
            let mut off = 0i64;
            let mut rem = size;
            while rem >= 8 {
                self.emit2(
                    "ldr",
                    Operand::Reg(rx(X15)),
                    Operand::Mem(mem_base(rx(X14), off)),
                );
                self.emit2(
                    "str",
                    Operand::Reg(rx(X15)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "ldr",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X14), off)),
                );
                self.emit2(
                    "str",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "ldrh",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X14), off)),
                );
                self.emit2(
                    "strh",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "ldrb",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X14), off)),
                );
                self.emit2(
                    "strb",
                    Operand::Reg(rw(X15)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
            }
            return;
        }

        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("cpy");
        self.emit_mov_u64(X12, qwords);
        self.label(loop_lbl.clone());
        self.emit2(
            "ldr",
            Operand::Reg(rx(X15)),
            Operand::Mem(mem_post(rx(X14), 8)),
        );
        self.emit2(
            "str",
            Operand::Reg(rx(X15)),
            Operand::Mem(mem_post(rx(X13), 8)),
        );
        self.emit3(
            "subs",
            Operand::Reg(rx(X12)),
            Operand::Reg(rx(X12)),
            Operand::Imm(1),
        );
        self.b_cond(CondCode::Ne, loop_lbl);

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "ldr",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X14), off)),
            );
            self.emit2(
                "str",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X13), off)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "ldrh",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X14), off)),
            );
            self.emit2(
                "strh",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X13), off)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "ldrb",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X14), off)),
            );
            self.emit2(
                "strb",
                Operand::Reg(rw(X15)),
                Operand::Mem(mem_base(rx(X13), off)),
            );
        }
    }

    /// Zeroes `size` bytes at `[dst_reg]`. Clobbers `X13`, `X14`.
    pub fn emit_zero_bytes(&mut self, dst_reg: u8, size: u64) {
        if size == 0 {
            return;
        }
        self.mov_rr(X13, dst_reg);
        if size <= 64 {
            let mut off = 0i64;
            let mut rem = size;
            while rem >= 8 {
                self.emit2(
                    "str",
                    Operand::Reg(rx(XZR)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "str",
                    Operand::Reg(rw(XZR)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "strh",
                    Operand::Reg(rw(XZR)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "strb",
                    Operand::Reg(rw(XZR)),
                    Operand::Mem(mem_base(rx(X13), off)),
                );
            }
            return;
        }

        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("zero");
        self.emit_mov_u64(X14, qwords);
        self.label(loop_lbl.clone());
        self.emit2(
            "str",
            Operand::Reg(rx(XZR)),
            Operand::Mem(mem_post(rx(X13), 8)),
        );
        self.emit3(
            "subs",
            Operand::Reg(rx(X14)),
            Operand::Reg(rx(X14)),
            Operand::Imm(1),
        );
        self.b_cond(CondCode::Ne, loop_lbl);

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "str",
                Operand::Reg(rw(XZR)),
                Operand::Mem(mem_base(rx(X13), off)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "strh",
                Operand::Reg(rw(XZR)),
                Operand::Mem(mem_base(rx(X13), off)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "strb",
                Operand::Reg(rw(XZR)),
                Operand::Mem(mem_base(rx(X13), off)),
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
        self.emit2(
            "fcmp",
            Operand::Reg(rfp(lhs_fp, bits)),
            Operand::Reg(rfp(rhs_fp, bits)),
        );
        let cc = match op {
            FloatCmpOp::Eq => CondCode::Eq,
            FloatCmpOp::Ne => CondCode::Ne,
            FloatCmpOp::Lt => CondCode::Mi,
            FloatCmpOp::Le => CondCode::Ls,
            FloatCmpOp::Gt => CondCode::Gt,
            FloatCmpOp::Ge => CondCode::Ge,
        };
        self.emit2("cset", Operand::Reg(rw(dst_gpr)), Operand::Cond(cc));
    }
}
