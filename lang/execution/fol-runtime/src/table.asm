.arch x86_64
.abi sysv64

// Ordered table shared by sets, maps, relations and the handle registry.
//
// Table: +0 length, +8 chunk records, +16 chunk count, +24 record capacity,
//   +32 key size, +40 key align, +48 value size, +56 value align,
//   +64 key stride, +72 value stride, +80 key comparator or null,
//   +88 entries per full chunk.
// Chunk record: +0 entry count, +8 entry capacity, +16 keys, +24 values.
// Keys ascend within a chunk and across chunks, and no chunk is ever empty.

.section .rodata, align=8
msg_size:
    .ascii "fol runtime fault: allocation size overflow\0"
msg_item_size:
    .ascii "fol runtime fault: item size exceeds u32 range\0"
msg_item_align:
    .ascii "fol runtime fault: item alignment exceeds u32 range\0"

.section .text, align=16

// Validates an item layout and returns its normalized alignment.
.export fn __fol_tab_item_layout(size: u64, align: u64) -> u64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $size
    mov rdi, $align
    call @__fol_rt_normalize_align
    mov r12, rax
    test rbx, rbx
    js .oversized
    jz .done
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_check_layout
.done:
    mov rax, r12
    add rsp, 8
    pop r12
    pop rbx
    ret
.oversized:
    lea rdi, [rip + @msg_size]
    call @__fol_rt_fault
    jmp .done
}

// Creates an empty table from validated layouts.
.export fn __fol_tab_new(key_size: u64, key_align: u64, val_size: u64, val_align: u64, cmp_fn: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $key_size
    mov r12, $key_align
    mov r13, $val_size
    mov r14, $val_align
    mov r15, $cmp_fn
    mov edi, 96
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [rax + 32], rbx
    mov [rax + 40], r12
    mov [rax + 48], r13
    mov [rax + 56], r14
    mov [rax + 80], r15
    lea rcx, [rbx + r12 - 1]
    neg r12
    and rcx, r12
    mov [rax + 64], rcx
    lea rdx, [r13 + r14 - 1]
    neg r14
    and rdx, r14
    mov [rax + 72], rdx
    // Full chunks hold about 8 KiB of entries, between 8 and 512 of them.
    mov rsi, rax
    add rcx, rdx
    jz .largest
    mov eax, 8192
    xor edx, edx
    div rcx
    cmp rax, 512
    ja .largest
    cmp rax, 8
    jae .store
    mov eax, 8
    jmp .store
.largest:
    mov eax, 512
.store:
    mov [rsi + 88], rax
    mov rax, rsi
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Orders two keys with the comparator, or bytewise without one.
.export fn __fol_tab_cmp(tab: ptr, a: ptr, b: ptr) -> i32 {
    mov rax, [rdi + 80]
    mov rcx, [rdi + 32]
    mov rdi, $a
    mov rsi, $b
    test rax, rax
    jz .words
    jmp rax
.words:
    cmp rcx, 8
    jb .bytes
    mov r8, [rdi]
    mov r9, [rsi]
    cmp r8, r9
    jne .word_differs
    add rdi, 8
    add rsi, 8
    sub rcx, 8
    jmp .words
.word_differs:
    bswap r8
    bswap r9
    cmp r8, r9
    jmp .ordered
.bytes:
    test rcx, rcx
    jz .equal
    mov al, byte ptr [rdi]
    cmp al, byte ptr [rsi]
    jne .ordered
    inc rdi
    inc rsi
    dec rcx
    jmp .bytes
.ordered:
    sbb eax, eax
    or eax, 1
    ret
.equal:
    xor eax, eax
    ret
}

// Orders two signed words.
.export fn fol_rt_ord_i64(a: ptr, b: ptr) -> i32 {
    mov rdx, [$a]
    xor eax, eax
    xor ecx, ecx
    cmp rdx, [$b]
    setg al
    setl cl
    sub eax, ecx
    ret
}

// Finds a signed word like __fol_tab_find.
fn find_word(tab: ptr, key: ptr) -> u64 {
    mov r8, [$key]
    mov r9, [$tab + 8]
    mov r10, [$tab + 16]
    xor edx, edx
    xor ecx, ecx
    xor eax, eax
    test r10, r10
    jz .done
    // The last chunk whose first key is not above the word.
.chunk:
    cmp r10, 1
    jbe .chosen
    mov rcx, r10
    shr rcx, 1
    lea r11, [rax + rcx]
    mov rsi, r11
    shl rsi, 5
    mov rsi, [r9 + rsi + 16]
    cmp r8, [rsi]
    cmovge rax, r11
    sub r10, rcx
    jmp .chunk
.chosen:
    xor ecx, ecx
    mov r10, rax
    shl r10, 5
    add r9, r10
    mov r10, [r9 + 16]
    cmp r8, [r10]
    jl .done
    // The last key in it that is not above the word.
    mov r10, [r9]
    mov r9, [r9 + 16]
.key:
    cmp r10, 1
    jbe .found
    mov rcx, r10
    shr rcx, 1
    lea r11, [rdx + rcx]
    cmp r8, [r9 + r11*8]
    cmovge rdx, r11
    sub r10, rcx
    jmp .key
.found:
    xor ecx, ecx
    cmp [r9 + rdx*8], r8
    sete cl
    xor ecx, 1
    add rdx, rcx
    xor ecx, 1
.done:
    ret
}

// Locates a key: rax chunk index, rdx position in the chunk, rcx one when the
// key is present. An absent key yields its insertion point.
.export fn __fol_tab_find(tab: ptr, key: ptr) -> u64 {
    lea rax, [rip + @fol_rt_ord_i64]
    cmp [$tab + 80], rax
    jne .general
    jmp @find_word
.general:
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov rbx, $tab
    mov r12, $key
    // Find the last chunk whose first key is not above the probe.
    xor r13d, r13d
    mov r14, [rbx + 16]
.chunk_search:
    cmp r13, r14
    jae .chunk_chosen
    lea r15, [r13 + r14]
    shr r15, 1
    mov rax, r15
    shl rax, 5
    add rax, [rbx + 8]
    mov rdx, [rax + 16]
    mov rdi, rbx
    mov rsi, r12
    call @__fol_tab_cmp
    test eax, eax
    jz .chunk_hit
    js .chunk_below
    lea r13, [r15 + 1]
    jmp .chunk_search
.chunk_below:
    mov r14, r15
    jmp .chunk_search
.chunk_hit:
    mov rax, r15
    xor edx, edx
    mov ecx, 1
    jmp .done
.chunk_chosen:
    xor eax, eax
    xor edx, edx
    xor ecx, ecx
    test r13, r13
    jz .done
    dec r13
    mov [rsp], r13
    shl r13, 5
    add r13, [rbx + 8]
    mov rbp, r13
    // Search the chunk past its first key.
    mov r13d, 1
    mov r14, [rbp]
.key_search:
    cmp r13, r14
    jae .absent
    lea r15, [r13 + r14]
    shr r15, 1
    mov rdx, r15
    imul rdx, [rbx + 64]
    add rdx, [rbp + 16]
    mov rdi, rbx
    mov rsi, r12
    call @__fol_tab_cmp
    test eax, eax
    jz .present
    js .key_below
    lea r13, [r15 + 1]
    jmp .key_search
.key_below:
    mov r14, r15
    jmp .key_search
.present:
    mov rax, [rsp]
    mov rdx, r15
    mov ecx, 1
    jmp .done
.absent:
    mov rax, [rsp]
    mov rdx, r13
    xor ecx, ecx
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Inserts an empty chunk record at an index and returns its address.
fn __fol_tab_add_chunk(tab: ptr, at: u64) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $tab
    mov r12, $at
    mov rax, [rbx + 24]
    cmp [rbx + 16], rax
    jb .has_room
    lea r13, [rax + rax]
    test rax, rax
    jnz .grow
    mov r13d, 1
.grow:
    mov rdi, [rbx + 8]
    mov rsi, rax
    shl rsi, 5
    mov rdx, r13
    shl rdx, 5
    mov ecx, 8
    call @__fol_rt_own_realloc
    mov [rbx + 8], rax
    mov [rbx + 24], r13
.has_room:
    mov rdx, [rbx + 16]
    sub rdx, r12
    shl rdx, 5
    shl r12, 5
    add r12, [rbx + 8]
    mov rsi, r12
    lea rdi, [r12 + 32]
    call @__fol_rt_move
    inc qword ptr [rbx + 16]
    mov qword ptr [r12], 0
    mov qword ptr [r12 + 8], 0
    mov rax, [rbx + 40]
    mov [r12 + 16], rax
    mov rax, [rbx + 56]
    mov [r12 + 24], rax
    mov rax, r12
    pop r13; pop r12; pop rbx
    ret
}

// Reallocates a chunk's arrays to a new entry capacity.
fn __fol_tab_resize_chunk(tab: ptr, chunk: ptr, cap: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, $tab
    mov r12, $chunk
    mov r13, $cap
    mov rdi, [r12 + 16]
    mov rsi, [r12 + 8]
    imul rsi, [rbx + 64]
    mov rdx, r13
    imul rdx, [rbx + 64]
    mov rcx, [rbx + 40]
    call @__fol_rt_own_realloc
    mov [r12 + 16], rax
    mov rdi, [r12 + 24]
    mov rsi, [r12 + 8]
    imul rsi, [rbx + 72]
    mov rdx, r13
    imul rdx, [rbx + 72]
    mov rcx, [rbx + 56]
    call @__fol_rt_own_realloc
    mov [r12 + 24], rax
    mov [r12 + 8], r13
    pop r13; pop r12; pop rbx
    ret
}

// Releases a chunk's arrays.
fn __fol_tab_free_chunk(tab: ptr, chunk: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, $tab
    mov r12, $chunk
    mov rdi, [r12 + 16]
    mov rsi, [r12 + 8]
    imul rsi, [rbx + 64]
    mov rdx, [rbx + 40]
    call @fol_rt_free
    mov rdi, [r12 + 24]
    mov rsi, [r12 + 8]
    imul rsi, [rbx + 72]
    mov rdx, [rbx + 56]
    call @fol_rt_free
    pop r13; pop r12; pop rbx
    ret
}

// Moves the upper half of a full chunk into a new chunk after it.
fn __fol_tab_split(tab: ptr, index: u64) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $tab
    mov r12, $index
    lea rsi, [r12 + 1]
    call @__fol_tab_add_chunk
    mov r13, rax
    mov rdi, rbx
    mov rsi, rax
    mov rdx, [rbx + 88]
    call @__fol_tab_resize_chunk
    lea r12, [r13 - 32]
    mov r14, [r12]
    mov r15, r14
    shr r14, 1
    sub r15, r14
    mov [r12], r14
    mov [r13], r15
    mov rdi, [r13 + 16]
    mov rsi, r14
    imul rsi, [rbx + 64]
    add rsi, [r12 + 16]
    mov rdx, r15
    imul rdx, [rbx + 64]
    call @__fol_rt_move
    mov rdi, [r13 + 24]
    mov rsi, r14
    imul rsi, [rbx + 72]
    add rsi, [r12 + 24]
    mov rdx, r15
    imul rdx, [rbx + 72]
    call @__fol_rt_move
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Adds an absent key with its value. Returns 1 when added and 0 when the key
// was already present; rdx is the value slot in both cases.
.export fn __fol_tab_insert(tab: ptr, key: ptr, val: ptr) -> u64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov rbx, $tab
    mov r12, $key
    mov r13, $val
    call @__fol_tab_find
    mov r14, rax
    mov r15, rdx
    mov rbp, rax
    shl rbp, 5
    add rbp, [rbx + 8]
    test rcx, rcx
    jnz .existing
    cmp qword ptr [rbx + 16], 0
    je .new_chunk
    mov rax, [rbp]
    cmp rax, [rbx + 88]
    jb .has_space
    // Extend past a full last chunk with a fresh one, and split elsewhere.
    cmp r15, rax
    jne .split
    lea rcx, [r14 + 1]
    cmp rcx, [rbx + 16]
    jne .split
    mov r14, rcx
.new_chunk:
    mov rdi, rbx
    mov rsi, r14
    call @__fol_tab_add_chunk
    mov rbp, rax
    xor r15d, r15d
    jmp .has_space
.split:
    mov rdi, rbx
    mov rsi, r14
    call @__fol_tab_split
    shl r14, 5
    add r14, [rbx + 8]
    mov rbp, r14
    cmp r15, [rbp]
    jbe .has_space
    sub r15, [rbp]
    add rbp, 32
.has_space:
    mov rdx, [rbp + 8]
    cmp [rbp], rdx
    jb .shift
    add rdx, rdx
    mov eax, 4
    cmp rdx, rax
    cmovb rdx, rax
    cmp rdx, [rbx + 88]
    cmova rdx, [rbx + 88]
    mov rdi, rbx
    mov rsi, rbp
    call @__fol_tab_resize_chunk
.shift:
    // Open a gap in both arrays and fill it.
    mov rsi, r15
    imul rsi, [rbx + 64]
    add rsi, [rbp + 16]
    mov r14, rsi
    mov rdi, rsi
    add rdi, [rbx + 64]
    mov rdx, [rbp]
    sub rdx, r15
    imul rdx, [rbx + 64]
    call @__fol_rt_move
    mov rdi, r14
    mov rsi, r12
    mov rdx, [rbx + 32]
    call @__fol_rt_move
    mov rsi, r15
    imul rsi, [rbx + 72]
    add rsi, [rbp + 24]
    mov r14, rsi
    mov rdi, rsi
    add rdi, [rbx + 72]
    mov rdx, [rbp]
    sub rdx, r15
    imul rdx, [rbx + 72]
    call @__fol_rt_move
    mov rdi, r14
    mov rsi, r13
    mov rdx, [rbx + 48]
    call @__fol_rt_move
    inc qword ptr [rbp]
    inc qword ptr [rbx]
    mov rdx, r14
    mov eax, 1
    jmp .done
.existing:
    mov rdx, r15
    imul rdx, [rbx + 72]
    add rdx, [rbp + 24]
    xor eax, eax
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Removes the entry at a chunk index and position.
.export fn __fol_tab_remove(tab: ptr, index: u64, pos: u64) -> void {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $tab
    mov r12, $index
    mov r13, $pos
    mov rbp, r12
    shl rbp, 5
    add rbp, [rbx + 8]
    dec qword ptr [rbx]
    dec qword ptr [rbp]
    jz .drop_chunk
    mov r14, [rbp]
    sub r14, r13
    mov rdi, r13
    imul rdi, [rbx + 64]
    add rdi, [rbp + 16]
    mov rsi, rdi
    add rsi, [rbx + 64]
    mov rdx, r14
    imul rdx, [rbx + 64]
    call @__fol_rt_move
    mov rdi, r13
    imul rdi, [rbx + 72]
    add rdi, [rbp + 24]
    mov rsi, rdi
    add rsi, [rbx + 72]
    mov rdx, r14
    imul rdx, [rbx + 72]
    call @__fol_rt_move
    jmp .done
.drop_chunk:
    mov rdi, rbx
    mov rsi, rbp
    call @__fol_tab_free_chunk
    dec qword ptr [rbx + 16]
    mov rdx, [rbx + 16]
    sub rdx, r12
    shl rdx, 5
    mov rdi, rbp
    lea rsi, [rbp + 32]
    call @__fol_rt_move
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Addresses the entry at an ordinal below the length: rax key, rdx value.
.export fn __fol_tab_nth(tab: ptr, index: u64) -> ptr {
    mov rcx, [rdi + 8]
.walk:
    cmp $index, [rcx]
    jb .inside
    sub $index, [rcx]
    add rcx, 32
    jmp .walk
.inside:
    mov rax, $index
    imul rax, [rdi + 64]
    add rax, [rcx + 16]
    mov rdx, $index
    imul rdx, [rdi + 72]
    add rdx, [rcx + 24]
    ret
}

// Releases every entry, leaving an empty table.
.export fn __fol_tab_clear(tab: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, $tab
    mov r12, [rbx + 8]
    mov r13, [rbx + 16]
.next:
    test r13, r13
    jz .records
    mov rdi, rbx
    mov rsi, r12
    call @__fol_tab_free_chunk
    add r12, 32
    dec r13
    jmp .next
.records:
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 24]
    shl rsi, 5
    mov edx, 8
    call @fol_rt_free
    mov qword ptr [rbx], 0
    mov qword ptr [rbx + 8], 0
    mov qword ptr [rbx + 16], 0
    mov qword ptr [rbx + 24], 0
    pop r13; pop r12; pop rbx
    ret
}

// Releases a table with its entries.
.export fn __fol_tab_free(tab: ptr) -> void {
    push rbx
    mov rbx, $tab
    call @__fol_tab_clear
    mov rdi, rbx
    mov esi, 96
    mov edx, 8
    call @fol_rt_free
    pop rbx
    ret
}

// Copies a table with its entries.
.export fn __fol_tab_clone(tab: ptr) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $tab
    mov rdi, [rbx + 32]
    mov rsi, [rbx + 40]
    mov rdx, [rbx + 48]
    mov rcx, [rbx + 56]
    mov r8, [rbx + 80]
    call @__fol_tab_new
    mov r12, rax
    mov rdi, [rbx + 16]
    test rdi, rdi
    jz .done
    shl rdi, 5
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [r12 + 8], rax
    mov rcx, [rbx + 16]
    mov [r12 + 24], rcx
    mov rbp, [rbx + 8]
    xor r13d, r13d
.next:
    mov rdi, r12
    mov rsi, r13
    call @__fol_tab_add_chunk
    mov r14, rax
    mov rdi, r12
    mov rsi, rax
    mov rdx, [rbp]
    call @__fol_tab_resize_chunk
    mov rax, [rbp]
    mov [r14], rax
    add [r12], rax
    mov rdi, [r14 + 16]
    mov rsi, [rbp + 16]
    mov rdx, rax
    imul rdx, [rbx + 64]
    call @__fol_rt_move
    mov rdi, [r14 + 24]
    mov rsi, [rbp + 24]
    mov rdx, [rbp]
    imul rdx, [rbx + 72]
    call @__fol_rt_move
    add rbp, 32
    inc r13
    cmp r13, [rbx + 16]
    jb .next
.done:
    mov rax, r12
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Merges two disjoint tables and returns the survivor, releasing the other.
.export fn __fol_tab_merge(a: ptr, b: ptr) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $a
    mov rbp, $b
    mov rax, [rbx]
    cmp rax, [rbp]
    jae .ordered
    xchg rbx, rbp
.ordered:
    mov r12, [rbp + 8]
    mov r13, [rbp + 16]
.chunk:
    test r13, r13
    jz .release
    xor r14d, r14d
.entry:
    mov rsi, r14
    imul rsi, [rbp + 64]
    add rsi, [r12 + 16]
    mov rdx, r14
    imul rdx, [rbp + 72]
    add rdx, [r12 + 24]
    mov rdi, rbx
    call @__fol_tab_insert
    inc r14
    cmp r14, [r12]
    jb .entry
    add r12, 32
    dec r13
    jmp .chunk
.release:
    mov rdi, rbp
    call @__fol_tab_free
    mov rax, rbx
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Faults when an item cannot be stored or its nonempty bytes are null.
.export fn __fol_tab_check_item(size: u64, align: u64, item: ptr, null_msg: ptr) -> void {
    mov rax, $size
    shr rax, 32
    jnz .oversized
    mov rax, $align
    shr rax, 32
    jnz .overaligned
    test $size, $size
    jz .done
    test $item, $item
    jz .null
.done:
    ret
.oversized:
    lea rdi, [rip + @msg_item_size]
    jmp @__fol_rt_fault
.overaligned:
    lea rdi, [rip + @msg_item_align]
    jmp @__fol_rt_fault
.null:
    mov rdi, $null_msg
    jmp @__fol_rt_fault
}

// Validates a key argument and returns it at an address aligned for the
// comparator, which is a heap copy when the argument is misaligned.
.export fn __fol_tab_probe(tab: ptr, key: ptr, null_msg: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $tab
    mov r12, $key
    mov rcx, $null_msg
    mov rdx, r12
    mov rdi, [rbx + 32]
    mov rsi, [rbx + 40]
    call @__fol_tab_check_item
    mov rax, [rbx + 40]
    cmp qword ptr [rbx + 32], 0
    je .done
    dec rax
    test rax, r12
    mov rax, r12
    jz .done
    mov rdi, [rbx + 32]
    mov rsi, [rbx + 40]
    call @__fol_rt_own_alloc
    mov rdi, rax
    mov rsi, r12
    mov rdx, [rbx + 32]
    call @__fol_rt_move
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Releases a probe that was copied for alignment.
.export fn __fol_tab_unprobe(tab: ptr, key: ptr, probe: ptr) -> void {
    cmp $key, $probe
    je .done
    mov rsi, [rdi + 32]
    test rsi, rsi
    jz .done
    mov rdi, $probe
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Validates and locates a key argument with the result registers of find.
.export fn __fol_tab_lookup(tab: ptr, key: ptr, null_msg: ptr) -> u64 {
    push rbx; push r12; push r13
    sub rsp, 32
    mov rbx, $tab
    mov r12, $key
    call @__fol_tab_probe
    mov r13, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_tab_find
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov [rsp + 16], rcx
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__fol_tab_unprobe
    mov rax, [rsp]
    mov rdx, [rsp + 8]
    mov rcx, [rsp + 16]
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Validates a key argument and inserts it with the results of insert.
.export fn __fol_tab_put(tab: ptr, key: ptr, val: ptr, null_msg: ptr) -> u64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 24
    mov rbx, $tab
    mov r12, $key
    mov r14, $val
    mov rdx, $null_msg
    call @__fol_tab_probe
    mov r13, rax
    mov rdi, rbx
    mov rsi, rax
    mov rdx, r14
    call @__fol_tab_insert
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__fol_tab_unprobe
    mov rax, [rsp]
    mov rdx, [rsp + 8]
    add rsp, 24
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies an entry out when the item has bytes and the output is not null.
.export fn __fol_tab_copy_out(dst: ptr, src: ptr, size: u64) -> void {
    test $dst, $dst
    jz .done
    jmp @__fol_rt_move
.done:
    ret
}
