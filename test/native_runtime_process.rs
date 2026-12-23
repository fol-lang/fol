//! Tests of the pure-FOL runtime against process-wide events: exhausted memory,
//! forks and ending threads.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[macro_use]
#[path = "native_runtime_common/mod.rs"]
mod common;

use common::{child_run, contained, library, run_child_case, Case, Visit};
use fol_runtime::c_abi::{FolCStr, FolCVec};
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Barrier, Mutex};

type Closure = [usize; 2];
type Cmp = extern "C" fn(*const u8, *const u8) -> i32;

api! {
    adopt = fol_rt_abi_handle_adopt(u64, *const u8, u64, u64, Option<Visit>) -> *mut u8;
    alloc = fol_rt_alloc(u64, u64) -> *mut u8;
    attempt = fol_rt_logic_attempt(Visit, *mut u8) -> u8;
    concat = fol_rt_str_concat(*const u8, u64, *const u8, u64, *mut FolCStr);
    begin = fol_rt_callback_begin(u64, *const u8, *const u8, *const u8, u64, *mut Closure);
    context_new = fol_rt_callback_context_new() -> *mut u8;
    dynamic_error = fol_rt_dynamic_error(*const c_char, *mut FolCStr);
    dynamic_load = fol_rt_dynamic_load(*const c_char, *const u8, u64, *const c_char) -> u8;
    end = fol_rt_callback_end();
    enter = fol_rt_callback_enter(*const u8, *const Closure);
    free = fol_rt_free(*mut u8, u64, u64);
    index_insert = fol_rt_rel_index_insert(*mut u8, *const u8, *const u8);
    index_new_i64_key = fol_rt_rel_index_new_i64_key(u64, u64) -> *mut u8;
    keep = fol_rt_callback_keep(*const u8, *const u8, *const Closure);
    leave = fol_rt_callback_leave(u64);
    map_insert = fol_rt_map_insert(*mut u8, *const u8, *const u8);
    map_new = fol_rt_map_new(u64, u64, u64, u64, Option<Cmp>) -> *mut u8;
    panic_div_zero = fol_rt_panic_div_zero() -> !;
    realloc = fol_rt_realloc(*mut u8, u64, u64, u64) -> *mut u8;
    rec_insert = fol_rt_rec_insert(*mut u8, *const u8);
    rec_new = fol_rt_rec_new(u64, u64, Option<Cmp>) -> *mut u8;
    rec_new_i64_pair = fol_rt_rec_new_i64_pair() -> *mut u8;
    rel_add = fol_rt_rel_add(*mut u8, *const u8) -> u8;
    rel_new_i64_pair = fol_rt_rel_new_i64_pair() -> *mut u8;
    release = fol_rt_callback_release(*const u8);
    set_insert = fol_rt_set_insert(*mut u8, *const u8);
    set_new = fol_rt_set_new(u64, u64, Option<Cmp>) -> *mut u8;
    take = fol_rt_abi_handle_take(u64, *mut u8, *mut u8, *mut u8) -> i32;
    vec_push = fol_rt_vec_push(*mut FolCVec, *const u8, u64, u64);
}

type Start = extern "C" fn(*mut c_void) -> *mut c_void;

extern "C" {
    fn alarm(seconds: u32) -> u32;
    fn _exit(status: i32) -> !;
    fn fork() -> i32;
    fn getrlimit(resource: i32, limit: *mut [u64; 2]) -> i32;
    fn setrlimit(resource: i32, limit: *const [u64; 2]) -> i32;
    fn waitpid(process: i32, status: *mut i32, options: i32) -> i32;
    fn pthread_create(id: *mut usize, attr: *const c_void, start: Start, arg: *mut c_void) -> i32;
    fn pthread_join(id: usize, result: *mut *mut c_void) -> i32;
    fn pthread_self() -> usize;
    fn pthread_key_create(key: *mut u32, destructor: extern "C" fn(*mut c_void)) -> i32;
    fn pthread_setspecific(key: u32, value: *const c_void) -> i32;
}

static SITE: u8 = 0;
const ADDRESS_SPACE: i32 = 9;

fn lend(api: &Api, closure: Closure) {
    (api.enter)(&SITE, &closure);
}

fn begin(api: &Api) -> Closure {
    let mut found = [0; 2];
    (api.begin)(0, null(), &SITE, b"qsort".as_ptr(), 5, &mut found);
    found
}

/// Names the library whose initializer forks to a child process.
const FORKING: &str = "FOL_NATIVE_RUNTIME_FORKING";

fn forking_library() -> PathBuf {
    common::scratch().join("libforking.so")
}

/// Runs a step while the process may not map more memory.
fn without_memory<T>(step: impl FnOnce() -> T) -> T {
    let pages = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: u64 = pages.split(' ').next().unwrap().parse().unwrap();
    let mut before = [0; 2];
    unsafe { getrlimit(ADDRESS_SPACE, &mut before) };
    unsafe { setrlimit(ADDRESS_SPACE, &[pages * 4096, before[1]]) };
    let result = step();
    unsafe { setrlimit(ADDRESS_SPACE, &before) };
    result
}

/// Repeats a step with an increasing number inside an attempt until memory is
/// exhausted, and reports an attempt that caught the failure.
fn exhaust(api: &Api, mut step: impl FnMut(u64)) {
    step(1);
    let caught = without_memory(|| {
        contained(api.attempt, || {
            for number in 2.. {
                step(number);
            }
        })
    });
    eprintln!("caught: {}", caught.is_none());
}

fn exhaust_rows(api: &Api, insert: impl Fn(*const u8)) {
    exhaust(api, |number| {
        let row = [number.wrapping_mul(0x9e37_79b9_7f4a_7c15), number];
        insert(row.as_ptr().cast());
    });
}

/// Runtime state that outgrows memory.
const EXHAUSTED: &[Case<Api>] = &[
    ("handles", |api| {
        exhaust(api, |_| {
            let value = 7_u64;
            let source = std::ptr::from_ref(&value).cast();
            // An adopted value that cannot be copied is refused instead.
            while (api.adopt)(1, source, 8, 8, None).is_null() {
                (api.keep)(&SITE, &SITE.wrapping_add(1), &[0, 1]);
                lend(api, [0, 1]);
            }
        });
    }),
    ("kept closures", |api| {
        exhaust(api, |number| {
            let keeper = std::ptr::without_provenance(number as usize * 16);
            (api.keep)(keeper, &SITE, &[1, 3]);
        });
    }),
    ("lent closures", |api| exhaust(api, |_| lend(api, [1, 2]))),
    ("running callbacks", |api| {
        lend(api, [1, 2]);
        exhaust(api, |_| drop(Vec::from(begin(api))));
    }),
    ("set", |api| {
        let set = (api.set_new)(16, 8, None);
        exhaust_rows(api, |row| (api.set_insert)(set, row));
    }),
    ("map", |api| {
        let map = (api.map_new)(8, 8, 8, 8, None);
        exhaust_rows(api, |row| (api.map_insert)(map, row, row));
    }),
    ("relation", |api| {
        let rel = (api.rel_new_i64_pair)();
        exhaust_rows(api, |row| drop(Vec::from([(api.rel_add)(rel, row)])));
    }),
    ("recursion", |api| {
        let rec = (api.rec_new)(16, 8, None);
        exhaust_rows(api, |row| (api.rec_insert)(rec, row));
    }),
    ("pair recursion", |api| {
        let rec = (api.rec_new_i64_pair)();
        exhaust_rows(api, |row| (api.rec_insert)(rec, row));
    }),
    ("index keys", |api| {
        let index = (api.index_new_i64_key)(16, 8);
        exhaust_rows(api, |row| (api.index_insert)(index, row, row));
    }),
    ("index rows", |api| {
        let index = (api.index_new_i64_key)(16, 8);
        exhaust_rows(api, |row| {
            (api.index_insert)(index, [5_u64].as_ptr().cast(), row)
        });
    }),
];

/// Blocks the compiled program asked for, inside an attempt and outside one.
const BLOCKS: &[(&str, bool, &str)] = &[
    ("block", false, "allocation failed"),
    ("contained block", true, "allocation failed"),
    ("grown block", false, "reallocation failed"),
    ("contained grown block", true, "reallocation failed"),
    ("contained vector", true, "reallocation failed"),
];

const BLOCK_CASES: &[Case<Api>] = &[
    ("block", |api| take_block(api)),
    ("contained block", |api| contain(api, take_block)),
    ("grown block", |api| grow_block(api)),
    ("contained grown block", |api| contain(api, grow_block)),
    ("contained vector", |api| {
        let mut vec = FolCVec {
            ptr: null_mut(),
            len: 0,
            cap: 0,
        };
        exhaust_rows(api, |row| {
            let vec = std::ptr::from_ref(&vec).cast_mut();
            (api.vec_push)(vec, row, 16, 8);
        });
        vec.len = 0;
    }),
];

fn contain(api: &Api, step: fn(&Api)) {
    let caught = contained(api.attempt, || step(api));
    eprintln!("caught: {}", caught.is_none());
}

fn take_block(api: &Api) {
    (api.alloc)(1 << 60, 8);
}

fn grow_block(api: &Api) {
    let block = (api.alloc)(64, 8);
    (api.realloc)(block, 64, 1 << 60, 8);
}

/// Events only the pure runtime's own state can get wrong.
const THREADS: &[Case<Api>] = &[
    ("first attempt without memory", |api| {
        let ready = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                ready.wait();
                ready.wait();
                let caught = contained(api.attempt, || (api.panic_div_zero)());
                eprintln!("caught: {}", caught.is_none());
            });
            ready.wait();
            without_memory(|| {
                for size in [4096_u64, 88, 72, 64, 48, 16, 8] {
                    let bytes = vec![0; size as usize];
                    while !(api.adopt)(1, bytes.as_ptr(), size, 8, None).is_null() {}
                }
                ready.wait();
                std::thread::sleep(std::time::Duration::from_secs(5));
            });
        });
    }),
    ("loan of a thread missing after a fork", |api| {
        static LENDER: AtomicUsize = AtomicUsize::new(0);
        static STACKS: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn lender(api: *mut c_void) -> *mut c_void {
            lend(unsafe { &*api.cast::<Api>() }, [1, 2]);
            LENDER.store(unsafe { pthread_self() }, Ordering::SeqCst);
            loop {
                std::thread::park();
            }
        }
        extern "C" fn successor(api: *mut c_void) -> *mut c_void {
            if unsafe { pthread_self() } == LENDER.load(Ordering::SeqCst) {
                STACKS.fetch_add(1, Ordering::SeqCst);
                begin(unsafe { &*api.cast::<Api>() });
                eprintln!("found the loan");
            }
            null_mut()
        }
        let argument = std::ptr::from_ref(api).cast_mut().cast();
        let mut id = 0;
        unsafe { pthread_create(&mut id, null(), lender, argument) };
        while LENDER.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        let child = unsafe { fork() };
        if child == 0 {
            for _ in 0..8 {
                unsafe { pthread_create(&mut id, null(), successor, argument) };
                unsafe { pthread_join(id, null_mut()) };
            }
            eprintln!("reused {}", STACKS.load(Ordering::SeqCst));
            unsafe { _exit(0) };
        }
        unsafe { waitpid(child, null_mut(), 0) };
        (api.panic_div_zero)();
    }),
    ("loan of an ended thread after a fork", |api| {
        static LENDER: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn lender(api: *mut c_void) -> *mut c_void {
            lend(unsafe { &*api.cast::<Api>() }, [1, 2]);
            LENDER.store(unsafe { pthread_self() }, Ordering::SeqCst);
            null_mut()
        }
        // The first use of the runtime on this thread is in the forked child.
        extern "C" fn successor(api: *mut c_void) -> *mut c_void {
            assert_eq!(unsafe { pthread_self() }, LENDER.load(Ordering::SeqCst));
            let status = forked(|| {
                begin(unsafe { &*api.cast::<Api>() });
            });
            eprintln!("child ended with {}", status & 127);
            null_mut()
        }
        let argument = std::ptr::from_ref(api).cast_mut().cast();
        let mut id = 0;
        for start in [lender, successor] {
            unsafe { pthread_create(&mut id, null(), start, argument) };
            unsafe { pthread_join(id, null_mut()) };
        }
        (api.panic_div_zero)();
    }),
    ("library that forks", |api| {
        let path = std::env::var(FORKING).unwrap();
        let path = CString::new(path).unwrap();
        unsafe { alarm(60) };
        let loaded = (api.dynamic_load)(c"forking".as_ptr(), null(), 0, path.as_ptr());
        assert_eq!(loaded, 1);
        touch_everything(api, 3);
    }),
    ("loan of a destructor", |api| {
        static KEY: AtomicUsize = AtomicUsize::new(0);
        extern "C" fn last_words(api: *mut c_void) {
            lend(unsafe { &*api.cast::<Api>() }, [1, 2]);
        }
        extern "C" fn worker(api: *mut c_void) -> *mut c_void {
            unsafe { pthread_setspecific(KEY.load(Ordering::SeqCst) as u32, api) };
            lend(unsafe { &*api.cast::<Api>() }, [3, 4]);
            null_mut()
        }
        extern "C" fn successor(api: *mut c_void) -> *mut c_void {
            begin(unsafe { &*api.cast::<Api>() });
            null_mut()
        }
        let argument = std::ptr::from_ref(api).cast_mut().cast();
        lend(api, [5, 6]);
        let (mut key, mut id) = (0, 0);
        unsafe { pthread_key_create(&mut key, last_words) };
        KEY.store(key as usize, Ordering::SeqCst);
        for start in [worker, successor] {
            unsafe { pthread_create(&mut id, null(), start, argument) };
            unsafe { pthread_join(id, null_mut()) };
        }
    }),
];

#[test]
fn exhausted_child() {
    run_child_case(EXHAUSTED);
}

#[test]
fn block_child() {
    run_child_case(BLOCK_CASES);
}

#[test]
fn thread_child() {
    run_child_case(THREADS);
}

/// The text of a failed allocation with its size replaced.
fn without_size(stderr: &str) -> String {
    let text: String = stderr
        .chars()
        .map(|letter| if letter.is_ascii_digit() { '#' } else { letter })
        .collect();
    text.replace("##", "#")
        .replace("##", "#")
        .replace("##", "#")
}

/// State that cannot grow aborts the process on both runtimes, with an attempt
/// around it or not.
#[test]
fn exhausted_state_aborts() {
    for (case, _) in EXHAUSTED {
        for lib in [None, Some(library::<Api>())] {
            let outcome = child_run("exhausted_child", case, lib);
            assert_eq!(outcome.signal, Some(6), "{case} {lib:?}: {outcome:?}");
            assert_eq!(
                without_size(&outcome.stderr),
                "memory allocation of # bytes failed\n",
                "{case} {lib:?}"
            );
        }
    }
}

/// A block that cannot be allocated is a fault, which an attempt catches.
#[test]
fn exhausted_blocks_fault() {
    for (case, contained, text) in BLOCKS {
        let actual = child_run("block_child", case, Some(library::<Api>()));
        assert_eq!(child_run("block_child", case, None), actual, "{case}");
        if !contained {
            let expected = format!("fol runtime fault: {text}\n");
            assert_eq!(actual.code, Some(101), "{case}: {actual:?}");
            assert_eq!(actual.stderr, expected, "{case}");
        }
    }
}

#[test]
fn a_first_attempt_without_memory_aborts() {
    let case = "first attempt without memory";
    let outcome = child_run("thread_child", case, Some(library::<Api>()));
    assert_eq!(outcome.signal, Some(6), "{outcome:?}");
    let text = without_size(&outcome.stderr);
    assert_eq!(text, "memory allocation of # bytes failed\n");
}

#[test]
fn forked_children_drop_the_state_of_missing_threads() {
    for case in [
        "loan of a thread missing after a fork",
        "loan of an ended thread after a fork",
    ] {
        let (_, stderr) = common::child_outcome::<Api>("thread_child", case);
        assert!(stderr.contains("outside the call"), "{case}: {stderr}");
    }
}

#[test]
fn destructors_leave_no_loans() {
    let outcome = child_run(
        "thread_child",
        "loan of a destructor",
        Some(library::<Api>()),
    );
    assert_eq!(outcome.signal, Some(6), "{outcome:?}");
    assert!(outcome.stderr.contains("outside the call"), "{outcome:?}");
}

/// Uses the heap, both registries and the import table once.
fn touch_everything(api: &Api, number: usize) {
    for size in [16_u64, 48, 100, 300, 2000] {
        (api.free)((api.alloc)(size, 8), size, 8);
    }
    let value = number as u64;
    let source = std::ptr::from_ref(&value).cast();
    let token = (api.adopt)(9, source, 8, 8, None);
    let mut back = 0_u64;
    let target = std::ptr::from_mut(&mut back).cast();
    assert_eq!((api.take)(9, token, target, null_mut()), 1);
    assert_eq!(back, value);
    let context = (api.context_new)();
    (api.keep)(context, &SITE, &[number, 1]);
    (api.release)(context);
    let mut error = FolCStr {
        ptr: null(),
        len: 0,
    };
    (api.dynamic_error)(c"unknown".as_ptr(), &mut error);
    lend(api, [number, 5]);
    assert_eq!(begin(api), [number, 5]);
    (api.end)();
    (api.leave)(1);
    assert!(contained(api.attempt, || (api.panic_div_zero)()).is_none());
}

/// Forks and returns the status of a child that ran step. A child that hangs is
/// ended by a signal.
fn forked(step: impl FnOnce()) -> i32 {
    let child = unsafe { fork() };
    if child == 0 {
        unsafe { alarm(30) };
        step();
        unsafe { _exit(0) };
    }
    let mut status = -1;
    assert_eq!(unsafe { waitpid(child, &mut status, 0) }, child);
    status
}

/// A child forked while other threads use the runtime can use all of it, and
/// so can a child of that child.
#[test]
fn children_of_busy_processes_can_use_the_runtime() {
    let api = &sides()[1];
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for number in 0..12 {
            let stop = &stop;
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    touch_everything(api, number);
                }
            });
        }
        let statuses: Vec<i32> = (0..400)
            .map(|round| {
                forked(|| {
                    (0..20).for_each(|_| touch_everything(api, round));
                    if round % 8 == 0 {
                        let status = forked(|| touch_everything(api, round));
                        assert_eq!(status, 0);
                    }
                })
            })
            .take_while(|status| *status == 0)
            .collect();
        stop.store(true, Ordering::Relaxed);
        assert_eq!(statuses.len(), 400, "a child hung or failed");
    });
    touch_everything(api, 1);
}

/// Threads that fork at the same time all finish.
#[test]
fn threads_fork_together() {
    let api = &sides()[1];
    std::thread::scope(|scope| {
        for number in 0..6 {
            scope.spawn(move || {
                for _ in 0..40 {
                    touch_everything(api, number);
                    assert_eq!(forked(|| touch_everything(api, number)), 0);
                }
            });
        }
    });
}

/// A forked child keeps its own loans, and what was kept before the fork.
#[test]
fn children_keep_their_own_state() {
    let api = &sides()[1];
    lend(api, [21, 22]);
    let context = (api.context_new)();
    (api.keep)(context, &SITE, &[23, 25]);
    let status = forked(|| {
        assert_eq!(begin(api), [21, 22]);
        let mut found = [0; 2];
        (api.begin)(2, context, &SITE, b"sym".as_ptr(), 3, &mut found);
        assert_eq!(found, [23, 25]);
    });
    assert_eq!(status, 0);
    (api.release)(context);
    (api.leave)(1);
}

/// A child can use every part of the heap while threads allocate from all of
/// them.
#[test]
fn children_can_free_blocks_of_other_threads() {
    let api = &sides()[1];
    let stop = AtomicBool::new(false);
    let blocks = Mutex::new(Vec::new());
    let ready = Barrier::new(33);
    std::thread::scope(|scope| {
        for _ in 0..32 {
            scope.spawn(|| {
                let block = (api.alloc)(48, 8) as usize;
                blocks.lock().unwrap().push(block);
                ready.wait();
                while !stop.load(Ordering::Relaxed) {
                    (api.free)((api.alloc)(48, 8), 48, 8);
                }
            });
        }
        ready.wait();
        let blocks = blocks.lock().unwrap().clone();
        let hung = (0..300).any(|_| {
            let status = forked(|| {
                for block in &blocks {
                    (api.free)(*block as *mut u8, 48, 8);
                    (api.alloc)(48, 8);
                }
            });
            status != 0
        });
        stop.store(true, Ordering::Relaxed);
        assert!(!hung, "a child hung or failed");
    });
}

/// The initializer of a library may fork while the library is being opened.
#[test]
fn library_initializers_may_fork() {
    let source = forking_library().with_extension("c");
    let code = "#include <sys/wait.h>\n#include <unistd.h>\n\
        __attribute__((constructor)) static void start(void) {\n\
        pid_t child = fork();\n\
        if (child == 0) _exit(0);\n\
        waitpid(child, 0, 0);\n}\n";
    std::fs::write(&source, code).unwrap();
    common::run(
        Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .args([&forking_library(), &source]),
    );
    std::env::set_var(FORKING, forking_library());
    let case = "library that forks";
    let outcome = child_run("thread_child", case, Some(library::<Api>()));
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
}

/// A child can free the texts of threads that were creating and freeing texts
/// while it was forked.
#[test]
fn children_can_free_texts_of_other_threads() {
    let api = &sides()[1];
    let release = common::symbol(common::open(library::<Api>()), "fol_rt_str_release");
    let release = unsafe { std::mem::transmute::<*mut c_void, extern "C" fn(*const u8)>(release) };
    let create = |number: usize| {
        let text = vec![b'x'; 20 << (number % 16)];
        let mut out = FolCStr {
            ptr: null(),
            len: 0,
        };
        (api.concat)(text.as_ptr(), text.len() as u64, b"y".as_ptr(), 1, &mut out);
        assert_eq!(out.len, text.len() as u64 + 1);
        out.ptr as usize
    };
    let stop = AtomicBool::new(false);
    let texts = Mutex::new(Vec::new());
    let ready = Barrier::new(33);
    std::thread::scope(|scope| {
        for number in 0..32 {
            let (stop, texts, ready) = (&stop, &texts, &ready);
            scope.spawn(move || {
                texts.lock().unwrap().push(create(number));
                ready.wait();
                while !stop.load(Ordering::Relaxed) {
                    release(create(number) as *const u8);
                }
            });
        }
        ready.wait();
        let texts = texts.lock().unwrap().clone();
        let failed = (0..300).any(|round| {
            let status = forked(|| {
                texts.iter().for_each(|text| release(*text as *const u8));
                release(create(round) as *const u8);
            });
            status != 0
        });
        stop.store(true, Ordering::Relaxed);
        assert!(!failed, "a child hung or failed");
    });
}
