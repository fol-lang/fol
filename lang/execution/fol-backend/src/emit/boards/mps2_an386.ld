ENTRY(__fol_reset)

MEMORY {
    BOOT (rx)  : ORIGIN = 0x00000000, LENGTH = 256K
    RAM  (rwx) : ORIGIN = 0x20000000, LENGTH = 64K
}

__fol_stack_top = ORIGIN(RAM) + LENGTH(RAM);
__fol_stack_guard = __fol_stack_top - 16K;

SECTIONS {
    .vectors : ALIGN(256) { KEEP(*(.vectors)) } > BOOT
    .text : { *(.text .text.*) *(.rodata .rodata.*) } > BOOT
    .ARM.exidx : { *(.ARM.exidx*) } > BOOT
    .data : {
        . = ALIGN(4);
        __fol_data_start = .;
        *(.data .data.*)
        . = ALIGN(4);
        __fol_data_end = .;
    } > RAM AT > BOOT
    __fol_data_load = LOADADDR(.data);
    .bss (NOLOAD) : {
        . = ALIGN(4);
        __fol_bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __fol_bss_end = .;
    } > RAM
    ASSERT(ADDR(.vectors) == 0, "AN386 vector table must start at zero")
    ASSERT(SIZEOF(.vectors) == 192, "AN386 requires 16 core and 32 device vectors")
    ASSERT(__fol_bss_end <= __fol_stack_guard, "AN386 requires a 16 KiB stack reserve")
}
