.arch x86_64
.abi sysv64

// The functions of the C library that the runtime uses.

.section .bss, align=8
values:
    .zero 64
// What the end of a thread runs for the value of each key.
routines:
    .zero 64
started:
    .zero 8
keys:
    .zero 8

.section .text, align=16

// Seconds and nanoseconds since 1970, or since some start for any clock but the
// first.
.export fn clock_gettime(clock: i32, time: ptr) -> i32 {
    push rbx
    sub rsp, 16
    mov rbx, rsi
    test edi, edi
    setne al
    movzx edi, al
    mov esi, 1
    mov rdx, rsp
    call @__wasi_clock_time_get
    test eax, eax
    jnz .failed
    mov rax, [rsp]
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    mov [rbx], rax
    mov [rbx + 8], rdx
    xor eax, eax
    jmp .done
.failed:
    mov eax, -1
.done:
    add rsp, 16
    pop rbx
    ret
}

// No address lies in a library, and no library can be opened.
.export fn dladdr(address: ptr, info: ptr) -> i32 {
    xor eax, eax
    ret
}
.export fn dlopen(name: ptr, flags: i32) -> ptr {
    xor eax, eax
    ret
}
.export fn dlerror() -> ptr {
    xor eax, eax
    ret
}
.export fn getauxval(kind: u64) -> u64 {
    xor eax, eax
    ret
}
.export fn pthread_atfork(prepare: ptr, parent: ptr, child: ptr) -> i32 {
    xor eax, eax
    ret
}

// There is one thread. What another one would do is done before this returns, as
// if it had run at once and to its end.
.export fn pthread_create(handle: ptr, attr: ptr, body: ptr, argument: ptr) -> i32 {
    push rbx; push r12; push r13; push r14
    sub rsp, 72
    mov r12, rdx
    mov r13, rcx
    lea r14, [rip + @values]
    mov rax, 1
    add rax, [rip + @started]
    mov [rip + @started], rax
    mov [rdi], rax
    // The new thread has values and a number of its own.
    xor ecx, ecx
.keep:
    mov rdx, [r14 + rcx*8]
    mov [rsp + rcx*8], rdx
    mov qword ptr [r14 + rcx*8], 0
    inc ecx
    cmp ecx, 8
    jb .keep
    mov rbx, [rip + @__fol_wasm_thread]
    add rax, 1024
    mov [rip + @__fol_wasm_thread], rax
    mov rdi, r13
    call r12
    xor r13d, r13d
.end:
    mov rdi, [r14 + r13*8]
    test rdi, rdi
    jz .ended
    lea rax, [rip + @routines]
    mov rax, [rax + r13*8]
    test rax, rax
    jz .ended
    mov qword ptr [r14 + r13*8], 0
    call rax
.ended:
    inc r13d
    cmp r13d, 8
    jb .end
    mov [rip + @__fol_wasm_thread], rbx
    xor ecx, ecx
.back:
    mov rdx, [rsp + rcx*8]
    mov [r14 + rcx*8], rdx
    inc ecx
    cmp ecx, 8
    jb .back
    xor eax, eax
    add rsp, 72
    pop r14; pop r13; pop r12; pop rbx
    ret
}
.export fn pthread_attr_init(attr: ptr) -> i32 {
    xor eax, eax
    ret
}
.export fn pthread_attr_setstacksize(attr: ptr, size: u64) -> i32 {
    xor eax, eax
    ret
}
.export fn pthread_attr_destroy(attr: ptr) -> i32 {
    xor eax, eax
    ret
}
.export fn pthread_join(handle: u64, result: ptr) -> i32 {
    xor eax, eax
    ret
}
.export fn pthread_detach(handle: u64) -> i32 {
    xor eax, eax
    ret
}
.export fn pthread_key_create(key: ptr, routine: ptr) -> i32 {
    mov eax, 11
    mov ecx, dword ptr [rip + @keys]
    cmp ecx, 8
    jae .done
    mov [rdi], ecx
    lea rax, [rip + @routines]
    mov [rax + rcx*8], rsi
    inc ecx
    mov dword ptr [rip + @keys], ecx
    xor eax, eax
.done:
    ret
}
.export fn pthread_setspecific(key: u32, value: ptr) -> i32 {
    mov edi, edi
    lea rax, [rip + @values]
    mov [rax + rdi*8], rsi
    xor eax, eax
    ret
}
.export fn pthread_getspecific(key: u32) -> ptr {
    mov edi, edi
    lea rax, [rip + @values]
    mov rax, [rax + rdi*8]
    ret
}
