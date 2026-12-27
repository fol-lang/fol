.arch x86_64
.abi sysv64

// The part of the C library that lies in each program: the functions to call
// around a fork are those of the program itself.

.section .text, align=16

.export fn[naked] pthread_atfork(prepare: ptr, parent: ptr, child: ptr) -> i32 {
    xor ecx, ecx
    jmp @__register_atfork
}
