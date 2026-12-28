.arch x86_64
.abi sysv64

// The source place of the last call that the program made into the runtime, and
// the line that tells of a fault there. Bits 20 to 30 of a place number the file
// and bits 0 to 19 the line. The table has the offsets of the names of the files
// and then the names.

.section .rodata, align=8
text_at:
    .ascii "  at \0"

.section .bss, align=8
.export .sym __fol_wasm_place
    .zero 8

.section .text, align=16

.export fn fol_rt_set_places(table: ptr, code: ptr, image: ptr) -> void {
    ret
}

.export fn __fol_rt_is_program() -> u64 {
    mov eax, 1
    ret
}

// Writes the place of a fault, if it is known.
.export fn __fol_rt_report_place() -> void {
    push rbx
    sub rsp, 1104
    mov ebx, dword ptr [rip + @__fol_wasm_place]
    test ebx, 0xfffff
    jz .done
    mov rdi, rsp
    lea rsi, [rip + @text_at]
    call @__fol_rt_fmt_str
    lea rdx, [rip + @__fol_places]
    mov esi, ebx
    shr esi, 20
    mov esi, [rdx + rsi*4]
    add rsi, rdx
    lea rdi, [rsp + 1024]
.name:
    mov cl, byte ptr [rsi]
    test cl, cl
    jz .line
    cmp rax, rdi
    jae .line
    mov byte ptr [rax], cl
    inc rsi
    inc rax
    jmp .name
.line:
    mov byte ptr [rax], 58
    lea rdi, [rax + 1]
    mov esi, ebx
    and esi, 0xfffff
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov word ptr [rax], 10
    mov rdi, rsp
    call @__fol_rt_write_z
.done:
    add rsp, 1104
    pop rbx
    ret
}

// Names of the active functions: none are known here.
.export fn fol_rt_backtrace(out: ptr) -> void {
    xor esi, esi
    xor edx, edx
    jmp @__fol_rt_out_text
}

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

// Running out of stack is told by the host.
.export fn fol_rt_guard_stack() -> void {
    ret
}
.export fn __fol_rt_signal_stack(base: ptr, size: u64) -> void {
    ret
}
