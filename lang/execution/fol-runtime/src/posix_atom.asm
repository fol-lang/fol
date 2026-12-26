.arch x86_64
.abi sysv64

// Shared 64-bit cells behind handles 1 and up. Block n of the directory holds
// 1024 << n cells and is made when its first handle is.

.section .data, align=8
cell_next:
    .quad 1
cell_blocks:
    .zero 432

.section .text, align=16

// Block of a cell: rax is its directory slot, rdx the cell's byte offset and
// rcx the block's number.
fn cell_place(handle: i64) -> ptr {
    lea rdx, [rdi + 1023]
    bsr rcx, rdx
    btr rdx, rcx
    shl rdx, 3
    sub ecx, 10
    lea rax, [rip + @cell_blocks]
    lea rax, [rax + rcx*8]
    ret
}

// Address of a cell, or null for a handle never given out.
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
.done:
    ret
}

.export fn fol_rt_atomic_new(initial: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdi
    mov ebx, 1
    lock xadd [rip + @cell_next], rbx
    mov rdi, rbx
    call @cell_place
    mov r13, rax
    mov r14, rdx
    mov rax, [r13]
    test rax, rax
    jnz .store
    mov edi, 8192
    shl rdi, cl
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_alloc
    mov rdi, rax
    xor eax, eax
    lock cmpxchg [r13], rdi
    jz .published
    // Another thread made the block first.
    call @__fol_rt_heap_free
.published:
    mov rax, [r13]
.store:
    mov [rax + r14], r12
    mov rax, rbx
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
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
