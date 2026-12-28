.arch aarch64
.abi naked

// The part of the C library that lies in each program: the functions to call
// around a fork are those of the program itself.

.section .text, align=16

.export fn pthread_atfork() {
    mov x3, xzr
    b @__register_atfork
}
