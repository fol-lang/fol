.arch x86_64
.abi sysv64

// SHA-256 compression in translated code.

.section .text, align=16

.export fn __fol_rt_sha_blocks(state: ptr, data: ptr, blocks: u64) -> void {
    test rdx, rdx
    jz .empty
    jmp @__fol_rt_sha_plain
.empty:
    ret
}
