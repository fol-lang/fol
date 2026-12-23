.arch x86_64
.abi sysv64

// Directory listings and changes to existing paths.

.section .rodata, align=8
path_self:
    .ascii "/proc/self/fd/\0"

.section .text, align=16

// Appends the names in a directory to a vector of texts: 0 or a failure code.
// With mark set, directories get a trailing separator.
// Frame: +0 status record, +144 entry block.
fn read_names(p: ptr, len: u64, list: ptr, mark: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 160
    mov r14, rdx
    mov r15, rcx
    // O_NONBLOCK | O_DIRECTORY
    mov edx, 0x10800
    call @__fol_rt_open_path
    test rax, rax
    js .done
    mov ebx, eax
    mov edi, 32768
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 144], rax
.block:
    mov edi, ebx
    mov rsi, [rsp + 144]
    mov edx, 32768
    mov eax, 217
    syscall
    test rax, rax
    jle .close
    mov r12, [rsp + 144]
    lea r13, [r12 + rax]
.entry:
    cmp r12, r13
    jae .block
    lea rdi, [r12 + 19]
    call @is_dots
    test rax, rax
    jnz .next
    lea rdi, [r12 + 19]
    call @__fol_rt_zlen
    test r15, r15
    jz .push
    cmp byte ptr [r12 + 18], 4
    je .mark
    cmp byte ptr [r12 + 18], 0
    jne .push
    // The file system left the type out.
    mov [rsp + 152], rax
    mov edi, ebx
    lea rsi, [r12 + 19]
    mov rdx, rsp
    mov r10d, 256
    mov eax, 262
    syscall
    mov rcx, rax
    mov rax, [rsp + 152]
    test rcx, rcx
    js .push
    mov ecx, [rsp + 24]
    and ecx, 0xf000
    cmp ecx, 0x4000
    jne .push
.mark:
    mov byte ptr [r12 + rax + 19], 47
    inc rax
.push:
    mov rdi, r14
    lea rsi, [r12 + 19]
    mov rdx, rax
    call @__fol_rt_list_push
.next:
    movzx eax, word ptr [r12 + 16]
    add r12, rax
    jmp .entry
.close:
    mov edi, ebx
    call @__fol_rt_close
    mov rdi, [rsp + 144]
    mov esi, 32768
    mov edx, 8
    call @fol_rt_free
    xor eax, eax
.done:
    add rsp, 160
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// One for the names "." and "..".
fn is_dots(name: ptr) -> u64 {
    xor eax, eax
    cmp byte ptr [rdi], 46
    jne .done
    cmp byte ptr [rdi + 1], 0
    je .dots
    cmp byte ptr [rdi + 1], 46
    jne .done
    cmp byte ptr [rdi + 2], 0
    jne .done
.dots:
    mov eax, 1
.done:
    ret
}

// Stores the sorted names in a directory; empty on failure.
.export fn fol_rt_dir_entries(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rdx
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov rdx, rsp
    xor ecx, ecx
    call @read_names
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rsp
    call @__fol_rt_list_sort
    mov rdi, rsp
    mov rsi, rbx
    call @__fol_rt_list_take
    add rsp, 32
    pop rbx
    ret
}

// Stores the sorted names in a directory as lines, with a separator after
// each directory; empty on failure.
.export fn fol_rt_dir_list(p: ptr, len: u64, out: ptr) -> void {
    push rbx; push r12; push r13
    sub rsp, 48
    mov rbx, rdx
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov [rsp + 24], rax
    mov [rsp + 32], rax
    mov [rsp + 40], rax
    mov rdx, rsp
    mov ecx, 1
    call @read_names
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rsp
    call @__fol_rt_list_sort
    // The joined size is every name and one byte each.
    mov rcx, [rsp + 8]
    mov rsi, rcx
    mov rax, [rsp]
.measure:
    test rcx, rcx
    jz .measured
    add rsi, [rax + 8]
    add rax, 16
    dec rcx
    jmp .measure
.measured:
    lea rdi, [rsp + 24]
    call @__fol_rt_buf_reserve
    xor r12d, r12d
.name:
    cmp r12, [rsp + 8]
    jae .store
    mov r13, r12
    shl r13, 4
    add r13, [rsp]
    mov rdi, [rsp + 24]
    add rdi, [rsp + 32]
    test r12, r12
    jz .copy
    mov byte ptr [rdi], 10
    inc rdi
    inc qword ptr [rsp + 32]
.copy:
    mov rsi, [r13]
    mov rdx, [r13 + 8]
    add [rsp + 32], rdx
    call @__fol_rt_memcpy
    inc r12
    jmp .name
.store:
    mov rdi, rbx
    mov rsi, [rsp + 24]
    mov rdx, [rsp + 32]
    call @__fol_rt_out_text
    lea rdi, [rsp + 24]
    call @__fol_rt_buf_free
    mov rdi, rsp
    xor esi, esi
    call @__fol_rt_list_take
    add rsp, 48
    pop r13; pop r12; pop rbx
    ret
}

// Removes a name below an open directory, or below the working directory for
// parent -100. A directory goes with everything in it, and links are not
// followed. Names that vanish meanwhile count as removed.
fn remove_tree(parent: i64, name: ptr) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov r12, rdi
    mov r13, rsi
    // openat(parent, name, O_RDONLY | O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC)
    mov edi, 257
    mov rsi, r12
    mov rdx, r13
    mov ecx, 0xb0000
    call @__fol_rt_retry
    mov rbx, rax
    test rax, rax
    jns .opened
    cmp rax, -20
    je .plain
    cmp rax, -40
    jne .done
.plain:
    cmp r12, -100
    je .done
    mov rdi, r12
    mov rsi, r13
    xor edx, edx
    call @unlink_at
    jmp .done
.opened:
    mov edi, 32768
    mov esi, 8
    call @fol_rt_alloc
    mov rbp, rax
.block:
    mov edi, ebx
    mov rsi, rbp
    mov edx, 32768
    mov eax, 217
    syscall
    test rax, rax
    jle .emptied
    mov r14, rbp
    lea r15, [rbp + rax]
.entry:
    cmp r14, r15
    jae .block
    lea rdi, [r14 + 19]
    call @is_dots
    test rax, rax
    jnz .next
    mov edi, ebx
    lea rsi, [r14 + 19]
    mov al, byte ptr [r14 + 18]
    test al, al
    jz .tree
    cmp al, 4
    je .tree
    xor edx, edx
    call @unlink_at
    jmp .checked
.tree:
    call @remove_tree
.checked:
    test rax, rax
    jns .next
    cmp rax, -2
    jne .emptied
.next:
    movzx eax, word ptr [r14 + 16]
    add r14, rax
    jmp .entry
.emptied:
    mov r14, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rdi, rbp
    mov esi, 32768
    mov edx, 8
    call @fol_rt_free
    test r14, r14
    js .failed
    mov rdi, r12
    mov rsi, r13
    mov edx, 512
    call @unlink_at
    xor ecx, ecx
    cmp rax, -2
    cmove rax, rcx
    jmp .done
.failed:
    mov rax, r14
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

fn unlink_at(parent: i64, name: ptr, flags: u64) -> i64 {
    mov eax, 263
    syscall
    ret
}

.export fn fol_rt_remove_dir_all(p: ptr, len: u64) -> i64 {
    push rbx; push r12
    sub rsp, 152
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4100
    test rbx, rbx
    jz .finish
    mov edi, 6
    mov rsi, rbx
    mov rdx, rsp
    call @__fol_rt_retry
    test rax, rax
    js .free
    mov eax, [rsp + 24]
    and eax, 0xf000
    cmp eax, 0xa000
    je .link
    mov rdi, -100
    mov rsi, rbx
    call @remove_tree
    jmp .free
.link:
    mov rdi, rbx
    mov eax, 87
    syscall
.free:
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 152
    pop r12; pop rbx
    ret
}

// Mode bits of a path with its file type, or -1.
.export fn fol_rt_permissions(p: ptr, len: u64) -> i64 {
    sub rsp, 152
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 4
    mov rcx, rsp
    call @__fol_rt_file_call
    test rax, rax
    js .finish
    mov eax, [rsp + 24]
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 152
    ret
}

// Ends a call on one path with a checked argument: chmod 90 or mknod 133.
fn mode_call(number: u64, p: ptr, len: u64, mode: i64, type: u64) -> i64 {
    push r12
    mov r12, rcx
    or rcx, r8
    xor r8d, r8d
    mov r9, -4101
    // A bad path is reported before a bad mode.
    shr r12, 32
    jz .call
    mov rdi, rsi
    mov rsi, rdx
    call @__fol_rt_cpath
    mov rcx, rax
    mov rax, -4101
    test rcx, rcx
    jz .finish
    mov rdi, rcx
    call @__fol_rt_cpath_free
    mov rax, -4142
    jmp .finish
.call:
    call @__fol_rt_path_call
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r12
    ret
}

.export fn fol_rt_file_chmod(p: ptr, len: u64, mode: i64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 90
    xor r8d, r8d
    call @mode_call
    add rsp, 8
    ret
}

.export fn fol_rt_file_mkfifo(p: ptr, len: u64, mode: i64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 133
    mov r8d, 0x1000
    call @mode_call
    add rsp, 8
    ret
}

.export fn fol_rt_set_permissions(p: ptr, len: u64, mode: i64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rax, -4183
    shr rdx, 32
    jnz .finish
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 90
    xor r8d, r8d
    call @__fol_rt_file_call
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_file_truncate(p: ptr, len: u64, size: i64) -> i64 {
    sub rsp, 8
    mov rcx, rdx
    mov rax, -4143
    test rdx, rdx
    js .finish
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 76
    xor r8d, r8d
    mov r9, -4101
    call @__fol_rt_path_call
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_set_current_dir(p: ptr, len: u64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 80
    call @__fol_rt_file_call
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Stores nanoseconds since 1970 as a (seconds, nanoseconds) pair; -1 keeps the
// present time and -2 takes the clock's.
fn split_ns(ns: i64, out: ptr) -> void {
    mov rcx, rdi
    mov qword ptr [rsi], 0
    // UTIME_OMIT and UTIME_NOW
    mov edx, 0x3ffffffe
    cmp rcx, -1
    je .store
    mov edx, 0x3fffffff
    cmp rcx, -2
    je .store
    mov rax, rcx
    cqo
    mov ecx, 1000000000
    idiv rcx
    test rdx, rdx
    jns .seconds
    add rdx, rcx
    dec rax
.seconds:
    mov [rsi], rax
.store:
    mov [rsi + 8], rdx
    ret
}

// Sets access and modification times in nanoseconds.
.export fn fol_rt_file_utimens(p: ptr, len: u64, atime: i64, mtime: i64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov r8, rdi
    mov r9, rsi
    mov r12, rcx
    mov rdi, rdx
    mov rsi, rsp
    call @split_ns
    mov rdi, r12
    lea rsi, [rsp + 16]
    call @split_ns
    mov rdi, r8
    mov rsi, r9
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4101
    test rbx, rbx
    jz .finish
    // utimensat(AT_FDCWD, path, times, 0)
    mov rdi, -100
    mov rsi, rbx
    mov rdx, rsp
    xor r10d, r10d
    mov eax, 280
    syscall
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Ends a call that names two paths.
fn pair_call(number: u64, a: ptr, a_len: u64, b: ptr, b_len: u64, nul_code: i64) -> i64 {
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
    jz .finish
    mov rdi, r12
    mov rsi, r13
    mov rdx, r14
    mov rcx, rbx
    mov r8, r15
    call @second_path
    mov r15, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
.finish:
    mov rdi, r15
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Runs a call on a prepared first path and a second path argument.
fn second_path(number: u64, p: ptr, len: u64, first: ptr, nul_code: i64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdi
    mov r13, rcx
    mov rbx, r8
    mov rdi, rsi
    mov rsi, rdx
    call @__fol_rt_cpath
    test rax, rax
    jz .done
    mov rdi, r12
    mov r12, rax
    mov rsi, r13
    mov rdx, rax
    xor ecx, ecx
    call @__fol_rt_retry
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_cpath_free
.done:
    mov rax, rbx
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_make_symlink(target: ptr, target_len: u64, link: ptr, link_len: u64) -> i64 {
    sub rsp, 8
    mov r8, rcx
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 88
    mov r9, -4100
    call @pair_call
    add rsp, 8
    ret
}

.export fn fol_rt_file_hard_link(target: ptr, target_len: u64, link: ptr, link_len: u64) -> i64 {
    sub rsp, 8
    mov r8, rcx
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 86
    mov r9, -4101
    call @pair_call
    add rsp, 8
    ret
}

// Creates a file that must not exist yet and writes the text to it.
.export fn fol_rt_create_file_new(p: ptr, len: u64, text: ptr, text_len: u64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    mov rsi, rcx
    lea rdx, [rsp + 8]
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, r12
    mov edx, 0xc1
    call @__fol_rt_open_path
    mov r12, rax
    test rax, rax
    js .release
    mov rbx, rax
    mov edi, eax
    mov rsi, [rsp + 8]
    mov rdx, [rsp + 16]
    call @__fol_rt_write_full
    mov r12, rax
    mov edi, ebx
    call @__fol_rt_close
.release:
    lea rdi, [rsp + 8]
    call @__fol_rt_text_free
    mov rdi, r12
    call @__fol_rt_finish
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Reads a link's target into a buffer: its length or a system error.
fn read_target(path: ptr, buf: ptr) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13d, 256
.attempt:
    add r13, r13
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_buf_reserve
    mov rdi, rbx
    mov rsi, [r12]
    mov rdx, r13
    mov eax, 89
    syscall
    cmp rax, r13
    je .attempt
    test rax, rax
    js .done
    mov [r12 + 8], rax
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_read_link(p: ptr, len: u64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdx
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    call @__fol_rt_cpath
    mov r12, rax
    mov rax, -4100
    test r12, r12
    jz .finish
    mov rdi, r12
    mov rsi, rsp
    call @read_target
    mov rdi, r12
    mov r12, rax
    call @__fol_rt_cpath_free
    mov rax, r12
.finish:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_text
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Opens a path for its place only: a descriptor or a failure code. A path
// beyond the kernel's limit is walked in pieces of whole components.
fn open_place(p: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    call @__fol_rt_cpath
    mov r15, -4100
    test rax, rax
    jz .done
    mov rbx, rax
    mov r12, rax
    mov r13, -100
.piece:
    // Cut before the last separator that leaves the piece short enough.
    mov rdi, r12
    call @__fol_rt_zlen
    lea r14, [r12 + rax]
    cmp rax, 4096
    jb .open
    lea r14, [r12 + 4095]
.cut:
    cmp byte ptr [r14], 47
    je .open
    dec r14
    cmp r14, r12
    ja .cut
    mov r15, -36
    jmp .close
.open:
    // openat(directory, piece, O_PATH | O_CLOEXEC)
    movzx r15d, byte ptr [r14]
    mov byte ptr [r14], 0
    mov edi, r13d
    mov rsi, r12
    mov edx, 0x280000
    xor r10d, r10d
    mov eax, 257
    syscall
    test r15d, r15d
    mov r15, rax
    jz .close
    test rax, rax
    js .close
    lea r12, [r14 + 1]
    mov rdi, r13
    mov r13, rax
    mov r15, rax
    dec r12
.separator:
    inc r12
    cmp byte ptr [r12], 47
    je .separator
    cmp byte ptr [r12], 0
    je .previous
    call @close_place
    jmp .piece
.previous:
    call @close_place
    jmp .free
.close:
    mov rdi, r13
    call @close_place
.free:
    mov rdi, rbx
    call @__fol_rt_cpath_free
.done:
    mov rax, r15
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Closes a descriptor unless it stands for the working directory.
fn close_place(fd: i64) -> void {
    test rdi, rdi
    js .done
    sub rsp, 8
    call @__fol_rt_close
    add rsp, 8
.done:
    ret
}

// One when the working directory was removed.
fn is_adrift() -> u64 {
    sub rsp, 152
    mov byte ptr [rsp], 46
    mov byte ptr [rsp + 1], 0
    mov rdi, rsp
    mov rsi, rsp
    mov eax, 4
    syscall
    xor ecx, ecx
    test rax, rax
    setns cl
    xor eax, eax
    cmp qword ptr [rsp + 16], 0
    sete al
    and eax, ecx
    add rsp, 152
    ret
}

// Stores the absolute path without links that the kernel gives an opened file.
// Frame: +0 buffer, +24 link name, +64 status record, +208 whether the path is
// relative.
.export fn fol_rt_realpath(p: ptr, len: u64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 216
    mov rbx, rdx
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    test rsi, rsi
    jz .open
    cmp byte ptr [rdi], 47
    setne al
.open:
    mov [rsp + 208], rax
    call @open_place
    mov r12, rax
    cmp rax, -4100
    je .finish
    cmp qword ptr [rsp + 208], 0
    je .opened
    call @is_adrift
    test rax, rax
    jz .opened
    mov rdi, r12
    call @close_place
    mov rax, -2
    jmp .finish
.opened:
    mov rax, r12
    test rax, rax
    js .finish
    lea rdi, [rsp + 24]
    lea rsi, [rip + @path_self]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, r12
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    // A place that was removed has no path.
    mov edi, r12d
    lea rsi, [rsp + 64]
    mov eax, 5
    syscall
    test rax, rax
    js .close
    mov rax, -2
    cmp qword ptr [rsp + 80], 0
    je .close
    lea rdi, [rsp + 24]
    mov rsi, rsp
    call @read_target
.close:
    mov edi, r12d
    mov r12, rax
    call @__fol_rt_close
    mov rax, r12
.finish:
    mov rdi, rbx
    mov rsi, rsp
    mov rdx, rax
    call @__fol_rt_finish_text
    add rsp, 216
    pop r12; pop rbx
    ret
}
