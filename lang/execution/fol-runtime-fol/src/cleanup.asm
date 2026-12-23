.arch x86_64
.abi sysv64

// Cleanup of the routines a contained fault leaves. A routine of a library links
// a record in its frame to the attempt it runs in while it owns values:
//   +0 record linked before, +8 cleanup routine, +16 attempt or null,
//   +24 value handed over but not yet accepted, +32 routine dropping it or null.
// The cleanup routine gets the record, which is already unlinked.

.section .text, align=16

// Links the record at rax to the attempt of the calling thread, if any. Leaves
// every register but rax and r11 as it was.
.export fn __fol_rt_cleanup_enter() -> void {
    push rcx
    push rdx
    sub rsp, 8
    mov r11, rax
    call @__fol_rt_attempt_inside
    mov [r11 + 16], rax
    mov qword ptr [r11 + 32], 0
    test rax, rax
    jz .done
    mov rcx, [rax + 40]
    mov [r11], rcx
    mov [rax + 40], r11
.done:
    add rsp, 8
    pop rdx
    pop rcx
    ret
}

// Drops the value a record holds.
.export fn __fol_rt_cleanup_pending(record: ptr) -> void {
    mov rax, [$record + 32]
    test rax, rax
    jz .done
    mov rdi, [$record + 24]
    jmp rax
.done:
    ret
}
