.arch x86_64
.abi sysv64

// Case mapping, character categories and normalization over the generated tables.

.section .rodata, align=16
// Exclusive bounds of the letters changed by uppercasing and by lowercasing.
case_bounds:
    .u64 0x6060606060606060, 0x6060606060606060, 0x7b7b7b7b7b7b7b7b, 0x7b7b7b7b7b7b7b7b
    .u64 0x4040404040404040, 0x4040404040404040, 0x5b5b5b5b5b5b5b5b, 0x5b5b5b5b5b5b5b5b
case_bit:
    .u64 0x2020202020202020, 0x2020202020202020

.section .text, align=16

// Returns the record {upper offset, lower offset, class byte, flags byte} of c.
// Flags: 1 alphabetic, 2 numeric, 4 cased, 8 case-ignorable, 16 and 32 longer
// upper and lower mappings.
fn __fol_unicode_record(c: u32) -> ptr {
    mov eax, edi
    shr eax, 9
    lea rcx, [rip + @__fol_unicode_property_top]
    movzx eax, byte ptr [rcx + rax]
    shl eax, 5
    mov edx, edi
    shr edx, 4
    and edx, 31
    or eax, edx
    lea rcx, [rip + @__fol_unicode_property_middle]
    movzx eax, word ptr [rcx + rax*2]
    shl eax, 4
    and edi, 15
    or eax, edi
    lea rcx, [rip + @__fol_unicode_property_leaf]
    movzx eax, byte ptr [rcx + rax]
    lea eax, [rax + rax*2]
    lea rcx, [rip + @__fol_unicode_records]
    lea rax, [rcx + rax*4]
    ret
}

.export fn fol_rt_chr_upper(c: u32) -> u32 {
    push rbx
    call @__fol_rt_decode_char
    mov ebx, eax
    mov edi, eax
    call @__fol_unicode_record
    mov eax, [rax]
    add eax, ebx
    pop rbx
    ret
}

.export fn fol_rt_chr_lower(c: u32) -> u32 {
    push rbx
    call @__fol_rt_decode_char
    mov ebx, eax
    mov edi, eax
    call @__fol_unicode_record
    mov eax, [rax + 4]
    add eax, ebx
    pop rbx
    ret
}

.export fn fol_rt_chr_is_alpha(c: u32) -> u8 {
    sub rsp, 8
    call @__fol_rt_decode_char
    mov edi, eax
    call @__fol_unicode_record
    movzx eax, byte ptr [rax + 9]
    and eax, 1
    add rsp, 8
    ret
}

.export fn fol_rt_chr_is_digit(c: u32) -> u8 {
    sub rsp, 8
    call @__fol_rt_decode_char
    mov edi, eax
    call @__fol_unicode_record
    movzx eax, byte ptr [rax + 9]
    shr eax, 1
    and eax, 1
    add rsp, 8
    ret
}

// Returns 1 when the first character that is not case-ignorable is cased.
fn __fol_cased_ahead(p: ptr, len: u64) -> u32 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
.char:
    xor eax, eax
    test r12, r12
    jz .done
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    mov edi, eax
    call @__fol_unicode_record
    movzx eax, byte ptr [rax + 9]
    test eax, 8
    jnz .char
    shr eax, 2
    and eax, 1
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Maps valid UTF-8 to upper or lower case, writing to out unless it is null.
// Returns the byte length of the mapped text.
fn __fol_case_map(p: ptr, len: u64, lower: u64, out: ptr) -> u64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 24
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    xor r15d, r15d
    xor ebp, ebp
.char:
    test r12, r12
    jz .done
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    mov qword ptr [rsp + 16], 0
    cmp eax, 0x3a3
    jne .plain
    test r13d, r13d
    jz .plain
    // A capital sigma is final after a cased letter and before none.
    test ebp, ebp
    jz .medial
    mov rdi, rbx
    mov rsi, r12
    call @__fol_cased_ahead
    test eax, eax
    jnz .medial
    mov edi, 0x3c2
    jmp .emit
.medial:
    mov ebp, 1
    mov edi, 0x3c3
    jmp .emit
.plain:
    mov [rsp + 8], eax
    mov edi, eax
    call @__fol_unicode_record
    movzx esi, byte ptr [rax + 9]
    test esi, 8
    jnz .state_kept
    mov ebp, esi
    shr ebp, 2
    and ebp, 1
.state_kept:
    mov ecx, r13d
    shr esi, cl
    test esi, 16
    jnz .long
    mov edi, [rax + r13*4]
    add edi, [rsp + 8]
    jmp .emit
.long:
    // Find the row of this character; its parts follow the key.
    lea rax, [rip + @__fol_unicode_long_upper]
    lea rcx, [rip + @__fol_unicode_long_lower]
    test r13d, r13d
    cmovnz rax, rcx
    mov ecx, [rsp + 8]
.row:
    movzx edx, word ptr [rax]
    cmp edx, ecx
    je .found
    add rax, 8
    jmp .row
.found:
    movzx edi, word ptr [rax + 2]
    add rax, 4
    mov [rsp + 16], rax
.emit:
    lea rsi, [r14 + r15]
    test r14, r14
    cmovz rsi, rsp
    call @__fol_rt_utf8_encode
    add r15, rax
    mov rax, [rsp + 16]
    test eax, 7
    jz .char
    movzx edi, word ptr [rax]
    add rax, 2
    mov [rsp + 16], rax
    test edi, edi
    jnz .emit
    jmp .char
.done:
    mov rax, r15
    add rsp, 24
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

fn __fol_str_case(p: ptr, len: u64, out: ptr, lower: u64) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 32
    test rdx, rdx
    jz .done
    mov rbx, rdi
    mov r13, rdx
    mov r14, rcx
    call @__fol_rt_slice_len
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_is_ascii
    test eax, eax
    jz .wide
    mov rdi, r12
    call @__fol_rt_str_alloc
    mov [r13], rax
    mov [r13 + 8], r12
    // Flip the case bit of every letter between the bounds.
    mov rcx, r14
    shl rcx, 5
    lea rdx, [rip + @case_bounds]
    add rdx, rcx
    movdqu xmm3, [rdx]
    movdqu xmm4, [rdx + 16]
    movdqu xmm5, [rip + @case_bit]
.block:
    cmp r12, 16
    jb .tail
    movdqu xmm0, [rbx]
    movdqa xmm1, xmm0
    pcmpgtb xmm1, xmm3
    movdqa xmm2, xmm4
    pcmpgtb xmm2, xmm0
    pand xmm1, xmm2
    pand xmm1, xmm5
    pxor xmm0, xmm1
    movdqu [rax], xmm0
    add rbx, 16
    add rax, 16
    sub r12, 16
    jmp .block
.tail:
    movzx esi, byte ptr [rdx]
    inc esi
.byte:
    test r12, r12
    jz .done
    movzx ecx, byte ptr [rbx]
    mov edi, ecx
    sub edi, esi
    cmp edi, 26
    setb dil
    movzx edi, dil
    shl edi, 5
    xor ecx, edi
    mov byte ptr [rax], cl
    inc rbx
    inc rax
    dec r12
    jmp .byte
.wide:
    mov rdi, rbx
    mov rsi, r12
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov rdx, r14
    xor ecx, ecx
    call @__fol_case_map
    mov r15, rax
    mov rdi, rax
    call @__fol_rt_str_alloc
    mov [r13], rax
    mov [r13 + 8], r15
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov rdx, r14
    mov rcx, rax
    call @__fol_case_map
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 32
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_upper(p: ptr, len: u64, out: ptr) -> void {
    xor ecx, ecx
    jmp @__fol_str_case
}

.export fn fol_rt_str_lower(p: ptr, len: u64, out: ptr) -> void {
    mov ecx, 1
    jmp @__fol_str_case
}

// Decomposes valid UTF-8 by the expansions whose kind is in want, writing code
// points to out unless it is null. Returns their count.
fn __fol_expand(p: ptr, len: u64, want: u64, out: ptr) -> u64 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    xor r15d, r15d
.char:
    test r12, r12
    jz .done
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    mov edi, eax
    lea ecx, [rax - 0xac00]
    cmp ecx, 11172
    jb .hangul
    mov eax, edi
    shr eax, 9
    lea rcx, [rip + @__fol_unicode_expansion_top]
    movzx eax, byte ptr [rcx + rax]
    shl eax, 5
    mov edx, edi
    shr edx, 4
    and edx, 31
    or eax, edx
    lea rcx, [rip + @__fol_unicode_expansion_middle]
    movzx eax, word ptr [rcx + rax*2]
    shl eax, 4
    mov edx, edi
    and edx, 15
    or eax, edx
    lea rcx, [rip + @__fol_unicode_expansion_leaf]
    movzx eax, word ptr [rcx + rax*2]
    test eax, eax
    jz .single
    lea rcx, [rip + @__fol_unicode_pool]
    lea r8, [rcx + rax*2]
.entry:
    movzx ecx, word ptr [r8]
    mov edx, ecx
    and edx, 63
    add r8, 2
    test ecx, r13d
    jnz .unit
    test ecx, 0x400
    jz .single
    lea r8, [r8 + rdx*2]
    jmp .entry
.unit:
    // Join a surrogate pair into one code point.
    movzx edi, word ptr [r8]
    add r8, 2
    dec edx
    lea ecx, [rdi - 0xd800]
    cmp ecx, 0x400
    jae .unit_ready
    movzx eax, word ptr [r8]
    add r8, 2
    dec edx
    shl ecx, 10
    lea edi, [rcx + rax + 0x2400]
.unit_ready:
    test r14, r14
    jz .unit_counted
    mov [r14 + r15*4], edi
.unit_counted:
    inc r15
    test edx, edx
    jnz .unit
    jmp .char
.single:
    test r14, r14
    jz .single_counted
    mov [r14 + r15*4], edi
.single_counted:
    inc r15
    jmp .char
.hangul:
    // Leading, vowel and optional trailing parts by arithmetic.
    mov eax, ecx
    xor edx, edx
    mov ecx, 588
    div ecx
    lea edi, [rax + 0x1100]
    mov eax, edx
    xor edx, edx
    mov ecx, 28
    div ecx
    test r14, r14
    jz .parts_counted
    mov [r14 + r15*4], edi
    add eax, 0x1161
    mov [r14 + r15*4 + 4], eax
    test edx, edx
    jz .parts_counted
    lea eax, [rdx + 0x11a7]
    mov [r14 + r15*4 + 8], eax
.parts_counted:
    cmp edx, 1
    sbb r15, -3
    jmp .char
.done:
    mov rax, r15
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Stable counting sort of n marks by the class in their top byte.
fn __fol_sort_marks(run: ptr, n: u64) -> void {
    push rbx
    push r12
    push r13
    sub rsp, 2048
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rsi*4]
    mov esi, 4
    call @fol_rt_alloc
    mov r13, rax
    mov rdi, rsp
    mov esi, 2048
    call @__fol_rt_zero
    xor ecx, ecx
.count:
    mov eax, [rbx + rcx*4]
    shr eax, 24
    inc qword ptr [rsp + rax*8]
    inc rcx
    cmp rcx, r12
    jb .count
    // Turn each class's count into its first position.
    xor ecx, ecx
    xor edx, edx
.position:
    mov rax, [rsp + rcx*8]
    mov [rsp + rcx*8], rdx
    add rdx, rax
    inc ecx
    cmp ecx, 256
    jb .position
    xor ecx, ecx
.place:
    mov edx, [rbx + rcx*4]
    mov eax, edx
    shr eax, 24
    mov rsi, [rsp + rax*8]
    inc qword ptr [rsp + rax*8]
    mov [r13 + rsi*4], edx
    inc rcx
    cmp rcx, r12
    jb .place
    mov rdi, rbx
    mov rsi, r13
    lea rdx, [r12*4]
    call @__fol_rt_memcpy
    mov rdi, r13
    lea rsi, [r12*4]
    mov edx, 4
    call @fol_rt_free
    add rsp, 2048
    pop r13
    pop r12
    pop rbx
    ret
}

// Tags each code point with its combining class in the top byte and sorts every
// run of marks by class, keeping the order of equal classes.
fn __fol_order(buf: ptr, count: u64) -> void {
    push rbx
    push r12
    push r13
    mov rbx, rdi
    mov r12, rsi
    xor r13d, r13d
.tag:
    mov edi, [rbx + r13*4]
    cmp edi, 0x300
    jb .tagged
    call @__fol_unicode_record
    movzx eax, byte ptr [rax + 8]
    shl eax, 24
    or [rbx + r13*4], eax
.tagged:
    inc r13
    cmp r13, r12
    jb .tag
    xor r13d, r13d
.run:
    cmp r13, r12
    jae .done
    mov eax, [rbx + r13*4]
    mov rcx, r13
    inc r13
    shr eax, 24
    jz .run
.extend:
    cmp r13, r12
    jae .bounded
    mov eax, [rbx + r13*4]
    shr eax, 24
    jz .bounded
    inc r13
    jmp .extend
.bounded:
    // The run is [rcx, r13); short ones are sorted by insertion.
    lea rdi, [rbx + rcx*4]
    mov rsi, r13
    sub rsi, rcx
    cmp rsi, 32
    ja .long
    mov edx, 1
.insert:
    cmp rdx, rsi
    jae .run
    mov r8d, [rdi + rdx*4]
    mov r9d, r8d
    shr r9d, 24
    mov rcx, rdx
.shift:
    mov eax, [rdi + rcx*4 - 4]
    mov r10d, eax
    shr r10d, 24
    cmp r10d, r9d
    jbe .settled
    mov [rdi + rcx*4], eax
    dec rcx
    jnz .shift
.settled:
    mov [rdi + rcx*4], r8d
    inc rdx
    jmp .insert
.long:
    call @__fol_sort_marks
    jmp .run
.done:
    pop r13
    pop r12
    pop rbx
    ret
}

// Returns the canonical composition of two code points, or 0.
fn __fol_pair(first: u32, second: u32) -> u32 {
    cmp esi, 0x300
    jb .none
    lea eax, [rdi - 0x1100]
    cmp eax, 19
    jae .syllable
    lea ecx, [rsi - 0x1161]
    cmp ecx, 21
    jae .none
    imul eax, eax, 21
    add eax, ecx
    imul eax, eax, 28
    add eax, 0xac00
    ret
.syllable:
    lea eax, [rdi - 0xac00]
    cmp eax, 11172
    jae .table
    lea r8d, [rsi - 0x11a8]
    cmp r8d, 27
    jae .none
    xor edx, edx
    mov ecx, 28
    div ecx
    test edx, edx
    jnz .none
    lea eax, [rdi + r8 + 1]
    ret
.table:
    mov eax, edi
    shl rax, 21
    or rax, rsi
    lea r8, [rip + @__fol_unicode_pairs]
    xor ecx, ecx
    mov rdx, [rip + @__fol_unicode_pair_count]
.probe:
    cmp rcx, rdx
    jae .none
    lea r9, [rcx + rdx]
    shr r9, 1
    mov r10, [r8 + r9*8]
    mov r11, r10
    shr r11, 21
    cmp r11, rax
    je .found
    jb .above
    mov rdx, r9
    jmp .probe
.above:
    lea rcx, [r9 + 1]
    jmp .probe
.found:
    mov eax, r10d
    and eax, 0x1fffff
    ret
.none:
    xor eax, eax
    ret
}

// Composes tagged, ordered code points in place and returns the new count.
fn __fol_compose(buf: ptr, count: u64) -> u64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    xor r13d, r13d
    xor r14d, r14d
    mov r15, -1
    xor ebp, ebp
.next:
    // r15 is the last starter's index and ebp the class kept since it.
    cmp r13, r12
    jae .done
    mov esi, [rbx + r13*4]
    test r15, r15
    js .keep
    mov eax, esi
    shr eax, 24
    test ebp, ebp
    jz .attempt
    cmp ebp, eax
    jae .keep
.attempt:
    mov edi, [rbx + r15*4]
    and edi, 0xffffff
    and esi, 0xffffff
    call @__fol_pair
    test eax, eax
    jz .keep
    mov [rbx + r15*4], eax
    inc r13
    jmp .next
.keep:
    mov esi, [rbx + r13*4]
    inc r13
    mov [rbx + r14*4], esi
    mov ebp, esi
    shr ebp, 24
    cmovz r15, r14
    inc r14
    jmp .next
.done:
    mov rax, r14
    add rsp, 8
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// Encodes tagged code points as UTF-8 to out unless it is null. Returns the
// byte length.
fn __fol_encode(buf: ptr, count: u64, out: ptr) -> u64 {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, rdi
    lea r12, [rdi + rsi*4]
    mov r13, rdx
    xor r14d, r14d
.char:
    cmp rbx, r12
    jae .done
    mov edi, [rbx]
    add rbx, 4
    and edi, 0xffffff
    lea rsi, [r13 + r14]
    test r13, r13
    cmovz rsi, rsp
    call @__fol_rt_utf8_encode
    add r14, rax
    jmp .char
.done:
    mov rax, r14
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Stores {buffer, count, capacity} of the text normalized to form 0 to 3: NFC,
// NFD, NFKC, NFKD.
fn __fol_normalize(p: ptr, len: u64, form: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    // The wanted expansion kind is 0x100 or 0x200.
    mov ecx, edx
    shr ecx, 1
    mov r15d, 0x100
    shl r15d, cl
    mov rdx, r15
    xor ecx, ecx
    call @__fol_expand
    mov [r14 + 16], rax
    lea rdi, [rax*4]
    mov esi, 4
    call @fol_rt_alloc
    mov [r14], rax
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r15
    mov rcx, rax
    call @__fol_expand
    mov [r14 + 8], rax
    mov rdi, [r14]
    mov rsi, rax
    call @__fol_order
    test r13d, 1
    jnz .done
    mov rdi, [r14]
    mov rsi, [r14 + 8]
    call @__fol_compose
    mov [r14 + 8], rax
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_normalize(p: ptr, len: u64, form: i64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 48
    test rcx, rcx
    jz .done
    mov rbx, rdi
    mov r13, rdx
    mov r14, rcx
    call @__fol_rt_slice_len
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_is_ascii
    test eax, eax
    jz .wide
    mov rdi, r14
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_str_set
    jmp .done
.wide:
    mov rdi, rbx
    mov rsi, r12
    mov rdx, rsp
    call @__fol_rt_text
    cmp r13, 3
    jbe .normalize
    mov rdi, r14
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_str_set
    jmp .release
.normalize:
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov rdx, r13
    lea rcx, [rsp + 24]
    call @__fol_normalize
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    xor edx, edx
    call @__fol_encode
    mov [r14 + 8], rax
    mov rdi, rax
    call @__fol_rt_str_alloc
    mov [r14], rax
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    mov rdx, rax
    call @__fol_encode
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 40]
    shl rsi, 2
    mov edx, 4
    call @fol_rt_free
.release:
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 48
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_str_is_normalized(p: ptr, len: u64, form: i64) -> u8 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 48
    xor r15d, r15d
    cmp rdx, 3
    ja .done
    mov rbx, rdi
    mov r13, rdx
    call @__fol_rt_slice_len
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_is_ascii
    mov r15d, eax
    test eax, eax
    jnz .done
    mov rdi, rbx
    mov rsi, r12
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov rdx, r13
    lea rcx, [rsp + 24]
    call @__fol_normalize
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    xor edx, edx
    call @__fol_encode
    mov r12, rax
    cmp rax, [rsp + 8]
    jne .compared
    // Equal lengths: encode aside and compare the bytes.
    mov rdi, rax
    mov esi, 1
    call @fol_rt_alloc
    mov rbx, rax
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    mov rdx, rax
    call @__fol_encode
    mov rdi, rbx
    mov rsi, [rsp]
    mov rdx, r12
    call @__fol_rt_memeq
    mov r15d, eax
    mov rdi, rbx
    mov rsi, r12
    mov edx, 1
    call @fol_rt_free
.compared:
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 40]
    shl rsi, 2
    mov edx, 4
    call @fol_rt_free
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    mov eax, r15d
    add rsp, 48
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}
