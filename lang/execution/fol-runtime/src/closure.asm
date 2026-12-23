.arch x86_64
.abi sysv64

// Owners of closure environments. An environment is a payload of
// fol_rt_arc_new whose first word is the routine that drops its captures, or
// zero. Null and odd addresses are not counted.

.section .text, align=16

.export fn fol_rt_closure_retain(env: ptr) -> void {
    test dil, 1
    jnz .done
    jmp @fol_rt_arc_inc
.done:
    ret
}

// Removes an owner; the last one drops the captures and frees the block.
.export fn fol_rt_closure_drop(env: ptr) -> void {
    push rbx
    mov rbx, $env
    test bl, 1
    jnz .done
    call @fol_rt_arc_dec
    test al, al
    jz .done
    mov rax, [rbx]
    test rax, rax
    jz .free
    mov rdi, rbx
    call rax
.free:
    mov rdi, rbx
    pop rbx
    jmp @fol_rt_arc_weak_dec
.done:
    pop rbx
    ret
}
