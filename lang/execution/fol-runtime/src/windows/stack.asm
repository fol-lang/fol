.arch x86_64
.abi sysv64

// Turns running out of stack into a fault. Windows tells of it on the stack that
// ran out, from where the handler moves to one that each thread is given.

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: stack overflow\n\0"

.section .bss, align=16
main_stack:
    .zero 65536
// One more than the slot in which each thread keeps the end of that stack.
slot:
    .zero 8

.section .text, align=16

// Gives the calling thread a stack for the handler, and keeps some of its own
// for Windows to call it.
.export fn __fol_rt_signal_stack(base: ptr, size: u64) -> void {
    sub rsp, 56
    lea rdx, [rdi + rsi]
    and rdx, -16
    mov ecx, dword ptr [rip + @slot]
    sub ecx, 1
    jb .done
    call [rip + @__imp_TlsSetValue]
    mov dword ptr [rsp + 40], 16384
    lea rcx, [rsp + 40]
    call [rip + @__imp_SetThreadStackGuarantee]
.done:
    add rsp, 56
    ret
}

.export fn fol_rt_guard_stack() -> void {
    sub rsp, 40
    call [rip + @__imp_TlsAlloc]
    inc eax
    jz .done
    mov dword ptr [rip + @slot], eax
    lea rdi, [rip + @main_stack]
    mov esi, 65536
    call @__fol_rt_signal_stack
    mov ecx, 1
    lea rdx, [rip + @exception]
    call [rip + @__imp_AddVectoredExceptionHandler]
.done:
    add rsp, 40
    ret
}

// Handler of exceptions, with their record and context in rcx.
fn[naked] exception() -> i32 {
    mov rax, [rcx]
    // EXCEPTION_STACK_OVERFLOW
    cmp dword ptr [rax], 0xc00000fd
    je .overflow
    // EXCEPTION_ACCESS_VIOLATION in the program itself, and not in a library
    // that may handle its own, ends the program. Libraries lie far away.
    cmp dword ptr [rax], 0xc0000005
    jne .other
    lea rdx, [rip + @exception]
    sub rdx, [rax + 16]
    add rdx, 0x10000000
    cmp rdx, 0x20000000
    jae .other
    sub rsp, 40
    mov ecx, 0xc0000005
    call [rip + @__imp_ExitProcess]
.other:
    xor eax, eax
    ret
.overflow:
    push rbx
    sub rsp, 32
    mov rbx, [rcx + 8]
    mov ecx, dword ptr [rip + @slot]
    dec ecx
    call [rip + @__imp_TlsGetValue]
    test rax, rax
    jz .without
    mov rsp, rax
    sub rsp, 1792
    call @__fol_rt_attempt_abort
    lea rdi, [rip + @msg_overflow]
    call @__fol_rt_write_z
    // The registers as the unwind table numbers them. The call that ran out of
    // stack is the place after this instruction.
    mov rax, [rbx + 144]
    mov [rsp + 24], rax
    mov rax, [rbx + 160]
    mov [rsp + 48], rax
    mov rax, [rbx + 152]
    mov [rsp + 56], rax
    mov rax, [rbx + 216]
    mov [rsp + 96], rax
    mov rax, [rbx + 224]
    mov [rsp + 104], rax
    mov rax, [rbx + 232]
    mov [rsp + 112], rax
    mov rax, [rbx + 240]
    mov [rsp + 120], rax
    mov rax, [rbx + 248]
    inc rax
    mov [rsp + 128], rax
    mov rdi, rsp
    call @__fol_rt_trace_place
    call @__fol_rt_end
    ud2
.without:
    add rsp, 32
    pop rbx
    jmp .other
}
