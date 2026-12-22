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

// Section number index of the mapped file.
fn section(trace: ptr, index: u64) -> ptr {
    mov rax, [rdi + 1696]
    mov rcx, [rax + 40]
    add rcx, rax
    mov rax, rsi
    shl rax, 6
    add rax, rcx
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
    call @section
    mov r14, [rax + 24]
    add r14, r12
.section:
    test r13d, r13d
    jz .missing
    dec r13d
    mov rdi, rbx
    mov esi, r13d
    call @section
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

// Moves the registers to the calling frame by the current row: one, or zero at
// the outermost frame.
fn step_out(trace: ptr) -> u64 {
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
    call @section
    cmp [rax + 4], r12d
    jne .section
    mov r8, [rax + 24]
    add r8, r10
    mov r9, [rax + 32]
    add r9, r8
    mov esi, [rax + 40]
    call @section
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
    mov rcx, rax
    mov rdx, r14
.append:
    mov rdi, rbx
    mov rsi, r13
    call @append_frame
    mov rdi, rbx
    call @find_row
    mov r14d, eax
    mov rdi, rbx
    call @unmap_file
    test r14d, r14d
    jz .store
    mov rdi, rbx
    call @step_out
    test eax, eax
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
