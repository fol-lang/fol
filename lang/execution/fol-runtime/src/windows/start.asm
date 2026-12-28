.arch x86_64
.abi sysv64

// Where Windows starts a program. It gives the command line as one text, which
// is taken apart by the rules of the C runtime for quotes and backslashes.

.section .bss, align=8
line:
    .zero 8

.section .text, align=16

.export fn[naked] _start() -> void {
    push rbp
    mov rbp, rsp
    and rsp, -16
    sub rsp, 80
    mov ecx, 65001
    call [rip + @__imp_SetConsoleOutputCP]
    lea rbx, [rip + @__fol_win_files]
    // STD_INPUT_HANDLE is -10, and output and errors follow downwards.
    mov r12d, -10
.console:
    mov ecx, r12d
    call [rip + @__imp_GetStdHandle]
    cmp rax, -1
    jne .known
    xor eax, eax
.known:
    mov [rbx], rax
    add rbx, 8
    dec r12d
    cmp r12d, -12
    jge .console

    // The command line in UTF-8, with room for a pointer to each argument.
    call [rip + @__imp_GetCommandLineW]
    mov r12, rax
    xor r13d, r13d
    call @convert
    movsxd r13, eax
    lea r8, [r13*8 + 24]
    add r8, r13
    call [rip + @__imp_GetProcessHeap]
    mov rcx, rax
    mov edx, 8
    lea r8, [r13*8 + 24]
    add r8, r13
    call [rip + @__imp_HeapAlloc]
    test rax, rax
    jz .out
    mov r14, rax
    lea r15, [rax + r13*8 + 16]
    mov [rip + @line], r15
    call @convert

    mov rdi, r15
    mov rsi, r14
    call @split
    mov edi, eax
    mov rsi, r14
    call @main
    mov edi, eax
    call @exit
.out:
    mov edi, 127
    call @exit
    ud2
}

// WideCharToMultiByte(CP_UTF8, 0, r12, -1, line, r13, 0, 0)
fn[naked] convert() -> i32 {
    sub rsp, 72
    mov ecx, 65001
    xor edx, edx
    mov r8, r12
    mov r9d, -1
    mov rax, [rip + @line]
    mov [rsp + 32], rax
    mov [rsp + 40], r13
    mov qword ptr [rsp + 48], 0
    mov qword ptr [rsp + 56], 0
    call [rip + @__imp_WideCharToMultiByte]
    add rsp, 72
    ret
}

// Splits a text in place and returns how many arguments it put into the list.
fn split(text: ptr, list: ptr) -> i32 {
    push rbx
    xor eax, eax
    // rcx reads, rdx writes, and r8 tells whether a quote is open.
    mov rcx, rdi
.skip:
    movzx r9d, byte ptr [rcx]
    cmp r9b, 32
    je .space
    cmp r9b, 9
    jne .argument
.space:
    inc rcx
    jmp .skip
.argument:
    test r9b, r9b
    jz .done
    mov [rsi + rax*8], rcx
    inc eax
    mov rdx, rcx
    xor r8d, r8d
.next:
    movzx r9d, byte ptr [rcx]
    test r9b, r9b
    jz .last
    cmp r9b, 92
    je .slashes
    cmp r9b, 34
    je .quote
    test r8d, r8d
    jnz .plain
    cmp r9b, 32
    je .end
    cmp r9b, 9
    je .end
.plain:
    mov [rdx], r9b
    inc rcx
    inc rdx
    jmp .next
.quote:
    xor r8d, 1
    inc rcx
    jmp .next
.slashes:
    // Backslashes before a quote come in pairs, and an odd one keeps the quote.
    xor r10d, r10d
.count:
    inc r10
    inc rcx
    cmp byte ptr [rcx], 92
    je .count
    mov r11, r10
    cmp byte ptr [rcx], 34
    jne .write
    shr r11, 1
.write:
    test r11, r11
    jz .written
    mov byte ptr [rdx], 92
    inc rdx
    dec r11
    jmp .write
.written:
    cmp byte ptr [rcx], 34
    jne .next
    test r10b, 1
    jz .next
    mov byte ptr [rdx], 34
    inc rdx
    inc rcx
    jmp .next
.end:
    inc rcx
    mov byte ptr [rdx], 0
    jmp .skip
.last:
    mov byte ptr [rdx], 0
.done:
    mov qword ptr [rsi + rax*8], 0
    pop rbx
    ret
}
