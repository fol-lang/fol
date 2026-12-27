.arch x86_64
.abi sysv64

// Where the kernel starts a program: the count of arguments lies on the stack
// with the arguments behind it, and rdx is a function for the exit.

.section .text, align=16

.export fn[naked] _start() -> void {
    xor ebp, ebp
    mov r9, rdx
    pop rsi
    mov rdx, rsp
    and rsp, -16
    push rax
    push rsp
    xor r8d, r8d
    xor ecx, ecx
    lea rdi, [rip + @main]
    call @__libc_start_main
    hlt
}
