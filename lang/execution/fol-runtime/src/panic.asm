.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: integer arithmetic overflowed\0"
msg_div_zero:
    .ascii "fol runtime fault: division by zero\0"

.section .text, align=16

.export fn fol_rt_panic_overflow() -> void {
    lea rdi, [rip + @msg_overflow]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_div_zero() -> void {
    lea rdi, [rip + @msg_div_zero]
    jmp @__fol_rt_fault
}

