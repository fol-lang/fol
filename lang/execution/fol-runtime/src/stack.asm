.arch x86_64
.abi sysv64

// Turns running out of stack into a fault. The handler of memory faults runs on
// a stack of its own, which each thread of the program is given.

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: stack overflow\n\0"

.section .bss, align=16
main_signal_stack:
    .zero 65536

.section .text, align=16

// Gives the calling thread a stack for signal handlers.
.export fn __fol_rt_signal_stack(base: ptr, size: u64) -> void {
    sub rsp, 24
    mov [rsp], rdi
    mov qword ptr [rsp + 8], 0
    mov [rsp + 16], rsi
    // sigaltstack(stack, null)
    mov rdi, rsp
    xor esi, esi
    mov eax, 131
    syscall
    add rsp, 24
    ret
}

// Reports stack overflows of the main thread, and of the threads that have a
// stack for signal handlers, unless memory faults are handled already.
.export fn fol_rt_guard_stack() -> void {
    sub rsp, 40
    // rt_sigaction(SIGSEGV, null, action)
    mov edi, 11
    xor esi, esi
    mov rdx, rsp
    mov r10d, 8
    mov eax, 13
    syscall
    test rax, rax
    jnz .done
    cmp qword ptr [rsp], 0
    jne .done
    lea rdi, [rip + @main_signal_stack]
    mov esi, 65536
    call @__fol_rt_signal_stack
    // SA_SIGINFO | SA_RESTORER | SA_ONSTACK | SA_NODEFER
    lea rax, [rip + @memory_fault]
    mov [rsp], rax
    mov eax, 0x4c000004
    mov [rsp + 8], rax
    lea rax, [rip + @memory_fault_return]
    mov [rsp + 16], rax
    mov qword ptr [rsp + 24], 0
    mov edi, 11
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
.done:
    add rsp, 40
    ret
}

fn[naked] memory_fault_return() -> void {
    mov eax, 15
    syscall
    ud2
}

// Handler of memory faults: an access near the stack pointer has left the stack.
// Any other one happens again without a handler.
fn memory_fault(signum: i32, info: ptr, context: ptr) -> void {
    push rbx
    push r12
    sub rsp, 1784
    mov rbx, $info
    mov rdi, $context
    mov rsi, rsp
    call @__fol_rt_signal_trace
    mov r12, rax
    mov rcx, [rbx + 16]
    sub rcx, [rsp + 56]
    add rcx, 65536
    cmp rcx, 131072
    jae .other
    call @__fol_rt_attempt_abort
    lea rdi, [rip + @msg_overflow]
    call @__fol_rt_write_z
    test r12, r12
    jz .near
    mov rdi, rsp
    call @__fol_rt_trace_place
    call @__fol_rt_end
.near:
    mov rdi, [rsp + 128]
    call @__fol_rt_write_place
    call @__fol_rt_end
.other:
    // rt_sigaction(SIGSEGV, SIG_DFL)
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], rax
    mov edi, 11
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
    // A signal that another process sent is sent again.
    cmp dword ptr [rbx + 8], 0
    jg .done
    mov eax, 39
    syscall
    mov r12, rax
    mov eax, 186
    syscall
    mov rdi, r12
    mov rsi, rax
    mov edx, 11
    mov eax, 234
    syscall
.done:
    add rsp, 1784
    pop r12
    pop rbx
    ret
}
