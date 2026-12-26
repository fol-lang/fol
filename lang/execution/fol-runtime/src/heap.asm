.arch x86_64
.abi sysv64

// The block heap of the runtime.

// Sixteen heap shards of 1024 bytes each: +0 lock, +8 bump cursor,
// +16 bump end, +32 one free list head per size class. Behind them the blocks
// mapped on their own that are kept for later: +0 lock, +8 the place to use
// next, +32 the start and length of eight blocks.
.section .bss, align=64
heap_shards:
    .zero 17408
// One once fork takes the shard locks.
fork_ready:
    .zero 8
// One while the program has a single thread.
.align 8
.export .sym __fol_rt_alone
    .zero 8
// Where the C library keeps a byte that tells the same, or null.
.export .sym __fol_rt_alone_at
    .zero 8

.section .rodata, align=8
name_alone:
    .ascii "__libc_single_threaded\0"

.section .text, align=16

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

// Tells the heaps that only this thread uses them until told otherwise.
.export fn __fol_rt_heap_alone() -> void {
    mov qword ptr [rip + @__fol_rt_alone], 1
    ret
}

// Tells the heaps that other threads will use them too.
.export fn __fol_rt_heap_shared() -> void {
    mov qword ptr [rip + @__fol_rt_alone], 0
    ret
}

// Lets the C library tell whether other threads use the heaps, for programs
// with C code that may start some.
.export fn __fol_rt_heap_watch() -> void {
    sub rsp, 8
    xor edi, edi
    lea rsi, [rip + @name_alone]
    call @dlsym
    mov [rip + @__fol_rt_alone_at], rax
    add rsp, 8
    ret
}

// Takes a lock of a heap, unless no other thread could want it.
.export fn __fol_rt_heap_lock(word: ptr) -> void {
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    ret
.foreign:
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .shared
    cmp byte ptr [rax], 0
    jne .alone
.shared:
    jmp @__fol_rt_guard_lock
}

// Gives a lock back if it was taken, for threads can come and go meanwhile.
.export fn __fol_rt_heap_unlock(word: ptr) -> void {
    cmp dword ptr [$word], 0
    jne .taken
    ret
.taken:
    jmp @__fol_rt_guard_unlock
}

// Allocates a block, returning null when memory is exhausted. The 16 bytes
// before the payload hold the block length with its shard in bits 48..56 and
// its size class in bits 56..64, then the payload's offset in the block.
// Class 255 marks a block mapped on its own.
.export fn __fol_rt_heap_alloc(size: u64, align: u64, zero: u64) -> ptr {
    // Without other threads a small block comes from the first shard.
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    cmp $size, 1008
    ja .general
    cmp $align, 16
    ja .general
    lea r8, [$size + 31]
    shr r8, 4
    lea r9, [rip + @heap_shards]
    mov r10, r8
    shl r10, 4
    mov rcx, r8
    shl rcx, 56
    or rcx, r10
    mov rax, [r9 + r8*8 + 32]
    test rax, rax
    jz .fresh
    mov r11, [rax]
    mov [r9 + r8*8 + 32], r11
    mov [rax], rcx
    mov qword ptr [rax + 8], 16
    add rax, 16
    test $zero, $zero
    jz .taken
    sub r10, 16
    jz .taken
    xorps xmm0, xmm0
.clear:
    movups [rax + r10 - 16], xmm0
    sub r10, 16
    jnz .clear
.taken:
    ret
.fresh:
    mov rax, [r9 + 8]
    lea r11, [rax + r10]
    cmp r11, [r9 + 16]
    ja .general
    mov [r9 + 8], r11
    mov [rax], rcx
    mov qword ptr [rax + 8], 16
    add rax, 16
    ret
.foreign:
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .general
    cmp byte ptr [rax], 0
    jne .alone
.general:
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, $size
    mov r12, $align
    mov [rsp], $zero
    cmp qword ptr [rip + @fork_ready], 0
    jne .guarded
    xor edi, edi
    lea rsi, [rip + @lock_all]
    lea rdx, [rip + @unlock_all]
    xor ecx, ecx
    call @__fol_rt_fork_hook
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
    // An odd number of cache lines spreads blocks of a class over the cache.
    add r13, 64
.classed:
    // Pick a shard from the thread pointer: mov rax, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    shr rax, 12
    mov rcx, 0x9e3779b97f4a7c15
    imul rax, rcx
    shr rax, 60
    xor ecx, ecx
    cmp qword ptr [rip + @__fol_rt_alone], 0
    cmovne rax, rcx
    mov r15, rax
    mov rbp, rax
    shl rbp, 10
    lea rcx, [rip + @heap_shards]
    add rbp, rcx
    mov rdi, rbp
    call @__fol_rt_heap_lock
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
    call @__fol_rt_heap_unlock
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
    cmp r13, 4194304
    ja .map
    // Take the shortest kept block that is long enough, but not twice so.
    lea rbp, [rip + @heap_shards]
    add rbp, 16384
    mov rdi, rbp
    call @__fol_rt_heap_lock
    xor edx, edx
    lea rcx, [r13 + r13]
    lea rax, [rbp + 32]
    lea r8, [rbp + 160]
.kept:
    mov r9, [rax + 8]
    cmp r9, r13
    jb .unfit
    cmp r9, rcx
    ja .unfit
    mov rdx, rax
    mov rcx, r9
.unfit:
    add rax, 16
    cmp rax, r8
    jb .kept
    xor r14d, r14d
    test rdx, rdx
    jz .looked
    mov r14, [rdx]
    mov r13, [rdx + 8]
    mov qword ptr [rdx + 8], 0
.looked:
    mov rdi, rbp
    call @__fol_rt_heap_unlock
    mov rdx, r14
    mov qword ptr [rsp + 8], 1
    test r14, r14
    jnz .whole
.map:
    mov rdi, r13
    call @__fol_rt_map_pages
    test rax, rax
    jz .exhausted
    mov rdx, rax
    mov qword ptr [rsp + 8], 0
.whole:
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
    call @__fol_rt_attempt_exhausted
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns a block to its shard's free list. One mapped on its own is kept, or
// unmapped if it is long.
.export fn __fol_rt_heap_free(p: ptr) -> void {
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    mov rcx, [$p - 16]
    mov r8, rcx
    shr r8, 56
    cmp r8d, 255
    je .general
    mov rsi, $p
    sub rsi, [$p - 8]
    shr rcx, 48
    and ecx, 255
    shl rcx, 10
    lea r9, [rip + @heap_shards]
    add r9, rcx
    mov rax, [r9 + r8*8 + 32]
    mov [rsi], rax
    mov [r9 + r8*8 + 32], rsi
    ret
.foreign:
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .general
    cmp byte ptr [rax], 0
    jne .alone
.general:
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
    call @__fol_rt_heap_lock
    mov rax, [r13]
    mov [r12], rax
    mov [r13], r12
    mov rdi, rbx
    call @__fol_rt_heap_unlock
    jmp .done
.unmap:
    mov r13, rbx
    shl r13, 16
    shr r13, 16
    cmp r13, 4194304
    ja .give_back
    lea rbx, [rip + @heap_shards]
    add rbx, 16384
    mov rdi, rbx
    call @__fol_rt_heap_lock
    lea rax, [rbx + 32]
    lea rcx, [rbx + 160]
.empty:
    cmp qword ptr [rax + 8], 0
    je .keep
    add rax, 16
    cmp rax, rcx
    jb .empty
    // All places are taken: the block kept there is unmapped.
    mov rdx, [rbx + 8]
    lea rax, [rbx + rdx + 32]
    add rdx, 16
    and rdx, 127
    mov [rbx + 8], rdx
.keep:
    mov rdx, [rax]
    mov r8, [rax + 8]
    mov [rax], r12
    mov [rax + 8], r13
    mov r12, rdx
    mov r13, r8
    mov rdi, rbx
    call @__fol_rt_heap_unlock
    test r13, r13
    jz .done
.give_back:
    mov rdi, r12
    mov rsi, r13
    mov rax, 11
    syscall
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Takes the locks of all shards and of the kept blocks in order.
fn lock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @heap_shards]
    mov r12d, 17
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

fn unlock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @heap_shards]
    mov r12d, 17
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

// Resizes a block, zeroing what it gains if told to. Returns null and keeps the
// block when memory is exhausted.
.export fn __fol_rt_heap_resize(p: ptr, old_size: u64, new_size: u64, align: u64, zero: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov r15, $zero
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
    test r15, r15
    jz .keep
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
    mov rdx, r15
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
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.failed:
    call @__fol_rt_attempt_exhausted
    jmp .done
}
