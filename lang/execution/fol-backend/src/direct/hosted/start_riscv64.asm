.arch riscv64
.abi naked

// Where the kernel starts a program: the count of arguments lies on the stack
// with the arguments behind it, and a0 is a function for the exit.

.section .text, align=16

.export fn _start() {
    mv s0, zero
    mv a5, a0
    la a0, @main
    ld a1, 0(sp)
    addi a2, sp, 8
    andi sp, sp, -16
    mv a3, zero
    mv a4, zero
    mv a6, sp
    call @__libc_start_main
    ebreak
}
