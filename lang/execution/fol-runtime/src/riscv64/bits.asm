// Work on bits that RISC-V has no instructions for without extensions. Translated
// code keeps rax in a6, rcx in a3, rdx in a2, rsi in a1, rdi in a0, r8 to r11 in
// a4, a5, a7 and t3, and rsp in sp. These routines take and return a value in t2,
// and may change t0, t1 and t4 besides.
.arch riscv64
.abi naked

.section .text, align=16

// Divides a2:a6 by t4, leaving the quotient in a6 and the remainder in a2.
.export fn __fol_native_udiv128() {
    bgeu a2, t4, .overflow
    addi t0, zero, 64
.bit:
    srli t1, a2, 63
    slli a2, a2, 1
    srli t2, a6, 63
    or a2, a2, t2
    slli a6, a6, 1
    bnez t1, .take
    bltu a2, t4, .next
.take:
    sub a2, a2, t4
    ori a6, a6, 1
.next:
    addi t0, t0, -1
    bnez t0, .bit
    ret
.overflow:
    ebreak
}

// How many bits are set.
.export fn __fol_native_ones() {
    li t1, 0x5555555555555555
    srli t0, t2, 1
    and t0, t0, t1
    sub t2, t2, t0
    li t1, 0x3333333333333333
    srli t0, t2, 2
    and t0, t0, t1
    and t2, t2, t1
    add t2, t2, t0
    srli t0, t2, 4
    add t2, t2, t0
    li t1, 0x0f0f0f0f0f0f0f0f
    and t2, t2, t1
    li t1, 0x0101010101010101
    mul t2, t2, t1
    srli t2, t2, 56
    ret
}

// How many zeros lie below the lowest set bit, or 64.
.export fn __fol_native_ctz() {
    addi t0, t2, -1
    not t2, t2
    and t2, t2, t0
    mv t4, ra
    call @__fol_native_ones
    mv ra, t4
    ret
}

// How many zeros lie above the highest set bit, or 64.
.export fn __fol_native_clz() {
    srli t0, t2, 1
    or t2, t2, t0
    srli t0, t2, 2
    or t2, t2, t0
    srli t0, t2, 4
    or t2, t2, t0
    srli t0, t2, 8
    or t2, t2, t0
    srli t0, t2, 16
    or t2, t2, t0
    srli t0, t2, 32
    or t2, t2, t0
    not t2, t2
    mv t4, ra
    call @__fol_native_ones
    mv ra, t4
    ret
}

// The bytes in the opposite order.
.export fn __fol_native_swap() {
    li t1, 0x00ff00ff00ff00ff
    srli t0, t2, 8
    and t0, t0, t1
    and t2, t2, t1
    slli t2, t2, 8
    or t2, t2, t0
    li t1, 0x0000ffff0000ffff
    srli t0, t2, 16
    and t0, t0, t1
    and t2, t2, t1
    slli t2, t2, 16
    or t2, t2, t0
    srli t0, t2, 32
    slli t2, t2, 32
    or t2, t2, t0
    ret
}
