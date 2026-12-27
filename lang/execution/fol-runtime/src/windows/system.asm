.arch x86_64
.abi sysv64

// Answers the system calls of Linux with functions of Windows. On other systems
// the runtime runs `syscall`; here it calls this function with the registers in
// the same places. All but rax, rcx and r11 keep their values. Errors are the
// numbers of Linux, and calls without an answer return ENOSYS.
//
// Files are small numbers for the runtime. Table: a handle for each number, zero
// for one that is free; the first three are those of the console.

.section .bss, align=8
.export .sym __fol_win_files
    .zero 8192

.section .text, align=16

.export fn[naked] __fol_win_system_call() -> void {
    push rbp
    mov rbp, rsp
    push rbx
    push rdi
    push rsi
    push rdx
    push r8
    push r9
    push r10
    push r12
    push r13
    sub rsp, 168
    and rsp, -16
    movups [rsp + 64], xmm0
    movups [rsp + 80], xmm1
    movups [rsp + 96], xmm2
    movups [rsp + 112], xmm3
    movups [rsp + 128], xmm4
    movups [rsp + 144], xmm5
    cmp eax, 1
    je .write
    cmp eax, 20
    je .gather
    cmp eax, 9
    je .map
    cmp eax, 11
    je .unmap
    cmp eax, 13
    je .nothing
    cmp eax, 14
    je .nothing
    cmp eax, 24
    je .yield
    cmp eax, 25
    je .grow
    cmp eax, 34
    je .pause
    cmp eax, 39
    je .process
    cmp eax, 131
    je .nothing
    cmp eax, 186
    je .thread
    cmp eax, 202
    je .futex
    cmp eax, 231
    je .exit
    cmp eax, 234
    je .signal
    call @__fol_win_file_call
    jmp .leave
.nothing:
    xor eax, eax
    jmp .leave
.exhausted:
    mov rax, -12
    jmp .leave
.bad_file:
    mov rax, -9
    jmp .leave
.failed:
    mov rax, -5
    jmp .leave

// write(file, bytes, count)
.write:
    call @write_part
    jmp .leave

// writev(file, parts, count)
.gather:
    mov r12, rsi
    mov r13, rdx
    xor ebx, ebx
.part:
    test r13, r13
    jz .gathered
    mov rsi, [r12]
    mov rdx, [r12 + 8]
    test rdx, rdx
    jz .next_part
    mov rdi, [rbp - 16]
    call @write_part
    test rax, rax
    js .part_failed
    add rbx, rax
    cmp rax, [r12 + 8]
    jne .gathered
.next_part:
    add r12, 16
    dec r13
    jmp .part
.part_failed:
    test rbx, rbx
    jz .leave
.gathered:
    mov rax, rbx
    jmp .leave

// mmap(address, size, access, flags, file, offset)
.map:
    cmp r8d, -1
    jne .file
    mov r8d, 0x3000
    mov r9d, 4
    test edx, edx
    jnz .mapped
    mov r8d, 0x2000
    mov r9d, 1
.mapped:
    xor ecx, ecx
    mov rdx, rsi
    call [rip + @__imp_VirtualAlloc]
    test rax, rax
    jz .exhausted
    jmp .leave
.file:
    call @map_file
    jmp .leave
.unknown_map:
    mov rax, -38
    jmp .leave
// munmap(address, size)
.unmap:
    call @unmap
    xor eax, eax
    jmp .leave

// mremap(address, size, new size, may move): a copy in new memory.
.grow:
    mov r12, rsi
    mov r13, rdx
    cmp r12, r13
    cmova r12, r13
    xor ecx, ecx
    mov r8d, 0x3000
    mov r9d, 4
    call [rip + @__imp_VirtualAlloc]
    test rax, rax
    jz .exhausted
    mov rbx, rax
    mov rdi, rax
    mov rsi, [rbp - 16]
    mov rdx, r12
    call @__fol_rt_memcpy
    mov rdi, [rbp - 16]
    mov rsi, [rbp - 24]
    call @unmap
    mov rax, rbx
    jmp .leave

.yield:
    call [rip + @__imp_SwitchToThread]
    xor eax, eax
    jmp .leave
.pause:
    mov ecx, -1
    call [rip + @__imp_Sleep]
    mov rax, -4
    jmp .leave
.process:
    call [rip + @__imp_GetCurrentProcessId]
    jmp .leave
.thread:
    call [rip + @__imp_GetCurrentThreadId]
    jmp .leave

// futex(word, action, value, timeout)
.futex:
    and esi, 127
    jz .wait
    cmp esi, 1
    jne .unknown_map
    mov rcx, rdi
    cmp edx, 1
    ja .wake_all
    call [rip + @__imp_WakeByAddressSingle]
    xor eax, eax
    jmp .leave
.wake_all:
    call [rip + @__imp_WakeByAddressAll]
    xor eax, eax
    jmp .leave
.wait:
    mov r9d, -1
    test r10, r10
    jz .sleep
    // Milliseconds of the timeout, rounded up.
    imul r9, [r10], 1000
    mov rax, [r10 + 8]
    add rax, 999999
    xor edx, edx
    mov ecx, 1000000
    div rcx
    add r9, rax
.sleep:
    lea rdx, [rbp - 32]
    mov rcx, rdi
    mov r8d, 4
    call [rip + @__imp_WaitOnAddress]
    test eax, eax
    jnz .nothing
    mov rax, -110
    jmp .leave

// tgkill(process, thread, signal): ends the program as the signal would.
.signal:
    lea edi, [rdx + 128]
.exit:
    mov ecx, edi
    call [rip + @__imp_ExitProcess]
    ud2

.leave:
    movups xmm0, [rsp + 64]
    movups xmm1, [rsp + 80]
    movups xmm2, [rsp + 96]
    movups xmm3, [rsp + 112]
    movups xmm4, [rsp + 128]
    movups xmm5, [rsp + 144]
    lea rsp, [rbp - 72]
    pop r13
    pop r12
    pop r10
    pop r9
    pop r8
    pop rdx
    pop rsi
    pop rdi
    pop rbx
    pop rbp
    ret
}

// Writes bytes to a file: how many it took, or an error.
fn write_part(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx
    sub rsp, 48
    mov ebx, edx
    cmp edi, 1023
    ja .bad
    lea rax, [rip + @__fol_win_files]
    mov edi, edi
    mov rcx, [rax + rdi*8]
    test rcx, rcx
    jz .bad
    test cl, 2
    jnz .socket
    mov r8d, 0x40000000
    cmp rdx, r8
    cmovb r8, rdx
    mov rdx, rsi
    lea r9, [rsp + 40]
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0
    call [rip + @__imp_WriteFile]
    test eax, eax
    jz .failed
    mov eax, [rsp + 40]
    test eax, eax
    jnz .done
    test ebx, ebx
    jz .done
    // A full pipe that does not block.
    mov ecx, 1
    call [rip + @__imp_Sleep]
    mov rax, -11
    jmp .done
.socket:
    xor ecx, ecx
    xor r8d, r8d
    xor r9d, r9d
    call @__fol_win_send
    jmp .done
.failed:
    call [rip + @__imp_GetLastError]
    // ERROR_BROKEN_PIPE and ERROR_NO_DATA: nobody reads.
    mov rbx, -32
    cmp eax, 109
    je .result
    cmp eax, 232
    je .result
    mov rbx, -5
.result:
    mov rax, rbx
    jmp .done
.bad:
    mov rax, -9
.done:
    add rsp, 48
    pop rbx
    ret
}

// Memory that holds a part of a file, for the arguments of mmap.
fn map_file(address: ptr, size: u64, access: u64, flags: u64, file: i64, offset: u64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 56
    mov r12, rsi
    mov r13, r9
    // PAGE_READONLY and FILE_MAP_READ, PAGE_READWRITE and FILE_MAP_WRITE for a
    // shared part, or PAGE_WRITECOPY and FILE_MAP_COPY for one of its own.
    mov ebx, 2
    mov r14d, 4
    test edx, 2
    jz .open
    mov ebx, 4
    mov r14d, 6
    test r10d, 1
    jnz .open
    mov ebx, 8
    mov r14d, 1
.open:
    mov rdi, r8
    call @__fol_win_handle
    test rax, rax
    jz .bad
    mov rcx, rax
    xor edx, edx
    mov r8d, ebx
    xor r9d, r9d
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0
    call [rip + @__imp_CreateFileMappingW]
    test rax, rax
    jz .failed
    mov rbx, rax
    mov rcx, rax
    mov edx, r14d
    mov r8, r13
    shr r8, 32
    mov r9d, r13d
    mov [rsp + 32], r12
    call [rip + @__imp_MapViewOfFile]
    mov r12, rax
    test rax, rax
    jnz .close
    call @__fol_win_last_error
    mov r12, rax
.close:
    mov rcx, rbx
    call [rip + @__imp_CloseHandle]
    mov rax, r12
    jmp .done
.bad:
    mov rax, -9
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 56
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Gives memory back: a mapping as a whole with its addresses, and a part of one
// without them, which Windows cannot take back.
fn unmap(address: ptr, size: u64) -> void {
    push rbx; push r12
    sub rsp, 88
    mov rbx, rdi
    lea r12, [rsi + 4095]
    and r12, -4096
    mov rcx, rdi
    lea rdx, [rsp + 32]
    mov r8d, 48
    call [rip + @__imp_VirtualQuery]
    // MEM_MAPPED
    cmp dword ptr [rsp + 72], 0x40000
    je .view
    mov rcx, rbx
    mov rdx, r12
    mov r8d, 0x4000
    // The start of the mapping, and how far memory of one kind goes from here.
    cmp [rsp + 40], rbx
    jne .part
    cmp [rsp + 56], r12
    jne .part
    xor edx, edx
    mov r8d, 0x8000
.part:
    call [rip + @__imp_VirtualFree]
    jmp .done
.view:
    mov rcx, rbx
    call [rip + @__imp_UnmapViewOfFile]
.done:
    add rsp, 88
    pop r12; pop rbx
    ret
}
