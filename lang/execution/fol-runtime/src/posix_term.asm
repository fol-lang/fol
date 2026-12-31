.arch x86_64
.abi sysv64

// Terminals, pseudo-terminals, device control and key input.

.section .rodata, align=8
path_ptmx:
    .ascii "/dev/ptmx\0"
path_self:
    .ascii "/proc/self/fd/\0"
path_pts:
    .ascii "/dev/pts/\0"
// Permitted device requests as (request, bytes exchanged) pairs.
ioctl_requests:
    .u32 0x541b, 4, 0x5411, 4, 0x540f, 4, 0x5410, 4, 0x5415, 4, 0x5416, 4
    .u32 0x5417, 4, 0x5418, 4, 0x5421, 4, 0x5413, 8, 0x5414, 8
    .u32 0x5422, 0, 0x540c, 0, 0x540d, 0, 0x5451, 0, 0x5450, 0
    .u32 0x400454ca, 40, 0x8913, 40, 0x8914, 40, 0x8916, 40, 0x891c, 40, 0x8922, 40, 0, 0

.section .data, align=8
// Terminal held in raw mode: its descriptor plus one, and the saved settings.
raw_endpoint:
    .quad 0
raw_saved:
    .zero 64
// Holds on raw mode, and one when it was on before the first.
raw_holds:
    .quad 0
raw_before:
    .quad 0
// Size probed last, as rows in the low and columns in the high half.
size_probed:
    .quad 0
size_until:
    .quad 0
// Standard input shared by all readers: owner word, sticky end mark, and the
// consumed and filled byte counts of input_bytes.
input_lock:
    .quad 0
input_ended:
    .quad 0
input_used:
    .quad 0
input_filled:
    .quad 0
// One while a timed-out key request is owed the next byte, and the byte read
// for it, plus one.
input_owed:
    .quad 0
input_held:
    .quad 0
// One once fork frees the input in a child.
input_hooked:
    .quad 0
// Input that a failed text read had taken already, as a buffer, and how many of
// its bytes were given out since. It goes before input_bytes.
input_kept:
    .quad 0, 0, 0
input_kept_used:
    .quad 0
.section .bss, align=16
input_bytes:
    .zero 8192

.section .text, align=16

// Runs a device request, retrying interruptions.
fn control(fd: i32, request: u64, arg: ptr) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rdx, rsi
    mov esi, edi
    mov edi, 16
    call @__fol_rt_retry
    add rsp, 8
    ret
}

// Issues a permitted device request with a copy of bytes as its argument and
// stores the copy, updated on success.
.export fn fol_rt_fd_ioctl(handle: i64, request: i64, bytes: ptr, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 64
    mov rbx, rdi
    mov r12, rsi
    mov r15, rcx
    mov rdi, rdx
    mov esi, 1
    call @__fol_rt_vec_slice
    mov r13, rax
    mov r14, rdx
    lea rcx, [rip + @ioctl_requests]
.match:
    mov rax, -4122
    mov edx, [rcx]
    test edx, edx
    jz .failed
    add rcx, 8
    cmp rdx, r12
    jne .match
    mov rax, -4123
    mov edx, [rcx - 4]
    cmp rdx, r14
    jne .failed
    mov rdi, rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .failed
    mov rbx, rax
    xor edx, edx
    test r14, r14
    jz .issue
    mov rdi, rsp
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
    mov rdx, rsp
.issue:
    mov edi, [rbx + 8]
    mov rsi, r12
    call @control
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r12
    test rax, rax
    js .failed
    mov r13, rsp
.failed:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rax
    call @__fol_rt_set_ioctl_result
    mov rdi, r15
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_out_bytes
    add rsp, 64
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Packs terminal dimensions as a kernel window size: 0, or a failure code for
// the first that does not fit 16 bits.
fn window_size(rows: i64, cols: i64, xpix: i64, ypix: i64, out: ptr) -> i64 {
    mov r9d, 65535
    mov rax, -4125
    cmp rdi, r9
    ja .done
    mov word ptr [r8], di
    dec rax
    cmp rsi, r9
    ja .done
    mov word ptr [r8 + 2], si
    dec rax
    cmp rdx, r9
    ja .done
    mov word ptr [r8 + 4], dx
    dec rax
    cmp rcx, r9
    ja .done
    mov word ptr [r8 + 6], cx
    xor eax, eax
.done:
    ret
}

// Stores the handles of a new terminal's master and slave ends, or two -1.
// Frame: +0 result pair, +16 window size, +24 scratch, +32 slave path.
.export fn fol_rt_pty_open(cols: i64, rows: i64, xpix: i64, ypix: i64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 72
    mov r14, r8
    mov rbx, -1
    mov [rsp], rbx
    mov [rsp + 8], rbx
    mov rax, rdi
    mov rdi, rsi
    mov rsi, rax
    lea r8, [rsp + 16]
    call @window_size
    test rax, rax
    js .finish
    mov edi, 2
    call @__fol_rt_fd_reserve
    test rax, rax
    js .finish
    mov r13, rax
    // open("/dev/ptmx", O_RDWR | O_NOCTTY | O_CLOEXEC)
    mov edi, 2
    lea rsi, [rip + @path_ptmx]
    mov edx, 0x80102
    xor ecx, ecx
    call @__fol_rt_retry
    test rax, rax
    js .finish
    mov rbx, rax
    // Read the terminal's number, then unlock it.
    mov edi, ebx
    mov esi, 0x80045430
    lea rdx, [rsp + 24]
    call @control
    test rax, rax
    js .close
    mov dword ptr [rsp + 28], 0
    mov edi, ebx
    mov esi, 0x40045431
    lea rdx, [rsp + 28]
    call @control
    test rax, rax
    js .close
    lea rdi, [rsp + 32]
    lea rsi, [rip + @path_pts]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, [rsp + 24]
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    mov edi, 2
    lea rsi, [rsp + 32]
    mov edx, 0x80102
    xor ecx, ecx
    call @__fol_rt_retry
    test rax, rax
    js .close
    mov r12, rax
    cmp qword ptr [rsp + 16], 0
    je .publish
    mov edi, ebx
    mov esi, 0x5414
    lea rdx, [rsp + 16]
    call @control
    test rax, rax
    jns .publish
    mov r13, rax
    mov edi, r12d
    call @__fol_rt_close
    mov rax, r13
.close:
    mov r13, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r13
    jmp .finish
.publish:
    mov [rsp], r13
    mov rdi, r13
    mov esi, ebx
    mov edx, 8
    call @__fol_rt_fd_insert
    lea rdi, [r13 + 1]
    mov [rsp + 8], rdi
    mov esi, r12d
    mov edx, 9
    call @__fol_rt_fd_insert
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, r14
    mov rsi, rsp
    mov edx, 2
    call @__fol_rt_out_words
    add rsp, 72
    pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_pty_resize(master: i64, cols: i64, rows: i64, xpix: i64, ypix: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r13
    mov rsi, r12
    mov rdx, r14
    mov rcx, r15
    mov r8, rsp
    call @window_size
    test rax, rax
    js .put
    mov edi, [rbx + 8]
    mov esi, 0x5414
    mov rdx, rsp
    call @control
.put:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Reads a kernel record of a terminal handle with a device request: zero or a
// failure code.
fn terminal_query(handle: i64, request: u64, record: ptr) -> i64 {
    push rbx; push r12; push r13
    mov r12, rsi
    mov r13, rdx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .done
    mov rbx, rax
    mov edi, [rax + 8]
    mov rsi, r12
    mov rdx, r13
    call @control
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Stores [columns, rows, width, height] of a terminal; empty on failure.
.export fn fol_rt_tty_size(handle: i64, out: ptr) -> void {
    push rbx
    sub rsp, 48
    mov rbx, rsi
    mov esi, 0x5413
    lea rdx, [rsp + 32]
    call @terminal_query
    mov rdx, rax
    test rax, rax
    js .store
    movzx eax, word ptr [rsp + 34]
    mov [rsp], rax
    movzx eax, word ptr [rsp + 32]
    mov [rsp + 8], rax
    movzx eax, word ptr [rsp + 36]
    mov [rsp + 16], rax
    movzx eax, word ptr [rsp + 38]
    mov [rsp + 24], rax
    mov edx, 4
.store:
    mov rdi, rbx
    mov rsi, rsp
    call @__fol_rt_finish_words
    add rsp, 48
    pop rbx
    ret
}

// Stores [input, output, control, local, minimum, time] settings; empty on
// failure.
.export fn fol_rt_tty_getattr(handle: i64, out: ptr) -> void {
    push rbx
    sub rsp, 96
    mov rbx, rsi
    mov esi, 0x5401
    lea rdx, [rsp + 48]
    call @terminal_query
    mov rdx, rax
    test rax, rax
    js .store
    mov eax, [rsp + 48]
    mov [rsp], rax
    mov eax, [rsp + 52]
    mov [rsp + 8], rax
    mov eax, [rsp + 56]
    mov [rsp + 16], rax
    mov eax, [rsp + 60]
    mov [rsp + 24], rax
    movzx eax, byte ptr [rsp + 71]
    mov [rsp + 32], rax
    movzx eax, byte ptr [rsp + 70]
    mov [rsp + 40], rax
    mov edx, 6
.store:
    mov rdi, rbx
    mov rsi, rsp
    call @__fol_rt_finish_words
    add rsp, 96
    pop rbx
    ret
}

// Foreground process group of a terminal.
.export fn fol_rt_tty_getpgrp(handle: i64) -> i64 {
    sub rsp, 24
    mov esi, 0x540f
    mov rdx, rsp
    call @terminal_query
    test rax, rax
    js .finish
    mov eax, [rsp]
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 24
    ret
}

.export fn fol_rt_tty_setpgrp(handle: i64, group: i64) -> i64 {
    sub rsp, 24
    mov [rsp], esi
    xor r8d, r8d
    lea rax, [rsi - 1]
    cmp rax, 0x7fffffff
    jb .call
    mov r8, -4167
.call:
    mov esi, 16
    mov edx, 0x5410
    mov rcx, rsp
    call @__fol_rt_fd_call
    add rsp, 24
    ret
}

// Stores the path of a terminal's device; empty on failure.
// Frame: +0 path of 256 bytes, +256 descriptor's status, +400 path's status,
// +544 link name.
.export fn fol_rt_tty_name(handle: i64, out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 576
    mov r12, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .failed
    mov rbx, rax
    mov edi, [rax + 8]
    mov esi, 0x5401
    lea rdx, [rsp + 400]
    call @control
    test rax, rax
    js .put
    lea rdi, [rsp + 544]
    lea rsi, [rip + @path_self]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, [rbx + 8]
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    lea rdi, [rsp + 544]
    mov rsi, rsp
    mov edx, 255
    mov eax, 89
    syscall
    test rax, rax
    js .nameless
    mov byte ptr [rsp + rax], 0
    mov r13, rax
    mov edi, [rbx + 8]
    lea rsi, [rsp + 256]
    mov eax, 5
    syscall
    test rax, rax
    js .put
    mov rdi, rsp
    lea rsi, [rsp + 400]
    mov eax, 4
    syscall
    test rax, rax
    js .nameless
    // The name must lead to the same device node.
    mov rax, [rsp + 256]
    cmp rax, [rsp + 400]
    jne .nameless
    mov rax, [rsp + 264]
    cmp rax, [rsp + 408]
    jne .nameless
    mov rax, r13
    jmp .put
.nameless:
    mov rax, -19
.put:
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
.failed:
    mov rdi, rax
    call @__fol_rt_finish
    xor edx, edx
    test rax, rax
    cmovns rdx, rax
    mov rdi, r12
    mov rsi, rsp
    call @__fol_rt_out_text
    add rsp, 576
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_tty_isatty(handle: i64) -> u8 {
    push rbx
    sub rsp, 64
    call @__fol_rt_fd_resolve
    mov rdi, rax
    test rax, rax
    js .unknown
    mov rbx, rax
    mov edi, [rax + 8]
    mov esi, 0x5401
    mov rdx, rsp
    call @control
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    call @__fol_rt_clear_os_error
    xor eax, eax
    test rbx, rbx
    setns al
    jmp .done
.unknown:
    call @__fol_rt_finish
    xor eax, eax
.done:
    add rsp, 64
    pop rbx
    ret
}

// Applies [input, output, control, local, minimum, time] settings now (0),
// after output drains (1), or also discarding input (2).
.export fn fol_rt_tty_setattr(handle: i64, action: i64, attrs: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 64
    mov r12, rsi
    mov r13, rdx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov rbx, rax
    mov rax, -4129
    cmp r12, 2
    ja .put
    mov rdi, r13
    mov esi, 8
    call @__fol_rt_vec_slice
    mov r13, rax
    mov rax, -4130
    cmp rdx, 6
    jne .put
    mov edi, [rbx + 8]
    mov esi, 0x5401
    mov rdx, rsp
    call @control
    test rax, rax
    js .put
    // The top bit of the input flags is private to the C library.
    mov eax, [r13]
    and eax, 0x7fffffff
    mov [rsp], eax
    mov eax, [r13 + 8]
    mov [rsp + 4], eax
    mov eax, [r13 + 16]
    mov [rsp + 8], eax
    mov eax, [r13 + 24]
    mov [rsp + 12], eax
    mov rdi, [r13 + 32]
    call @clamp_byte
    mov byte ptr [rsp + 23], al
    mov rdi, [r13 + 40]
    call @clamp_byte
    mov byte ptr [rsp + 22], al
    mov edi, [rbx + 8]
    lea rsi, [r12 + 0x5402]
    mov rdx, rsp
    call @control
.put:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

fn clamp_byte(value: i64) -> u64 {
    mov rax, rdi
    xor ecx, ecx
    test rax, rax
    cmovs rax, rcx
    mov ecx, 255
    cmp rax, rcx
    cmovg rax, rcx
    ret
}

// Puts the terminal on standard input into raw mode, or restores it: zero or a
// failure code. The caller holds the lock.
fn raw_switch(enable: u8) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 64
    xor r13d, r13d
    mov rbx, [rip + @raw_endpoint]
    test dil, dil
    jz .restore
    test rbx, rbx
    jnz .done
    xor edi, edi
    mov esi, 3
    call @__fol_rt_dup
    mov r13, rax
    test rax, rax
    js .done
    mov r12, rax
    mov edi, eax
    mov esi, 0x5401
    lea rdx, [rip + @raw_saved]
    call @control
    test rax, rax
    js .refuse
    lea rsi, [rip + @raw_saved]
    mov rdi, rsp
    mov edx, 36
    call @__fol_rt_memcpy
    // Clear input translation, output processing, echo, line editing and
    // signals; select 8 data bits and single-byte reads.
    and dword ptr [rsp], 0x7ffffa14
    and dword ptr [rsp + 4], -2
    and dword ptr [rsp + 8], -305
    or dword ptr [rsp + 8], 48
    and dword ptr [rsp + 12], -32844
    mov byte ptr [rsp + 22], 0
    mov byte ptr [rsp + 23], 1
    mov edi, r12d
    mov esi, 0x5402
    mov rdx, rsp
    call @control
    test rax, rax
    js .refuse
    lea rbx, [r12 + 1]
    jmp .remember
.refuse:
    mov r13, rax
    mov edi, r12d
    call @__fol_rt_close
    jmp .done
.restore:
    test rbx, rbx
    jz .done
    lea edi, [rbx - 1]
    mov esi, 0x5402
    lea rdx, [rip + @raw_saved]
    call @control
    mov r13, rax
    test rax, rax
    js .done
    lea edi, [rbx - 1]
    call @__fol_rt_close
    xor ebx, ebx
.remember:
    mov [rip + @raw_endpoint], rbx
    xor r13d, r13d
.done:
    mov rax, r13
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

// Ends a change of raw mode with its result. Returns whether raw mode is held.
fn raw_finish(result: i64) -> u8 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rdi
    mov rbx, [rip + @raw_endpoint]
    mov edi, 4
    call @__fol_rt_shared_unlock
    mov rdi, r12
    call @__fol_rt_finish
    xor eax, eax
    test rbx, rbx
    setne al
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Switches raw mode on or off, whatever holds there are.
.export fn fol_rt_raw_mode(enable: u8) -> u8 {
    push rbx
    mov ebx, edi
    mov edi, 4
    call @__fol_rt_shared_lock
    mov edi, ebx
    call @raw_switch
    mov rdi, rax
    call @raw_finish
    pop rbx
    ret
}

// Adds a hold on raw mode or ends one. The first hold switches raw mode on, and
// the end of the last switches it off unless it was on before the first.
.export fn fol_rt_raw_mode_hold(enable: u8) -> u8 {
    push rbx
    mov ebx, edi
    mov edi, 4
    call @__fol_rt_shared_lock
    test bl, bl
    jz .end
    cmp qword ptr [rip + @raw_holds], 0
    jne .hold
    xor eax, eax
    cmp qword ptr [rip + @raw_endpoint], 0
    setne al
    mov [rip + @raw_before], rax
.hold:
    mov edi, 1
    call @raw_switch
    test rax, rax
    js .done
    inc qword ptr [rip + @raw_holds]
    jmp .done
.end:
    xor eax, eax
    cmp qword ptr [rip + @raw_holds], 0
    je .done
    dec qword ptr [rip + @raw_holds]
    jnz .done
    cmp qword ptr [rip + @raw_before], 0
    jne .done
    xor edi, edi
    call @raw_switch
.done:
    mov rdi, rax
    call @raw_finish
    pop rbx
    ret
}

// Size of the first standard stream that is a sized terminal, else 24 by 80,
// reused for 200 ms. Rows are in the low 32 bits and columns in the high.
fn terminal_size() -> u64 {
    push rbx; push r12
    sub rsp, 24
    mov edi, 5
    call @__fol_rt_shared_lock
    call @fol_rt_clock_monotonic_ns
    mov r12, rax
    mov rbx, [rip + @size_probed]
    cmp rax, [rip + @size_until]
    jb .done
    xor r8d, r8d
    mov [rsp + 8], r8
.stream:
    mov edi, [rsp + 8]
    mov esi, 0x5413
    mov rdx, rsp
    mov qword ptr [rsp], 0
    call @control
    test rax, rax
    js .next
    movzx ebx, word ptr [rsp]
    movzx eax, word ptr [rsp + 2]
    test ebx, ebx
    jz .next
    test eax, eax
    jz .next
    shl rax, 32
    or rbx, rax
    jmp .store
.next:
    inc qword ptr [rsp + 8]
    cmp qword ptr [rsp + 8], 3
    jb .stream
    mov rbx, 0x5000000018
.store:
    mov [rip + @size_probed], rbx
    call @fol_rt_clock_monotonic_ns
    add rax, 200000000
    mov [rip + @size_until], rax
.done:
    mov edi, 5
    call @__fol_rt_shared_unlock
    mov rax, rbx
    add rsp, 24
    pop r12; pop rbx
    ret
}

.export fn fol_rt_term_rows() -> i64 {
    sub rsp, 8
    call @terminal_size
    mov eax, eax
    add rsp, 8
    ret
}

.export fn fol_rt_term_cols() -> i64 {
    sub rsp, 8
    call @terminal_size
    shr rax, 32
    add rsp, 8
    ret
}

// Frees the input from a reader that does not run in the child.
fn input_forked() -> void {
    mov qword ptr [rip + @input_lock], 0
    ret
}

// Takes the shared input before a deadline: 1, or 0 when time ran out.
fn input_enter(deadline: i64) -> u64 {
    push rbx
    sub rsp, 16
    mov rbx, rdi
    cmp qword ptr [rip + @input_hooked], 0
    jne .hooked
    mov edi, 5
    xor esi, esi
    xor edx, edx
    lea rcx, [rip + @input_forked]
    call @__fol_rt_fork_hook
    mov qword ptr [rip + @input_hooked], 1
.hooked:
    xor eax, eax
    mov ecx, 1
    lock cmpxchg [rip + @input_lock], ecx
    jz .entered
.contend:
    // Held elsewhere: mark a waiter and sleep for the time left.
    mov eax, 2
    xchg [rip + @input_lock], eax
    test eax, eax
    jz .entered
    mov rdi, rbx
    call @__fol_rt_time_left
    xor r10d, r10d
    test rax, rax
    jz .done
    js .sleep
    xor edx, edx
    mov ecx, 1000
    div rcx
    imul rdx, rdx, 1000000
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov r10, rsp
.sleep:
    lea rdi, [rip + @input_lock]
    mov esi, 128
    mov edx, 2
    mov eax, 202
    syscall
    jmp .contend
.entered:
    mov eax, 1
.done:
    add rsp, 16
    pop rbx
    ret
}

// Refills the empty input buffer: the byte count, zero at the end, or a
// system error. A process without a standard input has none.
fn input_fill() -> i64 {
    sub rsp, 8
    xor eax, eax
    mov [rip + @input_used], rax
    mov [rip + @input_filled], rax
    xor edi, edi
    lea rsi, [rip + @input_bytes]
    mov edx, 8192
    syscall
    test rax, rax
    js .failed
    mov [rip + @input_filled], rax
    jmp .done
.failed:
    cmp rax, -9
    jne .done
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Moves the kept input into an empty buffer.
fn kept_take(buf: ptr) -> void {
    lea r8, [rip + @input_kept]
    mov rcx, [r8 + 24]
    mov rdx, [r8 + 8]
    sub rdx, rcx
    mov rsi, [r8]
    mov rax, [r8 + 16]
    mov [rdi], rsi
    mov [rdi + 8], rdx
    mov [rdi + 16], rax
    xor eax, eax
    mov [r8], rax
    mov [r8 + 8], rax
    mov [r8 + 16], rax
    mov [r8 + 24], rax
    // Drop the bytes given out before.
    test rcx, rcx
    jz .done
    add rcx, rsi
.move:
    cmp rax, rdx
    jae .done
    mov r8b, byte ptr [rcx + rax]
    mov byte ptr [rsi + rax], r8b
    inc rax
    jmp .move
.done:
    ret
}

// Keeps the bytes of a buffer for the next reader and leaves the buffer empty.
// No other input is kept meanwhile.
fn kept_put(buf: ptr) -> void {
    mov rdx, [rdi + 8]
    test rdx, rdx
    jz .done
    lea r8, [rip + @input_kept]
    mov rsi, [rdi]
    mov rax, [rdi + 16]
    mov [r8], rsi
    mov [r8 + 8], rdx
    mov [r8 + 16], rax
    xor eax, eax
    mov [rdi], rax
    mov [rdi + 8], rax
    mov [rdi + 16], rax
.done:
    ret
}

// Gives out the next count bytes of the kept input: their address, which stays
// valid until kept_trim.
fn kept_step(count: u64) -> ptr {
    lea rdx, [rip + @input_kept]
    mov rax, [rdx + 24]
    add [rdx + 24], rdi
    add rax, [rdx]
    ret
}

// Frees the kept input once all of it was given out.
fn kept_trim() -> void {
    sub rsp, 8
    lea rdi, [rip + @input_kept]
    mov rax, [rdi + 24]
    cmp rax, [rdi + 8]
    jb .done
    call @__fol_rt_buf_free
    lea rdi, [rip + @input_kept]
    xor eax, eax
    mov [rdi], rax
    mov [rdi + 8], rax
    mov [rdi + 16], rax
    mov [rdi + 24], rax
.done:
    add rsp, 8
    ret
}

// Next byte of the locked input: -1 at the end or on failure, which ends the
// keys for good, or -11 when the input would block.
fn input_key() -> i64 {
    push rbx
    cmp qword ptr [rip + @input_kept], 0
    je .look
    mov edi, 1
    call @kept_step
    movzx ebx, byte ptr [rax]
    call @kept_trim
    mov rax, rbx
    jmp .done
.look:
    mov rcx, [rip + @input_used]
    cmp rcx, [rip + @input_filled]
    jae .empty
    lea rax, [rip + @input_bytes]
    movzx eax, byte ptr [rax + rcx]
    inc rcx
    mov [rip + @input_used], rcx
    jmp .done
.empty:
    call @input_fill
    cmp rax, -4
    je .look
    cmp rax, -11
    je .done
    test rax, rax
    jg .look
    mov qword ptr [rip + @input_ended], 1
    mov rax, -1
.done:
    pop rbx
    ret
}

// Next input byte, -1 at the end of input, or -2 at the deadline.
fn next_key(deadline: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdi
    call @input_enter
    test rax, rax
    jz .late
    mov r12, [rip + @input_held]
    mov qword ptr [rip + @input_held], 0
    dec r12
    jns .leave
    cmp qword ptr [rip + @input_ended], 0
    jne .leave
.look:
    cmp qword ptr [rip + @input_kept], 0
    jne .read
    mov rcx, [rip + @input_used]
    cmp rcx, [rip + @input_filled]
    jb .read
    cmp rbx, -1
    je .read
.await:
    // Wait for standard input to become readable.
    mov rdi, rbx
    call @__fol_rt_time_left
    mov [rsp + 8], rax
    mov rdx, rax
    mov dword ptr [rsp], 0
    mov dword ptr [rsp + 4], 1
    mov rdi, rsp
    mov esi, 1
    mov eax, 7
    syscall
    test rax, rax
    jg .read
    cmp qword ptr [rsp + 8], 0
    jne .look
    mov r12, -2
    mov qword ptr [rip + @input_owed], 1
    jmp .leave
.read:
    call @input_key
    cmp rax, -11
    je .await
    mov r12, rax
    mov qword ptr [rip + @input_owed], 0
.leave:
    lea rdi, [rip + @input_lock]
    call @__fol_rt_unlock
    mov rax, r12
    jmp .done
.late:
    mov rax, -2
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Takes the shared input for a text reader. A key request that timed out
// receives its byte first.
fn text_enter() -> void {
    sub rsp, 8
    mov rdi, -1
    call @input_enter
    cmp qword ptr [rip + @input_owed], 0
    je .done
    call @input_key
    cmp rax, -11
    je .done
    mov qword ptr [rip + @input_owed], 0
    inc rax
    mov [rip + @input_held], rax
.done:
    add rsp, 8
    ret
}

// Stores collected input as a text, or an empty one when it is malformed or
// the result is a failure code.
fn store_input(out: ptr, buf: ptr, result: i64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rip + @input_lock]
    push rdx; push rdx
    call @__fol_rt_unlock
    pop rdx; pop rdx
    test rdx, rdx
    js .finish
    mov rdi, [r12]
    mov rsi, [r12 + 8]
    call @__fol_rt_utf8_prefix
    xor edx, edx
    mov rcx, -4107
    cmp rax, [r12 + 8]
    cmovne rdx, rcx
.finish:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_finish_text
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Appends bytes to a buffer.
fn buf_append(buf: ptr, p: ptr, len: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rsi, [rbx + 8]
    add rsi, r13
    cmp rsi, [rbx + 16]
    jbe .copy
    add rsi, rsi
    call @__fol_rt_buf_reserve
.copy:
    mov rdi, [rbx]
    add rdi, [rbx + 8]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    add [rbx + 8], r13
    pop r13; pop r12; pop rbx
    ret
}

// Length of the first line of len bytes with its line feed, or len when it has
// none, and whether it has one in rdx.
fn line_span(p: ptr, len: u64) -> u64 {
    xor eax, eax
    xor edx, edx
.letter:
    cmp rax, rsi
    je .done
    inc rax
    cmp byte ptr [rdi + rax - 1], 10
    jne .letter
    mov edx, 1
.done:
    ret
}

// Appends the next line of the entered input to an empty buffer without its line
// ending: zero or a failure code, with the bytes that were read in rdx. After a
// failure the bytes are kept for the next reader.
fn take_line(buf: ptr) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    lea rcx, [rip + @input_kept]
    mov rdi, [rcx]
    test rdi, rdi
    jz .look
    mov rsi, [rcx + 8]
    sub rsi, [rcx + 24]
    add rdi, [rcx + 24]
    call @line_span
    test rdx, rdx
    jz .resume
    // A failed read of all input kept whole lines.
    mov r13, rax
    mov rdi, rax
    call @kept_step
    mov rdi, rbx
    mov rsi, rax
    mov rdx, r13
    call @buf_append
    call @kept_trim
    xor eax, eax
    jmp .ended
.resume:
    mov rdi, rbx
    call @kept_take
.look:
    mov r12, [rip + @input_used]
    mov r13, [rip + @input_filled]
    cmp r12, r13
    jb .scan
    call @input_fill
    cmp rax, -4
    je .look
    test rax, rax
    jg .look
    jns .ended
    mov r12, rax
    mov rdi, rbx
    call @kept_put
    mov rax, r12
    xor edx, edx
    jmp .done
.scan:
    lea rdi, [rip + @input_bytes]
    add rdi, r12
    mov rsi, r13
    sub rsi, r12
    mov r12, rdi
    call @line_span
    mov r13, rdx
    add [rip + @input_used], rax
    mov rdi, rbx
    mov rsi, r12
    mov rdx, rax
    call @buf_append
    test r13, r13
    jz .look
    xor eax, eax
.ended:
    mov rdx, [rbx + 8]
    // Drop every trailing line feed and carriage return.
    mov rsi, [rbx]
    mov rcx, rdx
.trim:
    test rcx, rcx
    jz .trimmed
    cmp byte ptr [rsi + rcx - 1], 10
    je .drop
    cmp byte ptr [rsi + rcx - 1], 13
    jne .trimmed
.drop:
    dec rcx
    jmp .trim
.trimmed:
    mov [rbx + 8], rcx
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Stores the next line of standard input without its line ending; empty at the
// end of input or on failure.
.export fn fol_rt_read_line(out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    call @text_enter
    mov rdi, rsp
    call @take_line
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @store_input
    add rsp, 32
    pop rbx
    ret
}

// Stores the next line as the only text of a vector, which is empty at the end of
// input and on failure.
.export fn fol_rt_next_line(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    call @text_enter
    mov rdi, rsp
    call @take_line
    mov r12, rdx
    lea rdi, [rsp + 24]
    mov rsi, rsp
    mov rdx, rax
    call @store_input
    call @fol_rt_os_error_kind
    xor edx, edx
    test rax, rax
    jnz .store
    test r12, r12
    setne dl
.store:
    mov rdi, rbx
    lea rsi, [rsp + 24]
    mov ecx, 16
    call @__fol_rt_out_vec
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Stores the rest of standard input; empty on failure, which keeps what was read
// for the next reader.
.export fn fol_rt_read_all(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov qword ptr [rsp], 0
    mov qword ptr [rsp + 8], 0
    mov qword ptr [rsp + 16], 0
    call @text_enter
    mov rdi, rsp
    call @kept_take
    mov rdi, rsp
    mov esi, 8192
    call @__fol_rt_buf_reserve
    mov rsi, [rip + @input_used]
    mov rdx, [rip + @input_filled]
    mov [rip + @input_used], rdx
    sub rdx, rsi
    lea rax, [rip + @input_bytes]
    add rsi, rax
    mov rdi, rsp
    call @buf_append
.read:
    xor edi, edi
    mov rsi, rsp
    call @__fol_rt_buf_read
    test rax, rax
    jg .read
    cmp rax, -9
    mov ecx, 0
    cmove rax, rcx
    mov r12, rax
    test rax, rax
    jns .store
    mov rdi, rsp
    call @kept_put
.store:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, r12
    call @store_input
    add rsp, 40
    pop r12; pop rbx
    ret
}

.export fn fol_rt_read_key() -> i64 {
    sub rsp, 8
    mov rdi, -1
    call @next_key
    add rsp, 8
    ret
}

// Waits at most timeout milliseconds for a key.
.export fn fol_rt_read_key_ms(timeout: i64) -> i64 {
    sub rsp, 8
    xor eax, eax
    test rdi, rdi
    cmovs rdi, rax
    call @__fol_rt_deadline
    mov rdi, rax
    call @next_key
    add rsp, 8
    ret
}
