.arch x86_64
.abi sysv64

// The block heap of the runtime.

// Sixteen shared shards of 1024 bytes each: +0 lock, +8 bump cursor,
// +16 bump end, +32 one free list head per size class. Behind them the blocks
// mapped on their own that are kept for later: +0 lock, +8 the place to use
// next, +32 the start and length of eight blocks.
//
// The shards from 32 on belong to one thread each, which uses them without a
// lock: +0 thread pointer of the owner, or 0, +24 the blocks that other threads
// gave back. Such a block holds +0 its size class and +8 the next one.
.section .bss, align=64
heap_shards:
    .zero 98304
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

// Finds the shard that the calling thread may own. Returns 1 if it does, after
// claiming a free one if told to, and stores the shard and its number.
fn own_shard(claim: u64, out: ptr) -> u64 {
    // mov r8, fs:[0]
    .byte 0x64, 0x4c, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    mov rax, r8
    shr rax, 12
    mov rcx, 0x9e3779b97f4a7c15
    imul rax, rcx
    shr rax, 58
    add rax, 32
    mov [$out + 8], rax
    shl rax, 10
    lea r9, [rip + @heap_shards]
    add r9, rax
    mov [$out], r9
    mov rax, [r9]
    cmp rax, r8
    je .owned
    test rax, rax
    jnz .refused
    test $claim, $claim
    jz .refused
    lock cmpxchg [r9], r8
    je .owned
.refused:
    xor eax, eax
    ret
.owned:
    mov eax, 1
    ret
}

// Leaves the shard of a thread that ends to threads that start later.
.export fn __fol_rt_heap_leave() -> void {
    sub rsp, 24
    xor edi, edi
    mov rsi, rsp
    call @own_shard
    test rax, rax
    jz .done
    mov rcx, [rsp]
    xor eax, eax
    xchg [rcx], rax
.done:
    add rsp, 24
    ret
}

// Empties the shards of the threads that a forked child does not have, for
// they may have been changing during the fork.
fn forget_owners() -> void {
    push rbx
    push r12
    sub rsp, 24
    xor edi, edi
    mov rsi, rsp
    call @own_shard
    lea rbx, [rip + @heap_shards]
    add rbx, 32768
    mov r12d, 64
.next:
    cmp rbx, [rsp]
    jne .empty
    test rax, rax
    jnz .skip
.empty:
    cmp qword ptr [rbx], 0
    je .skip
    mov rdi, rbx
    mov esi, 1024
    mov [rsp + 16], rax
    call @__fol_rt_zero
    mov rax, [rsp + 16]
.skip:
    add rbx, 1024
    dec r12d
    jnz .next
    add rsp, 24
    pop r12
    pop rbx
    ret
}

// Allocates a block, returning null when memory is exhausted. The 16 bytes
// before the payload hold the block length with its shard in bits 48..56 and
// its size class in bits 56..64, then the payload's offset in the block.
// Class 255 marks a block mapped on its own.
.export fn __fol_rt_heap_alloc(size: u64, align: u64, zero: u64) -> ptr {
    // A small block comes from the first shard while there is one thread, and
    // from the shard of its own that a thread has otherwise.
    lea r9, [rip + @heap_shards]
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    xor eax, eax
.small:
    cmp $size, 1008
    ja .general
    cmp $align, 16
    ja .general
    lea r8, [$size + 31]
    shr r8, 4
    mov r10, r8
    shl r10, 4
    mov rcx, r8
    shl rcx, 56
    or rcx, r10
    or rcx, rax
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
    cmp qword ptr [r9 + 24], 0
    jne .general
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
    jz .crowd
    cmp byte ptr [rax], 0
    jne .alone
.crowd:
    // mov r8, fs:[0]
    .byte 0x64, 0x4c, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    mov rax, r8
    shr rax, 12
    mov rcx, 0x9e3779b97f4a7c15
    imul rax, rcx
    shr rax, 58
    add rax, 32
    mov rcx, rax
    shl rcx, 10
    add r9, rcx
    shl rax, 48
    cmp [r9], r8
    je .small
.general:
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rbx, $size
    mov r12, $align
    mov [rsp], $zero
    cmp qword ptr [rip + @fork_ready], 0
    jne .guarded
    xor edi, edi
    lea rsi, [rip + @lock_all]
    lea rdx, [rip + @unlock_all]
    lea rcx, [rip + @forget_owners]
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
    // The first shard serves a lone thread. Others use their own, or lock a
    // shared one if another thread has it. The stack notes a lock at +24.
    mov qword ptr [rsp + 24], 0
    xor r15d, r15d
    lea rbp, [rip + @heap_shards]
    cmp qword ptr [rip + @__fol_rt_alone], 0
    jne .picked
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .crowded
    cmp byte ptr [rax], 0
    jne .picked
.crowded:
    mov edi, 1
    lea rsi, [rsp + 8]
    call @own_shard
    mov rbp, [rsp + 8]
    mov r15, [rsp + 16]
    test rax, rax
    jnz .picked
    sub r15, 32
    shr r15, 2
    mov rbp, r15
    shl rbp, 10
    lea rcx, [rip + @heap_shards]
    add rbp, rcx
    mov qword ptr [rsp + 24], 1
    mov rdi, rbp
    call @__fol_rt_heap_lock
.picked:
    mov rdx, [rbp + r14*8 + 32]
    test rdx, rdx
    jnz .recycled
    cmp qword ptr [rbp + 24], 0
    je .bump
    // Sort the blocks that other threads gave back into the free lists.
    xor eax, eax
    xchg [rbp + 24], rax
.sort:
    test rax, rax
    jz .picked
    mov rdx, [rax + 8]
    mov rcx, [rax]
    mov r8, [rbp + rcx*8 + 32]
    mov [rax], r8
    mov [rbp + rcx*8 + 32], rax
    mov rax, rdx
    jmp .sort
.recycled:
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
    cmp qword ptr [rsp + 24], 0
    je .unlocked
    mov [rsp + 16], rdx
    mov rdi, rbp
    call @__fol_rt_heap_unlock
    mov rdx, [rsp + 16]
.unlocked:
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
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns a block to the free list of its shard, or to the thread that owns
// the shard. One mapped on its own is kept, or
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
.push:
    mov rax, [r9 + r8*8 + 32]
    mov [rsi], rax
    mov [r9 + r8*8 + 32], rsi
    ret
.foreign:
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .crowd
    cmp byte ptr [rax], 0
    jne .alone
.crowd:
    mov rax, [$p - 16]
    mov r8, rax
    shr r8, 56
    cmp r8d, 255
    je .general
    shr rax, 48
    and eax, 255
    cmp eax, 32
    jb .general
    mov rsi, $p
    sub rsi, [$p - 8]
    shl rax, 10
    lea r9, [rip + @heap_shards]
    add r9, rax
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [r9], rcx
    je .push
    mov [rsi], r8
    mov rax, [r9 + 24]
.give:
    mov [rsi + 8], rax
    lock cmpxchg [r9 + 24], rsi
    jne .give
    ret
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
