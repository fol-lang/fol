.arch x86_64
.abi sysv64

// Memory for the calls that map and unmap it. It comes from the end of the
// program's memory, which only grows. Parts that are given back wait in a list
// by ascending address: +0 the size of the part and +8 the next one.

.section .bss, align=8
free_parts:
    .zero 8
// The end of what is in use, and that of the memory.
top:
    .zero 8
limit:
    .zero 8

.section .text, align=16

// Zeroed memory of a size in whole pages of 4096 bytes, or null.
fn take(size: u64) -> ptr {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    // rsi is the place that names the part rax.
    lea rsi, [rip + @free_parts]
.part:
    mov rax, [rsi]
    test rax, rax
    jz .fresh
    mov rcx, [rax]
    cmp rcx, rbx
    jae .found
    lea rsi, [rax + 8]
    jmp .part
.found:
    // The end of the part is used, and what is left keeps its place.
    sub rcx, rbx
    jz .whole
    mov [rax], rcx
    add rax, rcx
    jmp .clear
.whole:
    mov rdx, [rax + 8]
    mov [rsi], rdx
.clear:
    mov r12, rax
    mov rdi, rax
    xor eax, eax
    mov rcx, rbx
    // rep stosb
    .byte 0xf3, 0xaa
    mov rax, r12
    jmp .done
.fresh:
    mov r12, [rip + @top]
    test r12, r12
    jnz .started
    call @__fol_wasm_memory_size
    shl rax, 16
    mov r12, rax
    mov [rip + @top], rax
    mov [rip + @limit], rax
.started:
    lea rcx, [r12 + rbx]
    mov rdx, [rip + @limit]
    cmp rcx, rdx
    jbe .fits
    // Growing by an eighth more at once keeps long programs from asking often.
    mov rdi, rcx
    sub rdi, rdx
    mov rax, rdx
    shr rax, 3
    add rdi, rax
    add rdi, 65535
    shr rdi, 16
    call @__fol_wasm_memory_grow
    cmp rax, -1
    jne .grown
    lea rdi, [r12 + rbx + 65535]
    sub rdi, [rip + @limit]
    shr rdi, 16
    call @__fol_wasm_memory_grow
    cmp rax, -1
    je .none
.grown:
    call @__fol_wasm_memory_size
    shl rax, 16
    mov [rip + @limit], rax
.fits:
    lea rcx, [r12 + rbx]
    mov [rip + @top], rcx
    mov rax, r12
    jmp .done
.none:
    xor eax, eax
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Puts a part back and joins it with those beside it.
fn give(at: ptr, size: u64) -> void {
    test rsi, rsi
    jz .done
    xor ecx, ecx
    mov rax, [rip + @free_parts]
.find:
    test rax, rax
    jz .place
    cmp rax, rdi
    ja .place
    mov rcx, rax
    mov rax, [rax + 8]
    jmp .find
.place:
    mov [rdi], rsi
    mov [rdi + 8], rax
    lea rdx, [rdi + rsi]
    cmp rdx, rax
    jne .before
    test rax, rax
    jz .before
    add rsi, [rax]
    mov [rdi], rsi
    mov rdx, [rax + 8]
    mov [rdi + 8], rdx
.before:
    test rcx, rcx
    jz .first
    mov rdx, [rcx]
    lea r8, [rcx + rdx]
    cmp r8, rdi
    jne .link
    add rdx, [rdi]
    mov [rcx], rdx
    mov rdx, [rdi + 8]
    mov [rcx + 8], rdx
    ret
.link:
    mov [rcx + 8], rdi
    ret
.first:
    mov [rip + @free_parts], rdi
.done:
    ret
}

// mmap(address, size, access, flags, file, offset)
.export fn __fol_wasm_call_9(address: ptr, size: u64) -> i64 {
    push rbx; push r12; push r13
    lea rbx, [rsi + 4095]
    and rbx, -4096
    mov r12, r8
    mov r13, r9
    mov rdi, rbx
    call @take
    test rax, rax
    jz .none
    // Memory without a file has the number -1.
    cmp r12d, -1
    je .done
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    mov rcx, r13
    call @__fol_wasm_map_file
    jmp .done
.none:
    mov rax, -12
.done:
    pop r13; pop r12; pop rbx
    ret
}

// munmap(address, size)
.export fn __fol_wasm_call_11(address: ptr, size: u64) -> i64 {
    sub rsp, 8
    add rsi, 4095
    and rsi, -4096
    call @give
    xor eax, eax
    add rsp, 8
    ret
}

// mprotect(address, size, access)
.export fn __fol_wasm_call_10() -> i64 {
    xor eax, eax
    ret
}

// Whether a part that was given back holds a size.
fn has_part(size: u64) -> u64 {
    mov rax, [rip + @free_parts]
.part:
    test rax, rax
    jz .done
    cmp [rax], rdi
    jae .found
    mov rax, [rax + 8]
    jmp .part
.found:
    mov eax, 1
.done:
    ret
}

// mremap(address, size, new size, may move)
.export fn __fol_wasm_call_25(address: ptr, size: u64, new: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    lea r12, [rsi + 4095]
    and r12, -4096
    lea r13, [rdx + 4095]
    and r13, -4096
    cmp r13, r12
    ja .longer
    lea rdi, [rbx + r13]
    mov rsi, r12
    sub rsi, r13
    call @give
    mov rax, rbx
    jmp .done
.longer:
    // Memory at the very end grows where it is, unless a part given back is enough.
    lea rax, [rbx + r12]
    cmp rax, [rip + @top]
    jne .move
    mov rdi, r13
    call @has_part
    test rax, rax
    jnz .move
    mov r14, [rip + @free_parts]
    mov qword ptr [rip + @free_parts], 0
    mov rdi, r13
    sub rdi, r12
    call @take
    mov [rip + @free_parts], r14
    test rax, rax
    jz .none
    mov rax, rbx
    jmp .done
.move:
    mov rdi, r13
    call @take
    test rax, rax
    jz .none
    mov r15, rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    mov rdi, rbx
    mov rsi, r12
    call @give
    mov rax, r15
    jmp .done
.none:
    mov rax, -12
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}
