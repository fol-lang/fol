.arch x86_64
.abi sysv64

// Attempts, which end at a fault by leaving all functions they are in. The module
// `attempt` describes their frames.

.section .text, align=16

// Runs func(ctx) and returns 1, or 0 when a runtime fault unwound it.
.export fn fol_rt_logic_attempt(func: ptr, ctx: ptr) -> u8 {
    xor edx, edx
    jmp @run_attempt
}

// Like fol_rt_logic_attempt, but reports the fault first.
.export fn __fol_rt_attempt_loud(func: ptr, ctx: ptr) -> u8 {
    mov edx, 1
    jmp @run_attempt
}

fn run_attempt(func: ptr, ctx: ptr, loud: u64) -> u8 {
    push rbx; push r12; push r13
    sub rsp, 64
    mov rbx, $func
    mov r12, $ctx
    mov [rsp + 32], $loud
    call @__fol_rt_thread
    mov r13, rax
    mov rcx, [r13 + 32]
    mov [rsp], rcx
    mov rcx, [r13 + 48]
    mov [rsp + 8], rcx
    xor ecx, ecx
    mov [rsp + 16], rcx
    mov [rsp + 40], rcx
    mov [rsp + 48], rcx
    mov rcx, [r13 + 72]
    mov [rsp + 24], rcx
    mov [r13 + 32], rsp
    mov rdi, rbx
    mov rsi, r12
    call @__fol_wasm_attempt
    test eax, eax
    jz .done
    mov rcx, [rsp]
    mov [r13 + 32], rcx
.done:
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

// Leaves the last attempt, whose frame this is.
.export fn __fol_rt_attempt_resume(frame: ptr) -> void {
    sub rsp, 8
    call @__fol_wasm_leave
    ud2
}
