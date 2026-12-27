.arch x86_64
.abi sysv64

// Answers the system calls of Linux with those of the host. Where the runtime of
// Linux makes a call with a number, that of WebAssembly calls the function named
// after the number, with the registers in the same places. Errors are the numbers
// of Linux, and calls without a function return ENOSYS.

.section .rodata, align=8
msg_waiting:
    .ascii "fol runtime fault: a task waits for one that cannot run, because tasks run one after another here\0"
// The errors of the host as those of Linux.
errors:
    .byte 0, 7, 13, 98, 99, 97, 11, 114, 9, 74, 16, 125, 10, 103, 111, 104
    .byte 35, 89, 33, 122, 17, 14, 27, 113, 43, 84, 115, 4, 22, 5, 106, 21
    .byte 40, 24, 31, 90, 72, 36, 100, 102, 101, 23, 105, 19, 2, 8, 37, 67
    .byte 12, 42, 92, 28, 38, 107, 20, 39, 131, 88, 95, 25, 6, 75, 130, 1
    .byte 32, 71, 93, 91, 34, 30, 29, 3, 116, 110, 26, 18, 1, 0, 0, 0

.section .text, align=16

// The error of the host in eax as a negative one of Linux, or zero.
.export fn[naked] __fol_wasm_error() -> i64 {
    push rcx
    lea rcx, [rip + @errors]
    and eax, 127
    cmp eax, 77
    jb .known
    mov eax, 29
.known:
    movzx eax, byte ptr [rcx + rax]
    neg rax
    pop rcx
    ret
}

// Writes the place and size of a piece of memory as the host reads them.
.export fn[naked] __fol_wasm_piece(at: ptr, bytes: ptr, count: u64) -> void {
    cmp dword ptr [rip + @__fol_wasm_wide], 0
    jne .wide
    mov [rdi], esi
    mov [rdi + 4], edx
    ret
.wide:
    mov [rdi], rsi
    mov [rdi + 8], rdx
    ret
}

.export fn __fol_wasm_no_call() -> i64 {
    mov rax, -38
    ret
}

// read(file, bytes, count)
.export fn __fol_wasm_call_0(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    mov rdi, rsp
    call @__fol_wasm_piece
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 1
    lea rcx, [rsp + 16]
    mov qword ptr [rcx], 0
    call @__wasi_fd_read
    test eax, eax
    jnz .failed
    mov rax, [rsp + 16]
    jmp .done
.failed:
    call @__fol_wasm_error
    mov rdi, rbx
    mov rsi, rax
    call @__fol_wasm_file_error
.done:
    add rsp, 32
    pop rbx
    ret
}

// write(file, bytes, count)
.export fn __fol_wasm_call_1(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    mov rdi, rsp
    call @__fol_wasm_piece
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 1
    lea rcx, [rsp + 16]
    mov qword ptr [rcx], 0
    call @__wasi_fd_write
    test eax, eax
    jnz .failed
    mov rax, [rsp + 16]
    jmp .done
.failed:
    call @__fol_wasm_error
    mov rdi, rbx
    mov rsi, rax
    call @__fol_wasm_file_error
.done:
    add rsp, 32
    pop rbx
    ret
}

// writev(file, parts, count)
.export fn __fol_wasm_call_20(file: i64, parts: ptr, count: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    xor r14d, r14d
.part:
    test r13, r13
    jz .written
    dec r13
    mov rsi, [r12]
    mov rdx, [r12 + 8]
    add r12, 16
    test rdx, rdx
    jz .part
    mov rdi, rbx
    call @__fol_wasm_call_1
    test rax, rax
    js .failed
    add r14, rax
    cmp rax, [r12 - 8]
    je .part
    jmp .written
.failed:
    test r14, r14
    jz .done
.written:
    mov rax, r14
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Signals reach no program here: rt_sigaction, rt_sigprocmask, sigaltstack.
.export fn __fol_wasm_call_13() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_14() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_131() -> i64 {
    xor eax, eax
    ret
}

// sched_yield
.export fn __fol_wasm_call_24() -> i64 {
    sub rsp, 8
    call @__wasi_sched_yield
    xor eax, eax
    add rsp, 8
    ret
}

// getpid and gettid
.export fn __fol_wasm_call_39() -> i64 {
    mov eax, 1
    ret
}
.export fn __fol_wasm_call_186() -> i64 {
    mov eax, 1
    ret
}

// futex(word, action, value, timeout): nobody else could ever wake the only
// thread, so waiting without an end is a fault.
.export fn __fol_wasm_call_202(word: ptr, action: u64, value: u64) -> i64 {
    push rbx
    and esi, 127
    jnz .awake
    mov rax, -11
    cmp [rdi], edx
    jne .done
    test r10, r10
    jz .forever
    mov rdi, r10
    xor esi, esi
    call @__fol_wasm_call_35
    mov rax, -110
    jmp .done
.forever:
    lea rdi, [rip + @msg_waiting]
    call @__fol_rt_fault
.awake:
    xor eax, eax
.done:
    pop rbx
    ret
}

// nanosleep(time, left)
.export fn __fol_wasm_call_35(time: ptr) -> i64 {
    push rbx
    sub rsp, 96
    mov rax, [rdi]
    imul rax, rax, 1000000000
    add rax, [rdi + 8]
    mov rbx, rax
    // A subscription: +8 the kind, +16 the clock, +24 the time and +40 whether
    // it is one of the clock itself.
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov qword ptr [rsp + 16], 1
    mov [rsp + 24], rbx
    mov [rsp + 32], rax
    mov [rsp + 40], rax
    mov rdi, rsp
    lea rsi, [rsp + 48]
    mov edx, 1
    lea rcx, [rsp + 80]
    call @__wasi_poll_oneoff
    call @__fol_wasm_error
    add rsp, 96
    pop rbx
    ret
}

// getrandom(bytes, count, flags)
.export fn __fol_wasm_call_318(bytes: ptr, count: u64) -> i64 {
    push rbx
    mov rbx, rsi
    call @__wasi_random_get
    call @__fol_wasm_error
    test rax, rax
    cmovz rax, rbx
    pop rbx
    ret
}

// exit_group(status)
.export fn __fol_wasm_call_231(status: i32) -> i64 {
    sub rsp, 8
    call @exit
    ud2
}

// tgkill(process, thread, signal): the program ends.
.export fn __fol_wasm_call_234() -> i64 {
    ud2
}

// Fills p[0..len] with random bytes: 1, or 0 when there are none.
.export fn entropy_read(p: ptr, len: u64) -> u64 {
    sub rsp, 8
    call @__wasi_random_get
    test eax, eax
    sete al
    movzx eax, al
    add rsp, 8
    ret
}
