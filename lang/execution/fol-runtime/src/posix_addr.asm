.arch x86_64
.abi sysv64

// Reading and writing network addresses as text. A kernel address takes 28
// bytes: +0 family, +2 port, then +4 the IPv4 address, or +8 the IPv6 address
// and +24 its scope.

.section .text, align=16

// Reads digits of a base from p to end: rax is the number and rdx the text
// after it, or null when there are none, more than most, or the number
// exceeds limit. Clobbers rcx, r8 and r9.
fn parse_number(p: ptr, end: ptr, base: u64, most: u64, limit: u64) -> u64 {
    mov r9, rdi
    xor eax, eax
    push rbx
    add rcx, rdi
.digit:
    cmp rdi, rsi
    jae .end
    movzx ebx, byte ptr [rdi]
    sub ebx, 48
    cmp ebx, 9
    jbe .value
    or ebx, 32
    sub ebx, 39
    cmp ebx, 10
    jb .end
.value:
    cmp rbx, rdx
    jae .end
    cmp rdi, rcx
    jae .invalid
    imul rax, rdx
    add rax, rbx
    cmp rax, r8
    ja .invalid
    inc rdi
    jmp .digit
.end:
    mov rdx, rdi
    cmp rdi, r9
    jne .done
.invalid:
    xor edx, edx
.done:
    pop rbx
    ret
}

// Reads four decimal octets without leading zeros: rax is the address in
// network order and rdx the text after it, or null.
fn parse_v4(p: ptr, end: ptr) -> u64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    xor r13d, r13d
    xor r14d, r14d
.octet:
    test r14d, r14d
    jz .number
    cmp rbx, r12
    jae .invalid
    cmp byte ptr [rbx], 46
    jne .invalid
    inc rbx
.number:
    mov rdi, rbx
    mov rsi, r12
    mov edx, 10
    mov ecx, 3
    mov r8d, 255
    call @parse_number
    test rdx, rdx
    jz .invalid
    lea rcx, [rbx + 1]
    cmp rdx, rcx
    je .accept
    cmp byte ptr [rbx], 48
    je .invalid
.accept:
    mov rbx, rdx
    lea ecx, [r14*8]
    shl eax, cl
    or r13d, eax
    inc r14d
    cmp r14d, 4
    jb .octet
    mov rax, r13
    mov rdx, rbx
    jmp .done
.invalid:
    xor eax, eax
    xor edx, edx
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Reads up to limit colon-separated groups into out in network order: rax is
// their count, rdx the text after them, and rcx one when an IPv4 address
// ended them.
fn parse_groups(p: ptr, end: ptr, out: ptr, limit: u64) -> u64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    xor r15d, r15d
.group:
    xor ecx, ecx
    cmp r15, r14
    jae .done
    mov [rsp], rbx
    test r15, r15
    jz .read
    cmp rbx, r12
    jae .done
    cmp byte ptr [rbx], 58
    jne .done
    inc qword ptr [rsp]
.read:
    lea rax, [r15 + 1]
    cmp rax, r14
    jae .hex
    mov rdi, [rsp]
    mov rsi, r12
    call @parse_v4
    test rdx, rdx
    jz .hex
    mov [r13 + r15*2], eax
    add r15, 2
    mov rbx, rdx
    mov ecx, 1
    jmp .done
.hex:
    mov rdi, [rsp]
    mov rsi, r12
    mov edx, 16
    mov ecx, 4
    mov r8d, 65535
    call @parse_number
    xor ecx, ecx
    test rdx, rdx
    jz .done
    mov rbx, rdx
    rol ax, 8
    mov word ptr [r13 + r15*2], ax
    inc r15
    jmp .group
.done:
    mov rax, r15
    mov rdx, rbx
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Reads an IPv6 address into the 16 bytes at out; returns the text after it,
// or null.
fn parse_v6(p: ptr, end: ptr, out: ptr) -> ptr {
    push rbx; push r12; push r13
    sub rsp, 16
    mov rbx, rsi
    mov r12, rdx
    xor eax, eax
    mov [r12], rax
    mov [r12 + 8], rax
    mov ecx, 8
    call @parse_groups
    mov r13, rax
    mov rax, rdx
    cmp r13, 8
    je .done
    test ecx, ecx
    jnz .invalid
    // "::" stands for one or more zero groups before a tail.
    lea rcx, [rdx + 2]
    cmp rcx, rbx
    ja .invalid
    cmp word ptr [rdx], 0x3a3a
    jne .invalid
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov rdi, rcx
    mov rsi, rbx
    mov rdx, rsp
    mov ecx, 7
    sub rcx, r13
    call @parse_groups
    mov rbx, rdx
    mov rcx, rax
    add r12, 16
    sub r12, rax
    sub r12, rax
    mov rdi, r12
    mov rsi, rsp
    lea rdx, [rcx + rcx]
    call @__fol_rt_memcpy
    mov rax, rbx
    jmp .done
.invalid:
    xor eax, eax
.done:
    add rsp, 16
    pop r13; pop r12; pop rbx
    ret
}

// Reads a bare IPv4 or IPv6 address (no port) into out (28B): returns 16 (v4),
// 28 (v6), or 0 on invalid input.
.export fn __fol_rt_parse_ip(p: ptr, end: ptr, out: ptr) -> u64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rdi, rdx
    mov esi, 28
    call @__fol_rt_zero
    mov rdi, rbx
    mov rsi, r12
    call @parse_v4
    test rdx, rdx
    jz .try_v6
    cmp rdx, r12
    jne .try_v6
    mov [r13 + 4], eax
    mov word ptr [r13], 2
    mov eax, 16
    jmp .done
.try_v6:
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [r13 + 8]
    call @parse_v6
    test rax, rax
    jz .invalid
    cmp rax, r12
    jne .invalid
    mov word ptr [r13], 10
    mov eax, 28
    jmp .done
.invalid:
    xor eax, eax
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Reads "address:port" or "[address%scope]:port" into the 28 bytes at out: the
// size of the kernel address, or zero for any other text.
.export fn __fol_rt_numeric_address(p: ptr, end: ptr, out: ptr) -> u64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rdi, rdx
    mov esi, 28
    call @__fol_rt_zero
    mov rdi, rbx
    mov rsi, r12
    call @parse_v4
    test rdx, rdx
    jz .bracket
    mov [r13 + 4], eax
    mov word ptr [r13], 2
    mov r14d, 16
    jmp .port
.bracket:
    cmp rbx, r12
    jae .invalid
    cmp byte ptr [rbx], 91
    jne .invalid
    lea rdi, [rbx + 1]
    mov rsi, r12
    lea rdx, [r13 + 8]
    call @parse_v6
    mov rdx, rax
    test rax, rax
    jz .invalid
    mov word ptr [r13], 10
    mov r14d, 28
    cmp rdx, r12
    jae .invalid
    cmp byte ptr [rdx], 37
    jne .close
    lea rdi, [rdx + 1]
    mov rsi, r12
    mov edx, 10
    mov rcx, 0x1000000
    mov r8d, 0xffffffff
    call @parse_number
    test rdx, rdx
    jz .invalid
    mov [r13 + 24], eax
    cmp rdx, r12
    jae .invalid
.close:
    cmp byte ptr [rdx], 93
    jne .invalid
    inc rdx
.port:
    cmp rdx, r12
    jae .invalid
    cmp byte ptr [rdx], 58
    jne .invalid
    lea rdi, [rdx + 1]
    mov rsi, r12
    call @__fol_rt_parse_port
    test rdx, rdx
    jz .invalid
    mov word ptr [r13 + 2], ax
    mov rax, r14
    jmp .done
.invalid:
    xor eax, eax
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Reads a whole text as a port: rax is the port in network order, and rdx is
// null for any other text.
.export fn __fol_rt_parse_port(p: ptr, end: ptr) -> u64 {
    push rbx
    mov rbx, rsi
    mov edx, 10
    mov rcx, 0x1000000
    mov r8d, 65535
    call @parse_number
    rol ax, 8
    xor ecx, ecx
    cmp rdx, rbx
    cmovne rdx, rcx
    pop rbx
    ret
}

// Writes four octets in decimal at dst; returns the end.
fn write_v4(dst: ptr, octets: ptr) -> ptr {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rsi
    xor r12d, r12d
    mov rax, rdi
.octet:
    mov rdi, rax
    test r12d, r12d
    jz .number
    mov byte ptr [rdi], 46
    inc rdi
.number:
    movzx esi, byte ptr [rbx + r12]
    xor edx, edx
    call @__fol_rt_fmt_u128
    inc r12d
    cmp r12d, 4
    jb .octet
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Writes a 16-bit group in network order as hexadecimal at dst without leading
// zeros; returns the end.
fn write_group(dst: ptr, group: u32) -> ptr {
    movzx eax, si
    rol ax, 8
    mov ecx, 12
.leading:
    test ecx, ecx
    jz .digit
    mov edx, eax
    shr edx, cl
    test edx, edx
    jnz .digit
    sub ecx, 4
    jmp .leading
.digit:
    mov edx, eax
    shr edx, cl
    and edx, 15
    lea esi, [rdx + 39]
    cmp edx, 9
    cmova edx, esi
    add edx, 48
    mov byte ptr [rdi], dl
    inc rdi
    sub ecx, 4
    jns .digit
    mov rax, rdi
    ret
}

// Writes the host part of a kernel address at dst; returns the end. The
// longest run of zero groups in an IPv6 address becomes "::".
.export fn __fol_rt_format_host(dst: ptr, address: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rsi
    cmp word ptr [rbx], 10
    je .v6
    lea rsi, [rbx + 4]
    call @write_v4
    jmp .done
.v6:
    add rbx, 8
    cmp qword ptr [rbx], 0
    jne .runs
    cmp dword ptr [rbx + 8], 0xffff0000
    jne .runs
    // An IPv4 address inside IPv6
    mov dword ptr [rdi], 0x66663a3a
    mov dword ptr [rdi + 4], 0x003a6666
    add rdi, 7
    lea rsi, [rbx + 12]
    call @write_v4
    jmp .done
.runs:
    // r13 is the start of the longest run and r14 its end.
    xor ecx, ecx
    mov r13d, 8
    mov r14d, 8
    mov r15d, 1
.group:
    mov edx, ecx
.zero:
    cmp ecx, 8
    jae .measure
    cmp word ptr [rbx + rcx*2], 0
    jne .measure
    inc ecx
    jmp .zero
.measure:
    mov eax, ecx
    sub eax, edx
    cmp eax, r15d
    jbe .advance
    mov r15d, eax
    mov r13d, edx
    mov r14d, ecx
.advance:
    inc ecx
    cmp ecx, 8
    jb .group
    xor r12d, r12d
    mov rax, rdi
.write:
    cmp r12d, 8
    jae .done
    cmp r12d, r13d
    jne .separate
    mov word ptr [rax], 0x3a3a
    add rax, 2
    mov r12d, r14d
    jmp .write
.separate:
    test r12d, r12d
    jz .hex
    cmp r12d, r14d
    je .after_run
.colon:
    mov byte ptr [rax], 58
    inc rax
    jmp .hex
.after_run:
    cmp r13d, 8
    jae .colon
.hex:
    mov rdi, rax
    movzx esi, word ptr [rbx + r12*2]
    call @write_group
    inc r12d
    jmp .write
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Writes a kernel address with its scope and port at dst; returns the end.
.export fn __fol_rt_format_address(dst: ptr, address: ptr) -> ptr {
    push rbx
    mov rbx, rsi
    cmp word ptr [rbx], 10
    je .v6
    call @__fol_rt_format_host
    jmp .port
.v6:
    mov byte ptr [rdi], 91
    inc rdi
    call @__fol_rt_format_host
    mov esi, [rbx + 24]
    test esi, esi
    jz .close
    mov byte ptr [rax], 37
    lea rdi, [rax + 1]
    xor edx, edx
    call @__fol_rt_fmt_u128
.close:
    mov byte ptr [rax], 93
    inc rax
.port:
    mov byte ptr [rax], 58
    lea rdi, [rax + 1]
    movzx esi, word ptr [rbx + 2]
    rol si, 8
    xor edx, edx
    call @__fol_rt_fmt_u128
    pop rbx
    ret
}
