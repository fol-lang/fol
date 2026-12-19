//! Runtime container helpers used by executable FOL programs.

use crate::{
    error::{RuntimeError, RuntimeErrorKind},
    memo::{FolMap, FolSeq, FolSet, FolVec},
    portable_index::{checked_index, slice_bound as normalize_slice_bound},
    shell::FolOption,
    value::FolInt,
};
use std::fmt::Display;

/// Fixed-size array strategy for FOL `arr[...]`.
///
/// Arrays stay native Rust arrays in the runtime layer so generated backends can
/// rely on stable fixed-size layout without an extra wrapper type.
pub type FolArray<T, const N: usize> = [T; N];

#[cold]
#[inline(never)]
fn index_out_of_bounds(index: FolInt, len: usize) -> ! {
    panic!("fol runtime fault: index out of bounds: the len is {len} but the index is {index}")
}

#[inline(always)]
pub fn slice_get_ref<T>(slice: &[T], index: FolInt) -> &T {
    #[cfg(target_pointer_width = "64")]
    let found = slice.get(index as usize);
    #[cfg(not(target_pointer_width = "64"))]
    let found = usize::try_from(index).ok().and_then(|i| slice.get(i));
    match found {
        Some(item) => item,
        None => index_out_of_bounds(index, slice.len()),
    }
}

#[inline(always)]
pub fn slice_get_mut<T>(slice: &mut [T], index: FolInt) -> &mut T {
    let len = slice.len();
    #[cfg(target_pointer_width = "64")]
    let found = slice.get_mut(index as usize);
    #[cfg(not(target_pointer_width = "64"))]
    let found = usize::try_from(index).ok().and_then(|i| slice.get_mut(i));
    match found {
        Some(item) => item,
        None => index_out_of_bounds(index, len),
    }
}

#[inline(always)]
pub fn slice_set<T>(slice: &mut [T], index: FolInt, value: T) {
    let len = slice.len();
    #[cfg(target_pointer_width = "64")]
    let found = slice.get_mut(index as usize);
    #[cfg(not(target_pointer_width = "64"))]
    let found = usize::try_from(index).ok().and_then(|i| slice.get_mut(i));
    match found {
        Some(slot) => *slot = value,
        None => index_out_of_bounds(index, len),
    }
}

#[inline(always)]
pub fn arr_get_ref<T, const N: usize>(values: &FolArray<T, N>, index: FolInt) -> &T {
    slice_get_ref(values.as_slice(), index)
}

#[inline(always)]
pub fn arr_get_mut<T, const N: usize>(values: &mut FolArray<T, N>, index: FolInt) -> &mut T {
    slice_get_mut(values.as_mut_slice(), index)
}

#[inline(always)]
pub fn arr_set<T, const N: usize>(values: &mut FolArray<T, N>, index: FolInt, value: T) {
    slice_set(values.as_mut_slice(), index, value);
}

#[inline(always)]
pub fn vec_get_ref<T>(values: &FolVec<T>, index: FolInt) -> &T {
    slice_get_ref(values.as_slice(), index)
}

#[inline(always)]
pub fn vec_get_mut<T>(values: &mut FolVec<T>, index: FolInt) -> &mut T {
    slice_get_mut(values.as_mut_slice(), index)
}

#[inline(always)]
pub fn vec_set<T>(values: &mut FolVec<T>, index: FolInt, value: T) {
    slice_set(values.as_mut_slice(), index, value);
}

#[inline(always)]
pub fn seq_get_ref<T>(values: &FolSeq<T>, index: FolInt) -> &T {
    slice_get_ref(values.as_slice(), index)
}

/// # Safety
/// Caller must guarantee `0 <= index < slice.len()`.
#[inline(always)]
pub unsafe fn slice_get_ref_unchecked<T>(slice: &[T], index: FolInt) -> &T {
    debug_assert!(
        index >= 0 && (index as usize) < slice.len(),
        "slice_get_ref_unchecked out of bounds: index={index}, len={}",
        slice.len()
    );
    slice.get_unchecked(index as usize)
}

/// # Safety
/// Caller must guarantee `0 <= index < slice.len()`.
#[inline(always)]
pub unsafe fn slice_get_mut_unchecked<T>(slice: &mut [T], index: FolInt) -> &mut T {
    debug_assert!(
        index >= 0 && (index as usize) < slice.len(),
        "slice_get_mut_unchecked out of bounds: index={index}, len={}",
        slice.len()
    );
    slice.get_unchecked_mut(index as usize)
}

/// # Safety
/// Caller must guarantee `0 <= index < slice.len()`.
#[inline(always)]
pub unsafe fn slice_set_unchecked<T>(slice: &mut [T], index: FolInt, value: T) {
    debug_assert!(
        index >= 0 && (index as usize) < slice.len(),
        "slice_set_unchecked out of bounds: index={index}, len={}",
        slice.len()
    );
    *slice.get_unchecked_mut(index as usize) = value;
}

/// # Safety
/// Caller must guarantee `0 <= index < N`.
#[inline(always)]
pub unsafe fn arr_get_ref_unchecked<T, const N: usize>(
    values: &FolArray<T, N>,
    index: FolInt,
) -> &T {
    slice_get_ref_unchecked(values.as_slice(), index)
}

/// # Safety
/// Caller must guarantee `0 <= index < N`.
#[inline(always)]
pub unsafe fn arr_get_mut_unchecked<T, const N: usize>(
    values: &mut FolArray<T, N>,
    index: FolInt,
) -> &mut T {
    slice_get_mut_unchecked(values.as_mut_slice(), index)
}

/// # Safety
/// Caller must guarantee `0 <= index < N`.
#[inline(always)]
pub unsafe fn arr_set_unchecked<T, const N: usize>(
    values: &mut FolArray<T, N>,
    index: FolInt,
    value: T,
) {
    slice_set_unchecked(values.as_mut_slice(), index, value);
}

/// # Safety
/// Caller must guarantee `0 <= index < values.len()`.
#[inline(always)]
pub unsafe fn vec_get_ref_unchecked<T>(values: &FolVec<T>, index: FolInt) -> &T {
    slice_get_ref_unchecked(values.as_slice(), index)
}

/// # Safety
/// Caller must guarantee `0 <= index < values.len()`.
#[inline(always)]
pub unsafe fn vec_get_mut_unchecked<T>(values: &mut FolVec<T>, index: FolInt) -> &mut T {
    slice_get_mut_unchecked(values.as_mut_slice(), index)
}

/// # Safety
/// Caller must guarantee `0 <= index < values.len()`.
#[inline(always)]
pub unsafe fn vec_set_unchecked<T>(values: &mut FolVec<T>, index: FolInt, value: T) {
    slice_set_unchecked(values.as_mut_slice(), index, value);
}

/// # Safety
/// Caller must guarantee `0 <= index < values.len()`.
#[inline(always)]
pub unsafe fn seq_get_ref_unchecked<T>(values: &FolSeq<T>, index: FolInt) -> &T {
    slice_get_ref_unchecked(values.as_slice(), index)
}

fn normalize_index(index: FolInt, len: usize) -> Result<usize, RuntimeError> {
    checked_index(index, len).ok_or_else(|| {
        RuntimeError::new(
            RuntimeErrorKind::InvalidInput,
            format!("index out of bounds: the len is {len} but the index is {index}"),
        )
    })
}

pub fn index_array<T, const N: usize>(
    values: &FolArray<T, N>,
    index: FolInt,
) -> Result<&T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(&values[index])
}

pub fn index_array_ref<T, const N: usize>(
    values: &FolArray<T, N>,
    index: FolInt,
) -> Result<&T, RuntimeError> {
    index_array(values, index)
}

pub fn index_array_mut<T, const N: usize>(
    values: &mut FolArray<T, N>,
    index: FolInt,
) -> Result<&mut T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(&mut values[index])
}

pub fn index_vec<T>(values: &FolVec<T>, index: FolInt) -> Result<&T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(&values.as_slice()[index])
}

pub fn index_vec_ref<T>(values: &FolVec<T>, index: FolInt) -> Result<&T, RuntimeError> {
    index_vec(values, index)
}

pub fn index_vec_mut<T>(values: &mut FolVec<T>, index: FolInt) -> Result<&mut T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(&mut values.as_mut_slice()[index])
}

/// Replace one element of a fixed array in place. Bounds behaviour is the
/// reader's, by construction -- both go through `normalize_index`, so a bad
/// write faults with exactly the message a bad read would.
pub fn store_array<T, const N: usize>(
    values: &mut FolArray<T, N>,
    index: FolInt,
    value: T,
) -> Result<(), RuntimeError> {
    let index = normalize_index(index, values.len())?;
    values[index] = value;
    Ok(())
}

/// Replace one element of a vector in place. See `store_array`.
pub fn store_vec<T>(values: &mut FolVec<T>, index: FolInt, value: T) -> Result<(), RuntimeError> {
    let index = normalize_index(index, values.len())?;
    values.as_mut_slice()[index] = value;
    Ok(())
}

/// Append one element to a vector. Growth is allocation, so these helpers are
/// re-exported from `memo` upward and never from `core`, which keeps fixed
/// arrays and no allocator.
#[inline]
pub fn push_vec<T>(values: &mut FolVec<T>, value: T) {
    values.push(value);
}

#[inline]
pub fn pop_vec<T>(values: &mut FolVec<T>) -> FolOption<T> {
    values.pop().map_or(FolOption::Nil, FolOption::Some)
}

/// Insert before `index`, shifting the tail right. `index == len` appends, which
/// is why this does not go through `normalize_index` -- that helper rejects
/// `len`, correctly, for reads and replacements.
pub fn insert_vec<T>(values: &mut FolVec<T>, index: FolInt, value: T) -> Result<(), RuntimeError> {
    let len = values.len();
    let Ok(idx) = usize::try_from(index) else {
        return Err(RuntimeError::new(
            RuntimeErrorKind::InvalidInput,
            format!("insert index out of bounds: the len is {len} but the index is {index}"),
        ));
    };
    if idx > len {
        return Err(RuntimeError::new(
            RuntimeErrorKind::InvalidInput,
            format!("insert index out of bounds: the len is {len} but the index is {index}"),
        ));
    }
    values.insert_at(idx, value);
    Ok(())
}

/// Remove the element at `index`, shifting the tail left. Bounds behaviour is
/// the reader's, by construction.
pub fn remove_vec<T>(values: &mut FolVec<T>, index: FolInt) -> Result<T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(values.remove_at(index))
}

/// Drop every element.
#[inline]
pub fn clear_vec<T>(values: &mut FolVec<T>) {
    values.clear();
}

/// Shorten to at most `count` elements. A `count` at or above the current length
/// is a no-op rather than a fault, matching the shrink-only intent.
pub fn truncate_vec<T>(values: &mut FolVec<T>, count: FolInt) -> Result<(), RuntimeError> {
    if count < 0 {
        return Err(RuntimeError::new(
            RuntimeErrorKind::InvalidInput,
            format!("truncate count cannot be negative: {count}"),
        ));
    }
    if let Ok(count) = usize::try_from(count) {
        values.truncate(count);
    }
    Ok(())
}

/// Sort in place. The bound is `PartialOrd`, not `Ord`, deliberately: `flt` is
/// `f64`, which is not `Ord` in Rust, and requiring `Ord` would let a
/// `vec[flt]` typecheck and then fail in rustc. Incomparable pairs (only NaN)
/// compare equal, which keeps the sort total and terminating.
pub fn sort_vec<T: PartialOrd>(values: &mut FolVec<T>) {
    values
        .as_mut_slice()
        .sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
}

/// Exchange two elements without moving either through FOL, which is what makes
/// an in-place sort expressible for a move-only element type.
pub fn swap_vec<T>(
    values: &mut FolVec<T>,
    left: FolInt,
    right: FolInt,
) -> Result<(), RuntimeError> {
    let len = values.len();
    let left = normalize_index(left, len)?;
    let right = normalize_index(right, len)?;
    values.as_mut_slice().swap(left, right);
    Ok(())
}

/// Reserve capacity ahead of a known-size `push` loop. A hint only: a negative
/// or excessive count is clamped rather than faulting, since reserving is never
/// semantically required.
#[inline]
pub fn reserve_vec<T>(values: &mut FolVec<T>, additional: FolInt) {
    if let Ok(additional) = usize::try_from(additional) {
        if additional > 0 {
            values.reserve(additional);
        }
    }
}

#[inline]
pub fn insert_map<K: Ord, V>(values: &mut FolMap<K, V>, key: K, value: V) -> FolOption<V> {
    values
        .insert(key, value)
        .map_or(FolOption::Nil, FolOption::Some)
}

#[inline]
pub fn get_map<K: Ord, V: Clone>(values: &FolMap<K, V>, key: &K) -> FolOption<V> {
    values
        .get(key)
        .cloned()
        .map_or(FolOption::Nil, FolOption::Some)
}

#[inline]
pub fn remove_map<K: Ord, V>(values: &mut FolMap<K, V>, key: &K) -> FolOption<V> {
    values.remove(key).map_or(FolOption::Nil, FolOption::Some)
}

#[inline]
pub fn contains_map<K: Ord, V>(values: &FolMap<K, V>, key: &K) -> bool {
    values.contains_key(key)
}

pub fn clear_map<K: Ord, V>(values: &mut FolMap<K, V>) {
    values.clear();
}

/// Every key, in the map's own order. `FolMap` is a `BTreeMap`, so this is
/// sorted, and callers may rely on that.
pub fn keys_map<K: Ord + Clone, V>(values: &FolMap<K, V>) -> FolVec<K> {
    FolVec::from_items(values.as_map().keys().cloned().collect())
}

/// Every value, in key order. Pairs with `keys_map` positionally.
pub fn values_map<K: Ord, V: Clone>(values: &FolMap<K, V>) -> FolVec<V> {
    FolVec::from_items(values.as_map().values().cloned().collect())
}

pub fn index_seq<T>(values: &FolSeq<T>, index: FolInt) -> Result<&T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    Ok(&values.as_slice()[index])
}

pub fn index_set<T: Ord>(values: &FolSet<T>, index: FolInt) -> Result<&T, RuntimeError> {
    let index = normalize_index(index, values.len())?;
    values.as_set().iter().nth(index).ok_or_else(|| {
        RuntimeError::new(
            RuntimeErrorKind::InvalidInput,
            format!(
                "index out of bounds: the len is {} but the index is {index}",
                values.len()
            ),
        )
    })
}

const SET_WALK_BATCH: usize = 64;

#[derive(Debug, Clone)]
pub struct FolSetWalk<T> {
    next: FolInt,
    ahead: Vec<T>,
    resume: Option<T>,
    last_ptr: usize,
    last_len: usize,
}

impl<T: Ord + Clone> Default for FolSetWalk<T> {
    fn default() -> Self {
        Self {
            next: 0,
            ahead: Vec::new(),
            resume: None,
            last_ptr: 0,
            last_len: 0,
        }
    }
}

impl<T: Ord + Clone> FolSetWalk<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn at(&mut self, values: &FolSet<T>, index: FolInt) -> Result<T, RuntimeError> {
        use std::ops::Bound;

        let ptr = values as *const FolSet<T> as usize;
        let len = values.len();
        let same_set = ptr == self.last_ptr && len == self.last_len;
        if index == 0 || !same_set || index != self.next || self.ahead.is_empty() {
            let resume_taken = self.resume.take();
            self.ahead.clear();
            match &resume_taken {
                Some(last) if same_set && index == self.next && index > 0 => {
                    self.ahead.extend(
                        values
                            .as_set()
                            .range((Bound::Excluded(last), Bound::Unbounded))
                            .take(SET_WALK_BATCH)
                            .cloned(),
                    );
                }
                _ => {
                    let position = normalize_index(index, len)?;
                    self.ahead.extend(
                        values
                            .as_set()
                            .iter()
                            .skip(position)
                            .take(SET_WALK_BATCH)
                            .cloned(),
                    );
                }
            }
            if self.ahead.is_empty() {
                return Err(RuntimeError::new(
                    RuntimeErrorKind::InvalidInput,
                    format!("index out of bounds: the len is {len} but the index is {index}"),
                ));
            }
            self.resume = self.ahead.last().cloned();
            self.ahead.reverse();
            self.next = index;
            self.last_ptr = ptr;
            self.last_len = len;
        }
        let item = self.ahead.pop().ok_or_else(|| {
            RuntimeError::new(
                RuntimeErrorKind::InvalidInput,
                format!("index out of bounds: the len is {len} but the index is {index}"),
            )
        })?;
        self.next += 1;
        Ok(item)
    }
}

pub fn slice_vec<T: Clone>(
    values: &FolVec<T>,
    start: FolInt,
    end: FolInt,
) -> Result<FolVec<T>, RuntimeError> {
    let len = values.len();
    let start = normalize_slice_bound(start, len);
    let end = normalize_slice_bound(end, len);
    let end = if end < start { start } else { end };
    Ok(FolVec::from_items(values.as_slice()[start..end].to_vec()))
}

pub fn slice_seq<T: Clone>(
    values: &FolSeq<T>,
    start: FolInt,
    end: FolInt,
) -> Result<FolSeq<T>, RuntimeError> {
    let len = values.len();
    let start = normalize_slice_bound(start, len);
    let end = normalize_slice_bound(end, len);
    let end = if end < start { start } else { end };
    Ok(FolSeq::from_items(values.as_slice()[start..end].to_vec()))
}

pub fn lookup_map<'a, K: Ord, V>(values: &'a FolMap<K, V>, key: &K) -> Result<&'a V, RuntimeError> {
    values
        .get(key)
        .ok_or_else(|| RuntimeError::new(RuntimeErrorKind::InvalidInput, "missing map key"))
}

fn join_rendered<I>(items: I) -> String
where
    I: IntoIterator<Item = String>,
{
    items.into_iter().collect::<Vec<_>>().join(", ")
}

pub fn render_array<T: Display, const N: usize>(values: &FolArray<T, N>) -> String {
    format!(
        "arr[{}]",
        join_rendered(values.iter().map(|value| value.to_string()))
    )
}

pub fn render_vec<T: Display>(values: &FolVec<T>) -> String {
    format!(
        "vec[{}]",
        join_rendered(values.as_slice().iter().map(|value| value.to_string()))
    )
}

pub fn render_seq<T: Display>(values: &FolSeq<T>) -> String {
    format!(
        "seq[{}]",
        join_rendered(values.as_slice().iter().map(|value| value.to_string()))
    )
}

pub fn render_set<T: Display + Ord>(values: &FolSet<T>) -> String {
    format!(
        "set{{{}}}",
        join_rendered(values.as_set().iter().map(|value| value.to_string()))
    )
}

pub fn render_map<K: Display + Ord, V: Display>(values: &FolMap<K, V>) -> String {
    format!(
        "map{{{}}}",
        join_rendered(
            values
                .as_map()
                .iter()
                .map(|(key, value)| format!("{key}: {value}"))
        )
    )
}

pub fn module_name() -> &'static str {
    "containers"
}

#[cfg(test)]
mod tests {
    use super::{
        index_array, index_seq, index_set, index_vec, lookup_map, render_array, render_map,
        render_seq, render_set, render_vec, slice_seq, slice_vec, store_array, store_vec, FolArray,
    };
    use crate::error::RuntimeErrorKind;
    use crate::memo::{FolMap, FolSeq, FolSet, FolVec};

    #[test]
    fn fol_array_keeps_native_fixed_size_behavior() {
        let values: FolArray<i64, 3> = [1, 2, 3];

        assert_eq!(values.len(), 3);
        assert_eq!(values[0], 1);
        assert_eq!(values[2], 3);
        assert_eq!(values.iter().copied().sum::<i64>(), 6);
    }

    #[test]
    fn linear_heap_vectors_stay_available_through_memo() {
        let values = FolVec::new(vec![1, 2, 3]);

        assert_eq!(values.len(), 3);
    }

    #[test]
    fn linear_heap_sequences_stay_available_through_alloc() {
        let values = FolSeq::new(vec![1, 2, 3]);

        assert_eq!(values.len(), 3);
    }

    #[test]
    fn ordered_heap_sets_stay_available_through_alloc() {
        let values = FolSet::new(std::collections::BTreeSet::from([1, 2, 3]));

        assert_eq!(values.len(), 3);
    }

    #[test]
    fn ordered_heap_maps_stay_available_through_alloc() {
        let values = FolMap::new(std::collections::BTreeMap::from([("ada", 1), ("lin", 2)]));

        assert_eq!(values.len(), 2);
    }

    #[test]
    fn deterministic_container_constructors_are_available_from_public_types() {
        let vec = FolVec::from_items(vec![1, 2]);
        let seq = FolSeq::from_items(vec![1, 2]);
        let set = FolSet::from_items(vec![2, 1, 2]);
        let map = FolMap::from_pairs(vec![("lin", 2), ("ada", 1)]);

        assert_eq!(vec.as_slice(), &[1, 2]);
        assert_eq!(seq.as_slice(), &[1, 2]);
        assert_eq!(set.len(), 2);
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn runtime_index_helpers_cover_container_families() {
        let array: FolArray<i64, 3> = [10, 20, 30];
        let vector = FolVec::from_items(vec![10, 20, 30]);
        let sequence = FolSeq::from_items(vec![10, 20, 30]);
        let set = FolSet::from_items(vec![30, 10, 20]);
        let map = FolMap::from_pairs(vec![("ada", 1), ("lin", 2)]);

        assert_eq!(index_array(&array, 1), Ok(&20));
        assert_eq!(index_vec(&vector, 2), Ok(&30));
        assert_eq!(index_seq(&sequence, 0), Ok(&10));
        assert_eq!(index_set(&set, 1), Ok(&20));
        assert_eq!(lookup_map(&map, &"lin"), Ok(&2));

        let failure = index_vec(&vector, -1).expect_err("negative index should fail");
        assert_eq!(failure.kind(), RuntimeErrorKind::InvalidInput);
        assert_eq!(
            failure.message(),
            "index out of bounds: the len is 3 but the index is -1"
        );
    }

    #[test]
    fn store_helpers_replace_elements_and_fault_exactly_like_reads() {
        let mut array: FolArray<i64, 3> = [10, 20, 30];
        let mut vector = FolVec::from_items(vec![10, 20, 30]);

        assert_eq!(store_array(&mut array, 1, 99), Ok(()));
        assert_eq!(index_array(&array, 1), Ok(&99));
        assert_eq!(store_vec(&mut vector, 2, 77), Ok(()));
        assert_eq!(index_vec(&vector, 2), Ok(&77));

        // A bad write must be indistinguishable from a bad read: same kind,
        // same message, for both the past-the-end and the negative case.
        for index in [3, -1] {
            let write = store_array(&mut array, index, 0).expect_err("out of bounds");
            let read = index_array(&array, index).expect_err("out of bounds");
            assert_eq!(write.kind(), RuntimeErrorKind::InvalidInput);
            assert_eq!(write.message(), read.message());
        }
        let write = store_vec(&mut vector, 3, 0).expect_err("out of bounds");
        assert_eq!(
            write.message(),
            "index out of bounds: the len is 3 but the index is 3"
        );
    }

    #[test]
    fn container_render_helpers_cover_all_current_v1_families() {
        let array: FolArray<i64, 3> = [1, 2, 3];
        let vector = FolVec::from_items(vec![1, 2, 3]);
        let sequence = FolSeq::from_items(vec![1, 2, 3]);
        let set = FolSet::from_items(vec![3, 1, 2]);
        let map = FolMap::from_pairs(vec![("lin", 2), ("ada", 1)]);

        assert_eq!(render_array(&array), "arr[1, 2, 3]");
        assert_eq!(render_vec(&vector), "vec[1, 2, 3]");
        assert_eq!(render_seq(&sequence), "seq[1, 2, 3]");
        assert_eq!(render_set(&set), "set{1, 2, 3}");
        assert_eq!(render_map(&map), "map{ada: 1, lin: 2}");
    }

    #[test]
    fn empty_container_invariants_stay_stable_across_v1_families() {
        let array: FolArray<i64, 0> = [];
        let vector = FolVec::<i64>::from_items(vec![]);
        let sequence = FolSeq::<i64>::from_items(vec![]);
        let set = FolSet::<i64>::from_items(vec![]);
        let map = FolMap::<&str, i64>::from_pairs(vec![]);

        assert_eq!(array.len(), 0);
        assert!(vector.is_empty());
        assert!(sequence.is_empty());
        assert!(set.is_empty());
        assert!(map.is_empty());

        assert_eq!(render_array(&array), "arr[]");
        assert_eq!(render_vec(&vector), "vec[]");
        assert_eq!(render_seq(&sequence), "seq[]");
        assert_eq!(render_set(&set), "set{}");
        assert_eq!(render_map(&map), "map{}");

        let failure = index_seq(&sequence, 0).expect_err("empty sequence access should fail");
        assert_eq!(failure.kind(), RuntimeErrorKind::InvalidInput);
        assert_eq!(
            failure.message(),
            "index out of bounds: the len is 0 but the index is 0"
        );
    }

    #[test]
    fn ordered_set_and_map_families_keep_deterministic_behavior_independent_of_insertion_order() {
        let left_set = FolSet::from_items(vec![3, 1, 2, 2]);
        let right_set = FolSet::from_items(vec![2, 3, 1]);

        let left_map = FolMap::from_pairs(vec![("lin", 2), ("ada", 1), ("lin", 4)]);
        let right_map = FolMap::from_pairs(vec![("ada", 1), ("lin", 4)]);

        assert_eq!(
            left_set.as_set().iter().copied().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(left_set.as_set(), right_set.as_set());
        assert_eq!(render_set(&left_set), "set{1, 2, 3}");
        assert_eq!(render_set(&left_set), render_set(&right_set));

        assert_eq!(
            left_map
                .as_map()
                .iter()
                .map(|(key, value)| (*key, *value))
                .collect::<Vec<_>>(),
            vec![("ada", 1), ("lin", 4)]
        );
        assert_eq!(left_map.as_map(), right_map.as_map());
        assert_eq!(render_map(&left_map), "map{ada: 1, lin: 4}");
        assert_eq!(render_map(&left_map), render_map(&right_map));
    }

    #[test]
    fn runtime_slice_helpers_cover_vec_and_seq_families() {
        let vector = FolVec::from_items(vec![10, 20, 30, 40, 50]);
        let sequence = FolSeq::from_items(vec![10, 20, 30, 40, 50]);

        assert_eq!(slice_vec(&vector, 1, 4).unwrap().as_slice(), &[20, 30, 40]);
        assert_eq!(
            slice_seq(&sequence, 1, 4).unwrap().as_slice(),
            &[20, 30, 40]
        );

        assert_eq!(
            slice_vec(&vector, 0, 5).unwrap().as_slice(),
            &[10, 20, 30, 40, 50]
        );
        assert_eq!(slice_vec(&vector, 0, 2).unwrap().as_slice(), &[10, 20]);
        assert_eq!(slice_vec(&vector, 3, 5).unwrap().as_slice(), &[40, 50]);

        // clamping: end beyond length clamps to length
        assert_eq!(
            slice_vec(&vector, 0, 100).unwrap().as_slice(),
            &[10, 20, 30, 40, 50]
        );

        // empty slice: start == end
        assert_eq!(slice_vec(&vector, 2, 2).unwrap().as_slice(), &[] as &[i64]);

        // inverted bounds: produces empty
        assert_eq!(slice_vec(&vector, 4, 2).unwrap().as_slice(), &[] as &[i64]);

        // negative bounds count from end (Python-style clamping)
        assert_eq!(slice_vec(&vector, -3, 5).unwrap().as_slice(), &[30, 40, 50]);
    }

    #[test]
    fn insert_and_truncate_validate_bounds_with_try_from() {
        let mut vector = FolVec::from_items(vec![10, 20, 30]);
        assert!(super::insert_vec(&mut vector, -1, 99).is_err());
        assert!(super::insert_vec(&mut vector, i64::MAX, 99).is_err());
        assert!(super::insert_vec(&mut vector, 3, 40).is_ok());
        assert_eq!(vector.as_slice(), &[10, 20, 30, 40]);

        assert!(super::truncate_vec(&mut vector, -1).is_err());
        assert!(super::truncate_vec(&mut vector, i64::MAX).is_ok());
        assert_eq!(vector.as_slice(), &[10, 20, 30, 40]);
        assert!(super::truncate_vec(&mut vector, 2).is_ok());
        assert_eq!(vector.as_slice(), &[10, 20]);
    }
}
