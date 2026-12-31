.arch x86_64
.abi sysv64

// Native Linux io_uring handles behind handles 1 and up.
// Ring entry (168 bytes):
//   +0   users: u64
//   +8   ring_fd: i32, +12 flags: u32
//   +16  lock: u64
//   +24  sq_ring_ptr: ptr,  +32 sq_ring_sz: u64
//   +40  cq_ring_ptr: ptr,  +48 cq_ring_sz: u64 (0 when single-mmap)
//   +56  sqes_ptr: ptr,     +64 sqes_sz: u64
//   +72  sq_head: ptr,      +80 sq_tail: ptr
//   +88  sq_mask: u32,      +92 sq_entries: u32
//   +96  sq_array: ptr
//   +104 cq_head: ptr,      +112 cq_tail: ptr
//   +120 cq_mask: u32,      +124 cq_entries: u32
//   +128 cqes: ptr
//   +136 pending_sqes: u32, +140 sq_local_tail: u32
//   +144 pins_ptr: ptr
//   +152 pin_cap: u32,      +156 pin_free_head: i32
//   +160 pin_in_flight: u32, +164 pad: u32
//
// Pin slot (192 bytes):
//   +0   state: i32 (-1 live, 0 free), +4 next_free: i32
//   +8   op_kind: u32 (0 normal, 1 accept-adopt), +12 pad: u32
//   +16  user_tag: i64
//   +24  fd_entry: ptr
//   +32  buf_entry: ptr
//   +40  aux[152]: inline timespec or sockaddr_storage

.section .data, align=8
uring_table:
    .quad 0, 0
uring_next:
    .quad 1

.section .text, align=16

// Borrows a ring entry or returns a negative error code.
fn ring_get(handle: i64) -> ptr {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @uring_table]
    xor edx, edx
    call @__fol_rt_slots_load
    mov rcx, -4096
    test rax, rax
    cmovz rax, rcx
    add rsp, 8
    ret
}

// Releases a borrowed ring entry; its last user tears down mmaps, fd, and pins.
fn ring_put(entry: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov rdi, [rbx + 56]
    mov rsi, [rbx + 64]
    test rdi, rdi
    jz .unmap_cq
    mov eax, 11
    syscall
.unmap_cq:
    mov rsi, [rbx + 48]
    test rsi, rsi
    jz .unmap_sq
    mov rdi, [rbx + 40]
    mov eax, 11
    syscall
.unmap_sq:
    mov rdi, [rbx + 24]
    mov rsi, [rbx + 32]
    test rdi, rdi
    jz .close_fd
    mov eax, 11
    syscall
.close_fd:
    mov edi, [rbx + 8]
    call @__fol_rt_close
    mov r12, [rbx + 144]
    test r12, r12
    jz .free_entry
    xor r13d, r13d
.release_pin:
    cmp r13d, [rbx + 152]
    jae .free_pins
    mov rax, r13
    imul rax, rax, 192
    add rax, r12
    cmp dword ptr [rax], -1
    jne .next_pin
    mov r14, rax
    mov rdi, [r14 + 24]
    test rdi, rdi
    jz .put_buf
    call @__fol_rt_fd_put
.put_buf:
    mov rdi, [r14 + 32]
    test rdi, rdi
    jz .next_pin
    call @__fol_rt_iobuf_put
.next_pin:
    inc r13d
    jmp .release_pin
.free_pins:
    mov rdi, r12
    mov esi, [rbx + 152]
    imul rsi, rsi, 192
    mov edx, 8
    call @fol_rt_free
.free_entry:
    mov rdi, rbx
    mov esi, 168
    mov edx, 8
    call @fol_rt_free
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
.done:
    ret
}

// Acquires an SQE and pin slot under the ring lock.
// Returns SQE ptr in rax and pin ptr in rdx (1-based pin index in rcx), or negative rax.
fn acquire_sqe(ring: ptr, user_tag: i64, fd_entry: ptr, buf_entry: ptr, op_kind: u32) -> ptr {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov qword ptr [rsp], 0
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15d, r8d
    // Acquire barrier before reading sq_head
    lock or qword ptr [rsp], 0
    mov rax, [rbx + 72]
    mov eax, [rax]
    mov ecx, [rbx + 140]
    sub ecx, eax
    cmp ecx, [rbx + 92]
    jae .full
    mov eax, [rbx + 156]
    test eax, eax
    js .full
    mov r8d, eax
    imul rax, rax, 192
    add rax, [rbx + 144]
    mov ecx, [rax + 4]
    mov [rbx + 156], ecx
    mov dword ptr [rax], -1
    mov dword ptr [rax + 4], -1
    mov [rax + 8], r15d
    mov [rax + 16], r12
    mov [rax + 24], r13
    mov [rax + 32], r14
    inc dword ptr [rbx + 160]
    // Compute SQE index from local tail
    mov r9d, [rbx + 140]
    and r9d, [rbx + 88]
    mov rdx, [rbx + 96]
    mov [rdx + r9*4], r9d
    shl r9, 6
    add r9, [rbx + 56]
    mov [rsp + 8], rax
    mov r12, r8
    mov rdi, r9
    mov esi, 64
    call @__fol_rt_zero
    lea rcx, [r12 + 1]
    mov [r9 + 32], rcx
    inc dword ptr [rbx + 140]
    inc dword ptr [rbx + 136]
    mov rdx, [rsp + 8]
    mov rax, r9
    jmp .done
.full:
    mov rax, -16
    xor edx, edx
    xor ecx, ecx
.done:
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Publishes sq_local_tail to the kernel sq_tail with a release fence.
fn publish_sq_tail(ring: ptr) -> void {
    mov rax, [rdi + 80]
    mov edx, [rdi + 140]
    xchg [rax], edx
    ret
}

// Opens an io_uring instance with the requested SQ depth.
.export fn fol_rt_uring_open(entries: i64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 136
    mov rax, -22
    cmp rdi, 1
    jl .finish
    cmp rdi, 4096
    jg .finish
    mov rbx, rdi
    lea rdi, [rsp]
    mov esi, 120
    call @__fol_rt_zero
    // io_uring_setup(entries, &params) = syscall 425
    mov rdi, rbx
    lea rsi, [rsp]
    mov eax, 425
    syscall
    test rax, rax
    js .finish
    mov r12, rax
    // Allocate ring entry
    mov edi, 168
    mov esi, 8
    call @fol_rt_alloc
    mov rbp, rax
    mov rdi, rbp
    mov esi, 168
    call @__fol_rt_zero
    mov qword ptr [rbp], 1
    mov [rbp + 8], r12d
    // Compute ring sizes
    mov eax, [rsp]
    mov [rbp + 92], eax
    mov ecx, [rsp + 4]
    mov [rbp + 124], ecx
    mov r13d, [rsp + 64]
    lea r13, [r13 + rax*4]
    mov r14d, [rsp + 100]
    shl rcx, 4
    add r14, rcx
    // IORING_FEAT_SINGLE_MMAP (bit 0 of params.features at +20)
    test dword ptr [rsp + 20], 1
    jz .two_rings
    cmp r14, r13
    cmova r13, r14
    xor r14d, r14d
.two_rings:
    // mmap SQ ring at offset 0
    xor edi, edi
    mov rsi, r13
    mov edx, 3
    mov r10d, 1
    mov r8d, r12d
    xor r9d, r9d
    mov eax, 9
    syscall
    cmp rax, -4096
    ja .fail_mmap
    mov [rbp + 24], rax
    mov [rbp + 32], r13
    test r14, r14
    jnz .map_cq
    mov [rbp + 40], rax
    mov qword ptr [rbp + 48], 0
    jmp .map_sqes
.map_cq:
    xor edi, edi
    mov rsi, r14
    mov edx, 3
    mov r10d, 1
    mov r8d, r12d
    mov r9, 0x8000000
    mov eax, 9
    syscall
    cmp rax, -4096
    ja .fail_mmap
    mov [rbp + 40], rax
    mov [rbp + 48], r14
.map_sqes:
    mov r15d, [rbp + 92]
    shl r15, 6
    xor edi, edi
    mov rsi, r15
    mov edx, 3
    mov r10d, 1
    mov r8d, r12d
    mov r9, 0x10000000
    mov eax, 9
    syscall
    cmp rax, -4096
    ja .fail_mmap
    mov [rbp + 56], rax
    mov [rbp + 64], r15
    // Populate SQ pointers
    mov rax, [rbp + 24]
    mov ecx, [rsp + 40]
    lea rdx, [rax + rcx]
    mov [rbp + 72], rdx
    mov ecx, [rsp + 44]
    lea rdx, [rax + rcx]
    mov [rbp + 80], rdx
    mov ecx, [rsp + 48]
    mov ecx, [rax + rcx]
    mov [rbp + 88], ecx
    mov ecx, [rsp + 64]
    lea rdx, [rax + rcx]
    mov [rbp + 96], rdx
    // Populate CQ pointers
    mov rax, [rbp + 40]
    mov ecx, [rsp + 80]
    lea rdx, [rax + rcx]
    mov [rbp + 104], rdx
    mov ecx, [rsp + 84]
    lea rdx, [rax + rcx]
    mov [rbp + 112], rdx
    mov ecx, [rsp + 88]
    mov ecx, [rax + rcx]
    mov [rbp + 120], ecx
    mov ecx, [rsp + 100]
    lea rdx, [rax + rcx]
    mov [rbp + 128], rdx
    // Allocate pin table (pin_cap = cq_entries * 2)
    mov r13d, [rbp + 124]
    shl r13d, 1
    cmp r13d, 64
    jae .cap_ok
    mov r13d, 64
.cap_ok:
    mov [rbp + 152], r13d
    mov rdi, r13
    imul rdi, rdi, 192
    mov esi, 8
    call @fol_rt_alloc
    mov [rbp + 144], rax
    mov dword ptr [rbp + 156], 0
    xor ecx, ecx
.init_pin:
    cmp ecx, r13d
    jae .register
    mov rdx, rcx
    imul rdx, rdx, 192
    add rdx, rax
    mov dword ptr [rdx], 0
    lea r8d, [rcx + 1]
    mov r9d, -1
    cmp r8d, r13d
    cmove r8d, r9d
    mov [rdx + 4], r8d
    mov qword ptr [rdx + 24], 0
    mov qword ptr [rdx + 32], 0
    inc ecx
    jmp .init_pin
.register:
    mov ebx, 1
    lock xadd [rip + @uring_next], rbx
    lea rdi, [rip + @uring_table]
    lea rsi, [rbx - 1]
    mov rdx, rbp
    call @__fol_rt_slots_store
    mov rax, rbx
    jmp .finish
.fail_mmap:
    mov r13, rax
    mov rdi, rbp
    call @ring_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 136
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_uring_close(ring: i64) -> i64 {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @uring_table]
    mov edx, 1
    call @__fol_rt_slots_load
    mov rdi, rax
    mov rax, -4096
    test rdi, rdi
    jz .finish
    call @ring_put
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_uring_prep_nop(ring: i64, user_data: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rsi
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r12
    xor edx, edx
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .unlock
    mov byte ptr [rax], 0
    xor eax, eax
.unlock:
    mov r12, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_prep_poll(ring: i64, fd: i64, events: i64, user_data: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_resolve
    test rax, rax
    js .put_ring
    mov r15, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r14
    mov rdx, r15
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov byte ptr [rax], 6
    mov ecx, [r15 + 8]
    mov [rax + 4], ecx
    mov [rax + 28], r13d
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov r14, rax
    mov rdi, r15
    call @__fol_rt_fd_put
    mov rax, r14
.unlock:
    mov r14, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rax, r14
.put_ring:
    mov r14, rax
    mov rdi, rbx
    call @ring_put
    mov rax, r14
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_prep_timeout(ring: i64, timeout_ns: i64, user_data: i64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rsi
    mov r13, rdx
    mov rax, -22
    test r12, r12
    js .finish
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r13
    xor edx, edx
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .unlock
    mov r8, rax
    mov r9, rdx
    // Store __kernel_timespec { tv_sec, tv_nsec } in pin->aux at +40
    mov rax, r12
    xor edx, edx
    mov ecx, 1000000000
    div rcx
    mov [r9 + 40], rax
    mov [r9 + 48], rdx
    mov byte ptr [r8], 11
    mov dword ptr [r8 + 4], -1
    lea rax, [r9 + 40]
    mov [r8 + 16], rax
    mov dword ptr [r8 + 24], 1
    xor eax, eax
.unlock:
    mov r13, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_prep_cancel(ring: i64, target_user_data: i64, user_data: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    // Locate active pin matching target_user_data
    xor r14d, r14d
    xor ecx, ecx
    mov r8, [rbx + 144]
    mov r9d, [rbx + 152]
.find:
    cmp ecx, r9d
    jae .prep
    mov rax, rcx
    imul rax, rax, 192
    add rax, r8
    cmp dword ptr [rax], -1
    jne .next_slot
    cmp [rax + 16], r12
    jne .next_slot
    lea r14, [rcx + 1]
    jmp .prep
.next_slot:
    inc ecx
    jmp .find
.prep:
    mov rdi, rbx
    mov rsi, r13
    xor edx, edx
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .unlock
    mov byte ptr [rax], 14
    mov [rax + 16], r14
    xor eax, eax
.unlock:
    mov r13, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Shared helper for prep_read (opcode 22) and prep_write (opcode 23).
// Args: rdi=ring, rsi=fd, rdx=buf, rcx=buf_off, r8=len, r9=file_off, [rsp+8]=user_data, [rsp+16]=opcode
fn prep_rw(
    ring: i64,
    fd: i64,
    buf: i64,
    buf_off: i64,
    len: i64,
    file_off: i64,
    user_data: i64,
    opcode: u64,
) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    // Stack layout after 6 pushes (48) + 24 = 72: ret at +72, user_data at +80, opcode at +88
    mov [rsp], rcx
    mov [rsp + 8], r8
    mov [rsp + 16], r9
    mov r12, rsi
    mov r13, rdx
    mov rax, -22
    test rcx, rcx
    js .finish
    test r8, r8
    js .finish
    mov r10, 0x7fffffff
    cmp r8, r10
    ja .finish
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_resolve
    test rax, rax
    js .put_ring
    mov r14, rax
    mov rdi, r13
    call @__fol_rt_iobuf_get
    test rax, rax
    js .put_fd
    mov r15, rax
    // Bounds check buf_off + len <= buf.len
    mov rax, [rsp]
    add rax, [rsp + 8]
    jc .bounds_err
    cmp rax, [r15 + 16]
    ja .bounds_err
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, [rsp + 80]
    mov rdx, r14
    mov rcx, r15
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov ecx, [rsp + 88]
    mov byte ptr [rax], cl
    mov ecx, [r14 + 8]
    mov [rax + 4], ecx
    mov rdx, [rsp + 16]
    mov [rax + 8], rdx
    mov rdx, [r15 + 8]
    add rdx, [rsp]
    mov [rax + 16], rdx
    mov ecx, [rsp + 8]
    mov [rax + 24], ecx
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov rbp, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, r15
    call @__fol_rt_iobuf_put
    mov rdi, r14
    call @__fol_rt_fd_put
    mov rdi, rbx
    call @ring_put
    mov rax, rbp
    jmp .finish
.unlock:
    mov rbp, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, rbp
    jmp .finish
.bounds_err:
    mov rdi, r15
    call @__fol_rt_iobuf_put
    mov rax, -22
.put_fd:
    mov rbp, rax
    mov rdi, r14
    call @__fol_rt_fd_put
    mov rax, rbp
.put_ring:
    mov rbp, rax
    mov rdi, rbx
    call @ring_put
    mov rax, rbp
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_uring_prep_read(
    ring: i64,
    fd: i64,
    buf: i64,
    buf_off: i64,
    len: i64,
    file_off: i64,
    user_data: i64,
) -> i64 {
    sub rsp, 24
    mov rax, [rsp + 32]
    mov [rsp], rax
    mov qword ptr [rsp + 8], 22
    call @prep_rw
    add rsp, 24
    ret
}

.export fn fol_rt_uring_prep_write(
    ring: i64,
    fd: i64,
    buf: i64,
    buf_off: i64,
    len: i64,
    file_off: i64,
    user_data: i64,
) -> i64 {
    sub rsp, 24
    mov rax, [rsp + 32]
    mov [rsp], rax
    mov qword ptr [rsp + 8], 23
    call @prep_rw
    add rsp, 24
    ret
}

.export fn fol_rt_uring_prep_accept(ring: i64, listener: i64, nonblock: u8, user_data: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    movzx r13d, dl
    mov r14, rcx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_resolve
    test rax, rax
    js .put_ring
    mov r15, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r14
    mov rdx, r15
    xor ecx, ecx
    mov r8d, 1
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    // Record accepted socket kind from listener kind (TCP 2/3->3, Unix 5/6->6, else 16).
    mov ecx, [r15 + 12]
    mov r8d, 16
    cmp ecx, 2
    je .kind_tcp
    cmp ecx, 3
    je .kind_tcp
    cmp ecx, 5
    je .kind_unix
    cmp ecx, 6
    je .kind_unix
    jmp .store_kind
.kind_tcp:
    mov r8d, 3
    jmp .store_kind
.kind_unix:
    mov r8d, 6
.store_kind:
    mov [rdx + 12], r8d
    mov byte ptr [rax], 13
    mov ecx, [r15 + 8]
    mov [rax + 4], ecx
    mov ecx, 0x80000
    test r13d, r13d
    jz .set_flags
    or ecx, 0x800
.set_flags:
    mov [rax + 28], ecx
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov r14, rax
    mov rdi, r15
    call @__fol_rt_fd_put
    mov rax, r14
.unlock:
    mov r14, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rax, r14
.put_ring:
    mov r14, rax
    mov rdi, rbx
    call @ring_put
    mov rax, r14
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_prep_connect(
    ring: i64,
    sock: i64,
    addr_p: ptr,
    addr_len: u64,
    user_data: i64,
) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 136
    mov [rsp + 128], rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    // Parse numeric IP:port or Unix path into stack scratch [rsp..rsp+128]
    mov rdi, r13
    lea rsi, [r13 + r14]
    mov rdx, rsp
    call @__fol_rt_numeric_address
    mov rbp, rax
    test rax, rax
    jnz .addr_ok
    // Fall back to AF_UNIX path (absolute, relative, or abstract)
    mov rdi, r13
    mov rsi, r14
    mov rdx, rsp
    call @__fol_rt_unix_address
    test rax, rax
    js .finish
    mov rbp, rax
.addr_ok:
    mov rdi, [rsp + 128]
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_resolve
    test rax, rax
    js .put_ring
    mov r13, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r15
    mov rdx, r13
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov r14, rax
    mov r15, rdx
    lea rdi, [r15 + 40]
    mov rsi, rsp
    mov rdx, rbp
    call @__fol_rt_memcpy
    mov byte ptr [r14], 16
    mov ecx, [r13 + 8]
    mov [r14 + 4], ecx
    mov [r14 + 8], rbp
    lea rax, [r15 + 40]
    mov [r14 + 16], rax
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov r15, rax
    mov rdi, r13
    call @__fol_rt_fd_put
    mov rax, r15
.unlock:
    mov r15, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rax, r15
.put_ring:
    mov r15, rax
    mov rdi, rbx
    call @ring_put
    mov rax, r15
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 136
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_uring_prep_fsync(ring: i64, fd: i64, datasync: u8, user_data: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rsi
    movzx r13d, dl
    mov r14, rcx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_resolve
    test rax, rax
    js .put_ring
    mov r15, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    mov rsi, r14
    mov rdx, r15
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov byte ptr [rax], 3
    mov ecx, [r15 + 8]
    mov [rax + 4], ecx
    xor ecx, ecx
    test r13d, r13d
    setnz cl
    mov [rax + 28], ecx
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov r14, rax
    mov rdi, r15
    call @__fol_rt_fd_put
    mov rax, r14
.unlock:
    mov r14, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rax, r14
.put_ring:
    mov r14, rax
    mov rdi, rbx
    call @ring_put
    mov rax, r14
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_prep_close(ring: i64, fd: i64, user_data: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 24
    mov qword ptr [rsp], 0
    mov r12, rsi
    mov r13, rdx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    // Verify SQE and pin slot availability before detaching the handle
    lock or qword ptr [rsp], 0
    mov rax, [rbx + 72]
    mov eax, [rax]
    mov ecx, [rbx + 140]
    sub ecx, eax
    mov rax, -16
    cmp ecx, [rbx + 92]
    jae .unlock
    cmp dword ptr [rbx + 156], 0
    js .unlock
    mov rdi, r12
    call @__fol_rt_fd_take_raw
    test rax, rax
    js .unlock
    mov r14, rax
    mov rdi, rbx
    mov rsi, r13
    xor edx, edx
    xor ecx, ecx
    xor r8d, r8d
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov byte ptr [rax], 19
    mov [rax + 4], r14d
    xor eax, eax
    jmp .unlock
.fail_sqe:
    mov r13, rax
    mov edi, r14d
    call @__fol_rt_close
    mov rax, r13
.unlock:
    mov r13, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rax, r13
.put_ring:
    mov r13, rax
    mov rdi, rbx
    call @ring_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 24
    pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_uring_submit(ring: i64) -> i64 {
    push rbx; push r12; push r13
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov r12d, [rbx + 136]
    test r12d, r12d
    jz .zero
    mov rdi, rbx
    call @publish_sq_tail
.retry:
    // io_uring_enter(fd, to_submit, 0, 0, NULL, 0) = syscall 426
    mov edi, [rbx + 8]
    mov esi, r12d
    xor edx, edx
    xor r10d, r10d
    xor r8d, r8d
    xor r9d, r9d
    mov eax, 426
    syscall
    cmp rax, -4
    je .retry
    mov r13, rax
    test rax, rax
    js .unlock
    mov ecx, r12d
    cmp eax, ecx
    cmova eax, ecx
    sub [rbx + 136], eax
    jmp .unlock
.zero:
    xor r13d, r13d
.unlock:
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

// Submits any pending SQEs, waits for min_complete completions, and returns
// a flat vec[int] of [user_data, res, flags, ...] up to max_events entries.
.export fn fol_rt_uring_wait(ring: i64, min_complete: i64, max_events: i64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 72
    // Stack: +0 fence word, +8 out, +16 max_events, +24 results ptr, +32 count_words,
    //        +40 saved_pin, +48 saved_tag, +56 saved_flags
    mov qword ptr [rsp], 0
    mov [rsp + 8], rcx
    mov r12, rsi
    mov r13, rdx
    test r12, r12
    js .invalid
    mov rax, 0x7fffffff
    cmp r12, rax
    ja .invalid
    test r13, r13
    jle .invalid
    cmp r13, 65536
    ja .invalid
    mov [rsp + 16], r13
    call @ring_get
    test rax, rax
    js .fail
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    // Check if CQ already has >= min_complete and no pending SQEs
    mov r14d, [rbx + 136]
    test r14d, r14d
    jz .check_enter
    mov rdi, rbx
    call @publish_sq_tail
.check_enter:
    xor r10d, r10d
    test r12, r12
    jz .maybe_enter
    mov r10d, 1
.maybe_enter:
    test r14d, r14d
    jnz .do_enter
    test r10d, r10d
    jz .reap
.do_enter:
    mov r15d, r10d
.enter_retry:
    mov edi, [rbx + 8]
    mov esi, r14d
    mov edx, r12d
    mov r10d, r15d
    xor r8d, r8d
    xor r9d, r9d
    mov eax, 426
    syscall
    cmp rax, -4
    je .enter_retry
    test rax, rax
    js .enter_err
    test r14d, r14d
    jz .reap
    mov ecx, r14d
    cmp eax, ecx
    cmova eax, ecx
    sub [rbx + 136], eax
.reap:
    // Allocate temporary word array of max_events * 3 qwords
    mov rdi, [rsp + 16]
    imul rdi, rdi, 24
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 24], rax
    mov qword ptr [rsp + 32], 0
    // Acquire barrier before reading cq_tail
    lock or qword ptr [rsp], 0
    mov rax, [rbx + 104]
    mov r12d, [rax]
    mov rax, [rbx + 112]
    mov r13d, [rax]
    xor r14d, r14d
.cqe_loop:
    cmp r12d, r13d
    je .cqe_done
    cmp r14, [rsp + 16]
    jae .cqe_done
    mov eax, r12d
    and eax, [rbx + 120]
    shl rax, 4
    add rax, [rbx + 128]
    mov rbp, [rax]
    movsxd r15, dword ptr [rax + 8]
    mov ecx, [rax + 12]
    // Look up pin slot by 1-based user_data in rbp
    mov r8, rbp
    test rbp, rbp
    jz .emit_cqe
    dec rbp
    mov eax, [rbx + 152]
    cmp rbp, rax
    jae .emit_cqe
    mov rax, rbp
    imul rax, rax, 192
    add rax, [rbx + 144]
    mov r8, [rax + 16]
    mov [rsp + 40], rax
    mov [rsp + 48], r8
    mov [rsp + 56], rcx
    // Accept op_kind == 1 adopts non-negative raw fd into fd_table with recorded kind
    cmp dword ptr [rax + 8], 1
    jne .release_pin
    test r15, r15
    js .release_pin
    mov esi, [rax + 12]
    test esi, esi
    jnz .do_adopt
    mov esi, 16
.do_adopt:
    mov rdi, r15
    call @__fol_rt_fd_add
    mov r15, rax
.release_pin:
    mov rax, [rsp + 40]
    mov rdi, [rax + 24]
    test rdi, rdi
    jz .rel_buf
    call @__fol_rt_fd_put
.rel_buf:
    mov rax, [rsp + 40]
    mov rdi, [rax + 32]
    test rdi, rdi
    jz .free_slot
    call @__fol_rt_iobuf_put
.free_slot:
    mov rax, [rsp + 40]
    mov r8, [rsp + 48]
    mov rcx, [rsp + 56]
    mov dword ptr [rax], 0
    mov qword ptr [rax + 24], 0
    mov qword ptr [rax + 32], 0
    mov edx, [rbx + 156]
    mov [rax + 4], edx
    mov [rbx + 156], ebp
    dec dword ptr [rbx + 160]
.emit_cqe:
    mov rdx, [rsp + 32]
    mov rax, [rsp + 24]
    mov [rax + rdx*8], r8
    mov [rax + rdx*8 + 8], r15
    mov [rax + rdx*8 + 16], rcx
    add rdx, 3
    mov [rsp + 32], rdx
    inc r12d
    inc r14
    jmp .cqe_loop
.cqe_done:
    // Publish updated cq_head
    mov rax, [rbx + 104]
    xchg [rax], r12d
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rdi, [rsp + 8]
    mov rsi, [rsp + 24]
    mov rdx, [rsp + 32]
    call @__fol_rt_finish_words
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 16]
    imul rsi, rsi, 24
    mov edx, 8
    call @fol_rt_free
    jmp .done
.enter_err:
    mov r12, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    mov rax, r12
    jmp .fail
.invalid:
    mov rax, -22
.fail:
    mov rdi, [rsp + 8]
    xor esi, esi
    mov rdx, rax
    call @__fol_rt_finish_words
.done:
    add rsp, 72
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
