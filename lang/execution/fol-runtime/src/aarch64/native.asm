// Native support for the runtime translated from x86-64. Translated code keeps
// rax in x8, rcx in x3, rdx in x2, rsi in x1, rdi in x0, r8 to r11 in x4, x5,
// x9 and x10, and rsp in x28; it never holds values in x6, x7 or x11 to x17.
.arch aarch64
.abi naked

.section .text, align=16

// Divides x2:x8 by x11, leaving the quotient in x8 and the remainder in x2.
.export fn __fol_native_udiv128() {
    cmp x2, x11
    b.hs .overflow
    movz x12, #64
.bit:
    lsr x13, x2, #63
    lsl x2, x2, #1
    orr x2, x2, x8, lsr #63
    lsl x8, x8, #1
    cbnz x13, .take
    cmp x2, x11
    b.lo .next
.take:
    sub x2, x2, x11
    orr x8, x8, #1
.next:
    sub x12, x12, #1
    cbnz x12, .bit
    ret
.overflow:
    brk #1000
}
// Performs the x86-64 Linux system call numbered x8 with its arguments in x0,
// x1, x2, x9, x4 and x5, which are kept, and its result in x8. Structures and
// flags have their x86-64 form.
.export fn __fol_native_syscall() {
    mov x11, x0
    mov x12, x1
    mov x13, x2
    mov x14, x4
    mov x3, x9
    movz x15, #333
    cmp x8, x15
    b.hs .high
    adrp x15, @native_numbers
    add x15, x15, lo12(@native_numbers)
    ldrh w15, [x15, x8, lsl #1]
    tbnz x15, #15, .special
    mov x8, x15
.call:
    svc #0
.finish:
    mov x8, x0
    mov x0, x11
    mov x1, x12
    mov x2, x13
    mov x4, x14
    ret
.high:
    movz x15, #424
    cmp x8, x15
    b.lo .missing
    movz x15, #447
    cmp x8, x15
    b.lo .call
.missing:
    movn x8, #37
    ret

.special:
    cmp x8, #2
    b.eq .n2
    cmp x8, #4
    b.eq .n4
    cmp x8, #5
    b.eq .n5
    cmp x8, #6
    b.eq .n6
    cmp x8, #7
    b.eq .n7
    cmp x8, #13
    b.eq .n13
    cmp x8, #21
    b.eq .n21
    cmp x8, #33
    b.eq .n33
    cmp x8, #34
    b.eq .n34
    cmp x8, #56
    b.eq .n56
    cmp x8, #72
    b.eq .n72
    cmp x8, #82
    b.eq .n82
    cmp x8, #83
    b.eq .n83
    cmp x8, #84
    b.eq .n84
    cmp x8, #86
    b.eq .n86
    cmp x8, #87
    b.eq .n87
    cmp x8, #88
    b.eq .n88
    cmp x8, #89
    b.eq .n89
    cmp x8, #90
    b.eq .n90
    cmp x8, #133
    b.eq .n133
    cmp x8, #232
    b.eq .n232
    cmp x8, #233
    b.eq .n233
    cmp x8, #257
    b.eq .n257
    cmp x8, #262
    b.eq .n262
    b .missing

    // mknod
.n133:
    mov x3, x2
    mov x2, x1
    mov x1, x0
    movn x0, #99
    movz x8, #33
    b .call

    // pause
.n34:
    movz x0, #0
    movz x1, #0
    movz x2, #0
    movz x3, #0
    movz x4, #8
    movz x8, #73
    b .call

    // open and openat
.n2:
    mov x3, x2
    mov x2, x1
    mov x1, x0
    movn x0, #99
.n257:
    ubfx x6, x2, #14, #2
    ubfx x7, x2, #16, #2
    and x2, x2, #-245761
    orr x2, x2, x6, lsl #16
    orr x2, x2, x7, lsl #14
    movz x8, #56
    b .call

    // stat, lstat, fstat and newfstatat
.n4:
    movz x3, #0
    b .stat_path
.n6:
    movz x3, #0x100
.stat_path:
    mov x15, x1
    mov x2, x1
    mov x1, x0
    movn x0, #99
    b .stat_at
.n262:
    mov x15, x2
.stat_at:
    movz x8, #79
    b .stat
.n5:
    mov x15, x1
    movz x8, #80
.stat:
    svc #0
    cbnz x0, .finish
    ldr w3, [x15, #16]
    ldr w10, [x15, #20]
    ldr w6, [x15, #24]
    ldr w7, [x15, #28]
    ldr x16, [x15, #32]
    ldr w17, [x15, #56]
    str x10, [x15, #16]
    str w3, [x15, #24]
    str w6, [x15, #28]
    str w7, [x15, #32]
    str wzr, [x15, #36]
    str x16, [x15, #40]
    str x17, [x15, #56]
    b .finish

    // poll, through ppoll with its milliseconds as a duration
.n7:
    sub sp, sp, #16
    mov x3, xzr
    mov x4, xzr
    // sxtw x2, w2
    .u32 0x93407c42
    tbnz x2, #63, .forever
    movz x6, #1000
    udiv x7, x2, x6
    msub x2, x7, x6, x2
    movz x6, #16960
    movk x6, #15, lsl #16
    mul x2, x2, x6
    str x7, [sp]
    str x2, [sp, #8]
    mov x2, sp
    b .poll
.forever:
    mov x2, xzr
.poll:
    movz x8, #73
    svc #0
    add sp, sp, #16
    b .finish

    // rt_sigaction, whose handlers return through the kernel's own code
.n13:
    cbz x1, .action
    sub sp, sp, #32
    ldr x6, [x1]
    ldr x7, [x1, #8]
    ldr x10, [x1, #24]
    movz x15, #0x400, lsl #16
    bic x7, x7, x15
    str x6, [sp]
    str x7, [sp, #8]
    str xzr, [sp, #16]
    str x10, [sp, #24]
    mov x1, sp
    movz x8, #134
    svc #0
    add sp, sp, #32
    b .finish
.action:
    movz x8, #134
    b .call

    // access
.n21:
    movz x8, #48
    b .third_at

    // dup2, which gives back a valid descriptor that is its own target
.n33:
    cmp x0, x1
    b.eq .same
    mov x2, xzr
    movz x8, #24
    b .call
.same:
    movz x1, #1
    movz x8, #25
    svc #0
    tbnz x0, #63, .finish
    mov x0, x11
    b .finish

    // clone; the child goes on with the stack it was given
.n56:
    mov x3, x4
    mov x4, x9
    // and x1, x1, #-16
    .u32 0x927cec21
    movz x8, #220
    svc #0
    cbnz x0, .finish
    cbz x12, .finish
    mov x28, x12
    b .finish

    // fcntl, where F_GETFL and F_SETFL carry open flags
.n72:
    movz x8, #25
    cmp x1, #3
    b.eq .get_flags
    cmp x1, #4
    b.ne .call
    ubfx x6, x2, #14, #2
    ubfx x7, x2, #16, #2
    and x2, x2, #-245761
    orr x2, x2, x6, lsl #16
    orr x2, x2, x7, lsl #14
    b .call
.get_flags:
    svc #0
    tbnz x0, #63, .finish
    ubfx x6, x0, #14, #2
    ubfx x7, x0, #16, #2
    and x0, x0, #-245761
    orr x0, x0, x6, lsl #16
    orr x0, x0, x7, lsl #14
    b .finish

    // rename and link
.n82:
    movz x8, #38
    b .both_at
.n86:
    mov x4, xzr
    movz x8, #37
.both_at:
    mov x3, x1
    movn x2, #99
    mov x1, x0
    movn x0, #99
    b .call

    // symlink
.n88:
    mov x2, x1
    movn x1, #99
    movz x8, #36
    b .call

    // mkdir, chmod, rmdir, unlink and readlink
.n83:
    movz x8, #34
    b .third_at
.n90:
    movz x8, #53
    b .third_at
.n84:
    movz x1, #0x200
    movz x8, #35
    b .third_at
.n87:
    mov x1, xzr
    movz x8, #35
    b .third_at
.n89:
    movz x8, #78
.third_at:
    mov x3, x2
    mov x2, x1
    mov x1, x0
    movn x0, #99
    b .call

    // epoll_wait takes up to 64 events and packs them
.n232:
    mov x16, x5
    sub sp, sp, #1024
    movz x6, #64
    // sxtw x2, w2
    .u32 0x93407c42
    cmp x2, x6
    csel x2, x2, x6, lt
    mov x1, sp
    mov x4, xzr
    movz x5, #8
    movz x8, #22
    svc #0
    mov x5, x16
    mov x6, sp
    mov x7, x12
    mov x10, x0
.event:
    cmp x10, #0
    b.le .packed
    ldr w15, [x6]
    ldr x17, [x6, #8]
    str w15, [x7]
    str x17, [x7, #4]
    add x6, x6, #16
    add x7, x7, #12
    sub x10, x10, #1
    b .event
.packed:
    add sp, sp, #1024
    b .finish

    // epoll_ctl
.n233:
    movz x8, #21
    cbz x9, .call
    sub sp, sp, #16
    ldr w6, [x9]
    ldr x7, [x9, #4]
    str x6, [sp]
    str x7, [sp, #8]
    mov x3, sp
    svc #0
    add sp, sp, #16
    b .finish
}

.section .rodata, align=8

// AArch64 numbers by x86-64 number: 65535 marks a missing call and 65534 one
// that is converted.
native_numbers:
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
