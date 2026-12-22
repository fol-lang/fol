.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_align:
    .ascii "fol runtime fault: invalid alignment\0"
msg_layout:
    .ascii "fol runtime fault: invalid allocation layout\0"
msg_failed:
    .ascii "fol runtime fault: allocation failed\n\0"
msg_realloc_failed:
    .ascii "fol runtime fault: reallocation failed\n\0"
msg_memory:
    .ascii "memory allocation of \0"
msg_bytes_failed:
    .ascii " bytes failed\n\0"

// Sixteen heap shards of 1024 bytes each: +0 lock, +8 bump cursor,
// +16 bump end, +32 one free list head per size class.
.section .bss, align=64
heap_shards:
    .zero 16384
// One once fork takes the shard locks.
fork_ready:
    .zero 8

.section .text, align=16

// Rounds an alignment up to a power of two, treating zero as one.
.export fn __fol_rt_normalize_align(align: u64) -> u64 {
    mov rax, $align
    cmp rax, 1
    jbe .one
    lea rcx, [rax - 1]
    test rax, rcx
    jz .done
    bsr rcx, rax
    cmp rcx, 63
    je .invalid
    inc rcx
    mov eax, 1
    shl rax, cl
.done:
    ret
.one:
    mov eax, 1
    ret
.invalid:
    lea rdi, [rip + @msg_align]
    jmp @__fol_rt_fault
}

// Faults unless size rounded up to a normalized alignment fits in isize.
.export fn __fol_rt_check_layout(size: u64, align: u64) -> void {
    mov rax, 0x7fffffffffffffff
    sub rax, $align
    inc rax
    cmp $size, rax
    ja .invalid
    ret
.invalid:
    lea rdi, [rip + @msg_layout]
    jmp @__fol_rt_fault
}

// Maps anonymous pages; returns null on failure.
fn __fol_rt_map_pages(len: u64) -> ptr {
    mov rsi, $len
    xor edi, edi
    mov rdx, 3
    mov r10, 0x22
    mov r8, -1
    xor r9, r9
    mov rax, 9
    syscall
    cmp rax, -4096
    ja .failed
    ret
.failed:
    xor eax, eax
    ret
}

// Allocates a block, returning null when memory is exhausted. The 16 bytes
// before the payload hold the block length with its shard in bits 48..56 and
// its size class in bits 56..64, then the payload's offset in the block.
// Class 255 marks a block mapped on its own.
.export fn __fol_rt_heap_alloc(size: u64, align: u64, zero: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, $size
    mov r12, $align
    mov [rsp], $zero
    cmp qword ptr [rip + @fork_ready], 0
    jne .guarded
    call @__fol_rt_fork_register
    mov qword ptr [rip + @fork_ready], 1
.guarded:
    // Block length: header, payload and slack for over-aligned payloads.
    lea r13, [rbx + 16]
    cmp r12, 16
    jbe .sized
    add r13, r12
.sized:
    cmp r13, 131072
    ja .mapped
    // Round the length up to its size class.
    cmp r13, 1024
    ja .geometric
    lea r14, [r13 + 15]
    shr r14, 4
    mov r13, r14
    shl r13, 4
    jmp .classed
.geometric:
    lea rax, [r13 - 1]
    bsr r8, rax
    lea rcx, [r8 - 2]
    shr rax, cl
    lea r14, [r8*4 + 21]
    add r14, rax
    lea r13, [rax + 1]
    shl r13, cl
.classed:
    // Pick a shard from the thread pointer: mov rax, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    shr rax, 12
    mov rcx, 0x9e3779b97f4a7c15
    imul rax, rcx
    shr rax, 60
    mov r15, rax
    mov rbp, rax
    shl rbp, 10
    lea rcx, [rip + @heap_shards]
    add rbp, rcx
    mov rdi, rbp
    call @__fol_rt_lock
    mov rdx, [rbp + r14*8 + 32]
    test rdx, rdx
    jz .bump
    mov rax, [rdx]
    mov [rbp + r14*8 + 32], rax
    mov qword ptr [rsp + 8], 1
    jmp .carved
.bump:
    mov qword ptr [rsp + 8], 0
    mov rdx, [rbp + 8]
    lea rax, [rdx + r13]
    cmp rax, [rbp + 16]
    jbe .advance
    mov rdi, 1048576
    call @__fol_rt_map_pages
    mov rdx, rax
    test rax, rax
    jz .carved
    lea rcx, [rax + 1048576]
    mov [rbp + 16], rcx
    lea rax, [rdx + r13]
.advance:
    mov [rbp + 8], rax
.carved:
    mov [rsp + 16], rdx
    mov rdi, rbp
    call @__fol_rt_unlock
    mov rdx, [rsp + 16]
    test rdx, rdx
    jz .exhausted
    mov rax, r15
    shl rax, 48
    or r13, rax
    shl r14, 56
    or r13, r14
    jmp .place
.mapped:
    mov rax, 0x7fffffff0000
    cmp r13, rax
    ja .exhausted
    add r13, 4095
    and r13, -4096
    mov rdi, r13
    call @__fol_rt_map_pages
    test rax, rax
    jz .exhausted
    mov rdx, rax
    mov qword ptr [rsp + 8], 0
    mov rax, 0xff00000000000000
    or r13, rax
.place:
    // Align the payload after the header and record its offset.
    lea rbp, [rdx + 16]
    cmp r12, 16
    jbe .placed
    lea rbp, [rbp + r12 - 1]
    mov rax, r12
    neg rax
    and rbp, rax
.placed:
    mov [rbp - 16], r13
    mov rax, rbp
    sub rax, rdx
    mov [rbp - 8], rax
    // Only recycled blocks can hold stale bytes.
    cmp qword ptr [rsp], 0
    je .ready
    cmp qword ptr [rsp + 8], 0
    je .ready
    mov rdi, rbp
    mov rsi, rbx
    call @__fol_rt_zero
.ready:
    mov rax, rbp
    jmp .done
.exhausted:
    xor eax, eax
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns a block to its shard's free list or unmaps it.
.export fn __fol_rt_heap_free(p: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, [$p - 16]
    mov r12, $p
    sub r12, [$p - 8]
    mov rcx, rbx
    shr rcx, 56
    cmp ecx, 255
    je .unmap
    shr rbx, 48
    and ebx, 255
    shl rbx, 10
    lea rax, [rip + @heap_shards]
    add rbx, rax
    lea r13, [rbx + rcx*8 + 32]
    mov rdi, rbx
    call @__fol_rt_lock
    mov rax, [r13]
    mov [r12], rax
    mov [r13], r12
    mov rdi, rbx
    call @__fol_rt_unlock
    jmp .done
.unmap:
    mov rdi, r12
    mov rsi, rbx
    shl rsi, 16
    shr rsi, 16
    mov rax, 11
    syscall
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Takes every shard's lock in order.
.export fn __fol_rt_heap_lock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @heap_shards]
    mov r12d, 16
.next:
    mov rdi, rbx
    call @__fol_rt_lock
    add rbx, 1024
    dec r12d
    jnz .next
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn __fol_rt_heap_unlock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @heap_shards]
    mov r12d, 16
.next:
    mov rdi, rbx
    call @__fol_rt_unlock
    add rbx, 1024
    dec r12d
    jnz .next
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Ends the process after printing msg. No attempt catches it.
fn __fol_rt_alloc_fault(msg: ptr) -> void {
    sub rsp, 8
    call @__fol_rt_write_z
    call @__fol_rt_die
    add rsp, 8
    ret
}

// Reports that size bytes of runtime state could not be allocated and aborts.
.export fn __fol_rt_out_of_memory(size: u64) -> void {
    push rbx
    sub rsp, 96
    mov rbx, $size
    mov rdi, rsp
    lea rsi, [rip + @msg_memory]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, rbx
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov rdi, rax
    lea rsi, [rip + @msg_bytes_failed]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_rt_write_z
    call @__fol_rt_abort
    add rsp, 96
    pop rbx
    ret
}

.export fn fol_rt_alloc(size: u64, align: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $size
    mov rdi, $align
    call @__fol_rt_normalize_align
    test rbx, rbx
    jz .done
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_check_layout
    mov rdi, rbx
    mov rsi, r12
    mov rdx, 1
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .failed
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.failed:
    lea rdi, [rip + @msg_failed]
    call @__fol_rt_alloc_fault
    jmp .done
}

// Allocates zeroed runtime state for a power-of-two alignment, aborting when
// the size is unrepresentable or memory is exhausted.
.export fn __fol_rt_own_alloc(size: u64, align: u64) -> ptr {
    push rbx
    mov rbx, $size
    mov rax, $align
    test rbx, rbx
    jz .done
    mov rcx, 0x7fffffffffffffff
    sub rcx, $align
    cmp rbx, rcx
    ja .failed
    mov edx, 1
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .failed
.done:
    pop rbx
    ret
.failed:
    mov rdi, rbx
    call @__fol_rt_out_of_memory
    xor eax, eax
    jmp .done
}

.export fn fol_rt_free(p: ptr, size: u64, align: u64) -> void {
    test $size, $size
    jz .done
    test $p, $p
    jz .done
    push rbx
    mov rbx, $p
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
.done:
    ret
}

.export fn fol_rt_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $p
    mov r12, $old_size
    mov r13, $new_size
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov r14, rax
    test r12, r12
    jz .fresh
    test rbx, rbx
    jz .fresh
    test r13, r13
    jz .release
    mov rdi, r12
    mov rsi, r14
    call @__fol_rt_check_layout
    mov rdi, r13
    mov rsi, r14
    call @__fol_rt_check_layout
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    mov rcx, r14
    call @__fol_rt_heap_resize
    test rax, rax
    jz .failed
    jmp .done
.release:
    mov rdi, rbx
    call @__fol_rt_heap_free
    mov rax, r14
    jmp .done
.fresh:
    mov rdi, r13
    mov rsi, r14
    call @fol_rt_alloc
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.failed:
    lea rdi, [rip + @msg_realloc_failed]
    call @__fol_rt_alloc_fault
    jmp .done
}

// Grows runtime state like fol_rt_realloc under the rules of
// __fol_rt_own_alloc.
.export fn __fol_rt_own_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    push rbx
    mov rbx, $new_size
    test $old_size, $old_size
    jz .fresh
    mov rax, 0x7fffffffffffffff
    sub rax, $align
    cmp rbx, rax
    ja .failed
    call @__fol_rt_heap_resize
    test rax, rax
    jz .failed
.done:
    pop rbx
    ret
.fresh:
    mov rdi, rbx
    mov rsi, $align
    pop rbx
    jmp @__fol_rt_own_alloc
.failed:
    mov rdi, rbx
    call @__fol_rt_out_of_memory
    xor eax, eax
    jmp .done
}

// Resizes a block, zeroing what it gains. Returns null and keeps the block when
// memory is exhausted.
fn __fol_rt_heap_resize(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $p
    mov r12, $old_size
    mov r13, $new_size
    mov r14, $align
    // Resize in place while the block has room for the new size.
    mov rbp, [rbx - 16]
    mov rcx, rbp
    shr rcx, 56
    shl rbp, 16
    shr rbp, 16
    mov r8, [rbx - 8]
    mov rax, rbp
    sub rax, r8
    cmp r13, rax
    ja .grow
    cmp ecx, 255
    jne .zero_grown
    lea rcx, [r13 + r13]
    cmp rcx, rax
    ja .zero_grown
    jmp .remap
.grow:
    cmp ecx, 255
    jne .move
.remap:
    // Pages keep their payload offset when the kernel moves the mapping.
    cmp r14, 4096
    ja .move
    mov rdx, 0x7ffffffe0000
    cmp r13, rdx
    ja .failed
    lea rdx, [r13 + r8 + 4095]
    and rdx, -4096
    mov rdi, rbx
    sub rdi, r8
    mov rsi, rbp
    mov rbp, rdx
    mov r10, 1
    mov rax, 25
    syscall
    cmp rax, -4096
    ja .failed
    lea rbx, [rax + r8]
    mov rax, 0xff00000000000000
    or rbp, rax
    mov [rbx - 16], rbp
.zero_grown:
    mov rsi, r13
    sub rsi, r12
    jbe .keep
    lea rdi, [rbx + r12]
    call @__fol_rt_zero
.keep:
    mov rax, rbx
    jmp .done
.move:
    mov rdi, r13
    mov rsi, r14
    mov rdx, 1
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .done
    mov rbp, rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    cmp rdx, r13
    cmova rdx, r13
    call @__fol_rt_move
    mov rdi, rbx
    call @__fol_rt_heap_free
    mov rax, rbp
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.failed:
    xor eax, eax
    jmp .done
}
