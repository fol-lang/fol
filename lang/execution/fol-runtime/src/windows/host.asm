.arch x86_64
.abi sysv64

// Answers the system calls of Linux about time, the computer, the terminal and
// other programs.

.section .rodata, align=8
system_name:
    .ascii "Windows\0"
system_release:
    .ascii "10.0\0"
machine_name:
    .ascii "x86_64\0"

.section .text, align=16

.export fn[naked] __fol_win_other_call() -> i64 {
    cmp eax, 26
    je .to_write_back
    cmp eax, 35
    je .to_pause
    cmp eax, 61
    je .to_reap
    cmp eax, 247
    je .to_await
    cmp eax, 62
    je .to_end_process
    cmp eax, 63
    je .to_describe_system
    cmp eax, 98
    je .to_usage
    cmp eax, 102
    je .user
    cmp eax, 104
    je .user
    cmp eax, 107
    je .user
    cmp eax, 108
    je .user
    cmp eax, 204
    je .to_processors
    jmp @__fol_win_socket_call
.user:
    mov eax, 1000
    ret
.to_write_back:
    jmp @write_back
.to_reap:
    jmp @__fol_win_reap
.to_await:
    jmp @__fol_win_await
.to_pause:
    jmp @pause
.to_end_process:
    jmp @end_process
.to_describe_system:
    jmp @describe_system
.to_usage:
    jmp @usage
.to_processors:
    jmp @processors
}

// msync(address, size): writes what changed in a mapped file.
fn write_back(address: ptr, size: u64) -> i64 {
    sub rsp, 40
    mov rcx, rdi
    mov rdx, rsi
    call [rip + @__imp_FlushViewOfFile]
    xor eax, 1
    imul rax, rax, -5
    add rsp, 40
    ret
}

// Closes what a file number stood for.
.export fn[naked] __fol_win_close() -> void {
    test cl, 2
    jnz .socket
    jmp [rip + @__imp_CloseHandle]
.socket:
    xor rcx, 2
    jmp [rip + @__imp_closesocket]
}

// nanosleep(time, left), in whole milliseconds.
fn pause(time: ptr, left: ptr) -> i64 {
    push rbx
    sub rsp, 32
    imul rbx, [rdi], 1000
    mov rax, [rdi + 8]
    add rax, 999999
    xor edx, edx
    mov ecx, 1000000
    div rcx
    add rbx, rax
.more:
    mov ecx, 0x7fffffff
    cmp rbx, rcx
    cmovb rcx, rbx
    sub rbx, rcx
    call [rip + @__imp_Sleep]
    test rbx, rbx
    jnz .more
    xor eax, eax
    add rsp, 32
    pop rbx
    ret
}

// kill(process, signal): ends a process whatever the signal, and looks only
// whether there is one for signal zero.
fn end_process(process: i64, signal: u64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rsi
    // PROCESS_TERMINATE, or PROCESS_QUERY_LIMITED_INFORMATION
    mov ecx, 1
    mov eax, 0x1000
    test ebx, ebx
    cmovz ecx, eax
    xor edx, edx
    mov r8d, edi
    call [rip + @__imp_OpenProcess]
    test rax, rax
    jz .none
    mov r12, rax
    test ebx, ebx
    jz .found
    mov rcx, rax
    // The runtime of the parent takes this for the signal.
    lea edx, [rbx + 0x40000000]
    call [rip + @__imp_TerminateProcess]
.found:
    mov rcx, r12
    call [rip + @__imp_CloseHandle]
    xor eax, eax
    jmp .done
.none:
    call @__fol_win_last_error
    mov rcx, -3
    cmp rax, -22
    cmove rax, rcx
.done:
    add rsp, 40
    pop r12; pop rbx
    ret
}

// uname(out): texts of 65 bytes.
fn describe_system(out: ptr) -> i64 {
    push rbx
    sub rsp, 48
    mov rbx, rdi
    mov ecx, 390
    xor eax, eax
.clear:
    mov byte ptr [rbx + rcx - 1], al
    dec ecx
    jnz .clear
    lea rsi, [rip + @system_name]
    call @__fol_rt_fmt_str
    lea rdi, [rbx + 130]
    lea rsi, [rip + @system_release]
    call @__fol_rt_fmt_str
    lea rdi, [rbx + 260]
    lea rsi, [rip + @machine_name]
    call @__fol_rt_fmt_str
    lea rcx, [rbx + 65]
    lea rdx, [rsp + 40]
    mov dword ptr [rdx], 64
    call [rip + @__imp_GetComputerNameA]
    xor eax, eax
    add rsp, 48
    pop rbx
    ret
}

// getrusage(who, out): +0 time of this process and +16 time spent for it in the
// system, in seconds and microseconds.
fn usage(who: i64, out: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 88
    mov rbx, rsi
    mov r12, rdi
    mov ecx, 18
    xor eax, eax
.clear:
    mov [rbx + rcx*8 - 8], rax
    dec ecx
    jnz .clear
    test r12d, r12d
    jnz .done
    call [rip + @__imp_GetCurrentProcess]
    mov rcx, rax
    lea rdx, [rsp + 40]
    lea r8, [rsp + 48]
    lea r9, [rsp + 56]
    lea rax, [rsp + 64]
    mov [rsp + 32], rax
    call [rip + @__imp_GetProcessTimes]
    mov rax, [rsp + 64]
    call @micros
    mov [rbx], rax
    mov [rbx + 8], rdx
    mov rax, [rsp + 56]
    call @micros
    mov [rbx + 16], rax
    mov [rbx + 24], rdx
.done:
    xor eax, eax
    add rsp, 88
    pop r12; pop rbx
    ret
}

// Steps of 100 nanoseconds in rax as seconds and, in rdx, microseconds.
fn[naked] micros() -> u64 {
    xor edx, edx
    mov ecx, 10
    div rcx
    xor edx, edx
    mov ecx, 1000000
    div rcx
    ret
}

// sched_getaffinity(process, size, out): one bit for each processor.
fn processors(process: i64, size: u64, out: ptr) -> i64 {
    push rbx
    sub rsp, 32
    mov rbx, rdx
    mov ecx, 0xffff
    call [rip + @__imp_GetActiveProcessorCount]
    mov ecx, eax
    mov rdx, -1
    cmp ecx, 64
    jae .store
    not rdx
    bts rdx, rcx
    dec rdx
.store:
    mov [rbx], rdx
    mov eax, 8
    add rsp, 32
    pop rbx
    ret
}

// ioctl(file, request, out) of a terminal: TCGETS tells whether it is one, and
// TIOCGWINSZ its rows and columns.
.export fn __fol_win_terminal_call(file: i64, request: u64, out: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 88
    mov rbx, rdx
    mov r12, rsi
    cmp esi, 0x5421
    je .block
    call @__fol_win_handle
    mov rcx, rax
    lea rdx, [rsp + 40]
    cmp r12d, 0x5401
    je .mode
    cmp r12d, 0x5413
    jne .none
    call [rip + @__imp_GetConsoleScreenBufferInfo]
    test eax, eax
    jz .none
    // The visible part: +50 left, +52 top, +54 right, and +56 bottom.
    movzx eax, word ptr [rsp + 56]
    sub ax, word ptr [rsp + 52]
    inc eax
    mov word ptr [rbx], ax
    movzx eax, word ptr [rsp + 54]
    sub ax, word ptr [rsp + 50]
    inc eax
    mov word ptr [rbx + 2], ax
    mov dword ptr [rbx + 4], 0
    jmp .found
.mode:
    call [rip + @__imp_GetConsoleMode]
    test eax, eax
    jz .none
    xor eax, eax
    mov [rbx], rax
    mov [rbx + 8], rax
    mov [rbx + 16], rax
    mov [rbx + 24], rax
    mov dword ptr [rbx + 32], 0
.found:
    xor eax, eax
    jmp .done
.block:
    mov esi, [rdx]
    call @__fol_win_block
    jmp .done
.none:
    mov rax, -25
.done:
    add rsp, 88
    pop r12; pop rbx
    ret
}
