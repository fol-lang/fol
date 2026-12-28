.arch x86_64
.abi sysv64

// Answers the system calls of Linux for files and directories. The host opens
// some directories for the program before it starts and knows no other places. The
// one named "." is the root for the program unless one is named "/". The working
// directory is the root at first and belongs to the program alone.

.section .rodata, align=8
name_place:
    .ascii "PWD\0"
text_root:
    .ascii "/\0"
// The kinds of files as the host numbers them: their modes and their numbers in
// entries of directories.
modes:
    .u32 0x1180, 0x61b0, 0x2190, 0x41ed, 0x81a4, 0xc1ed, 0xc1ed, 0xa1ff
kinds:
    .byte 0, 6, 2, 4, 8, 12, 12, 10

.section .data, align=8
// The number of the directory that the host calls ".", or -1.
here:
    .u64 -1
mask:
    .u64 18

.section .bss, align=8
// Directories of the host: +0 number, +8 name and +16 its length.
directories:
    .zero 384
directory_count:
    .zero 8
is_known:
    .zero 8
working:
    .zero 4096
// How far each open directory was read.
cookies:
    .zero 8192

.section .text, align=16

// Notes the directories that the host has opened.
fn find_directories() -> void {
    push rbx; push r12; push r13
    sub rsp, 32
    mov qword ptr [rip + @is_known], 1
    mov ebx, 3
    lea r12, [rip + @directories]
.next:
    cmp qword ptr [rip + @directory_count], 16
    jae .done
    mov edi, ebx
    mov rsi, rsp
    mov qword ptr [rsp], 0
    mov qword ptr [rsp + 8], 0
    call @__wasi_fd_prestat_get
    test eax, eax
    jnz .done
    cmp byte ptr [rsp], 0
    jne .other
    // The length lies behind the kind, aligned like an address.
    mov r13d, [rsp + 4]
    cmp dword ptr [rip + @__fol_wasm_wide], 0
    je .length
    mov r13, [rsp + 8]
.length:
    lea rdi, [r13 + 1]
    mov esi, 8
    mov edx, 1
    call @__fol_rt_heap_alloc
    mov [r12 + 8], rax
    mov edi, ebx
    mov rsi, rax
    mov rdx, r13
    call @__wasi_fd_prestat_dir_name
    test eax, eax
    jnz .other
    mov [r12], rbx
    // Some hosts count the final zero.
    mov rax, [r12 + 8]
    test r13, r13
    jz .noted
    cmp byte ptr [rax + r13 - 1], 0
    jne .noted
    dec r13
.noted:
    mov [r12 + 16], r13
    // The directory that relative paths start from
    cmp r13, 1
    jne .entered
    cmp byte ptr [rax], 46
    jne .entered
    cmp qword ptr [rip + @here], -1
    jne .entered
    mov [rip + @here], rbx
.entered:
    add r12, 24
    inc qword ptr [rip + @directory_count]
.other:
    inc ebx
    jmp .next
.done:
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
}

// How much of the absolute path rsi a directory's name covers: its length after
// the part "/" or "./" that all have, or -1.
fn covers(entry: ptr, path: ptr) -> i64 {
    mov r8, [rdi + 8]
    mov r9, [rdi + 16]
    // Drop "." and slashes at the start of the name.
    test r9, r9
    jz .bare
    cmp byte ptr [r8], 46
    jne .slash
    cmp r9, 1
    je .other
    cmp byte ptr [r8 + 1], 47
    jne .slash
.dot:
    inc r8
    dec r9
.slash:
    test r9, r9
    jz .bare
    cmp byte ptr [r8], 47
    jne .ends
    inc r8
    dec r9
    jmp .slash
.ends:
    test r9, r9
    jz .bare
    cmp byte ptr [r8 + r9 - 1], 47
    jne .compare
    dec r9
    jmp .ends
.compare:
    xor ecx, ecx
.byte:
    cmp rcx, r9
    je .matched
    mov al, byte ptr [r8 + rcx]
    cmp al, byte ptr [rsi + rcx + 1]
    jne .other
    inc rcx
    jmp .byte
.matched:
    movzx eax, byte ptr [rsi + rcx + 1]
    test eax, eax
    jz .bare
    cmp eax, 47
    jne .other
.bare:
    mov rax, r9
    ret
.other:
    mov rax, -1
    ret
}

// Finds what the host calls a path: rax is the number of an open directory or a
// negative error, rdx the path from there and rcx its length. The buffer holds
// 8192 bytes.
fn resolve(directory: i64, path: ptr, buffer: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    cmp byte ptr [r12], 0
    je .missing
    cmp byte ptr [r12], 47
    je .from_root
    cmp ebx, -100
    je .from_here
    mov rdi, r12
    call @__fol_rt_zlen
    mov rcx, rax
    mov rdx, r12
    mov eax, ebx
    jmp .done
.from_root:
    call @know
    mov rdi, r13
    jmp .rest
.from_here:
    call @know
    cmp byte ptr [rip + @working], 0
    jne .joined
    cmp qword ptr [rip + @here], 0
    jl .joined
    mov rdi, r12
    call @__fol_rt_zlen
    mov rcx, rax
    mov rdx, r12
    mov rax, [rip + @here]
    jmp .done
.joined:
    mov rdi, r13
    lea rsi, [rip + @working]
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 47
    lea rdi, [rax + 1]
.rest:
    mov r14, rdi
    mov rdi, r12
    call @__fol_rt_zlen
    cmp rax, 4095
    ja .long
    mov rdi, r14
    mov rsi, r12
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    // One slash starts the path.
.slashes:
    cmp byte ptr [r13 + 1], 47
    jne .search
    inc r13
    jmp .slashes
.search:
    // The directory whose name covers most of it: r14 is its number.
    mov r15, -1
    mov r14, -1
    xor ebx, ebx
    lea r12, [rip + @directories]
.entry:
    cmp rbx, [rip + @directory_count]
    jae .chosen
    mov rdi, r12
    mov rsi, r13
    call @covers
    cmp rax, r15
    jle .next
    mov r15, rax
    mov r14, [r12]
.next:
    add r12, 24
    inc rbx
    jmp .entry
.chosen:
    test r15, r15
    jns .covered
    mov r14, [rip + @here]
    test r14, r14
    js .missing
    xor r15d, r15d
.covered:
    lea rdx, [r13 + r15 + 1]
.lead:
    cmp byte ptr [rdx], 47
    jne .relative
    inc rdx
    jmp .lead
.relative:
    cmp byte ptr [rdx], 0
    jne .measure
    mov byte ptr [rdx], 46
    mov byte ptr [rdx + 1], 0
.measure:
    mov r12, rdx
    mov rdi, rdx
    call @__fol_rt_zlen
    mov rcx, rax
    mov rdx, r12
    mov rax, r14
    jmp .done
.long:
    mov rax, -36
    jmp .done
.missing:
    mov rax, -2
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

fn know() -> void {
    cmp qword ptr [rip + @is_known], 0
    je @find_directories
    ret
}

// open(path, flags)
.export fn __fol_wasm_call_2(path: ptr, flags: u64) -> i64 {
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -100
    jmp @__fol_wasm_call_257
}

// openat(directory, path, flags)
.export fn __fol_wasm_call_257(directory: i64, path: ptr, flags: u64) -> i64 {
    push rbx
    sub rsp, 8208
    mov rbx, rdx
    lea rdx, [rsp + 16]
    call @resolve
    test rax, rax
    js .done
    mov rdi, rax
    mov r8, rcx
    // Whether to follow a link at the end
    mov esi, 1
    xor ecx, ecx
    test ebx, 0x20000
    cmovnz esi, ecx
    // To create 1, only directories 2, only new files 4, to empty 8
    mov ecx, ebx
    shr ecx, 6
    and ecx, 1
    mov eax, ebx
    shr eax, 15
    and eax, 2
    or ecx, eax
    mov eax, ebx
    shr eax, 5
    and eax, 4
    or ecx, eax
    mov eax, ebx
    shr eax, 6
    and eax, 8
    or ecx, eax
    mov r9d, ecx
    mov rcx, r8
    mov r8d, r9d
    // The rights: all but those to write, or to read
    mov r9d, 0xfffffff
    mov eax, ebx
    and eax, 3
    jnz .writes
    and r9d, 0xfbffebf
    jmp .rights
.writes:
    cmp eax, 1
    jne .rights
    and r9d, 0xffffffd
.rights:
    mov r10d, 0xfffffff
    // To append 1, not to wait 4
    mov r11d, ebx
    shr r11d, 10
    and r11d, 1
    mov eax, ebx
    shr eax, 9
    and eax, 4
    or r11d, eax
    mov rax, rsp
    mov qword ptr [rsp], 0
    call @__wasi_path_open
    test eax, eax
    jnz .failed
    mov eax, [rsp]
    cmp eax, 1024
    jae .done
    lea rcx, [rip + @cookies]
    mov qword ptr [rcx + rax*8], 0
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 8208
    pop rbx
    ret
}

// close(file)
.export fn __fol_wasm_call_3(file: i64) -> i64 {
    sub rsp, 8
    call @__wasi_fd_close
    call @__fol_wasm_error
    add rsp, 8
    ret
}

// Fills the record of a status from that of the host: +0 volume, +8 number, +16
// links, +24 mode, +48 size, +56 block size, +64 blocks, and times at +72, +88
// and +104.
fn store_status(from: ptr, to: ptr) -> void {
    mov rax, [rdi]
    mov [rsi], rax
    mov rax, [rdi + 8]
    mov [rsi + 8], rax
    mov rax, [rdi + 24]
    mov [rsi + 16], rax
    movzx eax, byte ptr [rdi + 16]
    and eax, 7
    lea rcx, [rip + @modes]
    mov eax, [rcx + rax*4]
    mov [rsi + 24], eax
    xor eax, eax
    mov [rsi + 28], eax
    mov [rsi + 32], rax
    mov [rsi + 40], rax
    mov rax, [rdi + 32]
    mov [rsi + 48], rax
    mov qword ptr [rsi + 56], 4096
    add rax, 511
    shr rax, 9
    mov [rsi + 64], rax
    mov r8d, 1000000000
    mov ecx, 0
.time:
    mov rax, [rdi + rcx*8 + 40]
    xor edx, edx
    div r8
    mov r9, rcx
    add r9, r9
    mov [rsi + r9*8 + 72], rax
    mov [rsi + r9*8 + 80], rdx
    inc ecx
    cmp ecx, 3
    jb .time
    ret
}

// fstat(file, out)
.export fn __fol_wasm_call_5(file: i64, out: ptr) -> i64 {
    push rbx
    sub rsp, 64
    mov rbx, rsi
    mov rsi, rsp
    call @__wasi_fd_filestat_get
    test eax, eax
    jnz .failed
    mov rdi, rsp
    mov rsi, rbx
    call @store_status
    xor eax, eax
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 64
    pop rbx
    ret
}

// stat(path, out)
.export fn __fol_wasm_call_4(path: ptr, out: ptr) -> i64 {
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -100
    xor r10d, r10d
    jmp @__fol_wasm_call_262
}

// lstat(path, out)
.export fn __fol_wasm_call_6(path: ptr, out: ptr) -> i64 {
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, -100
    mov r10d, 256
    jmp @__fol_wasm_call_262
}

// newfstatat(directory, path, out, flags), where 256 looks at a link itself and
// an empty path means the directory.
.export fn __fol_wasm_call_262(directory: i64, path: ptr, out: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8264
    mov rbx, rdx
    mov r12, r10
    cmp byte ptr [rsi], 0
    jne .named
    mov rsi, rdx
    call @__fol_wasm_call_5
    jmp .done
.named:
    lea rdx, [rsp + 64]
    call @resolve
    test rax, rax
    js .done
    mov rdi, rax
    mov esi, 1
    xor eax, eax
    test r12d, 256
    cmovnz esi, eax
    mov r8, rsp
    call @__wasi_path_filestat_get
    test eax, eax
    jnz .failed
    mov rdi, rsp
    mov rsi, rbx
    call @store_status
    xor eax, eax
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 8264
    pop r12; pop rbx
    ret
}

// access(path, mode) and faccessat(directory, path, mode): whether it is there.
.export fn __fol_wasm_call_21(path: ptr) -> i64 {
    mov rsi, rdi
    mov rdi, -100
    jmp @__fol_wasm_call_269
}
.export fn __fol_wasm_call_269(directory: i64, path: ptr) -> i64 {
    sub rsp, 152
    mov rdx, rsp
    xor r10d, r10d
    call @__fol_wasm_call_262
    add rsp, 152
    ret
}

// lseek(file, distance, origin)
.export fn __fol_wasm_call_8(file: i64, distance: i64, origin: u64) -> i64 {
    push rbx
    sub rsp, 16
    mov rbx, rdi
    test rsi, rsi
    jnz .move
    cmp rbx, 1024
    jae .move
    lea rax, [rip + @cookies]
    cmp qword ptr [rax + rbx*8], 0
    je .move
    mov qword ptr [rax + rbx*8], 0
    xor eax, eax
    jmp .done
.move:
    mov rcx, rsp
    call @__wasi_fd_seek
    test eax, eax
    jnz .failed
    mov rax, [rsp]
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 16
    pop rbx
    ret
}

// pread64(file, bytes, count, offset)
.export fn __fol_wasm_call_17(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, r10
    mov rdi, rsp
    call @__fol_wasm_piece
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 1
    mov rcx, r12
    lea r8, [rsp + 16]
    mov qword ptr [r8], 0
    call @__wasi_fd_pread
    test eax, eax
    jnz .failed
    mov rax, [rsp + 16]
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 40
    pop r12; pop rbx
    ret
}

// pwrite64(file, bytes, count, offset)
.export fn __fol_wasm_call_18(file: i64, bytes: ptr, count: u64) -> i64 {
    push rbx; push r12
    sub rsp, 40
    mov rbx, rdi
    mov r12, r10
    mov rdi, rsp
    call @__fol_wasm_piece
    mov rdi, rbx
    mov rsi, rsp
    mov edx, 1
    mov rcx, r12
    lea r8, [rsp + 16]
    mov qword ptr [r8], 0
    call @__wasi_fd_pwrite
    test eax, eax
    jnz .failed
    mov rax, [rsp + 16]
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 40
    pop r12; pop rbx
    ret
}

// Fills memory from a file: its place, or an error.
.export fn __fol_wasm_map_file(at: ptr, size: u64, file: i64, offset: u64) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r13, rdx
    mov r14, rcx
    mov r15, rdi
.next:
    test r12, r12
    jz .filled
    mov rdi, r13
    mov rsi, r15
    mov rdx, r12
    mov r10, r14
    call @__fol_wasm_call_17
    test rax, rax
    js .done
    jz .filled
    add r15, rax
    add r14, rax
    sub r12, rax
    jmp .next
.filled:
    mov rax, rbx
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// msync and flock: a mapping is a copy, and no other program is there.
.export fn __fol_wasm_call_26() -> i64 {
    xor eax, eax
    ret
}
.export fn __fol_wasm_call_73() -> i64 {
    xor eax, eax
    ret
}

// getdents64(directory, out, size). Entry: +0 number, +8 where the next one is,
// +16 length, +18 kind, +19 name. Those of the host have +0 where the next one is,
// +8 number, +16 length of the name, +20 kind, +24 name, and the last one may be
// cut off.
.export fn __fol_wasm_call_217(directory: i64, out: ptr, size: u64) -> i64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 24600
    mov rbx, rdi
    mov r12, rsi
    lea r15, [rsi + rdx]
    xor r13d, r13d
    cmp rbx, 1024
    jae .failed_file
    lea rax, [rip + @cookies]
    mov rcx, [rax + rbx*8]
    mov rsi, rsp
    mov edx, 24576
    lea r8, [rsp + 24576]
    mov qword ptr [r8], 0
    call @__wasi_fd_readdir
    test eax, eax
    jnz .failed
    // rbp is the next entry, and r14 the end of what is there.
    mov rbp, rsp
    mov r14, [rsp + 24576]
    add r14, rsp
.entry:
    lea rax, [rbp + 24]
    cmp rax, r14
    ja .done
    mov ecx, [rbp + 16]
    lea rdx, [rax + rcx]
    cmp rdx, r14
    ja .done
    // The length with a final zero, in steps of eight.
    lea r8, [rcx + 27]
    and r8, -8
    lea r9, [r12 + r13]
    lea r10, [r9 + r8]
    cmp r10, r15
    ja .done
    mov r10, [rbp + 8]
    mov [r9], r10
    mov r10, [rbp]
    mov [r9 + 8], r10
    lea r11, [rip + @cookies]
    mov [r11 + rbx*8], r10
    mov word ptr [r9 + 16], r8w
    movzx r10d, byte ptr [rbp + 20]
    and r10d, 7
    lea r11, [rip + @kinds]
    mov r10b, byte ptr [r11 + r10]
    mov byte ptr [r9 + 18], r10b
    add r13, r8
    mov rbp, rdx
    xor edx, edx
.name:
    cmp rdx, rcx
    jae .named
    mov r10b, byte ptr [rax + rdx]
    mov byte ptr [r9 + rdx + 19], r10b
    inc rdx
    jmp .name
.named:
    mov byte ptr [r9 + rdx + 19], 0
    jmp .entry
.failed_file:
    mov r13, -9
    jmp .done
.failed:
    call @__fol_wasm_error
    mov r13, rax
.done:
    mov rax, r13
    add rsp, 24600
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// fcntl(file, action, value): the flags of a file, of which 0x400 appends and
// 0x800 does not wait. Copies of a file have no form here.
.export fn __fol_wasm_call_72(file: i64, action: u64, value: u64) -> i64 {
    push rbx
    sub rsp, 32
    mov rbx, rdx
    cmp esi, 1
    je .nothing
    cmp esi, 2
    je .nothing
    cmp esi, 3
    je .get
    cmp esi, 4
    je .set
    mov rax, -38
    jmp .done
.nothing:
    xor eax, eax
    jmp .done
.get:
    mov rsi, rsp
    call @__wasi_fd_fdstat_get
    test eax, eax
    jnz .failed
    movzx ecx, word ptr [rsp + 2]
    mov eax, ecx
    and eax, 1
    shl eax, 10
    and ecx, 4
    shl ecx, 9
    or eax, ecx
    // The rights to read 2 and to write 64
    mov rcx, [rsp + 8]
    test ecx, 64
    jz .done
    test ecx, 2
    jz .only
    inc eax
.only:
    inc eax
    jmp .done
.set:
    mov esi, ebx
    shr esi, 10
    and esi, 1
    shr ebx, 9
    and ebx, 4
    or esi, ebx
    call @__wasi_fd_fdstat_set_flags
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 32
    pop rbx
    ret
}

// fsync, fdatasync and ftruncate
.export fn __fol_wasm_call_74(file: i64) -> i64 {
    sub rsp, 8
    call @__wasi_fd_sync
    call @__fol_wasm_error
    add rsp, 8
    ret
}
.export fn __fol_wasm_call_75(file: i64) -> i64 {
    sub rsp, 8
    call @__wasi_fd_datasync
    call @__fol_wasm_error
    add rsp, 8
    ret
}
.export fn __fol_wasm_call_77(file: i64, size: u64) -> i64 {
    sub rsp, 8
    call @__wasi_fd_filestat_set_size
    call @__fol_wasm_error
    add rsp, 8
    ret
}

// The path of the working directory. Until it changes it is what the host says.
fn place_now() -> ptr {
    sub rsp, 8
    call @know
    lea rax, [rip + @working]
    cmp byte ptr [rax], 0
    jne .done
    lea rdi, [rip + @name_place]
    call @getenv
    test rax, rax
    jz .root
    cmp byte ptr [rax], 47
    je .done
.root:
    lea rax, [rip + @text_root]
.done:
    add rsp, 8
    ret
}

// getcwd(out, size): the length with the final zero.
.export fn __fol_wasm_call_79(out: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    call @place_now
    push rax
    mov rdi, rax
    call @__fol_rt_zlen
    pop rsi
    lea rdx, [rax + 1]
    cmp rdx, r12
    ja .small
    mov r12, rdx
    mov rdi, rbx
    call @__fol_rt_memcpy
    mov rax, r12
    jmp .done
.small:
    mov rax, -34
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// chdir(path): the directory has to be there. Its path becomes one without the
// parts "." and "..".
.export fn __fol_wasm_call_80(path: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 8360
    mov rbx, rdi
    call @know
    mov rdi, rbx
    lea rsi, [rsp + 8192]
    call @__fol_wasm_call_4
    test rax, rax
    js .done
    mov eax, [rsp + 8216]
    and eax, 0xf000
    cmp eax, 0x4000
    mov rax, -20
    jne .done
    mov rdi, rbx
    call @__fol_rt_zlen
    cmp rax, 4000
    mov rax, -36
    ja .done
    mov rdi, rsp
    cmp byte ptr [rbx], 47
    je .joined
    call @place_now
    mov rsi, rax
    mov rdi, rsp
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 47
    lea rdi, [rax + 1]
.joined:
    mov rsi, rbx
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    // r8 reads parts, and r9 is the end of what is written.
    mov r8, rsp
    lea r10, [rip + @working]
    mov r9, r10
.part:
    cmp byte ptr [r8], 47
    jne .start
    inc r8
    jmp .part
.start:
    cmp byte ptr [r8], 0
    je .finish
    xor ecx, ecx
.length:
    movzx eax, byte ptr [r8 + rcx]
    test eax, eax
    jz .measured
    cmp eax, 47
    je .measured
    inc rcx
    jmp .length
.measured:
    cmp byte ptr [r8], 46
    jne .copy
    cmp rcx, 1
    je .skip
    cmp rcx, 2
    jne .copy
    cmp byte ptr [r8 + 1], 46
    jne .copy
.up:
    cmp r9, r10
    je .skip
    dec r9
    cmp byte ptr [r9], 47
    jne .up
.skip:
    add r8, rcx
    jmp .part
.copy:
    lea rax, [r9 + rcx + 2]
    sub rax, r10
    cmp rax, 4096
    ja .finish
    mov byte ptr [r9], 47
    inc r9
.byte:
    mov al, byte ptr [r8]
    mov byte ptr [r9], al
    inc r8
    inc r9
    dec rcx
    jnz .byte
    jmp .part
.finish:
    cmp r9, r10
    jne .end
    mov byte ptr [r9], 47
    inc r9
.end:
    mov byte ptr [r9], 0
    xor eax, eax
.done:
    add rsp, 8360
    pop r12; pop rbx
    ret
}

// mkdir(path), rmdir(path) and unlink(path)
.export fn __fol_wasm_call_83(path: ptr) -> i64 {
    sub rsp, 8200
    mov rsi, rdi
    mov rdi, -100
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .done
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    call @__wasi_path_create_directory
    call @__fol_wasm_error
.done:
    add rsp, 8200
    ret
}
.export fn __fol_wasm_call_84(path: ptr) -> i64 {
    mov rsi, rdi
    mov rdi, -100
    mov edx, 512
    jmp @__fol_wasm_call_263
}
.export fn __fol_wasm_call_87(path: ptr) -> i64 {
    mov rsi, rdi
    mov rdi, -100
    xor edx, edx
    jmp @__fol_wasm_call_263
}

// unlinkat(directory, path, flags), where 512 removes a directory.
.export fn __fol_wasm_call_263(directory: i64, path: ptr, flags: u64) -> i64 {
    push rbx
    sub rsp, 8192
    mov rbx, rdx
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .done
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    test ebx, 512
    jnz .directory
    call @__wasi_path_unlink_file
    jmp .told
.directory:
    call @__wasi_path_remove_directory
.told:
    call @__fol_wasm_error
.done:
    add rsp, 8192
    pop rbx
    ret
}

// rename(from, to)
.export fn __fol_wasm_call_82(from: ptr, to: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 16392
    mov r14, rsi
    mov rsi, rdi
    mov rdi, -100
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .done
    mov rbx, rax
    mov r12, rdx
    mov r13, rcx
    mov rdi, -100
    mov rsi, r14
    lea rdx, [rsp + 8192]
    call @resolve
    test rax, rax
    js .done
    mov r9, rcx
    mov r8, rdx
    mov rcx, rax
    mov rdi, rbx
    mov rsi, r12
    mov rdx, r13
    call @__wasi_path_rename
    call @__fol_wasm_error
.done:
    add rsp, 16392
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// link(from, to)
.export fn __fol_wasm_call_86(from: ptr, to: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 16392
    mov r14, rsi
    mov rsi, rdi
    mov rdi, -100
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .done
    mov rbx, rax
    mov r12, rdx
    mov r13, rcx
    mov rdi, -100
    mov rsi, r14
    lea rdx, [rsp + 8192]
    call @resolve
    test rax, rax
    js .done
    mov r10, rcx
    mov r9, rdx
    mov r8, rax
    mov rdi, rbx
    xor esi, esi
    mov rdx, r12
    mov rcx, r13
    call @__wasi_path_link
    call @__fol_wasm_error
.done:
    add rsp, 16392
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// symlink(target, path)
.export fn __fol_wasm_call_88(target: ptr, path: ptr) -> i64 {
    push rbx; push r12; push r13
    sub rsp, 8192
    mov rbx, rdi
    mov rdi, -100
    mov rdx, rsp
    call @resolve
    test rax, rax
    js .done
    mov r12, rax
    mov r13, rdx
    push rcx
    mov rdi, rbx
    call @__fol_rt_zlen
    pop r8
    mov rsi, rax
    mov rdi, rbx
    mov rdx, r12
    mov rcx, r13
    call @__wasi_path_symlink
    call @__fol_wasm_error
.done:
    add rsp, 8192
    pop r13; pop r12; pop rbx
    ret
}

// readlink(path, out, size)
.export fn __fol_wasm_call_89(path: ptr, out: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8200
    mov rbx, rsi
    mov r12, rdx
    mov rsi, rdi
    mov rdi, -100
    lea rdx, [rsp + 8]
    call @resolve
    test rax, rax
    js .done
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rcx
    mov rcx, rbx
    mov r8, r12
    mov r9, rsp
    mov qword ptr [rsp], 0
    call @__wasi_path_readlink
    test eax, eax
    jnz .failed
    mov rax, [rsp]
    jmp .done
.failed:
    call @__fol_wasm_error
.done:
    add rsp, 8200
    pop r12; pop rbx
    ret
}

// Two times of utimensat for the host: nanoseconds in rax and rdx, and in rcx
// which of them to set: 1 and 4 to the time given, 2 and 8 to the present.
fn times(from: ptr) -> u64 {
    push rbx
    xor ecx, ecx
    xor eax, eax
    xor edx, edx
    mov ebx, 1000000000
    test rdi, rdi
    jnz .first
    mov ecx, 10
    jmp .done
.first:
    mov r8, [rdi + 8]
    cmp r8, 0x3ffffffe
    je .second
    cmp r8, 0x3fffffff
    jne .given
    or ecx, 2
    jmp .second
.given:
    or ecx, 1
    mov rax, [rdi]
    imul rax, rbx
    add rax, r8
.second:
    mov r8, [rdi + 24]
    cmp r8, 0x3ffffffe
    je .done
    cmp r8, 0x3fffffff
    jne .other
    or ecx, 8
    jmp .done
.other:
    or ecx, 4
    mov rdx, [rdi + 16]
    imul rdx, rbx
    add rdx, r8
.done:
    pop rbx
    ret
}

// utimensat(directory, path, times, flags), where no path means the file itself.
.export fn __fol_wasm_call_280(directory: i64, path: ptr, values: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    sub rsp, 8192
    mov rbx, rdi
    mov r12, rsi
    mov r15, r10
    mov rdi, rdx
    call @times
    mov r13, rax
    mov r14, rdx
    push rcx
    test r12, r12
    jnz .named
    mov rdi, rbx
    mov rsi, r13
    mov rdx, r14
    pop rcx
    call @__wasi_fd_filestat_set_times
    jmp .told
.named:
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [rsp + 8]
    call @resolve
    pop r10
    test rax, rax
    js .done
    mov rdi, rax
    mov esi, 1
    xor eax, eax
    test r15d, 256
    cmovnz esi, eax
    mov r8, r13
    mov r9, r14
    call @__wasi_path_filestat_set_times
.told:
    call @__fol_wasm_error
.done:
    add rsp, 8192
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// ioctl(file, request, out): only whether the file is a terminal, by TCGETS. The
// host does not tell its size.
.export fn __fol_wasm_call_16(file: i64, request: u64, out: ptr) -> i64 {
    push rbx
    sub rsp, 32
    mov rbx, rdx
    cmp esi, 0x5401
    jne .none
    mov rsi, rsp
    call @__wasi_fd_fdstat_get
    test eax, eax
    jnz .none
    cmp byte ptr [rsp], 2
    jne .none
    mov ecx, 7
.clear:
    mov qword ptr [rbx + rcx*8 - 8], 0
    dec ecx
    jnz .clear
    xor eax, eax
    jmp .done
.none:
    mov rax, -25
.done:
    add rsp, 32
    pop rbx
    ret
}

// poll(files, count, milliseconds). Entry: +0 file, +4 events, +6 what of them is
// there. The host tells nothing about files that stand ready, so all do. Without
// files this waits.
.export fn __fol_wasm_call_7(files: ptr, count: u64, time: i64) -> i64 {
    push rbx
    sub rsp, 16
    test rsi, rsi
    jz .wait
    xor eax, eax
    mov rcx, rsi
.file:
    mov dx, word ptr [rdi + 4]
    and edx, 5
    mov word ptr [rdi + 6], dx
    cmp dword ptr [rdi], 0
    jge .open
    mov word ptr [rdi + 6], 0
    jmp .next
.open:
    test edx, edx
    jz .next
    inc eax
.next:
    add rdi, 8
    dec rcx
    jnz .file
    jmp .done
.wait:
    movsxd rax, edx
    test rax, rax
    js .forever
    xor edx, edx
    mov ecx, 1000
    div rcx
    imul rdx, rdx, 1000000
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov rdi, rsp
    xor esi, esi
    call @__fol_wasm_call_35
    xor eax, eax
    jmp .done
.forever:
    ud2
.done:
    add rsp, 16
    pop rbx
    ret
}

// umask(mask): the host has no modes, so this only remembers.
.export fn __fol_wasm_call_95(mask: u64) -> i64 {
    and edi, 511
    mov eax, dword ptr [rip + @mask]
    mov dword ptr [rip + @mask], edi
    ret
}

// fchmod(file, mode): the modes that a copy of a file would take over do not
// exist here.
.export fn __fol_wasm_call_91() -> i64 {
    xor eax, eax
    ret
}

// truncate(path, size)
.export fn __fol_wasm_call_76(path: ptr, size: u64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    mov r12, rsi
    mov esi, 1
    call @__fol_wasm_call_2
    test rax, rax
    js .done
    mov rbx, rax
    mov rdi, rax
    mov rsi, r12
    call @__fol_wasm_call_77
    mov r12, rax
    mov rdi, rbx
    call @__fol_wasm_call_3
    mov rax, r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// The error in rax of reading or writing a file: a directory has one of its own.
.export fn __fol_wasm_file_error(file: i64, error: i64) -> i64 {
    push rbx
    sub rsp, 144
    mov rbx, rsi
    cmp rsi, -9
    jne .done
    mov rsi, rsp
    call @__fol_wasm_call_5
    test rax, rax
    js .done
    mov eax, [rsp + 24]
    and eax, 0xf000
    cmp eax, 0x4000
    jne .done
    mov rbx, -21
.done:
    mov rax, rbx
    add rsp, 144
    pop rbx
    ret
}
