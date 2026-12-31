.arch x86_64
.abi sysv64

// Local sockets, descriptor passing and socket options.

.section .rodata, align=8
// Options 1 to 16 as level, name and whether the value is a time.
options:
    .byte 1, 2, 0, 1, 15, 0, 1, 9, 0, 6, 1, 0, 1, 8, 0, 1, 7, 0
    .byte 1, 20, 1, 1, 21, 1, 1, 16, 0, 41, 26, 0, 1, 4, 0
    .byte 1, 6, 0, 0, 10, 0, 0, 33, 0, 0, 34, 0, 0, 13, 0

.section .text, align=16

// Sends bytes together with descriptors; returns the bytes sent.
// Frame: +0 message header of 56 bytes, +56 data span, +72 control block and
// +80 its size, +88 borrowed entries.
.export fn fol_rt_unix_send_fds(handle: i64, bytes: ptr, fds: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 96
    mov r12, rsi
    mov r13, rdx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, rsp
    mov esi, 96
    call @__fol_rt_zero
    mov rdi, r12
    mov esi, 1
    call @__fol_rt_vec_slice
    mov [rsp + 56], rax
    mov [rsp + 64], rdx
    mov r12, rdx
    mov rdi, r13
    mov esi, 8
    call @__fol_rt_vec_slice
    mov r13, rax
    mov r14, rdx
    xor r15d, r15d
    xor esi, esi
    or r12, r14
    jz .finish
    test r14, r14
    jz .send
    lea rdi, [r14*8]
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 88], rax
    // Header of 16 bytes and the descriptors, padded to 8 bytes.
    lea rdi, [r14*4 + 23]
    and rdi, -8
    mov [rsp + 80], rdi
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 72], rax
    lea rcx, [r14*4 + 16]
    mov [rax], rcx
    mov dword ptr [rax + 8], 1
    mov dword ptr [rax + 12], 1
.descriptor:
    mov rdi, [r13 + r15*8]
    call @__fol_rt_fd_resolve
    test rax, rax
    js .release
    mov rcx, [rsp + 88]
    mov [rcx + r15*8], rax
    mov eax, [rax + 8]
    mov rcx, [rsp + 72]
    mov [rcx + r15*4 + 16], eax
    inc r15
    cmp r15, r14
    jb .descriptor
.send:
    lea rax, [rsp + 56]
    mov [rsp + 16], rax
    mov qword ptr [rsp + 24], 1
    mov rax, [rsp + 72]
    mov [rsp + 32], rax
    mov rax, [rsp + 80]
    mov [rsp + 40], rax
    mov edi, 46
    mov esi, [rbx + 8]
    mov rdx, rsp
    mov ecx, 0x4000
    call @__fol_rt_retry
.release:
    mov r12, rax
.entry:
    test r15, r15
    jz .free
    dec r15
    mov rcx, [rsp + 88]
    mov rdi, [rcx + r15*8]
    call @__fol_rt_fd_put
    jmp .entry
.free:
    mov rdi, [rsp + 88]
    call @__fol_rt_cpath_free
    mov rdi, [rsp + 72]
    call @__fol_rt_cpath_free
    mov rsi, r12
.finish:
    mov rdi, rbx
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 96
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Checks a socket kind: stream (1), datagram (2) or packets in order (5).
fn unix_type(kind: i64) -> i64 {
    mov rax, rdi
    cmp rdi, 1
    je .done
    cmp rdi, 2
    je .done
    cmp rdi, 5
    je .done
    mov rax, -4184
.done:
    ret
}

// Handle kind for a socket kind: 7 for datagrams, else 6.
fn unix_handle(type: i64) -> u64 {
    xor eax, eax
    cmp rdi, 2
    sete al
    add eax, 6
    ret
}

// Builds the kernel address for a path in the 110 bytes at out. "@name" and a
// leading NUL mean an abstract name. Returns the size or a failure code.
.export fn __fol_rt_unix_address(p: ptr, len: u64, out: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 32
    mov r12, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, r12
    mov esi, 110
    call @__fol_rt_zero
    mov word ptr [r12], 1
    mov rsi, [rsp]
    mov r13, [rsp + 8]
    mov rbx, -4185
    test r13, r13
    jz .done
    mov al, byte ptr [rsi]
    cmp al, 64
    je .name
    test al, al
    jz .raw_name
    mov rbx, -4188
    cmp r13, 108
    jae .done
    xor ecx, ecx
.letter:
    cmp byte ptr [rsi + rcx], 0
    je .done
    inc rcx
    cmp rcx, r13
    jb .letter
    lea rbx, [r13 + 3]
    jmp .copy
.name:
    mov rbx, -4186
    cmp r13, 1
    je .done
    cmp r13, 108
    ja .done
    lea rbx, [r13 + 2]
    jmp .copy
.raw_name:
    mov rbx, -4187
    cmp r13, 108
    ja .done
    lea rbx, [r13 + 2]
.copy:
    lea rdi, [r12 + 2]
    mov rdx, r13
    call @__fol_rt_memcpy
    cmp byte ptr [r12 + 2], 64
    jne .done
    mov byte ptr [r12 + 2], 0
.done:
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rax, rbx
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Opens a local socket at a path with a system call: bind 49 or connect 42.
// Bound sockets other than datagram ones hold backlog pending peers.
// Frame: +0 address.
fn unix_open(p: ptr, len: u64, kind: i64, attach: u32, backlog: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 112
    mov r12, rdi
    mov rbx, rsi
    mov r14d, ecx
    mov r15, r8
    mov rdi, rdx
    call @unix_type
    test rax, rax
    js .finish
    mov r13, rax
    mov rdi, r12
    mov rsi, rbx
    mov rdx, rsp
    call @__fol_rt_unix_address
    test rax, rax
    js .finish
    mov r12, rax
    mov edi, 1
    mov esi, r13d
    or esi, 0x80000
    xor edx, edx
    mov eax, 41
    syscall
    test rax, rax
    js .finish
    mov ebx, eax
    mov edi, r14d
    mov esi, ebx
    mov rdx, rsp
    mov rcx, r12
    call @__fol_rt_retry
    test rax, rax
    js .close
    mov rdi, r13
    call @unix_handle
    mov r12, rax
    cmp r14d, 49
    jne .register
    cmp r13d, 2
    je .register
    // listen(fd, backlog), where a count outside 32 bits means 128
    mov r12d, 5
    mov esi, 128
    movsxd rax, r15d
    cmp rax, r15
    cmove esi, r15d
    mov eax, 1
    cmp esi, eax
    cmovl esi, eax
    mov edi, ebx
    mov eax, 50
    syscall
    test rax, rax
    js .close
.register:
    mov rdi, rbx
    mov esi, r12d
    call @__fol_rt_fd_add
    jmp .finish
.close:
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 112
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_unix_listen(p: ptr, len: u64, kind: i64, backlog: i64) -> i64 {
    sub rsp, 8
    mov r8, rcx
    mov ecx, 49
    call @unix_open
    add rsp, 8
    ret
}

.export fn fol_rt_unix_connect(p: ptr, len: u64, kind: i64) -> i64 {
    sub rsp, 8
    mov ecx, 42
    xor r8d, r8d
    call @unix_open
    add rsp, 8
    ret
}

// Starts a non-blocking AF_UNIX connect (SOCK_NONBLOCK | SOCK_CLOEXEC);
// succeeds on 0 or EINPROGRESS (-115). A full backlog is EAGAIN and no start.
.export fn fol_rt_unix_connect_start(p: ptr, len: u64, kind: i64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 112
    mov r12, rdi
    mov rbx, rsi
    mov rdi, rdx
    call @unix_type
    test rax, rax
    js .finish
    mov r13, rax
    mov rdi, r12
    mov rsi, rbx
    mov rdx, rsp
    call @__fol_rt_unix_address
    test rax, rax
    js .finish
    mov r12, rax
    mov edi, 1
    mov esi, r13d
    or esi, 0x80800
    xor edx, edx
    mov eax, 41
    syscall
    test rax, rax
    js .finish
    mov ebx, eax
    mov edi, ebx
    mov rsi, rsp
    mov rdx, r12
    mov eax, 42
    syscall
    test rax, rax
    jns .register
    cmp rax, -115
    je .register
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r12
    jmp .finish
.register:
    mov rdi, r13
    call @unix_handle
    mov esi, eax
    mov rdi, rbx
    call @__fol_rt_fd_add
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 112
    pop r13; pop r12; pop rbx
    ret
}

// Accepts a peer on a Unix listener without blocking (SOCK_NONBLOCK | SOCK_CLOEXEC).
.export fn fol_rt_unix_accept_nb(handle: i64) -> i64 {
    push rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov edi, [rbx + 8]
    mov esi, 0x80800
    call @__fol_rt_accept_now
    mov rdi, rax
    mov esi, 6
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

// Opens an AF_NETLINK raw socket (protocol 0..=31) in the unified fd table.
.export fn fol_rt_netlink_open(protocol: i64) -> i64 {
    sub rsp, 8
    mov rax, -22
    cmp rdi, 31
    ja .finish
    mov edx, edi
    mov edi, 16
    mov esi, 0x80003
    mov eax, 41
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

// Waits for a peer and returns the handle of its stream.
.export fn fol_rt_unix_accept(handle: i64) -> i64 {
    push rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov edi, [rbx + 8]
    mov esi, 0x80000
    call @__fol_rt_accept_wait
    mov rdi, rax
    mov esi, 6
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

// Stores the handles of two connected sockets, [-1, -1] on failure.
.export fn fol_rt_unix_socketpair(kind: i64, out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 32
    mov r12, rsi
    mov qword ptr [rsp], -1
    mov qword ptr [rsp + 8], -1
    call @unix_type
    test rax, rax
    js .finish
    mov r13, rax
    mov edi, 2
    call @__fol_rt_fd_reserve
    test rax, rax
    js .finish
    mov rbx, rax
    mov edi, 1
    mov esi, r13d
    or esi, 0x80000
    xor edx, edx
    lea r10, [rsp + 16]
    mov eax, 53
    syscall
    test rax, rax
    js .finish
    mov [rsp], rbx
    lea rax, [rbx + 1]
    mov [rsp + 8], rax
    mov rdi, r13
    call @unix_handle
    mov r13, rax
    mov rdi, rbx
    mov esi, [rsp + 16]
    mov edx, r13d
    call @__fol_rt_fd_insert
    lea rdi, [rbx + 1]
    mov esi, [rsp + 20]
    mov edx, r13d
    call @__fol_rt_fd_insert
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, r12
    mov rsi, rsp
    mov edx, 2
    call @__fol_rt_out_words
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Stores the [process, user, group] of a socket's peer; empty on failure.
.export fn fol_rt_unix_peer_cred(handle: i64, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rsi
    mov esi, 1
    mov edx, 17
    lea rcx, [rsp + 16]
    mov r8d, 12
    call @read_option
    test rax, rax
    js .store
    movsxd rax, dword ptr [rsp + 16]
    mov [rsp], rax
    mov eax, [rsp + 20]
    mov [rsp + 8], rax
    mov eax, [rsp + 24]
    mov [rsp + 16], rax
    mov eax, 3
.store:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_words
    add rsp, 32
    pop rbx
    ret
}

// Reads a socket option of size bytes into value: zero or a failure code. A
// negative level is returned as the failure of a good handle.
fn read_option(handle: i64, level: i64, name: u32, value: ptr, size: u32) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13d, edx
    mov r14, rcx
    mov [rsp], r8d
    call @__fol_rt_fd_resolve
    test rax, rax
    js .done
    mov rbx, rax
    mov rax, r12
    test rax, rax
    js .put
    mov edi, [rbx + 8]
    mov esi, r12d
    mov edx, r13d
    mov r10, r14
    mov r8, rsp
    mov eax, 55
    syscall
.put:
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_fd_put
    mov rax, rbx
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Finds an option among the first count: rax is its level or a failure code,
// rdx its name and rcx one for a time.
fn find_option(option: i64, count: u64) -> i64 {
    mov rax, -4189
    dec rdi
    cmp rdi, rsi
    jae .done
    lea rcx, [rip + @options]
    lea rdi, [rdi + rdi*2]
    add rdi, rcx
    movzx eax, byte ptr [rdi]
    movzx edx, byte ptr [rdi + 1]
    movzx ecx, byte ptr [rdi + 2]
.done:
    ret
}

// Value of a socket option, with times in milliseconds.
.export fn fol_rt_sock_get_opt(handle: i64, option: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov r12, rdi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov rdi, rsi
    mov esi, 16
    xor ebx, ebx
    call @find_option
    test rax, rax
    js .read
    mov ebx, ecx
.read:
    mov rdi, r12
    mov rsi, rax
    mov r8d, ebx
    lea r8d, [r8 + r8*2 + 1]
    shl r8d, 2
    mov rcx, rsp
    call @read_option
    test rax, rax
    js .refuse
    call @__fol_rt_clear_os_error
    movsxd rcx, dword ptr [rsp]
    test ebx, ebx
    jz .value
    mov rax, [rsp + 8]
    xor edx, edx
    mov ecx, 1000
    div rcx
    imul rcx, [rsp], 1000
    add rcx, rax
.value:
    mov rax, rcx
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Sets a socket option, with times in milliseconds.
.export fn fol_rt_sock_set_opt(handle: i64, option: i64, value: i64) -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rsi
    mov r12, rdx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rdi, rbx
    mov rbx, rax
    mov rax, -4189
    cmp rdi, 11
    je .finish
    mov esi, 16
    call @find_option
    test rax, rax
    js .finish
    mov esi, eax
    test ecx, ecx
    jnz .time
    mov rax, -4190
    movsxd rcx, r12d
    cmp rcx, r12
    jne .finish
    mov [rsp], rcx
    mov r8d, 4
    jmp .set
.time:
    mov rax, -4191
    test r12, r12
    js .finish
    mov r9, rdx
    mov rax, r12
    xor edx, edx
    mov ecx, 1000
    div rcx
    mov [rsp], rax
    imul rdx, rdx, 1000
    mov [rsp + 8], rdx
    mov rdx, r9
    mov [rsp + 16], esi
    mov [rsp + 20], edx
    call @__fol_rt_accept_enter
    mov edi, [rbx + 8]
    mov esi, [rsp + 16]
    mov edx, [rsp + 20]
    mov r10, rsp
    mov r8d, 16
    mov eax, 54
    syscall
    mov r12, rax
    call @__fol_rt_accept_leave
    mov rax, r12
    jmp .finish
.set:
    mov edi, [rbx + 8]
    mov r10, rsp
    mov eax, 54
    syscall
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

// Gathers the descriptors in a control block of len bytes as words at out;
// returns their count.
fn passed_descriptors(control: ptr, len: u64, out: ptr) -> u64 {
    push rbx
    xor eax, eax
    xor ecx, ecx
    mov r11, 0x100000001
.header:
    lea r8, [rcx + 16]
    cmp r8, rsi
    ja .done
    mov r9, [rdi + rcx]
    cmp r9, 16
    jb .done
    lea r10, [rcx + r9]
    cmp r10, rsi
    ja .done
    // Only SOL_SOCKET records of type SCM_RIGHTS hold descriptors.
    cmp [rdi + rcx + 8], r11
    jne .skip
.descriptor:
    lea rbx, [r8 + 4]
    cmp rbx, r10
    ja .skip
    movsxd r8, dword ptr [rdi + r8]
    test r8, r8
    js .invalid
    mov [rdx + rax*8], r8
    inc rax
.invalid:
    mov r8, rbx
    jmp .descriptor
.skip:
    add r9, 7
    and r9, -8
    add rcx, r9
    jmp .header
.done:
    pop rbx
    ret
}

// Receives up to most bytes together with up to fds descriptors. Stores the
// byte count, the bytes, the descriptor count and their handles; empty on
// failure.
// Frame: +0 message header of 56 bytes, +56 data span, +72 output, +80 control
// block.
.export fn fol_rt_unix_recv_fds(handle: i64, most: i64, fds: i64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 1128
    mov r12, rsi
    mov r13, rdx
    mov rbp, rdi
    mov rbx, rcx
    mov rdi, rsp
    mov esi, 80
    call @__fol_rt_zero
    mov [rsp + 72], rbx
    xor r14d, r14d
    mov rdi, rbp
    call @__fol_rt_fd_resolve
    test rax, rax
    js .store
    mov rbx, rax
    mov rbp, -4192
    cmp r12, 0x1000000
    ja .put
    mov rbp, -4193
    cmp r13, 253
    ja .put
    // Words for the result and, at their front, the received bytes.
    lea rdi, [r12*8 + 2048]
    mov esi, 8
    call @fol_rt_alloc
    mov r14, rax
    lea rcx, [r12*8 + 2048]
    sub rcx, r12
    add rax, rcx
    mov [rsp + 56], rax
    mov [rsp + 64], r12
    lea rcx, [rsp + 56]
    mov [rsp + 16], rcx
    mov qword ptr [rsp + 24], 1
    test r13, r13
    jz .receive
    lea rcx, [rsp + 80]
    mov [rsp + 32], rcx
    lea rcx, [r13*4 + 23]
    and rcx, -8
    mov [rsp + 40], rcx
.receive:
    // recvmsg(fd, message, MSG_CMSG_CLOEXEC)
    mov edi, 47
    mov esi, [rbx + 8]
    mov rdx, rsp
    mov ecx, 0x40000000
    call @__fol_rt_retry
    mov rbp, rax
    test rax, rax
    js .put
    // Widen the bytes from the front; they lie at the end of the words.
    mov [r14], rax
    mov rsi, [rsp + 56]
    xor ecx, ecx
.byte:
    cmp rcx, rbp
    jae .widened
    movzx eax, byte ptr [rsi + rcx]
    mov [r14 + rcx*8 + 8], rax
    inc rcx
    jmp .byte
.widened:
    lea r15, [r14 + rbp*8 + 16]
    add rbp, 2
    lea rdi, [rsp + 80]
    mov rsi, [rsp + 40]
    mov rdx, r15
    call @passed_descriptors
    mov [r15 - 8], rax
    test rax, rax
    jz .put
    mov r13, rax
    mov rdi, rax
    call @__fol_rt_fd_reserve
    test rax, rax
    js .discard
    add rbp, r13
.register:
    mov rdi, rax
    mov esi, [r15]
    mov [r15], rax
    mov r12, rax
    mov edx, 16
    call @__fol_rt_fd_insert
    lea rax, [r12 + 1]
    add r15, 8
    dec r13
    jnz .register
    mov r12, [rsp + 64]
    jmp .put
.discard:
    mov rbp, rax
.close:
    mov edi, [r15]
    call @__fol_rt_close
    add r15, 8
    dec r13
    jnz .close
.put:
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, rbp
.store:
    mov rdi, [rsp + 72]
    mov rsi, r14
    mov rdx, rax
    call @__fol_rt_finish_words
    test r14, r14
    jz .done
    mov rdi, r14
    lea rsi, [r12*8 + 2048]
    mov edx, 8
    call @fol_rt_free
.done:
    add rsp, 1128
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
