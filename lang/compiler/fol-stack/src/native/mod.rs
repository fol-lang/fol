use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::{self, AssertUnwindSafe};

mod os;
mod switch;

const UNSET: usize = 0;
const UNKNOWN: usize = usize::MAX;
const MAX_POOLED_STACKS: usize = 2;
const MAX_POOLED_STACK_BYTES: usize = 16 * 1024 * 1024;

thread_local! {
    static STACK_LIMIT: Cell<usize> = const { Cell::new(UNSET) };
    static STACK_POOL: RefCell<Vec<os::Stack>> = const { RefCell::new(Vec::new()) };
}

fn acquire_stack(stack_size: usize) -> os::Stack {
    let reused = STACK_POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        pool.iter()
            .position(|s| {
                s.usable_size() >= stack_size && s.usable_size() <= stack_size.saturating_mul(2)
            })
            .map(|idx| pool.swap_remove(idx))
    });
    reused.unwrap_or_else(|| os::Stack::map(stack_size))
}

fn release_stack(stack: os::Stack) {
    if stack.usable_size() > MAX_POOLED_STACK_BYTES {
        return;
    }
    let _ = STACK_POOL.try_with(|pool| {
        let mut pool = pool.borrow_mut();
        if pool.len() < MAX_POOLED_STACKS {
            pool.push(stack);
        }
    });
}

#[inline(always)]
pub fn remaining_stack() -> Option<usize> {
    let pointer = switch::stack_pointer();
    stack_limit().map(|limit| pointer.saturating_sub(limit))
}

#[inline(always)]
fn stack_limit() -> Option<usize> {
    match STACK_LIMIT.with(Cell::get) {
        UNSET => probe_stack_limit(),
        UNKNOWN => None,
        limit => Some(limit),
    }
}

#[cold]
fn probe_stack_limit() -> Option<usize> {
    let limit = os::thread_stack_limit();
    STACK_LIMIT.with(|cell| cell.set(limit.unwrap_or(UNKNOWN)));
    limit
}

struct Frame<'a> {
    callback: &'a mut dyn FnMut(),
    panic: Option<Box<dyn Any + Send>>,
}

pub fn grow(stack_size: usize, callback: &mut dyn FnMut()) {
    let stack = acquire_stack(stack_size);
    let previous = STACK_LIMIT.with(|cell| cell.replace(stack.base()));
    let mut frame = Frame {
        callback,
        panic: None,
    };
    unsafe {
        switch::call_on_stack(
            stack.top(),
            run_frame,
            std::ptr::addr_of_mut!(frame).cast::<u8>(),
        )
    };
    STACK_LIMIT.with(|cell| cell.set(previous));
    release_stack(stack);
    if let Some(payload) = frame.panic {
        panic::resume_unwind(payload);
    }
}

extern "C" fn run_frame(frame: *mut u8) {
    let frame = unsafe { &mut *frame.cast::<Frame<'_>>() };
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| (frame.callback)())) {
        frame.panic = Some(payload);
    }
}
