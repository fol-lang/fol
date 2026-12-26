.arch x86_64
.abi sysv64

// Tasks on libc threads, the registry of tasks to join, and eventuals.
//
// Task: +0 next, +8 thread handle, +16 finished flag, +24 routine,
//   +32 argument, +40 one when a fault ends only the task, as it does for tasks
//   started inside an attempt.
// Eventual: +0 state word, +8 size, +16 align, +24 drop routine or null,
//   +32 routine, +40 context, +48 value address.
// Eventual states: 0 running, 1 ready, 2 abandoned, 3 running and awaited,
//   4 faulted.

.section .rodata, align=8
msg_spawn:
    .ascii "failed to spawn thread: Os { code: \0"
msg_join:
    .ascii "failed to join thread: \0"
msg_kind:
    .ascii ", kind: \0"
msg_text:
    .ascii ", message: \"\0"
msg_text_end:
    .ascii "\" }\0"
msg_os_error:
    .ascii " (os error \0"
msg_os_error_end:
    .ascii ")\0"
kind_again:
    .ascii "WouldBlock\0"
kind_perm:
    .ascii "PermissionDenied\0"
kind_inval:
    .ascii "InvalidInput\0"
kind_nomem:
    .ascii "OutOfMemory\0"
kind_deadlk:
    .ascii "Deadlock\0"
kind_other:
    .ascii "Uncategorized\0"
text_again:
    .ascii "Resource temporarily unavailable\0"
text_perm:
    .ascii "Operation not permitted\0"
text_inval:
    .ascii "Invalid argument\0"
text_nomem:
    .ascii "Cannot allocate memory\0"
text_deadlk:
    .ascii "Resource deadlock avoided\0"
text_other:
    .ascii "Unknown error \0"
msg_null_eventual:
    .ascii "fol runtime fault: null eventual handle\0"
msg_faulted:
    .ascii "fol runtime fault: the awaited task faulted\0"
msg_eventual_size:
    .ascii "fol runtime fault: eventual result size mismatch\0"

// Tasks awaiting a join, oldest first. The reaping word is one while a
// spawning thread joins finished tasks outside the lock.
.section .data, align=8
task_head:
    .quad 0
task_tail:
    .quad 0
spawned_since_reap:
    .quad 0
reaping:
    .quad 0
// One once fork repairs the registry in a child.
task_hooked:
    .quad 0

.section .text, align=16

// Selects an error's kind (rax) and message (rdx).
fn error_names(code: i32) -> ptr {
    lea rax, [rip + @kind_again]
    lea rdx, [rip + @text_again]
    cmp edi, 11
    je .done
    lea rax, [rip + @kind_perm]
    lea rdx, [rip + @text_perm]
    cmp edi, 1
    je .done
    lea rax, [rip + @kind_inval]
    lea rdx, [rip + @text_inval]
    cmp edi, 22
    je .done
    lea rax, [rip + @kind_nomem]
    lea rdx, [rip + @text_nomem]
    cmp edi, 12
    je .done
    lea rax, [rip + @kind_deadlk]
    lea rdx, [rip + @text_deadlk]
    cmp edi, 35
    je .done
    lea rax, [rip + @kind_other]
    lea rdx, [rip + @text_other]
.done:
    ret
}

// Appends an error's message, numbering an unknown one; returns the new end.
fn append_error_text(dst: ptr, code: i32) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $dst
    mov r12d, $code
    mov edi, r12d
    call @error_names
    mov rdi, rbx
    mov rsi, rdx
    mov rbx, rdx
    call @__fol_rt_fmt_str
    lea rcx, [rip + @text_other]
    cmp rbx, rcx
    jne .done
    mov rdi, rax
    mov esi, r12d
    xor edx, edx
    call @__fol_rt_fmt_u128
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

fn spawn_failed(code: i32) -> void {
    push rbx
    sub rsp, 256
    mov ebx, $code
    mov rdi, rsp
    lea rsi, [rip + @msg_spawn]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, ebx
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov rdi, rax
    lea rsi, [rip + @msg_kind]
    call @__fol_rt_fmt_str
    mov [rsp + 248], rax
    mov edi, ebx
    call @error_names
    mov rdi, [rsp + 248]
    mov rsi, rax
    call @__fol_rt_fmt_str
    mov rdi, rax
    lea rsi, [rip + @msg_text]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, ebx
    call @append_error_text
    mov rdi, rax
    lea rsi, [rip + @msg_text_end]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_rt_fault
    add rsp, 256
    pop rbx
    ret
}

fn join_failed(code: i32) -> void {
    push rbx
    sub rsp, 256
    mov ebx, $code
    mov rdi, rsp
    lea rsi, [rip + @msg_join]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, ebx
    call @append_error_text
    mov rdi, rax
    lea rsi, [rip + @msg_os_error]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov esi, ebx
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov rdi, rax
    lea rsi, [rip + @msg_os_error_end]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_rt_fault
    add rsp, 256
    pop rbx
    ret
}

// Calls routine(argument); inside a contained task a fault returns from here. The
// frame holds the thread's stack for signal handlers.
fn run_task(routine: ptr, argument: ptr, contained: u64) -> void {
    push rbx; push r12; push r13
    sub rsp, 65536
    mov rbx, $routine
    mov r12, $argument
    mov r13, $contained
    mov rdi, rsp
    mov esi, 65536
    call @__fol_rt_signal_stack
    mov rdi, r12
    test r13, r13
    jnz .contained
    call rbx
    jmp .done
.contained:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_attempt_loud
.done:
    add rsp, 65536
    pop r13; pop r12; pop rbx
    ret
}

// Thread body of a registered task: the finished flag is its last access.
fn task_main(task: ptr) -> ptr {
    push rbx
    mov rbx, $task
    mov rdi, [rbx + 24]
    mov rsi, [rbx + 32]
    mov rdx, [rbx + 40]
    call @run_task
    call @__fol_rt_heap_leave
    mov eax, 1
    xchg [rbx + 16], eax
    xor eax, eax
    pop rbx
    ret
}

// Thread body of a detached task, which owns its record.
fn detached_main(task: ptr) -> ptr {
    push rbx
    push r12
    push r13
    mov rbx, [$task + 24]
    mov r12, [$task + 32]
    mov r13, [$task + 40]
    call @__fol_rt_heap_free
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @run_task
    call @__fol_rt_heap_leave
    xor eax, eax
    pop r13
    pop r12
    pop rbx
    ret
}

// Creates a thread with a stack of 2 MiB and 64 KiB; returns zero or the error number.
fn start_thread(handle: ptr, body: ptr, task: ptr) -> i32 {
    push rbx; push r12; push r13
    sub rsp, 64
    mov rbx, $handle
    mov r12, $body
    mov r13, $task
    call @__fol_rt_heap_shared
    mov rdi, rsp
    call @pthread_attr_init
    test eax, eax
    jnz .done
    mov rdi, rsp
    mov esi, 0x210000
    call @pthread_attr_setstacksize
    test eax, eax
    jnz .destroy
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, r12
    mov rcx, r13
    call @pthread_create
.destroy:
    mov ebx, eax
    mov rdi, rsp
    call @pthread_attr_destroy
    mov eax, ebx
.done:
    add rsp, 64
    pop r13; pop r12; pop rbx
    ret
}

// Joins and frees a chain of tasks.
fn join_chain(task: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $task
.next:
    test rbx, rbx
    jz .done
    mov rdi, [rbx + 8]
    xor esi, esi
    call @pthread_join
    test eax, eax
    jnz .failed
    mov r12, [rbx]
    mov rdi, rbx
    call @__fol_rt_heap_free
    mov rbx, r12
    jmp .next
.failed:
    mov edi, eax
    call @join_failed
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Unlinks the finished tasks every 32 spawns; returns their chain. The caller
// holds the registry lock.
fn finished_batch() -> ptr {
    xor eax, eax
    cmp dword ptr [rip + @reaping], 0
    jne .done
    cmp qword ptr [rip + @spawned_since_reap], 32
    jb .done
    mov qword ptr [rip + @spawned_since_reap], 0
    // rcx is the link being followed and r8 the last task kept.
    lea rcx, [rip + @task_head]
    xor r8d, r8d
.scan:
    mov rdx, [rcx]
    test rdx, rdx
    jz .scanned
    cmp dword ptr [rdx + 16], 0
    jne .unlink
    mov r8, rdx
    mov rcx, rdx
    jmp .scan
.unlink:
    mov r9, [rdx]
    mov [rcx], r9
    mov [rdx], rax
    mov rax, rdx
    jmp .scan
.scanned:
    mov [rip + @task_tail], r8
    test rax, rax
    jz .done
    mov dword ptr [rip + @reaping], 1
.done:
    ret
}

// Forgets the tasks of the parent process, which do not run in a child.
fn tasks_forked() -> void {
    mov qword ptr [rip + @task_head], 0
    mov qword ptr [rip + @task_tail], 0
    mov qword ptr [rip + @spawned_since_reap], 0
    mov qword ptr [rip + @reaping], 0
    ret
}

// Runs routine(argument) on a new thread, registered for joining unless
// detached. The registry stays locked until a created task is listed.
fn start_task(routine: ptr, argument: ptr, detached: u8) -> void {
    push rbx; push r12; push r13
    mov rbx, $routine
    mov r12, $argument
    movzx r13d, dl
    mov edi, 48
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_need
    mov [rax + 24], rbx
    mov [rax + 32], r12
    mov rbx, rax
    call @__fol_rt_attempt_inside
    xor ecx, ecx
    test rax, rax
    setne cl
    mov [rbx + 40], rcx
    test r13d, r13d
    jnz .detached
    cmp qword ptr [rip + @task_hooked], 0
    jne .hooked
    mov edi, 4
    xor esi, esi
    xor edx, edx
    lea rcx, [rip + @tasks_forked]
    call @__fol_rt_fork_hook
    mov qword ptr [rip + @task_hooked], 1
.hooked:
    mov edi, 8
    call @__fol_rt_shared_lock
    lea rdi, [rbx + 8]
    lea rsi, [rip + @task_main]
    mov rdx, rbx
    call @start_thread
    test eax, eax
    jnz .refused
    lea rcx, [rip + @task_head]
    mov rax, [rip + @task_tail]
    test rax, rax
    cmovnz rcx, rax
    mov [rcx], rbx
    mov [rip + @task_tail], rbx
    inc qword ptr [rip + @spawned_since_reap]
    call @finished_batch
    mov rbx, rax
    mov edi, 8
    call @__fol_rt_shared_unlock
    test rbx, rbx
    jz .done
    mov rdi, rbx
    call @join_chain
    xor eax, eax
    xchg [rip + @reaping], eax
    lea rdi, [rip + @reaping]
    mov esi, 0x7fffffff
    call @__fol_rt_futex_wake
    jmp .done
.detached:
    sub rsp, 16
    mov rdi, rsp
    lea rsi, [rip + @detached_main]
    mov rdx, rbx
    call @start_thread
    mov rdi, [rsp]
    add rsp, 16
    test eax, eax
    jnz .free
    call @pthread_detach
    jmp .done
.refused:
    mov r13d, eax
    mov edi, 8
    call @__fol_rt_shared_unlock
    mov eax, r13d
.free:
    mov r13d, eax
    mov rdi, rbx
    lea rax, [rip + @eventual_main]
    cmp [rbx + 24], rax
    jne .unused
    mov rdi, r12
    call @__fol_rt_heap_free
    mov rdi, rbx
.unused:
    call @__fol_rt_heap_free
    mov edi, r13d
    call @spawn_failed
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_spawn_task(routine: ptr, ctx: ptr, detached: u8) -> void {
    jmp @start_task
}

// Joins registered tasks until none is left, including those spawned meanwhile.
.export fn fol_rt_join_all_tasks() -> void {
    push rbx
.again:
    mov edi, 8
    call @__fol_rt_shared_lock
    mov rbx, [rip + @task_head]
    mov qword ptr [rip + @task_head], 0
    mov qword ptr [rip + @task_tail], 0
    mov edi, 8
    call @__fol_rt_shared_unlock
    test rbx, rbx
    jz .empty
    mov rdi, rbx
    call @join_chain
    jmp .again
.empty:
    cmp dword ptr [rip + @reaping], 0
    je .done
    lea rdi, [rip + @reaping]
    mov esi, 1
    call @__fol_rt_futex_wait
    jmp .again
.done:
    pop rbx
    ret
}

// Computes an eventual's value and publishes it, or discards it when the
// handle is already gone.
fn eventual_main(event: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $event
    call @__fol_rt_attempt_inside
    test rax, rax
    jnz .contained
    mov rdi, rbx
    call @compute_value
    mov r12d, 1
    jmp .publish
.contained:
    lea rdi, [rip + @compute_value]
    mov rsi, rbx
    call @__fol_rt_attempt_loud
    mov r12d, 1
    mov ecx, 4
    test al, al
    cmovz r12d, ecx
.publish:
    mov eax, r12d
    xchg [rbx], eax
    cmp eax, 2
    je .abandoned
    cmp eax, 3
    jne .done
    mov rdi, rbx
    mov esi, 1
    call @__fol_rt_futex_wake
    jmp .done
.abandoned:
    mov rdi, rbx
    cmp r12d, 1
    jne .faulted
    call @discard_value
    jmp .done
.faulted:
    call @free_eventual
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Allocates the value's storage and calls the routine that fills it.
fn compute_value(event: ptr) -> void {
    push rbx
    mov rbx, $event
    mov rdi, [rbx + 8]
    mov rsi, [rbx + 16]
    mov edx, 1
    xor ecx, ecx
    call @__fol_tab_check_item
    mov rax, [rbx + 16]
    mov rdi, [rbx + 8]
    test rdi, rdi
    jz .ready
    mov rsi, rax
    mov edx, 1
    call @__fol_rt_heap_need
.ready:
    mov [rbx + 48], rax
    mov rsi, rax
    mov rax, [rbx + 32]
    mov rdi, [rbx + 40]
    pop rbx
    jmp rax
}

// Drops a computed value, then frees the eventual.
fn discard_value(event: ptr) -> void {
    push rbx
    mov rbx, $event
    mov rax, [rbx + 24]
    test rax, rax
    jz .free
    cmp qword ptr [rbx + 8], 0
    je .free
    mov rdi, [rbx + 48]
    call rax
.free:
    mov rdi, rbx
    pop rbx
    jmp @free_eventual
}

fn free_eventual(event: ptr) -> void {
    push rbx
    mov rbx, $event
    cmp qword ptr [rbx + 8], 0
    je .record
    mov rdi, [rbx + 48]
    test rdi, rdi
    jz .record
    call @__fol_rt_heap_free
.record:
    mov rdi, rbx
    pop rbx
    jmp @__fol_rt_heap_free
}

.export fn fol_rt_eventual_spawn(routine: ptr, ctx: ptr, result_size: u64, result_align: u64, drop_fn: ptr) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14
    mov rbx, $routine
    mov rbp, $ctx
    mov r12, $result_size
    mov r14, $drop_fn
    mov rdi, r12
    mov rsi, $result_align
    call @__fol_tab_item_layout
    mov r13, rax
    mov edi, 56
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_need
    mov [rax + 8], r12
    mov [rax + 16], r13
    mov [rax + 24], r14
    mov [rax + 32], rbx
    mov [rax + 40], rbp
    mov rbx, rax
    lea rdi, [rip + @eventual_main]
    mov rsi, rbx
    xor edx, edx
    call @start_task
    mov rax, rbx
    pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Waits for the value, moves it to out_result and frees the eventual.
.export fn fol_rt_eventual_await(handle: ptr, out_result: ptr, result_size: u64) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $handle
    mov r12, $out_result
    test rbx, rbx
    jz .null
    cmp $result_size, [rbx + 8]
    jne .mismatch
.check:
    xor eax, eax
    mov ecx, 3
    lock cmpxchg [rbx], ecx
    cmp eax, 1
    je .take
    cmp eax, 4
    je .faulted
    mov rdi, rbx
    mov esi, 3
    call @__fol_rt_futex_wait
    jmp .check
.take:
    mov rdx, [rbx + 8]
    test r12, r12
    jz .free
    test rdx, rdx
    jz .free
    mov rdi, r12
    mov rsi, [rbx + 48]
    call @__fol_rt_move
.free:
    mov rdi, rbx
    call @free_eventual
.done:
    add rsp, 8
    pop r12
    pop rbx
    ret
.faulted:
    mov rdi, rbx
    call @free_eventual
    lea rdi, [rip + @msg_faulted]
    jmp .fault
.null:
    lea rdi, [rip + @msg_null_eventual]
    jmp .fault
.mismatch:
    lea rdi, [rip + @msg_eventual_size]
.fault:
    call @__fol_rt_fault
    jmp .done
}

// Gives up the handle; whichever side comes second drops the value.
.export fn fol_rt_eventual_drop(handle: ptr) -> void {
    test $handle, $handle
    jz .done
    mov eax, 2
    xchg [$handle], eax
    cmp eax, 1
    je .drop
    cmp eax, 4
    jne .done
    jmp @free_eventual
.drop:
    jmp @discard_value
.done:
    ret
}
