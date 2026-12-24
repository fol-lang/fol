.arch x86_64
.abi sysv64

// The file of a program or library in memory, for reading its unwind and symbol
// tables, and the length of the names in them. posix_trace describes the trace
// record.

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

// Maps an executable file: one, or zero when it cannot be read.
.export fn __fol_rt_map_image(trace: ptr, path: ptr) -> u64 {
    push rbx; push rbp; push r13; push r14
    sub rsp, 152
    mov rbx, rdi
    mov r14, rsi
.open:
    // open(path, O_RDONLY | O_CLOEXEC)
    mov rdi, r14
    mov esi, 0x80000
    xor edx, edx
    mov eax, 2
    syscall
    cmp rax, -4
    je .open
    test rax, rax
    js .missing
    mov ebp, eax
    mov edi, eax
    mov rsi, rsp
    mov eax, 5
    syscall
    mov r13, [rsp + 48]
    xor edi, edi
    mov rsi, r13
    mov edx, 1
    mov r10d, 2
    mov r8d, ebp
    xor r9d, r9d
    mov eax, 9
    syscall
    mov r14, rax
    mov edi, ebp
    mov eax, 3
    syscall
    test r14, r14
    js .missing
    mov [rbx + 1696], r14
    mov [rbx + 1704], r13
    cmp r13, 64
    jb .unmap
    mov eax, 1
    cmp dword ptr [r14], 0x464c457f
    je .done
.unmap:
    mov rdi, rbx
    call @__fol_rt_unmap_image
.missing:
    xor eax, eax
.done:
    add rsp, 152
    pop r14; pop r13; pop rbp; pop rbx
    ret
}

.export fn __fol_rt_unmap_image(trace: ptr) -> void {
    mov rsi, [rdi + 1704]
    mov rdi, [rdi + 1696]
    mov eax, 11
    syscall
    ret
}

// Section number index of the mapped file.
.export fn __fol_rt_elf_section(trace: ptr, index: u64) -> ptr {
    mov rax, [rdi + 1696]
    mov rcx, [rax + 40]
    add rcx, rax
    mov rax, rsi
    shl rax, 6
    add rax, rcx
    ret
}
