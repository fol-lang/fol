.arch x86_64
.abi sysv64

// Construction, mutation and comparison of relations; rec.asm lays out the
// relation and defines its length, membership, positional and drop routines.

.section .rodata, align=8
msg_rel_add:
    .ascii "fol runtime fault: null row pointer in rel_add\0"
msg_rel_remove:
    .ascii "fol runtime fault: null row pointer in rel_remove\0"

.section .text, align=16

// Wraps a table in a relation of the given kind.
fn __fol_rel_wrap(kind: u64, tab: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $kind
    mov r12, $tab
    mov edi, 16
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [rax], rbx
    mov [rax + 8], r12
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_rel_new(row_size: u64, row_align: u64, cmp_fn: ptr) -> ptr {
    sub rsp, 8
    call @fol_rt_set_new
    xor edi, edi
    mov rsi, rax
    add rsp, 8
    jmp @__fol_rel_wrap
}

.export fn fol_rt_rel_new_i64_pair() -> ptr {
    sub rsp, 8
    mov edi, 16
    mov esi, 8
    lea rdx, [rip + @__fol_cmp_i64_pair]
    call @fol_rt_set_new
    mov edi, 1
    mov rsi, rax
    add rsp, 8
    jmp @__fol_rel_wrap
}

.export fn fol_rt_rel_clone(rel: ptr) -> ptr {
    xor eax, eax
    test $rel, $rel
    jz .done
    push rbx
    mov rbx, [rdi]
    mov rdi, [rdi + 8]
    call @__fol_tab_clone
    mov rdi, rbx
    mov rsi, rax
    pop rbx
    jmp @__fol_rel_wrap
.done:
    ret
}

// Adds a row and returns 1 unless it was present.
.export fn fol_rt_rel_add(rel: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rel, $rel
    jz .done
    mov rdi, [rdi + 8]
    xor edx, edx
    lea rcx, [rip + @msg_rel_add]
    jmp @__fol_tab_put
.done:
    ret
}

// Removes a row and returns 1 when it was present.
.export fn fol_rt_rel_remove(rel: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rel, $rel
    jz .ignored
    push rbx
    mov rbx, [rdi + 8]
    mov rdi, rbx
    lea rdx, [rip + @msg_rel_remove]
    call @__fol_tab_lookup
    test ecx, ecx
    jz .absent
    mov rdi, rbx
    mov rsi, rax
    call @__fol_tab_remove
    mov eax, 1
    pop rbx
    ret
.absent:
    xor eax, eax
    pop rbx
.ignored:
    ret
}

.export fn fol_rt_rel_is_empty(rel: ptr) -> u8 {
    mov eax, 1
    test $rel, $rel
    jz .done
    mov rcx, [rdi + 8]
    cmp qword ptr [rcx], 0
    sete al
.done:
    ret
}

// Compares two tables row by row in key order; a proper prefix sorts first.
fn __fol_rel_zip(a: ptr, b: ptr) -> i32 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, $a
    mov rbp, $b
    mov r12, [rbx + 8]
    mov r13, [rbp + 8]
    xor r14d, r14d
    xor r15d, r15d
    // Rows left in the shorter table.
    mov rax, [rbx]
    cmp rax, [rbp]
    cmova rax, [rbp]
    mov [rsp], rax
.row:
    cmp qword ptr [rsp], 0
    je .lengths
    dec qword ptr [rsp]
    mov rsi, r14
    imul rsi, [rbx + 64]
    add rsi, [r12 + 16]
    mov rdx, r15
    imul rdx, [rbp + 64]
    add rdx, [r13 + 16]
    mov rdi, rbx
    call @__fol_tab_cmp
    test eax, eax
    jnz .differs
    inc r14
    cmp r14, [r12]
    jb .left_ready
    add r12, 32
    xor r14d, r14d
.left_ready:
    inc r15
    cmp r15, [r13]
    jb .row
    add r13, 32
    xor r15d, r15d
    jmp .row
.differs:
    sar eax, 31
    or eax, 1
    jmp .done
.lengths:
    mov rcx, [rbx]
    xor eax, eax
    cmp rcx, [rbp]
    je .done
    sbb eax, eax
    or eax, 1
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_rel_eq(a: ptr, b: ptr) -> u8 {
    mov eax, 1
    cmp $a, $b
    je .done
    xor eax, eax
    test $a, $a
    jz .done
    test $b, $b
    jz .done
    // Kind, row layout, comparator and length must all agree.
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .done
    mov rdi, [rdi + 8]
    mov rsi, [rsi + 8]
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .done
    mov rcx, [rdi + 32]
    cmp rcx, [rsi + 32]
    jne .done
    mov rcx, [rdi + 40]
    cmp rcx, [rsi + 40]
    jne .done
    mov rcx, [rdi + 80]
    cmp rcx, [rsi + 80]
    jne .done
    sub rsp, 8
    call @__fol_rel_zip
    add rsp, 8
    test eax, eax
    sete al
    movzx eax, al
.done:
    ret
}

// Orders relations: null first, then by kind, row layout, comparator address
// and rows.
.export fn fol_rt_rel_cmp(a: ptr, b: ptr) -> i32 {
    xor eax, eax
    cmp $a, $b
    je .done
    mov eax, -1
    test $a, $a
    jz .done
    mov eax, 1
    test $b, $b
    jz .done
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .ordered
    mov rdi, [rdi + 8]
    mov rsi, [rsi + 8]
    mov rcx, [rdi + 32]
    cmp rcx, [rsi + 32]
    jne .ordered
    mov rcx, [rdi + 40]
    cmp rcx, [rsi + 40]
    jne .ordered
    mov rcx, [rdi + 80]
    cmp rcx, [rsi + 80]
    jne .ordered
    jmp @__fol_rel_zip
.ordered:
    sbb eax, eax
    or eax, 1
.done:
    ret
}
