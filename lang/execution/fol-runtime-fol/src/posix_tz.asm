.arch x86_64
.abi sysv64

// Calendar arithmetic and local time offsets.

.section .rodata, align=8
name_zone:
    .ascii "TZ\0"
name_directory:
    .ascii "TZDIR\0"
default_directory:
    .ascii "/usr/share/zoneinfo\0"
default_zone:
    .ascii "/etc/localtime\0"
universal:
    .ascii "Universal\0"
// Days before each month of a common year and of a leap year.
.align 8
month_starts:
    .quad 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365
    .quad 0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366, 0
// The rules taken when a zone text leaves them out: type, day, month, week.
default_rules:
    .quad 2, 0, 3, 2
    .quad 2, 0, 11, 1

.section .text, align=16

// Quotient rounded down in rax and the remainder in rdx; the divisor is
// positive.
fn floor_div(a: i64, b: i64) -> i64 {
    mov rax, rdi
    cqo
    idiv rsi
    test rdx, rdx
    jns .done
    add rdx, rsi
    dec rax
.done:
    ret
}

// Date of a day number counted from 1970: year in rax, month in rdx, day in
// rcx. Years are counted from March so that leap days come last.
fn civil(days: i64) -> i64 {
    push rbx; push r12
    sub rsp, 8
    add rdi, 719468
    mov esi, 146097
    call @floor_div
    imul rbx, rax, 400
    // Day of the 400 years, then year and day of the year.
    mov r8, rdx
    mov r9, rdx
    mov rax, rdx
    xor edx, edx
    mov ecx, 1460
    div rcx
    sub r9, rax
    mov rax, r8
    xor edx, edx
    mov ecx, 36524
    div rcx
    add r9, rax
    mov rax, r8
    xor edx, edx
    mov ecx, 146096
    div rcx
    sub r9, rax
    mov rax, r9
    xor edx, edx
    mov ecx, 365
    div rcx
    add rbx, rax
    mov r12, rax
    imul rcx, rax, 365
    sub r8, rcx
    shr rax, 2
    sub r8, rax
    mov rax, r12
    xor edx, edx
    mov ecx, 100
    div rcx
    add r8, rax
    // Month from March, and the day.
    lea rax, [r8 + r8*4 + 2]
    xor edx, edx
    mov ecx, 153
    div rcx
    mov r12, rax
    imul rax, rax, 153
    add rax, 2
    xor edx, edx
    mov ecx, 5
    div rcx
    sub r8, rax
    lea rcx, [r8 + 1]
    lea rdx, [r12 + 3]
    cmp r12, 10
    jb .done
    lea rdx, [r12 - 9]
    inc rbx
.done:
    mov rax, rbx
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Days from 1970 to the first of January of a year.
fn year_start(year: i64) -> i64 {
    sub rsp, 8
    dec rdi
    imul r8, rdi, 365
    mov esi, 4
    call @floor_div
    add r8, rax
    mov esi, 100
    call @floor_div
    sub r8, rax
    mov esi, 400
    call @floor_div
    lea rax, [r8 + rax - 719162]
    add rsp, 8
    ret
}

// Splits milliseconds since 1970 into [year, month, day, hour, minute, second,
// millisecond, weekday, day of the year] in UTC.
.export fn fol_rt_time_parts(ms: i64, out: ptr) -> void {
    push rbx; push r12
    sub rsp, 88
    mov r12, rsi
    mov esi, 86400000
    call @floor_div
    mov rbx, rax
    // Take the time of day apart from its end.
    mov rax, rdx
    xor edx, edx
    mov ecx, 1000
    div rcx
    mov [rsp + 48], rdx
    xor edx, edx
    mov ecx, 60
    div rcx
    mov [rsp + 40], rdx
    xor edx, edx
    div rcx
    mov [rsp + 32], rdx
    mov [rsp + 24], rax
    lea rdi, [rbx + 4]
    mov esi, 7
    call @floor_div
    mov [rsp + 56], rdx
    mov rdi, rbx
    call @civil
    mov [rsp], rax
    mov [rsp + 8], rdx
    mov [rsp + 16], rcx
    mov rdi, rax
    call @year_start
    sub rbx, rax
    inc rbx
    mov [rsp + 64], rbx
    mov rdi, r12
    mov rsi, rsp
    mov edx, 9
    call @__fol_rt_out_words
    add rsp, 88
    pop r12; pop rbx
    ret
}

// Adds a product to the 128-bit sum in r11:r10.
fn add_product(a: i64, b: i64) -> void {
    mov rax, rdi
    imul rsi
    add r10, rax
    adc r11, rdx
    ret
}

// Milliseconds since 1970 of [year, month, day, hour, minute, second,
// millisecond] in UTC. Missing parts take their value of 1970, parts may exceed
// their range, and the result saturates.
.export fn fol_rt_time_from_parts(parts: ptr) -> i64 {
    push rbx; push r12
    sub rsp, 56
    xor eax, eax
    mov qword ptr [rsp], 1970
    mov qword ptr [rsp + 8], 1
    mov qword ptr [rsp + 16], 1
    mov [rsp + 24], rax
    mov [rsp + 32], rax
    mov [rsp + 40], rax
    mov [rsp + 48], rax
    mov esi, 8
    call @__fol_rt_vec_slice
    mov ecx, 7
    cmp rdx, rcx
    cmova rdx, rcx
.part:
    test rdx, rdx
    jz .year
    dec rdx
    mov rcx, [rax + rdx*8]
    mov [rsp + rdx*8], rcx
    jmp .part
.year:
    // Years of the calendar's 400-year cycle, counted from March
    mov rdi, [rsp]
    mov esi, 400
    call @floor_div
    mov rdi, rax
    mov rcx, rdx
    mov rbx, [rsp + 8]
    cmp rbx, 2
    jg .late
    add rbx, 12
    dec rcx
    jns .late
    mov ecx, 399
    dec rdi
.late:
    sub rbx, 3
    // Days before the year in the cycle
    imul r12, rcx, 365
    mov rax, rcx
    shr rax, 2
    add r12, rax
    mov rax, rcx
    xor edx, edx
    mov ecx, 100
    div rcx
    sub r12, rax
    xor r10d, r10d
    xor r11d, r11d
    mov rsi, 12622780800000
    call @add_product
    // Days before the month: (153 * month + 2) / 5, rounded towards zero
    mov rax, rbx
    cqo
    mov ecx, 5
    idiv rcx
    mov rdi, rax
    imul rax, rdx, 153
    add rax, 2
    mov r8, rdi
    shr r8, 63
    test rdx, rdx
    jz .whole
    xor r8d, r8d
.whole:
    cqo
    idiv rcx
    add rax, r8
    lea r12, [r12 + rax - 719469]
    mov rsi, 13219200000
    call @add_product
    mov rdi, r12
    mov esi, 86400000
    call @add_product
    mov rdi, [rsp + 16]
    call @add_product
    mov rdi, [rsp + 24]
    mov esi, 3600000
    call @add_product
    mov rdi, [rsp + 32]
    mov esi, 60000
    call @add_product
    mov rdi, [rsp + 40]
    mov esi, 1000
    call @add_product
    mov rdi, [rsp + 48]
    mov esi, 1
    call @add_product
    mov rax, r10
    mov rcx, r10
    sar rcx, 63
    cmp rcx, r11
    je .done
    // Saturate towards the sign of the sum.
    sar r11, 63
    mov rax, 0x7fffffffffffffff
    xor rax, r11
.done:
    add rsp, 56
    pop r12; pop rbx
    ret
}

// Reads digits: rax is the number, or all ones when it does not fit, and rdx
// the text after it.
fn read_number(p: ptr) -> u64 {
    mov r8, rdi
    xor eax, eax
.digit:
    movzx ecx, byte ptr [r8]
    sub ecx, 48
    cmp ecx, 9
    ja .done
    inc r8
    mov esi, 10
    mul rsi
    jc .large
    add rax, rcx
    jnc .digit
.large:
    mov rax, -1
    jmp .digit
.done:
    mov rdx, r8
    ret
}

// Reads a number as the C library's "%hu" does, after blanks and a sign and cut
// to 16 bits: rax is the number and rdx the text after it, or p without digits.
fn read_short(p: ptr) -> u64 {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    dec rdi
.blank:
    inc rdi
    movzx eax, byte ptr [rdi]
    cmp eax, 32
    je .blank
    sub eax, 9
    cmp eax, 5
    jb .blank
    xor r12d, r12d
    cmp byte ptr [rdi], 43
    je .sign
    cmp byte ptr [rdi], 45
    jne .digits
    inc r12d
.sign:
    inc rdi
.digits:
    call @read_number
    cmp rdx, rdi
    cmove rdx, rbx
    test r12d, r12d
    jz .cut
    neg rax
.cut:
    movzx eax, ax
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Skips a zone name of at least three letters, or of letters, digits and signs
// in angle brackets: the text after it, or null.
fn skip_name(p: ptr) -> ptr {
    mov rax, rdi
.letter:
    movzx ecx, byte ptr [rax]
    or ecx, 32
    sub ecx, 97
    inc rax
    cmp ecx, 26
    jb .letter
    dec rax
    mov rdx, rax
    sub rdx, rdi
    cmp rdx, 3
    jae .done
    cmp byte ptr [rdi], 60
    jne .invalid
    lea rax, [rdi + 1]
.quoted:
    movzx ecx, byte ptr [rax]
    inc rax
    cmp ecx, 43
    je .quoted
    cmp ecx, 45
    je .quoted
    lea edx, [rcx - 48]
    cmp edx, 10
    jb .quoted
    lea edx, [rcx - 65]
    and edx, -33
    cmp edx, 26
    jb .quoted
    cmp ecx, 62
    jne .invalid
    mov rdx, rax
    sub rdx, rdi
    cmp rdx, 5
    jae .done
.invalid:
    xor eax, eax
.done:
    ret
}

// Reads "hours[:minutes[:seconds]]" into three words at out, which keep their
// values for missing parts. Returns the text after it, or p itself.
fn read_clock(p: ptr, out: ptr) -> ptr {
    push rbx; push r12; push r13
    mov rbx, rdi
    mov r12, rsi
    mov r13d, 3
    jmp .part
.colon:
    dec r13d
    jz .done
    cmp byte ptr [rbx], 58
    jne .done
    inc rdi
.part:
    call @read_short
    cmp rdx, rdi
    je .done
    mov [r12], rax
    add r12, 8
    mov rbx, rdx
    mov rdi, rdx
    jmp .colon
.done:
    mov rax, rbx
    pop r13; pop r12; pop rbx
    ret
}

// Reads the offset of a zone text, counted west of Greenwich, as seconds east
// of it in rdx. rax is the text after it, and rcx is zero when it has no
// digits.
fn read_offset(p: ptr) -> ptr {
    push rbx; push r12
    sub rsp, 24
    xor eax, eax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    mov r12, -1
    cmp byte ptr [rdi], 43
    je .sign
    cmp byte ptr [rdi], 45
    jne .clock
    mov r12d, 1
.sign:
    inc rdi
.clock:
    mov rbx, rdi
    mov rsi, rsp
    call @read_clock
    mov ecx, 24
    mov rdx, [rsp]
    cmp rdx, rcx
    cmova rdx, rcx
    mov ecx, 59
    imul rdx, rdx, 60
    mov rsi, [rsp + 8]
    cmp rsi, rcx
    cmova rsi, rcx
    add rdx, rsi
    imul rdx, rdx, 60
    mov rsi, [rsp + 16]
    cmp rsi, rcx
    cmova rsi, rcx
    add rdx, rsi
    imul rdx, r12
    mov rcx, rax
    sub rcx, rbx
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Zone rules hold two records of 48 bytes, for the change to daylight time and
// for the one back: +0 offset in force, +8 type of the date (0 day of the year,
// 1 the same without leap days, 2 weekday of a month), +16 day, +24 month,
// +32 week, +40 seconds after midnight.
// Reads one rule after an optional comma: the text after it, or null. The parts
// of a rule that fails later stay.
fn read_rule(p: ptr, rule: ptr, defaults: ptr) -> ptr {
    push rbx; push r12
    sub rsp, 24
    mov r12, rsi
    cmp byte ptr [rdi], 44
    jne .date
    inc rdi
.date:
    movzx eax, byte ptr [rdi]
    test eax, eax
    jz .default
    cmp eax, 77
    je .month
    xor ebx, ebx
    cmp eax, 74
    jne .day
    inc rdi
    inc ebx
.day:
    mov [r12 + 8], rbx
    call @read_number
    cmp rdx, rdi
    je .invalid
    cmp rax, 365
    ja .invalid
    cmp rax, rbx
    jb .invalid
    mov [r12 + 16], rax
    jmp .time
.month:
    mov qword ptr [r12 + 8], 2
    inc rdi
    call @read_short
    cmp rdx, rdi
    je .invalid
    mov [r12 + 24], rax
    cmp byte ptr [rdx], 46
    jne .invalid
    lea rdi, [rdx + 1]
    call @read_short
    cmp rdx, rdi
    je .invalid
    mov [r12 + 32], rax
    cmp byte ptr [rdx], 46
    jne .invalid
    lea rdi, [rdx + 1]
    call @read_short
    cmp rdx, rdi
    je .invalid
    mov [r12 + 16], rax
    cmp eax, 6
    ja .invalid
    mov rcx, [r12 + 24]
    dec rcx
    cmp rcx, 12
    jae .invalid
    mov rcx, [r12 + 32]
    dec rcx
    cmp rcx, 5
    jae .invalid
    jmp .time
.default:
    movdqu xmm0, [rdx]
    movdqu [r12 + 8], xmm0
    movdqu xmm0, [rdx + 16]
    movdqu [r12 + 24], xmm0
    mov rdx, rdi
.time:
    // The time of day defaults to 02:00 and may be negative.
    mov qword ptr [rsp], 2
    mov qword ptr [rsp + 8], 0
    mov qword ptr [rsp + 16], 0
    mov rax, rdx
    mov ebx, 1
    movzx ecx, byte ptr [rdx]
    test ecx, ecx
    jz .seconds
    cmp ecx, 44
    je .seconds
    cmp ecx, 47
    jne .invalid
    lea rdi, [rdx + 1]
    cmp byte ptr [rdi], 0
    je .invalid
    cmp byte ptr [rdi], 45
    jne .clock
    inc rdi
    mov rbx, -1
.clock:
    mov rsi, rsp
    call @read_clock
.seconds:
    imul rcx, [rsp], 60
    add rcx, [rsp + 8]
    imul rcx, rcx, 60
    add rcx, [rsp + 16]
    imul rcx, rbx
    mov [r12 + 40], rcx
    jmp .done
.invalid:
    xor eax, eax
.done:
    add rsp, 24
    pop r12; pop rbx
    ret
}

// Reads a zone text such as "CET-1CEST,M3.5.0,M10.5.0/3" into zone rules. What
// cannot be read stays UTC.
fn read_rules(p: ptr, rules: ptr) -> void {
    push rbx; push r12
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rsi
    mov esi, 96
    call @__fol_rt_zero
    mov rdi, rbx
    call @skip_name
    test rax, rax
    jz .done
    // The first offset starts with a sign or a digit.
    movzx ecx, byte ptr [rax]
    cmp ecx, 43
    je .offset_text
    cmp ecx, 45
    je .offset_text
    sub ecx, 48
    cmp ecx, 9
    ja .done
.offset_text:
    mov rdi, rax
    call @read_offset
    test rcx, rcx
    jz .done
    mov [r12], rdx
    mov rbx, rax
    cmp byte ptr [rax], 0
    jne .daylight
    mov [r12 + 48], rdx
    jmp .done
.daylight:
    mov rdi, rax
    call @skip_name
    test rax, rax
    jz .rules
    mov rdi, rax
    call @read_offset
    mov rbx, rax
    test rcx, rcx
    jnz .offset
    mov rdx, [r12]
    add rdx, 3600
.offset:
    mov [r12 + 48], rdx
.rules:
    mov rdi, rbx
    mov rsi, r12
    lea rdx, [rip + @default_rules]
    call @read_rule
    test rax, rax
    jz .done
    mov rdi, rax
    lea rsi, [r12 + 48]
    lea rdx, [rip + @default_rules]
    add rdx, 32
    call @read_rule
.done:
    add rsp, 8
    pop r12; pop rbx
    ret
}

// Seconds since 1970 at which a rule applies in a year.
fn change_time(rule: ptr, year: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    // Years up to 1970 count as 1970.
    xor r13d, r13d
    cmp rsi, 1970
    jle .leap
    mov rdi, rsi
    call @year_start
    // The C library counts these days in 32 bits.
    movsxd r13, eax
.leap:
    lea rdi, [r12 + 1]
    call @year_start
    mov r14, rax
    mov rdi, r12
    call @year_start
    sub r14, rax
    sub r14, 365
    mov rcx, [rbx + 16]
    mov rax, [rbx + 8]
    cmp rax, 2
    je .weekday
    add r13, rcx
    test rax, rax
    jz .time
    // Day 60 is the first of March in every year.
    dec r13
    cmp rcx, 60
    jb .time
    add r13, r14
    jmp .time
.weekday:
    imul rdx, r14, 104
    lea r8, [rip + @month_starts]
    add r8, rdx
    // Months outside the table count as its end.
    mov rdx, [rbx + 24]
    lea rax, [rdx - 1]
    mov ecx, 13
    cmp rax, rcx
    cmovae rdx, rcx
    lea r8, [r8 + rdx*8 - 8]
    add r13, [r8]
    mov r9, [r8 + 8]
    sub r9, [r8]
    // Weekday of the first of the month, counted from 1970-01-01, a Thursday
    mov r8, [r8]
    mov r10, r8
    mov rdi, r12
    call @year_start
    mov r8, r10
    lea rdi, [rax + r8 + 4]
    mov esi, 7
    call @floor_div
    mov rcx, [rbx + 16]
    sub rcx, rdx
    jns .week
    add rcx, 7
.week:
    mov rdx, [rbx + 32]
.later:
    dec rdx
    jz .found
    lea rax, [rcx + 7]
    cmp rax, r9
    jge .found
    mov rcx, rax
    jmp .later
.found:
    add r13, rcx
.time:
    imul rax, r13, 86400
    sub rax, [rbx]
    add rax, [rbx + 40]
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Offset that zone rules give for a time.
fn rules_offset(rules: ptr, when: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 8
    mov rbx, rdi
    mov r12, rsi
    mov rdi, rsi
    mov esi, 86400
    call @floor_div
    mov rdi, rax
    call @civil
    mov r13, rax
    mov rdi, rbx
    mov rsi, rax
    call @change_time
    mov r14, rax
    lea rdi, [rbx + 48]
    mov rsi, r13
    call @change_time
    // In the south the daylight time spans the turn of the year.
    cmp r12, r14
    setge cl
    cmp r12, rax
    setl dl
    cmp r14, rax
    jg .south
    and cl, dl
    jmp .choose
.south:
    or cl, dl
.choose:
    mov rax, [rbx]
    test cl, cl
    cmovnz rax, [rbx + 48]
    add rsp, 8
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// One when the year of a time fits the C library's calendar.
fn in_calendar(when: i64) -> u64 {
    mov rax, 67768040609740800
    lea rcx, [rdi + rax]
    mov rdx, 135536076801417600
    xor eax, eax
    cmp rcx, rdx
    setb al
    ret
}

// Big-endian 32-bit number at p.
fn read_big(p: ptr) -> u64 {
    mov eax, [rdi]
    bswap eax
    ret
}

// Zone data holds +0 change times, +8 their count, +16 their width, +24 type
// numbers of the changes, +32 types of 6 bytes, +40 their count, +48 the text
// with the rules for later times, or null.
// Finds the parts of a zone file and checks them: one, or zero when the file
// is not usable. The buffer's last byte becomes a NUL.
fn read_zone(buf: ptr, zone: ptr) -> u64 {
    push rbx; push rbp; push r12; push r13; push r14; push r15
    sub rsp, 8
    mov r12, rsi
    mov rbx, [rdi]
    mov rbp, rbx
    add rbp, [rdi + 8]
    mov r15d, 4
.block:
    // The header's counts are UTC flags, standard flags, leap seconds, changes,
    // types and name bytes.
    lea rax, [rbx + 44]
    cmp rax, rbp
    ja .invalid
    cmp dword ptr [rbx], 0x66695a54
    jne .invalid
    lea rdi, [rbx + 32]
    call @read_big
    mov r13, rax
    lea rdi, [rbx + 36]
    call @read_big
    mov r14, rax
    lea rcx, [rbx + 44]
    mov [r12], rcx
    mov [r12 + 8], r13
    mov [r12 + 16], r15
    mov rax, r13
    imul rax, r15
    add rcx, rax
    mov [r12 + 24], rcx
    add rcx, r13
    mov [r12 + 32], rcx
    mov [r12 + 40], r14
    imul rax, r14, 6
    lea r8, [rcx + rax]
    lea rdi, [rbx + 40]
    call @read_big
    mov r9, rax
    add r8, rax
    lea rdi, [rbx + 28]
    call @read_big
    lea rcx, [r15 + 4]
    imul rax, rcx
    add r8, rax
    lea rdi, [rbx + 20]
    call @read_big
    add r8, rax
    lea rdi, [rbx + 24]
    call @read_big
    add r8, rax
    cmp r8, rbp
    ja .invalid
    // Files of version 2 repeat the data with 64-bit times.
    cmp r15d, 8
    je .last
    cmp byte ptr [rbx + 4], 0
    je .check
    mov rbx, r8
    mov r15d, 8
    jmp .block
.last:
    // The rules stand between two line feeds at the end.
    lea rax, [r8 + 2]
    cmp rax, rbp
    ja .invalid
    cmp byte ptr [r8], 10
    jne .invalid
    mov byte ptr [rbp - 1], 0
    lea rax, [r8 + 1]
    cmp rax, rbp
    jae .check
    cmp byte ptr [rax], 0
    je .check
    mov [r12 + 48], rax
.check:
    test r14, r14
    jz .invalid
    mov rcx, [r12 + 24]
.change:
    test r13, r13
    jz .types
    dec r13
    movzx eax, byte ptr [rcx + r13]
    cmp rax, r14
    jae .invalid
    jmp .change
.types:
    mov rcx, [r12 + 32]
.type:
    cmp byte ptr [rcx + 4], 1
    ja .invalid
    movzx eax, byte ptr [rcx + 5]
    cmp rax, r9
    ja .invalid
    add rcx, 6
    dec r14
    jnz .type
    mov eax, 1
    jmp .done
.invalid:
    xor eax, eax
.done:
    add rsp, 8
    pop r15; pop r14; pop r13; pop r12; pop rbp; pop rbx
    ret
}

// Change time number index of zone data.
fn change_at(zone: ptr, index: u64) -> i64 {
    mov rax, [rdi]
    cmp qword ptr [rdi + 16], 8
    je .wide
    mov eax, [rax + rsi*4]
    bswap eax
    movsxd rax, eax
    ret
.wide:
    mov rax, [rax + rsi*8]
    bswap rax
    ret
}

// Offset that zone data gives for a time. rules is room for zone rules.
fn zone_offset(zone: ptr, when: i64, rules: ptr) -> i64 {
    push rbx; push r12; push r13; push r14; push r15
    mov rbx, rdi
    mov r12, rsi
    mov r15, rdx
    // Count the changes up to the time: r13 of them have passed, and those
    // from r14 on have not.
    xor r13d, r13d
    mov r14, [rbx + 8]
    test r14, r14
    jz .standard
.halve:
    cmp r13, r14
    jae .counted
    lea rsi, [r13 + r14]
    shr rsi, 1
    push rsi; push rsi
    mov rdi, rbx
    call @change_at
    pop rsi; pop rsi
    cmp r12, rax
    jl .upper
    lea r13, [rsi + 1]
    jmp .halve
.upper:
    mov r14, rsi
    jmp .halve
.counted:
    test r13, r13
    jz .standard
    cmp r13, [rbx + 8]
    jb .change
    cmp qword ptr [rbx + 48], 0
    je .change
    mov rdi, r12
    call @in_calendar
    test eax, eax
    jz .change
    mov rdi, [rbx + 48]
    mov rsi, r15
    call @read_rules
    mov rdi, r15
    mov rsi, r12
    call @rules_offset
    jmp .done
.change:
    mov rcx, [rbx + 24]
    movzx eax, byte ptr [rcx + r13 - 1]
    jmp .type
.standard:
    // Before any change the first type without daylight time holds.
    mov rcx, [rbx + 32]
    xor eax, eax
.search:
    lea rdx, [rax + rax*2]
    cmp byte ptr [rcx + rdx*2 + 4], 0
    je .type
    inc rax
    cmp rax, [rbx + 40]
    jb .search
    xor eax, eax
.type:
    lea rax, [rax + rax*2]
    add rax, rax
    add rax, [rbx + 32]
    mov eax, [rax]
    bswap eax
    movsxd rax, eax
.done:
    pop r15; pop r14; pop r13; pop r12; pop rbx
    ret
}

// Reads a zone file, below the zone directory unless its name is absolute,
// into a buffer: zero or a system error.
fn load_zone(name: ptr, buf: ptr) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 24
    mov rbx, rdi
    mov r12, rsi
    xor eax, eax
    mov [r12], rax
    mov [r12 + 8], rax
    mov [r12 + 16], rax
    mov [rsp], rax
    mov [rsp + 8], rax
    mov [rsp + 16], rax
    xor r13d, r13d
    cmp byte ptr [rbx], 47
    je .open
    lea rdi, [rip + @name_directory]
    call @__fol_rt_env_copy
    mov r13, rax
    lea r14, [rip + @default_directory]
    test rax, rax
    jz .join
    cmp byte ptr [rax], 0
    cmovne r14, rax
.join:
    mov rdi, r14
    call @__fol_rt_zlen
    xchg rax, rbx
    mov rdi, rax
    push rax; push rax
    call @__fol_rt_zlen
    lea rsi, [rbx + rax + 2]
    pop rbx; pop rbx
    mov rdi, rsp
    call @__fol_rt_buf_reserve
    mov rdi, [rsp]
    mov rsi, r14
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 47
    lea rdi, [rax + 1]
    mov rsi, rbx
    call @__fol_rt_fmt_str
    mov byte ptr [rax], 0
    mov rbx, [rsp]
.open:
    mov edi, 2
    mov rsi, rbx
    mov edx, 0x80000
    xor ecx, ecx
    call @__fol_rt_retry
    mov rbx, rax
    test rax, rax
    js .free
    mov r14d, eax
.read:
    // No zone file comes near one megabyte.
    mov edi, r14d
    mov rsi, r12
    call @__fol_rt_buf_read
    mov rbx, rax
    test rax, rax
    jle .close
    cmp qword ptr [r12 + 8], 0x100000
    jb .read
.close:
    mov edi, r14d
    call @__fol_rt_close
.free:
    mov rdi, rsp
    call @__fol_rt_buf_free
    mov rdi, r13
    call @__fol_rt_cpath_free
    mov rax, rbx
    add rsp, 24
    pop r14; pop r13; pop r12; pop rbx
    ret
}

// Seconds that local time is ahead of UTC at a time in seconds since 1970, or
// zero for a time outside the calendar. The zone comes from TZ, which names a
// zone file or is a zone text, or else from /etc/localtime.
// Frame: +0 file buffer, +24 zone data, +80 zone rules.
.export fn fol_rt_tz_offset_sec(when: i64) -> i64 {
    push rbx; push r12; push r13; push r14
    sub rsp, 184
    mov r12, rdi
    mov rdi, rsp
    mov esi, 176
    call @__fol_rt_zero
    lea rdi, [rip + @name_zone]
    call @__fol_rt_env_copy
    mov r13, rax
    lea rbx, [rip + @default_zone]
    test rax, rax
    jz .load
    mov rbx, rax
    lea rcx, [rip + @universal]
    cmp byte ptr [rbx], 0
    cmove rbx, rcx
    cmp byte ptr [rbx], 58
    jne .named
    inc rbx
.named:
    cmp byte ptr [rbx], 0
    je .utc
.load:
    mov rdi, rbx
    mov rsi, rsp
    call @load_zone
    test rax, rax
    js .text
    mov rdi, rsp
    lea rsi, [rsp + 24]
    call @read_zone
    test eax, eax
    jz .text
    lea rdi, [rsp + 24]
    mov rsi, r12
    lea rdx, [rsp + 80]
    call @zone_offset
    mov rbx, rax
    jmp .limit
.text:
    // Without a file, TZ itself has the rules.
    test r13, r13
    jz .utc
    mov rdi, r12
    call @in_calendar
    test eax, eax
    jz .utc
    mov rdi, rbx
    lea rsi, [rsp + 80]
    call @read_rules
    lea rdi, [rsp + 80]
    mov rsi, r12
    call @rules_offset
    mov rbx, rax
.limit:
    lea rdi, [r12 + rbx]
    call @in_calendar
    neg rax
    and rbx, rax
    jmp .free
.utc:
    xor ebx, ebx
.free:
    mov rdi, rsp
    call @__fol_rt_buf_free
    mov rdi, r13
    call @__fol_rt_cpath_free
    mov rax, rbx
    add rsp, 184
    pop r14; pop r13; pop r12; pop rbx
    ret
}
