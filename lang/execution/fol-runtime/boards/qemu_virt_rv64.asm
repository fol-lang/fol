// Supervisor support for QEMU's RISC-V "virt" machine: entry, traps, paging,
// the timer, the serial port and two user tasks. The linker defines the
// symbols that bound the image, its stacks and its zeroed data.
.arch riscv64
.abi naked

.section .text, align=16

// Entry from the firmware with the hart number in a0 and the device tree in
// a1, which reach __fol_virt_boot unchanged.
.export fn __fol_virt_start() {
    csrci sstatus, 2
    csrw sie, zero
    li t0, 0xc6600
    csrc sstatus, t0
    li t0, 0x2000
    csrs sstatus, t0
    csrw satp, zero
    sfence.vma
    la sp, @__fol_boot_stack
    la t0, @__fol_trap_stack
    csrw sscratch, t0
    la t0, @__fol_virt_vector
    csrw stvec, t0
    la t0, @__fol_bss_start
    la t1, @__fol_bss_end
.clear:
    bgeu t0, t1, .cleared
    sd zero, 0(t0)
    addi t0, t0, 8
    j .clear
.cleared:
    tail @__fol_virt_boot
}

// Trap entry while the kernel runs. sscratch holds the trap stack, and zero
// while a trap is being handled.
.export fn __fol_virt_vector() {
    csrrw sp, sscratch, sp
    beqz sp, .nested
    addi sp, sp, -320
    sd ra, 0(sp)
    sd t0, 8(sp)
    sd t1, 16(sp)
    sd t2, 24(sp)
    sd t3, 32(sp)
    sd t4, 40(sp)
    sd t5, 48(sp)
    sd t6, 56(sp)
    sd a0, 64(sp)
    sd a1, 72(sp)
    sd a2, 80(sp)
    sd a3, 88(sp)
    sd a4, 96(sp)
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
    beqz t1, .floats_saved
    csrr t1, fcsr
    sd t1, 144(sp)
    fsd ft0, 152(sp)
    fsd ft1, 160(sp)
    fsd ft2, 168(sp)
    fsd ft3, 176(sp)
    fsd ft4, 184(sp)
    fsd ft5, 192(sp)
    fsd ft6, 200(sp)
    fsd ft7, 208(sp)
    fsd fa0, 216(sp)
    fsd fa1, 224(sp)
    fsd fa2, 232(sp)
    fsd fa3, 240(sp)
    fsd fa4, 248(sp)
    fsd fa5, 256(sp)
    fsd fa6, 264(sp)
    fsd fa7, 272(sp)
    fsd ft8, 280(sp)
    fsd ft9, 288(sp)
    fsd ft10, 296(sp)
    fsd ft11, 304(sp)
.floats_saved:
    call @__fol_virt_trap
    ld t0, 136(sp)
    li t1, 0x6000
    and t1, t0, t1
    beqz t1, .floats_restored
    fld ft0, 152(sp)
    fld ft1, 160(sp)
    fld ft2, 168(sp)
    fld ft3, 176(sp)
    fld ft4, 184(sp)
    fld ft5, 192(sp)
    fld ft6, 200(sp)
    fld ft7, 208(sp)
    fld fa0, 216(sp)
    fld fa1, 224(sp)
    fld fa2, 232(sp)
    fld fa3, 240(sp)
    fld fa4, 248(sp)
    fld fa5, 256(sp)
    fld fa6, 264(sp)
    fld fa7, 272(sp)
    fld ft8, 280(sp)
    fld ft9, 288(sp)
    fld ft10, 296(sp)
    fld ft11, 304(sp)
    ld t1, 144(sp)
    csrw fcsr, t1
    csrw sstatus, t0
.floats_restored:
    ld t0, 128(sp)
    csrw sscratch, t0
    ld ra, 0(sp)
    ld t0, 8(sp)
    ld t1, 16(sp)
    ld t2, 24(sp)
    ld t3, 32(sp)
    ld t4, 40(sp)
    ld t5, 48(sp)
    ld t6, 56(sp)
    ld a0, 64(sp)
    ld a1, 72(sp)
    ld a2, 80(sp)
    ld a3, 88(sp)
    ld a4, 96(sp)
    ld a5, 104(sp)
    ld a6, 112(sp)
    ld a7, 120(sp)
    addi sp, sp, 320
    csrrw sp, sscratch, sp
    sret
.nested:
    tail @__fol_virt_nested
}

// Powers the machine off after a trap that has no stack to run on.
.export fn __fol_virt_nested() {
    li a0, 0
    li a1, 1
    li a6, 0
    li a7, 0x53525354
    ecall
.wait:
    wfi
    j .wait
}

// Runs the user context at a0 in the address space a1 until it traps. The
// kernel's registers wait on its stack, whose address the context keeps.
.export fn __fol_virt_run_user() {
    addi sp, sp, -160
    sd ra, 0(sp)
    sd gp, 8(sp)
    sd tp, 16(sp)
    sd s0, 24(sp)
    sd s1, 32(sp)
    sd s2, 40(sp)
    sd s3, 48(sp)
    sd s4, 56(sp)
    sd s5, 64(sp)
    sd s6, 72(sp)
    sd s7, 80(sp)
    sd s8, 88(sp)
    sd s9, 96(sp)
    sd s10, 104(sp)
    sd s11, 112(sp)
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
    la t0, @__fol_virt_user_vector
    csrw stvec, t0
    csrw satp, a1
    sfence.vma
    li t0, 0xc6722
    csrc sstatus, t0
    ld t0, 256(sp)
    csrw sepc, t0
    ld ra, 8(sp)
    ld gp, 24(sp)
    ld tp, 32(sp)
    ld t0, 40(sp)
    ld t1, 48(sp)
    ld t2, 56(sp)
    ld s0, 64(sp)
    ld s1, 72(sp)
    ld a0, 80(sp)
    ld a1, 88(sp)
    ld a2, 96(sp)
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
    ld s10, 208(sp)
    ld s11, 216(sp)
    ld t3, 224(sp)
    ld t4, 232(sp)
    ld t5, 240(sp)
    ld t6, 248(sp)
    ld sp, 16(sp)
    sret
}

// Trap entry while a user context runs: stores the context, drops its
// reservation, and returns from __fol_virt_run_user.
.export fn __fol_virt_user_vector() {
    csrrw sp, sscratch, sp
    beqz sp, .nested
    sd t0, 40(sp)
    csrr t0, sstatus
    andi t0, t0, 0x100
    bnez t0, .nested
    csrrw t0, sscratch, zero
    sd t0, 16(sp)
    sd ra, 8(sp)
    sd gp, 24(sp)
    sd tp, 32(sp)
    sd t1, 48(sp)
    sd t2, 56(sp)
    sd s0, 64(sp)
    sd s1, 72(sp)
    sd a0, 80(sp)
    sd a1, 88(sp)
    sd a2, 96(sp)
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
    sd s10, 208(sp)
    sd s11, 216(sp)
    sd t3, 224(sp)
    sd t4, 232(sp)
    sd t5, 240(sp)
    sd t6, 248(sp)
    sc.d zero, zero, 0(sp)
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
    ld ra, 0(sp)
    ld gp, 8(sp)
    ld tp, 16(sp)
    ld s0, 24(sp)
    ld s1, 32(sp)
    ld s2, 40(sp)
    ld s3, 48(sp)
    ld s4, 56(sp)
    ld s5, 64(sp)
    ld s6, 72(sp)
    ld s7, 80(sp)
    ld s8, 88(sp)
    ld s9, 96(sp)
    ld s10, 104(sp)
    ld s11, 112(sp)
    ld t0, 120(sp)
    addi sp, sp, 160
    csrw sstatus, t0
    ret
.nested:
    tail @__fol_virt_nested
}

// Checks the machine, enables paging and starts the program.
.export fn __fol_virt_boot() {
    bnez a0, .refuse
    mv a0, a1
    call @__fol_virt_tree
    beqz a0, .refuse
    call @__fol_virt_paging
    beqz a0, .refuse
    call @__fol_virt_init
    call @main
    li a0, 0
    tail @__fol_virt_shutdown
.refuse:
    tail @__fol_virt_fault
}

// Marks the end of the stack and starts the timer.
.export fn __fol_virt_init() {
    addi sp, sp, -16
    sd ra, 8(sp)
    la t0, @__fol_stack_bottom
    li t1, 0x464f4c5256363421
    sd t1, 0(t0)
    li a0, 10000
    call @__fol_virt_timer
    li t0, 32
    csrs sie, t0
    csrsi sstatus, 2
    ld ra, 8(sp)
    addi sp, sp, 16
    ret
}

// Handles a trap taken by the kernel: counts a timer tick, or stops.
.export fn __fol_virt_trap() {
    csrr t0, scause
    li t1, 0x8000000000000005
    bne t0, t1, .fault
    la t0, @ticks
    li t1, 1
    amoadd.w zero, t1, 0(t0)
    li a0, 10000
    tail @__fol_virt_timer
.fault:
    tail @__fol_virt_fault
}

// Asks for a timer interrupt a0 time units from now.
.export fn __fol_virt_timer() {
    csrr t0, time
    add a0, t0, a0
    bgeu a0, t0, .ask
    li a0, -1
.ask:
    li a1, 0
    li a6, 0
    li a7, 0x54494d45
    ecall
    bnez a0, .fault
    ret
.fault:
    tail @__fol_virt_fault
}

// Ends the program after a fault that it found itself.
.export fn __fol_board_fault() {
    tail @__fol_virt_fault
}

// Reports a fault on the serial port and powers off with a failure.
.export fn __fol_virt_fault() {
    csrci sstatus, 2
    csrw sie, zero
    la s0, @fault_text
.next:
    lbu s1, 0(s0)
    beqz s1, .done
    li s2, 4096
.retry:
    mv a0, s1
    call @__fol_board_uart_try_write
    bnez a0, .sent
    addi s2, s2, -1
    bnez s2, .retry
.sent:
    addi s0, s0, 1
    j .next
.done:
    li a0, 1
    tail @__fol_virt_shutdown
}

// Powers the machine off; a0 is one after a failure.
.export fn __fol_virt_shutdown() {
    csrci sstatus, 2
    csrw sie, zero
    mv a1, a0
    li a0, 0
    li a6, 0
    li a7, 0x53525354
    ecall
.wait:
    wfi
    j .wait
}

.export fn __fol_board_ticks() {
    la t0, @ticks
    lwu a0, 0(t0)
    ret
}

.export fn __fol_board_idle() {
    wfi
    tail @__fol_board_ticks
}

.export fn __fol_board_stack_ok() {
    la t0, @__fol_stack_bottom
    ld a0, 0(t0)
    li t1, 0x464f4c5256363421
    xor a0, a0, t1
    seqz a0, a0
    ret
}

// Returns the next received byte, -1 when there is none and -2 after an
// overrun, whose byte is dropped.
.export fn __fol_board_uart_try_read() {
    li t0, 0x10000000
    lbu t1, 5(t0)
    andi t2, t1, 1
    andi t1, t1, 2
    bnez t1, .overrun
    beqz t2, .none
    lbu a0, 0(t0)
    ret
.overrun:
    beqz t2, .dropped
    lbu t1, 0(t0)
.dropped:
    li a0, -2
    ret
.none:
    li a0, -1
    ret
}

// Sends the byte a0 and returns whether the port took it.
.export fn __fol_board_uart_try_write() {
    li t1, 256
    bgeu a0, t1, .refused
    li t0, 0x10000000
    lbu t1, 5(t0)
    andi t1, t1, 0x20
    beqz t1, .refused
    sb a0, 0(t0)
    li a0, 1
    ret
.refused:
    li a0, 0
    ret
}

// Builds the kernel's and the tasks' page tables and turns paging on. Returns
// zero when an entry is already taken or the image leaves its window.
.export fn __fol_virt_paging() {
    la a1, @root_table
    la a2, @kernel_mid
    la a3, @kernel_leaf
    la a4, @device_mid
    la a5, @device_leaf
    la a6, @frames_leaf

    addi t1, a1, 16
    srli t2, a2, 2
    ori t2, t2, 1
    jal t0, .put
    addi t1, a2, 8
    srli t2, a3, 2
    ori t2, t2, 1
    jal t0, .put
    addi t1, a2, 16
    srli t2, a6, 2
    ori t2, t2, 1
    jal t0, .put
    mv t1, a1
    srli t2, a4, 2
    ori t2, t2, 1
    jal t0, .put
    addi t1, a4, 1024
    srli t2, a5, 2
    ori t2, t2, 1
    jal t0, .put
    mv t1, a5
    li t2, 0x40000c7
    jal t0, .put

    li t4, 0x80400000
    li t5, 0x80440000
    mv t1, a6
.frame:
    srli t2, t4, 2
    ori t2, t2, 0xc7
    jal t0, .put
    addi t1, t1, 8
    li t3, 4096
    add t4, t4, t3
    bltu t4, t5, .frame

    la a6, @task_root
    la a7, @task_mid
    la t4, @task_leaf
    li t5, 2
.task:
    addi t1, a6, 16
    srli t2, a2, 2
    ori t2, t2, 1
    jal t0, .put
    mv t1, a6
    srli t2, a7, 2
    ori t2, t2, 1
    jal t0, .put
    addi t1, a7, 1024
    srli t2, a5, 2
    ori t2, t2, 1
    jal t0, .put
    mv t1, a7
    srli t2, t4, 2
    ori t2, t2, 1
    jal t0, .put
    li t3, 4096
    add a6, a6, t3
    add a7, a7, t3
    add t4, t4, t3
    addi t5, t5, -1
    bnez t5, .task

    la t4, @__fol_text_start
    la t5, @__fol_text_end
    li t6, 0x4b
    jal a7, .range
    la t4, @__fol_ro_start
    la t5, @__fol_ro_end
    li t6, 0x43
    jal a7, .range
    la t4, @__fol_rw_start
    la t5, @__fol_bss_end
    li t6, 0xc7
    jal a7, .range
    la t4, @__fol_stack_bottom
    la t5, @__fol_boot_stack
    jal a7, .range
    la t4, @__fol_trap_stack_bottom
    la t5, @__fol_trap_stack
    jal a7, .range

    srli t1, a1, 12
    li t2, 0x8000000000000000
    or t1, t1, t2
    csrw satp, t1
    sfence.vma
    csrr t2, satp
    xor a0, t1, t2
    seqz a0, a0
    ret

// Maps the pages from t4 to t5 with the permissions t6.
.range:
    li t1, 0x80200000
    bltu t4, t1, .taken
    li t1, 0x80400000
    bltu t1, t5, .taken
    bltu t5, t4, .taken
    slli t1, t4, 52
    bnez t1, .taken
.page:
    bgeu t4, t5, .mapped
    srli t1, t4, 12
    andi t1, t1, 511
    slli t1, t1, 3
    add t1, t1, a3
    srli t2, t4, 2
    or t2, t2, t6
    jal t0, .put
    li t3, 4096
    add t4, t4, t3
    j .page
.mapped:
    jr a7

// Writes the entry t2 at t1, which must be empty.
.put:
    ld t3, 0(t1)
    bnez t3, .taken
    sd t2, 0(t1)
    jr t0
.taken:
    li a0, 0
    ret
}

// Checks the device tree at a0: one hart, one memory bank that starts at
// 0x80000000, a 10 MHz clock, and no reservation over the image or the task
// frames. Returns one when it can be used.
//
// s0 and s1 hold the tree's address and length, s2 and s3 its structure's, s4
// and s5 its strings'. s6 is the position, s7 the depth, s9 the kind of the
// second-level node and s10 the number of harts. s8 has bit 0 after the root,
// bit 1 after a reservation's reg, and bits 2 to 5 after the address cells,
// size cells, clock and memory, whose end is kept on the stack.
.export fn __fol_virt_tree() {
    addi sp, sp, -112
    sd ra, 0(sp)
    sd s0, 8(sp)
    sd s1, 16(sp)
    sd s2, 24(sp)
    sd s3, 32(sp)
    sd s4, 40(sp)
    sd s5, 48(sp)
    sd s6, 56(sp)
    sd s7, 64(sp)
    sd s8, 72(sp)
    sd s9, 80(sp)
    sd s10, 88(sp)
    sd s11, 96(sp)
    andi t1, a0, 7
    bnez t1, .fail
    li t1, 0x80440000
    bltu a0, t1, .fail
    li t1, 0x9fffffd8
    bltu t1, a0, .fail
    mv s0, a0
    li a1, 40
    li a2, 0
    jal t0, .word
    li t1, 0xd00dfeed
    bne a3, t1, .fail
    li a2, 4
    jal t0, .word
    mv s1, a3
    bltu s1, a1, .fail
    li t1, 0x100000
    bltu t1, s1, .fail
    add t1, s0, s1
    li t2, 0xa0000000
    bltu t2, t1, .fail

    li a2, 20
    jal t0, .word
    li t6, 17
    bltu a3, t6, .fail
    li a2, 24
    jal t0, .word
    bltu t6, a3, .fail
    li a2, 28
    jal t0, .word
    bnez a3, .fail
    li a2, 8
    jal t0, .word
    mv s2, a3
    li a2, 36
    jal t0, .word
    mv s3, a3
    li a2, 12
    jal t0, .word
    mv s4, a3
    li a2, 32
    jal t0, .word
    mv s5, a3
    li a2, 16
    jal t0, .word
    bltu a3, a1, .fail
    andi t1, a3, 7
    bnez t1, .fail
    andi t1, s2, 3
    bnez t1, .fail
    bltu s2, a3, .fail
    add t1, s2, s3
    bltu s4, t1, .fail
    bltu s1, s2, .fail
    add t1, s4, s5
    bltu s1, t1, .fail

    add a0, s0, a3
    sub a1, s2, a3
    li a2, 0
.reservation:
    jal t6, .wide
    mv a4, a3
    addi a2, a2, 8
    jal t6, .wide
    mv t1, a4
    mv t2, a3
    addi a2, a2, 8
    or t3, t1, t2
    beqz t3, .reserved
    jal t0, .clear
    j .reservation
.reserved:

    add s2, s2, s0
    add s4, s4, s0
    li s6, 0
    li s7, 0
    li s8, 0
    li s9, 0
    li s10, 0
.token:
    mv a0, s2
    mv a1, s3
    mv a2, s6
    jal t0, .word
    addi s6, s6, 4
    li t1, 1
    beq a3, t1, .begin
    li t1, 2
    beq a3, t1, .end
    li t1, 3
    beq a3, t1, .property
    li t1, 4
    beq a3, t1, .token
    li t1, 9
    bne a3, t1, .fail
    bnez s7, .fail
    andi t1, s8, 1
    beqz t1, .fail

    andi t1, s8, 0x3c
    li t2, 0x3c
    bne t1, t2, .fail
    li t1, 1
    bne s10, t1, .fail
    add t1, s0, s1
    ld t2, 104(sp)
    bltu t2, t1, .fail
    li a0, 1
    j .return

.begin:
    mv a2, s6
    jal t0, .name
    add s6, s6, a5
    addi s6, s6, 4
    andi s6, s6, -4
    addi s7, s7, 1
    li t1, 1
    beq s7, t1, .begin_root
    li t1, 2
    beq s7, t1, .begin_node
    li t1, 3
    bne s7, t1, .token
    li t1, 3
    beq s9, t1, .begin_reservation
    li t1, 2
    bne s9, t1, .token
    la t6, @name_cpu
    li a6, 4
    jal t0, .begins
    add s10, s10, a7
    j .token
.begin_root:
    andi t1, s8, 1
    bnez t1, .fail
    bnez a5, .fail
    ori s8, s8, 1
    j .token
.begin_reservation:
    andi s8, s8, -3
    j .token
.begin_node:
    li s9, 1
    la t6, @name_memory
    li a6, 7
    jal t0, .begins
    bnez a7, .token
    li s9, 2
    la t6, @name_cpus
    li a6, 4
    jal t0, .equals
    bnez a7, .token
    li s9, 3
    la t6, @name_reserved
    li a6, 15
    jal t0, .equals
    bnez a7, .token
    li s9, 0
    j .token

.end:
    beqz s7, .fail
    li t1, 3
    bne s7, t1, .leave
    bne s9, t1, .leave
    andi t1, s8, 2
    beqz t1, .fail
.leave:
    addi s7, s7, -1
    j .token

.property:
    beqz s7, .fail
    mv a2, s6
    jal t0, .word
    mv t6, a3
    addi a2, a2, 4
    jal t0, .word
    addi s6, s6, 8
    add t1, s6, t6
    bltu s3, t1, .fail
    mv a0, s4
    mv a1, s5
    mv a2, a3
    jal t0, .name
    add a0, s2, s6
    mv a1, t6
    add s6, s6, t6
    addi s6, s6, 3
    andi s6, s6, -4
    li a2, 0
    li t1, 1
    beq s7, t1, .root_property
    li t1, 2
    beq s7, t1, .node_property
    li t1, 3
    bne s7, t1, .token
    bne s9, t1, .token
    la t6, @name_reg
    li a6, 3
    jal t0, .equals
    beqz a7, .token

    beqz a1, .fail
    andi t1, a1, 15
    bnez t1, .fail
    andi t1, s8, 2
    bnez t1, .fail
    ori s8, s8, 2
.region:
    bgeu a2, a1, .token
    jal t6, .wide
    mv a4, a3
    addi a2, a2, 8
    jal t6, .wide
    mv t1, a4
    mv t2, a3
    addi a2, a2, 8
    jal t0, .clear
    j .region

.root_property:
    li s11, 4
    la t6, @name_address_cells
    li a6, 14
    jal t0, .equals
    bnez a7, .root_cells
    li s11, 8
    la t6, @name_size_cells
    li a6, 11
    jal t0, .equals
    beqz a7, .token
.root_cells:
    and t1, s8, s11
    bnez t1, .fail
    or s8, s8, s11
    j .two_cells

.node_property:
    li t1, 1
    beq s9, t1, .memory_property
    li t1, 2
    beq s9, t1, .cpus_property
    li t1, 3
    bne s9, t1, .token
    la t6, @name_address_cells
    li a6, 14
    jal t0, .equals
    bnez a7, .two_cells
    la t6, @name_size_cells
    li a6, 11
    jal t0, .equals
    bnez a7, .two_cells
    la t6, @name_ranges
    li a6, 6
    jal t0, .equals
    beqz a7, .token
    bnez a1, .fail
    j .token
.two_cells:
    jal t0, .word
    li t1, 2
    bne a3, t1, .fail
    j .token

.memory_property:
    la t6, @name_reg
    li a6, 3
    jal t0, .equals
    beqz a7, .token
    andi t1, s8, 32
    bnez t1, .fail
    ori s8, s8, 32
    li t1, 16
    bne a1, t1, .fail
    jal t6, .wide
    li t1, 0x80000000
    bne a3, t1, .fail
    li a2, 8
    jal t6, .wide
    li t1, 0x20000000
    bltu t1, a3, .fail
    li t1, 0x440000
    bltu a3, t1, .fail
    li t1, 0x80000000
    add t1, t1, a3
    sd t1, 104(sp)
    j .token

.cpus_property:
    la t6, @name_clock
    li a6, 18
    jal t0, .equals
    beqz a7, .token
    andi t1, s8, 16
    bnez t1, .fail
    ori s8, s8, 16
    li t1, 4
    bne a1, t1, .fail
    jal t0, .word
    li t1, 10000000
    bne a3, t1, .fail
    j .token

// Reads the big-endian word at a2 of the a1 bytes at a0 into a3.
.word:
    addi t1, a2, 4
    bltu a1, t1, .fail
    add t1, a0, a2
    lbu a3, 0(t1)
    slli a3, a3, 8
    lbu t2, 1(t1)
    or a3, a3, t2
    slli a3, a3, 8
    lbu t2, 2(t1)
    or a3, a3, t2
    slli a3, a3, 8
    lbu t2, 3(t1)
    or a3, a3, t2
    jr t0

// Reads the big-endian double word at a2 of the a1 bytes at a0 into a3.
.wide:
    jal t0, .word
    slli t4, a3, 32
    addi a2, a2, 4
    jal t0, .word
    addi a2, a2, -4
    or a3, a3, t4
    jr t6

// Finds the text at a2 of the a1 bytes at a0: its address in a4 and its
// length in a5.
.name:
    bltu a1, a2, .fail
    add a4, a0, a2
    add t3, a0, a1
    mv t2, a4
.name_byte:
    bgeu t2, t3, .fail
    lbu t4, 0(t2)
    beqz t4, .name_end
    addi t2, t2, 1
    j .name_byte
.name_end:
    sub a5, t2, a4
    jr t0

// Tells in a7 whether the text at a4 is, or begins with, the a6 bytes at t6.
.equals:
    li a7, 0
    beq a5, a6, .begins
    jr t0
.begins:
    li a7, 0
    bltu a5, a6, .differs
    mv t2, a4
    add t3, a4, a6
.match:
    lbu t4, 0(t2)
    lbu t5, 0(t6)
    bne t4, t5, .differs
    addi t2, t2, 1
    addi t6, t6, 1
    bltu t2, t3, .match
    li a7, 1
.differs:
    jr t0

// Refuses a region of t2 bytes at t1 that meets the image or the frames.
.clear:
    add t3, t1, t2
    bltu t3, t1, .fail
    beqz t2, .is_clear
    li t4, 0x80200000
    bgeu t4, t3, .is_clear
    li t4, 0x80440000
    bltu t1, t4, .fail
.is_clear:
    jr t0

.fail:
    li a0, 0
.return:
    ld ra, 0(sp)
    ld s0, 8(sp)
    ld s1, 16(sp)
    ld s2, 24(sp)
    ld s3, 32(sp)
    ld s4, 40(sp)
    ld s5, 48(sp)
    ld s6, 56(sp)
    ld s7, 64(sp)
    ld s8, 72(sp)
    ld s9, 80(sp)
    ld s10, 88(sp)
    ld s11, 96(sp)
    addi sp, sp, 112
    ret
}

// A user task takes 400 bytes: its registers, then its pc at 256, trap cause
// at 264, trap value at 272 and the kernel's stack at 280. From 288 its last
// event: whether there is one, cause, value, pc, call number and three
// arguments. From 352 its code frame, data frame, bytes loaded, and whether it
// is sealed, waits for a reply, and has stopped.

// Gives the task numbered a0, or zero, in a0 through t0.
fn task_at() {
    addi t1, a0, -1
    li t2, 2
    bgeu t1, t2, .none
    li t2, 400
    mul t1, t1, t2
    la a0, @tasks
    add a0, a0, t1
    jr t0
.none:
    li a0, 0
    jr t0
}

// Clears the page at a0 through t0.
fn clear_page() {
    li t1, 4096
    add t1, a0, t1
.next:
    sd zero, 0(a0)
    addi a0, a0, 8
    bltu a0, t1, .next
    jr t0
}

// Gives the task a0 the empty frames a1 for code and a2 for data.
.export fn __fol_board_user_create() {
    li t1, 0x80400000
    li t2, 0x80440000
    bltu a1, t1, .refuse
    bgeu a1, t2, .refuse
    bltu a2, t1, .refuse
    bgeu a2, t2, .refuse
    or t1, a1, a2
    slli t1, t1, 52
    bnez t1, .refuse
    beq a1, a2, .refuse
    call.t0 @task_at
    beqz a0, .refuse
    ld t1, 352(a0)
    bnez t1, .refuse
    la t1, @tasks
    li t2, 2
.peer:
    ld t3, 352(t1)
    beq t3, a1, .refuse
    beq t3, a2, .refuse
    ld t3, 360(t1)
    beq t3, a1, .refuse
    beq t3, a2, .refuse
    addi t1, t1, 400
    addi t2, t2, -1
    bnez t2, .peer

    mv a3, a0
    mv a0, a1
    call.t0 @clear_page
    mv a0, a2
    call.t0 @clear_page
    addi t1, a3, 400
    mv t2, a3
.empty:
    sd zero, 0(t2)
    addi t2, t2, 8
    bltu t2, t1, .empty
    sd a1, 352(a3)
    sd a2, 360(a3)
    li t1, 0x10000
    sd t1, 256(a3)
    li t1, 0x21000
    sd t1, 16(a3)
    li a0, 1
    ret
.refuse:
    li a0, 0
    ret
}

// Appends the instruction word a1 to the unsealed code of the task a0.
.export fn __fol_board_user_push() {
    srli t1, a1, 32
    bnez t1, .refuse
    call.t0 @task_at
    beqz a0, .refuse
    ld t1, 352(a0)
    beqz t1, .refuse
    ld t2, 376(a0)
    bnez t2, .refuse
    ld t2, 368(a0)
    li t3, 4096
    bgeu t2, t3, .refuse
    add t1, t1, t2
    sw a1, 0(t1)
    addi t2, t2, 4
    sd t2, 368(a0)
    li a0, 1
    ret
.refuse:
    li a0, 0
    ret
}

// Maps the loaded frames of the task a0 so that it can run.
.export fn __fol_board_user_seal() {
    mv a1, a0
    call.t0 @task_at
    beqz a0, .refuse
    ld a2, 352(a0)
    beqz a2, .refuse
    ld t1, 376(a0)
    bnez t1, .refuse
    ld t1, 368(a0)
    beqz t1, .refuse
    ld a3, 360(a0)
    addi a1, a1, -1
    slli a1, a1, 12
    la t1, @task_leaf
    add a1, a1, t1
    ld t1, 128(a1)
    ld t2, 256(a1)
    or t1, t1, t2
    bnez t1, .refuse
    srli a2, a2, 2
    ori a2, a2, 0x5b
    sd a2, 128(a1)
    srli a3, a3, 2
    ori a3, a3, 0xd7
    sd a3, 256(a1)
    fence.i
    sfence.vma
    li t1, 1
    sd t1, 376(a0)
    li a0, 1
    ret
.refuse:
    li a0, 0
    ret
}

// Runs the task a0 for at most a1 time units. Returns 1 after a call, 2 after
// the time ran out, 3 after a fault and -1 when it cannot run.
.export fn __fol_board_user_run() {
    li t1, 50
    bltu a1, t1, .refuse
    li t1, 10000000
    bltu t1, a1, .refuse
    mv a2, a0
    call.t0 @task_at
    beqz a0, .refuse
    ld t1, 376(a0)
    beqz t1, .refuse
    ld t1, 384(a0)
    bnez t1, .refuse
    ld t1, 392(a0)
    bnez t1, .refuse

    addi sp, sp, -48
    sd ra, 0(sp)
    sd s0, 8(sp)
    sd s1, 16(sp)
    sd s2, 24(sp)
    sd s3, 32(sp)
    mv s0, a0
    csrrci s1, sstatus, 2
    csrr s2, sie
    la t1, @task_root
    addi a2, a2, -1
    slli a2, a2, 12
    add t1, t1, a2
    srli s3, t1, 12
    li t1, 0x8000000000000000
    or s3, s3, t1
    mv a0, a1
    call @__fol_virt_timer
    li t1, 32
    csrs sie, t1
    mv a0, s0
    mv a1, s3
    call @__fol_virt_run_user
    ld s3, 264(s0)
    li t1, 0x8000000000000005
    bne s3, t1, .counted
    la t1, @ticks
    li t2, 1
    amoadd.w zero, t2, 0(t1)
.counted:
    li a0, 10000
    call @__fol_virt_timer
    csrw sie, s2
    andi s1, s1, 2
    csrs sstatus, s1

    li t1, 1
    sd t1, 288(s0)
    sd s3, 296(s0)
    ld t1, 272(s0)
    sd t1, 304(s0)
    ld t1, 256(s0)
    sd t1, 312(s0)
    ld t2, 136(s0)
    sd t2, 320(s0)
    ld t2, 80(s0)
    sd t2, 328(s0)
    ld t2, 88(s0)
    sd t2, 336(s0)
    ld t2, 96(s0)
    sd t2, 344(s0)
    li t2, 8
    bne s3, t2, .no_call
    addi t1, t1, 4
    sd t1, 256(s0)
    li a0, 1
    sd a0, 384(s0)
    j .return
.no_call:
    li a0, 2
    li t2, 0x8000000000000005
    beq s3, t2, .return
    li t1, 1
    sd t1, 392(s0)
    li a0, 3
.return:
    ld ra, 0(sp)
    ld s0, 8(sp)
    ld s1, 16(sp)
    ld s2, 24(sp)
    ld s3, 32(sp)
    addi sp, sp, 48
    ret
.refuse:
    li a0, -1
    ret
}

// Returns the field a1 of the last event of the task a0: three arguments, the
// call number, the pc, the cause or the trap value. Returns -1 without one.
.export fn __fol_board_user_event() {
    call.t0 @task_at
    beqz a0, .refuse
    ld t1, 288(a0)
    beqz t1, .refuse
    li t1, 7
    bgeu a1, t1, .refuse
    li t1, 3
    bltu a1, t1, .argument
    beq a1, t1, .number
    li t1, 4
    beq a1, t1, .pc
    li t1, 5
    beq a1, t1, .cause
    ld a0, 304(a0)
    ret
.argument:
    slli a1, a1, 3
    add a0, a0, a1
    ld a0, 328(a0)
    ret
.number:
    ld a0, 320(a0)
    ret
.pc:
    ld a0, 312(a0)
    ret
.cause:
    ld a0, 296(a0)
    ret
.refuse:
    li a0, -1
    ret
}

// Answers the pending call of the task a0 with the status a1 and the word a2.
.export fn __fol_board_user_reply() {
    call.t0 @task_at
    beqz a0, .refuse
    ld t1, 384(a0)
    beqz t1, .refuse
    sd a1, 80(a0)
    sd a2, 88(a0)
    sd zero, 384(a0)
    li a0, 1
    ret
.refuse:
    li a0, 0
    ret
}

// Unmaps the task a0 and clears its frames and state.
.export fn __fol_board_user_remove() {
    mv a1, a0
    call.t0 @task_at
    beqz a0, .refuse
    ld a2, 352(a0)
    beqz a2, .refuse
    ld a3, 360(a0)
    mv a4, a0
    addi a1, a1, -1
    slli a1, a1, 12
    la t1, @task_leaf
    add a1, a1, t1
    sd zero, 128(a1)
    sd zero, 256(a1)
    sfence.vma
    mv a0, a2
    call.t0 @clear_page
    mv a0, a3
    call.t0 @clear_page
    addi t1, a4, 400
.empty:
    sd zero, 0(a4)
    addi a4, a4, 8
    bltu a4, t1, .empty
    li a0, 1
    ret
.refuse:
    li a0, 0
    ret
}

.section .rodata, align=8
fault_text:
    .ascii "FOL-RV-TRAP\n\0"
name_memory:
    .ascii "memory@"
name_cpus:
    .ascii "cpus"
name_cpu:
    .ascii "cpu@"
name_reserved:
    .ascii "reserved-memory"
name_reg:
    .ascii "reg"
name_ranges:
    .ascii "ranges"
name_address_cells:
    .ascii "#address-cells"
name_size_cells:
    .ascii "#size-cells"
name_clock:
    .ascii "timebase-frequency"

.section .bss, align=4096
root_table:
    .zero 4096
kernel_mid:
    .zero 4096
kernel_leaf:
    .zero 4096
frames_leaf:
    .zero 4096
device_mid:
    .zero 4096
device_leaf:
    .zero 4096
task_root:
    .zero 8192
task_mid:
    .zero 8192
task_leaf:
    .zero 8192
tasks:
    .zero 800
ticks:
    .zero 8
