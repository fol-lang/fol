use super::fdt::FRAME_POOL;
use core::arch::asm;

pub(super) const PAGE: usize = 4096;
pub(super) const USER_CODE: usize = 0x1_0000;
pub(super) const USER_DATA: usize = 0x2_0000;
pub(super) const USER_TASKS: usize = 2;
const IMAGE_START: usize = 0x8020_0000;
const IMAGE_END: usize = 0x8028_0000;
const UART: usize = 0x1000_0000;
const READ: u64 = 0x43;
const WRITE: u64 = 0xc7;
const EXEC: u64 = 0x4b;
const USER: u64 = 0x10;

#[repr(C, align(4096))]
struct Table([u64; 512]);

const EMPTY: Table = Table([0; 512]);
static mut ROOT: Table = EMPTY;
static mut KERNEL_MID: Table = EMPTY;
static mut KERNEL_LEAF: Table = EMPTY;
static mut FRAMES_LEAF: Table = EMPTY;
static mut DEV_MID: Table = EMPTY;
static mut DEV_LEAF: Table = EMPTY;
static mut TASK_ROOT: [Table; USER_TASKS] = [EMPTY; USER_TASKS];
static mut TASK_MID: [Table; USER_TASKS] = [EMPTY; USER_TASKS];
static mut TASK_LEAF: [Table; USER_TASKS] = [EMPTY; USER_TASKS];

extern "C" {
    static __fol_text_start: u8;
    static __fol_text_end: u8;
    static __fol_ro_start: u8;
    static __fol_ro_end: u8;
    static __fol_rw_start: u8;
    static __fol_bss_end: u8;
    static __fol_stack_bottom: u8;
    static __fol_boot_stack: u8;
    static __fol_trap_stack_bottom: u8;
    static __fol_trap_stack: u8;
}

fn index(address: usize, level: u32) -> usize {
    (address >> (12 + 9 * level)) & 511
}

fn entry(address: usize, bits: u64) -> u64 {
    ((address as u64 >> 12) << 10) | bits
}

unsafe fn write(table: *mut Table, slot: usize, value: u64) -> bool {
    let cell = table.cast::<u64>().add(slot);
    if cell.read_volatile() != 0 {
        return false;
    }
    cell.write_volatile(value);
    true
}

fn satp(root: *mut Table) -> usize {
    (8usize << 60) | ((root as usize) >> 12)
}

pub(super) fn is_frame(address: usize) -> bool {
    address % PAGE == 0 && FRAME_POOL.contains(&(address as u64))
}

pub(super) fn task_satp(slot: usize) -> Option<usize> {
    if slot >= USER_TASKS {
        return None;
    }
    Some(satp(unsafe {
        (&raw mut TASK_ROOT).cast::<Table>().add(slot)
    }))
}

fn task_leaves(slot: usize) -> Option<(*mut u64, *mut u64)> {
    if slot >= USER_TASKS {
        return None;
    }
    let leaf = unsafe { (&raw mut TASK_LEAF).cast::<Table>().add(slot).cast::<u64>() };
    Some(unsafe { (leaf.add(index(USER_CODE, 0)), leaf.add(index(USER_DATA, 0))) })
}

pub(super) fn map_user(slot: usize, code: usize, data: usize) -> bool {
    let Some((code_pte, data_pte)) = task_leaves(slot) else {
        return false;
    };
    if !is_frame(code) || !is_frame(data) || code == data {
        return false;
    }
    unsafe {
        if code_pte.read_volatile() != 0 || data_pte.read_volatile() != 0 {
            return false;
        }
        code_pte.write_volatile(entry(code, EXEC | USER));
        data_pte.write_volatile(entry(data, WRITE | USER));
        asm!("fence.i", "sfence.vma", options(nostack));
    }
    true
}

pub(super) fn unmap_user(slot: usize) {
    if let Some((code_pte, data_pte)) = task_leaves(slot) {
        unsafe {
            code_pte.write_volatile(0);
            data_pte.write_volatile(0);
            asm!("sfence.vma", options(nostack));
        }
    }
}

unsafe fn kernel_range(start: usize, end: usize, bits: u64) -> bool {
    if start < IMAGE_START || end > IMAGE_END || end < start || start % PAGE != 0 {
        return false;
    }
    for page in (start..end).step_by(PAGE) {
        if !write(&raw mut KERNEL_LEAF, index(page, 0), entry(page, bits)) {
            return false;
        }
    }
    true
}

pub(crate) fn enable() -> bool {
    let root = &raw mut ROOT;
    let km = &raw mut KERNEL_MID;
    let kl = &raw mut KERNEL_LEAF;
    let dm = &raw mut DEV_MID;
    let dl = &raw mut DEV_LEAF;
    let frames = &raw mut FRAMES_LEAF;
    unsafe {
        if !write(root, index(IMAGE_START, 2), entry(km as usize, 1))
            || !write(km, index(IMAGE_START, 1), entry(kl as usize, 1))
            || !write(
                km,
                index(FRAME_POOL.start as usize, 1),
                entry(frames as usize, 1),
            )
            || !write(root, index(UART, 2), entry(dm as usize, 1))
            || !write(dm, index(UART, 1), entry(dl as usize, 1))
            || !write(dl, index(UART, 0), entry(UART, WRITE))
        {
            return false;
        }
        for frame in (FRAME_POOL.start as usize..FRAME_POOL.end as usize).step_by(PAGE) {
            if !write(frames, index(frame, 0), entry(frame, WRITE)) {
                return false;
            }
        }
        for slot in 0..USER_TASKS {
            let task_root = (&raw mut TASK_ROOT).cast::<Table>().add(slot);
            let task_mid = (&raw mut TASK_MID).cast::<Table>().add(slot);
            let task_leaf = (&raw mut TASK_LEAF).cast::<Table>().add(slot);
            if !write(task_root, index(IMAGE_START, 2), entry(km as usize, 1))
                || !write(task_root, index(USER_CODE, 2), entry(task_mid as usize, 1))
                || !write(task_mid, index(UART, 1), entry(dl as usize, 1))
                || !write(task_mid, index(USER_CODE, 1), entry(task_leaf as usize, 1))
            {
                return false;
            }
        }
        for (start, end, bits) in [
            (&raw const __fol_text_start, &raw const __fol_text_end, EXEC),
            (&raw const __fol_ro_start, &raw const __fol_ro_end, READ),
            (&raw const __fol_rw_start, &raw const __fol_bss_end, WRITE),
            (
                &raw const __fol_stack_bottom,
                &raw const __fol_boot_stack,
                WRITE,
            ),
            (
                &raw const __fol_trap_stack_bottom,
                &raw const __fol_trap_stack,
                WRITE,
            ),
        ] {
            if !kernel_range(start as usize, end as usize, bits) {
                return false;
            }
        }
        let satp = satp(root);
        let root_value: usize;
        asm!(
            "csrw satp, {satp}",
            "sfence.vma",
            "csrr {observed}, satp",
            satp = in(reg) satp,
            observed = lateout(reg) root_value,
            options(nostack),
        );
        root_value == satp
    }
}
