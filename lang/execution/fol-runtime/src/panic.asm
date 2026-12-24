.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: integer arithmetic overflowed\0"
msg_div_zero:
    .ascii "fol runtime fault: division by zero\0"
msg_shift:
    .ascii "fol runtime fault: shift out of range: the count is \0"
msg_code_point:
    .ascii "fol runtime fault: invalid Unicode code point: \0"

.section .text, align=16

.export fn fol_rt_panic_overflow() -> void {
    lea rdi, [rip + @msg_overflow]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_div_zero() -> void {
    lea rdi, [rip + @msg_div_zero]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_shift(count: i64) -> void {
    mov rsi, $count
    mov rdx, rsi
    sar rdx, 63
    lea rdi, [rip + @msg_shift]
    jmp @__fol_rt_fault_i128
}

.export fn fol_rt_panic_code_point(value: i64) -> void {
    mov rsi, $value
    mov rdx, rsi
    sar rdx, 63
    lea rdi, [rip + @msg_code_point]
    jmp @__fol_rt_fault_i128
}

