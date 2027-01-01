//! The memory allocator of the compiler.
//!
//! Each thread has lists of free blocks by size, so threads seldom wait for
//! each other. A block joins the lists of the thread that frees it. Full
//! batches of blocks go to lists that all threads share, and the lists of a
//! thread that ends go to a later one. Memory for small blocks is kept until
//! the process ends; large blocks come from the system.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The allocator for `#[global_allocator]`.
pub struct Heap;

const ALIGN: usize = 16;
/// Sizes up to this one are multiples of `ALIGN`, and above it there are four
/// to each doubling.
const FINE: usize = 1024;
const LARGEST: usize = 64 * 1024;
const CLASSES: usize = FINE / ALIGN + 4 * (LARGEST / FINE).ilog2() as usize;
const CHUNK: usize = 1024 * 1024;
/// About how many bytes the blocks of a batch have together.
const BATCH: usize = 16 * 1024;

/// The start of a block while it is free.
struct Free {
    next: *mut Free,
    /// The next batch, in the first block of a shared one.
    next_batch: *mut Free,
}

/// The free blocks of one thread.
struct Lists {
    free: [*mut Free; CLASSES],
    counts: [usize; CLASSES],
    /// Whole batches of each class.
    whole: [*mut Free; CLASSES],
    /// The part of the newest chunk that no block has used yet.
    fresh: *mut u8,
    left: usize,
    /// The next one while no thread has these.
    next: *mut Lists,
}

/// The first lists that no thread has.
struct Spare(*mut Lists);

unsafe impl Send for Spare {}

static SPARE: Mutex<Spare> = Mutex::new(Spare(null_mut()));

fn spare() -> MutexGuard<'static, Spare> {
    SPARE.lock().unwrap_or_else(|held| held.into_inner())
}

/// The batches of each class that any thread can take.
static SHARED: [AtomicPtr<Free>; CLASSES] = [const { AtomicPtr::new(null_mut()) }; CLASSES];

/// What stands for the lists of a thread that has given them back.
const GONE: *mut Lists = ALIGN as *mut Lists;

thread_local! {
    static LISTS: Cell<*mut Lists> = const { Cell::new(null_mut()) };
}

#[cfg(target_os = "macos")]
type Key = std::ffi::c_ulong;
#[cfg(not(target_os = "macos"))]
type Key = std::ffi::c_uint;

unsafe extern "C" {
    fn pthread_key_create(
        key: *mut Key,
        at_end: Option<unsafe extern "C" fn(*mut c_void)>,
    ) -> c_int;
    fn pthread_setspecific(key: Key, value: *const c_void) -> c_int;
}

/// The number of the smallest class that holds `size` bytes.
fn class_of(size: usize) -> usize {
    if size <= FINE {
        return size.saturating_sub(1) / ALIGN;
    }
    let last = size - 1;
    let doubling = last.ilog2();
    let quarter = last >> (doubling - 2) & 3;
    FINE / ALIGN + 4 * (doubling - FINE.ilog2()) as usize + quarter
}

const fn size_of_class(class: usize) -> usize {
    let fine = FINE / ALIGN;
    if class < fine {
        return (class + 1) * ALIGN;
    }
    let coarse = class - fine;
    ((5 + coarse % 4) * (FINE / 4)) << (coarse / 4)
}

const fn batch_of(class: usize) -> usize {
    BATCH.div_ceil(size_of_class(class))
}

fn is_small(layout: &Layout) -> bool {
    layout.size() <= LARGEST && layout.align() <= ALIGN
}

impl Lists {
    /// Takes lists that no thread has, or makes some.
    fn obtain() -> *mut Lists {
        let mut spare = spare();
        let lists = spare.0;
        if lists.is_null() {
            drop(spare);
            return unsafe { System.alloc_zeroed(Layout::new::<Lists>()) }.cast();
        }
        spare.0 = unsafe { (*lists).next };
        lists
    }

    fn give_back(lists: *mut Lists) {
        let mut spare = spare();
        unsafe { (*lists).next = spare.0 };
        spare.0 = lists;
    }

    #[inline(always)]
    fn take(&mut self, class: usize) -> *mut u8 {
        let block = self.free[class];
        if block.is_null() {
            return self.take_batch(class);
        }
        self.free[class] = unsafe { (*block).next };
        self.counts[class] -= 1;
        block.cast()
    }

    #[inline(always)]
    fn put(&mut self, class: usize, block: *mut u8) {
        let block: *mut Free = block.cast();
        unsafe { (*block).next = self.free[class] };
        self.free[class] = block;
        self.counts[class] += 1;
        if self.counts[class] >= batch_of(class) {
            self.put_batch(class);
        }
    }

    /// Takes a block of another batch, or one that was never used.
    #[cold]
    fn take_batch(&mut self, class: usize) -> *mut u8 {
        let mut batch = self.whole[class];
        if batch.is_null() {
            batch = SHARED[class].swap(null_mut(), Ordering::Acquire);
        }
        if batch.is_null() {
            return self.cut(size_of_class(class));
        }
        let first = unsafe { &*batch };
        self.free[class] = first.next;
        self.counts[class] = batch_of(class) - 1;
        self.whole[class] = first.next_batch;
        self.share_rest(class);
        batch.cast()
    }

    /// Lets other threads have the whole batches if they have none to take.
    fn share_rest(&mut self, class: usize) {
        let rest = self.whole[class];
        let (to, from) = (Ordering::Release, Ordering::Relaxed);
        let shared = &SHARED[class];
        if !rest.is_null() && shared.compare_exchange(null_mut(), rest, to, from).is_ok() {
            self.whole[class] = null_mut();
        }
    }

    /// Keeps a full batch, or shares it if the thread has another one.
    #[cold]
    fn put_batch(&mut self, class: usize) {
        let batch = std::mem::replace(&mut self.free[class], null_mut());
        self.counts[class] = 0;
        if self.whole[class].is_null() {
            unsafe { (*batch).next_batch = null_mut() };
            self.whole[class] = batch;
            return;
        }
        let (to, from) = (Ordering::Release, Ordering::Relaxed);
        let _ = SHARED[class].fetch_update(to, from, |first| {
            unsafe { (*batch).next_batch = first };
            Some(batch)
        });
    }

    /// Cuts a block that was never used from the newest chunk.
    fn cut(&mut self, size: usize) -> *mut u8 {
        if self.left < size {
            let chunk = Layout::from_size_align(CHUNK, ALIGN).expect("a chunk is valid");
            let fresh = unsafe { System.alloc(chunk) };
            if fresh.is_null() {
                return fresh;
            }
            self.fresh = fresh;
            self.left = CHUNK;
        }
        let block = self.fresh;
        self.fresh = unsafe { block.add(size) };
        self.left -= size;
        block
    }
}

unsafe extern "C" fn at_thread_end(lists: *mut c_void) {
    LISTS.set(GONE);
    Lists::give_back(lists.cast());
}

/// Runs `work` on the lists of this thread, or returns null without memory.
#[inline(always)]
fn with_lists(work: impl FnOnce(&mut Lists) -> *mut u8) -> *mut u8 {
    let lists = LISTS.get();
    if lists.is_null() || lists == GONE {
        return with_new_lists(lists == GONE, work);
    }
    work(unsafe { &mut *lists })
}

#[cold]
fn with_new_lists(ends: bool, work: impl FnOnce(&mut Lists) -> *mut u8) -> *mut u8 {
    static KEY: OnceLock<Option<Key>> = OnceLock::new();
    let lists = Lists::obtain();
    if lists.is_null() {
        return null_mut();
    }
    if ends {
        let block = work(unsafe { &mut *lists });
        Lists::give_back(lists);
        return block;
    }
    LISTS.set(lists);
    let key = KEY.get_or_init(|| {
        let mut key = 0;
        let made = unsafe { pthread_key_create(&mut key, Some(at_thread_end)) };
        (made == 0).then_some(key)
    });
    if let Some(key) = key {
        unsafe { pthread_setspecific(*key, lists.cast()) };
    }
    work(unsafe { &mut *lists })
}

unsafe impl GlobalAlloc for Heap {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_small(&layout) {
            return unsafe { System.alloc(layout) };
        }
        with_lists(|lists| lists.take(class_of(layout.size())))
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if !is_small(&layout) {
            return unsafe { System.dealloc(block, layout) };
        }
        with_lists(|lists| {
            lists.put(class_of(layout.size()), block);
            block
        });
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_small(&layout) {
            return unsafe { System.alloc_zeroed(layout) };
        }
        let block = unsafe { self.alloc(layout) };
        if !block.is_null() {
            unsafe { block.write_bytes(0, layout.size()) };
        }
        block
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let Ok(wanted) = Layout::from_size_align(size, layout.align()) else {
            return null_mut();
        };
        match (is_small(&layout), is_small(&wanted)) {
            (false, false) => return unsafe { System.realloc(block, layout, size) },
            (true, true) if class_of(layout.size()) == class_of(size) => return block,
            _ => {}
        }
        let moved = unsafe { self.alloc(wanted) };
        if !moved.is_null() {
            unsafe {
                block.copy_to_nonoverlapping(moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_hold_their_sizes() {
        let mut before = 0;
        for size in 1..=LARGEST {
            let class = class_of(size);
            assert!(class == before || class == before + 1, "{size}");
            before = class;
            let held = size_of_class(class);
            assert!(held >= size && held % ALIGN == 0, "{size} in {held}");
            assert!(held - size < ALIGN.max(size / 4), "{size} in {held}");
        }
        assert_eq!(before + 1, CLASSES);
        assert_eq!(class_of(0), 0);
    }

    fn next(seed: &mut u64) -> usize {
        *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (*seed >> 33) as usize
    }

    /// A block, its layout, and the byte that fills it.
    struct Filled(*mut u8, Layout, u8);

    unsafe impl Send for Filled {}

    impl Filled {
        fn new(seed: &mut u64) -> Self {
            let size = 1 + next(seed) % [40, 2_000, 90_000][next(seed) % 3];
            let align = [1, 8, 16, 64][next(seed) % 4];
            let layout = Layout::from_size_align(size, align).unwrap();
            let fill = next(seed) as u8;
            let block = unsafe { Heap.alloc_zeroed(layout) };
            assert!(!block.is_null() && block as usize % align == 0);
            let bytes = unsafe { std::slice::from_raw_parts_mut(block, size) };
            assert!(bytes.iter().all(|byte| *byte == 0));
            bytes.fill(fill);
            Self(block, layout, fill)
        }

        fn check(&self, size: usize) {
            let bytes = unsafe { std::slice::from_raw_parts(self.0, size) };
            assert!(bytes.iter().all(|byte| *byte == self.2));
        }

        fn resize(&mut self, size: usize) {
            let kept = self.1.size().min(size);
            self.0 = unsafe { Heap.realloc(self.0, self.1, size) };
            self.1 = Layout::from_size_align(size, self.1.align()).unwrap();
            self.check(kept);
            unsafe { self.0.write_bytes(self.2, size) };
        }

        fn free(self) {
            self.check(self.1.size());
            unsafe { Heap.dealloc(self.0, self.1) };
        }
    }

    /// Threads that end hand their blocks to others, which free them.
    #[test]
    fn blocks_keep_what_is_written_across_threads() {
        let mut passed: Vec<Filled> = Vec::new();
        for round in 0..6_u64 {
            let (give, take) = std::sync::mpsc::channel();
            let mut shares: Vec<Vec<Filled>> = (0..8).map(|_| Vec::new()).collect();
            for (at, block) in passed.drain(..).enumerate() {
                shares[at % 8].push(block);
            }
            for (number, mut held) in (0..).zip(shares) {
                let give = give.clone();
                std::thread::spawn(move || {
                    let mut seed = round * 100 + number;
                    for _ in 0..3_000 {
                        let at = next(&mut seed) % (held.len() + 1);
                        match next(&mut seed) % 4 {
                            0 if at < held.len() => held.swap_remove(at).free(),
                            1 if at < held.len() => held[at].resize(1 + next(&mut seed) % 5_000),
                            _ if held.len() < 400 => held.push(Filled::new(&mut seed)),
                            _ => held.swap_remove(0).free(),
                        }
                    }
                    give.send(held).unwrap();
                });
            }
            drop(give);
            passed.extend(take.iter().flatten());
        }
        passed.into_iter().for_each(Filled::free);
    }

    #[test]
    fn lists_of_ended_threads_are_used_again() {
        let layout = Layout::from_size_align(48 * 1024, 8).unwrap();
        let blocks = (0..200).map(|_| {
            let work = move || unsafe {
                let block = Heap.alloc(layout);
                Heap.dealloc(block, layout);
                block as usize
            };
            std::thread::spawn(work).join().unwrap()
        });
        let places: std::collections::HashSet<usize> = blocks.collect();
        assert!(places.len() < 100, "{} places", places.len());
    }

    /// One thread makes blocks and another frees them.
    #[test]
    fn blocks_that_change_threads_are_used_again() {
        let layout = Layout::from_size_align(5_000, 8).unwrap();
        let (give, take) = std::sync::mpsc::sync_channel::<usize>(64);
        let freeing = std::thread::spawn(move || {
            let free = |block: usize| unsafe { Heap.dealloc(block as *mut u8, layout) };
            take.iter().for_each(free);
        });
        let mut places = std::collections::HashSet::new();
        for _ in 0..20_000 {
            let block = unsafe { Heap.alloc(layout) } as usize;
            places.insert(block);
            give.send(block).unwrap();
        }
        drop(give);
        freeing.join().unwrap();
        assert!(places.len() < 1_000, "{} places", places.len());
    }
}
