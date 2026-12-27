.arch x86_64
.abi sysv64

// Captures and callbacks of C libraries on processors without a system. All
// storage is fixed at COUNT of each, and claims hold between code and the
// interrupts that stop it.

.section .bss, align=8
// {claimed, owners, 40 bytes for what a routine captured}
blocks:
    .zero COUNT_OF_48
// {site, routine, captures} in 32 bits each, which hold every address here
loans:
    .zero COUNT_OF_12
loan_count:
    .zero 8
// {claimed, keeper, site, routine, captures} in 32 bits each
kept:
    .zero COUNT_OF_20
// The captures that running callbacks own.
running:
    .zero COUNT_OF_4
running_count:
    .zero 8

.section .text, align=16

// Claims a block for captures.
.export fn fol_rt_arc_new(size: u64, align: u64) -> ptr {
    push rbx
    push r12
    sub rsp, 8
    cmp $size, 40
    ja .full
    lea rbx, [rip + @blocks]
    mov r12d, COUNT
.next:
    mov rdi, rbx
    mov esi, 1
    call @__fol_atomic_swap
    test eax, eax
    jz .claimed
    add rbx, 48
    dec r12d
    jnz .next
.full:
    call @__fol_board_fault
    ud2
.claimed:
    mov dword ptr [rbx + 4], 1
    lea rax, [rbx + 8]
    add rsp, 8
    pop r12
    pop rbx
    ret
}

// Adds an owner to captures. None and lent ones, at odd addresses, have no count.
.export fn fol_rt_closure_retain(env: ptr) -> void {
    test $env, $env
    jz .done
    test dil, 1
    jnz .done
    sub rsp, 8
    sub rdi, 4
    mov esi, 1
    call @__fol_atomic_add
    add rsp, 8
.done:
    ret
}

// Removes an owner; the last one drops the captures and frees the block.
.export fn fol_rt_closure_drop(env: ptr) -> void {
    push rbx
    mov rbx, $env
    test rbx, rbx
    jz .done
    test bl, 1
    jnz .done
    lea rdi, [rbx - 4]
    mov esi, -1
    call @__fol_atomic_add
    cmp eax, 1
    jne .done
    mov rax, [rbx]
    test rax, rax
    jz .free
    mov rdi, rbx
    call rax
.free:
    lea rdi, [rbx - 8]
    xor esi, esi
    call @__fol_atomic_swap
.done:
    pop rbx
    ret
}

// Lends a routine to a call site until the matching leave.
.export fn fol_rt_callback_enter(site: ptr, closure: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $site
    mov r12, $closure
    lea rdi, [rip + @loan_count]
    mov esi, 1
    call @__fol_atomic_add
    cmp eax, COUNT
    jae .full
    mov eax, eax
    lea rcx, [rax + rax*2]
    lea rdx, [rip + @loans]
    lea rcx, [rdx + rcx*4]
    mov [rcx], ebx
    mov rax, [r12]
    mov [rcx + 4], eax
    mov rax, [r12 + 8]
    mov [rcx + 8], eax
    add rsp, 8
    pop r12
    pop rbx
    ret
.full:
    call @__fol_board_fault
    ud2
}

// Ends the newest count loans.
.export fn fol_rt_callback_leave(count: u64) -> void {
    sub rsp, 8
    xor esi, esi
    sub esi, edi
    lea rdi, [rip + @loan_count]
    call @__fol_atomic_add
    add rsp, 8
    ret
}

// Finds what a keeper keeps for a site, or for all sites if that is zero.
fn find_kept(keeper: ptr, site: ptr) -> ptr {
    lea rax, [rip + @kept]
    mov ecx, COUNT
.next:
    cmp [rax + 4], edi
    jne .other
    test esi, esi
    jz .done
    cmp [rax + 8], esi
    je .done
.other:
    add rax, 20
    dec ecx
    jnz .next
    xor eax, eax
.done:
    ret
}

// Gives up one kept routine.
fn give_up(entry: ptr) -> void {
    push rbx
    mov rbx, $entry
    mov dword ptr [rbx + 4], 0
    mov edi, [rbx + 16]
    call @fol_rt_closure_drop
    mov rdi, rbx
    xor esi, esi
    call @__fol_atomic_swap
    pop rbx
    ret
}

// Keeps a routine for a keeper in place of the one it kept at the site.
.export fn fol_rt_callback_keep(keeper: ptr, site: ptr, closure: ptr) -> void {
    push rbx
    push r12
    push r13
    push r14
    sub rsp, 8
    mov rbx, $keeper
    mov r12, $site
    mov r13, $closure
    test rbx, rbx
    jz .full
    mov rdi, [r13 + 8]
    call @fol_rt_closure_retain
    mov rdi, rbx
    mov rsi, r12
    call @find_kept
    test rax, rax
    jz .claim
    mov rdi, rax
    call @give_up
.claim:
    lea r14, [rip + @kept]
.next:
    mov rdi, r14
    mov esi, 1
    call @__fol_atomic_swap
    test eax, eax
    jz .claimed
    add r14, 20
    lea rax, [rip + @kept]
    add rax, COUNT_OF_20
    cmp r14, rax
    jb .next
.full:
    call @__fol_board_fault
    ud2
.claimed:
    mov [r14 + 8], r12d
    mov rax, [r13]
    mov [r14 + 12], eax
    mov rax, [r13 + 8]
    mov [r14 + 16], eax
    mov [r14 + 4], ebx
    add rsp, 8
    pop r14
    pop r13
    pop r12
    pop rbx
    ret
}

// Gives up all that a keeper keeps.
.export fn fol_rt_callback_release(keeper: ptr) -> void {
    push rbx
    mov rbx, $keeper
    test rbx, rbx
    jz .done
.next:
    mov rdi, rbx
    xor esi, esi
    call @find_kept
    test rax, rax
    jz .done
    mov rdi, rax
    call @give_up
    jmp .next
.done:
    pop rbx
    ret
}

// Copies the routine that C calls to out. Kind 0 is lent without a context, 1 lent
// with one that must not be null, 2 kept under the context.
.export fn fol_rt_callback_begin(kind: u64, context: ptr, site: ptr, symbol: ptr, symbol_len: u64, out: ptr) -> void {
    push rbx
    push r12
    sub rsp, 8
    mov rbx, $out
    cmp $kind, 2
    je .kept
    test $kind, $kind
    jz .search
    test $context, $context
    jz .refuse
.search:
    mov ecx, [rip + @loan_count]
    lea rax, [rcx + rcx*2]
    lea r8, [rip + @loans]
    lea rax, [r8 + rax*4]
.loan:
    test ecx, ecx
    jz .refuse
    sub rax, 12
    dec ecx
    cmp [rax], edx
    jne .loan
    mov ecx, [rax + 4]
    mov [rbx], rcx
    mov ecx, [rax + 8]
    mov [rbx + 8], rcx
    xor r12d, r12d
    jmp .note
.kept:
    mov rdi, $context
    mov rsi, $site
    call @find_kept
    test rax, rax
    jz .refuse
    mov ecx, [rax + 12]
    mov [rbx], rcx
    mov r12d, [rax + 16]
    mov [rbx + 8], r12
    mov rdi, r12
    call @fol_rt_closure_retain
.note:
    lea rdi, [rip + @running_count]
    mov esi, 1
    call @__fol_atomic_add
    cmp eax, COUNT
    jae .refuse
    mov eax, eax
    lea rcx, [rip + @running]
    mov [rcx + rax*4], r12d
    add rsp, 8
    pop r12
    pop rbx
    ret
.refuse:
    call @__fol_board_fault
    ud2
}

// Ends the innermost running callback.
.export fn fol_rt_callback_end() -> void {
    push rbx
    mov eax, [rip + @running_count]
    dec eax
    lea rcx, [rip + @running]
    mov ebx, [rcx + rax*4]
    lea rdi, [rip + @running_count]
    mov esi, -1
    call @__fol_atomic_add
    mov rdi, rbx
    call @fol_rt_closure_drop
    pop rbx
    ret
}
