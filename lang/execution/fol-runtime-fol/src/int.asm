.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_div_zero:
    .ascii "fol runtime fault: division by zero\0"
msg_mod_zero:
    .ascii "fol runtime fault: modulo by zero\0"
msg_div_over:
    .ascii "fol runtime fault: integer division overflowed\0"
msg_rem_over:
    .ascii "fol runtime fault: integer remainder overflowed\0"
msg_null_out:
    .ascii "fol runtime fault: null output pointer for 128-bit integer\0"
msg_neg_exp:
    .ascii "fol runtime fault: negative integer exponent: \0"
msg_pow_over:
    .ascii "fol runtime fault: integer exponentiation overflowed\0"

.section .text, align=16

.export fn fol_rt_pow_i64(base: i64, exp: i64) -> i64 {
    test $exp, $exp
    js .negative
    mov eax, 1
    jz .done
.bit:
    shr rsi, 1
    jnc .square
    imul rax, rdi
    jo .overflow
.square:
    test rsi, rsi
    jz .done
    imul rdi, rdi
    jno .bit
.overflow:
    lea rdi, [rip + @msg_pow_over]
    jmp @__fol_rt_fault
.done:
    ret
.negative:
    mov rdx, -1
    lea rdi, [rip + @msg_neg_exp]
    jmp @__fol_rt_fault_i128
}

.export fn fol_rt_pow_u64(base: u64, exp: u64) -> u64 {
    mov ecx, 1
    test $exp, $exp
    jz .done
.bit:
    shr rsi, 1
    jnc .square
    mov rax, rcx
    mul rdi
    jc .overflow
    mov rcx, rax
.square:
    test rsi, rsi
    jz .done
    mov rax, rdi
    mul rdi
    mov rdi, rax
    jnc .bit
.overflow:
    lea rdi, [rip + @msg_pow_over]
    jmp @__fol_rt_fault
.done:
    mov rax, rcx
    ret
}

// Divides unsigned 128-bit values: quotient in rax, rdx and remainder in r8, r9.
.export fn __fol_udivmod128(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64) -> u64 {
    mov r10, $b_lo
    mov r11, $b_hi
    test r11, r11
    jnz .wide
    mov rax, rsi
    xor edx, edx
    div r10
    mov rcx, rax
    mov rax, rdi
    div r10
    mov r8, rdx
    xor r9d, r9d
    mov rdx, rcx
    ret
.wide:
    // Estimate from the normalized top divisor word, then correct by one.
    push rbx
    bsr rcx, r11
    xor ecx, 63
    mov rbx, r11
    shl rbx, cl
    mov rax, r10
    shr rax, 1
    xor ecx, 63
    shr rax, cl
    or rbx, rax
    mov rdx, rsi
    shr rdx, 1
    mov rax, rsi
    shl rax, 63
    mov r9, rdi
    shr r9, 1
    or rax, r9
    div rbx
    shr rax, cl
    test rax, rax
    jz .estimated
    dec rax
.estimated:
    mov rbx, rax
    mov rcx, rax
    imul rcx, r11
    mul r10
    add rdx, rcx
    mov r8, rdi
    mov r9, rsi
    sub r8, rax
    sbb r9, rdx
    mov rcx, r8
    mov rdx, r9
    sub rcx, r10
    sbb rdx, r11
    jc .exact
    mov r8, rcx
    mov r9, rdx
    inc rbx
.exact:
    mov rax, rbx
    xor edx, edx
    pop rbx
    ret
}

// Signed division over magnitudes. The quotient is in rax, rdx and the
// remainder, with the dividend's sign, in r8, r9.
fn __fol_idivmod128(a_lo: u64, a_hi: i64, b_lo: u64, b_hi: i64) -> u64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $a_hi
    mov r12, $a_hi
    xor r12, $b_hi
    test rsi, rsi
    jns .dividend_ready
    neg rdi
    adc rsi, 0
    neg rsi
.dividend_ready:
    test rcx, rcx
    jns .divisor_ready
    neg rdx
    adc rcx, 0
    neg rcx
.divisor_ready:
    call @__fol_udivmod128
    test r12, r12
    jns .quotient_ready
    neg rax
    adc rdx, 0
    neg rdx
.quotient_ready:
    test rbx, rbx
    jns .remainder_ready
    neg r8
    adc r9, 0
    neg r9
.remainder_ready:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Stores rax, rdx to out, faulting when it is null.
.export fn __fol_store128(lo: u64, hi: u64, out: ptr) -> void {
    test $out, $out
    jz .null
    mov [$out], $lo
    mov [$out + 8], $hi
    ret
.null:
    lea rdi, [rip + @msg_null_out]
    jmp @__fol_rt_fault
}

.export fn fol_rt_u128_div(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64, checked: u8, out: ptr) -> void {
    push rbx
    mov rbx, $out
    mov rax, $b_lo
    or rax, $b_hi
    jz .by_zero
    call @__fol_udivmod128
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    pop rbx
    jmp @__fol_store128
.by_zero:
    pop rbx
    lea rdi, [rip + @msg_div_zero]
    jmp @__fol_rt_fault
}

.export fn fol_rt_u128_mod(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64, checked: u8, out: ptr) -> void {
    push rbx
    mov rbx, $out
    mov rax, $b_lo
    or rax, $b_hi
    jz .by_zero
    call @__fol_udivmod128
    mov rdi, r8
    mov rsi, r9
    mov rdx, rbx
    pop rbx
    jmp @__fol_store128
.by_zero:
    pop rbx
    lea rdi, [rip + @msg_mod_zero]
    jmp @__fol_rt_fault
}

// Sets rax to one when a / b is the overflowing minimum / -1.
fn __fol_i128_div_overflows(a_lo: u64, a_hi: i64, b_lo: u64, b_hi: i64) -> u64 {
    mov rax, $b_lo
    and rax, $b_hi
    inc rax
    jnz .no
    mov r10, $a_hi
    btc r10, 63
    or r10, $a_lo
    jnz .no
    mov eax, 1
    ret
.no:
    xor eax, eax
    ret
}

.export fn fol_rt_i128_div(a_lo: u64, a_hi: i64, b_lo: u64, b_hi: i64, checked: u8, out: ptr) -> void {
    push rbx
    mov rbx, $out
    mov rax, $b_lo
    or rax, $b_hi
    jz .by_zero
    test $checked, $checked
    jz .divide
    call @__fol_i128_div_overflows
    test eax, eax
    jnz .overflow
.divide:
    call @__fol_idivmod128
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    pop rbx
    jmp @__fol_store128
.by_zero:
    pop rbx
    lea rdi, [rip + @msg_div_zero]
    jmp @__fol_rt_fault
.overflow:
    pop rbx
    lea rdi, [rip + @msg_div_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_i128_mod(a_lo: u64, a_hi: i64, b_lo: u64, b_hi: i64, checked: u8, out: ptr) -> void {
    push rbx
    mov rbx, $out
    mov rax, $b_lo
    or rax, $b_hi
    jz .by_zero
    test $checked, $checked
    jz .divide
    call @__fol_i128_div_overflows
    test eax, eax
    jnz .overflow
.divide:
    call @__fol_idivmod128
    mov rdi, r8
    mov rsi, r9
    mov rdx, rbx
    pop rbx
    jmp @__fol_store128
.by_zero:
    pop rbx
    lea rdi, [rip + @msg_mod_zero]
    jmp @__fol_rt_fault
.overflow:
    pop rbx
    lea rdi, [rip + @msg_rem_over]
    jmp @__fol_rt_fault
}

// Multiplies unsigned 128-bit values into rax, rdx; rcx is nonzero on overflow.
fn __fol_umul128(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64) -> u64 {
    mov r8, $b_lo
    mov r9, $b_hi
    xor ecx, ecx
    test rsi, rsi
    jz .cross
    test r9, r9
    jnz .overflow
    // Keep the operand with a high word on the right.
    xchg rdi, r8
    xchg rsi, r9
.cross:
    mov rax, r9
    mul rdi
    jc .overflow
    mov r10, rax
    mov rax, r8
    mul rdi
    add rdx, r10
    jc .overflow
    ret
.overflow:
    mov ecx, 1
    ret
}

// Raises an unsigned base to an exponent in rax, rdx; rcx is nonzero on overflow.
fn __fol_upow128(b_lo: u64, b_hi: u64, e_lo: u64, e_hi: u64) -> u64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov rbx, $b_lo
    mov rbp, $b_hi
    mov r12, $e_lo
    mov r13, $e_hi
    mov r14d, 1
    xor r15d, r15d
.bit:
    mov rax, r12
    or rax, r13
    jz .finished
    test r12, 1
    jz .shift
    mov rdi, r14
    mov rsi, r15
    mov rdx, rbx
    mov rcx, rbp
    call @__fol_umul128
    test ecx, ecx
    jnz .done
    mov r14, rax
    mov r15, rdx
.shift:
    shr r13, 1
    rcr r12, 1
    mov rax, r12
    or rax, r13
    jz .finished
    mov rdi, rbx
    mov rsi, rbp
    mov rdx, rbx
    mov rcx, rbp
    call @__fol_umul128
    test ecx, ecx
    jnz .done
    mov rbx, rax
    mov rbp, rdx
    jmp .bit
.finished:
    mov rax, r14
    mov rdx, r15
    xor ecx, ecx
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_u128_pow(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64, out: ptr) -> void {
    push rbx
    mov rbx, $out
    call @__fol_upow128
    test ecx, ecx
    jnz .overflow
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    pop rbx
    jmp @__fol_store128
.overflow:
    pop rbx
    lea rdi, [rip + @msg_pow_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_i128_pow(a_lo: u64, a_hi: i64, b_lo: u64, b_hi: i64, out: ptr) -> void {
    test $b_hi, $b_hi
    js .negative
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $out
    // The result is negative for a negative base and an odd exponent.
    mov r12, $b_lo
    shl r12, 63
    and r12, $a_hi
    test rsi, rsi
    jns .magnitude
    neg rdi
    adc rsi, 0
    neg rsi
.magnitude:
    call @__fol_upow128
    test ecx, ecx
    jnz .overflow
    test r12, r12
    jns .positive
    neg rax
    adc rdx, 0
    neg rdx
    jns .overflow
    jmp .store
.positive:
    test rdx, rdx
    js .overflow
.store:
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    call @__fol_store128
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.overflow:
    lea rdi, [rip + @msg_pow_over]
    call @__fol_rt_fault
    jmp .done
.negative:
    mov rsi, $b_lo
    mov rdx, $b_hi
    lea rdi, [rip + @msg_neg_exp]
    jmp @__fol_rt_fault_i128
}
