.arch x86_64
.abi sysv64

// Source places of a program's calls, and the line that tells where a fault
// happened.
//
// Table: +0 count of entries, +4 offset of the file names, +8 entries by
// ascending return address. An entry is two or three numbers in groups of seven
// bits, the lowest first, with bit 7 set in all bytes but the last:
//   1. how far its address lies after the one before, from the start of the code
//   2. bit 0: the entry stands for its own call alone, and otherwise also for
//      the calls after the entry before it; bit 1: a third number follows; the
//      rest: zero for an unknown place, or one more than the zigzag form of the
//      distance from the last known line
//   3. the number of the file, if it is another one than before
// The names start with an offset for each file and lie as NUL-terminated texts
// at those offsets from the start of the table. In registers, bits 20 to 30 of
// a place number the file and bits 0 to 19 the line.

.section .rodata, align=8
path_self:
    .ascii "/proc/self/exe\0"
text_at:
    .ascii "  at \0"

.section .bss, align=8
places_table:
    .zero 8
places_code:
    .zero 8
places_image:
    .zero 8

.section .text, align=16

// Records the table of the program, the start of its code and its first header.
.export fn fol_rt_set_places(table: ptr, code: ptr, image: ptr) -> void {
    mov [rip + @places_table], $table
    mov [rip + @places_code], $code
    mov [rip + @places_image], $image
    ret
}

// Whether this is a program with a table and not a library in another one.
.export fn __fol_rt_is_program() -> u64 {
    xor eax, eax
    cmp qword ptr [rip + @places_table], 0
    setne al
    ret
}

// Reads the number at rsi and moves rsi behind it. Changes only rax and rcx.
fn read_number() -> u64 {
    push rbx
    xor eax, eax
    xor ecx, ecx
.group:
    movzx ebx, byte ptr [rsi]
    and ebx, 127
    shl ebx, cl
    or eax, ebx
    add ecx, 7
    inc rsi
    test byte ptr [rsi - 1], 128
    jnz .group
    pop rbx
    ret
}

// The place of the call that returns to an address, or zero.
fn find_place(address: u64) -> u64 {
    sub rsp, 8
    mov rdx, [rip + @places_table]
    test rdx, rdx
    jz .none
    sub rdi, [rip + @places_code]
    mov rcx, rdi
    shr rcx, 32
    jnz .none
    // r8 counts the entries left; r9, r10 and r11 are the address, line and file.
    mov r8d, [rdx]
    lea rsi, [rdx + 8]
    xor r9d, r9d
    xor r10d, r10d
    xor r11d, r11d
.entry:
    test r8d, r8d
    jz .none
    dec r8d
    call @read_number
    add r9d, eax
    call @read_number
    mov edx, eax
    test edx, 2
    jz .same_file
    call @read_number
    mov r11d, eax
.same_file:
    xor eax, eax
    mov ecx, edx
    shr ecx, 2
    jz .placed
    dec ecx
    mov eax, ecx
    and eax, 1
    neg eax
    shr ecx, 1
    xor ecx, eax
    add r10d, ecx
    mov eax, r11d
    shl eax, 20
    or eax, r10d
.placed:
    cmp r9d, edi
    jb .entry
    je .done
    test edx, 1
    jz .done
.none:
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Writes the place of the call that returns to an address: one, or zero when it
// is unknown.
.export fn __fol_rt_write_place(address: u64) -> u64 {
    push rbx; push r12
    sub rsp, 1096
    call @find_place
    test eax, 0xfffff
    jz .done
    mov ebx, eax
    mov rdi, rsp
    lea rsi, [rip + @text_at]
    call @__fol_rt_fmt_str
    mov rdx, [rip + @places_table]
    mov ecx, [rdx + 4]
    add rcx, rdx
    mov esi, ebx
    shr esi, 20
    mov esi, [rcx + rsi*4]
    add rsi, rdx
    lea r12, [rsp + 1024]
.name:
    mov cl, byte ptr [rsi]
    test cl, cl
    jz .line
    cmp rax, r12
    jae .line
    mov byte ptr [rax], cl
    inc rsi
    inc rax
    jmp .name
.line:
    mov byte ptr [rax], 58
    lea rdi, [rax + 1]
    mov esi, ebx
    and esi, 0xfffff
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov word ptr [rax], 10
    mov rdi, rsp
    call @__fol_rt_write_z
    mov eax, 1
.done:
    add rsp, 1096
    pop r12; pop rbx
    ret
}

// Writes the first known place among the callers of a trace, whose return
// address is one of the program's own code.
.export fn __fol_rt_trace_place(trace: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, $trace
    lea rsi, [rip + @path_self]
    call @__fol_rt_map_image
    test eax, eax
    jz .done
    // The file has to be the one this code runs from.
    mov r12, [rip + @places_image]
    mov rdi, r12
    mov rsi, [rbx + 1696]
    mov edx, 64
    call @__fol_rt_memeq
    test eax, eax
    jz .unmap
    // r12 becomes the distance between addresses and those in the file.
    movzx ecx, word ptr [r12 + 56]
    mov rdx, [r12 + 32]
    add rdx, r12
.segment:
    test ecx, ecx
    jz .unmap
    cmp dword ptr [rdx], 1
    jne .other
    cmp qword ptr [rdx + 8], 0
    je .first
.other:
    add rdx, 56
    dec ecx
    jmp .segment
.first:
    sub r12, [rdx + 16]
    mov r13d, 256
.frame:
    mov rax, [rbx + 128]
    dec rax
    sub rax, r12
    mov [rbx + 1712], rax
    mov rdi, rbx
    call @__fol_rt_step_out
    test eax, eax
    jz .unmap
    mov rdi, [rbx + 128]
    call @__fol_rt_write_place
    test eax, eax
    jnz .unmap
    dec r13d
    jnz .frame
.unmap:
    mov rdi, rbx
    call @__fol_rt_unmap_image
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Writes the place in the program that led to this call, if it is known.
.export fn __fol_rt_report_place() -> void {
    push rbx
    sub rsp, 1776
    cmp qword ptr [rip + @places_table], 0
    je .done
    mov [rsp + 24], rbx
    mov [rsp + 48], rbp
    mov [rsp + 96], r12
    mov [rsp + 104], r13
    mov [rsp + 112], r14
    mov [rsp + 120], r15
    mov rax, [rsp + 1784]
    mov [rsp + 128], rax
    lea rax, [rsp + 1792]
    mov [rsp + 56], rax
    mov rdi, rsp
    call @__fol_rt_trace_place
.done:
    add rsp, 1776
    pop rbx
    ret
}
