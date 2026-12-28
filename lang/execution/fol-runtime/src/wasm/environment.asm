.arch x86_64
.abi sysv64

// The environment of the C library: an array of texts NAME=value that a zero
// ends, taken from the host on first use. The runtime holds a lock while it is
// here.

.section .rodata, align=8
name_environ:
    .ascii "environ\0"

.section .bss, align=8
environ:
    .zero 8
// How many texts the array holds, and has room for.
count:
    .zero 8
room:
    .zero 8

.section .text, align=16

// The address of the only variable of the C library that the runtime looks for.
.export fn dlsym(library: ptr, name: ptr) -> ptr {
    sub rsp, 8
    mov rdi, rsi
    lea rsi, [rip + @name_environ]
    call @names
    test eax, eax
    jz .none
    call @load
    lea rax, [rip + @environ]
    jmp .done
.none:
    xor eax, eax
.done:
    add rsp, 8
    ret
}

// Whether two texts are one name, up to a zero or an equals sign.
fn names(one: ptr, other: ptr) -> u64 {
.next:
    movzx eax, byte ptr [rdi]
    movzx ecx, byte ptr [rsi]
    cmp eax, 61
    jne .one
    xor eax, eax
.one:
    cmp ecx, 61
    jne .both
    xor ecx, ecx
.both:
    cmp eax, ecx
    jne .differ
    inc rdi
    inc rsi
    test eax, eax
    jnz .next
    mov eax, 1
    ret
.differ:
    xor eax, eax
    ret
}

// Memory that is never given back.
fn[naked] take(size: u64) -> ptr {
    mov esi, 8
    xor edx, edx
    jmp @__fol_rt_heap_alloc
}

// Appends a text to the array.
fn append(text: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov rax, [rip + @count]
    inc rax
    cmp rax, [rip + @room]
    jb .fits
    lea rdi, [rax + rax + 64]
    mov [rip + @room], rdi
    shl rdi, 3
    call @take
    mov r12, rax
    mov rdi, rax
    mov rsi, [rip + @environ]
    mov rdx, [rip + @count]
    shl rdx, 3
    call @__fol_rt_memcpy
    mov [rip + @environ], r12
.fits:
    mov rcx, [rip + @environ]
    mov rax, [rip + @count]
    mov [rcx + rax*8], rbx
    mov qword ptr [rcx + rax*8 + 8], 0
    inc qword ptr [rip + @count]
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Copies the environment from the host.
fn load() -> void {
    push rbx; push r12; push r13
    sub rsp, 16
    cmp qword ptr [rip + @environ], 0
    jne .done
    mov edi, 512
    mov qword ptr [rip + @room], 64
    call @take
    mov qword ptr [rax], 0
    mov [rip + @environ], rax
    mov rdi, rsp
    lea rsi, [rsp + 8]
    call @__wasi_environ_sizes_get
    test eax, eax
    jnz .done
    mov ebx, [rsp]
    mov rdi, rsp
    call @__fol_wasm_texts
    mov r12, rax
    mov rdi, rax
    lea rsi, [rax + rbx*8 + 8]
    call @__wasi_environ_get
    test eax, eax
    jnz .done
    mov rdi, r12
    mov rsi, rbx
    call @__fol_wasm_spread
.text:
    mov rdi, [r12]
    test rdi, rdi
    jz .done
    call @append
    add r12, 8
    jmp .text
.done:
    add rsp, 16
    pop r13; pop r12; pop rbx
    ret
}

// The place of a variable in the array, or null.
fn find(name: ptr) -> ptr {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    call @load
    mov r12, [rip + @environ]
.next:
    mov rsi, [r12]
    xor eax, eax
    test rsi, rsi
    jz .done
    mov rdi, rbx
    call @names
    test eax, eax
    jnz .found
    add r12, 8
    jmp .next
.found:
    mov rax, r12
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// The value of a variable, or null.
.export fn getenv(name: ptr) -> ptr {
    sub rsp, 8
    call @find
    test rax, rax
    jz .done
    mov rax, [rax]
.value:
    inc rax
    cmp byte ptr [rax - 1], 61
    jne .value
.done:
    add rsp, 8
    ret
}

// setenv(name, value, replace)
.export fn setenv(name: ptr, value: ptr, replace: i32) -> i32 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    call @find
    mov r15, rax
    mov rdi, rbx
    call @__fol_rt_zlen
    mov r13, rax
    mov rdi, r12
    call @__fol_rt_zlen
    lea r14, [rax + 1]
    lea rdi, [r13 + r14 + 1]
    call @take
    push rax
    sub rsp, 8
    mov rdi, rax
    mov rsi, rbx
    mov rdx, r13
    call @__fol_rt_memcpy
    mov rdi, [rsp + 8]
    mov byte ptr [rdi + r13], 61
    lea rdi, [rdi + r13 + 1]
    mov rsi, r12
    mov rdx, r14
    call @__fol_rt_memcpy
    mov rdi, rbx
    mov rsi, r12
    add rsp, 8
    pop rdi
    test r15, r15
    jz .new
    mov [r15], rdi
    jmp .done
.new:
    call @append
.done:
    xor eax, eax
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn unsetenv(name: ptr) -> i32 {
    push rbx
    mov rbx, rdi
    call @find
    test rax, rax
    jz .done
.shift:
    mov rcx, [rax + 8]
    mov [rax], rcx
    add rax, 8
    test rcx, rcx
    jnz .shift
    dec qword ptr [rip + @count]
    mov rdi, rbx
    xor esi, esi
.done:
    xor eax, eax
    pop rbx
    ret
}

