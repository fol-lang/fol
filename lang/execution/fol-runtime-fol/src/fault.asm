.arch x86_64
.abi sysv64

.section .rodata, align=8
newline:
    .ascii "\n"
msg_but_index:
    .ascii " but the index is \0"

msg_callback:
    .ascii "fol runtime fault: a FOL callback passed to '\0"
msg_panicked:
    .ascii "' panicked. A callback has no channel to report a failure through, "
    .ascii "and unwinding into C is undefined, so the process is ending here "
    .ascii "rather than returning a value nobody computed.\0"

// Thread pointer of the thread that ends the process, or 0.
.section .bss, align=8
exit_owner:
    .zero 8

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
// Frame on the stack: +0 enclosing frame, +8 closures lent and +24 callbacks
// running when the attempt began, +16 aborted flag.
.export fn fol_rt_logic_attempt(func: ptr, ctx: ptr) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rbx, $func
    mov r12, $ctx
    call @__fol_rt_thread
    mov r13, rax
    mov rcx, [r13 + 32]
    mov [rsp], rcx
    mov rcx, [r13 + 48]
    mov [rsp + 8], rcx
    mov qword ptr [rsp + 16], 0
    mov rcx, [r13 + 72]
    mov [rsp + 24], rcx
    mov [r13 + 32], rsp
    mov rdi, r12
    call rbx
    cmp qword ptr [rsp + 16], 0
    jne .aborted
    mov rcx, [rsp]
    mov [r13 + 32], rcx
    mov eax, 1
    jmp .done
.aborted:
    xor eax, eax
.done:
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns the frame of the attempt that would catch a fault here, or null, with
// the thread record in rdx. No attempt catches a fault raised inside a callback
// that was entered after it began.
.export fn __fol_rt_attempt_active() -> ptr {
    sub rsp, 8
    call @__fol_rt_thread_find
    mov rdx, rax
    test rax, rax
    jz .done
    mov rax, [rdx + 32]
    test rax, rax
    jz .done
    mov rcx, [rdx + 72]
    cmp rcx, [rax + 24]
    jbe .done
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Switches to an attempt frame, resuming after its call with the flag set.
fn[naked] __fol_rt_attempt_resume(frame: ptr) -> void {
    mov qword ptr [rdi + 16], 1
    mov rax, [rdi - 8]
    mov rsp, rdi
    jmp rax
}

// Unwinds to the attempt that catches a fault here, ending the closure loans
// made since it began; returns when there is none.
.export fn __fol_rt_attempt_abort() -> void {
    sub rsp, 8
    call @__fol_rt_attempt_active
    test rax, rax
    jz .done
    mov rcx, [rax]
    mov [rdx + 32], rcx
    mov rcx, [rax + 8]
    cmp rcx, [rdx + 48]
    jae .resume
    mov [rdx + 48], rcx
.resume:
    mov rdi, rax
    call @__fol_rt_attempt_resume
.done:
    add rsp, 8
    ret
}

// Ends the process after its fault was printed: by SIGABRT, naming the provider
// symbol, when a callback is running on this thread, else with status 101.
.export fn __fol_rt_die() -> void {
    sub rsp, 8
    call @__fol_rt_thread_find
    test rax, rax
    jz .exit
    mov rcx, [rax + 72]
    test rcx, rcx
    jz .exit
    shl rcx, 4
    add rcx, [rax + 64]
    mov rdx, [rcx - 16]
    mov rcx, [rcx - 8]
    lea rdi, [rip + @msg_callback]
    lea rsi, [rip + @msg_panicked]
    call @__fol_rt_abort_naming
.exit:
    mov edi, 101
    mov eax, 231
    syscall
    add rsp, 8
    ret
}

// Prints prefix, the text name[0..len] and suffix as one line, then aborts.
.export fn __fol_rt_abort_naming(prefix: ptr, suffix: ptr, name: ptr, len: u64) -> void {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, $prefix
    mov r12, $suffix
    mov rdi, $name
    mov rsi, $len
    lea rdx, [rsp + 8]
    call @__fol_rt_text
    mov rdi, rbx
    call @__fol_rt_write_z
    mov edi, 2
    mov rsi, [rsp + 8]
    mov rdx, [rsp + 16]
    call @__fol_rt_write_all
    mov rdi, r12
    call @__fol_rt_write_z
    mov edi, 2
    lea rsi, [rip + @newline]
    mov edx, 1
    call @__fol_rt_write_all
    call @__fol_rt_abort
    add rsp, 40
    pop r12
    pop rbx
    ret
}

// Raises SIGABRT, first through any installed handler and then by default.
.export fn __fol_rt_abort() -> void {
    push rbx
    sub rsp, 32
    // rt_sigprocmask(SIG_UNBLOCK, {SIGABRT})
    mov qword ptr [rsp], 32
    mov edi, 1
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    mov ebx, 2
.raise:
    mov eax, 39
    syscall
    mov rdi, rax
    mov eax, 186
    syscall
    mov rsi, rax
    mov edx, 6
    mov eax, 234
    syscall
    // rt_sigaction(SIGABRT, SIG_DFL)
    pxor xmm0, xmm0
    movdqu [rsp], xmm0
    movdqu [rsp + 16], xmm0
    mov edi, 6
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
    dec ebx
    jnz .raise
    mov edi, 127
    mov eax, 231
    syscall
    add rsp, 32
    pop rbx
    ret
}

// Lets the first thread report and exit; other ones sleep until the end.
.export fn __fol_rt_exit_claim() -> void {
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    xor eax, eax
    lock cmpxchg [rip + @exit_owner], rcx
    jz .done
    cmp rax, rcx
    je .done
.wait:
    mov eax, 34
    syscall
    jmp .wait
.done:
    ret
}

// Reports a NUL-terminated message and ends the process, or unwinds an attempt.
.export fn __fol_rt_fault(msg: ptr) -> void {
    push rbx
    mov rbx, $msg
    call @__fol_rt_attempt_abort
    call @__fol_rt_exit_claim
    mov rdi, rbx
    call @__fol_rt_write_z
    mov edi, 2
    lea rsi, [rip + @newline]
    mov edx, 1
    call @__fol_rt_write_all
    call @__fol_rt_die
    pop rbx
    ret
}

// Writes a NUL-terminated text to stderr.
.export fn __fol_rt_write_z(text: ptr) -> void {
    mov rsi, $text
    xor edx, edx
.measure:
    cmp byte ptr [rsi + rdx], 0
    je .write
    inc rdx
    jmp .measure
.write:
    mov edi, 2
    jmp @__fol_rt_write_all
}

// Writes a NUL-terminated line to stderr and exits with the given status.
.export fn __fol_rt_exit_with(msg: ptr, status: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov r12, $msg
    mov rbx, $status
    call @__fol_rt_exit_claim
    mov rdi, r12
    call @__fol_rt_write_z
    mov edi, 2
    lea rsi, [rip + @newline]
    mov edx, 1
    call @__fol_rt_write_all
    mov rdi, rbx
    mov eax, 231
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
