.arch x86_64
.abi sysv64

// Shared 64-bit cells. A handle has the number of its slot, from 1, in the low 32
// bits and above them how often the slot was given back before, so the handle of
// a freed cell stays unknown when the slot serves another one.
// Slot: +0 value, +8 its handle or zero while free, +16 the handle it gets next,
//   +24 next free slot, +32 count of wakes, +36 count of waiters.
// Block n of the directory holds 1024 << n slots and is made when its first slot
// is.

.section .rodata, align=8
msg_cells:
    .ascii "fol runtime fault: too many shared cells\0"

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

// Block of a slot: rax is its directory place, rdx the slot's byte offset and
// rcx the block's number.
fn cell_place(slot: u64) -> ptr {
    lea rdx, [rdi + 1023]
    bsr rcx, rdx
    btr rdx, rcx
    lea rdx, [rdx + rdx*4]
    shl rdx, 3
    sub ecx, 10
    lea rax, [rip + @cell_blocks]
    lea rax, [rax + rcx*8]
    ret
}

// Address of a live cell, or null for an unknown or freed handle.
fn cell_find(handle: i64) -> ptr {
    mov r9, rdi
    mov edi, edi
    test rdi, rdi
    jz .unknown
    cmp rdi, [rip + @cell_next]
    jae .unknown
    sub rsp, 8
    call @cell_place
    add rsp, 8
    mov rax, [rax]
    test rax, rax
    jz .unknown
    add rax, rdx
    cmp [rax + 8], r9
    je .done
.unknown:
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
    mov rdi, [rip + @cell_free]
    test rdi, rdi
    jz .fresh
    call @cell_place
    mov rax, [rax]
    add rax, rdx
    mov rcx, [rax + 24]
    mov [rip + @cell_free], rcx
    mov rbx, [rax + 16]
    jmp .store
.fresh:
    mov rbx, [rip + @cell_next]
    mov ecx, 0xffffffff
    cmp rbx, rcx
    ja .exhausted
    lea rcx, [rbx + 1]
    mov [rip + @cell_next], rcx
    mov rdi, rbx
    call @cell_place
    mov r13, rax
    mov r14, rdx
    mov rax, [r13]
    test rax, rax
    jnz .place
    mov edi, 40960
    shl rdi, cl
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_need
    mov [r13], rax
.place:
    add rax, r14
.store:
    mov [rax], r12
    mov rcx, rbx
    xchg [rax + 8], rcx
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
    mov rax, rbx
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
.exhausted:
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
    lea rdi, [rip + @msg_cells]
    call @__fol_rt_fault
    xor eax, eax
    jmp .done
}

// Gives a cell back and wakes its waiters: 0, or -1 for an unknown handle. A slot
// whose count is used up serves no other cell.
.export fn fol_rt_atomic_free(handle: i64) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, -1
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_lock
    mov rdi, rbx
    call @cell_find
    test rax, rax
    jz .unlock
    mov r13, rax
    xor r12d, r12d
    xor ecx, ecx
    xchg [r13 + 8], rcx
    mov rcx, 0x100000000
    add rcx, rbx
    js .wake
    mov [r13 + 16], rcx
    mov rcx, [rip + @cell_free]
    mov [r13 + 24], rcx
    mov ecx, ebx
    mov [rip + @cell_free], rcx
.wake:
    mov rdi, r13
    mov esi, 0x7fffffff
    call @cell_wake
.unlock:
    lea rdi, [rip + @cell_lock]
    call @__fol_rt_unlock
    mov rax, r12
    pop r13; pop r12; pop rbx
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

// Sleeps while a cell holds the expected value, until a wake or for no reason:
// 0, or -1 once the handle is unknown.
.export fn fol_rt_atomic_wait(handle: i64, expected: i64) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    call @cell_find
    test rax, rax
    jz .unknown
    mov r13, rax
    lock inc dword ptr [r13 + 36]
    mov esi, [r13 + 32]
    cmp [r13 + 8], rbx
    jne .leave
    cmp [r13], r12
    jne .leave
    lea rdi, [r13 + 32]
    call @__fol_rt_futex_wait
.leave:
    lock dec dword ptr [r13 + 36]
    xor eax, eax
    cmp [r13 + 8], rbx
    je .done
.unknown:
    mov rax, -1
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Wakes up to count waiters of a cell whose value was changed before: 0, or -1
// for an unknown handle.
.export fn fol_rt_atomic_wake(handle: i64, count: i64) -> i64 {
    sub rsp, 8
    call @cell_find
    mov rdi, rax
    mov rax, -1
    test rdi, rdi
    jz .done
    call @cell_wake
    xor eax, eax
.done:
    add rsp, 8
    ret
}

fn cell_wake(cell: ptr, count: i64) -> void {
    cmp dword ptr [rdi + 36], 0
    je .done
    test rsi, rsi
    jle .done
    lock inc dword ptr [rdi + 32]
    mov eax, 0x7fffffff
    cmp rsi, rax
    cmova rsi, rax
    add rdi, 32
    jmp @__fol_rt_futex_wake
.done:
    ret
}

// Cells that let one caller do something once hold 0 before, 1 while it is done
// and 2 afterwards. While it is done inside an attempt, a cleanup record of 48
// bytes with the handle at +40 is linked there, as `cleanup` describes.

// Takes the turn to do it: 1 when the caller has to, 0 when it is done, or -1 for
// an unknown handle. Waits for a caller that has the turn.
.export fn fol_rt_once_begin(handle: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
.again:
    mov rdi, rbx
    call @cell_find
    test rax, rax
    jz .unknown
    mov rcx, rax
    xor eax, eax
    mov edx, 1
    lock cmpxchg [rcx], rdx
    je .taken
    cmp rax, 2
    je .complete
    mov rdi, rbx
    mov rsi, rax
    call @fol_rt_atomic_wait
    jmp .again
.taken:
    call @__fol_rt_attempt_inside
    mov r12, rax
    test rax, rax
    jz .turn
    mov edi, 48
    mov esi, 8
    call @__fol_rt_own_alloc
    lea rcx, [rip + @once_abandon]
    mov [rax + 8], rcx
    mov [rax + 16], r12
    mov [rax + 40], rbx
    mov rcx, [r12 + 40]
    mov [rax], rcx
    mov [r12 + 40], rax
.turn:
    mov eax, 1
    jmp .done
.complete:
    xor eax, eax
    jmp .done
.unknown:
    mov rax, -1
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Ends the turn of the caller: 0, or -1 for an unknown handle.
.export fn fol_rt_once_end(handle: i64) -> i64 {
    push rbx
    mov rbx, rdi
    call @__fol_rt_attempt_inside
    test rax, rax
    jz .settle
    mov rdi, [rax + 40]
    mov rcx, [rdi]
    mov [rax + 40], rcx
    call @__fol_rt_heap_free
.settle:
    mov rdi, rbx
    mov esi, 2
    pop rbx
    jmp @once_settle
}

// Gives back a turn that ended by a fault.
fn once_abandon(record: ptr) -> void {
    push rbx
    mov rbx, [rdi + 40]
    call @__fol_rt_heap_free
    mov rdi, rbx
    xor esi, esi
    pop rbx
    jmp @once_settle
}

// Stores a state and wakes those who wait for it.
fn once_settle(handle: i64, state: i64) -> i64 {
    push rbx
    mov rbx, rdi
    call @fol_rt_atomic_store
    mov rdi, rbx
    mov esi, 0x7fffffff
    call @fol_rt_atomic_wake
    pop rbx
    ret
}
