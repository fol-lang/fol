.arch x86_64
.abi sysv64

// Shared mutexes, thread identities and yielding.
//
// Mutex: +0 references, +8 lock word, +16 size, +24 align, +32 drop routine
// or null, +40 value address. The value follows in the same block.

.section .rodata, align=8
msg_null_mutex:
    .ascii "fol runtime fault: null mutex handle\0"
msg_mutex_size:
    .ascii "fol runtime fault: mutex element size mismatch\0"
msg_null_initial:
    .ascii "fol runtime fault: null initial value pointer in mutex_new\0"
msg_null_value:
    .ascii "fol runtime fault: null value pointer in mutex_replace\0"
msg_failed:
    .ascii "fol runtime fault: allocation failed\0"
msg_no_slot:
    .ascii "fol runtime fault: no thread-local slot available\0"

// The key plus one once created, its creation lock and the next identity.
.section .data, align=8
identity_key:
    .quad 0
identity_lock:
    .quad 0
next_identity:
    .quad 1

.section .text, align=16

// Allocates a block or faults.
.export fn __fol_rt_heap_need(size: u64, align: u64, zero: u64) -> ptr {
    sub rsp, 8
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .failed
    add rsp, 8
    ret
.failed:
    lea rdi, [rip + @msg_failed]
    call @__fol_rt_fault
    add rsp, 8
    ret
}

// Sleeps while a futex word holds the expected value.
.export fn __fol_rt_futex_wait(word: ptr, expected: u32) -> void {
    mov edx, $expected
    mov esi, 128
    xor r10d, r10d
    mov eax, 202
    syscall
    ret
}

// Wakes up to count sleepers of a futex word.
.export fn __fol_rt_futex_wake(word: ptr, count: u32) -> void {
    mov edx, $count
    mov esi, 129
    mov eax, 202
    syscall
    ret
}

.export fn fol_rt_mutex_new(elem_size: u64, elem_align: u64, init_val: ptr, drop_fn: ptr) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $elem_size
    mov r13, $init_val
    mov r14, $drop_fn
    call @__fol_tab_item_layout
    mov r12, rax
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    mov eax, 1
    test rdx, rdx
    cmovz rdx, rax
    lea rcx, [rip + @msg_null_initial]
    call @__fol_tab_check_item
    // The value starts at the first aligned offset past the header.
    lea rbp, [r12 + 47]
    mov rax, r12
    neg rax
    and rbp, rax
    lea rdi, [rbx + rbp]
    mov rsi, r12
    xor edx, edx
    test r13, r13
    setz dl
    call @__fol_rt_heap_need
    mov qword ptr [rax], 1
    mov qword ptr [rax + 8], 0
    mov [rax + 16], rbx
    mov [rax + 24], r12
    mov [rax + 32], r14
    add rbp, rax
    test rbx, rbx
    cmovz rbp, r12
    mov [rax + 40], rbp
    test r13, r13
    jz .done
    test rbx, rbx
    jz .done
    mov r14, rax
    mov rdi, rbp
    mov rsi, r13
    mov rdx, rbx
    call @__fol_rt_move
    mov rax, r14
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_mutex_clone(handle: ptr) -> ptr {
    mov rax, $handle
    test rax, rax
    jz .done
    lock inc qword ptr [rax]
.done:
    ret
}

// Gives up one reference; the last one drops the value and frees the block.
.export fn fol_rt_mutex_drop(handle: ptr) -> void {
    test $handle, $handle
    jz .kept
    lock dec qword ptr [$handle]
    jnz .kept
    push rbx
    mov rbx, $handle
    mov rax, [rbx + 32]
    test rax, rax
    jz .release
    cmp qword ptr [rbx + 16], 0
    je .release
    mov rdi, [rbx + 40]
    call rax
.release:
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
.kept:
    ret
}

.export fn fol_rt_mutex_lock(handle: ptr) -> ptr {
    push rbx
    mov rbx, $handle
    test rbx, rbx
    jz .null
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    mov rax, [rbx + 40]
    pop rbx
    ret
.null:
    lea rdi, [rip + @msg_null_mutex]
    call @__fol_rt_fault
    pop rbx
    ret
}

.export fn fol_rt_mutex_unlock(handle: ptr) -> void {
    test $handle, $handle
    jz .done
    add rdi, 8
    jmp @__fol_rt_unlock
.done:
    ret
}

// Snapshots val, then drops and overwrites the value under the lock.
.export fn fol_rt_mutex_replace(handle: ptr, val: ptr, elem_size: u64) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 136
    mov rbx, $handle
    mov r12, $val
    mov r13, $elem_size
    test rbx, rbx
    jz .null
    cmp r13, [rbx + 16]
    jne .mismatch
    mov rdi, r13
    mov rsi, [rbx + 24]
    mov rdx, r12
    lea rcx, [rip + @msg_null_value]
    call @__fol_tab_check_item
    // Small snapshots live in the frame.
    mov r14, rsp
    cmp r13, 128
    jbe .snapshot
    mov rdi, r13
    mov esi, 16
    xor edx, edx
    call @__fol_rt_heap_need
    mov r14, rax
.snapshot:
    mov rdi, r14
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    test r13, r13
    jz .unlock
    mov rax, [rbx + 32]
    test rax, rax
    jz .store
    mov rdi, [rbx + 40]
    call rax
.store:
    mov rdi, [rbx + 40]
    mov rsi, r14
    mov rdx, r13
    call @__fol_rt_move
.unlock:
    lea rdi, [rbx + 8]
    call @__fol_rt_unlock
    cmp r13, 128
    jbe .done
    mov rdi, r14
    call @__fol_rt_heap_free
.done:
    add rsp, 136
    pop r14; pop r13; pop r12; pop rbx
    ret
.null:
    lea rdi, [rip + @msg_null_mutex]
    jmp .fault
.mismatch:
    lea rdi, [rip + @msg_mutex_size]
.fault:
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_yield() -> void {
    mov eax, 24
    syscall
    ret
}

.export fn fol_rt_thread_yield() -> i64 {
    mov eax, 24
    syscall
    xor eax, eax
    ret
}

// Returns the calling thread's identity, numbered from one in first-call order.
.export fn fol_rt_thread_id() -> i64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, [rip + @identity_key]
    test rbx, rbx
    jz .create
.keyed:
    lea rdi, [rbx - 1]
    call @pthread_getspecific
    test rax, rax
    jnz .done
    mov r12d, 1
    lock xadd [rip + @next_identity], r12
    lea rdi, [rbx - 1]
    mov rsi, r12
    call @pthread_setspecific
    test eax, eax
    jnz .no_slot
    mov rax, r12
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.create:
    lea rdi, [rip + @identity_lock]
    call @__fol_rt_lock
    mov rbx, [rip + @identity_key]
    test rbx, rbx
    jnz .created
    mov rdi, rsp
    xor esi, esi
    call @pthread_key_create
    test eax, eax
    jnz .created
    mov ebx, dword ptr [rsp]
    inc rbx
    mov [rip + @identity_key], rbx
.created:
    lea rdi, [rip + @identity_lock]
    call @__fol_rt_unlock
    test rbx, rbx
    jnz .keyed
.no_slot:
    lea rdi, [rip + @msg_no_slot]
    call @__fol_rt_fault
    jmp .done
}
