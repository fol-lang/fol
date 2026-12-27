.arch x86_64
.abi sysv64

// The functions of the C library that the runtime uses, over those of Windows.

.section .text, align=16

.export fn[naked] exit(code: i32) -> void {
    and rsp, -16
    sub rsp, 32
    mov ecx, edi
    call [rip + @__imp_ExitProcess]
    ud2
}

// Programs do not fork.
.export fn[naked] pthread_atfork(prepare: ptr, parent: ptr, child: ptr) -> i32 {
    xor eax, eax
    ret
}

// Seconds and nanoseconds since 1970, or since the computer started for any
// clock but the first.
.export fn clock_gettime(clock: i32, time: ptr) -> i32 {
    push rbx
    sub rsp, 48
    mov rbx, rsi
    test edi, edi
    jnz .steady
    lea rcx, [rsp + 40]
    call [rip + @__imp_GetSystemTimePreciseAsFileTime]
    // From steps of 100 nanoseconds since 1601.
    mov rax, [rsp + 40]
    mov rcx, 116444736000000000
    sub rax, rcx
    xor edx, edx
    mov ecx, 10000000
    div rcx
    imul rdx, rdx, 100
    jmp .store
.steady:
    lea rcx, [rsp + 40]
    call [rip + @__imp_QueryPerformanceFrequency]
    mov rdi, [rsp + 40]
    lea rcx, [rsp + 40]
    call [rip + @__imp_QueryPerformanceCounter]
    mov rax, [rsp + 40]
    xor edx, edx
    div rdi
    mov rsi, rax
    mov eax, 1000000000
    mul rdx
    div rdi
    mov rdx, rax
    mov rax, rsi
.store:
    mov [rbx], rax
    mov [rbx + 8], rdx
    xor eax, eax
    add rsp, 48
    pop rbx
    ret
}

// No address lies in a library.
.export fn[naked] dladdr(address: ptr, info: ptr) -> i32 {
    xor eax, eax
    ret
}

.export fn[naked] dlopen(name: ptr, flags: i32) -> ptr {
    xor eax, eax
    ret
}

.export fn[naked] dlerror() -> ptr {
    xor eax, eax
    ret
}

// The kernel hands nothing to the program.
.export fn[naked] getauxval(kind: u64) -> u64 {
    xor eax, eax
    ret
}
