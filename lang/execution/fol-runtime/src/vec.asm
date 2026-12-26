.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_capacity:
    .ascii "fol runtime fault: vector capacity overflow\0"
msg_null_push:
    .ascii "fol runtime fault: null element pointer in vec_push\0"
msg_null_insert:
    .ascii "fol runtime fault: null element pointer in vec_insert\0"
msg_insert_bounds:
    .ascii "fol runtime fault: insert index out of bounds: the len is \0"
msg_bounds:
    .ascii "fol runtime fault: index out of bounds: the len is \0"
msg_truncate:
    .ascii "fol runtime fault: truncate count cannot be negative: \0"

// A vector header is +0 pointer, +8 length, +16 capacity.
.section .text, align=16

.export fn fol_rt_vec_new(elem_size: u64, elem_align: u64, initial_cap: u64, out: ptr) -> void {
    test $out, $out
    jz .ignored
    push rbx
    push r12
    push r13
    mov rbx, $out
    mov r12, $elem_size
    mov r13, $initial_cap
    mov rdi, $elem_align
    call @__fol_rt_normalize_align
    test r12, r12
    jz .store
    test r13, r13
    jz .store
    mov rsi, rax
    mov rax, r13
    mul r12
    jo .overflow
    mov rdi, rax
    call @__fol_rt_raw_alloc
.store:
    mov [rbx], rax
    mov qword ptr [rbx + 8], 0
    mov [rbx + 16], r13
.done:
    pop r13
    pop r12
    pop rbx
.ignored:
    ret
.overflow:
    lea rdi, [rip + @msg_capacity]
    call @__fol_rt_fault
    jmp .done
}

// Makes room for a nonzero number of additional elements.
.export fn __fol_rt_vec_grow(vec: ptr, additional: u64, elem_size: u64, elem_align: u64) -> void {
    mov rax, [$vec + 16]
    sub rax, [$vec + 8]
    cmp rax, $additional
    jb .full
    ret
.full:
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $vec
    mov r12, $elem_size
    mov r13, $elem_align
    mov rax, [rbx + 8]
    add rax, $additional
    jc .overflow
    mov r14, [rbx + 16]
    test r12, r12
    jnz .sized
    mov [rbx + 16], rax
    jmp .done
.sized:
    // The new capacity is max(2 * capacity, needed, 4), and at least 16 bytes.
    mov r15, r14
    add r15, r15
    jnc .doubled
    mov r15, -1
.doubled:
    cmp r15, rax
    cmovb r15, rax
    mov eax, 4
    cmp r12, 2
    ja .least
    lea rcx, [r12*8]
    mov eax, 24
    sub rax, rcx
.least:
    cmp r15, rax
    cmovb r15, rax
    mov rax, r14
    mul r12
    jo .overflow
    mov rsi, rax
    mov rax, r15
    mul r12
    jo .overflow
    mov rdi, [rbx]
    test r14, r14
    jz .fresh
    test rdi, rdi
    jz .fresh
    mov rdx, rax
    mov rcx, r13
    call @__fol_rt_raw_realloc
    jmp .store
.fresh:
    mov rdi, rax
    mov rsi, r13
    call @__fol_rt_raw_alloc
.store:
    mov [rbx], rax
    mov [rbx + 16], r15
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.overflow:
    lea rdi, [rip + @msg_capacity]
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_vec_reserve(vec: ptr, additional: i64, elem_size: u64, elem_align: u64) -> void {
    test $vec, $vec
    jz .done
    test $additional, $additional
    jle .done
    jmp @__fol_rt_vec_grow
.done:
    ret
}

.export fn fol_rt_vec_push(vec: ptr, elem: ptr, elem_size: u64, elem_align: u64) -> void {
    test $vec, $vec
    jz .ignored
    push rbx
    push r12
    push r13
    mov rbx, $vec
    mov r12, $elem
    mov r13, $elem_size
    mov rax, [rbx + 8]
    cmp rax, [rbx + 16]
    jb .has_room
    mov esi, 1
    call @__fol_rt_vec_grow
.has_room:
    test r13, r13
    jz .count
    test r12, r12
    jz .null_elem
    mov rdi, [rbx + 8]
    imul rdi, r13
    add rdi, [rbx]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
.count:
    inc qword ptr [rbx + 8]
.done:
    pop r13
    pop r12
    pop rbx
.ignored:
    ret
.null_elem:
    lea rdi, [rip + @msg_null_push]
    call @__fol_rt_fault
    jmp .done
}

// Appends a row of runtime state to a vector of rows of size bytes, aborting
// when memory is exhausted.
.export fn __fol_rt_own_push(vec: ptr, row: ptr, size: u64, align: u64) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $vec
    mov r12, $row
    mov r13, $size
    mov r14, [rbx + 16]
    cmp [rbx + 8], r14
    jb .has_room
    mov rdi, [rbx]
    mov rsi, r14
    imul rsi, r13
    add r14, r14
    mov eax, 4
    cmovz r14, rax
    mov rdx, r14
    imul rdx, r13
    call @__fol_rt_own_realloc
    mov [rbx], rax
    mov [rbx + 16], r14
.has_room:
    mov rdi, [rbx + 8]
    imul rdi, r13
    add rdi, [rbx]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    inc qword ptr [rbx + 8]
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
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
    jz .popped
    test $out_elem, $out_elem
    jz .popped
    imul rax, $elem_size
    add rax, [$vec]
    mov rdi, $out_elem
    mov rsi, rax
    sub rsp, 8
    call @__fol_rt_move
    add rsp, 8
.popped:
    mov eax, 1
    ret
.empty:
    xor eax, eax
    ret
}

.export fn fol_rt_vec_insert(vec: ptr, idx: i64, elem: ptr, elem_size: u64, elem_align: u64) -> void {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $vec
    test rbx, rbx
    jz .done
    mov r12, $idx
    mov r13, $elem
    mov r14, $elem_size
    test r12, r12
    js .out_of_bounds
    cmp r12, [rbx + 8]
    ja .out_of_bounds
    mov rdx, r14
    mov rcx, r8
    mov esi, 1
    call @__fol_rt_vec_grow
    test r14, r14
    jz .count
    test r13, r13
    jz .null_elem
    // Shift the tail up by one element, then fill the slot.
    mov rbp, r12
    imul rbp, r14
    add rbp, [rbx]
    mov rdx, [rbx + 8]
    sub rdx, r12
    imul rdx, r14
    lea rdi, [rbp + r14]
    mov rsi, rbp
    call @__fol_rt_move
    mov rdi, rbp
    mov rsi, r13
    mov rdx, r14
    call @__fol_rt_move
.count:
    inc qword ptr [rbx + 8]
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.out_of_bounds:
    lea rdi, [rip + @msg_insert_bounds]
    mov rsi, [rbx + 8]
    mov rdx, r12
    call @__fol_rt_fault_index
    jmp .done
.null_elem:
    lea rdi, [rip + @msg_null_insert]
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_vec_remove(vec: ptr, idx: i64, out_elem: ptr, elem_size: u64) -> void {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $vec
    test rbx, rbx
    jz .done
    mov r12, $idx
    mov r13, $out_elem
    mov r14, $elem_size
    cmp r12, [rbx + 8]
    jae .out_of_bounds
    mov rbp, r12
    imul rbp, r14
    add rbp, [rbx]
    test r14, r14
    jz .count
    test r13, r13
    jz .close
    mov rdi, r13
    mov rsi, rbp
    mov rdx, r14
    call @__fol_rt_move
.close:
    // Shift the tail down over the removed slot.
    mov rdx, [rbx + 8]
    sub rdx, r12
    dec rdx
    imul rdx, r14
    mov rdi, rbp
    lea rsi, [rbp + r14]
    call @__fol_rt_move
.count:
    dec qword ptr [rbx + 8]
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.out_of_bounds:
    lea rdi, [rip + @msg_bounds]
    mov rsi, [rbx + 8]
    mov rdx, r12
    call @__fol_rt_fault_index
    jmp .done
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
    test $new_len, $new_len
    js .negative
    cmp $new_len, [$vec + 8]
    jae .done
    mov [$vec + 8], $new_len
.done:
    ret
.negative:
    mov rdx, -1
    lea rdi, [rip + @msg_truncate]
    jmp @__fol_rt_fault_i128
}

.export fn fol_rt_vec_swap(vec: ptr, a: i64, b: i64, elem_size: u64) -> void {
    test $vec, $vec
    jz .done
    mov rax, $b
    cmp $a, [$vec + 8]
    jae .left_out
    cmp rax, [$vec + 8]
    jae .right_out
    cmp $a, rax
    je .done
    test $elem_size, $elem_size
    jz .done
    imul rsi, $elem_size
    imul rax, $elem_size
    mov rdi, [$vec]
    add rsi, rdi
    add rdi, rax
    mov rdx, $elem_size
    jmp @__fol_rt_swap
.done:
    ret
.left_out:
    mov rax, $a
.right_out:
    mov rsi, [$vec + 8]
    mov rdx, rax
    lea rdi, [rip + @msg_bounds]
    jmp @__fol_rt_fault_index
}

// Resolves a slice bound: negative counts from the end, clamped to 0..=len.
fn __fol_rt_slice_bound(bound: i64, len: u64) -> u64 {
    mov rax, $bound
    test rax, rax
    js .from_end
    cmp rax, $len
    cmova rax, $len
    ret
.from_end:
    add rax, $len
    jc .done
    xor eax, eax
.done:
    ret
}

// Builds the slice in a local header so out may alias the source vector.
.export fn fol_rt_vec_slice(vec: ptr, start: i64, end: i64, elem_size: u64, elem_align: u64, out: ptr) -> void {
    test $out, $out
    jz .ignored
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rbp, $elem_size
    mov [rsp + 24], $elem_align
    mov r15, $out
    test $vec, $vec
    jz .no_source
    mov rbx, [$vec]
    mov r12, [$vec + 8]
    mov r14, $end
    mov rdi, $start
    mov rsi, r12
    call @__fol_rt_slice_bound
    mov r13, rax
    mov rdi, r14
    mov rsi, r12
    call @__fol_rt_slice_bound
    xor r14, r14
    sub rax, r13
    cmovae r14, rax
    mov rdi, rbp
    mov rsi, [rsp + 24]
    mov rdx, r14
    mov rcx, rsp
    call @fol_rt_vec_new
    mov rdi, [rsp]
    mov rsi, r13
    imul rsi, rbp
    add rsi, rbx
    mov rdx, r14
    imul rdx, rbp
    call @__fol_rt_move
    mov rax, [rsp]
    mov [r15], rax
    mov [r15 + 8], r14
    mov rax, [rsp + 16]
    mov [r15 + 16], rax
    jmp .done
.no_source:
    mov rdi, rbp
    mov rsi, [rsp + 24]
    xor edx, edx
    mov rcx, r15
    call @fol_rt_vec_new
.done:
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
.ignored:
    ret
}

.export fn fol_rt_vec_sort_i64(vec: ptr) -> void {
    xor esi, esi
    jmp @__fol_rt_vec_sort
}

.export fn fol_rt_vec_sort_u64(vec: ptr) -> void {
    mov esi, 1
    jmp @__fol_rt_vec_sort
}

.export fn fol_rt_vec_sort_f64(vec: ptr) -> void {
    mov esi, 2
    jmp @__fol_rt_vec_sort
}

// Stable merge sort of elements that order(a, b) compares by address.
// Stack: +0 runs, +8 room, +16 bytes, +24 run length, +32 order, +40 data,
// +48 spare block, +56 offset of the pair being merged.
.export fn fol_rt_vec_sort_by(vec: ptr, size: u64, order: ptr) -> void {
    test $vec, $vec
    jz .ignored
    test $size, $size
    jz .ignored
    cmp qword ptr [$vec + 8], 1
    jbe .ignored
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 72
    mov r15, $size
    mov [rsp + 32], $order
    mov [rsp + 24], $size
    mov rax, [$vec]
    mov [rsp], rax
    mov [rsp + 40], rax
    mov rdi, [$vec + 8]
    imul rdi, r15
    mov [rsp + 16], rdi
    mov esi, 16
    call @__fol_rt_raw_alloc
    mov [rsp + 8], rax
    mov [rsp + 48], rax
.pass:
    mov rax, [rsp + 24]
    cmp rax, [rsp + 16]
    jae .sorted
    xor eax, eax
.pair:
    // Two runs: rbx to r12 and rbp to r13, merged at r14.
    mov [rsp + 56], rax
    mov rcx, [rsp + 16]
    mov rdx, [rsp + 24]
    mov rbx, [rsp]
    mov r14, [rsp + 8]
    add r14, rax
    lea r12, [rax + rdx]
    cmp r12, rcx
    cmova r12, rcx
    lea r13, [r12 + rdx]
    cmp r13, rcx
    cmova r13, rcx
    add r12, rbx
    add r13, rbx
    add rbx, rax
    mov rbp, r12
.merge:
    cmp rbp, r13
    jae .rest_left
    cmp rbx, r12
    jae .rest_right
    mov rdi, rbx
    mov rsi, rbp
    call qword ptr [rsp + 32]
    test eax, eax
    jg .right
    mov rsi, rbx
    add rbx, r15
    jmp .place
.right:
    mov rsi, rbp
    add rbp, r15
.place:
    mov rdi, r14
    mov rdx, r15
    call @__fol_rt_move
    add r14, r15
    jmp .merge
.rest_left:
    mov rsi, rbx
    mov rdx, r12
    sub rdx, rbx
    jmp .rest
.rest_right:
    mov rsi, rbp
    mov rdx, r13
    sub rdx, rbp
.rest:
    mov rdi, r14
    call @__fol_rt_move
    mov rax, [rsp + 24]
    add rax, rax
    add rax, [rsp + 56]
    cmp rax, [rsp + 16]
    jb .pair
    mov rax, [rsp]
    mov rcx, [rsp + 8]
    mov [rsp], rcx
    mov [rsp + 8], rax
    shl qword ptr [rsp + 24], 1
    jmp .pass
.sorted:
    mov rdi, [rsp + 40]
    mov rsi, [rsp]
    cmp rdi, rsi
    je .release
    mov rdx, [rsp + 16]
    call @__fol_rt_move
.release:
    mov rdi, [rsp + 48]
    call @__fol_rt_heap_free
    add rsp, 72
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
.ignored:
    ret
}

// Maps an 8-byte element in rax to an unsigned sort key in rax. Mode in r15:
// 0 signed, 1 unsigned, 2 float with equal zeros and NaNs last. Clobbers r10.
fn __fol_rt_sort_key(elem: u64) -> u64 {
    cmp r15d, 1
    je .done
    jb .flip
    mov r10, rax
    add r10, r10
    jz .zero
    push rcx
    mov rcx, 0xffe0000000000000
    cmp r10, rcx
    pop rcx
    ja .nan
    test rax, rax
    jns .flip
    not rax
    ret
.nan:
    mov rax, -1
    ret
.zero:
    xor eax, eax
.flip:
    btc rax, 63
.done:
    ret
}

// Stable sort of 8-byte elements: insertion sort for short vectors, else a
// least-significant-digit radix sort over the keys that skips uniform digits.
.export fn __fol_rt_vec_sort(vec: ptr, mode: u64) -> void {
    test $vec, $vec
    jz .ignored
    cmp qword ptr [$vec + 8], 1
    jbe .ignored
    cmp qword ptr [$vec], 0
    je .ignored
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 2072
    mov rbx, [$vec]
    mov r12, [$vec + 8]
    mov r15, $mode
    cmp r12, 48
    ja .radix
    mov r13d, 1
.insert_next:
    mov r14, [rbx + r13*8]
    mov rax, r14
    call @__fol_rt_sort_key
    mov rdx, rax
    mov rsi, r13
.insert_shift:
    mov rax, [rbx + rsi*8 - 8]
    mov rdi, rax
    call @__fol_rt_sort_key
    cmp rax, rdx
    jbe .insert_place
    mov [rbx + rsi*8], rdi
    dec rsi
    jnz .insert_shift
.insert_place:
    mov [rbx + rsi*8], r14
    inc r13
    cmp r13, r12
    jb .insert_next
    jmp .done
.radix:
    // Find the bits that differ between keys, and whether the keys rise.
    mov rax, [rbx]
    call @__fol_rt_sort_key
    mov r8, rax
    mov rdx, rax
    xor r14d, r14d
    xor edi, edi
    mov esi, 1
.scan:
    mov rax, [rbx + rsi*8]
    call @__fol_rt_sort_key
    xor r9d, r9d
    cmp rax, rdx
    setb r9b
    or edi, r9d
    mov rdx, rax
    xor rax, r8
    or r14, rax
    inc rsi
    cmp rsi, r12
    jb .scan
    test edi, edi
    jz .done
    mov [rsp + 2048], rbx
    mov rdi, r12
    shl rdi, 3
    mov esi, 8
    call @__fol_rt_raw_alloc
    mov rbp, rax
    mov [rsp + 2056], rax
    xor r13d, r13d
.pass:
    // Count the current digit of every key.
    mov ecx, r13d
    mov rax, r14
    shr rax, cl
    test al, al
    jz .pass_done
    mov rdi, rsp
    mov esi, 2048
    call @__fol_rt_zero
    xor esi, esi
    mov ecx, r13d
.count:
    mov rax, [rbx + rsi*8]
    call @__fol_rt_sort_key
    shr rax, cl
    movzx eax, al
    inc qword ptr [rsp + rax*8]
    inc rsi
    cmp rsi, r12
    jb .count
    // Turn counts into starting positions.
    xor eax, eax
    xor edx, edx
.offsets:
    mov rdi, [rsp + rax*8]
    mov [rsp + rax*8], rdx
    add rdx, rdi
    inc eax
    cmp eax, 256
    jb .offsets
    xor esi, esi
.scatter:
    mov rdi, [rbx + rsi*8]
    mov rax, rdi
    call @__fol_rt_sort_key
    shr rax, cl
    movzx eax, al
    mov rdx, [rsp + rax*8]
    inc qword ptr [rsp + rax*8]
    mov [rbp + rdx*8], rdi
    inc rsi
    cmp rsi, r12
    jb .scatter
    xchg rbx, rbp
.pass_done:
    add r13d, 8
    cmp r13d, 64
    jb .pass
    mov rdi, [rsp + 2048]
    cmp rdi, rbx
    je .release
    mov rsi, rbx
    mov rdx, r12
    shl rdx, 3
    call @__fol_rt_move
.release:
    mov rdi, [rsp + 2056]
    call @__fol_rt_heap_free
.done:
    add rsp, 2072
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
.ignored:
    ret
}
