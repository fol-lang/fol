.arch x86_64
.abi sysv64

.section .rodata, align=8
path_cmdline:
    .ascii "/proc/self/cmdline\0"

.section .data, align=8
arg_count:
    .quad 0
arg_values:
    .quad 0

.section .text, align=16

// Records the first nonempty argument vector it is given.
.export fn fol_rt_init_args(argc: i32, argv: ptr) -> void {
    test edi, edi
    jle .done
    test $argv, $argv
    jz .done
    xor eax, eax
    lock cmpxchg [rip + @arg_values], $argv
    jne .done
    mov eax, edi
    mov [rip + @arg_count], rax
.done:
    ret
}

// Makes writes to a closed pipe fail instead of ending the process.
.export fn fol_rt_ignore_sigpipe() -> void {
    sub rsp, 40
    // rt_sigaction(SIGPIPE, SIG_IGN)
    xor eax, eax
    mov qword ptr [rsp], 1
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], rax
    mov edi, 13
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
    add rsp, 40
    ret
}

// Copies process argument number index to dst when it fits in cap bytes.
// Returns its length, or -1 when there is no such argument. The arguments come
// from the kernel's record of the command line.
fn __fol_rt_arg_scan(index: u64, dst: ptr, cap: u64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 4104
    mov rbx, $index
    mov r12, $dst
    mov r13, $cap
    xor r14d, r14d
    mov r15, -1
    // open(path, O_RDONLY | O_CLOEXEC)
    lea rdi, [rip + @path_cmdline]
    mov esi, 0x80000
    xor edx, edx
    mov eax, 2
    syscall
    test rax, rax
    js .done
    mov rbp, rax
.read:
    mov rdi, rbp
    mov rsi, rsp
    mov edx, 4096
    xor eax, eax
    syscall
    cmp rax, -4
    je .read
    test rax, rax
    jle .close
    xor edx, edx
.byte:
    mov cl, byte ptr [rsp + rdx]
    inc rdx
    test rbx, rbx
    jz .wanted
    test cl, cl
    jnz .next
    dec rbx
    jmp .next
.wanted:
    test cl, cl
    jz .complete
    cmp r14, r13
    jae .counted
    mov byte ptr [r12 + r14], cl
.counted:
    inc r14
.next:
    cmp rdx, rax
    jb .byte
    jmp .read
.complete:
    mov r15, r14
.close:
    mov rdi, rbp
    mov eax, 3
    syscall
.done:
    mov rax, r15
    add rsp, 4104
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Returns process argument number index as a NUL-terminated string, or null
// when absent. rdx is one when the caller must release the string.
.export fn __fol_rt_arg(index: u64) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $index
    mov rax, [rip + @arg_values]
    test rax, rax
    jz .scan
    cmp rbx, [rip + @arg_count]
    jae .absent
    mov rax, [rax + rbx*8]
    xor edx, edx
    test rax, rax
    jnz .done
    lea rax, [rip + @path_cmdline + 18]
    jmp .done
.scan:
    mov rdi, rbx
    xor esi, esi
    xor edx, edx
    call @__fol_rt_arg_scan
    test rax, rax
    js .absent
    mov r12, rax
    lea rdi, [r12 + 1]
    mov esi, 1
    call @__fol_rt_own_alloc
    mov r13, rax
    mov rdi, rbx
    mov rsi, rax
    mov rdx, r12
    call @__fol_rt_arg_scan
    mov rax, r13
    mov edx, 1
    jmp .done
.absent:
    xor eax, eax
    xor edx, edx
.done:
    pop r13; pop r12; pop rbx
    ret
}
