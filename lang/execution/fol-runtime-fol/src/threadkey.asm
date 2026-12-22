.arch x86_64
.abi sysv64

// Creation of thread records, freed by a destructor when their thread ends.

.section .rodata, align=8
msg_key:
    .ascii "fol runtime fault: thread state could not be registered\0"

.section .bss, align=8
// Creation of the key: 0 not started, 1 running, 2 done.
key_state:
    .zero 8
key:
    .zero 8
last_serial:
    .zero 8

.section .text, align=16

// Returns the calling thread's record, creating it on first use.
.export fn __fol_rt_thread() -> ptr {
    push rbx
    call @__fol_rt_thread_find
    test rax, rax
    jnz .found
.poll:
    mov rax, [rip + @key_state]
    cmp rax, 2
    je .keyed
    test rax, rax
    jz .claim
    mov eax, 24
    syscall
    jmp .poll
.claim:
    mov ecx, 1
    lock cmpxchg [rip + @key_state], rcx
    jne .poll
    lea rdi, [rip + @key]
    lea rsi, [rip + @__fol_thread_ended]
    call @pthread_key_create
    test eax, eax
    jnz .failed
    mov qword ptr [rip + @key_state], 2
.keyed:
    call @__fol_rt_thread_claim
    mov rbx, rax
    mov eax, 1
    lock xadd [rip + @last_serial], rax
    inc rax
    mov [rbx + 24], rax
    mov edi, dword ptr [rip + @key]
    mov rsi, rbx
    call @pthread_setspecific
    test eax, eax
    jnz .failed
    mov rax, rbx
.found:
    pop rbx
    ret
.failed:
    lea rdi, [rip + @msg_key]
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    call @__fol_rt_abort
    xor eax, eax
    jmp .found
}

// Runs at the end of every thread that was given a record.
fn __fol_thread_ended(record: ptr) -> void {
    jmp @__fol_rt_thread_end
}
