.arch x86_64
.abi sysv64

// Creation of thread records, freed by a destructor when their thread ends.

.section .rodata, align=8
msg_key:
    .ascii "fol runtime fault: thread state could not be registered\0"

.section .bss, align=8
// One-time creation of the key, for __fol_rt_claim.
key_state:
    .zero 8
key:
    .zero 8
last_serial:
    .zero 8

.section .text, align=16

// Keeps the shared library that holds this code loaded for the rest of the
// process, since threads that end later call back into it.
fn keep_library() -> void {
    push rbx
    sub rsp, 32
    lea rdi, [rip + @keep_library]
    mov rsi, rsp
    call @dladdr
    test eax, eax
    jz .done
    // getauxval(AT_PHDR) lies in the first page of the main program.
    mov edi, 3
    call @getauxval
    mov rbx, [rsp + 8]
    sub rax, rbx
    cmp rax, 4096
    jb .done
    // RTLD_LAZY, RTLD_NOLOAD and RTLD_NODELETE
    mov rdi, [rsp]
    mov esi, 0x1005
    call @dlopen
.done:
    add rsp, 32
    pop rbx
    ret
}

// Returns the calling thread's record, creating it on first use.
.export fn __fol_rt_thread() -> ptr {
    push rbx
    call @__fol_rt_thread_find
    test rax, rax
    jnz .found
    cmp qword ptr [rip + @key_state], 1
    je .keyed
    mov edi, 3
    xor esi, esi
    xor edx, edx
    lea rcx, [rip + @thread_child]
    call @__fol_rt_fork_hook
    lea rdi, [rip + @key_state]
    call @__fol_rt_claim
    test rax, rax
    jz .keyed
    call @keep_library
    lea rdi, [rip + @key]
    lea rsi, [rip + @__fol_thread_ended]
    call @pthread_key_create
    mov qword ptr [rip + @key_state], 1
    test eax, eax
    jnz .failed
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

fn thread_child() -> void {
    jmp @__fol_rt_thread_forked
}
