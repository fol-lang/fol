//! Tests of the runtime's heap in processes whose threads the C library counts.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[macro_use]
#[path = "native_runtime_common/mod.rs"]
mod common;

use common::layout::FolCStr;
use std::collections::HashSet;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::sync_channel;

api! {
    [unmodelled]
    alloc = fol_rt_alloc(u64, u64) -> *mut u8;
    arc_dec = fol_rt_arc_dec(*mut u8) -> u8;
    arc_inc = fol_rt_arc_inc(*mut u8);
    arc_new = fol_rt_arc_new(u64, u64) -> *mut u8;
    concat = fol_rt_str_concat(*const u8, u64, *const u8, u64, *mut FolCStr);
    free = fol_rt_free(*mut u8, u64, u64);
    leave = __fol_rt_heap_leave();
    lock = __fol_rt_heap_lock(*const AtomicU32);
    unlock = __fol_rt_heap_unlock(*const AtomicU32);
    watch = __fol_rt_heap_watch();
}

extern "C" {
    fn alarm(seconds: u32) -> u32;
    fn _exit(status: i32) -> !;
    fn fork() -> i32;
    fn waitpid(process: i32, status: *mut i32, options: i32) -> i32;
    /// Whether the process has one thread, until another one starts.
    static mut __libc_single_threaded: u8;
}

/// Forks and returns the status of a child that ran step and began with one
/// thread. A child that hangs is ended by a signal.
fn forked(step: impl FnOnce()) -> i32 {
    let child = unsafe { fork() };
    if child == 0 {
        unsafe {
            alarm(30);
            __libc_single_threaded = 1;
        }
        step();
        unsafe { _exit(0) };
    }
    let mut status = -1;
    assert_eq!(unsafe { waitpid(child, &mut status, 0) }, child);
    status
}

/// Runs a test in a process of its own. A child of a fork can start threads only
/// if no other test started one at the moment of the fork.
fn alone(name: &str, test: impl FnOnce()) {
    const MARK: &str = "FOL_HEAP_TEST_ALONE";
    if std::env::var_os(MARK).is_some() {
        return test();
    }
    let program = std::env::current_exe().unwrap();
    let output = std::process::Command::new(program)
        .args([name, "--exact", "--test-threads=1"])
        .env(MARK, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

fn require(holds: bool) {
    if !holds {
        unsafe { _exit(1) };
    }
}

/// Fills blocks of many sizes and finds them unchanged.
fn churn(api: &Api, mark: u8) {
    let sizes = [16_u64, 48, 100, 300, 1000, 2000];
    let blocks = sizes.map(|size| {
        let block = (api.alloc)(size, 8);
        unsafe { block.write_bytes(mark, size as usize) };
        block
    });
    let mut text = FolCStr {
        ptr: null(),
        len: 0,
    };
    let half = [mark; 20];
    (api.concat)(half.as_ptr(), 20, half.as_ptr(), 20, &mut text);
    let whole = unsafe { std::slice::from_raw_parts(text.ptr, 40) };
    require(whole.iter().all(|&byte| byte == mark));
    for (block, size) in blocks.into_iter().zip(sizes) {
        let bytes = unsafe { std::slice::from_raw_parts(block, size as usize) };
        require(bytes.iter().all(|&byte| byte == mark));
        (api.free)(block, size, 8);
    }
}

#[test]
fn locks_are_taken_only_beside_other_threads() {
    alone("locks_are_taken_only_beside_other_threads", || {
        let api = &sides()[1];
        (api.watch)();
        let status = forked(|| {
            let word = AtomicU32::new(0);
            let held = |word: &AtomicU32| word.load(Ordering::SeqCst) != 0;
            (api.lock)(&word);
            require(!held(&word));
            (api.unlock)(&word);
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !stop.load(Ordering::SeqCst) {
                        std::thread::yield_now();
                    }
                });
                (api.lock)(&word);
                require(held(&word));
                (api.unlock)(&word);
                require(!held(&word));
                stop.store(true, Ordering::SeqCst);
            });
        });
        assert_eq!(status, 0);
    });
}

#[test]
fn a_lock_from_before_a_fork_is_given_back_in_the_child() {
    let api = &sides()[1];
    (api.watch)();
    let word = AtomicU32::new(0);
    (api.lock)(&word);
    assert_ne!(word.load(Ordering::SeqCst), 0);
    let status = forked(|| {
        (api.unlock)(&word);
        require(word.load(Ordering::SeqCst) == 0);
    });
    (api.unlock)(&word);
    assert_eq!(status, 0);
}

#[test]
fn children_that_start_threads_share_the_heap() {
    alone("children_that_start_threads_share_the_heap", || {
        let api = &sides()[1];
        (api.watch)();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for number in 0..6 {
                let stop = &stop;
                scope.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        churn(api, number);
                    }
                });
            }
            let run = |_| {
                forked(|| {
                    churn(api, 77);
                    std::thread::scope(|scope| {
                        for number in 0..3 {
                            scope.spawn(move || (0..50).for_each(|_| churn(api, 100 + number)));
                        }
                    });
                    churn(api, 78);
                })
            };
            let statuses: Vec<i32> = (0..100).map(run).collect();
            stop.store(true, Ordering::Relaxed);
            assert!(statuses.iter().all(|&status| status == 0), "{statuses:?}");
        });
    });
}

#[test]
fn blocks_freed_by_other_threads_are_used_again() {
    const ROUNDS: usize = 400;
    let api = &sides()[1];
    (api.watch)();
    let sizes = [24_u64, 700, 3000, 40_000];
    let (give, take) = sync_channel::<Vec<(usize, u64, u8)>>(0);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for blocks in take {
                for (address, size, mark) in blocks {
                    let bytes =
                        unsafe { std::slice::from_raw_parts(address as *const u8, size as usize) };
                    assert!(bytes.iter().all(|&byte| byte == mark));
                    (api.free)(address as *mut u8, size, 8);
                }
            }
        });
        let mut seen = HashSet::new();
        for round in 0..ROUNDS {
            let blocks: Vec<_> = (0..40)
                .map(|at| {
                    let (size, mark) = (sizes[at % sizes.len()], (round + at) as u8);
                    let block = (api.alloc)(size, 8);
                    unsafe { block.write_bytes(mark, size as usize) };
                    seen.insert(block as usize);
                    (block as usize, size, mark)
                })
                .collect();
            give.send(blocks).expect("the other thread");
        }
        drop(give);
        assert!(seen.len() <= 40 * 4, "{} places", seen.len());
    });
}

#[test]
fn threads_pass_blocks_around_without_mixing_them() {
    const THREADS: usize = 6;
    let api = &sides()[1];
    (api.watch)();
    let (gives, takes): (Vec<_>, Vec<_>) = (0..THREADS)
        .map(|_| sync_channel::<(usize, u64, u8)>(64))
        .unzip();
    std::thread::scope(|scope| {
        for (number, take) in takes.into_iter().enumerate() {
            let give = gives[(number + 1) % THREADS].clone();
            scope.spawn(move || {
                for turn in 0..20_000_usize {
                    let size = 16 + ((turn * 37 + number * 101) % 5000) as u64;
                    let mark = (turn + number) as u8;
                    let block = (api.alloc)(size, 16);
                    unsafe { block.write_bytes(mark, size as usize) };
                    if let Err(full) = give.try_send((block as usize, size, mark)) {
                        let (std::sync::mpsc::TrySendError::Full((address, size, _))
                        | std::sync::mpsc::TrySendError::Disconnected((address, size, _))) = full;
                        (api.free)(address as *mut u8, size, 16);
                    }
                    for (address, size, mark) in take.try_iter().take(2) {
                        let bytes = unsafe {
                            std::slice::from_raw_parts(address as *const u8, size as usize)
                        };
                        assert!(bytes.iter().all(|&byte| byte == mark));
                        (api.free)(address as *mut u8, size, 16);
                    }
                }
                (api.leave)();
            });
        }
        drop(gives);
    });
}

#[test]
fn a_thread_takes_over_what_an_ended_one_left() {
    let api = &sides()[1];
    (api.watch)();
    let mut seen = HashSet::new();
    for round in 0..300_usize {
        let places = std::thread::spawn(move || {
            let blocks: Vec<usize> = (0..8).map(|_| (api.alloc)(2000, 8) as usize).collect();
            for &block in &blocks {
                (api.free)(block as *mut u8, 2000, 8);
            }
            (api.leave)();
            blocks
        })
        .join()
        .unwrap_or_else(|_| panic!("round {round}"));
        seen.extend(places);
    }
    assert!(seen.len() <= 8 * 64, "{} places", seen.len());
}

#[test]
fn counts_of_shared_values_hold_beside_other_threads() {
    alone("counts_of_shared_values_hold_beside_other_threads", || {
        const ROUNDS: usize = 20_000;
        let api = &sides()[1];
        (api.watch)();
        let status = forked(|| {
            let shared = (api.arc_new)(8, 8);
            (api.arc_inc)(shared);
            let address = shared as usize;
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(move || {
                        for _ in 0..ROUNDS {
                            (api.arc_inc)(address as *mut u8);
                            require((api.arc_dec)(address as *mut u8) == 0);
                        }
                    });
                }
            });
            require((api.arc_dec)(shared) == 0);
            require((api.arc_dec)(shared) == 1);
        });
        assert_eq!(status, 0);
    });
}
