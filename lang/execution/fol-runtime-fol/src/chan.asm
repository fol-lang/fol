.arch x86_64
.abi sysv64

// Unbounded channels. The channel, its senders and its receiver are handles to
// one record:
//   +0 lock word, +4 wake counter, +8 sleeping receivers, +16 senders,
//   +24 receiver alive, +32 queued elements, +40 head block, +48 head slot,
//   +56 tail block, +64 tail slot, +72 element size, +80 element align,
//   +88 drop routine or null, +96 stride, +104 slots per block,
//   +112 offset of the first slot, +120 handles,
//   +128 lock of the channel's own receiver, +132 channel saw the end,
//   +136 channel holds a sender, +144 channel holds the receiver,
//   +152 moved receiver saw the end.
// Bytes +8 to +72 and +136 belong to the lock at +0, +144 to the one at +128.
// A block starts with the address of the next one.

.section .rodata, align=8
msg_no_sender:
    .ascii "fol runtime fault: channel transmitter must be acquired before receiver use\0"
msg_no_receiver:
    .ascii "fol runtime fault: channel receiver must be transferred before it is received on again\0"
msg_size:
    .ascii "fol runtime fault: channel element size mismatch\0"
msg_null_chan:
    .ascii "fol runtime fault: null element pointer in chan_send\0"
msg_null_sender:
    .ascii "fol runtime fault: null element pointer in sender_send\0"
msg_failed:
    .ascii "fol runtime fault: allocation failed\0"

.section .text, align=16

.export fn fol_rt_chan_new(elem_size: u64, elem_align: u64, drop_fn: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $elem_size
    mov r13, $drop_fn
    call @__fol_tab_item_layout
    mov r12, rax
    mov edi, 160
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_need
    mov r8, rax
    mov qword ptr [r8 + 16], 1
    mov qword ptr [r8 + 24], 1
    mov [r8 + 72], rbx
    mov [r8 + 80], r12
    mov [r8 + 88], r13
    mov qword ptr [r8 + 120], 1
    mov qword ptr [r8 + 136], 1
    mov qword ptr [r8 + 144], 1
    // The first slot follows the link at the element alignment.
    mov ecx, 16
    cmp r12, rcx
    cmova rcx, r12
    mov [r8 + 112], rcx
    lea rcx, [rbx + r12 - 1]
    neg r12
    and rcx, r12
    mov [r8 + 96], rcx
    // Blocks hold 32 slots, fewer once those pass 4 KiB, and at least one.
    mov r9d, 32
    cmp rcx, 128
    jbe .slots
    mov eax, 4096
    xor edx, edx
    div rcx
    mov r9d, 1
    cmp rax, r9
    cmova r9, rax
.slots:
    mov [r8 + 104], r9
    mov rax, r8
    pop r13; pop r12; pop rbx
    ret
}

// Gives up one handle and frees the record with the last one.
fn release(chan: ptr) -> void {
    lock dec qword ptr [$chan + 120]
    jnz .done
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Removes one sender and wakes every sleeping receiver when it was the last.
// A channel's own sender is removed at most once.
fn drop_sender(chan: ptr, own: u32) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $chan
    mov r12d, $own
    call @__fol_rt_lock
    test r12d, r12d
    jz .remove
    xor r12d, r12d
    xchg [rbx + 136], r12
    test r12, r12
    jz .unlock
.remove:
    xor r12d, r12d
    dec qword ptr [rbx + 16]
    jnz .unlock
    cmp qword ptr [rbx + 8], 0
    je .unlock
    inc dword ptr [rbx + 4]
    mov r12d, 1
.unlock:
    mov rdi, rbx
    call @__fol_rt_unlock
    test r12d, r12d
    jz .done
    lea rdi, [rbx + 4]
    mov esi, 0x7fffffff
    call @__fol_rt_futex_wake
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Closes the receiving side and drops the queued elements oldest first,
// outside the lock.
fn drop_receiver(chan: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $chan
    call @__fol_rt_lock
    mov qword ptr [rbx + 24], 0
    mov r12, [rbx + 40]
    mov r13, [rbx + 48]
    mov r14, [rbx + 32]
    mov qword ptr [rbx + 40], 0
    mov qword ptr [rbx + 56], 0
    mov qword ptr [rbx + 32], 0
    mov rdi, rbx
    call @__fol_rt_unlock
.block:
    test r12, r12
    jz .done
.element:
    test r14, r14
    jz .free
    cmp r13, [rbx + 104]
    je .free
    mov rax, [rbx + 88]
    test rax, rax
    jz .next
    cmp qword ptr [rbx + 72], 0
    je .next
    mov rdi, r13
    imul rdi, [rbx + 96]
    add rdi, [rbx + 112]
    add rdi, r12
    call rax
.next:
    inc r13
    dec r14
    jmp .element
.free:
    mov rbp, [r12]
    mov rdi, r12
    call @__fol_rt_heap_free
    mov r12, rbp
    xor r13d, r13d
    jmp .block
.done:
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

.export fn fol_rt_chan_drop(ch: ptr) -> void {
    push rbx
    mov rbx, $ch
    test rbx, rbx
    jz .done
    mov esi, 1
    call @drop_sender
    cmp qword ptr [rbx + 144], 0
    je .release
    mov rdi, rbx
    call @drop_receiver
.release:
    mov rdi, rbx
    call @release
.done:
    pop rbx
    ret
}

.export fn fol_rt_chan_acquire_sender(ch: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $ch
    test rbx, rbx
    jz .refused
    call @__fol_rt_lock
    mov r12, [rbx + 136]
    add [rbx + 16], r12
    mov rdi, rbx
    call @__fol_rt_unlock
    test r12, r12
    jz .refused
    lock inc qword ptr [rbx + 120]
    mov rax, rbx
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.refused:
    lea rdi, [rip + @msg_no_sender]
    call @__fol_rt_fault
    jmp .done
}

.export fn fol_rt_chan_acquire_receiver(ch: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $ch
    test rbx, rbx
    jz .refused
    lea rdi, [rbx + 128]
    call @__fol_rt_lock
    xor r12d, r12d
    xchg [rbx + 144], r12
    lea rdi, [rbx + 128]
    call @__fol_rt_unlock
    test r12, r12
    jz .refused
    lock inc qword ptr [rbx + 120]
    mov rax, rbx
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.refused:
    lea rdi, [rip + @msg_no_receiver]
    call @__fol_rt_fault
    jmp .done
}

// Validates an element and queues a copy, waking one sleeping receiver.
// Returns one when the receiver, or the channel's own sender, is gone.
fn send(chan: ptr, val: ptr, elem_size: u64, own: u32, null_msg: ptr) -> u8 {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $chan
    mov r12, $val
    mov r13d, $own
    cmp $elem_size, [rbx + 72]
    jne .mismatch
    mov rdi, [rbx + 72]
    mov rsi, [rbx + 80]
    mov rdx, r12
    mov rcx, $null_msg
    call @__fol_tab_check_item
    mov rdi, rbx
    call @__fol_rt_lock
    mov ebp, 1
    cmp qword ptr [rbx + 24], 0
    je .closed
    test r13d, r13d
    jz .queue
    cmp qword ptr [rbx + 136], 0
    je .closed
.queue:
    mov r14, [rbx + 56]
    test r14, r14
    jz .grow
    mov rcx, [rbx + 64]
    cmp rcx, [rbx + 104]
    jne .store
.grow:
    mov rdi, [rbx + 104]
    imul rdi, [rbx + 96]
    add rdi, [rbx + 112]
    mov rsi, [rbx + 80]
    xor edx, edx
    call @__fol_rt_heap_alloc
    test rax, rax
    jz .exhausted
    mov qword ptr [rax], 0
    test r14, r14
    jz .first
    mov [r14], rax
    jmp .linked
.first:
    mov [rbx + 40], rax
    mov qword ptr [rbx + 48], 0
.linked:
    mov [rbx + 56], rax
    mov qword ptr [rbx + 64], 0
    mov r14, rax
.store:
    mov rdi, [rbx + 64]
    inc qword ptr [rbx + 64]
    inc qword ptr [rbx + 32]
    imul rdi, [rbx + 96]
    add rdi, [rbx + 112]
    add rdi, r14
    mov rsi, r12
    mov rdx, [rbx + 72]
    call @__fol_rt_move
    xor ebp, ebp
    xor r13d, r13d
    cmp qword ptr [rbx + 8], 0
    je .unlock
    inc dword ptr [rbx + 4]
    mov r13d, 1
    jmp .unlock
.closed:
    xor r13d, r13d
.unlock:
    mov rdi, rbx
    call @__fol_rt_unlock
    test r13d, r13d
    jz .done
    lea rdi, [rbx + 4]
    mov esi, 1
    call @__fol_rt_futex_wake
.done:
    mov eax, ebp
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
.exhausted:
    mov rdi, rbx
    call @__fol_rt_unlock
    lea rdi, [rip + @msg_failed]
    jmp .fault
.mismatch:
    lea rdi, [rip + @msg_size]
.fault:
    call @__fol_rt_fault
    jmp .done
}

// Moves the oldest element to out unless out is null. Returns one with an
// element, zero when the queue is empty, and two once every sender is gone
// too. A blocking call sleeps instead of returning zero.
fn take(chan: ptr, out: ptr, block: u32) -> u32 {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $chan
    mov r12, $out
    mov r13d, $block
    call @__fol_rt_lock
.check:
    cmp qword ptr [rbx + 32], 0
    jne .move
    mov ebp, 2
    cmp qword ptr [rbx + 16], 0
    je .unlock
    xor ebp, ebp
    test r13d, r13d
    jz .unlock
    // Sleep unless a sender advances the wake counter first.
    inc qword ptr [rbx + 8]
    mov r14d, dword ptr [rbx + 4]
    mov rdi, rbx
    call @__fol_rt_unlock
    lea rdi, [rbx + 4]
    mov esi, r14d
    call @__fol_rt_futex_wait
    mov rdi, rbx
    call @__fol_rt_lock
    dec qword ptr [rbx + 8]
    jmp .check
.move:
    mov ebp, 1
    mov r14, [rbx + 40]
    test r12, r12
    jz .advance
    mov rsi, [rbx + 48]
    imul rsi, [rbx + 96]
    add rsi, [rbx + 112]
    add rsi, r14
    mov rdi, r12
    mov rdx, [rbx + 72]
    call @__fol_rt_move
.advance:
    inc qword ptr [rbx + 48]
    dec qword ptr [rbx + 32]
    jz .rewind
    mov rax, [rbx + 48]
    cmp rax, [rbx + 104]
    jne .unlock
    // Free the spent head block.
    mov rax, [r14]
    mov [rbx + 40], rax
    mov qword ptr [rbx + 48], 0
    mov rdi, r14
    call @__fol_rt_heap_free
    jmp .unlock
.rewind:
    // An empty queue starts over in its only block.
    mov qword ptr [rbx + 48], 0
    mov qword ptr [rbx + 64], 0
.unlock:
    mov rdi, rbx
    call @__fol_rt_unlock
    mov eax, ebp
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Receives through the channel itself, which gives up its own sender first.
// Its receiver stays locked meanwhile, and the end is remembered.
fn take_own(chan: ptr, out: ptr, block: u32) -> u8 {
    push rbx; push r12; push r13
    mov rbx, $chan
    mov r12, $out
    mov r13d, $block
    cmp qword ptr [rbx + 136], 0
    je .receive
    mov esi, 1
    call @drop_sender
.receive:
    lea rdi, [rbx + 128]
    call @__fol_rt_lock
    mov eax, 2
    cmp qword ptr [rbx + 144], 0
    je .taken
    mov rdi, rbx
    mov rsi, r12
    mov edx, r13d
    call @take
.taken:
    mov r12d, eax
    cmp eax, 2
    jne .unlock
    mov ecx, 1
    xchg [rbx + 132], ecx
.unlock:
    lea rdi, [rbx + 128]
    call @__fol_rt_unlock
    mov eax, r12d
    and eax, 1
    pop r13; pop r12; pop rbx
    ret
}

fn take_moved(chan: ptr, out: ptr, block: u32) -> u8 {
    push rbx
    mov rbx, $chan
    call @take
    cmp eax, 2
    jne .done
    mov ecx, 1
    xchg [rbx + 152], rcx
.done:
    and eax, 1
    pop rbx
    ret
}

fn size_fault() -> void {
    lea rdi, [rip + @msg_size]
    jmp @__fol_rt_fault
}

.export fn fol_rt_chan_send(ch: ptr, val: ptr, elem_size: u64) -> u8 {
    mov eax, 1
    test $ch, $ch
    jz .done
    mov ecx, 1
    lea r8, [rip + @msg_null_chan]
    jmp @send
.done:
    ret
}

.export fn fol_rt_sender_send(tx: ptr, val: ptr, elem_size: u64) -> u8 {
    mov eax, 1
    test $tx, $tx
    jz .done
    xor ecx, ecx
    lea r8, [rip + @msg_null_sender]
    jmp @send
.done:
    ret
}

.export fn fol_rt_chan_recv(ch: ptr, out_val: ptr, elem_size: u64) -> u8 {
    xor eax, eax
    test $ch, $ch
    jz .done
    cmp $elem_size, [$ch + 72]
    jne .mismatch
    mov edx, 1
    jmp @take_own
.mismatch:
    jmp @size_fault
.done:
    ret
}

.export fn fol_rt_receiver_recv(rx: ptr, out_val: ptr, elem_size: u64) -> u8 {
    xor eax, eax
    test $rx, $rx
    jz .done
    cmp $elem_size, [$rx + 72]
    jne .mismatch
    mov edx, 1
    jmp @take_moved
.mismatch:
    jmp @size_fault
.done:
    ret
}

// A wrong size is reported after the element, which is then lost, was taken.
.export fn fol_rt_chan_try_recv(ch: ptr, out_val: ptr, elem_size: u64) -> u8 {
    xor eax, eax
    test $ch, $ch
    jz .done
    cmp $elem_size, [$ch + 72]
    mov edx, 0
    jne .mismatch
    jmp @take_own
.mismatch:
    sub rsp, 8
    xor esi, esi
    call @take_own
    call @size_fault
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_receiver_try_recv(rx: ptr, out_val: ptr, elem_size: u64) -> u8 {
    xor eax, eax
    test $rx, $rx
    jz .done
    cmp $elem_size, [$rx + 72]
    mov edx, 0
    jne .mismatch
    jmp @take_moved
.mismatch:
    sub rsp, 8
    xor esi, esi
    call @take_moved
    call @size_fault
    add rsp, 8
.done:
    ret
}

.export fn fol_rt_chan_is_closed(ch: ptr) -> u8 {
    mov eax, 1
    test $ch, $ch
    jz .done
    mov eax, dword ptr [$ch + 132]
.done:
    ret
}

.export fn fol_rt_receiver_is_closed(rx: ptr) -> u8 {
    mov eax, 1
    test $rx, $rx
    jz .done
    mov rax, [$rx + 152]
.done:
    ret
}

.export fn fol_rt_sender_clone(tx: ptr) -> ptr {
    push rbx
    mov rbx, $tx
    test rbx, rbx
    jz .done
    call @__fol_rt_lock
    inc qword ptr [rbx + 16]
    mov rdi, rbx
    call @__fol_rt_unlock
    lock inc qword ptr [rbx + 120]
.done:
    mov rax, rbx
    pop rbx
    ret
}

.export fn fol_rt_sender_drop(tx: ptr) -> void {
    push rbx
    mov rbx, $tx
    test rbx, rbx
    jz .done
    xor esi, esi
    call @drop_sender
    mov rdi, rbx
    call @release
.done:
    pop rbx
    ret
}

.export fn fol_rt_receiver_drop(rx: ptr) -> void {
    push rbx
    mov rbx, $rx
    test rbx, rbx
    jz .done
    call @drop_receiver
    mov rdi, rbx
    call @release
.done:
    pop rbx
    ret
}
