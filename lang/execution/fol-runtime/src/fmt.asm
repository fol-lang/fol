.arch x86_64
.abi sysv64

// Integer formatting, terminal output and fault reporting.

.section .rodata, align=8
msg_prefix:
    .ascii "fol runtime fault: "
    .byte 0
msg_plain_panic:
    .ascii "fol runtime fault: panic"
    .byte 0
msg_bounds:
    .ascii "fol runtime fault: index out of bounds: the len is "
    .byte 0
msg_unwrap:
    .ascii "fol runtime fault: attempted to unwrap nil shell"
    .byte 0
msg_unwrap_opt:
    .ascii "fol runtime fault: attempted to unwrap nil optional shell"
    .byte 0
msg_unwrap_err:
    .ascii "fol runtime fault: attempted to unwrap nil error shell"
    .byte 0
msg_assert:
    .ascii "fol runtime fault: assertion failed"
    .byte 0
msg_assert_with:
    .ascii "fol runtime fault: assertion failed: "
    .byte 0
msg_null_handle:
    .ascii "fol runtime fault: foreign handle producer returned null"
    .byte 0
text_true:
    .ascii "true"
    .byte 0
text_false:
    .ascii "false"
    .byte 0
text_newline:
    .byte 10

.section .bss, align=16
// The thread whose standard output is collected for a panic, by its pointer.
.export .sym __fol_rt_capture_owner
    .zero 8
.export .sym __fol_rt_captured
    .zero 16

.section .text, align=16

// Writes decimal digits backward so the last one lands before end; returns the
// first digit. Clobbers only rax, rdx, rsi, r8 and r9.
.export fn __fol_rt_u64_digits(v: u64, end: ptr) -> ptr {
    mov r8, rdi
    mov r9, 0xcccccccccccccccd
.digit:
    mov rax, r8
    mul r9
    shr rdx, 3
    lea rax, [rdx + rdx*4]
    add rax, rax
    sub r8, rax
    add r8d, 48
    dec rsi
    mov byte ptr [rsi], r8b
    mov r8, rdx
    test rdx, rdx
    jnz .digit
    mov rax, rsi
    ret
}

.export fn __fol_rt_i64_digits(v: i64, end: ptr) -> ptr {
    test rdi, rdi
    js .negative
    jmp @__fol_rt_u64_digits
.negative:
    sub rsp, 8
    neg rdi
    call @__fol_rt_u64_digits
    dec rax
    mov byte ptr [rax], 45
    add rsp, 8
    ret
}

// 128-bit counterpart: peels 19-digit groups until the rest fits 64 bits.
.export fn __fol_rt_u128_digits(lo: u64, hi: u64, end: ptr) -> ptr {
    mov r8, rdi
    mov r9, rsi
    mov r10, rdx
    mov r11, 10000000000000000000
    mov esi, 10
.group:
    test r9, r9
    jz .last
    xor edx, edx
    mov rax, r9
    div r11
    mov r9, rax
    mov rax, r8
    div r11
    mov r8, rax
    mov rax, rdx
    mov ecx, 19
.digit:
    xor edx, edx
    div rsi
    add edx, 48
    dec r10
    mov byte ptr [r10], dl
    dec ecx
    jnz .digit
    jmp .group
.last:
    mov rdi, r8
    mov rsi, r10
    jmp @__fol_rt_u64_digits
}

.export fn __fol_rt_i128_digits(lo: u64, hi: u64, end: ptr) -> ptr {
    test rsi, rsi
    js .negative
    jmp @__fol_rt_u128_digits
.negative:
    sub rsp, 8
    neg rdi
    adc rsi, 0
    neg rsi
    call @__fol_rt_u128_digits
    dec rax
    mov byte ptr [rax], 45
    add rsp, 8
    ret
}

// Reports prefix (NUL-terminated) followed by p[0..len] on stderr and ends the
// process, or unwinds an attempt. Every fault in the runtime leaves through here.
.export fn __fol_rt_fault_text(prefix: ptr, p: ptr, len: u64) -> void {
    push rbx
    push r12
    push r13
    mov r13, rdi
    mov rbx, rsi
    mov r12, rdx
    call @__fol_rt_attempt_abort
    mov rdi, r13
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_report
    call @__fol_rt_die
    pop r13
    pop r12
    pop rbx
    ret
}

// Output channel: 0 = stdout line, 1 = stdout, 2 = stderr line.
fn emit(channel: i32, p: ptr, len: u64) -> void {
    cmp edi, 1
    je .raw
    mov eax, 1
    test edi, edi
    cmovz edi, eax
    jmp @__fol_rt_write_line
.raw:
    cmp qword ptr [rip + @__fol_rt_capture_owner], 0
    jne .capture
.print:
    jmp @__fol_rt_write_fd
.capture:
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    cmp rcx, [rip + @__fol_rt_capture_owner]
    jne .print
    push rbx
    mov rcx, rdx
    mov rdx, rsi
    mov rdi, [rip + @__fol_rt_captured]
    mov rsi, [rip + @__fol_rt_captured + 8]
    mov rbx, rdi
    lea r8, [rip + @__fol_rt_captured]
    call @fol_rt_str_concat
    mov rdi, rbx
    call @fol_rt_str_release
    pop rbx
    ret
}

// Collects what the calling thread prints for fol_rt_panic_captured. Other
// threads wait for their turn.
.export fn fol_rt_panic_capture() -> void {
    sub rsp, 8
    call @__fol_rt_fork_register
    add rsp, 8
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
.claim:
    xor eax, eax
    lock cmpxchg [rip + @__fol_rt_capture_owner], rcx
    je .claimed
    pause
    jmp .claim
.claimed:
    ret
}

// Moves the collected text to out and lets other threads collect.
fn take_captured(out: ptr) -> void {
    movdqu xmm0, [rip + @__fol_rt_captured]
    movdqu [$out], xmm0
    xor eax, eax
    mov [rip + @__fol_rt_captured], rax
    mov [rip + @__fol_rt_captured + 8], rax
    mov [rip + @__fol_rt_capture_owner], rax
    ret
}

// Prints the collected text as a line on stderr.
.export fn fol_rt_eprintln_captured() -> void {
    sub rsp, 24
    mov rdi, rsp
    call @take_captured
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @fol_rt_eprintln_str
    mov rdi, [rsp]
    call @fol_rt_str_release
    add rsp, 24
    ret
}

// Panics with the collected text.
.export fn fol_rt_panic_captured() -> void {
    sub rsp, 24
    mov rdi, rsp
    call @take_captured
    // An attempt drops the text instead of reporting it.
    call @__fol_rt_attempt_active
    test rax, rax
    jz .report
    mov rdi, [rsp]
    call @fol_rt_str_release
    call @__fol_rt_attempt_abort
.report:
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @fol_rt_panic_msg
    add rsp, 24
    ret
}

fn show_i64(v: i64, channel: i32) -> void {
    push rbx
    sub rsp, 32
    mov ebx, esi
    lea rsi, [rsp + 32]
    call @__fol_rt_i64_digits
    mov edi, ebx
    mov rsi, rax
    lea rdx, [rsp + 32]
    sub rdx, rax
    call @emit
    add rsp, 32
    pop rbx
    ret
}

fn show_u64(v: u64, channel: i32) -> void {
    mov edx, esi
    xor esi, esi
    jmp @show_u128
}

fn show_i128(lo: u64, hi: u64, channel: i32) -> void {
    push rbx
    sub rsp, 48
    mov ebx, edx
    lea rdx, [rsp + 48]
    call @__fol_rt_i128_digits
    mov edi, ebx
    mov rsi, rax
    lea rdx, [rsp + 48]
    sub rdx, rax
    call @emit
    add rsp, 48
    pop rbx
    ret
}

fn show_u128(lo: u64, hi: u64, channel: i32) -> void {
    push rbx
    sub rsp, 48
    mov ebx, edx
    lea rdx, [rsp + 48]
    call @__fol_rt_u128_digits
    mov edi, ebx
    mov rsi, rax
    lea rdx, [rsp + 48]
    sub rdx, rax
    call @emit
    add rsp, 48
    pop rbx
    ret
}

fn show_bool(v: u8, channel: i32) -> void {
    mov eax, edi
    mov edi, esi
    lea rsi, [rip + @text_true]
    mov edx, 4
    test al, al
    jnz .emit
    lea rsi, [rip + @text_false]
    mov edx, 5
.emit:
    jmp @emit
}

fn show_char(c: u32, channel: i32) -> void {
    push rbx
    sub rsp, 16
    mov ebx, esi
    call @__fol_rt_decode_char
    mov edi, eax
    mov rsi, rsp
    call @__fol_rt_utf8_encode
    mov edi, ebx
    mov rsi, rsp
    mov rdx, rax
    call @emit
    add rsp, 16
    pop rbx
    ret
}

fn show_f64(bits: u64, channel: i32) -> void {
    push rbx
    sub rsp, 512
    mov ebx, esi
    mov rsi, rsp
    call @__fol_rt_fmt_f64
    mov edi, ebx
    mov rsi, rsp
    mov rdx, rax
    call @emit
    add rsp, 512
    pop rbx
    ret
}

fn show_f32(bits: u32, channel: i32) -> void {
    push rbx
    sub rsp, 512
    mov ebx, esi
    mov rsi, rsp
    call @__fol_rt_fmt_f32
    mov edi, ebx
    mov rsi, rsp
    mov rdx, rax
    call @emit
    add rsp, 512
    pop rbx
    ret
}

fn show_str(p: ptr, len: u64, channel: i32) -> void {
    push rbx
    mov ebx, edx
    call @__fol_rt_slice_len
    mov rsi, rdi
    mov rdx, rax
    mov edi, ebx
    pop rbx
    jmp @emit
}

.export fn fol_rt_echo_i64(v: i64) -> void {
    mov esi, 0
    jmp @show_i64
}

.export fn fol_rt_echo_u64(v: u64) -> void {
    mov esi, 0
    jmp @show_u64
}

.export fn fol_rt_echo_i128(lo: u64, hi: u64) -> void {
    mov edx, 0
    jmp @show_i128
}

.export fn fol_rt_echo_u128(lo: u64, hi: u64) -> void {
    mov edx, 0
    jmp @show_u128
}

.export fn fol_rt_echo_bool(v: u8) -> void {
    mov esi, 0
    jmp @show_bool
}

.export fn fol_rt_echo_char(v: u32) -> void {
    mov esi, 0
    jmp @show_char
}

.export fn fol_rt_echo_f64(v: f64) -> void {
    movq rdi, xmm0
    mov esi, 0
    jmp @show_f64
}

.export fn fol_rt_echo_f32(v: f32) -> void {
    movd edi, xmm0
    mov esi, 0
    jmp @show_f32
}

.export fn fol_rt_echo_str(p: ptr, len: u64) -> void {
    mov edx, 0
    jmp @show_str
}

.export fn fol_rt_write_i64(v: i64) -> void {
    mov esi, 1
    jmp @show_i64
}

.export fn fol_rt_write_u64(v: u64) -> void {
    mov esi, 1
    jmp @show_u64
}

.export fn fol_rt_write_i128(lo: u64, hi: u64) -> void {
    mov edx, 1
    jmp @show_i128
}

.export fn fol_rt_write_u128(lo: u64, hi: u64) -> void {
    mov edx, 1
    jmp @show_u128
}

.export fn fol_rt_write_bool(v: u8) -> void {
    mov esi, 1
    jmp @show_bool
}

.export fn fol_rt_write_char(v: u32) -> void {
    mov esi, 1
    jmp @show_char
}

.export fn fol_rt_write_f64(v: f64) -> void {
    movq rdi, xmm0
    mov esi, 1
    jmp @show_f64
}

.export fn fol_rt_write_f32(v: f32) -> void {
    movd edi, xmm0
    mov esi, 1
    jmp @show_f32
}

.export fn fol_rt_write_str(p: ptr, len: u64) -> void {
    mov edx, 1
    jmp @show_str
}

.export fn fol_rt_eprintln_i64(v: i64) -> void {
    mov esi, 2
    jmp @show_i64
}

.export fn fol_rt_eprintln_u64(v: u64) -> void {
    mov esi, 2
    jmp @show_u64
}

.export fn fol_rt_eprintln_i128(lo: u64, hi: u64) -> void {
    mov edx, 2
    jmp @show_i128
}

.export fn fol_rt_eprintln_u128(lo: u64, hi: u64) -> void {
    mov edx, 2
    jmp @show_u128
}

.export fn fol_rt_eprintln_bool(v: u8) -> void {
    mov esi, 2
    jmp @show_bool
}

.export fn fol_rt_eprintln_char(v: u32) -> void {
    mov esi, 2
    jmp @show_char
}

.export fn fol_rt_eprintln_f64(v: f64) -> void {
    movq rdi, xmm0
    mov esi, 2
    jmp @show_f64
}

.export fn fol_rt_eprintln_f32(v: f32) -> void {
    movd edi, xmm0
    mov esi, 2
    jmp @show_f32
}

.export fn fol_rt_eprintln_str(p: ptr, len: u64) -> void {
    mov edx, 2
    jmp @show_str
}

.export fn fol_rt_write_err_str(p: ptr, len: u64) -> void {
    sub rsp, 8
    call @__fol_rt_slice_len
    mov rsi, rdi
    mov rdx, rax
    mov edi, 2
    add rsp, 8
    jmp @__fol_rt_write_fd
}

.export fn fol_rt_write_lit(p: ptr, len: u64) -> void {
    jmp @fol_rt_write_str
}

.export fn fol_rt_write_newline() -> void {
    mov edi, 1
    lea rsi, [rip + @text_newline]
    mov edx, 1
    jmp @emit
}

.export fn fol_rt_int_to_str(v: i64, out: ptr) -> void {
    push rbx
    sub rsp, 32
    mov rbx, rsi
    test rsi, rsi
    jz .done
    lea rsi, [rsp + 32]
    call @__fol_rt_i64_digits
    mov rdi, rbx
    mov rsi, rax
    lea rdx, [rsp + 32]
    sub rdx, rax
    call @__fol_rt_str_set
.done:
    add rsp, 32
    pop rbx
    ret
}

// A message that already carries the fault prefix is reported unchanged.
.export fn fol_rt_panic_msg(p: ptr, len: u64) -> void {
    sub rsp, 40
    mov rdx, rsp
    call @__fol_rt_text
    lea rdi, [rip + @msg_plain_panic]
    cmp qword ptr [rsp + 8], 0
    je .report
    lea rdi, [rip + @msg_prefix]
    cmp qword ptr [rsp + 8], 18
    jb .report
    mov rsi, [rsp]
    mov edx, 18
    call @__fol_rt_memeq
    lea rdi, [rip + @msg_prefix]
    test eax, eax
    jz .report
    add rdi, 19
.report:
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_fault_text
    add rsp, 40
    ret
}

.export fn fol_rt_assert_fail(p: ptr, len: u64) -> void {
    sub rsp, 40
    mov rdx, rsp
    call @__fol_rt_text
    lea rdi, [rip + @msg_assert]
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    test rdx, rdx
    jz .report
    lea rdi, [rip + @msg_assert_with]
.report:
    call @__fol_rt_fault_text
    add rsp, 40
    ret
}

.export fn fol_rt_panic_u64(v: u64) -> void {
    xor esi, esi
    jmp @fol_rt_panic_u128
}

.export fn fol_rt_panic_i128(lo: u64, hi: u64) -> void {
    sub rsp, 56
    lea rdx, [rsp + 48]
    call @__fol_rt_i128_digits
    lea rdi, [rip + @msg_prefix]
    mov rsi, rax
    lea rdx, [rsp + 48]
    sub rdx, rax
    call @__fol_rt_fault_text
    add rsp, 56
    ret
}

.export fn fol_rt_panic_u128(lo: u64, hi: u64) -> void {
    sub rsp, 56
    lea rdx, [rsp + 48]
    call @__fol_rt_u128_digits
    lea rdi, [rip + @msg_prefix]
    mov rsi, rax
    lea rdx, [rsp + 48]
    sub rdx, rax
    call @__fol_rt_fault_text
    add rsp, 56
    ret
}

.export fn fol_rt_panic_bounds(idx: i64, len: i64) -> void {
    mov rdx, rdi
    lea rdi, [rip + @msg_bounds]
    jmp @__fol_rt_fault_index
}

.export fn fol_rt_panic_unwrap() -> void {
    lea rdi, [rip + @msg_unwrap]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_unwrap_opt() -> void {
    lea rdi, [rip + @msg_unwrap_opt]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_unwrap_err() -> void {
    lea rdi, [rip + @msg_unwrap_err]
    jmp @__fol_rt_fault
}

.export fn fol_rt_panic_null_foreign_handle() -> void {
    lea rdi, [rip + @msg_null_handle]
    jmp @__fol_rt_fault
}
