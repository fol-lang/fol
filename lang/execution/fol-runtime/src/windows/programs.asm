.arch x86_64
.abi sysv64

// Child processes over those of Windows, in place of posix_start, and the system
// calls that wait for them. posix_proc describes the record of a launch.
//
// Table: +0 process number, or zero for a free entry, and +8 its handle.

.section .rodata, align=8
name_shell:
    .ascii "sh\0"
flag_shell:
    .ascii "-c\0"
shell_line:
    .ascii "cmd.exe /d /s /c \"\0"

.section .bss, align=8
table:
    .zero 16384

.section .text, align=16

// Whether two texts are the same.
fn same(one: ptr, other: ptr) -> u64 {
.next:
    movzx eax, byte ptr [rdi]
    cmp al, byte ptr [rsi]
    jne .differ
    inc rdi
    inc rsi
    test al, al
    jnz .next
    mov eax, 1
    ret
.differ:
    xor eax, eax
    ret
}

// Appends an argument between quotes, so that it comes back from the rules by
// which programs take their line apart. Returns the new end.
fn quote(dst: ptr, text: ptr) -> ptr {
    mov rax, rdi
    mov byte ptr [rax], 34
    inc rax
.next:
    // Backslashes before a quote, or before the end, are written twice.
    xor ecx, ecx
.count:
    cmp byte ptr [rsi], 92
    jne .counted
    mov byte ptr [rax], 92
    inc rax
    inc rsi
    inc ecx
    jmp .count
.counted:
    movzx edx, byte ptr [rsi]
    inc rsi
    test edx, edx
    jz .double
    cmp edx, 34
    jne .plain
    inc ecx
.double:
    test ecx, ecx
    jz .plain
    mov byte ptr [rax], 92
    inc rax
    dec ecx
    jmp .double
.plain:
    test edx, edx
    jz .end
    mov byte ptr [rax], dl
    inc rax
    jmp .next
.end:
    mov byte ptr [rax], 34
    inc rax
    ret
}

// A UTF-8 text of a size with its zeros as UTF-16 in new memory.
fn widen(text: ptr, size: u64) -> ptr {
    push rbx; push r12; push r13
    sub rsp, 48
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rsi + rsi]
    mov esi, 8
    xor edx, edx
    call @__fol_rt_heap_alloc
    mov r13, rax
    mov ecx, 65001
    xor edx, edx
    mov r8, rbx
    mov r9, r12
    mov [rsp + 32], rax
    mov [rsp + 40], r12
    call [rip + @__imp_MultiByteToWideChar]
    mov rax, r13
    add rsp, 48
    pop r13; pop r12; pop rbx
    ret
}

// The line of a program and its arguments as UTF-16 in new memory. The shell
// runs its command as it is.
fn line_of(arguments: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, rdi
    // Every byte may need two, and each argument quotes and a space.
    mov r12d, 32
    mov r13, rdi
.measure:
    mov rdi, [r13]
    test rdi, rdi
    jz .measured
    call @__fol_rt_zlen
    lea r12, [r12 + rax*2 + 4]
    add r13, 8
    jmp .measure
.measured:
    mov rdi, r12
    mov esi, 8
    xor edx, edx
    call @__fol_rt_heap_alloc
    mov r12, rax
    mov rdi, [rbx]
    lea rsi, [rip + @name_shell]
    call @same
    test eax, eax
    jz .plain
    mov rdi, [rbx + 8]
    test rdi, rdi
    jz .plain
    lea rsi, [rip + @flag_shell]
    call @same
    test eax, eax
    jz .plain
    mov rdi, r12
    lea rsi, [rip + @shell_line]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, [rbx + 16]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 34
    inc rax
    jmp .end
.plain:
    mov rax, r12
.argument:
    mov rsi, [rbx]
    test rsi, rsi
    jz .last
    mov rdi, rax
    call @quote
    mov byte ptr [rax], 32
    inc rax
    add rbx, 8
    jmp .argument
.last:
    dec rax
.end:
    mov byte ptr [rax], 0
    mov rdi, r12
    mov rsi, rax
    sub rsi, r12
    inc rsi
    call @widen
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_heap_free
    mov rax, rbx
    pop r13; pop r12; pop rbx
    ret
}

// An array of variables as the texts behind each other that Windows wants.
fn block_of(variables: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12d, 2
    mov r13, rdi
.measure:
    mov rdi, [r13]
    test rdi, rdi
    jz .measured
    call @__fol_rt_zlen
    lea r12, [r12 + rax + 1]
    add r13, 8
    jmp .measure
.measured:
    mov rdi, r12
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_alloc
    mov r13, rax
.variable:
    mov rsi, [rbx]
    test rsi, rsi
    jz .last
    mov rdi, rax
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    inc rax
    add rbx, 8
    jmp .variable
.last:
    mov rdi, r13
    mov rsi, r12
    call @widen
    mov rbx, rax
    mov rdi, r13
    call @__fol_rt_heap_free
    mov rax, rbx
    pop r13; pop r12; pop rbx
    ret
}

// Starts a child: its process number or a system error. The caller holds the
// lock of the environment, so no other child is given these streams.
// Frame: +80 what Windows tells of the child, +104 its settings, +208 line,
// +216 variables, +224 directory.
.export fn __fol_rt_child_start(rec: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 256
    mov rbx, rdi
    xor eax, eax
    mov ecx, 19
.clear:
    mov [rsp + rcx*8 + 72], rax
    dec ecx
    jnz .clear
    mov dword ptr [rsp + 104], 104
    mov dword ptr [rsp + 164], 256
    mov rdi, [rbx + 16]
    call @line_of
    mov [rsp + 208], rax
    call @__fol_rt_environ
    mov rdi, [rbx + 24]
    cmp rax, rdi
    je .inherited
    test rdi, rdi
    jz .inherited
    call @block_of
    mov [rsp + 216], rax
.inherited:
    mov rdi, [rbx + 32]
    test rdi, rdi
    jz .stay
    call @__fol_rt_zlen
    mov rdi, [rbx + 32]
    lea rsi, [rax + 1]
    call @widen
    mov [rsp + 224], rax
.stay:
    xor r12d, r12d
.stream:
    mov rdi, [rbx + r12*8 + 72]
    test edi, edi
    cmovs edi, r12d
    call @__fol_win_handle
    and rax, -4
    jz .streamed
    mov r13, rax
    call [rip + @__imp_GetCurrentProcess]
    mov rcx, rax
    mov rdx, r13
    mov r8, rax
    lea r9, [rsp + r12*8 + 184]
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 1
    mov qword ptr [rsp + 48], 2
    call [rip + @__imp_DuplicateHandle]
.streamed:
    inc r12d
    cmp r12d, 3
    jb .stream
    xor ecx, ecx
    mov rdx, [rsp + 208]
    xor r8d, r8d
    xor r9d, r9d
    mov qword ptr [rsp + 32], 1
    // Variables in UTF-16, and a group of its own when the record asks.
    mov eax, 0x400
    mov r10d, 0x600
    test byte ptr [rbx + 40], 3
    cmovnz eax, r10d
    mov [rsp + 40], rax
    mov rax, [rsp + 216]
    mov [rsp + 48], rax
    mov rax, [rsp + 224]
    mov [rsp + 56], rax
    lea rax, [rsp + 104]
    mov [rsp + 64], rax
    lea rax, [rsp + 80]
    mov [rsp + 72], rax
    call [rip + @__imp_CreateProcessW]
    test eax, eax
    jnz .started
    call @__fol_win_last_error
    // A file that is no program.
    mov rcx, -8
    cmp rax, -5
    cmove rax, rcx
    mov r13, rax
    jmp .release
.started:
    mov rcx, [rsp + 88]
    call [rip + @__imp_CloseHandle]
    mov edi, [rsp + 96]
    mov rsi, [rsp + 80]
    call @remember
    mov r13d, [rsp + 96]
.release:
    xor r12d, r12d
.next:
    mov rcx, [rsp + r12*8 + 184]
    test rcx, rcx
    jz .closed
    call [rip + @__imp_CloseHandle]
.closed:
    mov rdi, [rsp + r12*8 + 208]
    test rdi, rdi
    jz .freed
    call @__fol_rt_heap_free
.freed:
    inc r12d
    cmp r12d, 3
    jb .next
    mov rax, r13
    add rsp, 256
    pop r13; pop r12; pop rbx
    ret
}

// Keeps the handle of a process. Without room for it nobody can wait for that
// process.
fn remember(process: u64, handle: u64) -> void {
    sub rsp, 40
    lea rcx, [rip + @table]
    mov edx, 1024
.next:
    xor eax, eax
    cmp qword ptr [rcx + 8], 0
    jne .taken
    lock cmpxchg [rcx + 8], rsi
    jne .taken
    mov [rcx], rdi
    jmp .done
.taken:
    add rcx, 16
    dec edx
    jnz .next
    mov rcx, rsi
    call [rip + @__imp_CloseHandle]
.done:
    add rsp, 40
    ret
}

// The entry of a process, or null.
fn entry_of(process: u64) -> ptr {
    lea rax, [rip + @table]
    mov edx, 1024
.next:
    cmp [rax], rdi
    je .done
    add rax, 16
    dec edx
    jnz .next
    xor eax, eax
.done:
    ret
}

// waitid(kind, process) for the end of a child.
.export fn __fol_win_await(kind: u64, process: u64) -> i64 {
    sub rsp, 40
    mov rdi, rsi
    call @entry_of
    mov rcx, rax
    mov rax, -10
    test rcx, rcx
    jz .done
    mov rcx, [rcx + 8]
    mov edx, -1
    call [rip + @__imp_WaitForSingleObject]
    xor eax, eax
.done:
    add rsp, 40
    ret
}

// wait4(process, status, options), where 1 does not wait.
.export fn __fol_win_reap(process: u64, status: ptr, options: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 56
    mov r12, rdi
    mov r13, rsi
    mov r14, rdx
    call @entry_of
    mov rbx, rax
    mov rax, -10
    test rbx, rbx
    jz .done
    mov rcx, [rbx + 8]
    mov eax, -1
    xor r8d, r8d
    test r14d, 1
    mov edx, eax
    cmovnz edx, r8d
    call [rip + @__imp_WaitForSingleObject]
    mov ecx, eax
    xor eax, eax
    test ecx, ecx
    jnz .done
    mov rcx, [rbx + 8]
    lea rdx, [rsp + 40]
    call [rip + @__imp_GetExitCodeProcess]
    // The end by __fol_win_signal, by a fault, or by an exit.
    mov eax, [rsp + 40]
    mov ecx, eax
    shr ecx, 24
    cmp ecx, 0x40
    je .signal
    cmp ecx, 0xc0
    je .fault
    and eax, 255
    shl eax, 8
    jmp .store
.fault:
    mov eax, 11
.signal:
    and eax, 127
.store:
    mov [r13], eax
    mov rcx, [rbx + 8]
    mov qword ptr [rbx], 0
    mov qword ptr [rbx + 8], 0
    call [rip + @__imp_CloseHandle]
    mov rax, r12
.done:
    add rsp, 56
    pop r14; pop r13; pop r12; pop rbx
    ret
}
