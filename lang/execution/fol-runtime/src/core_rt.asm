.arch x86_64
.abi sysv64

.section .text, align=16

// Writes every byte, retrying after a signal and stopping at any other error.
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
