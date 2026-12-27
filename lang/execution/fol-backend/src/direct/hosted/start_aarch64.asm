.arch aarch64
.abi naked

// Where the kernel starts a program: the count of arguments lies on the stack
// with the arguments behind it, and x0 is a function for the exit.

.section .text, align=16

.export fn _start() {
    mov x29, xzr
    mov x30, xzr
    mov x5, x0
    ldr x1, [sp]
    add x2, sp, #8
    mov x6, sp
    adrp x0, @main
    add x0, x0, lo12(@main)
    mov x3, xzr
    mov x4, xzr
    bl @__libc_start_main
    brk #0
}
