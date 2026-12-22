.arch x86_64
.abi sysv64

// Indexes from a key to the rows inserted under it, in insertion order.
//
// Index: +0 table from key to bucket pointer, +8 row size, +16 row align.
// Bucket: +0 rows, +8 row count, +16 capacity, +24 row size.

.section .rodata, align=8
msg_insert_key:
    .ascii "fol runtime fault: null key pointer in rel_index_insert\0"
msg_insert_row:
    .ascii "fol runtime fault: null row pointer in rel_index_insert\0"
msg_contains:
    .ascii "fol runtime fault: null key pointer in rel_index_contains\0"
msg_lookup:
    .ascii "fol runtime fault: null key pointer in rel_index_lookup\0"
msg_row_size:
    .ascii "fol runtime fault: bucket row size mismatch\0"

.section .text, align=16

.export fn fol_rt_rel_index_new(key_size: u64, key_align: u64, cmp_fn: ptr, row_size: u64, row_align: u64) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $key_size
    mov r12, $cmp_fn
    mov r13, $row_size
    mov r14, $row_align
    call @__fol_tab_item_layout
    mov r15, rax
    mov rdi, r13
    mov rsi, r14
    call @__fol_tab_item_layout
    mov r14, rax
    mov rdi, rbx
    mov rsi, r15
    mov edx, 8
    mov ecx, 8
    mov r8, r12
    call @__fol_tab_new
    mov r12, rax
    mov edi, 24
    mov esi, 8
    call @fol_rt_alloc
    mov [rax], r12
    mov [rax + 8], r13
    mov [rax + 16], r14
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rel_index_new_i64_key(row_size: u64, row_align: u64) -> ptr {
    xor eax, eax
    mov rcx, $row_size
    mov r8, $row_align
    mov edi, 8
    mov esi, 8
    xor edx, edx
    jmp @fol_rt_rel_index_new
}

.export fn fol_rt_rel_index_insert(index: ptr, key: ptr, row: ptr) -> void {
    test $index, $index
    jz .ignored
    push rbx; push rbp; push r12; push r13; push r14
    sub rsp, 16
    mov rbx, $index
    mov r12, $key
    mov r13, $row
    mov rbp, [rbx]
    // Null checks precede the checks of either item's dimensions.
    lea rdi, [rip + @msg_insert_key]
    test r12, r12
    jnz .key_given
    cmp qword ptr [rbp + 32], 0
    jne .fault
.key_given:
    lea rdi, [rip + @msg_insert_row]
    test r13, r13
    jnz .row_given
    cmp qword ptr [rbx + 8], 0
    jne .fault
.row_given:
    mov rdi, [rbp + 32]
    mov rsi, [rbp + 40]
    mov rdx, r12
    lea rcx, [rip + @msg_insert_key]
    call @__fol_tab_check_item
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    mov rdx, r13
    lea rcx, [rip + @msg_insert_row]
    call @__fol_tab_check_item
    // A new key receives an empty bucket.
    mov qword ptr [rsp], 0
    mov rdi, rbp
    mov rsi, r12
    mov rdx, rsp
    lea rcx, [rip + @msg_insert_key]
    call @__fol_tab_put
    mov r14, rdx
    test eax, eax
    jz .push
    mov edi, 32
    mov esi, 8
    call @fol_rt_alloc
    mov [r14], rax
    mov r14, rax
    mov rcx, [rbx + 8]
    mov [r14 + 24], rcx
    mov rdi, rcx
    mov rsi, [rbx + 16]
    xor edx, edx
    mov rcx, r14
    call @fol_rt_vec_new
    jmp .append
.push:
    mov r14, [r14]
.append:
    mov rdi, r14
    mov rsi, r13
    mov rdx, [rbx + 8]
    mov rcx, [rbx + 16]
    call @fol_rt_vec_push
.done:
    add rsp, 16
    pop r14; pop r13; pop r12; pop rbp; pop rbx
.ignored:
    ret
.fault:
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_rel_index_contains(index: ptr, key: ptr) -> u8 {
    xor eax, eax
    test $index, $index
    jz .done
    sub rsp, 8
    mov rdi, [rdi]
    lea rdx, [rip + @msg_contains]
    call @__fol_tab_lookup
    mov rax, rcx
    add rsp, 8
.done:
    ret
}

// Returns a key's bucket and stores its row count, or null and zero.
.export fn fol_rt_rel_index_lookup(index: ptr, key: ptr, out_len: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov r12, $out_len
    xor eax, eax
    xor r8d, r8d
    test $index, $index
    jz .store
    mov rbx, [rdi]
    mov rdi, rbx
    lea rdx, [rip + @msg_lookup]
    call @__fol_tab_lookup
    mov rsi, rax
    xor eax, eax
    xor r8d, r8d
    test ecx, ecx
    jz .store
    shl rsi, 5
    add rsi, [rbx + 8]
    mov rsi, [rsi + 24]
    mov rax, [rsi + rdx*8]
    mov r8, [rax + 8]
.store:
    test r12, r12
    jz .done
    mov [r12], r8
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_rel_bucket_get_at(bucket: ptr, pos: i64, row_size: u64, out_row: ptr) -> void {
    xor eax, eax
    test $bucket, $bucket
    jz .out_of_bounds
    mov rax, [rdi + 8]
    cmp $pos, rax
    jae .out_of_bounds
    cmp $row_size, [rdi + 24]
    jne .mismatch
    imul rsi, rdx
    add rsi, [rdi]
    mov rdi, $out_row
    jmp @__fol_tab_copy_out
.out_of_bounds:
    mov rdi, $pos
    mov rsi, rax
    jmp @fol_rt_panic_bounds
.mismatch:
    lea rdi, [rip + @msg_row_size]
    jmp @__fol_rt_fault
}

// Releases every bucket and empties the table.
.export fn fol_rt_rel_index_clear(index: ptr) -> void {
    test $index, $index
    jz .ignored
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $index
    mov r12, [rbx]
    mov r13, [r12 + 16]
    mov r12, [r12 + 8]
.chunk:
    test r13, r13
    jz .empty
    xor r14d, r14d
.bucket:
    mov rbp, [r12 + 24]
    mov rbp, [rbp + r14*8]
    mov rdi, [rbp]
    mov rsi, [rbp + 16]
    imul rsi, [rbx + 8]
    mov rdx, [rbx + 16]
    call @fol_rt_free
    mov rdi, rbp
    call @__fol_rt_heap_free
    inc r14
    cmp r14, [r12]
    jb .bucket
    add r12, 32
    dec r13
    jmp .chunk
.empty:
    mov rdi, [rbx]
    call @__fol_tab_clear
    pop r14; pop r13; pop r12; pop rbp; pop rbx
.ignored:
    ret
}

.export fn fol_rt_rel_index_drop(index: ptr) -> void {
    test $index, $index
    jz .ignored
    push rbx
    mov rbx, $index
    call @fol_rt_rel_index_clear
    mov rdi, [rbx]
    call @__fol_tab_free
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
.ignored:
    ret
}
