MEMORY {
    FLASH (rx) : ORIGIN = 0, LENGTH = 1M
    RAM (rw) : ORIGIN = 0x20000000, LENGTH = 1M
}
SECTIONS {
    .text : { KEEP(*(.vectors)) *(.text*) *(.rodata*) } > FLASH
    .bss (NOLOAD) : ALIGN(8) { _bss_start = .; *(.bss*) *(COMMON) . = ALIGN(8); _bss_end = .; } > RAM
    /DISCARD/ : { *(.ARM.exidx*) }
    _stack = ORIGIN(RAM) + LENGTH(RAM);
}
