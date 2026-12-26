.arch x86_64
.abi sysv64

// The heap of sanitized programs and of libraries: blocks come from the C
// library's allocator, which a sanitizer replaces and fork leaves consistent.

// Zero, for other threads may exist at any time.
.section .bss, align=8
.export .sym __fol_rt_alone
    .zero 8
.export .sym __fol_rt_alone_at
    .zero 8

.section .text, align=16

// The C library locks its heap itself.
.export fn __fol_rt_heap_alone() -> void {
    ret
}

.export fn __fol_rt_heap_shared() -> void {
    ret
}

.export fn __fol_rt_heap_watch() -> void {
    ret
}

.export fn __fol_rt_heap_leave() -> void {
    ret
}

// Takes a lock of the text heap.
.export fn __fol_rt_heap_lock(word: ptr) -> void {
    jmp @__fol_rt_guard_lock
}

.export fn __fol_rt_heap_unlock(word: ptr) -> void {
    jmp @__fol_rt_guard_unlock
}

// Allocates a block, returning null when memory is exhausted.
.export fn __fol_rt_heap_alloc(size: u64, align: u64, zero: u64) -> ptr {
    push rbx; push r12
    sub rsp, 24
    mov rbx, $size
    mov r12, $zero
    cmp $align, 16
    ja .aligned
    test r12, r12
    jz .plain
    mov rsi, rbx
    mov edi, 1
    call @calloc
    test rax, rax
    jz .exhausted
    jmp .done
.plain:
    mov rdi, rbx
    call @malloc
    test rax, rax
    jz .exhausted
    jmp .done
.aligned:
    mov rdx, rbx
    lea rdi, [rsp + 8]
    call @posix_memalign
    test eax, eax
    jnz .exhausted
    mov rax, [rsp + 8]
    test r12, r12
    jz .done
    mov rdi, rax
    mov rsi, rbx
    call @__fol_rt_zero
    mov rax, [rsp + 8]
    jmp .done
.exhausted:
    call @__fol_rt_attempt_exhausted
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

.export fn __fol_rt_heap_free(p: ptr) -> void {
    jmp @free
}

// Resizes a block, zeroing what it gains if told to. Returns null and keeps the
// block when memory is exhausted.
.export fn __fol_rt_heap_resize(p: ptr, old_size: u64, new_size: u64, align: u64, zero: u64) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov r15, $zero
    mov rbx, $p
    mov r12, $old_size
    mov r13, $new_size
    cmp $align, 16
    ja .aligned
    mov rsi, r13
    call @realloc
    mov r14, rax
    test rax, rax
    jz .exhausted
    cmp r13, r12
    jbe .done
    test r15, r15
    jz .done
    lea rdi, [rax + r12]
    mov rsi, r13
    sub rsi, r12
    call @__fol_rt_zero
    jmp .done
.aligned:
    mov rdi, r13
    mov rsi, $align
    mov rdx, r15
    call @__fol_rt_heap_alloc
    mov r14, rax
    test rax, rax
    jz .done
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    cmp r13, r12
    cmovb rdx, r13
    call @__fol_rt_memcpy
    mov rdi, rbx
    call @free
    jmp .done
.exhausted:
    call @__fol_rt_attempt_exhausted
.done:
    mov rax, r14
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}
