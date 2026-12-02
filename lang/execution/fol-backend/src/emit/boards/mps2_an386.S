.syntax unified
.thumb
.section .vectors, "a", %progbits
.balign 256
.word __fol_stack_top
.word __fol_reset
.rept 13
.word __fol_board_fault
.endr
.word __fol_systick
.rept 32
.word __fol_board_fault
.endr

.section .text.__fol_reset, "ax", %progbits
.globl __fol_reset
.type __fol_reset, %function
.thumb_func
__fol_reset:
    cpsid i
    ldr r0, =__fol_data_load
    ldr r1, =__fol_data_start
    ldr r2, =__fol_data_end
1:
    cmp r1, r2
    bhs 2f
    ldr r3, [r0], #4
    str r3, [r1], #4
    b 1b
2:
    ldr r1, =__fol_bss_start
    ldr r2, =__fol_bss_end
    movs r3, #0
3:
    cmp r1, r2
    bhs 4f
    str r3, [r1], #4
    b 3b
4:
    b __fol_board_start
.ltorg
.size __fol_reset, . - __fol_reset
