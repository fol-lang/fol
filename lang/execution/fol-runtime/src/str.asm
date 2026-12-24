.arch x86_64
.abi sysv64

// Text primitives and the fol_rt_str_* / fol_rt_chr_* / fol_rt_cstr_* surface.
// A text value is {ptr, len}: immutable UTF-8 bytes with no terminator.

.section .rodata, align=16
ascii_bytes:
    .byte 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
    .byte 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
    .byte 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47
    .byte 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63
    .byte 64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79
    .byte 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95
    .byte 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111
    .byte 112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127
width_ranges:
    .u32 0x0300, 0x036f, 0
    .u32 0x0483, 0x0489, 0
    .u32 0x0591, 0x05bd, 0
    .u32 0x0610, 0x061a, 0
    .u32 0x064b, 0x065f, 0
    .u32 0x0670, 0x0670, 0
    .u32 0x06d6, 0x06dc, 0
    .u32 0x0e31, 0x0e31, 0
    .u32 0x0e34, 0x0e3a, 0
    .u32 0x0e47, 0x0e4e, 0
    .u32 0x1100, 0x115f, 2
    .u32 0x1ab0, 0x1aff, 0
    .u32 0x1dc0, 0x1dff, 0
    .u32 0x200b, 0x200f, 0
    .u32 0x20d0, 0x20f0, 0
    .u32 0x2e80, 0x303e, 2
    .u32 0x3041, 0x4dbf, 2
    .u32 0x4e00, 0xa4cf, 2
    .u32 0xac00, 0xd7a3, 2
    .u32 0xf900, 0xfaff, 2
    .u32 0xfe00, 0xfe0f, 0
    .u32 0xfe10, 0xfe19, 2
    .u32 0xfe20, 0xfe2f, 0
    .u32 0xfe30, 0xfe6f, 2
    .u32 0xff00, 0xff60, 2
    .u32 0xffe0, 0xffe6, 2
    .u32 0x1f300, 0x1f64f, 2
    .u32 0x1f900, 0x1f9ff, 2
    .u32 0x20000, 0x2fffd, 2
    .u32 0x30000, 0x3fffd, 2
    .u32 0xffffffff, 0xffffffff, 1
msg_strlen:
    .ascii "fol runtime fault: string length overflow"
    .byte 0
msg_cstr_null:
    .ascii "fol runtime fault: foreign string pointer was null"
    .byte 0
msg_cstr_nul:
    .ascii "fol runtime fault: foreign string contains interior NUL byte"
    .byte 0
msg_vec_align:
    .ascii "fol runtime fault: unaligned vector pointer"
    .byte 0
msg_vec_len:
    .ascii "fol runtime fault: vector length overflow"
    .byte 0
msg_char_oob:
    .ascii "fol runtime fault: char index out of bounds: the char len is "
    .byte 0

.section .text, align=16

// Reports a text length that does not fit in isize.
.export fn __fol_rt_fault_strlen() -> void {
    lea rdi, [rip + @msg_strlen]
    jmp @__fol_rt_fault
}

// Copies n bytes between non-overlapping buffers. Preserves rdx.
.export fn __fol_rt_memcpy(dst: ptr, src: ptr, n: u64) -> void {
    cmp rdx, 16
    jb .below16
    movdqu xmm1, [rsi + rdx - 16]
    lea rcx, [rdi + rdx - 16]
.wide:
    lea rax, [rdi + 64]
    cmp rax, rcx
    ja .block
    movdqu xmm0, [rsi]
    movdqu [rdi], xmm0
    movdqu xmm0, [rsi + 16]
    movdqu [rdi + 16], xmm0
    movdqu xmm0, [rsi + 32]
    movdqu [rdi + 32], xmm0
    movdqu xmm0, [rsi + 48]
    movdqu [rdi + 48], xmm0
    add rsi, 64
    mov rdi, rax
    jmp .wide
.block:
    movdqu xmm0, [rsi]
    movdqu [rdi], xmm0
    add rsi, 16
    add rdi, 16
    cmp rdi, rcx
    jb .block
    movdqu [rcx], xmm1
    ret
.below16:
    cmp rdx, 8
    jb .below8
    mov rax, [rsi]
    mov rcx, [rsi + rdx - 8]
    mov [rdi], rax
    mov [rdi + rdx - 8], rcx
    ret
.below8:
    cmp rdx, 4
    jb .below4
    mov eax, [rsi]
    mov ecx, [rsi + rdx - 4]
    mov [rdi], eax
    mov [rdi + rdx - 4], ecx
    ret
.below4:
    test rdx, rdx
    jz .done
    movzx eax, byte ptr [rsi]
    movzx ecx, byte ptr [rsi + rdx - 1]
    mov byte ptr [rdi], al
    mov byte ptr [rdi + rdx - 1], cl
    cmp rdx, 3
    jb .done
    movzx eax, byte ptr [rsi + 1]
    mov byte ptr [rdi + 1], al
.done:
    ret
}

// Returns 1 when n bytes at a and b are identical.
.export fn __fol_rt_memeq(a: ptr, b: ptr, n: u64) -> u32 {
.block:
    cmp rdx, 16
    jb .tail
    movdqu xmm0, [rdi]
    movdqu xmm1, [rsi]
    pcmpeqb xmm0, xmm1
    pmovmskb eax, xmm0
    cmp eax, 0xffff
    jne .differ
    add rdi, 16
    add rsi, 16
    sub rdx, 16
    jmp .block
.tail:
    test rdx, rdx
    jz .same
    movzx eax, byte ptr [rdi]
    cmp al, byte ptr [rsi]
    jne .differ
    inc rdi
    inc rsi
    dec rdx
    jmp .tail
.same:
    mov eax, 1
    ret
.differ:
    xor eax, eax
    ret
}

// Usable length of a borrowed text argument. Preserves everything but rax.
.export fn __fol_rt_slice_len(p: ptr, len: u64) -> u64 {
    xor eax, eax
    test rdi, rdi
    jz .done
    mov rax, rsi
    test rax, rax
    js .overflow
.done:
    ret
.overflow:
    jmp @__fol_rt_fault_strlen
}

// Returns a payload that was never published.
.export fn __fol_rt_str_unalloc(p: ptr, len: u64) -> void {
    jmp @fol_rt_str_release
}

// Stores a fresh copy of p[0..len] into the text slot out.
.export fn __fol_rt_str_set(out: ptr, p: ptr, len: u64) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rdi, rdx
    call @__fol_rt_str_alloc
    mov [rbx], rax
    mov [rbx + 8], r13
    mov rdi, rax
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    pop r13
    pop r12
    pop rbx
    ret
}

// Returns 1 when every byte is below 0x80.
.export fn __fol_rt_is_ascii(p: ptr, len: u64) -> u32 {
    lea rcx, [rdi + rsi]
    cmp rsi, 16
    jb .tail
    lea rdx, [rcx - 16]
.block:
    movdqu xmm0, [rdi]
    pmovmskb eax, xmm0
    test eax, eax
    jnz .no
    add rdi, 16
    cmp rdi, rdx
    jbe .block
.tail:
    cmp rdi, rcx
    jae .yes
    cmp byte ptr [rdi], 0
    jl .no
    inc rdi
    jmp .tail
.yes:
    mov eax, 1
    ret
.no:
    xor eax, eax
    ret
}

// Decodes one character from rem >= 1 bytes: eax = code point, edx = bytes
// consumed, ecx = 1 for a malformed sequence, which decodes to U+FFFD and
// consumes its maximal valid prefix. Touches only rax, rcx, rdx, r8 and r9.
.export fn __fol_rt_utf8_next(p: ptr, rem: u64) -> u32 {
    movzx eax, byte ptr [rdi]
    mov edx, 1
    xor ecx, ecx
    cmp eax, 0x80
    jb .done
    cmp eax, 0xc2
    jb .bad
    cmp rsi, 2
    jb .bad
    movzx r8d, byte ptr [rdi + 1]
    xor r8d, 0x80
    cmp r8d, 0x40
    jae .bad
    cmp eax, 0xe0
    jb .two
    cmp eax, 0xf0
    jb .three
    cmp eax, 0xf5
    jae .bad
    and eax, 7
    shl eax, 6
    or eax, r8d
    lea r9d, [rax - 0x10]
    cmp r9d, 0x100
    jae .bad
    mov edx, 2
    cmp rsi, 3
    jb .bad
    movzx r8d, byte ptr [rdi + 2]
    xor r8d, 0x80
    cmp r8d, 0x40
    jae .bad
    shl eax, 6
    or eax, r8d
    mov edx, 3
    cmp rsi, 4
    jb .bad
    movzx r8d, byte ptr [rdi + 3]
    xor r8d, 0x80
    cmp r8d, 0x40
    jae .bad
    shl eax, 6
    or eax, r8d
    mov edx, 4
    ret
.two:
    and eax, 0x1f
    shl eax, 6
    or eax, r8d
    mov edx, 2
    ret
.three:
    and eax, 0xf
    shl eax, 6
    or eax, r8d
    cmp eax, 0x20
    jb .bad
    lea r9d, [rax - 0x360]
    cmp r9d, 0x20
    jb .bad
    mov edx, 2
    cmp rsi, 3
    jb .bad
    movzx r8d, byte ptr [rdi + 2]
    xor r8d, 0x80
    cmp r8d, 0x40
    jae .bad
    shl eax, 6
    or eax, r8d
    mov edx, 3
    ret
.bad:
    mov eax, 0xfffd
    mov ecx, 1
.done:
    ret
}

// Length of the longest well-formed UTF-8 prefix.
.export fn __fol_rt_utf8_prefix(p: ptr, len: u64) -> u64 {
    // A short text without a wide character is whole.
    cmp rsi, 16
    jae .long
    cmp rsi, 8
    jb .below_8
    mov rax, [rdi]
    or rax, [rdi + rsi - 8]
    mov rcx, 0x8080808080808080
    test rax, rcx
    jnz .long
    mov rax, rsi
    ret
.below_8:
    cmp rsi, 4
    jb .below_4
    mov eax, [rdi]
    or eax, [rdi + rsi - 4]
    test eax, 0x80808080
    jnz .long
    mov rax, rsi
    ret
.below_4:
    mov rax, rsi
    test rsi, rsi
    jz .none
    mov rcx, rsi
    shr rcx, 1
    movzx edx, byte ptr [rdi]
    or dl, byte ptr [rdi + rcx]
    or dl, byte ptr [rdi + rsi - 1]
    test dl, 0x80
    jnz .long
.none:
    ret
.long:
    sub rsp, 8
    mov r11, rdi
    lea r10, [rdi + rsi]
.scan:
    cmp rsi, 64
    jb .block
    movdqu xmm0, [rdi]
    movdqu xmm1, [rdi + 16]
    movdqu xmm2, [rdi + 32]
    movdqu xmm3, [rdi + 48]
    por xmm0, xmm1
    por xmm2, xmm3
    por xmm0, xmm2
    pmovmskb eax, xmm0
    test eax, eax
    jnz .block
    add rdi, 64
    sub rsi, 64
    jmp .scan
.block:
    cmp rsi, 16
    jb .short
    movdqu xmm0, [rdi]
    pmovmskb eax, xmm0
    test eax, eax
    jnz .found
    add rdi, 16
    sub rsi, 16
    jmp .block
.found:
    bsf eax, eax
    add rdi, rax
    sub rsi, rax
.wide:
    cmp rsi, 2
    jb .any
    movzx eax, word ptr [rdi]
    mov ecx, eax
    and ecx, 0xc0e0
    cmp ecx, 0x80c0
    jne .any
    test eax, 0x1e
    jz .any
    add rdi, 2
    sub rsi, 2
    jz .end
    cmp byte ptr [rdi], 0
    jl .wide
    jmp .scan
.any:
    call @__fol_rt_utf8_next
    test ecx, ecx
    jnz .end
    add rdi, rdx
    sub rsi, rdx
    jz .end
    cmp byte ptr [rdi], 0
    jl .wide
    jmp .scan
.short:
    cmp rsi, 8
    jb .few
    mov rax, [rdi]
    mov rcx, 0x8080808080808080
    test rax, rcx
    jnz .byte
    add rdi, 8
    sub rsi, 8
.few:
    // The last bytes, read with those before them if there are any.
    mov rcx, r10
    sub rcx, r11
    cmp rcx, 8
    jb .byte
    test rsi, rsi
    jz .end
    mov rax, [r10 - 8]
    mov ecx, 8
    sub ecx, esi
    shl ecx, 3
    shr rax, cl
    mov rcx, 0x8080808080808080
    test rax, rcx
    jnz .byte
    mov rdi, r10
    jmp .end
.byte:
    test rsi, rsi
    jz .end
    cmp byte ptr [rdi], 0
    jl .wide
    inc rdi
    dec rsi
    jmp .byte
.end:
    mov rax, rdi
    sub rax, r11
    add rsp, 8
    ret
}

// Maps a non-scalar code to U+FFFD.
.export fn __fol_rt_decode_char(c: u32) -> u32 {
    mov eax, edi
    lea ecx, [rdi - 0xd800]
    cmp ecx, 0x800
    jb .bad
    cmp eax, 0x110000
    jae .bad
    ret
.bad:
    mov eax, 0xfffd
    ret
}

// Encodes a scalar value at buf and returns the byte count.
.export fn __fol_rt_utf8_encode(c: u32, buf: ptr) -> u64 {
    mov ecx, edi
    cmp edi, 0x80
    jae .two
    mov byte ptr [rsi], cl
    mov eax, 1
    ret
.two:
    and ecx, 0x3f
    or ecx, 0x80
    mov edx, edi
    shr edx, 6
    cmp edi, 0x800
    jae .three
    or edx, 0xc0
    mov byte ptr [rsi], dl
    mov byte ptr [rsi + 1], cl
    mov eax, 2
    ret
.three:
    and edx, 0x3f
    or edx, 0x80
    mov eax, edi
    shr eax, 12
    cmp edi, 0x10000
    jae .four
    or eax, 0xe0
    mov byte ptr [rsi], al
    mov byte ptr [rsi + 1], dl
    mov byte ptr [rsi + 2], cl
    mov eax, 3
    ret
.four:
    and eax, 0x3f
    or eax, 0x80
    shr edi, 18
    or edi, 0xf0
    mov byte ptr [rsi], dil
    mov byte ptr [rsi + 1], al
    mov byte ptr [rsi + 2], dl
    mov byte ptr [rsi + 3], cl
    mov eax, 4
    ret
}

// Views p[0..len] as valid UTF-8 through out = {ptr, len, owned capacity}.
// Malformed input is copied with U+FFFD substitutions into an owned block.
.export fn __fol_rt_text(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    mov rbx, rdx
    call @__fol_rt_slice_len
    mov [rbx], rdi
    mov [rbx + 8], rax
    mov qword ptr [rbx + 16], 0
    mov rsi, rax
    call @__fol_rt_str_whole
    cmp rax, [rbx + 8]
    jne .malformed
    pop rbx
    ret
.malformed:
    mov rdi, rbx
    pop rbx
    jmp @repair
}

// Gives a view a block of its own without the malformed parts.
fn repair(view: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov r13, rdi
    mov rbx, [r13]
    mov r12, [r13 + 8]
    lea rdi, [r12 + r12*2]
    mov [r13 + 16], rdi
    mov esi, 1
    call @fol_rt_alloc
    mov [r13], rax
    mov r14, rax
.char:
    test r12, r12
    jz .finish
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    test ecx, ecx
    jnz .replace
    sub r12, rdx
.copy:
    movzx eax, byte ptr [rbx]
    mov byte ptr [r14], al
    inc rbx
    inc r14
    dec edx
    jnz .copy
    jmp .char
.replace:
    mov byte ptr [r14], 0xef
    mov byte ptr [r14 + 1], 0xbf
    mov byte ptr [r14 + 2], 0xbd
    add r14, 3
    add rbx, rdx
    sub r12, rdx
    jmp .char
.finish:
    sub r14, [r13]
    mov [r13 + 8], r14
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Releases the block owned by a __fol_rt_text view, if any.
.export fn __fol_rt_text_free(view: ptr) -> void {
    mov rsi, [rdi + 16]
    test rsi, rsi
    jz .done
    mov rdi, [rdi]
    mov edx, 1
    jmp @fol_rt_free
.done:
    ret
}

// Unicode White_Space membership. Preserves everything but rax.
.export fn __fol_rt_is_space(c: u32) -> u32 {
    cmp edi, 0x20
    je .yes
    lea eax, [rdi - 9]
    cmp eax, 5
    jb .yes
    cmp edi, 0x85
    jb .no
    je .yes
    cmp edi, 0xa0
    je .yes
    cmp edi, 0x1680
    je .yes
    lea eax, [rdi - 0x2000]
    cmp eax, 11
    jb .yes
    lea eax, [rdi - 0x2028]
    cmp eax, 2
    jb .yes
    cmp edi, 0x202f
    je .yes
    cmp edi, 0x205f
    je .yes
    cmp edi, 0x3000
    je .yes
.no:
    xor eax, eax
    ret
.yes:
    mov eax, 1
    ret
}

// Strips White_Space from both ends of valid UTF-8: rax = start, rdx = length.
.export fn __fol_rt_trim(p: ptr, len: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
.front:
    test r12, r12
    jz .done
    movzx eax, byte ptr [rbx]
    sub eax, 0x21
    cmp eax, 0x5e
    jb .back
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    mov edi, eax
    call @__fol_rt_is_space
    test eax, eax
    jz .back
    add rbx, rdx
    sub r12, rdx
    jmp .front
.back:
    lea rdi, [rbx + r12]
    movzx eax, byte ptr [rdi - 1]
    sub eax, 0x21
    cmp eax, 0x5e
    jb .done
    xor esi, esi
.step:
    dec rdi
    inc rsi
    movzx eax, byte ptr [rdi]
    and eax, 0xc0
    cmp eax, 0x80
    je .step
    call @__fol_rt_utf8_next
    mov edi, eax
    call @__fol_rt_is_space
    test eax, eax
    jz .done
    sub r12, rdx
    jmp .back
.done:
    mov rax, rbx
    mov rdx, r12
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// First offset of n[0..nlen] in h[0..hlen], or -1. Candidates are filtered 16
// at a time on the first and last needle bytes.
.export fn __fol_rt_find(h: ptr, hlen: u64, n: ptr, nlen: u64) -> i64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 8
    xor eax, eax
    test rcx, rcx
    jz .ret
    mov rbx, rdi
    mov r12, rdx
    mov r13, rcx
    mov r14, rsi
    sub r14, rcx
    jb .none
    xor r15d, r15d
    movzx eax, byte ptr [r12]
    movd xmm2, eax
    punpcklbw xmm2, xmm2
    pshuflw xmm2, xmm2, 0
    pshufd xmm2, xmm2, 0
    movzx eax, byte ptr [r12 + r13 - 1]
    movd xmm3, eax
    punpcklbw xmm3, xmm3
    pshuflw xmm3, xmm3, 0
    pshufd xmm3, xmm3, 0
.block:
    lea rax, [r15 + 47]
    cmp rax, r14
    ja .narrow
    lea rcx, [rbx + r15]
    movdqu xmm0, [rcx]
    movdqu xmm1, [rcx + r13 - 1]
    pcmpeqb xmm0, xmm2
    pcmpeqb xmm1, xmm3
    pand xmm0, xmm1
    movdqu xmm4, [rcx + 16]
    movdqu xmm1, [rcx + r13 + 15]
    pcmpeqb xmm4, xmm2
    pcmpeqb xmm1, xmm3
    pand xmm4, xmm1
    movdqu xmm5, [rcx + 32]
    movdqu xmm1, [rcx + r13 + 31]
    pcmpeqb xmm5, xmm2
    pcmpeqb xmm1, xmm3
    pand xmm5, xmm1
    por xmm4, xmm0
    por xmm4, xmm5
    pmovmskb eax, xmm4
    test eax, eax
    jnz .narrow
    add r15, 48
    jmp .block
.narrow:
    lea rax, [r15 + 15]
    cmp rax, r14
    ja .single
    lea rcx, [rbx + r15]
    movdqu xmm0, [rcx]
    movdqu xmm1, [rcx + r13 - 1]
    pcmpeqb xmm0, xmm2
    pcmpeqb xmm1, xmm3
    pand xmm0, xmm1
    pmovmskb ebp, xmm0
.bits:
    test ebp, ebp
    jz .advance
    bsf eax, ebp
    lea rdi, [rbx + r15]
    add rdi, rax
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memeq
    test eax, eax
    jnz .bit_hit
    lea eax, [rbp - 1]
    and ebp, eax
    jmp .bits
.bit_hit:
    bsf eax, ebp
    add rax, r15
    jmp .ret
.advance:
    add r15, 16
    jmp .block
.single:
    cmp r15, r14
    ja .none
    lea rdi, [rbx + r15]
    movzx eax, byte ptr [r12]
    cmp al, byte ptr [rdi]
    jne .next
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memeq
    test eax, eax
    jnz .single_hit
.next:
    inc r15
    jmp .single
.single_hit:
    mov rax, r15
    jmp .ret
.none:
    mov rax, -1
.ret:
    add rsp, 8
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// Validates a vector header holding elem_size-byte elements: rax = data, rdx =
// element count, zero for a null header or buffer.
.export fn __fol_rt_vec_slice(vec: ptr, elem_size: u64) -> ptr {
    xor eax, eax
    xor edx, edx
    test rdi, rdi
    jz .done
    mov rax, [rdi]
    test rax, rax
    jz .done
    mov rcx, [rdi + 8]
    test rcx, rcx
    jz .done
    // Elements are aligned to their size, up to eight bytes.
    lea r8, [rsi - 1]
    and r8, 7
    test r8, rax
    jnz .unaligned
    mov r8, rax
    mov rax, rcx
    mul rsi
    jo .overflow
    test rax, rax
    js .overflow
    mov rax, r8
    mov rdx, rcx
.done:
    ret
.unaligned:
    lea rdi, [rip + @msg_vec_align]
    jmp @__fol_rt_fault
.overflow:
    lea rdi, [rip + @msg_vec_len]
    jmp @__fol_rt_fault
}

.export fn fol_rt_str_concat(a: ptr, a_len: u64, b: ptr, b_len: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    test r8, r8
    jz .done
    mov rbx, rdi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    call @__fol_rt_slice_len
    mov r12, rax
    mov rdi, r13
    mov rsi, r14
    call @__fol_rt_slice_len
    mov r14, rax
    lea rdi, [r12 + r14]
    mov [r15 + 8], rdi
    call @__fol_rt_str_alloc
    mov [r15], rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    mov rdi, [r15]
    add rdi, r12
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_cmp(a: ptr, a_len: u64, b: ptr, b_len: u64) -> i64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rdi
    call @__fol_rt_slice_len
    mov r12, rax
    mov rdi, rdx
    mov rsi, rcx
    call @__fol_rt_slice_len
    mov rsi, rdi
    mov rdi, rbx
    mov r8, rax
    mov rcx, r12
    cmp rcx, r8
    jbe .scan
    mov rcx, r8
.scan:
    cmp rcx, 16
    jb .tail
    movdqu xmm0, [rdi]
    movdqu xmm1, [rsi]
    pcmpeqb xmm0, xmm1
    pmovmskb eax, xmm0
    cmp eax, 0xffff
    jne .tail
    add rdi, 16
    add rsi, 16
    sub rcx, 16
    jmp .scan
.tail:
    test rcx, rcx
    jz .lengths
    movzx eax, byte ptr [rdi]
    cmp al, byte ptr [rsi]
    jne .decide
    inc rdi
    inc rsi
    dec rcx
    jmp .tail
.lengths:
    cmp r12, r8
    jne .decide
    xor eax, eax
    jmp .done
.decide:
    mov rax, -1
    jb .done
    mov eax, 1
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_eq(a: ptr, a_len: u64, b: ptr, b_len: u64) -> u8 {
    sub rsp, 8
    call @__fol_rt_slice_len
    mov r8, rdi
    mov r9, rax
    mov rdi, rdx
    mov rsi, rcx
    call @__fol_rt_slice_len
    cmp rax, r9
    jne .differ
    mov rsi, rdi
    mov rdi, r8
    mov rdx, rax
    add rsp, 8
    jmp @__fol_rt_memeq
.differ:
    xor eax, eax
    add rsp, 8
    ret
}

// Accumulates every byte difference before deciding, so the running time
// depends only on the lengths.
.export fn fol_rt_bytes_equal_ct(a: ptr, a_len: u64, b: ptr, b_len: u64) -> u8 {
    sub rsp, 8
    call @__fol_rt_slice_len
    mov r8, rdi
    mov r9, rax
    mov rdi, rdx
    mov rsi, rcx
    call @__fol_rt_slice_len
    add rsp, 8
    cmp rax, r9
    jne .differ
    xor edx, edx
.word:
    cmp r9, 8
    jb .byte
    mov rax, [rdi]
    xor rax, [r8]
    or rdx, rax
    add rdi, 8
    add r8, 8
    sub r9, 8
    jmp .word
.byte:
    test r9, r9
    jz .decide
    movzx eax, byte ptr [rdi]
    xor al, byte ptr [r8]
    or rdx, rax
    inc rdi
    inc r8
    dec r9
    jmp .byte
.decide:
    xor eax, eax
    test rdx, rdx
    sete al
    ret
.differ:
    xor eax, eax
    ret
}

// Characters in the text, counting each malformed sequence once. Well-formed
// text is counted as total bytes minus continuation bytes, a word at a time.
.export fn fol_rt_str_char_len(p: ptr, len: u64) -> i64 {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    call @__fol_rt_slice_len
    mov r12, rax
    mov rsi, rax
    call @__fol_rt_str_whole
    xor r13d, r13d
    cmp rax, r12
    jne .malformed
    mov r8, 0x0101010101010101
.word:
    cmp r12, 8
    jb .byte
    mov rax, [rbx]
    mov rcx, rax
    shr rax, 7
    shr rcx, 6
    not rcx
    and rax, rcx
    and rax, r8
    imul rax, r8
    shr rax, 56
    add r13, 8
    sub r13, rax
    add rbx, 8
    sub r12, 8
    jmp .word
.byte:
    test r12, r12
    jz .done
    movzx eax, byte ptr [rbx]
    and eax, 0xc0
    xor ecx, ecx
    cmp eax, 0x80
    setne cl
    add r13, rcx
    inc rbx
    dec r12
    jmp .byte
.malformed:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    inc r13
    add rbx, rdx
    sub r12, rdx
    jnz .malformed
.done:
    mov rax, r13
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_chr_width(c: u32) -> i64 {
    lea eax, [rdi - 0x20]
    cmp eax, 0x5f
    jb .one
    cmp edi, 0xa0
    jb .zero
    lea rcx, [rip + @width_ranges]
.range:
    cmp edi, [rcx]
    jb .one
    cmp edi, [rcx + 4]
    jbe .hit
    add rcx, 12
    jmp .range
.hit:
    mov eax, [rcx + 8]
    ret
.one:
    mov eax, 1
    ret
.zero:
    xor eax, eax
    ret
}

.export fn fol_rt_str_width(p: ptr, len: u64) -> i64 {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    call @__fol_rt_slice_len
    mov r12, rax
    xor r13d, r13d
.char:
    test r12, r12
    jz .done
    movzx eax, byte ptr [rbx]
    lea ecx, [rax - 0x20]
    cmp ecx, 0x5f
    jae .decode
    inc r13
    inc rbx
    dec r12
    jmp .char
.decode:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    mov edi, eax
    call @fol_rt_chr_width
    add r13, rax
    jmp .char
.done:
    mov rax, r13
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_chr_is_space(c: u32) -> u8 {
    sub rsp, 8
    call @__fol_rt_is_space
    add rsp, 8
    ret
}

// Byte range [start, start + count) with both ends moved forward to character
// boundaries.
.export fn fol_rt_str_sub(p: ptr, len: u64, start: i64, count: i64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    sub rsp, 32
    test r8, r8
    jz .done
    mov rbx, r8
    xor eax, eax
    mov r12, rdx
    test r12, r12
    cmovs r12, rax
    mov r13, rcx
    test r13, r13
    cmovs r13, rax
    mov rdx, rsp
    call @__fol_rt_text
    mov rsi, [rsp]
    mov rcx, [rsp + 8]
    add r13, r12
    cmp r12, rcx
    cmova r12, rcx
.snap_start:
    cmp r12, rcx
    jae .bound_end
    movzx eax, byte ptr [rsi + r12]
    and eax, 0xc0
    cmp eax, 0x80
    jne .bound_end
    inc r12
    jmp .snap_start
.bound_end:
    cmp r13, rcx
    cmova r13, rcx
    cmp r13, r12
    cmovb r13, r12
.snap_end:
    cmp r13, rcx
    jae .store
    movzx eax, byte ptr [rsi + r13]
    and eax, 0xc0
    cmp eax, 0x80
    jne .store
    inc r13
    jmp .snap_end
.store:
    mov rdi, rbx
    add rsi, r12
    mov rdx, r13
    sub rdx, r12
    call @__fol_rt_str_set
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 32
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_char(p: ptr, len: u64, idx: i64) -> u32 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 16
    mov r14, rdi
    mov rbx, rdi
    mov r13, rdx
    mov [rsp], rdx
    call @__fol_rt_slice_len
    mov r12, rax
    mov r15, rax
    test r13, r13
    js .oob
    mov rsi, r12
    call @__fol_rt_is_ascii
    test eax, eax
    jz .wide
    cmp r13, r12
    jae .oob
    movzx eax, byte ptr [rbx + r13]
    jmp .done
.wide:
    test r12, r12
    jz .oob
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    test r13, r13
    jz .done
    dec r13
    add rbx, rdx
    sub r12, rdx
    jmp .wide
.oob:
    mov rdi, r14
    mov rsi, r15
    call @fol_rt_str_char_len
    lea rdi, [rip + @msg_char_oob]
    mov rsi, rax
    mov rdx, [rsp]
    call @__fol_rt_fault_index
.done:
    add rsp, 16
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Byte offset of character idx in the text; the character count itself maps to
// the end, anything beyond to -1.
.export fn fol_rt_str_char_index(p: ptr, len: u64, char_idx: i64) -> i64 {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, rdi
    mov r13, rdx
    call @__fol_rt_slice_len
    mov r12, rax
    xor r14d, r14d
    test r13, r13
    js .none
.char:
    test r13, r13
    jz .found
    test r12, r12
    jz .none
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    dec r13
    test ecx, ecx
    jz .advance
    mov edx, 3
.advance:
    add r14, rdx
    jmp .char
.none:
    mov r14, -1
.found:
    mov rax, r14
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_byte(p: ptr, len: u64, idx: i64) -> i64 {
    sub rsp, 8
    call @__fol_rt_slice_len
    add rsp, 8
    cmp rdx, rax
    jae .none
    movzx eax, byte ptr [rdi + rdx]
    ret
.none:
    mov rax, -1
    ret
}

.export fn fol_rt_byte_to_str(b: i64, out: ptr) -> void {
    test rsi, rsi
    jz .done
    xor eax, eax
    xor ecx, ecx
    cmp rdi, 128
    jae .store
    mov rax, rdi
    mov ecx, 1
.store:
    lea rdx, [rip + @ascii_bytes]
    add rax, rdx
    mov [rsi], rax
    mov [rsi + 8], rcx
.done:
    ret
}

.export fn fol_rt_chr_to_str(c: u32, out: ptr) -> void {
    push rbx
    sub rsp, 16
    mov rbx, rsi
    test rsi, rsi
    jz .done
    call @__fol_rt_decode_char
    mov edi, eax
    cmp eax, 128
    jb .ascii
    mov rsi, rsp
    call @__fol_rt_utf8_encode
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_str_set
    jmp .done
.ascii:
    mov rsi, rbx
    call @fol_rt_byte_to_str
.done:
    add rsp, 16
    pop rbx
    ret
}

.export fn fol_rt_str_find(h: ptr, h_len: u64, n: ptr, n_len: u64) -> i64 {
    sub rsp, 8
    xor r8d, r8d
    call @fol_rt_str_find_from
    add rsp, 8
    ret
}

// Searches from byte offset start, which must fall on a character boundary.
.export fn fol_rt_str_find_from(h: ptr, h_len: u64, n: ptr, n_len: u64, start: i64) -> i64 {
    push rbx
    push r12
    push r13
    sub rsp, 48
    mov rax, -1
    mov rbx, r8
    test r8, r8
    js .done
    mov r12, rdx
    mov r13, rcx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, r12
    mov rsi, r13
    lea rdx, [rsp + 24]
    call @__fol_rt_text
    mov r12, -1
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    cmp rbx, rsi
    ja .release
    je .search
    movzx eax, byte ptr [rdi + rbx]
    and eax, 0xc0
    cmp eax, 0x80
    je .release
.search:
    add rdi, rbx
    sub rsi, rbx
    mov rdx, [rsp + 24]
    mov rcx, [rsp + 32]
    call @__fol_rt_find
    test rax, rax
    js .release
    lea r12, [rax + rbx]
.release:
    mov rdi, rsp
    call @__fol_rt_text_free
    lea rdi, [rsp + 24]
    call @__fol_rt_text_free
    mov rax, r12
.done:
    add rsp, 48
    pop r13
    pop r12
    pop rbx
    ret
}

// Replaces every non-overlapping match, left to right. The first pass counts
// matches to size the result, the second one writes it.
.export fn fol_rt_str_replace(s: ptr, s_len: u64, f: ptr, f_len: u64, t: ptr, t_len: u64, out: ptr) -> void {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 88
    mov rbp, $out
    test rbp, rbp
    jz .done
    mov rbx, rdx
    mov r12, rcx
    mov r13, r8
    mov r14, r9
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [rsp + 24]
    call @__fol_rt_text
    mov rdi, r13
    mov rsi, r14
    lea rdx, [rsp + 48]
    call @__fol_rt_text
    xor r13d, r13d
    cmp qword ptr [rsp + 32], 0
    je .unchanged
    mov rbx, [rsp]
    mov r12, [rsp + 8]
.count:
    mov rdi, rbx
    mov rsi, r12
    mov rdx, [rsp + 24]
    mov rcx, [rsp + 32]
    call @__fol_rt_find
    test rax, rax
    js .counted
    inc r13
    add rax, [rsp + 32]
    add rbx, rax
    sub r12, rax
    jmp .count
.counted:
    test r13, r13
    jz .unchanged
    mov rax, r13
    mul qword ptr [rsp + 56]
    jo .overflow
    mov rcx, r13
    imul rcx, [rsp + 32]
    mov rdi, [rsp + 8]
    sub rdi, rcx
    add rdi, rax
    js .overflow
    mov [rbp + 8], rdi
    call @__fol_rt_str_alloc
    mov [rbp], rax
    mov r15, rax
    mov rbx, [rsp]
    mov r12, [rsp + 8]
.emit:
    mov rdi, rbx
    mov rsi, r12
    mov rdx, [rsp + 24]
    mov rcx, [rsp + 32]
    call @__fol_rt_find
    test rax, rax
    js .rest
    mov r14, rax
    mov rdi, r15
    mov rsi, rbx
    mov rdx, r14
    call @__fol_rt_memcpy
    add r15, r14
    mov rdi, r15
    mov rsi, [rsp + 48]
    mov rdx, [rsp + 56]
    call @__fol_rt_memcpy
    add r15, [rsp + 56]
    add r14, [rsp + 32]
    add rbx, r14
    sub r12, r14
    jmp .emit
.rest:
    mov rdi, r15
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    jmp .release
.unchanged:
    mov rdi, rbp
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_str_set
.release:
    mov rdi, rsp
    call @__fol_rt_text_free
    lea rdi, [rsp + 24]
    call @__fol_rt_text_free
    lea rdi, [rsp + 48]
    call @__fol_rt_text_free
.done:
    add rsp, 88
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
.overflow:
    call @__fol_rt_fault_strlen
    jmp .done
}

.export fn fol_rt_str_trim(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdx
    test rdx, rdx
    jz .done
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_rt_trim
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_str_set
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 32
    pop rbx
    ret
}

.export fn fol_rt_str_valid_utf8(p: ptr, len: u64) -> u8 {
    push rbx
    call @__fol_rt_slice_len
    mov rbx, rax
    mov rsi, rax
    call @__fol_rt_utf8_prefix
    cmp rax, rbx
    sete al
    movzx eax, al
    pop rbx
    ret
}

.export fn fol_rt_utf8_prefix_len(vec: ptr) -> i64 {
    sub rsp, 8
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rdi, rax
    mov rsi, rdx
    add rsp, 8
    jmp @__fol_rt_utf8_prefix
}

.export fn fol_rt_bytes_valid_utf8(vec: ptr) -> u8 {
    sub rsp, 8
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rdi, rax
    mov rsi, rdx
    add rsp, 8
    jmp @fol_rt_str_valid_utf8
}

.export fn fol_rt_str_bytes(p: ptr, len: u64, out_vec: ptr) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    mov edi, 1
    mov esi, 1
    mov rdx, rax
    mov rcx, r13
    call @fol_rt_vec_new
    mov [r13 + 8], r12
    mov rdi, [r13]
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_from_bytes(vec: ptr, out_str: ptr) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rsi
    test rsi, rsi
    jz .done
    mov esi, 1
    call @__fol_rt_vec_slice
    mov r12, rax
    mov r13, rdx
    mov rdi, rax
    mov rsi, rdx
    call @__fol_rt_utf8_prefix
    xor edx, edx
    cmp rax, r13
    cmove rdx, r13
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_str_set
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_chars(p: ptr, len: u64, out_vec: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, rdi
    mov r13, rdx
    test rdx, rdx
    jz .done
    call @__fol_rt_slice_len
    mov r12, rax
    mov rsi, rax
    call @fol_rt_str_char_len
    mov r14, rax
    mov edi, 4
    mov esi, 4
    mov rdx, rax
    mov rcx, r13
    call @fol_rt_vec_new
    mov [r13 + 8], r14
    mov r14, [r13]
.block:
    cmp r12, 16
    jb .char
    movdqu xmm0, [rbx]
    pmovmskb eax, xmm0
    test eax, eax
    jnz .char
    pxor xmm3, xmm3
    movdqa xmm1, xmm0
    punpcklbw xmm0, xmm3
    punpckhbw xmm1, xmm3
    movdqa xmm2, xmm0
    punpcklwd xmm0, xmm3
    punpckhwd xmm2, xmm3
    movdqu [r14], xmm0
    movdqu [r14 + 16], xmm2
    movdqa xmm2, xmm1
    punpcklwd xmm1, xmm3
    punpckhwd xmm2, xmm3
    movdqu [r14 + 32], xmm1
    movdqu [r14 + 48], xmm2
    add r14, 64
    add rbx, 16
    sub r12, 16
    jmp .block
.char:
    test r12, r12
    jz .done
    movzx eax, byte ptr [rbx]
    cmp eax, 0x80
    jae .wide
    mov [r14], eax
    add r14, 4
    inc rbx
    dec r12
    jmp .char
.wide:
    cmp r12, 2
    jb .any
    movzx ecx, word ptr [rbx]
    mov edx, ecx
    and edx, 0xc0e0
    cmp edx, 0x80c0
    jne .any
    test ecx, 0x1e
    jz .any
    and eax, 0x1f
    shl eax, 6
    shr ecx, 8
    and ecx, 0x3f
    or eax, ecx
    mov [r14], eax
    add r14, 4
    add rbx, 2
    sub r12, 2
    jmp .block
.any:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    mov [r14], eax
    add r14, 4
    add rbx, rdx
    sub r12, rdx
    jmp .block
.done:
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Encodes a vector of code points, sizing the result in a first pass.
.export fn fol_rt_str_from_chars(vec: ptr, out_str: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 16
    mov rbx, rsi
    test rsi, rsi
    jz .done
    mov esi, 4
    call @__fol_rt_vec_slice
    mov r12, rax
    lea r13, [rax + rdx*4]
    mov r14, r12
    xor r15d, r15d
.measure:
    cmp r14, r13
    jae .allocate
    mov edi, [r14]
    call @__fol_rt_decode_char
    mov edi, eax
    mov rsi, rsp
    call @__fol_rt_utf8_encode
    add r15, rax
    add r14, 4
    jmp .measure
.allocate:
    mov [rbx + 8], r15
    mov rdi, r15
    call @__fol_rt_str_alloc
    mov [rbx], rax
    mov r15, rax
.encode:
    cmp r12, r13
    jae .done
    mov edi, [r12]
    call @__fol_rt_decode_char
    mov edi, eax
    mov rsi, r15
    call @__fol_rt_utf8_encode
    add r15, rax
    add r12, 4
    jmp .encode
.done:
    add rsp, 16
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_from_cstr(cstr: ptr, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rsi
    test rsi, rsi
    jz .done
    xor esi, esi
    test rdi, rdi
    jz .measured
.scan:
    cmp byte ptr [rdi + rsi], 0
    je .measured
    inc rsi
    jmp .scan
.measured:
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_str_set
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 32
    pop rbx
    ret
}

// Faults unless the text can become a NUL-terminated string. Preserves rdi and
// rsi.
.export fn fol_rt_cstr_validate(p: ptr, len: u64) -> void {
    test rsi, rsi
    jz .done
    test rdi, rdi
    jz .null
    mov rax, 0x7fffffffffffffff
    cmp rsi, rax
    jae .overflow
    lea rcx, [rdi + rsi]
    mov rax, rdi
.scan:
    cmp byte ptr [rax], 0
    je .interior
    inc rax
    cmp rax, rcx
    jb .scan
.done:
    ret
.null:
    lea rdi, [rip + @msg_cstr_null]
    jmp @__fol_rt_fault
.overflow:
    jmp @__fol_rt_fault_strlen
.interior:
    lea rdi, [rip + @msg_cstr_nul]
    jmp @__fol_rt_fault
}

.export fn fol_rt_cstr_new(p: ptr, len: u64) -> ptr {
    push rbx
    push r12
    push r13
    call @fol_rt_cstr_validate
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rsi + 1]
    mov esi, 1
    call @fol_rt_alloc
    mov r13, rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    mov byte ptr [r13 + r12], 0
    mov rax, r13
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_cstr_free(cstr: ptr, len: u64) -> void {
    test rdi, rdi
    jz .done
    inc rsi
    jz .done
    mov edx, 1
    jmp @fol_rt_free
.done:
    ret
}
