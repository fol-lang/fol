.arch x86_64
.abi sysv64

.section .rodata, align=8
newline:
    .ascii "\n"
msg_but_index:
    .ascii " but the index is \0"

// Head and lock of the list of active attempt frames across all threads.
.section .data, align=8
attempt_head:
    .quad 0
attempt_lock:
    .quad 0

.section .text, align=16

// Acquires a futex word: 0 free, 1 held, 2 held with waiters.
.export fn __fol_rt_lock(word: ptr) -> void {
    mov ecx, 1
    mov edx, 64
.spin:
    xor eax, eax
    lock cmpxchg [rdi], ecx
    jz .held
    pause
    dec edx
    jnz .spin
    mov r8, rdi
.wait:
    mov eax, 2
    xchg [r8], eax
    test eax, eax
    jz .held
    mov rdi, r8
    mov rsi, 128
    mov rdx, 2
    xor r10, r10
    mov rax, 202
    syscall
    jmp .wait
.held:
    ret
}

// Releases a futex word and wakes one waiter when the word was contended.
.export fn __fol_rt_unlock(word: ptr) -> void {
    xor eax, eax
    xchg [rdi], eax
    cmp eax, 2
    jne .done
    mov rsi, 129
    mov rdx, 1
    mov rax, 202
    syscall
.done:
    ret
}

// Runs func(ctx) and returns 1, or 0 when a runtime fault unwound it.
// Frame on the stack: +0 next frame, +8 thread pointer, +16 aborted flag.
.export fn fol_rt_logic_attempt(func: ptr, ctx: ptr) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, $func
    mov r12, $ctx
    // mov rax, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    mov [rsp + 8], rax
    mov qword ptr [rsp + 16], 0
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_lock
    mov rax, [rip + @attempt_head]
    mov [rsp], rax
    mov [rip + @attempt_head], rsp
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_unlock
    mov rdi, r12
    call rbx
    cmp qword ptr [rsp + 16], 0
    jne .aborted
    mov rdi, rsp
    call @__fol_rt_attempt_unlink
    mov eax, 1
    jmp .done
.aborted:
    xor eax, eax
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Removes one frame from the active attempt list.
fn __fol_rt_attempt_unlink(frame: ptr) -> void {
    push rbx
    mov rbx, $frame
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_lock
    lea rax, [rip + @attempt_head]
.scan:
    mov rcx, [rax]
    test rcx, rcx
    jz .unlock
    cmp rcx, rbx
    je .found
    mov rax, rcx
    jmp .scan
.found:
    mov rdx, [rbx]
    mov [rax], rdx
.unlock:
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_unlock
    pop rbx
    ret
}

// Finds the innermost attempt frame of the calling thread, or null.
fn __fol_rt_attempt_current() -> ptr {
    push rbx
    xor ebx, ebx
    cmp qword ptr [rip + @attempt_head], 0
    je .done
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_lock
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    mov rbx, [rip + @attempt_head]
.scan:
    test rbx, rbx
    jz .unlock
    cmp [rbx + 8], rcx
    je .unlock
    mov rbx, [rbx]
    jmp .scan
.unlock:
    lea rdi, [rip + @attempt_lock]
    call @__fol_rt_unlock
.done:
    mov rax, rbx
    pop rbx
    ret
}

// Switches to an attempt frame, resuming after its call with the flag set.
fn[naked] __fol_rt_attempt_resume(frame: ptr) -> void {
    mov qword ptr [rdi + 16], 1
    mov rax, [rdi - 8]
    mov rsp, rdi
    jmp rax
}

// Unwinds to the calling thread's innermost attempt; returns when none is active.
.export fn __fol_rt_attempt_abort() -> void {
    push rbx
    call @__fol_rt_attempt_current
    test rax, rax
    jz .done
    mov rbx, rax
    mov rdi, rax
    call @__fol_rt_attempt_unlink
    mov rdi, rbx
    call @__fol_rt_attempt_resume
.done:
    pop rbx
    ret
}

// Reports a NUL-terminated message and exits 101, or unwinds an active attempt.
.export fn __fol_rt_fault(msg: ptr) -> void {
    push rbx
    mov rbx, $msg
    call @__fol_rt_attempt_abort
    mov rdi, rbx
    mov rsi, 101
    call @__fol_rt_exit_with
    pop rbx
    ret
}

// Writes a NUL-terminated line to stderr and exits with the given status.
.export fn __fol_rt_exit_with(msg: ptr, status: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $msg
    mov r12, $status
    xor edx, edx
.measure:
    cmp byte ptr [rbx + rdx], 0
    je .write
    inc rdx
    jmp .measure
.write:
    mov rdi, 2
    mov rsi, rbx
    call @__fol_rt_write_all
    mov rdi, 2
    lea rsi, [rip + @newline]
    mov rdx, 1
    call @__fol_rt_write_all
    mov rdi, r12
    mov rax, 231
    syscall
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Faults with "<msg><len> but the index is <idx>".
.export fn __fol_rt_fault_index(msg: ptr, len: i64, idx: i64) -> void {
    push rbx
    push r12
    sub rsp, 264
    mov rbx, $len
    mov r12, $idx
    mov rsi, rdi
    mov rdi, rsp
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, rbx
    mov rdx, rbx
    sar rdx, 63
    call @__fol_rt_fmt_i128
    mov rdi, rax
    lea rsi, [rip + @msg_but_index]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, r12
    mov rdx, r12
    sar rdx, 63
    call @__fol_rt_fmt_i128
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_rt_fault
    add rsp, 264
    pop r12
    pop rbx
    ret
}

// Faults with "<msg><value>" for a signed 128-bit value.
.export fn __fol_rt_fault_i128(msg: ptr, lo: u64, hi: i64) -> void {
    push rbx
    push r12
    sub rsp, 264
    mov rbx, $lo
    mov r12, $hi
    mov rsi, rdi
    mov rdi, rsp
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_fmt_i128
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_rt_fault
    add rsp, 264
    pop r12
    pop rbx
    ret
}

// Appends a NUL-terminated string without its terminator; returns the new end.
.export fn __fol_rt_fmt_str(dst: ptr, src: ptr) -> ptr {
    mov rax, $dst
.copy:
    mov cl, byte ptr [rsi]
    test cl, cl
    jz .done
    mov byte ptr [rax], cl
    inc rsi
    inc rax
    jmp .copy
.done:
    ret
}

// Appends a signed 128-bit decimal; returns the new end.
.export fn __fol_rt_fmt_i128(dst: ptr, lo: u64, hi: i64) -> ptr {
    test $hi, $hi
    jns .magnitude
    mov byte ptr [rdi], 45
    inc rdi
    neg rsi
    adc rdx, 0
    neg rdx
.magnitude:
    mov rax, rdi
    jmp @__fol_rt_fmt_u128
}

// Appends an unsigned 128-bit decimal; returns the new end.
.export fn __fol_rt_fmt_u128(dst: ptr, lo: u64, hi: u64) -> ptr {
    sub rsp, 56
    mov r8, $lo
    mov r9, $hi
    mov r10, 10
    lea r11, [rsp + 48]
.digit:
    xor edx, edx
    mov rax, r9
    div r10
    mov r9, rax
    mov rax, r8
    div r10
    mov r8, rax
    add dl, 48
    dec r11
    mov byte ptr [r11], dl
    mov rax, r8
    or rax, r9
    jnz .digit
    lea rcx, [rsp + 48]
    mov rax, rdi
.copy:
    mov dl, byte ptr [r11]
    mov byte ptr [rax], dl
    inc rax
    inc r11
    cmp r11, rcx
    jne .copy
    add rsp, 56
    ret
}
