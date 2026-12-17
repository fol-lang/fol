use core::arch::wasm32::{memory_grow, memory_size};
use core::ptr::{addr_of, with_exposed_provenance_mut, write_volatile};

const PAGE: usize = 65536;
static mut WORDS: usize = 0;

extern "C" {
    static __heap_base: u8;
}

fn arena_base() -> usize {
    (addr_of!(__heap_base).expose_provenance() + 7) & !7
}

fn word_at(index: usize) -> *mut i64 {
    with_exposed_provenance_mut(arena_base() + index * 8)
}

pub(crate) fn resize(count: i64) -> bool {
    let Ok(count) = usize::try_from(count) else {
        return false;
    };
    if count > ARENA_LIMIT {
        return false;
    }
    let desired = (arena_base() + count * 8).div_ceil(PAGE);
    let current = memory_size::<0>();
    if desired > current && memory_grow::<0>(desired - current) == usize::MAX {
        return false;
    }
    let old = unsafe { WORDS };
    for index in count..old {
        unsafe { write_volatile(word_at(index), 0) };
    }
    unsafe { WORDS = count };
    true
}

pub(crate) fn len() -> i64 {
    unsafe { WORDS as i64 }
}

pub(crate) fn pages() -> i64 {
    memory_size::<0>() as i64
}

fn slot(index: i64) -> Option<*mut i64> {
    usize::try_from(index)
        .ok()
        .filter(|index| *index < unsafe { WORDS })
        .map(word_at)
}

pub(crate) fn get(index: i64, fallback: i64) -> i64 {
    slot(index).map_or(fallback, |ptr| unsafe { ptr.read_volatile() })
}

pub(crate) fn put(index: i64, value: i64) -> bool {
    let Some(ptr) = slot(index) else {
        return false;
    };
    unsafe { ptr.write_volatile(value) };
    true
}

#[panic_handler]
fn trap(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}
