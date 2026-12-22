.arch x86_64
.abi sysv64

.section .text, align=16

// Runs func(ctx) and returns 1, or 0 when a runtime fault unwound it.
// Frame on the stack: +0 enclosing frame, +8 closures lent and +24 callbacks
// running when the attempt began, +16 aborted flag.
.export fn fol_rt_logic_attempt(func: ptr, ctx: ptr) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rbx, $func
    mov r12, $ctx
    call @__fol_rt_thread
    mov r13, rax
    mov rcx, [r13 + 32]
    mov [rsp], rcx
    mov rcx, [r13 + 48]
    mov [rsp + 8], rcx
    mov qword ptr [rsp + 16], 0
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
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
