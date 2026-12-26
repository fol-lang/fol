.arch x86_64
.abi sysv64

// Steps from a function to its caller by the unwind tables of the file that holds
// it. posix_trace describes the trace record.

.section .rodata, align=8
name_frames:
    .ascii ".eh_frame\0"

.section .text, align=16

// Unsigned number of seven bits per byte: rax is its value and rdx the next
// byte.
fn uleb(p: ptr) -> u64 {
    xor eax, eax
    xor ecx, ecx
.next:
    movzx edx, byte ptr [rdi]
    inc rdi
    mov r8, rdx
    and edx, 127
    shl rdx, cl
    or rax, rdx
    add ecx, 7
    test r8b, 128
    jnz .next
    mov rdx, rdi
    ret
}

// The same for a signed number.
fn sleb(p: ptr) -> i64 {
    sub rsp, 8
    call @uleb
    test r8b, 64
    jz .done
    cmp ecx, 64
    jae .done
    mov r8, -1
    shl r8, cl
    or rax, r8
.done:
    add rsp, 8
    ret
}

// Copies a row of 152 bytes.
fn copy_row(to: ptr, from: ptr) -> void {
    mov ecx, 19
.word:
    mov rax, [rsi + rcx*8 - 8]
    mov [rdi + rcx*8 - 8], rax
    dec ecx
    jnz .word
    ret
}

// Applies unwind instructions to the trace's row until they pass the address
// looked for: one, or zero for an unsupported instruction.
fn run_rows(p: ptr, end: ptr, trace: ptr) -> u64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rdi
    mov r13, rsi
    mov rbx, rdx
.next:
    cmp r12, r13
    jae .complete
    movzx r14d, byte ptr [r12]
    inc r12
    mov eax, r14d
    and r14d, 63
    shr eax, 6
    cmp eax, 1
    je .advance
    cmp eax, 2
    je .offset
    cmp eax, 3
    je .restore
    cmp r14d, 0
    je .next
    cmp r14d, 2
    je .advance_1
    cmp r14d, 3
    je .advance_2
    cmp r14d, 4
    je .advance_4
    cmp r14d, 10
    je .remember
    cmp r14d, 11
    je .recall
    // The rest take a first number.
    mov r15d, r14d
    mov rdi, r12
    call @uleb
    mov r12, rdx
    mov r14, rax
    cmp r15d, 46
    je .next
    cmp r15d, 14
    je .base_offset
    cmp r15d, 19
    je .unsupported
    cmp r14, 17
    jae .unsupported
    cmp r15d, 5
    je .offset
    cmp r15d, 6
    je .restore
    cmp r15d, 7
    je .forget
    cmp r15d, 8
    je .forget
    cmp r15d, 12
    je .base
    cmp r15d, 13
    je .base_register
    cmp r15d, 17
    je .signed_offset
    cmp r15d, 18
    je .signed_base
    jmp .unsupported
.advance_1:
    movzx r14d, byte ptr [r12]
    inc r12
    jmp .advance
.advance_2:
    movzx r14d, word ptr [r12]
    add r12, 2
    jmp .advance
.advance_4:
    mov r14d, [r12]
    add r12, 4
.advance:
    imul r14, [rbx + 1656]
    add r14, [rbx + 1672]
    cmp r14, [rbx + 1680]
    ja .complete
    mov [rbx + 1672], r14
    jmp .next
.offset:
    mov rdi, r12
    call @uleb
    jmp .store_offset
.signed_offset:
    mov rdi, r12
    call @sleb
.store_offset:
    mov r12, rdx
    imul rax, [rbx + 1664]
    cmp r14, 17
    jae .next
    mov [rbx + r14*8 + 152], rax
    jmp .next
.restore:
    cmp r14, 17
    jae .next
    mov rax, [rbx + r14*8 + 304]
    mov [rbx + r14*8 + 152], rax
    jmp .next
.forget:
    mov rax, 0x8000000000000000
    mov [rbx + r14*8 + 152], rax
    jmp .next
.base:
    mov [rbx + 136], r14
    mov rdi, r12
    call @uleb
    mov r12, rdx
    mov [rbx + 144], rax
    jmp .next
.signed_base:
    mov [rbx + 136], r14
    mov rdi, r12
    call @sleb
    mov r12, rdx
    imul rax, [rbx + 1664]
    mov [rbx + 144], rax
    jmp .next
.base_register:
    mov [rbx + 136], r14
    jmp .next
.base_offset:
    mov [rbx + 144], r14
    jmp .next
.remember:
    mov rax, [rbx + 1688]
    cmp rax, 8
    jae .unsupported
    inc qword ptr [rbx + 1688]
    imul rdi, rax, 152
    lea rdi, [rbx + rdi + 440]
    lea rsi, [rbx + 136]
    call @copy_row
    jmp .next
.recall:
    mov rax, [rbx + 1688]
    test rax, rax
    jz .unsupported
    dec rax
    mov [rbx + 1688], rax
    imul rsi, rax, 152
    lea rsi, [rbx + rsi + 440]
    lea rdi, [rbx + 136]
    call @copy_row
    jmp .next
.unsupported:
    xor eax, eax
    jmp .done
.complete:
    mov eax, 1
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Number at p in one of the pointer formats: rax is its value and rdx the next
// byte, or null for an unsupported format.
fn read_pointer(p: ptr, format: u32) -> i64 {
    and esi, 15
    lea rdx, [rdi + 4]
    cmp esi, 11
    je .signed
    cmp esi, 3
    je .unsigned
    lea rdx, [rdi + 8]
    cmp esi, 0
    je .wide
    cmp esi, 4
    je .wide
    cmp esi, 12
    je .wide
    xor eax, eax
    xor edx, edx
    ret
.signed:
    movsxd rax, dword ptr [rdi]
    ret
.unsigned:
    mov eax, [rdi]
    ret
.wide:
    mov rax, [rdi]
    ret
}

// Reads a common entry of an unwind section: sets the alignment factors, and
// returns its instructions, with the pointer format in rdx, or null.
fn read_common(entry: ptr, trace: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rsi
    lea r12, [rdi + 9]
    mov r15d, [rdi]
    mov r14d, 0
    // The letters of the augmentation text
    mov rdi, r12
    call @__fol_rt_zlen
    lea rdi, [r12 + rax + 1]
    call @uleb
    mov [rbx + 1656], rax
    mov rdi, rdx
    call @sleb
    mov [rbx + 1664], rax
    mov rdi, rdx
    call @uleb
    mov r13, rdx
    cmp byte ptr [r12], 0
    je .done
    cmp byte ptr [r12], 122
    jne .unsupported
    mov rdi, r13
    call @uleb
    mov r13, rdx
    lea r15, [rdx + rax]
.letter:
    inc r12
    movzx eax, byte ptr [r12]
    test eax, eax
    jz .skip
    cmp eax, 83
    je .letter
    cmp eax, 76
    je .language
    cmp eax, 82
    je .format
    cmp eax, 80
    jne .skip
    movzx esi, byte ptr [r13]
    lea rdi, [r13 + 1]
    call @read_pointer
    mov r13, rdx
    test rdx, rdx
    jnz .letter
.unsupported:
    xor r13d, r13d
    jmp .done
.format:
    movzx r14d, byte ptr [r13]
.language:
    inc r13
    jmp .letter
.skip:
    mov r13, r15
.done:
    mov rax, r13
    mov rdx, r14
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Finds the row for the address looked for in the file's unwind section: one,
// or zero when there is none.
fn find_row(trace: ptr) -> u64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, rdi
    mov r12, [rbx + 1696]
    movzx r13d, word ptr [r12 + 60]
    movzx esi, word ptr [r12 + 62]
    call @__fol_rt_elf_section
    mov r14, [rax + 24]
    add r14, r12
.section:
    test r13d, r13d
    jz .missing
    dec r13d
    mov rdi, rbx
    mov esi, r13d
    call @__fol_rt_elf_section
    mov r15, rax
    mov edi, [r15]
    add rdi, r14
    lea rsi, [rip + @name_frames]
    mov edx, 10
    call @__fol_rt_memeq
    test eax, eax
    jz .section
    // [rsp] turns places in the mapping into the file's addresses.
    mov r12, [r15 + 24]
    add r12, [rbx + 1696]
    mov rax, [r15 + 16]
    sub rax, r12
    mov [rsp], rax
    mov r13, [r15 + 32]
    add r13, r12
.entry:
    lea rax, [r12 + 8]
    cmp rax, r13
    ja .missing
    mov eax, [r12]
    lea r14, [r12 + rax + 4]
    test eax, eax
    jz .missing
    cmp eax, -1
    je .missing
    mov eax, [r12 + 4]
    test eax, eax
    jz .next
    lea r15, [r12 + 4]
    sub r15, rax
    mov rdi, r15
    mov rsi, rbx
    call @read_common
    test rax, rax
    jz .next
    mov [rsp + 8], rax
    mov [rsp + 16], rdx
    mov rbp, rdx
    lea rdi, [r12 + 8]
    mov rsi, rdx
    call @read_pointer
    test rdx, rdx
    jz .next
    // 0x10 marks a value relative to its own place.
    and ebp, 0x70
    jz .start
    cmp ebp, 0x10
    jne .next
    add rax, [rsp]
    lea rax, [rax + r12 + 8]
.start:
    mov rbp, rax
    mov rdi, rdx
    mov rsi, [rsp + 16]
    call @read_pointer
    mov rcx, [rbx + 1712]
    sub rcx, rbp
    cmp rcx, rax
    jb .found
.next:
    mov r12, r14
    jmp .entry
.found:
    mov [rbx + 1672], rbp
    mov rax, [rbx + 1712]
    mov [rbx + 1680], rax
    mov qword ptr [rbx + 1688], 0
    // Skip the augmentation data, which entries have when their common one does.
    mov r12, rdx
    cmp byte ptr [r15 + 9], 0
    je .rows
    mov rdi, rdx
    call @uleb
    lea r12, [rdx + rax]
.rows:
    mov ecx, 17
    mov rax, 0x8000000000000000
.clear:
    mov [rbx + rcx*8 + 144], rax
    dec ecx
    jnz .clear
    mov rdi, [rsp + 8]
    mov eax, [r15]
    lea rsi, [r15 + rax + 4]
    mov rdx, rbx
    call @run_rows
    test eax, eax
    jz .missing
    lea rdi, [rbx + 288]
    lea rsi, [rbx + 136]
    call @copy_row
    mov rdi, r12
    mov rsi, r14
    mov rdx, rbx
    call @run_rows
    jmp .done
.missing:
    xor eax, eax
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Fills a trace with the registers that a signal interrupted, as if the code had
// been called from there: one, since its callers can be found.
.export fn __fol_rt_signal_trace(context: ptr, trace: ptr) -> u64 {
    // The context has r8 to r15, rdi, rsi, rbp, rbx, rdx, rax, rcx, rsp and rip.
    mov ecx, 8
.numbered:
    mov rax, [rdi + rcx*8 + 32]
    mov [rsi + rcx*8 + 56], rax
    dec ecx
    jnz .numbered
    mov rax, [rdi + 104]
    mov [rsi + 40], rax
    mov rax, [rdi + 112]
    mov [rsi + 32], rax
    mov rax, [rdi + 120]
    mov [rsi + 48], rax
    mov rax, [rdi + 128]
    mov [rsi + 24], rax
    mov rax, [rdi + 136]
    mov [rsi + 8], rax
    mov rax, [rdi + 144]
    mov [rsi], rax
    mov rax, [rdi + 152]
    mov [rsi + 16], rax
    mov rax, [rdi + 160]
    mov [rsi + 56], rax
    mov rax, [rdi + 168]
    inc rax
    mov [rsi + 128], rax
    mov eax, 1
    ret
}

// Moves the registers of a trace to the calling frame: one, or zero at the
// outermost frame.
.export fn __fol_rt_step_out(trace: ptr) -> u64 {
    push rdi
    call @find_row
    pop rdi
    test eax, eax
    jz .done
    mov r8, 0x8000000000000000
    mov rax, [rdi + 136]
    mov rsi, [rdi + rax*8]
    add rsi, [rdi + 144]
    mov ecx, 17
.register:
    mov rdx, [rdi + rcx*8 + 144]
    cmp rdx, r8
    je .next
    mov rdx, [rsi + rdx]
    mov [rdi + rcx*8 - 8], rdx
.next:
    dec ecx
    jnz .register
    mov [rdi + 56], rsi
    xor eax, eax
    cmp [rdi + 280], r8
    je .done
    cmp qword ptr [rdi + 128], 0
    setne al
.done:
    ret
}
