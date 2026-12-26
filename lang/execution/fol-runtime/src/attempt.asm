.arch x86_64
.abi sysv64

.section .text, align=16

// Runs func(ctx) and returns 1, or 0 when a runtime fault unwound it.
.export fn fol_rt_logic_attempt(func: ptr, ctx: ptr) -> u8 {
    sub rsp, 8
    xor edx, edx
    call @run_attempt
    movzx eax, al
    add rsp, 8
    ret
}

// Like fol_rt_logic_attempt, but reports the fault first.
.export fn __fol_rt_attempt_loud(func: ptr, ctx: ptr) -> u8 {
    sub rsp, 8
    mov edx, 1
    call @run_attempt
    movzx eax, al
    add rsp, 8
    ret
}

// Frame on the stack: +0 enclosing frame, +8 closures lent and +24 callbacks
// running when the attempt began, +16 aborted flag, +32 loud flag, +40 newest
// cleanup record of the routines it runs, +48 set once memory was exhausted.
fn run_attempt(func: ptr, ctx: ptr, loud: u64) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 56
    mov rbx, $func
    mov r12, $ctx
    mov [rsp + 32], $loud
    call @__fol_rt_thread
    mov r13, rax
    mov rcx, [r13 + 32]
    mov [rsp], rcx
    mov rcx, [r13 + 48]
    mov [rsp + 8], rcx
    mov qword ptr [rsp + 16], 0
    mov qword ptr [rsp + 40], 0
    mov qword ptr [rsp + 48], 0
    mov rcx, [r13 + 72]
    mov [rsp + 24], rcx
    mov [r13 + 32], rsp
    mov rdi, r12
    call rbx
    cmp qword ptr [rsp + 16], 0
    jne .aborted
    mov rcx, [rsp]
    mov [r13 + 32], rcx
    mov eax, 1
    jmp .done
.aborted:
    xor eax, eax
.done:
    add rsp, 56
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
