//! The binary form of WebAssembly modules.

use super::graph::Space;

/// An operation that WebAssembly does not have: gives the address of a place.
pub const PLACE: u8 = 0xf1;
pub const FUNCTION: u8 = 0xf2;

/// The type of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    I32,
    I64,
    F32,
    F64,
    V128,
}

impl Type {
    pub fn code(self) -> u8 {
        match self {
            Self::I32 => 0x7f,
            Self::I64 => 0x7e,
            Self::F32 => 0x7d,
            Self::F64 => 0x7c,
            Self::V128 => 0x7b,
        }
    }
}

/// The parameters and results of a function.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Signature {
    pub params: Vec<Type>,
    pub results: Vec<Type>,
}

/// An instruction without immediate operands. Those behind a prefix byte carry it
/// above their number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Op(pub u16);

const VECTOR: u16 = 0x1000;
const NUMERIC: u16 = 0x2000;

macro_rules! ops {
    ($($name:ident = $code:expr;)*) => {
        #[allow(dead_code)]
        impl Op {
            $(pub const $name: Op = Op($code);)*
        }
    };
}

ops! {
    EQZ32 = 0x45; EQ32 = 0x46; NE32 = 0x47; LT_S32 = 0x48; LT_U32 = 0x49;
    GT_S32 = 0x4a; GT_U32 = 0x4b; LE_S32 = 0x4c; LE_U32 = 0x4d; GE_S32 = 0x4e;
    GE_U32 = 0x4f; EQZ64 = 0x50; EQ64 = 0x51; NE64 = 0x52; LT_S64 = 0x53;
    LT_U64 = 0x54; GT_S64 = 0x55; GT_U64 = 0x56; LE_S64 = 0x57; LE_U64 = 0x58;
    GE_S64 = 0x59; GE_U64 = 0x5a;
    F32_EQ = 0x5b; F32_NE = 0x5c; F32_LT = 0x5d; F32_GT = 0x5e; F32_LE = 0x5f;
    F32_GE = 0x60; F64_EQ = 0x61; F64_NE = 0x62; F64_LT = 0x63; F64_GT = 0x64;
    F64_LE = 0x65; F64_GE = 0x66;
    CLZ32 = 0x67; CTZ32 = 0x68; POPCNT32 = 0x69; ADD32 = 0x6a; SUB32 = 0x6b;
    MUL32 = 0x6c; DIV_S32 = 0x6d; DIV_U32 = 0x6e; REM_S32 = 0x6f; REM_U32 = 0x70;
    AND32 = 0x71; OR32 = 0x72; XOR32 = 0x73; SHL32 = 0x74; SHR_S32 = 0x75;
    SHR_U32 = 0x76; ROTL32 = 0x77; ROTR32 = 0x78;
    CLZ64 = 0x79; CTZ64 = 0x7a; POPCNT64 = 0x7b; ADD64 = 0x7c; SUB64 = 0x7d;
    MUL64 = 0x7e; DIV_S64 = 0x7f; DIV_U64 = 0x80; REM_S64 = 0x81; REM_U64 = 0x82;
    AND64 = 0x83; OR64 = 0x84; XOR64 = 0x85; SHL64 = 0x86; SHR_S64 = 0x87;
    SHR_U64 = 0x88; ROTL64 = 0x89; ROTR64 = 0x8a;
    F32_ABS = 0x8b; F32_NEG = 0x8c; F32_SQRT = 0x91; F32_ADD = 0x92;
    F32_SUB = 0x93; F32_MUL = 0x94; F32_DIV = 0x95;
    F64_ABS = 0x99; F64_NEG = 0x9a; F64_SQRT = 0x9f; F64_ADD = 0xa0;
    F64_SUB = 0xa1; F64_MUL = 0xa2; F64_DIV = 0xa3;
    WRAP = 0xa7; EXTEND_S = 0xac; EXTEND_U = 0xad;
    F32_FROM_S32 = 0xb2; F32_FROM_S64 = 0xb4; F32_DEMOTE = 0xb6;
    F64_FROM_S32 = 0xb7; F64_FROM_S64 = 0xb9; F64_PROMOTE = 0xbb;
    BITS32 = 0xbc; BITS64 = 0xbd; F32_BITS = 0xbe; F64_BITS = 0xbf;
    EXTEND8_32 = 0xc0; EXTEND16_32 = 0xc1;
    TRUNC_F32_32 = NUMERIC; TRUNC_F64_32 = NUMERIC | 2;
    TRUNC_F32_64 = NUMERIC | 4; TRUNC_F64_64 = NUMERIC | 6;
    I8X16_EQ = VECTOR | 35; I8X16_GT_S = VECTOR | 39; I32X4_EQ = VECTOR | 55;
    V_AND = VECTOR | 78; V_ANDNOT = VECTOR | 79; V_OR = VECTOR | 80;
    V_XOR = VECTOR | 81; I8X16_BITMASK = VECTOR | 100;
    I8X16_NARROW_U = VECTOR | 102; I8X16_ADD = VECTOR | 110;
    I16X8_SHL = VECTOR | 139; I16X8_SHR_U = VECTOR | 141; I16X8_ADD = VECTOR | 142;
    I16X8_SUB = VECTOR | 145; I16X8_MUL = VECTOR | 149; I32X4_ADD = VECTOR | 174;
    F64X2_SQRT = VECTOR | 239; F64X2_ADD = VECTOR | 240; F64X2_SUB = VECTOR | 241;
    F64X2_MUL = VECTOR | 242; F64X2_DIV = VECTOR | 243;
    F32X4_NE = VECTOR | 66; F32X4_LT = VECTOR | 67; F32X4_LE = VECTOR | 69;
    F64X2_NE = VECTOR | 72; F64X2_LT = VECTOR | 73; F64X2_LE = VECTOR | 75;
    I8X16_SUB = VECTOR | 113; I8X16_MIN_U = VECTOR | 119; I8X16_MAX_U = VECTOR | 121;
    I32X4_SHR_S = VECTOR | 172; I32X4_SUB = VECTOR | 177; I64X2_SHR_U = VECTOR | 205;
    I64X2_ADD = VECTOR | 206; I64X2_SUB = VECTOR | 209; F32X4_ADD = VECTOR | 228;
    F32X4_SUB = VECTOR | 229; F32X4_MUL = VECTOR | 230;
    SWIZZLE = VECTOR | 14; F64X2_SPLAT = VECTOR | 20; F32X4_SPLAT = VECTOR | 19;
}

impl Op {
    pub fn is_vector(self) -> bool {
        self.0 & VECTOR != 0
    }

    pub fn result(self) -> Type {
        use Type::*;
        match self.0 {
            0x45..=0x78 | 0xa7..=0xab | 0xbc | 0xc0 | 0xc1 => I32,
            0x79..=0x8a | 0xac..=0xb1 | 0xbd | 0xc2..=0xc4 => I64,
            0x8b..=0x98 | 0xb2..=0xb6 | 0xbe => F32,
            0x99..=0xa6 | 0xb7..=0xbb | 0xbf => F64,
            0x2000..=0x2003 => I32,
            0x2004..=0x2007 => I64,
            _ if self == Self::I8X16_BITMASK => I32,
            _ => V128,
        }
    }

    /// The type of its operands, but for the amount of a vector shift.
    pub fn operand(self) -> Type {
        use Type::*;
        match self.0 {
            0x45..=0x4f | 0x67..=0x78 | 0xac | 0xad | 0xc0 | 0xc1 => I32,
            0xb2 | 0xb3 | 0xb7 | 0xb8 | 0xbe => I32,
            0x50..=0x5a | 0x79..=0x8a | 0xa7 | 0xc2..=0xc4 => I64,
            0xb4 | 0xb5 | 0xb9 | 0xba | 0xbf => I64,
            0x5b..=0x60 | 0x8b..=0x98 | 0xbb | 0xbc | 0x2000 | 0x2001 | 0x2004 | 0x2005 => F32,
            0x61..=0x66 | 0x99..=0xa6 | 0xb6 | 0xbd | 0x2002 | 0x2003 | 0x2006 | 0x2007 => F64,
            _ if self == Self::F64X2_SPLAT => F64,
            _ if self == Self::F32X4_SPLAT => F32,
            _ => V128,
        }
    }

    pub fn write(self, out: &mut Vec<u8>) {
        match self.0 {
            code if code & VECTOR != 0 => {
                out.push(0xfd);
                unsigned(u64::from(code & 0xfff), out);
            }
            code if code & NUMERIC != 0 => {
                out.push(0xfc);
                unsigned(u64::from(code & 0xfff), out);
            }
            code => out.push(code as u8),
        }
    }
}

/// How a load or a store moves its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// The lowest bytes of a whole number, which a load clears above them.
    Int(u8),
    F32,
    F64,
    V128,
}

pub fn unsigned(mut value: u64, out: &mut Vec<u8>) {
    while value > 0x7f {
        out.push(value as u8 & 0x7f | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub fn signed(mut value: i64, out: &mut Vec<u8>) {
    loop {
        let byte = value as u8 & 0x7f;
        value >>= 7;
        if (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0) {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn text(name: &str, out: &mut Vec<u8>) {
    unsigned(name.len() as u64, out);
    out.extend(name.as_bytes());
}

/// The instructions of a function.
#[derive(Default)]
pub struct Code(pub Vec<u8>);

impl Code {
    fn indexed(&mut self, code: u8, index: u32) {
        self.0.push(code);
        unsigned(u64::from(index), &mut self.0);
    }

    pub fn op(&mut self, op: Op) {
        op.write(&mut self.0);
    }

    pub fn get(&mut self, local: u32) {
        self.indexed(0x20, local);
    }

    pub fn set(&mut self, local: u32) {
        self.indexed(0x21, local);
    }

    pub fn tee(&mut self, local: u32) {
        self.indexed(0x22, local);
    }

    pub fn int(&mut self, ty: Type, value: i64) {
        if ty == Type::I32 {
            self.0.push(0x41);
            signed(i64::from(value as i32), &mut self.0);
        } else {
            self.0.push(0x42);
            signed(value, &mut self.0);
        }
    }

    /// The address of a place, for code that becomes that of a processor.
    pub fn address_of(&mut self, space: Space, offset: i64) {
        self.0.extend([PLACE, space as u8]);
        signed(offset, &mut self.0);
    }

    /// The address of a function, for the same.
    pub fn function(&mut self, function: u32) {
        self.indexed(FUNCTION, function);
    }

    pub fn vector(&mut self, value: u128) {
        self.0.extend([0xfd, 12]);
        self.0.extend(value.to_le_bytes());
    }

    pub fn shuffle(&mut self, lanes: [u8; 16]) {
        self.0.extend([0xfd, 13]);
        self.0.extend(lanes);
    }

    /// An instruction on one lane of a vector.
    pub fn lane(&mut self, code: u8, lane: u8) {
        self.0.extend([0xfd, code, lane]);
    }

    pub fn select(&mut self) {
        self.0.push(0x1b);
    }

    pub fn discard(&mut self) {
        self.0.push(0x1a);
    }

    fn place(&mut self, offset: u64) {
        self.0.push(0);
        unsigned(offset, &mut self.0);
    }

    /// Loads into a value of a type.
    pub fn load(&mut self, access: Access, ty: Type, offset: u64) {
        match (access, ty) {
            (Access::Int(1), Type::I32) => self.0.push(0x2d),
            (Access::Int(2), Type::I32) => self.0.push(0x2f),
            (Access::Int(_), Type::I32) => self.0.push(0x28),
            (Access::Int(1), _) => self.0.push(0x31),
            (Access::Int(2), _) => self.0.push(0x33),
            (Access::Int(4), _) => self.0.push(0x35),
            (Access::Int(_), _) => self.0.push(0x29),
            (Access::F32, _) => self.0.push(0x2a),
            (Access::F64, _) => self.0.push(0x2b),
            (Access::V128, _) => self.0.extend([0xfd, 0]),
        }
        self.place(offset);
    }

    pub fn store(&mut self, access: Access, ty: Type, offset: u64) {
        match (access, ty) {
            (Access::Int(1), Type::I32) => self.0.push(0x3a),
            (Access::Int(2), Type::I32) => self.0.push(0x3b),
            (Access::Int(_), Type::I32) => self.0.push(0x36),
            (Access::Int(1), _) => self.0.push(0x3c),
            (Access::Int(2), _) => self.0.push(0x3d),
            (Access::Int(4), _) => self.0.push(0x3e),
            (Access::Int(_), _) => self.0.push(0x37),
            (Access::F32, _) => self.0.push(0x38),
            (Access::F64, _) => self.0.push(0x39),
            (Access::V128, _) => self.0.extend([0xfd, 11]),
        }
        self.place(offset);
    }

    pub fn memory_copy(&mut self) {
        self.0.extend([0xfc, 10, 0, 0]);
    }

    pub fn memory_fill(&mut self) {
        self.0.extend([0xfc, 11, 0]);
    }

    pub fn memory_size(&mut self) {
        self.0.extend([0x3f, 0]);
    }

    pub fn memory_grow(&mut self) {
        self.0.extend([0x40, 0]);
    }

    pub fn call(&mut self, function: u32) {
        self.indexed(0x10, function);
    }

    pub fn call_indirect(&mut self, signature: u32) {
        self.indexed(0x11, signature);
        self.0.push(0);
    }

    pub fn unreachable(&mut self) {
        self.0.push(0);
    }

    pub fn block(&mut self) {
        self.0.extend([2, 0x40]);
    }

    pub fn loop_(&mut self) {
        self.0.extend([3, 0x40]);
    }

    pub fn if_(&mut self) {
        self.0.extend([4, 0x40]);
    }

    pub fn else_(&mut self) {
        self.0.push(5);
    }

    pub fn end(&mut self) {
        self.0.push(0x0b);
    }

    pub fn br(&mut self, depth: usize) {
        self.indexed(0x0c, depth as u32);
    }

    pub fn br_if(&mut self, depth: usize) {
        self.indexed(0x0d, depth as u32);
    }

    /// Goes to the target that a number selects, or to the last one.
    pub fn br_table(&mut self, depths: &[usize]) {
        self.0.push(0x0e);
        unsigned(depths.len() as u64 - 1, &mut self.0);
        for &depth in depths {
            unsigned(depth as u64, &mut self.0);
        }
    }

    pub fn return_(&mut self) {
        self.0.push(0x0f);
    }

    pub fn throw(&mut self) {
        self.0.extend([0x08, 0]);
    }

    /// Runs what follows, and leaves the enclosing block at what it throws.
    pub fn try_table(&mut self) {
        self.0.extend([0x1f, 0x40, 1, 0, 0, 0]);
    }
}

/// The code of a function with its locals after the parameters.
#[derive(Default)]
pub struct Body {
    pub locals: Vec<Type>,
    pub code: Code,
    /// Where the used part of its frame starts and ends.
    pub frame: std::ops::Range<i64>,
}

/// A function that the host provides.
pub struct Import {
    pub module: String,
    pub name: String,
    pub signature: Signature,
}

/// What a module exports.
pub enum Export {
    Function(u32),
    Memory,
    Table,
}

/// The parts of a module.
pub struct Module {
    pub is_wide: bool,
    pub imports: Vec<Import>,
    pub functions: Vec<(Signature, Body)>,
    /// Their names, for whoever reads a trace of calls.
    pub names: Vec<String>,
    /// The signatures that calls through the table name first.
    pub signatures: Vec<Signature>,
    pub exports: Vec<(String, Export)>,
    /// Functions whose addresses are taken, from the first address on.
    pub table: Vec<u32>,
    pub first_address: u32,
    pub throws: bool,
    pub pages: (u64, u64),
    pub data: Vec<(u64, Vec<u8>)>,
    /// Where the data that never changes ends, and where all of it does.
    pub ends: (u64, u64),
}

fn section(id: u8, content: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    unsigned(content.len() as u64, out);
    out.extend(content);
}

fn list<T>(items: &[T], out: &mut Vec<u8>, mut write: impl FnMut(&T, &mut Vec<u8>)) {
    unsigned(items.len() as u64, out);
    for item in items {
        write(item, out);
    }
}

impl Module {
    pub fn write(&self) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        let mut types = self.signatures.clone();
        let mut numbers: fol_types::tables::HashMap<Signature, u32> = types
            .iter()
            .enumerate()
            .map(|(number, signature)| (signature.clone(), number as u32))
            .collect();
        let mut number_of = |signature: &Signature| {
            *numbers.entry(signature.clone()).or_insert_with(|| {
                types.push(signature.clone());
                types.len() as u32 - 1
            })
        };
        let imported: Vec<u32> = self
            .imports
            .iter()
            .map(|import| number_of(&import.signature))
            .collect();
        let defined: Vec<u32> = self
            .functions
            .iter()
            .map(|(signature, _)| number_of(signature))
            .collect();
        let tag = self.throws.then(|| number_of(&Signature::default()));

        let mut part = Vec::new();
        list(&types, &mut part, |signature, out| {
            out.push(0x60);
            for side in [&signature.params, &signature.results] {
                list(side, out, |ty, out| out.push(ty.code()));
            }
        });
        section(1, &part, &mut out);
        if !self.imports.is_empty() {
            part.clear();
            let imports: Vec<_> = self.imports.iter().zip(imported).collect();
            list(&imports, &mut part, |(import, ty), out| {
                text(&import.module, out);
                text(&import.name, out);
                out.push(0);
                unsigned(u64::from(*ty), out);
            });
            section(2, &part, &mut out);
        }
        part.clear();
        list(&defined, &mut part, |ty, out| unsigned(u64::from(*ty), out));
        section(3, &part, &mut out);

        let slots = u64::from(self.first_address) + self.table.len() as u64;
        part.clear();
        part.extend([1, 0x70, 1]);
        unsigned(slots, &mut part);
        unsigned(slots, &mut part);
        section(4, &part, &mut out);

        part.clear();
        part.extend([1, if self.is_wide { 5 } else { 1 }]);
        unsigned(self.pages.0, &mut part);
        unsigned(self.pages.1, &mut part);
        section(5, &part, &mut out);
        if let Some(tag) = tag {
            part.clear();
            part.extend([1, 0]);
            unsigned(u64::from(tag), &mut part);
            section(13, &part, &mut out);
        }

        part.clear();
        list(&self.exports, &mut part, |(name, export), out| {
            text(name, out);
            let (kind, index) = match export {
                Export::Function(index) => (0, *index),
                Export::Table => (1, 0),
                Export::Memory => (2, 0),
            };
            out.push(kind);
            unsigned(u64::from(index), out);
        });
        section(7, &part, &mut out);
        if !self.table.is_empty() {
            part.clear();
            part.extend([1, 0, 0x41]);
            signed(i64::from(self.first_address), &mut part);
            part.push(0x0b);
            list(&self.table, &mut part, |index, out| {
                unsigned(u64::from(*index), out);
            });
            section(9, &part, &mut out);
        }

        part.clear();
        let mut one = Vec::new();
        list(&self.functions, &mut part, |(_, body), out| {
            one.clear();
            let mut runs: Vec<(u64, Type)> = Vec::new();
            for &ty in &body.locals {
                match runs.last_mut() {
                    Some((count, last)) if *last == ty => *count += 1,
                    _ => runs.push((1, ty)),
                }
            }
            list(&runs, &mut one, |(count, ty), out| {
                unsigned(*count, out);
                out.push(ty.code());
            });
            unsigned((one.len() + body.code.0.len() + 1) as u64, out);
            out.extend(&one);
            out.extend(&body.code.0);
            out.push(0x0b);
        });
        section(10, &part, &mut out);

        part.clear();
        list(&self.data, &mut part, |(at, bytes), out| {
            out.push(0);
            out.push(if self.is_wide { 0x42 } else { 0x41 });
            signed(*at as i64, out);
            out.push(0x0b);
            unsigned(bytes.len() as u64, out);
            out.extend(bytes);
        });
        section(11, &part, &mut out);

        if !self.names.is_empty() {
            part.clear();
            text("name", &mut part);
            let mut names = Vec::new();
            let first = self.imports.len();
            let numbered: Vec<_> = self.names.iter().enumerate().collect();
            list(&numbered, &mut names, |(number, name), out| {
                unsigned((first + number) as u64, out);
                text(name, out);
            });
            section(1, &names, &mut part);
            section(0, &part, &mut out);
        }
        out
    }
}
