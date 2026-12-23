//! Low-level x86_64 `asma` instruction builders and emission helpers.

use super::super::layout::{TypeLayout, ValueClass};
use super::machine::{CallNote, Kind};
use asma::arch::x86_64::regs::{gpr16, gpr32, gpr64, gpr8, xmm};
use asma::ir::{FunctionItem, Instruction, MemAddr, Operand, Reg, SymbolRef};
use asma::target::Arch;
use std::collections::HashMap;

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;
pub const RSI: u8 = 6;
pub const RDI: u8 = 7;
pub const R8: u8 = 8;
pub const R9: u8 = 9;
pub const R10: u8 = 10;
pub const R11: u8 = 11;
pub const R12: u8 = 12;
pub const R13: u8 = 13;
pub const R14: u8 = 14;
pub const R15: u8 = 15;

pub const SYSV_GPR_ARGS: [u8; 6] = [RDI, RSI, RDX, RCX, R8, R9];

pub fn reg64(id: u8) -> Reg {
    gpr64(id)
}

pub fn reg32(id: u8) -> Reg {
    gpr32(id)
}

pub fn reg16(id: u8) -> Reg {
    gpr16(id)
}

pub fn reg8(id: u8) -> Reg {
    gpr8(id, true)
}

pub fn reg_of_bytes(id: u8, bytes: u64) -> Reg {
    match bytes {
        1 => reg8(id),
        2 => reg16(id),
        4 => reg32(id),
        _ => reg64(id),
    }
}

pub fn reg_xmm(id: u8) -> Reg {
    xmm(id)
}

pub fn mem_base(base: u8, disp: i64, size_hint: Option<u16>) -> MemAddr {
    MemAddr {
        size_hint,
        base: Some(reg64(base)),
        disp,
        ..MemAddr::default()
    }
}

pub fn mem_base_index(
    base: u8,
    index: u8,
    scale: u8,
    disp: i64,
    size_hint: Option<u16>,
) -> MemAddr {
    debug_assert!(matches!(scale, 1 | 2 | 4 | 8));
    debug_assert!(index != RSP);
    MemAddr {
        size_hint,
        base: Some(reg64(base)),
        index: Some(reg64(index)),
        scale,
        disp,
        ..MemAddr::default()
    }
}

pub fn mem_rbp(disp: i64, size_hint: Option<u16>) -> MemAddr {
    mem_base(RBP, disp, size_hint)
}

pub fn mem_rsp(disp: i64, size_hint: Option<u16>) -> MemAddr {
    mem_base(RSP, disp, size_hint)
}

pub fn mem_rip_sym(sym: impl Into<String>, disp: i64, size_hint: Option<u16>) -> MemAddr {
    MemAddr {
        size_hint,
        disp,
        symbol: Some(SymbolRef::plain(sym)),
        rip_relative: true,
        ..MemAddr::default()
    }
}

pub fn inst0(mnemonic: &str) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::X86_64, mnemonic, Vec::new()))
}

pub fn inst1(mnemonic: &str, a: Operand) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::X86_64, mnemonic, vec![a]))
}

pub fn inst2(mnemonic: &str, a: Operand, b: Operand) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::X86_64, mnemonic, vec![a, b]))
}

pub fn inst3(mnemonic: &str, a: Operand, b: Operand, c: Operand) -> FunctionItem {
    FunctionItem::Inst(Instruction::new(Arch::X86_64, mnemonic, vec![a, b, c]))
}

pub fn label_item(name: impl Into<String>) -> FunctionItem {
    FunctionItem::Label {
        name: name.into(),
        span: None,
    }
}

pub struct FnBuilder {
    pub items: Vec<FunctionItem>,
    pub fn_name: String,
    pub epilogue_label: String,
    /// What is known about calls, by their position in `items`.
    pub call_notes: HashMap<usize, CallNote>,
    /// What is known about accesses to the memory, by their position in `items`.
    pub kinds: HashMap<usize, Kind>,
    /// Whether records of some size are copied and cleared without a loop.
    pub straight: bool,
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
            call_notes: HashMap::new(),
            kinds: HashMap::new(),
            straight: false,
            next_lbl: 0,
        }
    }

    /// Tells what the next instruction does with the memory.
    pub fn note(&mut self, kind: Kind) {
        self.kinds.insert(self.items.len(), kind);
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
        self.items.push(inst0(mnemonic));
    }

    pub fn emit1(&mut self, mnemonic: &str, a: Operand) {
        self.items.push(inst1(mnemonic, a));
    }

    pub fn emit2(&mut self, mnemonic: &str, a: Operand, b: Operand) {
        self.items.push(inst2(mnemonic, a, b));
    }

    pub fn emit3(&mut self, mnemonic: &str, a: Operand, b: Operand, c: Operand) {
        self.items.push(inst3(mnemonic, a, b, c));
    }

    pub fn emit_lean_prologue(&mut self, push_regs: &[u8], stack_pad: u64) {
        for &reg in push_regs {
            self.emit1("push", Operand::Reg(reg64(reg)));
        }
        if stack_pad > 0 {
            self.emit_sub_rsp(stack_pad);
        }
    }

    pub fn emit_lean_epilogue(&mut self, push_regs: &[u8], stack_pad: u64) {
        self.label(self.epilogue_label.clone());
        if stack_pad > 0 {
            self.emit_add_rsp(stack_pad);
        }
        for &reg in push_regs.iter().rev() {
            self.emit1("pop", Operand::Reg(reg64(reg)));
        }
        self.emit0("ret");
    }

    pub fn emit_prologue(&mut self, frame_size: u64) {
        self.emit_prologue_with_saved(frame_size, &[]);
    }

    pub fn emit_prologue_with_saved(&mut self, frame_size: u64, saved_regs: &[u8]) {
        let extra = if saved_regs.is_empty() {
            0
        } else {
            super::super::layout::align_up((saved_regs.len() as u64) * 8, 16)
        };
        let total_frame = frame_size + extra;
        self.emit1("push", Operand::Reg(reg64(RBP)));
        self.emit2("mov", Operand::Reg(reg64(RBP)), Operand::Reg(reg64(RSP)));
        self.emit1("push", Operand::Reg(reg64(RBX)));
        self.emit1("push", Operand::Reg(reg64(R12)));
        self.emit_probed_frame(total_frame);
        let base_save_off = -((16 + frame_size) as i64);
        for (idx, &reg) in saved_regs.iter().enumerate() {
            let off = base_save_off - ((idx as i64 + 1) * 8);
            self.emit2(
                "mov",
                Operand::Mem(mem_rbp(off, Some(64))),
                Operand::Reg(reg64(reg)),
            );
        }
    }

    pub fn emit_epilogue(&mut self, frame_size: u64) {
        self.emit_epilogue_with_saved(frame_size, &[]);
    }

    pub fn emit_epilogue_with_saved(&mut self, frame_size: u64, saved_regs: &[u8]) {
        let extra = if saved_regs.is_empty() {
            0
        } else {
            super::super::layout::align_up((saved_regs.len() as u64) * 8, 16)
        };
        let total_frame = frame_size + extra;
        self.label(self.epilogue_label.clone());
        let base_save_off = -((16 + frame_size) as i64);
        for (idx, &reg) in saved_regs.iter().enumerate() {
            let off = base_save_off - ((idx as i64 + 1) * 8);
            self.emit2(
                "mov",
                Operand::Reg(reg64(reg)),
                Operand::Mem(mem_rbp(off, Some(64))),
            );
        }
        if total_frame > 0 {
            self.emit_add_rsp(total_frame);
        }
        self.emit1("pop", Operand::Reg(reg64(R12)));
        self.emit1("pop", Operand::Reg(reg64(RBX)));
        self.emit1("pop", Operand::Reg(reg64(RBP)));
        self.emit0("ret");
    }

    /// Allocates a frame below the two registers the prologue saves and touches
    /// each page, so that it meets the guard.
    fn emit_probed_frame(&mut self, bytes: u64) {
        const PAGE: u64 = 4096;
        const SAVED: i64 = 16;
        let pages = bytes / PAGE;
        if pages > 0 {
            let again = self.fresh_label("probe");
            self.emit2("mov", Operand::Reg(reg64(R11)), Operand::Imm(pages as i64));
            self.label(again.clone());
            self.emit_sub_rsp(PAGE);
            self.emit2("mov", Operand::Mem(mem_rsp(0, Some(64))), Operand::Imm(0));
            self.emit2("sub", Operand::Reg(reg64(R11)), Operand::Imm(1));
            self.jcc_label("jne", again);
            let end = mem_rbp(-(SAVED + bytes as i64), None);
            self.emit2("lea", Operand::Reg(reg64(RSP)), Operand::Mem(end));
        } else {
            self.emit_sub_rsp(bytes);
        }
    }

    pub fn emit_sub_rsp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if bytes <= i32::MAX as u64 {
            self.emit2("sub", Operand::Reg(reg64(RSP)), Operand::Imm(bytes as i64));
        } else {
            self.emit2("mov", Operand::Reg(reg64(R11)), Operand::Imm(bytes as i64));
            self.emit2("sub", Operand::Reg(reg64(RSP)), Operand::Reg(reg64(R11)));
        }
    }

    pub fn emit_add_rsp(&mut self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if bytes <= i32::MAX as u64 {
            self.emit2("add", Operand::Reg(reg64(RSP)), Operand::Imm(bytes as i64));
        } else {
            self.emit2("mov", Operand::Reg(reg64(R11)), Operand::Imm(bytes as i64));
            self.emit2("add", Operand::Reg(reg64(RSP)), Operand::Reg(reg64(R11)));
        }
    }

    pub fn mov_rr(&mut self, dst: u8, src: u8) {
        if dst != src {
            self.emit2("mov", Operand::Reg(reg64(dst)), Operand::Reg(reg64(src)));
        }
    }

    pub fn mov_ri(&mut self, dst: u8, imm: i64) {
        if imm == 0 {
            self.emit2("xor", Operand::Reg(reg32(dst)), Operand::Reg(reg32(dst)));
        } else {
            self.emit2("mov", Operand::Reg(reg64(dst)), Operand::Imm(imm));
        }
    }

    pub fn lea_sym(&mut self, dst: u8, sym: impl Into<String>) {
        self.emit2(
            "lea",
            Operand::Reg(reg64(dst)),
            Operand::Mem(mem_rip_sym(sym, 0, None)),
        );
    }

    pub fn lea_rbp(&mut self, dst: u8, disp: i64) {
        self.emit2(
            "lea",
            Operand::Reg(reg64(dst)),
            Operand::Mem(mem_rbp(disp, None)),
        );
    }

    pub fn lea_base(&mut self, dst: u8, base: u8, disp: i64) {
        if disp == 0 {
            self.mov_rr(dst, base);
        } else {
            self.emit2(
                "lea",
                Operand::Reg(reg64(dst)),
                Operand::Mem(mem_base(base, disp, None)),
            );
        }
    }

    pub fn lea_base_index(&mut self, dst: u8, base: u8, index: u8, scale: u8) {
        self.emit2(
            "lea",
            Operand::Reg(reg64(dst)),
            Operand::Mem(mem_base_index(base, index, scale, 0, None)),
        );
    }

    pub fn call_sym(&mut self, sym: impl Into<String>) {
        self.emit1("call", Operand::Symbol(SymbolRef::plain(sym)));
    }

    pub fn call_reg(&mut self, reg: u8) {
        self.emit1("call", Operand::Reg(reg64(reg)));
    }

    pub fn jmp_label(&mut self, lbl: impl Into<String>) {
        self.emit1("jmp", Operand::Label(lbl.into()));
    }

    pub fn jmp_sym(&mut self, sym: impl Into<String>) {
        self.emit1("jmp", Operand::Symbol(SymbolRef::plain(sym)));
    }

    pub fn jcc_label(&mut self, jcc: &str, lbl: impl Into<String>) {
        self.emit1(jcc, Operand::Label(lbl.into()));
    }

    pub fn load_from_mem(&mut self, dst: u8, base: u8, disp: i64, layout: TypeLayout) {
        self.load_from_mem_addr(dst, mem_base(base, disp, None), layout);
    }

    pub fn load_from_mem_indexed(
        &mut self,
        dst: u8,
        base: u8,
        index: u8,
        scale: u8,
        layout: TypeLayout,
    ) {
        self.load_from_mem_addr(dst, mem_base_index(base, index, scale, 0, None), layout);
    }

    fn load_from_mem_addr(&mut self, dst: u8, mut addr: MemAddr, layout: TypeLayout) {
        if layout.is_zero_sized() {
            return;
        }
        match layout.class {
            ValueClass::Int {
                bits: 8,
                signed: true,
            } => {
                addr.size_hint = Some(8);
                self.emit2("movsx", Operand::Reg(reg64(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 16,
                signed: true,
            } => {
                addr.size_hint = Some(16);
                self.emit2("movsx", Operand::Reg(reg64(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 32,
                signed: true,
            } => {
                addr.size_hint = Some(32);
                self.emit2("movsxd", Operand::Reg(reg64(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 8,
                signed: false,
            }
            | ValueClass::Bool => {
                addr.size_hint = Some(8);
                self.emit2("movzx", Operand::Reg(reg32(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 16,
                signed: false,
            } => {
                addr.size_hint = Some(16);
                self.emit2("movzx", Operand::Reg(reg32(dst)), Operand::Mem(addr));
            }
            ValueClass::Int {
                bits: 32,
                signed: false,
            }
            | ValueClass::Char => {
                addr.size_hint = Some(32);
                self.emit2("mov", Operand::Reg(reg32(dst)), Operand::Mem(addr));
            }
            ValueClass::Int { bits: 64, .. } | ValueClass::Ptr => {
                addr.size_hint = Some(64);
                self.emit2("mov", Operand::Reg(reg64(dst)), Operand::Mem(addr));
            }
            _ => {
                addr.size_hint = Some(64);
                self.emit2("mov", Operand::Reg(reg64(dst)), Operand::Mem(addr));
            }
        }
    }

    pub fn mov_xmm(&mut self, dst_xmm: u8, src_xmm: u8, bits: u16) {
        if dst_xmm != src_xmm {
            let op = if bits == 32 { "movss" } else { "movsd" };
            self.emit2(
                op,
                Operand::Reg(reg_xmm(dst_xmm)),
                Operand::Reg(reg_xmm(src_xmm)),
            );
        }
    }

    pub fn load_xmm_from_mem(&mut self, dst_xmm: u8, base: u8, disp: i64, bits: u16) {
        let op = if bits == 32 { "movss" } else { "movsd" };
        self.emit2(
            op,
            Operand::Reg(reg_xmm(dst_xmm)),
            Operand::Mem(mem_base(base, disp, None)),
        );
    }

    pub fn load_xmm_from_mem_indexed(
        &mut self,
        dst_xmm: u8,
        base: u8,
        index: u8,
        scale: u8,
        bits: u16,
    ) {
        let op = if bits == 32 { "movss" } else { "movsd" };
        self.emit2(
            op,
            Operand::Reg(reg_xmm(dst_xmm)),
            Operand::Mem(mem_base_index(base, index, scale, 0, None)),
        );
    }

    pub fn store_xmm_to_mem(&mut self, base: u8, disp: i64, src_xmm: u8, bits: u16) {
        let op = if bits == 32 { "movss" } else { "movsd" };
        self.emit2(
            op,
            Operand::Mem(mem_base(base, disp, None)),
            Operand::Reg(reg_xmm(src_xmm)),
        );
    }

    pub fn store_xmm_to_mem_indexed(
        &mut self,
        base: u8,
        index: u8,
        scale: u8,
        src_xmm: u8,
        bits: u16,
    ) {
        let op = if bits == 32 { "movss" } else { "movsd" };
        self.emit2(
            op,
            Operand::Mem(mem_base_index(base, index, scale, 0, None)),
            Operand::Reg(reg_xmm(src_xmm)),
        );
    }

    pub fn store_gpr_to_mem(&mut self, base: u8, disp: i64, src: u8, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let reg = reg_of_bytes(src, bytes);
        let hint = Some((bytes * 8) as u16);
        self.emit2(
            "mov",
            Operand::Mem(mem_base(base, disp, hint)),
            Operand::Reg(reg),
        );
    }

    pub fn store_gpr_to_mem_indexed(
        &mut self,
        base: u8,
        index: u8,
        scale: u8,
        src: u8,
        bytes: u64,
    ) {
        if bytes == 0 {
            return;
        }
        let reg = reg_of_bytes(src, bytes);
        let hint = Some((bytes * 8) as u16);
        self.emit2(
            "mov",
            Operand::Mem(mem_base_index(base, index, scale, 0, hint)),
            Operand::Reg(reg),
        );
    }

    /// The most bytes that are copied or cleared without a loop.
    fn most_straight(&self) -> u64 {
        if self.straight {
            256
        } else {
            64
        }
    }

    /// Copies `size` bytes from `[src_reg]` to `[dst_reg]`.
    /// Clobbers only `rax`, `r10`, `r11`.
    /// Preserves `rbx, rdi, rsi, rdx, rcx, r8, r9, r12, xmm0..xmm7`.
    pub fn emit_copy_bytes(&mut self, dst_reg: u8, src_reg: u8, size: u64) {
        if size == 0 || dst_reg == src_reg {
            return;
        }
        if dst_reg == R11 && src_reg == R10 {
            self.emit2("xchg", Operand::Reg(reg64(R10)), Operand::Reg(reg64(R11)));
        } else if dst_reg == R11 {
            self.mov_rr(R10, dst_reg);
            self.mov_rr(R11, src_reg);
        } else {
            self.mov_rr(R11, src_reg);
            self.mov_rr(R10, dst_reg);
        }

        if size <= self.most_straight() {
            let mut off = 0i64;
            let mut rem = size;
            if self.straight && rem >= 16 {
                self.emit1("push", Operand::Reg(reg64(RBX)));
                while rem >= 16 {
                    for (reg, at) in [(RAX, off), (RBX, off + 8)] {
                        let from = Operand::Mem(mem_base(R11, at, Some(64)));
                        self.emit2("mov", Operand::Reg(reg64(reg)), from);
                    }
                    for (reg, at) in [(RAX, off), (RBX, off + 8)] {
                        let to = Operand::Mem(mem_base(R10, at, Some(64)));
                        self.emit2("mov", to, Operand::Reg(reg64(reg)));
                    }
                    off += 16;
                    rem -= 16;
                }
                self.emit1("pop", Operand::Reg(reg64(RBX)));
            }
            while rem >= 8 {
                self.emit2(
                    "mov",
                    Operand::Reg(reg64(RAX)),
                    Operand::Mem(mem_base(R11, off, Some(64))),
                );
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "mov",
                    Operand::Reg(reg32(RAX)),
                    Operand::Mem(mem_base(R11, off, Some(32))),
                );
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(32))),
                    Operand::Reg(reg32(RAX)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "mov",
                    Operand::Reg(reg16(RAX)),
                    Operand::Mem(mem_base(R11, off, Some(16))),
                );
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(16))),
                    Operand::Reg(reg16(RAX)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "mov",
                    Operand::Reg(reg8(RAX)),
                    Operand::Mem(mem_base(R11, off, Some(8))),
                );
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(8))),
                    Operand::Reg(reg8(RAX)),
                );
            }
            return;
        }

        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("cpy");
        self.emit1("push", Operand::Reg(reg64(RBX)));
        self.mov_ri(RBX, qwords as i64);
        self.label(loop_lbl.clone());
        self.emit2(
            "mov",
            Operand::Reg(reg64(RAX)),
            Operand::Mem(mem_base(R11, 0, Some(64))),
        );
        self.emit2(
            "mov",
            Operand::Mem(mem_base(R10, 0, Some(64))),
            Operand::Reg(reg64(RAX)),
        );
        self.emit2("add", Operand::Reg(reg64(R11)), Operand::Imm(8));
        self.emit2("add", Operand::Reg(reg64(R10)), Operand::Imm(8));
        self.emit2("sub", Operand::Reg(reg64(RBX)), Operand::Imm(1));
        self.jcc_label("jnz", loop_lbl);
        self.emit1("pop", Operand::Reg(reg64(RBX)));

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "mov",
                Operand::Reg(reg32(RAX)),
                Operand::Mem(mem_base(R11, off, Some(32))),
            );
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(32))),
                Operand::Reg(reg32(RAX)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "mov",
                Operand::Reg(reg16(RAX)),
                Operand::Mem(mem_base(R11, off, Some(16))),
            );
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(16))),
                Operand::Reg(reg16(RAX)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "mov",
                Operand::Reg(reg8(RAX)),
                Operand::Mem(mem_base(R11, off, Some(8))),
            );
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(8))),
                Operand::Reg(reg8(RAX)),
            );
        }
    }

    /// Zeroes `size` bytes at `[dst_reg]`. Clobbers only `rax`, `r10`, and (if > 64B) `r11`.
    pub fn emit_zero_bytes(&mut self, dst_reg: u8, size: u64) {
        if size == 0 {
            return;
        }
        self.mov_rr(R10, dst_reg);
        self.mov_ri(RAX, 0);
        if size <= self.most_straight() {
            let mut off = 0i64;
            let mut rem = size;
            while rem >= 8 {
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(64))),
                    Operand::Reg(reg64(RAX)),
                );
                off += 8;
                rem -= 8;
            }
            if rem >= 4 {
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(32))),
                    Operand::Reg(reg32(RAX)),
                );
                off += 4;
                rem -= 4;
            }
            if rem >= 2 {
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(16))),
                    Operand::Reg(reg16(RAX)),
                );
                off += 2;
                rem -= 2;
            }
            if rem == 1 {
                self.emit2(
                    "mov",
                    Operand::Mem(mem_base(R10, off, Some(8))),
                    Operand::Reg(reg8(RAX)),
                );
            }
            return;
        }
        let qwords = size / 8;
        let tail = size % 8;
        let loop_lbl = self.fresh_label("zero");
        self.mov_ri(R11, qwords as i64);
        self.label(loop_lbl.clone());
        self.emit2(
            "mov",
            Operand::Mem(mem_base(R10, 0, Some(64))),
            Operand::Reg(reg64(RAX)),
        );
        self.emit2("add", Operand::Reg(reg64(R10)), Operand::Imm(8));
        self.emit2("sub", Operand::Reg(reg64(R11)), Operand::Imm(1));
        self.jcc_label("jnz", loop_lbl);

        let mut off = 0i64;
        let mut rem = tail;
        if rem >= 4 {
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(32))),
                Operand::Reg(reg32(RAX)),
            );
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(16))),
                Operand::Reg(reg16(RAX)),
            );
            off += 2;
            rem -= 2;
        }
        if rem == 1 {
            self.emit2(
                "mov",
                Operand::Mem(mem_base(R10, off, Some(8))),
                Operand::Reg(reg8(RAX)),
            );
        }
    }

    /// Emits IEEE-754 NaN-safe float comparison of `xmm0` and `xmm1`, result 0/1 in `al`.
    pub fn emit_float_cmp(&mut self, bits: u16, op: FloatCmpOp) {
        self.emit_float_cmp_regs(bits, op, 0, 1);
    }

    /// Emits IEEE-754 NaN-safe float comparison of `lhs_xmm` and `rhs_xmm`, result 0/1 in `al`.
    pub fn emit_float_cmp_regs(&mut self, bits: u16, op: FloatCmpOp, lhs_xmm: u8, rhs_xmm: u8) {
        let ucomi = if bits == 32 { "ucomiss" } else { "ucomisd" };
        match op {
            FloatCmpOp::Eq => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(lhs_xmm)),
                    Operand::Reg(reg_xmm(rhs_xmm)),
                );
                self.emit1("setnp", Operand::Reg(reg8(RAX)));
                self.emit1("sete", Operand::Reg(reg8(RCX)));
                self.emit2("and", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
            }
            FloatCmpOp::Ne => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(lhs_xmm)),
                    Operand::Reg(reg_xmm(rhs_xmm)),
                );
                self.emit1("setp", Operand::Reg(reg8(RAX)));
                self.emit1("setne", Operand::Reg(reg8(RCX)));
                self.emit2("or", Operand::Reg(reg8(RAX)), Operand::Reg(reg8(RCX)));
            }
            FloatCmpOp::Gt => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(lhs_xmm)),
                    Operand::Reg(reg_xmm(rhs_xmm)),
                );
                self.emit1("seta", Operand::Reg(reg8(RAX)));
            }
            FloatCmpOp::Ge => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(lhs_xmm)),
                    Operand::Reg(reg_xmm(rhs_xmm)),
                );
                self.emit1("setae", Operand::Reg(reg8(RAX)));
            }
            FloatCmpOp::Lt => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(rhs_xmm)),
                    Operand::Reg(reg_xmm(lhs_xmm)),
                );
                self.emit1("seta", Operand::Reg(reg8(RAX)));
            }
            FloatCmpOp::Le => {
                self.emit2(
                    ucomi,
                    Operand::Reg(reg_xmm(rhs_xmm)),
                    Operand::Reg(reg_xmm(lhs_xmm)),
                );
                self.emit1("setae", Operand::Reg(reg8(RAX)));
            }
        }
    }

    /// Emits saturating `f64` (in `xmm0`) -> `i64` (in `rax`), matching Rust `as i64`.
    pub fn emit_f64_to_i64_saturating(&mut self) {
        let done_lbl = self.fresh_label("f2i_done");
        let nan_lbl = self.fresh_label("f2i_nan");
        let pos_lbl = self.fresh_label("f2i_pos");
        self.emit2(
            "cvttsd2si",
            Operand::Reg(reg64(RAX)),
            Operand::Reg(reg_xmm(0)),
        );
        self.emit2("mov", Operand::Reg(reg64(RCX)), Operand::Imm(i64::MIN));
        self.emit2("cmp", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
        self.jcc_label("jne", done_lbl.clone());
        // Indefinite result: distinguish NaN, positive overflow, and negative saturation.
        self.emit2(
            "ucomisd",
            Operand::Reg(reg_xmm(0)),
            Operand::Reg(reg_xmm(0)),
        );
        self.jcc_label("jp", nan_lbl.clone());
        self.emit2("xorpd", Operand::Reg(reg_xmm(1)), Operand::Reg(reg_xmm(1)));
        self.emit2(
            "ucomisd",
            Operand::Reg(reg_xmm(0)),
            Operand::Reg(reg_xmm(1)),
        );
        self.jcc_label("ja", pos_lbl.clone());
        self.jmp_label(done_lbl.clone());
        self.label(nan_lbl);
        self.mov_ri(RAX, 0);
        self.jmp_label(done_lbl.clone());
        self.label(pos_lbl);
        self.emit2("mov", Operand::Reg(reg64(RAX)), Operand::Imm(i64::MAX));
        self.label(done_lbl);
    }

    /// Emits `u64` (in `rax`) -> `f64` or `f32` (in `xmm0`) with exact round-to-nearest-even.
    pub fn emit_u64_to_float(&mut self, dst_bits: u16) {
        let neg_lbl = self.fresh_label("u2f_hi");
        let done_lbl = self.fresh_label("u2f_done");
        let cvt = if dst_bits == 32 {
            "cvtsi2ss"
        } else {
            "cvtsi2sd"
        };
        let add = if dst_bits == 32 { "addss" } else { "addsd" };
        self.emit2("test", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RAX)));
        self.jcc_label("js", neg_lbl.clone());
        self.emit2(cvt, Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(RAX)));
        self.jmp_label(done_lbl.clone());
        self.label(neg_lbl);
        self.mov_rr(RCX, RAX);
        self.emit2("shr", Operand::Reg(reg64(RAX)), Operand::Imm(1));
        self.emit2("and", Operand::Reg(reg64(RCX)), Operand::Imm(1));
        self.emit2("or", Operand::Reg(reg64(RAX)), Operand::Reg(reg64(RCX)));
        self.emit2(cvt, Operand::Reg(reg_xmm(0)), Operand::Reg(reg64(RAX)));
        self.emit2(add, Operand::Reg(reg_xmm(0)), Operand::Reg(reg_xmm(0)));
        self.label(done_lbl);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatCmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
