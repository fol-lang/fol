.arch x86_64
.abi sysv64

.section .text, align=16

// Copies n bytes between possibly overlapping ranges and returns dst.
.export fn __fol_rt_move(dst: ptr, src: ptr, n: u64) -> ptr {
    mov rax, $dst
    cmp rdx, 16
    jb .below_16
    cmp rdx, 32
    ja .long
    movdqu xmm0, [rsi]
    movdqu xmm1, [rsi + rdx - 16]
    movdqu [rdi], xmm0
    movdqu [rdi + rdx - 16], xmm1
    ret
.below_16:
    cmp edx, 8
    jb .below_8
    mov rcx, [rsi]
    mov r8, [rsi + rdx - 8]
    mov [rdi], rcx
    mov [rdi + rdx - 8], r8
    ret
.below_8:
    cmp edx, 4
    jb .below_4
    mov ecx, [rsi]
    mov r8d, [rsi + rdx - 4]
    mov [rdi], ecx
    mov [rdi + rdx - 4], r8d
    ret
.below_4:
    test edx, edx
    jz .done
    mov r9, rdx
    shr r9, 1
    mov cl, byte ptr [rsi]
    mov r8b, byte ptr [rsi + r9]
    mov r10b, byte ptr [rsi + rdx - 1]
    mov byte ptr [rdi], cl
    mov byte ptr [rdi + r9], r8b
    mov byte ptr [rdi + rdx - 1], r10b
.done:
    ret
.long:
    cmp rdx, 64
    ja .longer
    movdqu xmm0, [rsi]
    movdqu xmm1, [rsi + 16]
    movdqu xmm2, [rsi + rdx - 32]
    movdqu xmm3, [rsi + rdx - 16]
    movdqu [rdi], xmm0
    movdqu [rdi + 16], xmm1
    movdqu [rdi + rdx - 32], xmm2
    movdqu [rdi + rdx - 16], xmm3
    ret
.longer:
    mov rcx, rdi
    sub rcx, rsi
    cmp rcx, rdx
    jb .backward
    // Copy forward, holding the last 64 bytes back until the end.
    movdqu xmm4, [rsi + rdx - 64]
    movdqu xmm5, [rsi + rdx - 48]
    movdqu xmm6, [rsi + rdx - 32]
    movdqu xmm7, [rsi + rdx - 16]
    lea r8, [rdi + rdx - 64]
    mov r9, rsi
    sub r9, rdi
    cmp r9, 64
    jb .forward
    cmp rdx, 8192
    jae .string
.forward:
    movdqu xmm0, [rsi]
    movdqu xmm1, [rsi + 16]
    movdqu xmm2, [rsi + 32]
    movdqu xmm3, [rsi + 48]
    movdqu [rdi], xmm0
    movdqu [rdi + 16], xmm1
    movdqu [rdi + 32], xmm2
    movdqu [rdi + 48], xmm3
    add rsi, 64
    add rdi, 64
    cmp rdi, r8
    jb .forward
    movdqu [r8], xmm4
    movdqu [r8 + 16], xmm5
    movdqu [r8 + 32], xmm6
    movdqu [r8 + 48], xmm7
    ret
.string:
    mov rcx, rdx
    // rep movsb
    .byte 0xf3, 0xa4
    ret
.backward:
    // Copy from the end, holding the first 16 bytes back until the end.
    movdqu xmm1, [rsi]
    sub rdx, 16
.backward_wide:
    cmp rdx, 64
    jb .backward_loop
    movdqu xmm0, [rsi + rdx]
    movdqu xmm2, [rsi + rdx - 16]
    movdqu xmm3, [rsi + rdx - 32]
    movdqu xmm4, [rsi + rdx - 48]
    movdqu [rdi + rdx], xmm0
    movdqu [rdi + rdx - 16], xmm2
    movdqu [rdi + rdx - 32], xmm3
    movdqu [rdi + rdx - 48], xmm4
    sub rdx, 64
    jmp .backward_wide
.backward_loop:
    movdqu xmm0, [rsi + rdx]
    movdqu [rdi + rdx], xmm0
    sub rdx, 16
    ja .backward_loop
    movdqu [rdi], xmm1
    ret
}

// Zeroes n bytes.
.export fn __fol_rt_zero(p: ptr, n: u64) -> void {
    cmp $n, 16
    jb .bytes
    cmp $n, 2048
    jae .string
    pxor xmm0, xmm0
    lea rcx, [rdi + rsi - 16]
.wide:
    lea rax, [rdi + 64]
    cmp rax, rcx
    ja .blocks
    movdqu [rdi], xmm0
    movdqu [rdi + 16], xmm0
    movdqu [rdi + 32], xmm0
    movdqu [rdi + 48], xmm0
    mov rdi, rax
    jmp .wide
.blocks:
    movdqu [rdi], xmm0
    add rdi, 16
    cmp rdi, rcx
    jb .blocks
    movdqu [rcx], xmm0
    ret
.string:
    mov rcx, rsi
    xor eax, eax
    // rep stosb
    .byte 0xf3, 0xaa
    ret
.bytes:
    xor eax, eax
    cmp rsi, 8
    jb .below_8
    mov [rdi], rax
    mov [rdi + rsi - 8], rax
    ret
.below_8:
    cmp rsi, 4
    jb .below_4
    mov [rdi], eax
    mov [rdi + rsi - 4], eax
    ret
.below_4:
    test rsi, rsi
    jz .done
    dec rsi
    mov byte ptr [rdi + rsi], 0
    jmp .below_4
.done:
    ret
}

// Exchanges two distinct n-byte ranges.
.export fn __fol_rt_swap(a: ptr, b: ptr, n: u64) -> void {
.words:
    cmp rdx, 8
    jb .bytes
    mov rax, [rdi]
    mov rcx, [rsi]
    mov [rdi], rcx
    mov [rsi], rax
    add rdi, 8
    add rsi, 8
    sub rdx, 8
    jmp .words
.bytes:
    test rdx, rdx
    jz .done
    mov al, byte ptr [rdi]
    mov cl, byte ptr [rsi]
    mov byte ptr [rdi], cl
    mov byte ptr [rsi], al
    inc rdi
    inc rsi
    dec rdx
    jmp .bytes
.done:
    ret
}

// Overwrites every byte of a byte vector with zero without dead-store elision.
.export fn fol_rt_bytes_zero(bytes: ptr) -> i64 {
    push rbx
    sub rsp, 16
    mov qword ptr [rsp], 0
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rbx, rdx
    xor ecx, ecx
.wipe:
    cmp rcx, rbx
    jae .done
    mov byte ptr [rax + rcx], 0
    inc rcx
    jmp .wipe
.done:
    lock or qword ptr [rsp], 0
    mov rax, rbx
    add rsp, 16
    pop rbx
    ret
}
