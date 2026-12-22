.arch x86_64
.abi sysv64

// Buffers, texts, lists and callbacks exchanged with C providers.

.section .rodata, align=8
msg_empty:
    .ascii "\0"
msg_size:
    .ascii "fol runtime fault: allocation size overflow\0"
placeholder:
    .ascii "{}"
msg_open:
    .ascii "fol runtime fault: '\0"
msg_open_callback:
    .ascii "fol runtime fault: a FOL callback passed to '\0"
msg_null_context:
    .ascii "' invoked a FOL callback with a null context. The context is the closure "
    .ascii "FOL lent for the duration of the call; a null one means the callback was "
    .ascii "invoked outside that call.\0"
msg_out_of_scope:
    .ascii "' was invoked outside the call that passed it -- either after that call "
    .ascii "returned, or from another thread. A callback is valid for the duration "
    .ascii "of one call and nothing else.\0"

// Closures, tables and aliases kept past a call. Keys start with the keeper:
// closures add thread serial and site, the others a sequence number.
.section .data, align=8
kept_lock:
    .quad 0
kept_closures:
    .quad 0
kept_tables:
    .quad 0
kept_aliases:
    .quad 0
kept_sequence:
    .quad 0

.section .text, align=16

// Expands the first {} of a text to a decimal in a fresh block, storing the
// block and its length to out.
fn __fol_foreign_expand(text: ptr, len: u64, value: u64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 72
    mov rbx, $value
    mov r15, $out
    mov rdx, rsp
    call @__fol_rt_text
    mov r12, [rsp]
    mov r13, [rsp + 8]
    lea rdi, [r13 + 24]
    mov esi, 1
    call @__fol_rt_own_alloc
    mov r14, rax
    mov [r15], rax
    mov rdi, r12
    mov rsi, r13
    lea rdx, [rip + @placeholder]
    mov ecx, 2
    call @__fol_rt_find
    test rax, rax
    js .tail
    mov rbp, rax
    mov rdi, r14
    mov rsi, r12
    mov rdx, rbp
    call @__fol_rt_move
    add r14, rbp
    lea rcx, [rbp + 2]
    add r12, rcx
    sub r13, rcx
    mov rdi, rbx
    lea rsi, [rsp + 56]
    call @__fol_rt_u64_digits
    lea rbp, [rsp + 56]
    sub rbp, rax
    mov rdi, r14
    mov rsi, rax
    mov rdx, rbp
    call @__fol_rt_move
    add r14, rbp
.tail:
    mov rdi, r14
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_move
    add r14, r13
    sub r14, [r15]
    mov [r15 + 8], r14
    mov rdi, rsp
    call @__fol_rt_text_free
    add rsp, 72
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Faults with a text whose first {} is replaced by a number.
.export fn fol_rt_foreign_fault(text: ptr, len: u64, value: u64) -> void {
    push rbx; push r12; push r13
    sub rsp, 16
    mov rbx, $text
    mov r12, $len
    mov r13, $value
    call @__fol_rt_attempt_abort
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    mov rcx, rsp
    call @__fol_foreign_expand
    lea rdi, [rip + @msg_empty]
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_fault_text
    add rsp, 16
    pop r13; pop r12; pop rbx
    ret
}

// Prints a text like fol_rt_foreign_fault and raises SIGABRT.
.export fn fol_rt_foreign_abort(text: ptr, len: u64, value: u64) -> void {
    sub rsp, 24
    mov rcx, rsp
    call @__fol_foreign_expand
    mov edi, 2
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_write_line
    call @__fol_rt_abort
    add rsp, 24
    ret
}

// Returns 1 when text[0..len] holds a NUL byte.
fn __fol_foreign_has_nul(text: ptr, len: u64) -> u64 {
    xor eax, eax
    add rsi, rdi
.scan:
    cmp rdi, rsi
    jae .done
    cmp byte ptr [rdi], 0
    je .found
    inc rdi
    jmp .scan
.found:
    mov eax, 1
.done:
    ret
}

// Aborts with fault when a text cannot become a C string.
.export fn fol_rt_foreign_text_check(text: ptr, len: u64, fault: ptr, fault_len: u64) -> void {
    test $len, $len
    jz .done
    test $text, $text
    jz .invalid
    mov rax, 0x7fffffffffffffff
    cmp $len, rax
    jae .invalid
    push rbx
    mov rbx, $fault
    mov r8, $fault_len
    call @__fol_foreign_has_nul
    mov rdi, rbx
    pop rbx
    test eax, eax
    jz .done
    mov rsi, r8
    xor edx, edx
    jmp @fol_rt_foreign_abort
.done:
    ret
.invalid:
    jmp @fol_rt_cstr_validate
}

// Classifies a provider's buffer: 0 usable, 1 empty, 2 null with a length,
// 3 negative capacity, 4 bad length, 5 longer than its capacity, 6 misaligned.
.export fn fol_rt_foreign_buffer_check(data: ptr, len: i64, capacity: i64, has_capacity: u8, elem_size: u64, elem_align: u64) -> u64 {
    test $data, $data
    jnz .given
    mov eax, 1
    test $len, $len
    jz .done
    mov eax, 2
    ret
.given:
    mov r10, $capacity
    test $has_capacity, $has_capacity
    jz .sized
    mov eax, 3
    test r10, r10
    js .done
.sized:
    // The byte length must stay within a signed 64-bit integer.
    test $len, $len
    js .bad_length
    mov rax, $len
    mul $elem_size
    jc .bad_length
    test rax, rax
    js .bad_length
    test $has_capacity, $has_capacity
    jz .aligned
    mov eax, 5
    cmp $len, r10
    jg .done
.aligned:
    push rbx
    mov rbx, $data
    mov rdi, $elem_align
    call @__fol_rt_normalize_align
    dec rax
    test rbx, rax
    pop rbx
    mov eax, 6
    jnz .done
    xor eax, eax
.done:
    ret
.bad_length:
    mov eax, 4
    ret
}

// Copies a provider's elements into a vector of exactly that capacity.
.export fn fol_rt_foreign_buffer_copy(data: ptr, count: u64, elem_size: u64, elem_align: u64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, $data
    mov r12, $count
    mov r13, $elem_align
    mov r14, $out
    test rbx, rbx
    cmovz r12, rbx
    mov rax, r12
    mul $elem_size
    jc .overflow
    mov r15, rax
    mov rdi, rax
    mov rsi, r13
    call @fol_rt_alloc
    mov [r14], rax
    mov [r14 + 8], r12
    mov [r14 + 16], r12
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r15
    call @__fol_rt_move
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
.overflow:
    lea rdi, [rip + @msg_size]
    call @__fol_rt_fault
    jmp .done
}

// Creates a list owner: +0 count of owned strings, then count + 1 addresses and
// the owned strings. Stores the addresses and the owner to out.
fn __fol_foreign_list(count: u64, owned: u64, out: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $owned
    mov r12, $out
    lea rdi, [rdi + rsi + 2]
    shl rdi, 3
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [rax], rbx
    lea rcx, [rax + 8]
    mov [r12], rcx
    mov [r12 + 8], rax
    pop r13; pop r12; pop rbx
    ret
}

// Builds a char ** from a vector of texts, aborting with fault at a NUL byte.
// The slot past the last address is always null.
.export fn fol_rt_foreign_strings_new(items: ptr, terminated: u8, fault: ptr, fault_len: u64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov [rsp + 24], $fault
    mov [rsp + 32], $fault_len
    mov rbx, [$items]
    mov r12, [$items + 8]
    mov rdi, r12
    mov rsi, r12
    mov rdx, $out
    call @__fol_foreign_list
    mov rbp, rax
    xor r13d, r13d
.next:
    cmp r13, r12
    jae .done
    mov rdi, [rbx]
    mov rsi, [rbx + 8]
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_foreign_has_nul
    test eax, eax
    jnz .interior
    mov rdi, [rsp + 8]
    inc rdi
    mov esi, 1
    call @__fol_rt_own_alloc
    mov [rbp + r13*8 + 8], rax
    lea rcx, [rbp + r12*8 + 16]
    mov [rcx + r13*8], rax
    mov rdi, rax
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_move
    mov rdi, rsp
    call @__fol_rt_text_free
    add rbx, 16
    inc r13
    jmp .next
.interior:
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    xor edx, edx
    call @fol_rt_foreign_abort
.done:
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Builds a T ** from a vector of handles, or of pointers to handles.
.export fn fol_rt_foreign_handles_new(items: ptr, indirect: u8, out: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, [$items]
    mov r12, [$items + 8]
    movzx r13d, sil
    mov rdi, r12
    xor esi, esi
    call @__fol_foreign_list
    xor ecx, ecx
.next:
    cmp rcx, r12
    jae .done
    mov rdx, [rbx + rcx*8]
    test r13d, r13d
    jz .store
    mov rdx, [rdx]
.store:
    mov [rax + rcx*8 + 8], rdx
    inc rcx
    jmp .next
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_foreign_list_free(owner: ptr) -> void {
    test $owner, $owner
    jz .ignored
    push rbx; push r12; push r13
    mov rbx, $owner
    mov r12, [rbx]
    lea r13, [rbx + r12*8 + 16]
.next:
    test r12, r12
    jz .release
    mov rdi, [r13]
    call @__fol_rt_heap_free
    add r13, 8
    dec r12
    jmp .next
.release:
    mov rdi, rbx
    call @__fol_rt_heap_free
    pop r13; pop r12; pop rbx
.ignored:
    ret
}

// Copies a null-terminated char ** into a vector of texts.
.export fn fol_rt_foreign_text_list(list: ptr, out: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, $list
    mov r12, $out
    xor r13d, r13d
    test rbx, rbx
    jz .counted
.count:
    cmp qword ptr [rbx + r13*8], 0
    je .counted
    inc r13
    jmp .count
.counted:
    mov rdi, r13
    shl rdi, 4
    mov esi, 8
    call @fol_rt_alloc
    mov [r12], rax
    mov [r12 + 8], r13
    mov [r12 + 16], r13
    mov r14, rax
.next:
    test r13, r13
    jz .done
    mov rdi, [rbx]
    mov rsi, r14
    call @fol_rt_str_from_cstr
    add rbx, 8
    add r14, 16
    dec r13
    jmp .next
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Lends a closure to a call site until the matching leave.
.export fn fol_rt_callback_enter(site: ptr, closure: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $site
    mov r12, $closure
    call @__fol_rt_thread
    lea rdi, [rax + 40]
    mov esi, 24
    call @__fol_rt_thread_slot
    movdqu xmm0, [r12]
    mov [rax], rbx
    movdqu [rax + 8], xmm0
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Ends this thread's newest count loans.
.export fn fol_rt_callback_leave(count: u64) -> void {
    push rbx
    mov rbx, $count
    call @__fol_rt_thread_find
    test rax, rax
    jz .done
    xor ecx, ecx
    mov rdx, [rax + 48]
    sub rdx, rbx
    cmovc rdx, rcx
    mov [rax + 48], rdx
.done:
    pop rbx
    ret
}

// Takes the lock of the kept state, which fork guards at rank 2.
fn __fol_kept_lock() -> void {
    sub rsp, 8
    mov edi, 2
    lea rsi, [rip + @kept_lock]
    xor edx, edx
    call @__fol_rt_fork_guard
    lea rdi, [rip + @kept_lock]
    add rsp, 8
    jmp @__fol_rt_lock
}

// Returns a kept table, creating it in its slot on first use.
fn __fol_kept_open(slot: ptr, key_size: u64, val_size: u64) -> ptr {
    mov rax, [$slot]
    test rax, rax
    jnz .done
    push rbx
    mov rbx, $slot
    mov rdi, $key_size
    mov esi, 8
    mov ecx, 8
    xor r8d, r8d
    call @__fol_tab_new
    mov [rbx], rax
    pop rbx
.done:
    ret
}

// Keeps a closure for a keeper as an owner of its environment, giving up the
// one this thread kept at the site.
.export fn fol_rt_callback_keep(keeper: ptr, site: ptr, closure: ptr) -> void {
    push rbx
    sub rsp, 32
    mov [rsp], $keeper
    mov [rsp + 16], $site
    mov rbx, $closure
    mov rdi, [rbx + 8]
    call @fol_rt_closure_retain
    call @__fol_rt_thread
    mov rax, [rax + 24]
    mov [rsp + 8], rax
    call @__fol_kept_lock
    lea rdi, [rip + @kept_closures]
    mov esi, 24
    mov edx, 16
    call @__fol_kept_open
    mov rdi, rax
    mov rsi, rsp
    mov rdx, rbx
    call @__fol_tab_insert
    xor ecx, ecx
    test rax, rax
    cmovz rcx, [rdx + 8]
    movdqu xmm0, [rbx]
    movdqu [rdx], xmm0
    mov rbx, rcx
    lea rdi, [rip + @kept_lock]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @fol_rt_closure_drop
    add rsp, 32
    pop rbx
    ret
}

// Records val under a keeper in the table at slot.
fn __fol_kept_add(slot: ptr, keeper: ptr, val: ptr, val_size: u64) -> void {
    push rbx; push r12; push r13
    sub rsp, 16
    mov rbx, $slot
    mov r12, $val
    mov r13, $val_size
    mov [rsp], $keeper
    call @__fol_kept_lock
    inc qword ptr [rip + @kept_sequence]
    mov rax, [rip + @kept_sequence]
    mov [rsp + 8], rax
    mov rdi, rbx
    mov esi, 16
    mov rdx, r13
    call @__fol_kept_open
    mov rdi, rax
    mov rsi, rsp
    mov rdx, r12
    call @__fol_tab_insert
    lea rdi, [rip + @kept_lock]
    call @__fol_rt_unlock
    add rsp, 16
    pop r13; pop r12; pop rbx
    ret
}

// Hands a table built with fol_rt_alloc to a keeper.
.export fn fol_rt_callback_keep_table(keeper: ptr, table: ptr, size: u64, align: u64) -> void {
    sub rsp, 24
    mov [rsp], $table
    mov [rsp + 8], $size
    mov [rsp + 16], $align
    mov rsi, $keeper
    lea rdi, [rip + @kept_tables]
    mov rdx, rsp
    mov ecx, 24
    call @__fol_kept_add
    add rsp, 24
    ret
}

// Allocates a context that keeps itself until it is released.
.export fn fol_rt_callback_context_new() -> ptr {
    push rbx
    mov edi, 8
    mov esi, 8
    call @fol_rt_alloc
    mov rbx, rax
    mov rdi, rax
    mov rsi, rax
    mov edx, 8
    mov ecx, 8
    call @fol_rt_callback_keep_table
    mov rax, rbx
    pop rbx
    ret
}

// Makes the release of keeper also release what context keeps.
.export fn fol_rt_callback_bind(keeper: ptr, context: ptr) -> void {
    sub rsp, 24
    mov [rsp], $context
    mov rsi, $keeper
    lea rdi, [rip + @kept_aliases]
    mov rdx, rsp
    mov ecx, 8
    call @__fol_kept_add
    add rsp, 24
    ret
}

// Removes one entry of a keeper, copying its value to out. Returns 0 when the
// keeper has none left.
fn __fol_kept_take(tab: ptr, keeper: ptr, out: ptr) -> u64 {
    push rbx; push r12; push r13
    sub rsp, 32
    xor eax, eax
    test $tab, $tab
    jz .done
    mov rbx, $tab
    mov r12, $out
    // The smallest key of the keeper locates its first entry.
    mov [rsp], $keeper
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov rsi, rsp
    call @__fol_tab_find
    mov rsi, rax
    cmp rsi, [rbx + 16]
    jae .none
    mov rcx, rsi
    shl rcx, 5
    add rcx, [rbx + 8]
    cmp rdx, [rcx]
    jb .located
    xor edx, edx
    inc rsi
    add rcx, 32
    cmp rsi, [rbx + 16]
    jae .none
.located:
    mov rax, rdx
    imul rax, [rbx + 64]
    add rax, [rcx + 16]
    mov rax, [rax]
    cmp rax, [rsp]
    jne .none
    mov [rsp + 8], rsi
    mov [rsp + 16], rdx
    mov rsi, rdx
    imul rsi, [rbx + 72]
    add rsi, [rcx + 24]
    mov rdi, r12
    mov rdx, [rbx + 48]
    call @__fol_rt_move
    mov rdi, rbx
    mov rsi, [rsp + 8]
    mov rdx, [rsp + 16]
    call @__fol_tab_remove
    mov eax, 1
    jmp .done
.none:
    xor eax, eax
.done:
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Moves what is kept directly under one key to two lists: environments of
// closures at lists, and {address, size, align} of tables at lists + 24.
fn __fol_kept_collect(keeper: ptr, lists: ptr) -> void {
    push rbx
    push r12
    sub rsp, 24
    mov rbx, $keeper
    mov r12, $lists
.closure:
    mov rdi, [rip + @kept_closures]
    mov rsi, rbx
    mov rdx, rsp
    call @__fol_kept_take
    test eax, eax
    jz .table
    mov rdi, r12
    mov esi, 8
    call @__fol_rt_thread_slot
    mov rcx, [rsp + 8]
    mov [rax], rcx
    jmp .closure
.table:
    mov rdi, [rip + @kept_tables]
    mov rsi, rbx
    mov rdx, rsp
    call @__fol_kept_take
    test eax, eax
    jz .done
    lea rdi, [r12 + 24]
    mov esi, 24
    call @__fol_rt_thread_slot
    movdqu xmm0, [rsp]
    movdqu [rax], xmm0
    mov rcx, [rsp + 16]
    mov [rax + 16], rcx
    jmp .table
.done:
    add rsp, 24
    pop r12
    pop rbx
    ret
}

// Drops everything kept by a keeper and by the contexts bound to it, outside
// the lock and environments first.
.export fn fol_rt_callback_release(keeper: ptr) -> void {
    push rbx
    push r12
    sub rsp, 56
    mov rbx, $keeper
    pxor xmm0, xmm0
    movdqu [rsp], xmm0
    movdqu [rsp + 16], xmm0
    movdqu [rsp + 32], xmm0
    call @__fol_kept_lock
.alias:
    mov rdi, [rip + @kept_aliases]
    mov rsi, rbx
    lea rdx, [rsp + 48]
    call @__fol_kept_take
    test eax, eax
    jz .own
    mov rdi, [rsp + 48]
    mov rsi, rsp
    call @__fol_kept_collect
    jmp .alias
.own:
    mov rdi, rbx
    mov rsi, rsp
    call @__fol_kept_collect
    lea rdi, [rip + @kept_lock]
    call @__fol_rt_unlock
    xor ebx, ebx
.environment:
    cmp rbx, [rsp + 8]
    jae .tables
    mov rax, [rsp]
    mov rdi, [rax + rbx*8]
    call @fol_rt_closure_drop
    inc rbx
    jmp .environment
.tables:
    mov r12, [rsp + 24]
    mov rbx, [rsp + 32]
.table:
    test rbx, rbx
    jz .lists
    mov rdi, [r12]
    mov rsi, [r12 + 8]
    mov rdx, [r12 + 16]
    call @fol_rt_free
    add r12, 24
    dec rbx
    jmp .table
.lists:
    mov rdi, [rsp]
    mov rsi, [rsp + 16]
    mov edx, 8
    call @fol_rt_free
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 40]
    mov edx, 8
    call @fol_rt_free
    add rsp, 56
    pop r12
    pop rbx
    ret
}

// Copies the closure a provider is invoking to out and marks its callback
// running. Kind 0 is lent without a context, 1 lent with a context that must
// not be null, 2 kept under the context.
.export fn fol_rt_callback_begin(kind: u64, context: ptr, site: ptr, symbol: ptr, symbol_len: u64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, $kind
    mov rbp, $context
    mov r12, $site
    mov r13, $symbol
    mov r14, $symbol_len
    mov r15, $out
    test rbx, rbx
    jz .search
    test rbp, rbp
    jz .no_context
.search:
    call @__fol_rt_thread
    cmp rbx, 2
    je .kept
    // Scan this thread's loans from the newest.
    mov rcx, [rax + 48]
    lea rdx, [rcx + rcx*2]
    shl rdx, 3
    add rdx, [rax + 40]
.loan:
    test rcx, rcx
    jz .out_of_scope
    sub rdx, 24
    dec rcx
    cmp [rdx], r12
    jne .loan
    movdqu xmm0, [rdx + 8]
    movdqu [r15], xmm0
    mov rbx, rax
    jmp .activate
.kept:
    mov rbx, rax
    mov [rsp], rbp
    mov rcx, [rax + 24]
    mov [rsp + 8], rcx
    mov [rsp + 16], r12
    call @__fol_kept_lock
    mov rdi, [rip + @kept_closures]
    xor ecx, ecx
    test rdi, rdi
    jz .looked_up
    mov rsi, rsp
    call @__fol_tab_find
    test ecx, ecx
    jz .looked_up
    mov rsi, [rip + @kept_closures]
    shl rax, 5
    add rax, [rsi + 8]
    shl rdx, 4
    add rdx, [rax + 24]
    movdqu xmm0, [rdx]
    movdqu [r15], xmm0
.looked_up:
    mov ebp, ecx
    lea rdi, [rip + @kept_lock]
    call @__fol_rt_unlock
    test ebp, ebp
    jz .out_of_scope
.activate:
    lea rdi, [rbx + 64]
    mov esi, 16
    call @__fol_rt_thread_slot
    mov [rax], r13
    mov [rax + 8], r14
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.no_context:
    lea rdi, [rip + @msg_open]
    lea rsi, [rip + @msg_null_context]
    jmp .refuse
.out_of_scope:
    lea rdi, [rip + @msg_open_callback]
    lea rsi, [rip + @msg_out_of_scope]
.refuse:
    mov rdx, r13
    mov rcx, r14
    call @__fol_rt_abort_naming
    jmp .done
}

// Marks this thread's innermost running callback finished.
.export fn fol_rt_callback_end() -> void {
    sub rsp, 8
    call @__fol_rt_thread_find
    test rax, rax
    jz .done
    cmp qword ptr [rax + 72], 0
    je .done
    dec qword ptr [rax + 72]
.done:
    add rsp, 8
    ret
}
