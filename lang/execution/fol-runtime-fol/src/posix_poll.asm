.arch x86_64
.abi sysv64

// Readiness, timers and trapped signals.

.section .data, align=8
// Bit n is set while trapped signal n awaits collection.
signal_bits:
    .quad 0

.section .text, align=16

// Monotonic deadline ms milliseconds from now, or -1 for a negative duration.
.export fn __fol_rt_deadline(ms: i64) -> i64 {
    push rbx
    mov rbx, rdi
    mov rax, -1
    test rdi, rdi
    js .done
    call @fol_rt_clock_monotonic_ns
    imul rcx, rbx, 1000000
    jo .clamp
    add rax, rcx
    jno .done
.clamp:
    mov rax, 0x7fffffffffffffff
.done:
    pop rbx
    ret
}

// Milliseconds left until a deadline, rounded up and clamped to 31 bits; -1
// when it never comes.
.export fn __fol_rt_time_left(deadline: i64) -> i64 {
    push rbx
    mov rbx, rdi
    mov rax, rdi
    cmp rdi, -1
    je .done
    call @fol_rt_clock_monotonic_ns
    sub rbx, rax
    mov eax, 0
    jle .done
    lea rax, [rbx + 999999]
    xor edx, edx
    mov ecx, 1000000
    div rcx
    mov ecx, 0x7fffffff
    cmp rax, rcx
    cmova rax, rcx
.done:
    pop rbx
    ret
}

// Stores [handle, events] for each ready handle; empty on timeout or failure.
// The work area holds count poll records of 8 bytes, then count entries.
.export fn fol_rt_fd_poll(handles: ptr, events: ptr, timeout: i64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 56
    mov [rsp], rcx
    mov [rsp + 8], rdx
    mov rbx, rsi
    mov esi, 8
    call @__fol_rt_vec_slice
    mov r12, rax
    mov r13, rdx
    mov rdi, rbx
    mov esi, 8
    call @__fol_rt_vec_slice
    mov rbx, rax
    mov qword ptr [rsp + 24], 0
    mov r15, -4124
    cmp rdx, r13
    jne .finish
    xor r15d, r15d
    test r13, r13
    jnz .prepare
    // Without handles the call is a bounded sleep.
    mov rdi, [rsp + 8]
    mov eax, 0x7fffffff
    cmp rdi, rax
    cmovg rdi, rax
    call @fol_rt_sleep_ms
    jmp .finish
.prepare:
    mov rdi, r13
    shl rdi, 4
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 24], rax
    mov r14, rax
    lea rbp, [rax + r13*8]
.resolve:
    mov rdi, [r12 + r15*8]
    call @__fol_rt_fd_resolve
    test rax, rax
    js .unresolved
    mov [rbp + r15*8], rax
    mov eax, [rax + 8]
    mov [r14 + r15*8], eax
    movzx eax, word ptr [rbx + r15*8]
    mov [r14 + r15*8 + 4], eax
    inc r15
    cmp r15, r13
    jb .resolve
    mov rdi, [rsp + 8]
    call @__fol_rt_deadline
    mov [rsp + 8], rax
.wait:
    mov rdi, [rsp + 8]
    call @__fol_rt_time_left
    mov rdx, rax
    mov rdi, r14
    mov rsi, r13
    mov eax, 7
    syscall
    test rax, rax
    jns .collect
    cmp rax, -4
    jne .failed
    cmp qword ptr [rip + @signal_bits], 0
    jne .failed
    mov rdi, [rsp + 8]
    call @__fol_rt_time_left
    test rax, rax
    jnz .wait
    xor r15d, r15d
    jmp .release
.unresolved:
    mov [rsp + 16], r15
    mov r15, rax
    jmp .release_some
.failed:
    mov r15, rax
    jmp .release
.collect:
    // Pack the results over the poll records and entries already read.
    shl rax, 4
    mov rdi, rax
    mov [rsp + 40], rax
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 32], rax
    xor ecx, ecx
    xor r15d, r15d
.ready:
    movzx edx, word ptr [r14 + rcx*8 + 6]
    test edx, edx
    jz .next
    mov rsi, [r12 + rcx*8]
    mov [rax + r15*8], rsi
    mov [rax + r15*8 + 8], rdx
    add r15, 2
.next:
    inc rcx
    cmp rcx, r13
    jb .ready
    mov rdi, [rsp]
    mov rsi, rax
    mov rdx, r15
    call @__fol_rt_out_words
    mov rdi, [rsp + 32]
    mov rsi, [rsp + 40]
    mov edx, 8
    call @fol_rt_free
    mov qword ptr [rsp], 0
    xor r15d, r15d
.release:
    mov [rsp + 16], r13
.release_some:
    mov rbx, [rsp + 16]
.put:
    test rbx, rbx
    jz .free
    dec rbx
    mov rdi, [rbp + rbx*8]
    call @__fol_rt_fd_put
    jmp .put
.free:
    mov rdi, [rsp + 24]
    mov rsi, r13
    shl rsi, 4
    mov edx, 8
    call @fol_rt_free
.finish:
    mov rdi, r15
    call @__fol_rt_finish
    mov rdi, [rsp]
    xor esi, esi
    xor edx, edx
    call @__fol_rt_out_words
    add rsp, 56
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_timerfd_open(monotonic: u8) -> i64 {
    sub rsp, 8
    movzx eax, dil
    test eax, eax
    setne dil
    movzx edi, dil
    mov esi, 0x80800
    mov eax, 283
    syscall
    mov rdi, rax
    mov esi, 12
    call @__fol_rt_fd_add
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Handler of trapped signals.
fn signal_record(signum: i32) -> void {
    mov ecx, edi
    mov eax, 1
    shl rax, cl
    lock or [rip + @signal_bits], rax
    ret
}

// Leaves a signal handler.
fn[naked] signal_return() -> void {
    mov eax, 15
    syscall
    ud2
}

// Starts recording a signal instead of taking its default action.
.export fn fol_rt_signal_trap(signum: i64) -> i64 {
    sub rsp, 40
    mov rax, -4140
    lea rcx, [rdi - 1]
    cmp rcx, 63
    jae .finish
    // Kernel action: handler, SA_RESTORER | SA_RESTART, restorer, empty mask.
    lea rax, [rip + @signal_record]
    mov [rsp], rax
    mov eax, 0x14000000
    mov [rsp + 8], rax
    lea rax, [rip + @signal_return]
    mov [rsp + 16], rax
    mov qword ptr [rsp + 24], 0
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 40
    ret
}

// Nonzero while a trapped signal awaits collection.
.export fn __fol_rt_signal_waiting() -> u64 {
    mov rax, [rip + @signal_bits]
    ret
}

// Takes the lowest trapped signal, or zero.
.export fn fol_rt_signal_pending() -> i64 {
.again:
    mov rax, [rip + @signal_bits]
    test rax, rax
    jz .done
    lea rcx, [rax - 1]
    and rcx, rax
    lock cmpxchg [rip + @signal_bits], rcx
    jne .again
    bsf rax, rax
.done:
    ret
}
