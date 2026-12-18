.section .text.entry, "ax", @progbits
.globl __fol_virt_start
.type __fol_virt_start, @function
.option push
.option norelax
__fol_virt_start:
    csrci sstatus, 2
    csrw sie, zero
    li t0, 0xc6600
    csrc sstatus, t0
    li t0, 0x2000
    csrs sstatus, t0
    csrw satp, zero
    sfence.vma
    lla sp, __fol_boot_stack
    lla t0, __fol_trap_stack
    csrw sscratch, t0
    lla t0, __fol_virt_vector
    csrw stvec, t0
    lla t0, __fol_bss_start
    lla t1, __fol_bss_end
1:
    bgeu t0, t1, 2f
    sd zero, 0(t0)
    addi t0, t0, 8
    j 1b
2:
    tail __fol_virt_boot
.size __fol_virt_start, . - __fol_virt_start

.align 2
.globl __fol_virt_vector
.type __fol_virt_vector, @function
__fol_virt_vector:
    csrrw sp, sscratch, sp
    beqz sp, .Lrv64_bad_nested
    addi sp, sp, -320
    sd ra,   0(sp)
    sd t0,   8(sp)
    sd t1,  16(sp)
    sd t2,  24(sp)
    sd t3,  32(sp)
    sd t4,  40(sp)
    sd t5,  48(sp)
    sd t6,  56(sp)
    sd a0,  64(sp)
    sd a1,  72(sp)
    sd a2,  80(sp)
    sd a3,  88(sp)
    sd a4,  96(sp)
    sd a5, 104(sp)
    sd a6, 112(sp)
    sd a7, 120(sp)
    csrr t0, sscratch
    sd t0, 128(sp)
    csrw sscratch, zero
    csrr t0, sstatus
    sd t0, 136(sp)
    li t1, 0x6000
    and t1, t0, t1
    beqz t1, .Lrv64_skip_fp_save
    csrr t1, fcsr
    sd t1, 144(sp)
    fsd ft0,  152(sp)
    fsd ft1,  160(sp)
    fsd ft2,  168(sp)
    fsd ft3,  176(sp)
    fsd ft4,  184(sp)
    fsd ft5,  192(sp)
    fsd ft6,  200(sp)
    fsd ft7,  208(sp)
    fsd fa0,  216(sp)
    fsd fa1,  224(sp)
    fsd fa2,  232(sp)
    fsd fa3,  240(sp)
    fsd fa4,  248(sp)
    fsd fa5,  256(sp)
    fsd fa6,  264(sp)
    fsd fa7,  272(sp)
    fsd ft8,  280(sp)
    fsd ft9,  288(sp)
    fsd ft10, 296(sp)
    fsd ft11, 304(sp)
.Lrv64_skip_fp_save:
    call __fol_virt_trap
    ld t0, 136(sp)
    li t1, 0x6000
    and t1, t0, t1
    beqz t1, .Lrv64_skip_fp_restore
    fld ft0,  152(sp)
    fld ft1,  160(sp)
    fld ft2,  168(sp)
    fld ft3,  176(sp)
    fld ft4,  184(sp)
    fld ft5,  192(sp)
    fld ft6,  200(sp)
    fld ft7,  208(sp)
    fld fa0,  216(sp)
    fld fa1,  224(sp)
    fld fa2,  232(sp)
    fld fa3,  240(sp)
    fld fa4,  248(sp)
    fld fa5,  256(sp)
    fld fa6,  264(sp)
    fld fa7,  272(sp)
    fld ft8,  280(sp)
    fld ft9,  288(sp)
    fld ft10, 296(sp)
    fld ft11, 304(sp)
    ld t1, 144(sp)
    csrw fcsr, t1
    csrw sstatus, t0
.Lrv64_skip_fp_restore:
    ld t0, 128(sp)
    csrw sscratch, t0
    ld ra,   0(sp)
    ld t0,   8(sp)
    ld t1,  16(sp)
    ld t2,  24(sp)
    ld t3,  32(sp)
    ld t4,  40(sp)
    ld t5,  48(sp)
    ld t6,  56(sp)
    ld a0,  64(sp)
    ld a1,  72(sp)
    ld a2,  80(sp)
    ld a3,  88(sp)
    ld a4,  96(sp)
    ld a5, 104(sp)
    ld a6, 112(sp)
    ld a7, 120(sp)
    addi sp, sp, 320
    csrrw sp, sscratch, sp
    sret
.Lrv64_bad_nested:
    li a0, 0
    li a1, 1
    li a6, 0
    li a7, 0x53525354
    ecall
4:
    wfi
    j 4b
.size __fol_virt_vector, . - __fol_virt_vector

.align 2
.globl __fol_virt_run_user
.type __fol_virt_run_user, @function
__fol_virt_run_user:
    addi sp, sp, -160
    sd ra,   0(sp)
    sd gp,   8(sp)
    sd tp,  16(sp)
    sd s0,  24(sp)
    sd s1,  32(sp)
    sd s2,  40(sp)
    sd s3,  48(sp)
    sd s4,  56(sp)
    sd s5,  64(sp)
    sd s6,  72(sp)
    sd s7,  80(sp)
    sd s8,  88(sp)
    sd s9,  96(sp)
    sd s10,104(sp)
    sd s11,112(sp)
    csrr t0, sstatus
    sd t0, 120(sp)
    csrr t0, satp
    sd t0, 128(sp)
    csrr t0, stvec
    sd t0, 136(sp)
    csrr t0, sscratch
    sd t0, 144(sp)
    sd sp, 280(a0)
    mv sp, a0
    csrw sscratch, sp
    lla t0, __fol_virt_user_vector
    csrw stvec, t0
    csrw satp, a1
    sfence.vma
    li t0, 0xc6722
    csrc sstatus, t0
    ld t0, 256(sp)
    csrw sepc, t0
    ld ra,   8(sp)
    ld gp,  24(sp)
    ld tp,  32(sp)
    ld t0,  40(sp)
    ld t1,  48(sp)
    ld t2,  56(sp)
    ld s0,  64(sp)
    ld s1,  72(sp)
    ld a0,  80(sp)
    ld a1,  88(sp)
    ld a2,  96(sp)
    ld a3, 104(sp)
    ld a4, 112(sp)
    ld a5, 120(sp)
    ld a6, 128(sp)
    ld a7, 136(sp)
    ld s2, 144(sp)
    ld s3, 152(sp)
    ld s4, 160(sp)
    ld s5, 168(sp)
    ld s6, 176(sp)
    ld s7, 184(sp)
    ld s8, 192(sp)
    ld s9, 200(sp)
    ld s10,208(sp)
    ld s11,216(sp)
    ld t3, 224(sp)
    ld t4, 232(sp)
    ld t5, 240(sp)
    ld t6, 248(sp)
    ld sp,  16(sp)
    sret
.size __fol_virt_run_user, . - __fol_virt_run_user

.align 2
.globl __fol_virt_user_vector
.type __fol_virt_user_vector, @function
__fol_virt_user_vector:
    csrrw sp, sscratch, sp
    beqz sp, .Lrv64_bad_nested
    sd t0,  40(sp)
    csrr t0, sstatus
    andi t0, t0, 0x100
    bnez t0, .Lrv64_bad_nested
    csrrw t0, sscratch, zero
    sd t0,  16(sp)
    sd ra,   8(sp)
    sd gp,  24(sp)
    sd tp,  32(sp)
    sd t1,  48(sp)
    sd t2,  56(sp)
    sd s0,  64(sp)
    sd s1,  72(sp)
    sd a0,  80(sp)
    sd a1,  88(sp)
    sd a2,  96(sp)
    sd a3, 104(sp)
    sd a4, 112(sp)
    sd a5, 120(sp)
    sd a6, 128(sp)
    sd a7, 136(sp)
    sd s2, 144(sp)
    sd s3, 152(sp)
    sd s4, 160(sp)
    sd s5, 168(sp)
    sd s6, 176(sp)
    sd s7, 184(sp)
    sd s8, 192(sp)
    sd s9, 200(sp)
    sd s10,208(sp)
    sd s11,216(sp)
    sd t3, 224(sp)
    sd t4, 232(sp)
    sd t5, 240(sp)
    sd t6, 248(sp)
    .option push
    .option arch, +zalrsc
    sc.d zero, zero, (sp)
    .option pop
    csrr t0, sepc
    sd t0, 256(sp)
    csrr t0, scause
    sd t0, 264(sp)
    csrr t0, stval
    sd t0, 272(sp)
    ld sp, 280(sp)
    ld t0, 128(sp)
    csrw satp, t0
    sfence.vma
    ld t0, 136(sp)
    csrw stvec, t0
    ld t0, 144(sp)
    csrw sscratch, t0
    ld ra,   0(sp)
    ld gp,   8(sp)
    ld tp,  16(sp)
    ld s0,  24(sp)
    ld s1,  32(sp)
    ld s2,  40(sp)
    ld s3,  48(sp)
    ld s4,  56(sp)
    ld s5,  64(sp)
    ld s6,  72(sp)
    ld s7,  80(sp)
    ld s8,  88(sp)
    ld s9,  96(sp)
    ld s10,104(sp)
    ld s11,112(sp)
    ld t0, 120(sp)
    addi sp, sp, 160
    csrw sstatus, t0
    ret
.size __fol_virt_user_vector, . - __fol_virt_user_vector
.option pop
