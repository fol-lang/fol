use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

const UART: usize = 0x4000_4000;
const SYSTICK: usize = 0xe000_e010;
const STACK_GUARD: u32 = 0x464f_4c21;
static TICKS: AtomicU32 = AtomicU32::new(0);

extern "C" {
    static mut __fol_stack_guard: u32;
}

fn uart_init() {
    unsafe {
        write_volatile((UART + 0x10) as *mut u32, 217);
        write_volatile((UART + 8) as *mut u32, 3);
    }
}

pub(crate) fn init() {
    unsafe { write_volatile(&raw mut __fol_stack_guard, STACK_GUARD) };
    uart_init();
    unsafe {
        write_volatile((SYSTICK + 4) as *mut u32, 24_999);
        write_volatile((SYSTICK + 8) as *mut u32, 0);
        write_volatile(SYSTICK as *mut u32, 7);
        asm!("cpsie i", options(nostack, preserves_flags));
    }
}

#[no_mangle]
extern "C" fn __fol_systick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

pub(crate) fn stack_ok() -> bool {
    unsafe { read_volatile(&raw const __fol_stack_guard) == STACK_GUARD }
}

pub(crate) fn uart_try_read() -> i64 {
    let state = unsafe { read_volatile((UART + 4) as *const u32) };
    if state & 8 != 0 {
        unsafe {
            write_volatile((UART + 4) as *mut u32, 8);
            if state & 2 != 0 {
                let _ = read_volatile(UART as *const u32);
            }
        }
        return -2;
    }
    if state & 2 == 0 {
        return -1;
    }
    i64::from(unsafe { read_volatile(UART as *const u32) } & 255)
}

pub(crate) fn uart_try_write(octet: i64) -> bool {
    let Ok(octet) = u8::try_from(octet) else {
        return false;
    };
    if unsafe { read_volatile((UART + 4) as *const u32) } & 1 != 0 {
        return false;
    }
    unsafe { write_volatile(UART as *mut u32, u32::from(octet)) };
    true
}

pub(crate) fn idle() -> u32 {
    unsafe { asm!("wfi", options(nostack, preserves_flags)) }
    ticks()
}

pub(crate) fn halt() -> ! {
    unsafe {
        asm!("cpsid i", options(nostack, preserves_flags));
        write_volatile(SYSTICK as *mut u32, 0);
    }
    loop {
        idle();
    }
}

#[no_mangle]
extern "C" fn __fol_board_fault() -> ! {
    unsafe { asm!("cpsid i", options(nostack, preserves_flags)) };
    uart_init();
    for octet in *b"FOL-TRAP\n" {
        for _ in 0..1024 {
            if uart_try_write(i64::from(octet)) {
                break;
            }
        }
    }
    halt()
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    __fol_board_fault()
}
