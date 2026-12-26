//! Tests of the runtime's containers, reference counts, handles, integers and
//! entry arguments against a model on the standard library, and of its faults
//! against recorded ones.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[macro_use]
#[path = "native_runtime_common/mod.rs"]
mod common;

#[path = "native_runtime_containers/model.rs"]
mod model;

use common::expected::{expect, Digest};
use common::layout::{FolCStr, FolCVec};
use common::{contained, library, Case, Rng, Table, Visit};
use std::ffi::{c_char, CString, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

type Cmp = extern "C" fn(*const u8, *const u8) -> i32;

api! {
    abi_handle_adopt = fol_rt_abi_handle_adopt(u64, *const u8, u64, u64, Option<Visit>) -> *mut u8;
    abi_handle_lend = fol_rt_abi_handle_lend(u64, *mut u8) -> *const u8;
    abi_handle_lend_mut = fol_rt_abi_handle_lend_mut(u64, *mut u8) -> *mut u8;
    abi_handle_take = fol_rt_abi_handle_take(u64, *mut u8, *mut u8, *mut u8) -> i32;
    abi_handle_unlend = fol_rt_abi_handle_unlend(u64, *mut u8);
    abi_handle_unlend_mut = fol_rt_abi_handle_unlend_mut(u64, *mut u8, u8);
    alloc = fol_rt_alloc(u64, u64) -> *mut u8;
    arc_dec = fol_rt_arc_dec(*mut u8) -> u8;
    arc_inc = fol_rt_arc_inc(*mut u8);
    arc_new = fol_rt_arc_new(u64, u64) -> *mut u8;
    arc_weak_dec = fol_rt_arc_weak_dec(*mut u8);
    arc_weak_downgrade = fol_rt_arc_weak_downgrade(*mut u8) -> *mut u8;
    arc_weak_upgrade = fol_rt_arc_weak_upgrade(*mut u8) -> *mut u8;
    ceil_f64 = fol_rt_ceil_f64(f64) -> f64;
    copysign_f64 = fol_rt_copysign_f64(f64, f64) -> f64;
    entry_arg_bool = fol_rt_entry_arg_bool(u64) -> u8;
    entry_arg_char = fol_rt_entry_arg_char(u64) -> u32;
    entry_arg_f64 = fol_rt_entry_arg_f64(u64, u8, *const u8, u64) -> f64;
    entry_arg_i128 = fol_rt_entry_arg_i128(u64, *mut u8);
    entry_arg_i64 = fol_rt_entry_arg_i64(u64, i64, i64, *const u8, u64) -> i64;
    entry_arg_str = fol_rt_entry_arg_str(u64, *mut FolCStr);
    entry_arg_u128 = fol_rt_entry_arg_u128(u64, *mut u8);
    entry_arg_u64 = fol_rt_entry_arg_u64(u64, u64, *const u8, u64) -> u64;
    floor_f64 = fol_rt_floor_f64(f64) -> f64;
    free = fol_rt_free(*mut u8, u64, u64);
    i128_div = fol_rt_i128_div(u64, u64, u64, u64, u8, *mut u8);
    i128_mod = fol_rt_i128_mod(u64, u64, u64, u64, u8, *mut u8);
    i128_pow = fol_rt_i128_pow(u64, u64, u64, u64, *mut u8);
    init_args = fol_rt_init_args(i32, *const *const c_char);
    logic_attempt = fol_rt_logic_attempt(Visit, *mut u8) -> u8;
    map_at = fol_rt_map_at(*mut u8, *const u8) -> *mut u8;
    map_clear = fol_rt_map_clear(*mut u8);
    map_clone = fol_rt_map_clone(*mut u8) -> *mut u8;
    map_contains = fol_rt_map_contains(*mut u8, *const u8) -> u8;
    map_free = fol_rt_map_free(*mut u8);
    map_get = fol_rt_map_get(*mut u8, *const u8, *mut u8, u64);
    map_insert = fol_rt_map_insert(*mut u8, *const u8, *const u8);
    map_insert_opt = fol_rt_map_insert_opt(*mut u8, *const u8, *const u8, *mut u8, u64);
    map_keys = fol_rt_map_keys(*const u8, *mut FolCVec);
    map_len = fol_rt_map_len(*mut u8) -> i64;
    map_lookup = fol_rt_map_lookup(*mut u8, *const u8, *mut u8);
    map_new = fol_rt_map_new(u64, u64, u64, u64, Option<Cmp>) -> *mut u8;
    map_remove = fol_rt_map_remove(*mut u8, *const u8, *mut u8, u64);
    map_remove_entry = fol_rt_map_remove_entry(*mut u8, *const u8, *mut u8, *mut u8, u64) -> u8;
    map_values = fol_rt_map_values(*const u8, *mut FolCVec);
    mul_add_f64 = fol_rt_mul_add_f64(f64, f64, f64) -> f64;
    next_after_f64 = fol_rt_next_after_f64(f64, f64) -> f64;
    pow_i64 = fol_rt_pow_i64(i64, i64) -> i64;
    pow_u64 = fol_rt_pow_u64(u64, u64) -> u64;
    rc_dec = fol_rt_rc_dec(*mut u8) -> u8;
    rc_inc = fol_rt_rc_inc(*mut u8);
    rc_new = fol_rt_rc_new(u64, u64) -> *mut u8;
    rc_weak_dec = fol_rt_rc_weak_dec(*mut u8);
    rc_weak_downgrade = fol_rt_rc_weak_downgrade(*mut u8) -> *mut u8;
    rc_weak_upgrade = fol_rt_rc_weak_upgrade(*mut u8) -> *mut u8;
    realloc = fol_rt_realloc(*mut u8, u64, u64, u64) -> *mut u8;
    rec_advance = fol_rt_rec_advance(*mut u8) -> u8;
    rec_complete = fol_rt_rec_complete(*mut u8) -> *mut u8;
    rec_contains = fol_rt_rec_contains(*mut u8, *const u8) -> u8;
    rec_drop = fol_rt_rec_drop(*mut u8);
    rec_insert = fol_rt_rec_insert(*mut u8, *const u8);
    rec_new = fol_rt_rec_new(u64, u64, Option<Cmp>) -> *mut u8;
    rec_new_i64_pair = fol_rt_rec_new_i64_pair() -> *mut u8;
    rec_recent_get_at = fol_rt_rec_recent_get_at(*mut u8, i64, *mut u8);
    rec_recent_has = fol_rt_rec_recent_has(*mut u8, *const u8) -> u8;
    rec_recent_len = fol_rt_rec_recent_len(*mut u8) -> i64;
    rec_stable_get_at = fol_rt_rec_stable_get_at(*mut u8, i64, *mut u8);
    rec_stable_has = fol_rt_rec_stable_has(*mut u8, *const u8) -> u8;
    rec_stable_len = fol_rt_rec_stable_len(*mut u8) -> i64;
    rel_drop = fol_rt_rel_drop(*mut u8);
    rel_get_at = fol_rt_rel_get_at(*mut u8, i64, *mut u8);
    rel_has = fol_rt_rel_has(*mut u8, *const u8) -> u8;
    rel_len = fol_rt_rel_len(*mut u8) -> i64;
    rem_f64 = fol_rt_rem_f64(f64, f64) -> f64;
    round_f64 = fol_rt_round_f64(f64) -> f64;
    set_clone = fol_rt_set_clone(*mut u8) -> *mut u8;
    set_contains = fol_rt_set_contains(*mut u8, *const u8) -> u8;
    set_free = fol_rt_set_free(*mut u8);
    set_get_at = fol_rt_set_get_at(*mut u8, i64, *mut u8);
    set_insert = fol_rt_set_insert(*mut u8, *const u8);
    set_len = fol_rt_set_len(*mut u8) -> i64;
    set_new = fol_rt_set_new(u64, u64, Option<Cmp>) -> *mut u8;
    sqrt_f64 = fol_rt_sqrt_f64(f64) -> f64;
    trunc_f64 = fol_rt_trunc_f64(f64) -> f64;
    u128_div = fol_rt_u128_div(u64, u64, u64, u64, u8, *mut u8);
    u128_mod = fol_rt_u128_mod(u64, u64, u64, u64, u8, *mut u8);
    u128_pow = fol_rt_u128_pow(u64, u64, u64, u64, *mut u8);
    vec_clear = fol_rt_vec_clear(*mut FolCVec);
    vec_insert = fol_rt_vec_insert(*mut FolCVec, i64, *const u8, u64, u64);
    vec_new = fol_rt_vec_new(u64, u64, u64, *mut FolCVec);
    vec_pop = fol_rt_vec_pop(*mut FolCVec, *mut u8, u64) -> u8;
    vec_push = fol_rt_vec_push(*mut FolCVec, *const u8, u64, u64);
    vec_remove = fol_rt_vec_remove(*mut FolCVec, i64, *mut u8, u64);
    vec_reserve = fol_rt_vec_reserve(*mut FolCVec, i64, u64, u64);
    vec_slice = fol_rt_vec_slice(*const FolCVec, i64, i64, u64, u64, *mut FolCVec);
    vec_sort_f64 = fol_rt_vec_sort_f64(*mut FolCVec);
    vec_sort_i64 = fol_rt_vec_sort_i64(*mut FolCVec);
    vec_sort_u64 = fol_rt_vec_sort_u64(*mut FolCVec);
    vec_swap = fol_rt_vec_swap(*mut FolCVec, i64, i64, u64);
    vec_truncate = fol_rt_vec_truncate(*mut FolCVec, i64);
    [unmodelled]
    fma_soft = __fol_rt_fma_soft(f64, f64, f64) -> f64;
    panic_bounds = fol_rt_panic_bounds(i64, i64) -> !;
    panic_div_zero = fol_rt_panic_div_zero() -> !;
    panic_msg = fol_rt_panic_msg(*const u8, u64) -> !;
    panic_overflow = fol_rt_panic_overflow() -> !;
    panic_unwrap = fol_rt_panic_unwrap() -> !;
    panic_unwrap_err = fol_rt_panic_unwrap_err() -> !;
    panic_unwrap_opt = fol_rt_panic_unwrap_opt() -> !;
}

#[repr(C, align(256))]
struct Cell([u8; 320]);

impl Cell {
    fn new() -> Self {
        Self([0xa5; 320])
    }

    /// A value whose first bytes encode number little-endian.
    fn of(number: u64, size: usize) -> Self {
        let mut cell = Self::new();
        for (index, byte) in cell.0[..size].iter_mut().enumerate() {
            *byte = if index < 8 {
                number.to_le_bytes()[index]
            } else {
                (number % 7) as u8
            };
        }
        cell
    }

    fn ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    fn mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

const EMPTY_VEC: FolCVec = FolCVec {
    ptr: null_mut(),
    len: 0,
    cap: 0,
};

fn bytes(vec: &FolCVec, size: u64) -> Vec<u8> {
    let count = (vec.len * size) as usize;
    unsafe { std::slice::from_raw_parts(vec.ptr, count) }.to_vec()
}

fn release(api: &Api, vec: &FolCVec, size: u64, align: u64) {
    (api.free)(vec.ptr, vec.cap * size, align);
}

#[test]
fn vectors_match_on_random_operations() {
    let shapes: [(u64, u64); 12] = [
        (8, 8),
        (1, 1),
        (2, 2),
        (4, 4),
        (3, 1),
        (16, 16),
        (24, 8),
        (40, 8),
        (64, 64),
        (256, 256),
        (0, 1),
        (0, 64),
    ];
    for (shape, (size, align)) in shapes.into_iter().enumerate() {
        for round in 0..6 {
            let mut rng = Rng(shape as u64 * 100 + round);
            let mut vecs = [EMPTY_VEC; 2];
            let cap = [0, 0, 1, 3, 64, 200][round as usize];
            both(|api, side| (api.vec_new)(size, align, cap, &mut vecs[side]));
            for step in 0..1500 {
                let len = vecs[0].len as i64;
                let cell = Cell::of(rng.next(), size as usize);
                let (first, second) = (rng.next(), rng.next());
                let at = |random: u64, bound: i64| (random % bound.max(1) as u64) as i64;
                match rng.below(if step < 700 { 14 } else { 24 }) {
                    0..=8 => both(|api, side| {
                        (api.vec_push)(&mut vecs[side], cell.ptr(), size, align);
                        Vec::new()
                    }),
                    9 | 10 => both(|api, side| {
                        let index = at(first, len + 1);
                        (api.vec_insert)(&mut vecs[side], index, cell.ptr(), size, align);
                        Vec::new()
                    }),
                    11 if len > 0 => both(|api, side| {
                        (api.vec_swap)(&mut vecs[side], at(first, len), at(second, len), size);
                        Vec::new()
                    }),
                    12 => both(|api, side| {
                        let amount = first as i64 % 40;
                        (api.vec_reserve)(&mut vecs[side], amount, size, align);
                        Vec::new()
                    }),
                    13 | 14 => both(|api, side| {
                        let start = at(first, len + 8) - 4;
                        let end = at(second, len + 8) - 4;
                        let mut out = EMPTY_VEC;
                        (api.vec_slice)(&vecs[side], start, end, size, align, &mut out);
                        assert_eq!(out.ptr as u64 % align, 0);
                        let content = bytes(&out, size);
                        release(api, &out, size, align);
                        content
                    }),
                    15..=18 if len > 0 => both(|api, side| {
                        let mut out = Cell::new();
                        (api.vec_remove)(&mut vecs[side], at(first, len), out.mut_ptr(), size);
                        out.0.to_vec()
                    }),
                    19 if step % 9 == 0 => both(|api, side| {
                        (api.vec_truncate)(&mut vecs[side], at(first, len + 3));
                        Vec::new()
                    }),
                    20 if step % 50 == 0 => both(|api, side| {
                        (api.vec_clear)(&mut vecs[side]);
                        Vec::new()
                    }),
                    _ => both(|api, side| {
                        let mut out = Cell::new();
                        let popped = (api.vec_pop)(&mut vecs[side], out.mut_ptr(), size);
                        let mut result = out.0.to_vec();
                        result.push(popped);
                        result
                    }),
                };
                assert_eq!(vecs[0].len, vecs[1].len);
                assert_eq!(
                    vecs[0].cap, vecs[1].cap,
                    "size {size} align {align} step {step}"
                );
                assert_eq!(vecs[1].ptr as u64 % align, 0);
                if step % 16 == 0 {
                    assert_eq!(bytes(&vecs[0], size), bytes(&vecs[1], size));
                }
            }
            assert_eq!(bytes(&vecs[0], size), bytes(&vecs[1], size));
            both(|api, side| release(api, &vecs[side], size, align));
        }
    }
}

#[test]
fn null_vectors_match() {
    both(|api, _| {
        let cell = Cell::new();
        let mut out = Cell::new();
        let vec = null_mut();
        (api.vec_new)(8, 8, 4, vec);
        (api.vec_reserve)(vec, 5, 8, 8);
        (api.vec_push)(vec, cell.ptr(), 8, 8);
        (api.vec_insert)(vec, 3, cell.ptr(), 8, 8);
        (api.vec_remove)(vec, 3, out.mut_ptr(), 8);
        (api.vec_swap)(vec, 1, 2, 8);
        (api.vec_clear)(vec);
        (api.vec_truncate)(vec, -1);
        for sort in [api.vec_sort_i64, api.vec_sort_u64, api.vec_sort_f64] {
            sort(vec);
        }
        (api.vec_slice)(vec, 0, 2, 8, 8, null_mut());
        let mut sliced = EMPTY_VEC;
        (api.vec_slice)(vec, 0, 2, 8, 8, &mut sliced);
        let popped = (api.vec_pop)(vec, out.mut_ptr(), 8);
        (popped, out.0, sliced.len, sliced.cap, sliced.ptr as usize)
    });
}

#[test]
fn vector_sorts_match() {
    let mut rng = Rng(7);
    let special = [
        f64::NAN,
        -f64::NAN,
        0.0,
        -0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1.0,
    ]
    .map(f64::to_bits);
    for length in (0..70).chain([100, 1000, 5000]) {
        for pattern in 0..4 {
            let values: Vec<u64> = (0..length)
                .map(|index| match pattern {
                    0 => rng.next(),
                    1 => rng.below(5),
                    2 => index,
                    _ => special[rng.below(7) as usize],
                })
                .collect();
            for kind in 0..3 {
                both(|api, _| {
                    let mut copy = values.clone();
                    let mut vec = FolCVec {
                        ptr: copy.as_mut_ptr().cast(),
                        len: length as _,
                        cap: length as _,
                    };
                    [api.vec_sort_i64, api.vec_sort_u64, api.vec_sort_f64][kind](&mut vec);
                    copy
                });
            }
        }
    }
}

extern "C" fn cmp_i64(a: *const u8, b: *const u8) -> i32 {
    let read = |p: *const u8| unsafe { p.cast::<i64>().read() };
    read(a).cmp(&read(b)) as i32
}

extern "C" fn cmp_aligned64(a: *const u8, b: *const u8) -> i32 {
    assert_eq!(a as usize % 64, 0, "misaligned probe");
    assert_eq!(b as usize % 64, 0, "misaligned stored key");
    cmp_i64(b, a)
}

extern "C" fn cmp_text(a: *const u8, b: *const u8) -> i32 {
    let read = |p: *const u8| unsafe {
        let text = p.cast::<FolCStr>().read();
        std::slice::from_raw_parts(text.ptr, text.len as usize)
    };
    read(a).cmp(read(b)) as i32
}

extern "C" fn cmp_equal(_: *const u8, _: *const u8) -> i32 {
    0
}

/// Key layouts with comparators; None orders by raw bytes.
fn key_shapes() -> Vec<(u64, u64, Option<Cmp>)> {
    vec![
        (8, 8, Some(cmp_i64 as Cmp)),
        (8, 8, None),
        (1, 1, None),
        (3, 1, None),
        (12, 8, Some(cmp_i64)),
        (16, 16, None),
        (64, 64, Some(cmp_aligned64)),
        (200, 128, Some(cmp_i64)),
        (16, 8, Some(cmp_text)),
        (0, 1, None),
        (0, 32, Some(cmp_equal)),
    ]
}

/// A key cell. The (16, 8) layout belongs to string descriptors.
fn key_cell(number: u64, size: u64, align: u64) -> Cell {
    static WORDS: OnceLock<Vec<String>> = OnceLock::new();
    if (size, align) != (16, 8) {
        return Cell::of(number, size as usize);
    }
    let words = WORDS.get_or_init(|| {
        let mut rng = Rng(99);
        (0..4000)
            .map(|index| match index % 3 {
                0 => format!("key-{}", rng.below(100_000)),
                1 => "x".repeat(rng.below(40) as usize),
                _ => format!("é{}ß", rng.below(1000)),
            })
            .collect()
    });
    let word = &words[number as usize % words.len()];
    let mut cell = Cell::new();
    let text = FolCStr {
        ptr: word.as_ptr(),
        len: word.len() as u64,
    };
    unsafe { cell.mut_ptr().cast::<FolCStr>().write(text) };
    cell
}

fn set_content(api: &Api, set: *mut u8) -> Vec<Vec<u8>> {
    (0..(api.set_len)(set))
        .map(|index| {
            let mut out = Cell::new();
            (api.set_get_at)(set, index, out.mut_ptr());
            out.0.to_vec()
        })
        .collect()
}

#[test]
fn sets_match_on_random_operations() {
    for (shape, (size, align, cmp)) in key_shapes().into_iter().enumerate() {
        for range in [6, 300, 100_000] {
            let mut rng = Rng(shape as u64 * 1000 + range);
            let mut sets = [null_mut(); 2];
            both(|api, side| sets[side] = (api.set_new)(size, align, cmp));
            for step in 0..3000 {
                let key = key_cell(rng.below(range), size, align);
                both(|api, side| (api.set_contains)(sets[side], key.ptr()));
                both(|api, side| (api.set_insert)(sets[side], key.ptr()));
                both(|api, side| (api.set_len)(sets[side]));
                if step == 40 || step == 1500 {
                    both(|api, side| set_content(api, sets[side]));
                }
            }
            let content = both(|api, side| set_content(api, sets[side]));
            let copies = {
                let mut copies = [null_mut(); 2];
                both(|api, side| copies[side] = (api.set_clone)(sets[side]));
                copies
            };
            both(|api, side| (api.set_free)(sets[side]));
            assert_eq!(content, both(|api, side| set_content(api, copies[side])));
            both(|api, side| (api.set_free)(copies[side]));
        }
    }
    both(|api, _| {
        let cell = Cell::new();
        (api.set_insert)(null_mut(), cell.ptr());
        (api.set_free)(null_mut());
        let copy = (api.set_clone)(null_mut()).is_null();
        (
            copy,
            (api.set_len)(null_mut()),
            (api.set_contains)(null_mut(), cell.ptr()),
        )
    });
}

fn map_content(api: &Api, map: *mut u8, key: (u64, u64), value: (u64, u64)) -> [Vec<u8>; 2] {
    let mut keys = EMPTY_VEC;
    let mut values = EMPTY_VEC;
    (api.map_keys)(map, &mut keys);
    (api.map_values)(map, &mut values);
    assert_eq!(keys.ptr as u64 % key.1, 0);
    assert_eq!(values.ptr as u64 % value.1, 0);
    assert_eq!((keys.len, values.len), (keys.cap, values.cap));
    let content = [bytes(&keys, key.0), bytes(&values, value.0)];
    release(api, &keys, key.0, key.1);
    release(api, &values, value.0, value.1);
    content
}

#[test]
fn maps_match_on_random_operations() {
    let values: [(u64, u64); 6] = [(8, 8), (1, 1), (24, 8), (128, 64), (5, 4), (0, 1)];
    for (shape, (size, align, cmp)) in key_shapes().into_iter().enumerate() {
        for (value_shape, value) in values.into_iter().enumerate() {
            let range = [5, 400, 50_000][(shape + value_shape) % 3];
            let mut rng = Rng(shape as u64 * 100 + value_shape as u64);
            let mut maps = [null_mut(); 2];
            both(|api, side| maps[side] = (api.map_new)(size, align, value.0, value.1, cmp));
            for step in 0..3000 {
                let key = key_cell(rng.below(range), size, align);
                let item = Cell::of(rng.next(), value.0 as usize);
                let offset = value.1.max(1) * (1 + rng.below(3));
                let action = rng.below(if step < 1500 { 8 } else { 12 });
                both(|api, side| {
                    let map = maps[side];
                    let mut out = Cell::new();
                    let mut out_key = Cell::new();
                    let mut flag = 0;
                    match action {
                        0..=2 => (api.map_insert)(map, key.ptr(), item.ptr()),
                        3 | 4 => {
                            (api.map_insert_opt)(map, key.ptr(), item.ptr(), out.mut_ptr(), offset)
                        }
                        5 => (api.map_get)(map, key.ptr(), out.mut_ptr(), offset),
                        6 => flag = (api.map_contains)(map, key.ptr()),
                        7 => {
                            if (api.map_contains)(map, key.ptr()) == 1 {
                                (api.map_lookup)(map, key.ptr(), out.mut_ptr());
                                let slot = (api.map_at)(map, key.ptr());
                                unsafe { item.ptr().copy_to(slot, value.0 as usize) };
                            }
                        }
                        8 | 9 => (api.map_remove)(map, key.ptr(), out.mut_ptr(), offset),
                        _ => {
                            flag = (api.map_remove_entry)(
                                map,
                                key.ptr(),
                                out_key.mut_ptr(),
                                out.mut_ptr(),
                                offset,
                            )
                        }
                    }
                    (flag, (api.map_len)(map), out.0, out_key.0)
                });
                if step % 700 == 0 {
                    both(|api, side| map_content(api, maps[side], (size, align), value));
                }
                if step == 2500 {
                    both(|api, side| (api.map_clear)(maps[side]));
                }
            }
            let content = both(|api, side| map_content(api, maps[side], (size, align), value));
            let mut copies = [null_mut(); 2];
            both(|api, side| copies[side] = (api.map_clone)(maps[side]));
            both(|api, side| (api.map_free)(maps[side]));
            let copied = both(|api, side| map_content(api, copies[side], (size, align), value));
            assert_eq!(content, copied);
            both(|api, side| (api.map_free)(copies[side]));
        }
    }
}

#[test]
fn null_maps_and_misaligned_keys_match() {
    both(|api, _| {
        let cell = Cell::of(5, 8);
        let mut out = Cell::new();
        let map = null_mut();
        (api.map_insert)(map, cell.ptr(), cell.ptr());
        (api.map_insert_opt)(map, cell.ptr(), cell.ptr(), out.mut_ptr(), 8);
        (api.map_get)(map, cell.ptr(), out.mut_ptr(), 16);
        (api.map_remove)(map, cell.ptr(), out.mut_ptr(), 24);
        let removed = (api.map_remove_entry)(map, cell.ptr(), null_mut(), out.mut_ptr(), 8);
        (api.map_clear)(map);
        (api.map_free)(map);
        let mut keys = EMPTY_VEC;
        (api.map_keys)(map, &mut keys);
        let state = (keys.len, keys.cap, keys.ptr as usize);
        (api.map_clone)(map)
            .is_null()
            .then_some((removed, (api.map_len)(map), out.0, state))
    });
    both(|api, _| {
        let map = (api.map_new)(64, 64, 8, 8, Some(cmp_aligned64));
        let shifted = |number: u64| {
            let mut cell = Cell::new();
            let source = Cell::of(number, 64);
            cell.0[3..67].copy_from_slice(&source.0[..64]);
            cell
        };
        for number in 0..200 {
            let key = shifted(number * 7 % 200);
            let value = Cell::of(number, 8);
            (api.map_insert)(map, unsafe { key.ptr().add(3) }, value.ptr());
        }
        let probe = shifted(77);
        let mut out = Cell::new();
        (api.map_lookup)(map, unsafe { probe.ptr().add(3) }, out.mut_ptr());
        let content = map_content(api, map, (64, 64), (8, 8));
        (api.map_free)(map);
        (content, out.0)
    });
}

type Row = [u8; 320];

/// Every positional row of a recursion's stable and recent halves.
fn rec_content(api: &Api, rec: *mut u8) -> [Vec<Row>; 2] {
    let collect = |len: i64, get: extern "C" fn(*mut u8, i64, *mut u8)| {
        (0..len)
            .map(|index| {
                let mut out = Cell::new();
                get(rec, index, out.mut_ptr());
                out.0
            })
            .collect()
    };
    [
        collect((api.rec_stable_len)(rec), api.rec_stable_get_at),
        collect((api.rec_recent_len)(rec), api.rec_recent_get_at),
    ]
}

/// Inserts random rows over many rounds. The stable rows of a pair recursion
/// have no natural order; the order the runtime lists them in is recorded.
fn drive_recursion(
    seed: u64,
    range: u64,
    batch: u64,
    size: usize,
    pairs: bool,
    new: impl Fn(&Api) -> *mut u8,
) {
    let mut listed = Digest::new();
    let mut rng = Rng(seed);
    let mut recs = [null_mut(); 2];
    both(|api, side| recs[side] = new(api));
    let row = |rng: &mut Rng| {
        let mut cell = Cell::of(rng.below(range), size);
        if size == 16 {
            let second = (rng.below(range) as i64 - 3).to_le_bytes();
            cell.0[8..16].copy_from_slice(&second);
        }
        cell
    };
    for generation in 0..30 {
        let count = if generation % 9 == 8 {
            0
        } else {
            rng.below(batch) + 1
        };
        for _ in 0..count {
            let cell = row(&mut rng);
            both(|api, side| (api.rec_insert)(recs[side], cell.ptr()));
        }
        both(|api, side| (api.rec_advance)(recs[side]));
        for _ in 0..20 {
            let cell = row(&mut rng);
            both(|api, side| {
                let (rec, probe) = (recs[side], cell.ptr());
                [api.rec_contains, api.rec_stable_has, api.rec_recent_has]
                    .map(|has| has(rec, probe))
            });
        }
        both(|api, side| {
            let mut content = rec_content(api, recs[side]);
            if pairs {
                if side == 1 && generation % 5 == 4 {
                    let rows: Vec<&[u8]> = content[0].iter().map(|row| &row[..size]).collect();
                    listed.add(&rows.concat());
                }
                content[0].sort_unstable();
            }
            content
        });
    }
    if pairs {
        let key = format!("pairs below {range}, {batch} a round, seed {seed}");
        expect("containers_order", &key, &listed.to_string());
    }
    for _ in 0..batch {
        let cell = row(&mut rng);
        both(|api, side| (api.rec_insert)(recs[side], cell.ptr()));
    }
    let mut relations = [null_mut(); 2];
    both(|api, side| relations[side] = (api.rec_complete)(recs[side]));
    both(|api, side| {
        let relation = relations[side];
        let rows: Vec<Row> = (0..(api.rel_len)(relation))
            .map(|index| {
                let mut out = Cell::new();
                (api.rel_get_at)(relation, index, out.mut_ptr());
                assert_eq!((api.rel_has)(relation, out.ptr()), 1);
                out.0
            })
            .collect();
        (api.rel_drop)(relation);
        rows
    });
}

#[test]
fn recursions_match_on_random_rows() {
    for seed in 0..12 {
        for (range, batch) in [(2, 4), (4, 10), (30, 100), (300, 2000), (1 << 40, 300)] {
            drive_recursion(seed, range, batch, 16, true, |api| (api.rec_new_i64_pair)());
        }
    }
    let shapes = [
        (8, 8, Some(cmp_i64 as Cmp)),
        (16, 8, None),
        (3, 1, None),
        (64, 64, None),
    ];
    for (size, align, cmp) in shapes {
        for (range, batch) in [(5, 10), (500, 300)] {
            drive_recursion(size, range, batch, size as usize, false, |api| {
                (api.rec_new)(size, align, cmp)
            });
        }
    }
    both(|api, _| {
        for rec in [
            (api.rec_new_i64_pair)(),
            (api.rec_new)(8, 8, None),
            null_mut(),
        ] {
            (api.rec_drop)(rec);
        }
        let rec = null_mut();
        let cell = Cell::new();
        (api.rec_insert)(rec, cell.ptr());
        (
            (api.rec_advance)(rec),
            (api.rec_stable_len)(rec),
            (api.rec_complete)(rec).is_null(),
        )
    });
}

type Pairs = std::collections::BTreeSet<[i64; 2]>;

/// The rows a recursion reads or holds, as pairs.
fn pairs(rows: &[Row]) -> Vec<[i64; 2]> {
    let word = |row: &Row, at: usize| i64::from_le_bytes(row[at..at + 8].try_into().unwrap());
    rows.iter()
        .map(|row| [word(row, 0), word(row, 8)])
        .collect()
}

fn insert(api: &Api, rec: *mut u8, pair: [i64; 2]) {
    (api.rec_insert)(rec, pair.as_ptr().cast());
}

/// The rows of the relation a recursion ends in.
fn completed(api: &Api, rec: *mut u8) -> Pairs {
    let relation = (api.rec_complete)(rec);
    let rows = (0..(api.rel_len)(relation)).map(|index| {
        let mut pair = [0i64; 2];
        (api.rel_get_at)(relation, index, pair.as_mut_ptr().cast());
        pair
    });
    let rows = rows.collect();
    (api.rel_drop)(relation);
    rows
}

/// The pairs joined by an odd and by an even number of steps, by trying every
/// step until nothing new appears.
fn steps(edges: &Pairs) -> [Pairs; 2] {
    let mut found = [edges.clone(), Pairs::new()];
    loop {
        let before = found.clone();
        for side in 0..2 {
            for [from, middle] in edges {
                let rest = before[1 - side].range([*middle, i64::MIN]..=[*middle, i64::MAX]);
                found[side].extend(rest.map(|[_, to]| [*from, *to]));
            }
        }
        if found == before {
            return found;
        }
    }
}

/// Recursions close random graphs as generated clauses do: linearly, by
/// joining paths with paths, and as two relations that need each other.
#[test]
fn recursions_close_graphs() {
    let api = &sides()[1];
    let mut rng = Rng(77);
    for (nodes, count) in [(4, 4), (5, 25), (12, 20), (30, 45), (40, 70)] {
        let mut edges = Pairs::new();
        while (edges.len() as u64) < count {
            edges.insert([rng.below(nodes) as i64, rng.below(nodes) as i64]);
        }
        let expected = steps(&edges);
        let recursion = || {
            let rec = (api.rec_new_i64_pair)();
            edges.iter().for_each(|edge| insert(api, rec, *edge));
            rec
        };
        let extend = |rec, [middle, to]: [i64; 2]| {
            let steps = edges.iter().filter(|edge| edge[1] == middle);
            steps.for_each(|edge| insert(api, rec, [edge[0], to]));
        };
        let reach = recursion();
        while (api.rec_advance)(reach) != 0 {
            for pair in pairs(&rec_content(api, reach)[1]) {
                extend(reach, pair);
            }
        }
        let path = recursion();
        while (api.rec_advance)(path) != 0 {
            let [old, new] = rec_content(api, path).map(|rows| pairs(&rows));
            for left in old.iter().chain(&new) {
                for right in old.iter().chain(&new) {
                    let fresh = new.contains(left) || new.contains(right);
                    if fresh && left[1] == right[0] {
                        insert(api, path, [left[0], right[1]]);
                    }
                }
            }
        }
        let (odd, even) = (recursion(), (api.rec_new_i64_pair)());
        while (api.rec_advance)(odd) | (api.rec_advance)(even) != 0 {
            for (rec, other) in [(odd, even), (even, odd)] {
                for pair in pairs(&rec_content(api, other)[1]) {
                    extend(rec, pair);
                }
            }
        }
        let all: Pairs = expected[0].union(&expected[1]).copied().collect();
        assert_eq!(
            [reach, path].map(|rec| completed(api, rec)),
            [all.clone(), all]
        );
        assert_eq!([odd, even].map(|rec| completed(api, rec)), expected);
    }
}

#[test]
fn allocations_match_and_stay_disjoint() {
    std::thread::scope(|scope| {
        for thread in 0..8 {
            scope.spawn(move || allocation_stress(thread));
        }
    });
    both(|api, _| {
        let odd = (api.alloc)(0, 48) as usize;
        let empty = (api.realloc)(null_mut(), 0, 0, 8) as usize;
        (api.free)(null_mut(), 8, 8);
        (odd, empty)
    });
}

fn allocation_stress(seed: u64) {
    let api = &sides()[1];
    let mut rng = Rng(seed);
    let mut live: Vec<(*mut u8, u64, u64, u8)> = Vec::new();
    let sizes = [1, 16, 100, 1000, 5000, 70_000, 400_000];
    let check = |&(ptr, size, align, tag): &(*mut u8, u64, u64, u8)| {
        assert_eq!(ptr as u64 % align, 0);
        let content = unsafe { std::slice::from_raw_parts(ptr, size as usize) };
        assert!(
            content.iter().all(|&byte| byte == tag),
            "block of {size} was overwritten"
        );
    };
    for step in 0..6000 {
        let size = 1 + rng.below(sizes[rng.0 as usize % 7]);
        let align = 1 << rng.below(13);
        let tag = step as u8;
        let zeroed = |ptr: *mut u8, from: u64| {
            let fresh = unsafe {
                std::slice::from_raw_parts_mut(ptr.add(from as usize), (size - from) as usize)
            };
            assert!(
                fresh.iter().all(|&byte| byte == 0),
                "new bytes are not zero"
            );
        };
        if live.len() < 60 || rng.below(3) == 0 {
            let ptr = (api.alloc)(size, align);
            zeroed(ptr, 0);
            unsafe { ptr.write_bytes(tag, size as usize) };
            live.push((ptr, size, align, tag));
            continue;
        }
        let index = rng.below(live.len() as u64) as usize;
        let block = live.swap_remove(index);
        check(&block);
        if rng.below(2) == 0 {
            (api.free)(block.0, block.1, block.2);
            continue;
        }
        let ptr = (api.realloc)(block.0, block.1, size, block.2);
        let kept = size.min(block.1);
        check(&(ptr, kept, block.2, block.3));
        zeroed(ptr, kept);
        unsafe { ptr.write_bytes(tag, size as usize) };
        live.push((ptr, size, block.2, tag));
    }
    for block in live {
        check(&block);
        (api.free)(block.0, block.1, block.2);
    }
}

fn header(payload: *mut u8) -> [i64; 4] {
    unsafe { payload.sub(32).cast::<[i64; 4]>().read() }
}

#[test]
fn reference_counts_match() {
    let mut rng = Rng(11);
    for (size, align) in [
        (8, 8),
        (0, 1),
        (1, 1),
        (100, 16),
        (64, 128),
        (4096, 4096),
        (24, 0),
    ] {
        for atomic in [false, true] {
            let mut blocks = [null_mut(); 2];
            both(|api, side| {
                let new = if atomic { api.arc_new } else { api.rc_new };
                blocks[side] = new(size, align);
                assert_eq!(blocks[side] as u64 % align.max(32), 0);
                header(blocks[side])
            });
            let (mut strong, mut weak) = (1, 1);
            for _ in 0..500 {
                let action = rng.below(5);
                match action {
                    1 if strong == 0 => continue,
                    3 if weak == 1 => continue,
                    0 if strong == 0 => continue,
                    _ => {}
                }
                let result = both(|api, side| {
                    let block = blocks[side];
                    let (inc, dec, downgrade, upgrade, weak_dec) = if atomic {
                        (
                            api.arc_inc,
                            api.arc_dec,
                            api.arc_weak_downgrade,
                            api.arc_weak_upgrade,
                            api.arc_weak_dec,
                        )
                    } else {
                        (
                            api.rc_inc,
                            api.rc_dec,
                            api.rc_weak_downgrade,
                            api.rc_weak_upgrade,
                            api.rc_weak_dec,
                        )
                    };
                    let result = match action {
                        0 => {
                            inc(block);
                            0
                        }
                        1 => i32::from(dec(block)),
                        2 => i32::from(downgrade(block) == block),
                        3 => {
                            weak_dec(block);
                            0
                        }
                        _ => i32::from(upgrade(block) == block),
                    };
                    (result, header(block))
                });
                (strong, weak) = (result.1[0], result.1[1]);
            }
            both(|api, side| {
                for _ in 0..strong {
                    if atomic {
                        (api.arc_dec)(blocks[side])
                    } else {
                        (api.rc_dec)(blocks[side])
                    };
                }
                for _ in 0..weak {
                    if atomic {
                        (api.arc_weak_dec)(blocks[side])
                    } else {
                        (api.rc_weak_dec)(blocks[side])
                    };
                }
            });
        }
    }
    both(|api, _| {
        (api.rc_inc)(null_mut());
        (api.arc_inc)(null_mut());
        (api.rc_weak_dec)(null_mut());
        (api.arc_weak_dec)(null_mut());
        let nulls = [
            api.rc_weak_downgrade,
            api.rc_weak_upgrade,
            api.arc_weak_downgrade,
            api.arc_weak_upgrade,
        ];
        (
            nulls.map(|call| call(null_mut()).is_null()),
            (api.rc_dec)(null_mut()),
            (api.arc_dec)(null_mut()),
        )
    });
}

#[test]
fn atomic_counts_survive_contention() {
    let api = &sides()[1];
    for _ in 0..20 {
        let block = (api.arc_new)(8, 8) as usize;
        let last = AtomicU64::new(0);
        for _ in 1..8 {
            (api.arc_inc)(block as *mut u8);
        }
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let last = &last;
                scope.spawn(move || {
                    let block = block as *mut u8;
                    let mut rng = Rng(thread);
                    for _ in 0..5000 {
                        if rng.below(2) == 0 {
                            (api.arc_inc)(block);
                            assert_eq!((api.arc_dec)(block), 0);
                        } else {
                            let weak = (api.arc_weak_downgrade)(block);
                            assert_eq!((api.arc_weak_upgrade)(weak), block);
                            assert_eq!((api.arc_dec)(block), 0);
                            (api.arc_weak_dec)(weak);
                        }
                    }
                    last.fetch_add(u64::from((api.arc_dec)(block)), Ordering::SeqCst);
                });
            }
        });
        assert_eq!(
            last.load(Ordering::SeqCst),
            1,
            "exactly one thread sees the last release"
        );
        assert_eq!(header(block as *mut u8)[..2], [0, 1]);
        assert!((api.arc_weak_upgrade)(block as *mut u8).is_null());
        (api.arc_weak_dec)(block as *mut u8);
    }
}

static DROPS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

extern "C" fn drop_counted<const SIDE: usize>(value: *mut u8) {
    DROPS[SIDE].fetch_add(unsafe { value.cast::<u64>().read() }, Ordering::SeqCst);
}

extern "C" fn drop_faulting(value: *mut u8) {
    drop_counted::<1>(value);
    (sides()[1].panic_bounds)(3, 2);
}

#[test]
fn handles_match_on_random_operations() {
    let mut rng = Rng(21);
    let shapes: [(u64, u64); 5] = [(8, 8), (64, 64), (100, 4), (8, 0), (300, 256)];
    let mut live: Vec<[*mut u8; 2]> = Vec::new();
    for _ in 0..20_000 {
        let domain = 1 + rng.below(3);
        if live.len() < 5 || (live.len() < 400 && rng.below(6) == 0) {
            let cell = Cell::of(rng.below(1000), 320);
            let (size, align) = shapes[rng.below(5) as usize];
            let kind = rng.below(4);
            let mut tokens = [null_mut(); 2];
            both(|api, side| {
                let drop_fn = match (kind, side) {
                    (0, _) => None,
                    (_, 0) => Some(drop_counted::<0> as Visit),
                    (1, _) => Some(drop_faulting as Visit),
                    _ => Some(drop_counted::<1> as Visit),
                };
                tokens[side] = (api.abi_handle_adopt)(domain, cell.ptr(), size, align, drop_fn);
                tokens[side].is_null()
            });
            live.push(tokens);
            continue;
        }
        let tokens = live[rng.below(live.len() as u64) as usize];
        let action = rng.below(12);
        let poison = u8::from(rng.below(12) == 0);
        both(|api, side| {
            let token = tokens[side];
            let read = |value: *const u8| {
                (!value.is_null()).then(|| unsafe { value.cast::<u64>().read() })
            };
            let mut out = Cell::new();
            let mut poisoned = 9;
            let mut taken = -1;
            let mut value = None;
            match action {
                0..=2 => value = read((api.abi_handle_lend)(domain, token)),
                3..=5 => (api.abi_handle_unlend)(domain, token),
                6 | 7 => value = read((api.abi_handle_lend_mut)(domain, token)),
                8 | 9 => (api.abi_handle_unlend_mut)(domain, token, poison),
                10 => taken = (api.abi_handle_take)(domain, token, out.mut_ptr(), &mut poisoned),
                _ => taken = (api.abi_handle_take)(domain, token, null_mut(), &mut poisoned),
            }
            (
                value,
                taken,
                poisoned,
                out.0,
                DROPS[side].load(Ordering::SeqCst),
            )
        });
    }
    both(|api, _| {
        let cell = Cell::new();
        let adopt =
            |source, size, align| (api.abi_handle_adopt)(9, source, size, align, None).is_null();
        (
            adopt(null(), 8, 8),
            adopt(cell.ptr(), 8, 3),
            adopt(cell.ptr(), 1 << 63, 8),
            adopt(null(), 0, 8),
            (api.abi_handle_lend)(9, null_mut()).is_null(),
            (api.abi_handle_take)(9, null_mut(), null_mut(), null_mut()),
            (api.abi_handle_take)(9, usize::MAX as *mut u8, null_mut(), null_mut()),
        )
    });
}

#[test]
fn handles_are_exclusive_across_threads() {
    static DROPPED: AtomicU64 = AtomicU64::new(0);
    extern "C" fn count(_: *mut u8) {
        DROPPED.fetch_add(1, Ordering::SeqCst);
    }
    let api = &sides()[1];
    let zero = 0_u64;
    let source: *const u64 = &zero;
    let shared = (api.abi_handle_adopt)(77, source.cast(), 8, 8, Some(count)) as usize;
    let written = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for thread in 0..8_u64 {
            let written = &written;
            scope.spawn(move || {
                let shared = shared as *mut u8;
                for step in 0..3000 {
                    let slot = (api.abi_handle_lend_mut)(77, shared);
                    if !slot.is_null() {
                        unsafe { *slot.cast::<u64>() += 1 };
                        written.fetch_add(1, Ordering::SeqCst);
                        (api.abi_handle_unlend_mut)(77, shared, 0);
                    }
                    let value = thread << 32 | step;
                    let source: *const u64 = &value;
                    let own = (api.abi_handle_adopt)(78, source.cast(), 8, 8, Some(count));
                    let lent = (api.abi_handle_lend)(78, own);
                    assert_eq!(unsafe { *lent.cast::<u64>() }, value);
                    assert_eq!((api.abi_handle_take)(78, own, null_mut(), null_mut()), 0);
                    (api.abi_handle_unlend)(78, own);
                    assert_eq!((api.abi_handle_take)(78, own, null_mut(), null_mut()), 1);
                    assert_eq!((api.abi_handle_take)(78, own, null_mut(), null_mut()), 0);
                }
            });
        }
    });
    let mut total = 0_u64;
    let out: *mut u64 = &mut total;
    assert_eq!(
        (api.abi_handle_take)(77, shared as *mut u8, out.cast(), null_mut()),
        1
    );
    assert_eq!(total, written.load(Ordering::SeqCst));
    assert_eq!(DROPPED.load(Ordering::SeqCst), 8 * 3000);
}

fn wide(rng: &mut Rng) -> u128 {
    let value = u128::from(rng.next()) << 64 | u128::from(rng.next());
    match rng.below(8) {
        0 => value % 20,
        1 => (value % 20).wrapping_neg(),
        2 => 1 << (value % 128),
        3 => (1_u128 << (value % 128)).wrapping_sub(1),
        4 => i128::MIN as u128,
        5 => value,
        6 => value >> (value % 128),
        _ => ((value as i128) >> (value % 128)) as u128,
    }
}

#[test]
fn wide_integers_match() {
    let mut rng = Rng(31);
    let mut faults = 0;
    for _ in 0..200_000 {
        let (a, b) = (wide(&mut rng), wide(&mut rng));
        let checked = rng.below(2) as u8;
        let which = rng.below(4) as usize;
        let result = both(|api, _| {
            let routine = [api.i128_div, api.i128_mod, api.u128_div, api.u128_mod][which];
            contained(api.logic_attempt, || {
                let mut out = 0_u128;
                let target: *mut u128 = &mut out;
                routine(
                    a as u64,
                    (a >> 64) as u64,
                    b as u64,
                    (b >> 64) as u64,
                    checked,
                    target.cast(),
                );
                out
            })
        });
        faults += u32::from(result.is_none());
    }
    assert!(
        faults > 100,
        "the operands must reach the faults, got {faults}"
    );
}

#[test]
fn powers_match() {
    let mut rng = Rng(41);
    let mut finished = 0;
    for _ in 0..100_000 {
        let base = match rng.below(3) {
            0 => wide(&mut rng),
            1 => rng.below(40) as u128,
            _ => (rng.below(40) as i128 - 20) as u128,
        };
        let exp = match rng.below(12) {
            0 => wide(&mut rng),
            _ => u128::from(rng.below(130)),
        };
        both(|api, _| contained(api.logic_attempt, || (api.pow_i64)(base as i64, exp as i64)));
        both(|api, _| contained(api.logic_attempt, || (api.pow_u64)(base as u64, exp as u64)));
        for which in 0..2 {
            let result = both(|api, _| {
                let routine = [api.i128_pow, api.u128_pow][which];
                contained(api.logic_attempt, || {
                    let mut out = 0_u128;
                    let target: *mut u128 = &mut out;
                    routine(
                        base as u64,
                        (base >> 64) as u64,
                        exp as u64,
                        (exp >> 64) as u64,
                        target.cast(),
                    );
                    out
                })
            });
            finished += u32::from(result.is_some());
        }
    }
    assert!(finished > 20_000, "too few powers finish: {finished}");
}

fn float(rng: &mut Rng) -> f64 {
    let special = [
        0.0,
        -0.0,
        0.5,
        -0.5,
        1.0,
        -1.0,
        1.5,
        2.5,
        0.49999999999999994,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        4503599627370495.5,
        4503599627370496.0,
        9007199254740993.0,
        9.3e18,
        f64::from_bits(0x7ff0_0000_0000_0001),
    ];
    let bits = rng.next();
    match rng.below(6) {
        0 => special[bits as usize % special.len()],
        1 => (bits as i64 >> (bits % 60)) as f64 / 2.0,
        2 => f64::from_bits(bits >> 12 | (1000 + bits % 60) << 52),
        3 => f64::from_bits(bits & 0x800f_ffff_ffff_ffff),
        _ => f64::from_bits(bits),
    }
}

#[test]
fn float_operations_match() {
    let soft = sides()[1].fma_soft;
    let mut rng = Rng(51);
    for _ in 0..400_000 {
        let (a, b, c) = (float(&mut rng), float(&mut rng), float(&mut rng));
        for which in 0..5 {
            both(|api, _| {
                let routine = [
                    api.floor_f64,
                    api.ceil_f64,
                    api.trunc_f64,
                    api.round_f64,
                    api.sqrt_f64,
                ][which];
                let input = if which == 4 && a < 0.0 { -a } else { a };
                (which, a.to_bits(), routine(input).to_bits())
            });
        }
        for which in 0..3 {
            both(|api, _| {
                let routine = [api.rem_f64, api.copysign_f64, api.next_after_f64][which];
                (which, a.to_bits(), b.to_bits(), routine(a, b).to_bits())
            });
        }
        // Addends near the product exercise cancellation.
        let near = f64::from_bits((-(a * b)).to_bits().wrapping_add(rng.below(5)));
        for addend in [c, near] {
            let inputs = [a, b, addend].map(f64::to_bits);
            let result = both(|api, _| (inputs, (api.mul_add_f64)(a, b, addend).to_bits()));
            if !f64::from_bits(result.1).is_nan() {
                assert_eq!(
                    result.1,
                    soft(a, b, addend).to_bits(),
                    "software fma of {inputs:x?}"
                );
            } else {
                assert!(soft(a, b, addend).is_nan());
            }
        }
    }
}

fn argument_vector(values: &[OsString]) -> Vec<*const c_char> {
    std::iter::once(OsStr::new("program"))
        .chain(values.iter().map(OsString::as_os_str))
        .map(|value| {
            CString::new(value.as_bytes())
                .unwrap()
                .into_raw()
                .cast_const()
        })
        .collect()
}

/// Decimal texts at, just above and just below midpoints of adjacent f32s.
fn midpoint_texts() -> Vec<String> {
    let mut rng = Rng(61);
    let mut texts = Vec::new();
    for index in 0..400 {
        let low = match index {
            0 => 0,
            1 => 0x7f7f_ffff,
            2 => 0x007f_ffff,
            _ => rng.below(0x7f80_0000) as u32,
        };
        let high = if low == 0x7f7f_ffff {
            2_f64.powi(128)
        } else {
            f64::from(f32::from_bits(low + 1))
        };
        let middle = f64::from(f32::from_bits(low)) / 2.0 + high / 2.0;
        let exact = format!("{middle:.160}");
        let digits = exact.trim_end_matches('0').to_string();
        texts.push(digits.trim_end_matches('.').to_string());
        texts.push(format!("-{exact}{}1", "0".repeat(index % 50)));
        texts.push(format!("+{exact}e0"));
        let mut below = digits.into_bytes();
        while let Some(last) = below.pop() {
            if last.is_ascii_digit() && last != b'0' {
                below.push(last - 1);
                break;
            }
            below.push(if last == b'.' { b'.' } else { b'9' });
            if last == b'.' {
                below.pop();
                let whole: u128 = String::from_utf8(below).unwrap().parse().unwrap();
                below =
                    format!("{}.99999999999999999999999999999999999999999", whole - 1).into_bytes();
                break;
            }
        }
        let below = String::from_utf8(below).unwrap();
        texts.push(format!(
            "{below}{}",
            if below.contains('.') {
                "9999999999"
            } else {
                ".9999999"
            }
        ));
        let scientific = format!("{middle:.140e}");
        texts.push(scientific.clone());
        texts.push(scientific.replace('e', "00001E"));
        texts.push(format!(
            "{}{}",
            scientific.replace(['.', 'e'], "").len(),
            "e-45"
        ));
    }
    texts
}

#[test]
fn entry_arguments_match() {
    let integers = [
        "0",
        "-0",
        "+7",
        "007",
        "-1",
        "42",
        "9223372036854775807",
        "-9223372036854775808",
    ];
    let naturals = [
        "0",
        "+1",
        "18446744073709551615",
        "0000000000000000000000000000000000000000000001",
    ];
    let wide_signed = [
        "170141183460469231731687303715884105727",
        "-170141183460469231731687303715884105728",
        "-5",
    ];
    let wide_unsigned = ["340282366920938463463374607431768211455", "+0"];
    let booleans = ["true", "1", "yes", "on", "false", "0", "no", "off"];
    let characters: [&[u8]; 6] = [
        b"a",
        "é".as_bytes(),
        "€".as_bytes(),
        "🦀".as_bytes(),
        b"\xff",
        b" ",
    ];
    let mut floats: Vec<String> = [
        "1",
        "-0",
        ".5",
        "5.",
        "1e10",
        "1E-400",
        "1e999",
        "inf",
        "-INF",
        "nan",
        "infinity",
        "+3.25",
        "0.1",
        "1e-45",
        "7e-46",
        "3.4028236e38",
        "0e5",
    ]
    .map(String::from)
    .to_vec();
    floats.extend(midpoint_texts());

    let mut values: Vec<OsString> = Vec::new();
    let mut place = |texts: &mut dyn Iterator<Item = &[u8]>| {
        let start = values.len() as u64;
        values.extend(texts.map(|text| OsStr::from_bytes(text).to_owned()));
        start..values.len() as u64
    };
    let integers = place(&mut integers.iter().map(|text| text.as_bytes()));
    let naturals = place(&mut naturals.iter().map(|text| text.as_bytes()));
    let wide_signed = place(&mut wide_signed.iter().map(|text| text.as_bytes()));
    let wide_unsigned = place(&mut wide_unsigned.iter().map(|text| text.as_bytes()));
    let booleans = place(&mut booleans.iter().map(|text| text.as_bytes()));
    let characters = place(&mut characters.into_iter());
    let floats = place(&mut floats.iter().map(|text| text.as_bytes()));
    let texts = place(
        &mut [
            &b""[..],
            b"plain",
            "h\u{e9}".as_bytes(),
            b"bad \xf0\x9f end",
        ]
        .into_iter(),
    );

    let argv: &'static [*const c_char] = argument_vector(&values).leak();
    let decoy: &'static [*const c_char] = argument_vector(&[]).leak();
    both(|api, _| {
        (api.init_args)(0, decoy.as_ptr());
        (api.init_args)(3, null());
        (api.init_args)(argv.len() as i32, argv.as_ptr());
        (api.init_args)(1, decoy.as_ptr());
    });
    let name = "int[i64]";
    for index in integers {
        both(|api, _| (api.entry_arg_i64)(index, i64::MIN, i64::MAX, name.as_ptr(), 8));
    }
    for index in naturals {
        both(|api, _| (api.entry_arg_u64)(index, u64::MAX, null(), 0));
    }
    for (range, signed) in [(wide_signed, true), (wide_unsigned, false)] {
        for index in range {
            both(|api, _| {
                let mut out = 0_u128;
                let target: *mut u128 = &mut out;
                let parse = if signed {
                    api.entry_arg_i128
                } else {
                    api.entry_arg_u128
                };
                parse(index, target.cast());
                out
            });
        }
    }
    for index in booleans {
        both(|api, _| (api.entry_arg_bool)(index));
    }
    for index in characters {
        both(|api, _| (api.entry_arg_char)(index));
    }
    for index in floats {
        for single in [0, 1] {
            let text = &values[index as usize];
            both(|api, _| {
                (
                    text,
                    single,
                    (api.entry_arg_f64)(index, single, null(), 0).to_bits(),
                )
            });
        }
    }
    for index in texts {
        both(|api, _| {
            let mut out = FolCStr {
                ptr: null(),
                len: 0,
            };
            (api.entry_arg_str)(index, &mut out);
            unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
        });
    }
}

fn vec_of(api: &Api, count: u64) -> FolCVec {
    let mut vec = EMPTY_VEC;
    (api.vec_new)(8, 8, 4, &mut vec);
    for number in 0..count {
        (api.vec_push)(&mut vec, Cell::of(number, 8).ptr(), 8, 8);
    }
    vec
}

fn map_of(api: &Api) -> *mut u8 {
    let map = (api.map_new)(8, 8, 8, 8, None);
    (api.map_insert)(map, Cell::of(1, 8).ptr(), Cell::of(2, 8).ptr());
    map
}

fn set_count(payload: *mut u8, slot: usize, count: i64) {
    unsafe { payload.sub(32).cast::<i64>().add(slot).write(count) };
}

/// Operations that end the process, named for the child that runs them.
const FAULTS: &[Case<Api>] = &[
    ("overflow", |api| (api.panic_overflow)()),
    ("div_zero", |api| (api.panic_div_zero)()),
    ("bounds", |api| (api.panic_bounds)(-1, 5)),
    ("bounds_extreme", |api| {
        (api.panic_bounds)(i64::MIN, i64::MAX)
    }),
    ("unwrap", |api| (api.panic_unwrap)()),
    ("unwrap_opt", |api| (api.panic_unwrap_opt)()),
    ("unwrap_err", |api| (api.panic_unwrap_err)()),
    ("message", |api| (api.panic_msg)("it broke".as_ptr(), 8)),
    ("message_empty", |api| (api.panic_msg)("x".as_ptr(), 0)),
    ("message_null", |api| (api.panic_msg)(null(), 0)),
    ("message_branded", |api| {
        (api.panic_msg)("fol runtime fault: x".as_ptr(), 20)
    }),
    ("message_nearly_branded", |api| {
        (api.panic_msg)("fol runtime fault".as_ptr(), 17)
    }),
    ("message_nul", |api| (api.panic_msg)("a\0b".as_ptr(), 3)),
    ("alloc_layout", |api| {
        (api.alloc)(u64::MAX / 2, 4096);
    }),
    ("alloc_huge", |api| {
        (api.alloc)(1 << 60, 8);
    }),
    ("alloc_align", |api| {
        (api.alloc)(8, u64::MAX);
    }),
    ("realloc_huge", |api| {
        let block = (api.alloc)(8, 8);
        (api.realloc)(block, 8, 1 << 60, 8);
    }),
    ("vec_new_overflow", |api| {
        (api.vec_new)(1 << 40, 8, 1 << 40, &mut vec_of(api, 0))
    }),
    ("vec_reserve_overflow", |api| {
        (api.vec_reserve)(&mut vec_of(api, 3), i64::MAX, 8, 8)
    }),
    ("vec_push_null", |api| {
        (api.vec_push)(&mut vec_of(api, 3), null(), 8, 8)
    }),
    ("vec_insert_null", |api| {
        (api.vec_insert)(&mut vec_of(api, 3), 0, null(), 8, 8)
    }),
    ("vec_insert_past", |api| {
        (api.vec_insert)(&mut vec_of(api, 3), 4, Cell::new().ptr(), 8, 8)
    }),
    ("vec_insert_negative", |api| {
        (api.vec_insert)(&mut vec_of(api, 3), -1, Cell::new().ptr(), 8, 8)
    }),
    ("vec_remove_past", |api| {
        (api.vec_remove)(&mut vec_of(api, 3), 3, null_mut(), 8)
    }),
    ("vec_remove_negative", |api| {
        (api.vec_remove)(&mut vec_of(api, 3), -2, null_mut(), 8)
    }),
    ("vec_swap_first", |api| {
        (api.vec_swap)(&mut vec_of(api, 3), 9, 1, 8)
    }),
    ("vec_swap_second", |api| {
        (api.vec_swap)(&mut vec_of(api, 3), 1, -9, 8)
    }),
    ("vec_truncate_negative", |api| {
        (api.vec_truncate)(&mut vec_of(api, 3), -1)
    }),
    ("set_new_size", |api| {
        (api.set_new)(u64::MAX, 8, None);
    }),
    ("set_new_layout", |api| {
        (api.set_new)(u64::MAX / 2, 4096, None);
    }),
    ("set_new_align", |api| {
        (api.set_new)(8, u64::MAX, None);
    }),
    ("set_insert_wide", |api| {
        (api.set_insert)((api.set_new)(1 << 32, 8, None), null())
    }),
    ("set_insert_aligned", |api| {
        (api.set_insert)((api.set_new)(0, 1 << 32, None), null())
    }),
    ("set_insert_null", |api| {
        (api.set_insert)((api.set_new)(8, 8, None), null())
    }),
    ("set_contains_null", |api| {
        (api.set_contains)((api.set_new)(8, 8, None), null());
    }),
    ("set_get_past", |api| {
        (api.set_get_at)((api.set_new)(8, 8, None), 0, null_mut())
    }),
    ("set_get_negative", |api| {
        (api.set_get_at)((api.set_new)(8, 8, None), -4, null_mut())
    }),
    ("set_get_no_set", |api| {
        (api.set_get_at)(null_mut(), 2, null_mut())
    }),
    ("map_new_value", |api| {
        (api.map_new)(8, 8, u64::MAX, 8, None);
    }),
    ("map_insert_null_key", |api| {
        (api.map_insert)(map_of(api), null(), Cell::new().ptr())
    }),
    ("map_insert_null_value", |api| {
        (api.map_insert)(map_of(api), Cell::new().ptr(), null())
    }),
    ("map_insert_offset", |api| {
        (api.map_insert_opt)(
            map_of(api),
            Cell::of(1, 8).ptr(),
            Cell::new().ptr(),
            Cell::new().mut_ptr(),
            0,
        )
    }),
    ("map_get_null", |api| {
        (api.map_get)(map_of(api), null(), Cell::new().mut_ptr(), 8)
    }),
    ("map_get_offset", |api| {
        (api.map_get)(
            map_of(api),
            Cell::of(1, 8).ptr(),
            Cell::new().mut_ptr(),
            1 << 63,
        )
    }),
    ("map_get_offset_end", |api| {
        (api.map_get)(
            map_of(api),
            Cell::of(1, 8).ptr(),
            Cell::new().mut_ptr(),
            (1 << 63) - 4,
        )
    }),
    ("map_at_null", |api| {
        (api.map_at)(map_of(api), null());
    }),
    ("map_at_missing", |api| {
        (api.map_at)(map_of(api), Cell::of(3, 8).ptr());
    }),
    ("map_at_no_map", |api| {
        (api.map_at)(null_mut(), null());
    }),
    ("map_lookup_null", |api| {
        (api.map_lookup)(map_of(api), null(), null_mut())
    }),
    ("map_lookup_missing", |api| {
        (api.map_lookup)(map_of(api), Cell::of(3, 8).ptr(), null_mut())
    }),
    ("map_lookup_no_map", |api| {
        (api.map_lookup)(null_mut(), null(), null_mut())
    }),
    ("map_remove_null", |api| {
        (api.map_remove)(map_of(api), null(), null_mut(), 8)
    }),
    ("map_remove_entry_null", |api| {
        (api.map_remove_entry)(map_of(api), null(), null_mut(), null_mut(), 8);
    }),
    ("map_contains_null", |api| {
        (api.map_contains)(map_of(api), null());
    }),
    ("rec_insert_null", |api| {
        (api.rec_insert)((api.rec_new)(8, 8, None), null())
    }),
    ("rec_pair_insert_null", |api| {
        (api.rec_insert)((api.rec_new_i64_pair)(), null())
    }),
    ("rec_contains_null", |api| {
        (api.rec_contains)((api.rec_new_i64_pair)(), null());
    }),
    ("rec_stable_has_null", |api| {
        (api.rec_stable_has)((api.rec_new)(8, 8, None), null());
    }),
    ("rec_recent_has_null", |api| {
        (api.rec_recent_has)((api.rec_new)(8, 8, None), null());
    }),
    ("rec_stable_get_past", |api| {
        (api.rec_stable_get_at)((api.rec_new_i64_pair)(), 0, null_mut())
    }),
    ("rec_recent_get_past", |api| {
        (api.rec_recent_get_at)((api.rec_new)(8, 8, None), 1, null_mut())
    }),
    ("rec_get_no_rec", |api| {
        (api.rec_recent_get_at)(null_mut(), -1, null_mut())
    }),
    ("rel_has_null", |api| {
        (api.rel_has)((api.rec_complete)((api.rec_new_i64_pair)()), null());
    }),
    ("rc_new_overflow", |api| {
        (api.rc_new)(u64::MAX, 8);
    }),
    ("arc_new_overflow", |api| {
        (api.arc_new)(u64::MAX, 8);
    }),
    ("rc_inc_overflow", |api| {
        let block = (api.rc_new)(8, 8);
        set_count(block, 0, i64::MAX);
        (api.rc_inc)(block);
    }),
    ("rc_weak_overflow", |api| {
        let block = (api.rc_new)(8, 8);
        set_count(block, 1, i64::MAX);
        (api.rc_weak_downgrade)(block);
    }),
    ("arc_inc_overflow", |api| {
        let block = (api.arc_new)(8, 8);
        set_count(block, 0, i64::MAX);
        (api.arc_inc)(block);
    }),
    ("arc_inc_dead", |api| {
        let block = (api.arc_new)(8, 8);
        set_count(block, 0, 0);
        (api.arc_inc)(block);
    }),
    ("arc_dec_underflow", |api| {
        let block = (api.arc_new)(8, 8);
        (api.arc_dec)(block);
        (api.arc_dec)(block);
    }),
    ("arc_weak_overflow", |api| {
        let block = (api.arc_new)(8, 8);
        set_count(block, 1, i64::MAX);
        (api.arc_weak_downgrade)(block);
    }),
    ("arc_weak_underflow", |api| {
        let block = (api.arc_new)(8, 8);
        set_count(block, 1, 0);
        (api.arc_weak_dec)(block);
    }),
    ("i128_div_zero", |api| {
        (api.i128_div)(1, 0, 0, 0, 1, Cell::new().mut_ptr())
    }),
    ("i128_mod_zero", |api| {
        (api.i128_mod)(1, 0, 0, 0, 1, Cell::new().mut_ptr())
    }),
    ("i128_div_over", |api| {
        (api.i128_div)(0, 1 << 63, !0, !0, 1, Cell::new().mut_ptr())
    }),
    ("i128_mod_over", |api| {
        (api.i128_mod)(0, 1 << 63, !0, !0, 1, Cell::new().mut_ptr())
    }),
    ("u128_div_zero", |api| {
        (api.u128_div)(1, 0, 0, 0, 1, Cell::new().mut_ptr())
    }),
    ("u128_mod_zero", |api| {
        (api.u128_mod)(1, 0, 0, 0, 0, Cell::new().mut_ptr())
    }),
    ("u128_div_null", |api| {
        (api.u128_div)(1, 0, 1, 0, 1, null_mut())
    }),
    ("pow_i64_negative", |api| {
        (api.pow_i64)(2, -3);
    }),
    ("pow_i64_over", |api| {
        (api.pow_i64)(2, 63);
    }),
    ("pow_u64_over", |api| {
        (api.pow_u64)(2, 64);
    }),
    ("i128_pow_negative", |api| {
        (api.i128_pow)(2, 0, 0, 1 << 63, Cell::new().mut_ptr())
    }),
    ("i128_pow_over", |api| {
        (api.i128_pow)(2, 0, 127, 0, Cell::new().mut_ptr())
    }),
    ("u128_pow_over", |api| {
        (api.u128_pow)(2, 0, 128, 0, Cell::new().mut_ptr())
    }),
    ("sqrt_negative", |api| {
        (api.sqrt_f64)(-2.5);
    }),
    ("sqrt_smallest", |api| {
        (api.sqrt_f64)(-5e-324);
    }),
    ("sqrt_infinite", |api| {
        (api.sqrt_f64)(f64::NEG_INFINITY);
    }),
    ("process_arguments", |api| {
        let mut out = FolCStr {
            ptr: null(),
            len: 0,
        };
        for index in 0..2 {
            (api.entry_arg_str)(index, &mut out);
            let text = unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) };
            eprintln!("argument {}", String::from_utf8_lossy(text));
        }
        (api.entry_arg_str)(50, &mut out);
    }),
    ("arg_missing_last", |api| {
        (api.entry_arg_bool)(u64::MAX);
    }),
];

/// Argument texts each parser rejects.
const REJECTED: &[(&str, &[u8])] = &[
    ("i64", b""),
    ("i64", b"-"),
    ("i64", b"+"),
    ("i64", b"+-1"),
    ("i64", b"1x"),
    ("i64", b" 1"),
    ("i64", b"9223372036854775808"),
    ("i64", b"999999999999999999999999999999999999999999999"),
    ("i64", b"bad\xff"),
    ("i8", b"128"),
    ("i8", b"-129"),
    ("u64", b"-1"),
    ("u64", b"18446744073709551616"),
    ("u8", b"256"),
    ("i128", b"-"),
    ("i128", b"170141183460469231731687303715884105728"),
    ("u128", b"340282366920938463463374607431768211456"),
    ("u128", b"-0"),
    ("bool", b"TRUE"),
    ("bool", b""),
    ("bool", b"falsehood"),
    ("char", b""),
    ("char", b"ab"),
    ("char", b"\xff\xff"),
    ("f64", b""),
    ("f64", b"1.5 "),
    ("f64", b"1e"),
    ("f64", b"."),
    ("f32", b"0x1"),
];

fn parse_named(api: &Api, kind: &str) {
    let mut out = Cell::new();
    let name = "wanted";
    match kind {
        "i64" => drop((api.entry_arg_i64)(0, i64::MIN, i64::MAX, null(), 0)),
        "i8" => drop((api.entry_arg_i64)(0, -128, 127, name.as_ptr(), 6)),
        "u64" => drop((api.entry_arg_u64)(0, u64::MAX, null(), 0)),
        "u8" => drop((api.entry_arg_u64)(0, 255, name.as_ptr(), 6)),
        "i128" => (api.entry_arg_i128)(0, out.mut_ptr()),
        "u128" => (api.entry_arg_u128)(0, out.mut_ptr()),
        "bool" => drop((api.entry_arg_bool)(0)),
        "char" => drop((api.entry_arg_char)(0)),
        "f64" => drop((api.entry_arg_f64)(0, 0, null(), 0)),
        _ => drop((api.entry_arg_f64)(0, 1, null(), 0)),
    }
}

/// Runs one named case when a parent test spawned this binary for it.
#[test]
fn fault_child() {
    let Some(case) = std::env::var_os("FOL_CONTAINERS_CASE") else {
        return;
    };
    let library = std::env::var_os("FOL_CONTAINERS_LIB").unwrap();
    let api = Api::runtime(common::open(Path::new(&library)));
    let case = case.to_str().unwrap();
    if let Some(kind) = case.strip_prefix("arg:") {
        let argument = std::env::var_os("FOL_CONTAINERS_ARG");
        let argv = argument_vector(argument.as_slice()).leak();
        (api.init_args)(argv.len() as i32, argv.as_ptr());
        parse_named(&api, kind);
    } else {
        FAULTS
            .iter()
            .find(|(name, _)| *name == case)
            .expect("known case")
            .1(&api);
    }
    eprintln!("case {case} returned");
}

/// Runs a case in a child process and requires the recorded end.
fn assert_exit(case: &str, argument: Option<&OsStr>) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["fault_child", "--exact", "--nocapture"])
        .env("FOL_CONTAINERS_CASE", case)
        .env("FOL_CONTAINERS_LIB", library::<Api>())
        .env_remove("FOL_CONTAINERS_ARG")
        .env_remove("RUST_BACKTRACE");
    let mut key = case.to_string();
    if let Some(argument) = argument {
        command.env("FOL_CONTAINERS_ARG", argument);
        key.push_str(&format!(" \"{}\"", argument.as_bytes().escape_ascii()));
    }
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let Some(status @ (101 | 2)) = output.status.code() else {
        let signal = output.status.signal();
        panic!("case {key} did not fault: signal {signal:?}\n{stderr}");
    };
    expect(
        "containers_faults",
        &key,
        &format!("exit {status}\n{stderr}"),
    );
}

#[test]
fn faults_match_in_subprocesses() {
    for (case, _) in FAULTS {
        assert_exit(case, None);
    }
    for (kind, text) in REJECTED {
        assert_exit(&format!("arg:{kind}"), Some(OsStr::from_bytes(text)));
    }
    for kind in [
        "i64", "i8", "u64", "i128", "u128", "bool", "char", "f64", "f32",
    ] {
        assert_exit(&format!("arg:{kind}"), None);
    }
}

#[test]
fn attempts_nest_and_stay_on_their_thread() {
    std::thread::scope(|scope| {
        for thread in 0..8 {
            scope.spawn(move || {
                for step in 0..2000_i64 {
                    let api = &sides()[1];
                    let outer = contained(api.logic_attempt, || {
                        let inner = contained(api.logic_attempt, || {
                            let first =
                                contained(api.logic_attempt, || (api.pow_i64)(10, step % 25));
                            assert_eq!(first, 10_i64.checked_pow((step % 25) as u32));
                            (api.panic_bounds)(thread, step);
                        });
                        assert!(inner.is_none());
                        if step % 2 == 0 {
                            (api.panic_overflow)();
                        }
                        step
                    });
                    assert_eq!(outer, (step % 2 == 1).then_some(step));
                }
            });
        }
    });
}
