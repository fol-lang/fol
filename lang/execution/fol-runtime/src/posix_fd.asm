.arch x86_64
.abi sysv64

// Descriptor handles, path arguments and result values shared by the calls
// into the operating system.

.section .data, align=8
// Descriptors behind handles 100 and up, as a slot table whose entries hold
// +0 users, +8 descriptor, +12 kind.
fd_table:
    .quad 0, 0, 0
fd_next:
    .quad 100
// Permanent entries of the three standard streams.
fd_standard:
    .quad 1
    .u32 0, 16
    .quad 1
    .u32 1, 16
    .quad 1
    .u32 2, 16

.section .text, align=16

// Closes a descriptor, ignoring negative ones and the outcome.
.export fn __fol_rt_close(fd: i32) -> void {
    test edi, edi
    js .done
    mov eax, 3
    syscall
.done:
    ret
}

// Duplicates a descriptor as close-on-exec at or above the given number.
.export fn __fol_rt_dup(fd: i32, least: u64) -> i64 {
    mov rdx, rsi
    mov esi, 1030
    mov eax, 72
    syscall
    ret
}

// Retries an interrupted call with up to three arguments and a zero fourth.
.export fn __fol_rt_retry(number: u64, a: u64, b: u64, c: u64) -> i64 {
    mov r8, rdi
    mov rdi, rsi
    mov rsi, rdx
    mov rdx, rcx
    xor r10d, r10d
.again:
    mov rax, r8
    syscall
    cmp rax, -4
    je .again
    ret
}

// Takes count consecutive handle numbers; returns the first or a failure code.
.export fn __fol_rt_fd_reserve(count: u64) -> i64 {
    mov rax, [rip + @fd_next]
.again:
    mov rdx, rax
    add rdx, rdi
    jo .exhausted
    lock cmpxchg [rip + @fd_next], rdx
    jne .again
    ret
.exhausted:
    mov rax, -4099
    ret
}

// Publishes a descriptor under a reserved handle and marks it close-on-exec.
.export fn __fol_rt_fd_insert(handle: i64, fd: i32, kind: u32) -> void {
    push rbx; push r12; push r13
    lea rbx, [rdi - 100]
    mov r12d, esi
    mov r13d, edx
    // fcntl F_GETFD, then F_SETFD with FD_CLOEXEC added
    mov edi, r12d
    mov esi, 1
    mov eax, 72
    syscall
    test rax, rax
    js .marked
    test eax, 1
    jnz .marked
    mov edi, r12d
    mov esi, 2
    lea rdx, [rax + 1]
    mov eax, 72
    syscall
.marked:
    mov edi, 16
    mov esi, 8
    call @fol_rt_alloc
    mov qword ptr [rax], 1
    mov [rax + 8], r12d
    mov [rax + 12], r13d
    mov r12, rax
    lea rdi, [rip + @fd_table]
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_slots_store
    pop r13; pop r12; pop rbx
    ret
}

// Gives a new descriptor a handle. A failure code passes through unchanged.
.export fn __fol_rt_fd_add(fd: i64, kind: u32) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12d, esi
    mov rax, rdi
    test rdi, rdi
    js .done
    mov edi, 1
    call @__fol_rt_fd_reserve
    mov r13, rax
    test rax, rax
    js .close
    mov rdi, rax
    mov esi, ebx
    mov edx, r12d
    call @__fol_rt_fd_insert
    mov rax, r13
    jmp .done
.close:
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r13
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Slot tables map handle numbers, which are never given twice, to entries whose
// first word counts users: +0 directory of pages, +8 pages it has room for,
// +16 newest page. A page holds 512 slots and the count of those in use, and is
// freed once it is empty and older than the newest. One shared lock guards all
// tables. An entry stays valid while borrowed, even after its slot is emptied.

// Address of an index's slot, or null when its page is absent.
fn slot_find(table: ptr, index: u64) -> ptr {
    xor eax, eax
    mov rcx, rsi
    shr rcx, 9
    cmp rcx, [rdi + 8]
    jae .done
    mov rdx, [rdi]
    mov rdx, [rdx + rcx*8]
    test rdx, rdx
    jz .done
    and esi, 511
    lea rax, [rdx + rsi*8]
.done:
    ret
}

// Frees a page that is empty and not the newest.
fn page_settle(table: ptr, page: u64) -> void {
    cmp rsi, [rdi + 16]
    je .done
    mov rax, [rdi]
    lea rax, [rax + rsi*8]
    mov rdi, [rax]
    test rdi, rdi
    jz .done
    cmp qword ptr [rdi + 4096], 0
    jne .done
    mov qword ptr [rax], 0
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Empties the slot of an index whose page is present.
fn slot_vacate(table: ptr, index: u64) -> void {
    mov rcx, rsi
    shr rcx, 9
    mov rdx, [rdi]
    mov rdx, [rdx + rcx*8]
    and esi, 511
    mov qword ptr [rdx + rsi*8], 0
    dec qword ptr [rdx + 4096]
    mov rsi, rcx
    jmp @page_settle
}

// Stores an entry at an index, growing the table to hold it.
.export fn __fol_rt_slots_store(table: ptr, index: u64, entry: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rsi
    shr r14, 9
    mov edi, 9
    call @__fol_rt_shared_lock
    mov rsi, [rbx + 8]
    cmp r14, rsi
    jb .roomy
    lea r15, [r14 + r14 + 8]
    mov rdi, [rbx]
    shl rsi, 3
    lea rdx, [r15*8]
    mov ecx, 8
    call @__fol_rt_own_realloc
    mov [rbx], rax
    mov [rbx + 8], r15
.roomy:
    mov rsi, [rbx + 16]
    cmp r14, rsi
    jbe .page
    mov [rbx + 16], r14
    mov rdi, rbx
    call @page_settle
.page:
    mov rax, [rbx]
    lea r15, [rax + r14*8]
    mov rax, [r15]
    test rax, rax
    jnz .store
    mov edi, 4104
    mov esi, 8
    call @__fol_rt_own_alloc
    mov [r15], rax
.store:
    inc qword ptr [rax + 4096]
    and r12d, 511
    mov [rax + r12*8], r13
    mov edi, 9
    call @__fol_rt_shared_unlock
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Borrows the entry at an index, or takes it out of the table when take is
// set. Returns null for an empty slot.
.export fn __fol_rt_slots_load(table: ptr, index: u64, take: u64) -> ptr {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    xor r14d, r14d
    mov edi, 9
    call @__fol_rt_shared_lock
    mov rdi, rbx
    mov rsi, r12
    call @slot_find
    test rax, rax
    jz .unlock
    mov r14, [rax]
    test r14, r14
    jz .unlock
    test r13, r13
    jnz .take
    lock inc qword ptr [r14]
    jmp .unlock
.take:
    mov rdi, rbx
    mov rsi, r12
    call @slot_vacate
.unlock:
    mov edi, 9
    call @__fol_rt_shared_unlock
    mov rax, r14
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Borrows the entry behind a handle whose kind is a bit of kinds; bit 31 also
// admits the standard streams. Returns failure when there is none.
.export fn __fol_rt_fd_get(handle: i64, kinds: u32, failure: i64) -> ptr {
    push rbx; push r12
    sub rsp, 8
    mov ebx, esi
    mov r12, rdx
    cmp rdi, 2
    ja .table
    test esi, esi
    jns .table
    shl rdi, 4
    lea rax, [rip + @fd_standard]
    add rax, rdi
    lock inc qword ptr [rax]
    jmp .done
.table:
    lea rsi, [rdi - 100]
    lea rdi, [rip + @fd_table]
    xor edx, edx
    call @__fol_rt_slots_load
    test rax, rax
    jz .missing
    mov ecx, [rax + 12]
    bt ebx, ecx
    jc .done
    mov rdi, rax
    call @__fol_rt_fd_put
.missing:
    mov rax, r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Borrows the entry behind any handle, standard streams included.
.export fn __fol_rt_fd_resolve(handle: i64) -> ptr {
    sub rsp, 8
    mov esi, -1
    mov rdx, -4096
    call @__fol_rt_fd_get
    add rsp, 8
    ret
}

// Returns a borrowed entry; the descriptor closes with its last user.
.export fn __fol_rt_fd_put(entry: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    push rbx
    mov rbx, rdi
    mov edi, [rdi + 8]
    call @__fol_rt_close
    mov rdi, rbx
    pop rbx
    mov esi, 16
    mov edx, 8
    jmp @fol_rt_free
.done:
    ret
}

// Returns a borrowed entry and ends the call with the given result.
.export fn __fol_rt_fd_finish(entry: ptr, result: i64) -> i64 {
    push rbx
    mov rbx, rsi
    call @__fol_rt_fd_put
    mov rdi, rbx
    call @__fol_rt_finish
    pop rbx
    ret
}

// Runs a system call on any handle's descriptor and ends the call with its
// result. A negative verdict replaces the system call.
.export fn __fol_rt_fd_call(handle: i64, number: u64, b: u64, c: u64, verdict: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    call @__fol_rt_fd_resolve
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rax, r15
    test rax, rax
    js .finish
    mov rdi, r12
    mov esi, [rbx + 8]
    mov rdx, r13
    mov rcx, r14
    call @__fol_rt_retry
.finish:
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_fd_finish
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// One when a live handle owns the given descriptor number.
.export fn __fol_rt_fd_owned(fd: i32) -> u64 {
    push rbx; push r12; push r13
    mov ebx, edi
    lea r12, [rip + @fd_table]
    mov edi, 9
    call @__fol_rt_shared_lock
    xor r13d, r13d
    mov rsi, [r12 + 8]
    mov rdi, [r12]
.page:
    test rsi, rsi
    jz .unlock
    dec rsi
    mov rdx, [rdi + rsi*8]
    test rdx, rdx
    jz .page
    mov ecx, 512
.slot:
    dec rcx
    js .page
    mov rax, [rdx + rcx*8]
    test rax, rax
    jz .slot
    cmp [rax + 8], ebx
    jne .slot
    mov r13d, 1
.unlock:
    mov edi, 9
    call @__fol_rt_shared_unlock
    mov rax, r13
    pop r13; pop r12; pop rbx
    ret
}

// Drops the handle when its kind is a bit of kinds: 0, or failure.
.export fn __fol_rt_fd_remove(handle: i64, kinds: u32, failure: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rdx
    and esi, 0x7fffffff
    call @__fol_rt_fd_get
    test rax, rax
    js .done
    mov rdi, rax
    call @__fol_rt_fd_put
    lea rdi, [rip + @fd_table]
    lea rsi, [rbx - 100]
    mov edx, 1
    call @__fol_rt_slots_load
    mov rdi, rax
    mov rax, r12
    test rdi, rdi
    jz .done
    call @__fol_rt_fd_put
    xor eax, eax
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn fol_rt_fd_adopt(raw: i64) -> i64 {
    sub rsp, 8
    mov rax, -4139
    mov ecx, 0x7fffffff
    cmp rdi, rcx
    ja .finish
    xor esi, esi
    call @__fol_rt_dup
    mov rdi, rax
    mov esi, 16
    call @__fol_rt_fd_add
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_fd_raw(handle: i64) -> i64 {
    push rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov ebx, [rax + 8]
    mov rdi, rax
    call @__fol_rt_fd_put
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop rbx
    ret
}

.export fn fol_rt_fd_close(handle: i64) -> i64 {
    sub rsp, 8
    mov rax, -4138
    cmp rdi, 2
    jbe .finish
    mov esi, -1
    mov rdx, -4096
    call @__fol_rt_fd_remove
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Removes a handle when it has no other borrowers and returns its raw fd
// without closing it; returns -16 (-EBUSY) if still borrowed, or a negative error.
.export fn __fol_rt_fd_take_raw(handle: i64) -> i64 {
    push rbx; push r12; push r13
    mov rax, -4138
    cmp rdi, 2
    jbe .done
    lea rbx, [rdi - 100]
    mov edi, 9
    call @__fol_rt_shared_lock
    mov r13, -4096
    lea rdi, [rip + @fd_table]
    mov rsi, rbx
    call @slot_find
    test rax, rax
    jz .unlock
    mov r12, [rax]
    test r12, r12
    jz .unlock
    mov r13, -16
    cmp qword ptr [r12], 1
    jne .unlock
    mov r13, r12
    lea rdi, [rip + @fd_table]
    mov rsi, rbx
    call @slot_vacate
.unlock:
    mov edi, 9
    call @__fol_rt_shared_unlock
    mov rax, r13
    test rax, rax
    js .done
    mov ebx, [r13 + 8]
    mov rdi, r13
    mov esi, 16
    mov edx, 8
    call @fol_rt_free
    mov rax, rbx
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Copies a text argument as a NUL-terminated string and gives its length in
// rdx. Returns null when the text holds a NUL byte.
.export fn __fol_rt_cpath(p: ptr, len: u64) -> ptr {
    push rbx
    sub rsp, 32
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    xor ebx, ebx
    xor eax, eax
.scan:
    cmp rax, rsi
    je .copy
    cmp byte ptr [rdi + rax], 0
    je .release
    inc rax
    jmp .scan
.copy:
    call @fol_rt_cstr_new
    mov rbx, rax
.release:
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rdx, [rsp + 8]
    mov rax, rbx
    add rsp, 32
    pop rbx
    ret
}

// Releases a string made by __fol_rt_cpath; null is ignored.
.export fn __fol_rt_cpath_free(p: ptr) -> void {
    test rdi, rdi
    jz .done
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Runs a system call on a path argument with two further arguments, retrying
// interruptions. A path holding a NUL byte gives nul_code.
.export fn __fol_rt_path_call(number: u64, p: ptr, len: u64, b: u64, c: u64, nul_code: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rdi
    mov r13, rcx
    mov r14, r8
    mov r15, r9
    mov rdi, rsi
    mov rsi, rdx
    call @__fol_rt_cpath
    mov rbx, rax
    test rax, rax
    jz .done
    mov rdi, r12
    mov rsi, rbx
    mov rdx, r13
    mov rcx, r14
    call @__fol_rt_retry
    mov r15, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
.done:
    mov rax, r15
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// The same for the calls whose NUL failure names the file.
.export fn __fol_rt_file_call(number: u64, p: ptr, len: u64, b: u64, c: u64) -> i64 {
    sub rsp, 8
    mov r9, -4100
    call @__fol_rt_path_call
    add rsp, 8
    ret
}

// Opens a path argument close-on-exec with mode 0666.
.export fn __fol_rt_open_path(p: ptr, len: u64, flags: u64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    or rcx, 0x80000
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 2
    mov r8d, 0x1b6
    call @__fol_rt_file_call
    add rsp, 8
    ret
}

// Stores p[0..count] of elements of size bytes as a new vector in out.
.export fn __fol_rt_out_vec(out: ptr, p: ptr, count: u64, size: u64) -> void {
    push rbx; push r12; push r13
    test rdi, rdi
    jz .done
    mov rbx, rdi
    mov r12, rsi
    mov [rbx + 8], rdx
    mov [rbx + 16], rdx
    imul rdx, rcx
    mov r13, rdx
    mov rdi, rdx
    mov rsi, rcx
    call @fol_rt_alloc
    mov [rbx], rax
    mov rdi, rax
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Appends bytes as a text to a vector of texts, replacing malformed UTF-8.
.export fn __fol_rt_list_push(list: ptr, p: ptr, len: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov esi, 1
    mov edx, 16
    mov ecx, 8
    call @__fol_rt_vec_grow
    mov rdi, [rbx + 8]
    shl rdi, 4
    add rdi, [rbx]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_out_text
    inc qword ptr [rbx + 8]
    pop r13; pop r12; pop rbx
    ret
}

// Moves a vector of texts to out, or releases it when out is null.
.export fn __fol_rt_list_take(list: ptr, out: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    test rsi, rsi
    jz .drop
    movdqu xmm0, [rbx]
    movdqu [r12], xmm0
    mov rax, [rbx + 16]
    mov [r12 + 16], rax
    jmp .done
.drop:
    mov r13, [rbx + 8]
    mov r12, [rbx]
.text:
    test r13, r13
    jz .free
    mov rdi, [r12]
    mov rsi, [r12 + 8]
    call @__fol_rt_str_unalloc
    add r12, 16
    dec r13
    jmp .text
.free:
    mov rdi, [rbx]
    mov rsi, [rbx + 16]
    shl rsi, 4
    mov edx, 8
    call @fol_rt_free
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Negative, zero or positive as text a orders before, with or after text b.
fn text_order(a: ptr, b: ptr) -> i64 {
    mov r8, [rdi + 8]
    mov r9, [rsi + 8]
    mov rdi, [rdi]
    mov rsi, [rsi]
    xor ecx, ecx
.byte_of:
    cmp rcx, r8
    je .length
    cmp rcx, r9
    je .length
    movzx eax, byte ptr [rdi + rcx]
    movzx edx, byte ptr [rsi + rcx]
    inc rcx
    sub rax, rdx
    jz .byte_of
    ret
.length:
    mov rax, r8
    sub rax, r9
    ret
}

// Sorts a vector of texts by their bytes with a merge sort whose runs double.
// Frame: +0 spare array, +8 run length, +16 end of the merge, +24 count.
.export fn __fol_rt_list_sort(list: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rax, [rdi + 8]
    mov [rsp + 24], rax
    cmp rax, 2
    jb .done
    mov rbx, [rdi]
    shl rax, 4
    mov rdi, rax
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp], rax
    mov qword ptr [rsp + 8], 1
.width:
    xor r12d, r12d
.merge:
    // Runs r12..r14 and r14..end merge into the spare array from rbp.
    mov rbp, r12
    mov r14, r12
    add r14, [rsp + 8]
    cmp r14, [rsp + 24]
    cmova r14, [rsp + 24]
    mov r13, r14
    mov r15, r14
    add r15, [rsp + 8]
    cmp r15, [rsp + 24]
    cmova r15, [rsp + 24]
    mov [rsp + 16], r15
.pick:
    cmp r12, r14
    jae .right
    cmp r13, [rsp + 16]
    jae .left
    mov rdi, r12
    shl rdi, 4
    add rdi, rbx
    mov rsi, r13
    shl rsi, 4
    add rsi, rbx
    call @text_order
    test rax, rax
    jg .right
.left:
    mov rax, r12
    inc r12
    jmp .copy
.right:
    cmp r13, [rsp + 16]
    jae .merged
    mov rax, r13
    inc r13
.copy:
    shl rax, 4
    movdqu xmm0, [rbx + rax]
    mov rcx, rbp
    shl rcx, 4
    add rcx, [rsp]
    movdqu [rcx], xmm0
    inc rbp
    jmp .pick
.merged:
    mov r12, [rsp + 16]
    cmp r12, [rsp + 24]
    jb .merge
    mov rdi, rbx
    mov rsi, [rsp]
    mov rdx, [rsp + 24]
    shl rdx, 4
    call @__fol_rt_memcpy
    shl qword ptr [rsp + 8], 1
    mov rax, [rsp + 8]
    cmp rax, [rsp + 24]
    jb .width
    mov rdi, [rsp]
    mov rsi, [rsp + 24]
    shl rsi, 4
    mov edx, 8
    call @fol_rt_free
.done:
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn __fol_rt_out_words(out: ptr, p: ptr, count: u64) -> void {
    mov ecx, 8
    jmp @__fol_rt_out_vec
}

.export fn __fol_rt_out_bytes(out: ptr, p: ptr, count: u64) -> void {
    mov ecx, 1
    jmp @__fol_rt_out_vec
}

// Ends a call whose result is a word vector: a failure code in count stores an
// empty one.
.export fn __fol_rt_finish_words(out: ptr, p: ptr, count: i64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    call @__fol_rt_finish
    xor edx, edx
    test rax, rax
    cmovns rdx, rax
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_out_words
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Stores bytes as a text in out, replacing malformed UTF-8.
.export fn __fol_rt_out_text(out: ptr, p: ptr, len: u64) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdi
    test rdi, rdi
    jz .done
    mov rdi, rsi
    mov rsi, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_str_set
    mov rdi, rsp
    call @__fol_rt_text_free
.done:
    add rsp, 32
    pop rbx
    ret
}

// Writes all bytes, retrying interruptions and partial writes: 0 or a failure.
.export fn __fol_rt_write_full(fd: i32, p: ptr, len: u64) -> i64 {
.more:
    test rdx, rdx
    jz .complete
    mov eax, 1
    syscall
    cmp rax, -4
    je .more
    test rax, rax
    js .done
    jz .stuck
    add rsi, rax
    sub rdx, rax
    jmp .more
.stuck:
    mov rax, -4106
    ret
.complete:
    xor eax, eax
.done:
    ret
}

// Byte buffers hold +0 data, +8 length, +16 capacity.
// Makes the capacity at least the given size.
.export fn __fol_rt_buf_reserve(buf: ptr, capacity: u64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    cmp r12, [rbx + 16]
    jbe .done
    mov rdi, [rbx]
    mov rsi, [rbx + 16]
    mov rdx, r12
    mov ecx, 1
    call @fol_rt_realloc
    mov [rbx], rax
    mov [rbx + 16], r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Reads once from a descriptor onto the end of a buffer. Returns the byte
// count, zero at the end, or a system error.
.export fn __fol_rt_buf_read(fd: i32, buf: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov ebx, edi
    mov r12, rsi
    mov rsi, [r12 + 16]
    cmp [r12 + 8], rsi
    jb .read
    add rsi, rsi
    mov eax, 8192
    cmp rsi, rax
    cmovb rsi, rax
    mov rdi, r12
    call @__fol_rt_buf_reserve
.read:
    mov rdx, [r12]
    add rdx, [r12 + 8]
    mov rcx, [r12 + 16]
    sub rcx, [r12 + 8]
    xor edi, edi
    mov esi, ebx
    call @__fol_rt_retry
    test rax, rax
    js .done
    add [r12 + 8], rax
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Reads once through a borrowed entry into a new buffer of count bytes. The
// call takes extra as its fourth argument and is repeated after an
// interruption when retry is set. Returns the byte count or a system error.
.export fn __fol_rt_receive(entry: ptr, number: u64, count: u64, extra: u64, retry: u64, buf: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rcx
    mov r14, r8
    mov r15, r9
    mov [r15 + 16], rdx
    mov qword ptr [r15 + 8], 0
    mov rdi, rdx
    mov esi, 1
    call @__fol_rt_raw_alloc
    mov [r15], rax
.again:
    mov edi, [rbx + 8]
    mov rsi, [r15]
    mov rdx, [r15 + 16]
    mov r10, r13
    xor r8d, r8d
    xor r9d, r9d
    mov rax, r12
    syscall
    test rax, rax
    js .failed
    mov [r15 + 8], rax
    jmp .done
.failed:
    cmp rax, -4
    jne .done
    test r14, r14
    jnz .again
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Ends a call whose result is a buffer: a failure code stores an empty vector.
.export fn __fol_rt_finish_bytes(out: ptr, buf: ptr, result: i64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    call @__fol_rt_finish
    test rax, rax
    jns .store
    mov qword ptr [r12 + 8], 0
.store:
    mov rdi, r12
    mov rsi, rbx
    call @__fol_rt_buf_take
    add rsp, 8
    pop r12; pop rbx
    ret
}

// The same for a text, replacing malformed UTF-8.
.export fn __fol_rt_finish_text(out: ptr, buf: ptr, result: i64) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    call @__fol_rt_finish
    xor edx, edx
    test rax, rax
    cmovns rdx, [r12 + 8]
    mov rdi, rbx
    mov rsi, [r12]
    call @__fol_rt_out_text
    mov rdi, r12
    call @__fol_rt_buf_free
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn __fol_rt_buf_free(buf: ptr) -> void {
    mov rsi, [rdi + 16]
    mov rdi, [rdi]
    mov edx, 1
    jmp @fol_rt_free
}

// Moves a buffer into a byte vector, trimming it to its length.
.export fn __fol_rt_buf_take(buf: ptr, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    test rsi, rsi
    jz .drop
    mov rdi, [rbx]
    mov rsi, [rbx + 16]
    mov rdx, [rbx + 8]
    mov ecx, 1
    call @fol_rt_realloc
    mov [r12], rax
    mov rax, [rbx + 8]
    mov [r12 + 8], rax
    mov [r12 + 16], rax
    jmp .done
.drop:
    call @__fol_rt_buf_free
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}
