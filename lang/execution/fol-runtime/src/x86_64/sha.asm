.arch x86_64
.abi sysv64

// SHA-256 compression with the SHA extensions where the processor has them.

.section .rodata, align=16
round_words:
    .u32 0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5
    .u32 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174
    .u32 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da
    .u32 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967
    .u32 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85
    .u32 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070
    .u32 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3
    .u32 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
word_order:
    .quad 0x0405060700010203, 0x0c0d0e0f08090a0b

// SHA extension support: 0 unknown, 1 absent, 2 present.
.section .data, align=8
support:
    .quad 0

.section .text, align=16

// Tests for the SHA extensions and byte shuffles of the processor.
fn detect() -> u64 {
    push rbx
    xor eax, eax
    xor ecx, ecx
    cpuid
    mov r8d, 1
    cmp eax, 7
    jb .store
    mov eax, 1
    xor ecx, ecx
    cpuid
    bt ecx, 9
    jnc .store
    mov eax, 7
    xor ecx, ecx
    cpuid
    bt ebx, 29
    jnc .store
    mov r8d, 2
.store:
    mov rax, r8
    mov [rip + @support], rax
    pop rbx
    ret
}

// SHA-256 compression with the SHA extensions. xmm1 holds the words ABEF and
// xmm2 the words CDGH, xmm3 to xmm6 the last sixteen words of the schedule.
fn blocks_wide(state: ptr, data: ptr, blocks: u64) -> void {
    lea rcx, [rip + @round_words]
    movdqu xmm10, [rip + @word_order]
    movdqu xmm1, [rdi]
    movdqu xmm2, [rdi + 16]
    movdqa xmm7, xmm1
    unpcklpd xmm1, xmm2
    unpckhpd xmm2, xmm7
    pshufd xmm1, xmm1, 0x1b
    pshufd xmm2, xmm2, 0xb1
.block:
    movdqa xmm8, xmm1
    movdqa xmm9, xmm2
    movdqu xmm3, [rsi]
    movdqu xmm4, [rsi + 16]
    movdqu xmm5, [rsi + 32]
    movdqu xmm6, [rsi + 48]
    pshufb xmm3, xmm10
    pshufb xmm4, xmm10
    pshufb xmm5, xmm10
    pshufb xmm6, xmm10
    add rsi, 64
    xor eax, eax
.words:
    cmp eax, 64
    jb .rounds
    // sha256msg1 xmm3, xmm4
    .byte 0x0f, 0x38, 0xcc, 0xdc
    movdqa xmm7, xmm5
    movss xmm7, xmm6
    pshufd xmm7, xmm7, 0x39
    paddd xmm3, xmm7
    // sha256msg2 xmm3, xmm6
    .byte 0x0f, 0x38, 0xcd, 0xde
.rounds:
    movdqa xmm7, xmm3
    movdqa xmm3, xmm4
    movdqa xmm4, xmm5
    movdqa xmm5, xmm6
    movdqa xmm6, xmm7
    movdqu xmm0, [rcx + rax]
    paddd xmm0, xmm6
    // sha256rnds2 xmm2, xmm1
    .byte 0x0f, 0x38, 0xcb, 0xd1
    pshufd xmm0, xmm0, 0x0e
    // sha256rnds2 xmm1, xmm2
    .byte 0x0f, 0x38, 0xcb, 0xca
    add eax, 16
    cmp eax, 256
    jb .words
    paddd xmm1, xmm8
    paddd xmm2, xmm9
    dec rdx
    jnz .block
    pshufd xmm1, xmm1, 0x1b
    pshufd xmm2, xmm2, 0x1b
    movdqa xmm7, xmm1
    unpcklpd xmm1, xmm2
    unpckhpd xmm7, xmm2
    movdqu [rdi], xmm1
    movdqu [rdi + 16], xmm7
    ret
}

// SHA-256 compression over whole 64-byte blocks.
.export fn __fol_rt_sha_blocks(state: ptr, data: ptr, blocks: u64) -> void {
    test rdx, rdx
    jz .empty
    mov rax, [rip + @support]
    test eax, eax
    jnz .known
    push rdi
    push rsi
    push rdx
    call @detect
    pop rdx
    pop rsi
    pop rdi
.known:
    cmp eax, 2
    jne .plain
    jmp @blocks_wide
.plain:
    jmp @__fol_rt_sha_plain
.empty:
    ret
}
