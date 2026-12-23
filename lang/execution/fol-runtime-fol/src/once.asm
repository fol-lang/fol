.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_slot:
    .ascii "fol runtime fault: invalid logic cache slot\0"
msg_failed:
    .ascii "fol runtime fault: logic cache init failed\0"
msg_corrupt:
    .ascii "fol runtime fault: corrupted logic cache slot\0"

.section .text, align=16

// Returns the value a slot caches, computing it once across threads.
// Slot: +0 state (0 empty, 1 running, 2 done), +8 value.
.export fn fol_rt_logic_once_get_or_init(slot: ptr, init_fn: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 24
    mov rbx, $slot
    mov r12, $init_fn
    test rbx, rbx
    jz .invalid
    test bl, 7
    jnz .invalid
.poll:
    mov rax, [rbx]
    cmp rax, 2
    je .ready
    ja .corrupt
    test rax, rax
    jz .claim
    mov eax, 24
    syscall
    jmp .poll
.claim:
    mov ecx, 1
    lock cmpxchg [rbx], rcx
    jne .poll
    call @__fol_rt_attempt_inside
    test rax, rax
    jz .direct
    // Contain a fault of the initializer.
    mov [rsp], r12
    lea rdi, [rip + @__fol_once_run]
    mov rsi, rsp
    call @fol_rt_logic_attempt
    test al, al
    jz .failed
    mov rax, [rsp + 8]
    jmp .store
.direct:
    call r12
.store:
    mov [rbx + 8], rax
    mov qword ptr [rbx], 2
    jmp .done
.ready:
    mov rax, [rbx + 8]
.done:
    add rsp, 24
    pop r12
    pop rbx
    ret
.failed:
    mov qword ptr [rbx], 0
    lea rdi, [rip + @msg_failed]
    jmp .fault
.corrupt:
    lea rdi, [rip + @msg_corrupt]
    jmp .fault
.invalid:
    lea rdi, [rip + @msg_slot]
.fault:
    call @__fol_rt_fault
    jmp .done
}

// Calls the initializer at +0 of a context and stores its result at +8.
fn __fol_once_run(ctx: ptr) -> void {
    push rbx
    mov rbx, $ctx
    call [rbx]
    mov [rbx + 8], rax
    pop rbx
    ret
}
