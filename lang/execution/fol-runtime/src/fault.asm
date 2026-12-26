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

.section .text, align=16

// Acquires a futex word: 0 free, 1 held, 2 held with waiters.
.export fn __fol_rt_lock(word: ptr) -> void {
    mov ecx, 1
    mov edx, 64
.spin:
    xor eax, eax
    lock cmpxchg [rdi], ecx
    jz .held
.busy:
    pause
    dec edx
    jz .sleep
    cmp dword ptr [rdi], 0
    jne .busy
    jmp .spin
.sleep:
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

// Returns the frame of the quiet attempt that would catch a fault here, or null,
// with the thread record in rdx. No attempt catches a fault raised inside a
// callback that was entered after it began.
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
    ja .none
    cmp qword ptr [rax + 32], 0
    je .done
.none:
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Returns the innermost attempt frame of the calling thread, or null.
.export fn __fol_rt_attempt_inside() -> ptr {
    sub rsp, 8
    call @__fol_rt_thread_find
    test rax, rax
    jz .done
    mov rax, [rax + 32]
.done:
    add rsp, 8
    ret
}

// Notes in the innermost attempt that memory is exhausted, so that its cleanups
// leave values alone that may be half copied. Returns null.
.export fn __fol_rt_attempt_exhausted() -> ptr {
    sub rsp, 8
    call @__fol_rt_attempt_inside
    test rax, rax
    jz .done
    mov qword ptr [rax + 48], 1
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

// Unwinds to the quiet attempt that catches a fault here; returns when there is
// none.
.export fn __fol_rt_attempt_abort() -> void {
    sub rsp, 8
    call @__fol_rt_attempt_active
    test rax, rax
    jz .done
    mov rdi, rax
    mov rsi, rdx
    call @unwind_attempt
.done:
    add rsp, 8
    ret
}

// Leaves an attempt of a thread: runs the cleanups linked to it, newest first,
// and ends the closure loans made since it began. A cleanup is unlinked before it
// runs, so a fault in one goes on with the next.
fn unwind_attempt(frame: ptr, thread: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $frame
    mov r12, $thread
.cleanup:
    mov rdi, [rbx + 40]
    test rdi, rdi
    jz .clean
    mov rax, [rdi]
    mov [rbx + 40], rax
    call [rdi + 8]
    jmp .cleanup
.clean:
    mov rcx, [rbx]
    mov [r12 + 32], rcx
    mov rcx, [rbx + 8]
    cmp rcx, [r12 + 48]
    jae .resume
    mov [r12 + 48], rcx
.resume:
    mov rdi, rbx
    call @__fol_rt_attempt_resume
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Prints the place of a fault after its message and ends the process.
.export fn __fol_rt_die() -> void {
    sub rsp, 8
    call @__fol_rt_report_place
    call @__fol_rt_end
    add rsp, 8
    ret
}

// Ends the process after a fault: by SIGABRT, naming the provider symbol, when a
// callback is running on this thread, else with status 101. A loud attempt is
// unwound instead.
.export fn __fol_rt_end() -> void {
    sub rsp, 8
    call @__fol_rt_thread_find
    test rax, rax
    jz .exit
    mov rcx, [rax + 72]
    test rcx, rcx
    jz .outside
    shl rcx, 4
    add rcx, [rax + 64]
    mov rdx, [rcx - 16]
    mov rcx, [rcx - 8]
    lea rdi, [rip + @msg_callback]
    lea rsi, [rip + @msg_panicked]
    call @__fol_rt_abort_naming
.outside:
    mov rdi, [rax + 32]
    test rdi, rdi
    jz .exit
    mov rsi, rax
    call @unwind_attempt
.exit:
    mov edi, 101
    call @__fol_rt_exit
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
    call @__fol_rt_stderr_lock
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
    call @__fol_rt_stderr_unlock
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

// Reports a NUL-terminated message and ends the process, or unwinds an attempt.
.export fn __fol_rt_fault(msg: ptr) -> void {
    push rbx
    mov rbx, $msg
    call @__fol_rt_attempt_abort
    mov rdi, rbx
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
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
    mov rbx, $status
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    mov rdi, rbx
    call @__fol_rt_exit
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
