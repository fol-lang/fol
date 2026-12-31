.arch x86_64
.abi sysv64

// Answers the system calls of Linux for files and directories. __fol_win_files
// of `system` holds the handle of each open file. The handle 1 is not one of
// Windows and stands for the source of random bytes.
//
// Paths may have either kind of slash and are UTF-8. Buffers for them have
// 4096 characters of two bytes.

.section .rodata, align=8
device_null:
    .ascii "/dev/null\0"
device_terminal:
    .ascii "/dev/ptmx\0"
device_random:
    .ascii "/dev/urandom\0"
memory_prefix:
    .ascii "f\0o\0l\0\0\0"
own_files:
    .ascii "/proc/self/fd/\0"
// Windows errors with those of Linux, ended by zero. All others are EIO.
errors:
    .long 1, 38, 2, 2, 3, 2, 4, 24, 5, 13, 6, 9, 8, 12, 14, 12, 15, 2, 17, 18
    .long 19, 30, 21, 5, 32, 16, 33, 11, 38, 5, 50, 95, 80, 17, 87, 22, 109, 32
    .long 112, 28, 122, 36, 123, 2, 145, 39, 158, 22, 161, 2, 183, 17, 206, 36
    .long 232, 11, 267, 20, 1113, 22, 1314, 1, 1450, 12, 1920, 13, 4390, 22
    .long 10004, 4, 10013, 13, 10014, 14, 10022, 22, 10024, 24, 10035, 11
    .long 10036, 115, 10037, 114, 10038, 88, 10040, 90, 10042, 92, 10043, 93
    .long 10047, 97, 10048, 98, 10049, 99, 10050, 100, 10051, 101, 10052, 102
    .long 10053, 103, 10054, 104, 10055, 105, 10056, 106, 10057, 107
    .long 10058, 108, 10060, 110, 10061, 111, 10065, 113, 0, 0

.section .text, align=16

// Answers the call number eax with its arguments in rdi, rsi, rdx and r10, or
// returns ENOSYS.
.export fn[naked] __fol_win_file_call() -> i64 {
    mov rcx, r10
    test eax, eax
    jz .to_read_file
    cmp eax, 2
    je .open
    cmp eax, 3
    je .to_close_file
    cmp eax, 4
    je .status
    cmp eax, 5
    je .to_status_of
    cmp eax, 6
    je .link_status
    cmp eax, 8
    je .to_seek
    cmp eax, 17
    je .to_read_at
    cmp eax, 18
    je .to_write_at
    cmp eax, 16
    je .to_terminal_call
    cmp eax, 21
    je .to_exists
    cmp eax, 33
    je .to_replace
    cmp eax, 72
    je .to_control
    cmp eax, 73
    je .to_lock_file
    cmp eax, 74
    je .to_flush
    cmp eax, 75
    je .to_flush
    cmp eax, 76
    je .to_truncate_path
    cmp eax, 77
    je .to_truncate
    cmp eax, 79
    je .to_working_directory
    cmp eax, 80
    je .to_change_directory
    cmp eax, 82
    je .to_rename
    cmp eax, 83
    je .to_make_directory
    cmp eax, 84
    je .remove_directory
    cmp eax, 86
    je .to_hard_link
    cmp eax, 87
    je .remove
    cmp eax, 88
    je .to_soft_link
    cmp eax, 89
    je .to_read_link
    cmp eax, 90
    je .to_change_mode
    cmp eax, 91
    je .nothing
    cmp eax, 137
    je .to_space
    cmp eax, 217
    je .to_list
    cmp eax, 257
    je .to_open_at
    cmp eax, 262
    je .to_status_at
    cmp eax, 263
    je .to_remove_at
    cmp eax, 280
    je .to_set_times
    cmp eax, 319
    je .to_memory_file
    cmp eax, 293
    je .to_make_pipe
    jmp @__fol_win_other_call
.to_read_at:
    mov r8, [rip + @__imp_ReadFile]
    jmp @move_at
.to_write_at:
    mov r8, [rip + @__imp_WriteFile]
    jmp @move_at
.to_memory_file:
    jmp @memory_file
.nothing:
    xor eax, eax
    ret
.open:
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -100
    jmp @open_at
.link_status:
    mov ecx, 256
    jmp .status_path
.status:
    xor ecx, ecx
.status_path:
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -100
    jmp @status_at
.remove_directory:
    mov edx, 512
    jmp .remove_path
.remove:
    xor edx, edx
.remove_path:
    mov rsi, rdi
    mov rdi, -100
    jmp @remove_at
.to_read_file:
    jmp @read_file
.to_close_file:
    jmp @close_file
.to_status_of:
    jmp @status_of
.to_seek:
    jmp @seek
.to_terminal_call:
    jmp @__fol_win_terminal_call
.to_exists:
    jmp @exists
.to_replace:
    jmp @replace
.to_control:
    jmp @control
.to_lock_file:
    jmp @lock_file
.to_flush:
    jmp @flush
.to_truncate_path:
    jmp @truncate_path
.to_truncate:
    jmp @truncate
.to_working_directory:
    jmp @working_directory
.to_change_directory:
    jmp @change_directory
.to_rename:
    jmp @rename
.to_make_directory:
    jmp @make_directory
.to_hard_link:
    jmp @hard_link
.to_soft_link:
    jmp @soft_link
.to_read_link:
    jmp @read_link
.to_change_mode:
    jmp @change_mode
.to_space:
    jmp @space
.to_list:
    jmp @list
.to_open_at:
    jmp @open_at
.to_status_at:
    jmp @status_at
.to_remove_at:
    jmp @remove_at
.to_set_times:
    jmp @set_times
.to_make_pipe:
    jmp @make_pipe
}

// The last error of Windows as a negative one of Linux.
.export fn __fol_win_last_error() -> i64 {
    sub rsp, 40
    call [rip + @__imp_GetLastError]
    lea rdx, [rip + @errors]
.next:
    mov ecx, [rdx]
    add rdx, 8
    test ecx, ecx
    jz .unknown
    cmp ecx, eax
    jne .next
    movsxd rax, dword ptr [rdx - 4]
    neg rax
    jmp .done
.unknown:
    mov rax, -5
.done:
    add rsp, 40
    ret
}

// Zero from the answer of a Windows function in eax, or the error if that is
// zero.
fn[naked] verdict() -> i64 {
    test eax, eax
    jz .to_last_error
    xor eax, eax
    ret
.to_last_error:
    jmp @__fol_win_last_error
}

// The handle of a file, or zero.
.export fn[naked] __fol_win_handle(file: i64) -> u64 {
    xor eax, eax
    cmp edi, 1023
    ja .done
    mov edi, edi
    lea rcx, [rip + @__fol_win_files]
    mov rax, [rcx + rdi*8]
.done:
    ret
}

// Gives a handle the first free number, or closes it.
.export fn __fol_win_keep(handle: u64, least: u64) -> i64 {
    sub rsp, 40
    lea rcx, [rip + @__fol_win_files]
    mov rdx, rsi
    mov eax, 3
    cmp rdx, rax
    cmovb rdx, rax
.next:
    cmp rdx, 1024
    jae .full
    xor eax, eax
    lock cmpxchg [rcx + rdx*8], rdi
    je .kept
    inc rdx
    jmp .next
.kept:
    lea rcx, [rip + @__fol_win_never_blocks]
    mov byte ptr [rcx + rdx], 0
    mov rax, rdx
    jmp .done
.full:
    mov rcx, rdi
    call @__fol_win_close
    mov rax, -24
.done:
    add rsp, 40
    ret
}

// A path as UTF-16: zero, or an error.
.export fn __fol_win_wide(path: ptr, buffer: ptr) -> i64 {
    sub rsp, 56
    mov ecx, 65001
    mov edx, 8
    mov r8, rdi
    mov r9d, -1
    mov [rsp + 32], rsi
    mov qword ptr [rsp + 40], 4096
    call [rip + @__imp_MultiByteToWideChar]
    call @verdict
    add rsp, 56
    ret
}

// The same for a path below an open directory, or below the working directory
// for -100.
fn wide_at(directory: i64, path: ptr, buffer: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 56
    mov rbx, rsi
    mov r12, rdx
    cmp edi, -100
    je .plain
    cmp byte ptr [rsi], 47
    je .plain
    cmp byte ptr [rsi], 0
    je .plain
    cmp byte ptr [rsi + 1], 58
    je .plain
    call @__fol_win_handle
    mov rcx, rax
    mov rdx, r12
    mov r8d, 4096
    xor r9d, r9d
    call [rip + @__imp_GetFinalPathNameByHandleW]
    test eax, eax
    jz .failed
    mov edx, 4095
    sub edx, eax
    jbe .long
    lea r12, [r12 + rax*2]
    mov word ptr [r12], 92
    add r12, 2
    mov [rsp + 32], r12
    mov [rsp + 40], rdx
    mov ecx, 65001
    mov edx, 8
    mov r8, rbx
    mov r9d, -1
    call [rip + @__imp_MultiByteToWideChar]
    test eax, eax
    jz .failed
    // Such a path has backslashes only.
.slash:
    cmp word ptr [r12], 47
    jne .next
    mov word ptr [r12], 92
.next:
    add r12, 2
    cmp word ptr [r12 - 2], 0
    jne .slash
    xor eax, eax
    jmp .done
.long:
    mov rax, -36
    jmp .done
.failed:
    call @__fol_win_last_error
    jmp .done
.plain:
    mov rdi, rbx
    mov rsi, r12
    call @__fol_win_wide
.done:
    add rsp, 56
    pop r12; pop rbx
    ret
}

// Zero when a text starts with a prefix, whose end counts when whole is set.
fn differs(text: ptr, prefix: ptr, whole: u64) -> u64 {
.next:
    movzx eax, byte ptr [rsi]
    or al, dl
    jz .same
    movzx eax, byte ptr [rsi]
    cmp al, byte ptr [rdi]
    jne .other
    test al, al
    jz .same
    inc rdi
    inc rsi
    jmp .next
.other:
    test al, al
    jnz .no
    test edx, edx
    jz .same
.no:
    mov eax, 1
    ret
.same:
    xor eax, eax
    ret
}

// CreateFileW for an existing file: its handle, or an error.
fn open_wide(path: ptr, access: u64, flags: u64) -> i64 {
    sub rsp, 72
    mov rcx, rdi
    mov [rsp + 40], rdx
    mov edx, esi
    mov r8d, 7
    xor r9d, r9d
    mov qword ptr [rsp + 32], 3
    mov qword ptr [rsp + 48], 0
    call [rip + @__imp_CreateFileW]
    cmp rax, -1
    jne .done
    call @__fol_win_last_error
.done:
    add rsp, 72
    ret
}

// openat(directory, path, flags)
fn open_at(directory: i64, path: ptr, flags: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 8272
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov rdi, rsi
    lea rsi, [rip + @device_random]
    mov edx, 1
    call @differs
    test eax, eax
    jz .random
    mov rdi, r12
    lea rsi, [rip + @device_terminal]
    mov edx, 1
    call @differs
    test eax, eax
    mov rax, -38
    jz .done
    mov rdi, r12
    lea rsi, [rip + @device_null]
    mov edx, 1
    call @differs
    test eax, eax
    jnz .named
    mov dword ptr [rsp + 64], 0x0055004e
    mov dword ptr [rsp + 68], 0x4c
    jmp .access
.named:
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [rsp + 64]
    call @wide_at
    test rax, rax
    js .done
.access:
    mov edx, 0x80000000
    mov eax, r13d
    and eax, 3
    jz .shape
    mov edx, 0xc0000000
    mov ecx, 0x40000000
    cmp eax, 1
    cmove edx, ecx
    test r13d, 0x400
    jz .shape
    // Everything but writing in the middle, for O_APPEND.
    mov ecx, 0x120114
    mov r8d, 0x12019f
    and r8d, -3
    cmp eax, 1
    mov edx, r8d
    cmove edx, ecx
.shape:
    // OPEN_EXISTING, or what O_CREAT, O_EXCL and O_TRUNC ask for.
    mov eax, 3
    test r13d, 0x40
    jnz .create
    test r13d, 0x200
    jz .open
    mov eax, 5
    jmp .open
.create:
    mov eax, 1
    test r13d, 0x80
    jnz .open
    mov eax, 2
    test r13d, 0x200
    jnz .open
    mov eax, 4
.open:
    mov [rsp + 32], rax
    // Directories open too, and O_NOFOLLOW opens a link itself.
    mov eax, 0x02000080
    mov ecx, 0x02200080
    test r13d, 0x20000
    cmovnz eax, ecx
    mov [rsp + 40], rax
    mov qword ptr [rsp + 48], 0
    lea rcx, [rsp + 64]
    mov r8d, 7
    xor r9d, r9d
    call [rip + @__imp_CreateFileW]
    mov rbx, rax
    cmp rax, -1
    je .failed
    test r13d, 0x30000
    jz .keep
    mov rcx, rbx
    lea rdx, [rsp + 64]
    call [rip + @__imp_GetFileInformationByHandle]
    test eax, eax
    jz .keep
    mov eax, [rsp + 64]
    mov r12, -40
    test eax, 0x400
    jz .no_link
    test r13d, 0x20000
    jnz .refuse
.no_link:
    mov r12, -20
    test r13d, 0x10000
    jz .keep
    test eax, 16
    jz .refuse
.keep:
    mov rdi, rbx
    xor esi, esi
    call @__fol_win_keep
    jmp .done
.refuse:
    mov rcx, rbx
    call [rip + @__imp_CloseHandle]
    mov rax, r12
    jmp .done
.random:
    mov edi, 1
    xor esi, esi
    call @__fol_win_keep
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 8272
    pop r13; pop r12; pop rbx
    ret
}

fn close_file(file: i64) -> i64 {
    sub rsp, 40
    mov rax, -9
    cmp edi, 1023
    ja .done
    mov edi, edi
    lea rdx, [rip + @__fol_win_files]
    xor ecx, ecx
    xchg [rdx + rdi*8], rcx
    test rcx, rcx
    jz .done
    xor eax, eax
    cmp rcx, 1
    je .done
    call @__fol_win_close
    xor eax, eax
.done:
    add rsp, 40
    ret
}

// read(file, bytes, count)
fn read_file(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx
    sub rsp, 48
    mov rbx, rdx
    call @__fol_win_handle
    mov rcx, rax
    test rax, rax
    jz .bad
    test al, 2
    jnz .socket
    mov r8d, 0x40000000
    cmp rbx, r8
    cmovb r8, rbx
    cmp rcx, 1
    je .random
    mov rdx, rsi
    lea r9, [rsp + 40]
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0
    call [rip + @__imp_ReadFile]
    test eax, eax
    jz .failed
    mov eax, [rsp + 40]
    jmp .done
.random:
    mov rbx, r8
    mov rcx, rsi
    mov edx, ebx
    call [rip + @__imp_SystemFunction036]
    mov rax, rbx
    jmp .done
.socket:
    mov rdx, rbx
    xor ecx, ecx
    xor r8d, r8d
    xor r9d, r9d
    call @__fol_win_receive
    jmp .done
.failed:
    // The end of a file, and that of a pipe that nobody writes to.
    call @__fol_win_last_error
    xor ecx, ecx
    cmp rax, -32
    cmove rax, rcx
    jmp .done
.bad:
    mov rax, -9
.done:
    add rsp, 48
    pop rbx
    ret
}

// Stores a time of Windows as seconds and nanoseconds since 1970.
fn store_time(time: u64, out: ptr) -> void {
    mov rcx, 116444736000000000
    mov rax, rdi
    sub rax, rcx
    cqo
    mov ecx, 10000000
    idiv rcx
    test rdx, rdx
    jns .whole
    add rdx, rcx
    dec rax
.whole:
    imul rdx, rdx, 100
    mov [rsi], rax
    mov [rsi + 8], rdx
    ret
}

// Fills the record of a status: +0 volume, +8 number, +16 links, +24 mode,
// +48 size, +56 block size, +64 blocks, and times at +72, +88 and +104.
fn describe(handle: u64, out: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 104
    mov rbx, rsi
    mov r12, rdi
    xor eax, eax
    mov ecx, 18
.clear:
    mov [rbx + rcx*8 - 8], rax
    dec ecx
    jnz .clear
    mov qword ptr [rbx + 16], 1
    mov qword ptr [rbx + 56], 4096
    mov ecx, 0x21b6
    cmp r12, 1
    je .special
    mov rcx, r12
    call [rip + @__imp_GetFileType]
    mov ecx, 0x2190
    cmp eax, 2
    je .special
    mov ecx, 0x1180
    cmp eax, 3
    je .special
    mov rcx, r12
    lea rdx, [rsp + 40]
    call [rip + @__imp_GetFileInformationByHandle]
    test eax, eax
    jz .failed
    mov eax, [rsp + 68]
    mov [rbx], rax
    mov eax, [rsp + 80]
    mov [rbx + 16], rax
    mov eax, [rsp + 84]
    shl rax, 32
    mov ecx, [rsp + 88]
    or rax, rcx
    mov [rbx + 8], rax
    mov eax, [rsp + 72]
    shl rax, 32
    mov ecx, [rsp + 76]
    or rax, rcx
    mov [rbx + 48], rax
    add rax, 511
    shr rax, 9
    mov [rbx + 64], rax
    mov rdi, [rsp + 52]
    lea rsi, [rbx + 72]
    call @store_time
    mov rdi, [rsp + 60]
    lea rsi, [rbx + 88]
    call @store_time
    mov rdi, [rsp + 60]
    lea rsi, [rbx + 104]
    call @store_time
    mov eax, [rsp + 40]
    mov ecx, 0xa1ff
    test eax, 0x400
    jnz .special
    mov ecx, 0x41ed
    test eax, 16
    jnz .special
    mov ecx, 0x81a4
    mov edx, 0x8124
    test eax, 1
    cmovnz ecx, edx
.special:
    mov [rbx + 24], ecx
    xor eax, eax
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 104
    pop r12; pop rbx
    ret
}

// fstat(file, out)
fn status_of(file: i64, out: ptr) -> i64 {
    sub rsp, 8
    call @__fol_win_handle
    mov rdi, rax
    mov rax, -9
    test rdi, rdi
    jz .done
    call @describe
.done:
    add rsp, 8
    ret
}

// newfstatat(directory, path, out, flags), where 256 looks at a link itself.
fn status_at(directory: i64, path: ptr, out: ptr, flags: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8200
    mov rbx, rdx
    mov r12, rcx
    mov rdx, rsp
    call @wide_at
    test rax, rax
    js .done
    mov rdi, rsp
    mov esi, 128
    mov edx, 0x02000000
    mov ecx, 0x02200000
    test r12d, 256
    cmovnz edx, ecx
    call @open_wide
    test rax, rax
    js .done
    mov r12, rax
    mov rdi, rax
    mov rsi, rbx
    call @describe
    mov rbx, rax
    sub rsp, 32
    mov rcx, r12
    call [rip + @__imp_CloseHandle]
    add rsp, 32
    mov rax, rbx
.done:
    add rsp, 8200
    pop r12; pop rbx
    ret
}

// unlinkat(directory, path, flags), where 512 removes a directory.
fn remove_at(directory: i64, path: ptr, flags: u64) -> i64 {
    push rbx
    sub rsp, 8240
    mov rbx, rdx
    lea rdx, [rsp + 40]
    call @wide_at
    test rax, rax
    js .done
    lea rcx, [rsp + 40]
    test ebx, 512
    jnz .directory
    call [rip + @__imp_DeleteFileW]
    test eax, eax
    jnz .removed
    call @__fol_win_last_error
    cmp rax, -13
    jne .done
    // A file without the right to write, a directory, or a link to one.
    lea rcx, [rsp + 40]
    call [rip + @__imp_GetFileAttributesW]
    cmp eax, -1
    je .denied
    mov ecx, eax
    and ecx, 0x410
    cmp ecx, 0x410
    je .link
    mov rbx, -21
    test eax, 16
    jnz .result
    test eax, 1
    jz .denied
    lea rcx, [rsp + 40]
    mov edx, 128
    call [rip + @__imp_SetFileAttributesW]
    lea rcx, [rsp + 40]
    call [rip + @__imp_DeleteFileW]
    call @verdict
    jmp .done
.link:
    lea rcx, [rsp + 40]
.directory:
    call [rip + @__imp_RemoveDirectoryW]
    call @verdict
    jmp .done
.removed:
    xor eax, eax
    jmp .done
.denied:
    mov rbx, -13
.result:
    mov rax, rbx
.done:
    add rsp, 8240
    pop rbx
    ret
}

// lseek(file, distance, origin)
fn seek(file: i64, distance: i64, origin: u64) -> i64 {
    sub rsp, 56
    call @__fol_win_handle
    mov rcx, rax
    mov r9, rdx
    mov rdx, rsi
    lea r8, [rsp + 40]
    call [rip + @__imp_SetFilePointerEx]
    call @verdict
    test rax, rax
    js .done
    mov rax, [rsp + 40]
.done:
    add rsp, 56
    ret
}

fn exists(path: ptr, mode: u64) -> i64 {
    sub rsp, 8232
    lea rsi, [rsp + 32]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rcx, [rsp + 32]
    call [rip + @__imp_GetFileAttributesW]
    inc eax
    call @verdict
.done:
    add rsp, 8232
    ret
}

// fcntl(file, action, value): copies of a file, whether it blocks, and nothing
// for its other flags, as
// other programs are given files by name.
fn control(file: i64, action: u64, value: u64) -> i64 {
    push rbx; push r12
    sub rsp, 72
    mov ebx, edi
    mov [rsp + 64], rbx
    mov rbx, rdx
    mov r12, rsi
    call @__fol_win_handle
    test rax, rax
    jz .bad
    test r12d, r12d
    jz .copy
    cmp r12d, 1030
    je .copy
    cmp r12d, 4
    je .block
    lea rdx, [rip + @__fol_win_never_blocks]
    mov rcx, [rsp + 64]
    movzx ecx, byte ptr [rdx + rcx]
    shl ecx, 11
    or ecx, 2
    xor eax, eax
    cmp r12d, 3
    cmove eax, ecx
    jmp .done
.block:
    // O_NONBLOCK is 2048, and PIPE_NOWAIT is 1.
    shr ebx, 11
    and ebx, 1
    test al, 2
    jnz .socket
    lea rdx, [rip + @__fol_win_never_blocks]
    mov rcx, [rsp + 64]
    mov byte ptr [rdx + rcx], bl
    mov [rsp + 56], rbx
    mov rcx, rax
    lea rdx, [rsp + 56]
    xor r8d, r8d
    xor r9d, r9d
    call [rip + @__imp_SetNamedPipeHandleState]
    xor eax, eax
    jmp .done
.socket:
    mov rsi, rbx
    call @__fol_win_block
    jmp .done
.copy:
    mov [rsp + 56], rax
    cmp rax, 1
    je .keep
    test al, 2
    jnz .copy_socket
    mov r12, rax
    call [rip + @__imp_GetCurrentProcess]
    mov rcx, rax
    mov rdx, r12
    mov r8, rax
    lea r9, [rsp + 56]
    mov qword ptr [rsp + 32], 0
    mov qword ptr [rsp + 40], 0
    mov qword ptr [rsp + 48], 2
    call [rip + @__imp_DuplicateHandle]
    test eax, eax
    jz .failed
    jmp .keep
.copy_socket:
    xor rax, 2
    mov rdi, rax
    call @__fol_win_copy_socket
    mov [rsp + 56], rax
    cmp rax, -1
    je .failed
.keep:
    mov rdi, [rsp + 56]
    mov rsi, rbx
    call @__fol_win_keep
    test rax, rax
    js .done
    lea rdx, [rip + @__fol_win_never_blocks]
    mov rcx, [rsp + 64]
    mov cl, byte ptr [rdx + rcx]
    mov byte ptr [rdx + rax], cl
    jmp .done
.failed:
    call @__fol_win_last_error
    jmp .done
.bad:
    mov rax, -9
.done:
    add rsp, 72
    pop r12; pop rbx
    ret
}

// dup2(file, number): the number stands for a copy of the file afterwards.
fn replace(file: i64, number: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov ebx, esi
    mov r12d, edi
    call @__fol_win_handle
    mov rcx, rax
    mov rax, -9
    test rcx, rcx
    jz .done
    cmp ebx, 1023
    ja .done
    cmp ebx, r12d
    je .replaced
    mov edi, r12d
    xor esi, esi
    xor edx, edx
    call @control
    test rax, rax
    js .done
    // The copy moves from its own number to the wanted one.
    lea rdx, [rip + @__fol_win_never_blocks]
    mov cl, byte ptr [rdx + rax]
    mov byte ptr [rdx + rbx], cl
    lea rdx, [rip + @__fol_win_files]
    xor ecx, ecx
    xchg [rdx + rax*8], rcx
    xchg [rdx + rbx*8], rcx
    test rcx, rcx
    jz .replaced
    cmp rcx, 1
    je .replaced
    call @__fol_win_close
.replaced:
    mov eax, ebx
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// flock(file, action): 1 shared, 2 exclusive, 4 without waiting, 8 free. The
// lock lies far behind the end, for Windows keeps others from what is locked.
fn lock_file(file: i64, action: u64) -> i64 {
    sub rsp, 88
    call @__fol_win_handle
    mov rcx, rax
    xor eax, eax
    mov [rsp + 48], rax
    mov [rsp + 56], rax
    mov dword ptr [rsp + 68], 0x40000000
    mov dword ptr [rsp + 64], 0
    mov [rsp + 72], rax
    test esi, 8
    jnz .free
    mov edx, esi
    and edx, 2
    shr esi, 2
    and esi, 1
    or edx, esi
    xor r8d, r8d
    mov r9d, 1
    mov qword ptr [rsp + 32], 0
    lea rax, [rsp + 48]
    mov [rsp + 40], rax
    call [rip + @__imp_LockFileEx]
    jmp .result
.free:
    xor edx, edx
    mov r8d, 1
    xor r9d, r9d
    lea rax, [rsp + 48]
    mov [rsp + 32], rax
    call [rip + @__imp_UnlockFileEx]
.result:
    call @verdict
    add rsp, 88
    ret
}

fn flush(file: i64) -> i64 {
    sub rsp, 40
    call @__fol_win_handle
    mov rcx, rax
    call [rip + @__imp_FlushFileBuffers]
    call @verdict
    add rsp, 40
    ret
}

fn truncate(file: i64, size: i64) -> i64 {
    sub rsp, 8
    call @__fol_win_handle
    mov rdi, rax
    call @resize
    add rsp, 8
    ret
}

fn resize(handle: u64, size: i64) -> i64 {
    sub rsp, 56
    mov [rsp + 40], rsi
    mov rcx, rdi
    mov edx, 6
    lea r8, [rsp + 40]
    mov r9d, 8
    call [rip + @__imp_SetFileInformationByHandle]
    call @verdict
    add rsp, 56
    ret
}

fn truncate_path(path: ptr, size: i64) -> i64 {
    push rbx
    sub rsp, 8240
    mov rbx, rsi
    lea rsi, [rsp + 40]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rdi, [rsp + 40]
    mov esi, 0x40000000
    mov edx, 128
    call @open_wide
    test rax, rax
    js .done
    mov rdi, rax
    mov rsi, rbx
    mov rbx, rax
    call @resize
    mov rcx, rbx
    mov rbx, rax
    call [rip + @__imp_CloseHandle]
    mov rax, rbx
.done:
    add rsp, 8240
    pop rbx
    ret
}

// Stores a path as UTF-8 with slashes: its length with the final zero, or ERANGE.
.export fn __fol_win_store_path(wide: ptr, out: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 72
    mov rbx, rsi
    // The prefix of paths without a limit.
    cmp dword ptr [rdi], 0x005c005c
    jne .plain
    cmp dword ptr [rdi + 4], 0x005c003f
    jne .plain
    add rdi, 8
.plain:
    mov ecx, 65001
    mov [rsp + 40], rdx
    xor edx, edx
    mov r8, rdi
    mov r9d, -1
    mov [rsp + 32], rsi
    mov qword ptr [rsp + 48], 0
    mov qword ptr [rsp + 56], 0
    call [rip + @__imp_WideCharToMultiByte]
    movsxd r12, eax
    test r12, r12
    jz .small
    mov rcx, rbx
.slash:
    movzx eax, byte ptr [rcx]
    test al, al
    jz .stored
    cmp al, 92
    jne .next
    mov byte ptr [rcx], 47
.next:
    inc rcx
    jmp .slash
.stored:
    mov rax, r12
    jmp .done
.small:
    mov rax, -34
.done:
    add rsp, 72
    pop r12; pop rbx
    ret
}

fn working_directory(out: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8232
    mov rbx, rdi
    mov r12, rsi
    mov ecx, 4096
    lea rdx, [rsp + 32]
    call [rip + @__imp_GetCurrentDirectoryW]
    lea rdi, [rsp + 32]
    mov rsi, rbx
    mov rdx, r12
    call @__fol_win_store_path
    add rsp, 8232
    pop r12; pop rbx
    ret
}

fn change_directory(path: ptr) -> i64 {
    sub rsp, 8232
    lea rsi, [rsp + 32]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rcx, [rsp + 32]
    call [rip + @__imp_SetCurrentDirectoryW]
    call @verdict
.done:
    add rsp, 8232
    ret
}

fn make_directory(path: ptr) -> i64 {
    sub rsp, 8232
    lea rsi, [rsp + 32]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rcx, [rsp + 32]
    xor edx, edx
    call [rip + @__imp_CreateDirectoryW]
    call @verdict
.done:
    add rsp, 8232
    ret
}

// Two paths as UTF-16, into buffers of 8192 bytes behind each other.
fn wide_pair(first: ptr, second: ptr, buffers: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rsi
    mov r12, rdx
    mov rsi, rdx
    call @__fol_win_wide
    test rax, rax
    js .done
    mov rdi, rbx
    lea rsi, [r12 + 8192]
    call @__fol_win_wide
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// rename(from, to), over a file that is there already.
fn rename(from: ptr, to: ptr) -> i64 {
    sub rsp, 16424
    lea rdx, [rsp + 32]
    call @wide_pair
    test rax, rax
    js .done
    lea rcx, [rsp + 32]
    lea rdx, [rsp + 8224]
    mov r8d, 1
    call [rip + @__imp_MoveFileExW]
    call @verdict
.done:
    add rsp, 16424
    ret
}

// link(from, to)
fn hard_link(from: ptr, to: ptr) -> i64 {
    sub rsp, 16424
    lea rdx, [rsp + 32]
    call @wide_pair
    test rax, rax
    js .done
    lea rcx, [rsp + 8224]
    lea rdx, [rsp + 32]
    xor r8d, r8d
    call [rip + @__imp_CreateHardLinkW]
    call @verdict
.done:
    add rsp, 16424
    ret
}

// symlink(target, path). Windows tells links to directories from others.
fn soft_link(target: ptr, path: ptr) -> i64 {
    sub rsp, 16424
    lea rdx, [rsp + 32]
    call @wide_pair
    test rax, rax
    js .done
    lea rcx, [rsp + 32]
    call [rip + @__imp_GetFileAttributesW]
    mov r8d, 2
    cmp eax, -1
    je .make
    test eax, 16
    jz .make
    mov r8d, 3
.make:
    lea rcx, [rsp + 8224]
    lea rdx, [rsp + 32]
    call [rip + @__imp_CreateSymbolicLinkW]
    movzx eax, al
    call @verdict
.done:
    add rsp, 16424
    ret
}

// readlink(path, out, size): the length, without a final zero. Links below
// /proc/self/fd name the open files.
fn read_link(path: ptr, out: ptr, size: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 16480
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    lea rsi, [rip + @own_files]
    xor edx, edx
    call @differs
    test eax, eax
    jnz .link
    xor edi, edi
    add rbx, 14
.digit:
    movzx eax, byte ptr [rbx]
    sub eax, 48
    cmp eax, 9
    ja .number
    lea edi, [rdi + rdi*4]
    lea edi, [rax + rdi*2]
    inc rbx
    jmp .digit
.number:
    call @__fol_win_handle
    mov rcx, rax
    lea rdx, [rsp + 64]
    mov r8d, 4096
    xor r9d, r9d
    call [rip + @__imp_GetFinalPathNameByHandleW]
    test eax, eax
    jz .failed
    lea rdi, [rsp + 64]
    jmp .store
.link:
    mov rdi, rbx
    lea rsi, [rsp + 64]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rdi, [rsp + 64]
    xor esi, esi
    mov edx, 0x02200000
    call @open_wide
    test rax, rax
    js .done
    mov rbx, rax
    // FSCTL_GET_REPARSE_POINT
    mov rcx, rax
    mov edx, 0x900a8
    xor r8d, r8d
    xor r9d, r9d
    lea rax, [rsp + 64]
    mov [rsp + 32], rax
    mov qword ptr [rsp + 40], 16384
    lea rax, [rsp + 16464]
    mov [rsp + 48], rax
    mov qword ptr [rsp + 56], 0
    call [rip + @__imp_DeviceIoControl]
    xchg rbx, rax
    mov rcx, rax
    call [rip + @__imp_CloseHandle]
    mov rax, -22
    test ebx, ebx
    jz .done
    // IO_REPARSE_TAG_SYMLINK
    cmp dword ptr [rsp + 64], 0xa000000c
    jne .done
    movzx ecx, word ptr [rsp + 76]
    movzx edx, word ptr [rsp + 78]
    lea rdi, [rsp + rcx + 84]
    mov word ptr [rdi + rdx], 0
.store:
    mov rsi, r12
    mov rdx, r13
    call @__fol_win_store_path
    test rax, rax
    js .done
    dec rax
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 16480
    pop r13; pop r12; pop rbx
    ret
}

// chmod(path, mode): Windows knows only whether a file may be written.
fn change_mode(path: ptr, mode: u64) -> i64 {
    push rbx
    sub rsp, 8240
    mov rbx, rsi
    lea rsi, [rsp + 40]
    call @__fol_win_wide
    test rax, rax
    js .done
    lea rcx, [rsp + 40]
    call [rip + @__imp_GetFileAttributesW]
    cmp eax, -1
    je .failed
    mov edx, eax
    and edx, -2
    test ebx, 128
    jnz .set
    test eax, 16
    jnz .set
    or edx, 1
.set:
    lea rcx, [rsp + 40]
    call [rip + @__imp_SetFileAttributesW]
    call @verdict
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 8240
    pop rbx
    ret
}

// statfs(path, out): +8 block size, +16 blocks, +24 free ones, and +32 those
// that this user may take.
fn space(path: ptr, out: ptr) -> i64 {
    push rbx
    sub rsp, 8272
    mov rbx, rsi
    lea rsi, [rsp + 64]
    call @__fol_win_wide
    test rax, rax
    js .done
    xor eax, eax
    mov ecx, 15
.clear:
    mov [rbx + rcx*8 - 8], rax
    dec ecx
    jnz .clear
    lea rcx, [rsp + 64]
    lea rdx, [rsp + 40]
    lea r8, [rsp + 48]
    lea r9, [rsp + 56]
    call [rip + @__imp_GetDiskFreeSpaceExW]
    call @verdict
    test rax, rax
    js .done
    mov qword ptr [rbx + 8], 4096
    mov qword ptr [rbx + 64], 255
    mov qword ptr [rbx + 72], 4096
    mov rcx, [rsp + 48]
    shr rcx, 12
    mov [rbx + 16], rcx
    mov rcx, [rsp + 56]
    shr rcx, 12
    mov [rbx + 24], rcx
    mov rcx, [rsp + 40]
    shr rcx, 12
    mov [rbx + 32], rcx
.done:
    add rsp, 8272
    pop rbx
    ret
}

// getdents64(directory, out, size), where size holds 32768 bytes. Entry: +0
// number, +16 length, +18 kind, +19 name. Those of Windows are longer unless
// their names are, by less than half, so 20000 bytes of them fit.
fn list(directory: i64, out: ptr, size: u64) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 20064
    mov r12, rsi
    mov r13, rsi
    call @__fol_win_handle
    mov rcx, rax
    mov edx, 10
    lea r8, [rsp + 64]
    mov r9d, 20000
    call [rip + @__imp_GetFileInformationByHandleEx]
    test eax, eax
    jnz .filled
    call [rip + @__imp_GetLastError]
    xor ebx, ebx
    cmp eax, 18
    je .result
    mov rbx, -20
    cmp eax, 87
    je .result
    call @__fol_win_last_error
    jmp .done
.filled:
    lea rbx, [rsp + 64]
.entry:
    mov rax, [rbx + 96]
    mov [r12], rax
    mov qword ptr [r12 + 8], 0
    // A link, a directory, or a file.
    mov eax, [rbx + 56]
    mov ecx, 8
    mov edx, 4
    test eax, 16
    cmovnz ecx, edx
    mov edx, 10
    test eax, 0x400
    cmovnz ecx, edx
    mov byte ptr [r12 + 18], cl
    mov ecx, 65001
    xor edx, edx
    lea r8, [rbx + 104]
    mov r9d, [rbx + 60]
    shr r9d, 1
    lea rax, [r12 + 19]
    mov [rsp + 32], rax
    mov qword ptr [rsp + 40], 1024
    mov qword ptr [rsp + 48], 0
    mov qword ptr [rsp + 56], 0
    call [rip + @__imp_WideCharToMultiByte]
    mov byte ptr [r12 + rax + 19], 0
    lea ecx, [rax + 27]
    and ecx, -8
    mov word ptr [r12 + 16], cx
    add r12, rcx
    mov eax, [rbx]
    add rbx, rax
    test eax, eax
    jnz .entry
    mov rbx, r12
    sub rbx, r13
.result:
    mov rax, rbx
.done:
    add rsp, 20064
    pop r13; pop r12; pop rbx
    ret
}

// A time of utimensat as one of Windows, or zero to keep the old one.
fn load_time(time: ptr) -> u64 {
    sub rsp, 56
    mov rax, [rdi + 8]
    // UTIME_OMIT and UTIME_NOW
    cmp eax, 0x3ffffffe
    je .keep
    cmp eax, 0x3fffffff
    je .now
    xor edx, edx
    mov ecx, 100
    div rcx
    imul rcx, [rdi], 10000000
    add rax, rcx
    mov rcx, 116444736000000000
    add rax, rcx
    jmp .done
.now:
    lea rcx, [rsp + 40]
    call [rip + @__imp_GetSystemTimeAsFileTime]
    mov rax, [rsp + 40]
    jmp .done
.keep:
    xor eax, eax
.done:
    add rsp, 56
    ret
}

// utimensat(directory, path, times, flags)
fn set_times(directory: i64, path: ptr, times: ptr, flags: u64) -> i64 {
    push rbx
    sub rsp, 8256
    mov rbx, rdx
    lea rdx, [rsp + 64]
    call @wide_at
    test rax, rax
    js .done
    mov rdi, rbx
    call @load_time
    mov [rsp + 48], rax
    lea rdi, [rbx + 16]
    call @load_time
    mov [rsp + 56], rax
    lea rdi, [rsp + 64]
    mov esi, 256
    mov edx, 0x02000000
    call @open_wide
    test rax, rax
    js .done
    mov rbx, rax
    mov rcx, rax
    xor edx, edx
    xor r8d, r8d
    lea rax, [rsp + 48]
    cmp qword ptr [rax], 0
    cmovne r8, rax
    xor r9d, r9d
    lea rax, [rsp + 56]
    cmp qword ptr [rax], 0
    cmovne r9, rax
    call [rip + @__imp_SetFileTime]
    call @verdict
    mov rcx, rbx
    mov rbx, rax
    call [rip + @__imp_CloseHandle]
    mov rax, rbx
.done:
    add rsp, 8256
    pop rbx
    ret
}

// pipe2(ends)
fn make_pipe(ends: ptr) -> i64 {
    push rbx
    sub rsp, 48
    mov rbx, rdi
    lea rcx, [rsp + 32]
    lea rdx, [rsp + 40]
    xor r8d, r8d
    mov r9d, 65536
    call [rip + @__imp_CreatePipe]
    test eax, eax
    jz .failed
    mov rdi, [rsp + 32]
    xor esi, esi
    call @__fol_win_keep
    mov [rbx], eax
    test rax, rax
    js .second
    mov rdi, [rsp + 40]
    xor esi, esi
    call @__fol_win_keep
    mov [rbx + 4], eax
    test rax, rax
    js .first
    xor eax, eax
    jmp .done
.second:
    mov rcx, [rsp + 40]
    mov rbx, rax
    call [rip + @__imp_CloseHandle]
    mov rax, rbx
    jmp .done
.first:
    mov edi, [rbx]
    mov rbx, rax
    call @close_file
    mov rax, rbx
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 48
    pop rbx
    ret
}

// memfd_create: a file for temporary data that goes when it is closed.
fn memory_file() -> i64 {
    push rbx
    sub rsp, 9296
    mov ecx, 512
    lea rdx, [rsp + 64]
    call [rip + @__imp_GetTempPathW]
    lea rcx, [rsp + 64]
    lea rdx, [rip + @memory_prefix]
    xor r8d, r8d
    lea r9, [rsp + 1088]
    call [rip + @__imp_GetTempFileNameW]
    test eax, eax
    jz .failed
    lea rcx, [rsp + 1088]
    mov edx, 0xc0000000
    mov r8d, 7
    xor r9d, r9d
    mov qword ptr [rsp + 32], 2
    // FILE_FLAG_DELETE_ON_CLOSE and FILE_ATTRIBUTE_TEMPORARY
    mov qword ptr [rsp + 40], 0x4000100
    mov qword ptr [rsp + 48], 0
    call [rip + @__imp_CreateFileW]
    cmp rax, -1
    je .failed
    mov rdi, rax
    xor esi, esi
    call @__fol_win_keep
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 9296
    pop rbx
    ret
}

// Reads or writes at an offset with the function at r8, and leaves the position
// of the file where it was.
fn move_at(file: i64, bytes: ptr, count: u64, offset: i64, function: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 96
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, r8
    call @__fol_win_handle
    mov rbx, rax
    mov rcx, rax
    xor edx, edx
    lea r8, [rsp + 40]
    mov r9d, 1
    call [rip + @__imp_SetFilePointerEx]
    test eax, eax
    jz .failed
    xor eax, eax
    mov [rsp + 48], rax
    mov [rsp + 56], rax
    mov [rsp + 64], r14
    mov [rsp + 72], rax
    mov [rsp + 80], rax
    mov rcx, rbx
    mov rdx, r12
    mov r8d, 0x40000000
    cmp r13, r8
    cmovb r8, r13
    lea r9, [rsp + 80]
    lea rax, [rsp + 48]
    mov [rsp + 32], rax
    call r15
    mov r12d, [rsp + 80]
    test eax, eax
    jnz .moved
    call [rip + @__imp_GetLastError]
    // ERROR_HANDLE_EOF
    xor r12d, r12d
    cmp eax, 38
    je .moved
    call @__fol_win_last_error
    mov r12, rax
.moved:
    mov rcx, rbx
    mov rdx, [rsp + 40]
    xor r8d, r8d
    xor r9d, r9d
    call [rip + @__imp_SetFilePointerEx]
    mov rax, r12
    jmp .done
.failed:
    call @__fol_win_last_error
.done:
    add rsp, 96
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}
