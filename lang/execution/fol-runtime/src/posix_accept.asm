.arch x86_64
.abi sysv64

// Taking peers from listeners, for callers that wait and for those that do not,
// also of one listener at the same time.

.section .data, align=8
// Held while the time limit of a listener is replaced.
accept_lock:
    .quad 0

.section .text, align=16

.export fn __fol_rt_accept_enter() -> void {
    lea rdi, [rip + @accept_lock]
    jmp @__fol_rt_lock
}

.export fn __fol_rt_accept_leave() -> void {
    lea rdi, [rip + @accept_lock]
    jmp @__fol_rt_unlock
}

// accept4(fd, null, null, flags), retrying interruptions.
fn accept_once(fd: i32, flags: u32) -> i64 {
    mov r10d, esi
.again:
    xor esi, esi
    xor edx, edx
    mov eax, 288
    syscall
    cmp rax, -4
    je .again
    ret
}

// One when a descriptor has O_NONBLOCK or none of its flags can be read.
fn never_blocks(fd: i32) -> u64 {
    mov esi, 3
    xor edx, edx
    mov eax, 72
    syscall
    shr eax, 11
    and eax, 1
    ret
}

// getsockopt or setsockopt, by number, of SO_RCVTIMEO with a time of 16 bytes.
fn receive_limit(fd: i32, number: u64, time: ptr) -> i64 {
    sub rsp, 8
    mov rax, rsi
    mov r10, rdx
    mov qword ptr [rsp], 16
    mov r8, rsp
    mov ecx, 16
    cmp rax, 54
    cmove r8, rcx
    mov esi, 1
    mov edx, 20
    syscall
    add rsp, 8
    ret
}

// Takes a peer that is there already, or returns EAGAIN. Another taker can be
// faster after the look, so the call to the kernel has the shortest limit.
// Frame: +0 limit of the listener, +16 shortest limit, +32 poll record.
.export fn __fol_rt_accept_now(fd: i32, flags: u32) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 48
    mov ebx, edi
    mov r12d, esi
    call @never_blocks
    test eax, eax
    jnz .plain
    mov [rsp + 32], ebx
    mov dword ptr [rsp + 36], 1
.look:
    lea rdi, [rsp + 32]
    mov esi, 1
    xor edx, edx
    mov eax, 7
    syscall
    cmp rax, -4
    je .look
    test rax, rax
    js .done
    mov r13, rax
    mov rax, -11
    jz .done
    call @__fol_rt_accept_enter
    mov edi, ebx
    mov esi, 55
    mov rdx, rsp
    call @receive_limit
    mov r13, rax
    test rax, rax
    js .leave
    mov qword ptr [rsp + 16], 0
    mov qword ptr [rsp + 24], 1
    mov edi, ebx
    mov esi, 54
    lea rdx, [rsp + 16]
    call @receive_limit
    mov edi, ebx
    mov esi, r12d
    call @accept_once
    mov r13, rax
    mov edi, ebx
    mov esi, 54
    mov rdx, rsp
    call @receive_limit
.leave:
    call @__fol_rt_accept_leave
    mov rax, r13
    jmp .done
.plain:
    mov edi, ebx
    mov esi, r12d
    call @accept_once
.done:
    add rsp, 48
    pop r13; pop r12; pop rbx
    ret
}

// Waits for a peer: EAGAIN when the listener never blocks or its own limit ran
// out, but not when a taker that does not wait shortened the limit.
// Frame: +0 limit of the listener.
.export fn __fol_rt_accept_wait(fd: i32, flags: u32) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 16
    mov ebx, edi
    mov r12d, esi
    call @fol_rt_clock_monotonic_ns
    mov r13, rax
.again:
    mov edi, ebx
    mov esi, r12d
    call @accept_once
    cmp rax, -11
    jne .done
    mov edi, ebx
    call @never_blocks
    test eax, eax
    jnz .refuse
    call @__fol_rt_accept_enter
    mov edi, ebx
    mov esi, 55
    mov rdx, rsp
    call @receive_limit
    call @__fol_rt_accept_leave
    imul rax, [rsp], 1000000000
    imul rcx, [rsp + 8], 1000
    add rax, rcx
    jz .again
    mov [rsp], rax
    call @fol_rt_clock_monotonic_ns
    // The kernel counts in ticks and may be one early.
    sub rax, r13
    add rax, 10000000
    cmp rax, [rsp]
    jl .again
.refuse:
    mov rax, -11
.done:
    add rsp, 16
    pop r13; pop r12; pop rbx
    ret
}
