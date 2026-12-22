.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_overflow:
    .ascii "fol runtime fault: integer arithmetic overflowed\n"
msg_div_zero:
    .ascii "fol runtime fault: division by zero\n"
msg_bounds:
    .ascii "fol runtime fault: index out of bounds\n"
msg_unwrap:
    .ascii "fol runtime fault: unwrap failed\n"
msg_oom:
    .ascii "fol runtime fault: out of memory\n"
msg_neg_trunc:
    .ascii "fol runtime fault: truncate count cannot be negative\n"
msg_null_push:
    .ascii "fol runtime fault: null element pointer in vec_push\n"
msg_fault_prefix:
    .ascii "fol runtime fault: "
msg_panic_default:
    .ascii "panic"
str_true:
    .ascii "true\n"
str_false:
    .ascii "false\n"
str_nl:
    .ascii "\n"

.section .text, align=16

fn __fol_rt_write_all(fd: i64, buf: ptr, len: u64) -> void {
    mov r8, $fd
    mov rsi, $buf
    mov rdx, $len
.loop:
    test rdx, rdx
    jz .done
    mov rax, 1
    mov rdi, r8
    syscall
    cmp rax, -4
    je .loop
    cmp rax, 0
    jle .done
    add rsi, rax
    sub rdx, rax
    jmp .loop
.done:
    ret
}

fn __fol_rt_normalize_align(align: u64) -> u64 {
    mov rax, $align
    cmp rax, 1
    jbe .one
    mov rcx, rax
    dec rcx
    test rax, rcx
    jz .done
    bsr rcx, rax
    cmp rcx, 63
    je .overflow
    inc rcx
    mov rax, 1
    shl rax, cl
    ret
.one:
    mov rax, 1
.done:
    ret
.overflow:
    jmp @fol_rt_panic_overflow
}

.export fn fol_rt_panic_overflow() -> void {
    sub rsp, 8
    mov rdi, 2
    lea rsi, [rip + @msg_overflow]
    mov rdx, 49
    call @__fol_rt_write_all
    add rsp, 8
    mov rax, 231
    mov rdi, 101
    syscall
    ret
}

.export fn fol_rt_panic_div_zero() -> void {
    sub rsp, 8
    mov rdi, 2
    lea rsi, [rip + @msg_div_zero]
    mov rdx, 36
    call @__fol_rt_write_all
    add rsp, 8
    mov rax, 231
    mov rdi, 101
    syscall
    ret
}

.export fn fol_rt_panic_bounds(idx: i64, len: i64) -> void {
    sub rsp, 8
    mov rdi, 2
    lea rsi, [rip + @msg_bounds]
    mov rdx, 39
    call @__fol_rt_write_all
    add rsp, 8
    mov rax, 231
    mov rdi, 101
    syscall
    ret
}

.export fn fol_rt_panic_unwrap() -> void {
    sub rsp, 8
    mov rdi, 2
    lea rsi, [rip + @msg_unwrap]
    mov rdx, 33
    call @__fol_rt_write_all
    add rsp, 8
    mov rax, 231
    mov rdi, 101
    syscall
    ret
}

.export fn fol_rt_panic_unwrap_opt() -> void {
    jmp @fol_rt_panic_unwrap
}

.export fn fol_rt_panic_unwrap_err() -> void {
    jmp @fol_rt_panic_unwrap
}

.export fn fol_rt_panic_msg(p: ptr, len: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $p
    mov r12, $len
    mov rdi, 2
    lea rsi, [rip + @msg_fault_prefix]
    mov rdx, 19
    call @__fol_rt_write_all
    test rbx, rbx
    jz .fallback
    test r12, r12
    jz .fallback
    mov rdi, 2
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_write_all
    jmp .nl
.fallback:
    mov rdi, 2
    lea rsi, [rip + @msg_panic_default]
    mov rdx, 5
    call @__fol_rt_write_all
.nl:
    mov rdi, 2
    lea rsi, [rip + @str_nl]
    mov rdx, 1
    call @__fol_rt_write_all
    mov rax, 231
    mov rdi, 101
    syscall
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_alloc(size: u64, align: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 24
    mov rbx, $size
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov r12, rax
    test rbx, rbx
    jnz .need_heap
    mov $ret, r12
    add rsp, 24
    pop r12
    pop rbx
    ret
.need_heap:
    cmp r12, 16
    ja .use_memalign
    mov rdi, 1
    mov rsi, rbx
    call @calloc
    test rax, rax
    jz .oom
    add rsp, 24
    pop r12
    pop rbx
    ret
.use_memalign:
    mov qword ptr [rsp], 0
    lea rdi, [rsp]
    mov rsi, r12
    mov rdx, rbx
    call @posix_memalign
    test eax, eax
    jnz .oom
    mov rax, [rsp]
    test rax, rax
    jz .oom
    mov rdi, rax
    mov rcx, rbx
.zero_loop:
    mov byte ptr [rdi], 0
    inc rdi
    dec rcx
    jnz .zero_loop
    add rsp, 24
    pop r12
    pop rbx
    ret
.oom:
    mov rdi, 2
    lea rsi, [rip + @msg_oom]
    mov rdx, 33
    call @__fol_rt_write_all
    mov rax, 231
    mov rdi, 101
    syscall
    add rsp, 24
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_free(p: ptr, size: u64, align: u64) -> void {
    test $size, $size
    jz .done
    test $p, $p
    jz .done
    sub rsp, 8
    call @free
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, $p
    mov r12, $old_size
    mov r14, $new_size
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov r13, rax
    test r14, r14
    jnz .nonzero_new
    test r12, r12
    jz .ret_dangling
    test rbx, rbx
    jz .ret_dangling
    mov rdi, rbx
    call @free
.ret_dangling:
    mov $ret, r13
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.nonzero_new:
    test r12, r12
    jz .fresh_alloc
    test rbx, rbx
    jz .fresh_alloc
    cmp r13, 16
    ja .aligned_realloc
    mov rdi, rbx
    mov rsi, r14
    call @realloc
    test rax, rax
    jz .oom
    cmp r14, r12
    jbe .realloc_done
    mov rdi, rax
    add rdi, r12
    mov rcx, r14
    sub rcx, r12
.grow_zero:
    mov byte ptr [rdi], 0
    inc rdi
    dec rcx
    jnz .grow_zero
.realloc_done:
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.fresh_alloc:
    mov rdi, r14
    mov rsi, r13
    call @fol_rt_alloc
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.aligned_realloc:
    mov rdi, r14
    mov rsi, r13
    call @fol_rt_alloc
    mov rcx, r12
    cmp rcx, r14
    jbe .copy_len_ok
    mov rcx, r14
.copy_len_ok:
    mov rdi, rax
    mov rsi, rbx
    push rax
    sub rsp, 8
    test rcx, rcx
    jz .copy_done
.copy_loop:
    mov dl, byte ptr [rsi]
    mov byte ptr [rdi], dl
    inc rsi
    inc rdi
    dec rcx
    jnz .copy_loop
.copy_done:
    mov rdi, rbx
    call @free
    add rsp, 8
    pop rax
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.oom:
    mov rdi, 2
    lea rsi, [rip + @msg_oom]
    mov rdx, 33
    call @__fol_rt_write_all
    mov rax, 231
    mov rdi, 101
    syscall
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_vec_new(elem_size: u64, elem_align: u64, initial_cap: u64, out: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, $out
    test rbx, rbx
    jz .done
    mov r12, $elem_size
    mov r14, $initial_cap
    mov rdi, $elem_align
    call @__fol_rt_normalize_align
    mov r13, rax
    test r12, r12
    jz .empty_zst
    test r14, r14
    jz .empty_zero
    mov rax, r14
    mul r12
    jo .overflow
    mov rdi, rax
    mov rsi, r13
    call @fol_rt_alloc
    mov [rbx], rax
    mov qword ptr [rbx + 8], 0
    mov [rbx + 16], r14
    jmp .done
.empty_zst:
    mov [rbx], r13
    mov qword ptr [rbx + 8], 0
    mov [rbx + 16], r14
    jmp .done
.empty_zero:
    mov [rbx], r13
    mov qword ptr [rbx + 8], 0
    mov qword ptr [rbx + 16], 0
.done:
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.overflow:
    call @fol_rt_panic_overflow
    jmp .done
}

.export fn fol_rt_vec_reserve(vec: ptr, additional: i64, elem_size: u64, elem_align: u64) -> void {
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov rbx, $vec
    test rbx, rbx
    jz .done
    cmp $additional, 0
    jle .done
    mov r12, $elem_size
    mov r13, $elem_align
    mov rax, [rbx + 8]
    add rax, $additional
    jc .overflow
    mov r14, [rbx + 16]
    cmp rax, r14
    jbe .done
    mov r15, r14
    add r15, r15
    jc .use_needed
    cmp r15, 4
    jae .cap_min_ok
    mov r15, 4
.cap_min_ok:
    cmp r15, rax
    jae .cap_ok
.use_needed:
    mov r15, rax
.cap_ok:
    test r12, r12
    jnz .grow_heap
    mov [rbx + 16], r15
    jmp .done
.grow_heap:
    mov rax, r14
    mul r12
    jo .overflow
    mov rsi, rax
    mov rax, r15
    mul r12
    jo .overflow
    mov rdx, rax
    mov rdi, [rbx]
    mov rcx, r13
    call @fol_rt_realloc
    mov [rbx], rax
    mov [rbx + 16], r15
.done:
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.overflow:
    call @fol_rt_panic_overflow
    jmp .done
}

.export fn fol_rt_vec_push(vec: ptr, elem: ptr, elem_size: u64, elem_align: u64) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, $vec
    test rbx, rbx
    jz .done
    mov r12, $elem
    mov r13, $elem_size
    mov r14, $elem_align
    test r13, r13
    jz .check_cap
    test r12, r12
    jz .null_elem
.check_cap:
    mov rax, [rbx + 8]
    cmp rax, [rbx + 16]
    jb .has_cap
    mov rdi, rbx
    mov rsi, 1
    mov rdx, r13
    mov rcx, r14
    call @fol_rt_vec_reserve
.has_cap:
    mov rcx, [rbx + 8]
    test r13, r13
    jz .bump_len
    mov rax, rcx
    imul rax, r13
    mov rdi, [rbx]
    add rdi, rax
    mov rsi, r12
    mov rdx, r13
.copy_loop:
    mov al, byte ptr [rsi]
    mov byte ptr [rdi], al
    inc rsi
    inc rdi
    dec rdx
    jnz .copy_loop
.bump_len:
    mov rax, [rbx + 8]
    inc rax
    mov [rbx + 8], rax
.done:
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
.null_elem:
    mov rdi, 2
    lea rsi, [rip + @msg_null_push]
    mov rdx, 52
    call @__fol_rt_write_all
    mov rax, 231
    mov rdi, 101
    syscall
    jmp .done
}

.export fn fol_rt_vec_pop(vec: ptr, out_elem: ptr, elem_size: u64) -> u8 {
    test $vec, $vec
    jz .empty
    mov rax, [$vec + 8]
    test rax, rax
    jz .empty
    dec rax
    mov [$vec + 8], rax
    test $elem_size, $elem_size
    jz .ok
    test $out_elem, $out_elem
    jz .ok
    imul rax, $elem_size
    mov r8, [$vec]
    add r8, rax
    mov r9, $out_elem
    mov rcx, $elem_size
.copy_loop:
    mov r10b, byte ptr [r8]
    mov byte ptr [r9], r10b
    inc r8
    inc r9
    dec rcx
    jnz .copy_loop
.ok:
    mov eax, 1
    ret
.empty:
    xor eax, eax
    ret
}

.export fn fol_rt_vec_clear(vec: ptr) -> void {
    test $vec, $vec
    jz .done
    mov qword ptr [$vec + 8], 0
.done:
    ret
}

.export fn fol_rt_vec_truncate(vec: ptr, new_len: i64) -> void {
    test $vec, $vec
    jz .done
    cmp $new_len, 0
    jl .neg_panic
    mov rax, [$vec + 8]
    cmp $new_len, rax
    jae .done
    mov [$vec + 8], $new_len
.done:
    ret
.neg_panic:
    sub rsp, 8
    mov rdi, 2
    lea rsi, [rip + @msg_neg_trunc]
    mov rdx, 53
    call @__fol_rt_write_all
    add rsp, 8
    mov rax, 231
    mov rdi, 101
    syscall
    ret
}

.export fn fol_rt_echo_str(p: ptr, len: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $p
    mov r12, $len
    test rbx, rbx
    jz .nl
    test r12, r12
    jz .nl
    mov rdi, 1
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_write_all
.nl:
    mov rdi, 1
    lea rsi, [rip + @str_nl]
    mov rdx, 1
    call @__fol_rt_write_all
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_echo_bool(v: u8) -> void {
    sub rsp, 8
    test dil, dil
    jz .is_false
    mov rdi, 1
    lea rsi, [rip + @str_true]
    mov rdx, 5
    call @__fol_rt_write_all
    add rsp, 8
    ret
.is_false:
    mov rdi, 1
    lea rsi, [rip + @str_false]
    mov rdx, 6
    call @__fol_rt_write_all
    add rsp, 8
    ret
}

.export fn fol_rt_echo_u64(v: u64) -> void {
    sub rsp, 40
    lea r8, [rsp + 31]
    mov byte ptr [r8], 10
    mov rax, $v
    mov r9, 10
    test rax, rax
    jnz .digit_loop
    dec r8
    mov byte ptr [r8], 48
    jmp .emit
.digit_loop:
    xor rdx, rdx
    div r9
    add dl, 48
    dec r8
    mov byte ptr [r8], dl
    test rax, rax
    jnz .digit_loop
.emit:
    lea rdx, [rsp + 32]
    sub rdx, r8
    mov rdi, 1
    mov rsi, r8
    call @__fol_rt_write_all
    add rsp, 40
    ret
}

.export fn fol_rt_echo_i64(v: i64) -> void {
    sub rsp, 40
    lea r8, [rsp + 31]
    mov byte ptr [r8], 10
    mov rax, $v
    xor r10, r10
    test rax, rax
    jge .nonneg
    mov r10, 1
    neg rax
.nonneg:
    mov r9, 10
    test rax, rax
    jnz .digit_loop
    dec r8
    mov byte ptr [r8], 48
    jmp .sign
.digit_loop:
    xor rdx, rdx
    div r9
    add dl, 48
    dec r8
    mov byte ptr [r8], dl
    test rax, rax
    jnz .digit_loop
.sign:
    test r10, r10
    jz .emit
    dec r8
    mov byte ptr [r8], 45
.emit:
    lea rdx, [rsp + 32]
    sub rdx, r8
    mov rdi, 1
    mov rsi, r8
    call @__fol_rt_write_all
    add rsp, 40
    ret
}

.export fn fol_rt_init_args(argc: i32, argv: ptr) -> void {
    ret
}
