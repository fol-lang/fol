.arch x86_64
.abi sysv64

// Native Linux io_uring handles behind handles 1 and up.
// Ring entry (176 bytes):
//   +0   users: u64
//   +8   ring_fd: i32, +12 closing: u32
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
//   +136 sq_flags: ptr
//   +144 pins_ptr: ptr
//   +152 pin_cap: u32,      +156 pin_free_head: i32
//   +160 pins_live: u32,    +164 sq_local_tail: u32
//   +168 next: ptr of the unfinished rings
//
// Pin slot (192 bytes):
//   +0   state: i32 (-1 live, 0 free), +4 next_free: i32
//   +8   op_kind: u32 (0 normal, 1 accept, 2 close)
//   +12  kind of the accepted handle, or the descriptor to close: u32
//   +16  user_tag: i64
//   +24  fd_entry: ptr
//   +32  buf_entry: ptr
//   +40  aux[144]: inline timespec or sockaddr_storage
//   +184 use count: u32
//
// The kernel knows a request by its pin number from 1 with the use count in the
// high half, and the requests of the runtime itself by zero.

.section .data, align=8
uring_table:
    .quad 0, 0, 0
uring_next:
    .quad 1
// Closed rings whose requests the kernel did not give back in time.
unfinished_lock:
    .quad 0
unfinished_head:
    .quad 0

.section .text, align=16

// Borrows a ring entry or returns a negative error code.
fn ring_get(handle: i64) -> ptr {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @uring_table]
    xor edx, edx
    call @__fol_rt_slots_load
    mov rcx, -4203
    test rax, rax
    cmovz rax, rcx
    add rsp, 8
    ret
}

// Releases a borrowed ring entry. Its last user takes back all requests before
// the memory goes, or leaves the ring to later calls when that takes too long.
fn ring_put(ring: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    push rbx
    mov rbx, rdi
    mov esi, 50
    call @ring_finish
    mov rdi, rbx
    pop rbx
    test eax, eax
    jz .later
    jmp @ring_free
.later:
    jmp @ring_postpone
.done:
    ret
}

fn ring_postpone(ring: ptr) -> void {
    push rbx
    mov rbx, rdi
    lea rdi, [rip + @unfinished_lock]
    call @__fol_rt_lock
    mov rax, [rip + @unfinished_head]
    mov [rbx + 168], rax
    mov [rip + @unfinished_head], rbx
    lea rdi, [rip + @unfinished_lock]
    call @__fol_rt_unlock
    pop rbx
    ret
}

// Frees the unfinished rings whose requests have come back.
fn sweep_unfinished() -> void {
    cmp qword ptr [rip + @unfinished_head], 0
    je .none
    push rbx; push r12
    sub rsp, 8
    lea rdi, [rip + @unfinished_lock]
    call @__fol_rt_lock
    mov rbx, [rip + @unfinished_head]
    mov qword ptr [rip + @unfinished_head], 0
    lea rdi, [rip + @unfinished_lock]
    call @__fol_rt_unlock
.ring:
    test rbx, rbx
    jz .done
    mov r12, rbx
    mov rbx, [rbx + 168]
    mov rdi, r12
    xor esi, esi
    call @ring_finish
    mov rdi, r12
    test eax, eax
    jz .later
    call @ring_free
    jmp .ring
.later:
    call @ring_postpone
    jmp .ring
.done:
    add rsp, 8
    pop r12; pop rbx
.none:
    ret
}

// Releases the mappings, the descriptor and the memory of a ring.
fn ring_free(ring: ptr) -> void {
    push rbx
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
    mov rdi, [rbx + 144]
    mov esi, [rbx + 152]
    imul rsi, rsi, 192
    mov edx, 8
    call @fol_rt_free
    mov rdi, rbx
    mov esi, 176
    mov edx, 8
    call @fol_rt_free
    pop rbx
    ret
}

// io_uring_enter(fd, submit, complete, GETEVENTS or not, null, 0), retrying
// interruptions.
fn enter(fd: i32, submit: u32, complete: u32, flags: u32) -> i64 {
    mov r10d, ecx
    xor r8d, r8d
    xor r9d, r9d
.again:
    mov eax, 426
    syscall
    cmp rax, -4
    je .again
    ret
}

// Acquires an SQE and pin slot under the ring lock.
// Returns SQE ptr in rax and pin ptr in rdx, or negative rax.
fn acquire_sqe(ring: ptr, user_tag: i64, fd_entry: ptr, buf_entry: ptr, op_kind: u32) -> ptr {
    push rbx; push r12; push r13
    mov rax, -4203
    cmp dword ptr [rdi + 12], 0
    jne .refused
    mov rax, [rdi + 72]
    mov eax, [rax]
    mov r9d, [rdi + 164]
    sub r9d, eax
    cmp r9d, [rdi + 92]
    jae .full
    mov ebx, [rdi + 156]
    test ebx, ebx
    js .full
    mov r12, rbx
    imul r12, r12, 192
    add r12, [rdi + 144]
    mov eax, [r12 + 4]
    mov [rdi + 156], eax
    mov dword ptr [r12], -1
    mov dword ptr [r12 + 4], -1
    mov [r12 + 8], r8d
    mov [r12 + 16], rsi
    mov [r12 + 24], rdx
    mov [r12 + 32], rcx
    inc dword ptr [rdi + 160]
    mov r13d, [r12 + 184]
    shl r13, 32
    lea r13, [r13 + rbx + 1]
    call @next_sqe
    mov [rax + 32], r13
    mov rdx, r12
    jmp .done
.full:
    mov rax, -16
.refused:
    xor edx, edx
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Zeroed SQE at the local tail, which it takes. The caller knows there is room.
fn next_sqe(ring: ptr) -> ptr {
    push rbx
    mov ecx, [rdi + 164]
    mov eax, ecx
    and eax, [rdi + 88]
    mov rdx, [rdi + 96]
    mov [rdx + rax*4], eax
    shl rax, 6
    add rax, [rdi + 56]
    mov rbx, rax
    inc ecx
    mov [rdi + 164], ecx
    mov rdi, rax
    mov esi, 64
    call @__fol_rt_zero
    mov rax, rbx
    pop rbx
    ret
}

// Submits all prepared SQEs under the ring lock: how many the kernel took, or an
// error when it took none.
fn submit_sqes(ring: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    xor r12d, r12d
    mov rax, [rbx + 80]
    mov edx, [rbx + 164]
    xchg [rax], edx
.more:
    mov rax, [rbx + 72]
    mov eax, [rax]
    mov esi, [rbx + 164]
    sub esi, eax
    jz .taken
    mov edi, [rbx + 8]
    xor edx, edx
    xor ecx, ecx
    call @enter
    test rax, rax
    js .failed
    jz .taken
    add r12, rax
    jmp .more
.failed:
    test r12, r12
    jz .done
.taken:
    mov rax, r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Submits a request of the runtime itself: a nop (0) or the end of another one
// (14), whose name is target. The local tail is where the kernel is.
fn submit_own(ring: ptr, opcode: u64, target: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    call @next_sqe
    mov byte ptr [rax], r12b
    mov dword ptr [rax + 4], -1
    mov [rax + 16], r13
    mov rdi, rbx
    call @submit_sqes
    mov rdi, rbx
    call @drop_unsubmitted
    pop r13; pop r12; pop rbx
    ret
}

// Takes back the SQEs that the kernel has not seen. A descriptor that one of them
// was to close is closed here.
fn drop_unsubmitted(ring: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov rax, [rbx + 72]
    mov r12d, [rax]
    mov r13d, r12d
.next:
    cmp r12d, [rbx + 164]
    je .dropped
    mov eax, r12d
    and eax, [rbx + 88]
    shl rax, 6
    add rax, [rbx + 56]
    inc r12d
    mov esi, [rax + 32]
    test esi, esi
    jz .next
    dec rsi
    imul rsi, rsi, 192
    add rsi, [rbx + 144]
    mov rdi, rbx
    call @pin_abandon
    jmp .next
.dropped:
    mov [rbx + 164], r13d
    mov rax, [rbx + 80]
    xchg [rax], r13d
    pop r13; pop r12; pop rbx
    ret
}

// Ends a pin whose request never ran.
fn pin_abandon(ring: ptr, pin: ptr) -> void {
    cmp dword ptr [rsi + 8], 2
    jne .release
    push rdi
    push rsi
    sub rsp, 8
    mov edi, [rsi + 12]
    call @__fol_rt_close
    add rsp, 8
    pop rsi
    pop rdi
.release:
    jmp @pin_release
}

// Returns what a pin borrows and frees its slot.
fn pin_release(ring: ptr, pin: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, [r12 + 24]
    test rdi, rdi
    jz .buffer
    call @__fol_rt_fd_put
.buffer:
    mov rdi, [r12 + 32]
    test rdi, rdi
    jz .slot
    call @__fol_rt_iobuf_put
.slot:
    mov dword ptr [r12], 0
    mov qword ptr [r12 + 24], 0
    mov qword ptr [r12 + 32], 0
    inc dword ptr [r12 + 184]
    mov eax, [rbx + 156]
    mov [r12 + 4], eax
    mov rax, r12
    sub rax, [rbx + 144]
    xor edx, edx
    mov ecx, 192
    div rcx
    mov [rbx + 156], eax
    dec dword ptr [rbx + 160]
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Takes the oldest completion under the ring lock: rax is zero without one, 1 for
// one of the program and 2 for one of the runtime. A program's has its tag in
// rdx, its result in rcx and its flags in r8. An accepted descriptor becomes a
// handle when adopt is set and is closed otherwise.
fn take_completion(ring: ptr, adopt: u64) -> u64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov rbx, rdi
    mov [rsp], rsi
    mov rdx, [rbx + 104]
    mov r12d, [rdx]
    mov rax, [rbx + 112]
    mov ecx, [rax]
    xor eax, eax
    cmp r12d, ecx
    je .done
    mov eax, r12d
    and eax, [rbx + 120]
    shl rax, 4
    add rax, [rbx + 128]
    mov r13, [rax]
    movsxd r14, dword ptr [rax + 8]
    mov r15d, [rax + 12]
    inc r12d
    xchg [rdx], r12d
    mov ecx, r13d
    shr r13, 32
    mov eax, 2
    dec rcx
    js .done
    cmp ecx, [rbx + 152]
    jae .done
    imul r12, rcx, 192
    add r12, [rbx + 144]
    cmp dword ptr [r12], -1
    jne .done
    cmp [r12 + 184], r13d
    jne .done
    mov eax, [r12 + 8]
    cmp eax, 1
    je .accepted
    cmp eax, 2
    jne .end
    // A close that was cancelled, or that the kernel does not know, is done here.
    cmp r14, -125
    je .close
    cmp r14, -22
    jne .end
    xor r14d, r14d
.close:
    mov edi, [r12 + 12]
    call @__fol_rt_close
    jmp .end
.accepted:
    test r14, r14
    js .end
    mov rdi, r14
    cmp qword ptr [rsp], 0
    jne .adopt
    call @__fol_rt_close
    jmp .end
.adopt:
    mov esi, [r12 + 12]
    call @__fol_rt_fd_add
    mov r14, rax
.end:
    mov r13, [r12 + 16]
    mov rdi, rbx
    mov rsi, r12
    call @pin_release
    mov eax, 1
    mov rdx, r13
    mov rcx, r14
    mov r8, r15
.done:
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Asks the kernel to end every request it has.
fn cancel_all(ring: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, [rbx + 144]
    xor r13d, r13d
.pin:
    cmp r13d, [rbx + 152]
    jae .done
    inc r13d
    cmp dword ptr [r12], -1
    jne .next
    mov edx, [r12 + 184]
    shl rdx, 32
    or rdx, r13
    mov rdi, rbx
    mov esi, 14
    call @submit_own
.next:
    add r12, 192
    jmp .pin
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Takes back all requests of a ring without other users: one when the kernel has
// none left, or zero after a number of rounds of up to 20 ms.
fn ring_finish(ring: ptr, rounds: u64) -> u64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    call @drop_unsubmitted
.round:
    mov edi, [rbx + 8]
    xor esi, esi
    xor edx, edx
    mov ecx, 1
    call @enter
.reap:
    mov rdi, rbx
    xor esi, esi
    call @take_completion
    test eax, eax
    jnz .reap
    mov rax, [rbx + 136]
    test dword ptr [rax], 2
    jnz .round
    mov eax, 1
    cmp dword ptr [rbx + 160], 0
    je .done
    xor eax, eax
    dec r12
    js .done
    mov rdi, rbx
    call @cancel_all
    mov eax, [rbx + 8]
    mov [rsp], eax
    mov dword ptr [rsp + 4], 1
    mov rdi, rsp
    mov esi, 1
    mov edx, 20
    mov eax, 7
    syscall
    jmp .round
.done:
    add rsp, 8
    pop r12; pop rbx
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
    call @sweep_unfinished
    // io_uring_setup(entries, &params) = syscall 425
    mov rdi, rbx
    lea rsi, [rsp]
    mov eax, 425
    syscall
    test rax, rax
    js .finish
    mov r12, rax
    // Without IORING_FEAT_NODROP (bit 1 of the features) completions get lost.
    test dword ptr [rsp + 20], 2
    jnz .lossless
    mov edi, r12d
    call @__fol_rt_close
    mov rax, -38
    jmp .finish
.lossless:
    // Allocate ring entry
    mov edi, 176
    mov esi, 8
    call @fol_rt_alloc
    mov rbp, rax
    mov rdi, rbp
    mov esi, 176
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
    mov ecx, [rsp + 56]
    lea rdx, [rax + rcx]
    mov [rbp + 136], rdx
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
    call @ring_free
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 136
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Closes a ring. Threads that wait on it return with what they have.
.export fn fol_rt_uring_close(ring: i64) -> i64 {
    push rbx
    lea rsi, [rdi - 1]
    lea rdi, [rip + @uring_table]
    mov edx, 1
    call @__fol_rt_slots_load
    mov rbx, rax
    mov rax, -4203
    test rbx, rbx
    jz .finish
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov dword ptr [rbx + 12], 1
    mov rdi, rbx
    call @drop_unsubmitted
    mov rdi, rbx
    call @cancel_all
    mov rdi, rbx
    xor esi, esi
    xor edx, edx
    call @submit_own
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop rbx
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
    mov r14d, [rax + 184]
    shl r14, 32
    lea r14, [r14 + rcx + 1]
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
    mov r12, rsi
    mov r13, rdx
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    // Verify SQE and pin slot availability before detaching the handle
    mov rax, -4203
    cmp dword ptr [rbx + 12], 0
    jne .unlock
    mov rax, [rbx + 72]
    mov eax, [rax]
    mov ecx, [rbx + 164]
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
    mov r8d, 2
    call @acquire_sqe
    test rax, rax
    js .fail_sqe
    mov [rdx + 12], r14d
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
    push rbx; push r12
    sub rsp, 8
    call @ring_get
    test rax, rax
    js .finish
    mov rbx, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    call @submit_sqes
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

// Submits any pending SQEs, waits for min_complete completions, and returns
// a flat vec[int] of [user_data, res, flags, ...] up to max_events entries. The
// ring is free for other threads while this one waits.
// Frame: +0 result of the submission, +8 out, +16 completions stored before the
// last look.
.export fn fol_rt_uring_wait(ring: i64, min_complete: i64, max_events: i64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24
    mov [rsp + 8], rcx
    mov r12, rsi
    mov r13, rdx
    mov rax, -22
    mov ecx, 0x7fffffff
    cmp r12, rcx
    ja .refuse
    lea rcx, [r13 - 1]
    cmp rcx, 65536
    jae .refuse
    call @ring_get
    test rax, rax
    js .refuse
    mov rbx, rax
    // r12 is the least and r13 the greatest count, r14 the words and r15 how many
    // completions they hold.
    cmp r12, r13
    cmova r12, r13
    lea rdi, [r13 + r13*2]
    shl rdi, 3
    mov esi, 8
    call @__fol_rt_raw_alloc
    mov r14, rax
    xor r15d, r15d
.enter:
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov rdi, rbx
    call @submit_sqes
    mov [rsp], rax
    mov [rsp + 16], r15
.completion:
    cmp r15, r13
    jae .leave
    mov rdi, rbx
    mov esi, 1
    call @take_completion
    test eax, eax
    jz .reaped
    cmp eax, 2
    je .completion
    lea rax, [r15 + r15*2]
    lea rax, [r14 + rax*8]
    mov [rax], rdx
    mov [rax + 8], rcx
    mov [rax + 16], r8
    inc r15
    jmp .completion
.reaped:
    cmp dword ptr [rbx + 12], 0
    jne .closing
    cmp r15, r12
    jb .sleep
    // Completions that found no room are given out on entry to the kernel.
    test r15, r15
    jz .look
    mov rax, [rbx + 136]
    test dword ptr [rax], 2
    jz .leave
.look:
    cmp qword ptr [rsp + 16], -1
    je .leave
    mov edi, [rbx + 8]
    xor esi, esi
    xor edx, edx
    mov ecx, 1
    call @enter
    mov qword ptr [rsp + 16], -1
    mov rax, [rbx + 104]
    mov eax, [rax]
    mov rcx, [rbx + 112]
    cmp eax, [rcx]
    je .leave
    mov [rsp + 16], r15
    jmp .completion
.sleep:
    test r15, r15
    jnz .wait
    cmp qword ptr [rsp], 0
    js .leave
.wait:
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov edi, [rbx + 8]
    xor esi, esi
    mov edx, 1
    mov ecx, 1
    call @enter
    test rax, rax
    jns .enter
    mov rbp, rax
    lea rdi, [rbx + 16]
    call @__fol_rt_lock
    mov [rsp], rbp
    jmp .leave
.closing:
    mov qword ptr [rsp], -4203
.leave:
    // Once the ring is closed, the next thread that waits has to wake as well.
    cmp dword ptr [rbx + 12], 0
    je .unlock
    mov rdi, rbx
    xor esi, esi
    xor edx, edx
    call @submit_own
.unlock:
    lea rdi, [rbx + 16]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @ring_put
    lea rdx, [r15 + r15*2]
    test r15, r15
    jnz .store
    mov rax, [rsp]
    test rax, rax
    cmovs rdx, rax
.store:
    mov rdi, [rsp + 8]
    mov rsi, r14
    call @__fol_rt_finish_words
    mov rdi, r14
    lea rsi, [r13 + r13*2]
    shl rsi, 3
    mov edx, 8
    call @fol_rt_free
    jmp .done
.refuse:
    mov rdi, [rsp + 8]
    xor esi, esi
    mov rdx, rax
    call @__fol_rt_finish_words
.done:
    add rsp, 24
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
