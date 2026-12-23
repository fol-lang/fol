.arch x86_64
.abi sysv64

// Keeps the runtime consistent across fork. A forking thread takes the shared
// locks by ascending rank, the hook lock, then the locks behind the hooks. Both
// processes release them.
//
// Shared locks by rank: 0 imports, 1 handles, 2 kept callbacks, 3 environment,
// 4 raw terminal, 5 terminal size, 6 entropy, 7 thread identity, 8 tasks,
// 9 slot tables. A thread that holds several has taken them in this order.
//
// Hook: +0 takes the locks of a module, +8 releases them, +16 repairs the
// module in a child, each null when not needed. Slots: 0 blocks, 1 texts,
// 2 console, 3 threads, 4 tasks, 5 terminal input.

.section .rodata, align=8
msg_handlers:
    .ascii "fol runtime fault: fork handlers could not be registered\0"

.section .bss, align=8
shared_locks:
    .zero 80
// Thread pointer of the thread that runs foreign code under the import lock.
import_owner:
    .zero 8
hook_lock:
    .zero 8
hooks:
    .zero 144
// The hooks whose locks the running fork holds.
held_hooks:
    .zero 144
// The shared locks it holds, as a set of ranks.
held_ranks:
    .zero 8
// Thread pointer of the thread that forks, from its prepare handler until its
// parent or child handler. It owns every shared and hooked lock.
forking_thread:
    .zero 8
// One-time setup of the handlers, for __fol_rt_claim.
registration:
    .zero 8

.section .text, align=16

// Returns 1 when the caller has to run a one-time setup and store 1 in state
// afterwards, or 0 once it was run. State holds twice the id of the process
// that runs the setup, so a child forked meanwhile starts it over.
.export fn __fol_rt_claim(state: ptr) -> u64 {
    push rbx
    mov rbx, $state
    mov eax, 39
    syscall
    lea r8, [rax + rax]
.poll:
    mov rax, [rbx]
    cmp rax, 1
    je .done
    cmp rax, r8
    je .wait
    lock cmpxchg [rbx], r8
    jne .poll
    mov eax, 1
    pop rbx
    ret
.wait:
    mov eax, 24
    syscall
    jmp .poll
.done:
    xor eax, eax
    pop rbx
    ret
}

// Returns when the fork handlers are in place.
.export fn __fol_rt_fork_register() -> void {
    cmp qword ptr [rip + @registration], 1
    je .ready
    sub rsp, 8
    lea rdi, [rip + @registration]
    call @__fol_rt_claim
    test rax, rax
    jz .done
    lea rdi, [rip + @fork_prepare]
    lea rsi, [rip + @fork_parent]
    lea rdx, [rip + @fork_child]
    call @pthread_atfork
    mov qword ptr [rip + @registration], 1
    test eax, eax
    jnz .failed
.done:
    add rsp, 8
.ready:
    ret
.failed:
    lea rdi, [rip + @msg_handlers]
    xor esi, esi
    xor edx, edx
    call @__fol_rt_report
    call @__fol_rt_abort
    jmp .done
}

// Takes a shared or hooked lock, which a forking thread already owns.
.export fn __fol_rt_guard_lock(word: ptr) -> void {
    mov ecx, 1
    xor eax, eax
    lock cmpxchg [rdi], ecx
    jnz .contended
    ret
.contended:
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [rip + @forking_thread], rcx
    jne .wait
    ret
.wait:
    jmp @__fol_rt_lock
}

.export fn __fol_rt_guard_unlock(word: ptr) -> void {
    cmp qword ptr [rip + @forking_thread], 0
    jne .forking
.release:
    jmp @__fol_rt_unlock
.forking:
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [rip + @forking_thread], rcx
    jne .release
    ret
}

.export fn __fol_rt_shared_lock(rank: u64) -> void {
    push rbx
    mov rbx, $rank
    call @__fol_rt_fork_register
    lea rdi, [rip + @shared_locks]
    lea rdi, [rdi + rbx*8]
    pop rbx
    jmp @__fol_rt_guard_lock
}

.export fn __fol_rt_shared_unlock(rank: u64) -> void {
    lea rax, [rip + @shared_locks]
    lea rdi, [rax + rdi*8]
    jmp @__fol_rt_guard_unlock
}

// Records the thread that runs foreign code under the import lock, or 0.
.export fn __fol_rt_import_owner(thread: u64) -> void {
    mov [rip + @import_owner], $thread
    ret
}

// Installs the hook of a slot, before the caller takes any lock behind it. A
// thread that is forking takes those locks at once.
.export fn __fol_rt_fork_hook(slot: u64, lock_fn: ptr, unlock_fn: ptr, child_fn: ptr) -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    lea rax, [$slot + $slot*2]
    lea rbx, [rip + @hooks]
    lea rbx, [rbx + rax*8]
    mov r12, $lock_fn
    mov r13, $unlock_fn
    mov r14, $child_fn
    call @__fol_rt_fork_register
    lea rdi, [rip + @hook_lock]
    call @__fol_rt_guard_lock
    mov rax, [rbx]
    mov [rbx], r12
    mov [rbx + 8], r13
    mov [rbx + 16], r14
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [rip + @forking_thread], rcx
    jne .installed
    test rax, rax
    jnz .installed
    test r12, r12
    jz .installed
    mov [rbx + 152], r13
    call r12
.installed:
    lea rdi, [rip + @hook_lock]
    call @__fol_rt_guard_unlock
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Calls the routines at every third word from first on, skipping absent ones.
fn call_hooks(first: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, $first
    mov r12d, 6
.next:
    mov rax, [rbx]
    test rax, rax
    jz .skip
    call rax
.skip:
    add rbx, 24
    dec r12d
    jnz .next
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Takes every lock, except an import lock that this thread holds already.
fn fork_prepare() -> void {
    push rbx; push r12; push r13
    // mov r13, fs:[0]
    .byte 0x64, 0x4c, 0x8b, 0x2c, 0x25, 0, 0, 0, 0
    xor r12d, r12d
    xor ebx, ebx
    cmp [rip + @import_owner], r13
    sete bl
.next:
    lea rdi, [rip + @shared_locks]
    lea rdi, [rdi + rbx*8]
    call @__fol_rt_lock
    bts r12, rbx
    inc ebx
    cmp ebx, 10
    jb .next
    lea rdi, [rip + @hook_lock]
    call @__fol_rt_lock
    mov [rip + @held_ranks], r12
    lea rdi, [rip + @held_hooks]
    lea rsi, [rip + @hooks]
    mov edx, 144
    call @__fol_rt_memcpy
    lea rdi, [rip + @held_hooks]
    call @call_hooks
    mov [rip + @forking_thread], r13
    pop r13; pop r12; pop rbx
    ret
}

// Releases what the prepare handler of this thread took.
fn fork_parent() -> void {
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp [rip + @forking_thread], rcx
    je .owner
    ret
.owner:
    push rbx; push r12
    sub rsp, 8
    mov qword ptr [rip + @forking_thread], 0
    lea rdi, [rip + @held_hooks]
    add rdi, 8
    call @call_hooks
    mov r12, [rip + @held_ranks]
    xor ebx, ebx
.next:
    bt r12, rbx
    jnc .skip
    lea rdi, [rip + @shared_locks]
    lea rdi, [rdi + rbx*8]
    call @__fol_rt_unlock
.skip:
    inc ebx
    cmp ebx, 10
    jb .next
    lea rdi, [rip + @hook_lock]
    call @__fol_rt_unlock
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Repairs the modules in the child, where this handler shows that the handlers
// were registered.
fn fork_child() -> void {
    sub rsp, 8
    xor eax, eax
    mov [rip + @__fol_rt_captured], rax
    mov [rip + @__fol_rt_captured + 8], rax
    mov [rip + @__fol_rt_capture_owner], rax
    mov qword ptr [rip + @registration], 1
    lea rdi, [rip + @hooks]
    add rdi, 16
    call @call_hooks
    add rsp, 8
    jmp @fork_parent
}
