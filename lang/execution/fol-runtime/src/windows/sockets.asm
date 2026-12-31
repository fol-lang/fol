.arch x86_64
.abi sysv64

// Answers the system calls of Linux for network sockets with those of Windows.
// In __fol_win_files a socket has the bit 2 set, which no handle of Windows has.

.section .rodata, align=8
// Settings of Linux as level and name, with those of Windows, ended by zeros.
options:
    .long 1, 4, 0xffff, 0x1007
    .long 1, 6, 0xffff, 0x20
    .long 1, 7, 0xffff, 0x1001
    .long 1, 8, 0xffff, 0x1002
    .long 1, 9, 0xffff, 8
    .long 1, 20, 0xffff, 0x1006
    .long 1, 21, 0xffff, 0x1005
    .long 6, 1, 6, 1
    .long 0, 0, 0, 0

.section .bss, align=8
started:
    .zero 8
accept_lock:
    .zero 8
// One for each file number that never blocks.
.export .sym __fol_win_never_blocks
    .zero 1024

.section .text, align=16

// Answers the call number eax with its arguments in rdi, rsi, rdx, r10, r8 and
// r9, or returns ENOSYS.
.export fn[naked] __fol_win_socket_call() -> i64 {
    mov rcx, r10
    cmp eax, 7
    je .to_poll
    cmp eax, 41
    je .to_open
    cmp eax, 42
    je .to_connect
    cmp eax, 44
    je .to_send
    cmp eax, 45
    je .to_receive
    cmp eax, 48
    je .to_shut
    cmp eax, 49
    je .to_bind
    cmp eax, 50
    je .to_listen
    cmp eax, 51
    je .to_own_name
    cmp eax, 52
    je .to_peer_name
    cmp eax, 54
    je .to_set_option
    cmp eax, 55
    je .to_get_option
    mov rax, -38
    ret
.to_poll:
    jmp @poll
.to_open:
    jmp @open
.to_connect:
    jmp @connect
.to_send:
    jmp @__fol_win_send
.to_receive:
    jmp @__fol_win_receive
.to_shut:
    jmp @shut
.to_bind:
    jmp @bind
.to_listen:
    jmp @listen
.to_own_name:
    mov rcx, [rip + @__imp_getsockname]
    jmp @name
.to_peer_name:
    mov rcx, [rip + @__imp_getpeername]
    jmp @name
.to_set_option:
    jmp @set_option
.to_get_option:
    jmp @get_option
}

// Makes the sockets of Windows ready.
fn start() -> void {
    sub rsp, 440
    cmp qword ptr [rip + @started], 0
    jne .done
    mov ecx, 0x202
    lea rdx, [rsp + 32]
    call [rip + @__imp_WSAStartup]
    mov qword ptr [rip + @started], 1
.done:
    add rsp, 440
    ret
}

// The socket of a file number, or -1.
.export fn __fol_win_socket(file: i64) -> u64 {
    sub rsp, 8
    call @__fol_win_handle
    xor rax, 2
    test al, 2
    jz .done
    mov rax, -1
.done:
    add rsp, 8
    ret
}

// The answer of a function that gives -1 on failure.
fn[naked] checked() -> i64 {
    cmp eax, -1
    je .failed
    movsxd rax, eax
    ret
.failed:
    jmp @__fol_win_last_error
}

// Another socket for what a socket is connected to, marked, or -1 on failure.
.export fn __fol_win_copy_socket(socket: u64) -> i64 {
    push rbx
    sub rsp, 688
    mov rbx, rdi
    call [rip + @__imp_GetCurrentProcessId]
    mov rcx, rbx
    mov edx, eax
    lea r8, [rsp + 48]
    call [rip + @__imp_WSADuplicateSocketW]
    test eax, eax
    jnz .failed
    // All of it comes from the description, and no other program inherits it.
    mov ecx, -1
    mov edx, -1
    mov r8d, -1
    lea r9, [rsp + 48]
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0x81
    call [rip + @__imp_WSASocketW]
    cmp rax, -1
    je .done
    or rax, 2
    jmp .done
.failed:
    mov rax, -1
.done:
    add rsp, 688
    pop rbx
    ret
}

// Gives a new socket a number.
fn[naked] keep(socket: u64) -> i64 {
    or rdi, 2
    xor esi, esi
    jmp @__fol_win_keep
}

// Copies an address of up to 28 bytes, whose kind is a number of its own on each
// system for IPv6.
fn translate(to: ptr, from: ptr, size: u64) -> void {
    mov ecx, 28
    cmp edx, ecx
    cmova edx, ecx
    mov dword ptr [rdi], 0
    xor ecx, ecx
.next:
    cmp ecx, edx
    jae .copied
    mov al, byte ptr [rsi + rcx]
    mov byte ptr [rdi + rcx], al
    inc ecx
    jmp .next
.copied:
    movzx eax, word ptr [rdi]
    mov ecx, 23
    cmp eax, 10
    je .set
    mov ecx, 10
    cmp eax, 23
    jne .done
.set:
    mov word ptr [rdi], cx
.done:
    ret
}

// socket(family, kind, protocol), where 0x800 in the kind does not block.
fn open(family: u64, kind: u64, protocol: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 64
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    call @start
    mov rax, -97
    mov ecx, 2
    cmp ebx, ecx
    je .known
    mov ecx, 23
    cmp ebx, 10
    jne .done
.known:
    mov edx, r12d
    and edx, 15
    mov r8d, r13d
    xor r9d, r9d
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0x81
    call [rip + @__imp_WSASocketW]
    cmp rax, -1
    je .failed
    mov rbx, rax
    test r12d, 0x800
    jz .keep
    mov rcx, rax
    mov edx, 0x8004667e
    lea r8, [rsp + 56]
    mov dword ptr [r8], 1
    call [rip + @__imp_ioctlsocket]
.keep:
    mov rdi, rbx
    call @keep
    test rax, rax
    js .done
    shr r12d, 11
    and r12d, 1
    lea rcx, [rip + @__fol_win_never_blocks]
    mov byte ptr [rcx + rax], r12b
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

// Blocks or not: the socket of a file for ioctl FIONBIO and O_NONBLOCK.
.export fn __fol_win_block(file: i64, never: u64) -> i64 {
    sub rsp, 56
    cmp edi, 1023
    ja .known
    test rsi, rsi
    setne al
    mov edi, edi
    lea rcx, [rip + @__fol_win_never_blocks]
    mov byte ptr [rcx + rdi], al
.known:
    call @__fol_win_socket
    mov rcx, rax
    mov edx, 0x8004667e
    lea r8, [rsp + 40]
    mov [r8], rsi
    call [rip + @__imp_ioctlsocket]
    call @checked
    add rsp, 56
    ret
}

// Calls the function at rcx with a socket and an address.
fn with_address(file: i64, address: ptr, size: u64, function: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 72
    mov rbx, rcx
    mov r12, rdx
    call @__fol_win_socket
    mov [rsp + 64], rax
    lea rdi, [rsp + 32]
    call @translate
    mov rcx, [rsp + 64]
    lea rdx, [rsp + 32]
    mov r8d, r12d
    call rbx
    call @checked
    add rsp, 72
    pop r12; pop rbx
    ret
}

fn bind(file: i64, address: ptr, size: u64) -> i64 {
    sub rsp, 8
    mov rcx, [rip + @__imp_bind]
    call @with_address
    add rsp, 8
    ret
}

// connect(file, address, size), which goes on alone when it does not block.
fn connect(file: i64, address: ptr, size: u64) -> i64 {
    sub rsp, 8
    mov rcx, [rip + @__imp_connect]
    call @with_address
    mov rcx, -115
    cmp rax, -11
    cmove rax, rcx
    add rsp, 8
    ret
}

fn listen(file: i64, waiting: u64) -> i64 {
    sub rsp, 40
    call @__fol_win_socket
    mov rcx, rax
    mov edx, esi
    call [rip + @__imp_listen]
    call @checked
    add rsp, 40
    ret
}

.export fn __fol_rt_accept_enter() -> void {
    lea rdi, [rip + @accept_lock]
    jmp @__fol_rt_lock
}

.export fn __fol_rt_accept_leave() -> void {
    lea rdi, [rip + @accept_lock]
    jmp @__fol_rt_unlock
}

// Sets whether a socket never blocks.
fn set_mode(socket: u64, never: u32) -> void {
    sub rsp, 56
    mov [rsp + 40], esi
    mov rcx, rdi
    mov edx, 0x8004667e
    lea r8, [rsp + 40]
    call [rip + @__imp_ioctlsocket]
    add rsp, 56
    ret
}

// Takes a peer that is there already, or returns EAGAIN. The listener never
// blocks meanwhile, and all takers of peers come here.
.export fn __fol_rt_accept_now(file: i64, flags: u32) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 48
    mov ebx, edi
    shr esi, 11
    and esi, 1
    mov r12d, esi
    call @__fol_win_socket
    mov r13, rax
    mov rax, -88
    cmp r13, -1
    je .done
    call @__fol_rt_accept_enter
    mov rdi, r13
    mov esi, 1
    call @set_mode
    mov rcx, r13
    xor edx, edx
    xor r8d, r8d
    call [rip + @__imp_accept]
    cmp rax, -1
    je .failed
    mov [rsp + 32], rax
    mov rdi, rax
    mov esi, r12d
    call @set_mode
    mov rdi, [rsp + 32]
    call @keep
    test rax, rax
    js .taken
    lea rcx, [rip + @__fol_win_never_blocks]
    mov byte ptr [rcx + rax], r12b
    jmp .taken
.failed:
    call @__fol_win_last_error
.taken:
    mov r12, rax
    lea rcx, [rip + @__fol_win_never_blocks]
    movzx esi, byte ptr [rcx + rbx]
    mov rdi, r13
    call @set_mode
    call @__fol_rt_accept_leave
    mov rax, r12
.done:
    add rsp, 48
    pop r13; pop r12; pop rbx
    ret
}

// Waits for a peer: EAGAIN when the listener never blocks or its own limit ran
// out.
.export fn __fol_rt_accept_wait(file: i64, flags: u32) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 64
    mov ebx, edi
    mov r12d, esi
.again:
    mov edi, ebx
    mov esi, r12d
    call @__fol_rt_accept_now
    cmp rax, -11
    jne .done
    lea rcx, [rip + @__fol_win_never_blocks]
    cmp byte ptr [rcx + rbx], 0
    jne .done
    mov edi, ebx
    call @__fol_win_socket
    mov r13, rax
    // SO_RCVTIMEO in milliseconds
    mov dword ptr [rsp + 40], 0
    mov dword ptr [rsp + 44], 4
    mov rcx, rax
    mov edx, 0xffff
    mov r8d, 0x1006
    lea r9, [rsp + 40]
    lea rax, [rsp + 44]
    mov [rsp + 32], rax
    call [rip + @__imp_getsockopt]
    mov r8d, [rsp + 40]
    mov eax, -1
    test r8d, r8d
    cmovz r8d, eax
    mov [rsp + 48], r13
    mov qword ptr [rsp + 56], 0x300
    lea rcx, [rsp + 48]
    mov edx, 1
    call [rip + @__imp_WSAPoll]
    test eax, eax
    jnz .again
    mov rax, -11
.done:
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

fn shut(file: i64, how: u64) -> i64 {
    sub rsp, 40
    call @__fol_win_socket
    mov rcx, rax
    mov edx, esi
    call [rip + @__imp_shutdown]
    call @checked
    add rsp, 40
    ret
}

// Stores an address that the function at rcx gives for a socket.
fn name(file: i64, address: ptr, size: ptr, function: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 80
    mov rbx, rsi
    mov r12, rdx
    mov r13, rcx
    call @__fol_win_socket
    mov rcx, rax
    lea rdx, [rsp + 32]
    lea r8, [rsp + 64]
    mov dword ptr [r8], 28
    call r13
    call @checked
    test rax, rax
    js .done
    mov rdi, rbx
    lea rsi, [rsp + 32]
    mov edx, [r12]
    call @translate
    mov eax, [rsp + 64]
    mov [r12], eax
    xor eax, eax
.done:
    add rsp, 80
    pop r13; pop r12; pop rbx
    ret
}

// Zero when a socket has what the events ask for right now, for calls that
// alone do not block, or EAGAIN.
fn ready(socket: u64, events: u64) -> i64 {
    sub rsp, 56
    mov [rsp + 32], rdi
    mov [rsp + 40], rsi
    lea rcx, [rsp + 32]
    mov edx, 1
    xor r8d, r8d
    call [rip + @__imp_WSAPoll]
    mov ecx, eax
    xor eax, eax
    mov rdx, -11
    test ecx, ecx
    cmovz rax, rdx
    add rsp, 56
    ret
}

// sendto(file, bytes, count, flags, address, size), where the flag 64 does not
// block. A limit of time that ends is EAGAIN too.
.export fn __fol_win_send(file: i64, bytes: ptr, count: u64, flags: u64, address: ptr, size: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 96
    mov r12, rsi
    mov r13, rdx
    mov r14, r8
    mov r15, r9
    mov [rsp + 80], rcx
    call @__fol_win_socket
    mov rbx, rax
    test byte ptr [rsp + 80], 64
    jz .send
    mov rdi, rbx
    mov esi, 16
    call @ready
    test rax, rax
    js .done
.send:
    xor eax, eax
    test r14, r14
    jz .addressed
    lea rdi, [rsp + 48]
    mov rsi, r14
    mov rdx, r15
    call @translate
    lea rax, [rsp + 48]
.addressed:
    mov [rsp + 32], rax
    mov [rsp + 40], r15
    mov rcx, rbx
    mov rdx, r12
    mov r8d, 0x40000000
    cmp r13, r8
    cmovb r8, r13
    xor r9d, r9d
    call [rip + @__imp_sendto]
    call @checked
    mov rcx, -11
    cmp rax, -110
    cmove rax, rcx
.done:
    add rsp, 96
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// recvfrom(file, bytes, count, flags, address, size of it). A datagram that is
// longer fills the bytes.
.export fn __fol_win_receive(file: i64, bytes: ptr, count: u64, flags: u64, address: ptr, size: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 96
    mov r12, rsi
    mov r13, rdx
    mov r14, r8
    mov r15, r9
    mov [rsp + 80], rcx
    call @__fol_win_socket
    mov rbx, rax
    test byte ptr [rsp + 80], 64
    jz .receive
    mov rdi, rbx
    mov esi, 0x300
    call @ready
    test rax, rax
    js .done
.receive:
    lea rax, [rsp + 48]
    mov [rsp + 32], rax
    lea rax, [rsp + 80]
    mov r9d, [rax]
    and r9d, 2
    mov dword ptr [rax], 28
    mov [rsp + 40], rax
    mov rcx, rbx
    mov rdx, r12
    mov r8d, 0x40000000
    cmp r13, r8
    cmovb r8, r13
    call [rip + @__imp_recvfrom]
    call @checked
    cmp rax, -90
    cmove rax, r13
    mov rcx, -11
    cmp rax, -110
    cmove rax, rcx
    test rax, rax
    js .done
    test r14, r14
    jz .done
    mov r13, rax
    mov rdi, r14
    lea rsi, [rsp + 48]
    mov edx, [r15]
    call @translate
    mov eax, [rsp + 80]
    mov [r15], eax
    mov rax, r13
.done:
    add rsp, 96
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// The setting of a level and a name, as those of Windows in rax and rdx, or
// zero.
fn option(level: u64, number: u64) -> u64 {
    lea rcx, [rip + @options]
.next:
    mov eax, [rcx + 8]
    mov edx, [rcx + 12]
    cmp dword ptr [rcx], 0
    je .done
    add rcx, 16
    cmp edi, [rcx - 16]
    jne .next
    cmp esi, [rcx - 12]
    jne .next
.done:
    ret
}

// setsockopt(file, level, name, value, size). A port in its closing period is
// free on Windows without the setting for it. Times are milliseconds.
fn set_option(file: i64, level: u64, number: u64, value: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 56
    mov rbx, rcx
    mov r12, rdx
    call @__fol_win_socket
    mov [rsp + 40], rax
    mov edi, esi
    mov esi, r12d
    shl rdi, 8
    or edi, r12d
    cmp edi, 0x102
    je .nothing
    shr edi, 8
    call @option
    test eax, eax
    jz .unknown
    mov ecx, [rbx]
    cmp eax, 0xffff
    jne .set
    cmp r12d, 20
    je .time
    cmp r12d, 21
    jne .set
.time:
    imul ecx, ecx, 1000
    mov r8, rax
    mov r9, rdx
    mov rax, [rbx + 8]
    mov r10d, 1000
    xor edx, edx
    div r10
    add ecx, eax
    mov rax, r8
    mov rdx, r9
.set:
    mov [rsp + 48], rcx
    mov r8d, edx
    mov edx, eax
    mov rcx, [rsp + 40]
    lea r9, [rsp + 48]
    mov qword ptr [rsp + 32], 4
    call [rip + @__imp_setsockopt]
    call @checked
    jmp .done
.unknown:
    mov rax, -92
    jmp .done
.nothing:
    xor eax, eax
.done:
    add rsp, 56
    pop r12; pop rbx
    ret
}

// getsockopt(file, level, name, value, size), for settings of four bytes.
fn get_option(file: i64, level: u64, number: u64, value: ptr, size: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 56
    mov rbx, rcx
    mov r12, rdx
    call @__fol_win_socket
    mov [rsp + 48], rax
    mov edi, esi
    mov esi, r12d
    call @option
    test eax, eax
    jz .unknown
    mov r8d, edx
    mov edx, eax
    mov rcx, [rsp + 48]
    mov r9, rbx
    lea rax, [rsp + 40]
    mov dword ptr [rax], 4
    mov [rsp + 32], rax
    call [rip + @__imp_getsockopt]
    call @checked
    cmp r12d, 4
    jne .done
    // The error that waits on the socket, in the numbers of Linux.
    mov ecx, [rbx]
    test ecx, ecx
    jz .done
    call [rip + @__imp_SetLastError]
    call @__fol_win_last_error
    neg eax
    mov [rbx], eax
    xor eax, eax
    jmp .done
.unknown:
    mov rax, -92
.done:
    add rsp, 56
    pop r12; pop rbx
    ret
}

// What one file has of the events asked for: 1 to read, 4 to write, 8 an error,
// 16 an end, 32 no file.
fn look(file: i64, events: u64) -> u64 {
    push rbx; push r12
    sub rsp, 56
    mov r12, rsi
    call @__fol_win_handle
    mov rbx, rax
    mov eax, 32
    test rbx, rbx
    jz .done
    test rbx, 2
    jnz .socket
    mov eax, r12d
    and eax, 5
    cmp rbx, 1
    je .done
    mov rcx, rbx
    call [rip + @__imp_GetFileType]
    mov ecx, eax
    mov eax, r12d
    and eax, 5
    cmp ecx, 3
    je .pipe
    cmp ecx, 2
    jne .done
    mov rcx, rbx
    xor edx, edx
    call [rip + @__imp_WaitForSingleObject]
    mov ecx, eax
    mov eax, r12d
    and eax, 5
    test ecx, ecx
    jz .done
    and eax, 4
    jmp .done
.pipe:
    test r12d, 1
    jz .done
    mov rcx, rbx
    xor edx, edx
    xor r8d, r8d
    xor r9d, r9d
    mov qword ptr [rsp + 40], 0
    mov qword ptr [rsp + 48], 0
    lea rax, [rsp + 48]
    mov [rsp + 32], rax
    call [rip + @__imp_PeekNamedPipe]
    test eax, eax
    mov eax, 16
    jz .done
    xor eax, eax
    cmp dword ptr [rsp + 48], 0
    setne al
    jmp .done
.socket:
    xor rbx, 2
    mov [rsp + 32], rbx
    xor eax, eax
    mov ecx, 0x300
    test r12d, 1
    cmovnz eax, ecx
    lea ecx, [rax + 16]
    test r12d, 4
    cmovnz eax, ecx
    mov [rsp + 40], rax
    lea rcx, [rsp + 32]
    mov edx, 1
    xor r8d, r8d
    call [rip + @__imp_WSAPoll]
    movzx ecx, word ptr [rsp + 42]
    // Windows has 1 for an error, 2 for an end, 4 for no file, 16 to write and
    // 0x300 to read.
    xor eax, eax
    mov edx, 1
    test ecx, 0x300
    cmovnz eax, edx
    lea edx, [rax + 4]
    test ecx, 16
    cmovnz eax, edx
    and ecx, 7
    shl ecx, 3
    or eax, ecx
.done:
    add rsp, 56
    pop r12; pop rbx
    ret
}

// poll(files, count, milliseconds). Entry: +0 file, +4 events, +6 what of them
// is there. Windows cannot wait for files of all kinds together, so this looks
// every millisecond.
fn poll(files: ptr, count: u64, time: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 48
    mov rbx, rdi
    mov r12, rsi
    movsxd r13, edx
    call [rip + @__imp_GetTickCount64]
    add r13, rax
    cmp r13, rax
    jge .look
    // Less than no time is for ever.
    mov r13, 0x7fffffffffffffff
.look:
    xor r14d, r14d
    xor r15d, r15d
.file:
    cmp r14, r12
    jae .looked
    mov word ptr [rbx + r14*8 + 6], 0
    mov edi, [rbx + r14*8]
    test edi, edi
    js .next
    movzx esi, word ptr [rbx + r14*8 + 4]
    call @look
    mov word ptr [rbx + r14*8 + 6], ax
    cmp eax, 1
    sbb r15, -1
.next:
    inc r14
    jmp .file
.looked:
    test r15, r15
    jnz .done
    call [rip + @__imp_GetTickCount64]
    cmp rax, r13
    jge .done
    mov ecx, 1
    call [rip + @__imp_Sleep]
    jmp .look
.done:
    mov rax, r15
    add rsp, 48
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Looks up a host. Windows has the name of an answer behind its address, and a
// number of its own for IPv6.
.export fn getaddrinfo(host: ptr, port: ptr, hints: ptr, out: ptr) -> i32 {
    push rbx
    sub rsp, 32
    mov rbx, rcx
    push rdi; push rsi; push rdx
    sub rsp, 8
    call @start
    add rsp, 8
    pop r8; pop rdx; pop rcx
    mov r9, rbx
    call [rip + @__imp_getaddrinfo]
    test eax, eax
    jnz .failed
    mov rdi, [rbx]
    call @exchange
    xor eax, eax
    jmp .done
.failed:
    mov ecx, eax
    mov eax, -2
    cmp ecx, 11001
    je .done
    mov eax, -3
    cmp ecx, 11002
    je .done
    mov eax, -5
    cmp ecx, 11004
    je .done
    mov eax, -4
.done:
    add rsp, 32
    pop rbx
    ret
}

fn exchange(answer: ptr) -> void {
.next:
    test rdi, rdi
    jz .done
    mov rax, [rdi + 24]
    mov rcx, [rdi + 32]
    mov [rdi + 24], rcx
    mov [rdi + 32], rax
    mov rdi, [rdi + 40]
    test rcx, rcx
    jz .next
    cmp word ptr [rcx], 23
    jne .next
    mov word ptr [rcx], 10
    jmp .next
.done:
    ret
}

.export fn freeaddrinfo(answer: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    call @exchange
    mov rcx, rbx
    call [rip + @__imp_freeaddrinfo]
    add rsp, 32
    pop rbx
    ret
}
