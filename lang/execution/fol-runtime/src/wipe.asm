.arch x86_64
.abi sysv64

.section .text, align=16

// Overwrites every byte of a byte vector with zero without dead-store elision.
.export fn fol_rt_bytes_zero(bytes: ptr) -> i64 {
    push rbx
    sub rsp, 16
    mov qword ptr [rsp], 0
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rbx, rdx
    xor ecx, ecx
.wipe:
    cmp rcx, rbx
    jae .done
    mov byte ptr [rax + rcx], 0
    inc rcx
    jmp .wipe
.done:
    lock or qword ptr [rsp], 0
    mov rax, rbx
    add rsp, 16
    pop rbx
    ret
}
