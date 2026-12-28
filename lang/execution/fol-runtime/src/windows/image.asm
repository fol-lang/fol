.arch x86_64
.abi sysv64

// The unwind table of the program, for reading it where the file of a Linux
// program is read. A program for Windows has it in memory, behind headers as in
// such a file. posix_trace describes the trace record.

.section .text, align=16

// The bytes of a text before its terminator.
.export fn __fol_rt_zlen(text: ptr) -> u64 {
    xor eax, eax
.scan:
    cmp byte ptr [rdi + rax], 0
    je .done
    inc rax
    jmp .scan
.done:
    ret
}

.export fn __fol_rt_map_image(trace: ptr, path: ptr) -> u64 {
    lea rax, [rip + @__ehdr_start]
    mov [rdi + 1696], rax
    mov eax, 1
    ret
}

.export fn __fol_rt_unmap_image(trace: ptr) -> void {
    ret
}

// Section number index of the table.
.export fn __fol_rt_elf_section(trace: ptr, index: u64) -> ptr {
    mov rax, [rdi + 1696]
    mov rcx, [rax + 40]
    add rcx, rax
    mov rax, rsi
    shl rax, 6
    add rax, rcx
    ret
}
