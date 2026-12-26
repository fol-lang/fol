.arch x86_64
.abi sysv64

// Per-thread runtime state, found by thread pointer without a lock.
//
// Record: +0 next in bucket, +8 thread pointer or zero when free, +24 serial
//   number, +32 innermost attempt frame, +40 lent closures, +64 running
//   callbacks. A list is +0 data, +8 length, +16 capacity. Records are never
//   unlinked, and a free one is empty.

.section .bss, align=8
buckets:
    .zero 512
record_count:
    .zero 8

.section .text, align=16

// Returns the calling thread's record, or null when it has none.
.export fn __fol_rt_thread_find() -> ptr {
    sub rsp, 8
    xor eax, eax
    cmp qword ptr [rip + @record_count], 0
    je .done
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    call @__fol_thread_bucket
    mov rax, [rax]
.scan:
    test rax, rax
    jz .done
    cmp [rax + 8], rcx
    je .done
    mov rax, [rax]
    jmp .scan
.done:
    add rsp, 8
    ret
}

// Addresses the bucket of the thread pointer in rcx, preserving rcx.
fn __fol_thread_bucket() -> ptr {
    mov rax, 0x9e3779b97f4a7c15
    imul rax, rcx
    shr rax, 58
    lea rdx, [rip + @buckets]
    lea rax, [rdx + rax*8]
    ret
}

// Gives the calling thread a free record, or a new one.
.export fn __fol_rt_thread_claim() -> ptr {
    push rbx
    push r12
    push r13
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    mov r12, rcx
    call @__fol_thread_bucket
    mov r13, rax
    mov rbx, [r13]
.reuse:
    test rbx, rbx
    jz .create
    xor eax, eax
    lock cmpxchg [rbx + 8], r12
    je .done
    mov rbx, [rbx]
    jmp .reuse
.create:
    mov edi, 88
    mov esi, 8
    call @__fol_rt_own_alloc
    mov rbx, rax
    mov [rbx + 8], r12
    mov rax, [r13]
.publish:
    mov [rbx], rax
    lock cmpxchg [r13], rbx
    jne .publish
    lock inc qword ptr [rip + @record_count]
.done:
    mov rax, rbx
    pop r13
    pop r12
    pop rbx
    ret
}

// Frees the calling thread's record.
.export fn __fol_rt_thread_end() -> void {
    push rbx
    call @__fol_rt_thread_find
    test rax, rax
    jz .done
    mov rbx, rax
    mov rdi, [rbx + 40]
    mov rsi, [rbx + 56]
    mov edx, 8
    call @fol_rt_free
    mov rdi, [rbx + 64]
    mov rsi, [rbx + 80]
    mov edx, 8
    call @fol_rt_free
    mov rdi, rbx
    call @__fol_thread_clear
.done:
    pop rbx
    ret
}

// Empties a record and marks it free.
fn __fol_thread_clear(record: ptr) -> void {
    xor eax, eax
    mov [rdi + 32], rax
    mov [rdi + 40], rax
    mov [rdi + 48], rax
    mov [rdi + 56], rax
    mov [rdi + 64], rax
    mov [rdi + 72], rax
    mov [rdi + 80], rax
    mov [rdi + 8], rax
    ret
}

// Frees the records of the threads a forked child does not have. Their lists
// may have been changing during the fork and are abandoned.
.export fn __fol_rt_thread_forked() -> void {
    push rbx
    push r12
    push r13
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    mov r12, rcx
    lea r13, [rip + @buckets]
    mov ecx, 64
.bucket:
    mov rdi, [r13]
.record:
    test rdi, rdi
    jz .next
    cmp [rdi + 8], r12
    je .kept
    call @__fol_thread_clear
.kept:
    mov rdi, [rdi]
    jmp .record
.next:
    add r13, 8
    dec ecx
    jnz .bucket
    pop r13
    pop r12
    pop rbx
    ret
}

// Extends a record's list by one element of size bytes and returns its address.
.export fn __fol_rt_thread_slot(list: ptr, size: u64) -> ptr {
    push rbx
    push r12
    push r13
    mov rbx, $list
    mov r12, $size
    mov rax, [rbx + 16]
    cmp [rbx + 8], rax
    jb .has_room
    lea r13, [rax + rax + 8]
    mov rdi, [rbx]
    mov rsi, rax
    imul rsi, r12
    mov rdx, r13
    imul rdx, r12
    mov ecx, 8
    call @__fol_rt_own_realloc
    mov [rbx], rax
    mov [rbx + 16], r13
.has_room:
    mov rax, [rbx + 8]
    inc qword ptr [rbx + 8]
    imul rax, r12
    add rax, [rbx]
    pop r13
    pop r12
    pop rbx
    ret
}
