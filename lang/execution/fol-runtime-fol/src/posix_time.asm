.arch x86_64
.abi sysv64

// Clocks, sleeping and random numbers.

.section .rodata, align=8
path_urandom:
    .ascii "/dev/urandom\0"
msg_entropy:
    .ascii "fol runtime fault: no entropy source available\0"

.section .data, align=8
// First monotonic reading of the process.
clock_origin:
    .quad 0
// Descriptor of the entropy source: 0 before the first use, -1 when it could
// not be opened, else the descriptor plus one.
entropy_lock:
    .quad 0
entropy_source:
    .quad 0
// Consumed bytes of entropy_bytes.
entropy_used:
    .quad 1024
.section .bss, align=16
entropy_bytes:
    .zero 1024

.section .text, align=16

// Reads a clock: rax holds seconds and rdx nanoseconds.
fn clock_read(clock: u32) -> i64 {
    sub rsp, 24
    mov rsi, rsp
    mov eax, 228
    syscall
    mov rax, [rsp]
    mov rdx, [rsp + 8]
    add rsp, 24
    ret
}

.export fn fol_rt_clock_monotonic_ns() -> u64 {
    sub rsp, 8
    mov edi, 1
    call @clock_read
    imul rax, rax, 1000000000
    add rax, rdx
    add rsp, 8
    ret
}

// Nanoseconds since the first call.
.export fn fol_rt_mono_ns() -> i64 {
    sub rsp, 8
    call @fol_rt_clock_monotonic_ns
    mov rdx, rax
    xor eax, eax
    lock cmpxchg [rip + @clock_origin], rdx
    cmovz rax, rdx
    sub rdx, rax
    xor eax, eax
    cmp rdx, 0
    cmovg rax, rdx
    add rsp, 8
    ret
}

// Nanoseconds since 1970, or zero for an earlier clock.
.export fn fol_rt_now_ns() -> i64 {
    sub rsp, 8
    xor edi, edi
    call @clock_read
    imul rcx, rax, 1000000000
    add rcx, rdx
    test rax, rax
    mov eax, 0
    cmovns rax, rcx
    add rsp, 8
    ret
}

.export fn fol_rt_now_ms() -> i64 {
    sub rsp, 8
    call @fol_rt_now_ns
    xor edx, edx
    mov ecx, 1000000
    div rcx
    add rsp, 8
    ret
}

// Sleeps for the whole duration, continuing after signals.
.export fn __fol_rt_sleep(seconds: u64, nanos: u64) -> void {
    sub rsp, 24
    mov [rsp], rdi
    mov [rsp + 8], rsi
.again:
    mov rdi, rsp
    mov rsi, rsp
    mov eax, 35
    syscall
    cmp rax, -4
    je .again
    add rsp, 24
    ret
}

// Sleeps for ms milliseconds when positive; returns its argument.
.export fn fol_rt_sleep_ms(ms: i64) -> i64 {
    push rbx
    mov rbx, rdi
    test rdi, rdi
    jle .done
    mov rax, rdi
    xor edx, edx
    mov ecx, 1000
    div rcx
    mov rdi, rax
    imul rsi, rdx, 1000000
    call @__fol_rt_sleep
.done:
    mov rax, rbx
    pop rbx
    ret
}

.export fn fol_rt_sleep_ns(ns: i64) -> i64 {
    sub rsp, 8
    test rdi, rdi
    jle .done
    mov rax, rdi
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    mov rdi, rax
    mov rsi, rdx
    call @__fol_rt_sleep
.done:
    xor eax, eax
    add rsp, 8
    ret
}

// Fills p[0..len] from the kernel's entropy source with its lock held: 1, or 0
// when it is unavailable.
fn entropy_read(p: ptr, len: u64) -> u64 {
    push rbx; push r12; push r13
    mov r12, rdi
    mov r13, rsi
    mov rbx, [rip + @entropy_source]
    test rbx, rbx
    jnz .opened
    mov edi, 2
    lea rsi, [rip + @path_urandom]
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    lea rbx, [rax + 1]
    test rax, rax
    jns .remember
    mov rbx, -1
.remember:
    mov [rip + @entropy_source], rbx
.opened:
    test rbx, rbx
    js .failed
.more:
    test r13, r13
    jz .filled
    xor edi, edi
    lea rsi, [rbx - 1]
    mov rdx, r12
    mov rcx, r13
    call @__fol_rt_retry
    test rax, rax
    jle .failed
    add r12, rax
    sub r13, rax
    jmp .more
.filled:
    mov eax, 1
    jmp .done
.failed:
    xor eax, eax
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Draws up to 256 bytes through a shared pool, faulting without entropy.
fn entropy_draw(p: ptr, len: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rip + @entropy_lock]
    call @__fol_rt_lock
    mov r13, [rip + @entropy_used]
    lea rax, [r13 + r12]
    cmp rax, 1024
    jbe .copy
    xor r13d, r13d
    lea rdi, [rip + @entropy_bytes]
    mov esi, 1024
    call @entropy_read
    test rax, rax
    jz .unavailable
.copy:
    // Drawn bytes are erased from the pool.
    lea rsi, [rip + @entropy_bytes]
    add rsi, r13
    mov rdi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    lea rdi, [rip + @entropy_bytes]
    add rdi, r13
    mov rsi, r12
    call @__fol_rt_zero
    add r13, r12
    mov [rip + @entropy_used], r13
    lea rdi, [rip + @entropy_lock]
    call @__fol_rt_unlock
.done:
    pop r13; pop r12; pop rbx
    ret
.unavailable:
    lea rdi, [rip + @entropy_lock]
    call @__fol_rt_unlock
    lea rdi, [rip + @msg_entropy]
    call @__fol_rt_fault
    jmp .done
}

// Uniform integer in low..high, or low when the range is empty.
.export fn fol_rt_random_int(low: i64, high: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdi
    mov rax, rdi
    cmp rsi, rdi
    jle .done
    mov r12, rsi
    sub r12, rdi
.draw:
    mov rdi, rsp
    mov esi, 16
    call @entropy_draw
    // Values past the last whole multiple of the span are drawn again: r8, r9
    // hold 2^128 - 1 modulo the span subtracted from 2^128 - 1.
    mov rax, -1
    xor edx, edx
    div r12
    mov rax, -1
    div r12
    mov r8, -1
    mov r9, -1
    sub r8, rdx
    sbb r9, 0
    mov rax, [rsp]
    mov rdx, [rsp + 8]
    cmp rax, r8
    mov rcx, rdx
    sbb rcx, r9
    jnc .draw
    mov rax, rdx
    xor edx, edx
    div r12
    mov rax, [rsp]
    div r12
    lea rax, [rbx + rdx]
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Uniform number in 0..1 with 53 random bits.
.export fn fol_rt_random_flt() -> f64 {
    sub rsp, 24
    mov rdi, rsp
    mov esi, 8
    call @entropy_draw
    mov rax, [rsp]
    shr rax, 11
    cvtsi2sd xmm0, rax
    // 2^-53
    mov rax, 0x3ca0000000000000
    movq xmm1, rax
    mulsd xmm0, xmm1
    add rsp, 24
    ret
}

// Stores count random bytes; empty for a non-positive or too large count.
.export fn fol_rt_random_bytes(count: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rsi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    test rdi, rdi
    jle .finish
    mov rax, -4134
    cmp rdi, 16777216
    ja .finish
    mov r12, rdi
    mov rsi, rdi
    mov rdi, rsp
    call @__fol_rt_buf_reserve
    mov [rsp + 8], r12
    lea rdi, [rip + @entropy_lock]
    call @__fol_rt_lock
    mov rdi, [rsp]
    mov rsi, r12
    call @entropy_read
    mov r12, rax
    lea rdi, [rip + @entropy_lock]
    call @__fol_rt_unlock
    xor eax, eax
    test r12, r12
    jnz .finish
    mov rdi, rsp
    call @__fol_rt_buf_free
    lea rdi, [rip + @msg_entropy]
    call @__fol_rt_fault
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rsp
    mov rsi, rbx
    call @__fol_rt_buf_take
    add rsp, 24
    pop r12; pop rbx
    ret
}
