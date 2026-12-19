//! Runtime-owned builtin and intrinsic hook support.

use crate::{
    containers::FolArray,
    memo::{FolMap, FolSeq, FolSet, FolStr, FolVec},
    value::FolInt,
};

pub trait FolLength {
    fn fol_length(&self) -> FolInt;
}

#[inline(always)]
pub fn len<T: FolLength + ?Sized>(value: &T) -> FolInt {
    value.fol_length()
}

impl FolLength for FolStr {
    #[inline(always)]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

impl<T, const N: usize> FolLength for FolArray<T, N> {
    #[inline(always)]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

impl<T> FolLength for FolVec<T> {
    #[inline(always)]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

impl<T> FolLength for FolSeq<T> {
    #[inline(always)]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

impl<T: Ord> FolLength for FolSet<T> {
    #[inline]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

impl<K: Ord, V> FolLength for FolMap<K, V> {
    #[inline]
    fn fol_length(&self) -> FolInt {
        self.len() as FolInt
    }
}

#[inline]
pub fn pow(base: FolInt, exponent: FolInt) -> FolInt {
    if exponent < 0 {
        panic!("fol runtime fault: negative integer exponent: {exponent}");
    }
    if exponent == 0 {
        return 1;
    }
    if let Ok(exp) = u32::try_from(exponent) {
        return base
            .checked_pow(exp)
            .unwrap_or_else(|| panic!("fol runtime fault: integer exponentiation overflowed"));
    }
    match base {
        0 => 0,
        1 => 1,
        -1 => {
            if exponent & 1 == 0 {
                1
            } else {
                -1
            }
        }
        _ => panic!("fol runtime fault: integer exponentiation overflowed"),
    }
}

#[inline]
pub fn pow_float(base: f64, exponent: f64) -> f64 {
    base.powf(exponent)
}

#[inline(always)]
pub fn int_to_flt(value: FolInt) -> crate::value::FolFloat {
    value as crate::value::FolFloat
}

#[inline(always)]
pub fn flt_to_int(value: crate::value::FolFloat) -> FolInt {
    value.trunc() as FolInt
}

#[inline]
pub fn flt_floor(value: crate::value::FolFloat) -> FolInt {
    value.floor() as FolInt
}

#[inline]
pub fn flt_ceil(value: crate::value::FolFloat) -> FolInt {
    value.ceil() as FolInt
}

#[inline]
pub fn flt_floor_f(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.floor()
}

#[inline]
pub fn flt_ceil_f(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.ceil()
}

#[inline]
pub fn flt_trunc_f(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.trunc()
}

#[inline]
pub fn flt_round(value: crate::value::FolFloat) -> FolInt {
    value.round() as FolInt
}

#[inline]
pub fn chr_to_int(value: crate::value::FolChar) -> FolInt {
    value as u32 as FolInt
}

#[cold]
#[inline(never)]
fn invalid_code_point(value: FolInt) -> ! {
    panic!("fol runtime fault: {value} is not a Unicode code point")
}

#[cold]
#[inline(never)]
fn abs_overflow_fault() -> ! {
    panic!("fol runtime fault: absolute value overflowed")
}

#[cold]
#[inline(never)]
fn add_overflow_fault() -> ! {
    panic!("fol runtime fault: integer addition overflowed")
}

#[cold]
#[inline(never)]
fn sub_overflow_fault() -> ! {
    panic!("fol runtime fault: integer subtraction overflowed")
}

/// Converts an integer Unicode scalar value to a `chr`, faulting if invalid.
#[inline]
pub fn int_to_chr(value: FolInt) -> crate::value::FolChar {
    u32::try_from(value)
        .ok()
        .and_then(char::from_u32)
        .unwrap_or_else(|| invalid_code_point(value))
}

const ASCII_BYTES: &str = "\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\
\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1a\x1b\x1c\x1d\x1e\x1f\
\x20!\"#$%&'()*+,-./0123456789:;<=>?\
@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_\
`abcdefghijklmnopqrstuvwxyz{|}~\x7f";

const _: () = assert!(ASCII_BYTES.len() == 128);

#[inline]
pub(crate) fn ascii_byte_str(byte: u8) -> FolStr {
    let idx = byte as usize;
    FolStr::from_static(&ASCII_BYTES[idx..idx + 1])
}

#[inline]
pub fn chr_to_str(value: crate::value::FolChar) -> FolStr {
    let code = value as u32;
    if code < 128 {
        return ascii_byte_str(code as u8);
    }
    let mut buf = [0u8; 4];
    FolStr::from_slice(value.encode_utf8(&mut buf))
}

#[inline]
pub fn parse_flt(
    text: impl AsRef<str>,
    fallback: crate::value::FolFloat,
) -> crate::value::FolFloat {
    text.as_ref()
        .trim()
        .parse::<crate::value::FolFloat>()
        .unwrap_or(fallback)
}

#[inline]
pub fn parse_flt_strict(text: impl AsRef<str>) -> crate::value::FolFloat {
    let raw = text.as_ref();
    if raw.is_empty() || raw.trim() != raw {
        return crate::value::FolFloat::NAN;
    }
    match raw.parse::<crate::value::FolFloat>() {
        Ok(value) if value.is_finite() => value,
        _ => crate::value::FolFloat::NAN,
    }
}

/// Signed integer helpers with explicit checked, wrapping, and saturating semantics.
#[inline]
pub fn min(left: FolInt, right: FolInt) -> FolInt {
    if left < right {
        left
    } else {
        right
    }
}

#[inline]
pub fn max(left: FolInt, right: FolInt) -> FolInt {
    if left > right {
        left
    } else {
        right
    }
}

#[inline]
pub fn abs(value: FolInt) -> FolInt {
    match value.checked_abs() {
        Some(value) => value,
        None => abs_overflow_fault(),
    }
}

#[inline]
pub fn checked_add(left: FolInt, right: FolInt) -> FolInt {
    match left.checked_add(right) {
        Some(value) => value,
        None => add_overflow_fault(),
    }
}

#[inline]
pub fn checked_sub(left: FolInt, right: FolInt) -> FolInt {
    match left.checked_sub(right) {
        Some(value) => value,
        None => sub_overflow_fault(),
    }
}

#[inline(always)]
pub fn wrapping_add(left: FolInt, right: FolInt) -> FolInt {
    left.wrapping_add(right)
}

#[inline(always)]
pub fn wrapping_sub(left: FolInt, right: FolInt) -> FolInt {
    left.wrapping_sub(right)
}

#[inline]
pub fn saturating_add(left: FolInt, right: FolInt) -> FolInt {
    left.saturating_add(right)
}

#[inline]
pub fn saturating_sub(left: FolInt, right: FolInt) -> FolInt {
    left.saturating_sub(right)
}

pub fn asin(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.asin()
}

pub fn acos(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.acos()
}

pub fn atan(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.atan()
}

pub fn log2(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.log2()
}

/// The IEEE-754 bit pattern, and back. Nothing else in the language can observe
/// a float's representation, which is what exact serialization, hashing and
/// bit-level comparison all need.
#[inline]
pub fn flt_bits(value: crate::value::FolFloat) -> FolInt {
    value.to_bits() as FolInt
}

#[inline]
pub fn flt_from_bits(bits: FolInt) -> crate::value::FolFloat {
    crate::value::FolFloat::from_bits(bits as u64)
}

#[inline]
pub fn flt_is_finite(value: crate::value::FolFloat) -> crate::value::FolBool {
    value.is_finite()
}

/// The sign of `sign` applied to the magnitude of `value`. This is the only way
/// to observe the sign of a zero: `-0.0 == 0.0` is true, so a comparison cannot
/// tell them apart.
pub fn flt_copysign(
    value: crate::value::FolFloat,
    sign: crate::value::FolFloat,
) -> crate::value::FolFloat {
    value.copysign(sign)
}

/// Floating remainder. `%` is integer-only, so this is the float counterpart;
/// the result takes the sign of the dividend, like C's `fmod`.
pub fn flt_rem(
    left: crate::value::FolFloat,
    right: crate::value::FolFloat,
) -> crate::value::FolFloat {
    left % right
}

/// Fused multiply-add: computed with ONE rounding instead of two, so it is not
/// the same as `a * b + c` in the last bit. That difference is the point —
/// it is what keeps error from accumulating in dot products and polynomials.
pub fn flt_mul_add(
    value: crate::value::FolFloat,
    multiplier: crate::value::FolFloat,
    addend: crate::value::FolFloat,
) -> crate::value::FolFloat {
    value.mul_add(multiplier, addend)
}

/// The next representable float from `value` toward `target` — one ULP step.
/// Tolerance-based tests need it, and there is no way to express "the smallest
/// possible increment" arithmetically, because it changes with magnitude.
pub fn flt_next_after(
    value: crate::value::FolFloat,
    target: crate::value::FolFloat,
) -> crate::value::FolFloat {
    if value.is_nan() || target.is_nan() {
        return crate::value::FolFloat::NAN;
    }
    if value == target {
        return target;
    }
    if value == 0.0 {
        // Both zeros compare equal, so step off zero explicitly toward the
        // target's sign rather than trying to read the sign of the zero.
        return crate::value::FolFloat::from_bits(1).copysign(target);
    }
    let bits = value.to_bits();
    let stepped = if (target > value) == (value > 0.0) {
        bits + 1
    } else {
        bits - 1
    };
    crate::value::FolFloat::from_bits(stepped)
}

/// The multiplication and division that complete the checked/wrapping/
/// saturating family. `checked_*` faults in EVERY build profile; plain `*`
/// traps in debug and wraps in release, so a program that must not wrap needs a
/// spelling that behaves the same either way.
#[inline]
pub fn checked_mul(left: FolInt, right: FolInt) -> FolInt {
    match left.checked_mul(right) {
        Some(value) => value,
        None => panic!("fol runtime fault: integer multiplication overflowed"),
    }
}

#[inline(always)]
pub fn wrapping_mul(left: FolInt, right: FolInt) -> FolInt {
    left.wrapping_mul(right)
}

#[inline]
pub fn saturating_mul(left: FolInt, right: FolInt) -> FolInt {
    left.saturating_mul(right)
}

/// Division that faults on overflow as well as by zero. `div_int` already
/// faults; this exists so the checked family is complete and callable by name.
pub fn checked_div(left: FolInt, right: FolInt) -> FolInt {
    match left.checked_div(right) {
        Some(value) => value,
        None if right == 0 => panic!("fol runtime fault: division by zero"),
        None => panic!("fol runtime fault: integer division overflowed"),
    }
}

pub use crate::portable_bits::{
    bit_and, bit_not, bit_or, bit_xor, clz, ctz, pop_count, rotl, rotr, shl, shr, ult, ushr,
};

/// Float mathematics. A negative square root faults rather than producing NaN,
/// so a mistake surfaces where it happened instead of propagating silently.
pub fn sqrt(value: crate::value::FolFloat) -> crate::value::FolFloat {
    if value < 0.0 {
        panic!("fol runtime fault: sqrt of a negative number: {value}");
    }
    value.sqrt()
}

pub fn flt_abs(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.abs()
}

pub fn sin(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.sin()
}

pub fn cos(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.cos()
}

pub fn tan(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.tan()
}

pub fn atan2(y: crate::value::FolFloat, x: crate::value::FolFloat) -> crate::value::FolFloat {
    y.atan2(x)
}

pub fn ln(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.ln()
}

pub fn log10(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.log10()
}

pub fn exp(value: crate::value::FolFloat) -> crate::value::FolFloat {
    value.exp()
}

pub fn hypot(x: crate::value::FolFloat, y: crate::value::FolFloat) -> crate::value::FolFloat {
    x.hypot(y)
}

pub fn is_nan(value: crate::value::FolFloat) -> crate::value::FolBool {
    value.is_nan()
}

pub fn is_inf(value: crate::value::FolFloat) -> crate::value::FolBool {
    value.is_infinite()
}

pub use crate::portable_int::{div_int, div_int_unchecked, mod_int, mod_int_unchecked, FolDivide};

pub fn module_name() -> &'static str {
    "builtins"
}

#[cfg(test)]
mod tests {
    use super::{len, FolLength};
    use crate::{
        containers::FolArray,
        memo::{FolMap, FolSeq, FolSet, FolStr, FolVec},
    };
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn runtime_length_trait_covers_current_v1_families() {
        let text = FolStr::from("Ada");
        let array: FolArray<i64, 3> = [1, 2, 3];
        let vector = FolVec::from_items(vec![1, 2]);
        let sequence = FolSeq::from_items(vec![1, 2, 3, 4]);
        let set = FolSet::new(BTreeSet::from([1, 2, 3]));
        let map = FolMap::new(BTreeMap::from([("ada", 1), ("lin", 2)]));

        assert_eq!(text.fol_length(), 3);
        assert_eq!(array.fol_length(), 3);
        assert_eq!(vector.fol_length(), 2);
        assert_eq!(sequence.fol_length(), 4);
        assert_eq!(set.fol_length(), 3);
        assert_eq!(map.fol_length(), 2);
    }

    #[test]
    fn runtime_len_helper_covers_current_v1_supported_families() {
        let text = FolStr::from("Ada");
        let array: FolArray<i64, 3> = [1, 2, 3];
        let vector = FolVec::from_items(vec![1, 2]);
        let sequence = FolSeq::from_items(vec![1, 2, 3, 4]);
        let set = FolSet::from_items(vec![3, 1, 2]);
        let map = FolMap::from_pairs(vec![(FolStr::from("ada"), 1), (FolStr::from("lin"), 2)]);

        assert_eq!(len(&text), 3);
        assert_eq!(len(&array), 3);
        assert_eq!(len(&vector), 2);
        assert_eq!(len(&sequence), 4);
        assert_eq!(len(&set), 3);
        assert_eq!(len(&map), 2);
    }

    #[test]
    fn division_and_remainder_work_at_every_width() {
        use super::{div_int, mod_int};
        assert_eq!(div_int(100i8, 2), 50);
        assert_eq!(mod_int(-7i8, 3), -1);
        assert_eq!(mod_int(30u16, 7), 2);
        assert_eq!(div_int(i128::MAX, 2), i128::MAX / 2);
        assert_eq!(div_int(u128::MAX, 3), u128::MAX / 3);
        assert_eq!(div_int(-9i64, 2), -4);
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: division by zero")]
    fn a_zero_divisor_faults_at_a_sized_width() {
        super::div_int(7u16, 0);
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: integer division overflowed")]
    fn the_lowest_value_over_minus_one_faults_at_a_sized_width() {
        super::div_int(i8::MIN, -1);
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: modulo by zero")]
    fn a_zero_modulus_faults_at_a_sized_width() {
        super::mod_int(5u8, 0);
    }

    #[test]
    fn float_rounding_and_unsigned_bit_ops_preserve_ieee_and_lua_semantics() {
        use super::{flt_bits, flt_ceil_f, flt_floor_f, flt_trunc_f, ult, ushr};
        assert_eq!(flt_floor_f(1e30), 1e30);
        assert_eq!(flt_floor_f(-0.5), -1.0);
        assert_eq!(flt_bits(flt_ceil_f(-0.5)), flt_bits(-0.0));
        assert_eq!(flt_trunc_f(-2.9), -2.0);
        assert!(flt_floor_f(f64::NAN).is_nan());
        assert_eq!(ushr(-1, 1), i64::MAX);
        assert_eq!(ushr(-1, 63), 1);
        assert!(ult(1, -1));
        assert!(!ult(-1, 1));
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: shift out of range")]
    fn ushr_faults_at_bit_width() {
        super::ushr(1, 64);
    }

    #[test]
    fn pow_handles_valid_and_unit_bases_across_large_exponents() {
        assert_eq!(super::pow(2, 10), 1024);
        assert_eq!(super::pow(0, 0), 1);
        assert_eq!(super::pow(0, 1i64 << 33), 0);
        assert_eq!(super::pow(1, 1i64 << 33), 1);
        assert_eq!(super::pow(-1, 1i64 << 33), 1);
        assert_eq!(super::pow(-1, (1i64 << 33) + 1), -1);
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: negative integer exponent")]
    fn pow_faults_on_negative_exponent() {
        super::pow(2, -1);
    }

    #[test]
    #[should_panic(expected = "fol runtime fault: integer exponentiation overflowed")]
    fn pow_faults_on_large_exponent_overflow() {
        super::pow(2, 1i64 << 33);
    }
}
