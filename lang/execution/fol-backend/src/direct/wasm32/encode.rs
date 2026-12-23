//! Zero-dependency WebAssembly 1.0 binary format encoder.

use std::collections::HashMap;

pub const WASM_MAGIC_HEADER: &[u8] = b"\0asm\x01\0\0\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ValType {
    I32 = 0x7f,
    I64 = 0x7e,
    F32 = 0x7d,
    F64 = 0x7c,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockType {
    Empty,
    Val(ValType),
}

impl BlockType {
    fn encode(self) -> u8 {
        match self {
            Self::Empty => 0x40,
            Self::Val(vt) => vt as u8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncType {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

pub fn uleb128_u32(mut val: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

pub fn sleb128_i32(mut val: i32, out: &mut Vec<u8>) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

pub fn sleb128_i64(mut val: i64, out: &mut Vec<u8>) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

/// Private operations for bodies that are compiled to machine code.
pub(crate) const RESERVE: u8 = 0xf0;
pub(crate) const ADDRESS: u8 = 0xf1;
pub(crate) const FUNCTION: u8 = 0xf2;

#[derive(Debug, Clone)]
pub struct WasmBody {
    param_count: u32,
    extra_locals: Vec<ValType>,
    code: Vec<u8>,
}

impl WasmBody {
    pub fn new(param_count: u32) -> Self {
        Self {
            param_count,
            extra_locals: Vec::new(),
            code: Vec::new(),
        }
    }

    pub fn add_local(&mut self, ty: ValType) -> u32 {
        let idx = self.param_count + self.extra_locals.len() as u32;
        self.extra_locals.push(ty);
        idx
    }

    pub fn finish(self) -> Vec<u8> {
        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for vt in self.extra_locals {
            if let Some((count, prev)) = runs.last_mut() {
                if *prev == vt {
                    *count += 1;
                    continue;
                }
            }
            runs.push((1, vt));
        }
        let mut body = Vec::with_capacity(self.code.len() + runs.len() * 4 + 4);
        uleb128_u32(runs.len() as u32, &mut body);
        for (count, vt) in runs {
            uleb128_u32(count, &mut body);
            body.push(vt as u8);
        }
        body.extend_from_slice(&self.code);
        body.push(0x0b);
        body
    }

    fn op(&mut self, opcode: u8) {
        self.code.push(opcode);
    }

    fn memarg(&mut self, opcode: u8, offset: u32) {
        self.code.push(opcode);
        uleb128_u32(0, &mut self.code);
        uleb128_u32(offset, &mut self.code);
    }

    /// Appends a numeric operation by its number.
    #[cfg(test)]
    pub fn numeric(&mut self, operation: u8) {
        self.op(operation);
    }

    /// Makes the routine's frame and pushes its address. Not WebAssembly.
    pub fn reserve(&mut self, size: u32) {
        self.op(RESERVE);
        uleb128_u32(size, &mut self.code);
    }

    /// Pushes the address of a function, for a call from C. Not WebAssembly.
    pub fn function(&mut self, index: u32) {
        self.op(FUNCTION);
        uleb128_u32(index, &mut self.code);
    }

    /// Pushes the address of a byte in the static data. Not WebAssembly.
    pub fn address(&mut self, offset: u32) {
        self.op(ADDRESS);
        uleb128_u32(offset, &mut self.code);
    }

    // Control instructions
    pub fn unreachable(&mut self) {
        self.op(0x00);
    }
    pub fn block(&mut self, bt: BlockType) {
        self.op(0x02);
        self.code.push(bt.encode());
    }
    pub fn loop_block(&mut self, bt: BlockType) {
        self.op(0x03);
        self.code.push(bt.encode());
    }
    pub fn if_block(&mut self, bt: BlockType) {
        self.op(0x04);
        self.code.push(bt.encode());
    }
    pub fn else_block(&mut self) {
        self.op(0x05);
    }
    pub fn end(&mut self) {
        self.op(0x0b);
    }
    pub fn br(&mut self, depth: u32) {
        self.op(0x0c);
        uleb128_u32(depth, &mut self.code);
    }
    pub fn br_if(&mut self, depth: u32) {
        self.op(0x0d);
        uleb128_u32(depth, &mut self.code);
    }
    pub fn br_table(&mut self, targets: &[u32], default: u32) {
        self.op(0x0e);
        uleb128_u32(targets.len() as u32, &mut self.code);
        for &t in targets {
            uleb128_u32(t, &mut self.code);
        }
        uleb128_u32(default, &mut self.code);
    }
    pub fn ret(&mut self) {
        self.op(0x0f);
    }
    pub fn call(&mut self, func_idx: u32) {
        self.op(0x10);
        uleb128_u32(func_idx, &mut self.code);
    }
    pub fn call_indirect(&mut self, type_idx: u32) {
        self.op(0x11);
        uleb128_u32(type_idx, &mut self.code);
        self.code.push(0x00);
    }

    // Parametric instructions
    pub fn drop_val(&mut self) {
        self.op(0x1a);
    }
    pub fn select(&mut self) {
        self.op(0x1b);
    }

    // Variable instructions
    pub fn local_get(&mut self, idx: u32) {
        self.op(0x20);
        uleb128_u32(idx, &mut self.code);
    }
    pub fn local_set(&mut self, idx: u32) {
        self.op(0x21);
        uleb128_u32(idx, &mut self.code);
    }
    pub fn local_tee(&mut self, idx: u32) {
        self.op(0x22);
        uleb128_u32(idx, &mut self.code);
    }
    pub fn global_get(&mut self, idx: u32) {
        self.op(0x23);
        uleb128_u32(idx, &mut self.code);
    }
    pub fn global_set(&mut self, idx: u32) {
        self.op(0x24);
        uleb128_u32(idx, &mut self.code);
    }

    // Memory instructions
    pub fn i32_load(&mut self, offset: u32) {
        self.memarg(0x28, offset);
    }
    pub fn i64_load(&mut self, offset: u32) {
        self.memarg(0x29, offset);
    }
    pub fn f32_load(&mut self, offset: u32) {
        self.memarg(0x2a, offset);
    }
    pub fn f64_load(&mut self, offset: u32) {
        self.memarg(0x2b, offset);
    }
    pub fn i32_load8_s(&mut self, offset: u32) {
        self.memarg(0x2c, offset);
    }
    pub fn i32_load8_u(&mut self, offset: u32) {
        self.memarg(0x2d, offset);
    }
    pub fn i32_load16_s(&mut self, offset: u32) {
        self.memarg(0x2e, offset);
    }
    pub fn i32_load16_u(&mut self, offset: u32) {
        self.memarg(0x2f, offset);
    }
    pub fn i64_load8_s(&mut self, offset: u32) {
        self.memarg(0x30, offset);
    }
    pub fn i64_load8_u(&mut self, offset: u32) {
        self.memarg(0x31, offset);
    }
    pub fn i64_load16_s(&mut self, offset: u32) {
        self.memarg(0x32, offset);
    }
    pub fn i64_load16_u(&mut self, offset: u32) {
        self.memarg(0x33, offset);
    }
    pub fn i64_load32_s(&mut self, offset: u32) {
        self.memarg(0x34, offset);
    }
    pub fn i64_load32_u(&mut self, offset: u32) {
        self.memarg(0x35, offset);
    }
    pub fn i32_store(&mut self, offset: u32) {
        self.memarg(0x36, offset);
    }
    pub fn i64_store(&mut self, offset: u32) {
        self.memarg(0x37, offset);
    }
    pub fn f32_store(&mut self, offset: u32) {
        self.memarg(0x38, offset);
    }
    pub fn f64_store(&mut self, offset: u32) {
        self.memarg(0x39, offset);
    }
    pub fn i32_store8(&mut self, offset: u32) {
        self.memarg(0x3a, offset);
    }
    pub fn i32_store16(&mut self, offset: u32) {
        self.memarg(0x3b, offset);
    }
    pub fn i64_store8(&mut self, offset: u32) {
        self.memarg(0x3c, offset);
    }
    pub fn i64_store16(&mut self, offset: u32) {
        self.memarg(0x3d, offset);
    }
    pub fn i64_store32(&mut self, offset: u32) {
        self.memarg(0x3e, offset);
    }
    pub fn memory_size(&mut self) {
        self.op(0x3f);
        self.code.push(0x00);
    }
    pub fn memory_grow(&mut self) {
        self.op(0x40);
        self.code.push(0x00);
    }

    // Constants
    pub fn i32_const(&mut self, val: i32) {
        self.op(0x41);
        sleb128_i32(val, &mut self.code);
    }
    pub fn i64_const(&mut self, val: i64) {
        self.op(0x42);
        sleb128_i64(val, &mut self.code);
    }
    pub fn f32_const_bits(&mut self, bits: u32) {
        self.op(0x43);
        self.code.extend_from_slice(&bits.to_le_bytes());
    }
    pub fn f64_const_bits(&mut self, bits: u64) {
        self.op(0x44);
        self.code.extend_from_slice(&bits.to_le_bytes());
    }

    // i32 comparisons
    pub fn i32_eqz(&mut self) {
        self.op(0x45);
    }
    pub fn i32_eq(&mut self) {
        self.op(0x46);
    }
    pub fn i32_ne(&mut self) {
        self.op(0x47);
    }
    pub fn i32_lt_s(&mut self) {
        self.op(0x48);
    }
    pub fn i32_lt_u(&mut self) {
        self.op(0x49);
    }
    pub fn i32_gt_u(&mut self) {
        self.op(0x4b);
    }
    pub fn i32_ge_u(&mut self) {
        self.op(0x4f);
    }

    // i64 comparisons
    pub fn i64_eqz(&mut self) {
        self.op(0x50);
    }
    pub fn i64_eq(&mut self) {
        self.op(0x51);
    }
    pub fn i64_ne(&mut self) {
        self.op(0x52);
    }
    pub fn i64_lt_s(&mut self) {
        self.op(0x53);
    }
    pub fn i64_lt_u(&mut self) {
        self.op(0x54);
    }
    pub fn i64_gt_s(&mut self) {
        self.op(0x55);
    }
    pub fn i64_gt_u(&mut self) {
        self.op(0x56);
    }
    pub fn i64_le_s(&mut self) {
        self.op(0x57);
    }
    pub fn i64_le_u(&mut self) {
        self.op(0x58);
    }
    pub fn i64_ge_s(&mut self) {
        self.op(0x59);
    }
    pub fn i64_ge_u(&mut self) {
        self.op(0x5a);
    }

    // f32 comparisons
    pub fn f32_eq(&mut self) {
        self.op(0x5b);
    }
    pub fn f32_ne(&mut self) {
        self.op(0x5c);
    }
    pub fn f32_lt(&mut self) {
        self.op(0x5d);
    }
    pub fn f32_gt(&mut self) {
        self.op(0x5e);
    }
    pub fn f32_le(&mut self) {
        self.op(0x5f);
    }
    pub fn f32_ge(&mut self) {
        self.op(0x60);
    }

    // f64 comparisons
    pub fn f64_eq(&mut self) {
        self.op(0x61);
    }
    pub fn f64_ne(&mut self) {
        self.op(0x62);
    }
    pub fn f64_lt(&mut self) {
        self.op(0x63);
    }
    pub fn f64_gt(&mut self) {
        self.op(0x64);
    }
    pub fn f64_le(&mut self) {
        self.op(0x65);
    }
    pub fn f64_ge(&mut self) {
        self.op(0x66);
    }

    // i32 arithmetic
    pub fn i32_div_u(&mut self) {
        self.op(0x6e);
    }
    pub fn i32_and(&mut self) {
        self.op(0x71);
    }
    pub fn i32_or(&mut self) {
        self.op(0x72);
    }
    pub fn i32_add(&mut self) {
        self.op(0x6a);
    }
    pub fn i32_sub(&mut self) {
        self.op(0x6b);
    }
    pub fn i32_mul(&mut self) {
        self.op(0x6c);
    }
    pub fn i32_xor(&mut self) {
        self.op(0x73);
    }
    pub fn i32_shl(&mut self) {
        self.op(0x74);
    }
    pub fn i32_shr_u(&mut self) {
        self.op(0x76);
    }

    // i64 arithmetic
    pub fn i64_clz(&mut self) {
        self.op(0x79);
    }
    pub fn i64_ctz(&mut self) {
        self.op(0x7a);
    }
    pub fn i64_popcnt(&mut self) {
        self.op(0x7b);
    }
    pub fn i64_add(&mut self) {
        self.op(0x7c);
    }
    pub fn i64_sub(&mut self) {
        self.op(0x7d);
    }
    pub fn i64_mul(&mut self) {
        self.op(0x7e);
    }
    pub fn i64_div_s(&mut self) {
        self.op(0x7f);
    }
    pub fn i64_div_u(&mut self) {
        self.op(0x80);
    }
    pub fn i64_rem_s(&mut self) {
        self.op(0x81);
    }
    pub fn i64_rem_u(&mut self) {
        self.op(0x82);
    }
    pub fn i64_and(&mut self) {
        self.op(0x83);
    }
    pub fn i64_or(&mut self) {
        self.op(0x84);
    }
    pub fn i64_xor(&mut self) {
        self.op(0x85);
    }
    pub fn i64_shl(&mut self) {
        self.op(0x86);
    }
    pub fn i64_shr_s(&mut self) {
        self.op(0x87);
    }
    pub fn i64_shr_u(&mut self) {
        self.op(0x88);
    }
    pub fn i64_rotl(&mut self) {
        self.op(0x89);
    }
    pub fn i64_rotr(&mut self) {
        self.op(0x8a);
    }

    // f32 arithmetic
    pub fn f32_neg(&mut self) {
        self.op(0x8c);
    }
    pub fn f32_add(&mut self) {
        self.op(0x92);
    }
    pub fn f32_sub(&mut self) {
        self.op(0x93);
    }
    pub fn f32_mul(&mut self) {
        self.op(0x94);
    }
    pub fn f32_div(&mut self) {
        self.op(0x95);
    }

    // f64 arithmetic
    pub fn f64_abs(&mut self) {
        self.op(0x99);
    }
    pub fn f64_neg(&mut self) {
        self.op(0x9a);
    }
    pub fn f64_add(&mut self) {
        self.op(0xa0);
    }
    pub fn f64_sub(&mut self) {
        self.op(0xa1);
    }
    pub fn f64_mul(&mut self) {
        self.op(0xa2);
    }
    pub fn f64_div(&mut self) {
        self.op(0xa3);
    }

    // Conversions
    pub fn i32_wrap_i64(&mut self) {
        self.op(0xa7);
    }
    pub fn i64_extend_i32_s(&mut self) {
        self.op(0xac);
    }
    pub fn i64_extend_i32_u(&mut self) {
        self.op(0xad);
    }
    pub fn i64_trunc_f64_s(&mut self) {
        self.op(0xb0);
    }
    pub fn i64_trunc_f64_u(&mut self) {
        self.op(0xb1);
    }
    pub fn f32_convert_i64_s(&mut self) {
        self.op(0xb4);
    }
    pub fn f32_convert_i64_u(&mut self) {
        self.op(0xb5);
    }
    pub fn f32_demote_f64(&mut self) {
        self.op(0xb6);
    }
    pub fn f64_convert_i64_s(&mut self) {
        self.op(0xb9);
    }
    pub fn f64_convert_i64_u(&mut self) {
        self.op(0xba);
    }
    pub fn f64_promote_f32(&mut self) {
        self.op(0xbb);
    }
    pub fn i64_reinterpret_f64(&mut self) {
        self.op(0xbd);
    }
    pub fn f64_reinterpret_i64(&mut self) {
        self.op(0xbf);
    }
}

pub struct GlobalDef {
    pub ty: ValType,
    pub mutable: bool,
    pub init_i32: i32,
}

pub struct ExportDef {
    pub name: String,
    pub kind: u8,
    pub index: u32,
}

pub struct WasmModuleBuilder {
    types: Vec<FuncType>,
    type_index: HashMap<FuncType, u32>,
    funcs: Vec<(u32, Option<Vec<u8>>)>,
    has_table: bool,
    table_funcs: Vec<u32>,
    memory: (u32, u32),
    globals: Vec<GlobalDef>,
    exports: Vec<ExportDef>,
}

impl WasmModuleBuilder {
    pub fn new(initial_pages: u32, max_pages: u32) -> Self {
        Self {
            types: Vec::new(),
            type_index: HashMap::new(),
            funcs: Vec::new(),
            has_table: false,
            table_funcs: Vec::new(),
            memory: (initial_pages, max_pages),
            globals: Vec::new(),
            exports: Vec::new(),
        }
    }

    pub fn require_table(&mut self) {
        self.has_table = true;
    }

    pub fn intern_type(&mut self, ft: FuncType) -> u32 {
        if let Some(&idx) = self.type_index.get(&ft) {
            return idx;
        }
        let idx = self.types.len() as u32;
        self.type_index.insert(ft.clone(), idx);
        self.types.push(ft);
        idx
    }

    pub fn reserve_func(&mut self, type_idx: u32) -> u32 {
        let idx = self.funcs.len() as u32;
        self.funcs.push((type_idx, None));
        idx
    }

    pub fn define_func_body(&mut self, func_idx: u32, body: Vec<u8>) {
        self.funcs[func_idx as usize].1 = Some(body);
    }

    pub fn add_table_entry(&mut self, func_idx: u32) -> u32 {
        // Reserve slot 0 as null so valid routine table indices start at 1.
        let table_idx = (self.table_funcs.len() as u32) + 1;
        self.table_funcs.push(func_idx);
        table_idx
    }

    pub fn add_global_i32(&mut self, mutable: bool, init_i32: i32) -> u32 {
        let idx = self.globals.len() as u32;
        self.globals.push(GlobalDef {
            ty: ValType::I32,
            mutable,
            init_i32,
        });
        idx
    }

    pub fn add_func_export(&mut self, name: impl Into<String>, func_idx: u32) {
        self.exports.push(ExportDef {
            name: name.into(),
            kind: 0x00,
            index: func_idx,
        });
    }

    /// The types, the functions with their bodies, and the routine table.
    #[allow(clippy::type_complexity)]
    pub fn into_parts(self) -> (Vec<FuncType>, Vec<(u32, Option<Vec<u8>>)>, Vec<u32>) {
        (self.types, self.funcs, self.table_funcs)
    }

    pub fn encode(self) -> Vec<u8> {
        let mut out = WASM_MAGIC_HEADER.to_vec();

        // Section 1: Type
        let mut sec = Vec::new();
        uleb128_u32(self.types.len() as u32, &mut sec);
        for ft in &self.types {
            sec.push(0x60);
            uleb128_u32(ft.params.len() as u32, &mut sec);
            for &p in &ft.params {
                sec.push(p as u8);
            }
            uleb128_u32(ft.results.len() as u32, &mut sec);
            for &r in &ft.results {
                sec.push(r as u8);
            }
        }
        write_section(&mut out, 1, &sec);

        // Section 3: Function
        sec.clear();
        uleb128_u32(self.funcs.len() as u32, &mut sec);
        for &(type_idx, _) in &self.funcs {
            uleb128_u32(type_idx, &mut sec);
        }
        write_section(&mut out, 3, &sec);

        // Section 4: Table (when any indirect call or routine table entry is present)
        if self.has_table || !self.table_funcs.is_empty() {
            let table_size = (self.table_funcs.len() as u32) + 1;
            sec.clear();
            uleb128_u32(1, &mut sec);
            sec.push(0x70);
            sec.push(0x01);
            uleb128_u32(table_size, &mut sec);
            uleb128_u32(table_size, &mut sec);
            write_section(&mut out, 4, &sec);
        }

        // Section 5: Memory (1 private unshared memory with min and max)
        sec.clear();
        uleb128_u32(1, &mut sec);
        sec.push(0x01);
        uleb128_u32(self.memory.0, &mut sec);
        uleb128_u32(self.memory.1, &mut sec);
        write_section(&mut out, 5, &sec);

        // Section 6: Global
        if !self.globals.is_empty() {
            sec.clear();
            uleb128_u32(self.globals.len() as u32, &mut sec);
            for g in &self.globals {
                sec.push(g.ty as u8);
                sec.push(u8::from(g.mutable));
                sec.push(0x41);
                sleb128_i32(g.init_i32, &mut sec);
                sec.push(0x0b);
            }
            write_section(&mut out, 6, &sec);
        }

        // Section 7: Export
        sec.clear();
        uleb128_u32(self.exports.len() as u32, &mut sec);
        for e in &self.exports {
            uleb128_u32(e.name.len() as u32, &mut sec);
            sec.extend_from_slice(e.name.as_bytes());
            sec.push(e.kind);
            uleb128_u32(e.index, &mut sec);
        }
        write_section(&mut out, 7, &sec);

        // Section 9: Element (populates table slots 1..=N)
        if !self.table_funcs.is_empty() {
            sec.clear();
            uleb128_u32(1, &mut sec);
            uleb128_u32(0, &mut sec);
            sec.push(0x41);
            sleb128_i32(1, &mut sec);
            sec.push(0x0b);
            uleb128_u32(self.table_funcs.len() as u32, &mut sec);
            for &fidx in &self.table_funcs {
                uleb128_u32(fidx, &mut sec);
            }
            write_section(&mut out, 9, &sec);
        }

        // Section 10: Code
        sec.clear();
        uleb128_u32(self.funcs.len() as u32, &mut sec);
        for (_, body_opt) in self.funcs {
            let body = body_opt.unwrap_or_else(|| vec![0, 0x00, 0x0b]);
            uleb128_u32(body.len() as u32, &mut sec);
            sec.extend_from_slice(&body);
        }
        write_section(&mut out, 10, &sec);

        out
    }
}

fn write_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    uleb128_u32(payload.len() as u32, out);
    out.extend_from_slice(payload);
}
