.arch x86_64
.abi sysv64

// What a script needs for the values that it passes to routines.

.section .rodata, align=8
no_text:
    .ascii "\0"

.section .text, align=16

.export fn __fol_script_alloc(size: u64, align: u64) -> ptr {
    jmp @fol_rt_alloc
}

.export fn __fol_script_free(at: ptr, size: u64, align: u64) -> void {
    jmp @fol_rt_free
}

// Stores a text of its own with the given bytes.
.export fn __fol_script_text(bytes: ptr, count: u64, out: ptr) -> void {
    test rsi, rsi
    jz .empty
    mov r8, rdx
    xor edx, edx
    xor ecx, ecx
    jmp @fol_rt_str_concat
.empty:
    lea rax, [rip + @no_text]
    mov [rdx], rax
    mov [rdx + 8], rsi
    ret
}
