use core::{
    arch::asm,
    ptr::{read_volatile, write_volatile},
    sync::atomic::{AtomicU32, Ordering},
};

#[path = "board_fdt.rs"]
mod fdt;
#[path = "board_paging.rs"]
mod paging;
#[path = "board_user.rs"]
pub(crate) mod user;

const UART0: usize = 0x1000_0000;
const TIME: usize = 0x5449_4d45;
const SRST: usize = 0x5352_5354;
const QUANTUM: usize = 10_000;
const GUARD: u64 = 0x464f_4c52_5636_3421;
static TICKS: AtomicU32 = AtomicU32::new(0);

extern "C" {
    fn __fol_board_start() -> !;
    static mut __fol_stack_bottom: u64;
}

fn sbi(extension: usize, arg0: usize, arg1: usize) -> isize {
    let result: isize;
    unsafe {
        asm!(
            "ecall",
            inlateout("a0") arg0 => result,
            inlateout("a1") arg1 => _,
            in("a6") 0usize,
            in("a7") extension,
            options(nostack),
        );
    }
    result
}

fn shutdown(failed: bool) -> ! {
    unsafe { asm!("csrci sstatus, 2", "csrw sie, zero", options(nostack)) };
    let _ = sbi(SRST, 0, usize::from(failed));
    loop {
        unsafe { asm!("wfi", options(nostack)) };
    }
}

fn arm_timer() {
    arm_timer_after(QUANTUM);
}

fn arm_timer_after(delay: usize) {
    let now: usize;
    unsafe { asm!("rdtime {}", out(reg) now, options(nomem, nostack)) };
    if sbi(TIME, now.saturating_add(delay), 0) != 0 {
        fault();
    }
}

#[no_mangle]
extern "C" fn __fol_virt_boot(hart_id: usize, dtb: usize) -> ! {
    if hart_id != 0 || !fdt::validate(dtb) {
        fault();
    }
    if !paging::enable() {
        fault();
    }
    unsafe { __fol_board_start() }
}

pub(crate) fn init() {
    unsafe { write_volatile(&raw mut __fol_stack_bottom, GUARD) };
    arm_timer();
    unsafe {
        asm!(
            "csrs sie, {}",
            "csrsi sstatus, 2",
            in(reg) 1usize << 5,
            options(nostack),
        )
    };
}

#[no_mangle]
extern "C" fn __fol_virt_trap() {
    let cause: u64;
    unsafe { asm!("csrr {}, scause", out(reg) cause, options(nomem, nostack)) };
    if cause != 0x8000_0000_0000_0005 {
        fault();
    }
    TICKS.fetch_add(1, Ordering::Relaxed);
    arm_timer();
}

pub(crate) fn ticks() -> u32 {
    TICKS.load(Ordering::Relaxed)
}

pub(crate) fn stack_ok() -> bool {
    unsafe { read_volatile(&raw const __fol_stack_bottom) == GUARD }
}

pub(crate) fn uart_try_read() -> i64 {
    let state = unsafe { read_volatile((UART0 + 5) as *const u8) };
    if state & 2 != 0 {
        if state & 1 != 0 {
            let _ = unsafe { read_volatile(UART0 as *const u8) };
        }
        return -2;
    }
    if state & 1 == 0 {
        return -1;
    }
    i64::from(unsafe { read_volatile(UART0 as *const u8) })
}

pub(crate) fn uart_try_write(octet: i64) -> bool {
    let Ok(octet) = u8::try_from(octet) else {
        return false;
    };
    if unsafe { read_volatile((UART0 + 5) as *const u8) } & 0x20 == 0 {
        return false;
    }
    unsafe { write_volatile(UART0 as *mut u8, octet) };
    true
}

pub(crate) fn idle() -> u32 {
    unsafe { asm!("wfi", options(nostack)) };
    ticks()
}

pub(crate) fn halt() -> ! {
    shutdown(false)
}

fn fault() -> ! {
    unsafe { asm!("csrci sstatus, 2", "csrw sie, zero", options(nostack)) };
    for octet in *b"FOL-RV-TRAP\n" {
        for _ in 0..4096 {
            if uart_try_write(i64::from(octet)) {
                break;
            }
        }
    }
    shutdown(true)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    fault()
}
