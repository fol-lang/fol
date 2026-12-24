.arch x86_64
.abi sysv64

// Steps from a function to its caller, in translated code. The instruction at the
// address a call returns to is `movz xzr, #words`, with the number of words between
// the stack pointer and the next return address. posix_trace describes the trace
// record.

.section .text, align=16

// The stack pointer that a signal interrupted.
.export fn __fol_rt_signal_rsp(context: ptr) -> u64 {
    mov rax, [rdi + 408]
    ret
}

// Moves the registers of a trace to the calling frame: one, or zero at the
// outermost frame.
.export fn __fol_rt_step_out(trace: ptr) -> u64 {
    mov rax, [rdi + 128]
    mov ecx, [rax]
    mov edx, ecx
    and edx, 0xffe0001f
    cmp edx, 0xd280001f
    jne .outermost
    shr ecx, 5
    and ecx, 0xffff
    mov rax, [rdi + 56]
    lea rax, [rax + rcx*8]
    mov rcx, [rax]
    add rax, 8
    mov [rdi + 56], rax
    mov [rdi + 128], rcx
    xor eax, eax
    test rcx, rcx
    setne al
    ret
.outermost:
    xor eax, eax
    ret
}
