.arch x86_64
.abi sysv64

// Checksums, hashing and text codecs.

.section .rodata, align=16
nibble_mask:
    .quad 0x0f0f0f0f0f0f0f0f, 0x0f0f0f0f0f0f0f0f
nibble_nine:
    .quad 0x0909090909090909, 0x0909090909090909
nibble_letter:
    .quad 0x2727272727272727, 0x2727272727272727
nibble_zero:
    .quad 0x3030303030303030, 0x3030303030303030
hex_digits:
    .ascii "0123456789abcdef"
base64_digits:
    .ascii "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
hex_values:
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 255, 255, 255, 255, 255, 255
    .byte 255, 10, 11, 12, 13, 14, 15, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 10, 11, 12, 13, 14, 15, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
base64_values:
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 62, 255, 255, 255, 63
    .byte 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 255, 255, 255, 255, 255, 255
    .byte 255, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14
    .byte 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 255, 255, 255, 255, 255
    .byte 255, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40
    .byte 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
    .byte 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255
sha_round:
    .u32 0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5
    .u32 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174
    .u32 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da
    .u32 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967
    .u32 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85
    .u32 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070
    .u32 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3
    .u32 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
sha_init:
    .u32 0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19

.section .bss, align=16
crc_tables:
    .zero 8192
crc_ready:
    .zero 8

.section .text, align=16

.export fn fol_rt_fast_fnv1a_32(p: ptr, len: u64) -> i64 {
    sub rsp, 8
    call @__fol_rt_slice_len
    add rsp, 8
    mov rcx, rax
    mov eax, 0x811c9dc5
    test rcx, rcx
    jz .done
.byte:
    movzx edx, byte ptr [rdi]
    xor eax, edx
    imul eax, eax, 16777619
    inc rdi
    dec rcx
    jnz .byte
.done:
    ret
}

// Fills the eight slicing tables. Concurrent callers store identical values,
// and the ready flag is written last.
fn crc_prepare() -> void {
    lea r8, [rip + @crc_tables]
    xor ecx, ecx
.entry:
    mov eax, ecx
    mov edx, 8
.bit:
    mov r9d, eax
    and r9d, 1
    neg r9d
    and r9d, -306674912
    shr eax, 1
    xor eax, r9d
    dec edx
    jnz .bit
    mov [r8 + rcx*4], eax
    inc ecx
    cmp ecx, 256
    jb .entry
.derived:
    mov eax, [r8 + rcx*4 - 1024]
    movzx edx, al
    shr eax, 8
    xor eax, [r8 + rdx*4]
    mov [r8 + rcx*4], eax
    inc ecx
    cmp ecx, 2048
    jb .derived
    mov dword ptr [rip + @crc_ready], 1
    ret
}

.export fn fol_rt_fast_crc32(p: ptr, len: u64) -> i64 {
    push rbx
    call @__fol_rt_slice_len
    mov rsi, rax
    cmp dword ptr [rip + @crc_ready], 0
    jne .ready
    call @crc_prepare
.ready:
    lea r8, [rip + @crc_tables]
    mov eax, -1
.word:
    cmp rsi, 8
    jb .tail
    mov ecx, [rdi]
    mov edx, [rdi + 4]
    xor ecx, eax
    movzx ebx, cl
    mov eax, [r8 + rbx*4 + 7168]
    movzx ebx, ch
    xor eax, [r8 + rbx*4 + 6144]
    shr ecx, 16
    movzx ebx, cl
    xor eax, [r8 + rbx*4 + 5120]
    movzx ebx, ch
    xor eax, [r8 + rbx*4 + 4096]
    movzx ebx, dl
    xor eax, [r8 + rbx*4 + 3072]
    movzx ebx, dh
    xor eax, [r8 + rbx*4 + 2048]
    shr edx, 16
    movzx ebx, dl
    xor eax, [r8 + rbx*4 + 1024]
    movzx ebx, dh
    xor eax, [r8 + rbx*4]
    add rdi, 8
    sub rsi, 8
    jmp .word
.tail:
    test rsi, rsi
    jz .done
    movzx ecx, byte ptr [rdi]
    xor cl, al
    shr eax, 8
    xor eax, [r8 + rcx*4]
    inc rdi
    dec rsi
    jmp .tail
.done:
    not eax
    pop rbx
    ret
}

// Writes 8 lowercase hex digits of v at dst, most significant first.
fn put_hex32(v: u32, dst: ptr) -> void {
    lea rcx, [rip + @hex_digits]
    mov edx, 8
.digit:
    rol edi, 4
    mov eax, edi
    and eax, 15
    movzx eax, byte ptr [rcx + rax]
    mov byte ptr [rsi], al
    inc rsi
    dec edx
    jnz .digit
    ret
}

.export fn fol_rt_fast_crc32_hex(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rdx
    test rdx, rdx
    jz .done
    call @fol_rt_fast_crc32
    mov r12d, eax
    mov edi, 8
    call @__fol_rt_str_alloc
    mov [rbx], rax
    mov qword ptr [rbx + 8], 8
    mov edi, r12d
    mov rsi, rax
    call @put_hex32
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// SHA-256 compression over at least one 64-byte block.
//
// Frame: [0] message schedule, [256] state pointer, [264] remaining blocks.
.export fn __fol_rt_sha_plain(state: ptr, data: ptr, blocks: u64) -> void {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 280
    mov [rsp + 256], rdi
    mov [rsp + 264], rdx
    lea rbp, [rip + @sha_round]
.block:
    xor ecx, ecx
.load:
    mov eax, [rsi + rcx*4]
    bswap eax
    mov [rsp + rcx*4], eax
    inc ecx
    cmp ecx, 16
    jb .load
    add rsi, 64
.extend:
    mov eax, [rsp + rcx*4 - 60]
    mov edx, eax
    mov r8d, eax
    ror eax, 7
    ror edx, 18
    shr r8d, 3
    xor eax, edx
    xor eax, r8d
    mov edx, [rsp + rcx*4 - 8]
    mov r8d, edx
    mov r9d, edx
    ror edx, 17
    ror r8d, 19
    shr r9d, 10
    xor edx, r8d
    xor edx, r9d
    add eax, edx
    add eax, [rsp + rcx*4 - 64]
    add eax, [rsp + rcx*4 - 28]
    mov [rsp + rcx*4], eax
    inc ecx
    cmp ecx, 64
    jb .extend
    mov eax, [rdi]
    mov ebx, [rdi + 4]
    mov ecx, [rdi + 8]
    mov edx, [rdi + 12]
    mov r8d, [rdi + 16]
    mov r9d, [rdi + 20]
    mov r10d, [rdi + 24]
    mov r11d, [rdi + 28]
    xor r15d, r15d
.round:
    mov r12d, r8d
    mov r13d, r8d
    ror r12d, 6
    ror r13d, 11
    xor r12d, r13d
    ror r13d, 14
    xor r12d, r13d
    add r11d, r12d
    mov r12d, r9d
    xor r12d, r10d
    and r12d, r8d
    xor r12d, r10d
    add r11d, r12d
    add r11d, [rbp + r15*4]
    add r11d, [rsp + r15*4]
    add edx, r11d
    mov r12d, eax
    mov r13d, eax
    ror r12d, 2
    ror r13d, 13
    xor r12d, r13d
    ror r13d, 9
    xor r12d, r13d
    add r11d, r12d
    mov r12d, eax
    mov r13d, eax
    or r12d, ebx
    and r13d, ebx
    and r12d, ecx
    or r12d, r13d
    add r12d, r11d
    mov r11d, r10d
    mov r10d, r9d
    mov r9d, r8d
    mov r8d, edx
    mov edx, ecx
    mov ecx, ebx
    mov ebx, eax
    mov eax, r12d
    inc r15d
    cmp r15d, 64
    jb .round
    mov rdi, [rsp + 256]
    add [rdi], eax
    add [rdi + 4], ebx
    add [rdi + 8], ecx
    add [rdi + 12], edx
    add [rdi + 16], r8d
    add [rdi + 20], r9d
    add [rdi + 24], r10d
    add [rdi + 28], r11d
    dec qword ptr [rsp + 264]
    jnz .block
    add rsp, 280
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// Frame: [0] padded tail, [128] state.
.export fn fol_rt_fast_sha256_bytes_hex(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 168
    mov r13, rdx
    test rdx, rdx
    jz .done
    mov rbx, rdi
    call @__fol_rt_slice_len
    mov r12, rax
    lea rdi, [rsp + 128]
    lea rsi, [rip + @sha_init]
    mov edx, 32
    call @__fol_rt_memcpy
    lea rdi, [rsp + 128]
    mov rsi, rbx
    mov rdx, r12
    shr rdx, 6
    call @__fol_rt_sha_blocks
    xor eax, eax
.clear:
    mov qword ptr [rsp + rax*8], 0
    inc eax
    cmp eax, 16
    jb .clear
    mov rdx, r12
    and edx, 63
    mov rsi, rbx
    add rsi, r12
    sub rsi, rdx
    mov rdi, rsp
    call @__fol_rt_memcpy
    mov byte ptr [rsp + rdx], 0x80
    mov eax, 64
    mov ecx, 128
    cmp edx, 56
    cmovae eax, ecx
    mov rcx, r12
    shl rcx, 3
    bswap rcx
    mov [rsp + rax - 8], rcx
    mov edx, eax
    shr edx, 6
    lea rdi, [rsp + 128]
    mov rsi, rsp
    call @__fol_rt_sha_blocks
    mov edi, 64
    call @__fol_rt_str_alloc
    mov [r13], rax
    mov qword ptr [r13 + 8], 64
    mov r12, rax
    xor r14d, r14d
.word:
    mov edi, [rsp + r14*4 + 128]
    mov rsi, r12
    call @put_hex32
    add r12, 8
    inc r14d
    cmp r14d, 8
    jb .word
.done:
    add rsp, 168
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_fast_hex_encode(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    lea rdi, [rax + rax]
    mov [r13 + 8], rdi
    call @__fol_rt_str_alloc
    mov [r13], rax
    movdqu xmm4, [rip + @nibble_mask]
    movdqu xmm5, [rip + @nibble_nine]
    movdqu xmm6, [rip + @nibble_letter]
    movdqu xmm7, [rip + @nibble_zero]
.block:
    cmp r12, 16
    jb .tail
    movdqu xmm1, [rbx]
    movdqa xmm0, xmm1
    psrlw xmm0, 4
    pand xmm0, xmm4
    pand xmm1, xmm4
    movdqa xmm2, xmm0
    punpcklbw xmm0, xmm1
    punpckhbw xmm2, xmm1
    movdqa xmm1, xmm0
    movdqa xmm3, xmm2
    pcmpgtb xmm1, xmm5
    pcmpgtb xmm3, xmm5
    pand xmm1, xmm6
    pand xmm3, xmm6
    paddb xmm0, xmm7
    paddb xmm2, xmm7
    paddb xmm0, xmm1
    paddb xmm2, xmm3
    movdqu [rax], xmm0
    movdqu [rax + 16], xmm2
    add rbx, 16
    add rax, 32
    sub r12, 16
    jmp .block
.tail:
    lea rsi, [rip + @hex_digits]
.byte:
    test r12, r12
    jz .done
    movzx ecx, byte ptr [rbx]
    mov edx, ecx
    shr ecx, 4
    and edx, 15
    movzx ecx, byte ptr [rsi + rcx]
    movzx edx, byte ptr [rsi + rdx]
    mov byte ptr [rax], cl
    mov byte ptr [rax + 1], dl
    inc rbx
    add rax, 2
    dec r12
    jmp .byte
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

// Publishes a decoded payload, or the empty text when decoding failed (ok = 0)
// or the payload is not UTF-8.
fn publish_decoded(out: ptr, p: ptr, len: u64, ok: u32) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov [rbx], rsi
    mov [rbx + 8], rdx
    test ecx, ecx
    jz .reject
    mov rdi, rsi
    mov rsi, rdx
    call @__fol_rt_utf8_prefix
    cmp rax, r13
    je .done
.reject:
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_str_unalloc
    xor edi, edi
    call @__fol_rt_str_alloc
    mov [rbx], rax
    mov qword ptr [rbx + 8], 0
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_fast_hex_decode(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    shr r12, 1
    xor edi, edi
    test al, 1
    cmovz rdi, r12
    mov r12, rdi
    call @__fol_rt_str_alloc
    mov rsi, rax
    lea r8, [rip + @hex_values]
    xor ecx, ecx
.pair:
    cmp rcx, r12
    jae .decoded
    movzx eax, byte ptr [rbx + rcx*2]
    movzx edx, byte ptr [rbx + rcx*2 + 1]
    movzx eax, byte ptr [r8 + rax]
    movzx edx, byte ptr [r8 + rdx]
    mov edi, eax
    or edi, edx
    cmp edi, 16
    jae .malformed
    shl eax, 4
    or eax, edx
    mov byte ptr [rsi + rcx], al
    inc rcx
    jmp .pair
.malformed:
    xor ecx, ecx
    jmp .publish
.decoded:
    mov ecx, 1
.publish:
    mov rdi, r13
    mov rdx, r12
    call @publish_decoded
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_fast_base64_encode(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    add rax, 2
    xor edx, edx
    mov ecx, 3
    div rcx
    lea rdi, [rax*4]
    mov [r13 + 8], rdi
    call @__fol_rt_str_alloc
    mov [r13], rax
    mov rdi, rax
    lea rsi, [rip + @base64_digits]
.group:
    test r12, r12
    jz .done
    movzx eax, byte ptr [rbx]
    shl eax, 16
    cmp r12, 2
    jb .packed
    movzx ecx, byte ptr [rbx + 1]
    shl ecx, 8
    or eax, ecx
    cmp r12, 3
    jb .packed
    movzx ecx, byte ptr [rbx + 2]
    or eax, ecx
.packed:
    mov ecx, eax
    shr ecx, 18
    movzx ecx, byte ptr [rsi + rcx]
    mov byte ptr [rdi], cl
    mov ecx, eax
    shr ecx, 12
    and ecx, 63
    movzx ecx, byte ptr [rsi + rcx]
    mov byte ptr [rdi + 1], cl
    mov ecx, eax
    shr ecx, 6
    and ecx, 63
    movzx ecx, byte ptr [rsi + rcx]
    mov byte ptr [rdi + 2], cl
    and eax, 63
    movzx eax, byte ptr [rsi + rax]
    mov byte ptr [rdi + 3], al
    cmp r12, 3
    jb .pad
    add rbx, 3
    add rdi, 4
    sub r12, 3
    jmp .group
.pad:
    mov byte ptr [rdi + 3], 61
    cmp r12, 2
    jae .done
    mov byte ptr [rdi + 2], 61
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

// Decodes padded base64. Only the final group may be padded, with one or two
// signs; stray bits under the padding are ignored.
.export fn fol_rt_fast_base64_decode(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    xor edi, edi
    test al, 3
    cmovnz r12, rdi
    xor r14d, r14d
    test r12, r12
    jz .size
    cmp byte ptr [rbx + r12 - 1], 61
    jne .size
    inc r14
    cmp byte ptr [rbx + r12 - 2], 61
    jne .size
    inc r14
.size:
    mov rax, r12
    shr rax, 2
    lea r15, [rax + rax*2]
    sub r15, r14
    sub r12, r14
    mov rdi, r15
    call @__fol_rt_str_alloc
    mov rsi, rax
    mov r9, rax
    lea r8, [rip + @base64_values]
    xor eax, eax
    xor ecx, ecx
.sextet:
    test r12, r12
    jz .decoded
    movzx edx, byte ptr [rbx]
    movzx edx, byte ptr [r8 + rdx]
    cmp edx, 64
    jae .malformed
    inc rbx
    dec r12
    shl eax, 6
    or eax, edx
    add ecx, 6
    cmp ecx, 8
    jb .sextet
    sub ecx, 8
    mov edx, eax
    shr edx, cl
    mov byte ptr [r9], dl
    inc r9
    jmp .sextet
.malformed:
    xor ecx, ecx
    jmp .publish
.decoded:
    // The bits left over in the last digit have to be zero.
    mov edx, 1
    shl edx, cl
    dec edx
    test eax, edx
    jnz .malformed
    mov ecx, 1
.publish:
    mov rdi, r13
    mov rdx, r15
    call @publish_decoded
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// One SipHash round over the state in r8 to r11.
fn sip_round() -> void {
    add r8, r9
    rol r9, 13
    xor r9, r8
    rol r8, 32
    add r10, r11
    rol r11, 16
    xor r11, r10
    add r8, r11
    rol r11, 21
    xor r11, r8
    add r10, r9
    rol r9, 17
    xor r9, r10
    rol r10, 32
    ret
}

// SipHash-2-4 with a zero key.
.export fn fol_rt_hash_bytes(p: ptr, len: u64) -> i64 {
    sub rsp, 8
    call @__fol_rt_slice_len
    mov rsi, rax
    mov rdx, rax
    shl rdx, 56
    mov r8, 0x736f6d6570736575
    mov r9, 0x646f72616e646f6d
    mov r10, 0x6c7967656e657261
    mov r11, 0x7465646279746573
.word:
    cmp rsi, 8
    jb .tail
    mov rax, [rdi]
    xor r11, rax
    call @sip_round
    call @sip_round
    xor r8, rax
    add rdi, 8
    sub rsi, 8
    jmp .word
.tail:
    test rsi, rsi
    jz .final
    dec rsi
    movzx eax, byte ptr [rdi + rsi]
    lea ecx, [rsi*8]
    shl rax, cl
    or rdx, rax
    jmp .tail
.final:
    xor r11, rdx
    call @sip_round
    call @sip_round
    xor r8, rdx
    xor r10, 0xff
    call @sip_round
    call @sip_round
    call @sip_round
    call @sip_round
    mov rax, r8
    xor rax, r9
    xor rax, r10
    xor rax, r11
    add rsp, 8
    ret
}
