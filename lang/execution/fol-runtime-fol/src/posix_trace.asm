.arch x86_64
.abi sysv64

// Names of the active functions, found through the unwind tables and symbols of
// the files the process runs from.
//
// The trace record holds +0 the 17 registers of the unwind tables, +136 the
// current row, +288 the row at a function's entry, +440 eight remembered rows,
// +1656 code and +1664 data alignment factors, +1672 the row's address, +1680
// the address looked for, +1688 the count of remembered rows, +1696 the mapped
// file and +1704 its size, +1712 the address looked for within the file,
// +1720 the memory map and +1744 the text.
// A row holds +0 the base register, +8 its offset and +16 the offset of each
// saved register, or the least number.

.section .rodata, align=8
path_maps:
    .ascii "/proc/self/maps\0"
name_self:
    .ascii "fol_rt_backtrace"
name_unknown:
    .ascii "<unknown>"
suffix_translated:
    .ascii "__translated"

.section .text, align=16

// Section number index of the mapped file.
.export fn __fol_rt_elf_section(trace: ptr, index: u64) -> ptr {
    mov rax, [rdi + 1696]
    mov rcx, [rax + 40]
    add rcx, rax
    mov rax, rsi
    shl rax, 6
    add rax, rcx
    ret
}

// Reads hexadecimal digits: rax is the number and rdx the text after it.
fn read_hex(p: ptr) -> u64 {
    mov rdx, rdi
    xor eax, eax
.digit:
    movzx ecx, byte ptr [rdx]
    sub ecx, 48
    cmp ecx, 10
    jb .add
    sub ecx, 39
    cmp ecx, 10
    jb .done
    cmp ecx, 16
    jae .done
.add:
    shl rax, 4
    or rax, rcx
    inc rdx
    jmp .digit
.done:
    ret
}

// Maps the file that holds a code address: one, or zero when there is none.
fn map_file(trace: ptr, address: u64) -> u64 {
    push rbx; push rbp; push r12; push r13; push r14
    sub rsp, 144
    mov rbx, rdi
    mov r12, rsi
    mov rdi, [rbx + 1720]
.line:
    // "start-end mode offset device inode path"
    cmp byte ptr [rdi], 0
    je .missing
    call @read_hex
    mov r13, rax
    lea rdi, [rdx + 1]
    call @read_hex
    mov rbp, rax
    lea rdi, [rdx + 6]
    call @read_hex
    mov r14, rax
    mov rdi, rdx
.path:
    movzx eax, byte ptr [rdi]
    cmp eax, 10
    je .end
    cmp eax, 47
    je .end
    inc rdi
    jmp .path
.end:
    mov rdx, rdi
.newline:
    inc rdx
    cmp byte ptr [rdx - 1], 10
    jne .newline
    cmp r12, r13
    jb .next
    cmp r12, rbp
    jb .open
.next:
    mov rdi, rdx
    jmp .line
.open:
    // The address becomes a position in the file.
    sub r12, r13
    add r12, r14
    mov byte ptr [rdx - 1], 0
    mov rsi, rdi
    lea r13, [rdx - 1]
    mov edi, 2
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    mov byte ptr [r13], 10
    test rax, rax
    js .missing
    mov ebp, eax
    mov edi, eax
    mov rsi, rsp
    mov eax, 5
    syscall
    mov r13, [rsp + 48]
    xor edi, edi
    mov rsi, r13
    mov edx, 1
    mov r10d, 2
    mov r8d, ebp
    xor r9d, r9d
    mov eax, 9
    syscall
    mov r14, rax
    mov edi, ebp
    call @__fol_rt_close
    test r14, r14
    js .missing
    mov [rbx + 1696], r14
    mov [rbx + 1704], r13
    cmp r13, 64
    jb .unmap
    cmp dword ptr [r14], 0x464c457f
    jne .unmap
    // The loaded segment with this position gives its address.
    movzx ecx, word ptr [r14 + 56]
    mov rdx, [r14 + 32]
    add rdx, r14
.segment:
    test ecx, ecx
    jz .unmap
    cmp dword ptr [rdx], 1
    jne .other
    mov rax, r12
    sub rax, [rdx + 8]
    cmp rax, [rdx + 32]
    jb .loaded
.other:
    add rdx, 56
    dec ecx
    jmp .segment
.loaded:
    add rax, [rdx + 16]
    mov [rbx + 1712], rax
    mov eax, 1
    jmp .done
.unmap:
    mov rdi, rbx
    call @unmap_file
.missing:
    xor eax, eax
.done:
    add rsp, 144
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

fn unmap_file(trace: ptr) -> void {
    mov rsi, [rdi + 1704]
    mov rdi, [rdi + 1696]
    mov eax, 11
    syscall
    ret
}

// Finds the function around the address looked for in the file's symbols: its
// name, or null.
fn find_name(trace: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r10, [rbx + 1696]
    mov r11, [rbx + 1712]
    // The full table (2) comes before the one for linking (11).
    mov r12d, 2
.table:
    movzx r13d, word ptr [r10 + 60]
.section:
    test r13d, r13d
    jz .absent
    dec r13d
    mov rdi, rbx
    mov esi, r13d
    call @__fol_rt_elf_section
    cmp [rax + 4], r12d
    jne .section
    mov r8, [rax + 24]
    add r8, r10
    mov r9, [rax + 32]
    add r9, r8
    mov esi, [rax + 40]
    call @__fol_rt_elf_section
    mov rdx, [rax + 24]
    add rdx, r10
.symbol:
    cmp r8, r9
    jae .absent
    movzx eax, byte ptr [r8 + 4]
    and eax, 15
    cmp eax, 2
    jne .next
    cmp word ptr [r8 + 6], 0
    je .next
    mov rax, r11
    sub rax, [r8 + 8]
    cmp rax, [r8 + 16]
    jb .found
.next:
    add r8, 24
    jmp .symbol
.absent:
    xor eax, eax
    cmp r12d, 11
    je .done
    mov r12d, 11
    jmp .table
.found:
    mov eax, [r8]
    add rax, rdx
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Appends the line "number: name" with the number four columns wide.
fn append_frame(trace: ptr, number: u64, name: ptr, len: u64) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 40
    lea rbx, [rdi + 1744]
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov rsi, [rbx + 8]
    lea rsi, [rsi + r14 + 64]
    cmp rsi, [rbx + 16]
    jbe .fits
    add rsi, rsi
    mov rdi, rbx
    call @__fol_rt_buf_reserve
.fits:
    mov rdi, rsp
    mov rsi, r12
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov rdx, rax
    sub rdx, rsp
    mov rdi, [rbx]
    add rdi, [rbx + 8]
    mov ecx, 4
.pad:
    cmp rcx, rdx
    jbe .number
    mov byte ptr [rdi], 32
    inc rdi
    dec ecx
    jmp .pad
.number:
    lea r12, [rdi + rdx]
    mov rsi, rsp
    call @__fol_rt_memcpy
    mov word ptr [r12], 0x203a
    lea rdi, [r12 + 2]
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_memcpy
    lea rax, [r12 + r14 + 3]
    mov byte ptr [rax - 1], 10
    sub rax, [rbx]
    mov [rbx + 8], rax
    add rsp, 40
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores a line for each active function, the innermost first.
.export fn fol_rt_backtrace(out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 1776
    mov [rsp + 24], rbx
    mov [rsp + 48], rbp
    mov [rsp + 96], r12
    mov [rsp + 104], r13
    mov [rsp + 112], r14
    mov [rsp + 120], r15
    mov rbx, rsp
    mov r12, rdi
    mov rax, [rsp + 1816]
    mov [rsp + 128], rax
    lea rax, [rsp + 1824]
    mov [rsp + 56], rax
    lea rdi, [rbx + 1720]
    mov esi, 48
    call @__fol_rt_zero
    mov edi, 2
    lea rsi, [rip + @path_maps]
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    test rax, rax
    js .mapped
    mov r13d, eax
.read:
    mov edi, r13d
    lea rsi, [rbx + 1720]
    call @__fol_rt_buf_read
    test rax, rax
    jg .read
    mov edi, r13d
    call @__fol_rt_close
.mapped:
    lea rdi, [rbx + 1720]
    mov rsi, [rbx + 1728]
    inc rsi
    call @__fol_rt_buf_reserve
    mov rax, [rbx + 1720]
    add rax, [rbx + 1728]
    mov byte ptr [rax], 0
    mov rdi, rbx
    xor esi, esi
    lea rdx, [rip + @name_self]
    mov ecx, 16
    call @append_frame
    mov r13d, 1
.frame:
    // A return address may already belong to the next function.
    mov rdi, rbx
    mov rsi, [rbx + 128]
    dec rsi
    call @map_file
    test eax, eax
    jz .unknown
    mov rdi, rbx
    call @find_name
    lea rdx, [rip + @name_unknown]
    mov ecx, 9
    test rax, rax
    jz .append
    mov r14, rax
    mov rdi, rax
    call @__fol_rt_zlen
    lea rcx, [rax - 12]
    mov rdx, r14
    cmp rax, 12
    cmovb rcx, rax
    jbe .append
    // A function that C also calls has a name of its own for translated code.
    mov r15, rcx
    lea rdi, [r14 + rcx]
    lea rsi, [rip + @suffix_translated]
    mov edx, 12
    call @__fol_rt_memeq
    lea rcx, [r15 + 12]
    test eax, eax
    cmovnz rcx, r15
    mov rdx, r14
.append:
    mov rdi, rbx
    mov rsi, r13
    call @append_frame
    mov rdi, rbx
    call @__fol_rt_step_out
    mov r14d, eax
    mov rdi, rbx
    call @unmap_file
    test r14d, r14d
    jz .store
    inc r13d
    cmp r13d, 1000
    jb .frame
    jmp .store
.unknown:
    mov rdi, rbx
    mov rsi, r13
    lea rdx, [rip + @name_unknown]
    mov ecx, 9
    call @append_frame
.store:
    mov rdi, r12
    mov rsi, [rbx + 1744]
    mov rdx, [rbx + 1752]
    call @__fol_rt_out_text
    lea rdi, [rbx + 1720]
    call @__fol_rt_buf_free
    lea rdi, [rbx + 1744]
    call @__fol_rt_buf_free
    add rsp, 1776
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}
