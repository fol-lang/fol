.arch x86_64
.abi sysv64

// Transfers over network sockets and their settings.

.section .text, align=16

// Borrows the entry of one socket kind, or returns failure.
.export fn __fol_rt_socket_get(handle: i64, kind: u32, failure: i64) -> ptr {
    sub rsp, 8
    mov ecx, esi
    mov esi, 1
    shl esi, cl
    call @__fol_rt_fd_get
    add rsp, 8
    ret
}

// sendto(fd, p, len, flags, address, address_len), once.
.export fn __fol_rt_send(fd: i32, p: ptr, len: u64, flags: u32, address: ptr, address_len: u64) -> i64 {
    mov r10, rcx
    mov eax, 44
    syscall
    ret
}

// Sends the whole text over a stream: 0 or -1.
.export fn fol_rt_tcp_write(handle: i64, text: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 32
    mov r12, rsi
    mov r13, rdx
    mov esi, 3
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r12
    mov rsi, r13
    mov rdx, rsp
    call @__fol_rt_text
    mov r12, [rsp]
    mov r13, [rsp + 8]
.more:
    xor eax, eax
    test r13, r13
    jz .sent
    mov edi, [rbx + 8]
    mov rsi, r12
    mov rdx, r13
    mov ecx, 0x4000
    xor r8d, r8d
    xor r9d, r9d
    call @__fol_rt_send
    cmp rax, -4
    je .more
    test rax, rax
    js .sent
    jz .stuck
    add r12, rax
    sub r13, rax
    jmp .more
.stuck:
    mov rax, -4106
.sent:
    mov r12, rax
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Sends up to 64 KiB of bytes from an offset, once; returns the count accepted.
fn send_bytes(handle: i64, bytes: ptr, offset: i64, flags: u32) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    mov r14d, ecx
    mov esi, 3
    mov rdx, -4131
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r12
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rsi, -4131
    cmp rdx, 65536
    ja .finish
    cmp r13, rdx
    ja .finish
    lea rsi, [rax + r13]
    sub rdx, r13
    mov edi, [rbx + 8]
    mov ecx, r14d
    xor r8d, r8d
    xor r9d, r9d
    call @__fol_rt_send
    mov rsi, rax
.finish:
    mov rdi, rbx
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// The same without blocking: MSG_DONTWAIT | MSG_NOSIGNAL.
.export fn fol_rt_tcp_try_write_bytes(handle: i64, bytes: ptr, offset: i64) -> i64 {
    sub rsp, 8
    mov ecx, 0x4040
    call @send_bytes
    add rsp, 8
    ret
}

.export fn fol_rt_tcp_write_bytes(handle: i64, bytes: ptr) -> i64 {
    sub rsp, 8
    xor edx, edx
    mov ecx, 0x4000
    call @send_bytes
    add rsp, 8
    ret
}

// Receives once from a socket of one kind into a new buffer: the byte count or
// a failure code.
fn receive(handle: i64, kind: u32, count: u64, flags: u32, failure: i64, buf: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdx
    mov r13d, ecx
    mov r14, r9
    xor eax, eax
    mov [r14], rax
    mov [r14 + 8], rax
    mov [r14 + 16], rax
    mov rdx, r8
    call @__fol_rt_socket_get
    test rax, rax
    js .done
    mov rbx, rax
    mov rdi, rax
    mov esi, 45
    mov rdx, r12
    mov ecx, r13d
    xor r8d, r8d
    mov r9, r14
    call @__fol_rt_receive
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores what a stream has, up to 64 KiB, as a text; empty at its end or on
// failure.
fn receive_text(handle: i64, flags: u32, failure: i64, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rcx
    mov r8, rdx
    mov ecx, esi
    mov esi, 3
    mov edx, 65536
    mov r9, rsp
    call @receive
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_text
    add rsp, 32
    pop rbx
    ret
}

.export fn fol_rt_tcp_read(handle: i64, out: ptr) -> void {
    sub rsp, 8
    mov rcx, rsi
    xor esi, esi
    mov rdx, -4098
    call @receive_text
    add rsp, 8
    ret
}

.export fn fol_rt_tcp_try_read(handle: i64, out: ptr) -> void {
    sub rsp, 8
    mov rcx, rsi
    mov esi, 64
    mov rdx, -4131
    call @receive_text
    add rsp, 8
    ret
}

// Stores up to count bytes, at most 64 KiB, from a socket of one kind. A
// datagram that is longer is a failure.
fn receive_bytes(handle: i64, kind: u32, count: i64, flags: u32, out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 32
    mov rbx, r8
    mov r12, rdx
    mov r13d, esi
    mov qword ptr [rsp], 0
    mov qword ptr [rsp + 8], 0
    mov qword ptr [rsp + 16], 0
    lea rdx, [r12 - 1]
    mov rax, -4131
    cmp rdx, 65536
    jae .finish
    // One more byte shows that a datagram did not fit.
    xor edx, edx
    cmp esi, 4
    sete dl
    add rdx, r12
    mov r8, -4131
    mov r9, rsp
    call @receive
    mov rdx, -4196
    cmp rax, r12
    cmovg rax, rdx
.finish:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_bytes
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_tcp_read_bytes(handle: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r8, rdx
    mov rdx, rsi
    mov esi, 3
    xor ecx, ecx
    call @receive_bytes
    add rsp, 8
    ret
}

.export fn fol_rt_tcp_try_read_bytes(handle: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r8, rdx
    mov rdx, rsi
    mov esi, 3
    mov ecx, 64
    call @receive_bytes
    add rsp, 8
    ret
}

.export fn fol_rt_udp_recv_bytes(handle: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r8, rdx
    mov rdx, rsi
    mov esi, 4
    xor ecx, ecx
    call @receive_bytes
    add rsp, 8
    ret
}

// Stores [payload, sender] of the next datagram as texts, both empty on
// failure.
// Frame: +0 result, +24 sender's address and +52 its size, +56 sender as text
// of up to 64 bytes.
.export fn fol_rt_udp_recv_from(handle: i64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 128
    mov r12, rsi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    xor r13d, r13d
    xor r14d, r14d
    lea r15, [rsp + 56]
    mov esi, 4
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov edi, 65536
    mov esi, 1
    call @fol_rt_alloc
    mov r13, rax
    mov dword ptr [rsp + 52], 28
    mov edi, [rbx + 8]
    mov rsi, r13
    mov edx, 65536
    xor r10d, r10d
    lea r8, [rsp + 24]
    lea r9, [rsp + 52]
    mov eax, 45
    syscall
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
    test rax, rax
    js .finish
    mov r14, rax
    lea rdi, [rsp + 56]
    lea rsi, [rsp + 24]
    call @__fol_rt_format_address
    mov r15, rax
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rsp
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_list_push
    mov rdi, rsp
    lea rsi, [rsp + 56]
    mov rdx, r15
    sub rdx, rsi
    call @__fol_rt_list_push
    mov rdi, rsp
    mov rsi, r12
    call @__fol_rt_list_take
    test r13, r13
    jz .done
    mov rdi, r13
    mov esi, 65536
    mov edx, 1
    call @fol_rt_free
.done:
    add rsp, 128
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores an address of a socket whose kind is a bit of kinds as text: the own
// one with system call 51 or the peer's with 52. Empty on failure.
// Frame: +0 address, +28 its size, +32 text.
fn socket_name(handle: i64, kinds: u32, number: u64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 104
    mov r12, rdx
    mov rbx, rcx
    mov rdx, -4098
    call @__fol_rt_fd_get
    test rax, rax
    js .failed
    mov rdi, r12
    mov r12, rax
    mov dword ptr [rsp + 28], 28
    mov esi, [rax + 8]
    mov rdx, rsp
    lea rcx, [rsp + 28]
    call @__fol_rt_retry
    mov rdi, r12
    mov r12, rax
    call @__fol_rt_fd_put
    mov rax, r12
.failed:
    mov rdi, rax
    call @__fol_rt_finish
    lea r12, [rsp + 32]
    test rax, rax
    js .store
    mov rdi, r12
    mov rsi, rsp
    call @__fol_rt_format_address
    mov r12, rax
.store:
    mov rdi, rbx
    lea rsi, [rsp + 32]
    mov rdx, r12
    sub rdx, rsi
    call @__fol_rt_out_text
    add rsp, 104
    pop r12; pop rbx
    ret
}

.export fn fol_rt_tcp_local_addr(handle: i64, out: ptr) -> void {
    sub rsp, 8
    mov rcx, rsi
    mov esi, 28
    mov edx, 51
    call @socket_name
    add rsp, 8
    ret
}

.export fn fol_rt_tcp_peer_addr(handle: i64, out: ptr) -> void {
    sub rsp, 8
    mov rcx, rsi
    mov esi, 8
    mov edx, 52
    call @socket_name
    add rsp, 8
    ret
}

// Sends small packets at once, or gathers them.
.export fn fol_rt_tcp_set_nodelay(handle: i64, on: u8) -> i64 {
    push rbx
    sub rsp, 16
    xor eax, eax
    test sil, sil
    setne al
    mov [rsp], rax
    mov esi, 3
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov edi, [rax + 8]
    mov esi, 6
    mov edx, 1
    mov r10, rsp
    mov r8d, 4
    mov eax, 54
    syscall
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 16
    pop rbx
    ret
}

// Limits how long reads and writes of a stream block; no limit for zero and
// less.
.export fn fol_rt_tcp_set_timeout(handle: i64, ms: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov r8, rdi
    xor eax, eax
    test rsi, rsi
    cmovs rsi, rax
    mov rax, rsi
    xor edx, edx
    mov ecx, 1000
    div rcx
    imul rdx, rdx, 1000
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rdi, r8
    mov esi, 3
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    // SO_RCVTIMEO, then SO_SNDTIMEO
    mov r12d, 20
.option:
    mov edi, [rbx + 8]
    mov esi, 1
    mov edx, r12d
    mov r10, rsp
    mov r8d, 16
    mov eax, 54
    syscall
    test rax, rax
    js .finish
    inc r12d
    cmp r12d, 22
    jb .option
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
    pop r12; pop rbx
    ret
}

// Ends reading (0), writing (1) or both on a stream.
.export fn fol_rt_tcp_shutdown(handle: i64, how: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12d, 2
    cmp rsi, 2
    cmovb r12, rsi
    mov esi, 3
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov edi, [rax + 8]
    mov esi, r12d
    mov eax, 48
    syscall
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Connects to a numeric address and port within ms milliseconds.
// Frame: +0 text view, +24 address, +56 poll record, +64 option and its size.
.export fn fol_rt_tcp_connect_timeout(p: ptr, len: u64, ms: i64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 80
    mov r13, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    add rsi, rdi
    lea rdx, [rsp + 24]
    call @__fol_rt_numeric_address
    mov rbx, -4194
    mov r12, rax
    test rax, rax
    jz .finish
    test r13, r13
    jle .finish
    // socket(family, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0)
    movzx edi, word ptr [rsp + 24]
    mov esi, 0x80801
    xor edx, edx
    mov eax, 41
    syscall
    mov rbx, rax
    test rax, rax
    js .finish
    mov rdi, r13
    call @__fol_rt_deadline
    mov r13, rax
    mov edi, ebx
    lea rsi, [rsp + 24]
    mov rdx, r12
    mov eax, 42
    syscall
    mov r12, rax
    // ioctl(fd, FIONBIO, 0) makes the socket blocking again.
    mov dword ptr [rsp + 64], 0
    mov edi, 16
    mov esi, ebx
    mov edx, 0x5421
    lea rcx, [rsp + 64]
    call @__fol_rt_retry
    test rax, rax
    js .close
    mov rax, r12
    test rax, rax
    jns .register
    cmp rax, -115
    jne .close
.wait:
    mov rdi, r13
    call @__fol_rt_time_left
    mov rdx, rax
    mov rax, -4195
    test rdx, rdx
    jz .close
    mov [rsp + 56], ebx
    mov dword ptr [rsp + 60], 4
    lea rdi, [rsp + 56]
    mov esi, 1
    mov eax, 7
    syscall
    cmp rax, -4
    je .wait
    test rax, rax
    js .close
    jz .wait
    // A failed attempt shows as POLLHUP or POLLERR.
    test byte ptr [rsp + 62], 24
    jz .register
    mov dword ptr [rsp + 68], 4
    mov edi, ebx
    mov esi, 1
    mov edx, 4
    lea r10, [rsp + 64]
    lea r8, [rsp + 68]
    mov eax, 55
    syscall
    test rax, rax
    js .close
    movsxd rax, dword ptr [rsp + 64]
    neg rax
    jnz .close
    mov rax, -4201
.close:
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rbx, r12
    jmp .finish
.register:
    mov rdi, rbx
    mov esi, 3
    call @__fol_rt_fd_add
    mov rbx, rax
.finish:
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rdi, rbx
    call @__fol_rt_finish
    add rsp, 80
    pop r13; pop r12; pop rbx
    ret
}

// Waits for a peer and returns the handle of its stream.
.export fn fol_rt_tcp_accept(handle: i64) -> i64 {
    push rbx
    mov esi, 2
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
.again:
    // accept4(fd, null, null, SOCK_CLOEXEC)
    mov edi, [rbx + 8]
    xor esi, esi
    xor edx, edx
    mov r10d, 0x80000
    mov eax, 288
    syscall
    cmp rax, -4
    je .again
    mov rdi, rax
    mov esi, 3
    call @__fol_rt_fd_add
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop rbx
    ret
}

.export fn fol_rt_tcp_close(handle: i64) -> i64 {
    sub rsp, 8
    mov esi, 28
    mov rdx, -4098
    call @__fol_rt_fd_remove
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}
