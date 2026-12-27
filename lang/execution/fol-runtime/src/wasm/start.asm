.arch x86_64
.abi sysv64

// Where the host starts a program, and how it ends.

.section .data, align=8
// What tells the tasks of a program apart, as the address of a thread does.
.export .sym __fol_wasm_thread
    .u64 1024

.section .text, align=16

.export fn __fol_wasm_start() -> void {
    push rbx; push r12
    sub rsp, 24
    mov rdi, rsp
    lea rsi, [rsp + 8]
    call @__wasi_args_sizes_get
    test eax, eax
    jnz .none
    mov ebx, [rsp]
    mov rdi, rsp
    call @__fol_wasm_texts
    mov r12, rax
    mov rdi, rax
    lea rsi, [rax + rbx*8 + 8]
    call @__wasi_args_get
    test eax, eax
    jnz .none
    mov rdi, r12
    mov rsi, rbx
    call @__fol_wasm_spread
    mov edi, ebx
    mov rsi, r12
    call @main
    mov edi, eax
    call @exit
    jmp .done
.none:
    xor edi, edi
    xor esi, esi
    call @main
    mov edi, eax
    call @exit
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}


// Room for a list with the sizes at rdi and for its texts behind it.
.export fn __fol_wasm_texts(sizes: ptr) -> ptr {
    mov eax, [rdi]
    mov ecx, [rdi + 8]
    lea rdi, [rcx + rax*8 + 16]
    mov esi, 8
    xor edx, edx
    jmp @__fol_rt_heap_alloc
}

// Turns a list of addresses as the host writes them into one of 8 bytes each,
// ended by a zero.
.export fn __fol_wasm_spread(list: ptr, count: u64) -> void {
    mov qword ptr [rdi + rsi*8], 0
    cmp dword ptr [rip + @__fol_wasm_wide], 0
    jne .done
.next:
    test rsi, rsi
    jz .done
    dec rsi
    mov eax, [rdi + rsi*4]
    mov [rdi + rsi*8], rax
    jmp .next
.done:
    ret
}

.export fn exit(code: i32) -> void {
    sub rsp, 8
    call @__wasi_proc_exit
    ud2
}

// abort: ends the program as a fault of the machine.
.export fn __fol_rt_abort() -> void {
    ud2
}
