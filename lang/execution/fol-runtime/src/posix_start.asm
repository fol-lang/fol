.arch x86_64
.abi sysv64

// The start of a child process. posix_proc describes the record of a launch.

.section .rodata, align=8
path_shell:
    .ascii "/bin/sh\0"
default_search:
    .ascii "/bin:/usr/bin\0"

.section .text, align=16

// Replaces the child's program with path: returns the system error. A file
// without a recognized format is passed to the shell when the record asks.
fn child_exec(rec: ptr, path: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rsi
    mov rsi, [rbx + 16]
    mov rdx, [rbx + 24]
    mov eax, 59
    syscall
    cmp rax, -8
    jne .done
    test byte ptr [rbx + 40], 16
    jz .done
    // Shell, script path, then the arguments after the program name.
    mov rsi, [rbx + 104]
    lea rcx, [rip + @path_shell]
    mov [rsi], rcx
    mov [rsi + 8], r12
    mov rdx, [rbx + 16]
    mov ecx, 1
    cmp qword ptr [rdx], 0
    je .terminate
.argument:
    mov rax, [rdx + rcx*8]
    test rax, rax
    jz .terminate
    mov [rsi + rcx*8 + 8], rax
    inc rcx
    jmp .argument
.terminate:
    mov qword ptr [rsi + rcx*8 + 8], 0
    lea rdi, [rip + @path_shell]
    mov rdx, [rbx + 24]
    mov eax, 59
    syscall
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Finds the program along the search path and runs it: returns the error of
// the last candidate, preferring a permission failure.
fn child_search(rec: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, [rbx + 8]
    mov rax, -2
    cmp byte ptr [r12], 0
    je .done
    mov rdi, r12
    call @__fol_rt_has_slash
    test eax, eax
    jnz .direct
    mov rdi, r12
    call @__fol_rt_zlen
    mov rcx, rax
    mov rax, -36
    cmp rcx, 255
    ja .done
    mov r13, [rbx + 48]
    lea rax, [rip + @default_search]
    test r13, r13
    cmovz r13, rax
    xor r14d, r14d
.candidate:
    mov rdi, [rbx + 96]
    mov rax, rdi
.directory:
    mov cl, byte ptr [r13]
    test cl, cl
    jz .joined
    cmp cl, 58
    je .joined
    mov byte ptr [rax], cl
    inc rax
    inc r13
    jmp .directory
.joined:
    cmp rax, rdi
    je .file
    mov byte ptr [rax], 47
    inc rax
.file:
    mov rdi, rax
    mov rsi, r12
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rbx
    mov rsi, [rbx + 96]
    call @child_exec
    mov r15, rax
    cmp rax, -13
    jne .missing
    mov r14, rax
    jmp .next
.missing:
    // Absent: no entry, not a directory, no device, stale or timed out.
    cmp rax, -2
    je .next
    cmp rax, -20
    je .next
    cmp rax, -19
    je .next
    cmp rax, -116
    je .next
    cmp rax, -110
    jne .done
.next:
    cmp byte ptr [r13], 0
    je .exhausted
    inc r13
    jmp .candidate
.exhausted:
    mov rax, r15
    test r14, r14
    cmovnz rax, r14
    jmp .done
.direct:
    mov rdi, rbx
    mov rsi, r12
    call @child_exec
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Body of a new child, which shares the parent's memory until it runs its
// program. A failure is left in the record and ends the child.
fn child_main(rec: ptr) -> void {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    // Install the standard streams.
    xor r12d, r12d
.stream:
    mov edi, [rbx + r12*8 + 72]
    test edi, edi
    js .streamed
    mov esi, r12d
    mov eax, 33
    syscall
    test rax, rax
    js .failed
.streamed:
    inc r12d
    cmp r12d, 3
    jb .stream
    mov rdi, [rbx + 32]
    test rdi, rdi
    jz .signals
    mov eax, 80
    syscall
    test rax, rax
    js .failed
.signals:
    // Handlers of the parent and an ignored SIGPIPE return to the default.
    mov r12d, 1
.signal:
    mov edi, r12d
    xor esi, esi
    mov rdx, rsp
    mov r10d, 8
    mov eax, 13
    syscall
    test rax, rax
    js .kept
    cmp r12d, 13
    je .default
    cmp qword ptr [rsp], 1
    jbe .kept
.default:
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], rax
    mov edi, r12d
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
.kept:
    inc r12d
    cmp r12d, 64
    jbe .signal
    mov qword ptr [rsp], 0
    mov edi, 2
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    test byte ptr [rbx + 40], 2
    jz .group
    mov eax, 112
    syscall
    test rax, rax
    js .failed
    jmp .terminal
.group:
    test byte ptr [rbx + 40], 1
    jz .terminal
    xor edi, edi
    xor esi, esi
    mov eax, 109
    syscall
    test rax, rax
    js .failed
.terminal:
    test byte ptr [rbx + 40], 8
    jz .run
    // ioctl(0, TIOCSCTTY, 0)
    xor edi, edi
    mov esi, 0x540e
    xor edx, edx
    mov eax, 16
    syscall
    test rax, rax
    js .failed
.run:
    mov rdi, rbx
    call @child_search
.failed:
    mov [rbx + 56], rax
    mov edi, 127
    mov eax, 60
    syscall
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Creates the child on its own stack and suspends the caller until it runs its
// program or ends. Returns its process number or a system error.
.export fn __fol_rt_child_start(rec: ptr) -> i64 {
    push rbx
    mov rbx, rdi
    // clone(CLONE_VM | CLONE_VFORK | SIGCHLD, stack)
    mov edi, 0x4111
    mov rsi, [rbx + 112]
    xor edx, edx
    xor r10d, r10d
    xor r8d, r8d
    mov eax, 56
    syscall
    test rax, rax
    jnz .parent
    mov rdi, rbx
    call @child_main
.parent:
    pop rbx
    ret
}
