#![no_std]

#[path = "portable_recover.rs"]
mod abi;
mod portable_bits;
mod portable_callback;
mod portable_index;
mod portable_int;
pub mod value;

pub mod core {
    pub use crate::abi::{check_recoverable, recoverable_succeeded, FolRecover};
    pub use crate::portable_bits::{
        bit_and, bit_not, bit_or, bit_xor, clz, ctz, pop_count, rotl, rotr, shl, shr,
    };
    pub use crate::portable_callback::{
        handle_produced_null, CallbackRegistry, FolHandle, InlineRoutine,
    };
    pub use crate::portable_index::slice_bound;
    pub use crate::portable_int::{div_int, mod_int, FolDivide};
    pub use crate::value::{impossible, FolBool, FolChar, FolFloat, FolInt, FolNever};

    pub type FolArray<T, const N: usize> = [T; N];

    pub fn len<T, const N: usize>(_: &FolArray<T, N>) -> FolInt {
        N as FolInt
    }

    pub fn require<T, E: ::core::fmt::Display>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("{error}"),
        }
    }

    pub fn assert_that(condition: FolBool) -> FolInt {
        assert!(condition, "fol runtime fault: assertion failed");
        0
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ArrayBounds {
        pub index: FolInt,
        pub len: usize,
    }

    impl ::core::fmt::Display for ArrayBounds {
        fn fmt(&self, output: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
            write!(
                output,
                "index out of bounds: the len is {} but the index is {}",
                self.len, self.index
            )
        }
    }

    pub fn index_array<T, const N: usize>(
        values: &FolArray<T, N>,
        index: FolInt,
    ) -> Result<&T, ArrayBounds> {
        let idx =
            crate::portable_index::checked_index(index, N).ok_or(ArrayBounds { index, len: N })?;
        Ok(&values[idx])
    }

    pub fn index_array_ref<T, const N: usize>(
        values: &FolArray<T, N>,
        index: FolInt,
    ) -> Result<&T, ArrayBounds> {
        index_array(values, index)
    }

    pub fn index_array_mut<T, const N: usize>(
        values: &mut FolArray<T, N>,
        index: FolInt,
    ) -> Result<&mut T, ArrayBounds> {
        let idx =
            crate::portable_index::checked_index(index, N).ok_or(ArrayBounds { index, len: N })?;
        Ok(&mut values[idx])
    }

    pub fn store_array<T, const N: usize>(
        values: &mut FolArray<T, N>,
        index: FolInt,
        value: T,
    ) -> Result<(), ArrayBounds> {
        let idx =
            crate::portable_index::checked_index(index, N).ok_or(ArrayBounds { index, len: N })?;
        values[idx] = value;
        Ok(())
    }
}
