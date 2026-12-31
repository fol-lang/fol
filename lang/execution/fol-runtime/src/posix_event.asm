.arch x86_64
.abi sysv64

// Event queues, counters, signal and timer descriptors, and waiting for input
// on files and sockets.

.section .text, align=16

.export fn fol_rt_epoll_open() -> i64 {
    sub rsp, 8
    mov edi, 0x80000
    mov eax, 291
    syscall
    mov rdi, rax
    mov esi, 15
    call @__fol_rt_fd_add
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Adds (1), removes (2) or changes (3) the events watched on a handle.
.export fn fol_rt_epoll_ctl(queue: i64, op: i64, handle: i64, events: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 24
    mov r12, rsi
    mov r13, rdx
    mov [rsp], ecx
    mov [rsp + 4], rdx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r13
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov r14, rax
    mov rax, -4155
    movsxd rcx, r12d
    cmp rcx, r12
    jne .put
    // epoll_ctl(queue, op, fd, event); removal takes no event
    mov edi, [rbx + 8]
    mov esi, r12d
    mov edx, [r14 + 8]
    mov r10, rsp
    xor eax, eax
    cmp r12, 2
    cmove r10, rax
    mov eax, 233
    syscall
.put:
    mov r12, rax
    mov rdi, r14
    call @__fol_rt_fd_put
    mov rax, r12
.finish:
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 24
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores [handle, events] for at most most ready handles; empty on timeout or
// failure. A negative timeout waits without end.
// The work area holds the pairs of 16 bytes, then the kernel's 12-byte records.
.export fn fol_rt_epoll_wait(queue: i64, most: i64, timeout: i64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    xor r15d, r15d
    mov rax, -4156
    lea rcx, [rsi - 1]
    cmp rcx, 4096
    jae .store
    call @__fol_rt_fd_resolve
    test rax, rax
    js .store
    mov rbx, rax
    imul rdi, r12, 28
    mov esi, 8
    call @fol_rt_alloc
    mov r15, rax
    mov rdi, r13
    call @__fol_rt_deadline
    mov r13, rax
.wait:
    mov rdi, r13
    call @__fol_rt_time_left
    mov r10, rax
    mov edi, [rbx + 8]
    mov rsi, r12
    shl rsi, 4
    add rsi, r15
    mov edx, r12d
    mov eax, 232
    syscall
    cmp rax, -4
    jne .waited
    call @__fol_rt_signal_waiting
    mov rcx, rax
    mov rax, -4
    test rcx, rcx
    jnz .waited
    mov rdi, r13
    call @__fol_rt_time_left
    test rax, rax
    jnz .wait
.waited:
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
    test rax, rax
    jle .store
    // Unpack from the front: the pairs never overtake the records.
    mov rcx, r12
    shl rcx, 4
    add rcx, r15
    mov rdx, r15
.record:
    mov esi, [rcx]
    mov rdi, [rcx + 4]
    mov [rdx], rdi
    mov [rdx + 8], rsi
    add rcx, 12
    add rdx, 16
    dec rbx
    jnz .record
    add rax, rax
.store:
    mov rdi, r14
    mov rsi, r15
    mov rdx, rax
    call @__fol_rt_finish_words
    mov rdi, r15
    call @__fol_rt_cpath_free
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_eventfd_open(initial: i64) -> i64 {
    sub rsp, 8
    mov rax, -4157
    mov rcx, rdi
    shr rcx, 32
    jnz .finish
    mov esi, 0x80800
    mov eax, 290
    syscall
    mov rdi, rax
    mov esi, 13
    call @__fol_rt_fd_add
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_eventfd_signal(handle: i64, delta: i64) -> i64 {
    sub rsp, 24
    mov [rsp], rsi
    mov rdx, rsp
    mov ecx, 8
    xor r8d, r8d
    mov rax, -4158
    test rsi, rsi
    cmovle r8, rax
    mov esi, 1
    call @__fol_rt_fd_call
    test rax, rax
    js .done
    xor edi, edi
    cmp rax, 8
    je .finish
    mov rdi, -4160
.finish:
    call @__fol_rt_finish
.done:
    add rsp, 24
    ret
}

// Takes the 8-byte count of a descriptor, or zero when none is pending; a
// different size gives the short code.
fn take_count(handle: i64, short: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov r12, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    xor edi, edi
    mov esi, [rax + 8]
    mov rdx, rsp
    mov ecx, 8
    call @__fol_rt_retry
    xor esi, esi
    cmp rax, -11
    je .finish
    mov rsi, rax
    test rax, rax
    js .finish
    mov rsi, r12
    cmp rax, 8
    jne .finish
    mov rsi, [rsp]
    mov rax, 0x7fffffffffffffff
    cmp rsi, rax
    cmova rsi, rax
.finish:
    mov rdi, rbx
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

.export fn fol_rt_eventfd_read(handle: i64) -> i64 {
    sub rsp, 8
    mov rsi, -4159
    call @take_count
    add rsp, 8
    ret
}

.export fn fol_rt_timerfd_read(handle: i64) -> i64 {
    sub rsp, 8
    mov rsi, -4163
    call @take_count
    add rsp, 8
    ret
}

// Stores milliseconds as a (seconds, nanoseconds) pair.
fn split_ms(ms: i64, out: ptr) -> void {
    mov rax, rdi
    xor edx, edx
    mov ecx, 1000
    div rcx
    imul rdx, rdx, 1000000
    mov [rsi], rax
    mov [rsi + 8], rdx
    ret
}

// Stores nanoseconds as a (seconds, nanoseconds) pair.
fn split_ns(ns: i64, out: ptr) -> void {
    mov rax, rdi
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    mov [rsi], rax
    mov [rsi + 8], rdx
    ret
}

// Starts a timer after initial nanoseconds, repeating at interval ones; zero
// for initial stops it.
.export fn fol_rt_timerfd_arm_ns(handle: i64, initial: i64, interval: i64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    or r12, rdx
    mov r8, rsi
    mov rdi, rdx
    mov rsi, rsp
    call @split_ns
    mov rdi, r8
    lea rsi, [rsp + 16]
    call @split_ns
    mov rdi, rbx
    mov esi, 286
    xor edx, edx
    mov rcx, rsp
    xor r8d, r8d
    mov rax, -4164
    test r12, r12
    cmovs r8, rax
    call @__fol_rt_fd_call
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Opens a Linux pidfd for pid (syscall 434) with PIDFD_NONBLOCK when nonblock != 0.
.export fn fol_rt_pidfd_open(pid: i64, nonblock: u8) -> i64 {
    sub rsp, 8
    mov rax, -22
    test rdi, rdi
    jle .finish
    movsxd rcx, edi
    cmp rcx, rdi
    jne .finish
    xor r8d, r8d
    mov edx, 0x800
    test sil, sil
    cmovnz r8d, edx
    mov esi, r8d
    mov eax, 434
    syscall
    mov rdi, rax
    mov esi, 16
    call @__fol_rt_fd_add
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Starts a timer after initial milliseconds, repeating at interval ones; zero
// for initial stops it.
.export fn fol_rt_timerfd_arm(handle: i64, initial: i64, interval: i64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    or r12, rdx
    mov r8, rsi
    mov rdi, rdx
    mov rsi, rsp
    call @split_ms
    mov rdi, r8
    lea rsi, [rsp + 16]
    call @split_ms
    // timerfd_settime(fd, 0, spec, null)
    mov rdi, rbx
    mov esi, 286
    xor edx, edx
    mov rcx, rsp
    xor r8d, r8d
    mov rax, -4164
    test r12, r12
    cmovs r8, rax
    call @__fol_rt_fd_call
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Blocks the signals and opens a descriptor that reports them.
// Frame: +0 signals, +8 the same without the C library's own, +16 old mask.
.export fn fol_rt_signalfd_open(signals: ptr) -> i64 {
    push rbx
    sub rsp, 32
    mov esi, 8
    call @__fol_rt_vec_slice
    mov rbx, rax
    xor r8d, r8d
.signal:
    test rdx, rdx
    jz .block
    mov rcx, [rbx]
    add rbx, 8
    dec rdx
    mov rax, -4161
    movsxd rsi, ecx
    cmp rsi, rcx
    jne .finish
    mov rax, -4140
    dec rcx
    cmp rcx, 1024
    jae .finish
    // Numbers past 64 are accepted and have no effect.
    cmp rcx, 64
    jae .signal
    bts r8, rcx
    jmp .signal
.block:
    mov [rsp], r8
    btr r8, 31
    btr r8, 32
    mov [rsp + 8], r8
    xor edi, edi
    lea rsi, [rsp + 8]
    lea rdx, [rsp + 16]
    mov r10d, 8
    mov eax, 14
    syscall
    test rax, rax
    js .finish
    // signalfd4(-1, mask, 8, SFD_NONBLOCK | SFD_CLOEXEC)
    mov edi, -1
    mov rsi, rsp
    mov edx, 8
    mov r10d, 0x80800
    mov eax, 289
    syscall
    mov rdi, rax
    mov esi, 11
    call @__fol_rt_fd_add
    test rax, rax
    jns .finish
    mov rbx, rax
    mov edi, 2
    lea rsi, [rsp + 16]
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 32
    pop rbx
    ret
}

// Stores [signal, sender, user, status] of the next blocked signal; empty when
// none is pending or on failure.
.export fn fol_rt_signalfd_read(handle: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 136
    mov r12, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .store
    mov rbx, rax
    xor edi, edi
    mov esi, [rax + 8]
    mov rdx, rsp
    mov ecx, 128
    call @__fol_rt_retry
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    xor eax, eax
    cmp rbx, -11
    je .store
    mov rax, rbx
    test rax, rax
    js .store
    mov rax, -4162
    cmp rbx, 128
    jb .store
    mov eax, [rsp]
    mov ecx, [rsp + 12]
    mov edx, [rsp + 16]
    movsxd rsi, dword ptr [rsp + 40]
    mov [rsp], rax
    mov [rsp + 8], rcx
    mov [rsp + 16], rdx
    mov [rsp + 24], rsi
    mov eax, 4
.store:
    mov rdi, r12
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_words
    add rsp, 136
    pop r12; pop rbx
    ret
}

// One while a handle still names the entry borrowed from it.
fn is_live(handle: i64, entry: ptr) -> u64 {
    push rbx
    mov rbx, rsi
    mov esi, 0x7fffffff
    mov rdx, -1
    call @__fol_rt_fd_get
    test rax, rax
    js .gone
    cmp rax, rbx
    sete bl
    mov rdi, rax
    call @__fol_rt_fd_put
    movzx eax, bl
    pop rbx
    ret
.gone:
    xor eax, eax
    pop rbx
    ret
}

// Stores the handles of the given kinds that have input, waiting for the first
// until a deadline. Handles closed meanwhile drop out, which is noticed every
// 20 ms. With strict set, unknown handles and descriptors are failures;
// otherwise they are passed over.
// The work area holds a poll record, a handle and an entry of 8 bytes for each
// handle, as three arrays. Frame: +0 deadline, +8 kinds, +12 strict, +16 out,
// +24 result, +32 capacity.
fn wait_input(handles: ptr, kinds: u32, strict: u32, deadline: i64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov [rsp], rcx
    mov [rsp + 8], esi
    mov [rsp + 12], edx
    mov [rsp + 16], r8
    mov qword ptr [rsp + 24], 0
    mov esi, 8
    call @__fol_rt_vec_slice
    mov r12, rax
    mov r13, rdx
    mov [rsp + 32], rdx
    lea rdi, [rdx + rdx*2]
    shl rdi, 3
    mov esi, 8
    call @fol_rt_alloc
    mov rbx, rax
    lea r14, [rax + r13*8]
    lea r15, [r14 + r13*8]
    xor ebp, ebp
.resolve:
    test r13, r13
    jz .round
    dec r13
    mov rdi, [r12]
    add r12, 8
    mov [r14 + rbp*8], rdi
    mov esi, [rsp + 8]
    mov rdx, -4097
    call @__fol_rt_fd_get
    test rax, rax
    js .unknown
    mov [r15 + rbp*8], rax
    mov eax, [rax + 8]
    mov [rbx + rbp*8], eax
    inc rbp
    jmp .resolve
.unknown:
    cmp dword ptr [rsp + 12], 0
    je .resolve
    mov [rsp + 24], rax
    jmp .release
.round:
    test rbp, rbp
    jz .release
    xor ecx, ecx
.arm:
    mov dword ptr [rbx + rcx*8 + 4], 1
    inc rcx
    cmp rcx, rbp
    jb .arm
    mov rdi, [rsp]
    call @__fol_rt_time_left
    mov edx, 20
    cmp rax, rdx
    cmovb rdx, rax
    mov rdi, rbx
    mov rsi, rbp
    mov eax, 7
    syscall
    test rax, rax
    jz .elapsed
    jns .collect
    cmp rax, -4
    je .elapsed
    mov [rsp + 24], rax
    jmp .release
.collect:
    // Ready handles gather at the front of the poll records already read.
    xor r12d, r12d
    xor r13d, r13d
    cmp dword ptr [rsp + 12], 0
    je .ready
.valid:
    test byte ptr [rbx + r12*8 + 6], 32
    jnz .invalid
    inc r12
    cmp r12, rbp
    jb .valid
    xor r12d, r12d
.ready:
    test byte ptr [rbx + r12*8 + 6], 25
    jz .next
    mov rdi, [r14 + r12*8]
    mov rsi, [r15 + r12*8]
    call @is_live
    test rax, rax
    jz .next
    mov rax, [r14 + r12*8]
    mov [rbx + r13*8], rax
    inc r13
.next:
    inc r12
    cmp r12, rbp
    jb .ready
    mov [rsp + 24], r13
    test r13, r13
    jnz .release
.elapsed:
    mov rdi, [rsp]
    call @__fol_rt_time_left
    test rax, rax
    jz .release
    // Keep the live handles.
    mov r13, rbp
    xor ebp, ebp
    xor r12d, r12d
.keep:
    mov rdi, [r14 + r12*8]
    mov rsi, [r15 + r12*8]
    call @is_live
    mov rdi, [r15 + r12*8]
    test rax, rax
    jz .drop
    mov [r15 + rbp*8], rdi
    mov eax, [rdi + 8]
    mov [rbx + rbp*8], eax
    mov rax, [r14 + r12*8]
    mov [r14 + rbp*8], rax
    inc rbp
    jmp .kept
.drop:
    call @__fol_rt_fd_put
.kept:
    inc r12
    cmp r12, r13
    jb .keep
    jmp .round
.invalid:
    mov rax, -4154
    mov [rsp + 24], rax
.release:
    test rbp, rbp
    jz .store
    dec rbp
    mov rdi, [r15 + rbp*8]
    call @__fol_rt_fd_put
    jmp .release
.store:
    mov rdi, [rsp + 16]
    mov rsi, rbx
    mov rdx, [rsp + 24]
    call @__fol_rt_finish_words
    mov rdi, rbx
    mov rax, [rsp + 32]
    lea rsi, [rax + rax*2]
    shl rsi, 3
    mov edx, 8
    call @fol_rt_free
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Stores the file and pipe handles with input within timeout milliseconds.
.export fn fol_rt_file_poll_read(handles: ptr, timeout: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rdx
    mov eax, 0x7fffffff
    cmp rsi, rax
    ja .refuse
    mov rdi, rsi
    call @__fol_rt_deadline
    mov rdi, rbx
    mov esi, 3
    mov edx, 1
    mov rcx, rax
    mov r8, r12
    call @wait_input
    jmp .done
.refuse:
    mov rdi, r12
    xor esi, esi
    mov rdx, -4153
    call @__fol_rt_finish_words
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Stores the network socket handles with input or a waiting peer within
// timeout milliseconds; a negative timeout waits while any handle lives.
.export fn fol_rt_poll_read(handles: ptr, timeout: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rdx
    mov eax, 0x7fffffff
    cmp rsi, rax
    cmovg rsi, rax
    mov rdi, rsi
    call @__fol_rt_deadline
    mov rdi, rbx
    mov esi, 28
    xor edx, edx
    mov rcx, rax
    mov r8, r12
    call @wait_input
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn fol_rt_inotify_open() -> i64 {
    sub rsp, 8
    mov edi, 0x80800
    mov eax, 294
    syscall
    mov rdi, rax
    mov esi, 14
    call @__fol_rt_fd_add
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_inotify_unwatch(handle: i64, watch: i64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov esi, 255
    xor ecx, ecx
    xor r8d, r8d
    movsxd rax, edx
    cmp rax, rdx
    je .call
    mov r8, -4165
.call:
    call @__fol_rt_fd_call
    add rsp, 8
    ret
}

// Appends a number to a vector of texts.
fn push_number(list: ptr, value: i64) -> void {
    push rbx
    sub rsp, 48
    mov rbx, rdi
    mov rdi, rsi
    lea rsi, [rsp + 48]
    call @__fol_rt_i64_digits
    mov rdi, rbx
    mov rsi, rax
    lea rdx, [rsp + 48]
    sub rdx, rax
    call @__fol_rt_list_push
    add rsp, 48
    pop rbx
    ret
}

// Stores the watch, event bits and file name of each waiting change as texts;
// empty when none waits or on failure.
// Frame: +0 list, +32 events.
.export fn fol_rt_inotify_read(handle: i64, out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 8224
    mov r12, rsi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    call @__fol_rt_fd_resolve
    test rax, rax
    js .failed
    mov rbx, rax
    xor edi, edi
    mov esi, [rax + 8]
    lea rdx, [rsp + 32]
    mov ecx, 8192
    call @__fol_rt_retry
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
    xor ecx, ecx
    cmp rax, -11
    cmove rax, rcx
.failed:
    mov r13, rax
    mov rdi, rax
    call @__fol_rt_finish
    lea rbx, [rsp + 32]
    add r13, rbx
.event:
    lea rax, [rbx + 16]
    cmp rax, r13
    ja .store
    mov rdi, rsp
    movsxd rsi, dword ptr [rbx]
    call @push_number
    mov rdi, rsp
    mov esi, [rbx + 4]
    call @push_number
    mov rdi, rsp
    mov esi, [rbx + 8]
    call @push_number
    // The name is padded with NULs, or absent.
    xor eax, eax
    lea rdi, [rbx + 16]
    cmp dword ptr [rbx + 12], 0
    je .name
    call @__fol_rt_zlen
.name:
    mov rdi, rsp
    lea rsi, [rbx + 16]
    mov rdx, rax
    call @__fol_rt_list_push
    mov eax, [rbx + 12]
    lea rbx, [rbx + rax + 16]
    jmp .event
.store:
    mov rdi, rsp
    mov rsi, r12
    call @__fol_rt_list_take
    add rsp, 8224
    pop r13; pop r12; pop rbx
    ret
}
