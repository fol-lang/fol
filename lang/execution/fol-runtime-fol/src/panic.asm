.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: integer arithmetic overflowed\0"
msg_div_zero:
    .ascii "fol runtime fault: division by zero\0"
msg_bounds:
    .ascii "fol runtime fault: index out of bounds: the len is \0"
msg_unwrap:
    .ascii "fol runtime fault: attempted to unwrap nil shell\0"
msg_unwrap_opt:
    .ascii "fol runtime fault: attempted to unwrap nil optional shell\0"
msg_unwrap_err:
    .ascii "fol runtime fault: attempted to unwrap nil error shell\0"
msg_panic:
    .ascii "fol runtime fault: panic\0"
msg_prefix:
    .ascii "fol runtime fault: "
msg_end:
    .ascii "\0"

.section .text, align=16

.export fn fol_rt_panic_overflow() -> void {
    lea rdi, [rip + @msg_overflow]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_div_zero() -> void {
    lea rdi, [rip + @msg_div_zero]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_bounds(idx: i64, len: i64) -> void {
    mov rdx, $idx
    lea rdi, [rip + @msg_bounds]
    jmp @__fol_rt_fault_index
}

.export fn fol_rt_panic_unwrap() -> void {
    lea rdi, [rip + @msg_unwrap]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_unwrap_opt() -> void {
    lea rdi, [rip + @msg_unwrap_opt]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_unwrap_err() -> void {
    lea rdi, [rip + @msg_unwrap_err]
    jmp @__fol_rt_fault
}

// Reports a message, adding the fault prefix unless it already starts with it.
.export fn fol_rt_panic_msg(p: ptr, len: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $p
    mov r12, $len
    test rbx, rbx
    jz .fallback
    test r12, r12
    jz .fallback
    call @__fol_rt_attempt_abort
    // Compare against the prefix without its trailing space.
    lea rcx, [rip + @msg_prefix]
    cmp r12, 18
    jb .prefixed
    xor edx, edx
.compare:
    mov al, byte ptr [rcx + rdx]
    cmp al, byte ptr [rbx + rdx]
    jne .prefixed
    inc edx
    cmp edx, 18
    jb .compare
    jmp .message
.prefixed:
    mov rdi, 2
    mov rsi, rcx
    mov rdx, 19
    call @__fol_rt_write_all
.message:
    mov rdi, 2
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_write_all
    lea rdi, [rip + @msg_end]
    mov rsi, 101
    call @__fol_rt_exit_with
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.fallback:
    lea rdi, [rip + @msg_panic]
    call @__fol_rt_fault
    jmp .done
}
