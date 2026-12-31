.arch x86_64
.abi sysv64

// The last operating-system error of each thread. Failures travel through the
// runtime as negative codes: -1 to -4095 is a system error number and
// -4096 - n selects entry n of custom_errors.

.section .rodata, align=8
// Error numbers with a kind of their own as (number, kind) byte pairs.
errno_kinds:
    .byte 2, 1, 1, 2, 13, 2, 17, 3, 111, 4, 104, 5, 103, 6, 107, 7
    .byte 98, 8, 99, 9, 32, 10, 11, 11, 110, 12, 22, 13, 4, 16, 0, 99
unknown_text:
    .ascii "Unknown error \0"
number_open:
    .ascii " (os error \0"
number_close:
    .ascii ")\0"
// Kind byte and text of each error the runtime raises itself.
custom_errors:
    .byte 13
    .ascii "unknown file descriptor handle\0"
    .byte 13
    .ascii "unknown file handle\0"
    .byte 13
    .ascii "unknown socket handle\0"
    .byte 99
    .ascii "runtime handle space exhausted\0"
    .byte 13
    .ascii "file name contained an unexpected NUL byte\0"
    .byte 13
    .ascii "string contains interior NUL\0"
    .byte 13
    .ascii "nul byte found in provided data\0"
    .byte 13
    .ascii "invalid uid or gid\0"
    .byte 13
    .ascii "invalid inotify mask\0"
    .byte 13
    .ascii "the source path is neither a regular file nor a symlink to a regular file\0"
    .byte 17
    .ascii "failed to write whole buffer\0"
    .byte 14
    .ascii "stream did not contain valid UTF-8\0"
    .byte 13
    .ascii "invalid mmap offset or length\0"
    .byte 13
    .ascii "invalid mmap prot flags\0"
    .byte 13
    .ascii "unknown mmap handle\0"
    .byte 13
    .ascii "invalid stride_px\0"
    .byte 13
    .ascii "stride_px overflow\0"
    .byte 13
    .ascii "glyph size overflow\0"
    .byte 13
    .ascii "alpha buffer smaller than w * h\0"
    .byte 2
    .ascii "mmap is not writable\0"
    .byte 13
    .ascii "unknown child handle\0"
    .byte 13
    .ascii "child wait already in progress\0"
    .byte 13
    .ascii "expected three child streams\0"
    .byte 13
    .ascii "invalid child stream selector\0"
    .byte 13
    .ascii "invalid stream selector\0"
    .byte 13
    .ascii "an environment variable name must be non-empty without '=' or NUL, and a value may not contain NUL\0"
    .byte 13
    .ascii "unsupported ioctl request\0"
    .byte 13
    .ascii "ioctl buffer size mismatch\0"
    .byte 13
    .ascii "fd_poll handles and events lengths differ\0"
    .byte 13
    .ascii "invalid rows\0"
    .byte 13
    .ascii "invalid cols\0"
    .byte 13
    .ascii "invalid xpix\0"
    .byte 13
    .ascii "invalid ypix\0"
    .byte 13
    .ascii "invalid tcsetattr action\0"
    .byte 13
    .ascii "expected 6 termios attributes\0"
    .byte 13
    .ascii "invalid socket, byte count or octet\0"
    .byte 13
    .ascii "invalid socket address\0"
    .byte 13
    .ascii "invalid port value\0"
    .byte 13
    .ascii "random_bytes count exceeds maximum chunk size\0"
    .byte 99
    .ascii "failed to lookup address information: Name or service not known\0"
    .byte 99
    .ascii "failed to lookup address information: Temporary failure in name resolution\0"
    .byte 99
    .ascii "failed to lookup address information: No address associated with hostname\0"
    .byte 13
    .ascii "cannot close reserved stdio handle\0"
    .byte 13
    .ascii "invalid raw fd\0"
    .byte 13
    .ascii "invalid signal number\0"
    .byte 13
    .ascii "invalid file open mode\0"
    .byte 13
    .ascii "invalid mode\0"
    .byte 13
    .ascii "negative truncate size\0"
    .byte 13
    .ascii "negative read count\0"
    .byte 13
    .ascii "negative pread offset or count\0"
    .byte 13
    .ascii "negative pwrite offset\0"
    .byte 13
    .ascii "invalid seek whence\0"
    .byte 13
    .ascii "negative seek offset\0"
    .byte 13
    .ascii "fd_dup2 target must be stdio (0..=2)\0"
    .byte 13
    .ascii "target fd is owned by runtime\0"
    .byte 13
    .ascii "invalid ioctl integer arg\0"
    .byte 13
    .ascii "unsupported ioctl request or argument\0"
    .byte 13
    .ascii "invalid file poll timeout\0"
    .byte 13
    .ascii "invalid poll descriptor\0"
    .byte 13
    .ascii "invalid epoll op\0"
    .byte 13
    .ascii "invalid epoll max_events\0"
    .byte 13
    .ascii "invalid eventfd initial\0"
    .byte 13
    .ascii "invalid eventfd delta\0"
    .byte 15
    .ascii "short eventfd read\0"
    .byte 17
    .ascii "short eventfd write\0"
    .byte 13
    .ascii "invalid signal\0"
    .byte 15
    .ascii "short signalfd read\0"
    .byte 15
    .ascii "short timerfd read\0"
    .byte 13
    .ascii "negative timer duration\0"
    .byte 13
    .ascii "invalid watch descriptor\0"
    .byte 13
    .ascii "invalid pid\0"
    .byte 13
    .ascii "invalid pgid\0"
    .byte 13
    .ascii "process name contains NUL\0"
    .byte 13
    .ascii "negative memfd size\0"
    .byte 13
    .ascii "negative shm size\0"
    .byte 13
    .ascii "invalid shm name\0"
    .byte 13
    .ascii "invalid shm_open mode\0"
    .byte 13
    .ascii "negative count\0"
    .byte 13
    .ascii "fill size overflow\0"
    .byte 2
    .ascii "mmap is not readable\0"
    .byte 13
    .ascii "negative mmap offset\0"
    .byte 13
    .ascii "mmap range overflow\0"
    .byte 13
    .ascii "mmap access out of bounds\0"
    .byte 13
    .ascii "unknown sysconf key\0"
    .byte 13
    .ascii "unknown rlimit resource\0"
    .byte 13
    .ascii "invalid rlimit value\0"
    .byte 13
    .ascii "invalid child signal\0"
    .byte 13
    .ascii "invalid permissions mode\0"
    .byte 13
    .ascii "invalid unix socket kind\0"
    .byte 13
    .ascii "unix socket path is empty\0"
    .byte 13
    .ascii "invalid abstract unix socket name\0"
    .byte 13
    .ascii "abstract unix socket name too long\0"
    .byte 13
    .ascii "invalid filesystem unix socket path\0"
    .byte 13
    .ascii "unknown socket option\0"
    .byte 13
    .ascii "socket option overflow\0"
    .byte 13
    .ascii "negative socket timeout\0"
    .byte 13
    .ascii "invalid max_bytes\0"
    .byte 13
    .ascii "invalid max_fds\0"
    .byte 13
    .ascii "invalid input parameter\0"
    .byte 12
    .ascii "connection timed out\0"
    .byte 14
    .ascii "datagram exceeds byte limit\0"
    .byte 99
    .ascii "failed to lookup address information: Non-recoverable failure in name resolution\0"
    .byte 99
    .ascii "failed to lookup address information: Memory allocation failure\0"
    .byte 99
    .ascii "failed to lookup address information: Address family for hostname not supported\0"
    .byte 17
    .ascii "failed to write the buffered data\0"
    .byte 99
    .ascii "no error set after POLLHUP\0"
    .byte 13
    .ascii "unknown iobuf handle\0"
    .byte 13
    .ascii "unknown uring handle\0"
// Texts of system errors 1 to 133 in order.
errno_texts:
    .ascii "Operation not permitted\0"
    .ascii "No such file or directory\0"
    .ascii "No such process\0"
    .ascii "Interrupted system call\0"
    .ascii "Input/output error\0"
    .ascii "No such device or address\0"
    .ascii "Argument list too long\0"
    .ascii "Exec format error\0"
    .ascii "Bad file descriptor\0"
    .ascii "No child processes\0"
    .ascii "Resource temporarily unavailable\0"
    .ascii "Cannot allocate memory\0"
    .ascii "Permission denied\0"
    .ascii "Bad address\0"
    .ascii "Block device required\0"
    .ascii "Device or resource busy\0"
    .ascii "File exists\0"
    .ascii "Invalid cross-device link\0"
    .ascii "No such device\0"
    .ascii "Not a directory\0"
    .ascii "Is a directory\0"
    .ascii "Invalid argument\0"
    .ascii "Too many open files in system\0"
    .ascii "Too many open files\0"
    .ascii "Inappropriate ioctl for device\0"
    .ascii "Text file busy\0"
    .ascii "File too large\0"
    .ascii "No space left on device\0"
    .ascii "Illegal seek\0"
    .ascii "Read-only file system\0"
    .ascii "Too many links\0"
    .ascii "Broken pipe\0"
    .ascii "Numerical argument out of domain\0"
    .ascii "Numerical result out of range\0"
    .ascii "Resource deadlock avoided\0"
    .ascii "File name too long\0"
    .ascii "No locks available\0"
    .ascii "Function not implemented\0"
    .ascii "Directory not empty\0"
    .ascii "Too many levels of symbolic links\0"
    .ascii "Unknown error 41\0"
    .ascii "No message of desired type\0"
    .ascii "Identifier removed\0"
    .ascii "Channel number out of range\0"
    .ascii "Level 2 not synchronized\0"
    .ascii "Level 3 halted\0"
    .ascii "Level 3 reset\0"
    .ascii "Link number out of range\0"
    .ascii "Protocol driver not attached\0"
    .ascii "No CSI structure available\0"
    .ascii "Level 2 halted\0"
    .ascii "Invalid exchange\0"
    .ascii "Invalid request descriptor\0"
    .ascii "Exchange full\0"
    .ascii "No anode\0"
    .ascii "Invalid request code\0"
    .ascii "Invalid slot\0"
    .ascii "Unknown error 58\0"
    .ascii "Bad font file format\0"
    .ascii "Device not a stream\0"
    .ascii "No data available\0"
    .ascii "Timer expired\0"
    .ascii "Out of streams resources\0"
    .ascii "Machine is not on the network\0"
    .ascii "Package not installed\0"
    .ascii "Object is remote\0"
    .ascii "Link has been severed\0"
    .ascii "Advertise error\0"
    .ascii "Srmount error\0"
    .ascii "Communication error on send\0"
    .ascii "Protocol error\0"
    .ascii "Multihop attempted\0"
    .ascii "RFS specific error\0"
    .ascii "Bad message\0"
    .ascii "Value too large for defined data type\0"
    .ascii "Name not unique on network\0"
    .ascii "File descriptor in bad state\0"
    .ascii "Remote address changed\0"
    .ascii "Can not access a needed shared library\0"
    .ascii "Accessing a corrupted shared library\0"
    .ascii ".lib section in a.out corrupted\0"
    .ascii "Attempting to link in too many shared libraries\0"
    .ascii "Cannot exec a shared library directly\0"
    .ascii "Invalid or incomplete multibyte or wide character\0"
    .ascii "Interrupted system call should be restarted\0"
    .ascii "Streams pipe error\0"
    .ascii "Too many users\0"
    .ascii "Socket operation on non-socket\0"
    .ascii "Destination address required\0"
    .ascii "Message too long\0"
    .ascii "Protocol wrong type for socket\0"
    .ascii "Protocol not available\0"
    .ascii "Protocol not supported\0"
    .ascii "Socket type not supported\0"
    .ascii "Operation not supported\0"
    .ascii "Protocol family not supported\0"
    .ascii "Address family not supported by protocol\0"
    .ascii "Address already in use\0"
    .ascii "Cannot assign requested address\0"
    .ascii "Network is down\0"
    .ascii "Network is unreachable\0"
    .ascii "Network dropped connection on reset\0"
    .ascii "Software caused connection abort\0"
    .ascii "Connection reset by peer\0"
    .ascii "No buffer space available\0"
    .ascii "Transport endpoint is already connected\0"
    .ascii "Transport endpoint is not connected\0"
    .ascii "Cannot send after transport endpoint shutdown\0"
    .ascii "Too many references: cannot splice\0"
    .ascii "Connection timed out\0"
    .ascii "Connection refused\0"
    .ascii "Host is down\0"
    .ascii "No route to host\0"
    .ascii "Operation already in progress\0"
    .ascii "Operation now in progress\0"
    .ascii "Stale file handle\0"
    .ascii "Structure needs cleaning\0"
    .ascii "Not a XENIX named type file\0"
    .ascii "No XENIX semaphores available\0"
    .ascii "Is a named type file\0"
    .ascii "Remote I/O error\0"
    .ascii "Disk quota exceeded\0"
    .ascii "No medium found\0"
    .ascii "Wrong medium type\0"
    .ascii "Operation canceled\0"
    .ascii "Required key not available\0"
    .ascii "Key has expired\0"
    .ascii "Key has been revoked\0"
    .ascii "Key was rejected by service\0"
    .ascii "Owner died\0"
    .ascii "State not recoverable\0"
    .ascii "Operation not possible due to RF-kill\0"
    .ascii "Memory page has hardware error\0"

// Head of the per-thread records: +0 next, +8 thread pointer, +16 thread id,
// +24 error code, +32 result of the last device control call.
.section .data, align=8
error_records:
    .quad 0

.section .text, align=16

// Finds the calling thread's record, or null when it has none.
fn error_record() -> ptr {
    // mov r8, fs:[0]
    .byte 0x64, 0x4c, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    mov rax, [rip + @error_records]
.scan:
    test rax, rax
    jz .done
    cmp [rax + 8], r8
    je .done
    mov rax, [rax]
    jmp .scan
.done:
    ret
}

// Returns the calling thread's record, creating it or resetting one left by an
// earlier thread at the same address.
fn error_record_own() -> ptr {
    push rbx; push r12
    sub rsp, 8
    mov eax, 186
    syscall
    mov r12, rax
    call @error_record
    mov rbx, rax
    test rax, rax
    jnz .found
    mov edi, 112
    mov esi, 8
    call @fol_rt_alloc
    mov rbx, rax
    .byte 0x64, 0x4c, 0x8b, 0x04, 0x25, 0, 0, 0, 0
    mov [rbx + 8], r8
    mov [rbx + 16], r12
    mov rax, [rip + @error_records]
.link:
    mov [rbx], rax
    lock cmpxchg [rip + @error_records], rbx
    jne .link
.found:
    cmp [rbx + 16], r12
    je .done
    mov [rbx + 16], r12
    mov qword ptr [rbx + 24], 0
    mov qword ptr [rbx + 32], 0
    mov qword ptr [rbx + 40], 0
.done:
    mov rax, rbx
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Reads the field at a record offset, zero when this thread stored nothing.
fn error_field(offset: u64) -> i64 {
    push rbx
    mov rbx, rdi
    call @error_record
    test rax, rax
    jz .done
    mov rdx, rax
    mov eax, 186
    syscall
    cmp rax, [rdx + 16]
    mov eax, 0
    jne .done
    mov rax, [rdx + rbx]
.done:
    pop rbx
    ret
}

// Records a failure code as the calling thread's last error; returns -1.
.export fn __fol_rt_note_os_error(code: i64) -> i64 {
    push rbx
    mov rbx, rdi
    call @error_record_own
    mov [rax + 24], rbx
    mov rax, -1
    pop rbx
    ret
}

// Forgets the calling thread's last error.
.export fn __fol_rt_clear_os_error() -> void {
    sub rsp, 8
    call @error_record
    test rax, rax
    jz .done
    mov qword ptr [rax + 24], 0
.done:
    add rsp, 8
    ret
}

// Ends a hosted call: a non-negative result clears the last error and is
// returned, a failure code is recorded and becomes -1.
.export fn __fol_rt_finish(result: i64) -> i64 {
    push rbx
    mov rbx, rdi
    test rdi, rdi
    js .failed
    call @__fol_rt_clear_os_error
    mov rax, rbx
    pop rbx
    ret
.failed:
    pop rbx
    jmp @__fol_rt_note_os_error
}

.export fn __fol_rt_set_ioctl_result(result: i64) -> void {
    push rbx
    mov rbx, rdi
    call @error_record_own
    mov [rax + 32], rbx
    pop rbx
    ret
}

.export fn fol_rt_fd_ioctl_rc() -> i64 {
    sub rsp, 8
    mov edi, 32
    call @error_field
    add rsp, 8
    ret
}

// Records the last UDP peer address string for the calling thread.
.export fn __fol_rt_set_udp_peer(p: ptr, len: u64) -> void {
    push rbx; push r12; push r13
    mov r12, rdi
    mov r13, rsi
    cmp r13, 64
    jbe .capped
    mov r13d, 64
.capped:
    call @error_record_own
    mov rbx, rax
    mov [rbx + 40], r13
    test r13, r13
    jz .done
    lea rdi, [rbx + 48]
    mov rsi, r12
    mov rdx, r13
    call @__fol_rt_memcpy
.done:
    pop r13; pop r12; pop rbx
    ret
}

// Returns the peer address from the last udp_try_recv_from on this thread.
.export fn fol_rt_udp_last_peer(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    test rbx, rbx
    jz .done
    call @error_record
    test rax, rax
    jz .empty
    mov r12, rax
    mov eax, 186
    syscall
    cmp rax, [r12 + 16]
    jne .empty
    mov rdx, [r12 + 40]
    lea rsi, [r12 + 48]
    mov rdi, rbx
    call @__fol_rt_out_text
    jmp .done
.empty:
    mov rdi, rbx
    xor esi, esi
    xor edx, edx
    call @__fol_rt_out_text
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Steps over count NUL-terminated texts.
fn skip_texts(texts: ptr, count: u64) -> ptr {
    mov rax, rdi
.text:
    test rsi, rsi
    jz .done
.byte_of:
    inc rax
    cmp byte ptr [rax - 1], 0
    jne .byte_of
    dec rsi
    jmp .text
.done:
    ret
}

// Finds the kind byte and text of a runtime error code.
fn custom_error(code: i64) -> ptr {
    mov rsi, -4096
    sub rsi, rdi
    lea rdi, [rip + @custom_errors]
    sub rsp, 8
    call @skip_texts
    add rsp, 8
    ret
}

// Stable kind of the last error, zero after a success.
.export fn fol_rt_os_error_kind() -> i64 {
    sub rsp, 8
    mov edi, 24
    call @error_field
    test rax, rax
    jz .done
    mov rdi, rax
    cmp rax, -4096
    jle .custom
    neg edi
    lea rdx, [rip + @errno_kinds]
.pair:
    movzx ecx, byte ptr [rdx]
    movzx eax, byte ptr [rdx + 1]
    test ecx, ecx
    jz .done
    cmp ecx, edi
    je .done
    add rdx, 2
    jmp .pair
.custom:
    call @custom_error
    movzx eax, byte ptr [rax]
.done:
    add rsp, 8
    ret
}

// Text of the last error, empty after a success.
.export fn fol_rt_os_error(out: ptr) -> void {
    push rbx; push r12
    sub rsp, 200
    mov rbx, $out
    test rbx, rbx
    jz .done
    mov edi, 24
    call @error_field
    mov r12, rax
    mov rdi, rsp
    test rax, rax
    jz .store
    cmp rax, -4096
    jle .custom
    // "<text> (os error <number>)"
    neg r12
    cmp r12, 133
    ja .unknown
    lea rdi, [rip + @errno_texts]
    lea rsi, [r12 - 1]
    call @skip_texts
    mov rdi, rsp
    mov rsi, rax
    call @__fol_rt_fmt_str
    jmp .number
.unknown:
    lea rsi, [rip + @unknown_text]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, r12
    xor edx, edx
    call @__fol_rt_fmt_u128
.number:
    mov rdi, rax
    lea rsi, [rip + @number_open]
    call @__fol_rt_fmt_str
    mov rdi, rax
    mov rsi, r12
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov rdi, rax
    lea rsi, [rip + @number_close]
    call @__fol_rt_fmt_str
    mov rdi, rax
    jmp .store
.custom:
    mov rdi, rax
    call @custom_error
    mov rdi, rsp
    lea rsi, [rax + 1]
    call @__fol_rt_fmt_str
    mov rdi, rax
.store:
    mov rdx, rdi
    sub rdx, rsp
    mov rdi, rbx
    mov rsi, rsp
    call @__fol_rt_str_set
.done:
    add rsp, 200
    pop r12; pop rbx
    ret
}
