.arch x86_64
.abi sysv64

// Identity, limits and properties of the process and the system.

.section .rodata, align=8
path_online:
    .ascii "/sys/devices/system/cpu/online\0"
// Kernel numbers of the resources 1 to 5.
limit_numbers:
    .byte 7, 9, 4, 3, 6

.section .text, align=16

// Real and effective user, then real and effective group.
.export fn fol_rt_process_ids(out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    mov eax, 102
    syscall
    mov [rsp], rax
    mov eax, 107
    syscall
    mov [rsp + 8], rax
    mov eax, 104
    syscall
    mov [rsp + 16], rax
    mov eax, 108
    syscall
    mov [rsp + 24], rax
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 4
    call @__fol_rt_finish_words
    add rsp, 32
    pop rbx
    ret
}

// Ends a call with a system call's result.
fn plain_call(number: u64, a: u64, b: u64) -> i64 {
    sub rsp, 8
    mov rax, rdi
    mov rdi, rsi
    mov rsi, rdx
    syscall
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_process_ppid() -> i64 {
    sub rsp, 8
    mov edi, 110
    call @plain_call
    add rsp, 8
    ret
}

.export fn fol_rt_process_setsid() -> i64 {
    sub rsp, 8
    mov edi, 112
    call @plain_call
    add rsp, 8
    ret
}

// Runs a process call on a 31-bit process number.
.export fn fol_rt_process_getpgid(pid: i64) -> i64 {
    sub rsp, 8
    mov rsi, rdi
    mov rdi, -4166
    cmp rsi, 0x7fffffff
    ja .refuse
    mov edi, 121
    call @plain_call
    jmp .done
.refuse:
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_process_setpgid(pid: i64, group: i64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -4166
    cmp rsi, 0x7fffffff
    ja .refuse
    mov rdi, -4167
    cmp rdx, 0x7fffffff
    ja .refuse
    mov edi, 109
    call @plain_call
    jmp .done
.refuse:
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

// Sends a signal to a process, or to a group for a negative number.
.export fn fol_rt_kill_pid(pid: i64, signum: i64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -4166
    movsxd rax, esi
    cmp rax, rsi
    jne .refuse
    mov rdi, -4161
    cmp rdx, 0x7fffffff
    ja .refuse
    mov edi, 62
    call @plain_call
    jmp .done
.refuse:
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

// Names the calling thread with the first 15 bytes of a text, cut between
// characters.
.export fn fol_rt_process_set_name(name: ptr, len: u64) -> i64 {
    sub rsp, 40
    mov rdx, rsp
    call @__fol_rt_text
    mov rsi, [rsp]
    mov rcx, [rsp + 8]
    cmp rcx, 15
    jbe .cut
    mov ecx, 15
.back:
    movsx eax, byte ptr [rsi + rcx]
    cmp eax, -64
    jge .cut
    dec rcx
    jnz .back
.cut:
    xor eax, eax
    mov [rsp + 24], rax
    mov [rsp + 32], rax
    mov rdi, -4168
    lea r8, [rsp + 24]
.letter:
    test rcx, rcx
    jz .name
    dec rcx
    mov al, byte ptr [rsi + rcx]
    test al, al
    jz .finish
    mov byte ptr [r8 + rcx], al
    jmp .letter
.name:
    mov edi, 15
    mov rsi, r8
    mov eax, 157
    syscall
    mov rdi, rax
.finish:
    mov [rsp + 24], rdi
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rdi, [rsp + 24]
    call @__fol_rt_finish
    add rsp, 40
    ret
}

// Asks for a signal when the parent ends.
.export fn fol_rt_process_set_pdeathsig(signum: i64) -> i64 {
    sub rsp, 8
    mov rdx, rdi
    mov rdi, -4161
    test rdx, rdx
    js .refuse
    mov edi, 157
    mov esi, 1
    call @plain_call
    jmp .done
.refuse:
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

// Sets the mask of permissions withheld from new files; returns the old one.
.export fn fol_rt_fs_umask(mask: i64) -> i64 {
    sub rsp, 8
    mov rsi, rdi
    and esi, 0x1ff
    mov edi, 95
    call @plain_call
    add rsp, 8
    ret
}

// Kernel, host, release, version and machine names.
.export fn fol_rt_sys_uname(out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 432
    mov rbx, rdi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    lea r12, [rsp + 24]
    mov rdi, r12
    mov eax, 63
    syscall
    mov rdi, rax
    call @__fol_rt_finish
    test rax, rax
    js .store
    mov r13d, 5
.field:
    mov rdi, r12
    call @__fol_rt_zlen
    mov rdi, rsp
    mov rsi, r12
    mov rdx, rax
    call @__fol_rt_list_push
    add r12, 65
    dec r13d
    jnz .field
.store:
    mov rdi, rsp
    mov rsi, rbx
    call @__fol_rt_list_take
    add rsp, 432
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_sys_hostname(out: ptr) -> void {
    push rbx
    sub rsp, 400
    mov rbx, rdi
    mov rdi, rsp
    mov eax, 63
    syscall
    mov rdi, rax
    call @__fol_rt_finish
    lea rdi, [rsp + 65]
    call @__fol_rt_zlen
    mov rdi, rbx
    lea rsi, [rsp + 65]
    mov rdx, rax
    call @__fol_rt_out_text
    add rsp, 400
    pop rbx
    ret
}

// Kernel number of a resource, or a failure code.
fn limit_number(resource: i64) -> i64 {
    mov rax, -4180
    dec rdi
    cmp rdi, 5
    jae .done
    lea rax, [rip + @limit_numbers]
    movzx eax, byte ptr [rax + rdi]
.done:
    ret
}

// Stores a resource's soft and hard limits, -1 for none.
.export fn fol_rt_sys_getrlimit(resource: i64, out: ptr) -> void {
    push rbx
    sub rsp, 16
    mov rbx, rsi
    call @limit_number
    test rax, rax
    js .store
    mov rdi, rax
    mov rsi, rsp
    mov eax, 97
    syscall
    test rax, rax
    js .store
    mov rcx, 0x7fffffffffffffff
    mov eax, 2
.clamp:
    mov rdx, [rsp + rax*8 - 8]
    cmp rdx, -1
    je .next
    cmp rdx, rcx
    cmova rdx, rcx
    mov [rsp + rax*8 - 8], rdx
.next:
    dec eax
    jnz .clamp
    mov eax, 2
.store:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_words
    add rsp, 16
    pop rbx
    ret
}

.export fn fol_rt_sys_setrlimit(resource: i64, soft: i64, hard: i64) -> i64 {
    sub rsp, 24
    mov [rsp], rsi
    mov [rsp + 8], rdx
    call @limit_number
    test rax, rax
    js .finish
    mov rdi, rax
    mov rax, -4181
    cmp qword ptr [rsp], -1
    jl .finish
    cmp qword ptr [rsp + 8], -1
    jl .finish
    mov rsi, rsp
    mov eax, 160
    syscall
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 24
    ret
}

// Processors in the kernel's list of online ones, such as "0-3,8", or those
// the scheduler allows when the list cannot be read.
fn online_count() -> i64 {
    push rbx; push r12
    sub rsp, 1032
    mov edi, 2
    lea rsi, [rip + @path_online]
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    test rax, rax
    js .allowed
    mov ebx, eax
    xor edi, edi
    mov esi, eax
    mov rdx, rsp
    mov ecx, 1023
    call @__fol_rt_retry
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    test r12, r12
    jle .allowed
    mov byte ptr [rsp + r12], 0
    mov rsi, rsp
    xor eax, eax
.range:
    call @decimal
    test ecx, ecx
    jz .done
    mov r8, rdx
    cmp byte ptr [rsi], 45
    jne .single
    inc rsi
    call @decimal
.single:
    sub rdx, r8
    lea rax, [rax + rdx + 1]
    cmp byte ptr [rsi], 44
    jne .done
    inc rsi
    jmp .range
.allowed:
    xor edi, edi
    mov esi, 1024
    mov rdx, rsp
    mov eax, 204
    syscall
    mov rcx, rax
    xor eax, eax
    test rcx, rcx
    jle .done
.word:
    mov rdx, [rsp + rcx - 8]
.bit:
    test rdx, rdx
    jz .next
    lea rsi, [rdx - 1]
    and rdx, rsi
    inc rax
    jmp .bit
.next:
    sub rcx, 8
    jnz .word
.done:
    add rsp, 1032
    pop r12; pop rbx
    ret
}

// Reads digits at rsi: rdx is the number, rsi moves past it and ecx counts the
// digits.
fn decimal() -> void {
    xor edx, edx
    xor ecx, ecx
.digit:
    movzx edi, byte ptr [rsi]
    sub edi, 48
    cmp edi, 9
    ja .done
    imul rdx, rdx, 10
    add rdx, rdi
    inc rsi
    inc ecx
    jmp .digit
.done:
    ret
}

// Page size (1), open file limit (2), clock ticks per second (3) or online
// processors (4); -1 for no limit.
.export fn fol_rt_sys_conf(name: i64) -> i64 {
    push rbx
    sub rsp, 16
    cmp rdi, 1
    je .page
    mov ebx, 100
    cmp rdi, 3
    je .known
    cmp rdi, 4
    je .processors
    mov rax, -4179
    cmp rdi, 2
    jne .refuse
    mov edi, 7
    mov rsi, rsp
    mov eax, 97
    syscall
    test rax, rax
    js .refuse
    mov rbx, [rsp]
    jmp .known
.page:
    mov edi, 6
    call @getauxval
    mov rbx, rax
    jmp .known
.processors:
    call @online_count
    mov rbx, rax
.known:
    call @__fol_rt_clear_os_error
    mov rax, rbx
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 16
    pop rbx
    ret
}
