.arch x86_64
.abi sysv64

// Keeps the runtime's locks consistent across fork. A forking thread takes
// every guarded lock by ascending rank, then the heap's, and both processes
// release them.
//
// Guard: +0 lock word or null, +8 address of the thread pointer of the lock's
// owner while it runs foreign code, or null.

.section .rodata, align=8
msg_handlers:
    .ascii "fol runtime fault: fork handlers could not be registered\0"

.section .bss, align=8
guards:
    .zero 128
guard_count:
    .zero 8
// Registration of the handlers: 0 not started, 1 running, 2 done.
registration:
    .zero 8

.section .text, align=16

// Registers the handlers once and returns when they are in place.
.export fn __fol_rt_fork_register() -> void {
    sub rsp, 8
.poll:
    mov rax, [rip + @registration]
    cmp rax, 2
    je .done
    test rax, rax
    jz .claim
    mov eax, 24
    syscall
    jmp .poll
.claim:
    mov ecx, 1
    lock cmpxchg [rip + @registration], rcx
    jne .poll
    lea rdi, [rip + @__fol_fork_prepare]
    lea rsi, [rip + @__fol_fork_parent]
    lea rdx, [rip + @__fol_fork_child]
    call @pthread_atfork
    test eax, eax
    jnz .failed
    mov qword ptr [rip + @registration], 2
.done:
    add rsp, 8
    ret
.failed:
    lea rdi, [rip + @msg_handlers]
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    call @__fol_rt_abort
    jmp .done
}

// Guards a lock under a rank below 8. A thread that holds several guarded
// locks must have taken them by ascending rank.
.export fn __fol_rt_fork_guard(rank: u64, word: ptr, owner: ptr) -> void {
    shl rdi, 4
    lea rax, [rip + @guards]
    add rdi, rax
    cmp [rdi], rsi
    je .guarded
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r12, $word
    mov r13, $owner
    call @__fol_rt_fork_register
    call @__fol_rt_heap_lock_all
    cmp [rbx], r12
    je .stored
    mov [rbx + 8], r13
    mov [rbx], r12
    inc qword ptr [rip + @guard_count]
.stored:
    call @__fol_rt_heap_unlock_all
    pop r13
    pop r12
    pop rbx
.guarded:
    ret
}

// Takes the locks of the heaps, after every guarded lock.
fn __fol_fork_lock_heaps() -> void {
    sub rsp, 8
    call @__fol_rt_heap_lock_all
    add rsp, 8
    ret
}

// Releases the locks of the heaps in the reverse order.
fn __fol_fork_unlock_heaps() -> void {
    sub rsp, 8
    call @__fol_rt_heap_unlock_all
    add rsp, 8
    ret
}

// Takes every lock, starting over when a guard was added meanwhile.
fn __fol_fork_prepare() -> void {
    push rbx; push r12; push r13; push r14; push r15
.restart:
    mov r12, [rip + @guard_count]
    lea rbx, [rip + @guards]
    xor r13d, r13d
    xor r14d, r14d
.next:
    mov rdi, rbx
    call @__fol_fork_target
    test rax, rax
    jz .skip
    mov rdi, rax
    call @__fol_rt_lock
    bts r13, r14
.skip:
    add rbx, 16
    inc r14d
    cmp r14d, 8
    jb .next
    call @__fol_fork_lock_heaps
    cmp r12, [rip + @guard_count]
    je .done
    mov rdi, r13
    call @__fol_fork_release
    jmp .restart
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Returns a guard's lock, or null when it has none or this thread owns it.
fn __fol_fork_target(guard: ptr) -> ptr {
    mov rax, [rdi]
    mov rdx, [rdi + 8]
    test rdx, rdx
    jz .done
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [rdx], rcx
    jne .done
    xor eax, eax
.done:
    ret
}

// Releases the heap and the guarded locks whose rank is set in ranks.
fn __fol_fork_release(ranks: u64) -> void {
    push rbx
    push r12
    push r13
    mov r12, $ranks
    lea rbx, [rip + @guards]
    call @__fol_fork_unlock_heaps
    xor r13d, r13d
.next:
    bt r12, r13
    jnc .skip
    mov rdi, rbx
    call @__fol_fork_target
    test rax, rax
    jz .skip
    mov rdi, rax
    call @__fol_rt_unlock
.skip:
    add rbx, 16
    inc r13d
    cmp r13d, 8
    jb .next
    pop r13
    pop r12
    pop rbx
    ret
}

fn __fol_fork_parent() -> void {
    mov edi, 255
    jmp @__fol_fork_release
}

fn __fol_fork_child() -> void {
    sub rsp, 8
    call @__fol_rt_thread_forked
    add rsp, 8
    mov edi, 255
    jmp @__fol_fork_release
}
