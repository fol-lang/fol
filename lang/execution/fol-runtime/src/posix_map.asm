.arch x86_64
.abi sysv64

// Memory mappings behind handles 1 and up. An entry holds +0 users,
// +8 address, +16 length, +24 protection, +32 write lock.

.section .rodata, align=8
shared_directory:
    .ascii "/dev/shm/\0"

.section .data, align=8
map_table:
    .quad 0, 0, 0
map_next:
    .quad 1

.section .text, align=16

.export fn fol_rt_mmap_open(handle: i64, offset: i64, length: i64, prot: i64, shared: u8) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rsi
    mov r12, rdx
    mov r13, rcx
    mov r14d, r8d
    mov rax, -4108
    test rsi, rsi
    js .finish
    test rdx, rdx
    jle .finish
    mov rax, -4109
    lea rdx, [rcx - 1]
    cmp rdx, 2
    ja .finish
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov r15, rax
    // mmap(null, length, prot, MAP_SHARED or MAP_PRIVATE, fd, offset)
    mov r8d, [rax + 8]
    xor edi, edi
    mov rsi, r12
    mov rdx, r13
    mov r10d, 2
    mov eax, 1
    test r14b, r14b
    cmovnz r10d, eax
    mov r9, rbx
    mov eax, 9
    syscall
    mov rbx, rax
    mov rdi, r15
    call @__fol_rt_fd_put
    mov rax, rbx
    cmp rax, -4096
    ja .finish
    mov edi, 40
    mov esi, 8
    call @fol_rt_alloc
    mov qword ptr [rax], 1
    mov [rax + 8], rbx
    mov [rax + 16], r12
    mov [rax + 24], r13
    mov ebx, 1
    lock xadd [rip + @map_next], rbx
    lea rdi, [rip + @map_table]
    lea rsi, [rbx - 1]
    mov rdx, rax
    call @__fol_rt_slots_store
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Returns a borrowed entry; its last user unmaps the pages.
fn map_put(entry: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    push rbx
    mov rbx, rdi
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    mov eax, 11
    syscall
    mov rdi, rbx
    pop rbx
    mov esi, 40
    mov edx, 8
    jmp @fol_rt_free
.done:
    ret
}

.export fn fol_rt_mmap_close(map: i64) -> i64 {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @map_table]
    mov edx, 1
    call @__fol_rt_slots_load
    mov rdi, rax
    mov rax, -4110
    test rdi, rdi
    jz .finish
    call @map_put
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Borrows a mapping, or returns a failure code.
fn map_get(map: i64) -> ptr {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @map_table]
    xor edx, edx
    call @__fol_rt_slots_load
    mov rcx, -4110
    test rax, rax
    cmovz rax, rcx
    add rsp, 8
    ret
}

// Borrows a mapping that may be written, or returns a failure code.
fn map_writable(map: i64) -> ptr {
    sub rsp, 8
    call @map_get
    test rax, rax
    js .done
    test byte ptr [rax + 24], 2
    jnz .done
    mov rdi, rax
    call @map_put
    mov rax, -4115
.done:
    add rsp, 8
    ret
}

// Borrows a mapping for an access of len bytes at offset and locks it. access
// is 1 to read or 2 to write. rdx is the address of the first byte. Returns a
// failure code when the access is not allowed.
fn map_span(map: i64, offset: i64, len: u64, access: u64) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    call @map_get
    test rax, rax
    js .done
    mov rbx, rax
    mov r15, -4115
    mov rax, -4175
    cmp r14, 1
    cmove r15, rax
    test [rbx + 24], r14
    jz .refuse
    mov r15, -4176
    test r12, r12
    js .refuse
    mov r15, -4177
    mov rax, r12
    add rax, r13
    jc .refuse
    mov r15, -4178
    cmp rax, [rbx + 16]
    ja .refuse
    lea rdi, [rbx + 32]
    call @__fol_rt_lock
    mov rdx, [rbx + 8]
    add rdx, r12
    mov rax, rbx
    jmp .done
.refuse:
    mov rdi, rbx
    call @map_put
    mov rax, r15
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Unlocks and returns a mapping, and ends the call with the given result.
fn map_leave(entry: ptr, result: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    lea rdi, [rdi + 32]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @map_put
    mov rdi, r12
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn fol_rt_mmap_len(map: i64) -> i64 {
    push rbx
    call @map_get
    test rax, rax
    js .finish
    mov rbx, [rax + 16]
    mov rdi, rax
    call @map_put
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop rbx
    ret
}

// Writes changed pages back to the file and waits for them.
.export fn fol_rt_mmap_sync(map: i64) -> i64 {
    push rbx
    call @map_get
    test rax, rax
    js .refuse
    mov rbx, rax
    lea rdi, [rax + 32]
    call @__fol_rt_lock
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    mov edx, 4
    mov eax, 26
    syscall
    mov rdi, rbx
    mov rsi, rax
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop rbx
    ret
}

.export fn fol_rt_mmap_read_bytes(map: i64, offset: i64, count: i64, out: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdx
    mov r13, rcx
    mov rax, -4173
    test rdx, rdx
    js .refuse
    mov ecx, 1
    call @map_span
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, r13
    mov rsi, rdx
    mov rdx, r12
    call @__fol_rt_out_bytes
    mov rdi, rbx
    xor esi, esi
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, r13
    xor esi, esi
    xor edx, edx
    call @__fol_rt_out_bytes
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies bytes into a mapping; returns their count.
.export fn fol_rt_mmap_write_bytes(map: i64, offset: i64, bytes: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rdi
    mov r13, rsi
    mov rdi, rdx
    mov esi, 1
    call @__fol_rt_vec_slice
    mov r14, rax
    mov rdi, r12
    mov rsi, r13
    mov r12, rdx
    mov ecx, 2
    call @map_span
    test rax, rax
    js .refuse
    mov rbx, rax
    mov rdi, rdx
    mov rsi, r14
    mov rdx, r12
    call @__fol_rt_memcpy
    mov rdi, rbx
    mov rsi, r12
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_mmap_read_u32(map: i64, offset: i64) -> i64 {
    sub rsp, 8
    mov edx, 4
    mov ecx, 1
    call @map_span
    test rax, rax
    js .refuse
    mov rdi, rax
    mov esi, [rdx]
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_mmap_write_u32(map: i64, offset: i64, value: i64) -> i64 {
    push rbx
    mov ebx, edx
    mov edx, 4
    mov ecx, 2
    call @map_span
    test rax, rax
    js .refuse
    mov [rdx], ebx
    mov rdi, rax
    xor esi, esi
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    pop rbx
    ret
}

// Stores count copies of a 32-bit value; returns the count.
.export fn fol_rt_mmap_fill_u32(map: i64, offset: i64, count: i64, value: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rdx
    mov ebx, ecx
    mov rax, -4173
    test rdx, rdx
    js .refuse
    mov rax, -4174
    mov rcx, rdx
    shr rcx, 62
    jnz .refuse
    shl rdx, 2
    mov ecx, 2
    call @map_span
    test rax, rax
    js .refuse
    mov rsi, rax
    mov rdi, rdx
    mov eax, ebx
    mov rcx, r12
    // rep stosd
    .byte 0xf3, 0xab
    mov rdi, rsi
    mov rsi, r12
    call @map_leave
    jmp .done
.refuse:
    mov rdi, rax
    call @__fol_rt_finish
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Gives a new shared memory descriptor its size and a handle.
fn sized_memory(fd: i64, size: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov rax, rdi
    test rdi, rdi
    js .finish
    test rsi, rsi
    jz .register
    mov eax, 77
    syscall
    test rax, rax
    jns .register
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r12
    jmp .finish
.register:
    mov rdi, rbx
    mov esi, 10
    call @__fol_rt_fd_add
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Creates nameless shared memory of the given size.
.export fn fol_rt_memfd_create(name: ptr, len: u64, size: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rdx
    mov rax, -4169
    test rdx, rdx
    js .open
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4101
    test rbx, rbx
    jz .open
    mov rdi, rbx
    mov esi, 1
    mov eax, 319
    syscall
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_cpath_free
    mov rax, rbx
.open:
    mov rdi, rax
    mov rsi, r12
    call @sized_memory
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Builds "/dev/shm/<name>" from a name with an optional leading separator, or
// returns a failure code.
fn shared_path(name: ptr, len: u64) -> ptr {
    push rbx; push r12; push r13
    sub rsp, 32
    mov rdx, rsp
    call @__fol_rt_text
    mov r12, [rsp]
    mov r13, [rsp + 8]
    mov rbx, -4171
    test r13, r13
    jz .release
    cmp byte ptr [r12], 47
    jne .check
    inc r12
    dec r13
    jz .release
.check:
    cmp byte ptr [r12], 46
    jne .scan
    cmp r13, 1
    je .release
    cmp r13, 2
    jne .scan
    cmp byte ptr [r12 + 1], 46
    je .release
.scan:
    xor ecx, ecx
    mov edx, 1
.letter:
    mov al, byte ptr [r12 + rcx]
    cmp al, 47
    je .release
    test al, al
    jnz .next
    xor edx, edx
.next:
    inc rcx
    cmp rcx, r13
    jb .letter
    mov rbx, -4101
    test edx, edx
    jz .release
    lea rdi, [r13 + 10]
    mov esi, 1
    call @fol_rt_alloc
    mov rbx, rax
    mov rdi, rax
    lea rsi, [rip + @shared_directory]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, r12
    mov rdx, r13
    lea r12, [rax + r13]
    call @__fol_rt_memcpy
    mov byte ptr [r12], 0
.release:
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rax, rbx
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// Opens (0), opens or creates (1), or creates (2) named shared memory and
// gives it a size unless that is zero.
.export fn fol_rt_shm_open(name: ptr, len: u64, mode: i64, size: i64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdx
    mov r13, rcx
    mov rax, -4170
    test rcx, rcx
    js .open
    call @shared_path
    test rax, rax
    js .open
    mov rbx, rax
    // O_RDWR | O_CLOEXEC, with O_CREAT and O_EXCL as the mode asks
    mov esi, 0x80002
    test r12, r12
    jz .flags
    mov esi, 0x80042
    cmp r12, 1
    je .flags
    mov esi, 0x800c2
    mov rax, -4172
    cmp r12, 2
    jne .free
.flags:
    mov rdi, rbx
    mov edx, 0x180
    mov eax, 2
    syscall
.free:
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_cpath_free
    mov rax, rbx
.open:
    mov rdi, rax
    mov rsi, r13
    call @sized_memory
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_shm_unlink(name: ptr, len: u64) -> i64 {
    push rbx
    call @shared_path
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, rax
    mov eax, 87
    syscall
    mov rdi, rbx
    mov rbx, rax
    call @__fol_rt_cpath_free
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop rbx
    ret
}

// Bytes per row of a pixel stride with rdx zero, or a failure code with rdx
// one.
fn row_bytes(stride: i64) -> i64 {
    mov edx, 1
    mov rax, -4111
    test rdi, rdi
    jle .done
    mov rax, -4112
    mov rcx, rdi
    shr rcx, 62
    jnz .done
    lea rax, [rdi*4]
    xor edx, edx
.done:
    ret
}

// Clips pos..pos+size to 0..limit: rax is the length and rdx the start.
fn clip_span(pos: i64, size: i64, limit: u64) -> u64 {
    mov rax, rdi
    add rax, rsi
    jno .bounded
    mov rax, 0x7fffffffffffffff
.bounded:
    cmp rax, rdx
    cmovg rax, rdx
    xor ecx, ecx
    mov rdx, rdi
    test rdi, rdi
    cmovs rdx, rcx
    sub rax, rdx
    cmovle rax, rcx
    ret
}

// Fills a clipped rectangle of 32-bit pixels; returns the pixels written.
.export fn fol_rt_mmap_fill_rect_u32(map: i64, stride: i64, x: i64, y: i64, w: i64, h: i64, value: i64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    mov [rsp], r9
    mov rdi, rsi
    call @row_bytes
    mov rbp, rax
    test edx, edx
    jnz .finish
    xor eax, eax
    test r15, r15
    jle .finish
    cmp qword ptr [rsp], 0
    jle .finish
    mov rdi, rbx
    call @map_writable
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r13
    mov rsi, r15
    mov rdx, r12
    call @clip_span
    mov r12, rax
    mov r13, rdx
    mov rax, [rbx + 16]
    xor edx, edx
    div rbp
    mov rdi, r14
    mov rsi, [rsp]
    mov rdx, rax
    call @clip_span
    mov r14, rax
    mov r15, rax
    imul r15, r12
    test r15, r15
    jz .put
    // First pixel of the first row.
    imul rdx, rbp
    lea r13, [rdx + r13*4]
    add r13, [rbx + 8]
    lea rdi, [rbx + 32]
    call @__fol_rt_lock
    mov eax, [rsp + 80]
.row:
    mov rdi, r13
    mov rcx, r12
    // rep stosd
    .byte 0xf3, 0xab
    add r13, rbp
    dec r14
    jnz .row
    lea rdi, [rbx + 32]
    call @__fol_rt_unlock
.put:
    mov rdi, rbx
    call @map_put
    mov rax, r15
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Expands a 0xRRGGBB color into four 16-bit channels of xmm0.
fn color_words(color: u64) -> f64 {
    and edi, 0xffffff
    movd xmm0, edi
    pxor xmm1, xmm1
    punpcklbw xmm0, xmm1
    ret
}

// Blends count opaque pixels: each channel is (fg*a + bg*(255-a)) / 255,
// rounded. xmm0 holds the foreground and xmm5 the background channels.
fn blend_row(dst: ptr, alpha: ptr, count: u64) -> void {
    mov eax, 0x00ff00ff
    movd xmm6, eax
    pshufd xmm6, xmm6, 0
    mov eax, 0x00800080
    movd xmm7, eax
    pshufd xmm7, xmm7, 0
.pixel:
    movzx eax, byte ptr [rsi]
    movd xmm2, eax
    pshuflw xmm2, xmm2, 0
    movdqa xmm3, xmm6
    psubw xmm3, xmm2
    pmullw xmm2, xmm0
    pmullw xmm3, xmm5
    paddw xmm2, xmm3
    paddw xmm2, xmm7
    movdqa xmm3, xmm2
    psrlw xmm3, 8
    paddw xmm2, xmm3
    psrlw xmm2, 8
    packuswb xmm2, xmm2
    movd eax, xmm2
    or eax, -16777216
    mov [rdi], eax
    inc rsi
    add rdi, 4
    dec rdx
    jnz .pixel
    ret
}

// Draws a w by h coverage mask in two colors, clipped to the mapping; returns
// the pixels written.
// Frame: +0 h, +8 mask rows, +16 mask columns skipped; arguments from +96.
.export fn fol_rt_mmap_blit_alpha(map: i64, stride: i64, x: i64, y: i64, w: i64, h: i64, alpha: ptr, fg: i64, bg: i64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    mov [rsp], r9
    mov rdi, rsi
    call @row_bytes
    mov rbp, rax
    test edx, edx
    jnz .finish
    xor eax, eax
    test r15, r15
    jle .finish
    cmp qword ptr [rsp], 0
    jle .finish
    mov rdi, [rsp + 96]
    mov esi, 1
    call @__fol_rt_vec_slice
    mov [rsp + 8], rax
    mov rcx, rdx
    mov rax, r15
    mul qword ptr [rsp]
    mov rdx, rax
    mov rax, -4113
    jo .finish
    mov rax, -4114
    cmp rcx, rdx
    jb .finish
    mov rdi, rbx
    call @map_writable
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r13
    mov rsi, r15
    mov rdx, r12
    call @clip_span
    mov r12, rax
    // The mask columns left of the mapping are the start minus x.
    mov rax, rdx
    sub rax, r13
    add [rsp + 8], rax
    mov r13, rdx
    mov rax, [rbx + 16]
    xor edx, edx
    div rbp
    mov rdi, r14
    mov rsi, [rsp]
    mov rdx, rax
    call @clip_span
    mov rcx, rax
    imul rcx, r12
    mov [rsp + 16], rcx
    test rcx, rcx
    jz .put
    mov rcx, rdx
    sub rcx, r14
    imul rcx, r15
    add [rsp + 8], rcx
    mov r14, rax
    imul rdx, rbp
    lea r13, [rdx + r13*4]
    add r13, [rbx + 8]
    lea rdi, [rbx + 32]
    call @__fol_rt_lock
    mov rdi, [rsp + 112]
    call @color_words
    movdqa xmm5, xmm0
    mov rdi, [rsp + 104]
    call @color_words
.row:
    mov rdi, r13
    mov rsi, [rsp + 8]
    mov rdx, r12
    call @blend_row
    add r13, rbp
    add [rsp + 8], r15
    dec r14
    jnz .row
    lea rdi, [rbx + 32]
    call @__fol_rt_unlock
.put:
    mov rdi, rbx
    call @map_put
    mov rax, [rsp + 16]
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 40
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
