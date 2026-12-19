use crate::value::{FolBool, FolInt};

/// Bitwise operations on `int`, which is a signed 64-bit value. FOL has no
/// bitwise operators, so these are the whole surface; emulating them with `/`
/// and `%` is what the mimicry round was forced into, and it breaks on
/// negatives.
#[inline(always)]
pub fn bit_and(left: FolInt, right: FolInt) -> FolInt {
    left & right
}

#[inline(always)]
pub fn bit_or(left: FolInt, right: FolInt) -> FolInt {
    left | right
}

#[inline(always)]
pub fn bit_xor(left: FolInt, right: FolInt) -> FolInt {
    left ^ right
}

#[inline(always)]
pub fn bit_not(value: FolInt) -> FolInt {
    !value
}

#[cold]
#[inline(never)]
fn shift_out_of_range(shift: FolInt) -> ! {
    panic!("fol runtime fault: shift out of range: {shift}")
}

#[inline]
pub fn shl(value: FolInt, shift: FolInt) -> FolInt {
    if (shift as u64) < 64 {
        value.wrapping_shl(shift as u32)
    } else {
        shift_out_of_range(shift)
    }
}

#[inline]
pub fn shr(value: FolInt, shift: FolInt) -> FolInt {
    if (shift as u64) < 64 {
        value.wrapping_shr(shift as u32)
    } else {
        shift_out_of_range(shift)
    }
}

#[inline]
pub fn ushr(value: FolInt, shift: FolInt) -> FolInt {
    if (shift as u64) < 64 {
        ((value as u64).wrapping_shr(shift as u32)) as FolInt
    } else {
        shift_out_of_range(shift)
    }
}

#[inline(always)]
pub fn ult(left: FolInt, right: FolInt) -> FolBool {
    (left as u64) < (right as u64)
}

#[inline(always)]
pub fn rotl(value: FolInt, shift: FolInt) -> FolInt {
    value.rotate_left((shift as u32) & 63)
}

#[inline(always)]
pub fn rotr(value: FolInt, shift: FolInt) -> FolInt {
    value.rotate_right((shift as u32) & 63)
}

#[inline]
pub fn pop_count(value: FolInt) -> FolInt {
    value.count_ones() as FolInt
}

#[inline]
pub fn clz(value: FolInt) -> FolInt {
    value.leading_zeros() as FolInt
}

#[inline]
pub fn ctz(value: FolInt) -> FolInt {
    value.trailing_zeros() as FolInt
}
