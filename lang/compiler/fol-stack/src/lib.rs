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
}
