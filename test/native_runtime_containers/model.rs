//! The container routines written on the standard library: ordered maps, vectors,
//! checked integers and number parsing.
//!
//! A routine that would fault sets a flag instead, which `fol_rt_logic_attempt`
//! reports.

use super::{bytes, Cell, Cmp, EMPTY_VEC};
use crate::common::layout::{FolCStr, FolCVec};
use crate::common::{Visit, MODEL_FAULT};
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{c_char, CStr};
use std::ptr::{null, null_mut, without_provenance_mut};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

fn fault<T: Default>() -> T {
    MODEL_FAULT.set(true);
    T::default()
}

pub extern "C" fn fol_rt_logic_attempt(call: Visit, context: *mut u8) -> u8 {
    MODEL_FAULT.set(false);
    call(context);
    u8::from(!MODEL_FAULT.get())
}

fn leak<T>(value: T) -> *mut u8 {
    Box::into_raw(Box::new(value)).cast()
}

fn lend<'a, T>(owner: *mut u8) -> Option<&'a mut T> {
    unsafe { owner.cast::<T>().as_mut() }
}

fn release<T>(owner: *mut u8) {
    if !owner.is_null() {
        drop(unsafe { Box::from_raw(owner.cast::<T>()) });
    }
}

// Blocks.

fn layout(size: u64, align: u64) -> Layout {
    Layout::from_size_align(size as usize, power(align) as usize).unwrap()
}

fn power(align: u64) -> u64 {
    align.max(1).next_power_of_two()
}

pub extern "C" fn fol_rt_alloc(size: u64, align: u64) -> *mut u8 {
    match size {
        0 => without_provenance_mut(power(align) as usize),
        _ => unsafe { alloc_zeroed(layout(size, align)) },
    }
}

pub extern "C" fn fol_rt_free(block: *mut u8, size: u64, align: u64) {
    if size > 0 && !block.is_null() {
        unsafe { dealloc(block, layout(size, align)) };
    }
}

pub extern "C" fn fol_rt_realloc(block: *mut u8, old: u64, new: u64, align: u64) -> *mut u8 {
    let moved = fol_rt_alloc(new, align);
    if !block.is_null() {
        unsafe { moved.copy_from(block, old.min(new) as usize) };
        fol_rt_free(block, old, align);
    }
    moved
}

// Vectors.

pub extern "C" fn fol_rt_vec_new(size: u64, align: u64, cap: u64, out: *mut FolCVec) {
    if !out.is_null() {
        let ptr = fol_rt_alloc(cap * size, align);
        unsafe { out.write(FolCVec { ptr, len: 0, cap }) };
    }
}

fn grow(vec: &mut FolCVec, more: u64, size: u64, align: u64) {
    let needed = vec.len + more;
    if needed > vec.cap {
        let cap = match size {
            0 => needed,
            1 | 2 => needed.max(vec.cap * 2).max(16 / size),
            _ => needed.max(vec.cap * 2).max(4),
        };
        vec.ptr = fol_rt_realloc(vec.ptr, vec.cap * size, cap * size, align);
        vec.cap = cap;
    }
}

/// Changes the elements through a std vector of their bytes.
fn change<T>(
    vec: &mut FolCVec,
    size: u64,
    len: u64,
    step: impl FnOnce(&mut Vec<u8>, usize) -> T,
) -> T {
    let mut items = bytes(vec, size);
    let result = step(&mut items, size as usize);
    assert_eq!(items.len() as u64, len * size);
    unsafe { vec.ptr.copy_from(items.as_ptr(), items.len()) };
    vec.len = len;
    result
}

fn element<'a>(from: *const u8, size: u64) -> &'a [u8] {
    match size {
        0 => &[],
        _ => unsafe { std::slice::from_raw_parts(from, size as usize) },
    }
}

fn store(item: &[u8], out: *mut u8) {
    if !out.is_null() {
        unsafe { out.copy_from(item.as_ptr(), item.len()) };
    }
}

pub extern "C" fn fol_rt_vec_reserve(vec: *mut FolCVec, more: i64, size: u64, align: u64) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        grow(vec, more.max(0) as u64, size, align);
    }
}

pub extern "C" fn fol_rt_vec_push(vec: *mut FolCVec, item: *const u8, size: u64, align: u64) {
    let len = unsafe { vec.as_ref() }.map_or(0, |vec| vec.len);
    fol_rt_vec_insert(vec, len as i64, item, size, align);
}

pub extern "C" fn fol_rt_vec_insert(
    vec: *mut FolCVec,
    at: i64,
    item: *const u8,
    size: u64,
    align: u64,
) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        grow(vec, 1, size, align);
        change(vec, size, vec.len + 1, |items, size| {
            let at = at as usize * size;
            items.splice(at..at, element(item, size as u64).iter().copied());
        });
    }
}

pub extern "C" fn fol_rt_vec_remove(vec: *mut FolCVec, at: i64, out: *mut u8, size: u64) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        let removed: Vec<u8> = change(vec, size, vec.len - 1, |items, size| {
            let at = at as usize * size;
            items.drain(at..at + size).collect()
        });
        store(&removed, out);
    }
}

pub extern "C" fn fol_rt_vec_pop(vec: *mut FolCVec, out: *mut u8, size: u64) -> u8 {
    let len = unsafe { vec.as_ref() }.map_or(0, |vec| vec.len);
    if len > 0 {
        fol_rt_vec_remove(vec, len as i64 - 1, out, size);
    }
    u8::from(len > 0)
}

pub extern "C" fn fol_rt_vec_swap(vec: *mut FolCVec, a: i64, b: i64, size: u64) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        change(vec, size, vec.len, |items, size| {
            for byte in 0..size {
                items.swap(a as usize * size + byte, b as usize * size + byte);
            }
        });
    }
}

pub extern "C" fn fol_rt_vec_truncate(vec: *mut FolCVec, len: i64) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        vec.len = vec.len.min(len as u64);
    }
}

pub extern "C" fn fol_rt_vec_clear(vec: *mut FolCVec) {
    fol_rt_vec_truncate(vec, 0);
}

/// Publishes a full vector holding a copy of the given bytes.
fn publish(items: &[u8], count: u64, size: u64, align: u64, out: *mut FolCVec) {
    if let Some(out) = unsafe { out.as_mut() } {
        fol_rt_vec_new(size, align, count, out);
        out.len = count;
        store(items, out.ptr);
    }
}

pub extern "C" fn fol_rt_vec_slice(
    vec: *const FolCVec,
    start: i64,
    end: i64,
    size: u64,
    align: u64,
    out: *mut FolCVec,
) {
    let vec = unsafe { vec.as_ref() }.unwrap_or(&EMPTY_VEC);
    let len = vec.len as i64;
    // Negative bounds count from the end.
    let bound = |at: i64| (if at < 0 { at + len } else { at }).clamp(0, len) as u64;
    let (start, count) = (bound(start), bound(end).saturating_sub(bound(start)));
    let from = vec.ptr.wrapping_add((start * size) as usize);
    publish(element(from, count * size), count, size, align, out);
}

fn sort<T>(vec: *mut FolCVec, compare: impl FnMut(&T, &T) -> Ordering) {
    if let Some(vec) = unsafe { vec.as_mut() } {
        if vec.len > 0 {
            unsafe { std::slice::from_raw_parts_mut(vec.ptr.cast(), vec.len as usize) }
                .sort_by(compare);
        }
    }
}

pub extern "C" fn fol_rt_vec_sort_i64(vec: *mut FolCVec) {
    sort(vec, i64::cmp);
}

pub extern "C" fn fol_rt_vec_sort_u64(vec: *mut FolCVec) {
    sort(vec, u64::cmp);
}

/// Numbers in order, then the NaNs as they came.
pub extern "C" fn fol_rt_vec_sort_f64(vec: *mut FolCVec) {
    sort(vec, |a: &f64, b: &f64| {
        a.partial_cmp(b)
            .unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
    });
}

// Sets, maps, relations and recursions.

/// A stored key and the comparator that orders it.
#[derive(Clone)]
struct Key(Rc<Cell>, usize, Option<Cmp>);

impl Key {
    fn read(from: *const u8, size: u64, cmp: Option<Cmp>) -> Self {
        let mut cell = Cell([0; 320]);
        cell.0[..size as usize].copy_from_slice(element(from, size));
        Self(Rc::new(cell), size as usize, cmp)
    }

    fn bytes(&self) -> &[u8] {
        &self.0 .0[..self.1]
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.2 {
            Some(cmp) => cmp(self.0.ptr(), other.0.ptr()).cmp(&0),
            None => self.bytes().cmp(other.bytes()),
        }
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Key {}

/// A map from keys to the bytes of their values; sets have empty values.
#[derive(Clone)]
struct Map {
    key: (u64, u64),
    value: (u64, u64),
    cmp: Option<Cmp>,
    entries: BTreeMap<Key, Vec<u8>>,
    /// The keys by position, emptied by every change.
    listed: Vec<Key>,
}

impl Map {
    fn key(&self, from: *const u8) -> Key {
        Key::read(from, self.key.0, self.cmp)
    }
}

pub extern "C" fn fol_rt_map_new(
    size: u64,
    align: u64,
    value_size: u64,
    value_align: u64,
    cmp: Option<Cmp>,
) -> *mut u8 {
    leak(Map {
        key: (size, align),
        value: (value_size, value_align),
        cmp,
        entries: BTreeMap::new(),
        listed: Vec::new(),
    })
}

/// Writes an optional value: its flag, padding, then the value or zeros.
fn store_option(value: Option<&[u8]>, size: u64, out: *mut u8, offset: u64) {
    let mut item = vec![0; (offset + size) as usize];
    if let Some(value) = value {
        item[0] = 1;
        item[offset as usize..].copy_from_slice(value);
    }
    store(&item, out);
}

pub extern "C" fn fol_rt_map_insert_opt(
    map: *mut u8,
    key: *const u8,
    value: *const u8,
    out: *mut u8,
    offset: u64,
) {
    let Some(map) = lend::<Map>(map) else {
        return store_option(None, 0, out, offset);
    };
    let value = element(value, map.value.0).to_vec();
    map.listed.clear();
    let previous = map.entries.insert(map.key(key), value);
    store_option(previous.as_deref(), map.value.0, out, offset);
}

pub extern "C" fn fol_rt_map_insert(map: *mut u8, key: *const u8, value: *const u8) {
    fol_rt_map_insert_opt(map, key, value, null_mut(), 1);
}

pub extern "C" fn fol_rt_map_get(map: *mut u8, key: *const u8, out: *mut u8, offset: u64) {
    let Some(map) = lend::<Map>(map) else {
        return store_option(None, 0, out, offset);
    };
    let found = map.entries.get(&map.key(key));
    store_option(found.map(Vec::as_slice), map.value.0, out, offset);
}

pub extern "C" fn fol_rt_map_lookup(map: *mut u8, key: *const u8, out: *mut u8) {
    let map = lend::<Map>(map).unwrap();
    store(&map.entries[&map.key(key)], out);
}

pub extern "C" fn fol_rt_map_at(map: *mut u8, key: *const u8) -> *mut u8 {
    let map = lend::<Map>(map).unwrap();
    let key = map.key(key);
    map.entries.get_mut(&key).unwrap().as_mut_ptr()
}

pub extern "C" fn fol_rt_map_contains(map: *mut u8, key: *const u8) -> u8 {
    u8::from(lend::<Map>(map).is_some_and(|map| map.entries.contains_key(&map.key(key))))
}

pub extern "C" fn fol_rt_map_remove_entry(
    map: *mut u8,
    key: *const u8,
    out_key: *mut u8,
    out: *mut u8,
    offset: u64,
) -> u8 {
    let Some(map) = lend::<Map>(map) else {
        store_option(None, 0, out, offset);
        return 0;
    };
    map.listed.clear();
    let removed = map.entries.remove_entry(&map.key(key));
    if let Some((key, _)) = &removed {
        store(key.bytes(), out_key);
    }
    let value = removed.as_ref().map(|(_, value)| value.as_slice());
    store_option(value, map.value.0, out, offset);
    u8::from(removed.is_some())
}

pub extern "C" fn fol_rt_map_remove(map: *mut u8, key: *const u8, out: *mut u8, offset: u64) {
    fol_rt_map_remove_entry(map, key, null_mut(), out, offset);
}

pub extern "C" fn fol_rt_map_len(map: *mut u8) -> i64 {
    lend::<Map>(map).map_or(0, |map| map.entries.len() as i64)
}

pub extern "C" fn fol_rt_map_clear(map: *mut u8) {
    if let Some(map) = lend::<Map>(map) {
        map.listed.clear();
        map.entries.clear();
    }
}

pub extern "C" fn fol_rt_map_keys(map: *const u8, out: *mut FolCVec) {
    let Some(map) = lend::<Map>(map.cast_mut()) else {
        return publish(&[], 0, 0, 16, out);
    };
    let keys: Vec<&[u8]> = map.entries.keys().map(Key::bytes).collect();
    publish(&keys.concat(), keys.len() as u64, map.key.0, map.key.1, out);
}

pub extern "C" fn fol_rt_map_values(map: *const u8, out: *mut FolCVec) {
    let Some(map) = lend::<Map>(map.cast_mut()) else {
        return publish(&[], 0, 0, 16, out);
    };
    let values: Vec<&[u8]> = map.entries.values().map(Vec::as_slice).collect();
    let (size, align) = map.value;
    publish(&values.concat(), values.len() as u64, size, align, out);
}

pub extern "C" fn fol_rt_map_clone(map: *mut u8) -> *mut u8 {
    lend::<Map>(map).map_or(null_mut(), |map| leak(map.clone()))
}

pub extern "C" fn fol_rt_map_free(map: *mut u8) {
    release::<Map>(map);
}

pub extern "C" fn fol_rt_set_new(size: u64, align: u64, cmp: Option<Cmp>) -> *mut u8 {
    fol_rt_map_new(size, align, 0, 1, cmp)
}

/// A set keeps the first of equal elements, as a map keeps its key.
pub extern "C" fn fol_rt_set_insert(set: *mut u8, item: *const u8) {
    fol_rt_map_insert(set, item, null());
}

pub extern "C" fn fol_rt_set_get_at(set: *mut u8, at: i64, out: *mut u8) {
    let set = lend::<Map>(set).unwrap();
    if set.listed.is_empty() {
        set.listed = set.entries.keys().cloned().collect();
    }
    store(set.listed[at as usize].bytes(), out);
}

pub use fol_rt_map_clone as fol_rt_set_clone;
pub use fol_rt_map_contains as fol_rt_set_contains;
pub use fol_rt_map_free as fol_rt_set_free;
pub use fol_rt_map_len as fol_rt_set_len;

pub use fol_rt_map_contains as fol_rt_rel_has;
pub use fol_rt_map_free as fol_rt_rel_drop;
pub use fol_rt_map_len as fol_rt_rel_len;
pub use fol_rt_set_get_at as fol_rt_rel_get_at;

/// A recursion's rows: known, found in the last round, and found in this one.
struct Recursion {
    size: u64,
    cmp: Option<Cmp>,
    pairs: bool,
    stable: BTreeSet<Key>,
    stable_order: Vec<Key>,
    recent: BTreeSet<Key>,
    recent_order: Vec<Key>,
    next: Vec<Key>,
}

impl Recursion {
    fn has(&self, row: *const u8, among: &[&BTreeSet<Key>]) -> u8 {
        let row = Key::read(row, self.size, self.cmp);
        u8::from(among.iter().any(|rows| rows.contains(&row)))
    }
}

/// Orders rows by two signed words.
extern "C" fn cmp_pairs(a: *const u8, b: *const u8) -> i32 {
    let [a, b] = [a, b].map(|row| unsafe { row.cast::<[i64; 2]>().read() });
    a.cmp(&b) as i32
}

fn recursion(size: u64, cmp: Option<Cmp>, pairs: bool) -> *mut u8 {
    leak(Recursion {
        size,
        cmp,
        pairs,
        stable: BTreeSet::new(),
        stable_order: Vec::new(),
        recent: BTreeSet::new(),
        recent_order: Vec::new(),
        next: Vec::new(),
    })
}

pub extern "C" fn fol_rt_rec_new(size: u64, _align: u64, cmp: Option<Cmp>) -> *mut u8 {
    recursion(size, cmp, false)
}

pub extern "C" fn fol_rt_rec_new_i64_pair() -> *mut u8 {
    recursion(16, Some(cmp_pairs), true)
}

pub extern "C" fn fol_rt_rec_insert(rec: *mut u8, row: *const u8) {
    if let Some(rec) = lend::<Recursion>(rec) {
        if fol_rt_rec_contains(std::ptr::from_mut(rec).cast(), row) == 0 {
            rec.next.push(Key::read(row, rec.size, rec.cmp));
        }
    }
}

/// Recent rows are listed in order; those of a pair recursion as they came.
pub extern "C" fn fol_rt_rec_advance(rec: *mut u8) -> u8 {
    let Some(rec) = lend::<Recursion>(rec) else {
        return 0;
    };
    rec.stable.append(&mut rec.recent);
    rec.stable_order = rec.stable.iter().cloned().collect();
    rec.recent_order.clear();
    for row in rec.next.drain(..) {
        if rec.recent.insert(row.clone()) {
            rec.recent_order.push(row);
        }
    }
    if !rec.pairs {
        rec.recent_order.sort();
    }
    u8::from(!rec.recent.is_empty())
}

pub extern "C" fn fol_rt_rec_contains(rec: *mut u8, row: *const u8) -> u8 {
    lend::<Recursion>(rec).map_or(0, |rec| rec.has(row, &[&rec.stable, &rec.recent]))
}

pub extern "C" fn fol_rt_rec_stable_has(rec: *mut u8, row: *const u8) -> u8 {
    lend::<Recursion>(rec).map_or(0, |rec| rec.has(row, &[&rec.stable]))
}

pub extern "C" fn fol_rt_rec_recent_has(rec: *mut u8, row: *const u8) -> u8 {
    lend::<Recursion>(rec).map_or(0, |rec| rec.has(row, &[&rec.recent]))
}

pub extern "C" fn fol_rt_rec_stable_len(rec: *mut u8) -> i64 {
    lend::<Recursion>(rec).map_or(0, |rec| rec.stable.len() as i64)
}

pub extern "C" fn fol_rt_rec_recent_len(rec: *mut u8) -> i64 {
    lend::<Recursion>(rec).map_or(0, |rec| rec.recent.len() as i64)
}

pub extern "C" fn fol_rt_rec_recent_get_at(rec: *mut u8, at: i64, out: *mut u8) {
    let rec = lend::<Recursion>(rec).unwrap();
    store(rec.recent_order[at as usize].bytes(), out);
}

pub extern "C" fn fol_rt_rec_stable_get_at(rec: *mut u8, at: i64, out: *mut u8) {
    let rec = lend::<Recursion>(rec).unwrap();
    store(rec.stable_order[at as usize].bytes(), out);
}

pub extern "C" fn fol_rt_rec_complete(rec: *mut u8) -> *mut u8 {
    if rec.is_null() {
        return null_mut();
    }
    let rec = unsafe { Box::from_raw(rec.cast::<Recursion>()) };
    let rows = rec.stable.into_iter().chain(rec.recent).chain(rec.next);
    leak(Map {
        key: (rec.size, 1),
        value: (0, 1),
        cmp: rec.cmp,
        entries: rows.map(|row| (row, Vec::new())).collect(),
        listed: Vec::new(),
    })
}

pub extern "C" fn fol_rt_rec_drop(rec: *mut u8) {
    release::<Recursion>(rec);
}

// Counted blocks: strong and weak counts, size and alignment before the value.

fn counts<'a>(block: *mut u8) -> Option<&'a mut [i64; 4]> {
    (!block.is_null()).then(|| unsafe { &mut *block.sub(32).cast::<[i64; 4]>() })
}

pub extern "C" fn fol_rt_rc_new(size: u64, align: u64) -> *mut u8 {
    let align = power(align).max(32);
    let total = align + size;
    let block = unsafe { fol_rt_alloc(total, align).add(align as usize) };
    *counts(block).unwrap() = [1, 1, total as i64, align as i64];
    block
}

pub extern "C" fn fol_rt_rc_inc(block: *mut u8) {
    if let Some([strong, ..]) = counts(block) {
        *strong += 1;
    }
}

pub extern "C" fn fol_rt_rc_dec(block: *mut u8) -> u8 {
    counts(block).map_or(0, |[strong, ..]| {
        *strong -= 1;
        u8::from(*strong == 0)
    })
}

pub extern "C" fn fol_rt_rc_weak_downgrade(block: *mut u8) -> *mut u8 {
    if let Some([_, weak, ..]) = counts(block) {
        *weak += 1;
    }
    block
}

pub extern "C" fn fol_rt_rc_weak_upgrade(block: *mut u8) -> *mut u8 {
    match counts(block) {
        Some([strong, ..]) if *strong > 0 => {
            *strong += 1;
            block
        }
        _ => null_mut(),
    }
}

pub extern "C" fn fol_rt_rc_weak_dec(block: *mut u8) {
    if let Some([strong, weak, size, align]) = counts(block) {
        *weak -= 1;
        if (*strong, *weak) == (0, 0) {
            let base = unsafe { block.sub(*align as usize) };
            fol_rt_free(base, *size as u64, *align as u64);
        }
    }
}

pub use fol_rt_rc_dec as fol_rt_arc_dec;
pub use fol_rt_rc_inc as fol_rt_arc_inc;
pub use fol_rt_rc_new as fol_rt_arc_new;
pub use fol_rt_rc_weak_dec as fol_rt_arc_weak_dec;
pub use fol_rt_rc_weak_downgrade as fol_rt_arc_weak_downgrade;
pub use fol_rt_rc_weak_upgrade as fol_rt_arc_weak_upgrade;

// Handles.

/// A value held for a foreign owner, its open loans and its state.
struct Handle {
    value: Box<Cell>,
    size: usize,
    drop: Option<Visit>,
    loans: u64,
    written: bool,
    poisoned: bool,
}

/// The handles by domain and token, and the last token.
type Handles = (HashMap<(u64, usize), Handle>, usize);

static HANDLES: OnceLock<Mutex<Handles>> = OnceLock::new();

fn with_handle<T>(
    domain: u64,
    token: *mut u8,
    step: impl FnOnce(&mut Handle) -> Option<T>,
) -> Option<T> {
    let mut handles = HANDLES.get_or_init(Mutex::default).lock().unwrap();
    step(handles.0.get_mut(&(domain, token.addr()))?)
}

pub extern "C" fn fol_rt_abi_handle_adopt(
    domain: u64,
    source: *const u8,
    size: u64,
    align: u64,
    drop: Option<Visit>,
) -> *mut u8 {
    let possible = Layout::from_size_align(size as usize, align.max(1) as usize).is_ok();
    if !possible || (source.is_null() && size > 0) {
        return null_mut();
    }
    let mut value = Box::new(Cell::new());
    value.0[..size as usize].copy_from_slice(element(source, size));
    let handle = Handle {
        value,
        size: size as usize,
        drop,
        loans: 0,
        written: false,
        poisoned: false,
    };
    let mut handles = HANDLES.get_or_init(Mutex::default).lock().unwrap();
    handles.1 += 1;
    let token = handles.1;
    handles.0.insert((domain, token), handle);
    without_provenance_mut(token)
}

pub extern "C" fn fol_rt_abi_handle_lend(domain: u64, token: *mut u8) -> *const u8 {
    let lent = with_handle(domain, token, |handle| {
        let free = !handle.written && !handle.poisoned;
        handle.loans += u64::from(free);
        free.then(|| handle.value.ptr())
    });
    lent.unwrap_or(null())
}

pub extern "C" fn fol_rt_abi_handle_unlend(domain: u64, token: *mut u8) {
    with_handle(domain, token, |handle| {
        handle.loans = handle.loans.saturating_sub(1);
        Some(())
    });
}

pub extern "C" fn fol_rt_abi_handle_lend_mut(domain: u64, token: *mut u8) -> *mut u8 {
    let lent = with_handle(domain, token, |handle| {
        let free = !handle.written && !handle.poisoned && handle.loans == 0;
        handle.written |= free;
        free.then(|| handle.value.mut_ptr())
    });
    lent.unwrap_or(null_mut())
}

pub extern "C" fn fol_rt_abi_handle_unlend_mut(domain: u64, token: *mut u8, poisoned: u8) {
    with_handle(domain, token, |handle| {
        handle.written = false;
        handle.poisoned |= poisoned != 0;
        Some(())
    });
}

pub extern "C" fn fol_rt_abi_handle_take(
    domain: u64,
    token: *mut u8,
    out: *mut u8,
    poisoned: *mut u8,
) -> i32 {
    let mut handles = HANDLES.get_or_init(Mutex::default).lock().unwrap();
    let key = (domain, token.addr());
    let idle = |handle: &Handle| handle.loans == 0 && !handle.written;
    if !handles.0.get(&key).is_some_and(idle) {
        return 0;
    }
    let mut handle = handles.0.remove(&key).unwrap();
    store(&[u8::from(handle.poisoned)], poisoned);
    if !handle.poisoned && !out.is_null() {
        store(&handle.value.0[..handle.size], out);
    } else if let Some(drop) = handle.drop {
        drop(handle.value.mut_ptr());
    }
    1
}

// Integers of 128 bits and powers.

fn wide(low: u64, high: u64) -> u128 {
    u128::from(high) << 64 | u128::from(low)
}

fn store_wide(value: Option<u128>, out: *mut u8) {
    store(&value.unwrap_or_else(fault).to_le_bytes(), out);
}

/// The checked quotient or remainder, or the wrapped one without a check.
macro_rules! division {
    ($($name:ident = $type:ty, $checked:ident, $wrapping:ident;)*) => {
        $(pub extern "C" fn $name(
            low: u64,
            high: u64,
            by_low: u64,
            by_high: u64,
            checked: u8,
            out: *mut u8,
        ) {
            let (a, b) = (wide(low, high) as $type, wide(by_low, by_high) as $type);
            let result = match a.$checked(b) {
                None if b != 0 && checked == 0 => Some(a.$wrapping(b)),
                result => result,
            };
            store_wide(result.map(|value| value as u128), out);
        })*
    };
}

division! {
    fol_rt_i128_div = i128, checked_div, wrapping_div;
    fol_rt_i128_mod = i128, checked_rem, wrapping_rem;
    fol_rt_u128_div = u128, checked_div, wrapping_div;
    fol_rt_u128_mod = u128, checked_rem, wrapping_rem;
}

/// A checked power; beyond 32-bit exponents only 0, 1 and -1 have one.
macro_rules! power {
    ($base:expr, $exponent:expr) => {{
        let (base, exponent) = ($base, $exponent);
        match u32::try_from(exponent) {
            Ok(exponent) => base.checked_pow(exponent),
            Err(_) if exponent < 0 => None,
            Err(_) => base
                .checked_mul(base)
                .filter(|&square| square == base || square == 1)
                .map(|square| if exponent % 2 == 0 { square } else { base }),
        }
    }};
}

pub extern "C" fn fol_rt_pow_i64(base: i64, exponent: i64) -> i64 {
    power!(base, exponent).unwrap_or_else(fault)
}

#[allow(unused_comparisons)]
pub extern "C" fn fol_rt_pow_u64(base: u64, exponent: u64) -> u64 {
    power!(base, exponent).unwrap_or_else(fault)
}

pub extern "C" fn fol_rt_i128_pow(low: u64, high: u64, by_low: u64, by_high: u64, out: *mut u8) {
    let power = power!(wide(low, high) as i128, wide(by_low, by_high) as i128);
    store_wide(power.map(|value| value as u128), out);
}

#[allow(unused_comparisons)]
pub extern "C" fn fol_rt_u128_pow(low: u64, high: u64, by_low: u64, by_high: u64, out: *mut u8) {
    store_wide(power!(wide(low, high), wide(by_low, by_high)), out);
}

// Floating point.

macro_rules! float {
    ($($name:ident($($argument:ident),*) = $value:expr;)*) => {
        $(pub extern "C" fn $name($($argument: f64),*) -> f64 { $value })*
    };
}

float! {
    fol_rt_floor_f64(value) = value.floor();
    fol_rt_ceil_f64(value) = value.ceil();
    fol_rt_trunc_f64(value) = value.trunc();
    fol_rt_round_f64(value) = value.round();
    fol_rt_sqrt_f64(value) = value.sqrt();
    fol_rt_rem_f64(value, by) = value % by;
    fol_rt_copysign_f64(value, sign) = value.copysign(sign);
    fol_rt_mul_add_f64(value, by, add) = value.mul_add(by, add);
    fol_rt_next_after_f64(value, target) = match value.partial_cmp(&target) {
        Some(Ordering::Less) => value.next_up(),
        Some(Ordering::Greater) => value.next_down(),
        Some(Ordering::Equal) => target,
        None => f64::NAN,
    };
}

// Entry arguments.

static ARGUMENTS: OnceLock<Vec<String>> = OnceLock::new();

/// Keeps the first argument vector that is one.
pub extern "C" fn fol_rt_init_args(count: i32, values: *const *const c_char) {
    if count > 0 && !values.is_null() {
        ARGUMENTS.get_or_init(|| {
            let values = unsafe { std::slice::from_raw_parts(values, count as usize) };
            let text = |value: &*const c_char| unsafe { CStr::from_ptr(*value) }.to_string_lossy();
            values
                .iter()
                .map(|value| text(value).into_owned())
                .collect()
        });
    }
}

fn argument(index: u64) -> &'static str {
    &ARGUMENTS.get().unwrap()[index as usize + 1]
}

pub extern "C" fn fol_rt_entry_arg_i64(
    index: u64,
    min: i64,
    max: i64,
    _name: *const u8,
    _name_len: u64,
) -> i64 {
    let value = argument(index).parse().unwrap();
    assert!((min..=max).contains(&value));
    value
}

pub extern "C" fn fol_rt_entry_arg_u64(
    index: u64,
    max: u64,
    _name: *const u8,
    _name_len: u64,
) -> u64 {
    let value = argument(index).parse().unwrap();
    assert!(value <= max);
    value
}

pub extern "C" fn fol_rt_entry_arg_i128(index: u64, out: *mut u8) {
    let value: i128 = argument(index).parse().unwrap();
    store_wide(Some(value as u128), out);
}

pub extern "C" fn fol_rt_entry_arg_u128(index: u64, out: *mut u8) {
    store_wide(Some(argument(index).parse().unwrap()), out);
}

pub extern "C" fn fol_rt_entry_arg_bool(index: u64) -> u8 {
    let place = ["false", "0", "no", "off", "true", "1", "yes", "on"]
        .iter()
        .position(|text| *text == argument(index));
    u8::from(place.unwrap() >= 4)
}

pub extern "C" fn fol_rt_entry_arg_char(index: u64) -> u32 {
    argument(index).parse::<char>().unwrap().into()
}

pub extern "C" fn fol_rt_entry_arg_f64(
    index: u64,
    single: u8,
    _name: *const u8,
    _name_len: u64,
) -> f64 {
    let text = argument(index);
    match single {
        0 => text.parse().unwrap(),
        _ => text.parse::<f32>().unwrap().into(),
    }
}

pub extern "C" fn fol_rt_entry_arg_str(index: u64, out: *mut FolCStr) {
    let text = argument(index);
    let text = FolCStr {
        ptr: text.as_ptr(),
        len: text.len() as u64,
    };
    unsafe { out.write(text) };
}
