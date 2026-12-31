.arch x86_64
.abi sysv64

// Copies and releases values of recursive types without a deep stack. A routine
// for such a type that is too many levels down leaves its value in a list, which
// the outermost routine works off. A node of the list:
//   +0 next node, +8 routine, and then for a copy +16 where to and +24 where from,
//   or for a release +16 the size of the value, which lies at +32.

.section .text, align=16

// Leaves a copy for later.
.export fn __fol_rt_deep_clone_later(list: ptr, routine: ptr, to: ptr, from: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov edi, 32
    mov esi, 8
    call @fol_rt_alloc
    mov [rax + 8], r12
    mov [rax + 16], r13
    mov [rax + 24], r14
    mov rcx, [rbx]
    mov [rax], rcx
    mov [rbx], rax
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Leaves the release of a value for later, whose bytes are free afterwards.
.export fn __fol_rt_deep_drop_later(list: ptr, routine: ptr, value: ptr, size: u64) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    lea rdi, [rcx + 32]
    mov esi, 16
    call @fol_rt_alloc
    mov [rax + 8], r12
    mov [rax + 16], r14
    mov rcx, [rbx]
    mov [rax], rcx
    mov [rbx], rax
    lea rdi, [rax + 32]
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_move
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Makes the copies in a list, and those that they leave.
.export fn __fol_rt_deep_clone_rest(list: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
.next:
    mov rdi, [rbx]
    test rdi, rdi
    jz .done
    mov rax, [rdi]
    mov [rbx], rax
    mov r12, [rdi + 8]
    mov r13, [rdi + 16]
    mov r14, [rdi + 24]
    mov esi, 32
    mov edx, 8
    call @fol_rt_free
    mov rdi, r13
    mov rsi, r14
    mov rdx, rbx
    xor ecx, ecx
    call r12
    jmp .next
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Releases the values in a list, and those that they leave.
.export fn __fol_rt_deep_drop_rest(list: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
.next:
    mov r12, [rbx]
    test r12, r12
    jz .done
    mov rax, [r12]
    mov [rbx], rax
    lea rdi, [r12 + 32]
    mov rsi, rbx
    xor edx, edx
    mov rax, [r12 + 8]
    call rax
    mov rdi, r12
    mov rsi, [r12 + 16]
    add rsi, 32
    mov edx, 16
    call @fol_rt_free
    jmp .next
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Copies count items of a chunk with a routine, if there is one. The list and the
// level that the routine gets lie at place.
fn copy_items(place: ptr, to: ptr, from: ptr, stride: u64, count: u64, routine: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov r15, rdi
    mov rbx, rsi
    mov rbp, rdx
    mov r12, rcx
    mov r13, r8
    mov r14, r9
    test r14, r14
    jz .done
.next:
    test r13, r13
    jz .done
    mov rdi, rbx
    mov rsi, rbp
    mov rdx, [r15]
    mov rcx, [r15 + 8]
    call r14
    add rbx, r12
    add rbp, r12
    dec r13
    jmp .next
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Copies a set or a map, whose keys and values each have a routine that copies
// them, or null when their bytes are all there is.
.export fn __fol_rt_deep_clone_table(table: ptr, keys: ptr, values: ptr, list: ptr, level: u64) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, rdi
    mov r14, rsi
    mov r15, rdx
    mov [rsp], rcx
    mov [rsp + 8], r8
    call @__fol_tab_clone
    mov [rsp + 16], rax
    mov rbp, [rax + 8]
    mov r12, [rbx + 8]
    mov r13, [rbx + 16]
.next:
    test r13, r13
    jz .done
    mov rdi, rsp
    mov rsi, [rbp + 16]
    mov rdx, [r12 + 16]
    mov rcx, [rbx + 64]
    mov r8, [r12]
    mov r9, r14
    call @copy_items
    mov rdi, rsp
    mov rsi, [rbp + 24]
    mov rdx, [r12 + 24]
    mov rcx, [rbx + 72]
    mov r8, [r12]
    mov r9, r15
    call @copy_items
    add rbp, 32
    add r12, 32
    dec r13
    jmp .next
.done:
    mov rax, [rsp + 16]
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
