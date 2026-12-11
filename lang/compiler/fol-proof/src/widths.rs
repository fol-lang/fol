//! The proof model of every integer width: a `big` value with its range as
//! hypotheses, `K.mk (val : Int) (lo : LO <= val) (hi : val <= HI)`, as `int`
//! is `Int64`. Each width's kernel type, checked arithmetic, order, and
//! `ord`/`eq` instances are one template instantiated at the width's bounds,
//! the bounds the typechecker stores constants at (`IntWidth::constant_bounds`,
//! which measures `arch` and `uarch` at the 64 bits of every certified target).

use fol_types::IntWidth;

/// One integer width as the prover models it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Width {
    pub int: IntWidth,
    /// The FOL namespace head of the width's prelude names: `int`, `i8`, `u64`.
    pub fol: &'static str,
    /// The kernel type: `Int64`, `Int8`, `UInt64`.
    pub kernel: &'static str,
    pub lo: i128,
    pub hi: u128,
    pub bits: u16,
}

impl Width {
    pub fn signed(&self) -> bool {
        self.int.is_signed()
    }

    pub fn contains(&self, v: i128) -> bool {
        v >= self.lo && (v < 0 || (v as u128) <= self.hi)
    }

    /// `name` under the width's kernel namespace: `Int8.chk`.
    pub fn name(&self, member: &str) -> String {
        format!("{}.{member}", self.kernel)
    }
}

const fn kernel_name(w: IntWidth) -> &'static str {
    match w {
        IntWidth::I8 => "Int8",
        IntWidth::I16 => "Int16",
        IntWidth::I32 => "Int32",
        IntWidth::I64 => "Int64",
        IntWidth::I128 => "Int128",
        IntWidth::Arch => "ISize",
        IntWidth::U8 => "UInt8",
        IntWidth::U16 => "UInt16",
        IntWidth::U32 => "UInt32",
        IntWidth::U64 => "UInt64",
        IntWidth::U128 => "UInt128",
        IntWidth::UArch => "USize",
    }
}

/// The model of `w` at `pointer_width` bits.
pub fn width_for(w: IntWidth, pointer_width: u16) -> Width {
    let (lowest, highest) = w.constant_bounds_for(pointer_width);
    let lo = match lowest {
        0 => 0,
        m => -((m - 1) as i128) - 1,
    };
    let bits = match w {
        IntWidth::I8 | IntWidth::U8 => 8,
        IntWidth::I16 | IntWidth::U16 => 16,
        IntWidth::I32 | IntWidth::U32 => 32,
        IntWidth::I64 | IntWidth::U64 => 64,
        IntWidth::I128 | IntWidth::U128 => 128,
        IntWidth::Arch | IntWidth::UArch => pointer_width,
    };
    Width {
        int: w,
        fol: w.fol_spelling(),
        kernel: kernel_name(w),
        lo,
        hi: highest,
        bits,
    }
}

/// The model of `w` at the default 64-bit pointer width.
pub fn width(w: IntWidth) -> Width {
    width_for(w, IntWidth::DEFAULT_POINTER_WIDTH)
}

/// Every width at `pointer_width` bits, in `IntWidth::ALL` order.
pub fn all_for(pointer_width: u16) -> Vec<Width> {
    IntWidth::ALL
        .iter()
        .map(|&w| width_for(w, pointer_width))
        .collect()
}

/// Every width, in `IntWidth::ALL` order.
pub fn all() -> Vec<Width> {
    all_for(IntWidth::DEFAULT_POINTER_WIDTH)
}

/// The width whose kernel type is `kernel` at `pointer_width` bits.
pub fn by_kernel_for(kernel: &str, pointer_width: u16) -> Option<Width> {
    all_for(pointer_width)
        .into_iter()
        .find(|w| w.kernel == kernel)
}

/// The width whose kernel type is `kernel`.
pub fn by_kernel(kernel: &str) -> Option<Width> {
    by_kernel_for(kernel, IntWidth::DEFAULT_POINTER_WIDTH)
}

/// The width whose FOL spelling is `fol` at `pointer_width` bits.
pub fn by_fol_for(fol: &str, pointer_width: u16) -> Option<Width> {
    all_for(pointer_width).into_iter().find(|w| w.fol == fol)
}

/// The width whose FOL spelling is `fol`.
pub fn by_fol(fol: &str) -> Option<Width> {
    by_fol_for(fol, IntWidth::DEFAULT_POINTER_WIDTH)
}

/// `Int` literal syntax for the raw prelude reader.
fn raw_int(v: i128) -> String {
    if v < 0 {
        format!("(Int.neg (Int.ofNat {}))", v.unsigned_abs())
    } else {
        format!("(Int.ofNat {v})")
    }
}

/// The template text with the width's names and bounds substituted.
pub fn instantiate(template: &str, w: &Width) -> String {
    let lo = raw_int(w.lo);
    let hi = format!("(Int.ofNat {})", w.hi);
    let modulus = if w.bits == 128 {
        "340282366920938463463374607431768211456".to_string()
    } else {
        (1u128 << w.bits).to_string()
    };
    let half = (1u128 << (w.bits - 1)).to_string();
    let max_u = if w.bits == 128 {
        u128::MAX.to_string()
    } else {
        ((1u128 << w.bits) - 1).to_string()
    };
    let mut text = template
        .replace("@K@", w.kernel)
        .replace("@F@", w.fol)
        .replace("@LO@", &lo)
        .replace("@HI@", &hi)
        .replace("@BITS@", &w.bits.to_string())
        .replace("@MOD@", &modulus)
        .replace("@HALF@", &half)
        .replace("@MAXU@", &max_u);
    if !w.signed() {
        text = strip_signed(&text);
    } else {
        text = strip_unsigned(&text);
    }
    text
}

/// Removes the `; unsigned` ... `; end unsigned` sections of a template.
fn strip_unsigned(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    for line in text.lines() {
        match line.trim() {
            "; unsigned" => skipping = true,
            "; end unsigned" => skipping = false,
            _ if !skipping => {
                out.push_str(line);
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}

/// Removes the `; signed` ... `; end signed` sections of a template.
fn strip_signed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    for line in text.lines() {
        match line.trim() {
            "; signed" => skipping = true,
            "; end signed" => skipping = false,
            _ if !skipping => {
                out.push_str(line);
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}
