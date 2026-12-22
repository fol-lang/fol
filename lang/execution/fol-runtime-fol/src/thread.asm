.arch x86_64
.abi sysv64

// Per-thread runtime state, found by thread pointer without a lock.
//
// Record: +0 next in bucket, +8 thread pointer or zero when free, +16 thread
//   id, +24 serial number, +32 innermost attempt frame, +40 lent closures,
//   +64 running callbacks, +88 time of the last identity check, +96 process id.
// A list is +0 data, +8 length, +16 capacity. Records are never unlinked.

.section .bss, align=8
buckets:
    .zero 512
record_count:
    .zero 8
last_serial:
    .zero 8

.section .text, align=16

// Returns the calling thread's record, or null when it has none. A record left
// by an ended thread with the same thread pointer is emptied first.
.export fn __fol_rt_thread_find() -> ptr {
    push rbx
    xor eax, eax
    cmp qword ptr [rip + @record_count], 0
    je .done
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    call @__fol_thread_bucket
    mov rbx, [rax]
.scan:
    test rbx, rbx
    jz .found
    cmp [rbx + 8], rcx
    je .check
    mov rbx, [rbx]
    jmp .scan
.check:
    // The thread id is compared again 4096 clock ticks after the last lookup.
    rdtsc
    shl rdx, 32
    or rax, rdx
    mov rcx, rax
    sub rcx, [rbx + 88]
    mov [rbx + 88], rax
    cmp rcx, 4096
    jb .found
    mov eax, 186
    syscall
    cmp rax, [rbx + 16]
    je .found
    mov rdi, rbx
    mov rsi, rax
    call @__fol_thread_adopt
.found:
    mov rax, rbx
.done:
    pop rbx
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

// Gives a record to thread id tid. The main thread of a forked child keeps its
// state; any other thread starts empty with a new serial number.
fn __fol_thread_adopt(record: ptr, tid: u64) -> void {
    mov r8, $record
    mov r9, $tid
    mov eax, 39
    syscall
    mov [r8 + 16], r9
    mov rcx, [r8 + 96]
    mov [r8 + 96], rax
    cmp rcx, rax
    je .empty
    cmp rax, r9
    jne .empty
    test rcx, rcx
    jnz .done
.empty:
    mov eax, 1
    lock xadd [rip + @last_serial], rax
    inc rax
    mov [r8 + 24], rax
    mov qword ptr [r8 + 32], 0
    mov qword ptr [r8 + 48], 0
    mov qword ptr [r8 + 72], 0
.done:
    ret
}

// Returns the calling thread's record, creating it on first use.
.export fn __fol_rt_thread() -> ptr {
    push rbx
    push r12
    push r13
    call @__fol_rt_thread_find
    test rax, rax
    jnz .done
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
    je .claimed
    mov rbx, [rbx]
    jmp .reuse
.create:
    mov edi, 104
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
.claimed:
    mov qword ptr [rbx + 96], 0
    mov eax, 186
    syscall
    mov rdi, rbx
    mov rsi, rax
    call @__fol_thread_adopt
    mov rax, rbx
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

// Releases the calling thread's record at the end of the thread.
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
    xor eax, eax
    mov [rbx + 32], rax
    mov [rbx + 40], rax
    mov [rbx + 48], rax
    mov [rbx + 56], rax
    mov [rbx + 64], rax
    mov [rbx + 72], rax
    mov [rbx + 80], rax
    mov [rbx + 8], rax
.done:
    pop rbx
    ret
}

// Extends a record's list by one element of size bytes and returns its address.
.export fn __fol_rt_thread_slot(list: ptr, size: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $list
    mov r12, $size
    mov rax, [rbx + 16]
    cmp [rbx + 8], rax
    jb .has_room
    lea rdx, [rax + rax + 8]
    mov [rbx + 16], rdx
    mov rdi, [rbx]
    mov rsi, rax
    imul rsi, r12
    imul rdx, r12
    mov ecx, 8
    call @__fol_rt_own_realloc
    mov [rbx], rax
.has_room:
    mov rax, [rbx + 8]
    inc qword ptr [rbx + 8]
    imul rax, r12
    add rax, [rbx]
    add rsp, 8
    pop r12
    pop rbx
    ret
}