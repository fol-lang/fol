.arch x86_64
.abi sysv64

// The threads of the C library that the runtime uses, over those of Windows.

.section .bss, align=8
// What the end of a thread runs for the one key that has such a routine.
ending:
    .zero 8

.section .text, align=16

.export fn[naked] pthread_attr_init(attr: ptr) -> i32 {
    mov qword ptr [rdi], 0
    xor eax, eax
    ret
}

.export fn[naked] pthread_attr_setstacksize(attr: ptr, size: u64) -> i32 {
    mov [rdi], rsi
    xor eax, eax
    ret
}

.export fn[naked] pthread_attr_destroy(attr: ptr) -> i32 {
    xor eax, eax
    ret
}

// Starts a thread with the stack that the attributes ask for, all of which is
// there from the start. Zero, or EAGAIN.
.export fn pthread_create(handle: ptr, attr: ptr, body: ptr, argument: ptr) -> i32 {
    push rbx; push r12; push r13; push r14
    sub rsp, 56
    mov rbx, rdi
    mov r12, [rsi]
    mov r13, rdx
    mov r14, rcx
    call [rip + @__imp_GetProcessHeap]
    mov rcx, rax
    xor edx, edx
    mov r8d, 16
    call [rip + @__imp_HeapAlloc]
    test rax, rax
    jz .failed
    mov [rax], r13
    mov [rax + 8], r14
    mov r13, rax
    xor ecx, ecx
    mov rdx, r12
    lea r8, [rip + @thread_start]
    mov r9, rax
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0
    call [rip + @__imp_CreateThread]
    test rax, rax
    jz .unused
    mov [rbx], rax
    xor eax, eax
    jmp .done
.unused:
    mov rcx, r13
    call @release
.failed:
    mov eax, 11
.done:
    add rsp, 56
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Gives back the block in rcx.
fn[naked] release() -> void {
    push rbx
    sub rsp, 32
    mov rbx, rcx
    call [rip + @__imp_GetProcessHeap]
    mov rcx, rax
    xor edx, edx
    mov r8, rbx
    call [rip + @__imp_HeapFree]
    add rsp, 32
    pop rbx
    ret
}

// Where Windows starts a thread, with its body and argument in rcx.
fn[naked] thread_start() -> i32 {
    push rbx
    push rsi
    push rdi
    push r12
    sub rsp, 40
    mov rbx, [rcx]
    mov r12, [rcx + 8]
    call @release
    mov rdi, r12
    call rbx
    xor eax, eax
    add rsp, 40
    pop r12
    pop rdi
    pop rsi
    pop rbx
    ret
}

.export fn pthread_join(handle: u64, result: ptr) -> i32 {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    mov rcx, rdi
    mov edx, -1
    call [rip + @__imp_WaitForSingleObject]
    mov rcx, rbx
    call [rip + @__imp_CloseHandle]
    xor eax, eax
    add rsp, 32
    pop rbx
    ret
}

.export fn pthread_detach(handle: u64) -> i32 {
    sub rsp, 40
    mov rcx, rdi
    call [rip + @__imp_CloseHandle]
    xor eax, eax
    add rsp, 40
    ret
}

// Zero, or EAGAIN.
.export fn pthread_key_create(key: ptr, routine: ptr) -> i32 {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    xor ecx, ecx
    test rsi, rsi
    jz .create
    xor eax, eax
    lock cmpxchg [rip + @ending], rsi
    jne .none
    lea rcx, [rip + @thread_ended]
.create:
    call [rip + @__imp_FlsAlloc]
    cmp eax, -1
    je .none
    mov [rbx], eax
    xor eax, eax
    jmp .done
.none:
    mov eax, 11
.done:
    add rsp, 32
    pop rbx
    ret
}

// Runs when a thread with a value ends, with the value in rcx.
fn[naked] thread_ended() -> void {
    test rcx, rcx
    jz .none
    push rsi
    push rdi
    sub rsp, 184
    movups [rsp], xmm6
    movups [rsp + 16], xmm7
    movups [rsp + 32], xmm8
    movups [rsp + 48], xmm9
    movups [rsp + 64], xmm10
    movups [rsp + 80], xmm11
    movups [rsp + 96], xmm12
    movups [rsp + 112], xmm13
    movups [rsp + 128], xmm14
    movups [rsp + 144], xmm15
    mov rdi, rcx
    call [rip + @ending]
    movups xmm6, [rsp]
    movups xmm7, [rsp + 16]
    movups xmm8, [rsp + 32]
    movups xmm9, [rsp + 48]
    movups xmm10, [rsp + 64]
    movups xmm11, [rsp + 80]
    movups xmm12, [rsp + 96]
    movups xmm13, [rsp + 112]
    movups xmm14, [rsp + 128]
    movups xmm15, [rsp + 144]
    add rsp, 184
    pop rdi
    pop rsi
.none:
    ret
}

.export fn pthread_setspecific(key: u32, value: ptr) -> i32 {
    sub rsp, 40
    mov ecx, edi
    mov rdx, rsi
    call [rip + @__imp_FlsSetValue]
    xor eax, 1
    add rsp, 40
    ret
}

.export fn pthread_getspecific(key: u32) -> ptr {
    sub rsp, 40
    mov ecx, edi
    call [rip + @__imp_FlsGetValue]
    add rsp, 40
    ret
}

// Runs a routine once among all threads: 0 before, 1 while it runs, 2 after.
.export fn pthread_once(once: ptr, routine: ptr) -> i32 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
.look:
    mov eax, dword ptr [rbx]
    cmp eax, 2
    je .done
    test eax, eax
    jnz .wait
    mov ecx, 1
    lock cmpxchg [rbx], ecx
    jne .look
    call r12
    mov dword ptr [rbx], 2
    jmp .done
.wait:
    mov ecx, 1
    call [rip + @__imp_Sleep]
    jmp .look
.done:
    xor eax, eax
    add rsp, 40
    pop r12
    pop rbx
    ret
}
