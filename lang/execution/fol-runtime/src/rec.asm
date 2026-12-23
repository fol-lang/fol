.arch x86_64
.abi sysv64

// Semi-naive recursive relations and the completed relation they become.
//
// Generic recursion: +0 zero, +8 stable, +16 recent and +24 next tables.
// Pair recursion: +0 one, +8 stable and +40 recent pair sets, +72 next,
//   +96 stable order and +120 recent order vectors, +144 stable order stale.
// Pair set: +0 control bytes or null, +8 bucket mask, +16 free slots before
//   growth, +24 length. Bucket pairs follow the control bytes.
// Relation: +0 one for pairs, +8 table.

.section .rodata, align=8
msg_rec_insert:
    .ascii "fol runtime fault: null row pointer in rec_insert\0"
msg_rec_contains:
    .ascii "fol runtime fault: null row pointer in rec_contains\0"
msg_rec_stable_has:
    .ascii "fol runtime fault: null row pointer in rec_stable_has\0"
msg_rec_recent_has:
    .ascii "fol runtime fault: null row pointer in rec_recent_has\0"
msg_rel_has:
    .ascii "fol runtime fault: null row pointer in rel_has\0"

.section .text, align=16

// Orders two unaligned pairs of signed 64-bit integers lexicographically.
.export fn __fol_cmp_i64_pair(a: ptr, b: ptr) -> i32 {
    mov rcx, [rdi]
    cmp rcx, [rsi]
    jne .ordered
    mov rcx, [rdi + 8]
    cmp rcx, [rsi + 8]
.ordered:
    setg al
    setl cl
    sub al, cl
    movsx eax, al
    ret
}

// Hashes the pair in r10, r11 to rax with two multiply-rotate rounds.
fn __fol_pair_hash() -> u64 {
    mov rax, 0x517cc1b727220a95
    mov rcx, rax
    imul rax, r10
    rol rax, 5
    xor rax, r11
    imul rax, rcx
    ret
}

// Returns the first free bucket on a hash's probe sequence, which advances by
// growing multiples of 16 control bytes.
fn __fol_pair_slot(set: ptr, hash: u64) -> u64 {
    mov r8, [rdi]
    mov r9, [rdi + 8]
    and rsi, r9
    xor edx, edx
.probe:
    movdqu xmm0, [r8 + rsi]
    pmovmskb eax, xmm0
    test eax, eax
    jnz .found
    add rdx, 16
    add rsi, rdx
    and rsi, r9
    jmp .probe
.found:
    bsf eax, eax
    add rax, rsi
    and rax, r9
    // A table below 16 buckets can wrap onto a full bucket.
    cmp byte ptr [r8 + rax], 0
    jl .done
    movdqu xmm0, [r8]
    pmovmskb eax, xmm0
    bsf eax, eax
.done:
    ret
}

// Stores the pair in r10, r11 in a free bucket and mirrors its control byte.
fn __fol_pair_place(set: ptr, hash: u64) -> void {
    push rbx
    mov rbx, $hash
    call @__fol_pair_slot
    shr rbx, 57
    mov byte ptr [r8 + rax], bl
    lea rcx, [rax - 16]
    and rcx, r9
    add rcx, r8
    mov byte ptr [rcx + 16], bl
    lea rcx, [r8 + r9 + 17]
    shl rax, 4
    add rcx, 15
    and rcx, -16
    mov [rcx + rax], r10
    mov [rcx + rax + 8], r11
    dec qword ptr [rdi + 16]
    inc qword ptr [rdi + 24]
    pop rbx
    ret
}

// Reports whether a set holds the pair in r10, r11.
fn __fol_pair_has(set: ptr) -> u8 {
    push rbx
    cmp qword ptr [rdi + 24], 0
    je .absent
    call @__fol_pair_hash
    mov r8, [rdi]
    mov r9, [rdi + 8]
    lea rsi, [r8 + r9 + 32]
    and rsi, -16
    // Broadcast the hash's top seven bits to compare control bytes.
    mov rcx, rax
    shr rcx, 57
    mov rdx, 0x0101010101010101
    imul rcx, rdx
    movq xmm1, rcx
    pshufd xmm1, xmm1, 0x44
    pcmpeqd xmm3, xmm3
    and rax, r9
    xor edx, edx
.probe:
    movdqu xmm0, [r8 + rax]
    movdqa xmm2, xmm0
    pcmpeqb xmm2, xmm1
    pmovmskb ebx, xmm2
.candidate:
    test ebx, ebx
    jz .group_end
    bsf ecx, ebx
    lea edi, [rbx - 1]
    and ebx, edi
    add rcx, rax
    and rcx, r9
    shl rcx, 4
    cmp [rsi + rcx], r10
    jne .candidate
    cmp [rsi + rcx + 8], r11
    jne .candidate
    mov eax, 1
    pop rbx
    ret
.group_end:
    pcmpeqb xmm0, xmm3
    pmovmskb ecx, xmm0
    test ecx, ecx
    jnz .absent
    add rdx, 16
    add rax, rdx
    and rax, r9
    jmp .probe
.absent:
    xor eax, eax
    pop rbx
    ret
}

// Calls fn(ctx, set) with each pair in r10, r11 in bucket order, stopping when
// the set's length is exhausted.
fn __fol_pair_each(set: ptr, visit: ptr, ctx: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov r15, $visit
    mov [rsp], $ctx
    mov r14, [rdi + 24]
    mov rbx, [rdi]
    mov rax, [rdi + 8]
    lea rbp, [rbx + rax + 32]
    and rbp, -16
    test r14, r14
    jz .done
.group:
    movdqu xmm0, [rbx]
    pmovmskb r12d, xmm0
    xor r12d, 0xffff
.bucket:
    test r12d, r12d
    jz .group_end
    bsf eax, r12d
    lea ecx, [r12 - 1]
    and r12d, ecx
    shl rax, 4
    mov r10, [rbp + rax]
    mov r11, [rbp + rax + 8]
    mov rdi, [rsp]
    call r15
    dec r14
    jnz .bucket
    jmp .done
.group_end:
    add rbx, 16
    add rbp, 256
    jmp .group
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Releases a set's buckets.
fn __fol_pair_release(set: ptr) -> void {
    mov rdi, [rdi]
    test rdi, rdi
    jz .done
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Rehashes a set so it can take additional pairs: at least one more than its
// present limit, in the power of two buckets that stays at most 7/8 full.
fn __fol_pair_grow(set: ptr, additional: u64) -> void {
    push rbx; push rbp; push r12
    sub rsp, 48
    mov rbx, $set
    mov [rsp + 32], r10
    mov [rsp + 40], r11
    // Present limit: the mask itself below 8 buckets, else 7/8 of them.
    mov rax, [rbx + 8]
    cmp rax, 8
    jb .limited
    inc rax
    shr rax, 3
    imul rax, rax, 7
.limited:
    inc rax
    add rsi, [rbx + 24]
    cmp rax, rsi
    cmovb rax, rsi
    mov r12d, 4
    cmp rax, 4
    jb .sized
    mov r12d, 8
    cmp rax, 8
    jb .sized
    mov r12d, 16
    cmp rax, 15
    jb .sized
    shl rax, 3
    xor edx, edx
    mov ecx, 7
    div rcx
    dec rax
    bsr rcx, rax
    mov r12d, 2
    shl r12, cl
.sized:
    // Lay out the control bytes with a 16-byte mirror, then the pairs.
    lea rdi, [r12 + 31]
    and rdi, -16
    mov rax, r12
    shl rax, 4
    add rdi, rax
    mov esi, 16
    call @__fol_rt_own_alloc
    mov [rsp], rax
    lea rcx, [r12 - 1]
    mov [rsp + 8], rcx
    mov rdx, r12
    shr rdx, 3
    imul rdx, rdx, 7
    cmp rcx, 8
    cmovb rdx, rcx
    mov [rsp + 16], rdx
    mov qword ptr [rsp + 24], 0
    mov rdi, rax
    lea rcx, [r12 + 16]
    mov eax, 255
    // rep stosb
    .byte 0xf3, 0xaa
    mov rdi, rbx
    lea rsi, [rip + @__fol_pair_rehash]
    mov rdx, rsp
    call @__fol_pair_each
    mov rdi, rbx
    call @__fol_pair_release
    movdqu xmm0, [rsp]
    movdqu xmm1, [rsp + 16]
    movdqu [rbx], xmm0
    movdqu [rbx + 16], xmm1
    mov r10, [rsp + 32]
    mov r11, [rsp + 40]
    add rsp, 48
    pop r12; pop rbp; pop rbx
    ret
}

fn __fol_pair_rehash(set: ptr) -> void {
    sub rsp, 8
    call @__fol_pair_hash
    mov rsi, rax
    call @__fol_pair_place
    add rsp, 8
    ret
}

// Adds the pair in r10, r11 and returns 1 unless it was present. A full set
// grows before the lookup.
fn __fol_pair_insert(set: ptr) -> u8 {
    push rbx
    mov rbx, $set
    cmp qword ptr [rbx + 16], 0
    jne .has_room
    mov esi, 1
    call @__fol_pair_grow
.has_room:
    mov rdi, rbx
    call @__fol_pair_has
    test al, al
    jnz .present
    call @__fol_pair_hash
    mov rdi, rbx
    mov rsi, rax
    call @__fol_pair_place
    mov eax, 1
    pop rbx
    ret
.present:
    xor eax, eax
    pop rbx
    ret
}

// Moves every pair of src into dst, reserving the whole count for an empty dst
// and half of it otherwise, and leaves src empty with its buckets.
fn __fol_pair_absorb(dst: ptr, src: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $dst
    mov r12, $src
    mov rsi, [r12 + 24]
    cmp qword ptr [rbx + 24], 0
    je .reserve
    inc rsi
    shr rsi, 1
.reserve:
    cmp rsi, [rbx + 16]
    jbe .move
    call @__fol_pair_grow
.move:
    mov rdi, r12
    lea rsi, [rip + @__fol_pair_insert]
    mov rdx, rbx
    call @__fol_pair_each
    mov rdi, [r12]
    mov qword ptr [r12 + 24], 0
    test rdi, rdi
    jz .done
    mov rcx, [r12 + 8]
    mov rdx, rcx
    cmp rcx, 8
    jb .limited
    inc rdx
    shr rdx, 3
    imul rdx, rdx, 7
.limited:
    mov [r12 + 16], rdx
    add rcx, 17
    mov eax, 255
    // rep stosb
    .byte 0xf3, 0xaa
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Appends the pair in r10, r11 to a vector, preserving the pair.
fn __fol_pair_push(vec: ptr) -> void {
    sub rsp, 24
    mov [rsp], r10
    mov [rsp + 8], r11
    mov rsi, rsp
    mov edx, 16
    mov ecx, 8
    call @__fol_rt_own_push
    mov r10, [rsp]
    mov r11, [rsp + 8]
    add rsp, 24
    ret
}

// Adds the pair in r10, r11 to an ordered table.
fn __fol_pair_to_table(tab: ptr) -> void {
    sub rsp, 24
    mov [rsp], r10
    mov [rsp + 8], r11
    mov rsi, rsp
    xor edx, edx
    call @__fol_tab_insert
    add rsp, 24
    ret
}

// Loads a row argument into r10, r11, faulting when it is null.
fn __fol_pair_load(row: ptr, null_msg: ptr) -> void {
    test $row, $row
    jz .null
    mov r10, [rdi]
    mov r11, [rdi + 8]
    ret
.null:
    mov rdi, $null_msg
    jmp @__fol_rt_fault
}

.export fn fol_rt_rec_new(row_size: u64, row_align: u64, cmp_fn: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $row_size
    mov r12, $cmp_fn
    call @__fol_tab_item_layout
    mov r13, rax
    mov edi, 32
    mov esi, 8
    call @__fol_rt_own_alloc
    mov r14, rax
    mov r15d, 1
.table:
    mov rdi, rbx
    mov rsi, r13
    xor edx, edx
    mov ecx, 1
    mov r8, r12
    call @__fol_tab_new
    mov [r14 + r15*8], rax
    inc r15d
    cmp r15d, 4
    jb .table
    mov rax, r14
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rec_new_i64_pair() -> ptr {
    sub rsp, 8
    mov edi, 152
    mov esi, 8
    call @__fol_rt_own_alloc
    mov qword ptr [rax], 1
    add rsp, 8
    ret
}

.export fn fol_rt_rec_insert(rec: ptr, row: ptr) -> void {
    test $rec, $rec
    jz .ignored
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $rec
    mov r12, $row
    lea rdx, [rip + @msg_rec_insert]
    mov ecx, 3
    call @__fol_rec_member
    test eax, eax
    jnz .done
    cmp qword ptr [rbx], 0
    jne .pair
    mov rdi, [rbx + 24]
    mov rsi, r12
    xor edx, edx
    lea rcx, [rip + @msg_rec_insert]
    call @__fol_tab_put
    jmp .done
.pair:
    lea rdi, [rbx + 72]
    call @__fol_pair_push
.done:
    add rsp, 8
    pop r12
    pop rbx
.ignored:
    ret
}

// Tests a row against the stable (mask bit 0) and recent (bit 1) rows. A pair
// row is left in r10, r11.
fn __fol_rec_member(rec: ptr, row: ptr, null_msg: ptr, mask: u64) -> u8 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, $rec
    mov r12, $row
    mov r13, $null_msg
    mov r14, $mask
    cmp qword ptr [rbx], 0
    jne .pair
    test r14d, 1
    jz .generic_recent
    mov rdi, [rbx + 8]
    mov rsi, r12
    mov rdx, r13
    call @__fol_tab_lookup
    test ecx, ecx
    jnz .present
.generic_recent:
    test r14d, 2
    jz .absent
    mov rdi, [rbx + 16]
    mov rsi, r12
    mov rdx, r13
    call @__fol_tab_lookup
    test ecx, ecx
    jnz .present
    jmp .absent
.pair:
    mov rdi, r12
    mov rsi, r13
    call @__fol_pair_load
    test r14d, 1
    jz .pair_recent
    lea rdi, [rbx + 8]
    call @__fol_pair_has
    test al, al
    jnz .present
.pair_recent:
    test r14d, 2
    jz .absent
    lea rdi, [rbx + 40]
    call @__fol_pair_has
    test al, al
    jnz .present
.absent:
    xor eax, eax
    jmp .done
.present:
    mov eax, 1
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rec_contains(rec: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rec, $rec
    jz .done
    lea rdx, [rip + @msg_rec_contains]
    mov ecx, 3
    jmp @__fol_rec_member
.done:
    ret
}

.export fn fol_rt_rec_stable_has(rec: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rec, $rec
    jz .done
    lea rdx, [rip + @msg_rec_stable_has]
    mov ecx, 1
    jmp @__fol_rec_member
.done:
    ret
}

.export fn fol_rt_rec_recent_has(rec: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rec, $rec
    jz .done
    lea rdx, [rip + @msg_rec_recent_has]
    mov ecx, 2
    jmp @__fol_rec_member
.done:
    ret
}

// Folds recent rows into stable ones and promotes the next rows to recent.
// Returns 1 while recent rows remain.
.export fn fol_rt_rec_advance(rec: ptr) -> u8 {
    push rbx; push r12; push r13
    mov rbx, $rec
    xor eax, eax
    test rbx, rbx
    jz .done
    cmp qword ptr [rbx], 0
    jne .pair
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    call @__fol_tab_merge
    mov [rbx + 8], rax
    mov r12, rax
    mov rax, [rbx + 24]
    mov [rbx + 16], rax
    mov rdi, [r12 + 32]
    mov rsi, [r12 + 40]
    xor edx, edx
    mov ecx, 1
    mov r8, [r12 + 80]
    call @__fol_tab_new
    mov [rbx + 24], rax
    mov rcx, [rbx + 16]
    xor eax, eax
    cmp qword ptr [rcx], 0
    setne al
    jmp .done
.pair:
    cmp qword ptr [rbx + 64], 0
    je .promote
    mov rax, [rbx + 32]
    cmp rax, [rbx + 64]
    jae .absorb
    lea rdi, [rbx + 8]
    lea rsi, [rbx + 40]
    mov edx, 32
    call @__fol_rt_swap
.absorb:
    lea rdi, [rbx + 8]
    lea rsi, [rbx + 40]
    call @__fol_pair_absorb
    mov qword ptr [rbx + 144], 1
.promote:
    // Keep first occurrences of next rows in arrival order.
    mov qword ptr [rbx + 128], 0
    mov r12, [rbx + 72]
    mov r13, [rbx + 80]
.next:
    test r13, r13
    jz .promoted
    mov r10, [r12]
    mov r11, [r12 + 8]
    lea rdi, [rbx + 8]
    call @__fol_pair_has
    test al, al
    jnz .skip
    lea rdi, [rbx + 40]
    call @__fol_pair_insert
    test al, al
    jz .skip
    lea rdi, [rbx + 120]
    call @__fol_pair_push
.skip:
    add r12, 16
    dec r13
    jmp .next
.promoted:
    mov qword ptr [rbx + 80], 0
    xor eax, eax
    cmp qword ptr [rbx + 64], 0
    setne al
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rec_stable_len(rec: ptr) -> i64 {
    xor eax, eax
    test $rec, $rec
    jz .done
    mov rax, [rdi + 32]
    cmp qword ptr [rdi], 0
    jne .done
    mov rax, [rdi + 8]
    mov rax, [rax]
.done:
    ret
}

.export fn fol_rt_rec_recent_len(rec: ptr) -> i64 {
    xor eax, eax
    test $rec, $rec
    jz .done
    mov rax, [rdi + 64]
    cmp qword ptr [rdi], 0
    jne .done
    mov rax, [rdi + 16]
    mov rax, [rax]
.done:
    ret
}

.export fn fol_rt_rec_stable_get_at(rec: ptr, idx: i64, out_row: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, $rec
    mov r12, $idx
    mov r13, $out_row
    xor eax, eax
    test rbx, rbx
    jz .out_of_bounds
    cmp qword ptr [rbx], 0
    je .generic
    mov rax, [rbx + 32]
    cmp r12, rax
    jae .out_of_bounds
    cmp qword ptr [rbx + 144], 0
    je .ordered
    // Rebuild the positional order from the set's bucket order.
    mov qword ptr [rbx + 104], 0
    lea rdi, [rbx + 8]
    lea rsi, [rip + @__fol_pair_push]
    lea rdx, [rbx + 96]
    call @__fol_pair_each
    mov qword ptr [rbx + 144], 0
.ordered:
    mov rsi, r12
    shl rsi, 4
    add rsi, [rbx + 96]
    mov rdi, r13
    mov edx, 16
    call @__fol_tab_copy_out
    jmp .done
.generic:
    mov rdi, [rbx + 8]
    mov rsi, r12
    mov rdx, r13
    call @fol_rt_set_get_at
    jmp .done
.out_of_bounds:
    mov rdi, r12
    mov rsi, rax
    call @fol_rt_panic_bounds
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rec_recent_get_at(rec: ptr, idx: i64, out_row: ptr) -> void {
    xor eax, eax
    test $rec, $rec
    jz .out_of_bounds
    cmp qword ptr [rdi], 0
    je .generic
    mov rax, [rdi + 128]
    cmp $idx, rax
    jae .out_of_bounds
    shl rsi, 4
    add rsi, [rdi + 120]
    mov rdi, $out_row
    mov edx, 16
    jmp @__fol_tab_copy_out
.generic:
    mov rdi, [rdi + 16]
    jmp @fol_rt_set_get_at
.out_of_bounds:
    mov rdi, $idx
    mov rsi, rax
    jmp @fol_rt_panic_bounds
}

// Consumes a recursion and returns the relation of all its rows.
.export fn fol_rt_rec_complete(rec: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $rec
    xor eax, eax
    test rbx, rbx
    jz .done
    cmp qword ptr [rbx], 0
    jne .pair
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    call @__fol_tab_merge
    mov rdi, rax
    mov rsi, [rbx + 24]
    call @__fol_tab_merge
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_heap_free
    xor r13d, r13d
    jmp .wrap
.pair:
    mov edi, 16
    mov esi, 8
    xor edx, edx
    mov ecx, 1
    lea r8, [rip + @__fol_cmp_i64_pair]
    call @__fol_tab_new
    mov r12, rax
    lea rdi, [rbx + 8]
    lea rsi, [rip + @__fol_pair_to_table]
    mov rdx, r12
    call @__fol_pair_each
    lea rdi, [rbx + 40]
    lea rsi, [rip + @__fol_pair_to_table]
    mov rdx, r12
    call @__fol_pair_each
    mov r13, [rbx + 80]
.next:
    test r13, r13
    jz .release
    dec r13
    mov rsi, r13
    shl rsi, 4
    add rsi, [rbx + 72]
    mov rdi, r12
    xor edx, edx
    call @__fol_tab_insert
    jmp .next
.release:
    mov rdi, rbx
    call @fol_rt_rec_drop
    mov r13d, 1
.wrap:
    mov edi, 16
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [rax], r13
    mov [rax + 8], r12
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_rec_drop(rec: ptr) -> void {
    test $rec, $rec
    jz .ignored
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $rec
    cmp qword ptr [rbx], 0
    jne .pair
    mov rdi, [rbx + 8]
    call @__fol_tab_free
    mov rdi, [rbx + 16]
    call @__fol_tab_free
    mov rdi, [rbx + 24]
    call @__fol_tab_free
    jmp .release
.pair:
    lea rdi, [rbx + 8]
    call @__fol_pair_release
    lea rdi, [rbx + 40]
    call @__fol_pair_release
    mov r12d, 72
.vector:
    mov rdi, [rbx + r12]
    mov rsi, [rbx + r12 + 16]
    shl rsi, 4
    mov edx, 8
    call @fol_rt_free
    add r12d, 24
    cmp r12d, 144
    jb .vector
.release:
    mov rdi, rbx
    call @__fol_rt_heap_free
    add rsp, 8
    pop r12
    pop rbx
.ignored:
    ret
}

.export fn fol_rt_rel_len(rel: ptr) -> i64 {
    xor eax, eax
    test $rel, $rel
    jz .done
    mov rax, [rdi + 8]
    mov rax, [rax]
.done:
    ret
}

.export fn fol_rt_rel_has(rel: ptr, row: ptr) -> u8 {
    xor eax, eax
    test $rel, $rel
    jz .done
    sub rsp, 8
    mov rdi, [rdi + 8]
    lea rdx, [rip + @msg_rel_has]
    call @__fol_tab_lookup
    mov rax, rcx
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_rel_get_at(rel: ptr, idx: i64, out_row: ptr) -> void {
    test $rel, $rel
    jz .forward
    mov rdi, [rdi + 8]
.forward:
    jmp @fol_rt_set_get_at
}

.export fn fol_rt_rel_drop(rel: ptr) -> void {
    test $rel, $rel
    jz .ignored
    push rbx
    mov rbx, $rel
    mov rdi, [rbx + 8]
    call @__fol_tab_free
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
.ignored:
    ret
}
