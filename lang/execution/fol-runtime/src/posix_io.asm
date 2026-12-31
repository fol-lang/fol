.arch x86_64
.abi sysv64

// Reading, writing and changing files through their handles.

.section .rodata, align=8
// Permitted integer device requests as (request, largest argument) pairs.
int_requests:
    .u32 0x540e, 1, 0x540b, 2, 0x540a, 3, 0x5409, 0x7fffffff
    .u32 0x5425, 0x7fffffff, 0x5422, 0, 0x540c, 0, 0x540d, 0
    .u32 0x5451, 0, 0x5450, 0, 0, 0

.section .text, align=16

// Reads at most count bytes, limited to 16 MiB, through a handle of the given
// kinds. Number 17 reads at an offset and number 0 at the current position.
fn read_handle(handle: i64, count: i64, offset: i64, number: u64, kinds: u32, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 32
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r9
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov rax, -4144
    mov rcx, -4145
    test r14, r14
    cmovnz rax, rcx
    or rdx, rsi
    js .finish
    mov esi, r8d
    mov rdx, -4096
    mov rcx, -4097
    cmp r8d, 3
    cmove rdx, rcx
    call @__fol_rt_fd_get
    test rax, rax
    js .finish
    mov rbx, rax
    xor eax, eax
    test r12, r12
    jz .put
    mov edx, 0x1000000
    cmp r12, rdx
    cmovb rdx, r12
    mov rdi, rbx
    mov rsi, r14
    mov rcx, r13
    mov r8d, 1
    mov r9, rsp
    call @__fol_rt_receive
.put:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r12
.finish:
    mov rdi, r15
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_bytes
    add rsp, 32
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_fd_read(handle: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r9, rdx
    xor edx, edx
    xor ecx, ecx
    mov r8d, -1
    call @read_handle
    add rsp, 8
    ret
}

.export fn fol_rt_file_pread(handle: i64, offset: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r9, rcx
    mov rax, rsi
    mov rsi, rdx
    mov rdx, rax
    mov ecx, 17
    mov r8d, -1
    call @read_handle
    add rsp, 8
    ret
}

.export fn fol_rt_file_read(handle: i64, count: i64, out: ptr) -> void {
    sub rsp, 8
    mov r9, rdx
    xor edx, edx
    xor ecx, ecx
    mov r8d, 3
    call @read_handle
    add rsp, 8
    ret
}

// Writes once through a handle of the given kinds; returns the bytes accepted.
// Number 18 writes at an offset and number 1 at the current position.
fn write_handle(handle: i64, bytes: ptr, offset: i64, number: u64, kinds: u32) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15d, r8d
    mov rax, -4146
    test rdx, rdx
    js .refuse
    mov esi, r8d
    mov rdx, -4096
    mov rcx, -4097
    cmp r8d, 3
    cmove rdx, rcx
    call @__fol_rt_fd_get
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r12
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rsi, rax
    mov r12, rdx
    // Only file handles pass an empty write on.
    xor eax, eax
    cmp r15d, 3
    je .write
    test r12, r12
    jz .finish
.write:
    mov edi, [rbx + 8]
    mov rdx, r12
    mov r10, r13
    mov rax, r14
    syscall
    cmp rax, -4
    je .write
.finish:
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_fd_write(handle: i64, bytes: ptr) -> i64 {
    sub rsp, 8
    xor edx, edx
    mov ecx, 1
    mov r8d, -1
    call @write_handle
    add rsp, 8
    ret
}

.export fn fol_rt_file_pwrite(handle: i64, offset: i64, bytes: ptr) -> i64 {
    sub rsp, 8
    mov rax, rsi
    mov rsi, rdx
    mov rdx, rax
    mov ecx, 18
    mov r8d, -1
    call @write_handle
    add rsp, 8
    ret
}

.export fn fol_rt_file_write(handle: i64, bytes: ptr) -> i64 {
    sub rsp, 8
    xor edx, edx
    mov ecx, 1
    mov r8d, 3
    call @write_handle
    add rsp, 8
    ret
}

// Runs a system call on a file or pipe handle and ends the call with its
// result; number zero only checks the handle.
fn file_handle_call(handle: i64, number: u64, b: u64, c: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov esi, 3
    mov rdx, -4097
    call @__fol_rt_fd_get
    test rax, rax
    js .refuse
    mov rbx, rax
    xor eax, eax
    test r12, r12
    jz .finish
    mov rdi, r12
    mov esi, [rbx + 8]
    mov rdx, r13
    mov rcx, r14
    call @__fol_rt_retry
.finish:
    mov rdi, rbx
    mov rsi, rax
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

// Moves the position from the start (0), here (1) or the end (2) and returns
// it.
.export fn fol_rt_file_seek(handle: i64, offset: i64, whence: i64) -> i64 {
    sub rsp, 8
    mov rax, -4147
    cmp rdx, 2
    ja .refuse
    test rdx, rdx
    jnz .seek
    mov rax, -4148
    test rsi, rsi
    js .refuse
.seek:
    mov rcx, rdx
    mov rdx, rsi
    mov esi, 8
    call @file_handle_call
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

// Handles write through, so flushing only checks the handle.
.export fn fol_rt_file_flush(handle: i64) -> i64 {
    sub rsp, 8
    xor esi, esi
    call @file_handle_call
    add rsp, 8
    ret
}

.export fn fol_rt_file_sync(handle: i64) -> i64 {
    sub rsp, 8
    mov esi, 74
    call @file_handle_call
    add rsp, 8
    ret
}

.export fn fol_rt_file_datasync(handle: i64) -> i64 {
    sub rsp, 8
    mov esi, 75
    call @file_handle_call
    add rsp, 8
    ret
}

.export fn fol_rt_file_unlock(handle: i64) -> i64 {
    sub rsp, 8
    mov esi, 73
    mov edx, 8
    call @file_handle_call
    add rsp, 8
    ret
}

.export fn fol_rt_fd_truncate(handle: i64, size: i64) -> i64 {
    sub rsp, 8
    test rsi, rsi
    js .refuse
    mov rdx, rsi
    mov esi, 77
    xor ecx, ecx
    xor r8d, r8d
    call @__fol_rt_fd_call
    jmp .done
.refuse:
    mov rdi, -4143
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_fd_chmod(handle: i64, mode: i64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov esi, 91
    xor ecx, ecx
    xor r8d, r8d
    mov rax, rdx
    shr rax, 32
    jz .call
    mov r8, -4142
.call:
    call @__fol_rt_fd_call
    add rsp, 8
    ret
}

// Ids are 32 bits wide, or -1 to keep the present one.
.export fn fol_rt_fd_chown(handle: i64, uid: i64, gid: i64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rdx, rsi
    mov esi, 93
    mov r8, -4103
    lea rax, [rdx + 1]
    mov r9, 0x100000000
    cmp rax, r9
    ja .call
    lea rax, [rcx + 1]
    cmp rax, r9
    ja .call
    xor r8d, r8d
.call:
    call @__fol_rt_fd_call
    add rsp, 8
    ret
}

// Gives a duplicate of the descriptor a handle of its own.
.export fn fol_rt_fd_dup(handle: i64) -> i64 {
    push rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov edi, [rax + 8]
    xor esi, esi
    call @__fol_rt_dup
    mov rdi, rax
    mov esi, 16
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

// Redirects a standard stream to the handle's descriptor and returns its
// number.
.export fn fol_rt_fd_dup2(handle: i64, target: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rax, -4149
    cmp r12, 2
    ja .finish
    mov rax, r12
    cmp [rbx + 8], r12d
    je .finish
    mov edi, r12d
    call @__fol_rt_fd_owned
    mov rcx, rax
    mov rax, -4150
    test rcx, rcx
    jnz .finish
    mov edi, 33
    mov esi, [rbx + 8]
    mov rdx, r12
    xor ecx, ecx
    call @__fol_rt_retry
.finish:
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

.export fn fol_rt_fd_set_nonblock(handle: i64, enable: u8) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12d, esi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    // fcntl F_GETFL, then F_SETFL with O_NONBLOCK changed
    mov edi, [rbx + 8]
    mov esi, 3
    mov eax, 72
    syscall
    test rax, rax
    js .finish
    mov rdx, rax
    and rdx, -2049
    test r12b, r12b
    jz .set
    or rdx, 2048
.set:
    mov edi, [rbx + 8]
    mov esi, 4
    mov eax, 72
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
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Issues a permitted device request with an integer argument; returns the
// device's answer.
.export fn fol_rt_fd_ioctl_int(handle: i64, request: i64, value: i64) -> i64 {
    sub rsp, 8
    mov rax, -4122
    mov rcx, rsi
    shr rcx, 32
    jnz .refuse
    mov rax, -4151
    movsxd rcx, edx
    cmp rcx, rdx
    jne .refuse
    mov rax, -4152
    lea r8, [rip + @int_requests]
.match:
    mov ecx, [r8]
    test ecx, ecx
    jz .refuse
    add r8, 8
    cmp ecx, esi
    jne .match
    cmp edx, [r8 - 4]
    ja .refuse
    mov rcx, rdx
    mov rdx, rsi
    mov esi, 16
    xor r8d, r8d
    call @__fol_rt_fd_call
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}
