.arch x86_64
.abi sysv64

.section .rodata, align=8
str_true:
    .ascii "true\n"
str_false:
    .ascii "false\n"
str_nl:
    .ascii "\n"

.section .text, align=16

.export fn __fol_rt_write_all(fd: i64, buf: ptr, len: u64) -> void {
    mov r8, $fd
    mov rsi, $buf
    mov rdx, $len
.loop:
    test rdx, rdx
    jz .done
    mov rax, 1
    mov rdi, r8
    syscall
    cmp rax, -4
    je .loop
    cmp rax, 0
    jle .done
    add rsi, rax
    sub rdx, rax
    jmp .loop
.done:
    ret
}

.export fn fol_rt_echo_str(p: ptr, len: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $p
    mov r12, $len
    test rbx, rbx
    jz .nl
    test r12, r12
    jz .nl
    mov rdi, 1
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_write_all
.nl:
    mov rdi, 1
    lea rsi, [rip + @str_nl]
    mov rdx, 1
    call @__fol_rt_write_all
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_echo_bool(v: u8) -> void {
    sub rsp, 8
    test dil, dil
    jz .is_false
    mov rdi, 1
    lea rsi, [rip + @str_true]
    mov rdx, 5
    call @__fol_rt_write_all
    add rsp, 8
    ret
.is_false:
    mov rdi, 1
    lea rsi, [rip + @str_false]
    mov rdx, 6
    call @__fol_rt_write_all
    add rsp, 8
    ret
}

.export fn fol_rt_echo_u64(v: u64) -> void {
    sub rsp, 40
    lea r8, [rsp + 31]
    mov byte ptr [r8], 10
    mov rax, $v
    mov r9, 10
    test rax, rax
    jnz .digit_loop
    dec r8
    mov byte ptr [r8], 48
    jmp .emit
.digit_loop:
    xor rdx, rdx
    div r9
    add dl, 48
    dec r8
    mov byte ptr [r8], dl
    test rax, rax
    jnz .digit_loop
.emit:
    lea rdx, [rsp + 32]
    sub rdx, r8
    mov rdi, 1
    mov rsi, r8
    call @__fol_rt_write_all
    add rsp, 40
    ret
}

.export fn fol_rt_echo_i64(v: i64) -> void {
    sub rsp, 40
    lea r8, [rsp + 31]
    mov byte ptr [r8], 10
    mov rax, $v
    xor r10, r10
    test rax, rax
    jge .nonneg
    mov r10, 1
    neg rax
.nonneg:
    mov r9, 10
    test rax, rax
    jnz .digit_loop
    dec r8
    mov byte ptr [r8], 48
    jmp .sign
.digit_loop:
    xor rdx, rdx
    div r9
    add dl, 48
    dec r8
    mov byte ptr [r8], dl
    test rax, rax
    jnz .digit_loop
.sign:
    test r10, r10
    jz .emit
    dec r8
    mov byte ptr [r8], 45
.emit:
    lea rdx, [rsp + 32]
    sub rdx, r8
    mov rdi, 1
    mov rsi, r8
    call @__fol_rt_write_all
    add rsp, 40
    ret
}
