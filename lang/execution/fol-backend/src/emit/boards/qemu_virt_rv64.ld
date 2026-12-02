OUTPUT_ARCH(riscv)
ENTRY(__fol_virt_start)

PHDRS {
    rx PT_LOAD FLAGS(5);
    ro PT_LOAD FLAGS(4);
    rw PT_LOAD FLAGS(6);
}

SECTIONS {
    . = 0x80200000;
    .text : ALIGN(16) {
        __fol_text_start = .;
        KEEP(*(.text.entry))
        *(.text .text.*)
        __fol_text_end = .;
    } :rx
    .rodata : ALIGN(4096) {
        __fol_ro_start = .;
        *(.rodata .rodata.* .srodata .srodata.*)
        __fol_ro_end = .;
    } :ro
    .data : ALIGN(4096) {
        __fol_rw_start = .;
        *(.data .data.* .sdata .sdata.* .got .got.*)
    } :rw
    .bss (NOLOAD) : ALIGN(8) {
        __fol_bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        . = ALIGN(8);
        __fol_bss_end = .;
    } :rw
    .stack (NOLOAD) : ALIGN(4096) {
        __fol_stack_guard = .;
        . += 65536;
        __fol_stack_bottom = .;
        . += 131072;
        __fol_boot_stack = .;
    } :rw
    .trapstack (NOLOAD) : ALIGN(4096) {
        . += 4096;
        __fol_trap_stack_bottom = .;
        . += 16384;
        __fol_trap_stack = .;
    } :rw
    /DISCARD/ : { *(.eh_frame .eh_frame.*) }
    ASSERT(__fol_virt_start == 0x80200000, "virt supervisor entry moved")
    ASSERT(__fol_bss_end <= __fol_stack_guard, "virt BSS overlaps stack")
    ASSERT(__fol_trap_stack <= 0x80280000, "virt bootstrap exceeds its 512 KiB aperture")
}
