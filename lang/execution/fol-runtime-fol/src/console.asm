.arch x86_64
.abi sysv64

// Standard output and standard error, each written under its own lock, and the
// end of the process.

.section .rodata, align=8
line_feed:
    .byte 10
no_text:
    .byte 0

// Standard output: +0 lock, +8 count of retained bytes, +16 those bytes, +1040
// whether the process is ending.
.section .bss, align=16
stdout_state:
    .zero 1048
stderr_lock:
    .zero 8
// One once fork frees both streams in a child.
console_hooked:
    .zero 8
exiting_thread:
    .zero 8

.section .text, align=16

// Writes bytes past the retained output: zero or a failure code. A process
// without a standard output discards them.
fn stdout_direct(p: ptr, len: u64) -> i64 {
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 1
.more:
    test rdx, rdx
    jz .complete
    mov eax, 1
    syscall
    cmp rax, -4
    je .more
    cmp rax, -9
    je .complete
    test rax, rax
    js .done
    jz .stuck
    add rsi, rax
    sub rdx, rax
    jmp .more
.stuck:
    mov rax, -4106
    ret
.complete:
    xor eax, eax
.done:
    ret
}

// Writes the retained output and keeps what a failure leaves: zero or a
// failure code.
fn stdout_flush(state: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    xor r12d, r12d
.more:
    mov rdx, [rbx + 8]
    sub rdx, r12
    jz .settle
    mov edi, 1
    lea rsi, [rbx + r12 + 16]
    mov eax, 1
    syscall
    cmp rax, -4
    je .more
    cmp rax, -9
    cmove rax, rdx
    test rax, rax
    js .settle
    jz .stuck
    add r12, rax
    jmp .more
.stuck:
    mov rax, -4200
.settle:
    xor ecx, ecx
    test rax, rax
    cmovg rax, rcx
    // Move the rest to the front.
    mov rdx, [rbx + 8]
    sub rdx, r12
    mov [rbx + 8], rdx
    lea rsi, [rbx + r12 + 16]
.move:
    cmp rcx, rdx
    jae .done
    mov r8b, byte ptr [rsi + rcx]
    mov byte ptr [rbx + rcx + 16], r8b
    inc rcx
    jmp .move
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Retains bytes, writing earlier ones when they do not fit and long texts at
// once: zero or a failure code. Nothing is retained once the process ends.
fn stdout_put(state: ptr, p: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r13, rsi
    mov r12, rdx
    xor r14d, r14d
    cmp qword ptr [rbx + 1040], 0
    mov eax, 1024
    cmove r14d, eax
    mov rax, r14
    sub rax, [rbx + 8]
    cmp r12, rax
    jbe .fits
    call @stdout_flush
    test rax, rax
    js .done
.fits:
    cmp r12, r14
    jae .direct
    lea rdi, [rbx + 16]
    add rdi, [rbx + 8]
    mov rsi, r13
    mov rdx, r12
    call @__fol_rt_memcpy
    add [rbx + 8], r12
    xor eax, eax
    jmp .done
.direct:
    mov rdi, r13
    mov rsi, r12
    call @stdout_direct
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Sends bytes to standard output, where a line feed completes everything up to
// it: zero or a failure code.
fn stdout_write(state: ptr, p: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r13, rsi
    mov r14, rdx
    // r12 is the length of the complete lines.
    mov r12, rdx
.scan:
    test r12, r12
    jz .partial
    cmp byte ptr [r13 + r12 - 1], 10
    je .lines
    dec r12
    jmp .scan
.lines:
    cmp qword ptr [rbx + 8], 0
    jne .retained
    mov rdi, r13
    mov rsi, r12
    call @stdout_direct
    jmp .written
.retained:
    mov rsi, r13
    mov rdx, r12
    call @stdout_put
    test rax, rax
    js .done
    mov rdi, rbx
    call @stdout_flush
.written:
    test rax, rax
    js .done
    jmp .tail
.partial:
    // A complete line left by a failure goes first.
    mov rcx, [rbx + 8]
    test rcx, rcx
    jz .tail
    cmp byte ptr [rbx + rcx + 15], 10
    jne .tail
    call @stdout_flush
    test rax, rax
    js .done
.tail:
    mov rdi, rbx
    lea rsi, [r13 + r12]
    mov rdx, r14
    sub rdx, r12
    call @stdout_put
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Frees the streams in a child from writers that do not run there, dropping the
// output that such a writer retained.
fn console_forked() -> void {
    mov dword ptr [rip + @stderr_lock], 0
    xor eax, eax
    lea rdx, [rip + @stdout_state]
    xchg [rdx], eax
    test eax, eax
    jz .done
    mov qword ptr [rdx + 8], 0
.done:
    ret
}

fn console_hook() -> void {
    cmp qword ptr [rip + @console_hooked], 0
    jne .hooked
    sub rsp, 8
    mov edi, 2
    xor esi, esi
    xor edx, edx
    lea rcx, [rip + @console_forked]
    call @__fol_rt_fork_hook
    mov qword ptr [rip + @console_hooked], 1
    add rsp, 8
.hooked:
    ret
}

// Prints bytes, followed by a line feed when line is set. A closed pipe ends
// the process quietly, and any other failure is recorded.
fn stdout_print(p: ptr, len: u64, line: u64) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdi
    mov r13, rsi
    mov r14, rdx
    call @console_hook
    lea rbx, [rip + @stdout_state]
    mov rdi, rbx
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @stdout_write
    test rax, rax
    js .unlock
    mov rdi, rbx
    test r14, r14
    jz .flush
    lea rsi, [rip + @line_feed]
    mov edx, 1
    call @stdout_write
    jmp .unlock
.flush:
    call @stdout_flush
.unlock:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_unlock
    test r12, r12
    jns .done
    cmp r12, -32
    je .closed
    mov rdi, r12
    call @__fol_rt_note_os_error
    jmp .done
.closed:
    xor edi, edi
    call @__fol_rt_exit
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Tries once more to write the output that failed writes left behind. Later
// output, such as that of exit handlers, is written at once.
fn stdout_end() -> void {
    push rbx
    lea rbx, [rip + @stdout_state]
    mov ecx, 1
    xor eax, eax
    lock cmpxchg [rbx], ecx
    jnz .done
    mov rdi, rbx
    call @stdout_flush
    mov qword ptr [rbx + 8], 0
    mov qword ptr [rbx + 1040], 1
    mov rdi, rbx
    call @__fol_rt_unlock
.done:
    pop rbx
    ret
}

// Runs the C library's exit handlers and ends the process. One thread does so;
// others that end the process meanwhile stop here.
.export fn __fol_rt_exit(status: i64) -> void {
    push rbx
    mov rbx, rdi
    call @stdout_end
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    xor eax, eax
    lock cmpxchg [rip + @exiting_thread], rcx
    jz .leave
    cmp rax, rcx
    je .leave
.pause:
    mov eax, 34
    syscall
    jmp .pause
.leave:
    mov rdi, rbx
    call @exit
    pop rbx
    ret
}

.export fn __fol_rt_stderr_lock() -> void {
    sub rsp, 8
    call @console_hook
    add rsp, 8
    lea rdi, [rip + @stderr_lock]
    jmp @__fol_rt_lock
}

.export fn __fol_rt_stderr_unlock() -> void {
    lea rdi, [rip + @stderr_lock]
    jmp @__fol_rt_unlock
}

// Writes count pieces, each an address and a length, to standard error without
// letting other output between them. A failure drops the rest.
fn stderr_gather(pieces: ptr, count: u64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    call @__fol_rt_stderr_lock
.more:
    mov edi, 2
    mov rsi, rbx
    mov rdx, r12
    mov eax, 20
    syscall
    cmp rax, -4
    je .more
    test rax, rax
    jle .done
.piece:
    mov rcx, [rbx + 8]
    cmp rax, rcx
    jb .part
    sub rax, rcx
    add rbx, 16
    dec r12
    jnz .piece
    jmp .done
.part:
    add [rbx], rax
    sub [rbx + 8], rax
    jmp .more
.done:
    call @__fol_rt_stderr_unlock
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Writes the bytes to standard output, or to standard error for any other
// descriptor.
.export fn __fol_rt_write_fd(fd: i32, p: ptr, len: u64) -> void {
    cmp edi, 1
    je .stdout
    sub rsp, 24
    mov [rsp], rsi
    mov [rsp + 8], rdx
    mov rdi, rsp
    mov esi, 1
    call @stderr_gather
    add rsp, 24
    ret
.stdout:
    mov rdi, rsi
    mov rsi, rdx
    xor edx, edx
    jmp @stdout_print
}

// Does the same with a line feed after the bytes.
.export fn __fol_rt_write_line(fd: i32, p: ptr, len: u64) -> void {
    cmp edi, 1
    je .stdout
    lea rdi, [rip + @no_text]
    jmp @__fol_rt_report
.stdout:
    mov rdi, rsi
    mov rsi, rdx
    mov edx, 1
    jmp @stdout_print
}

// Writes a NUL-terminated prefix, the bytes and a line feed to standard error.
.export fn __fol_rt_report(prefix: ptr, p: ptr, len: u64) -> void {
    sub rsp, 56
    mov [rsp], rdi
    mov [rsp + 16], rsi
    mov [rsp + 24], rdx
    xor eax, eax
.measure:
    cmp byte ptr [rdi + rax], 0
    je .measured
    inc rax
    jmp .measure
.measured:
    mov [rsp + 8], rax
    lea rax, [rip + @line_feed]
    mov [rsp + 32], rax
    mov qword ptr [rsp + 40], 1
    mov rdi, rsp
    mov esi, 3
    call @stderr_gather
    add rsp, 56
    ret
}
