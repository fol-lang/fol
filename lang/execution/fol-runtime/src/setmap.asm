.arch x86_64
.abi sysv64

.section .rodata, align=8
msg_set_insert:
    .ascii "fol runtime fault: null element pointer in set_insert\0"
msg_set_contains:
    .ascii "fol runtime fault: null element pointer in set_contains\0"
msg_map_insert_key:
    .ascii "fol runtime fault: null key pointer in map_insert\0"
msg_map_insert_val:
    .ascii "fol runtime fault: null value pointer in map_insert\0"
msg_map_get:
    .ascii "fol runtime fault: null key pointer in map_get\0"
msg_map_lookup:
    .ascii "fol runtime fault: null key pointer in map_lookup\0"
msg_map_remove:
    .ascii "fol runtime fault: null key pointer in map_remove\0"
msg_map_remove_entry:
    .ascii "fol runtime fault: null key pointer in map_remove_entry\0"
msg_map_contains:
    .ascii "fol runtime fault: null key pointer in map_contains\0"
msg_map_missing:
    .ascii "fol runtime fault: map key not found\0"
msg_opt_offset:
    .ascii "fol runtime fault: invalid optional payload offset\0"

.section .text, align=16

.export fn fol_rt_set_new(elem_size: u64, elem_align: u64, cmp_fn: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $elem_size
    mov r12, $cmp_fn
    call @__fol_tab_item_layout
    mov rdi, rbx
    mov rsi, rax
    xor edx, edx
    mov ecx, 1
    mov r8, r12
    call @__fol_tab_new
    add rsp, 8
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_set_insert(set: ptr, elem: ptr) -> void {
    test $set, $set
    jz .done
    xor edx, edx
    lea rcx, [rip + @msg_set_insert]
    jmp @__fol_tab_put
.done:
    ret
}

.export fn fol_rt_set_contains(set: ptr, elem: ptr) -> u8 {
    xor eax, eax
    test $set, $set
    jz .done
    sub rsp, 8
    lea rdx, [rip + @msg_set_contains]
    call @__fol_tab_lookup
    mov rax, rcx
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_set_len(set: ptr) -> i64 {
    xor eax, eax
    test $set, $set
    jz .done
    mov rax, [$set]
.done:
    ret
}

.export fn fol_rt_set_get_at(set: ptr, idx: i64, out_elem: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $set
    mov r12, $out_elem
    xor eax, eax
    test rbx, rbx
    jz .out_of_bounds
    mov rax, [rbx]
    cmp $idx, rax
    jae .out_of_bounds
    call @__fol_tab_nth
    mov rdi, r12
    mov rsi, rax
    mov rdx, [rbx + 32]
    call @__fol_tab_copy_out
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.out_of_bounds:
    mov rdi, $idx
    mov rsi, rax
    call @fol_rt_panic_bounds
    jmp .done
}

.export fn fol_rt_set_clone(set: ptr) -> ptr {
    xor eax, eax
    test $set, $set
    jz .done
    jmp @__fol_tab_clone
.done:
    ret
}

.export fn fol_rt_set_free(set: ptr) -> void {
    test $set, $set
    jz .done
    jmp @__fol_tab_free
.done:
    ret
}

.export fn fol_rt_map_new(key_size: u64, key_align: u64, val_size: u64, val_align: u64, key_cmp_fn: ptr) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $key_size
    mov r12, $val_size
    mov r13, $val_align
    mov r14, $key_cmp_fn
    call @__fol_tab_item_layout
    mov r15, rax
    mov rdi, r12
    mov rsi, r13
    call @__fol_tab_item_layout
    mov rdi, rbx
    mov rsi, r15
    mov rdx, r12
    mov rcx, rax
    mov r8, r14
    call @__fol_tab_new
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Writes an optional: a tag byte, zeroed padding up to the payload offset and
// the payload, which is zeroed when val is null.
.export fn __fol_map_write_opt(out: ptr, offset: u64, size: u64, val: ptr) -> void {
    test $out, $out
    jz .ignored
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $out
    mov r12, $offset
    mov r13, $size
    mov r14, $val
    // The payload must follow the tag and end within isize.
    test r12, r12
    js .invalid
    jnz .placed
    test r13, r13
    jnz .invalid
.placed:
    mov rax, r12
    add rax, r13
    js .invalid
    test r14, r14
    setne al
    mov byte ptr [rbx], al
    cmp r12, 1
    jbe .payload
    lea rdi, [rbx + 1]
    lea rsi, [r12 - 1]
    call @__fol_rt_zero
.payload:
    lea rdi, [rbx + r12]
    test r14, r14
    jz .absent
    mov rsi, r14
    mov rdx, r13
    call @__fol_rt_move
    jmp .done
.absent:
    mov rsi, r13
    call @__fol_rt_zero
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
.ignored:
    ret
.invalid:
    lea rdi, [rip + @msg_opt_offset]
    call @__fol_rt_fault
    jmp .done
}

// Copies a value to a scratch buffer: the 64-byte local one when it fits, else
// a heap block the caller releases.
fn __fol_map_stash(local: ptr, val: ptr, size: u64) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $local
    mov r12, $val
    mov r13, $size
    mov rax, rbx
    cmp r13, 64
    jbe .copy
    mov rdi, r13
    mov esi, 1
    call @__fol_rt_own_alloc
.copy:
    mov rdi, rax
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_map_insert_opt(map: ptr, key: ptr, val: ptr, out_opt: ptr, offset: u64) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 72
    mov rbx, $map
    mov r12, $key
    mov r13, $val
    mov r14, $out_opt
    mov r15, $offset
    test rbx, rbx
    jz .no_map
    mov rdi, [rbx + 32]
    mov rsi, [rbx + 40]
    mov rdx, r12
    lea rcx, [rip + @msg_map_insert_key]
    call @__fol_tab_check_item
    mov rdi, [rbx + 48]
    mov rsi, [rbx + 56]
    mov rdx, r13
    lea rcx, [rip + @msg_map_insert_val]
    call @__fol_tab_check_item
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    lea rcx, [rip + @msg_map_insert_key]
    call @__fol_tab_put
    test eax, eax
    jnz .added
    mov rbp, rdx
    test r14, r14
    jz .overwrite
    // Keep the previous value aside so out_opt may alias val.
    mov rdi, rsp
    mov rsi, rbp
    mov rdx, [rbx + 48]
    call @__fol_map_stash
    mov r12, rax
    mov rdi, rbp
    mov rsi, r13
    mov rdx, [rbx + 48]
    call @__fol_rt_move
    mov rdi, r14
    mov rsi, r15
    mov rdx, [rbx + 48]
    mov rcx, r12
    call @__fol_map_write_opt
    cmp r12, rsp
    je .done
    mov rdi, r12
    call @__fol_rt_heap_free
    jmp .done
.overwrite:
    mov rdi, rbp
    mov rsi, r13
    mov rdx, [rbx + 48]
    call @__fol_rt_move
    jmp .done
.no_map:
    mov rdi, r14
    mov rsi, r15
    xor edx, edx
    xor ecx, ecx
    call @__fol_map_write_opt
    jmp .done
.added:
    mov rdi, r14
    mov rsi, r15
    mov rdx, [rbx + 48]
    xor ecx, ecx
    call @__fol_map_write_opt
.done:
    add rsp, 72
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_map_insert(map: ptr, key: ptr, val: ptr) -> void {
    xor ecx, ecx
    mov r8d, 1
    jmp @fol_rt_map_insert_opt
}

.export fn fol_rt_map_get(map: ptr, key: ptr, out_opt: ptr, offset: u64) -> void {
    test $out_opt, $out_opt
    jz .ignored
    push rbx; push r12; push r13
    mov rbx, $map
    mov r12, $out_opt
    mov r13, $offset
    test rbx, rbx
    jz .no_map
    lea rdx, [rip + @msg_map_get]
    call @__fol_map_find_value
    mov rcx, rax
    mov rdx, [rbx + 48]
    jmp .write
.no_map:
    xor edx, edx
    xor ecx, ecx
.write:
    mov rdi, r12
    mov rsi, r13
    call @__fol_map_write_opt
    pop r13; pop r12; pop rbx
.ignored:
    ret
}

// Returns a key's value slot, or null when the key is absent.
fn __fol_map_find_value(map: ptr, key: ptr, null_msg: ptr) -> ptr {
    push rbx
    mov rbx, $map
    call @__fol_tab_lookup
    test ecx, ecx
    jz .absent
    shl rax, 5
    add rax, [rbx + 8]
    imul rdx, [rbx + 72]
    add rdx, [rax + 24]
    mov rax, rdx
    pop rbx
    ret
.absent:
    xor eax, eax
    pop rbx
    ret
}

.export fn fol_rt_map_lookup(map: ptr, key: ptr, out_val: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $map
    mov r12, $out_val
    test rbx, rbx
    jz .missing
    lea rdx, [rip + @msg_map_lookup]
    call @__fol_map_find_value
    test rax, rax
    jz .missing
    mov rdi, r12
    mov rsi, rax
    mov rdx, [rbx + 48]
    call @__fol_tab_copy_out
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.missing:
    lea rdi, [rip + @msg_map_missing]
    call @__fol_rt_fault
    jmp .done
}

// Returns the slot of the value under a key, which stays valid until the map
// changes. Faults when the key is absent.
.export fn fol_rt_map_at(map: ptr, key: ptr) -> ptr {
    sub rsp, 8
    test $map, $map
    jz .missing
    lea rdx, [rip + @msg_map_lookup]
    call @__fol_map_find_value
    test rax, rax
    jz .missing
.done:
    add rsp, 8
    ret
.missing:
    lea rdi, [rip + @msg_map_missing]
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_map_remove(map: ptr, key: ptr, out_opt: ptr, offset: u64) -> void {
    mov r9, $offset
    mov r8, $out_opt
    lea rcx, [rip + @msg_map_remove]
    xor edx, edx
    jmp @__fol_map_take
}

.export fn fol_rt_map_remove_entry(map: ptr, key: ptr, out_key: ptr, out_opt: ptr, offset: u64) -> u8 {
    mov r9, $offset
    mov r8, $out_opt
    lea rcx, [rip + @msg_map_remove_entry]
    xor eax, eax
    jmp @__fol_map_take
}

// Removes a key, writing its stored bytes and optional value to the outputs.
// Returns 1 when the key was present.
fn __fol_map_take(map: ptr, key: ptr, out_key: ptr, null_msg: ptr, out_opt: ptr, offset: u64) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 88
    mov rbx, $map
    mov r12, $out_key
    mov r14, $out_opt
    mov r15, $offset
    xor ebp, ebp
    xor edx, edx
    test rbx, rbx
    jz .write_absent
    mov rdx, $null_msg
    call @__fol_tab_lookup
    test ecx, ecx
    jz .absent
    mov [rsp + 64], rax
    mov [rsp + 72], rdx
    mov rbp, rax
    shl rbp, 5
    add rbp, [rbx + 8]
    mov rdi, r12
    mov rsi, rdx
    imul rsi, [rbx + 64]
    add rsi, [rbp + 16]
    mov rdx, [rbx + 32]
    call @__fol_tab_copy_out
    // Hold the value aside while its slot is closed.
    mov rdi, rsp
    mov rsi, [rsp + 72]
    imul rsi, [rbx + 72]
    add rsi, [rbp + 24]
    mov rdx, [rbx + 48]
    call @__fol_map_stash
    mov r13, rax
    mov rdi, rbx
    mov rsi, [rsp + 64]
    mov rdx, [rsp + 72]
    call @__fol_tab_remove
    mov rdi, r14
    mov rsi, r15
    mov rdx, [rbx + 48]
    mov rcx, r13
    call @__fol_map_write_opt
    mov ebp, 1
    cmp r13, rsp
    je .done
    mov rdi, r13
    call @__fol_rt_heap_free
    jmp .done
.absent:
    mov rdx, [rbx + 48]
.write_absent:
    mov rdi, r14
    mov rsi, r15
    xor ecx, ecx
    call @__fol_map_write_opt
.done:
    mov eax, ebp
    add rsp, 88
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_map_contains(map: ptr, key: ptr) -> u8 {
    xor eax, eax
    test $map, $map
    jz .done
    sub rsp, 8
    lea rdx, [rip + @msg_map_contains]
    call @__fol_tab_lookup
    mov rax, rcx
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_map_clear(map: ptr) -> void {
    test $map, $map
    jz .done
    jmp @__fol_tab_clear
.done:
    ret
}

.export fn fol_rt_map_len(map: ptr) -> i64 {
    xor eax, eax
    test $map, $map
    jz .done
    mov rax, [$map]
.done:
    ret
}

.export fn fol_rt_map_keys(map: ptr, out_vec: ptr) -> void {
    xor edx, edx
    jmp @__fol_map_collect
}

.export fn fol_rt_map_values(map: ptr, out_vec: ptr) -> void {
    mov edx, 1
    jmp @__fol_map_collect
}

// Copies the keys (column 0) or values (column 1) into a fresh vector.
fn __fol_map_collect(map: ptr, out_vec: ptr, column: u64) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 56
    mov rbp, $out_vec
    test rbp, rbp
    jz .done
    test $map, $map
    jz .no_map
    mov r14, $column
    mov r12, [$map + 8]
    mov r13, [$map + 16]
    mov rax, [$map]
    mov [rsp + 24], rax
    mov rax, [$map + r14*8 + 64]
    mov [rsp + 32], rax
    mov rax, r14
    shl rax, 4
    mov rbx, [$map + rax + 32]
    mov rsi, [$map + rax + 40]
    mov rdi, rbx
    mov rdx, [rsp + 24]
    mov rcx, rsp
    call @fol_rt_vec_new
    mov r15, [rsp]
    // Entries are packed in the vector without their chunk stride.
.chunk:
    test r13, r13
    jz .store
    mov rsi, [r12 + r14*8 + 16]
    cmp rbx, [rsp + 32]
    jne .spread
    mov rdx, [r12]
    imul rdx, rbx
    mov rdi, r15
    add r15, rdx
    call @__fol_rt_move
    jmp .chunk_done
.spread:
    mov rax, [r12]
    mov [rsp + 40], rax
    mov [rsp + 48], rsi
.entry:
    mov rdi, r15
    mov rsi, [rsp + 48]
    mov rdx, rbx
    call @__fol_rt_move
    add r15, rbx
    mov rax, [rsp + 32]
    add [rsp + 48], rax
    dec qword ptr [rsp + 40]
    jnz .entry
.chunk_done:
    add r12, 32
    dec r13
    jmp .chunk
.store:
    mov rax, [rsp]
    mov [rbp], rax
    mov rax, [rsp + 24]
    mov [rbp + 8], rax
    mov rax, [rsp + 16]
    mov [rbp + 16], rax
    jmp .done
.no_map:
    xor edi, edi
    mov esi, 16
    xor edx, edx
    mov rcx, rbp
    call @fol_rt_vec_new
.done:
    add rsp, 56
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_map_clone(map: ptr) -> ptr {
    xor eax, eax
    test $map, $map
    jz .done
    jmp @__fol_tab_clone
.done:
    ret
}

.export fn fol_rt_map_free(map: ptr) -> void {
    test $map, $map
    jz .done
    jmp @__fol_tab_free
.done:
    ret
}
