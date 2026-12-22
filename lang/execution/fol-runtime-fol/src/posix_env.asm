.arch x86_64
.abi sysv64

// Process environment, arguments and identity.

.section .rodata, align=8
name_environ:
    .ascii "environ\0"
path_cgroup:
    .ascii "/proc/self/cgroup\0"
cgroup_mount:
    .ascii "/sys/fs/cgroup\0"
cgroup_marker:
    .ascii "/cgroup.controllers\0"
cgroup_limit:
    .ascii "/cpu.max\0"
msg_malformed:
    .ascii "called `Result::unwrap()` on an `Err` value: \0"
hex_digits:
    .ascii "0123456789ABCDEF"
// Characters with an escape of one letter, as (character, letter) pairs.
escapes:
    .byte 9, 116, 10, 110, 13, 114, 34, 34, 39, 39, 92, 92, 0

.section .data, align=8
// Held while the C library's environment is read, changed or handed to a child.
env_lock:
    .quad 0
environ_address:
    .quad 0

.section .text, align=16

.export fn __fol_rt_env_enter() -> void {
    lea rdi, [rip + @env_lock]
    jmp @__fol_rt_lock
}

.export fn __fol_rt_env_leave() -> void {
    lea rdi, [rip + @env_lock]
    jmp @__fol_rt_unlock
}

// The C library's environment array, or null when it was cleared. Its
// variable is found through the dynamic symbol table.
.export fn __fol_rt_environ() -> ptr {
    sub rsp, 8
    mov rax, [rip + @environ_address]
    test rax, rax
    jnz .read
    xor edi, edi
    lea rsi, [rip + @name_environ]
    call @dlsym
    test rax, rax
    jz .done
    mov [rip + @environ_address], rax
.read:
    mov rax, [rax]
.done:
    add rsp, 8
    ret
}

// Copies the value of a variable: rax is a string to release with
// __fol_rt_cpath_free, or null when unset, and rdx its length.
.export fn __fol_rt_env_copy(name: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, rdi
    call @__fol_rt_env_enter
    mov rdi, rbx
    call @getenv
    xor r12d, r12d
    xor r13d, r13d
    test rax, rax
    jz .leave
    mov rbx, rax
    mov rdi, rax
    call @__fol_rt_zlen
    mov r13, rax
    lea rdi, [rax + 1]
    mov esi, 1
    call @fol_rt_alloc
    mov r12, rax
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r13
    call @__fol_rt_memcpy
.leave:
    call @__fol_rt_env_leave
    mov rax, r12
    mov rdx, r13
    pop r13; pop r12; pop rbx
    ret
}

// Stores a variable's value and returns one, or an empty text and zero when
// it is unset, malformed UTF-8, or the name cannot be one.
.export fn fol_rt_env_var(name: ptr, len: u64, out: ptr) -> u8 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdx
    xor r12d, r12d
    xor r13d, r13d
    xor r14d, r14d
    call @__fol_rt_cpath
    test rax, rax
    jz .store
    mov r14, rax
    mov rdi, rax
    test rdx, rdx
    jz .named
    call @__fol_rt_env_copy
    mov r12, rax
    mov r13, rdx
.named:
    mov rdi, r14
    call @__fol_rt_cpath_free
    xor r14d, r14d
    test r12, r12
    jz .store
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_utf8_prefix
    cmp rax, r13
    sete r14b
    mov ecx, 0
    cmovne r13, rcx
.store:
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_out_text
    mov rdi, r12
    call @__fol_rt_cpath_free
    mov eax, r14d
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies a variable name, or returns null when it is empty or holds "=" or a
// NUL byte.
fn env_name(name: ptr, len: u64) -> ptr {
    push rbx
    call @__fol_rt_cpath
    mov rbx, rax
    test rax, rax
    jz .done
    test rdx, rdx
    jz .refuse
.scan:
    mov cl, byte ptr [rax]
    inc rax
    cmp cl, 61
    je .refuse
    test cl, cl
    jnz .scan
    jmp .done
.refuse:
    mov rdi, rbx
    call @__fol_rt_cpath_free
    xor ebx, ebx
.done:
    mov rax, rbx
    pop rbx
    ret
}

.export fn fol_rt_set_env_var(name: ptr, len: u64, value: ptr, value_len: u64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdx
    mov r13, rcx
    call @env_name
    mov rbx, rax
    test rax, rax
    jz .invalid
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_cpath
    mov r12, rax
    test rax, rax
    jz .invalid
    call @__fol_rt_env_enter
    mov rdi, rbx
    mov rsi, r12
    mov edx, 1
    call @setenv
    call @__fol_rt_env_leave
    mov rdi, r12
    call @__fol_rt_cpath_free
    xor r12d, r12d
    jmp .finish
.invalid:
    mov r12, -4121
.finish:
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rdi, r12
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_unset_env_var(name: ptr, len: u64) -> i64 {
    push rbx
    call @env_name
    mov rdi, -4121
    test rax, rax
    jz .finish
    mov rbx, rax
    call @__fol_rt_env_enter
    mov rdi, rbx
    call @unsetenv
    call @__fol_rt_env_leave
    mov rdi, rbx
    call @__fol_rt_cpath_free
    xor edi, edi
.finish:
    call @__fol_rt_finish
    pop rbx
    ret
}

// Stores every "name=value" pair in order. A name or value that is not UTF-8
// is a fault.
.export fn fol_rt_env_vars(out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 32
    mov rbx, rdi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    call @__fol_rt_env_enter
    call @__fol_rt_environ
    mov r12, rax
    test rax, rax
    jz .leave
.variable:
    mov r13, [r12]
    add r12, 8
    test r13, r13
    jz .leave
    // An entry without "=" past its first byte is no variable.
    mov r14, r13
    cmp byte ptr [r14], 0
    je .variable
.equals:
    inc r14
    cmp byte ptr [r14], 0
    je .variable
    cmp byte ptr [r14], 61
    jne .equals
    mov rdi, r13
    call @__fol_rt_zlen
    mov r15, rax
    mov rdi, r13
    mov rsi, rax
    call @__fol_rt_utf8_prefix
    cmp rax, r15
    jne .malformed
    mov rdi, rsp
    mov rsi, r13
    mov rdx, r15
    call @__fol_rt_list_push
    jmp .variable
.malformed:
    mov r15, rax
    call @__fol_rt_env_leave
    mov rax, r15
    mov rdi, r13
    mov rsi, r14
    sub rsi, r13
    cmp rax, rsi
    jb .report
    lea rdi, [r14 + 1]
    call @__fol_rt_zlen
    lea rdi, [r14 + 1]
    mov rsi, rax
.report:
    call @malformed_variable
.leave:
    call @__fol_rt_env_leave
    mov rdi, rsp
    call @__fol_rt_list_sort
    mov rdi, rsp
    mov rsi, rbx
    call @__fol_rt_list_take
    add rsp, 32
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Faults over a name or value that is not UTF-8, showing it with escapes.
fn malformed_variable(p: ptr, len: u64) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rsi + rsi*2 + 1]
    add rdi, rdi
    mov esi, 1
    call @fol_rt_alloc
    mov r13, rax
    mov byte ptr [rax], 34
    lea r14, [rax + 1]
    lea r10, [rip + @hex_digits]
.next:
    test r12, r12
    jz .report
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_utf8_next
    add rbx, rdx
    sub r12, rdx
    test ecx, ecx
    jnz .bytes
    cmp eax, 128
    jae .copy
    lea r8, [rip + @escapes]
.escape:
    movzx ecx, byte ptr [r8]
    test ecx, ecx
    jz .unnamed
    add r8, 2
    cmp ecx, eax
    jne .escape
    mov byte ptr [r14], 92
    mov cl, byte ptr [r8 - 1]
    mov byte ptr [r14 + 1], cl
    add r14, 2
    jmp .next
.unnamed:
    cmp eax, 127
    je .control
    cmp eax, 32
    jae .copy
.control:
    // "\u{h}" with one or two digits
    mov dword ptr [r14], 0x7b755c
    add r14, 3
    mov ecx, eax
    shr ecx, 4
    jz .low
    add ecx, 48
    mov byte ptr [r14], cl
    inc r14
.low:
    and eax, 15
    mov al, byte ptr [r10 + rax]
    or al, 32
    mov byte ptr [r14], al
    mov byte ptr [r14 + 1], 125
    add r14, 2
    jmp .next
.copy:
    mov al, byte ptr [rdi]
    mov byte ptr [r14], al
    inc rdi
    inc r14
    dec edx
    jnz .copy
    jmp .next
.bytes:
    movzx eax, byte ptr [rdi]
    mov ecx, eax
    shr eax, 4
    and ecx, 15
    mov word ptr [r14], 0x785c
    mov al, byte ptr [r10 + rax]
    mov byte ptr [r14 + 2], al
    mov al, byte ptr [r10 + rcx]
    mov byte ptr [r14 + 3], al
    add r14, 4
    inc rdi
    dec edx
    jnz .bytes
    jmp .next
.report:
    mov byte ptr [r14], 34
    lea rdi, [rip + @msg_malformed]
    mov rsi, r13
    lea rdx, [r14 + 1]
    sub rdx, r13
    call @__fol_rt_fault_text
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores process argument number index as text: one, or an empty text and
// zero when there is none.
fn store_arg(index: u64, out: ptr) -> u64 {
    push rbx; push r12; push r13
    mov rbx, rsi
    call @__fol_rt_arg
    mov r12, rax
    mov r13, rdx
    xor edx, edx
    test rax, rax
    jz .store
    mov rdi, rax
    call @__fol_rt_zlen
    mov rdx, rax
.store:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_out_text
    test r13, r13
    jz .done
    mov rdi, r12
    call @__fol_rt_cpath_free
.done:
    xor eax, eax
    test r12, r12
    setne al
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_arg_program(out: ptr) -> void {
    mov rsi, rdi
    xor edi, edi
    jmp @store_arg
}

// Argument index after the program name.
.export fn fol_rt_arg_at(index: i64, out: ptr) -> u8 {
    sub rsp, 8
    test rdi, rdi
    js .absent
    inc rdi
    call @store_arg
    jmp .done
.absent:
    mov rdi, rsi
    xor esi, esi
    xor edx, edx
    call @__fol_rt_out_text
    xor eax, eax
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_arg_count() -> i64 {
    push rbx
    mov ebx, 1
.next:
    mov rdi, rbx
    call @__fol_rt_arg
    test rax, rax
    jz .done
    inc rbx
    test rdx, rdx
    jz .next
    mov rdi, rax
    call @__fol_rt_cpath_free
    jmp .next
.done:
    lea rax, [rbx - 1]
    pop rbx
    ret
}

.export fn fol_rt_process_id() -> i64 {
    mov eax, 39
    syscall
    ret
}

.export fn fol_rt_exit_process(code: i64) -> void {
    sub rsp, 8
    call @__fol_rt_exit
    add rsp, 8
    ret
}

// User and system microseconds, peak memory, minor and major page faults of
// this process or of its reaped children.
.export fn fol_rt_sys_getrusage(children: u8, out: ptr) -> void {
    push rbx
    sub rsp, 192
    mov rbx, rsi
    test dil, dil
    mov edi, 0
    mov eax, -1
    cmovnz edi, eax
    lea rsi, [rsp + 48]
    mov eax, 98
    syscall
    xor edx, edx
    mov rdi, rax
    test rax, rax
    js .store
    imul rax, [rsp + 48], 1000000
    add rax, [rsp + 56]
    mov [rsp], rax
    imul rax, [rsp + 64], 1000000
    add rax, [rsp + 72]
    mov [rsp + 8], rax
    mov rax, [rsp + 80]
    mov [rsp + 16], rax
    mov rax, [rsp + 112]
    mov [rsp + 24], rax
    mov rax, [rsp + 120]
    mov [rsp + 32], rax
    mov edx, 5
.store:
    mov [rsp + 40], rdx
    call @__fol_rt_finish
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, [rsp + 40]
    call @__fol_rt_out_words
    add rsp, 192
    pop rbx
    ret
}

// Reads the start of a small file: the byte count, or a system error. The
// bytes are followed by a NUL.
fn read_small(path: ptr, dst: ptr, cap: u64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rsi
    mov r13, rdx
    mov rsi, rdi
    mov edi, 2
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    test rax, rax
    js .done
    mov ebx, eax
    xor edi, edi
    mov esi, ebx
    mov rdx, r12
    lea rcx, [r13 - 1]
    call @__fol_rt_retry
    mov r13, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r13
    test rax, rax
    js .done
    mov byte ptr [r12 + rax], 0
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Parses decimal digits at p: rax is the number, rdx the end, and rcx one
// when digits were present.
fn digits(p: ptr) -> u64 {
    mov rdx, rdi
    xor eax, eax
    xor ecx, ecx
.next:
    movzx esi, byte ptr [rdx]
    sub esi, 48
    cmp esi, 9
    ja .done
    imul rax, rax, 10
    add rax, rsi
    inc rdx
    mov ecx, 1
    jmp .next
.done:
    ret
}

// Processors the unified control group and its ancestors allow, rounded down;
// all ones without a limit.
// Frame: +0 path, +4096 file contents, +8192 end of the mount point.
fn group_limit() -> u64 {
    push rbx; push r12; push r13
    sub rsp, 8208
    mov r13, -1
    lea rdi, [rip + @path_cgroup]
    lea rsi, [rsp + 4096]
    mov edx, 3072
    call @read_small
    test rax, rax
    jle .done
    // Find the line that begins with "0::".
    lea rbx, [rsp + 4096]
.line:
    cmp byte ptr [rbx], 0
    je .done
    mov eax, [rbx]
    and eax, 0xffffff
    cmp eax, 0x3a3a30
    je .group
.skip:
    inc rbx
    cmp byte ptr [rbx - 1], 10
    je .line
    cmp byte ptr [rbx - 1], 0
    jne .skip
    jmp .done
.group:
    mov rdi, rsp
    lea rsi, [rip + @cgroup_mount]
    call @__fol_rt_fmt_str
    mov [rsp + 8192], rax
    add rbx, 3
.copy:
    mov cl, byte ptr [rbx]
    cmp cl, 10
    je .copied
    test cl, cl
    jz .copied
    mov byte ptr [rax], cl
    inc rax
    inc rbx
    jmp .copy
.copied:
    cmp byte ptr [rax - 1], 47
    jne .named
    dec rax
.named:
    mov r12, rax
    mov rdi, rax
    lea rsi, [rip + @cgroup_marker]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rsp
    xor esi, esi
    mov eax, 21
    syscall
    test rax, rax
    jnz .done
.level:
    mov rdi, r12
    lea rsi, [rip + @cgroup_limit]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rsp
    lea rsi, [rsp + 4096]
    mov edx, 128
    call @read_small
    test rax, rax
    js .parent
    // "<microseconds> <period>", or "max <period>"
    lea rdi, [rsp + 4096]
    call @digits
    test ecx, ecx
    jz .parent
    cmp byte ptr [rdx], 32
    jne .parent
    mov rbx, rax
    lea rdi, [rdx + 1]
    call @digits
    test rax, rax
    jz .parent
    mov rcx, rax
    mov rax, rbx
    xor edx, edx
    div rcx
    cmp rax, r13
    cmovb r13, rax
.parent:
    cmp r12, [rsp + 8192]
    jbe .done
.up:
    dec r12
    cmp byte ptr [r12], 47
    jne .up
    jmp .level
.done:
    mov rax, r13
    add rsp, 8208
    pop r13; pop r12; pop rbx
    ret
}

// Processors this process may use at once, at least one.
.export fn fol_rt_cpu_count() -> i64 {
    push rbx
    sub rsp, 1024
    xor edi, edi
    mov esi, 1024
    mov rdx, rsp
    mov eax, 204
    syscall
    xor ebx, ebx
    test rax, rax
    jle .counted
    xor ecx, ecx
.word:
    mov rdx, [rsp + rcx]
.bit:
    test rdx, rdx
    jz .next
    lea rsi, [rdx - 1]
    and rdx, rsi
    inc rbx
    jmp .bit
.next:
    add rcx, 8
    cmp rcx, rax
    jb .word
.counted:
    call @group_limit
    cmp rax, rbx
    cmova rax, rbx
    mov ecx, 1
    test rax, rax
    cmovz rax, rcx
    add rsp, 1024
    pop rbx
    ret
}
