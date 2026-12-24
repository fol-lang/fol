.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_align:
    .ascii "fol runtime fault: invalid alignment\0"
msg_layout:
    .ascii "fol runtime fault: invalid allocation layout\0"
msg_failed:
    .ascii "fol runtime fault: allocation failed: the size is \0"
msg_realloc_failed:
    .ascii "fol runtime fault: reallocation failed: the size is \0"

.section .text, align=16

// Rounds an alignment up to a power of two, treating zero as one.
.export fn __fol_rt_normalize_align(align: u64) -> u64 {
    mov rax, $align
    cmp rax, 1
    jbe .one
    lea rcx, [rax - 1]
    test rax, rcx
    jz .done
    bsr rcx, rax
    cmp rcx, 63
    je .invalid
    inc rcx
    mov eax, 1
    shl rax, cl
.done:
    ret
.one:
    mov eax, 1
    ret
.invalid:
    lea rdi, [rip + @msg_align]
    jmp @__fol_rt_fault
}

// Faults unless size rounded up to a normalized alignment fits in isize.
.export fn __fol_rt_check_layout(size: u64, align: u64) -> void {
    mov rax, 0x7fffffffffffffff
    sub rax, $align
    inc rax
    cmp $size, rax
    ja .invalid
    ret
.invalid:
    lea rdi, [rip + @msg_layout]
    jmp @__fol_rt_fault
}

// Reports that size bytes of runtime state could not be allocated and ends the
// process, also inside an attempt: a program with status 101 and any other
// process by SIGABRT.
.export fn __fol_rt_out_of_memory(size: u64) -> void {
    push rbx
    sub rsp, 96
    mov rbx, $size
    mov rdi, rsp
    lea rsi, [rip + @msg_failed]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, rbx
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    mov rdi, rsp
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    call @__fol_rt_report_place
    call @__fol_rt_is_program
    test eax, eax
    jz .abort
    mov edi, 101
    call @__fol_rt_exit
.abort:
    call @__fol_rt_abort
    add rsp, 96
    pop rbx
    ret
}

.export fn fol_rt_alloc(size: u64, align: u64) -> ptr {
    mov eax, 1
    mov edx, eax
    jmp @new_block
}

// Allocates like fol_rt_alloc, but leaves old bytes in the block.
.export fn __fol_rt_raw_alloc(size: u64, align: u64) -> ptr {
    xor eax, eax
    mov edx, eax
    jmp @new_block
}

fn new_block(size: u64, align: u64, zero: u64) -> ptr {
    // Small sizes and alignments need no checks.
    lea rax, [$size - 1]
    cmp rax, 4096
    jae .checked
    lea rax, [$align - 1]
    cmp rax, 16
    jae .checked
    test rax, $align
    jnz .checked
    push $size
    call @__fol_rt_heap_alloc
    pop rsi
    test rax, rax
    jz .refused
    ret
.refused:
    xor edx, edx
    lea rdi, [rip + @msg_failed]
    jmp @__fol_rt_fault_i128
.checked:
    push rbx
    push r12
    push r13
    mov rbx, $size
    mov r13, $zero
    mov rdi, $align
    call @__fol_rt_normalize_align
    test rbx, rbx
    jz .done
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_check_layout
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .failed
.done:
    pop r13
    pop r12
    pop rbx
    ret
.failed:
    mov rsi, rbx
    xor edx, edx
    lea rdi, [rip + @msg_failed]
    call @__fol_rt_fault_i128
    jmp .done
}

// Allocates zeroed runtime state for a power-of-two alignment, aborting when
// the size is unrepresentable or memory is exhausted.
.export fn __fol_rt_own_alloc(size: u64, align: u64) -> ptr {
    push rbx
    mov rbx, $size
    mov rax, $align
    test rbx, rbx
    jz .done
    mov rcx, 0x7fffffffffffffff
    sub rcx, $align
    cmp rbx, rcx
    ja .failed
    mov edx, 1
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .failed
.done:
    pop rbx
    ret
.failed:
    mov rdi, rbx
    call @__fol_rt_out_of_memory
    xor eax, eax
    jmp .done
}

.export fn fol_rt_free(p: ptr, size: u64, align: u64) -> void {
    test $size, $size
    jz .done
    test $p, $p
    jz .done
    push rbx
    mov rbx, $p
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
.done:
    ret
}

.export fn fol_rt_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    mov eax, 1
    mov r8d, eax
    jmp @resized_block
}

// Resizes like fol_rt_realloc, but leaves old bytes in what the block gains.
.export fn __fol_rt_raw_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    xor eax, eax
    mov r8d, eax
    jmp @resized_block
}

fn resized_block(p: ptr, old_size: u64, new_size: u64, align: u64, zero: u64) -> ptr {
    // Small sizes and alignments need no checks.
    lea rax, [$old_size - 1]
    cmp rax, 1048576
    jae .checked
    lea rax, [$new_size - 1]
    cmp rax, 1048576
    jae .checked
    lea rax, [$align - 1]
    cmp rax, 16
    jae .checked
    test rax, $align
    jnz .checked
    test $p, $p
    jz .checked
    push $new_size
    call @__fol_rt_heap_resize
    pop rsi
    test rax, rax
    jz .refused
    ret
.refused:
    xor edx, edx
    lea rdi, [rip + @msg_realloc_failed]
    jmp @__fol_rt_fault_i128
.checked:
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $p
    mov r12, $old_size
    mov r13, $new_size
    mov r15, $zero
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov r14, rax
    test r12, r12
    jz .fresh
    test rbx, rbx
    jz .fresh
    test r13, r13
    jz .release
    mov rdi, r12
    mov rsi, r14
    call @__fol_rt_check_layout
    mov rdi, r13
    mov rsi, r14
    call @__fol_rt_check_layout
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    mov rcx, r14
    mov r8, r15
    call @__fol_rt_heap_resize
    test rax, rax
    jz .failed
    jmp .done
.release:
    mov rdi, rbx
    call @__fol_rt_heap_free
    mov rax, r14
    jmp .done
.fresh:
    mov rdi, r13
    mov rsi, r14
    mov rdx, r15
    call @new_block
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.failed:
    mov rsi, r13
    xor edx, edx
    lea rdi, [rip + @msg_realloc_failed]
    call @__fol_rt_fault_i128
    jmp .done
}

// Grows runtime state like fol_rt_realloc under the rules of
// __fol_rt_own_alloc.
.export fn __fol_rt_own_realloc(p: ptr, old_size: u64, new_size: u64, align: u64) -> ptr {
    push rbx
    mov rbx, $new_size
    test $old_size, $old_size
    jz .fresh
    mov rax, 0x7fffffffffffffff
    sub rax, $align
    cmp rbx, rax
    ja .failed
    mov r8d, 1
    call @__fol_rt_heap_resize
    test rax, rax
    jz .failed
.done:
    pop rbx
    ret
.fresh:
    mov rdi, rbx
    mov rsi, $align
    pop rbx
    jmp @__fol_rt_own_alloc
.failed:
    mov rdi, rbx
    call @__fol_rt_out_of_memory
    xor eax, eax
    jmp .done
}
