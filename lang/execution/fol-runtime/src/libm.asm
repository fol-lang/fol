.arch x86_64
.abi sysv64

// Elementary functions in 128-bit integer arithmetic with one final rounding.
// A wide number is a significand hi:lo with its top bit set, standing for a
// value in [1, 2), and a binary exponent. A 128-bit fraction is hi:lo / 2^128.

.section .rodata, align=8
two_32:
    .quad 0x41f0000000000000

.section .text, align=16

// Rounds the nonzero hi:lo / 2^127 * 2^exp to nearest even; sign is bit 63.
fn __fol_libm_round(hi: u64, lo: u64, exp: i64, sign: u64) -> f64 {
    mov r8, rcx
    test rdi, rdi
    jnz .high
    mov rdi, rsi
    xor esi, esi
    sub rdx, 64
.high:
    bsr rcx, rdi
    xor ecx, 63
    jz .placed
    sub rdx, rcx
    mov rax, rsi
    shl rdi, cl
    shl rsi, cl
    neg ecx
    shr rax, cl
    or rdi, rax
.placed:
    cmp rdx, 1023
    jg .infinite
    lea r9, [rdx + 1022]
    test r9, r9
    jns .pack
    // Subnormal: shift further right, keeping lost bits below.
    mov rcx, r9
    neg rcx
    cmp rcx, 53
    ja .zero
    mov rax, rdi
    shr rdi, cl
    neg ecx
    shl rax, cl
    cmp rsi, 1
    sbb rsi, rsi
    inc rsi
    or rsi, rax
    xor r9d, r9d
.pack:
    mov rax, rdi
    shr rax, 11
    and edi, 0x7ff
    mov ecx, eax
    and ecx, 1
    // Carry when the lost part plus the odd bit exceeds one half.
    add rsi, rcx
    adc rdi, 0
    xor edx, edx
    cmp rdx, rsi
    mov edx, 0x400
    sbb rdx, rdi
    adc rax, 0
    shl r9, 52
    add rax, r9
.signed:
    or rax, r8
    movq xmm0, rax
    ret
.infinite:
    mov rax, 0x7ff0000000000000
    jmp .signed
.zero:
    xor eax, eax
    jmp .signed
}

// Splits nonzero finite bits into a significand with its top bit set in rax
// and the exponent in rdx, ignoring the sign.
fn __fol_libm_unpack(bits: u64) -> u64 {
    mov rax, rdi
    mov rdx, rdi
    shl rdx, 1
    shr rdx, 53
    jz .subnormal
    shl rax, 11
    bts rax, 63
    sub rdx, 1023
    ret
.subnormal:
    shl rax, 12
    bsr rcx, rax
    xor ecx, 63
    shl rax, cl
    mov rdx, -1023
    sub rdx, rcx
    ret
}

// Normalizes nonzero hi:lo with exponent exp into rax:rdx and rcx.
fn __fol_libm_norm(hi: u64, lo: u64, exp: i64) -> u64 {
    mov r8, rdx
    test rdi, rdi
    jnz .high
    mov rdi, rsi
    xor esi, esi
    sub r8, 64
.high:
    bsr rcx, rdi
    xor ecx, 63
    jz .done
    sub r8, rcx
    mov rax, rsi
    shl rdi, cl
    shl rsi, cl
    neg ecx
    shr rax, cl
    or rdi, rax
.done:
    mov rax, rdi
    mov rdx, rsi
    mov rcx, r8
    ret
}

// High 128 bits of a 256-bit product, in rax:rdx.
fn __fol_libm_mul(a_hi: u64, a_lo: u64, b_hi: u64, b_lo: u64) -> u64 {
    mov r8, rdx
    mov rax, rsi
    mul rcx
    mov r9, rdx
    mov rax, rdi
    mul rcx
    add r9, rax
    adc rdx, 0
    mov r10, rdx
    xor r11d, r11d
    mov rax, rsi
    mul r8
    add r9, rax
    adc r10, rdx
    adc r11, 0
    mov rax, rdi
    mul r8
    add rax, r10
    adc rdx, r11
    xchg rax, rdx
    ret
}

// Shifts hi:lo right by n >= 0, in rax:rdx.
fn __fol_libm_shr(hi: u64, lo: u64, n: u64) -> u64 {
    mov rcx, rdx
    cmp rcx, 128
    jae .zero
    cmp ecx, 64
    jb .low
    mov rsi, rdi
    xor edi, edi
    sub ecx, 64
.low:
    mov rdx, rsi
    mov rax, rdi
    lea r8, [rdi + rdi]
    shr rdx, cl
    shr rax, cl
    xor ecx, 63
    shl r8, cl
    or rdx, r8
    ret
.zero:
    xor eax, eax
    xor edx, edx
    ret
}

// Evaluates a polynomial at the fraction x by Horner's rule, in rax:rdx. The
// table holds count fractions, highest degree first; mask is all ones when
// the terms alternate in sign and zero when they do not.
fn __fol_libm_poly(x_hi: u64, x_lo: u64, table: ptr, count: u64, mask: u64) -> u64 {
    push rbx
    mov r11, rdx
    mov r10, [r11]
    mov r9, [r11 + 8]
.term:
    dec rcx
    jz .done
    add r11, 16
    mov rax, r9
    mul rsi
    mov rbx, rdx
    mov rax, r10
    mul rdi
    mov r10, rdx
    mov rax, r9
    mul rdi
    add rax, rbx
    adc rdx, 0
    add rax, r10
    adc rdx, 0
    xor rax, r8
    xor rdx, r8
    bt r8, 0
    adc rax, [r11]
    adc rdx, [r11 + 8]
    mov r10, rax
    mov r9, rdx
    jmp .term
.done:
    mov rax, r9
    mov rdx, r10
    pop rbx
    ret
}

// The same in one limb, in rax, for terms that fade quickly.
fn __fol_libm_poly_short(x: u64, table: ptr, count: u64, mask: u64) -> u64 {
    mov r8, rcx
    mov rcx, rdx
    mov rax, [rsi + 8]
.term:
    dec rcx
    jz .done
    add rsi, 16
    mul rdi
    mov rax, rdx
    xor rax, r8
    add rax, [rsi + 8]
    jmp .term
.done:
    ret
}

// Tells whether a quick significand with its top bit set could round to either
// side: whether what is cut off lies next to one half.
fn __fol_libm_in_doubt(hi: u64) -> u64 {
    and edi, 0x7ff
    sub rdi, 1008
    xor eax, eax
    cmp rdi, 33
    adc eax, 0
    ret
}

// Quotient of two significands as a fraction with its top bit set in rax:rdx.
// rcx is 1 when the dividend was halved first.
fn __fol_libm_div(n_hi: u64, n_lo: u64, d_hi: u64, d_lo: u64) -> u64 {
    push rbx
    push r12
    push r13
    mov r8, rdx
    mov r9, rcx
    xor r10d, r10d
    xor r12d, r12d
    cmp rsi, r9
    mov rax, rdi
    sbb rax, r8
    jb .ordered
    mov r10, rsi
    shl r10, 63
    shr rsi, 1
    mov rax, rdi
    shl rax, 63
    or rsi, rax
    shr rdi, 1
    inc r12d
.ordered:
    mov r13d, 2
.digit:
    // Estimate 64 quotient bits from the high limb, then correct downward.
    mov rcx, -1
    cmp rdi, r8
    jae .estimated
    mov rax, rsi
    mov rdx, rdi
    div r8
    mov rcx, rax
.estimated:
    mov rax, rcx
    mul r9
    sub r10, rax
    sbb rsi, rdx
    sbb rdi, 0
    mov rax, rcx
    mul r8
    sub rsi, rax
    sbb rdi, rdx
    jns .corrected
.correct:
    dec rcx
    add r10, r9
    adc rsi, r8
    adc rdi, 0
    js .correct
.corrected:
    dec r13d
    jz .done
    mov rbx, rcx
    mov rdi, rsi
    mov rsi, r10
    xor r10d, r10d
    jmp .digit
.done:
    mov rax, rbx
    mov rdx, rcx
    mov rcx, r12
    pop r13
    pop r12
    pop rbx
    ret
}

// Floor of the square root of hi:lo >= 2^126 in rax, with the remainder's low
// limb in rdx and its top bit in rcx.
fn __fol_libm_root(hi: u64, lo: u64) -> u64 {
    // A double estimate, raised above the root, then one Newton step.
    mov rax, rdi
    shr rax, 2
    cvtsi2sd xmm0, rax
    sqrtsd xmm0, xmm0
    mulsd xmm0, [rip + @two_32]
    cvttsd2si r8, xmm0
    add r8, 4096
    mov rcx, -1
    add r8, r8
    cmovc r8, rcx
    cmp rdi, r8
    jae .refined
    mov rax, rsi
    mov rdx, rdi
    div r8
    add r8, rax
    rcr r8, 1
.refined:
    mov rax, r8
    mul r8
    mov r9, rsi
    mov rcx, rdi
    sub r9, rax
    sbb rcx, rdx
    jnc .done
.lower:
    // Removing one from the root returns 2 * root + 1 to the remainder.
    lea rax, [r8 - 1]
    add r9, rax
    adc rcx, 0
    add r9, r8
    adc rcx, 0
    mov r8, rax
    test rcx, rcx
    js .lower
.done:
    mov rax, r8
    mov rdx, r9
    ret
}

// Base-2 logarithm of positive finite bits as a wide number in rax:rdx and rcx,
// with a sign mask in r8. The significand is zero for an argument of one. The
// quick way is off by up to 2^-70, or by 2^-61 of a result below 2^-11.
fn __fol_libm_log2(bits: u64, quick: u64) -> u64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 8
    mov rbp, rsi
    call @__fol_libm_unpack
    // Argument = 2^r12 * m with m in [45/64, 90/64) held over 2^53.
    mov r12, rdx
    xor edx, edx
    mov rcx, 0xb400000000000000
    cmp rax, rcx
    setae dl
    add r12, rdx
    lea ecx, [rdx + 10]
    shr rax, cl
    mov rcx, rax
    shr rcx, 47
    lea rcx, [rcx + rcx*2 - 135]
    lea r13, [rip + @__fol_libm_log_coarse]
    lea r13, [r13 + rcx*8]
    mov rcx, [r13]
    imul rax, rcx
    // The second multiplier leaves 1 + z with |z| near 2^-12, over 2^75.
    mov rcx, 0x1ffe000000000000
    mov rdx, rax
    sub rdx, rcx
    sar rdx, 50
    lea rdx, [rdx + rdx*2 + 96]
    lea r14, [rip + @__fol_libm_log_fine]
    lea r14, [r14 + rdx*8]
    mov rcx, [r14]
    mul rcx
    sub rdx, 2048
    mov r15, rdx
    sar r15, 63
    xor rax, r15
    sub rax, r15
    mov rbx, rax
    // log2(1 + z) = 2 z H(z) with H evaluated at the fraction |z|.
    mov rdi, rax
    shr rdi, 11
    test rbp, rbp
    jz .long
    lea rsi, [rip + @__fol_libm_log_poly + 80]
    mov edx, 7
    mov rcx, r15
    not rcx
    call @__fol_libm_poly_short
    xor edx, edx
    jmp .series
.long:
    mov rsi, rax
    shl rsi, 53
    lea rdx, [rip + @__fol_libm_log_poly]
    mov ecx, 12
    mov r8, r15
    not r8
    call @__fol_libm_poly
.series:
    mov rcx, [r13 + 16]
    or rcx, [r14 + 16]
    or rcx, r12
    jnz .sum
    // Next to one the logarithm is the series alone, relative to z.
    mov r8, r15
    test rbx, rbx
    jz .exact_one
    bsr rcx, rbx
    lea r12, [rcx - 74]
    xor ecx, 63
    shl rbx, cl
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    xor ecx, ecx
    call @__fol_libm_mul
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r12
    call @__fol_libm_norm
    mov r8, r15
    jmp .done
.exact_one:
    xor eax, eax
    xor edx, edx
    xor ecx, ecx
    jmp .done
.sum:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    shr rdx, 11
    mov rcx, rbx
    shl rcx, 53
    call @__fol_libm_mul
    add rdx, rdx
    adc rax, rax
    // r12:rax:rdx gathers the exponent, series and both table logarithms.
    xor rdx, r15
    xor rax, r15
    bt r15, 0
    adc rdx, 0
    adc rax, 0
    adc r12, r15
    mov rcx, [r13 + 16]
    mov rsi, rcx
    sar rsi, 63
    add rdx, [r13 + 8]
    adc rax, rcx
    adc r12, rsi
    mov rcx, [r14 + 16]
    mov rsi, rcx
    sar rsi, 63
    add rdx, [r14 + 8]
    adc rax, rcx
    adc r12, rsi
    mov r15, r12
    sar r15, 63
    xor rdx, r15
    xor rax, r15
    xor r12, r15
    bt r15, 0
    adc rdx, 0
    adc rax, 0
    adc r12, 0
    jnz .whole
    mov rdi, rax
    mov rsi, rdx
    mov rdx, -1
    call @__fol_libm_norm
    mov r8, r15
    jmp .done
.whole:
    // Align the integer limb's top bit; it holds at most eleven bits.
    bsr r8, r12
    mov ecx, r8d
    xor ecx, 63
    shl r12, cl
    mov rsi, rax
    shl rsi, cl
    neg ecx
    shr rax, cl
    shr rdx, cl
    or rax, r12
    or rdx, rsi
    mov rcx, r8
    mov r8, r15
.done:
    add rsp, 8
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// 2 to the power hi:lo * y, where y is a single-limb significand, exp <= 11 the
// product's exponent and mask all ones for a negative power. Returns a
// significand in rax:rdx and its exponent in rcx. The quick way is off by up to
// 2^-60 of the result.
fn __fol_libm_exp2(hi: u64, lo: u64, y: u64, exp: i64, mask: i64, quick: u64) -> u64 {
    push rbp
    sub rsp, 8
    mov rbp, r9
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov r9, rdx
    mov r12, rcx
    mov rax, rsi
    mul r9
    mov r10, rax
    mov r11, rdx
    mov rax, rdi
    mul r9
    add r11, rax
    adc rdx, 0
    // Shift the product to an integer limb rdx over the fraction r11:r10.
    mov ecx, 62
    sub rcx, r12
.limb:
    cmp rcx, 64
    jb .bits
    mov r10, r11
    mov r11, rdx
    xor edx, edx
    sub rcx, 64
    cmp rcx, 128
    jb .limb
    xor r10d, r10d
    xor r11d, r11d
    xor ecx, ecx
.bits:
    lea rax, [r11 + r11]
    lea rdi, [rdx + rdx]
    shr r10, cl
    shr r11, cl
    shr rdx, cl
    xor ecx, 63
    shl rax, cl
    shl rdi, cl
    or r10, rax
    or r11, rdi
    xor r10, r8
    xor r11, r8
    xor rdx, r8
    bt r8, 0
    adc r10, 0
    adc r11, 0
    adc rdx, 0
    mov r12, rdx
    // Ten fraction bits select table powers; the rest times ln 2 is t.
    mov rbx, r11
    shr rbx, 59
    shl rbx, 4
    mov r15, r11
    shr r15, 50
    and r15d, 0x1f0
    mov rdi, r11
    shl rdi, 10
    shr rdi, 10
    mov rsi, r10
    mov rdx, [rip + @__fol_libm_ln2 + 8]
    mov rcx, [rip + @__fol_libm_ln2]
    call @__fol_libm_mul
    mov r13, rax
    mov r14, rdx
    // e^t - 1 = t + t^2 P(t).
    mov rdi, rax
    test rbp, rbp
    jz .long
    lea rsi, [rip + @__fol_libm_exp_poly + 48]
    mov edx, 6
    xor ecx, ecx
    call @__fol_libm_poly_short
    mul r13
    mov rax, rdx
    mul r13
    add r13, rdx
    jmp .powers
.long:
    mov rsi, rdx
    lea rdx, [rip + @__fol_libm_exp_poly]
    mov ecx, 9
    xor r8d, r8d
    call @__fol_libm_poly
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_mul
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_mul
    add r14, rdx
    adc r13, rax
.powers:
    lea r8, [rip + @__fol_libm_exp_coarse]
    mov rsi, [r8 + rbx]
    mov rdi, [r8 + rbx + 8]
    lea r8, [rip + @__fol_libm_exp_fine]
    mov rcx, [r8 + r15]
    mov rdx, [r8 + r15 + 8]
    call @__fol_libm_mul
    mov rbx, rax
    mov r15, rdx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_mul
    add rdx, r15
    adc rax, rbx
    add rdx, rdx
    adc rax, rax
    mov rcx, r12
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    add rsp, 8
    pop rbp
    ret
}

// Reduces |x| modulo pi / 2 to a wide number in [0, pi / 4] in rax:rdx and rcx.
// r8 is the quadrant and r9 a sign mask of the reduced argument.
fn __fol_libm_reduce(bits: u64) -> u64 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    btr rdi, 63
    mov rbx, rdi
    call @__fol_libm_unpack
    mov rcx, 0x3fe921fb54442d18
    cmp rbx, rcx
    ja .large
    mov rcx, rdx
    xor edx, edx
    xor r8d, r8d
    xor r9d, r9d
    jmp .done
.large:
    // Take the 256 bits of 2 / pi that matter modulo four turns.
    shr rax, 11
    mov rbx, rax
    lea rcx, [rdx + 10]
    mov rax, rcx
    shr rax, 6
    and ecx, 63
    lea rsi, [rip + @__fol_libm_two_over_pi]
    lea rsi, [rsi + rax*8]
    mov r8, [rsi]
    mov r9, [rsi + 8]
    mov r10, [rsi + 16]
    mov r11, [rsi + 24]
    mov rdi, [rsi + 32]
    shl r8, cl
    mov r12, r9
    shl r9, cl
    mov r13, r10
    shl r10, cl
    mov r14, r11
    shl r11, cl
    xor ecx, 63
    shr r12, cl
    shr r12, 1
    or r8, r12
    shr r13, cl
    shr r13, 1
    or r9, r13
    shr r14, cl
    shr r14, 1
    or r10, r14
    shr rdi, cl
    shr rdi, 1
    or r11, rdi
    // r8:r9:r10:r11 times the significand, keeping the low 256 bits.
    mov rax, r11
    mul rbx
    mov r12, rax
    mov r13, rdx
    mov rax, r10
    mul rbx
    add r13, rax
    adc rdx, 0
    mov r14, rdx
    mov rax, r9
    mul rbx
    add r14, rax
    adc rdx, 0
    mov r15, rdx
    imul r8, rbx
    add r15, r8
    // The top two bits are the quadrant over a fraction of a quarter turn.
    mov r8, r15
    shr r8, 62
    shl r15, 2
    mov rax, r14
    shr rax, 62
    or r15, rax
    mov rax, r13
    shr rax, 62
    shl r14, 2
    or r14, rax
    mov rax, r12
    shr rax, 62
    shl r13, 2
    or r13, rax
    shl r12, 2
    // Round to the nearest quadrant, taking the magnitude of what is left.
    mov r9, r15
    sar r9, 63
    sub r8, r9
    and r8d, 3
    xor r12, r9
    xor r13, r9
    xor r14, r9
    xor r15, r9
    bt r9, 0
    adc r12, 0
    adc r13, 0
    adc r14, 0
    adc r15, 0
    // Normalize the fraction and scale it by pi / 2.
    mov rbx, -1
.limb:
    test r15, r15
    jnz .top
    mov r15, r14
    mov r14, r13
    mov r13, r12
    xor r12d, r12d
    sub rbx, 64
    jmp .limb
.top:
    bsr rcx, r15
    xor ecx, 63
    sub rbx, rcx
    shl r15, cl
    mov rax, r14
    shl r14, cl
    xor ecx, 63
    shr rax, cl
    shr rax, 1
    or r15, rax
    shr r13, cl
    shr r13, 1
    or r14, r13
    mov r12, r8
    mov r13, r9
    mov rdi, r15
    mov rsi, r14
    mov rdx, [rip + @__fol_libm_half_pi + 8]
    mov rcx, [rip + @__fol_libm_half_pi]
    call @__fol_libm_mul
    mov rdi, rax
    mov rsi, rdx
    lea rdx, [rbx + 1]
    call @__fol_libm_norm
    mov r8, r12
    mov r9, r13
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Square of a wide number below one, as a fraction in rax:rdx.
fn __fol_libm_square(hi: u64, lo: u64, exp: i64) -> u64 {
    push rbx
    mov rbx, rdx
    mov rdx, rdi
    mov rcx, rsi
    call @__fol_libm_mul
    mov rdi, rax
    mov rsi, rdx
    mov rdx, -2
    sub rdx, rbx
    sub rdx, rbx
    call @__fol_libm_shr
    pop rbx
    ret
}

// Sine of a wide number in [0, pi / 4], not normalized, in rax:rdx and rcx.
fn __fol_libm_sin_kernel(hi: u64, lo: u64, exp: i64) -> u64 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    call @__fol_libm_square
    mov r14, rax
    mov r15, rdx
    mov rdi, rax
    mov rsi, rdx
    lea rdx, [rip + @__fol_libm_sin_poly]
    mov ecx, 15
    mov r8, -1
    call @__fol_libm_poly
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r14
    mov rcx, r15
    call @__fol_libm_mul
    not rax
    not rdx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    mov rcx, r12
    call @__fol_libm_mul
    mov rcx, r13
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Cosine of a wide number in [0, pi / 4], in rax:rdx and rcx.
fn __fol_libm_cos_kernel(hi: u64, lo: u64, exp: i64) -> u64 {
    push r14
    push r15
    sub rsp, 8
    call @__fol_libm_square
    mov r14, rax
    mov r15, rdx
    mov rdi, rax
    mov rsi, rdx
    lea rdx, [rip + @__fol_libm_cos_poly]
    mov ecx, 16
    mov r8, -1
    call @__fol_libm_poly
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r14
    mov rcx, r15
    call @__fol_libm_mul
    not rax
    not rdx
    mov rcx, -1
    add rsp, 8
    pop r15
    pop r14
    ret
}

// Sine of x a quarter turn times shift ahead: 0 for sine, 1 for cosine.
fn __fol_libm_circular(x: f64, shift: u64) -> f64 {
    push rbx
    push r12
    sub rsp, 8
    movq rax, xmm0
    mov rbx, rdi
    mov r12, rax
    mov rcx, rax
    btr rcx, 63
    mov rdx, 0x7ff0000000000000
    cmp rcx, rdx
    jae .invalid
    test rcx, rcx
    jz .zero
    mov rdi, rax
    call @__fol_libm_reduce
    // The sign of the argument matters to sine only.
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    shr r12, 63
    xor eax, eax
    test ebx, ebx
    cmovnz r12, rax
    add r8d, ebx
    and r8d, 3
    mov eax, r8d
    shr eax, 1
    xor r12, rax
    test r8d, 1
    jnz .cosine
    xor r12, r9
    call @__fol_libm_sin_kernel
    jmp .round
.cosine:
    call @__fol_libm_cos_kernel
.round:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    mov rcx, r12
    shl rcx, 63
    call @__fol_libm_round
    jmp .done
.zero:
    test ebx, ebx
    jz .done
    mov rax, 0x3ff0000000000000
    movq xmm0, rax
    jmp .done
.invalid:
    // Infinities become NaN and NaN stays NaN.
    subsd xmm0, xmm0
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_sin_f64(x: f64) -> f64 {
    sub rsp, 8
    xor edi, edi
    call @__fol_libm_circular
    add rsp, 8
    ret
}

.export fn fol_rt_cos_f64(x: f64) -> f64 {
    sub rsp, 8
    mov edi, 1
    call @__fol_libm_circular
    add rsp, 8
    ret
}

.export fn fol_rt_tan_f64(x: f64) -> f64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 24
    movq rax, xmm0
    mov rbx, rax
    btr rax, 63
    mov rdx, 0x7ff0000000000000
    cmp rax, rdx
    jae .invalid
    test rax, rax
    jz .done
    mov rdi, rbx
    shr rbx, 63
    call @__fol_libm_reduce
    // Odd quadrants give the negated cotangent.
    mov r12, r8
    and r12d, 1
    xor rbx, r12
    xor rbx, r9
    mov r13, rax
    mov r14, rdx
    mov r15, rcx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    call @__fol_libm_sin_kernel
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    call @__fol_libm_norm
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rbp, rcx
    mov rdi, r13
    mov rsi, r14
    mov rdx, r15
    call @__fol_libm_cos_kernel
    // The cosine's exponent is -1; the quotient's is their difference.
    inc rbp
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    xchg rax, rdx
    mov rcx, rax
    test r12d, r12d
    jz .divide
    neg rbp
    xchg rdi, rdx
    xchg rsi, rcx
.divide:
    call @__fol_libm_div
    mov rdi, rax
    mov rsi, rdx
    lea rdx, [rcx + rbp - 1]
    mov rcx, rbx
    shl rcx, 63
    call @__fol_libm_round
    jmp .done
.invalid:
    subsd xmm0, xmm0
.done:
    add rsp, 24
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

// Logarithm of x to the base whose factor * 2^exp is its log2's reciprocal.
fn __fol_libm_log(x: f64, factor: ptr, exp: i64) -> f64 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    movq rdi, xmm0
    mov rdx, 0x7ff0000000000000
    cmp rdi, rdx
    jae .special
    test rdi, rdi
    jz .special
    mov [rsp], rdi
    mov esi, 1
.again:
    mov [rsp + 8], rsi
    call @__fol_libm_log2
    test rax, rax
    jz .zero
    // Small logarithms are too coarse the quick way.
    cmp rcx, -6
    jge .scale
    cmp qword ptr [rsp + 8], 0
    jne .long
.scale:
    add rcx, r12
    mov [rsp + 16], rcx
    mov [rsp + 24], r8
    test rbx, rbx
    jz .check
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rbx + 8]
    mov rcx, [rbx]
    call @__fol_libm_mul
.check:
    cmp qword ptr [rsp + 8], 0
    je .round
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rsp + 16]
    call @__fol_libm_norm
    mov [rsp + 16], rcx
    mov [rsp + 32], rax
    mov rdi, rax
    call @__fol_libm_in_doubt
    test eax, eax
    mov rax, [rsp + 32]
    jz .round
.long:
    mov rdi, [rsp]
    xor esi, esi
    jmp .again
.round:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rsp + 16]
    mov rcx, [rsp + 24]
    shl rcx, 63
    call @__fol_libm_round
    jmp .done
.zero:
    xorpd xmm0, xmm0
    jmp .done
.special:
    // Zeros give -inf, +inf itself, negative values and NaN give NaN.
    lea rax, [rdi + rdi]
    test rax, rax
    jz .pole
    cmp rdi, rdx
    je .done
    ucomisd xmm0, xmm0
    jp .nan
    subsd xmm0, xmm0
    divsd xmm0, xmm0
    jmp .done
.nan:
    addsd xmm0, xmm0
    jmp .done
.pole:
    mov rax, 0xfff0000000000000
    movq xmm0, rax
.done:
    add rsp, 40
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_ln_f64(x: f64) -> f64 {
    lea rcx, [rip + @__fol_libm_ln_quick]
    movq rax, xmm0
    // Next to one, 1 + r is the argument itself.
    mov rdx, 0x3fefe00000000000
    mov rsi, rax
    sub rsi, rdx
    mov rdx, 0x400000000000
    cmp rsi, rdx
    jae .far
    movapd xmm4, xmm0
    movsd xmm7, [rcx + 96]
    subsd xmm4, xmm7
    movapd xmm7, xmm4
    xorpd xmm1, xmm1
    xorpd xmm5, xmm5
    xorpd xmm6, xmm6
    jmp .series
.far:
    mov rdx, 0x10000000000000
    mov rsi, rax
    sub rsi, rdx
    mov rdx, 0x7fe0000000000000
    cmp rsi, rdx
    jae .exact
    // x = 2^k * m with m from 11/16, and m * c = 1 + r with r in two parts.
    mov rsi, 0x3fe6000000000000
    mov rdx, rax
    sub rdx, rsi
    mov rsi, rdx
    sar rsi, 52
    mov r8, rsi
    shl r8, 52
    sub rax, r8
    shr rdx, 45
    and edx, 127
    lea rdx, [rdx + rdx*2]
    lea r8, [rip + @__fol_libm_ln_inverses]
    lea rdx, [r8 + rdx*8]
    movq xmm1, rax
    and rax, -67108864
    movq xmm2, rax
    subsd xmm1, xmm2
    movsd xmm3, [rdx]
    mulsd xmm2, xmm3
    mulsd xmm1, xmm3
    movsd xmm3, [rcx + 96]
    subsd xmm2, xmm3
    movapd xmm4, xmm2
    addsd xmm4, xmm1
    // k * ln 2 - ln c, whose first part adds up without an error.
    xorpd xmm5, xmm5
    cvtsi2sd xmm5, rsi
    movsd xmm7, [rcx]
    mulsd xmm7, xmm5
    movsd xmm3, [rdx + 8]
    addsd xmm7, xmm3
    addsd xmm7, xmm2
    movsd xmm3, [rcx + 8]
    mulsd xmm5, xmm3
    movsd xmm3, [rdx + 16]
    addsd xmm5, xmm3
    movsd xmm6, [rcx + 88]
.series:
    // ln(1 + r) = r - r^2 / 2 + ... + r^9 / 9, with what it leaves in xmm5.
    movapd xmm2, xmm4
    mulsd xmm2, xmm4
    movsd xmm3, [rcx + 72]
    mulsd xmm3, xmm4
    movsd xmm8, [rcx + 64]
    addsd xmm3, xmm8
    mulsd xmm3, xmm2
    movsd xmm8, [rcx + 56]
    mulsd xmm8, xmm4
    movsd xmm9, [rcx + 48]
    addsd xmm8, xmm9
    addsd xmm3, xmm8
    movapd xmm9, xmm2
    mulsd xmm9, xmm2
    mulsd xmm3, xmm9
    movsd xmm8, [rcx + 40]
    mulsd xmm8, xmm4
    movsd xmm9, [rcx + 32]
    addsd xmm8, xmm9
    mulsd xmm8, xmm2
    addsd xmm3, xmm8
    movsd xmm8, [rcx + 24]
    mulsd xmm8, xmm4
    movsd xmm9, [rcx + 16]
    addsd xmm8, xmm9
    addsd xmm3, xmm8
    mulsd xmm3, xmm2
    addsd xmm3, xmm5
    addsd xmm3, xmm1
    // The result is certain if both ends of the error round to it.
    movq rax, xmm4
    btr rax, 63
    movq xmm4, rax
    movsd xmm8, [rcx + 80]
    mulsd xmm4, xmm8
    addsd xmm4, xmm6
    movapd xmm1, xmm3
    addsd xmm1, xmm4
    subsd xmm3, xmm4
    addsd xmm1, xmm7
    addsd xmm3, xmm7
    ucomisd xmm1, xmm3
    jne .exact
    movapd xmm0, xmm1
    ret
.exact:
    sub rsp, 8
    lea rdi, [rip + @__fol_libm_ln2]
    xor esi, esi
    call @__fol_libm_log
    add rsp, 8
    ret
}

.export fn fol_rt_log2_f64(x: f64) -> f64 {
    sub rsp, 8
    xor edi, edi
    xor esi, esi
    call @__fol_libm_log
    add rsp, 8
    ret
}

.export fn fol_rt_log10_f64(x: f64) -> f64 {
    sub rsp, 8
    lea rdi, [rip + @__fol_libm_log10_4]
    mov rsi, -1
    call @__fol_libm_log
    add rsp, 8
    ret
}

.export fn fol_rt_exp_f64(x: f64) -> f64 {
    movq rax, xmm0
    movapd xmm6, xmm0
    shr rax, 52
    and eax, 0x7ff
    sub eax, 0x3e4
    cmp eax, 0x24
    jae .exact
    // x = (128 * k + i) * ln 2 / 128 + r for magnitudes from 2^-27 below 512.
    lea rcx, [rip + @__fol_libm_exp_quick]
    movsd xmm1, [rcx]
    mulsd xmm1, xmm0
    movsd xmm2, [rcx + 8]
    addsd xmm1, xmm2
    movq rax, xmm1
    subsd xmm1, xmm2
    movsd xmm2, [rcx + 16]
    mulsd xmm2, xmm1
    subsd xmm0, xmm2
    movsd xmm7, [rcx + 24]
    mulsd xmm1, xmm7
    movapd xmm3, xmm0
    subsd xmm3, xmm1
    // e^r - 1 = r + r^2 / 2 + ... + r^6 / 720.
    movapd xmm2, xmm3
    mulsd xmm2, xmm3
    movsd xmm4, [rcx + 56]
    mulsd xmm4, xmm3
    movsd xmm7, [rcx + 48]
    addsd xmm4, xmm7
    movsd xmm5, [rcx + 64]
    mulsd xmm5, xmm2
    addsd xmm4, xmm5
    mulsd xmm4, xmm2
    movsd xmm7, [rcx + 40]
    mulsd xmm3, xmm7
    movsd xmm7, [rcx + 32]
    addsd xmm3, xmm7
    addsd xmm4, xmm3
    mulsd xmm4, xmm2
    subsd xmm4, xmm1
    addsd xmm4, xmm0
    // 2^(i / 128) * e^r in two parts.
    mov rsi, rax
    and rsi, -128
    shl rsi, 45
    and eax, 127
    shl eax, 4
    lea rdx, [rip + @__fol_libm_exp_powers]
    movsd xmm1, [rdx + rax]
    mulsd xmm4, xmm1
    movsd xmm7, [rdx + rax + 8]
    addsd xmm4, xmm7
    movapd xmm0, xmm1
    addsd xmm0, xmm4
    subsd xmm1, xmm0
    addsd xmm1, xmm4
    // The result is certain if both ends of the error round to it.
    movsd xmm2, [rcx + 72]
    mulsd xmm2, xmm0
    movapd xmm3, xmm1
    addsd xmm3, xmm2
    subsd xmm1, xmm2
    addsd xmm3, xmm0
    addsd xmm1, xmm0
    ucomisd xmm1, xmm3
    jne .exact
    movq rax, xmm1
    add rax, rsi
    movq xmm0, rax
    ret
.exact:
    movapd xmm0, xmm6
    push rbx
    movq rdi, xmm0
    mov rbx, rdi
    mov rax, rdi
    btr rax, 63
    mov rdx, 0x7ff0000000000000
    cmp rax, rdx
    ja .nan
    test rax, rax
    jz .one
    mov rdx, 0x4090000000000000
    cmp rax, rdx
    jae .huge
    push r12
    sub rsp, 8
    mov r12d, 1
.again:
    mov rdi, rbx
    call @__fol_libm_unpack
    mov rcx, rdx
    mov rdx, rax
    mov rdi, [rip + @__fol_libm_log2e + 8]
    mov rsi, [rip + @__fol_libm_log2e]
    mov r8, rbx
    sar r8, 63
    mov r9, r12
    call @__fol_libm_exp2
    test r12, r12
    jz .round
    mov [rsp], rax
    mov rdi, rax
    call @__fol_libm_in_doubt
    // Results without a full significand round elsewhere.
    xor r12d, r12d
    test eax, eax
    jnz .again
    cmp rcx, -1022
    jl .again
    mov rax, [rsp]
    test rax, rax
    jns .again
.round:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    xor ecx, ecx
    call @__fol_libm_round
    add rsp, 8
    pop r12
    pop rbx
    ret
.huge:
    // Magnitudes from 1024 overflow or vanish.
    xor eax, eax
    mov rdx, 0x7ff0000000000000
    test rbx, rbx
    cmovns rax, rdx
    movq xmm0, rax
    pop rbx
    ret
.one:
    mov rax, 0x3ff0000000000000
    movq xmm0, rax
    pop rbx
    ret
.nan:
    addsd xmm0, xmm0
    pop rbx
    ret
}

// Returns 0 when nonzero finite y is not an integer, 1 when odd and 2 when even.
fn __fol_libm_parity(y: u64) -> u64 {
    sub rsp, 8
    call @__fol_libm_unpack
    mov rcx, rdx
    mov rdx, rax
    xor eax, eax
    test rcx, rcx
    js .done
    mov eax, 2
    cmp rcx, 63
    ja .done
    shl rdx, cl
    lea rcx, [rdx + rdx]
    shr rdx, 63
    sub rax, rdx
    xor edx, edx
    test rcx, rcx
    cmovnz rax, rdx
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_pow_f64(x: f64, y: f64) -> f64 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 32
    movq rbx, xmm0
    movq r12, xmm1
    mov r13, rbx
    btr r13, 63
    mov r14, r12
    btr r14, 63
    mov r9, 0x7ff0000000000000
    mov r10, 0x3ff0000000000000
    // An exponent of zero or a base of one gives one, except for a signaling NaN.
    mov r8, 0x7ff8000000000000
    cmp r13, r9
    jbe .base_quiet
    cmp r13, r8
    jb .nan
.base_quiet:
    test r14, r14
    jz .one
    cmp rbx, r10
    jne .nans
    cmp r14, r9
    jbe .one
    cmp r14, r8
    jae .one
.nans:
    cmp r13, r9
    ja .nan
    cmp r14, r9
    ja .nan
    je .exponent_infinite
    mov rdi, r12
    call @__fol_libm_parity
    mov r9, 0x7ff0000000000000
    // r15 is the result's sign bit.
    xor r15d, r15d
    test rbx, rbx
    jns .sign_known
    cmp eax, 1
    sete r15b
    shl r15, 63
.sign_known:
    test r13, r13
    jz .base_zero
    cmp r13, r9
    je .base_infinite
    test rbx, rbx
    jns .finite
    test eax, eax
    jz .undefined
.finite:
    // The quick way is for exponents below 32.
    mov [rsp + 16], r13
    mov rax, 0x4040000000000000
    xor esi, esi
    cmp r14, rax
    adc esi, 0
.again:
    mov [rsp + 24], rsi
    mov rdi, [rsp + 16]
    call @__fol_libm_log2
    test rax, rax
    jz .unit
    // exponent = y * log2|x|, negative when their signs differ.
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rbx, rcx
    mov r13, r8
    mov rax, r12
    sar rax, 63
    xor r13, rax
    mov rdi, r12
    call @__fol_libm_unpack
    mov r14, rdx
    lea rcx, [rbx + rdx]
    cmp rcx, 11
    jge .extreme
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov rdx, rax
    mov r8, r13
    mov r9, [rsp + 24]
    call @__fol_libm_exp2
    cmp qword ptr [rsp + 24], 0
    je .settle
    mov [rsp], rax
    mov rdi, rax
    call @__fol_libm_in_doubt
    xor esi, esi
    test eax, eax
    jnz .again
    // Results without a full significand round elsewhere.
    cmp rcx, -1022
    jl .again
    mov rax, [rsp]
    test rax, rax
    jns .again
    jmp .round
.settle:
    // Exact powers and exact ties arise only for |y| below 128: settle the
    // significand onto its leading 113 bits there.
    cmp r14, 7
    jge .round
    add rdx, 0x4000
    adc rax, 0
    jnc .settled
    bts rax, 63
    inc rcx
.settled:
    and rdx, -32768
.round:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    mov rcx, r15
    call @__fol_libm_round
    jmp .done
.extreme:
    xor eax, eax
    test r13, r13
    jnz .signed
    mov rax, 0x7ff0000000000000
.signed:
    or rax, r15
    movq xmm0, rax
    jmp .done
.unit:
    mov rax, 0x3ff0000000000000
    jmp .signed
.base_zero:
    // Negative exponents turn zeros into infinities and back.
    xor eax, eax
    test r12, r12
    cmovs rax, r9
    jmp .signed
.base_infinite:
    mov rax, r9
    mov ecx, 0
    test r12, r12
    cmovs rax, rcx
    jmp .signed
.exponent_infinite:
    xor r15d, r15d
    mov rax, r10
    cmp r13, r10
    je .signed
    // Growth when the base exceeds one and the exponent is positive.
    setb al
    movzx eax, al
    mov rcx, r12
    shr rcx, 63
    xor eax, ecx
    mov ecx, 0
    cmovz rcx, r9
    mov rax, rcx
    jmp .signed
.undefined:
    subsd xmm0, xmm0
    divsd xmm0, xmm0
    jmp .done
.nan:
    addsd xmm0, xmm1
    jmp .done
.one:
    movq xmm0, r10
.done:
    add rsp, 32
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_hypot_f64(x: f64, y: f64) -> f64 {
    push rbx
    push r12
    push r13
    push r14
    push r15
    movq rbx, xmm0
    movq r12, xmm1
    btr rbx, 63
    btr r12, 63
    mov rax, 0x7ff0000000000000
    cmp rbx, rax
    jae .special
    cmp r12, rax
    jae .special
    cmp rbx, r12
    jae .ordered
    xchg rbx, r12
.ordered:
    test r12, r12
    jz .larger
    mov rdi, rbx
    call @__fol_libm_unpack
    mov r13, rax
    mov r14, rdx
    mov rdi, r12
    call @__fol_libm_unpack
    mov r15, rdx
    sub r14, rdx
    cmp r14, 30
    jge .larger
    // Exact sum of squares in r10:r9:r8, in units of the smaller one's bits.
    shr rax, 11
    mul rax
    mov r8, rax
    mov r9, rdx
    shr r13, 11
    mov rax, r13
    mul r13
    lea rcx, [r14 + r14]
    mov r10, rdx
    mov rsi, rax
    mov r11, rdx
    shl rsi, cl
    shl r11, cl
    shr r10, 1
    mov rdi, rax
    shr rdi, 1
    xor ecx, 63
    shr r10, cl
    shr rdi, cl
    or r11, rdi
    add r8, rsi
    adc r9, r11
    adc r10, 0
    // Normalize by an even shift l, counted in rbx.
    xor ebx, ebx
.limb:
    test r10, r10
    jnz .top
    mov r10, r9
    mov r9, r8
    xor r8d, r8d
    add ebx, 64
    jmp .limb
.top:
    bsr rcx, r10
    xor ecx, 63
    and ecx, -2
    add ebx, ecx
    mov rdi, r10
    shl rdi, cl
    mov rsi, r9
    shl rsi, cl
    mov r12, r8
    shl r12, cl
    xor ecx, 63
    shr r9, cl
    shr r9, 1
    or rdi, r9
    shr r8, cl
    shr r8, 1
    or rsi, r8
    call @__fol_libm_root
    // Any remainder only breaks ties.
    mov rdi, rax
    or rdx, rcx
    or rdx, r12
    mov rsi, rdx
    shr ebx, 1
    lea rdx, [r15 + 43]
    sub rdx, rbx
    xor ecx, ecx
    call @__fol_libm_round
    jmp .done
.larger:
    movq xmm0, rbx
    jmp .done
.special:
    // An infinity wins over a quiet NaN but not over a signaling one.
    cmp rbx, rax
    je .infinite
    cmp r12, rax
    je .infinite
.nan:
    addsd xmm0, xmm1
    jmp .done
.infinite:
    mov rcx, 0x7ff8000000000000
    cmp rbx, rax
    jbe .first_quiet
    cmp rbx, rcx
    jb .nan
.first_quiet:
    cmp r12, rax
    jbe .second_quiet
    cmp r12, rcx
    jb .nan
.second_quiet:
    movq xmm0, rax
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Angle of the point in the frame {y, x: hi, lo, exp; x negative; sign bit},
// both coordinates being nonzero wide magnitudes.
fn __fol_libm_angle(frame: ptr) -> f64 {
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    sub rsp, 40
    mov rbx, rdi
    // Order the coordinates so the ratio is at most one; rbp notes a swap.
    xor ebp, ebp
    mov rdi, [rbx]
    mov rsi, [rbx + 8]
    mov r12, [rbx + 16]
    mov r13, [rbx + 24]
    mov r14, [rbx + 32]
    mov r15, [rbx + 40]
    cmp r14, rsi
    mov rax, r13
    sbb rax, rdi
    mov rax, r15
    sbb rax, r12
    jge .ordered
    xchg rdi, r13
    xchg rsi, r14
    xchg r12, r15
    mov ebp, 1
.ordered:
    // rsi:rdi over r14:r13 with the exponents' difference in r15.
    sub r15, r12
    xor r12d, r12d
    cmp r15, 8
    jge .small
    mov rcx, r15
    mov rdx, rdi
    shr rdx, cl
    shr rdx, 1
    xor eax, eax
    div r13
    mov rcx, 0x100000000000000
    add rax, rcx
    shr rax, 57
    mov r12, rax
    test eax, eax
    jnz .table
.small:
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_div
    dec rcx
    sub rcx, r15
    mov [rsp + 16], rcx
    mov qword ptr [rsp + 24], 0
    jmp .series
.table:
    // r = (64 y - i x) / (64 x + i y) with i / 64 near the ratio.
    mov rdx, r15
    call @__fol_libm_shr
    mov r8, rax
    mov r9, rdx
    mov rsi, r9
    shl rsi, 6
    mov rdi, r8
    shl rdi, 6
    mov rax, r9
    shr rax, 58
    or rdi, rax
    mov rcx, r8
    shr rcx, 58
    mov rax, r14
    mul r12
    sub rsi, rax
    sbb rdi, rdx
    sbb rcx, 0
    mov rax, r13
    mul r12
    sub rdi, rax
    sbb rcx, rdx
    xor rdi, rcx
    xor rsi, rcx
    bt rcx, 0
    adc rsi, 0
    adc rdi, 0
    mov [rsp + 24], rcx
    // The denominator, aligned by its top limb.
    mov rax, r9
    mul r12
    mov r10, rax
    mov r11, rdx
    mov rax, r8
    mul r12
    add r11, rax
    adc rdx, 0
    mov rax, r13
    shr rax, 58
    add rdx, rax
    shl r13, 6
    mov rax, r14
    shr rax, 58
    or r13, rax
    shl r14, 6
    add r10, r14
    adc r11, r13
    adc rdx, 0
    bsr r15, rdx
    mov ecx, r15d
    xor ecx, 63
    shl rdx, cl
    mov r13, r11
    shl r13, cl
    neg ecx
    shr r11, cl
    shr r10, cl
    or r11, rdx
    or r10, r13
    mov r13, r11
    mov r14, r10
    mov rax, rdi
    or rax, rsi
    jnz .residue
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    jmp .fixed
.residue:
    xor edx, edx
    call @__fol_libm_norm
    sub rcx, r15
    sub rcx, 2
    mov [rsp + 16], rcx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_div
    add [rsp + 16], rcx
.series:
    // atan r = r (1 - r^2 P(r^2)).
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rsp + 16]
    call @__fol_libm_square
    mov r13, rax
    mov r14, rdx
    mov rdi, rax
    mov rsi, rdx
    lea rdx, [rip + @__fol_libm_atan_poly]
    mov ecx, 9
    mov r8, -1
    call @__fol_libm_poly
    mov rdi, rax
    mov rsi, rdx
    mov rdx, r13
    mov rcx, r14
    call @__fol_libm_mul
    not rax
    not rdx
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rsp]
    mov rcx, [rsp + 8]
    call @__fol_libm_mul
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rcx, r12
    or rcx, rbp
    or rcx, [rbx + 48]
    jnz .fixed
    mov rdi, rax
    mov rsi, rdx
    mov rdx, [rsp + 16]
    jmp .round
.fixed:
    // Add the table angle and reflect, over 2^126.
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    mov edx, 1
    sub rdx, [rsp + 16]
    call @__fol_libm_shr
    mov rcx, [rsp + 24]
    xor rax, rcx
    xor rdx, rcx
    bt rcx, 0
    adc rdx, 0
    adc rax, 0
    shl r12, 4
    lea r8, [rip + @__fol_libm_atan]
    add rdx, [r8 + r12]
    adc rax, [r8 + r12 + 8]
    lea r8, [rip + @__fol_libm_turns]
    test ebp, ebp
    jz .upright
    mov rsi, [r8]
    mov rdi, [r8 + 8]
    sub rsi, rdx
    sbb rdi, rax
    mov rdx, rsi
    mov rax, rdi
.upright:
    mov rdi, rax
    mov rsi, rdx
    cmp qword ptr [rbx + 48], 0
    je .placed
    mov rsi, [r8 + 16]
    mov rdi, [r8 + 24]
    sub rsi, rdx
    sbb rdi, rax
.placed:
    mov edx, 1
.round:
    mov rcx, [rbx + 56]
    call @__fol_libm_round
    add rsp, 40
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
}

.export fn fol_rt_atan2_f64(y: f64, x: f64) -> f64 {
    push rbx
    push r12
    sub rsp, 72
    ucomisd xmm0, xmm1
    jp .nan
    movq rbx, xmm0
    movq r12, xmm1
    mov rax, r12
    shr rax, 63
    mov [rsp + 48], rax
    mov rax, rbx
    shr rax, 63
    shl rax, 63
    mov [rsp + 56], rax
    btr rbx, 63
    btr r12, 63
    // Two infinities have ratio one; one infinity acts against a zero.
    mov rax, 0x7ff0000000000000
    mov rcx, 0x3ff0000000000000
    cmp r12, rax
    jne .x_finite
    cmp rbx, rax
    mov r12, rcx
    mov edx, 0
    cmovne rbx, rdx
    cmove rbx, rcx
    jmp .axes
.x_finite:
    cmp rbx, rax
    jne .axes
    mov rbx, rcx
    xor r12d, r12d
.axes:
    test rbx, rbx
    jz .horizontal
    test r12, r12
    jz .vertical
    mov rdi, rbx
    call @__fol_libm_unpack
    mov [rsp], rax
    mov qword ptr [rsp + 8], 0
    mov [rsp + 16], rdx
    mov rdi, r12
    call @__fol_libm_unpack
    mov [rsp + 24], rax
    mov qword ptr [rsp + 32], 0
    mov [rsp + 40], rdx
    mov rdi, rsp
    call @__fol_libm_angle
    jmp .done
.horizontal:
    xor eax, eax
    mov rcx, 0x400921fb54442d18
    cmp qword ptr [rsp + 48], 0
    cmovne rax, rcx
    jmp .signed
.vertical:
    mov rax, 0x3ff921fb54442d18
.signed:
    or rax, [rsp + 56]
    movq xmm0, rax
    jmp .done
.nan:
    addsd xmm0, xmm1
.done:
    add rsp, 72
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_atan_f64(x: f64) -> f64 {
    sub rsp, 8
    mov rax, 0x3ff0000000000000
    movq xmm1, rax
    call @fol_rt_atan2_f64
    add rsp, 8
    ret
}

// Stores sqrt(1 - x^2) as a wide number at out, for x a single-limb
// significand with exponent below zero.
fn __fol_libm_cofactor(x: u64, exp: i64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, rdx
    cmp rsi, -64
    jge .square
    mov rax, 0x8000000000000000
    mov [rbx], rax
    mov qword ptr [rbx + 8], 0
    mov qword ptr [rbx + 16], 0
    jmp .done
.square:
    // x^2 exactly over 2^256 in r15:r14:r13:r12, then its complement to one.
    mov rcx, -2
    sub rcx, rsi
    sub rcx, rsi
    mov rax, rdi
    mul rdi
    mov r15, rdx
    mov r14, rax
    xor r13d, r13d
    xor r12d, r12d
    cmp ecx, 64
    jb .bits
    mov r13, r14
    mov r14, r15
    xor r15d, r15d
    sub ecx, 64
.bits:
    lea r8, [r15 + r15]
    lea r9, [r14 + r14]
    lea r10, [r13 + r13]
    shr r15, cl
    shr r14, cl
    shr r13, cl
    xor ecx, 63
    shl r8, cl
    shl r9, cl
    shl r10, cl
    or r14, r8
    or r13, r9
    mov r12, r10
    not r15
    not r14
    not r13
    not r12
    add r12, 1
    adc r13, 0
    adc r14, 0
    adc r15, 0
    // Normalize by an even shift and extend the root by its remainder.
    bsr rcx, r15
    xor ecx, 63
    and ecx, -2
    mov r12d, ecx
    mov rdi, r15
    shl rdi, cl
    mov rsi, r14
    shl rsi, cl
    xor ecx, 63
    shr r14, cl
    shr r14, 1
    or rdi, r14
    shr r13, cl
    shr r13, 1
    or rsi, r13
    call @__fol_libm_root
    mov r8, rax
    mov rax, rdx
    shl rax, 63
    shr rdx, 1
    shl rcx, 63
    or rdx, rcx
    mov rcx, -1
    cmp rdx, r8
    jae .extended
    div r8
    mov rcx, rax
.extended:
    shr r12d, 1
    mov rax, -1
    sub rax, r12
    mov [rbx], r8
    mov [rbx + 8], rcx
    mov [rbx + 16], rax
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Arcsine, or arccosine when cosine is 1, as the angle of a unit vector.
fn __fol_libm_arc(x: f64, cosine: u64) -> f64 {
    push rbx
    push r12
    sub rsp, 72
    movq rbx, xmm0
    mov r12, rdi
    mov rcx, rbx
    shr rcx, 63
    btr rbx, 63
    mov rax, 0x3ff0000000000000
    cmp rbx, rax
    ja .outside
    je .end
    test rbx, rbx
    jz .zero
    // The known side is y with a sign, or x with its half-plane.
    mov rax, r12
    neg rax
    mov rdx, rcx
    and rdx, rax
    mov [rsp + 48], rdx
    not rax
    and rcx, rax
    shl rcx, 63
    mov [rsp + 56], rcx
    mov rdi, rbx
    call @__fol_libm_unpack
    lea r8, [r12 + r12*2]
    mov [rsp + r8*8], rax
    mov qword ptr [rsp + r8*8 + 8], 0
    mov [rsp + r8*8 + 16], rdx
    mov rdi, rax
    mov rsi, rdx
    mov ecx, 3
    sub rcx, r8
    lea rdx, [rsp + rcx*8]
    call @__fol_libm_cofactor
    mov rdi, rsp
    call @__fol_libm_angle
    jmp .done
.zero:
    test r12d, r12d
    jz .done
    mov rax, 0x3ff921fb54442d18
    movq xmm0, rax
    jmp .done
.end:
    // asin is +-pi / 2 and acos is 0 or pi at the ends.
    test r12d, r12d
    jnz .end_cosine
    mov rax, 0x3ff921fb54442d18
    shl rcx, 63
    or rax, rcx
    movq xmm0, rax
    jmp .done
.end_cosine:
    xor eax, eax
    mov rdx, 0x400921fb54442d18
    test ecx, ecx
    cmovnz rax, rdx
    movq xmm0, rax
    jmp .done
.outside:
    subsd xmm0, xmm0
    divsd xmm0, xmm0
.done:
    add rsp, 72
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_asin_f64(x: f64) -> f64 {
    sub rsp, 8
    xor edi, edi
    call @__fol_libm_arc
    add rsp, 8
    ret
}

.export fn fol_rt_acos_f64(x: f64) -> f64 {
    sub rsp, 8
    mov edi, 1
    call @__fol_libm_arc
    add rsp, 8
    ret
}
