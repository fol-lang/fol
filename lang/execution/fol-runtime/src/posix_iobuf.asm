.arch x86_64
.abi sysv64

// Pinned refcounted byte buffers behind handles 1 and up.
// Entry (32 bytes): +0 users (u64), +8 data (ptr), +16 len (u64), +24 cap (u64).

.section .data, align=8
iobuf_table:
    .quad 0, 0, 0
iobuf_next:
    .quad 1

.section .text, align=16

// Borrows a pinned buffer entry (users++), or returns -4202 if unknown.
.export fn __fol_rt_iobuf_get(handle: i64) -> ptr {
    sub rsp, 8
    mov rax, -4202
    test rdi, rdi
    jle .done
    lea rsi, [rdi - 1]
    lea rdi, [rip + @iobuf_table]
    xor edx, edx
    call @__fol_rt_slots_load
    mov rcx, -4202
    test rax, rax
    cmovz rax, rcx
.done:
    add rsp, 8
    ret
}

// Releases a borrowed buffer entry; frees the backing allocation when users == 0.
.export fn __fol_rt_iobuf_put(entry: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    push rbx
    mov rbx, rdi
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 24]
    test rdi, rdi
    jz .free_entry
    mov edx, 16
    call @fol_rt_free
.free_entry:
    mov rdi, rbx
    pop rbx
    mov esi, 32
    mov edx, 8
    jmp @fol_rt_free
.done:
    ret
}

// Allocates a zero-filled pinned byte buffer of len bytes (0..=64 MiB).
.export fn fol_rt_iobuf_alloc(len: i64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdi
    mov rax, -22
    test r12, r12
    js .finish
    cmp r12, 0x4000000
    ja .finish
    xor r13d, r13d
    test r12, r12
    jz .entry
    mov rdi, r12
    mov esi, 16
    call @fol_rt_alloc
    mov r13, rax
.entry:
    mov edi, 32
    mov esi, 8
    call @fol_rt_alloc
    mov qword ptr [rax], 1
    mov [rax + 8], r13
    mov [rax + 16], r12
    mov [rax + 24], r12
    mov ebx, 1
    lock xadd [rip + @iobuf_next], rbx
    lea rdi, [rip + @iobuf_table]
    lea rsi, [rbx - 1]
    mov rdx, rax
    call @__fol_rt_slots_store
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

// Detaches a pinned buffer handle; backing memory frees once all pins release.
.export fn fol_rt_iobuf_free(handle: i64) -> i64 {
    sub rsp, 8
    mov rax, -4202
    test rdi, rdi
    jle .finish
    lea rsi, [rdi - 1]
    lea rdi, [rip + @iobuf_table]
    mov edx, 1
    call @__fol_rt_slots_load
    mov rdi, rax
    mov rax, -4202
    test rdi, rdi
    jz .finish
    call @__fol_rt_iobuf_put
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_iobuf_len(handle: i64) -> i64 {
    push rbx
    call @__fol_rt_iobuf_get
    test rax, rax
    js .finish
    mov rbx, [rax + 16]
    mov rdi, rax
    call @__fol_rt_iobuf_put
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop rbx
    ret
}

// Copies count bytes at offset from a pinned buffer into a new vec[u8].
.export fn fol_rt_iobuf_read(handle: i64, offset: i64, count: i64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    call @__fol_rt_iobuf_get
    test rax, rax
    js .fail
    mov rbx, rax
    mov rax, -22
    test r12, r12
    js .put_fail
    test r13, r13
    js .put_fail
    mov rcx, [rbx + 16]
    cmp r12, rcx
    ja .put_fail
    sub rcx, r12
    cmp r13, rcx
    ja .put_fail
    call @__fol_rt_clear_os_error
    mov rdi, r14
    mov rsi, [rbx + 8]
    add rsi, r12
    mov rdx, r13
    call @__fol_rt_out_bytes
    mov rdi, rbx
    call @__fol_rt_iobuf_put
    jmp .done
.put_fail:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_iobuf_put
    mov rax, r12
.fail:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, r14
    xor esi, esi
    xor edx, edx
    call @__fol_rt_out_bytes
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies bytes into a pinned buffer at offset; returns bytes written or -1.
.export fn fol_rt_iobuf_write(handle: i64, offset: i64, bytes: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    call @__fol_rt_iobuf_get
    test rax, rax
    js .fail
    mov rbx, rax
    mov rdi, r13
    mov esi, 1
    call @__fol_rt_vec_slice
    mov r13, rax
    mov r14, rdx
    mov rax, -22
    test r12, r12
    js .put
    mov rcx, [rbx + 16]
    cmp r12, rcx
    ja .put
    sub rcx, r12
    cmp r14, rcx
    ja .put
    test r14, r14
    jz .ok
    mov rdi, [rbx + 8]
    add rdi, r12
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
.ok:
    mov rax, r14
.put:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_iobuf_put
    mov rax, r12
.fail:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Common zero-alloc read/write between fd_handle and iobuf_handle.
// number: 0=read, 1=write, 17=pread, 18=pwrite.
fn xfer_buf(fd_h: i64, buf_h: i64, buf_off: i64, count: i64, file_off: i64, number: u64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov r12, rdx
    mov r13, rcx
    mov r14, r8
    mov r15, r9
    mov rax, -22
    test r12, r12
    js .finish
    test r13, r13
    js .finish
    cmp r15, 17
    jb .get_fd
    test r14, r14
    js .finish
.get_fd:
    mov rbp, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, rbp
    call @__fol_rt_iobuf_get
    test rax, rax
    js .put_fd
    mov rbp, rax
    mov rax, -22
    mov rcx, [rbp + 16]
    cmp r12, rcx
    ja .put_both
    sub rcx, r12
    cmp r13, rcx
    ja .put_both
    xor eax, eax
    test r13, r13
    jz .put_both
.retry:
    mov edi, [rbx + 8]
    mov rsi, [rbp + 8]
    add rsi, r12
    mov rdx, r13
    mov r10, r14
    mov rax, r15
    syscall
    cmp rax, -4
    je .retry
.put_both:
    mov r12, rax
    mov rdi, rbp
    call @__fol_rt_iobuf_put
    mov rax, r12
.put_fd:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_fd_read_buf(fd: i64, buf: i64, offset: i64, count: i64) -> i64 {
    sub rsp, 8
    xor r8d, r8d
    xor r9d, r9d
    call @xfer_buf
    add rsp, 8
    ret
}

.export fn fol_rt_fd_write_buf(fd: i64, buf: i64, offset: i64, count: i64) -> i64 {
    sub rsp, 8
    xor r8d, r8d
    mov r9d, 1
    call @xfer_buf
    add rsp, 8
    ret
}

.export fn fol_rt_file_pread_buf(fd: i64, file_off: i64, buf: i64, buf_off: i64, count: i64) -> i64 {
    sub rsp, 8
    mov r9, r8
    mov r8, rsi
    mov rsi, rdx
    mov rdx, rcx
    mov rcx, r9
    mov r9d, 17
    call @xfer_buf
    add rsp, 8
    ret
}

.export fn fol_rt_file_pwrite_buf(fd: i64, file_off: i64, buf: i64, buf_off: i64, count: i64) -> i64 {
    sub rsp, 8
    mov r9, r8
    mov r8, rsi
    mov rsi, rdx
    mov rdx, rcx
    mov rcx, r9
    mov r9d, 18
    call @xfer_buf
    add rsp, 8
    ret
}
