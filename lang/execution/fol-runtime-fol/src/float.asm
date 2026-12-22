.arch x86_64
.abi sysv64

// Float formatting and number parsing.
//
// Both directions are exact: values are held as big integers laid out as
// {limb count, limbs...} with no leading zero limb, so every comparison that
// picks a digit or a rounding direction is made without error.

.section .rodata, align=8
pow10:
    .quad 1
    .quad 10
    .quad 100
    .quad 1000
    .quad 10000
    .quad 100000
    .quad 1000000
    .quad 10000000
    .quad 100000000
    .quad 1000000000
    .quad 10000000000
    .quad 100000000000
    .quad 1000000000000
    .quad 10000000000000
    .quad 100000000000000
    .quad 1000000000000000
    .quad 10000000000000000
    .quad 100000000000000000
    .quad 1000000000000000000
    .quad 10000000000000000000

.section .text, align=16

fn big_set(n: ptr, v: u64) -> void {
    xor eax, eax
    mov [rdi + 8], rsi
    test rsi, rsi
    setne al
    mov [rdi], rax
    ret
}

// n = n * m + a. Preserves rdi and rsi.
fn big_mul_add(n: ptr, m: u64, a: u64) -> void {
    mov r8, rdx
    mov r9, [rdi]
    xor ecx, ecx
.limb:
    cmp rcx, r9
    jae .carry
    mov rax, [rdi + rcx*8 + 8]
    mul rsi
    add rax, r8
    adc rdx, 0
    mov [rdi + rcx*8 + 8], rax
    mov r8, rdx
    inc rcx
    jmp .limb
.carry:
    test r8, r8
    jz .done
    mov [rdi + r9*8 + 8], r8
    inc r9
    mov [rdi], r9
.done:
    ret
}

// n = n * 10^k.
fn big_mul_pow10(n: ptr, k: u32) -> void {
    push rbx
    mov ebx, esi
.group:
    cmp ebx, 19
    jb .rest
    mov rsi, 10000000000000000000
    xor edx, edx
    call @big_mul_add
    sub ebx, 19
    jmp .group
.rest:
    test ebx, ebx
    jz .done
    lea rax, [rip + @pow10]
    mov rsi, [rax + rbx*8]
    xor edx, edx
    call @big_mul_add
.done:
    pop rbx
    ret
}

// n = n << s, moving limbs from the top down.
fn big_shl(n: ptr, s: u32) -> void {
    mov r8, [rdi]
    test r8, r8
    jz .done
    mov ecx, esi
    and ecx, 63
    shr esi, 6
    lea r9, [r8 + rsi]
    mov qword ptr [rdi + r9*8 + 8], 0
.limb:
    mov rax, [rdi + r8*8]
    mov rdx, rax
    shl rax, cl
    shr rdx, 1
    xor ecx, 63
    shr rdx, cl
    xor ecx, 63
    lea r10, [r8 + rsi]
    or [rdi + r10*8 + 8], rdx
    mov [rdi + r10*8], rax
    dec r8
    jnz .limb
.low:
    test rsi, rsi
    jz .length
    mov qword ptr [rdi + rsi*8], 0
    dec rsi
    jmp .low
.length:
    xor eax, eax
    cmp qword ptr [rdi + r9*8 + 8], 0
    setne al
    add rax, r9
    mov [rdi], rax
.done:
    ret
}

// Three-way comparison: -1, 0 or 1. Preserves rdi and rsi.
fn big_cmp(a: ptr, b: ptr) -> i32 {
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .decide
.limb:
    test rcx, rcx
    jz .equal
    mov rax, [rdi + rcx*8]
    cmp rax, [rsi + rcx*8]
    jne .decide
    dec rcx
    jmp .limb
.equal:
    xor eax, eax
    ret
.decide:
    mov eax, -1
    jb .done
    mov eax, 1
.done:
    ret
}

// a = a - b for a >= b. Preserves rdi and rsi.
fn big_sub(a: ptr, b: ptr) -> void {
    lea r8, [rdi + 8]
    lea r9, [rsi + 8]
    mov rcx, [rsi]
    test rcx, rcx
    jz .trim
.limb:
    mov rax, [r9]
    sbb [r8], rax
    lea r8, [r8 + 8]
    lea r9, [r9 + 8]
    dec rcx
    jnz .limb
.borrow:
    jnc .trim
    sub qword ptr [r8], 1
    lea r8, [r8 + 8]
    jmp .borrow
.trim:
    mov rcx, [rdi]
.top:
    test rcx, rcx
    jz .length
    cmp qword ptr [rdi + rcx*8], 0
    jne .length
    dec rcx
    jmp .top
.length:
    mov [rdi], rcx
    ret
}

// dst = a + b.
fn big_add(dst: ptr, a: ptr, b: ptr) -> void {
    xor ecx, ecx
    xor r8d, r8d
.limb:
    mov rax, r8
    xor r8d, r8d
    mov r9, rax
    cmp rcx, [rsi]
    jae .second
    add rax, [rsi + rcx*8 + 8]
    adc r8, 0
    cmp rcx, [rdx]
    jae .store
    add rax, [rdx + rcx*8 + 8]
    adc r8, 0
    jmp .store
.second:
    cmp rcx, [rdx]
    jae .carry
    add rax, [rdx + rcx*8 + 8]
    adc r8, 0
.store:
    mov [rdi + rcx*8 + 8], rax
    inc rcx
    jmp .limb
.carry:
    test r9, r9
    jz .length
    mov [rdi + rcx*8 + 8], r9
    inc rcx
.length:
    mov [rdi], rcx
    ret
}

// n = n / d, returning the remainder. Preserves rdi and rsi.
fn big_div_small(n: ptr, d: u64) -> u64 {
    mov rcx, [rdi]
    xor edx, edx
    test rcx, rcx
    jz .done
.limb:
    mov rax, [rdi + rcx*8]
    div rsi
    mov [rdi + rcx*8], rax
    dec rcx
    jnz .limb
    mov rcx, [rdi]
    cmp qword ptr [rdi + rcx*8], 0
    jne .done
    dec rcx
    mov [rdi], rcx
.done:
    mov rax, rdx
    ret
}

fn big_bits(n: ptr) -> u64 {
    mov rcx, [rdi]
    xor eax, eax
    test rcx, rcx
    jz .done
    bsr rax, [rdi + rcx*8]
    dec rcx
    shl rcx, 6
    lea rax, [rax + rcx + 1]
.done:
    ret
}

fn fill_zeros(p: ptr, n: u64) -> ptr {
.next:
    test rsi, rsi
    jz .done
    mov byte ptr [rdi], 48
    inc rdi
    dec rsi
    jmp .next
.done:
    mov rax, rdi
    ret
}

// Splits finite bits into rdi = integer mantissa, rsi = binary exponent and
// edx = 1 when the lower neighbour is half as far away as the upper one.
fn split_f64(bits: u64) -> void {
    mov rcx, 0xfffffffffffff
    mov rsi, rdi
    and rdi, rcx
    shr rsi, 52
    and esi, 0x7ff
    xor edx, edx
    test esi, esi
    jz .subnormal
    test rdi, rdi
    sete dl
    inc rcx
    or rdi, rcx
    sub rsi, 1075
    ret
.subnormal:
    mov rsi, -1074
    ret
}

// Multiplies the three scaled quantities of shortest_digits by m.
fn scale_bounds(frame: ptr, m: u64) -> void {
    sub rsp, 8
    xor edx, edx
    call @big_mul_add
    add rdi, 416
    xor edx, edx
    call @big_mul_add
    add rdi, 208
    xor edx, edx
    call @big_mul_add
    add rsp, 8
    ret
}

// Shortest decimal digits that read back as mant * 2^exp, closest to the exact
// value: rax = digit count, rdx = k, the value being 0.DIGITS * 10^k.
//
// Frame: [0] remainder, [208] scale, [416] distance down, [624] distance up,
// [832] scratch, each a 25-limb big integer.
fn shortest_digits(mant: u64, exp: i64, uneven: u32, buf: ptr) -> u64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 1048
    mov rbx, rcx
    mov rbp, rsi
    mov r14, rdi
    not r14
    and r14d, 1
    lea r15d, [rdx + 1]
    mov ecx, r15d
    shl rdi, cl
    sub rbp, rcx
    lea rax, [rdi + r15 - 1]
    bsr rax, rax
    lea r13, [rax + rbp + 1]
    mov rax, 1292913986
    imul r13, rax
    sar r13, 32
    mov rsi, rdi
    mov rdi, rsp
    call @big_set
    lea rdi, [rsp + 208]
    mov esi, 1
    call @big_set
    lea rdi, [rsp + 416]
    mov esi, 1
    call @big_set
    lea rdi, [rsp + 624]
    mov rsi, r15
    call @big_set
    test rbp, rbp
    js .shift_scale
    mov rdi, rsp
    mov esi, ebp
    call @big_shl
    lea rdi, [rsp + 416]
    mov esi, ebp
    call @big_shl
    lea rdi, [rsp + 624]
    mov esi, ebp
    call @big_shl
    jmp .decimal
.shift_scale:
    neg rbp
    lea rdi, [rsp + 208]
    mov esi, ebp
    call @big_shl
.decimal:
    test r13, r13
    js .shrink
    lea rdi, [rsp + 208]
    mov esi, r13d
    call @big_mul_pow10
    jmp .fix_estimate
.shrink:
    mov r12, r13
    neg r12
    mov rdi, rsp
    mov esi, r12d
    call @big_mul_pow10
    lea rdi, [rsp + 416]
    mov esi, r12d
    call @big_mul_pow10
    lea rdi, [rsp + 624]
    mov esi, r12d
    call @big_mul_pow10
.fix_estimate:
    lea rdi, [rsp + 832]
    mov rsi, rsp
    lea rdx, [rsp + 624]
    call @big_add
    mov rsi, rdi
    lea rdi, [rsp + 208]
    call @big_cmp
    sub eax, r14d
    js .estimate_low
    mov rdi, rsp
    mov esi, 10
    call @scale_bounds
    jmp .digits
.estimate_low:
    inc r13
.digits:
    xor r12d, r12d
.next:
    xor ebp, ebp
    mov rdi, rsp
    lea rsi, [rsp + 208]
.divide:
    call @big_cmp
    test eax, eax
    js .emit
    call @big_sub
    inc ebp
    jmp .divide
.emit:
    lea eax, [rbp + 48]
    mov byte ptr [rbx + r12], al
    inc r12
    lea rsi, [rsp + 416]
    call @big_cmp
    sub eax, r14d
    sar eax, 31
    mov r15d, eax
    lea rdi, [rsp + 832]
    mov rsi, rsp
    lea rdx, [rsp + 624]
    call @big_add
    mov rsi, rdi
    lea rdi, [rsp + 208]
    call @big_cmp
    sub eax, r14d
    js .upper_reached
    test r15d, r15d
    jnz .done
    mov rdi, rsp
    mov esi, 10
    call @scale_bounds
    jmp .next
.upper_reached:
    test r15d, r15d
    jz .round_up
    mov rdi, rsp
    mov esi, 1
    call @big_shl
    lea rsi, [rsp + 208]
    call @big_cmp
    test eax, eax
    js .done
.round_up:
    lea rcx, [rbx + r12]
.carry:
    cmp rcx, rbx
    je .all_nines
    dec rcx
    cmp byte ptr [rcx], 57
    jne .bump
    mov byte ptr [rcx], 48
    jmp .carry
.bump:
    inc byte ptr [rcx]
    jmp .done
.all_nines:
    mov byte ptr [rbx], 49
    mov byte ptr [rbx + r12], 48
    inc r12
    inc r13
.done:
    mov rax, r12
    mov rdx, r13
    add rsp, 1048
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// Lays out 0.DIGITS * 10^k in plain positional notation; returns the end.
fn place_digits(digits: ptr, n: u64, k: i64, out: ptr) -> ptr {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    test r13, r13
    jle .fraction
    cmp r13, r12
    jge .whole
    mov rdi, r14
    mov rsi, rbx
    mov rdx, r13
    call @__fol_rt_memcpy
    mov byte ptr [r14 + r13], 46
    lea rdi, [r14 + r13 + 1]
    lea rsi, [rbx + r13]
    mov rdx, r12
    sub rdx, r13
    call @__fol_rt_memcpy
    lea rax, [r14 + r12 + 1]
    jmp .done
.whole:
    mov rdi, r14
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    lea rdi, [r14 + r12]
    mov rsi, r13
    sub rsi, r12
    call @fill_zeros
    jmp .done
.fraction:
    mov byte ptr [r14], 48
    mov byte ptr [r14 + 1], 46
    lea rdi, [r14 + 2]
    mov rsi, r13
    neg rsi
    call @fill_zeros
    mov r14, rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_memcpy
    lea rax, [r14 + r12]
.done:
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Writes mant * 2^exp at out and returns the end. Integers below 2^64 with an
// exact mantissa skip digit generation.
fn put_finite(mant: u64, exp: i64, uneven: u32, out: ptr) -> ptr {
    push rbx
    sub rsp, 32
    mov rbx, rcx
    test rdi, rdi
    jz .integer
    test rsi, rsi
    jg .shortest
    cmp rsi, -63
    jl .shortest
    mov rcx, rsi
    neg rcx
    mov rax, rdi
    shr rax, cl
    mov r8, rax
    shl r8, cl
    cmp r8, rdi
    jne .shortest
    mov rdi, rax
.integer:
    lea rsi, [rsp + 32]
    call @__fol_rt_u64_digits
    mov rdi, rbx
    mov rsi, rax
    lea rdx, [rsp + 32]
    sub rdx, rax
    call @__fol_rt_memcpy
    lea rax, [rbx + rdx]
    jmp .done
.shortest:
    mov rcx, rsp
    call @shortest_digits
    mov rdi, rsp
    mov rsi, rax
    mov rcx, rbx
    call @place_digits
.done:
    add rsp, 32
    pop rbx
    ret
}

// Formats a double at buf (at most 345 bytes) and returns the length.
.export fn __fol_rt_fmt_f64(bits: u64, buf: ptr) -> u64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rsi
    mov r12, rsi
    lea rax, [rdi + rdi]
    mov rcx, 0xffe0000000000000
    cmp rax, rcx
    ja .nan
    test rdi, rdi
    jns .magnitude
    mov byte ptr [r12], 45
    inc r12
.magnitude:
    cmp rax, rcx
    je .inf
    call @split_f64
    mov rcx, r12
    call @put_finite
    sub rax, rbx
    jmp .done
.nan:
    mov dword ptr [r12], 0x4e614e
    mov eax, 3
    jmp .done
.inf:
    mov dword ptr [r12], 0x666e69
    lea rax, [r12 + 3]
    sub rax, rbx
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Formats a single at buf with digits that are shortest for single precision.
.export fn __fol_rt_fmt_f32(bits: u32, buf: ptr) -> u64 {
    mov eax, edi
    mov ecx, edi
    and eax, 0x7fffff
    shr ecx, 23
    and ecx, 0xff
    cmp ecx, 0xff
    je .nonfinite
    push rbx
    mov rbx, rsi
    test edi, edi
    jns .split
    mov byte ptr [rsi], 45
    inc rsi
.split:
    mov edi, eax
    mov r8, rsi
    xor edx, edx
    mov rsi, -149
    test ecx, ecx
    jz .put
    test edi, edi
    sete dl
    or edi, 0x800000
    lea rsi, [rcx - 150]
.put:
    mov rcx, r8
    call @put_finite
    sub rax, rbx
    pop rbx
    ret
.nonfinite:
    shr edi, 31
    shl rdi, 63
    shl rax, 29
    or rdi, rax
    mov rax, 0x7ff0000000000000
    or rdi, rax
    jmp @__fol_rt_fmt_f64
}

// Formats a double with 0 to 17 decimals, rounding the exact value half to
// even, and returns the length.
//
// Frame: [0] big integer for magnitudes at or above 2^53, digits end at [552].
.export fn __fol_rt_fmt_f64_fixed(bits: u64, places: u32, buf: ptr) -> u64 {
    lea rax, [rdi + rdi]
    mov rcx, 0xffe0000000000000
    cmp rax, rcx
    jb .finite
    mov rsi, rdx
    jmp @__fol_rt_fmt_f64
.finite:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 552
    mov rbx, rdx
    mov r12, rdx
    mov ebp, esi
    test rdi, rdi
    jns .split
    mov byte ptr [r12], 45
    inc r12
.split:
    call @split_f64
    test rsi, rsi
    js .scaled
    mov r14, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @big_set
    mov esi, r14d
    call @big_shl
    lea r13, [rsp + 552]
    mov rsi, 10000000000000000000
.group:
    call @big_div_small
    cmp qword ptr [rdi], 0
    je .top_group
    mov ecx, 19
    mov r8d, 10
.group_digit:
    xor edx, edx
    div r8
    add edx, 48
    dec r13
    mov byte ptr [r13], dl
    dec ecx
    jnz .group_digit
    jmp .group
.top_group:
    mov rdi, rax
    mov rsi, r13
    call @__fol_rt_u64_digits
    mov rdi, r12
    mov rsi, rax
    lea rdx, [rsp + 552]
    sub rdx, rax
    call @__fol_rt_memcpy
    add r12, rdx
    test ebp, ebp
    jz .done
    mov byte ptr [r12], 46
    lea rdi, [r12 + 1]
    mov esi, ebp
    call @fill_zeros
    mov r12, rax
    jmp .done
.scaled:
    lea rax, [rip + @pow10]
    mov rax, [rax + rbp*8]
    mul rdi
    mov rcx, rsi
    neg rcx
    dec rcx
    xor r8d, r8d
    cmp rcx, 128
    jae .vanishes
    cmp rcx, 64
    jb .align
    mov r8, rax
    mov rax, rdx
    xor edx, edx
    sub rcx, 64
.align:
    mov r9d, 1
    shl r9, cl
    dec r9
    and r9, rax
    or r8, r9
    shr rax, cl
    lea r9, [rdx + rdx]
    shr rdx, cl
    xor ecx, 63
    shl r9, cl
    or rax, r9
    mov rdi, rax
    mov rsi, rdx
    shr rdi, 1
    mov rcx, rdx
    shl rcx, 63
    or rdi, rcx
    shr rsi, 1
    and eax, 1
    xor ecx, ecx
    test r8, r8
    setne cl
    or ecx, edi
    and eax, ecx
    add rdi, rax
    adc rsi, 0
    jmp .decimals
.vanishes:
    xor edi, edi
    xor esi, esi
.decimals:
    lea rdx, [rsp + 552]
    call @__fol_rt_u128_digits
    mov r13, rax
    lea rcx, [rsp + 551]
    sub rcx, rbp
.pad:
    cmp r13, rcx
    jbe .copy
    dec r13
    mov byte ptr [r13], 48
    jmp .pad
.copy:
    lea r14, [rcx + 1]
    mov rdi, r12
    mov rsi, r13
    mov rdx, r14
    sub rdx, r13
    call @__fol_rt_memcpy
    add r12, rdx
    test ebp, ebp
    jz .done
    mov byte ptr [r12], 46
    lea rdi, [r12 + 1]
    mov rsi, r14
    mov edx, ebp
    call @__fol_rt_memcpy
    lea r12, [r12 + rbp + 1]
.done:
    mov rax, r12
    sub rax, rbx
    add rsp, 552
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

.export fn fol_rt_float_to_str(v: f64, out: ptr) -> void {
    push rbx
    sub rsp, 512
    mov rbx, rdi
    test rdi, rdi
    jz .done
    movq rdi, xmm0
    mov rsi, rsp
    call @__fol_rt_fmt_f64
    cmp byte ptr [rsp], 78
    jne .store
    mov dword ptr [rsp], 0x6e616e
.store:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_str_set
.done:
    add rsp, 512
    pop rbx
    ret
}

.export fn fol_rt_float_to_str_fixed(v: f64, decimals: i64, out: ptr) -> void {
    push rbx
    sub rsp, 512
    mov rbx, rsi
    test rsi, rsi
    jz .done
    xor esi, esi
    test rdi, rdi
    cmovg rsi, rdi
    mov eax, 17
    cmp rsi, rax
    cmovg rsi, rax
    movq rdi, xmm0
    mov rdx, rsp
    call @__fol_rt_fmt_f64_fixed
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_str_set
.done:
    add rsp, 512
    pop rbx
    ret
}

// Parses a whole decimal float literal: rax = correctly rounded bits, edx = 1
// on success. Short inputs take a single exact multiply or divide; the rest
// produce the mantissa bit by bit from an exact big-integer ratio.
//
// Frame: [0] numerator and [584] denominator with 72 limbs each, [1168] sign
// bit, [1176] first significant digit, [1184] start after the sign.
.export fn __fol_rt_parse_f64(p: ptr, len: u64) -> u64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 1240
    mov rbx, rdi
    lea r12, [rdi + rsi]
    mov qword ptr [rsp + 1168], 0
    cmp rbx, r12
    jae .invalid
    movzx eax, byte ptr [rbx]
    cmp eax, 43
    je .signed
    cmp eax, 45
    jne .body
    mov rcx, 0x8000000000000000
    mov [rsp + 1168], rcx
.signed:
    inc rbx
.body:
    mov [rsp + 1184], rbx
    xor r13d, r13d
    xor r14d, r14d
    xor r15d, r15d
    xor ebp, ebp
.scan:
    cmp rbx, r12
    jae .scanned
    movzx eax, byte ptr [rbx]
    sub eax, 48
    cmp eax, 10
    jae .not_digit
    or ebp, 1
    test ebp, 2
    jz .count
    dec r14
.count:
    test r13, r13
    jnz .significant
    test eax, eax
    jz .advance
    mov [rsp + 1176], rbx
.significant:
    inc r13
    cmp r13, 19
    ja .advance
    lea r15, [r15 + r15*4]
    lea r15, [rax + r15*2]
.advance:
    inc rbx
    jmp .scan
.not_digit:
    cmp eax, -2
    jne .scanned
    test ebp, 2
    jnz .scanned
    or ebp, 2
    inc rbx
    jmp .scan
.scanned:
    test ebp, 1
    jz .named
    cmp rbx, r12
    jae .value
    movzx eax, byte ptr [rbx]
    or eax, 32
    cmp eax, 101
    jne .invalid
    inc rbx
    cmp rbx, r12
    jae .invalid
    xor r8d, r8d
    xor r9d, r9d
    movzx eax, byte ptr [rbx]
    cmp eax, 43
    je .exp_signed
    cmp eax, 45
    jne .exp_digit
    mov r8d, 1
.exp_signed:
    inc rbx
    cmp rbx, r12
    jae .invalid
.exp_digit:
    movzx eax, byte ptr [rbx]
    sub eax, 48
    cmp eax, 10
    jae .invalid
    cmp r9, 0x10000
    jae .exp_next
    lea r9, [r9 + r9*4]
    lea r9, [rax + r9*2]
.exp_next:
    inc rbx
    cmp rbx, r12
    jb .exp_digit
    test r8d, r8d
    jz .exp_apply
    neg r9
.exp_apply:
    add r14, r9
.value:
    test r13, r13
    jz .zero
    lea rax, [r13 + r14]
    cmp rax, 310
    jg .infinite
    cmp rax, -326
    jl .zero
    cmp r13, 19
    ja .rebuild
    mov rax, 0x20000000000000
    cmp r15, rax
    ja .single_limb
    lea rax, [r14 + 18]
    cmp rax, 36
    ja .single_limb
    cvtsi2sd xmm0, r15
    lea rcx, [rip + @pow10]
    test r14, r14
    js .fast_divide
    mov rax, [rcx + r14*8]
    cvtsi2sd xmm1, rax
    mulsd xmm0, xmm1
    jmp .fast_done
.fast_divide:
    mov rdx, r14
    neg rdx
    mov rax, [rcx + rdx*8]
    cvtsi2sd xmm1, rax
    divsd xmm0, xmm1
.fast_done:
    movq rax, xmm0
    jmp .success
.single_limb:
    mov rdi, rsp
    mov rsi, r15
    call @big_set
    jmp .ratio
.rebuild:
    mov rdi, rsp
    xor esi, esi
    call @big_set
    mov rbx, [rsp + 1176]
    mov ebp, 800
    cmp r13, rbp
    cmovb rbp, r13
    sub r13, rbp
    mov esi, 10
.gather:
    movzx edx, byte ptr [rbx]
    inc rbx
    sub edx, 48
    js .gather
    call @big_mul_add
    dec rbp
    jnz .gather
    add r14, r13
.sticky:
    test r13, r13
    jz .ratio
    movzx eax, byte ptr [rbx]
    inc rbx
    sub eax, 48
    js .sticky
    dec r13
    test eax, eax
    jz .sticky
    mov edx, 1
    call @big_mul_add
    dec r14
.ratio:
    lea rdi, [rsp + 584]
    mov esi, 1
    call @big_set
    mov rdi, rsp
    mov esi, r14d
    test r14, r14
    jns .apply_power
    lea rdi, [rsp + 584]
    neg esi
.apply_power:
    call @big_mul_pow10
    lea rdi, [rsp + 584]
    call @big_bits
    mov r14, rax
    mov rdi, rsp
    call @big_bits
    sub r14, rax
    mov rdi, rsp
    mov esi, r14d
    jns .equalize
    lea rdi, [rsp + 584]
    neg esi
.equalize:
    call @big_shl
    mov rdi, rsp
    lea rsi, [rsp + 584]
    call @big_cmp
    test eax, eax
    jns .normalized
    mov esi, 1
    call @big_shl
    inc r14
.normalized:
    neg r14
    cmp r14, 1023
    jg .infinite
    mov r13d, 53
    lea rax, [r14 + 1075]
    cmp rax, r13
    cmovl r13, rax
    xor r15d, r15d
    test r13, r13
    js .zero
    mov rbp, r13
    jz .round
.bit:
    add r15, r15
    mov rdi, rsp
    lea rsi, [rsp + 584]
    call @big_cmp
    test eax, eax
    js .double
    call @big_sub
    inc r15
.double:
    mov esi, 1
    call @big_shl
    dec rbp
    jnz .bit
.round:
    mov rdi, rsp
    lea rsi, [rsp + 584]
    call @big_cmp
    test eax, eax
    js .assemble
    jnz .round_up
    test r15d, 1
    jz .assemble
.round_up:
    inc r15
.assemble:
    mov rax, r15
    cmp r13, 53
    jne .success
    lea rcx, [r14 + 1022]
    shl rcx, 52
    add rax, rcx
    jmp .success
.zero:
    xor eax, eax
    jmp .success
.infinite:
    mov rax, 0x7ff0000000000000
.success:
    or rax, [rsp + 1168]
    mov edx, 1
    jmp .done
.named:
    mov rbx, [rsp + 1184]
    sub r12, rbx
    cmp r12, 3
    je .three
    cmp r12, 8
    jne .invalid
    mov rax, [rbx]
    mov rcx, 0xdfdfdfdfdfdfdfdf
    and rax, rcx
    mov rcx, 0x5954494e49464e49
    cmp rax, rcx
    je .infinite
    jmp .invalid
.three:
    movzx eax, word ptr [rbx]
    movzx ecx, byte ptr [rbx + 2]
    shl ecx, 16
    or eax, ecx
    and eax, 0xdfdfdf
    cmp eax, 0x464e49
    je .infinite
    cmp eax, 0x4e414e
    jne .invalid
    mov rax, 0x7ff8000000000000
    jmp .success
.invalid:
    xor eax, eax
    xor edx, edx
.done:
    add rsp, 1240
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

.export fn fol_rt_parse_flt(p: ptr, len: u64, out_ok: ptr) -> f64 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_rt_trim
    mov rdi, rax
    mov rsi, rdx
    call @__fol_rt_parse_f64
    mov [rsp + 24], rax
    mov r12d, edx
    mov rdi, rsp
    call @__fol_rt_text_free
    test rbx, rbx
    jz .done
    mov byte ptr [rbx], r12b
.done:
    mov rax, [rsp + 24]
    movq xmm0, rax
    add rsp, 40
    pop r12
    pop rbx
    ret
}

// Accepts only finite numbers with no surrounding white space; anything else is
// NaN.
.export fn fol_rt_parse_flt_strict(p: ptr, len: u64, out_ok: ptr) -> f64 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_rt_trim
    xor r12d, r12d
    cmp rdx, [rsp + 8]
    jne .reject
    mov rdi, rax
    mov rsi, rdx
    call @__fol_rt_parse_f64
    test edx, edx
    jz .reject
    mov rcx, 0x7ff0000000000000
    mov rdx, rax
    and rdx, rcx
    cmp rdx, rcx
    je .reject
    mov r12d, 1
    jmp .report
.reject:
    mov rax, 0x7ff8000000000000
.report:
    mov [rsp + 24], rax
    mov rdi, rsp
    call @__fol_rt_text_free
    test rbx, rbx
    jz .done
    mov byte ptr [rbx], r12b
.done:
    mov rax, [rsp + 24]
    movq xmm0, rax
    add rsp, 40
    pop r12
    pop rbx
    ret
}

// Digits accumulate with the sign of the result, which keeps the most negative
// value in range.
.export fn fol_rt_parse_int(p: ptr, len: u64, out_ok: ptr) -> i64 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_rt_trim
    lea rdx, [rax + rdx]
    mov rsi, rax
    xor r12d, r12d
    xor r8d, r8d
    xor eax, eax
    cmp rsi, rdx
    jae .finish
    movzx ecx, byte ptr [rsi]
    cmp ecx, 43
    je .signed
    cmp ecx, 45
    jne .digit
    mov r8d, 1
.signed:
    inc rsi
    cmp rsi, rdx
    jae .finish
.digit:
    movzx ecx, byte ptr [rsi]
    sub ecx, 48
    cmp ecx, 10
    jae .reject
    imul rax, rax, 10
    jo .reject
    test r8d, r8d
    jnz .downward
    add rax, rcx
    jo .reject
    jmp .next
.downward:
    sub rax, rcx
    jo .reject
.next:
    inc rsi
    cmp rsi, rdx
    jb .digit
    mov r12d, 1
    jmp .finish
.reject:
    xor eax, eax
.finish:
    mov [rsp + 24], rax
    mov rdi, rsp
    call @__fol_rt_text_free
    test rbx, rbx
    jz .done
    mov byte ptr [rbx], r12b
.done:
    mov rax, [rsp + 24]
    add rsp, 40
    pop r12
    pop rbx
    ret
}
