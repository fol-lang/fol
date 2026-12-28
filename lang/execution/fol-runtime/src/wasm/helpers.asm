.arch x86_64
.abi sysv64

// Work of x86-64 instructions that WebAssembly has no instruction for. None of
// these uses what it stands for.

.section .text, align=16

// The upper half of the product of two numbers without signs.
.export fn __fol_wasm_high(a: u64, b: u64) -> u64 {
    mov eax, edi
    shr rdi, 32
    mov ecx, esi
    shr rsi, 32
    // Low halves, both mixed products, high halves
    mov rdx, rax
    imul rdx, rcx
    imul rax, rsi
    imul rcx, rdi
    imul rdi, rsi
    shr rdx, 32
    add rax, rdx
    mov edx, eax
    shr rax, 32
    add rcx, rdx
    shr rcx, 32
    add rax, rdi
    add rax, rcx
    ret
}

// The same for signed numbers.
.export fn __fol_wasm_high_signed(a: i64, b: i64) -> i64 {
    push rbx
    push r12
    mov rbx, rdi
    mov r12, rsi
    sar rbx, 63
    and rbx, rsi
    sar r12, 63
    and r12, rdi
    call @__fol_wasm_high
    sub rax, rbx
    sub rax, r12
    pop r12
    pop rbx
    ret
}

// The quotient of high:low by a greater number than high.
.export fn __fol_wasm_divide(high: u64, low: u64, unused: u64, by: u64) -> u64 {
    mov r8, rdi
    mov r9, rsi
    test r8, r8
    jnz .long
    mov rax, r9
    xor edx, edx
    div rcx
    ret
.long:
    cmp r8, rcx
    jae .overflow
    // The divisor starts with a one, and its halves are digits.
    bsr r10, rcx
    xor r10, 63
    jz .aligned
    mov r11, rcx
    mov rcx, r10
    shl r11, cl
    shl r8, cl
    mov rax, r9
    shl r9, cl
    neg rcx
    shr rax, cl
    or r8, rax
    mov rcx, r11
.aligned:
    mov rdi, r9
    shr rdi, 32
    call @digit
    mov r10, rax
    mov rdi, r9
    mov edi, edi
    call @digit
    shl r10, 32
    or rax, r10
    ret
.overflow:
    ud2
}

// The next digit of 32 bits of r8:rdi by rcx, with the rest in r8.
fn digit() -> u64 {
    mov r11, rcx
    shr r11, 32
    mov rax, r8
    xor edx, edx
    div r11
    mov esi, ecx
    // rax is a guess that is at most two too large, and rdx its rest.
.check:
    mov r11, rax
    shr r11, 32
    jnz .less
    mov r11, rax
    imul r11, rsi
    push rdx
    shl rdx, 32
    or rdx, rdi
    cmp r11, rdx
    pop rdx
    jbe .right
.less:
    dec rax
    mov r11, rcx
    shr r11, 32
    add rdx, r11
    mov r11, rdx
    shr r11, 32
    jz .check
.right:
    shl r8, 32
    or r8, rdi
    mov r11, rax
    imul r11, rcx
    sub r8, r11
    ret
}

// Stores eax in rcx places of 32 bits from rdi upwards.
.export fn __fol_wasm_fill(to: ptr, unused1: u64, unused2: u64, count: u64) -> void {
.next:
    test rcx, rcx
    jz .done
    mov [rdi], eax
    add rdi, 4
    dec rcx
    jmp .next
.done:
    ret
}
