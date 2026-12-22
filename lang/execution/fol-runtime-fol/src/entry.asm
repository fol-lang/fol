.arch x86_64
.abi sysv64

// Parsers for the command-line arguments bound to entry parameters. Each works
// on a frame: +0 argument index, +8 type name, +16 type name length, +24 raw
// argument, +32 raw length, +40 text pointer and length.

.section .rodata, align=8
msg_missing:
    .ascii "fol: missing command-line argument #\0"
msg_for_type:
    .ascii " for entry parameter of type \0"
msg_argument:
    .ascii "fol: command-line argument #\0"
msg_not_valid:
    .ascii " is not a valid \0"
msg_colon:
    .ascii ": \0"
backquote:
    .byte 96, 0
line_end:
    .byte 96, 10, 0
type_int:
    .ascii "int\0"
type_u64:
    .ascii "u64\0"
type_f32:
    .ascii "f32\0"
type_flt:
    .ascii "flt\0"
type_bol:
    .ascii "bol\0"
type_chr:
    .ascii "chr\0"
type_str:
    .ascii "str\0"
type_i128:
    .ascii "i128\0"
type_u128:
    .ascii "u128\0"
// Accepted boolean words in 8-byte cells: four true, then four false.
bool_words:
    .ascii "true\0\0\0\0"
    .ascii "1\0\0\0\0\0\0\0"
    .ascii "yes\0\0\0\0\0"
    .ascii "on\0\0\0\0\0\0"
    .ascii "false\0\0\0"
    .ascii "0\0\0\0\0\0\0\0"
    .ascii "no\0\0\0\0\0\0"
    .ascii "off\0\0\0\0\0"

.section .text, align=16

fn __fol_zlen(text: ptr) -> u64 {
    xor eax, eax
.scan:
    cmp byte ptr [rdi + rax], 0
    je .done
    inc rax
    jmp .scan
.done:
    ret
}

// Fills a frame whose index and name are set. An empty name becomes the
// default, and a missing argument reports usage and exits.
fn __fol_entry_load(frame: ptr, default_name: ptr) -> void {
    push rbx
    mov rbx, $frame
    cmp qword ptr [rbx + 8], 0
    je .default
    cmp qword ptr [rbx + 16], 0
    jne .named
.default:
    mov [rbx + 8], $default_name
    mov rdi, $default_name
    call @__fol_zlen
    mov [rbx + 16], rax
.named:
    mov rdi, [rbx]
    inc rdi
    jz .missing
    call @__fol_rt_arg
    test rax, rax
    jz .missing
    mov [rbx + 24], rax
    mov rdi, rax
    call @__fol_zlen
    mov [rbx + 32], rax
.done:
    pop rbx
    ret
.missing:
    lea rdi, [rip + @msg_missing]
    lea rsi, [rip + @msg_for_type]
    mov rdx, rbx
    call @__fol_entry_blame
    call @__fol_entry_leave
    jmp .done
}

// Completes the usage line with a closing quote and exits.
fn __fol_entry_leave() -> void {
    sub rsp, 8
    lea rdi, [rip + @line_end]
    call @__fol_entry_put
    call @__fol_rt_stderr_unlock
    mov edi, 2
    call @__fol_rt_exit
    add rsp, 8
    ret
}

fn __fol_entry_put(text: ptr) -> void {
    push rbx
    mov rbx, $text
    call @__fol_zlen
    mov rdi, 2
    mov rsi, rbx
    mov rdx, rax
    call @__fol_rt_write_all
    pop rbx
    ret
}

// Takes standard error and writes the opening text, the argument number, the
// relation text and the quoted type name without its closing quote.
fn __fol_entry_blame(open: ptr, relation: ptr, frame: ptr) -> void {
    push rbx; push r12
    sub rsp, 56
    mov rbx, $frame
    mov r12, $relation
    mov [rsp + 48], rdi
    call @__fol_rt_stderr_lock
    mov rdi, [rsp + 48]
    call @__fol_entry_put
    mov rsi, [rbx]
    add rsi, 1
    sbb rsi, 0
    mov rdi, rsp
    xor edx, edx
    call @__fol_rt_fmt_u128
    mov byte ptr [rax], 0
    mov rdi, rsp
    call @__fol_entry_put
    mov rdi, r12
    call @__fol_entry_put
    lea rdi, [rip + @backquote]
    call @__fol_entry_put
    mov rdi, 2
    mov rsi, [rbx + 8]
    mov rdx, [rbx + 16]
    call @__fol_rt_write_all
    add rsp, 56
    pop r12; pop rbx
    ret
}

// Reports an argument that does not parse and exits with the usage status.
fn __fol_entry_invalid(frame: ptr) -> void {
    push rbx
    mov rbx, $frame
    mov rdi, [rbx + 24]
    lea rsi, [rbx + 40]
    call @fol_rt_str_from_cstr
    lea rdi, [rip + @msg_argument]
    lea rsi, [rip + @msg_not_valid]
    mov rdx, rbx
    call @__fol_entry_blame
    lea rdi, [rip + @backquote]
    call @__fol_entry_put
    lea rdi, [rip + @msg_colon]
    call @__fol_entry_put
    lea rdi, [rip + @backquote]
    call @__fol_entry_put
    mov rdi, 2
    mov rsi, [rbx + 40]
    mov rdx, [rbx + 48]
    call @__fol_rt_write_all
    call @__fol_entry_leave
    pop rbx
    ret
}

// Parses the frame's argument as a decimal integer into rax, rdx. rcx is one
// when it is valid and fits 128 bits.
fn __fol_entry_int(frame: ptr, signed: u64) -> u64 {
    push rbx; push r12; push r13; push r14; push r15
    mov r8, [rdi + 24]
    mov r9, [rdi + 32]
    mov r15, $signed
    xor r12d, r12d
    xor r13d, r13d
    xor r14d, r14d
    test r9, r9
    jz .invalid
    mov al, byte ptr [r8]
    cmp al, 43
    je .sign
    cmp al, 45
    jne .digits
    test r15, r15
    jz .invalid
    mov r14d, 1
.sign:
    inc r8
    dec r9
    jz .invalid
.digits:
    movzx ebx, byte ptr [r8]
    sub ebx, 48
    cmp ebx, 9
    ja .invalid
    mov r10d, 10
    mov rax, r13
    mul r10
    jc .invalid
    mov r13, rax
    mov rax, r12
    mul r10
    add r13, rdx
    jc .invalid
    add rax, rbx
    adc r13, 0
    jc .invalid
    mov r12, rax
    inc r8
    dec r9
    jnz .digits
    test r15, r15
    jz .valid
    test r14, r14
    jnz .negate
    test r13, r13
    js .invalid
    jmp .valid
.negate:
    // A zero stays valid although its negation is not negative.
    mov rax, r12
    or rax, r13
    jz .valid
    neg r12
    adc r13, 0
    neg r13
    jns .invalid
.valid:
    mov rax, r12
    mov rdx, r13
    mov ecx, 1
    jmp .done
.invalid:
    xor eax, eax
    xor edx, edx
    xor ecx, ecx
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

.export fn fol_rt_entry_arg_i64(index: u64, min: i64, max: i64, name: ptr, name_len: u64) -> i64 {
    push rbx; push r12
    sub rsp, 72
    mov [rsp], $index
    mov rbx, $min
    mov r12, $max
    mov [rsp + 8], $name
    mov [rsp + 16], $name_len
    mov rdi, rsp
    lea rsi, [rip + @type_int]
    call @__fol_entry_load
    mov rdi, rsp
    mov esi, 1
    call @__fol_entry_int
    test ecx, ecx
    jz .invalid
    mov rcx, rax
    sar rcx, 63
    cmp rcx, rdx
    jne .invalid
    cmp rax, rbx
    jl .invalid
    cmp rax, r12
    jg .invalid
.done:
    add rsp, 72
    pop r12; pop rbx
    ret
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    jmp .done
}

.export fn fol_rt_entry_arg_u64(index: u64, max: u64, name: ptr, name_len: u64) -> u64 {
    push rbx
    sub rsp, 64
    mov [rsp], $index
    mov rbx, $max
    mov [rsp + 8], $name
    mov [rsp + 16], $name_len
    mov rdi, rsp
    lea rsi, [rip + @type_u64]
    call @__fol_entry_load
    mov rdi, rsp
    xor esi, esi
    call @__fol_entry_int
    test ecx, ecx
    jz .invalid
    test rdx, rdx
    jnz .invalid
    cmp rax, rbx
    ja .invalid
.done:
    add rsp, 64
    pop rbx
    ret
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    jmp .done
}

.export fn fol_rt_entry_arg_i128(index: u64, out: ptr) -> void {
    lea rdx, [rip + @type_i128]
    mov ecx, 1
    jmp @__fol_entry_arg_wide
}

.export fn fol_rt_entry_arg_u128(index: u64, out: ptr) -> void {
    lea rdx, [rip + @type_u128]
    xor ecx, ecx
    jmp @__fol_entry_arg_wide
}

fn __fol_entry_arg_wide(index: u64, out: ptr, name: ptr, signed: u64) -> void {
    push rbx; push r12
    sub rsp, 72
    mov [rsp], $index
    mov qword ptr [rsp + 8], 0
    mov rbx, $out
    mov r12, $signed
    mov rdi, rsp
    mov rsi, $name
    call @__fol_entry_load
    mov rdi, rsp
    mov rsi, r12
    call @__fol_entry_int
    test ecx, ecx
    jz .invalid
    mov rdi, rax
    mov rsi, rdx
    mov rdx, rbx
    call @__fol_store128
.done:
    add rsp, 72
    pop r12; pop rbx
    ret
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    jmp .done
}

.export fn fol_rt_entry_arg_bool(index: u64) -> u8 {
    push rbx
    sub rsp, 64
    mov [rsp], $index
    mov qword ptr [rsp + 8], 0
    mov rdi, rsp
    lea rsi, [rip + @type_bol]
    call @__fol_entry_load
    mov rsi, [rsp + 24]
    mov rcx, [rsp + 32]
    cmp rcx, 7
    ja .invalid
    // Pack the word into a register and compare it with each cell.
    xor eax, eax
.pack:
    test rcx, rcx
    jz .packed
    dec rcx
    shl rax, 8
    movzx edx, byte ptr [rsi + rcx]
    or rax, rdx
    jmp .pack
.packed:
    lea rdx, [rip + @bool_words]
.compare:
    cmp rax, [rdx + rcx*8]
    je .match
    inc ecx
    cmp ecx, 8
    jb .compare
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    xor eax, eax
    jmp .done
.match:
    xor eax, eax
    cmp ecx, 4
    setb al
.done:
    add rsp, 64
    pop rbx
    ret
}

// Accepts exactly one character and returns its code point.
.export fn fol_rt_entry_arg_char(index: u64) -> u32 {
    push rbx
    sub rsp, 64
    mov [rsp], $index
    mov qword ptr [rsp + 8], 0
    mov rdi, rsp
    lea rsi, [rip + @type_chr]
    call @__fol_entry_load
    mov rdi, [rsp + 24]
    lea rsi, [rsp + 40]
    call @fol_rt_str_from_cstr
    mov rsi, [rsp + 40]
    mov rcx, [rsp + 48]
    test rcx, rcx
    jz .invalid
    // The text is valid UTF-8, so the lead byte gives the encoded length.
    movzx eax, byte ptr [rsi]
    mov edx, 1
    cmp eax, 0x80
    jb .sized
    mov edx, 2
    cmp eax, 0xe0
    jb .two
    mov edx, 3
    cmp eax, 0xf0
    jb .three
    mov edx, 4
    and eax, 0x07
    jmp .sized
.three:
    and eax, 0x0f
    jmp .sized
.two:
    and eax, 0x1f
.sized:
    cmp rcx, rdx
    jne .invalid
.continue:
    dec edx
    jz .done
    inc rsi
    movzx ecx, byte ptr [rsi]
    and ecx, 0x3f
    shl eax, 6
    or eax, ecx
    jmp .continue
.done:
    add rsp, 64
    pop rbx
    ret
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    jmp .done
}

.export fn fol_rt_entry_arg_str(index: u64, out: ptr) -> void {
    push rbx
    sub rsp, 64
    mov [rsp], $index
    mov qword ptr [rsp + 8], 0
    mov rbx, $out
    mov rdi, rsp
    lea rsi, [rip + @type_str]
    call @__fol_entry_load
    mov rdi, [rsp + 24]
    mov rsi, rbx
    call @fol_rt_str_from_cstr
    add rsp, 64
    pop rbx
    ret
}

.export fn fol_rt_entry_arg_f64(index: u64, is_f32: u8, name: ptr, name_len: u64) -> f64 {
    push rbx
    sub rsp, 64
    mov [rsp], $index
    movzx ebx, sil
    mov [rsp + 8], $name
    mov [rsp + 16], $name_len
    mov rdi, rsp
    lea rsi, [rip + @type_flt]
    lea rax, [rip + @type_f32]
    test ebx, ebx
    cmovnz rsi, rax
    call @__fol_entry_load
    // Surrounding space, which the shared parser would trim, is not accepted.
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    xor ecx, ecx
.byte:
    cmp rcx, rsi
    jae .parse
    movzx eax, byte ptr [rdi + rcx]
    sub eax, 33
    cmp eax, 93
    ja .invalid
    inc rcx
    jmp .byte
.parse:
    lea rdx, [rsp + 40]
    call @fol_rt_parse_flt
    cmp byte ptr [rsp + 40], 0
    je .invalid
    test ebx, ebx
    jz .done
    mov rdi, [rsp + 24]
    mov rsi, [rsp + 32]
    call @__fol_entry_narrow
.done:
    add rsp, 64
    pop rbx
    ret
.invalid:
    mov rdi, rsp
    call @__fol_entry_invalid
    xorpd xmm0, xmm0
    jmp .done
}

// Rounds a decimal text to f32, given its f64 value, and widens the result.
// Only an f64 midway between two f32 values needs the text to decide.
fn __fol_entry_narrow(text: ptr, len: u64, value: f64) -> f64 {
    push rbx; push r12; push r13; push r14; push r15
    movq r12, xmm0
    mov r13, r12
    shr r13, 63
    btr r12, 63
    cvtsd2ss xmm1, xmm0
    mov rax, 0x7ff0000000000000
    cmp r12, rax
    jae .widen
    movd ebx, xmm1
    btr ebx, 31
    // Order the nearest f32 and its neighbour on the other side of the value.
    movq xmm3, r12
    movd xmm1, ebx
    cvtss2sd xmm1, xmm1
    ucomisd xmm1, xmm3
    je .signed
    mov r14d, ebx
    jb .bracketed
    dec r14d
.bracketed:
    cmp r14d, 0x7f7fffff
    je .top
    movd xmm1, r14d
    cvtss2sd xmm1, xmm1
    lea eax, [r14 + 1]
    movd xmm2, eax
    cvtss2sd xmm2, xmm2
    movapd xmm4, xmm3
    subsd xmm4, xmm1
    subsd xmm2, xmm3
    ucomisd xmm4, xmm2
    jne .signed
    jmp .decide
.top:
    mov rax, 0x47effffff0000000
    cmp r12, rax
    jne .signed
.decide:
    mov rdx, r12
    call @__fol_entry_compare
    test eax, eax
    jz .signed
    mov ebx, r14d
    js .signed
    inc ebx
.signed:
    shl r13d, 31
    or ebx, r13d
    movd xmm1, ebx
.widen:
    cvtss2sd xmm0, xmm1
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Compares the magnitude of a decimal text with the exact value of positive
// f64 bits of at most 25 significant bits, returning the sign of the
// difference. The value is expanded to digits as an integer times 10^-k.
fn __fol_entry_compare(text: ptr, len: u64, bits: u64) -> i32 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 232
    mov r12, $text
    lea r13, [rdi + rsi]
    // Odd significand in rax and binary exponent in rcx.
    mov rax, $bits
    mov r8, $bits
    shr r8, 52
    shl rax, 12
    shr rax, 12
    bts rax, 52
    bsf rcx, rax
    shr rax, cl
    lea r8, [r8 + rcx - 1075]
    xor edi, edi
.clear:
    mov qword ptr [rsp + rdi*8], 0
    inc edi
    cmp edi, 8
    jb .clear
    xor r14d, r14d
    test r8, r8
    js .fraction
    // An integer spans at most two words.
    xor edx, edx
    mov rcx, r8
    cmp ecx, 64
    jb .low_shift
    mov rdx, rax
    xor eax, eax
    sub ecx, 64
    shl rdx, cl
    jmp .shifted
.low_shift:
    mov rdx, rax
    shl rax, cl
    xor ecx, 63
    shr rdx, cl
    shr rdx, 1
.shifted:
    mov [rsp], rax
    mov [rsp + 8], rdx
    jmp .digits
.fraction:
    // m / 2^k equals m * 5^k / 10^k.
    mov r14, r8
    neg r14
    mov [rsp], rax
    mov rbx, r14
.times_five:
    xor edi, edi
    xor r9d, r9d
    mov r10d, 5
.word:
    mov rax, [rsp + rdi*8]
    mul r10
    add rax, r9
    adc rdx, 0
    mov [rsp + rdi*8], rax
    mov r9, rdx
    inc edi
    cmp edi, 8
    jb .word
    dec rbx
    jnz .times_five
.digits:
    // Digits fill the buffer from its end; rbp is the first one.
    lea rbp, [rsp + 224]
.digit:
    mov edi, 7
    xor edx, edx
    xor r9d, r9d
    mov r10d, 10
.divide:
    mov rax, [rsp + rdi*8]
    div r10
    mov [rsp + rdi*8], rax
    or r9, rax
    dec edi
    jns .divide
    dec rbp
    mov byte ptr [rbp], dl
    test r9, r9
    jnz .digit
    // rbx counts the value's digits before its decimal point.
    lea rbx, [rsp + 224]
    sub rbx, rbp
    sub rbx, r14
    // Find the text's first nonzero digit; r14 becomes its point position.
    xor r14d, r14d
    xor r15d, r15d
    mov r11, r13
    mov r8, r12
.lead:
    cmp r8, r13
    jae .zero_text
    movzx eax, byte ptr [r8]
    cmp eax, 46
    je .lead_point
    sub eax, 48
    cmp eax, 9
    ja .lead_other
    test eax, eax
    jnz .significant
    sub r14, r15
    jmp .lead_next
.lead_point:
    mov r15d, 1
    jmp .lead_next
.lead_other:
    // Skip a sign; an exponent mark here means every digit was zero.
    cmp r8, r12
    jne .zero_text
.lead_next:
    inc r8
    jmp .lead
.significant:
    mov r9, r8
.tail:
    cmp r9, r13
    jae .scanned
    movzx eax, byte ptr [r9]
    cmp eax, 46
    je .tail_point
    sub eax, 48
    cmp eax, 9
    ja .exponent
    mov edx, 1
    sub edx, r15d
    add r14, rdx
    inc r9
    jmp .tail
.tail_point:
    mov r15d, 1
    inc r9
    jmp .tail
.exponent:
    // Read the exponent, saturating past any reachable magnitude.
    mov r11, r9
    inc r9
    xor r10d, r10d
    xor edx, edx
    movzx eax, byte ptr [r9]
    cmp eax, 45
    jne .exponent_plus
    mov r10d, 1
    inc r9
.exponent_plus:
    cmp eax, 43
    jne .exponent_digit
    inc r9
.exponent_digit:
    cmp r9, r13
    jae .exponent_done
    movzx eax, byte ptr [r9]
    sub eax, 48
    mov rcx, 0x100000000000000
    cmp rdx, rcx
    jae .exponent_next
    imul rdx, rdx, 10
    add rdx, rax
.exponent_next:
    inc r9
    jmp .exponent_digit
.exponent_done:
    test r10d, r10d
    jz .exponent_add
    neg rdx
.exponent_add:
    add r14, rdx
.scanned:
    cmp r14, rbx
    jg .above
    jl .below
    // Equal magnitudes: compare digit by digit, padding both with zeros.
    lea r10, [rsp + 224]
.pair:
    xor eax, eax
    cmp r8, r11
    jae .text_digit
    movzx eax, byte ptr [r8]
    inc r8
    cmp eax, 46
    je .pair
    sub eax, 48
.text_digit:
    xor edx, edx
    cmp rbp, r10
    jae .value_digit
    movzx edx, byte ptr [rbp]
    inc rbp
.value_digit:
    cmp eax, edx
    ja .above
    jb .below
    cmp r8, r11
    jb .pair
    cmp rbp, r10
    jb .pair
    xor eax, eax
    jmp .done
.zero_text:
.below:
    mov eax, -1
    jmp .done
.above:
    mov eax, 1
.done:
    add rsp, 232
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}
