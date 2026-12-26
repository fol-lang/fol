.arch x86_64
.abi sysv64

// Host names, and the socket routines that accept them.

.section .rodata, align=8
name_errno:
    .ascii "__errno_location\0"

.align 8
// The C library's lookup failures with the codes of their texts.
lookup_failures:
    .quad -2, -4135, -3, -4136, -5, -4137
    .quad -10, -4198, -9, -4199, 0, -4197

.section .text, align=16

// The code for a failed lookup.
fn lookup_failure(status: i32) -> i64 {
    sub rsp, 8
    cmp edi, -11
    je .system
    movsxd rdi, edi
    lea rdx, [rip + @lookup_failures]
.next:
    mov rcx, [rdx]
    mov rax, [rdx + 8]
    add rdx, 16
    test rcx, rcx
    jz .done
    cmp rcx, rdi
    jne .next
    jmp .done
.system:
    xor edi, edi
    lea rsi, [rip + @name_errno]
    call @dlsym
    mov rcx, rax
    mov rax, -5
    test rcx, rcx
    jz .done
.c_call:
    call rcx
    movsxd rax, dword ptr [rax]
    neg rax
.done:
    add rsp, 8
    ret
}

// Appends one address and its size to a list of 32-byte records.
fn append_address(list: ptr, address: ptr, size: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rsi, [rbx + 8]
    add rsi, rsi
    add rsi, 32
    call @__fol_rt_buf_reserve
    mov rdi, [rbx]
    add rdi, [rbx + 8]
    pxor xmm0, xmm0
    movdqu [rdi], xmm0
    movdqu [rdi + 16], xmm0
    mov [rdi + 28], r13d
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    add qword ptr [rbx + 8], 32
    pop r13; pop r12; pop rbx
    ret
}

// Reads a text of a numeric address and a port, or of a host name and a port,
// into a new list of address records: their count, or a failure code.
// Frame: +0 text view, +24 lookup hints of 48 bytes, +72 lookup result,
// +80 port, +88 one address.
fn resolve(p: ptr, len: u64, list: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 128
    mov r13, rdx
    xor eax, eax
    mov [r13], rax
    mov [r13 + 8], rax
    mov [r13 + 16], rax
    mov rdx, rsp
    call @__fol_rt_text
    mov rbx, [rsp]
    mov r12, rbx
    add r12, [rsp + 8]
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [rsp + 88]
    call @__fol_rt_numeric_address
    test rax, rax
    jz .name
    mov rdi, r13
    lea rsi, [rsp + 88]
    mov rdx, rax
    call @append_address
    mov r14d, 1
    jmp .done
.name:
    // Split the host from its port at the last colon.
    mov r14, -4132
    mov r15, r12
.colon:
    cmp r15, rbx
    je .done
    dec r15
    cmp byte ptr [r15], 58
    jne .colon
    mov r14, -4133
    lea rdi, [r15 + 1]
    lea rax, [r15 + 2]
    cmp rax, r12
    jae .port
    cmp byte ptr [rdi], 43
    cmove rdi, rax
.port:
    mov rsi, r12
    call @__fol_rt_parse_port
    test rdx, rdx
    jz .done
    mov [rsp + 80], rax
    mov r14, -4100
    mov rdi, rbx
    mov rsi, r15
    sub rsi, rbx
    call @__fol_rt_cpath
    test rax, rax
    jz .done
    mov rbx, rax
    // Ask for stream sockets of any family.
    lea rdi, [rsp + 24]
    mov esi, 56
    call @__fol_rt_zero
    mov dword ptr [rsp + 32], 1
    mov rdi, rbx
    xor esi, esi
    lea rdx, [rsp + 24]
    lea rcx, [rsp + 72]
    call @getaddrinfo
    mov r14d, eax
    mov rdi, rbx
    call @__fol_rt_cpath_free
    test r14d, r14d
    jnz .failed
    mov r15, [rsp + 72]
.answer:
    test r15, r15
    jz .answered
    mov rsi, [r15 + 24]
    movzx eax, word ptr [rsi]
    mov edx, 16
    cmp eax, 2
    je .append
    mov edx, 28
    cmp eax, 10
    jne .next
.append:
    mov rdi, r13
    call @append_address
    mov rax, [r13]
    add rax, [r13 + 8]
    mov rcx, [rsp + 80]
    mov word ptr [rax - 30], cx
    inc r14d
.next:
    mov r15, [r15 + 40]
    jmp .answer
.answered:
    mov rdi, [rsp + 72]
    call @freeaddrinfo
    test r14, r14
    jnz .done
    mov r14, -4135
    jmp .done
.failed:
    mov edi, r14d
    call @lookup_failure
    mov r14, rax
.done:
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rax, r14
    add rsp, 128
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores the addresses of a host name in the order of preference; empty on
// failure.
// Frame: +0 text view, +24 query, +48 addresses, +72 result, +96 one address
// as text.
.export fn fol_rt_dns_resolve(host: ptr, len: u64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 152
    mov rbx, rdx
    mov rdx, rsp
    call @__fol_rt_text
    lea rdi, [rsp + 24]
    mov esi, 72
    call @__fol_rt_zero
    mov r12, [rsp]
    mov r13, [rsp + 8]
    lea rdi, [rsp + 24]
    lea rsi, [r13 + 4]
    call @__fol_rt_buf_reserve
    // An IPv6 address without brackets receives them.
    mov r14, [rsp + 24]
    test r13, r13
    jz .copy
    cmp byte ptr [r12], 91
    jne .colon
    cmp byte ptr [r12 + r13 - 1], 93
    je .copy
.colon:
    xor ecx, ecx
.letter:
    cmp byte ptr [r12 + rcx], 58
    je .wrap
    inc rcx
    cmp rcx, r13
    jb .letter
.copy:
    mov rdi, r14
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    add r14, r13
    jmp .port
.wrap:
    mov byte ptr [r14], 91
    lea rdi, [r14 + 1]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    mov byte ptr [r14 + r13 + 1], 93
    lea r14, [r14 + r13 + 2]
.port:
    mov word ptr [r14], 0x303a
    mov rdi, [rsp + 24]
    lea rsi, [r14 + 2]
    sub rsi, rdi
    lea rdx, [rsp + 48]
    call @resolve
    mov r13, rax
    mov rdi, rax
    call @__fol_rt_finish
    mov r12, [rsp + 48]
.address:
    test r13, r13
    jle .store
    lea rdi, [rsp + 96]
    mov rsi, r12
    call @__fol_rt_format_host
    lea rdi, [rsp + 72]
    lea rsi, [rsp + 96]
    mov rdx, rax
    sub rdx, rsi
    call @__fol_rt_list_push
    add r12, 32
    dec r13
    jmp .address
.store:
    lea rdi, [rsp + 72]
    mov rsi, rbx
    call @__fol_rt_list_take
    lea rdi, [rsp + 48]
    call @__fol_rt_buf_free
    lea rdi, [rsp + 24]
    call @__fol_rt_buf_free
    mov rdi, rsp
    call @__fol_rt_text_free
    add rsp, 152
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Sends one datagram to the first address of a text; returns its size.
fn send_datagram(entry: ptr, address: ptr, address_len: u64, p: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 32
    mov rbx, rdi
    mov r12, rcx
    mov r13, r8
    mov rdi, rsi
    mov rsi, rdx
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .free
    mov edi, [rbx + 8]
    mov rsi, r12
    mov rdx, r13
    mov ecx, 0x4000
    mov r8, [rsp]
    mov r9d, [r8 + 28]
    call @__fol_rt_send
.free:
    mov r12, rax
    mov rdi, rsp
    call @__fol_rt_buf_free
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_fd_finish
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_udp_send_bytes(handle: i64, address: ptr, address_len: u64, bytes: ptr) -> i64 {
    push rbx; push r12; push r13
    mov r12, rsi
    mov r13, rdx
    mov rbx, rcx
    mov esi, 4
    mov rdx, -4131
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rdi, rbx
    mov rbx, rax
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rsi, -4131
    cmp rdx, 65536
    ja .finish
    mov rdi, rbx
    mov rsi, r12
    mov r8, rdx
    mov rdx, r13
    mov rcx, rax
    call @send_datagram
    jmp .done
.finish:
    mov rdi, rbx
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_udp_send_to(handle: i64, address: ptr, address_len: u64, text: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 32
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    mov esi, 4
    mov rdx, -4098
    call @__fol_rt_socket_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r14
    mov rsi, r15
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    mov rcx, [rsp]
    mov r8, [rsp + 8]
    call @send_datagram
    mov rbx, rax
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rax, rbx
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 32
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Creates a socket of a kernel type and attaches it to an address record with
// a system call: bind 49 or connect 42. Listening sockets may reuse a port in
// its closing period and hold 128 pending peers. Returns the handle.
fn open_address(record: ptr, type: u32, attach: u32, kind: u32) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdi
    mov r13d, edx
    mov r14d, ecx
    movzx edi, word ptr [r12]
    or esi, 0x80000
    xor edx, edx
    mov eax, 41
    syscall
    test rax, rax
    js .done
    mov ebx, eax
    cmp r14d, 2
    jne .attach
    // setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, 1)
    mov dword ptr [rsp], 1
    mov edi, ebx
    mov esi, 1
    mov edx, 2
    mov r10, rsp
    mov r8d, 4
    mov eax, 54
    syscall
    test rax, rax
    js .close
.attach:
    mov edi, r13d
    mov esi, ebx
    mov rdx, r12
    mov ecx, [r12 + 28]
    call @__fol_rt_retry
    // An interrupted connection may have completed.
    cmp rax, -106
    je .attached
    test rax, rax
    js .close
.attached:
    cmp r14d, 2
    jne .register
    mov edi, ebx
    mov esi, 128
    mov eax, 50
    syscall
    test rax, rax
    js .close
.register:
    mov rdi, rbx
    mov esi, r14d
    call @__fol_rt_fd_add
    jmp .done
.close:
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r12
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Opens a socket at the first address of a text that works; the last failure
// counts.
fn socket_open(p: ptr, len: u64, type: u32, attach: u32, kind: u32) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 32
    mov r12d, edx
    mov r13d, ecx
    mov r14d, r8d
    mov rdx, rsp
    call @resolve
    mov rbx, rax
    mov r15, [rsp]
    test rax, rax
    js .finish
.address:
    mov rdi, r15
    mov esi, r12d
    mov edx, r13d
    mov ecx, r14d
    call @open_address
    test rax, rax
    jns .finish
    add r15, 32
    dec rbx
    jnz .address
.finish:
    mov rbx, rax
    mov rdi, rsp
    call @__fol_rt_buf_free
    mov rdi, rbx
    call @__fol_rt_finish
    add rsp, 32
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_tcp_listen(address: ptr, len: u64) -> i64 {
    sub rsp, 8
    mov edx, 1
    mov ecx, 49
    mov r8d, 2
    call @socket_open
    add rsp, 8
    ret
}

.export fn fol_rt_tcp_connect(address: ptr, len: u64) -> i64 {
    sub rsp, 8
    mov edx, 1
    mov ecx, 42
    mov r8d, 3
    call @socket_open
    add rsp, 8
    ret
}

.export fn fol_rt_udp_bind(address: ptr, len: u64) -> i64 {
    sub rsp, 8
    mov edx, 2
    mov ecx, 49
    mov r8d, 4
    call @socket_open
    add rsp, 8
    ret
}
