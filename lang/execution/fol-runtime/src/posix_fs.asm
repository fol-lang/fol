.arch x86_64
.abi sysv64

// Files and directories.

.section .rodata, align=8
name_parent:
    .ascii "..\0"
default_temp:
    .ascii "/tmp\0"
name_temp:
    .ascii "TMPDIR\0"
name_home:
    .ascii "HOME\0"

.section .text, align=16

// Tests a path: number 4 follows links and 6 does not. Returns one when the
// type bits of its mode match, or for any existing path when type is zero.
fn path_has_type(p: ptr, len: u64, number: u64, type: u32) -> u8 {
    push rbx
    sub rsp, 144
    mov ebx, ecx
    mov rax, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rax
    mov rcx, rsp
    call @__fol_rt_file_call
    mov rcx, rax
    xor eax, eax
    test rcx, rcx
    js .done
    mov ecx, [rsp + 24]
    and ecx, 0xf000
    test ebx, ebx
    cmovz ecx, ebx
    cmp ecx, ebx
    sete al
.done:
    add rsp, 144
    pop rbx
    ret
}

.export fn fol_rt_file_exists(p: ptr, len: u64) -> u8 {
    sub rsp, 8
    mov edx, 4
    xor ecx, ecx
    call @path_has_type
    add rsp, 8
    ret
}

.export fn fol_rt_is_dir(p: ptr, len: u64) -> u8 {
    sub rsp, 8
    mov edx, 4
    mov ecx, 0x4000
    call @path_has_type
    add rsp, 8
    ret
}

.export fn fol_rt_is_file(p: ptr, len: u64) -> u8 {
    sub rsp, 8
    mov edx, 4
    mov ecx, 0x8000
    call @path_has_type
    add rsp, 8
    ret
}

.export fn fol_rt_file_is_link(p: ptr, len: u64) -> u8 {
    sub rsp, 8
    mov edx, 6
    mov ecx, 0xa000
    call @path_has_type
    add rsp, 8
    ret
}

// Size in bytes, or -1.
.export fn fol_rt_file_size(p: ptr, len: u64) -> i64 {
    sub rsp, 152
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 4
    mov rcx, rsp
    call @__fol_rt_file_call
    mov rcx, rax
    mov rax, -1
    test rcx, rcx
    js .done
    mov rax, [rsp + 48]
.done:
    add rsp, 152
    ret
}

// Modification time in milliseconds, or -1 when unknown or before 1970.
.export fn fol_rt_file_mtime(p: ptr, len: u64) -> i64 {
    sub rsp, 152
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 4
    mov rcx, rsp
    call @__fol_rt_file_call
    mov rcx, rax
    mov rax, -1
    test rcx, rcx
    js .done
    mov r8, [rsp + 88]
    test r8, r8
    js .done
    mov rax, [rsp + 96]
    xor edx, edx
    mov ecx, 1000000
    div rcx
    imul r8, r8, 1000
    add rax, r8
.done:
    add rsp, 152
    ret
}

// Nanoseconds of a (seconds, nanoseconds) pair, clamped to 64 bits.
fn pair_ns(time: ptr) -> i64 {
    imul rax, [rdi], 1000000000
    jo .clamp
    add rax, [rdi + 8]
    jno .done
.clamp:
    mov rax, [rdi]
    sar rax, 63
    mov rcx, 0x7fffffffffffffff
    xor rax, rcx
.done:
    ret
}

// Packs a kernel status record as device, inode, mode, links, owner, group,
// special device, size, block size, blocks and the three times in nanoseconds.
fn stat_words(status: ptr, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    movdqu xmm0, [rbx]
    movdqu [r12], xmm0
    mov eax, [rbx + 24]
    mov [r12 + 16], rax
    mov rax, [rbx + 16]
    mov [r12 + 24], rax
    mov eax, [rbx + 28]
    mov [r12 + 32], rax
    mov eax, [rbx + 32]
    mov [r12 + 40], rax
    // Device, size, block size and block count follow each other.
    movdqu xmm0, [rbx + 40]
    movdqu [r12 + 48], xmm0
    movdqu xmm0, [rbx + 56]
    movdqu [r12 + 64], xmm0
    lea rdi, [rbx + 72]
    call @pair_ns
    mov [r12 + 80], rax
    lea rdi, [rbx + 88]
    call @pair_ns
    mov [r12 + 88], rax
    lea rdi, [rbx + 104]
    call @pair_ns
    mov [r12 + 96], rax
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Stores the status words, or an empty vector for a failed call. The kernel's
// record starts at +104.
fn finish_status(result: i64, frame: ptr, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rsi
    mov r12, rdx
    mov rdx, rdi
    test rdi, rdi
    js .store
    lea rdi, [rbx + 104]
    call @stat_words
    mov edx, 13
.store:
    mov rdi, r12
    mov rsi, rbx
    call @__fol_rt_finish_words
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Status words of a path, following a final link when follow is set.
.export fn fol_rt_file_stat(p: ptr, len: u64, follow: u8, out: ptr) -> void {
    push rbx
    sub rsp, 256
    mov rbx, rcx
    mov eax, 4
    mov ecx, 6
    test dl, dl
    cmovz eax, ecx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, eax
    lea rcx, [rsp + 104]
    call @__fol_rt_file_call
    mov rdi, rax
    mov rsi, rsp
    mov rdx, rbx
    call @finish_status
    add rsp, 256
    pop rbx
    ret
}

.export fn fol_rt_fd_stat(handle: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 264
    mov rbx, rsi
    call @__fol_rt_fd_resolve
    test rax, rax
    js .store
    mov r12, rax
    mov edi, 5
    mov esi, [rax + 8]
    lea rdx, [rsp + 104]
    xor ecx, ecx
    call @__fol_rt_retry
    mov rdi, r12
    mov r12, rax
    call @__fol_rt_fd_put
    mov rax, r12
.store:
    mov rdi, rax
    mov rsi, rsp
    mov rdx, rbx
    call @finish_status
    add rsp, 264
    pop r12; pop rbx
    ret
}

// Block size, fragment size, blocks, free, available, inodes, free inodes and
// available inodes of a file system; empty on failure.
.export fn fol_rt_fs_statvfs(p: ptr, len: u64, out: ptr) -> void {
    push rbx
    sub rsp, 192
    mov rbx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 137
    lea rcx, [rsp + 64]
    mov r9, -4101
    call @__fol_rt_path_call
    mov rdx, rax
    test rax, rax
    js .store
    mov rax, [rsp + 72]
    mov [rsp], rax
    mov rcx, [rsp + 136]
    test rcx, rcx
    cmovz rcx, rax
    mov [rsp + 8], rcx
    movdqu xmm0, [rsp + 80]
    movdqu [rsp + 16], xmm0
    movdqu xmm0, [rsp + 96]
    movdqu [rsp + 32], xmm0
    mov rax, [rsp + 112]
    mov [rsp + 48], rax
    mov [rsp + 56], rax
    mov edx, 8
.store:
    mov rdi, rbx
    mov rsi, rsp
    call @__fol_rt_finish_words
    add rsp, 192
    pop rbx
    ret
}

// Accepts -1 for "unchanged" and any 32-bit id; rdx is one when id is valid.
fn owner_id(id: i64) -> u64 {
    mov rax, rdi
    xor edx, edx
    mov ecx, 0xffffffff
    cmp rdi, -1
    je .valid
    cmp rdi, rcx
    ja .done
.valid:
    and rax, rcx
    mov edx, 1
.done:
    ret
}

.export fn fol_rt_file_chown(p: ptr, len: u64, uid: i64, gid: i64, follow: u8) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rdx
    mov r13, rcx
    mov r14d, r8d
    call @__fol_rt_cpath
    mov rbx, rax
    mov r15, -4101
    test rax, rax
    jz .finish
    mov r15, -4103
    mov rdi, r12
    call @owner_id
    mov r12, rax
    test edx, edx
    jz .free
    mov rdi, r13
    call @owner_id
    test edx, edx
    jz .free
    mov rcx, rax
    mov edi, 92
    mov eax, 94
    test r14b, r14b
    cmovz edi, eax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_retry
    mov r15, rax
.free:
    mov rdi, rbx
    call @__fol_rt_cpath_free
.finish:
    mov rdi, r15
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_file_lock(handle: i64, exclusive: u8, wait: u8) -> i64 {
    push rbx; push r12
    sub rsp, 8
    // flock operation: shared 1 or exclusive 2, non-blocking 4
    mov ebx, 1
    mov eax, 2
    test sil, sil
    cmovnz ebx, eax
    lea eax, [rbx + 4]
    test dl, dl
    cmovz ebx, eax
    mov esi, 3
    mov rdx, -4097
    call @__fol_rt_fd_get
    test rax, rax
    js .finish
    mov r12, rax
    mov edi, 73
    mov esi, [rax + 8]
    mov edx, ebx
    call @__fol_rt_retry
    mov rbx, rax
    mov rdi, r12
    call @__fol_rt_fd_put
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

.export fn fol_rt_inotify_watch(handle: i64, p: ptr, len: u64, mask: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    call @__fol_rt_fd_resolve
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_cpath
    mov r12, rax
    mov r13, -4101
    test rax, rax
    jz .put
    mov r13, -4104
    mov rax, r14
    shr rax, 32
    jnz .free
    mov edi, [rbx + 8]
    mov rsi, r12
    mov rdx, r14
    mov eax, 254
    syscall
    mov r13, rax
.free:
    mov rdi, r12
    call @__fol_rt_cpath_free
.put:
    mov rdi, rbx
    call @__fol_rt_fd_put
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_append_file(p: ptr, len: u64, text: ptr, text_len: u64) -> i64 {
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
    mov edx, 0x441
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

// Reads a whole file into an empty buffer: 0 or a failure code.
fn read_path(p: ptr, len: u64, buf: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 144
    mov r12, rdx
    xor edx, edx
    call @__fol_rt_open_path
    test rax, rax
    js .done
    mov ebx, eax
    // Leave one byte beyond the reported size to detect the end.
    mov edi, ebx
    mov rsi, rsp
    mov eax, 5
    syscall
    test rax, rax
    js .read
    mov rsi, [rsp + 48]
    mov rax, 0x100000000000
    cmp rsi, rax
    ja .read
    test rsi, rsi
    jz .read
    inc rsi
    mov rdi, r12
    call @__fol_rt_buf_reserve
.read:
    mov edi, ebx
    mov rsi, r12
    call @__fol_rt_buf_read
    test rax, rax
    jg .read
    mov r13, rax
    mov edi, ebx
    call @__fol_rt_close
    mov rax, r13
.done:
    add rsp, 144
    pop r13; pop r12; pop rbx
    ret
}

// Stores the file's bytes and returns one, or an empty vector and zero.
.export fn fol_rt_read_bytes(p: ptr, len: u64, out: ptr) -> u8 {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdx
    mov qword ptr [rsp], 0
    mov qword ptr [rsp + 8], 0
    mov qword ptr [rsp + 16], 0
    mov rdx, rsp
    call @read_path
    mov rdi, rax
    call @__fol_rt_finish
    mov r12, rax
    test rax, rax
    jns .take
    mov qword ptr [rsp + 8], 0
.take:
    mov rdi, rsp
    mov rsi, rbx
    call @__fol_rt_buf_take
    lea rax, [r12 + 1]
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Stores the file's text and returns one, or an empty text and zero. Malformed
// UTF-8 is a failure.
.export fn fol_rt_read_file(p: ptr, len: u64, out: ptr) -> u8 {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdx
    mov qword ptr [rsp], 0
    mov qword ptr [rsp + 8], 0
    mov qword ptr [rsp + 16], 0
    mov rdx, rsp
    call @read_path
    test rax, rax
    js .finish
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_rt_utf8_prefix
    mov rcx, rax
    xor eax, eax
    mov rdx, -4107
    cmp rcx, [rsp + 8]
    cmovne rax, rdx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov r12, rax
    test rax, rax
    jns .store
    mov qword ptr [rsp + 8], 0
.store:
    test rbx, rbx
    jz .free
    mov rdi, rbx
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_str_set
.free:
    mov rdi, rsp
    call @__fol_rt_buf_free
    lea rax, [r12 + 1]
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Copies the rest of one descriptor to another. The kernel copies when it
// can; otherwise the bytes pass through a buffer.
fn copy_fds(from: i32, to: i32) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov ebx, edi
    mov r12d, esi
    xor r13d, r13d
.kernel:
    // copy_file_range(from, null, to, null, 1 GiB, 0)
    mov edi, ebx
    xor esi, esi
    mov edx, r12d
    xor r10d, r10d
    mov r8d, 0x40000000
    xor r9d, r9d
    mov eax, 326
    syscall
    test rax, rax
    jle .stopped
    add r13, rax
    jmp .kernel
.stopped:
    // Progress makes the outcome final; otherwise fall back unless the
    // failure is the disk's or the device's.
    test r13, r13
    jnz .final
    test rax, rax
    jz .buffered
    cmp rax, -38
    je .buffered
    cmp rax, -18
    je .buffered
    cmp rax, -22
    je .buffered
    cmp rax, -1
    je .buffered
    cmp rax, -95
    je .buffered
    cmp rax, -9
    je .buffered
    cmp rax, -4
    je .kernel
    jmp .done
.final:
    cmp rax, -4
    je .kernel
    jmp .done
.buffered:
    mov edi, 65536
    mov esi, 1
    call @fol_rt_alloc
    mov r13, rax
.chunk:
    xor edi, edi
    mov esi, ebx
    mov rdx, r13
    mov ecx, 65536
    call @__fol_rt_retry
    mov r14, rax
    test rax, rax
    jle .free
    mov edi, r12d
    mov rsi, r13
    mov rdx, rax
    call @__fol_rt_write_full
    mov r14, rax
    test rax, rax
    jns .chunk
.free:
    mov rdi, r13
    mov esi, 65536
    mov edx, 1
    call @fol_rt_free
    mov rax, r14
.done:
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Copies a regular file with its permissions, creating or truncating the
// destination.
.export fn fol_rt_copy_file(from: ptr, from_len: u64, to: ptr, to_len: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 144
    mov r12, rdx
    mov r13, rcx
    xor edx, edx
    call @__fol_rt_open_path
    mov r15, rax
    test rax, rax
    js .finish
    mov ebx, eax
    mov edi, eax
    mov rsi, rsp
    mov eax, 5
    syscall
    mov r15, rax
    test rax, rax
    js .close_from
    mov r15, -4105
    mov r14d, [rsp + 24]
    mov eax, r14d
    and eax, 0xf000
    cmp eax, 0x8000
    jne .close_from
    mov edi, 2
    mov rsi, r12
    mov rdx, r13
    mov ecx, 0x80241
    mov r8d, r14d
    call @__fol_rt_file_call
    mov r15, rax
    test rax, rax
    js .close_from
    mov r12d, eax
    mov edi, eax
    mov rsi, rsp
    mov eax, 5
    syscall
    mov r15, rax
    test rax, rax
    js .close_to
    mov eax, [rsp + 24]
    and eax, 0xf000
    cmp eax, 0x8000
    jne .copy
    mov edi, 91
    mov esi, r12d
    mov edx, r14d
    call @__fol_rt_retry
    mov r15, rax
    test rax, rax
    js .close_to
.copy:
    mov edi, ebx
    mov esi, r12d
    call @copy_fds
    mov r15, rax
.close_to:
    mov edi, r12d
    call @__fol_rt_close
.close_from:
    mov edi, ebx
    call @__fol_rt_close
.finish:
    mov rdi, r15
    call @__fol_rt_finish
    add rsp, 144
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_remove_file(p: ptr, len: u64) -> i64 {
    sub rsp, 8
    mov rdx, rsi
    mov rsi, rdi
    mov edi, 87
    call @__fol_rt_file_call
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

.export fn fol_rt_rename_file(from: ptr, from_len: u64, to: ptr, to_len: u64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdx
    mov r13, rcx
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4100
    test rbx, rbx
    jz .finish
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_cpath
    mov r12, rax
    mov r13, -4100
    test rax, rax
    jz .free
    mov edi, 82
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_retry
    mov r13, rax
.free:
    mov rdi, r12
    call @__fol_rt_cpath_free
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rax, r13
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

// Length of a path without trailing separators and "." components.
fn trim_path(path: ptr, len: u64) -> u64 {
    mov rax, rsi
.scan:
    test rax, rax
    jz .done
    mov cl, byte ptr [rdi + rax - 1]
    cmp cl, 47
    je .drop
    cmp cl, 46
    jne .done
    cmp rax, 2
    jb .done
    cmp byte ptr [rdi + rax - 2], 47
    jne .done
.drop:
    dec rax
    jmp .scan
.done:
    ret
}

// Creates one directory: 0 also when it already exists.
fn make_one(path: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 152
    mov rbx, rdi
    mov esi, 0x1ff
    mov eax, 83
    syscall
    mov r12, rax
    test rax, rax
    jz .done
    mov rdi, rbx
    mov rsi, rsp
    mov eax, 4
    syscall
    test rax, rax
    js .done
    mov eax, [rsp + 24]
    and eax, 0xf000
    xor ecx, ecx
    cmp eax, 0x4000
    cmove r12, rcx
.done:
    mov rax, r12
    add rsp, 152
    pop r12; pop rbx
    ret
}

// Creates the directory path[0..len] and its missing ancestors. The byte at
// len is replaced while the shortened path is in use.
fn make_tree(path: ptr, len: u64) -> i64 {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    xor eax, eax
    test rsi, rsi
    jz .done
    mov r13b, byte ptr [rbx + r12]
    mov byte ptr [rbx + r12], 0
    call @make_one
    cmp rax, -2
    jne .restore
    // Cut the last component to name the parent.
    mov rdi, rbx
    mov rsi, r12
    call @trim_path
    test rax, rax
    jz .parent
.component:
    cmp byte ptr [rbx + rax - 1], 47
    je .cut
    dec rax
    jnz .component
.cut:
    mov rdi, rbx
    mov rsi, rax
    call @trim_path
    test rax, rax
    jnz .parent
    cmp byte ptr [rbx], 47
    sete al
    movzx eax, al
.parent:
    mov rdi, rbx
    mov rsi, rax
    call @make_tree
    test rax, rax
    js .restore
    mov rdi, rbx
    call @make_one
.restore:
    mov byte ptr [rbx + r12], r13b
.done:
    pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_make_dir(p: ptr, len: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4100
    test rbx, rbx
    jz .finish
    mov rdi, rbx
    mov rsi, rdx
    call @make_tree
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Atomically creates a single directory with mode (mkdir(2)), failing if it exists.
.export fn fol_rt_create_dir_exclusive(p: ptr, len: u64, mode: i64) -> i64 {
    push rbx; push r12; push r13
    mov r13, rdx
    mov rax, -4142
    test r13, r13
    js .finish
    cmp r13, 0xfff
    ja .finish
    call @__fol_rt_cpath
    mov rbx, rax
    mov rax, -4100
    test rbx, rbx
    jz .finish
    mov rdi, rbx
    mov rsi, r13
    mov eax, 83
    syscall
    mov r12, rax
    mov rdi, rbx
    call @__fol_rt_cpath_free
    mov rax, r12
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

// Stores the name of a working directory too deep for the kernel to spell, or
// an empty text. Each parent is searched for the directory below it, and names
// are collected backwards.
// Frame: +0 status of the directory, +144 of its parent or an entry, +288 the
// parent's device, +296 entry block, +304 name buffer.
fn deep_current_dir(out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 344
    mov rbx, rdi
    xor eax, eax
    mov [rsp + 304], rax
    mov [rsp + 312], rax
    mov [rsp + 320], rax
    mov edi, 32768
    mov esi, 8
    call @fol_rt_alloc
    mov [rsp + 296], rax
    mov r15, -1
    // openat(AT_FDCWD, ".", O_PATH | O_DIRECTORY | O_CLOEXEC)
    mov edi, 257
    mov rsi, -100
    lea rdx, [rip + @name_parent + 1]
    mov ecx, 0x290000
    call @__fol_rt_retry
    mov rbp, rax
    test rax, rax
    js .fail
.level:
    mov edi, ebp
    mov rsi, rsp
    mov eax, 5
    syscall
    test rax, rax
    js .fail
    mov edi, 257
    mov esi, ebp
    lea rdx, [rip + @name_parent]
    mov ecx, 0x90000
    call @__fol_rt_retry
    mov r15, rax
    test rax, rax
    js .fail
    mov edi, r15d
    lea rsi, [rsp + 144]
    mov eax, 5
    syscall
    test rax, rax
    js .fail
    mov rax, [rsp + 144]
    mov [rsp + 288], rax
    mov rcx, [rsp + 152]
    xor rax, [rsp]
    xor rcx, [rsp + 8]
    or rax, rcx
    jz .root
.block:
    // getdents64(parent, block, 32768)
    mov edi, r15d
    mov rsi, [rsp + 296]
    mov edx, 32768
    mov eax, 217
    syscall
    test rax, rax
    jle .fail
    mov r13, [rsp + 296]
    lea r14, [r13 + rax]
.entry:
    cmp r13, r14
    jae .block
    lea r12, [r13 + 19]
    cmp word ptr [r12], 46
    je .next
    cmp word ptr [r12], 0x2e2e
    jne .number
    cmp byte ptr [r12 + 2], 0
    je .next
.number:
    // Entry numbers are only comparable within one device.
    mov rax, [rsp + 288]
    cmp rax, [rsp]
    jne .status
    mov rax, [r13]
    cmp rax, [rsp + 8]
    jne .next
.status:
    // newfstatat(parent, name, status, AT_SYMLINK_NOFOLLOW)
    mov edi, r15d
    mov rsi, r12
    lea rdx, [rsp + 144]
    mov r10d, 256
    mov eax, 262
    syscall
    test rax, rax
    jnz .next
    mov rax, [rsp + 144]
    cmp rax, [rsp]
    jne .next
    mov rax, [rsp + 152]
    cmp rax, [rsp + 8]
    je .found
.next:
    movzx eax, word ptr [r13 + 16]
    add r13, rax
    jmp .entry
.found:
    mov rdi, r12
    call @__fol_rt_zlen
    mov r13, rax
    mov rsi, [rsp + 312]
    lea rsi, [rsi + r13 + 1]
    cmp rsi, [rsp + 320]
    jbe .append
    add rsi, rsi
    lea rdi, [rsp + 304]
    call @__fol_rt_buf_reserve
.append:
    mov rdi, [rsp + 304]
    add rdi, [rsp + 312]
    lea rax, [r13 + 1]
    add [rsp + 312], rax
.letter:
    dec r13
    mov al, byte ptr [r12 + r13]
    mov byte ptr [rdi], al
    inc rdi
    test r13, r13
    jnz .letter
    mov byte ptr [rdi], 47
    mov edi, ebp
    call @__fol_rt_close
    mov rbp, r15
    mov r15, -1
    jmp .level
.fail:
    mov qword ptr [rsp + 312], 0
.root:
    // Turn the collected text around.
    mov rdi, [rsp + 304]
    mov rsi, rdi
    add rsi, [rsp + 312]
.swap:
    dec rsi
    cmp rdi, rsi
    jge .store
    mov al, byte ptr [rdi]
    mov cl, byte ptr [rsi]
    mov byte ptr [rdi], cl
    mov byte ptr [rsi], al
    inc rdi
    jmp .swap
.store:
    mov rdi, rbx
    mov rsi, [rsp + 304]
    mov rdx, [rsp + 312]
    call @__fol_rt_out_text
    lea rdi, [rsp + 304]
    call @__fol_rt_buf_free
    mov rdi, [rsp + 296]
    mov esi, 32768
    mov edx, 8
    call @fol_rt_free
    test ebp, ebp
    js .parent
    mov edi, ebp
    call @__fol_rt_close
.parent:
    test r15d, r15d
    js .done
    mov edi, r15d
    call @__fol_rt_close
.done:
    add rsp, 344
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Working directory, or an empty text when it has no name.
.export fn fol_rt_current_dir(out: ptr) -> void {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r13d, 512
.attempt:
    mov rdi, r13
    mov esi, 1
    call @fol_rt_alloc
    mov r12, rax
    mov rdi, rax
    mov rsi, r13
    mov eax, 79
    syscall
    cmp rax, -34
    jne .named
    mov rdi, r12
    mov rsi, r13
    mov edx, 1
    call @fol_rt_free
    add r13, r13
    jmp .attempt
.named:
    cmp rax, -36
    jne .short
    mov rdi, rbx
    call @deep_current_dir
    jmp .release
.short:
    // The count includes the terminator, and an unreachable directory gives a
    // name that is not absolute.
    lea rdx, [rax - 1]
    test rax, rax
    jle .unnamed
    cmp byte ptr [r12], 47
    je .store
    // Those of Windows start with the letter of a drive.
    cmp byte ptr [r12 + 1], 58
    je .store
.unnamed:
    xor edx, edx
.store:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_out_text
.release:
    mov rdi, r12
    mov rsi, r13
    mov edx, 1
    call @fol_rt_free
    pop r13; pop r12; pop rbx
    ret
}

// HOME, or an empty text when it is unset or malformed.
.export fn fol_rt_home_dir(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    lea rdi, [rip + @name_home]
    call @__fol_rt_env_copy
    mov r12, rax
    mov rdi, rax
    mov rsi, rdx
    test rax, rax
    jz .store
    push rdx; push rsi
    call @__fol_rt_utf8_prefix
    pop rsi; pop rdx
    xor ecx, ecx
    cmp rax, rdx
    cmovne rdx, rcx
.store:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_out_text
    mov rdi, r12
    call @__fol_rt_cpath_free
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Copies the temporary directory's path: TMPDIR, or /tmp when unset. rdx is
// its length.
fn temp_path() -> ptr {
    sub rsp, 8
    lea rdi, [rip + @name_temp]
    call @__fol_rt_env_copy
    test rax, rax
    jnz .done
    lea rdi, [rip + @default_temp]
    mov esi, 4
    call @__fol_rt_cpath
.done:
    add rsp, 8
    ret
}

.export fn fol_rt_temp_dir(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    call @temp_path
    mov r12, rax
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_out_text
    mov rdi, r12
    call @__fol_rt_cpath_free
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Creates a new file "<dir>/<prefix><pid>-<attempt>-<clock>" and stores its
// path, or an empty text on failure.
// Frame: +0 prefix view, +24 result, +32 name end, +40 name start.
.export fn fol_rt_temp_file_in(dir: ptr, dir_len: u64, prefix: ptr, prefix_len: u64, out: ptr) -> void {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 56
    mov rbx, r8
    mov r12, rdi
    mov r13, rsi
    mov rdi, rdx
    mov rsi, rcx
    mov rdx, rsp
    call @__fol_rt_text
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_slice_len
    test rax, rax
    jz .default
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_cpath
    jmp .based
.default:
    call @temp_path
.based:
    mov r12, rax
    mov r13, rdx
    xor r14d, r14d
    xor r15d, r15d
    mov qword ptr [rsp + 24], -4100
    test rax, rax
    jz .finish
    // Compose the directory, a separator and the prefix. An absolute prefix
    // stands alone.
    mov rdi, r13
    add rdi, [rsp + 8]
    add rdi, 80
    mov esi, 1
    call @fol_rt_alloc
    mov r14, rax
    mov rbp, rax
    mov rsi, [rsp]
    cmp qword ptr [rsp + 8], 0
    je .directory
    cmp byte ptr [rsi], 47
    je .prefix
.directory:
    mov rdi, rbp
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
    add rbp, r13
    test r13, r13
    jz .prefix
    cmp byte ptr [rbp - 1], 47
    je .prefix
    mov byte ptr [rbp], 47
    inc rbp
.prefix:
    mov rdi, rbp
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_memcpy
    add rbp, [rsp + 8]
    // A NUL byte in the prefix cannot name a file.
    mov rdi, r14
    call @__fol_rt_zlen
    add rax, r14
    cmp rax, rbp
    jb .finish
.attempt:
    mov eax, 39
    syscall
    mov rdi, rbp
    mov rsi, rax
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 45
    lea rdi, [rax + 1]
    mov rsi, r15
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 45
    inc rax
    mov [rsp + 32], rax
    call @fol_rt_mono_ns
    mov rdi, [rsp + 32]
    mov rsi, rax
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    mov [rsp + 32], rax
    // open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0666)
    mov edi, 2
    mov rsi, r14
    mov edx, 0x800c1
    mov ecx, 0x1b6
    call @__fol_rt_retry
    mov [rsp + 24], rax
    cmp rax, -17
    jne .opened
    cmp r15, 64
    jae .finish
    inc r15
    jmp .attempt
.opened:
    mov edi, eax
    call @__fol_rt_close
.finish:
    mov rdi, [rsp + 24]
    call @__fol_rt_finish
    xor edx, edx
    test rax, rax
    js .store
    mov rdx, [rsp + 32]
    sub rdx, r14
.store:
    mov rdi, rbx
    mov rsi, r14
    call @__fol_rt_out_text
    mov rdi, r14
    call @__fol_rt_cpath_free
    mov rdi, r12
    call @__fol_rt_cpath_free
    mov rdi, rsp
    call @__fol_rt_text_free
    add rsp, 56
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Creates a new file in the temporary directory and stores its path.
.export fn fol_rt_temp_file(prefix: ptr, len: u64, out: ptr) -> void {
    sub rsp, 8
    mov r8, rdx
    mov rdx, rdi
    mov rcx, rsi
    lea rdi, [rip + @default_temp]
    xor esi, esi
    call @fol_rt_temp_file_in
    add rsp, 8
    ret
}

// Opens a file for reading (0), replacing (1), appending (2) or updating (3)
// and returns its handle.
.export fn fol_rt_file_open(p: ptr, len: u64, mode: i64) -> i64 {
    push rbx; push r12; push r13
    mov r12, rdi
    mov r13, rsi
    mov rax, -4141
    mov ebx, 0x80000
    test rdx, rdx
    jz .reserve
    mov ebx, 0x80241
    cmp rdx, 1
    je .reserve
    mov ebx, 0x80441
    cmp rdx, 2
    je .reserve
    mov ebx, 0x80042
    cmp rdx, 3
    jne .finish
.reserve:
    mov edi, 1
    call @__fol_rt_fd_reserve
    test rax, rax
    js .finish
    mov rdi, r12
    mov rsi, r13
    mov edx, ebx
    mov rbx, rax
    call @__fol_rt_open_path
    test rax, rax
    js .finish
    mov rdi, rbx
    mov esi, eax
    xor edx, edx
    call @__fol_rt_fd_insert
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r13; pop r12; pop rbx
    ret
}

// Opens a file with explicit POSIX flags (O_CLOEXEC added) and permission mode.
.export fn fol_rt_file_open_flags(p: ptr, len: u64, flags: i64, mode: i64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r12, rdi
    mov r13, rsi
    mov r14, rdx
    mov r15, rcx
    mov rax, -4141
    test r14, r14
    js .finish
    movsxd rcx, r14d
    cmp rcx, r14
    jne .finish
    mov rax, -4142
    test r15, r15
    js .finish
    cmp r15, 0xfff
    ja .finish
    mov edi, 1
    call @__fol_rt_fd_reserve
    test rax, rax
    js .finish
    mov rbx, rax
    mov rdi, r12
    mov rsi, r13
    call @__fol_rt_cpath
    mov r12, rax
    mov rax, -4100
    test r12, r12
    jz .finish
    mov edi, 2
    mov rsi, r12
    mov edx, r14d
    or edx, 0x80000
    mov ecx, r15d
    call @__fol_rt_retry
    mov r13, rax
    mov rdi, r12
    call @__fol_rt_cpath_free
    mov rax, r13
    test rax, rax
    js .finish
    mov rdi, rbx
    mov esi, eax
    xor edx, edx
    call @__fol_rt_fd_insert
    mov rax, rbx
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_file_close(handle: i64) -> i64 {
    sub rsp, 8
    mov esi, 3
    mov rdx, -4097
    call @__fol_rt_fd_remove
    mov rdi, rax
    call @__fol_rt_finish
    add rsp, 8
    ret
}

// Stores the handles of a new pipe's reading and writing ends, or two -1.
.export fn fol_rt_pipe_open(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 24
    mov rbx, rdi
    mov rax, -1
    mov [rsp], rax
    mov [rsp + 8], rax
    mov edi, 2
    call @__fol_rt_fd_reserve
    test rax, rax
    js .finish
    mov r12, rax
    lea rdi, [rsp + 16]
    mov esi, 0x80000
    mov eax, 293
    syscall
    test rax, rax
    js .finish
    mov [rsp], r12
    mov rdi, r12
    mov esi, [rsp + 16]
    mov edx, 1
    call @__fol_rt_fd_insert
    lea rdi, [r12 + 1]
    mov [rsp + 8], rdi
    mov esi, [rsp + 20]
    mov edx, 1
    call @__fol_rt_fd_insert
    xor eax, eax
.finish:
    mov rdi, rax
    call @__fol_rt_finish
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 2
    call @__fol_rt_out_words
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Creates or truncates the file at path and stores the bytes: 0, or -1 with
// the error recorded.
.export fn __fol_rt_store_file(path: ptr, path_len: u64, data: ptr, len: u64) -> i64 {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 40
    mov r12, rdx
    mov r13, rcx
    mov r14, -4100
    lea rdx, [rsp]
    call @__fol_rt_text
    // A path holding a NUL byte names no file.
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    xor eax, eax
.scan:
    cmp rax, rsi
    je .open
    cmp byte ptr [rdi + rax], 0
    je .release
    inc rax
    jmp .scan
.open:
    call @fol_rt_cstr_new
    mov rbx, rax
.open_retry:
    mov eax, 2
    mov rdi, rbx
    mov esi, 0x80241
    mov edx, 0x1b6
    syscall
    cmp rax, -4
    je .open_retry
    mov r14, rax
    mov rdi, rbx
    mov rsi, [rsp + 8]
    call @fol_rt_cstr_free
    test r14, r14
    js .release
    mov rdi, r14
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_write_full
    mov rbx, rax
    mov rdi, r14
    call @__fol_rt_close
    mov r14, rbx
.release:
    lea rdi, [rsp]
    call @__fol_rt_text_free
    mov rdi, r14
    call @__fol_rt_finish
    add rsp, 40
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_write_file(path: ptr, path_len: u64, text: ptr, len: u64) -> i64 {
    push rbx
    push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    mov rsi, rcx
    lea rdx, [rsp]
    call @__fol_rt_text
    mov rdi, rbx
    mov rsi, r12
    mov rdx, [rsp]
    mov rcx, [rsp + 8]
    call @__fol_rt_store_file
    mov rbx, rax
    lea rdi, [rsp]
    call @__fol_rt_text_free
    mov rax, rbx
    add rsp, 40
    pop r12
    pop rbx
    ret
}

.export fn fol_rt_write_bytes(path: ptr, path_len: u64, data: ptr) -> i64 {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rdx
    mov esi, 1
    call @__fol_rt_vec_slice
    mov rcx, rdx
    mov rdx, rax
    mov rdi, rbx
    mov rsi, r12
    call @__fol_rt_store_file
    add rsp, 8
    pop r12
    pop rbx
    ret
}
