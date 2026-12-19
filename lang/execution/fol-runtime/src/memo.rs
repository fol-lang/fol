//! Source/API surface for the public heap-enabled `memo` tier, without hosted
//! source services. A host-compatible memo binary may still be launched by
//! the frontend; declaring bundled `standard` separately selects the effective
//! hosted runtime tier and its source APIs.

pub use crate::abi::{
    callback_alloc_context, callback_bind_alias, callback_context_invalid,
    callback_invoked_out_of_scope, callback_keep_at, callback_keep_table, callback_kept_at,
    callback_noop_drop, callback_panicked, callback_release_kept, callback_text,
    callback_text_list, check_recoverable, foreign_string_has_interior_nul, handle_produced_null,
    recoverable_succeeded, require_buffer_length, FolHandle, FolRecover,
};
pub use crate::aggregate::{
    render_echo, render_entry, render_entry_debug, render_record, render_record_debug,
    FolEchoDisplay, FolEchoFormat, FolEntry, FolNamedValue, FolRecord,
};
pub use crate::builtins::{
    abs, acos, asin, atan, atan2, bit_and, bit_not, bit_or, bit_xor, checked_add, checked_div,
    checked_mul, checked_sub, chr_to_int, chr_to_str, clz, cos, ctz, div_int, div_int_unchecked,
    exp, flt_abs, flt_bits, flt_ceil, flt_ceil_f, flt_copysign, flt_floor, flt_floor_f,
    flt_from_bits, flt_is_finite, flt_mul_add, flt_next_after, flt_rem, flt_round, flt_to_int,
    flt_trunc_f, hypot, int_to_chr, int_to_flt, is_inf, is_nan, len, ln, log10, log2, max, min,
    mod_int, mod_int_unchecked, parse_flt, parse_flt_strict, pop_count, pow, pow_float, rotl, rotr,
    saturating_add, saturating_mul, saturating_sub, shl, shr, sin, sqrt, tan, ult, ushr,
    wrapping_add, wrapping_mul, wrapping_sub, FolLength,
};
pub use crate::containers::{
    arr_get_mut, arr_get_mut_unchecked, arr_get_ref, arr_get_ref_unchecked, arr_set,
    arr_set_unchecked, clear_map, clear_vec, contains_map, get_map, index_array, index_array_mut,
    index_array_ref, index_seq, index_set, index_vec, index_vec_mut, index_vec_ref, insert_map,
    insert_vec, keys_map, lookup_map, pop_vec, push_vec, remove_map, remove_vec, render_array,
    render_map, render_seq, render_set, render_vec, reserve_vec, seq_get_ref,
    seq_get_ref_unchecked, slice_get_mut, slice_get_mut_unchecked, slice_get_ref,
    slice_get_ref_unchecked, slice_seq, slice_set, slice_set_unchecked, slice_vec, sort_vec,
    store_array, store_vec, swap_vec, truncate_vec, values_map, vec_get_mut, vec_get_mut_unchecked,
    vec_get_ref, vec_get_ref_unchecked, vec_set, vec_set_unchecked, FolArray, FolSetWalk,
};
pub use crate::error::{assert_message, assert_that, require};
pub use crate::shell::{
    unwrap_error_shell, unwrap_error_shell_ref, unwrap_option, unwrap_optional_shell,
    unwrap_optional_shell_ref, FolError, FolOption,
};
pub use crate::value::{impossible, FolBool, FolChar, FolFloat, FolInt, FolNever};
pub use crate::{crate_name, CRATE_NAME};

use crate::core::{self, RuntimeTier};
use std::{
    borrow::{Borrow, Cow},
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::{Add, Deref},
};

pub const HAS_HEAP: bool = true;
pub const HAS_OS: bool = false;
pub const TIER: RuntimeTier = RuntimeTier::new("memo", HAS_HEAP, HAS_OS);

pub fn module_name() -> &'static str {
    "memo"
}

pub fn tier_name() -> &'static str {
    TIER.name
}

pub fn base_core_tier() -> RuntimeTier {
    core::capabilities()
}

pub fn capabilities() -> RuntimeTier {
    TIER
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolStr(Cow<'static, str>);

impl Default for FolStr {
    #[inline]
    fn default() -> Self {
        Self::from_static("")
    }
}

impl FolStr {
    #[inline]
    pub const fn from_static(value: &'static str) -> Self {
        Self(Cow::Borrowed(value))
    }

    #[inline]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Cow::Owned(value.into()))
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    #[inline]
    pub fn into_inner(self) -> String {
        self.0.into_owned()
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<&str> for FolStr {
    #[inline]
    fn from(value: &str) -> Self {
        Self(Cow::Owned(value.to_string()))
    }
}

impl From<String> for FolStr {
    #[inline]
    fn from(value: String) -> Self {
        Self(Cow::Owned(value))
    }
}

impl From<FolStr> for String {
    #[inline]
    fn from(value: FolStr) -> Self {
        value.0.into_owned()
    }
}

impl AsRef<str> for FolStr {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Borrow<str> for FolStr {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl Deref for FolStr {
    type Target = str;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl Add for FolStr {
    type Output = FolStr;

    #[inline]
    fn add(self, rhs: FolStr) -> FolStr {
        if rhs.is_empty() {
            return self;
        }
        if self.is_empty() {
            return rhs;
        }
        match self.0 {
            Cow::Owned(mut s) => {
                s.push_str(rhs.as_str());
                FolStr(Cow::Owned(s))
            }
            Cow::Borrowed(a) => {
                let mut s = String::with_capacity(a.len() + rhs.len());
                s.push_str(a);
                s.push_str(rhs.as_str());
                FolStr(Cow::Owned(s))
            }
        }
    }
}

impl Add<&FolStr> for FolStr {
    type Output = FolStr;

    #[inline]
    fn add(self, rhs: &FolStr) -> FolStr {
        if rhs.is_empty() {
            return self;
        }
        if self.is_empty() {
            return rhs.clone();
        }
        match self.0 {
            Cow::Owned(mut s) => {
                s.push_str(rhs.as_str());
                FolStr(Cow::Owned(s))
            }
            Cow::Borrowed(a) => {
                let mut s = String::with_capacity(a.len() + rhs.len());
                s.push_str(a);
                s.push_str(rhs.as_str());
                FolStr(Cow::Owned(s))
            }
        }
    }
}

impl Add<char> for FolStr {
    type Output = FolStr;

    #[inline]
    fn add(self, rhs: char) -> FolStr {
        let mut s = self.0.into_owned();
        s.push(rhs);
        FolStr(Cow::Owned(s))
    }
}

impl Add<FolStr> for char {
    type Output = FolStr;

    #[inline]
    fn add(self, rhs: FolStr) -> FolStr {
        let mut built = String::with_capacity(rhs.len() + self.len_utf8());
        built.push(self);
        built.push_str(rhs.as_str());
        FolStr(Cow::Owned(built))
    }
}

impl Add<&FolStr> for char {
    type Output = FolStr;

    #[inline]
    fn add(self, rhs: &FolStr) -> FolStr {
        let mut built = String::with_capacity(rhs.len() + self.len_utf8());
        built.push(self);
        built.push_str(rhs.as_str());
        FolStr(Cow::Owned(built))
    }
}

impl fmt::Display for FolStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for FolStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct FolVec<T>(Vec<T>);

// An empty container needs nothing of its element type. A derived `Default`
// would demand `T: Default`, which no closure handle (`Rc<dyn Fn>`) can offer.
impl<T> Default for FolVec<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> FolVec<T> {
    #[inline]
    pub fn new(values: Vec<T>) -> Self {
        Self(values)
    }

    #[inline]
    pub fn from_items(values: Vec<T>) -> Self {
        Self(values)
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[T] {
        self.0.as_slice()
    }

    #[inline(always)]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.0.as_mut_slice()
    }

    #[inline]
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }

    #[inline(always)]
    pub fn push(&mut self, value: T) {
        self.0.push(value);
    }

    #[inline(always)]
    pub fn pop(&mut self) -> Option<T> {
        self.0.pop()
    }

    #[inline]
    pub fn insert_at(&mut self, index: usize, value: T) {
        self.0.insert(index, value);
    }

    #[inline]
    pub fn remove_at(&mut self, index: usize) -> T {
        self.0.remove(index)
    }

    #[inline]
    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[inline]
    pub fn truncate(&mut self, count: usize) {
        self.0.truncate(count);
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        self.0.reserve(additional);
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T> From<Vec<T>> for FolVec<T> {
    fn from(values: Vec<T>) -> Self {
        Self::new(values)
    }
}

impl<T> From<FolVec<T>> for Vec<T> {
    fn from(values: FolVec<T>) -> Self {
        values.into_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct FolSeq<T>(Vec<T>);

impl<T> Default for FolSeq<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> FolSeq<T> {
    #[inline]
    pub fn new(values: Vec<T>) -> Self {
        Self(values)
    }

    #[inline]
    pub fn from_items(values: Vec<T>) -> Self {
        Self(values)
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        self.0.as_slice()
    }

    #[inline]
    pub fn into_vec(self) -> Vec<T> {
        self.0
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T> From<Vec<T>> for FolSeq<T> {
    fn from(values: Vec<T>) -> Self {
        Self::new(values)
    }
}

impl<T> From<FolSeq<T>> for Vec<T> {
    fn from(values: FolSeq<T>) -> Self {
        values.into_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct FolSet<T>(BTreeSet<T>);

impl<T> Default for FolSet<T> {
    fn default() -> Self {
        Self(BTreeSet::new())
    }
}

impl<T: Ord> FolSet<T> {
    pub fn new(values: BTreeSet<T>) -> Self {
        Self(values)
    }

    pub fn from_items(values: Vec<T>) -> Self {
        Self(values.into_iter().collect())
    }

    pub fn as_set(&self) -> &BTreeSet<T> {
        &self.0
    }

    pub fn into_set(self) -> BTreeSet<T> {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, value: &T) -> bool {
        self.0.contains(value)
    }
}

impl<T: Ord> From<BTreeSet<T>> for FolSet<T> {
    fn from(values: BTreeSet<T>) -> Self {
        Self::new(values)
    }
}

impl<T: Ord> From<FolSet<T>> for BTreeSet<T> {
    fn from(values: FolSet<T>) -> Self {
        values.into_set()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct FolMap<K, V>(BTreeMap<K, V>);

impl<K, V> Default for FolMap<K, V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord, V> FolMap<K, V> {
    pub fn new(values: BTreeMap<K, V>) -> Self {
        Self(values)
    }

    pub fn from_pairs(values: Vec<(K, V)>) -> Self {
        Self(values.into_iter().collect())
    }

    pub fn as_map(&self) -> &BTreeMap<K, V> {
        &self.0
    }

    pub fn into_map(self) -> BTreeMap<K, V> {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.0.insert(key, value)
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.0.remove(key)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.0.contains_key(key)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.0.get(key)
    }
}

impl<K: Ord, V> From<BTreeMap<K, V>> for FolMap<K, V> {
    fn from(values: BTreeMap<K, V>) -> Self {
        Self::new(values)
    }
}

impl<K: Ord, V> From<FolMap<K, V>> for BTreeMap<K, V> {
    fn from(values: FolMap<K, V>) -> Self {
        values.into_map()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memo_tier_marks_heap_without_os() {
        assert_eq!(module_name(), "memo");
        assert_eq!(tier_name(), "memo");
        assert_eq!(TIER, RuntimeTier::new("memo", true, false));
        assert_eq!(capabilities(), TIER);
    }

    #[test]
    fn memo_tier_builds_on_core_tier() {
        assert_eq!(base_core_tier(), core::TIER);
        assert!(!base_core_tier().has_heap);
        assert!(capabilities().has_heap);
        assert_eq!(capabilities().has_os, base_core_tier().has_os);
    }

    #[test]
    fn fol_str_supports_literal_and_owned_conversions() {
        let borrowed = FolStr::from("Ada");
        let owned = FolStr::new(String::from("Lin"));

        assert_eq!(borrowed.as_str(), "Ada");
        assert_eq!(owned.as_str(), "Lin");
        assert_eq!(String::from(borrowed.clone()), "Ada");
        assert_eq!(borrowed.len(), 3);
        assert!(!owned.is_empty());
    }

    #[test]
    fn fol_str_freezes_equality_order_display_and_debug_behavior() {
        let ada = FolStr::from("Ada");
        let lin = FolStr::from("Lin");

        assert_eq!(ada, FolStr::from("Ada"));
        assert!(ada < lin);
        assert_eq!(format!("{ada}"), "Ada");
        assert_eq!(format!("{ada:?}"), "\"Ada\"");
    }

    #[test]
    fn fol_str_add_concatenates_strings() {
        let hello = FolStr::from("hello ");
        let world = FolStr::from("world");

        assert_eq!((hello + world).as_str(), "hello world");
    }

    #[test]
    fn fol_vec_wraps_owned_vector_storage() {
        let values = FolVec::new(vec![1, 2, 3]);

        assert_eq!(values.as_slice(), &[1, 2, 3]);
        assert_eq!(values.len(), 3);
        assert!(!values.is_empty());
        assert_eq!(Vec::from(values), vec![1, 2, 3]);
    }

    #[test]
    fn fol_vec_deterministic_constructor_keeps_input_order() {
        let values = FolVec::from_items(vec![3, 1, 2]);

        assert_eq!(values.as_slice(), &[3, 1, 2]);
    }

    #[test]
    fn fol_seq_wraps_owned_sequence_storage() {
        let values = FolSeq::new(vec![1, 2, 3]);

        assert_eq!(values.as_slice(), &[1, 2, 3]);
        assert_eq!(values.len(), 3);
        assert!(!values.is_empty());
        assert_eq!(Vec::from(values), vec![1, 2, 3]);
    }

    #[test]
    fn fol_seq_deterministic_constructor_keeps_input_order() {
        let values = FolSeq::from_items(vec![3, 1, 2]);

        assert_eq!(values.as_slice(), &[3, 1, 2]);
    }

    #[test]
    fn fol_set_wraps_deterministic_ordered_storage() {
        let values = FolSet::new(BTreeSet::from([3, 1, 2]));

        assert_eq!(values.len(), 3);
        assert!(values.contains(&2));
        assert_eq!(
            values.as_set().iter().copied().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(
            BTreeSet::from(values).into_iter().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn fol_set_deterministic_constructor_sorts_and_dedupes() {
        let values = FolSet::from_items(vec![3, 1, 2, 2]);

        assert_eq!(
            values.as_set().iter().copied().collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn fol_map_wraps_deterministic_key_ordered_storage() {
        let values = FolMap::new(BTreeMap::from([("lin", 2), ("ada", 1)]));

        assert_eq!(values.len(), 2);
        assert!(!values.is_empty());
        assert_eq!(values.get(&"ada"), Some(&1));
        assert_eq!(
            values.as_map().keys().copied().collect::<Vec<_>>(),
            vec!["ada", "lin"]
        );
        assert_eq!(BTreeMap::from(values).get("lin"), Some(&2));
    }

    #[test]
    fn fol_map_deterministic_constructor_orders_keys_and_keeps_last_value() {
        let values = FolMap::from_pairs(vec![("lin", 2), ("ada", 1), ("lin", 4)]);

        assert_eq!(
            values.as_map().keys().copied().collect::<Vec<_>>(),
            vec!["ada", "lin"]
        );
        assert_eq!(values.get(&"lin"), Some(&4));
    }
}
