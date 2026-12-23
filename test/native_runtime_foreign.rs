//! Tests of the runtime's hooks behind C imports: buffers, lists and libraries
//! against models on the standard library, callbacks against what was lent.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[macro_use]
#[path = "native_runtime_common/mod.rs"]
mod common;

use common::layout::{FolCForeignList, FolCStr, FolCVec};
use common::{
    assert_no_leak, child_run, contained, run, run_child_case, scratch, Case, Rng, Visit,
};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Barrier, Mutex, MutexGuard, OnceLock, RwLock};

type Closure = [usize; 2];

api! {
    alloc = fol_rt_alloc(u64, u64) -> *mut u8;
    buffer_check = fol_rt_foreign_buffer_check(*const u8, i64, i64, u8, u64, u64) -> u64;
    buffer_copy = fol_rt_foreign_buffer_copy(*const u8, u64, u64, u64, *mut FolCVec);
    dynamic_available = fol_rt_dynamic_available(*const c_char, *const u8, u64) -> u8;
    dynamic_error = fol_rt_dynamic_error(*const c_char, *mut FolCStr);
    dynamic_generation = fol_rt_dynamic_generation() -> u64;
    dynamic_load = fol_rt_dynamic_load(*const c_char, *const u8, u64, *const c_char) -> u8;
    dynamic_publish = fol_rt_dynamic_publish(*mut u64, u64, *mut c_void) -> *mut c_void;
    dynamic_symbol = fol_rt_dynamic_symbol(*const c_char, *const u8, u64, *const c_char) -> *mut c_void;
    free = fol_rt_free(*mut u8, u64, u64);
    handles_new = fol_rt_foreign_handles_new(*const FolCVec, u8, *mut FolCForeignList);
    list_free = fol_rt_foreign_list_free(*mut c_void);
    strings_new = fol_rt_foreign_strings_new(*const FolCVec, u8, *const u8, u64, *mut FolCForeignList);
    text_list = fol_rt_foreign_text_list(*const *const c_char, *mut FolCVec);
    [unmodelled]
    attempt = fol_rt_logic_attempt(Visit, *mut u8) -> u8;
    begin = fol_rt_callback_begin(u64, *const u8, *const u8, *const u8, u64, *mut Closure);
    bind = fol_rt_callback_bind(*const u8, *const u8);
    context_new = fol_rt_callback_context_new() -> *mut u8;
    end = fol_rt_callback_end();
    enter = fol_rt_callback_enter(*const u8, *const Closure);
    foreign_abort = fol_rt_foreign_abort(*const u8, u64, u64) -> !;
    foreign_fault = fol_rt_foreign_fault(*const u8, u64, u64) -> !;
    keep = fol_rt_callback_keep(*const u8, *const u8, *const Closure);
    keep_table = fol_rt_callback_keep_table(*const u8, *mut u8, u64, u64);
    leave = fol_rt_callback_leave(u64);
    panic_div_zero = fol_rt_panic_div_zero() -> !;
    panic_msg = fol_rt_panic_msg(*const u8, u64) -> !;
    release = fol_rt_callback_release(*const u8);
    text_check = fol_rt_foreign_text_check(*const u8, u64, *const u8, u64);
}

/// The hooks that copy buffers and lists and open libraries.
mod model {
    use super::*;
    use std::alloc::{alloc_zeroed, dealloc, Layout};
    use std::collections::HashMap;

    fn layout(size: u64, align: u64) -> Layout {
        Layout::from_size_align(size as usize, align as usize).unwrap()
    }

    pub extern "C" fn fol_rt_alloc(size: u64, align: u64) -> *mut u8 {
        match size {
            0 => std::ptr::without_provenance_mut(align as usize),
            _ => unsafe { alloc_zeroed(layout(size, align)) },
        }
    }

    pub extern "C" fn fol_rt_free(block: *mut u8, size: u64, align: u64) {
        if size > 0 {
            unsafe { dealloc(block, layout(size, align)) };
        }
    }

    pub extern "C" fn fol_rt_foreign_buffer_check(
        pointer: *const u8,
        len: i64,
        capacity: i64,
        has_capacity: u8,
        size: u64,
        align: u64,
    ) -> u64 {
        let capacity = (has_capacity == 1).then_some(capacity);
        // An impossible alignment is taken for the next power of two.
        let align = align.max(1).next_power_of_two();
        let bytes = i128::from(len) * i128::from(size);
        match capacity {
            _ if pointer.is_null() => 1 + u64::from(len != 0),
            Some(..0) => 3,
            _ if len < 0 || bytes > i128::from(i64::MAX) => 4,
            Some(capacity) if len > capacity => 5,
            _ if pointer as u64 % align != 0 => 6,
            _ => 0,
        }
    }

    /// Publishes a copy of a sequence whose capacity is its length.
    fn publish<T: Copy>(items: &[T], count: u64, align: u64, out: *mut FolCVec) {
        let ptr = fol_rt_alloc(size_of_val(items) as u64, align);
        unsafe { ptr.cast::<T>().copy_from(items.as_ptr(), items.len()) };
        let vec = FolCVec {
            ptr,
            len: count,
            cap: count,
        };
        unsafe { out.write(vec) };
    }

    fn items<'a, T>(ptr: *const T, len: u64) -> &'a [T] {
        match len {
            0 => &[],
            _ => unsafe { std::slice::from_raw_parts(ptr, len as usize) },
        }
    }

    fn lossy(ptr: *const u8, len: u64) -> String {
        String::from_utf8_lossy(items(ptr, len)).into_owned()
    }

    pub extern "C" fn fol_rt_foreign_buffer_copy(
        pointer: *const u8,
        count: u64,
        size: u64,
        align: u64,
        out: *mut FolCVec,
    ) {
        let count = if pointer.is_null() { 0 } else { count };
        publish(items(pointer, count * size), count, align, out);
    }

    /// The addresses of a list and the strings behind them.
    type List = (Vec<*const u8>, Vec<CString>);

    fn publish_list(list: List, out: *mut FolCForeignList) {
        let owner = Box::into_raw(Box::new(list));
        let list = FolCForeignList {
            addresses: unsafe { (*owner).0.as_ptr() },
            owner: owner.cast(),
        };
        unsafe { out.write(list) };
    }

    pub extern "C" fn fol_rt_foreign_strings_new(
        texts: *const FolCVec,
        terminated: u8,
        _fault: *const u8,
        _fault_len: u64,
        out: *mut FolCForeignList,
    ) {
        let texts = unsafe { &*texts };
        let strings: Vec<CString> = items(texts.ptr.cast::<FolCStr>(), texts.len)
            .iter()
            .map(|text| CString::new(lossy(text.ptr, text.len)).unwrap())
            .collect();
        let mut addresses: Vec<*const u8> =
            strings.iter().map(|text| text.as_ptr().cast()).collect();
        addresses.extend((terminated == 1).then_some(null()));
        publish_list((addresses, strings), out);
    }

    pub extern "C" fn fol_rt_foreign_handles_new(
        handles: *const FolCVec,
        indirect: u8,
        out: *mut FolCForeignList,
    ) {
        let handles = unsafe { &*handles };
        let mut addresses = items(handles.ptr.cast::<*const u8>(), handles.len).to_vec();
        if indirect != 0 {
            for address in &mut addresses {
                *address = unsafe { *address.cast::<*const u8>() };
            }
        }
        publish_list((addresses, Vec::new()), out);
    }

    pub extern "C" fn fol_rt_foreign_list_free(owner: *mut c_void) {
        if !owner.is_null() {
            drop(unsafe { Box::from_raw(owner.cast::<List>()) });
        }
    }

    fn leaked_text(text: String) -> FolCStr {
        let text = Box::leak(text.into_bytes().into_boxed_slice());
        FolCStr {
            ptr: text.as_ptr(),
            len: text.len() as u64,
        }
    }

    pub extern "C" fn fol_rt_foreign_text_list(list: *const *const c_char, out: *mut FolCVec) {
        let texts: Vec<FolCStr> = (0..)
            .take_while(|_| !list.is_null())
            .map(|index| unsafe { *list.add(index) })
            .take_while(|text| !text.is_null())
            .map(|text| unsafe { CStr::from_ptr(text) }.to_string_lossy())
            .map(|text| leaked_text(text.into_owned()))
            .collect();
        publish(&texts, texts.len() as u64, 8, out);
    }

    extern "C" {
        fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
        fn dlerror() -> *const c_char;
    }

    /// The message of a library that does not open.
    pub fn open_error(path: &CStr) -> String {
        assert!(unsafe { dlopen(path.as_ptr(), 2) }.is_null());
        let message = unsafe { CStr::from_ptr(dlerror()) };
        message.to_string_lossy().into_owned()
    }

    /// The path and address of an import's library, and its last open error.
    type Import = (Option<(String, usize)>, String);

    /// The imports by alias, and the number of libraries opened so far.
    static OPENED: OnceLock<Mutex<(HashMap<String, Import>, u64)>> = OnceLock::new();

    fn opened() -> MutexGuard<'static, (HashMap<String, Import>, u64)> {
        OPENED.get_or_init(Mutex::default).lock().unwrap()
    }

    /// The library an import has open, after opening the path if it is another.
    fn open(alias: *const c_char, default: String, path: Option<String>) -> Option<usize> {
        let (imports, generation) = &mut *opened();
        let alias = unsafe { CStr::from_ptr(alias) }.to_string_lossy();
        let (open, error) = imports.entry(alias.into_owned()).or_default();
        match open {
            Some((known, library)) if path.as_ref().is_none_or(|path| path == known) => {
                return Some(*library);
            }
            _ => {}
        }
        let path = path.unwrap_or(default);
        let name = CString::new(path.clone()).ok()?;
        let library = unsafe { dlopen(name.as_ptr(), 2) };
        if library.is_null() {
            *error = open_error(&name);
            return None;
        }
        error.clear();
        *open = Some((path, library as usize));
        *generation += 1;
        Some(library as usize)
    }

    pub extern "C" fn fol_rt_dynamic_generation() -> u64 {
        opened().1
    }

    pub extern "C" fn fol_rt_dynamic_load(
        alias: *const c_char,
        default: *const u8,
        len: u64,
        path: *const c_char,
    ) -> u8 {
        if path.is_null() {
            return 0;
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .unwrap()
            .to_string();
        u8::from(open(alias, lossy(default, len), Some(path)).is_some())
    }

    pub extern "C" fn fol_rt_dynamic_available(
        alias: *const c_char,
        default: *const u8,
        len: u64,
    ) -> u8 {
        u8::from(open(alias, lossy(default, len), None).is_some())
    }

    pub extern "C" fn fol_rt_dynamic_error(alias: *const c_char, out: *mut FolCStr) {
        let alias = unsafe { CStr::from_ptr(alias) }.to_string_lossy();
        let error = opened().0.get(&*alias).map(|import| import.1.clone());
        unsafe { out.write(leaked_text(error.unwrap_or_default())) };
    }

    pub extern "C" fn fol_rt_dynamic_publish(
        cache: *mut u64,
        generation: u64,
        address: *mut c_void,
    ) -> *mut c_void {
        if opened().1 == generation {
            unsafe { cache.cast::<[u64; 2]>().write([generation, address as u64]) };
        }
        address
    }

    /// The address of a symbol, or null where the runtime faults.
    pub extern "C" fn fol_rt_dynamic_symbol(
        alias: *const c_char,
        default: *const u8,
        len: u64,
        symbol: *const c_char,
    ) -> *mut c_void {
        let library = open(alias, lossy(default, len), None);
        library.map_or(null_mut(), |library| unsafe {
            dlsym(library as *mut c_void, symbol)
        })
    }
}

const EMPTY_VEC: FolCVec = FolCVec {
    ptr: null_mut(),
    len: 0,
    cap: 0,
};

/// Addresses standing for callback sites and keepers.
static PLACES: [u8; 64] = [0; 64];

fn place(index: usize) -> *const u8 {
    &PLACES[index]
}

const LENT: u64 = 0;
const LENT_WITH_CONTEXT: u64 = 1;
const KEPT: u64 = 2;
const SYMBOL: &[u8] = b"qsort";

/// Starts a callback and returns the closure the runtime found for it.
fn begin(api: &Api, kind: u64, context: *const u8, site: usize, symbol: &[u8]) -> Closure {
    let mut found = [0; 2];
    let len = symbol.len() as u64;
    (api.begin)(kind, context, place(site), symbol.as_ptr(), len, &mut found);
    found
}

/// A routine of the runtime that the table does not hold.
fn helper(name: &str) -> *mut c_void {
    common::symbol(common::open(common::library::<Api>()), name)
}

/// Runs one whole callback and returns its closure.
fn called(api: &Api, kind: u64, context: *const u8, site: usize) -> Closure {
    let found = begin(api, kind, context, site, SYMBOL);
    (api.end)();
    found
}

fn lend(api: &Api, site: usize, closure: Closure) {
    (api.enter)(place(site), &closure);
}

#[test]
fn buffer_checks_match() {
    let cells = [0_u128; 4];
    let base = cells.as_ptr().cast::<u8>();
    let numbers = [
        0,
        1,
        2,
        7,
        8,
        1 << 32,
        i64::MAX / 8,
        i64::MAX / 8 + 1,
        i64::MAX,
        -1,
        i64::MIN,
    ];
    let mut codes = [0; 7];
    for pointer in [null(), base, base.wrapping_add(1), base.wrapping_add(4)] {
        for len in numbers {
            for capacity in numbers {
                for has_capacity in [0, 1] {
                    for size in [0, 1, 8, 24, u64::MAX] {
                        for align in [0, 1, 3, 4, 8, 16] {
                            let code = both(|api, _| {
                                (api.buffer_check)(
                                    pointer,
                                    len,
                                    capacity,
                                    has_capacity,
                                    size,
                                    align,
                                )
                            });
                            codes[code as usize] += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(codes.iter().all(|&count| count > 0), "{codes:?}");
}

#[test]
fn buffer_copies_match() {
    let source: Vec<u8> = (0..4096_u32).map(|index| (index * 7) as u8).collect();
    for (size, align) in [(1, 1), (8, 8), (24, 8), (64, 64), (0, 1), (3, 1)] {
        for count in [0, 1, 2, 17, 60] {
            for pointer in [source.as_ptr(), null()] {
                both(|api, _| {
                    let mut out = EMPTY_VEC;
                    (api.buffer_copy)(pointer, count, size, align, &mut out);
                    assert_eq!(out.ptr as u64 % align, 0);
                    let bytes = (out.len * size) as usize;
                    let copied = unsafe { std::slice::from_raw_parts(out.ptr, bytes) }.to_vec();
                    (api.free)(out.ptr, out.cap * size, align);
                    (out.len, out.cap, copied)
                });
            }
        }
    }
}

const TEXTS: [&[u8]; 7] = [
    b"",
    b"a",
    b"plain text",
    "accented \u{e9} \u{1f600}".as_bytes(),
    b"bad \xff\xfe utf-8 \xe2\x82",
    b"\xc3",
    b"0123456789012345678901234567890123456789012345678901234567890123456789",
];

fn texts_vec(texts: &[FolCStr]) -> FolCVec {
    FolCVec {
        ptr: texts.as_ptr().cast_mut().cast(),
        len: texts.len() as u64,
        cap: texts.len() as u64,
    }
}

fn text(bytes: &'static [u8]) -> FolCStr {
    FolCStr {
        ptr: bytes.as_ptr().cast_mut().cast(),
        len: bytes.len() as u64,
    }
}

const NO_LIST: FolCForeignList = FolCForeignList {
    addresses: null(),
    owner: null_mut(),
};

#[test]
fn string_lists_match_and_read_back() {
    for count in 0..=TEXTS.len() {
        let items: Vec<FolCStr> = TEXTS[..count].iter().copied().map(text).collect();
        for terminated in [0, 1] {
            both(|api, _| {
                let mut list = NO_LIST;
                (api.strings_new)(&texts_vec(&items), terminated, null(), 0, &mut list);
                let read: Vec<Vec<u8>> = (0..count)
                    .map(|index| {
                        let address = unsafe { *list.addresses.add(index) };
                        unsafe { CStr::from_ptr(address.cast()) }
                            .to_bytes()
                            .to_vec()
                    })
                    .collect();
                let mut listed = Vec::new();
                if terminated == 1 {
                    assert!(unsafe { *list.addresses.add(count) }.is_null());
                    listed = read_text_list(api, list.addresses.cast());
                    assert_eq!(listed, read);
                }
                (api.list_free)(list.owner);
                (read, listed)
            });
        }
    }
    both(|api, _| {
        (api.list_free)(null_mut());
        read_text_list(api, null())
    });
}

/// Copies a char ** into a text vector, reads it and releases it.
fn read_text_list(api: &Api, list: *const *const c_char) -> Vec<Vec<u8>> {
    let mut out = EMPTY_VEC;
    (api.text_list)(list, &mut out);
    assert_eq!(out.len, out.cap);
    let items = out.ptr.cast::<FolCStr>();
    let read = (0..out.len as usize)
        .map(|index| {
            let item = unsafe { &*items.add(index) };
            unsafe { std::slice::from_raw_parts(item.ptr.cast::<u8>(), item.len as usize) }.to_vec()
        })
        .collect();
    (api.free)(out.ptr, out.cap * 16, 8);
    read
}

#[test]
fn handle_lists_match() {
    let handles: Vec<*const u8> = (0..40).map(place).collect();
    let loans: Vec<*const *const u8> = handles.iter().map(std::ptr::from_ref).collect();
    for count in [0, 1, 2, 40] {
        for indirect in [0, 1, 255] {
            let items = FolCVec {
                ptr: if indirect == 0 {
                    handles.as_ptr().cast_mut().cast()
                } else {
                    loans.as_ptr().cast_mut().cast()
                },
                len: count,
                cap: count,
            };
            both(|api, _| {
                let mut list = NO_LIST;
                (api.handles_new)(&items, indirect, &mut list);
                let read =
                    unsafe { std::slice::from_raw_parts(list.addresses, count as usize) }.to_vec();
                assert_eq!(read, handles[..count as usize]);
                (api.list_free)(list.owner);
                read
            });
        }
    }
}

/// Random loans, returns and callbacks follow a stack of (site, closure).
fn exercise_loans(api: &Api, seed: u64, steps: usize) {
    let mut rng = Rng(seed);
    let mut loans: Vec<(usize, Closure)> = Vec::new();
    let mut running = 0;
    for step in 0..steps {
        match rng.below(8) {
            0..=2 => {
                let site = rng.below(6) as usize;
                let closure = [step, seed as usize];
                lend(api, site, closure);
                loans.push((site, closure));
            }
            3 => {
                let count = rng.below(4) as usize;
                (api.leave)(count as u64);
                loans.truncate(loans.len().saturating_sub(count));
            }
            4 if running > 0 => {
                (api.end)();
                running -= 1;
            }
            5 if loans.len() > 20 => {
                (api.leave)(u64::MAX);
                loans.clear();
            }
            6 => {
                // A caught fault ends the loans the attempt made.
                let nested = rng.below(12) as usize;
                let caught = contained(api.attempt, || {
                    for index in 0..nested {
                        lend(api, index % 6, [usize::MAX, index]);
                    }
                    (api.panic_div_zero)();
                });
                assert!(caught.is_none());
            }
            _ => {
                let site = rng.below(6) as usize;
                let expected = loans.iter().rev().find(|(owner, _)| *owner == site);
                if let Some((_, closure)) = expected {
                    let kind = rng.below(2);
                    assert_eq!(begin(api, kind, place(9), site, SYMBOL), *closure);
                    running += 1;
                }
            }
        }
    }
    (0..running + 2).for_each(|_| (api.end)());
    (api.leave)(loans.len() as u64);
}

#[test]
fn loans_follow_a_stack_per_thread() {
    std::thread::scope(|scope| {
        for thread in 0..8 {
            scope.spawn(move || {
                for round in 0..20 {
                    exercise_loans(&sides()[1], thread * 100 + round, 2000);
                }
            });
        }
    });
}

/// Short threads reuse the state ended threads left behind, starting empty.
#[test]
fn ended_threads_leave_nothing_behind() {
    let api = &sides()[1];
    for round in 0..400 {
        let found = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    // An outer loan must be the one found, never an older thread's.
                    (api.leave)(1);
                    lend(api, 1, [round, 1]);
                    let found = called(api, LENT, null(), 1);
                    lend(api, 2, [round, 2]);
                    begin(api, LENT, null(), 2, SYMBOL);
                    (api.keep)(place(20), place(2), &[round, 3]);
                    found
                })
                .join()
                .unwrap()
        });
        assert_eq!(found, [round, 1]);
    }
    (api.release)(place(20));
}

/// An attempt started inside a callback catches the faults of that callback.
#[test]
fn attempts_inside_callbacks_catch() {
    let api = &sides()[1];
    lend(api, 3, [1, 2]);
    let outer = contained(api.attempt, || {
        begin(api, LENT, null(), 3, SYMBOL);
        let inner = contained(api.attempt, || {
            lend(api, 3, [5, 6]);
            begin(api, LENT, null(), 3, SYMBOL);
            (api.end)();
            (api.panic_div_zero)();
        });
        assert!(inner.is_none());
        let found = called(api, LENT, null(), 3);
        (api.end)();
        found
    });
    assert_eq!(outer, Some([1, 2]));
    let again = contained(api.attempt, || (api.panic_div_zero)());
    assert!(again.is_none());
    (api.leave)(1);
}

#[test]
fn kept_closures_are_found_until_released() {
    let _contexts = CONTEXTS.read().unwrap();
    let api = &sides()[1];
    let context = (api.context_new)();
    let shared = (api.context_new)();
    for site in 0..200 {
        (api.keep)(context, place(site % 50), &[site, 1]);
        (api.keep)(shared, place(site % 50), &[site, 3]);
    }
    for site in 0..50 {
        assert_eq!(called(api, KEPT, context, site), [site + 150, 1]);
        assert_eq!(called(api, KEPT, shared, site), [site + 150, 3]);
    }
    // Releasing one keeper leaves the other's closures.
    (api.release)(context);
    (api.release)(context);
    for site in 0..50 {
        assert_eq!(called(api, KEPT, shared, site), [site + 150, 3]);
    }
    (api.bind)(place(40), shared);
    (api.bind)(place(40), place(41));
    (api.keep)(place(41), place(0), &[7, 7]);
    (api.keep)(place(40), place(0), &[8, 9]);
    assert_eq!(called(api, KEPT, place(41), 0), [7, 7]);
    assert_eq!(called(api, KEPT, place(40), 0), [8, 9]);
    (api.release)(place(40));
}

/// Each thread finds the closure it kept itself, whoever else used the keeper.
#[test]
fn kept_closures_belong_to_their_thread() {
    let api = &sides()[1];
    let barrier = Barrier::new(8);
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let barrier = &barrier;
            scope.spawn(move || {
                for round in 0..200 {
                    (api.keep)(place(30), place(1), &[thread, round * 2 + 1]);
                    barrier.wait();
                    assert_eq!(called(api, KEPT, place(30), 1), [thread, round * 2 + 1]);
                    barrier.wait();
                    if round % 8 == thread {
                        (api.release)(place(30));
                    }
                    barrier.wait();
                }
            });
        }
    });
}

/// Contexts created, used and released on many threads stay apart.
#[test]
fn threads_keep_and_release_contexts() {
    let _contexts = CONTEXTS.read().unwrap();
    std::thread::scope(|scope| {
        for thread in 0..8 {
            scope.spawn(move || {
                let api = &sides()[1];
                let mut rng = Rng(thread);
                let mut live: Vec<(*mut u8, Closure)> = Vec::new();
                for round in 0..4000 {
                    if live.len() < 20 {
                        let context = (api.context_new)();
                        let closure = [round, thread as usize * 2 + 1];
                        (api.keep)(context, place(3), &closure);
                        live.push((context, closure));
                    }
                    let picked = rng.below(live.len() as u64) as usize;
                    let (context, closure) = live[picked];
                    assert_eq!(called(api, KEPT, context, 3), closure);
                    if rng.below(2) == 0 {
                        (api.release)(context);
                        live.swap_remove(picked);
                    }
                }
                live.iter().for_each(|(context, _)| (api.release)(*context));
            });
        }
    });
}

/// Released keepers give their tables back, directly and through a binding.
#[test]
fn released_tables_are_freed() {
    let _contexts = CONTEXTS.read().unwrap();
    let api = &sides()[1];
    assert_no_leak(20_000, |round| {
        let keeper = place(50 + round % 2);
        let context = (api.context_new)();
        for owner in [keeper, context.cast_const()] {
            let table = (api.alloc)(1 << 15, 8);
            unsafe { table.write_bytes(1, 1 << 15) };
            (api.keep_table)(owner, table, 1 << 15, 8);
        }
        (api.bind)(keeper, context);
        (api.release)(keeper);
    });
}

#[test]
fn freed_lists_give_their_strings_back() {
    static LONG: [u8; 1 << 14] = [b'x'; 1 << 14];
    let api = &sides()[1];
    let items = [text(&LONG), text(b"short"), text(&LONG)];
    assert_no_leak(30_000, |_| {
        let mut list = NO_LIST;
        (api.strings_new)(&texts_vec(&items), 1, null(), 0, &mut list);
        (api.list_free)(list.owner);
    });
}

/// A thread that ended its state starts over with an empty one.
#[test]
fn ended_state_is_freed_and_reusable() {
    let api = &sides()[1];
    let end = helper("__fol_rt_thread_end");
    let end = unsafe { std::mem::transmute::<*mut c_void, extern "C" fn()>(end) };
    let live = |thread| {
        end();
        for round in 0..500 {
            for _ in 0..1 << 14 {
                lend(api, 5, [round, thread]);
                begin(api, LENT, null(), 5, SYMBOL);
            }
            end();
            assert!(contained(api.attempt, || (api.panic_div_zero)()).is_none());
        }
    };
    assert_no_leak(1, |_| {
        std::thread::scope(|scope| {
            scope.spawn(|| live(0));
            scope.spawn(|| live(1));
        });
    });
}

/// The runtime's owners of closure environments.
struct Environments {
    new: extern "C" fn(u64, u64) -> *mut u8,
    share: extern "C" fn(*mut u8),
    retain: extern "C" fn(*mut u8),
    drop: extern "C" fn(*mut u8),
}

/// A test environment: its drop routine, a counter of the drops, and a keeper.
#[repr(C)]
struct Captures {
    drop: Option<Visit>,
    drops: *const AtomicU64,
    keeper: *mut u8,
}

impl Environments {
    fn load() -> Self {
        type Create = extern "C" fn(u64, u64) -> *mut u8;
        type Unary = extern "C" fn(*mut u8);
        let unary = |name| unsafe { std::mem::transmute::<*mut c_void, Unary>(helper(name)) };
        Self {
            new: unsafe { std::mem::transmute::<*mut c_void, Create>(helper("fol_rt_arc_new")) },
            share: unary("fol_rt_arc_inc"),
            retain: unary("fol_rt_closure_retain"),
            drop: unary("fol_rt_closure_drop"),
        }
    }

    fn create(&self, drops: &AtomicU64, drop: Option<Visit>, keeper: *mut u8) -> *mut u8 {
        let env = (self.new)(size_of::<Captures>() as u64, 8);
        let captures = Captures {
            drop,
            drops,
            keeper,
        };
        unsafe { env.cast::<Captures>().write(captures) };
        env
    }
}

/// The strong count of a live environment.
fn owners(env: *mut u8) -> u64 {
    unsafe { AtomicU64::from_ptr(env.sub(32).cast()) }.load(Ordering::SeqCst)
}

/// Counts a drop and checks that the environment is still readable.
extern "C" fn count_drop(env: *mut u8) {
    let captures = unsafe { &*env.cast::<Captures>() };
    unsafe { &*captures.drops }.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn environments_count_their_owners() {
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    let dropped = || drops.load(Ordering::SeqCst);
    // Null and lent environments are left alone, whatever they point at.
    let words = [0x5555_u64; 8];
    let lent = words.as_ptr().cast::<u8>().wrapping_add(33).cast_mut();
    for env in [null_mut(), std::ptr::without_provenance_mut(1), lent] {
        (environments.retain)(env);
        (environments.drop)(env);
        (environments.drop)(env);
    }
    assert_eq!(words, [0x5555; 8]);
    let env = environments.create(&drops, Some(count_drop), null_mut());
    (environments.retain)(env);
    (environments.share)(env);
    assert_eq!(owners(env), 3);
    (environments.drop)(env);
    (environments.drop)(env);
    assert_eq!((owners(env), dropped()), (1, 0));
    (environments.drop)(env);
    assert_eq!(dropped(), 1);
    // Without a drop routine the block is only freed.
    (environments.drop)(environments.create(&drops, None, null_mut()));
    assert_eq!(dropped(), 1);
}

#[test]
fn dropped_environments_are_freed() {
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    assert_no_leak(100_000, |round| {
        let env = (environments.new)(1 << 14, 8);
        unsafe { env.write_bytes(0, 1 << 14) };
        if round % 2 == 0 {
            let captures = env.cast::<Captures>();
            unsafe { (*captures).drop = Some(count_drop) };
            unsafe { (*captures).drops = &drops };
        }
        (environments.drop)(env);
    });
    assert_eq!(drops.load(Ordering::SeqCst), 50_000);
}

#[test]
fn threads_share_environments() {
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    for round in 1..=300 {
        let env = environments.create(&drops, Some(count_drop), null_mut()) as usize;
        std::thread::scope(|scope| {
            for _ in 0..6 {
                (environments.retain)(env as *mut u8);
                scope.spawn(|| {
                    for _ in 0..50 {
                        (environments.retain)(env as *mut u8);
                        (environments.drop)(env as *mut u8);
                    }
                    (environments.drop)(env as *mut u8);
                });
            }
            (environments.drop)(env as *mut u8);
        });
        assert_eq!(drops.load(Ordering::SeqCst), round);
    }
}

/// The registry owns what it keeps: replacing and releasing give it up.
#[test]
fn kept_environments_are_owned() {
    let _contexts = CONTEXTS.read().unwrap();
    let api = &sides()[1];
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    let dropped = || drops.load(Ordering::SeqCst);
    let create = || environments.create(&drops, Some(count_drop), null_mut());
    let keeper = (api.context_new)();
    let (first, second) = (create(), create());
    let keep = |keeper, site, env: *mut u8| {
        (api.keep)(keeper, place(site), &[site, env as usize]);
    };
    keep(keeper, 0, first);
    keep(keeper, 1, first);
    keep(keeper, 0, first);
    assert_eq!(owners(first), 3);
    keep(keeper, 0, second);
    assert_eq!((owners(first), owners(second)), (2, 2));
    assert_eq!(called(api, KEPT, keeper, 0), [0, second as usize]);
    assert_eq!(owners(second), 2);
    // The registry holds the last owner of the first environment.
    (environments.drop)(first);
    assert_eq!((owners(first), dropped()), (1, 0));
    keep(keeper, 1, std::ptr::without_provenance_mut(1));
    assert_eq!(dropped(), 1);
    keep(keeper, 1, null_mut());
    // A bound context and another thread's closure are released too.
    let bound = (api.context_new)();
    (api.bind)(keeper, bound);
    keep(bound, 0, second);
    let address = second as usize;
    let shared = keeper as usize;
    on_a_thread(|| keep(shared as *mut u8, 0, address as *mut u8));
    assert_eq!(owners(second), 4);
    (api.release)(keeper);
    assert_eq!((owners(second), dropped()), (1, 1));
    (api.release)(keeper);
    (environments.drop)(second);
    assert_eq!(dropped(), 2);
}

/// Every one of many keepers gives up exactly what it kept.
#[test]
fn many_keepers_release_their_own_closures() {
    let api = &sides()[1];
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    let env = environments.create(&drops, Some(count_drop), null_mut());
    for sites in 1..4 {
        let keepers: Vec<*const u8> = (1..=1500)
            .map(|number| std::ptr::without_provenance(number * 0x1001))
            .collect();
        for keeper in &keepers {
            for site in 0..sites {
                (api.keep)(*keeper, place(site), &[site, env as usize]);
            }
        }
        for (released, keeper) in keepers.iter().enumerate() {
            let left = (keepers.len() - released) * sites;
            assert_eq!(owners(env), left as u64 + 1);
            (api.release)(*keeper);
        }
    }
    assert_eq!(owners(env), 1);
    (environments.drop)(env);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

/// Counts a drop, then uses the registry again under the keeper
/// whose release or replacement dropped it.
extern "C" fn reenter(env: *mut u8) {
    let api = &sides()[1];
    let captures = unsafe { &*env.cast::<Captures>() };
    count_drop(env);
    let table = (api.context_new)();
    (api.keep)(table, place(0), &[9, 1]);
    (api.keep)(captures.keeper, place(8), &[9, 9]);
    (api.release)(table);
    // The table the keeper held is still allocated while captures drop.
    assert_eq!(unsafe { captures.keeper.cast::<u64>().read() }, 0x1234);
}

#[test]
fn dropped_captures_may_use_the_registry() {
    let _contexts = CONTEXTS.write().unwrap();
    let api = &sides()[1];
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    for round in 0..200 {
        let keeper = (api.context_new)();
        unsafe { keeper.cast::<u64>().write(0x1234) };
        for site in 0..4 {
            for _ in 0..2 {
                let env = environments.create(&drops, Some(reenter), keeper);
                (api.keep)(keeper, place(site), &[site, env as usize]);
                (environments.drop)(env);
            }
        }
        assert_eq!(drops.load(Ordering::SeqCst), round * 8 + 4);
        (api.release)(keeper);
        assert_eq!(drops.load(Ordering::SeqCst), round * 8 + 8);
        // What the captures kept during the release outlives it.
        assert_eq!(called(api, KEPT, keeper, 8), [9, 9]);
        (api.release)(keeper);
    }
}

/// Threads keep, replace and release shared environments; every one is dropped
/// exactly once.
#[test]
fn threads_keep_shared_environments() {
    let api = &sides()[1];
    let environments = Environments::load();
    let drops = AtomicU64::new(0);
    for round in 1..=100 {
        let env = environments.create(&drops, Some(count_drop), null_mut()) as usize;
        std::thread::scope(|scope| {
            for thread in 0..6 {
                scope.spawn(move || {
                    let mut rng = Rng(round * 10 + thread);
                    for _ in 0..200 {
                        let keeper = place(56 + rng.below(3) as usize);
                        if rng.below(4) == 0 {
                            (api.release)(keeper);
                        } else {
                            let site = place(rng.below(3) as usize);
                            (api.keep)(keeper, site, &[1, env]);
                        }
                    }
                });
            }
        });
        (56..59).for_each(|keeper| (api.release)(place(keeper)));
        assert_eq!(owners(env as *mut u8), 1);
        (environments.drop)(env as *mut u8);
        assert_eq!(drops.load(Ordering::SeqCst), round);
    }
}

/// Held for reading by tests that create contexts, and for writing by the one
/// that uses the address of a released context.
static CONTEXTS: RwLock<()> = RwLock::new(());

/// Serializes the tests that open libraries, whose count is process-wide.
fn dynamic_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Two libraries that define pick, and a file that is no library.
fn samples() -> &'static [PathBuf; 3] {
    static SAMPLES: OnceLock<[PathBuf; 3]> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        let [one, two] = [1, 2].map(|number| {
            let source = scratch().join(format!("sample{number}.c"));
            let code = format!("int pick(void) {{ return {number}; }}\n");
            std::fs::write(&source, code).unwrap();
            let library = scratch().join(format!("libsample{number}.so"));
            run(Command::new("cc")
                .args(["-shared", "-fPIC", "-o"])
                .args([&library, &source]));
            library
        });
        let broken = scratch().join("libbroken.so");
        std::fs::write(&broken, "not a library").unwrap();
        [one, two, broken]
    })
}

fn c_path(path: &Path) -> CString {
    CString::new(path.to_str().unwrap()).unwrap()
}

fn error_text(api: &Api, alias: &CStr) -> String {
    let mut out = text(b"");
    (api.dynamic_error)(alias.as_ptr(), &mut out);
    let bytes = unsafe { std::slice::from_raw_parts(out.ptr.cast::<u8>(), out.len as usize) };
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The address of a symbol, or None where the lookup faults.
fn resolve(
    api: &Api,
    side: usize,
    alias: *const c_char,
    default: &[u8],
    symbol: &CStr,
) -> Option<u64> {
    let len = default.len() as u64;
    let find = || (api.dynamic_symbol)(alias, default.as_ptr(), len, symbol.as_ptr()) as u64;
    match side {
        0 => Some(find()).filter(|&address| address != 0),
        _ => contained(api.attempt, find),
    }
}

#[test]
fn libraries_open_alike() {
    let _turn = dynamic_turn();
    let [one, two, broken] = samples().each_ref().map(|path| c_path(path));
    let missing = c"/nonexistent/libnothing.so";
    let default = one.as_bytes();
    let aliases = [c"first", c"second", c"\xff\xfe"];
    let mut rng = Rng(5);
    let base = sides().each_ref().map(|api| (api.dynamic_generation)());
    for step in 0..3000 {
        let alias = aliases[rng.below(3) as usize].as_ptr();
        let operation = rng.below(9);
        let soname = if step % 50 < 25 {
            missing.to_bytes()
        } else {
            default
        };
        let (soname_ptr, soname_len) = (soname.as_ptr(), soname.len() as u64);
        both(|api, side| {
            let load = |path: *const c_char| {
                u64::from((api.dynamic_load)(alias, soname_ptr, soname_len, path))
            };
            let result = match operation {
                0 => load(one.as_ptr()),
                1 => load(two.as_ptr()),
                2 => load(broken.as_ptr()),
                3 => load(missing.as_ptr()),
                4 => load(null()),
                5 | 6 => u64::from((api.dynamic_available)(alias, soname_ptr, soname_len)),
                _ => resolve(api, side, alias, soname, c"pick").unwrap_or(0),
            };
            assert_eq!(resolve(api, side, alias, soname, c"absent"), None);
            let error = error_text(api, unsafe { CStr::from_ptr(alias) });
            (result, error, (api.dynamic_generation)() - base[side])
        });
    }
}

#[test]
fn library_names_are_checked() {
    let _turn = dynamic_turn();
    both(|api, _| {
        let name = b"lib\0.so";
        let refused = (api.dynamic_available)(c"nul".as_ptr(), name.as_ptr(), 7);
        let empty = (api.dynamic_available)(c"empty".as_ptr(), null(), 0);
        (
            refused,
            error_text(api, c"nul"),
            empty,
            error_text(api, c"empty"),
            error_text(api, c"never used"),
        )
    });
}

#[test]
fn stale_addresses_are_not_published() {
    let _turn = dynamic_turn();
    both(|api, _| {
        let mut cache = [0; 2];
        let generation = (api.dynamic_generation)();
        let address = 0x1000 as *mut c_void;
        for stale in [generation + 1, generation.wrapping_sub(1)] {
            let returned = (api.dynamic_publish)(cache.as_mut_ptr(), stale, address);
            assert_eq!((returned, cache), (address, [0, 0]));
        }
        (api.dynamic_publish)(cache.as_mut_ptr(), generation, address);
        (cache[0] == generation, cache[1])
    });
}

/// While one thread switches libraries, an address published for a generation
/// is always the address in the library opened for it.
#[test]
fn published_addresses_match_their_generation() {
    let _turn = dynamic_turn();
    let [one, two, _] = samples().each_ref().map(|path| c_path(path));
    let api = &sides()[1];
    let alias = c"switched".as_ptr() as usize;
    let resolve = || {
        let alias = alias as *const c_char;
        (api.dynamic_symbol)(alias, null(), 0, c"pick".as_ptr())
    };
    let load = |path: &CString| {
        let alias = alias as *const c_char;
        assert_eq!((api.dynamic_load)(alias, null(), 0, path.as_ptr()), 1);
    };
    load(&one);
    let first = resolve();
    let base = (api.dynamic_generation)();
    load(&two);
    let second = resolve();
    assert_eq!((api.dynamic_generation)(), base + 1);
    assert_ne!(first, second);
    let expected = [first as u64, second as u64];
    let (stop, published) = (AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let mut cache = [0; 2];
                    let generation = (api.dynamic_generation)();
                    (api.dynamic_publish)(cache.as_mut_ptr(), generation, resolve());
                    if cache[0] != 0 {
                        assert_eq!(cache[0], generation);
                        assert_eq!(cache[1], expected[((generation - base) % 2) as usize]);
                        published.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        for step in 0..3000 {
            load([&one, &two][step % 2]);
            // Usually wait for a publication before switching again.
            let before = published.load(Ordering::Relaxed);
            for _ in 0..(step % 4) * 1000 {
                if published.load(Ordering::Relaxed) > before {
                    break;
                }
                std::thread::yield_now();
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    assert!(published.load(Ordering::Relaxed) > 100);
}

extern "C" {
    fn fork() -> i32;
    fn waitpid(process: i32, status: *mut i32, options: i32) -> i32;
    fn signal(number: i32, handler: usize) -> usize;
}

/// Runs a step on a thread that then ends.
fn on_a_thread(step: impl FnOnce() + Send) {
    std::thread::scope(|scope| {
        scope.spawn(step);
    });
}

/// Faults that end the process with status 101.
const FAULTS: &[Case<Api>] = &[
    ("fault text", |api| {
        let message = b"count {} of {} is bad \xff";
        (api.foreign_fault)(message.as_ptr(), message.len() as u64, u64::MAX);
    }),
    ("fault text without a number", |api| {
        (api.foreign_fault)(b"plain {".as_ptr(), 7, 3);
    }),
    ("null text", |api| {
        (api.text_check)(null(), 3, b"unused".as_ptr(), 6)
    }),
    ("long text", |api| {
        (api.text_check)(place(0), i64::MAX as u64, b"unused".as_ptr(), 6)
    }),
    ("buffer alignment", |api| {
        (api.buffer_check)(place(0), 1, 0, 0, 1, u64::MAX);
    }),
    ("copy overflow", |api| {
        (api.buffer_copy)(place(0), 1 << 40, 1 << 40, 8, &mut { EMPTY_VEC });
    }),
    ("missing library", |api| {
        let name = b"libnothing\xff.so";
        (api.dynamic_symbol)(c"a".as_ptr(), name.as_ptr(), 14, c"pick".as_ptr());
    }),
    ("library name", |api| {
        (api.dynamic_symbol)(c"a".as_ptr(), b"x\0y".as_ptr(), 3, c"pick".as_ptr());
    }),
    ("missing symbol", |api| {
        let name = b"libc.so.6";
        (api.dynamic_symbol)(c"a".as_ptr(), name.as_ptr(), 9, c"no \xff symbol".as_ptr());
    }),
    ("after an ended callback", |api| {
        lend(api, 0, [1, 2]);
        called(api, LENT, null(), 0);
        (api.panic_div_zero)();
    }),
    ("callback running on an ended thread", |api| {
        for _ in 0..20 {
            on_a_thread(|| {
                lend(api, 0, [1, 2]);
                begin(api, LENT, null(), 0, SYMBOL);
            });
        }
        on_a_thread(|| (api.panic_div_zero)());
    }),
];

/// Failures that abort the process.
const ABORTS: &[Case<Api>] = &[
    ("abort text", |api| {
        let message = b"value {} and {} \xff";
        (api.foreign_abort)(message.as_ptr(), message.len() as u64, 42);
    }),
    ("abort inside an attempt", |api| {
        contained(api.attempt, || (api.foreign_abort)(b"{}".as_ptr(), 2, 0));
    }),
    ("text holding NUL", |api| {
        (api.text_check)(b"a\0b".as_ptr(), 3, b"refused {} text".as_ptr(), 15);
    }),
    ("list holding NUL", |api| {
        let items = [text(b"fine"), text(b"a\0b")];
        let fault = b"refused list";
        (api.strings_new)(&texts_vec(&items), 1, fault.as_ptr(), 12, &mut { NO_LIST });
    }),
    ("fault in a callback", |api| {
        lend(api, 0, [1, 2]);
        begin(api, LENT, null(), 0, b"sym\xffbol");
        (api.panic_div_zero)();
    }),
    ("text fault in a callback", |api| {
        lend(api, 0, [1, 2]);
        begin(api, LENT, null(), 0, SYMBOL);
        (api.panic_msg)(b"why".as_ptr(), 3);
    }),
    ("innermost callback is named", |api| {
        lend(api, 0, [1, 2]);
        begin(api, LENT, null(), 0, b"outer");
        begin(api, LENT, null(), 0, b"inner");
        begin(api, LENT, null(), 0, b"ended");
        (api.end)();
        (api.panic_div_zero)();
    }),
    ("callback inside an attempt", |api| {
        contained(api.attempt, || {
            contained(api.attempt, || {
                lend(api, 0, [1, 2]);
                begin(api, LENT, null(), 0, SYMBOL);
                (api.panic_div_zero)();
            })
        });
    }),
    ("callback faults to load", |api| {
        contained(api.attempt, || {
            lend(api, 0, [1, 2]);
            begin(api, LENT, null(), 0, SYMBOL);
            (api.dynamic_symbol)(c"a".as_ptr(), b"libno.so".as_ptr(), 8, c"pick".as_ptr());
        });
    }),
    ("null context", |api| {
        lend(api, 0, [1, 2]);
        begin(api, LENT_WITH_CONTEXT, null(), 0, SYMBOL);
    }),
    ("null kept context", |api| {
        begin(api, KEPT, null(), 0, b"sym\xffbol");
    }),
    ("never lent", |api| {
        lend(api, 1, [1, 2]);
        begin(api, LENT, null(), 0, SYMBOL);
    }),
    ("returned loan", |api| {
        lend(api, 0, [1, 2]);
        (api.leave)(1);
        begin(api, LENT, null(), 0, b"sym\xffbol");
    }),
    ("out of scope in an attempt", |api| {
        contained(api.attempt, || begin(api, LENT, null(), 0, SYMBOL));
    }),
    ("loan of another thread", |api| {
        lend(api, 0, [1, 2]);
        on_a_thread(|| {
            begin(api, LENT, null(), 0, SYMBOL);
        });
    }),
    ("loan of an ended thread", |api| {
        for _ in 0..20 {
            on_a_thread(|| lend(api, 0, [1, 2]));
        }
        on_a_thread(|| {
            begin(api, LENT, null(), 0, SYMBOL);
        });
    }),
    ("loan of a caught fault", |api| {
        contained(api.attempt, || {
            lend(api, 0, [1, 2]);
            (api.panic_div_zero)();
        });
        begin(api, LENT, null(), 0, SYMBOL);
    }),
    ("released closure", |api| {
        (api.keep)(place(1), place(0), &[1, 3]);
        (api.release)(place(1));
        begin(api, KEPT, place(1), 0, SYMBOL);
    }),
    ("closure released through a binding", |api| {
        (api.keep)(place(1), place(0), &[1, 3]);
        (api.bind)(place(2), place(1));
        (api.release)(place(2));
        begin(api, KEPT, place(1), 0, SYMBOL);
    }),
    ("kept at another site", |api| {
        (api.keep)(place(1), place(5), &[1, 3]);
        begin(api, KEPT, place(1), 0, SYMBOL);
    }),
    ("kept by another thread", |api| {
        (api.keep)(place(1), place(0), &[1, 3]);
        on_a_thread(|| {
            begin(api, KEPT, place(1), 0, SYMBOL);
        });
    }),
    ("kept by an ended thread", |api| {
        for _ in 0..20 {
            on_a_thread(|| (api.keep)(place(1), place(0), &[1, 3]));
        }
        on_a_thread(|| {
            begin(api, KEPT, place(1), 0, SYMBOL);
        });
    }),
    ("ignored abort signal", |api| {
        unsafe { signal(6, 1) };
        (api.foreign_abort)(b"text".as_ptr(), 4, 0);
    }),
    ("callback running across a fork", |api| {
        lend(api, 0, [1, 2]);
        begin(api, LENT, null(), 0, SYMBOL);
        let child = unsafe { fork() };
        if child != 0 {
            unsafe { waitpid(child, null_mut(), 0) };
        }
        (api.panic_div_zero)();
    }),
];

#[test]
fn fault_child() {
    run_child_case(FAULTS);
}

#[test]
fn abort_child() {
    run_child_case(ABORTS);
}

#[test]
fn faults_match_in_subprocesses() {
    for (case, _) in FAULTS {
        let (signal, _) = foreign_outcome("fault_child", case);
        assert_eq!(signal, None, "{case}");
    }
}

/// Runs a case with the C library's words about a missing library left out.
fn foreign_outcome(child: &str, case: &str) -> (Option<i32>, String) {
    let mut outcome = child_run::<Api>(child, case);
    for missing in [c"libnothing\u{fffd}.so", c"libno.so"] {
        let words = model::open_error(missing);
        outcome.stderr = outcome.stderr.replace(&words, "<dlerror>");
    }
    outcome.expect_fault("foreign_faults", case)
}

#[test]
fn aborts_match_in_subprocesses() {
    for (case, _) in ABORTS {
        let (signal, stderr) = foreign_outcome("abort_child", case);
        assert_eq!(signal, Some(6), "{case}: {stderr}");
    }
}

/// A waiting thread keeps its loans while others come and go.
#[test]
fn a_waiting_thread_keeps_its_state() {
    let api = &sides()[1];
    let (wake, asleep) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(move || {
            lend(api, 7, [11, 12]);
            asleep.recv().unwrap();
            let found = called(api, LENT, null(), 7);
            (api.leave)(1);
            found
        });
        for number in 0..200 {
            scope.spawn(move || lend(api, 7, [number, 0]));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        wake.send(()).unwrap();
        assert_eq!(waiting.join().unwrap(), [11, 12]);
    });
}
