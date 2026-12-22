.arch x86_64
.abi sysv64

// Child processes. A launch is described by a record on the caller's stack:
//   +0 list of blocks released afterwards   +8 program   +16 arguments
//   +24 environment   +32 directory or null
//   +40 steps: 1 new group, 2 new session, 8 take the terminal on stream 0,
//       16 run scripts without an interpreter line through /bin/sh
//   +48 search path or null   +56 outcome   +64 saved signal mask
//   +72 descriptors for streams 0 to 2, or -1 to inherit
//   +96 candidate path   +104 script arguments   +112 stack end
//   +120 environment changes, +128 their count   +136 one to start empty,
//       and once built, one when the search path may differ
//   +144 sorted variables as (text, name length)   +152 their count

.section .rodata, align=8
path_null:
    .ascii "/dev/null\0"
path_shell:
    .ascii "/bin/sh\0"
name_shell:
    .ascii "sh\0"
shell_flag:
    .ascii "-c\0"
default_search:
    .ascii "/bin:/usr/bin\0"
minus_one:
    .ascii "-1"

.section .data, align=8
// Children behind handles 1 and up. An entry holds +0 users, +8 lock,
// +16 process, +24 state (0 running, 1 exited, 2 signaled), +32 its value,
// +40 one while a thread waits.
child_table:
    .quad 0, 0, 0
child_next:
    .quad 1

.section .text, align=16

// Allocates a block that lives until the launch ends.
fn launch_alloc(rec: ptr, size: u64) -> ptr {
    push rbx
    mov rbx, rdi
    lea rdi, [rsi + 16]
    mov esi, 16
    call @fol_rt_alloc
    mov rcx, [rbx]
    mov [rax], rcx
    mov [rbx], rax
    add rax, 16
    pop rbx
    ret
}

// Copies a text argument for the launch: rax is the string and rdx its length.
// A NUL byte in it fails the launch.
fn launch_text(rec: ptr, p: ptr, len: u64) -> ptr {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdi
    mov rdi, rsi
    mov rsi, rdx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, [rsp + 8]
    inc rsi
    call @launch_alloc
    mov r12, rax
    mov rdi, rax
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_memcpy
    mov rdi, rsp
    call @__fol_rt_text_free
    mov rdi, r12
    call @__fol_rt_zlen
    mov rdx, [rsp + 8]
    cmp rax, rdx
    je .done
    mov rax, -4102
    mov [rbx + 56], rax
.done:
    mov rax, r12
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Starts a launch record for a program and its vector of text arguments.
fn launch_begin(rec: ptr, program: ptr, len: u64, args: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov esi, 160
    call @__fol_rt_zero
    mov rax, -1
    mov [rbx + 72], rax
    mov [rbx + 80], rax
    mov [rbx + 88], rax
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @launch_text
    mov [rbx + 8], rax
    mov rdi, r14
    mov esi, 8
    call @__fol_rt_text_vec
    mov r12, rax
    mov r13, rdx
    lea rsi, [r13*8 + 16]
    mov rdi, rbx
    call @launch_alloc
    mov r14, rax
    mov [rbx + 16], rax
    mov rcx, [rbx + 8]
    mov [rax], rcx
    xor r15d, r15d
.argument:
    cmp r15, r13
    jae .done
    mov rdi, rbx
    mov rsi, [r12]
    mov rdx, [r12 + 8]
    call @launch_text
    inc r15
    mov [r14 + r15*8], rax
    add r12, 16
    jmp .argument
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Views a vector of texts: rax is its data and rdx the element count.
.export fn __fol_rt_text_vec(vec: ptr) -> ptr {
    sub rsp, 8
    mov esi, 16
    call @__fol_rt_vec_slice
    add rsp, 8
    ret
}

// Orders two names bytewise, then by length: negative, zero or positive.
fn name_order(a: ptr, a_len: u64, b: ptr, b_len: u64) -> i64 {
    xor r8d, r8d
.next:
    cmp r8, rsi
    jae .prefix
    cmp r8, rcx
    jae .prefix
    movzx eax, byte ptr [rdi + r8]
    movzx r9d, byte ptr [rdx + r8]
    inc r8
    sub rax, r9
    jz .next
    ret
.prefix:
    mov rax, rsi
    sub rax, rcx
    ret
}

// Finds a name among the sorted variables: rax is its position or where it
// belongs, rdx is one when present.
fn variable_find(rec: ptr, name: ptr, len: u64) -> u64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, [rdi + 144]
    mov r12, rsi
    mov r13, rdx
    xor r14d, r14d
    mov r15, [rdi + 152]
.halve:
    cmp r14, r15
    jae .absent
    lea rax, [r14 + r15]
    shr rax, 1
    mov r10, rax
    shl rax, 4
    mov rdi, r12
    mov rsi, r13
    mov rdx, [rbx + rax]
    mov rcx, [rbx + rax + 8]
    call @name_order
    test rax, rax
    jz .present
    js .left
    lea r14, [r10 + 1]
    jmp .halve
.left:
    mov r15, r10
    jmp .halve
.present:
    mov rax, r10
    mov edx, 1
    jmp .done
.absent:
    mov rax, r14
    xor edx, edx
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Sets a "NAME=VALUE" text among the sorted variables.
fn variable_set(rec: ptr, text: ptr, name_len: u64) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    call @variable_find
    mov rdi, rax
    shl rdi, 4
    add rdi, [rbx + 144]
    test edx, edx
    jnz .store
    // Open a gap at the insertion point.
    mov rdx, [rbx + 152]
    sub rdx, rax
    shl rdx, 4
    inc qword ptr [rbx + 152]
    mov rsi, rdi
    push rdi; push rdi
    add rdi, 16
    call @__fol_rt_move
    pop rdi; pop rdi
.store:
    mov [rdi], r12
    mov [rdi + 8], r13
    pop r13; pop r12; pop rbx
    ret
}

// Removes a name from the sorted variables when present.
fn variable_drop(rec: ptr, name: ptr, len: u64) -> void {
    push rbx
    mov rbx, rdi
    call @variable_find
    test edx, edx
    jz .done
    mov rdi, rax
    shl rdi, 4
    add rdi, [rbx + 144]
    lea rsi, [rdi + 16]
    dec qword ptr [rbx + 152]
    mov rdx, [rbx + 152]
    sub rdx, rax
    shl rdx, 4
    call @__fol_rt_move
.done:
    pop rbx
    ret
}

// Offset of the first "=" of a string at or after start, or -1.
fn find_equals(text: ptr, start: u64) -> i64 {
    mov rax, rsi
.scan:
    mov cl, byte ptr [rdi + rax]
    cmp cl, 61
    je .done
    inc rax
    test cl, cl
    jnz .scan
    mov rax, -1
.done:
    ret
}

// Builds the child's environment from the process's, unless it starts empty,
// and the requested changes. "NAME" alone removes a variable.
fn launch_environment(rec: ptr) -> void {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    xor r12d, r12d
    cmp qword ptr [rbx + 136], 0
    jne .counted
    call @__fol_rt_environ
    mov r12, rax
.counted:
    xor r13d, r13d
    test r12, r12
    jz .sized
.count:
    cmp qword ptr [r12 + r13*8], 0
    je .sized
    inc r13
    jmp .count
.sized:
    mov rsi, r13
    add rsi, [rbx + 128]
    inc rsi
    shl rsi, 4
    mov rdi, rbx
    call @launch_alloc
    mov [rbx + 144], rax
.inherit:
    test r13, r13
    jz .changes
    mov r14, [r12]
    add r12, 8
    dec r13
    cmp byte ptr [r14], 0
    je .inherit
    mov rdi, r14
    mov esi, 1
    call @find_equals
    test rax, rax
    js .inherit
    mov rdi, rbx
    mov rsi, r14
    mov rdx, rax
    call @variable_set
    jmp .inherit
.changes:
    mov r12, [rbx + 120]
    mov r13, [rbx + 128]
.change:
    test r13, r13
    jz .array
    // Names compared as removals may hold NUL bytes, values may not.
    mov r15, [rbx + 56]
    mov rdi, rbx
    mov rsi, [r12]
    mov rdx, [r12 + 8]
    call @launch_text
    mov r14, rax
    add r12, 16
    dec r13
    push rdx; push rdx
    mov rdi, rax
    mov rsi, rdx
    call @find_byte_equals
    pop rdx; pop rdx
    mov rdi, rbx
    mov rsi, r14
    test rax, rax
    js .remove
    mov rdx, rax
    call @note_search
    call @variable_set
    jmp .change
.remove:
    mov [rbx + 56], r15
    test rdx, rdx
    jz .change
    call @note_search
    call @variable_drop
    jmp .change
.array:
    mov r12, [rbx + 152]
    lea rsi, [r12*8 + 8]
    mov rdi, rbx
    call @launch_alloc
    mov [rbx + 24], rax
    mov rcx, [rbx + 144]
.entry:
    test r12, r12
    jz .done
    mov rdx, [rcx]
    mov [rax], rdx
    add rax, 8
    add rcx, 16
    dec r12
    jmp .entry
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Offset of the first "=" in p[0..len], or -1.
fn find_byte_equals(p: ptr, len: u64) -> i64 {
    xor eax, eax
.scan:
    cmp rax, rsi
    jae .absent
    cmp byte ptr [rdi + rax], 61
    je .done
    inc rax
    jmp .scan
.absent:
    mov rax, -1
.done:
    ret
}

// Selects the script-tolerant search when a change names PATH. Preserves its
// arguments.
fn note_search(rec: ptr, name: ptr, len: u64) -> void {
    cmp rdx, 4
    jne .done
    cmp dword ptr [rsi], 0x48544150
    jne .done
    mov qword ptr [rdi + 136], 1
.done:
    ret
}

// Replaces the child's program with path: returns the system error. A file
// without a recognized format is passed to the shell when the record asks.
fn child_exec(rec: ptr, path: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rsi
    mov rsi, [rbx + 16]
    mov rdx, [rbx + 24]
    mov eax, 59
    syscall
    cmp rax, -8
    jne .done
    test byte ptr [rbx + 40], 16
    jz .done
    // Shell, script path, then the arguments after the program name.
    mov rsi, [rbx + 104]
    lea rcx, [rip + @path_shell]
    mov [rsi], rcx
    mov [rsi + 8], r12
    mov rdx, [rbx + 16]
    mov ecx, 1
    cmp qword ptr [rdx], 0
    je .terminate
.argument:
    mov rax, [rdx + rcx*8]
    test rax, rax
    jz .terminate
    mov [rsi + rcx*8 + 8], rax
    inc rcx
    jmp .argument
.terminate:
    mov qword ptr [rsi + rcx*8 + 8], 0
    lea rdi, [rip + @path_shell]
    mov rdx, [rbx + 24]
    mov eax, 59
    syscall
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Finds the program along the search path and runs it: returns the error of
// the last candidate, preferring a permission failure.
fn child_search(rec: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, [rbx + 8]
    mov rax, -2
    cmp byte ptr [r12], 0
    je .done
    mov rdi, r12
    call @has_slash
    test eax, eax
    jnz .direct
    mov rdi, r12
    call @__fol_rt_zlen
    mov rcx, rax
    mov rax, -36
    cmp rcx, 255
    ja .done
    mov r13, [rbx + 48]
    lea rax, [rip + @default_search]
    test r13, r13
    cmovz r13, rax
    xor r14d, r14d
.candidate:
    mov rdi, [rbx + 96]
    mov rax, rdi
.directory:
    mov cl, byte ptr [r13]
    test cl, cl
    jz .joined
    cmp cl, 58
    je .joined
    mov byte ptr [rax], cl
    inc rax
    inc r13
    jmp .directory
.joined:
    cmp rax, rdi
    je .file
    mov byte ptr [rax], 47
    inc rax
.file:
    mov rdi, rax
    mov rsi, r12
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rdi, rbx
    mov rsi, [rbx + 96]
    call @child_exec
    mov r15, rax
    cmp rax, -13
    jne .missing
    mov r14, rax
    jmp .next
.missing:
    // Absent: no entry, not a directory, no device, stale or timed out.
    cmp rax, -2
    je .next
    cmp rax, -20
    je .next
    cmp rax, -19
    je .next
    cmp rax, -116
    je .next
    cmp rax, -110
    jne .done
.next:
    cmp byte ptr [r13], 0
    je .exhausted
    inc r13
    jmp .candidate
.exhausted:
    mov rax, r15
    test r14, r14
    cmovnz rax, r14
    jmp .done
.direct:
    mov rdi, rbx
    mov rsi, r12
    call @child_exec
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Body of a new child, which shares the parent's memory until it runs its
// program. A failure is left in the record and ends the child.
fn child_main(rec: ptr) -> void {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    // Install the standard streams.
    xor r12d, r12d
.stream:
    mov edi, [rbx + r12*8 + 72]
    test edi, edi
    js .streamed
    mov esi, r12d
    mov eax, 33
    syscall
    test rax, rax
    js .failed
.streamed:
    inc r12d
    cmp r12d, 3
    jb .stream
    mov rdi, [rbx + 32]
    test rdi, rdi
    jz .signals
    mov eax, 80
    syscall
    test rax, rax
    js .failed
.signals:
    // Handlers of the parent and an ignored SIGPIPE return to the default.
    mov r12d, 1
.signal:
    mov edi, r12d
    xor esi, esi
    mov rdx, rsp
    mov r10d, 8
    mov eax, 13
    syscall
    test rax, rax
    js .kept
    cmp r12d, 13
    je .default
    cmp qword ptr [rsp], 1
    jbe .kept
.default:
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], rax
    mov edi, r12d
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 13
    syscall
.kept:
    inc r12d
    cmp r12d, 64
    jbe .signal
    mov qword ptr [rsp], 0
    mov edi, 2
    mov rsi, rsp
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    test byte ptr [rbx + 40], 2
    jz .group
    mov eax, 112
    syscall
    test rax, rax
    js .failed
    jmp .terminal
.group:
    test byte ptr [rbx + 40], 1
    jz .terminal
    xor edi, edi
    xor esi, esi
    mov eax, 109
    syscall
    test rax, rax
    js .failed
.terminal:
    test byte ptr [rbx + 40], 8
    jz .run
    // ioctl(0, TIOCSCTTY, 0)
    xor edi, edi
    mov esi, 0x540e
    xor edx, edx
    mov eax, 16
    syscall
    test rax, rax
    js .failed
.run:
    mov rdi, rbx
    call @child_search
.failed:
    mov [rbx + 56], rax
    mov edi, 127
    mov eax, 60
    syscall
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Creates the child on its own stack and suspends the caller until it runs its
// program or ends. Returns its process number or a system error.
fn child_start(rec: ptr) -> i64 {
    push rbx
    mov rbx, rdi
    // clone(CLONE_VM | CLONE_VFORK | SIGCHLD, stack)
    mov edi, 0x4111
    mov rsi, [rbx + 112]
    xor edx, edx
    xor r10d, r10d
    xor r8d, r8d
    mov eax, 56
    syscall
    test rax, rax
    jnz .parent
    mov rdi, rbx
    call @child_main
.parent:
    pop rbx
    ret
}

// Reaps a child: rax is its process number, zero while it runs, or a system
// error, and rdx the wait status.
fn child_reap(pid: i64, options: u64) -> i64 {
    sub rsp, 24
    mov r8, rdi
    mov r9, rsi
.again:
    mov dword ptr [rsp], 0
    mov rdi, r8
    mov rsi, rsp
    mov rdx, r9
    xor r10d, r10d
    mov eax, 61
    syscall
    cmp rax, -4
    je .again
    mov edx, [rsp]
    add rsp, 24
    ret
}

// Starts the described child and releases the record's blocks and stream
// descriptors. Returns the process number or a failure code.
fn launch(rec: ptr) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    call @__fol_rt_env_enter
    mov rax, [rbx + 128]
    or rax, [rbx + 136]
    jz .inherit
    mov rdi, rbx
    call @launch_environment
    jmp .environed
.inherit:
    call @__fol_rt_environ
    mov [rbx + 24], rax
.environed:
    // Steps before the program, or a changed search for a bare name, select the
    // script-tolerant form.
    cmp qword ptr [rbx + 40], 0
    jne .tolerant
    cmp qword ptr [rbx + 136], 0
    je .strict
    mov rdi, [rbx + 8]
    call @has_slash
    test eax, eax
    jnz .strict
.tolerant:
    or qword ptr [rbx + 40], 16
.strict:
    mov r12, [rbx + 56]
    test r12, r12
    js .release
    mov rdi, [rbx + 24]
    call @search_path
    mov [rbx + 48], rax
    xor r12d, r12d
    test rax, rax
    jz .unlisted
    mov rdi, rax
    call @__fol_rt_zlen
    mov r12, rax
.unlisted:
    mov rdi, [rbx + 8]
    call @__fol_rt_zlen
    lea rsi, [r12 + rax + 32]
    mov rdi, rbx
    call @launch_alloc
    mov [rbx + 96], rax
    // One slot more than the arguments with their terminator.
    mov rcx, [rbx + 16]
    mov esi, 24
.measure:
    add rsi, 8
    add rcx, 8
    cmp qword ptr [rcx - 8], 0
    jne .measure
    mov rdi, rbx
    call @launch_alloc
    mov [rbx + 104], rax
    mov rdi, rbx
    mov esi, 32752
    call @launch_alloc
    add rax, 32752
    and rax, -16
    mov [rbx + 112], rax
    // Keep signals away from both processes while they share memory.
    push -1; push -1
    mov edi, 2
    mov rsi, rsp
    lea rdx, [rbx + 64]
    mov r10d, 8
    mov eax, 14
    syscall
    pop rax; pop rax
    mov rdi, rbx
    call @child_start
    mov r12, rax
    mov edi, 2
    lea rsi, [rbx + 64]
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    test r12, r12
    js .release
    cmp qword ptr [rbx + 56], 0
    je .release
    mov rdi, r12
    xor esi, esi
    call @child_reap
    mov r12, [rbx + 56]
.release:
    call @__fol_rt_env_leave
    mov rdi, rbx
    call @launch_end
    mov rax, r12
    pop r13; pop r12; pop rbx
    ret
}

fn has_slash(text: ptr) -> u8 {
.scan:
    mov cl, byte ptr [rdi]
    inc rdi
    cmp cl, 47
    je .done
    test cl, cl
    jnz .scan
.done:
    cmp cl, 47
    sete al
    movzx eax, al
    ret
}

// Value of the first PATH variable of an environment array, or null.
fn search_path(environment: ptr) -> ptr {
    xor eax, eax
    test rdi, rdi
    jz .done
.next:
    mov rax, [rdi]
    test rax, rax
    jz .done
    add rdi, 8
    cmp dword ptr [rax], 0x48544150
    jne .next
    cmp byte ptr [rax + 4], 61
    jne .next
    add rax, 5
.done:
    ret
}

// Closes a record's stream descriptors and releases its blocks.
fn launch_end(rec: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    xor r12d, r12d
.stream:
    mov edi, [rbx + r12*8 + 72]
    call @__fol_rt_close
    inc r12d
    cmp r12d, 3
    jb .stream
    mov r12, [rbx]
.block:
    test r12, r12
    jz .done
    mov rdi, r12
    mov r12, [r12]
    call @__fol_rt_heap_free
    jmp .block
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Moves a descriptor above the standard streams. A failure passes through.
fn raise_fd(fd: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rax, rdi
    cmp rdi, 2
    ja .done
    mov ebx, edi
    mov esi, 3
    call @__fol_rt_dup
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Opens the null device to be read (0) or written (1).
fn open_null(mode: u64) -> i64 {
    sub rsp, 8
    mov rdx, rdi
    or rdx, 0x80000
    mov edi, 2
    lea rsi, [rip + @path_null]
    xor ecx, ecx
    call @__fol_rt_retry
    mov rdi, rax
    call @raise_fd
    add rsp, 8
    ret
}

// Prepares the three streams from selectors: -1 discards, 0 inherits, and a
// handle whose kind is a bit of kinds is duplicated. Returns 0 or a failure.
fn launch_streams(rec: ptr, selectors: ptr, kinds: u32, unknown: i64, invalid: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 32
    mov rbx, rdi
    mov r13d, edx
    mov r14, rcx
    mov [rsp], r8
    mov rdi, rsi
    mov esi, 8
    call @__fol_rt_vec_slice
    mov r12, rax
    mov rax, -4118
    cmp rdx, 3
    jne .done
    xor r15d, r15d
.stream:
    mov rdi, [r12 + r15*8]
    test rdi, rdi
    jz .next
    cmp rdi, -1
    je .discard
    mov rax, [rsp]
    test rdi, rdi
    js .done
    mov esi, r13d
    mov rdx, r14
    call @__fol_rt_fd_get
    test rax, rax
    js .done
    mov [rsp + 8], rax
    mov edi, [rax + 8]
    mov esi, 3
    call @__fol_rt_dup
    mov [rsp + 16], rax
    mov rdi, [rsp + 8]
    call @__fol_rt_fd_put
    mov rax, [rsp + 16]
    jmp .install
.discard:
    xor edi, edi
    test r15, r15
    setne dil
    call @open_null
.install:
    test rax, rax
    js .done
    mov [rbx + r15*8 + 72], rax
.next:
    inc r15
    cmp r15, 3
    jb .stream
    xor eax, eax
.done:
    add rsp, 32
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Ends a launch whose preparation gave a failure, or starts the child and
// registers it. Returns its handle, or -1 with the error recorded.
fn launch_register(rec: ptr, prepared: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rsi
    test rsi, rsi
    js .refuse
    mov ebx, 1
    lock xadd [rip + @child_next], rbx
    call @launch
    test rax, rax
    js .finish
    mov r12, rax
    mov edi, 48
    mov esi, 8
    call @fol_rt_alloc
    mov qword ptr [rax], 1
    mov [rax + 16], r12
    lea rdi, [rip + @child_table]
    lea rsi, [rbx - 1]
    mov rdx, rax
    call @__fol_rt_slots_store
    mov rax, rbx
    jmp .finish
.refuse:
    call @launch_end
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Starts a child with the caller's streams.
.export fn fol_rt_child_spawn(program: ptr, len: u64, args: ptr) -> i64 {
    push rbx
    sub rsp, 160
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    mov rdi, rsp
    xor esi, esi
    call @launch_register
    add rsp, 160
    pop rbx
    ret
}

// Starts a child with chosen streams, which may be files and pipes.
.export fn fol_rt_child_spawn_io(program: ptr, len: u64, args: ptr, streams: ptr) -> i64 {
    push rbx
    sub rsp, 160
    mov rbx, rcx
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    mov rdi, rsp
    mov rsi, rbx
    mov edx, 3
    mov rcx, -4097
    mov r8, -4119
    call @launch_streams
    mov rdi, rsp
    mov rsi, rax
    call @launch_register
    add rsp, 160
    pop rbx
    ret
}

// Sets the working directory unless empty, and the environment changes.
fn launch_context(rec: ptr, cwd: ptr, cwd_len: u64, env: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rcx
    test rsi, rsi
    jz .environment
    test rdx, rdx
    jz .environment
    call @launch_text
    mov [rbx + 32], rax
.environment:
    mov rdi, r12
    call @__fol_rt_text_vec
    mov [rbx + 120], rax
    mov [rbx + 128], rdx
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Starts a child with a directory, environment changes, streams of any handle
// kind, and flags: 1 new process group, 2 new session, 4 empty environment.
.export fn fol_rt_child_spawn_ex(program: ptr, len: u64, args: ptr, cwd: ptr, cwd_len: u64, env: ptr, streams: ptr, flags: i64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 160
    mov rbx, rcx
    mov r12, r8
    mov r13, r9
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    mov rdi, rsp
    mov rsi, rbx
    mov rdx, r12
    mov rcx, r13
    call @launch_context
    mov rax, [rsp + 200]
    mov rcx, rax
    and ecx, 3
    mov [rsp + 40], rcx
    shr eax, 2
    and eax, 1
    mov [rsp + 136], rax
    mov rdi, rsp
    mov rsi, [rsp + 192]
    mov edx, -1
    mov rcx, -4096
    mov r8, -4120
    call @launch_streams
    mov rdi, rsp
    mov rsi, rax
    call @launch_register
    add rsp, 160
    pop r13; pop r12; pop rbx
    ret
}

// Starts a child leading a new session on a terminal's slave end.
.export fn fol_rt_pty_spawn(slave: i64, program: ptr, len: u64, args: ptr, cwd: ptr, cwd_len: u64, env: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 168
    mov rbx, rdi
    mov r12, r8
    mov r13, r9
    mov rdi, rsp
    call @launch_begin
    mov qword ptr [rsp + 40], 10
    mov rdi, rsp
    mov rsi, r12
    mov rdx, r13
    mov rcx, [rsp + 208]
    call @launch_context
    mov rdi, rbx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .prepared
    mov rbx, rax
    xor r12d, r12d
.stream:
    mov edi, [rbx + 8]
    mov esi, 3
    call @__fol_rt_dup
    mov r14, rax
    test rax, rax
    js .put
    mov [rsp + r12*8 + 72], rax
    inc r12d
    cmp r12d, 3
    jb .stream
    xor r14d, r14d
.put:
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r14
.prepared:
    mov rdi, rsp
    mov rsi, rax
    call @launch_register
    add rsp, 168
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Splits a wait status: rax is 1 for an exit and 2 for a signal, rdx the code
// or the signal's number.
fn split_status(status: u32) -> u64 {
    mov edx, edi
    and edx, 127
    mov eax, 2
    jnz .done
    mov edx, edi
    shr edx, 8
    and edx, 255
    mov eax, 1
.done:
    ret
}

// Returns a borrowed child entry.
fn child_put(entry: ptr) -> void {
    lock dec qword ptr [rdi]
    jnz .done
    mov esi, 48
    mov edx, 8
    jmp @fol_rt_free
.done:
    ret
}

// Takes a finished child's handle out of the table.
fn child_forget(handle: i64) -> void {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @child_table]
    mov edx, 1
    call @__fol_rt_slots_load
    test rax, rax
    jz .done
    mov rdi, rax
    call @child_put
.done:
    add rsp, 8
    ret
}

// Waits for a child outside its entry's lock and leaves it unreaped: 0 or a
// system error.
fn child_await(pid: i64) -> i64 {
    push rbx
    sub rsp, 128
    mov rbx, rdi
.again:
    // waitid(P_PID, pid, info, WEXITED | WNOWAIT, null)
    mov edi, 1
    mov rsi, rbx
    mov rdx, rsp
    mov r10d, 0x1000004
    xor r8d, r8d
    mov eax, 247
    syscall
    cmp rax, -4
    je .again
    add rsp, 128
    pop rbx
    ret
}

// Learns how a child fares: zero or a failure code, with the kind in rdx (0
// running, 1 exited, 2 signalled) and the code or signal in rcx. A blocking
// call waits for the end and consumes the handle.
fn child_settle(handle: i64, block: u8) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 16
    mov r12, rdi
    mov r13d, esi
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov r15, -4116
    call @child_get
    test rax, rax
    jz .done
    mov rbx, rax
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    cmp qword ptr [rbx + 40], 0
    je .vacant
    mov r15, -4117
    test r13b, r13b
    jnz .unlock
    xor r15d, r15d
    jmp .unlock
.vacant:
    cmp qword ptr [rbx + 24], 0
    jne .finished
    test r13b, r13b
    jz .poll
    mov qword ptr [rbx + 40], 1
    lea rdi, [rbx + 8]
    call @__fol_rt_unlock
    mov rdi, [rbx + 16]
    call @child_await
    mov r15, rax
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    mov qword ptr [rbx + 40], 0
    test r15, r15
    js .unlock
    mov rdi, [rbx + 16]
    xor esi, esi
    jmp .reap
.poll:
    mov rdi, [rbx + 16]
    mov esi, 1
.reap:
    call @child_reap
    mov r15, rax
    test rax, rax
    jle .unlock
    mov edi, edx
    call @split_status
    mov [rbx + 24], rax
    mov [rbx + 32], rdx
.finished:
    mov rax, [rbx + 24]
    mov [rsp], rax
    mov rax, [rbx + 32]
    mov [rsp + 8], rax
    xor r15d, r15d
    test r13b, r13b
    jz .unlock
    mov rdi, r12
    call @child_forget
.unlock:
    lea rdi, [rbx + 8]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @child_put
.done:
    mov rax, r15
    mov rdx, [rsp]
    mov rcx, [rsp + 8]
    add rsp, 16
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Borrows a child's entry, or returns null for an unknown handle.
fn child_get(handle: i64) -> ptr {
    sub rsp, 8
    lea rsi, [rdi - 1]
    lea rdi, [rip + @child_table]
    xor edx, edx
    call @__fol_rt_slots_load
    add rsp, 8
    ret
}

// Stores [0, 0] while a child runs, [1, code] after an exit, [2, signal] after
// a signal and [-1, 0] on failure. A blocking call consumes the handle.
.export fn fol_rt_child_wait_info(handle: i64, block: u8, out: ptr) -> void {
    push rbx
    sub rsp, 16
    mov rbx, rdx
    call @child_settle
    mov [rsp], rdx
    mov [rsp + 8], rcx
    mov rdi, rax
    call @__fol_rt_finish
    test rax, rax
    jns .store
    mov [rsp], rax
.store:
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 2
    call @__fol_rt_out_words
    add rsp, 16
    pop rbx
    ret
}

// Waits for a child and consumes its handle: the exit code, or -1 after a
// signal or a failure.
.export fn fol_rt_child_wait(handle: i64) -> i64 {
    push rbx
    mov esi, 1
    call @child_settle
    mov rbx, -1
    cmp rdx, 1
    cmove rbx, rcx
    mov rdi, rax
    call @__fol_rt_finish
    mov rax, rbx
    pop rbx
    ret
}

// The exit code of a child, -2 while it runs, or -1 after a signal or a
// failure. An unknown handle leaves the last error alone.
.export fn fol_rt_child_try_wait(handle: i64) -> i64 {
    push rbx
    xor esi, esi
    call @child_settle
    mov rbx, -1
    cmp rax, -4116
    je .done
    cmp rdx, 1
    cmove rbx, rcx
    or rdx, rax
    mov rcx, -2
    cmovz rbx, rcx
    mov rdi, rax
    call @__fol_rt_finish
.done:
    mov rax, rbx
    pop rbx
    ret
}

// Process number of a child not yet reaped, or -1.
.export fn fol_rt_child_pid(handle: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, -1
    call @child_get
    test rax, rax
    jz .done
    mov rbx, rax
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    cmp qword ptr [rbx + 24], 0
    cmove r12, [rbx + 16]
    lea rdi, [rbx + 8]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @child_put
.done:
    mov rax, r12
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Signals a child not yet reaped, with SIGKILL for zero. Unknown and reaped
// children give -1 and leave the last error alone.
.export fn fol_rt_child_kill(handle: i64, signum: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rsi
    cmp rsi, 0x7fffffff
    ja .invalid
    test rsi, rsi
    jnz .find
    mov r12d, 9
.find:
    call @child_get
    test rax, rax
    jz .missing
    mov rbx, rax
    lea rdi, [rbx + 8]
    call @__fol_rt_lock
    // The lock keeps the child unreaped while its number is in use.
    mov rdi, -1
    cmp qword ptr [rbx + 24], 0
    jne .unlock
    mov rdi, [rbx + 16]
    mov rsi, r12
    mov eax, 62
    syscall
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rax
.unlock:
    mov r12, rdi
    lea rdi, [rbx + 8]
    call @__fol_rt_unlock
    mov rdi, rbx
    call @child_put
    mov rax, r12
    jmp .done
.missing:
    mov rax, -1
    jmp .done
.invalid:
    mov rdi, -4182
    call @__fol_rt_finish
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Starts the described child and waits for it: rax and rdx as split_status, or
// rax zero when it could not be started or reaped.
fn launch_wait(rec: ptr) -> u64 {
    sub rsp, 8
    call @launch
    mov rdi, rax
    test rax, rax
    js .failed
    xor esi, esi
    call @child_reap
    test rax, rax
    js .failed
    mov edi, edx
    call @split_status
    jmp .done
.failed:
    xor eax, eax
    xor edx, edx
.done:
    add rsp, 8
    ret
}

// Runs a program with the caller's streams: its exit code, or -1.
.export fn fol_rt_run_status(program: ptr, len: u64, args: ptr) -> i64 {
    push rbx
    sub rsp, 160
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    mov rdi, rsp
    call @launch_wait
    mov rcx, -1
    cmp eax, 1
    mov rax, rdx
    cmovne rax, rcx
    add rsp, 160
    pop rbx
    ret
}

// Describes "sh -c command" in a launch record.
fn launch_shell(rec: ptr, command: ptr, len: u64) -> void {
    sub rsp, 56
    // A vector of the two arguments behind its header.
    lea rax, [rip + @shell_flag]
    mov [rsp + 24], rax
    mov qword ptr [rsp + 32], 2
    mov [rsp + 40], rsi
    mov [rsp + 48], rdx
    lea rax, [rsp + 24]
    mov [rsp], rax
    mov qword ptr [rsp + 8], 2
    mov qword ptr [rsp + 16], 2
    lea rsi, [rip + @name_shell]
    mov edx, 2
    mov rcx, rsp
    call @launch_begin
    add rsp, 56
    ret
}

// Runs a shell command with the caller's streams: its exit code, 128 plus the
// signal that ended it, or 127 when no shell could be started.
.export fn fol_rt_shell(command: ptr, len: u64) -> i64 {
    push rbx
    sub rsp, 160
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_shell
    mov rdi, rsp
    call @launch_wait
    mov rcx, rax
    mov rax, rdx
    cmp ecx, 1
    je .done
    lea rax, [rdx + 128]
    test ecx, ecx
    jnz .done
    mov eax, 127
.done:
    add rsp, 160
    pop rbx
    ret
}

// Creates a pipe above the standard streams: rax is the reading end or a
// system error, and rdx the writing end.
fn pipe_pair() -> i64 {
    push rbx; push r12
    sub rsp, 24
    mov rdi, rsp
    mov esi, 0x80000
    mov eax, 293
    syscall
    test rax, rax
    js .done
    mov edi, [rsp]
    mov ebx, [rsp + 4]
    call @raise_fd
    mov r12, rax
    mov edi, ebx
    call @raise_fd
    mov rdx, rax
    mov rax, r12
    or r12, rdx
    jns .done
    // Neither end is usable alone.
    mov rbx, rdx
    mov r12, rax
    mov edi, eax
    call @__fol_rt_close
    mov edi, ebx
    call @__fol_rt_close
    test r12, r12
    cmovs rbx, r12
    mov rax, rbx
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Runs the described child with captured output, feeding it the input text
// when input is not null, otherwise nothing.
// The exchange record holds +0 output buffer, +24 error buffer, +48 poll
// records for output, error and input, +72 input left, +80 its length,
// +88 process. Returns rax and rdx as split_status.
fn launch_exchange(rec: ptr, exchange: ptr, input: ptr, input_len: u64) -> u64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov [r12 + 72], rdx
    mov [r12 + 80], rcx
    mov rax, -1
    mov [r12 + 48], rax
    mov [r12 + 56], rax
    mov [r12 + 64], rax
    test rdx, rdx
    jz .no_input
    call @pipe_pair
    test rax, rax
    js .abandon
    mov [rbx + 72], rax
    mov [r12 + 64], rdx
    // Input is written as the child accepts it: F_SETFL, O_NONBLOCK
    mov edi, edx
    mov esi, 4
    mov edx, 2048
    mov eax, 72
    syscall
    mov dword ptr [r12 + 68], 4
    cmp qword ptr [r12 + 80], 0
    jne .outputs
    mov edi, [r12 + 64]
    call @__fol_rt_close
    mov dword ptr [r12 + 64], -1
    jmp .outputs
.no_input:
    xor edi, edi
    call @open_null
    test rax, rax
    js .abandon
    mov [rbx + 72], rax
.outputs:
    call @pipe_pair
    test rax, rax
    js .abandon
    mov [r12 + 48], rax
    mov dword ptr [r12 + 52], 1
    mov [rbx + 80], rdx
    call @pipe_pair
    test rax, rax
    js .abandon
    mov [r12 + 56], rax
    mov dword ptr [r12 + 60], 1
    mov [rbx + 88], rdx
    mov rdi, rbx
    call @launch
    mov [r12 + 88], rax
    test rax, rax
    js .failed
.exchange:
    mov eax, [r12 + 48]
    and eax, [r12 + 56]
    and eax, [r12 + 64]
    js .settled
.poll:
    mov rdi, r12
    add rdi, 48
    mov esi, 3
    mov edx, -1
    mov eax, 7
    syscall
    test rax, rax
    js .poll
    xor r13d, r13d
.output:
    // Each buffer is 24 bytes and each poll record 8.
    lea r14, [r12 + r13*8 + 48]
    cmp word ptr [r14 + 6], 0
    je .output_next
    lea rsi, [r13 + r13*2]
    lea rsi, [r12 + rsi*8]
    mov edi, [r14]
    call @__fol_rt_buf_read
    test rax, rax
    jg .output_next
    mov edi, [r14]
    call @__fol_rt_close
    mov dword ptr [r14], -1
.output_next:
    inc r13d
    cmp r13d, 2
    jb .output
    cmp word ptr [r12 + 70], 0
    je .exchange
    mov edi, 1
    mov esi, [r12 + 64]
    mov rdx, [r12 + 72]
    mov rcx, [r12 + 80]
    call @__fol_rt_retry
    cmp rax, -11
    je .exchange
    test rax, rax
    js .input_end
    add [r12 + 72], rax
    sub [r12 + 80], rax
    jnz .exchange
.input_end:
    mov edi, [r12 + 64]
    call @__fol_rt_close
    mov dword ptr [r12 + 64], -1
    jmp .exchange
.settled:
    mov rdi, [r12 + 88]
    xor esi, esi
    call @child_reap
    test rax, rax
    js .failed
    mov edi, edx
    call @split_status
    jmp .done
.abandon:
    mov rdi, rbx
    call @launch_end
.failed:
    mov edi, [r12 + 48]
    call @__fol_rt_close
    mov edi, [r12 + 56]
    call @__fol_rt_close
    mov edi, [r12 + 64]
    call @__fol_rt_close
    xor eax, eax
    xor edx, edx
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Stores the exit code as decimal text, -1 for other endings, with the
// captured output and error texts as a vector, and releases the buffers.
fn store_capture(exchange: ptr, kind: u64, code: u64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 72
    mov rbx, rdi
    mov r12, rcx
    lea rax, [rip + @minus_one]
    mov ecx, 2
    cmp esi, 1
    jne .status
    mov rdi, rdx
    lea rsi, [rsp + 72]
    call @__fol_rt_u64_digits
    lea rcx, [rsp + 72]
    sub rcx, rax
.status:
    test r12, r12
    jz .free
    mov rdi, rsp
    mov rsi, rax
    mov rdx, rcx
    call @__fol_rt_out_text
    lea rdi, [rsp + 16]
    mov rsi, [rbx]
    mov rdx, [rbx + 8]
    call @__fol_rt_out_text
    lea rdi, [rsp + 32]
    mov rsi, [rbx + 24]
    mov rdx, [rbx + 32]
    call @__fol_rt_out_text
    mov rdi, r12
    mov rsi, rsp
    mov edx, 3
    mov ecx, 16
    call @__fol_rt_out_vec
.free:
    mov rdi, rbx
    call @__fol_rt_buf_free
    lea rdi, [rbx + 24]
    call @__fol_rt_buf_free
    add rsp, 72
    pop r12; pop rbx
    ret
}

// Runs a program without input and stores [status, output, errors].
.export fn fol_rt_run_capture(program: ptr, len: u64, args: ptr, out: ptr) -> void {
    push rbx
    sub rsp, 256
    mov rbx, rcx
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    lea rdi, [rsp + 160]
    mov esi, 96
    call @__fol_rt_zero
    mov rdi, rsp
    lea rsi, [rsp + 160]
    xor edx, edx
    xor ecx, ecx
    call @launch_exchange
    lea rdi, [rsp + 160]
    mov rsi, rax
    mov rcx, rbx
    call @store_capture
    add rsp, 256
    pop rbx
    ret
}

// Runs a program with a text as its input and stores [status, output, errors].
.export fn fol_rt_run_input(program: ptr, len: u64, args: ptr, input: ptr, input_len: u64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 280
    mov rbx, r9
    mov r12, rcx
    mov [rsp + 272], r8
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_begin
    mov rdi, r12
    mov rsi, [rsp + 272]
    lea rdx, [rsp + 256]
    call @__fol_rt_text
    mov r12, [rsp + 264]
    lea rdi, [rsp + 160]
    mov esi, 96
    call @__fol_rt_zero
    // An empty input still gives the child a stream of its own.
    mov rdx, [rsp + 256]
    test r12, r12
    lea rax, [rip + @minus_one]
    cmovz rdx, rax
    mov rdi, rsp
    lea rsi, [rsp + 160]
    mov rcx, r12
    call @launch_exchange
    lea rdi, [rsp + 160]
    mov rsi, rax
    mov rcx, rbx
    call @store_capture
    lea rdi, [rsp + 256]
    call @__fol_rt_text_free
    add rsp, 280
    pop r12; pop rbx
    ret
}

// Standard output of a shell command, or an empty text when it cannot run.
.export fn fol_rt_shell_out(command: ptr, len: u64, out: ptr) -> void {
    push rbx
    sub rsp, 256
    mov rbx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rsp
    call @launch_shell
    lea rdi, [rsp + 160]
    mov esi, 96
    call @__fol_rt_zero
    mov rdi, rsp
    lea rsi, [rsp + 160]
    xor edx, edx
    xor ecx, ecx
    call @launch_exchange
    mov rdi, rbx
    mov rsi, [rsp + 160]
    mov rdx, [rsp + 168]
    call @__fol_rt_out_text
    lea rdi, [rsp + 160]
    call @__fol_rt_buf_free
    lea rdi, [rsp + 184]
    call @__fol_rt_buf_free
    add rsp, 256
    pop rbx
    ret
}
