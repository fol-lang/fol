.arch x86_64
.abi sysv64

// Answers about the machine and other programs, of which there are none.

.section .rodata, align=8
text_name:
    .ascii "wasi\0"

.section .text, align=16

// Starts no child: ENOSYS.
.export fn __fol_rt_child_start(rec: ptr) -> i64 {
    mov rax, -38
    ret
}

// uname(out): texts of 65 bytes.
.export fn __fol_wasm_call_63(out: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12d, 6
.text:
    mov rdi, rbx
    lea rsi, [rip + @text_name]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    add rbx, 65
    dec r12d
    jnz .text
    xor eax, eax
    add rsp, 8
    pop r12; pop rbx
    ret
}

// sched_getaffinity(process, size, out): one processor.
.export fn __fol_wasm_call_204(process: u64, size: u64, out: ptr) -> i64 {
    mov qword ptr [rdx], 1
    mov eax, 8
    ret
}

// getuid, geteuid, getgid and getegid
.export fn __fol_wasm_call_102() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_107() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_104() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_108() -> i64 {
    xor eax, eax
    ret
}

// getaddrinfo: names have no addresses here (EAI_FAIL).
.export fn getaddrinfo(host: ptr, port: ptr, hints: ptr, out: ptr) -> i32 {
    mov eax, -4
    ret
}
.export fn freeaddrinfo(answer: ptr) -> void {
    ret
}
