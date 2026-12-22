.arch x86_64
.abi sysv64

// Libraries opened at run time for C imports, one per import alias.
//
// Import: +0 next, +8 alias, +16 alias length, +24 open path or null, +32 path
//   length, +40 library handle, +48 last error or null, +56 error length.

.section .rodata, align=8
msg_nul:
    .ascii "library path contains interior NUL"
msg_failed:
    .ascii "dlopen failed\0"
msg_load:
    .ascii "fol interop fault: failed to dynamically load '\0"
msg_reason:
    .ascii "': \0"
msg_symbol:
    .ascii "fol interop fault: symbol '\0"
msg_not_found:
    .ascii "' not found in '\0"
msg_quote:
    .ascii "'\0"
newline:
    .ascii "\n\0"

.section .data, align=8
import_lock:
    .quad 0
// Thread pointer of the thread running the initializers of a library.
import_owner:
    .quad 0
imports:
    .quad 0
generation:
    .quad 0

.section .text, align=16

// Takes the import lock, which fork guards at rank 0.
fn __fol_dyn_lock() -> void {
    sub rsp, 8
    xor edi, edi
    lea rsi, [rip + @import_lock]
    lea rdx, [rip + @import_owner]
    call @__fol_rt_fork_guard
    lea rdi, [rip + @import_lock]
    add rsp, 8
    jmp @__fol_rt_lock
}

// Views a C string as valid UTF-8 through a view of __fol_rt_text.
fn __fol_dyn_text(cstr: ptr, view: ptr) -> void {
    mov rdx, $view
    xor esi, esi
.scan:
    cmp byte ptr [rdi + rsi], 0
    je .measured
    inc rsi
    jmp .scan
.measured:
    jmp @__fol_rt_text
}

// Copies a text to a fresh NUL-terminated block.
fn __fol_dyn_copy(text: ptr, len: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $text
    mov r12, $len
    lea rdi, [rsi + 1]
    mov esi, 1
    call @__fol_rt_own_alloc
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r12
    call @__fol_rt_move
    add rsp, 8
    pop r12
    pop rbx
    ret
}

fn __fol_dyn_release(text: ptr) -> void {
    test $text, $text
    jz .done
    jmp @__fol_rt_heap_free
.done:
    ret
}

// Finds the import named by a view, or null. The caller holds the lock.
fn __fol_dyn_find(alias: ptr) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    mov r12, $alias
    mov rbx, [rip + @imports]
.next:
    test rbx, rbx
    jz .done
    mov rdx, [r12 + 8]
    cmp rdx, [rbx + 16]
    jne .skip
    mov rdi, [rbx + 8]
    mov rsi, [r12]
    call @__fol_rt_memeq
    test eax, eax
    jnz .done
.skip:
    mov rbx, [rbx]
    jmp .next
.done:
    mov rax, rbx
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Opens a library for an import and returns its handle. A null path means the
// open library, or soname when there is none. On failure returns null and
// stores a copy of the error text and its length to error unless it is null.
fn __fol_dyn_open(alias: ptr, soname: ptr, len: u64, path: ptr, error: ptr) -> ptr {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 104
    mov [rsp + 96], $error
    mov r12, $soname
    mov r13, $len
    mov r15, $path
    mov rsi, rsp
    call @__fol_dyn_text
    test r15, r15
    jz .by_default
    mov rdi, r15
    lea rsi, [rsp + 24]
    call @__fol_dyn_text
    jmp .named
.by_default:
    mov rdi, r12
    mov rsi, r13
    lea rdx, [rsp + 24]
    call @__fol_rt_text
.named:
    call @__fol_dyn_lock
    mov rdi, rsp
    call @__fol_dyn_find
    mov rbx, rax
    test rax, rax
    jnz .registered
    mov edi, 64
    mov esi, 8
    call @__fol_rt_own_alloc
    mov rbx, rax
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_dyn_copy
    mov [rbx + 8], rax
    mov rax, [rsp + 8]
    mov [rbx + 16], rax
    mov rax, [rip + @imports]
    mov [rbx], rax
    mov [rip + @imports], rbx
.registered:
    // Reuse the open library unless another path is asked for.
    mov rdi, [rbx + 24]
    test rdi, rdi
    jz .load
    mov rbp, [rbx + 40]
    test r15, r15
    jz .finish
    mov rdx, [rsp + 32]
    cmp rdx, [rbx + 32]
    jne .load
    mov rsi, [rsp + 24]
    call @__fol_rt_memeq
    test eax, eax
    jnz .finish
.load:
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    xor ecx, ecx
.scan:
    cmp rcx, rsi
    jae .clean
    cmp byte ptr [rdi + rcx], 0
    je .interior
    inc rcx
    jmp .scan
.clean:
    call @__fol_dyn_copy
    mov r14, rax
    mov rdi, rax
    mov esi, 2
    // mov rcx, fs:[0]
    .byte 0x64, 0x48, 0x8b, 0x0c, 0x25, 0, 0, 0, 0
    mov [rip + @import_owner], rcx
    call @dlopen
    mov qword ptr [rip + @import_owner], 0
    mov rbp, rax
    test rax, rax
    jz .failed
    mov rdi, [rbx + 48]
    call @__fol_dyn_release
    mov qword ptr [rbx + 48], 0
    mov qword ptr [rbx + 56], 0
    mov rdi, [rbx + 24]
    call @__fol_dyn_release
    mov [rbx + 24], r14
    mov rax, [rsp + 32]
    mov [rbx + 32], rax
    mov [rbx + 40], rbp
    lock inc qword ptr [rip + @generation]
    jmp .finish
.failed:
    mov rdi, r14
    call @__fol_dyn_release
    call @dlerror
    test rax, rax
    jnz .explained
    lea rax, [rip + @msg_failed]
.explained:
    mov rdi, rax
    lea rsi, [rsp + 48]
    call @__fol_dyn_text
    mov rdi, [rbx + 48]
    call @__fol_dyn_release
    mov rdi, [rsp + 48]
    mov rsi, [rsp + 56]
    mov [rbx + 56], rsi
    call @__fol_dyn_copy
    mov [rbx + 48], rax
    lea rdi, [rsp + 48]
    call @__fol_rt_text_free
    mov r12, [rbx + 48]
    mov r13, [rbx + 56]
    jmp .report
.interior:
    xor ebp, ebp
    lea r12, [rip + @msg_nul]
    mov r13d, 34
.report:
    mov r14, [rsp + 96]
    test r14, r14
    jz .finish
    mov rdi, r12
    mov rsi, r13
    call @__fol_dyn_copy
    mov [r14], rax
    mov [r14 + 8], r13
.finish:
    lea rdi, [rip + @import_lock]
    call @__fol_rt_unlock
    mov rdi, rsp
    call @__fol_rt_text_free
    lea rdi, [rsp + 24]
    call @__fol_rt_text_free
    mov rax, rbp
    add rsp, 104
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Counts the libraries opened so far.
.export fn fol_rt_dynamic_generation() -> u64 {
    mov rax, [rip + @generation]
    ret
}

.export fn fol_rt_dynamic_load(alias: ptr, soname: ptr, len: u64, path: ptr) -> u8 {
    xor eax, eax
    test $path, $path
    jz .done
    sub rsp, 8
    xor r8d, r8d
    call @__fol_dyn_open
    add rsp, 8
    test rax, rax
    setne al
    movzx eax, al
.done:
    ret
}

.export fn fol_rt_dynamic_available(alias: ptr, soname: ptr, len: u64) -> u8 {
    sub rsp, 8
    xor ecx, ecx
    xor r8d, r8d
    call @__fol_dyn_open
    test rax, rax
    setne al
    movzx eax, al
    add rsp, 8
    ret
}

// Copies the import's last failure to open a library, or an empty text, to out.
.export fn fol_rt_dynamic_error(alias: ptr, out: ptr) -> void {
    test $out, $out
    jz .ignored
    push rbx
    sub rsp, 32
    mov rbx, $out
    mov rsi, rsp
    call @__fol_dyn_text
    call @__fol_dyn_lock
    mov rdi, rsp
    call @__fol_dyn_find
    xor esi, esi
    xor edx, edx
    test rax, rax
    jz .copy
    mov rsi, [rax + 48]
    mov rdx, [rax + 56]
.copy:
    mov rdi, rbx
    call @__fol_rt_str_set
    lea rdi, [rip + @import_lock]
    call @__fol_rt_unlock
    mov rdi, rsp
    call @__fol_rt_text_free
    add rsp, 32
    pop rbx
.ignored:
    ret
}

// Stores {generation, address} to cache unless a library was opened since the
// generation was read. Returns the address.
.export fn fol_rt_dynamic_publish(cache: ptr, generation: u64, address: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, $cache
    mov r12, $generation
    mov r13, $address
    call @__fol_dyn_lock
    cmp r12, [rip + @generation]
    jne .done
    mov [rbx + 8], r13
    mov [rbx], r12
.done:
    lea rdi, [rip + @import_lock]
    call @__fol_rt_unlock
    mov rax, r13
    pop r13; pop r12; pop rbx
    ret
}

// Writes a text to stderr with malformed UTF-8 replaced.
fn __fol_dyn_show(text: ptr, len: u64) -> void {
    sub rsp, 24
    mov rdx, rsp
    call @__fol_rt_text
    mov edi, 2
    mov rsi, [rsp]
    mov rdx, [rsp + 8]
    call @__fol_rt_write_all
    add rsp, 24
    ret
}

// Resolves a symbol in the import's library, or faults.
.export fn fol_rt_dynamic_symbol(alias: ptr, soname: ptr, len: u64, symbol: ptr) -> ptr {
    push rbx; push r12; push r13
    sub rsp, 32
    mov rbx, $symbol
    mov r12, $soname
    mov r13, $len
    xor ecx, ecx
    mov r8, rsp
    call @__fol_dyn_open
    test rax, rax
    jz .unopened
    mov rdi, rax
    mov rsi, rbx
    call @dlsym
    test rax, rax
    jz .missing
.done:
    add rsp, 32
    pop r13; pop r12; pop rbx
    ret
.unopened:
    // An attempt that catches the fault never prints the error text.
    call @__fol_rt_attempt_active
    test rax, rax
    jz .explain
    mov rdi, [rsp]
    call @__fol_dyn_release
    call @__fol_rt_attempt_abort
.explain:
    call @__fol_rt_stderr_lock
    lea rdi, [rip + @msg_load]
    call @__fol_rt_write_z
    mov rdi, r12
    mov rsi, r13
    call @__fol_dyn_show
    lea rdi, [rip + @msg_reason]
    call @__fol_rt_write_z
    mov rdi, [rsp]
    mov rsi, [rsp + 8]
    call @__fol_dyn_show
    jmp .end
.missing:
    call @__fol_rt_attempt_abort
    call @__fol_rt_stderr_lock
    lea rdi, [rip + @msg_symbol]
    call @__fol_rt_write_z
    mov rdi, rbx
    lea rsi, [rsp + 8]
    call @__fol_dyn_text
    mov edi, 2
    mov rsi, [rsp + 8]
    mov rdx, [rsp + 16]
    call @__fol_rt_write_all
    lea rdi, [rip + @msg_not_found]
    call @__fol_rt_write_z
    mov rdi, r12
    mov rsi, r13
    call @__fol_dyn_show
    lea rdi, [rip + @msg_quote]
    call @__fol_rt_write_z
.end:
    lea rdi, [rip + @newline]
    call @__fol_rt_write_z
    call @__fol_rt_stderr_unlock
    call @__fol_rt_die
    xor eax, eax
    jmp .done
}
