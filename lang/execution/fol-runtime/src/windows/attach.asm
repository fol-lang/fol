.arch x86_64
.abi sysv64

// How a library for Windows starts, and what programs and libraries share.

.section .text, align=16

// Keeps the handles of input, output and errors as the first three files.
.export fn __fol_win_open_console() -> void {
    push rbx
    push r12
    sub rsp, 40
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
    add rsp, 40
    pop r12
    pop rbx
    ret
}

// Where Windows starts a library, with a reason in edx. Threads that end call
// into the library, so it stays loaded.
.export fn[naked] __fol_win_attach() -> i32 {
    cmp edx, 1
    jne .done
    sub rsp, 56
    // GET_MODULE_HANDLE_EX_FLAG_PIN and one that takes an address for the name.
    mov ecx, 5
    lea rdx, [rip + @__fol_win_attach]
    lea r8, [rsp + 40]
    call [rip + @__imp_GetModuleHandleExW]
    call @__fol_win_open_console
    add rsp, 56
.done:
    mov eax, 1
    ret
}

// Windows adds pages to a stack one by one, and frames may skip some, so this
// asks for all pages of the calling thread but the last 64 kilobytes. Changes
// only rax, r10 and r11.
.export fn[naked] __fol_win_ready_stack() -> void {
    // mov r10, gs:[0x30], the block that describes the thread.
    .byte 0x65, 0x4c, 0x8b, 0x14, 0x25, 0x30, 0, 0, 0
    mov r11, [r10 + 5240]
    add r11, 65536
    cmp [r10 + 16], r11
    jbe .done
    mov rax, rsp
    and rax, -4096
.next:
    cmp rax, r11
    jb .done
    movzx r10d, byte ptr [rax]
    sub rax, 4096
    jmp .next
.done:
    ret
}
