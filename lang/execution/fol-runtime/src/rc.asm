.arch x86_64
.abi sysv64

// Reference-counted blocks. The 32 bytes before a payload hold the strong
// count, the weak count, the block size and the block alignment; the block
// starts one alignment before the payload.

.section .rodata, align=8
msg_rc_size:
    .ascii "fol runtime fault: rc allocation size overflow\0"
msg_arc_size:
    .ascii "fol runtime fault: arc allocation size overflow\0"
msg_strong_over:
    .ascii "fol runtime fault: reference count overflow\0"
msg_weak_over:
    .ascii "fol runtime fault: weak reference count overflow\0"
msg_strong_under:
    .ascii "fol runtime fault: reference count underflow\0"
msg_weak_under:
    .ascii "fol runtime fault: weak reference count underflow\0"

.section .text, align=16

.export fn fol_rt_rc_new(elem_size: u64, elem_align: u64) -> ptr {
    xor eax, eax
    lea rdx, [rip + @msg_rc_size]
    jmp @__fol_rc_block
}

.export fn fol_rt_arc_new(elem_size: u64, elem_align: u64) -> ptr {
    xor eax, eax
    lea rdx, [rip + @msg_arc_size]
    jmp @__fol_rc_block
}

// Allocates a block with both counts at one and returns its payload.
.export fn __fol_rc_block(elem_size: u64, elem_align: u64, size_msg: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $elem_size
    mov r12, $size_msg
    mov rdi, $elem_align
    call @__fol_rt_normalize_align
    mov r13d, 32
    cmp rax, r13
    cmovb rax, r13
    mov r13, rax
    add rbx, rax
    jc .overflow
    mov rdi, rbx
    mov rsi, r13
    call @fol_rt_alloc
    add rax, r13
    mov qword ptr [rax - 32], 1
    mov qword ptr [rax - 24], 1
    mov [rax - 16], rbx
    mov [rax - 8], r13
.done:
    pop r13; pop r12; pop rbx
    ret
.overflow:
    mov rdi, r12
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_rc_inc(payload: ptr) -> void {
    test $payload, $payload
    jz .done
    mov rax, [$payload - 32]
    add rax, 1
    jo .overflow
    mov [$payload - 32], rax
.done:
    ret
.overflow:
    lea rdi, [rip + @msg_strong_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_rc_dec(payload: ptr) -> u8 {
    xor eax, eax
    test $payload, $payload
    jz .done
    mov rcx, [$payload - 32]
    test rcx, rcx
    jle .done
    dec rcx
    mov [$payload - 32], rcx
    sete al
.done:
    ret
}

.export fn fol_rt_rc_weak_downgrade(payload: ptr) -> ptr {
    mov rax, $payload
    test rax, rax
    jz .done
    mov rcx, [rax - 24]
    add rcx, 1
    jo .overflow
    mov [rax - 24], rcx
.done:
    ret
.overflow:
    lea rdi, [rip + @msg_weak_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_rc_weak_upgrade(payload: ptr) -> ptr {
    mov rax, $payload
    test rax, rax
    jz .done
    mov rcx, [rax - 32]
    test rcx, rcx
    jle .expired
    add rcx, 1
    jo .overflow
    mov [rax - 32], rcx
.done:
    ret
.expired:
    xor eax, eax
    ret
.overflow:
    lea rdi, [rip + @msg_strong_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_rc_weak_dec(payload: ptr) -> void {
    test $payload, $payload
    jz .done
    mov rcx, [$payload - 24]
    test rcx, rcx
    jle .done
    dec rcx
    mov [$payload - 24], rcx
    jnz .done
    cmp qword ptr [$payload - 32], 0
    jne .done
    jmp @__fol_rc_release
.done:
    ret
}

// Frees the block around a payload.
fn __fol_rc_release(payload: ptr) -> void {
    mov rsi, [rdi - 16]
    mov rdx, [rdi - 8]
    sub rdi, rdx
    jmp @fol_rt_free
}

.export fn fol_rt_arc_inc(payload: ptr) -> void {
    test $payload, $payload
    jz .done
    mov eax, 1
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    mov rax, [$payload - 32]
    lea rcx, [rax + 1]
    mov [$payload - 32], rcx
    jmp .added
.foreign:
    mov rcx, [rip + @__fol_rt_alone_at]
    test rcx, rcx
    jz .shared
    cmp byte ptr [rcx], 0
    jne .alone
.shared:
    lock xadd [$payload - 32], rax
.added:
    test rax, rax
    jle .overflow
    inc rax
    jo .overflow
.done:
    ret
.overflow:
    lea rdi, [rip + @msg_strong_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_arc_dec(payload: ptr) -> u8 {
    xor eax, eax
    test $payload, $payload
    jz .done
    mov rcx, -1
    cmp qword ptr [rip + @__fol_rt_alone], 0
    je .foreign
.alone:
    mov rcx, [$payload - 32]
    lea rdx, [rcx - 1]
    mov [$payload - 32], rdx
    jmp .taken
.foreign:
    mov rdx, [rip + @__fol_rt_alone_at]
    test rdx, rdx
    jz .shared
    cmp byte ptr [rdx], 0
    jne .alone
.shared:
    lock xadd [$payload - 32], rcx
.taken:
    test rcx, rcx
    jle .underflow
    cmp rcx, 1
    sete al
.done:
    ret
.underflow:
    lea rdi, [rip + @msg_strong_under]
    jmp @__fol_rt_fault
}

.export fn fol_rt_arc_weak_downgrade(payload: ptr) -> ptr {
    mov rax, $payload
    test rax, rax
    jz .done
    mov ecx, 1
    lock xadd [rax - 24], rcx
    test rcx, rcx
    jle .overflow
    inc rcx
    jo .overflow
.done:
    ret
.overflow:
    lea rdi, [rip + @msg_weak_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_arc_weak_upgrade(payload: ptr) -> ptr {
    test $payload, $payload
    jz .expired
    mov rax, [$payload - 32]
.retry:
    test rax, rax
    jle .expired
    mov rcx, rax
    inc rcx
    jo .overflow
    lock cmpxchg [$payload - 32], rcx
    jne .retry
    mov rax, $payload
    ret
.expired:
    xor eax, eax
    ret
.overflow:
    lea rdi, [rip + @msg_strong_over]
    jmp @__fol_rt_fault
}

.export fn fol_rt_arc_weak_dec(payload: ptr) -> void {
    test $payload, $payload
    jz .done
    mov rcx, -1
    lock xadd [$payload - 24], rcx
    test rcx, rcx
    jle .underflow
    cmp rcx, 1
    jne .done
    jmp @__fol_rc_release
.done:
    ret
.underflow:
    lea rdi, [rip + @msg_weak_under]
    jmp @__fol_rt_fault
}
