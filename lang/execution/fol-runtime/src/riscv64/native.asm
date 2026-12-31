.arch riscv64
.abi naked

.section .text, align=16

// Performs the x86-64 Linux system call numbered a6 with its arguments in a0, a1,
// a2, a7, a4 and a5, which are kept, and its result in a6. Structures and flags
// have their x86-64 form.
.export fn __fol_native_syscall() {
    mv t0, a0
    mv t1, a1
    mv t2, a2
    mv t4, a7
    mv t5, a4
    mv a3, a7
    li t3, 333
    bgeu a6, t3, .high
    la t6, @riscv_numbers
    slli t3, a6, 1
    add t6, t6, t3
    lhu t6, 0(t6)
    li t3, 0x8000
    bgeu t6, t3, .special
    mv a7, t6
.call:
    ecall
.finish:
    mv a6, a0
    mv a0, t0
    mv a1, t1
    mv a2, t2
    mv a7, t4
    mv a4, t5
    ret
.high:
    li t3, 424
    bltu a6, t3, .missing
    li t3, 447
    bgeu a6, t3, .missing
    mv a7, a6
    j .call
.missing:
    addi a6, zero, -38
    ret

.special:
    addi t6, a6, -2
    beqz t6, .n2
    addi t6, a6, -4
    beqz t6, .n4
    addi t6, a6, -5
    beqz t6, .n5
    addi t6, a6, -6
    beqz t6, .n6
    addi t6, a6, -7
    beqz t6, .n7
    addi t6, a6, -13
    beqz t6, .n13
    addi t6, a6, -21
    beqz t6, .n21
    addi t6, a6, -33
    beqz t6, .n33
    addi t6, a6, -34
    beqz t6, .n34
    addi t6, a6, -56
    beqz t6, .n56
    addi t6, a6, -72
    beqz t6, .n72
    addi t6, a6, -82
    beqz t6, .n82
    addi t6, a6, -83
    beqz t6, .n83
    addi t6, a6, -84
    beqz t6, .n84
    addi t6, a6, -86
    beqz t6, .n86
    addi t6, a6, -87
    beqz t6, .n87
    addi t6, a6, -88
    beqz t6, .n88
    addi t6, a6, -89
    beqz t6, .n89
    addi t6, a6, -90
    beqz t6, .n90
    addi t6, a6, -133
    beqz t6, .n133
    addi t6, a6, -232
    beqz t6, .n232
    addi t6, a6, -233
    beqz t6, .n233
    addi t6, a6, -257
    beqz t6, .n257
    addi t6, a6, -262
    beqz t6, .n262
    j .missing

    // mknod
.n133:
    li a7, 33
    j .third_at

    // pause
.n34:
    mv a0, zero
    mv a1, zero
    mv a2, zero
    mv a3, zero
    li a4, 8
    li a7, 73
    j .call

    // open and openat, whose flags are the same
.n2:
    mv a3, a2
    mv a2, a1
    mv a1, a0
    li a0, -100
.n257:
    li a7, 56
    j .call

    // stat, lstat, fstat and newfstatat
.n4:
    mv a3, zero
    j .stat_path
.n6:
    li a3, 256
.stat_path:
    mv a2, a1
    mv a1, a0
    li a0, -100
.n262:
    mv t6, a2
    li a7, 79
    j .stat
.n5:
    mv t6, a1
    li a7, 80
.stat:
    ecall
    bnez a0, .finish
    lw a1, 16(t6)
    lwu a2, 20(t6)
    lw a3, 24(t6)
    lw a4, 28(t6)
    ld a7, 32(t6)
    lwu a6, 56(t6)
    sd a2, 16(t6)
    sw a1, 24(t6)
    sw a3, 28(t6)
    sw a4, 32(t6)
    sw zero, 36(t6)
    sd a7, 40(t6)
    sd a6, 56(t6)
    j .finish

    // poll, through ppoll with its milliseconds as a duration
.n7:
    addi sp, sp, -16
    mv a3, zero
    mv a4, zero
    addiw a2, a2, 0
    bltz a2, .forever
    li t3, 1000
    divu a6, a2, t3
    remu a2, a2, t3
    li t3, 1000000
    mul a2, a2, t3
    sd a6, 0(sp)
    sd a2, 8(sp)
    mv a2, sp
    j .poll
.forever:
    mv a2, zero
.poll:
    li a7, 73
    ecall
    addi sp, sp, 16
    j .finish

    // rt_sigaction, where the kernel has no address to return through: its record
    // is the handler, the flags and the mask
.n13:
    addi sp, sp, -48
    beqz a1, .no_action
    ld a6, 0(a1)
    sd a6, 0(sp)
    ld a6, 8(a1)
    li t3, 0x4000000
    not t3, t3
    and a6, a6, t3
    sd a6, 8(sp)
    ld a6, 24(a1)
    sd a6, 16(sp)
    mv a1, sp
.no_action:
    beqz a2, .no_old
    addi a2, sp, 24
.no_old:
    li a7, 134
    ecall
    bnez a0, .acted
    beqz t2, .acted
    ld a6, 24(sp)
    sd a6, 0(t2)
    ld a6, 32(sp)
    sd a6, 8(t2)
    sd zero, 16(t2)
    ld a6, 40(sp)
    sd a6, 24(t2)
.acted:
    addi sp, sp, 48
    j .finish

    // access
.n21:
    li a7, 48
    j .third_at

    // dup2, which gives back a valid descriptor that is its own target
.n33:
    beq a0, a1, .same
    mv a2, zero
    li a7, 24
    j .call
.same:
    li a1, 1
    li a7, 25
    ecall
    bltz a0, .finish
    mv a0, t0
    j .finish

    // clone; the child goes on with the stack it was given
.n56:
    mv a3, a4
    mv a4, t4
    andi a1, a1, -16
    li a7, 220
    ecall
    bnez a0, .finish
    beqz t1, .finish
    mv sp, t1
    j .finish

    // fcntl
.n72:
    li a7, 25
    j .call

    // rename and link
.n82:
    mv a4, zero
    li a7, 276
    j .both_at
.n86:
    mv a4, zero
    li a7, 37
.both_at:
    mv a3, a1
    li a2, -100
    mv a1, a0
    li a0, -100
    j .call

    // symlink
.n88:
    mv a2, a1
    li a1, -100
    li a7, 36
    j .call

    // mkdir, chmod, rmdir, unlink and readlink
.n83:
    li a7, 34
    j .third_at
.n90:
    li a7, 53
    j .third_at
.n84:
    li a1, 0x200
    li a7, 35
    j .third_at
.n87:
    mv a1, zero
    li a7, 35
    j .third_at
.n89:
    li a7, 78
.third_at:
    mv a3, a2
    mv a2, a1
    mv a1, a0
    li a0, -100
    j .call

    // epoll_wait takes up to 64 events and packs them
.n232:
    addi sp, sp, -1024
    li t3, 64
    addiw a2, a2, 0
    ble a2, t3, .counted
    mv a2, t3
.counted:
    mv a1, sp
    mv a4, zero
    mv t6, a5
    li a5, 8
    li a7, 22
    ecall
    mv a5, t6
    mv a1, sp
    mv a2, t1
    mv a3, a0
.event:
    blez a3, .packed
    lw a4, 0(a1)
    ld a7, 8(a1)
    sw a4, 0(a2)
    sw a7, 4(a2)
    srli a7, a7, 32
    sw a7, 8(a2)
    addi a1, a1, 16
    addi a2, a2, 12
    addi a3, a3, -1
    j .event
.packed:
    addi sp, sp, 1024
    j .finish

    // epoll_ctl
.n233:
    li a7, 21
    beqz a3, .call
    addi sp, sp, -16
    lwu a6, 0(a3)
    sd a6, 0(sp)
    lwu a6, 4(a3)
    sw a6, 8(sp)
    lwu a6, 8(a3)
    sw a6, 12(sp)
    mv a3, sp
    ecall
    addi sp, sp, 16
    j .finish
}

.section .rodata, align=8

// RISC-V numbers by x86-64 number: 65535 marks a missing call and 65534 one that
// is converted.
riscv_numbers:
    .u16 63, 64, 65534, 57, 65534, 65534, 65534, 65534, 62, 222, 226, 215
    .u16 214, 65534, 135, 65535, 29, 67, 68, 65, 66, 65534, 65535, 65535
    .u16 124, 216, 227, 232, 233, 194, 196, 195, 23, 65534, 65534, 101
    .u16 102, 65535, 103, 172, 71, 198, 203, 202, 206, 207, 211, 212
    .u16 210, 200, 201, 204, 205, 199, 208, 209, 65534, 65535, 65535, 221
    .u16 93, 260, 129, 160, 190, 193, 191, 197, 186, 189, 188, 187
    .u16 65534, 32, 82, 83, 45, 46, 65535, 17, 49, 50, 65534, 65534
    .u16 65534, 65535, 65534, 65534, 65534, 65534, 65534, 52, 65535, 55, 65535, 166
    .u16 169, 163, 165, 179, 153, 117, 174, 116, 176, 146, 144, 175
    .u16 177, 154, 173, 65535, 157, 145, 143, 158, 159, 147, 148, 149
    .u16 150, 155, 151, 152, 156, 90, 91, 136, 137, 138, 133, 132
    .u16 65535, 65534, 65535, 92, 65535, 43, 44, 65535, 141, 140, 118, 121
    .u16 119, 120, 125, 126, 127, 228, 229, 230, 231, 58, 65535, 41
    .u16 65535, 167, 65535, 171, 164, 51, 81, 89, 170, 40, 39, 224
    .u16 225, 142, 161, 162, 65535, 65535, 65535, 105, 106, 65535, 65535, 60
    .u16 42, 65535, 65535, 65535, 65535, 65535, 178, 213, 5, 6, 7, 8
    .u16 9, 10, 11, 12, 13, 14, 15, 16, 130, 65535, 98, 122
    .u16 123, 65535, 0, 1, 4, 2, 3, 65535, 18, 65535, 65535, 65535
    .u16 234, 61, 96, 128, 192, 223, 107, 110, 108, 109, 111, 112
    .u16 113, 114, 115, 94, 65534, 65534, 131, 65535, 65535, 235, 237, 236
    .u16 180, 181, 182, 183, 184, 185, 104, 95, 217, 218, 219, 30
    .u16 31, 65535, 27, 28, 238, 65534, 34, 33, 54, 65535, 65534, 35
    .u16 38, 37, 36, 78, 53, 48, 72, 73, 97, 99, 100, 76
    .u16 77, 84, 75, 239, 88, 22, 65535, 85, 65535, 47, 86, 87
    .u16 242, 74, 19, 20, 24, 59, 26, 69, 70, 240, 241, 243
    .u16 262, 263, 261, 264, 265, 266, 267, 269, 268, 168, 270, 271
    .u16 272, 273, 274, 275, 276, 277, 278, 279, 294, 280, 281, 282
    .u16 283, 284, 285, 286, 287, 288, 289, 290, 291
