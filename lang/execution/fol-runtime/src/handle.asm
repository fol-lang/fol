.arch x86_64
.abi sysv64

// Process-wide registry of values lent to C as opaque tokens. Keys are the
// (domain, token) pair; slots hold +0 complemented block address, +8 size,
// +16 align, +24 drop routine, +32 shared loans, +40 writing, +48 poisoned.
.section .data, align=8
registry:
    .quad 0
next_token:
    .quad 1

.section .text, align=16

// Orders two (domain, token) keys as unsigned pairs.
fn __fol_cmp_u64_pair(a: ptr, b: ptr) -> i32 {
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .ordered
    mov rcx, [rdi + 8]
    cmp rcx, [rsi + 8]
.ordered:
    seta al
    setb cl
    sub al, cl
    movsx eax, al
    ret
}

// Locks the registry and finds a token's slot: rax slot or null, rdx chunk
// index, rcx position. The caller unlocks.
fn __fol_handle_enter(domain: u64, token: u64) -> ptr {
    sub rsp, 24
    mov [rsp], $domain
    mov [rsp + 8], $token
    mov edi, 1
    call @__fol_rt_shared_lock
    mov rdi, [rip + @registry]
    xor eax, eax
    test rdi, rdi
    jz .done
    mov rsi, rsp
    call @__fol_tab_find
    test ecx, ecx
    mov rcx, rdx
    mov rdx, rax
    mov eax, 0
    jz .done
    mov rsi, [rip + @registry]
    mov rax, rdx
    shl rax, 5
    add rax, [rsi + 8]
    mov r8, rcx
    imul r8, [rsi + 72]
    mov rax, [rax + 24]
    add rax, r8
.done:
    add rsp, 24
    ret
}

fn __fol_handle_leave() -> void {
    mov edi, 1
    jmp @__fol_rt_shared_unlock
}

// Enters a block of +0 domain, +8 token and the slot at +16 into the registry.
fn __fol_handle_enroll(entry: ptr) -> void {
    push rbx
    mov rbx, $entry
    mov qword ptr [rbx + 48], 0
    mov qword ptr [rbx + 56], 0
    mov qword ptr [rbx + 64], 0
    mov edi, 1
    call @__fol_rt_shared_lock
    mov rdi, [rip + @registry]
    test rdi, rdi
    jnz .registered
    mov edi, 16
    mov esi, 8
    mov edx, 56
    mov ecx, 8
    lea r8, [rip + @__fol_cmp_u64_pair]
    call @__fol_tab_new
    mov [rip + @registry], rax
    mov rdi, rax
.registered:
    mov rsi, rbx
    lea rdx, [rbx + 16]
    call @__fol_tab_insert
    call @__fol_handle_leave
    pop rbx
    ret
}

.export fn fol_rt_abi_handle_adopt(domain: u64, src: ptr, size: u64, align: u64, drop_fn: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 80
    mov [rsp], $domain
    mov r12, $src
    mov r13, $size
    mov r14, $align
    mov [rsp + 40], $drop_fn
    // Reject null sources, bad alignments and unrepresentable layouts.
    test r13, r13
    jz .source_ok
    test r12, r12
    jz .refused
.source_ok:
    mov eax, 1
    test r14, r14
    cmovz r14, rax
    lea rcx, [r14 - 1]
    test rcx, r14
    jnz .refused
    mov rbx, r13
    test rbx, rbx
    cmovz rbx, rax
    mov rdx, 0x7fffffffffffffff
    sub rdx, rcx
    cmp rbx, rdx
    ja .refused
    mov rdi, rbx
    mov rsi, r14
    xor edx, edx
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .refused
    mov rbx, rax
    mov rdi, rax
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    // Take the next token unless the counter is spent.
    mov rax, [rip + @next_token]
.take_token:
    mov rcx, rax
    inc rcx
    jz .spent
    lock cmpxchg [rip + @next_token], rcx
    jne .take_token
    mov r15, rax
    mov [rsp + 8], rax
    mov rax, rbx
    not rax
    mov [rsp + 16], rax
    mov [rsp + 24], r13
    mov [rsp + 32], r14
    mov rdi, rsp
    call @__fol_handle_enroll
    mov rax, r15
.done:
    add rsp, 80
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.spent:
    mov rdi, rbx
    call @__fol_rt_heap_free
.refused:
    xor eax, eax
    jmp .done
}

.export fn fol_rt_abi_handle_lend(domain: u64, token: ptr) -> ptr {
    push rbx
    xor ebx, ebx
    test $token, $token
    jz .done
    call @__fol_handle_enter
    test rax, rax
    jz .leave
    mov rcx, [rax + 40]
    or rcx, [rax + 48]
    jnz .leave
    mov rcx, [rax + 32]
    inc rcx
    jz .leave
    mov [rax + 32], rcx
    mov rbx, [rax]
    not rbx
.leave:
    call @__fol_handle_leave
.done:
    mov rax, rbx
    pop rbx
    ret
}

.export fn fol_rt_abi_handle_unlend(domain: u64, token: ptr) -> void {
    test $token, $token
    jz .done
    sub rsp, 8
    call @__fol_handle_enter
    test rax, rax
    jz .leave
    cmp qword ptr [rax + 32], 0
    je .leave
    dec qword ptr [rax + 32]
.leave:
    call @__fol_handle_leave
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_abi_handle_lend_mut(domain: u64, token: ptr) -> ptr {
    push rbx
    xor ebx, ebx
    test $token, $token
    jz .done
    call @__fol_handle_enter
    test rax, rax
    jz .leave
    mov rcx, [rax + 32]
    or rcx, [rax + 40]
    or rcx, [rax + 48]
    jnz .leave
    mov qword ptr [rax + 40], 1
    mov rbx, [rax]
    not rbx
.leave:
    call @__fol_handle_leave
.done:
    mov rax, rbx
    pop rbx
    ret
}

.export fn fol_rt_abi_handle_unlend_mut(domain: u64, token: ptr, poisoned: u8) -> void {
    test $token, $token
    jz .done
    push rbx
    movzx ebx, dl
    call @__fol_handle_enter
    test rax, rax
    jz .leave
    mov qword ptr [rax + 40], 0
    or [rax + 48], rbx
.leave:
    call @__fol_handle_leave
    pop rbx
.done:
    ret
}

// Closes an idle handle: moves its bytes to dst, or runs its drop routine when
// the value is poisoned or dst is null, containing faults the routine raises.
.export fn fol_rt_abi_handle_take(domain: u64, token: ptr, dst: ptr, out_poisoned: ptr) -> i32 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, $dst
    mov r13, $out_poisoned
    test $token, $token
    jz .refused
    call @__fol_handle_enter
    test rax, rax
    jz .refused_locked
    mov rsi, [rax + 32]
    or rsi, [rax + 40]
    jnz .refused_locked
    mov rbx, [rax]
    not rbx
    mov r14, [rax + 8]
    mov r15, [rax + 24]
    cmp qword ptr [rax + 48], 0
    setne al
    push rax
    sub rsp, 8
    mov rdi, [rip + @registry]
    mov rsi, rdx
    mov rdx, rcx
    call @__fol_tab_remove
    call @__fol_handle_leave
    add rsp, 8
    pop rax
    test r13, r13
    jz .settle
    mov byte ptr [r13], al
.settle:
    test al, al
    jnz .drop
    test r12, r12
    jz .drop
    mov rdi, r12
    mov rsi, rbx
    mov rdx, r14
    call @__fol_rt_move
    jmp .release
.drop:
    test r15, r15
    jz .release
    mov rdi, r15
    mov rsi, rbx
    call @fol_rt_logic_attempt
.release:
    mov rdi, rbx
    call @__fol_rt_heap_free
    mov eax, 1
    jmp .done
.refused_locked:
    call @__fol_handle_leave
.refused:
    xor eax, eax
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies bytes into a block that C reads and gives back, with a zero behind
// them. The token is the complement of the address, so that the registry does
// not hide a block that C forgets from a leak checker.
.export fn fol_rt_abi_buffer_adopt(domain: u64, src: ptr, size: u64, align: u64) -> ptr {
    push rbx; push r12; push r13; push r14
    sub rsp, 88
    mov [rsp], $domain
    mov r12, $src
    mov r13, $size
    mov r14, $align
    xor ebx, ebx
    mov rdi, 0x7fffffffffffffff
    sub rdi, r14
    cmp r13, rdi
    jae .done
    lea rdi, [r13 + 1]
    mov rsi, r14
    xor edx, edx
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .done
    mov rbx, rax
    mov byte ptr [rbx + r13], 0
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    mov rax, rbx
    not rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], r13
    mov [rsp + 32], r14
    mov qword ptr [rsp + 40], 0
    mov rdi, rsp
    call @__fol_handle_enroll
.done:
    mov rax, rbx
    add rsp, 88
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Frees a block that C gives back. False for any other address.
.export fn fol_rt_abi_buffer_free(domain: u64, block: ptr) -> i32 {
    not rsi
    xor edx, edx
    xor ecx, ecx
    sub rsp, 8
    call @fol_rt_abi_handle_take
    mov eax, eax
    add rsp, 8
    ret
}
