//! On-demand stack growth for deeply recursive passes; other targets than
//! x86_64/aarch64 Linux and macOS run callbacks on the current stack.

#[cfg(all(
    not(miri),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
#[path = "native/mod.rs"]
mod imp;

#[cfg(not(all(
    not(miri),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
)))]
#[path = "fallback.rs"]
mod imp;

#[cfg(unix)]
mod heap;
mod parallel;

#[cfg(unix)]
pub use heap::Heap;
pub use parallel::{
    free_aside, map_parallel, map_parallel_with, map_weighed, split_shares, workers_for,
};

/// Runs `callback`, on a new stack of at least `stack_size` bytes when fewer
/// than `red_zone` bytes of the current stack remain.
#[inline(always)]
pub fn maybe_grow<R, F: FnOnce() -> R>(red_zone: usize, stack_size: usize, callback: F) -> R {
    match remaining_stack() {
        Some(remaining) if remaining >= red_zone => callback(),
        _ => grow(stack_size, callback),
    }
}

/// Runs `callback` on a new stack of at least `stack_size` bytes and returns
/// its result; a panic resumes on the original stack.
pub fn grow<R, F: FnOnce() -> R>(stack_size: usize, callback: F) -> R {
    let mut callback = Some(callback);
    let mut result = None;
    let slot = &mut result;
    imp::grow(stack_size, &mut || {
        let callback = callback.take().expect("fol-stack runs a callback once");
        *slot = Some(callback());
    });
    result.expect("fol-stack callback returned a value")
}

/// Bytes between the stack pointer and the current stack's limit, or `None`
/// when the limit is unknown.
#[inline(always)]
pub fn remaining_stack() -> Option<usize> {
    imp::remaining_stack()
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::panic;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn grow_returns_the_callback_value() {
        let owned = String::from("moved in");
        assert_eq!(
            super::grow(64 * 1024, move || owned + " and out"),
            "moved in and out"
        );
    }

    #[test]
    fn maybe_grow_returns_the_callback_value_on_both_paths() {
        assert_eq!(super::maybe_grow(0, 64 * 1024, || 7), 7);
        assert_eq!(super::maybe_grow(usize::MAX, 64 * 1024, || 9), 9);
    }

    fn recurse_with_hops(depth: usize) -> usize {
        super::maybe_grow(32 * 1024, 128 * 1024, || {
            let buf = black_box([0u8; 512]);
            let below = if depth == 0 {
                0
            } else {
                recurse_with_hops(depth - 1) + 1
            };
            below + usize::from(black_box(buf)[0])
        })
    }

    #[test]
    fn deep_recursive_maybe_grow_forces_multiple_hops() {
        let result = thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(|| recurse_with_hops(6_000))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(result, 6_000);
    }

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn unwind_across_hops(depth: usize, drops: Arc<AtomicUsize>) {
        let _guard = DropCounter(Arc::clone(&drops));
        super::maybe_grow(32 * 1024, 128 * 1024, || {
            let _buf = black_box([0u8; 512]);
            if depth == 0 {
                panic!("unwind across grown stacks");
            } else {
                unwind_across_hops(depth - 1, drops);
            }
        });
    }

    #[test]
    fn cross_stack_panic_unwinds_and_runs_destructors() {
        let drops = Arc::new(AtomicUsize::new(0));
        let drops_clone = Arc::clone(&drops);
        let err = thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || panic::catch_unwind(|| unwind_across_hops(1_500, drops_clone)))
            .unwrap()
            .join()
            .unwrap()
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<&str>().copied(),
            Some("unwind across grown stacks")
        );
        assert_eq!(drops.load(Ordering::SeqCst), 1_501);
    }

    #[test]
    fn multithreaded_concurrent_stack_growth() {
        let handles: Vec<_> = (0..8)
            .map(|i| {
                thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn(move || recurse_with_hops(2_000 + i * 50))
                    .unwrap()
            })
            .collect();
        for (i, handle) in handles.into_iter().enumerate() {
            assert_eq!(handle.join().unwrap(), 2_000 + i * 50);
        }
    }

    #[test]
    fn grow_preserves_caller_values_under_register_pressure() {
        let a = black_box(0x1111_2222_3333_4444u64);
        let b = black_box(0x5555_6666_7777_8888u64);
        let c = black_box(0x9999_aaaa_bbbb_ccccu64);
        let d = black_box(0xdddd_eeee_ffff_0001u64);
        let e = black_box(0x1234_5678_9abc_def0u64);
        let f = black_box(0x0fed_cba9_8765_4321u64);
        let out = super::grow(64 * 1024, || {
            let nested = super::grow(64 * 1024, || black_box(a ^ b));
            nested.wrapping_add(c ^ d)
        });
        assert_eq!(
            out.wrapping_add(e).wrapping_add(f),
            (a ^ b).wrapping_add(c ^ d).wrapping_add(e).wrapping_add(f)
        );
    }
}
