#[cfg(panic = "unwind")]
macro_rules! unwind_info {
    ($($line:literal),* $(,)?) => {
        concat!($($line, "\n"),*)
    };
}

#[cfg(not(panic = "unwind"))]
macro_rules! unwind_info {
    ($($line:literal),* $(,)?) => {
        ""
    };
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn stack_pointer() -> usize {
    let pointer: usize;
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) pointer, options(nomem, nostack, preserves_flags))
    };
    pointer
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn stack_pointer() -> usize {
    let pointer: usize;
    unsafe {
        core::arch::asm!("mov {}, sp", out(reg) pointer, options(nomem, nostack, preserves_flags))
    };
    pointer
}

/// Calls `function(data)` with the stack pointer at `top`, then switches back.
///
/// # Safety
///
/// `top` must be 16-byte aligned and end a writable region large enough for
/// `function`, which must not unwind.
#[cfg(target_arch = "x86_64")]
#[inline(never)]
pub unsafe fn call_on_stack(top: usize, function: extern "C" fn(*mut u8), data: *mut u8) {
    core::arch::asm!(
        "lea rax, [rip + 3f]",
        "push rax",
        "push rbp",
        "mov rbp, rsp",
        unwind_info!(
            ".cfi_remember_state",
            ".cfi_def_cfa 6, 16",
            ".cfi_offset 6, -16",
            ".cfi_offset 16, -8",
        ),
        "mov rsp, {top}",
        "call {function}",
        "mov rsp, rbp",
        "pop rbp",
        unwind_info!(".cfi_restore_state"),
        "pop rax",
        "3:",
        top = in(reg) top,
        function = in(reg) function,
        out("rax") _,
        in("rdi") data,
        clobber_abi("C"),
    );
}

/// Calls `function(data)` with the stack pointer at `top`, then switches back.
///
/// # Safety
///
/// `top` must be 16-byte aligned and end a writable region large enough for
/// `function`, which must not unwind.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
pub unsafe fn call_on_stack(top: usize, function: extern "C" fn(*mut u8), data: *mut u8) {
    core::arch::asm!(
        "adr x9, 3f",
        "stp x29, x9, [sp, #-16]!",
        "mov x29, sp",
        unwind_info!(
            ".cfi_remember_state",
            ".cfi_def_cfa 29, 16",
            ".cfi_offset 30, -8",
            ".cfi_offset 29, -16",
        ),
        "mov sp, {top}",
        "blr {function}",
        "mov sp, x29",
        unwind_info!(".cfi_restore_state"),
        "ldp x29, x9, [sp], #16",
        "3:",
        top = in(reg) top,
        function = in(reg) function,
        out("x9") _,
        in("x0") data,
        clobber_abi("C"),
    );
}
