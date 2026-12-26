.arch x86_64
.abi sysv64

// Reference-counted storage for text payloads.
//
// Payloads live in 1 MiB aligned segments. A two-level map from address to
// segment tells them from literals and foreign memory, and resolves a pointer
// into the middle of a payload to its block.
//
// Segment map values: 0 unmapped, 1 split into 64 KiB slabs, 2 one slab,
// otherwise the base of a single large payload with bit 2 set.
//
// A slab holds blocks of one size after a 64-byte header: +0 reciprocal of the
// block size scaled by 2^40, +8 block size, +16 shard, +24 size class slot.
// A block is a 4-byte reference count, the length of the payload known to be
// valid UTF-8, and the payload at +8. The count is 0 for a free block, whose next
// pointer is at +8, and negative for a pinned one. A large segment holds +0 the
// count, +4 the known length, +8 the mapped length, +64 the payload.

.section .rodata, align=8
empty_text:
    .zero 8
msg_released:
    .ascii "fol runtime fault: string released twice"
    .byte 0

// Sixteen shards of 1152 bytes: +0 lock, +4 live blocks, then per size class
// from +8 a free list, a carve cursor and the end of the slab being carved.
.section .bss, align=64
shards:
    .zero 18432
segment_map:
    .zero 131072
segment_lock:
    .zero 4
large_live:
    .zero 4
small_cursor:
    .zero 8
small_end:
    .zero 8
// The payload and length that were found whole last, until any payload is freed.
whole_text:
    .zero 16
// One once fork takes the locks of this heap.
fork_ready:
    .zero 8

.section .text, align=16

fn fail(msg: ptr) -> void {
    sub rsp, 8
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    call @__fol_rt_die
    add rsp, 8
    ret
}

// Maps zeroed pages; returns null on failure.
fn map_pages(len: u64) -> ptr {
    mov rsi, $len
    xor edi, edi
    mov edx, 3
    mov r10d, 0x4022
    mov r8, -1
    xor r9d, r9d
    mov eax, 9
    syscall
    cmp rax, -4096
    ja .failed
    ret
.failed:
    xor eax, eax
    ret
}

// Maps count aligned segments and records them as kind, or as one large
// payload when kind is 4. Returns null on failure. Needs segment_lock.
fn map_segments(count: u64, kind: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov r12, $count
    mov r13, $kind
    lea rdi, [r12 + 1]
    shl rdi, 20
    call @map_pages
    test rax, rax
    jz .done
    lea rbx, [rax + 1048575]
    and rbx, -1048576
    // Trim the unaligned head and the tail.
    mov rsi, rbx
    sub rsi, rax
    mov rbp, 1048576
    sub rbp, rsi
    test rsi, rsi
    jz .tail
    mov rdi, rax
    mov eax, 11
    syscall
.tail:
    test rbp, rbp
    jz .trimmed
    mov rdi, r12
    shl rdi, 20
    add rdi, rbx
    mov rsi, rbp
    mov eax, 11
    syscall
.trimmed:
    cmp r13, 4
    jne .register
    or r13, rbx
.register:
    mov rbp, rbx
.next:
    mov r14, rbp
    shr r14, 34
    lea rax, [rip + @segment_map]
    lea r14, [rax + r14*8]
    mov rax, [r14]
    test rax, rax
    jnz .leaf
    mov edi, 131072
    call @map_pages
    test rax, rax
    jz .done
    mov [r14], rax
.leaf:
    mov rcx, rbp
    shr rcx, 20
    and ecx, 16383
    mov [rax + rcx*8], r13
    add rbp, 1048576
    dec r12
    jnz .next
    mov rax, rbx
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns the block that holds p in rax, or 0 when p is not a payload. Also
// leaves the slab or large segment in rdx and the segment map value in rcx.
fn locate(p: ptr) -> ptr {
    mov rax, rdi
    shr rax, 34
    cmp rax, 16384
    jae .foreign
    lea rcx, [rip + @segment_map]
    mov rcx, [rcx + rax*8]
    test rcx, rcx
    jz .foreign
    mov rax, rdi
    shr rax, 20
    and eax, 16383
    mov rcx, [rcx + rax*8]
    test rcx, rcx
    jz .foreign
    mov rdx, rdi
    cmp rcx, 2
    ja .large
    je .whole
    and rdx, -65536
    jmp .slab
.whole:
    and rdx, -1048576
.slab:
    mov rax, rdi
    sub rax, rdx
    sub rax, 64
    imul rax, [rdx]
    shr rax, 40
    imul rax, [rdx + 8]
    lea rax, [rdx + rax + 64]
    ret
.large:
    mov rdx, rcx
    and rdx, -1048576
    mov rax, rdx
    ret
.foreign:
    xor eax, eax
    ret
}

// Gives a size class slot of a shard a new slab to carve blocks from. Returns
// null when memory is exhausted.
fn new_slab(slot: ptr, shard: ptr, block: u64, class: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $slot
    mov rbp, $shard
    mov r12, $block
    mov r13, $class
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_lock
    cmp r13, 28
    ja .whole
    mov r13d, 65536
    mov r14, [rip + @small_cursor]
    cmp r14, [rip + @small_end]
    jne .take
    mov edi, 1
    mov esi, 1
    call @map_segments
    mov r14, rax
    test rax, rax
    jz .ready
    add rax, 1048576
    mov [rip + @small_end], rax
.take:
    lea rax, [r14 + 65536]
    mov [rip + @small_cursor], rax
    jmp .ready
.whole:
    mov edi, 1
    mov esi, 2
    call @map_segments
    mov r14, rax
    mov r13d, 1048576
.ready:
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_unlock
    test r14, r14
    jz .done
    mov rax, 0x10000000000
    lea rax, [rax + r12 - 1]
    xor edx, edx
    div r12
    mov [r14], rax
    mov [r14 + 8], r12
    mov [r14 + 16], rbp
    mov [r14 + 24], rbx
    lea rax, [r14 + 64]
    mov [rbx + 8], rax
    add r14, r13
    mov [rbx + 16], r14
.done:
    mov rax, r14
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Allocates len bytes for a text payload with one reference.
.export fn __fol_rt_str_alloc(len: u64) -> ptr {
    // Without other threads a small block comes from the first shard.
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    lea rcx, [$len - 1]
    cmp rcx, 120
    jae .general
    cmp qword ptr [rip + @fork_ready], 0
    je .general
    lea rcx, [$len + 23]
    shr rcx, 4
    lea rdx, [rcx + rcx*2]
    lea r8, [rip + @shards]
    lea r9, [r8 + rdx*8 + 8]
    mov rax, [r9]
    test rax, rax
    jz .fresh
    mov rcx, [rax + 8]
    mov [r9], rcx
.ready:
    mov qword ptr [rax], 1
    inc dword ptr [r8 + 4]
    add rax, 8
    ret
.fresh:
    mov rax, [r9 + 8]
    shl rcx, 4
    add rcx, rax
    cmp rcx, [r9 + 16]
    ja .general
    mov [r9 + 8], rcx
    jmp .ready
.foreign:
    mov rax, [rip + @__fol_rt_alone_at]
    test rax, rax
    jz .general
    cmp byte ptr [rax], 0
    jne .alone
.general:
    push rbx; push rbp; push r12; push r13; push r14
    test $len, $len
    jz .empty
    js .overflow
    lea rbx, [$len + 8]
    cmp qword ptr [rip + @fork_ready], 0
    je .hook
.hooked:
    cmp rbx, 65536
    ja .large
    cmp rbx, 128
    ja .geometric
    lea r12, [rbx + 15]
    shr r12, 4
    mov r13, r12
    shl r13, 4
    jmp .classed
.geometric:
    lea rax, [rbx - 1]
    bsr r8, rax
    lea rcx, [r8 - 2]
    shr rax, cl
    lea r12, [r8*4 - 23]
    add r12, rax
    lea r13, [rax + 1]
    shl r13, cl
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
    imul rax, rax, 1152
    lea rbp, [rip + @shards]
    add rbp, rax
    mov rdi, rbp
    call @__fol_rt_heap_lock
    lea rax, [r12 + r12*2]
    lea r14, [rbp + rax*8 + 8]
    mov rbx, [r14]
    test rbx, rbx
    jz .carve
    mov rax, [rbx + 8]
    mov [r14], rax
    jmp .taken
.carve:
    mov rbx, [r14 + 8]
    lea rax, [rbx + r13]
    cmp rax, [r14 + 16]
    jbe .advance
    mov rdi, r14
    mov rsi, rbp
    mov rdx, r13
    mov rcx, r12
    call @new_slab
    test rax, rax
    jnz .carve
    mov rdi, rbp
    call @__fol_rt_heap_unlock
    lea rdi, [r13 - 8]
    jmp .exhausted
.advance:
    mov [r14 + 8], rax
.taken:
    mov qword ptr [rbx], 1
    inc dword ptr [rbp + 4]
    mov rdi, rbp
    call @__fol_rt_heap_unlock
    lea rax, [rbx + 8]
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.large:
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_lock
    lea r12, [rbx + 1048631]
    shr r12, 20
    mov rdi, r12
    mov esi, 4
    call @map_segments
    test rax, rax
    jz .unmapped
    mov rbx, rax
    mov qword ptr [rbx], 1
    shl r12, 20
    mov [rbx + 8], r12
    inc dword ptr [rip + @large_live]
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_unlock
    lea rax, [rbx + 64]
    jmp .done
.unmapped:
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_unlock
    lea rdi, [rbx - 8]
.exhausted:
    call @__fol_rt_out_of_memory
    xor eax, eax
    jmp .done
.hook:
    mov edi, 1
    lea rsi, [rip + @lock_all]
    lea rdx, [rip + @unlock_all]
    xor ecx, ecx
    call @__fol_rt_fork_hook
    mov qword ptr [rip + @fork_ready], 1
    jmp .hooked
.empty:
    lea rax, [rip + @empty_text]
    jmp .done
.overflow:
    call @__fol_rt_fault_strlen
    jmp .done
}

// Adds a reference to the payload that holds p. Literals, foreign memory and
// pinned payloads are left alone.
.export fn fol_rt_str_retain(p: ptr) -> void {
    sub rsp, 8
    call @locate
    add rsp, 8
    test rax, rax
    jz .done
    mov ecx, [rax]
    test ecx, ecx
    js .done
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    inc ecx
    mov [rax], ecx
    ret
.foreign:
    mov rdx, [rip + @__fol_rt_alone_at]
    test rdx, rdx
    jz .shared
    cmp byte ptr [rdx], 0
    jne .alone
.shared:
    lock inc dword ptr [rax]
.done:
    ret
}

// Returns how many bytes of p[0..len] come before the first malformed UTF-8, and
// notes in the block of a payload how much of it was found whole.
.export fn __fol_rt_str_whole(p: ptr, len: u64) -> u64 {
    cmp $len, 128
    jb .short
    cmp $p, [rip + @whole_text]
    jne .look
    cmp $len, [rip + @whole_text + 8]
    jne .look
    mov rax, $len
    ret
.look:
    push rbx
    push r12
    push rdi
    mov r12, $len
    call @locate
    mov rbx, rax
    test rax, rax
    jz .scan
    add rax, 8
    add rdx, 64
    cmp rcx, 2
    cmova rax, rdx
    cmp rax, rdi
    jne .unknown
    mov ecx, [rbx + 4]
    cmp rcx, r12
    je .known
    mov rax, r12
    shr rax, 32
    jz .scan
.unknown:
    xor ebx, ebx
.scan:
    mov rsi, r12
    call @__fol_rt_utf8_prefix
    cmp rax, r12
    jne .done
    test rbx, rbx
    jz .done
    mov [rbx + 4], eax
.known:
    mov rax, r12
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .done
    mov rdi, [rsp]
    mov [rip + @whole_text], rdi
    mov [rip + @whole_text + 8], r12
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.short:
    jmp @__fol_rt_utf8_prefix
}

// Joins two texts and takes over the reference to the first one, whose block is
// used again when nothing else refers to it and the second one fits behind it.
.export fn fol_rt_str_append(a: ptr, a_len: u64, b: ptr, b_len: u64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    test rdi, rdi
    jz .unusual
    test rdx, rdx
    jz .unusual
    mov rax, rsi
    or rax, rcx
    js .unusual
    test rsi, rsi
    jz .unusual
    call @locate
    test rax, rax
    jz .exact
    cmp dword ptr [rax], 1
    jne .exact
    mov r8, [rdx + 8]
    cmp rcx, 2
    ja .large
    add rax, 8
    sub r8, 8
    jmp .sized
.large:
    lea rax, [rdx + 64]
    sub r8, 64
.sized:
    cmp rax, rbx
    jne .exact
    lea rsi, [r12 + r14]
    cmp rsi, r8
    ja .grow
    mov [r15], rbx
    mov [r15 + 8], rsi
    lea rdi, [rbx + r12]
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
    jmp .done
.grow:
    // Leave room for the texts that follow.
    mov rdi, rsi
    shr rdi, 1
    add rdi, rsi
    jmp .join
.exact:
    lea rsi, [r12 + r14]
    mov rdi, rsi
.join:
    mov [r15 + 8], rsi
    call @__fol_rt_str_alloc
    mov [r15], rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    mov rdi, [r15]
    add rdi, r12
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
.release:
    mov rdi, rbx
    call @fol_rt_str_release
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.unusual:
    call @fol_rt_str_concat
    jmp .release
}

// Keeps the payload that holds p for the rest of the process.
.export fn fol_rt_str_pin(p: ptr) -> void {
    sub rsp, 8
    call @locate
    test rax, rax
    jz .done
    mov dword ptr [rax], 0x80000000
.done:
    add rsp, 8
    ret
}

// Drops a reference to the payload that holds p and frees it with the last one.
.export fn fol_rt_str_release(p: ptr) -> void {
    sub rsp, 8
    call @locate
    add rsp, 8
    test rax, rax
    jz .done
    mov esi, [rax]
    test esi, esi
    js .done
    jz .twice
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    dec esi
    jz .last
    mov [rax], esi
.done:
    ret
.last:
    // Without other threads the block goes back without a lock.
    mov qword ptr [rip + @whole_text], 0
    cmp rcx, 2
    ja .free
    mov [rax], esi
    mov rcx, [rdx + 24]
    mov r8, [rcx]
    mov [rax + 8], r8
    mov [rcx], rax
    mov rdi, [rdx + 16]
    dec dword ptr [rdi + 4]
    ret
.foreign:
    mov rdi, [rip + @__fol_rt_alone_at]
    test rdi, rdi
    jz .shared
    cmp byte ptr [rdi], 0
    jne .alone
.shared:
    cmp esi, 1
    je .free
    mov esi, -1
    lock xadd [rax], esi
    cmp esi, 1
    jne .done
.free:
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rax
    mov r12, rdx
    cmp qword ptr [rip + @whole_text], 0
    je .forgotten
    mov qword ptr [rip + @whole_text], 0
.forgotten:
    cmp rcx, 2
    ja .large
    mov dword ptr [rbx], 0
    mov rdi, [r12 + 16]
    call @__fol_rt_heap_lock
    mov rcx, [r12 + 24]
    mov rax, [rcx]
    mov [rbx + 8], rax
    mov [rcx], rbx
    mov rdi, [r12 + 16]
    dec dword ptr [rdi + 4]
    call @__fol_rt_heap_unlock
    jmp .freed
.large:
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_lock
    mov rsi, [r12 + 8]
    lea rdx, [r12 + rsi]
.forget:
    mov rax, rbx
    shr rax, 34
    lea rcx, [rip + @segment_map]
    mov rcx, [rcx + rax*8]
    mov rax, rbx
    shr rax, 20
    and eax, 16383
    mov qword ptr [rcx + rax*8], 0
    add rbx, 1048576
    cmp rbx, rdx
    jb .forget
    mov rdi, r12
    mov eax, 11
    syscall
    dec dword ptr [rip + @large_live]
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_heap_unlock
.freed:
    add rsp, 8
    pop r12
    pop rbx
    ret
.twice:
    lea rdi, [rip + @msg_released]
    jmp @fail
}

// Counts the payloads that have not been freed.
.export fn __fol_rt_str_live() -> u64 {
    mov eax, [rip + @large_live]
    lea rcx, [rip + @shards]
    mov edx, 16
.next:
    add eax, [rcx + 4]
    add rcx, 1152
    dec edx
    jnz .next
    ret
}

// Takes every lock of the string heap, for a caller about to fork.
fn lock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @shards]
    mov r12d, 16
.next:
    mov rdi, rbx
    call @__fol_rt_lock
    add rbx, 1152
    dec r12d
    jnz .next
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_lock
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Releases what lock_all took.
fn unlock_all() -> void {
    push rbx
    push r12
    sub rsp, 8
    lea rbx, [rip + @shards]
    mov r12d, 16
.next:
    mov rdi, rbx
    call @__fol_rt_unlock
    add rbx, 1152
    dec r12d
    jnz .next
    lea rdi, [rip + @segment_lock]
    call @__fol_rt_unlock
    add rsp, 8
    pop r12
    pop rbx
    ret
}
