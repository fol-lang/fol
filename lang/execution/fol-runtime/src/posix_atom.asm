.arch x86_64
.abi sysv64

// Shared 64-bit cells behind handles 1 and up. Each 16-byte slot holds
// +0 value and +8 state (-1 live, 0+ next free handle). Block n of the
// directory holds 1024 << n slots and is made when its first handle is.

.section .data, align=8
cell_lock:
    .quad 0
cell_free:
    .quad 0
cell_next:
    .quad 1
cell_blocks:
    .zero 432

.section .text, align=16

// Block of a cell: rax is its directory slot, rdx the slot's byte offset and
// rcx the block's number.
fn cell_place(handle: i64) -> ptr {
    lea rdx, [rdi + 1023]
    bsr rcx, rdx
    btr rdx, rcx
    shl rdx, 4
    sub ecx, 10
    lea rax, [rip + @cell_blocks]
    lea rax, [rax + rcx*8]
    ret
}

// Address of a live cell, or null for an unknown or freed handle.
fn cell_find(handle: i64) -> ptr {
    xor eax, eax
    test rdi, rdi
    jle .done
    cmp rdi, [rip + @cell_next]
    jge .done
    sub rsp, 8
    call @cell_place
    add rsp, 8
    mov rax, [rax]
    test rax, rax
    jz .done
    add rax, rdx
    cmp qword ptr [rax + 8], -1
    je .done
    xor eax, eax
.done:
    ret
}

.export fn fol_rt_atomic_new(initial: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdi
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_lock
    mov rbx, [rip + @cell_free]
    test rbx, rbx
    jz .fresh
    mov rdi, rbx
    call @cell_place
    mov rax, [rax]
    add rax, rdx
    mov rcx, [rax + 8]
    mov [rip + @cell_free], rcx
    mov [rax], r12
    mov rcx, -1
    xchg [rax + 8], rcx
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
    mov rax, rbx
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
.fresh:
    mov rbx, [rip + @cell_next]
    lea rcx, [rbx + 1]
    mov [rip + @cell_next], rcx
    mov rdi, rbx
    call @cell_place
    mov r13, rax
    mov r14, rdx
    mov rax, [r13]
    test rax, rax
    jnz .store
    mov edi, 16384
    shl rdi, cl
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_alloc
    mov [r13], rax
.store:
    add rax, r14
    mov [rax], r12
    mov rcx, -1
    xchg [rax + 8], rcx
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
    mov rax, rbx
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Releases a cell back to the freelist: 0 on success, -1 if unknown/already free.
.export fn fol_rt_atomic_free(handle: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, -1
    test rbx, rbx
    jle .done
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_lock
    cmp rbx, [rip + @cell_next]
    jge .unlock
    mov rdi, rbx
    call @cell_place
    mov rax, [rax]
    test rax, rax
    jz .unlock
    add rax, rdx
    cmp qword ptr [rax + 8], -1
    jne .unlock
    mov rcx, [rip + @cell_free]
    xchg [rax + 8], rcx
    mov qword ptr [rax], 0
    mov [rip + @cell_free], rbx
    xor r12d, r12d
.unlock:
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
.done:
    mov rax, r12
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Value of a cell, or zero for an unknown handle.
.export fn fol_rt_atomic_load(handle: i64) -> i64 {
    sub rsp, 8
    call @cell_find
    test rax, rax
    jz .done
    mov rax, [rax]
.done:
    add rsp, 8
    ret
}

// Zero, or -1 for an unknown handle.
.export fn fol_rt_atomic_store(handle: i64, value: i64) -> i64 {
    sub rsp, 8
    call @cell_find
    mov rcx, rax
    mov rax, -1
    test rcx, rcx
    jz .done
    xchg [rcx], rsi
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Adds to a cell with wraparound and returns its former value, or zero for an
// unknown handle.
.export fn fol_rt_atomic_add(handle: i64, delta: i64) -> i64 {
    sub rsp, 8
    call @cell_find
    test rax, rax
    jz .done
    lock xadd [rax], rsi
    mov rax, rsi
.done:
    add rsp, 8
    ret
}

// Replaces a cell's expected value and returns the value found, or -1 for an
// unknown handle.
.export fn fol_rt_atomic_cas(handle: i64, expected: i64, desired: i64) -> i64 {
    sub rsp, 8
    mov r8, rdx
    call @cell_find
    mov rcx, rax
    mov rax, -1
    test rcx, rcx
    jz .done
    mov rax, rsi
    lock cmpxchg [rcx], r8
.done:
    add rsp, 8
    ret
}
