pub fn div_int<T: FolDivide>(left: T, right: T) -> T {
    match left.checked_quotient(right) {
        Some(value) => value,
        None if right.is_zero() => panic!("fol runtime fault: division by zero"),
        None => panic!("fol runtime fault: integer division overflowed"),
    }
}

/// Integer remainder; same fault presentation as [`div_int`].
pub fn mod_int<T: FolDivide>(left: T, right: T) -> T {
    match left.checked_remainder(right) {
        Some(value) => value,
        None if right.is_zero() => panic!("fol runtime fault: modulo by zero"),
        None => panic!("fol runtime fault: integer remainder overflowed"),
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
