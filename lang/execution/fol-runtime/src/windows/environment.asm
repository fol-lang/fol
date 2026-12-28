.arch x86_64
.abi sysv64

// The environment of the C library: an array of texts NAME=value that a zero
// ends, taken from Windows on first use. Windows is told of changes too, for the
// programs that this one starts. Names are the same in capitals and without.
// The runtime holds a lock while it is here.

.section .rodata, align=8
name_environ:
    .ascii "environ\0"
name_temporary:
    .ascii "TMPDIR\0"
name_windows_temporary:
    .ascii "TEMP\0"
name_home:
    .ascii "HOME\0"
name_profile:
    .ascii "USERPROFILE\0"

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
    lea edx, [rax - 97]
    cmp edx, 25
    ja .upper
    sub eax, 32
.upper:
    lea edx, [rcx - 97]
    cmp edx, 25
    ja .compare
    sub ecx, 32
.compare:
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

// Copies the environment from Windows, without its names that start with an
// equals sign.
fn load() -> void {
    push rbx; push r12; push r13; push r14
    sub rsp, 72
    cmp qword ptr [rip + @environ], 0
    jne .done
    mov edi, 512
    mov qword ptr [rip + @room], 64
    call @take
    mov qword ptr [rax], 0
    mov [rip + @environ], rax
    call [rip + @__imp_GetEnvironmentStringsW]
    test rax, rax
    jz .done
    mov r14, rax
    mov rbx, rax
.text:
    cmp word ptr [rbx], 0
    je .last
    xor r13d, r13d
    xor r12d, r12d
    call @convert
    movsxd r12, eax
    mov rdi, r12
    call @take
    mov r13, rax
    cmp word ptr [rbx], 61
    je .skip
    call @convert
    mov rdi, r13
    call @append
.skip:
    add rbx, 2
    cmp word ptr [rbx - 2], 0
    jne .skip
    jmp .text
.last:
    mov rcx, r14
    call [rip + @__imp_FreeEnvironmentStringsW]
.done:
    add rsp, 72
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// The text rbx as UTF-8 into the r12 bytes at r13: how many bytes it needs.
fn[naked] convert() -> i32 {
    sub rsp, 72
    mov ecx, 65001
    xor edx, edx
    mov r8, rbx
    mov r9d, -1
    mov [rsp + 32], r13
    mov [rsp + 40], r12
    mov qword ptr [rsp + 48], 0
    mov qword ptr [rsp + 56], 0
    call [rip + @__imp_WideCharToMultiByte]
    add rsp, 72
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

// The value of a variable, or null. Without them, the variables for the home and
// for temporary files are those that Windows has for the same.
.export fn getenv(name: ptr) -> ptr {
    push rbx
    mov rbx, rdi
    call @find
    test rax, rax
    jnz .found
    mov rdi, rbx
    lea rsi, [rip + @name_temporary]
    call @names
    lea rdi, [rip + @name_windows_temporary]
    test eax, eax
    jnz .other
    mov rdi, rbx
    lea rsi, [rip + @name_home]
    call @names
    lea rdi, [rip + @name_profile]
    test eax, eax
    jz .done
.other:
    call @find
    test rax, rax
    jz .done
.found:
    mov rax, [rax]
.value:
    inc rax
    cmp byte ptr [rax - 1], 61
    jne .value
.done:
    pop rbx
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
    call @tell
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
    call @tell
.done:
    xor eax, eax
    pop rbx
    ret
}

// Gives a variable to Windows, or takes it away for a null value.
fn tell(name: ptr, value: ptr) -> void {
    push rbx; push r12
    sub rsp, 40
    mov r12, rsi
    call @widen
    mov rbx, rax
    xor eax, eax
    test r12, r12
    jz .set
    mov rdi, r12
    call @widen
.set:
    mov r12, rax
    mov rcx, rbx
    mov rdx, rax
    call [rip + @__imp_SetEnvironmentVariableW]
    mov rdi, rbx
    call @__fol_rt_heap_free
    test r12, r12
    jz .done
    mov rdi, r12
    call @__fol_rt_heap_free
.done:
    add rsp, 40
    pop r12; pop rbx
    ret
}

// A text as UTF-16 in new memory.
fn widen(text: ptr) -> ptr {
    push rbx; push r12; push r13
    sub rsp, 48
    mov rbx, rdi
    call @__fol_rt_zlen
    lea r13, [rax + 1]
    lea rdi, [r13 + r13]
    call @take
    mov r12, rax
    mov ecx, 65001
    xor edx, edx
    mov r8, rbx
    mov r9d, -1
    mov [rsp + 32], rax
    mov [rsp + 40], r13
    call [rip + @__imp_MultiByteToWideChar]
    mov rax, r12
    add rsp, 48
    pop r13; pop r12; pop rbx
    ret
}
