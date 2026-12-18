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
        bit_and, bit_not, bit_or, bit_xor, clz, ctz, pop_count, rotl, rotr, shl, shr, ult, ushr,
    };
    pub use crate::portable_callback::{
        handle_produced_null, CallbackRegistry, FolHandle, InlineRoutine,
    };
    pub use crate::portable_index::slice_bound;
    pub use crate::portable_int::{
        div_int, div_int_unchecked, mod_int, mod_int_unchecked, FolDivide,
    };
    pub use crate::value::{impossible, FolBool, FolChar, FolFloat, FolInt, FolNever};

    pub type FolArray<T, const N: usize> = [T; N];

    #[inline]
    pub fn len<T, const N: usize>(_: &FolArray<T, N>) -> FolInt {
        N as FolInt
    }

    #[inline]
    pub fn require<T, E: ::core::fmt::Display>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("{error}"),
        }
    }

    #[inline]
    pub fn assert_that(condition: FolBool) -> FolInt {
        assert!(condition, "fol runtime fault: assertion failed");
        0
    }

    #[cold]
    #[inline(never)]
    fn array_out_of_bounds(index: FolInt, len: usize) -> ! {
        panic!("index out of bounds: the len is {len} but the index is {index}")
    }

    #[inline(always)]
    pub fn arr_get_ref<T, const N: usize>(values: &FolArray<T, N>, index: FolInt) -> &T {
        #[cfg(target_pointer_width = "64")]
        let found = values.get(index as usize);
        #[cfg(not(target_pointer_width = "64"))]
        let found = usize::try_from(index).ok().and_then(|i| values.get(i));
        match found {
            Some(item) => item,
            None => array_out_of_bounds(index, N),
        }
    }

    #[inline(always)]
    pub fn arr_get_mut<T, const N: usize>(values: &mut FolArray<T, N>, index: FolInt) -> &mut T {
        #[cfg(target_pointer_width = "64")]
        let found = values.get_mut(index as usize);
        #[cfg(not(target_pointer_width = "64"))]
        let found = usize::try_from(index).ok().and_then(|i| values.get_mut(i));
        match found {
            Some(item) => item,
            None => array_out_of_bounds(index, N),
        }
    }

    #[inline(always)]
    pub fn arr_set<T, const N: usize>(values: &mut FolArray<T, N>, index: FolInt, value: T) {
        #[cfg(target_pointer_width = "64")]
        let found = values.get_mut(index as usize);
        #[cfg(not(target_pointer_width = "64"))]
        let found = usize::try_from(index).ok().and_then(|i| values.get_mut(i));
        match found {
            Some(slot) => *slot = value,
            None => array_out_of_bounds(index, N),
        }
    }

    /// # Safety
    /// Caller must guarantee `0 <= index < N`.
    #[inline(always)]
    pub unsafe fn arr_get_ref_unchecked<T, const N: usize>(
        values: &FolArray<T, N>,
        index: FolInt,
    ) -> &T {
        debug_assert!(index >= 0 && (index as usize) < N);
        values.get_unchecked(index as usize)
    }

    /// # Safety
    /// Caller must guarantee `0 <= index < N`.
    #[inline(always)]
    pub unsafe fn arr_get_mut_unchecked<T, const N: usize>(
        values: &mut FolArray<T, N>,
        index: FolInt,
    ) -> &mut T {
        debug_assert!(index >= 0 && (index as usize) < N);
        values.get_unchecked_mut(index as usize)
    }

    /// # Safety
    /// Caller must guarantee `0 <= index < N`.
    #[inline(always)]
    pub unsafe fn arr_set_unchecked<T, const N: usize>(
        values: &mut FolArray<T, N>,
        index: FolInt,
        value: T,
    ) {
        debug_assert!(index >= 0 && (index as usize) < N);
        *values.get_unchecked_mut(index as usize) = value;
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
