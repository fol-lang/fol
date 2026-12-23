.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_sqrt:
    .ascii "fol runtime fault: sqrt of a negative number: \0"
half:
    .quad 0x3fe0000000000000

// Fused multiply-add support: 0 unknown, 1 absent, 2 present.
.section .data, align=8
fma_state:
    .quad 0

.section .text, align=16

.export fn fol_rt_sqrt_f64(v: f64) -> f64 {
    pxor xmm1, xmm1
    ucomisd xmm1, xmm0
    ja .negative
    sqrtsd xmm0, xmm0
    ret
.negative:
    // The longest decimal text of a finite float is under 340 bytes.
    sub rsp, 536
    lea rdi, [rsp + 512]
    call @fol_rt_float_to_str
    mov rdi, rsp
    lea rsi, [rip + @msg_sqrt]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, [rsp + 512]
    mov rdx, [rsp + 520]
    lea rcx, [rdi + rdx]
    mov byte ptr [rcx], 0
    call @__fol_rt_move
    mov rdi, rsp
    call @__fol_rt_fault
    xorpd xmm0, xmm0
    add rsp, 536
    ret
}

// Splits v for the rounding routines: xmm1 is v truncated and rcx its sign bit.
// Returns 1 when v is already integral, infinite or NaN.
fn __fol_split_f64(v: f64) -> u64 {
    movq rax, xmm0
    mov rcx, rax
    shr rcx, 63
    shl rcx, 63
    shl rax, 1
    shr rax, 53
    cmp eax, 1075
    jae .integral
    cvttsd2si rax, xmm0
    cvtsi2sd xmm1, rax
    movq rax, xmm1
    or rax, rcx
    movq xmm1, rax
    xor eax, eax
    ret
.integral:
    mov eax, 1
    ret
}

.export fn fol_rt_trunc_f64(v: f64) -> f64 {
    sub rsp, 8
    call @__fol_split_f64
    test eax, eax
    jnz .done
    movapd xmm0, xmm1
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_floor_f64(v: f64) -> f64 {
    sub rsp, 8
    call @__fol_split_f64
    test eax, eax
    jnz .done
    ucomisd xmm1, xmm0
    movapd xmm0, xmm1
    jbe .done
    mov rax, -1
    cvtsi2sd xmm1, rax
    addsd xmm0, xmm1
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_ceil_f64(v: f64) -> f64 {
    sub rsp, 8
    call @__fol_split_f64
    test eax, eax
    jnz .done
    ucomisd xmm0, xmm1
    movapd xmm0, xmm1
    jbe .done
    mov eax, 1
    cvtsi2sd xmm1, rax
    addsd xmm0, xmm1
.done:
    add rsp, 8
    ret
}

// Rounds to nearest with halves away from zero.
.export fn fol_rt_round_f64(v: f64) -> f64 {
    sub rsp, 8
    call @__fol_split_f64
    test eax, eax
    jnz .integral
    subsd xmm0, xmm1
    movq rax, xmm0
    btr rax, 63
    movq xmm0, rax
    ucomisd xmm0, [rip + @half]
    movapd xmm0, xmm1
    jb .done
    mov rax, 0x3ff0000000000000
    or rax, rcx
    movq xmm1, rax
    addsd xmm0, xmm1
.done:
    add rsp, 8
    ret
.integral:
    // Adding zero quiets a signaling NaN and keeps every other value.
    pxor xmm1, xmm1
    addsd xmm0, xmm1
    jmp .done
}

// Returns the 53-bit normalized significand of the finite nonzero magnitude
// bits, with the exponent of its lowest bit, biased by 1075, in rdx.
fn __fol_unpack_f64(bits: u64) -> u64 {
    mov rax, $bits
    mov rdx, $bits
    shl rax, 12
    shr rax, 12
    shl rdx, 1
    shr rdx, 53
    jz .subnormal
    bts rax, 52
    ret
.subnormal:
    bsr rcx, rax
    mov edx, 52
    sub rdx, rcx
    mov rcx, rdx
    shl rax, cl
    neg rdx
    inc rdx
    ret
}

// Exact remainder with the dividend's sign.
.export fn fol_rt_rem_f64(left: f64, right: f64) -> f64 {
    push rbx; push r12; push r13; push r14; push r15
    movq rbx, xmm0
    movq r12, xmm1
    mov r15, rbx
    shr r15, 63
    shl r15, 63
    btr rbx, 63
    btr r12, 63
    mov rax, 0x7ff0000000000000
    cmp rbx, rax
    jae .invalid
    cmp r12, rax
    ja .invalid
    test r12, r12
    jz .invalid
    cmp rbx, r12
    jb .done
    // Both magnitudes are finite and nonzero with left at least right.
    mov rdi, r12
    call @__fol_unpack_f64
    mov r13, rax
    mov r14, rdx
    mov rdi, rbx
    call @__fol_unpack_f64
    mov rcx, rdx
    sub rcx, r14
    xor edx, edx
    div r13
    // Bring the dividend down 64 bits of quotient at a time.
.reduce:
    cmp rcx, 64
    jb .last
    xor eax, eax
    div r13
    sub rcx, 64
    jmp .reduce
.last:
    mov rax, rdx
    shl rax, cl
    xor ecx, 63
    shr rdx, cl
    shr rdx, 1
    div r13
    mov rax, rdx
    test rax, rax
    jz .signed
    // Undo the scaling of a subnormal divisor.
    cmp r14, 1
    jge .normalize
    mov ecx, 1
    sub rcx, r14
    shr rax, cl
    mov r14d, 1
.normalize:
    // Shift the remainder up as far as the exponent allows.
    bsr rcx, rax
    mov edx, 52
    sub rdx, rcx
    lea rcx, [r14 - 1]
    cmp rdx, rcx
    cmova rdx, rcx
    mov rcx, rdx
    shl rax, cl
    sub r14, rdx
    dec r14
    shl r14, 52
    add rax, r14
.signed:
    or rax, r15
    movq xmm0, rax
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.invalid:
    mulsd xmm0, xmm1
    divsd xmm0, xmm0
    jmp .done
}

.export fn fol_rt_copysign_f64(v: f64, sign: f64) -> f64 {
    movq rax, xmm0
    movq rcx, xmm1
    btr rax, 63
    shr rcx, 63
    shl rcx, 63
    or rax, rcx
    movq xmm0, rax
    ret
}

// Steps one representable value from v toward target.
.export fn fol_rt_next_after_f64(v: f64, target: f64) -> f64 {
    ucomisd xmm0, xmm1
    jp .nan
    je .target
    movq rax, xmm0
    movq rcx, xmm1
    mov rdx, rax
    add rdx, rdx
    jz .from_zero
    // Magnitude grows when the target lies on the far side of v from zero.
    ucomisd xmm1, xmm0
    seta cl
    mov rdx, rax
    shr rdx, 63
    xor cl, dl
    jz .shrink
    inc rax
    movq xmm0, rax
    ret
.shrink:
    dec rax
    movq xmm0, rax
    ret
.from_zero:
    shr rcx, 63
    shl rcx, 63
    or rcx, 1
    movq xmm0, rcx
    ret
.target:
    movapd xmm0, xmm1
    ret
.nan:
    mov rax, 0x7ff8000000000000
    movq xmm0, rax
    ret
}

// Tests for FMA, AVX and operating-system support for the AVX registers.
fn __fol_detect_fma() -> u64 {
    push rbx
    mov eax, 1
    xor ecx, ecx
    cpuid
    mov eax, 1
    and ecx, 0x18001000
    cmp ecx, 0x18001000
    jne .store
    xor ecx, ecx
    xgetbv
    and eax, 6
    cmp eax, 6
    mov eax, 1
    jne .store
    mov eax, 2
.store:
    mov [rip + @fma_state], rax
    pop rbx
    ret
}

.export fn fol_rt_mul_add_f64(v: f64, mul: f64, add: f64) -> f64 {
    mov rax, [rip + @fma_state]
    test eax, eax
    jnz .known
    sub rsp, 8
    call @__fol_detect_fma
    add rsp, 8
.known:
    cmp eax, 2
    jne .software
    // vfmadd213sd xmm0, xmm1, xmm2
    .byte 0xc4, 0xe2, 0xf1, 0xa9, 0xc2
    ret
.software:
    jmp @__fol_rt_fma_soft
}

// Computes v * mul + add with one rounding in integer arithmetic.
.export fn __fol_rt_fma_soft(v: f64, mul: f64, add: f64) -> f64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    movq rbx, xmm0
    movq rbp, xmm1
    movq r12, xmm2
    mov r15, rbx
    xor r15, rbp
    mov rax, 0x7ff0000000000000
    btr rbx, 63
    btr rbp, 63
    cmp rbx, rax
    jae .direct
    cmp rbp, rax
    jae .direct
    mov rcx, r12
    btr rcx, 63
    cmp rcx, rax
    jae .addend
    test rbx, rbx
    jz .direct
    test rbp, rbp
    jz .direct
    test rcx, rcx
    jz .product
    // Product significand in r13:r14 shifted to a top bit of 124 or 125, and
    // its lowest bit's exponent in rbx.
    mov rdi, rbx
    call @__fol_unpack_f64
    mov r13, rax
    mov rbx, rdx
    mov rdi, rbp
    call @__fol_unpack_f64
    lea rbx, [rbx + rdx - 2170]
    mul r13
    mov r14, rax
    mov r13, rdx
    shl r13, 20
    shr rax, 44
    or r13, rax
    shl r14, 20
    // Addend significand in r8:r9 with a top bit of 125 and exponent rbp.
    mov rdi, r12
    btr rdi, 63
    call @__fol_unpack_f64
    lea rbp, [rdx - 1148]
    mov r8, rax
    shl r8, 9
    xor r9d, r9d
    // Order the operands by exponent, larger first.
    cmp rbx, rbp
    jge .aligned_order
    xchg rbx, rbp
    xchg r13, r8
    xchg r14, r9
    xchg r15, r12
.aligned_order:
    mov rcx, rbx
    sub rcx, rbp
    cmp rcx, 127
    jbe .align
    mov ecx, 127
.align:
    // Shift the smaller right, folding lost bits into its lowest bit.
    xor edx, edx
    cmp ecx, 64
    jb .align_low
    test r9, r9
    setne dl
    mov r9, r8
    xor r8d, r8d
    sub ecx, 64
.align_low:
    mov rax, -1
    shl rax, cl
    not rax
    and rax, r9
    neg rax
    sbb eax, eax
    or edx, eax
    lea rax, [r8 + r8]
    xor ecx, 63
    shl rax, cl
    xor ecx, 63
    shr r9, cl
    or r9, rax
    shr r8, cl
    and edx, 1
    or r9, rdx
    mov rax, r15
    xor rax, r12
    js .subtract
    add r14, r9
    adc r13, r8
    jmp .normalize
.subtract:
    sub r14, r9
    sbb r13, r8
    jnc .normalize
    neg r14
    adc r13, 0
    neg r13
    mov r15, r12
.normalize:
    // rdi is the top bit's position and rcx the bits to round away.
    mov rax, r13
    or rax, r14
    jz .zero
    bsr rdi, r14
    test r13, r13
    jz .top_known
    bsr rdi, r13
    add rdi, 64
.top_known:
    lea rcx, [rdi - 52]
    mov rax, -1074
    sub rax, rbx
    xor edx, edx
    cmp rcx, rax
    jg .normal
    mov rcx, rax
    jmp .round
.normal:
    // Exponent field less one, for the implicit bit to complete.
    lea rdx, [rdi + rbx + 1022]
    cmp rdx, 2046
    jge .infinite
    shl rdx, 52
.round:
    test rcx, rcx
    jle .exact
    cmp rcx, 128
    jge .vanished
    // Shift right keeping the first lost bit in r9 and the rest as sticky.
    dec rcx
    xor esi, esi
    cmp ecx, 64
    jb .round_low
    test r14, r14
    setne sil
    mov r14, r13
    xor r13d, r13d
    sub ecx, 64
.round_low:
    mov rax, -1
    shl rax, cl
    not rax
    and rax, r14
    neg rax
    sbb eax, eax
    or esi, eax
    lea rax, [r13 + r13]
    xor ecx, 63
    shl rax, cl
    xor ecx, 63
    shr r14, cl
    or r14, rax
    shr r13, cl
    mov r9, r14
    shl r13, 63
    shr r14, 1
    or r14, r13
    and r9d, 1
    mov eax, r14d
    or eax, esi
    and eax, r9d
    and eax, 1
    add r14, rax
    lea rax, [r14 + rdx]
    jmp .signed
.exact:
    neg rcx
    shl r14, cl
    lea rax, [r14 + rdx]
    jmp .signed
.vanished:
    xor eax, eax
    jmp .signed
.infinite:
    mov rax, 0x7ff0000000000000
.signed:
    shr r15, 63
    shl r15, 63
    or rax, r15
    movq xmm0, rax
    jmp .done
.zero:
    xorpd xmm0, xmm0
    jmp .done
.addend:
    movapd xmm0, xmm2
    addsd xmm0, xmm2
    jmp .done
.product:
    mulsd xmm0, xmm1
    jmp .done
.direct:
    mulsd xmm0, xmm1
    addsd xmm0, xmm2
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
