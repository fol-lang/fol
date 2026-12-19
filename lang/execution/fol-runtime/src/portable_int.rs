#[cold]
#[inline(never)]
fn div_zero_fault() -> ! {
    panic!("fol runtime fault: division by zero")
}

#[cold]
#[inline(never)]
fn div_overflow_fault() -> ! {
    panic!("fol runtime fault: integer division overflowed")
}

#[cold]
#[inline(never)]
fn mod_zero_fault() -> ! {
    panic!("fol runtime fault: modulo by zero")
}

#[cold]
#[inline(never)]
fn mod_overflow_fault() -> ! {
    panic!("fol runtime fault: integer remainder overflowed")
}

#[inline]
pub fn div_int<T: FolDivide>(left: T, right: T) -> T {
    match left.checked_quotient(right) {
        Some(value) => value,
        None if right.is_zero() => div_zero_fault(),
        None => div_overflow_fault(),
    }
}

#[inline]
pub fn mod_int<T: FolDivide>(left: T, right: T) -> T {
    match left.checked_remainder(right) {
        Some(value) => value,
        None if right.is_zero() => mod_zero_fault(),
        None => mod_overflow_fault(),
    }
}

/// Unchecked integer quotient for proof-verified non-zero, non-overflowing divisors.
///
/// # Safety
/// Caller must guarantee `right != 0` and `(left, right)` does not overflow signed division.
#[inline(always)]
pub unsafe fn div_int_unchecked<T: FolDivide>(left: T, right: T) -> T {
    debug_assert!(!right.is_zero(), "div_int_unchecked: zero divisor");
    debug_assert!(
        left.checked_quotient(right).is_some(),
        "div_int_unchecked: division overflow"
    );
    match left.checked_quotient(right) {
        Some(value) => value,
        None => ::core::hint::unreachable_unchecked(),
    }
}

/// Unchecked integer remainder for proof-verified non-zero, non-overflowing divisors.
///
/// # Safety
/// Caller must guarantee `right != 0` and `(left, right)` does not overflow signed remainder.
#[inline(always)]
pub unsafe fn mod_int_unchecked<T: FolDivide>(left: T, right: T) -> T {
    debug_assert!(!right.is_zero(), "mod_int_unchecked: zero divisor");
    debug_assert!(
        left.checked_remainder(right).is_some(),
        "mod_int_unchecked: remainder overflow"
    );
    match left.checked_remainder(right) {
        Some(value) => value,
        None => ::core::hint::unreachable_unchecked(),
    }
}

/// Checked quotient and remainder at every integer width FOL can spell.
pub trait FolDivide: Copy {
    fn checked_quotient(self, right: Self) -> Option<Self>;
    fn checked_remainder(self, right: Self) -> Option<Self>;
    fn is_zero(self) -> bool;
}

macro_rules! divide_checked {
    ($($ty:ty),* $(,)?) => {
        $(
            impl FolDivide for $ty {
                fn checked_quotient(self, right: Self) -> Option<Self> {
                    self.checked_div(right)
                }
                fn checked_remainder(self, right: Self) -> Option<Self> {
                    self.checked_rem(right)
                }
                fn is_zero(self) -> bool {
                    self == 0
                }
            }
        )*
    };
}

divide_checked!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);
