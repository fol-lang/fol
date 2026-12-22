//! Flat C-ABI runtime entrypoints for direct native executables.

#![allow(clippy::not_unsafe_ptr_arg_deref)]

pub mod foreign;

use crate::aggregate::FolEchoDisplay;
use std::alloc::Layout;
use std::borrow::Cow;
use std::cell::{RefCell, UnsafeCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{c_char, CStr};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};

type FolCmpFn = extern "C" fn(*const u8, *const u8) -> i32;

const ENTRY_ARG_USAGE_EXIT_STATUS: i32 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FolCStr {
    pub ptr: *const u8,
    pub len: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FolCVec {
    pub ptr: *mut u8,
    pub len: u64,
    pub cap: u64,
}

#[repr(C)]
struct FolRcHeader {
    strong: i64,
    weak: i64,
    alloc_size: u64,
    alloc_align: u64,
}

static CLI_ARGS: OnceLock<Vec<String>> = OnceLock::new();
static EMPTY_C_STR_BUF: [u8; 1] = [0];

#[cfg(all(unix, target_arch = "x86_64", not(target_os = "macos")))]
core::arch::global_asm!(
    ".pushsection .text",
    ".p2align 4",
    ".globl fol_rt_attempt_enter_asm",
    ".hidden fol_rt_attempt_enter_asm",
    ".type fol_rt_attempt_enter_asm, @function",
    "fol_rt_attempt_enter_asm:",
    "mov [rdi + 0], rbx",
    "mov [rdi + 8], rbp",
    "mov [rdi + 16], r12",
    "mov [rdi + 24], r13",
    "mov [rdi + 32], r14",
    "mov [rdi + 40], r15",
    "mov [rdi + 48], rsp",
    "lea rax, [rip + .Lfol_attempt_aborted]",
    "mov [rdi + 56], rax",
    "sub rsp, 8",
    "mov rdi, rdx",
    "call rsi",
    "add rsp, 8",
    "mov eax, 1",
    "ret",
    ".Lfol_attempt_aborted:",
    "xor eax, eax",
    "ret",
    ".p2align 4",
    ".globl fol_rt_attempt_abort_asm",
    ".hidden fol_rt_attempt_abort_asm",
    ".type fol_rt_attempt_abort_asm, @function",
    "fol_rt_attempt_abort_asm:",
    "mov rbx, [rdi + 0]",
    "mov rbp, [rdi + 8]",
    "mov r12, [rdi + 16]",
    "mov r13, [rdi + 24]",
    "mov r14, [rdi + 32]",
    "mov r15, [rdi + 40]",
    "mov rsp, [rdi + 48]",
    "jmp qword ptr [rdi + 56]",
    ".popsection",
);

#[cfg(all(unix, target_arch = "aarch64", not(target_os = "macos")))]
core::arch::global_asm!(
    ".pushsection .text",
    ".p2align 2",
    ".globl fol_rt_attempt_enter_asm",
    ".hidden fol_rt_attempt_enter_asm",
    ".type fol_rt_attempt_enter_asm, @function",
    "fol_rt_attempt_enter_asm:",
    "stp x19, x20, [x0, #0]",
    "stp x21, x22, [x0, #16]",
    "stp x23, x24, [x0, #32]",
    "stp x25, x26, [x0, #48]",
    "stp x27, x28, [x0, #64]",
    "stp x29, x30, [x0, #80]",
    "mov x9, sp",
    "str x9, [x0, #96]",
    "stp d8, d9, [x0, #104]",
    "stp d10, d11, [x0, #120]",
    "stp d12, d13, [x0, #136]",
    "stp d14, d15, [x0, #152]",
    "stp x29, x30, [sp, #-16]!",
    "mov x29, sp",
    "mov x0, x2",
    "blr x1",
    "ldp x29, x30, [sp], #16",
    "mov w0, #1",
    "ret",
    ".p2align 2",
    ".globl fol_rt_attempt_abort_asm",
    ".hidden fol_rt_attempt_abort_asm",
    ".type fol_rt_attempt_abort_asm, @function",
    "fol_rt_attempt_abort_asm:",
    "ldp x19, x20, [x0, #0]",
    "ldp x21, x22, [x0, #16]",
    "ldp x23, x24, [x0, #32]",
    "ldp x25, x26, [x0, #48]",
    "ldp x27, x28, [x0, #64]",
    "ldp x29, x30, [x0, #80]",
    "ldr x9, [x0, #96]",
    "mov sp, x9",
    "ldp d8, d9, [x0, #104]",
    "ldp d10, d11, [x0, #120]",
    "ldp d12, d13, [x0, #136]",
    "ldp d14, d15, [x0, #152]",
    "mov w0, #0",
    "ret",
    ".popsection",
);

#[cfg(all(
    unix,
    not(target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
extern "C" {
    fn fol_rt_attempt_enter_asm(buf: *mut u64, func: extern "C" fn(*mut u8), ctx: *mut u8) -> u8;
    fn fol_rt_attempt_abort_asm(buf: *const u64) -> !;
}

#[cfg(all(
    unix,
    not(all(
        not(target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]
extern "C" {
    fn _setjmp(env: *mut u64) -> i32;
    fn _longjmp(env: *mut u64, val: i32) -> !;
}

#[cfg(unix)]
#[repr(C, align(16))]
struct AttemptBuf([u64; 64]);

/// A running attempt and the foreign-call state it began with.
#[cfg(unix)]
struct Attempt {
    buf: *mut u64,
    foreign: foreign::Marks,
}

#[cfg(unix)]
impl Attempt {
    fn begin(buf: *mut u64) -> Self {
        Self {
            buf,
            foreign: foreign::Marks::now(),
        }
    }
}

#[cfg(unix)]
thread_local! {
    static LOGIC_ATTEMPT_STACK: RefCell<Vec<Attempt>> = const { RefCell::new(Vec::new()) };
}

#[cfg(unix)]
fn install_attempt_panic_hook() {
    static QUIET: std::sync::Once = std::sync::Once::new();
    QUIET.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !has_active_attempt() {
                report(info);
            }
        }));
    });
}

/// Whether a fault here is caught by an attempt. A callback entered since the
/// attempt began has provider frames below it, which a fault never jumps over.
#[inline]
fn has_active_attempt() -> bool {
    #[cfg(unix)]
    {
        LOGIC_ATTEMPT_STACK
            .try_with(|stack| {
                stack
                    .borrow()
                    .last()
                    .is_some_and(|attempt| !attempt.foreign.callback_entered_since())
            })
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[inline]
fn try_abort_active_attempt() {
    #[cfg(unix)]
    {
        if !has_active_attempt() {
            return;
        }
        let attempt = LOGIC_ATTEMPT_STACK
            .try_with(|stack| stack.borrow_mut().pop())
            .ok()
            .flatten();
        if let Some(Attempt { buf, foreign }) = attempt {
            foreign.restore();
            #[cfg(all(
                not(target_os = "macos"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            unsafe {
                fol_rt_attempt_abort_asm(buf);
            }
            #[cfg(not(all(
                not(target_os = "macos"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )))]
            unsafe {
                _longjmp(buf, 1);
            }
        }
    }
}

fn abort_fault(msg: &str) -> ! {
    try_abort_active_attempt();
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{msg}");
    let _ = err.flush();
    drop(err);
    if let Some(symbol) = foreign::active_callback() {
        crate::abi::callback_panicked(&symbol);
    }
    std::process::exit(101);
}

fn handle_stdout_error(error: std::io::Error) {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    crate::std::note_os_error(&error);
}

fn normalize_align(align: u64) -> usize {
    let clamped = align.max(1);
    usize::try_from(clamped)
        .ok()
        .and_then(|value| value.checked_next_power_of_two())
        .unwrap_or_else(|| abort_fault("fol runtime fault: invalid alignment"))
}

const STR_BUMP_CHUNK_SIZE: usize = 64 * 1024;
const STR_BUMP_MAX_INLINE: usize = 4096;

const fn build_ascii_single_bytes() -> [u8; 128] {
    let mut table = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        table[i] = i as u8;
        i += 1;
    }
    table
}

static ASCII_SINGLE_BYTE: [u8; 128] = build_ascii_single_bytes();

const DEC_DIGITS_LUT: &[u8; 200] = b"\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

// Thread-local bump allocator for immutable FolCStr payloads.
struct StrBump {
    ptr: *mut u8,
    pos: usize,
    cap: usize,
}

impl StrBump {
    const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            pos: 0,
            cap: 0,
        }
    }

    #[inline]
    fn alloc_zeroed(&mut self, len: usize) -> *mut u8 {
        if len == 0 {
            return EMPTY_C_STR_BUF.as_ptr() as *mut u8;
        }
        if len > STR_BUMP_MAX_INLINE {
            let layout = Layout::from_size_align(len, 1)
                .unwrap_or_else(|_| abort_fault("fol runtime fault: string length overflow"));
            let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
            if ptr.is_null() {
                abort_fault("fol runtime fault: string allocation failed");
            }
            return ptr;
        }
        let Some(next) = self.pos.checked_add(len) else {
            return self.alloc_new_chunk(len);
        };
        if next <= self.cap {
            let out = unsafe { self.ptr.add(self.pos) };
            self.pos = next;
            return out;
        }
        self.alloc_new_chunk(len)
    }

    #[cold]
    #[inline(never)]
    fn alloc_new_chunk(&mut self, len: usize) -> *mut u8 {
        let cap = STR_BUMP_CHUNK_SIZE.max(len);
        let layout = Layout::from_size_align(cap, 16)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: string allocation failed"));
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            abort_fault("fol runtime fault: string allocation failed");
        }
        self.ptr = ptr;
        self.pos = len;
        self.cap = cap;
        ptr
    }
}

thread_local! {
    static STR_BUMP: UnsafeCell<StrBump> = const { UnsafeCell::new(StrBump::new()) };
}

#[inline]
fn empty_c_str() -> FolCStr {
    FolCStr {
        ptr: EMPTY_C_STR_BUF.as_ptr(),
        len: 0,
    }
}

#[inline]
fn ascii_byte_c_str(byte: u8) -> FolCStr {
    debug_assert!(byte < 128);
    FolCStr {
        ptr: unsafe { ASCII_SINGLE_BYTE.as_ptr().add(byte as usize) },
        len: 1,
    }
}

fn checked_c_str_capacity(len: usize) -> usize {
    len.checked_add(1)
        .filter(|&cap| cap <= isize::MAX as usize)
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"))
}

#[inline]
fn alloc_c_str_zeroed(len: usize) -> *mut u8 {
    debug_assert!(len > 0);
    if len > isize::MAX as usize {
        abort_fault("fol runtime fault: string length overflow");
    }
    STR_BUMP.with(|cell| unsafe { (*cell.get()).alloc_zeroed(len) })
}

#[inline]
fn alloc_c_str_try_write<F>(len: usize, f: F) -> FolCStr
where
    F: FnOnce(&mut [u8]) -> bool,
{
    if len == 0 {
        return empty_c_str();
    }
    if len > isize::MAX as usize {
        abort_fault("fol runtime fault: string length overflow");
    }
    if len <= STR_BUMP_MAX_INLINE {
        let (dst_ptr, chunk_ptr, end_pos) = STR_BUMP.with(|cell| unsafe {
            let bump = &mut *cell.get();
            let dst_ptr = bump.alloc_zeroed(len);
            (dst_ptr, bump.ptr, bump.pos)
        });
        let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, len) };
        if f(dst) {
            return FolCStr {
                ptr: dst_ptr as *const u8,
                len: len as u64,
            };
        }
        dst.fill(0);
        STR_BUMP.with(|cell| unsafe {
            let bump = &mut *cell.get();
            if bump.ptr == chunk_ptr && bump.pos == end_pos {
                bump.pos -= len;
            }
        });
        return empty_c_str();
    }
    let mut buf = vec![0u8; len];
    if !f(&mut buf) {
        return empty_c_str();
    }
    let ptr = buf.as_ptr();
    std::mem::forget(buf);
    FolCStr {
        ptr,
        len: len as u64,
    }
}

#[inline]
fn alloc_c_str_from_bytes(bytes: &[u8]) -> FolCStr {
    if bytes.is_empty() {
        return empty_c_str();
    }
    let len = bytes.len();
    let ptr = alloc_c_str_zeroed(len);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, len);
    }
    FolCStr {
        ptr: ptr as *const u8,
        len: len as u64,
    }
}

#[inline]
fn alloc_c_str_from_string(value: String) -> FolCStr {
    if value.is_empty() {
        return empty_c_str();
    }
    let len = value.len();
    if len <= STR_BUMP_MAX_INLINE {
        return alloc_c_str_from_bytes(value.as_bytes());
    }
    if len > isize::MAX as usize {
        abort_fault("fol runtime fault: string length overflow");
    }
    let bytes = value.into_bytes();
    let ptr = bytes.as_ptr();
    std::mem::forget(bytes);
    FolCStr {
        ptr,
        len: len as u64,
    }
}

#[inline]
fn alloc_c_str_from_fol_str(value: crate::memo::FolStr) -> FolCStr {
    let bytes = value.as_str().as_bytes();
    if bytes.is_empty() {
        return empty_c_str();
    }
    if bytes.len() <= STR_BUMP_MAX_INLINE {
        return alloc_c_str_from_bytes(bytes);
    }
    alloc_c_str_from_string(value.into_inner())
}

#[inline]
fn is_ascii_unicode_whitespace(b: u8) -> bool {
    b == b' ' || (0x09..=0x0d).contains(&b)
}

#[inline]
fn write_c_str(out: *mut FolCStr, value: FolCStr) {
    if !out.is_null() {
        unsafe {
            *out = value;
        }
    }
}

#[inline]
unsafe fn slice_from_c_str<'a>(ptr: *const u8, len: u64) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    let byte_len = isize::try_from(len)
        .ok()
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"));
    std::slice::from_raw_parts(ptr, byte_len)
}

#[inline]
unsafe fn cow_str_from_c_str<'a>(ptr: *const u8, len: u64) -> Cow<'a, str> {
    let bytes = slice_from_c_str(ptr, len);
    if crate::simd::utf8_valid_prefix_len(bytes) == bytes.len() {
        return Cow::Borrowed(std::str::from_utf8_unchecked(bytes));
    }
    String::from_utf8_lossy(bytes)
}

fn decode_char(code: u32) -> char {
    char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn write_stdout_display<T: crate::aggregate::FolEchoFormat + ?Sized>(value: &T) {
    let mut out = std::io::stdout().lock();
    if let Err(error) = write!(out, "{}", FolEchoDisplay(value)).and_then(|()| out.flush()) {
        handle_stdout_error(error);
    }
}

fn write_stderr_line_display<T: crate::aggregate::FolEchoFormat + ?Sized>(value: &T) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{}", FolEchoDisplay(value));
    let _ = err.flush();
}

// Process, CLI args, traps, and heap allocation.

#[no_mangle]
pub extern "C" fn fol_rt_init_args(argc: i32, argv: *const *const c_char) {
    if argc <= 0 || argv.is_null() {
        return;
    }
    let count = argc as usize;
    let mut args = Vec::with_capacity(count);
    for idx in 0..count {
        let raw = unsafe { *argv.add(idx) };
        if raw.is_null() {
            args.push(String::new());
        } else {
            let text = unsafe { CStr::from_ptr(raw) }
                .to_string_lossy()
                .into_owned();
            args.push(text);
        }
    }
    let _ = CLI_ARGS.set(args);
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_msg(ptr: *const u8, len: u64) -> ! {
    try_abort_active_attempt();
    let msg = unsafe { cow_str_from_c_str(ptr, len) };
    if msg.is_empty() {
        abort_fault("fol runtime fault: panic");
    }
    if msg.starts_with("fol runtime fault:") {
        abort_fault(msg.as_ref());
    }
    abort_fault(&format!("fol runtime fault: {msg}"));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_u64(v: u64) -> ! {
    try_abort_active_attempt();
    abort_fault(&format!("fol runtime fault: {v}"));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_i128(lo: u64, hi: u64) -> ! {
    try_abort_active_attempt();
    let value = i128_from_lo_hi(lo, hi);
    abort_fault(&format!("fol runtime fault: {value}"));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_u128(lo: u64, hi: u64) -> ! {
    try_abort_active_attempt();
    let value = u128_from_lo_hi(lo, hi);
    abort_fault(&format!("fol runtime fault: {value}"));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_overflow() -> ! {
    abort_fault("fol runtime fault: integer arithmetic overflowed");
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_div_zero() -> ! {
    abort_fault("fol runtime fault: division by zero");
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_bounds(idx: i64, len: i64) -> ! {
    try_abort_active_attempt();
    abort_fault(&format!(
        "fol runtime fault: index out of bounds: the len is {len} but the index is {idx}"
    ));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_unwrap() -> ! {
    abort_fault("fol runtime fault: attempted to unwrap nil shell");
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_unwrap_opt() -> ! {
    abort_fault("fol runtime fault: attempted to unwrap nil optional shell");
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_unwrap_err() -> ! {
    abort_fault("fol runtime fault: attempted to unwrap nil error shell");
}

#[no_mangle]
pub extern "C" fn fol_rt_assert_fail(ptr: *const u8, len: u64) -> ! {
    try_abort_active_attempt();
    let msg = unsafe { cow_str_from_c_str(ptr, len) };
    if msg.is_empty() {
        abort_fault("fol runtime fault: assertion failed");
    }
    abort_fault(&format!("fol runtime fault: assertion failed: {msg}"));
}

#[no_mangle]
pub extern "C" fn fol_rt_panic_null_foreign_handle() -> ! {
    abort_fault("fol runtime fault: foreign handle producer returned null");
}

fn cstr_input<'a>(ptr: *const u8, len: u64) -> (&'a [u8], usize) {
    if len > 0 && ptr.is_null() {
        abort_fault("fol runtime fault: foreign string pointer was null");
    }
    let byte_len = usize::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: string length overflow"));
    let alloc_size = checked_c_str_capacity(byte_len);
    (unsafe { slice_from_c_str(ptr, len) }, alloc_size)
}

fn validate_cstr_input<'a>(ptr: *const u8, len: u64) -> (&'a [u8], usize) {
    let (bytes, alloc_size) = cstr_input(ptr, len);
    if bytes.contains(&0) {
        abort_fault("fol runtime fault: foreign string contains interior NUL byte");
    }
    (bytes, alloc_size)
}

#[no_mangle]
pub extern "C" fn fol_rt_cstr_validate(ptr: *const u8, len: u64) {
    let _ = validate_cstr_input(ptr, len);
}

#[no_mangle]
pub extern "C" fn fol_rt_cstr_new(ptr: *const u8, len: u64) -> *mut u8 {
    let (bytes, alloc_size) = validate_cstr_input(ptr, len);
    let layout = Layout::from_size_align(alloc_size, 1)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid C string layout"));
    let buf = unsafe { std::alloc::alloc(layout) };
    if buf.is_null() {
        abort_fault("fol runtime fault: C string allocation failed");
    }
    unsafe {
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        }
        *buf.add(bytes.len()) = 0;
    }
    buf
}

#[no_mangle]
pub extern "C" fn fol_rt_cstr_free(cstr: *mut u8, len: u64) {
    if cstr.is_null() {
        return;
    }
    let Ok(byte_len) = usize::try_from(len) else {
        return;
    };
    let Some(alloc_size) = byte_len.checked_add(1) else {
        return;
    };
    if let Ok(layout) = Layout::from_size_align(alloc_size, 1) {
        unsafe {
            std::alloc::dealloc(cstr, layout);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_str_from_cstr(cstr: *const u8, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    if cstr.is_null() {
        write_c_str(out, empty_c_str());
        return;
    }
    let owned = unsafe { CStr::from_ptr(cstr as *const c_char) }
        .to_string_lossy()
        .into_owned();
    write_c_str(
        out,
        alloc_c_str_from_fol_str(crate::memo::FolStr::from(owned)),
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_alloc(size: u64, align: u64) -> *mut u8 {
    let align = normalize_align(align);
    if size == 0 {
        return align as *mut u8;
    }
    let byte_size = usize::try_from(size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: allocation size overflow"));
    let layout = Layout::from_size_align(byte_size, align)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
    let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
    if ptr.is_null() {
        abort_fault("fol runtime fault: allocation failed");
    }
    ptr
}

#[no_mangle]
pub extern "C" fn fol_rt_realloc(
    ptr: *mut u8,
    old_size: u64,
    new_size: u64,
    align: u64,
) -> *mut u8 {
    let align_usize = normalize_align(align);
    if old_size == 0 || ptr.is_null() {
        return fol_rt_alloc(new_size, align_usize as u64);
    }
    if new_size == 0 {
        fol_rt_free(ptr, old_size, align_usize as u64);
        return align_usize as *mut u8;
    }
    let old_bytes = usize::try_from(old_size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: allocation size overflow"));
    let new_bytes = usize::try_from(new_size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: allocation size overflow"));
    let old_layout = Layout::from_size_align(old_bytes, align_usize)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
    let _ = Layout::from_size_align(new_bytes, align_usize)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
    let new_ptr = unsafe { std::alloc::realloc(ptr, old_layout, new_bytes) };
    if new_ptr.is_null() {
        abort_fault("fol runtime fault: reallocation failed");
    }
    if new_bytes > old_bytes {
        unsafe {
            std::ptr::write_bytes(new_ptr.add(old_bytes), 0, new_bytes - old_bytes);
        }
    }
    new_ptr
}

#[no_mangle]
pub extern "C" fn fol_rt_free(ptr: *mut u8, size: u64, align: u64) {
    if size == 0 || ptr.is_null() {
        return;
    }
    let align = normalize_align(align);
    let Ok(byte_size) = usize::try_from(size) else {
        return;
    };
    if let Ok(layout) = Layout::from_size_align(byte_size, align) {
        unsafe {
            std::alloc::dealloc(ptr, layout);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_exit_process(code: i64) -> ! {
    std::process::exit(code as i32);
}

// Echo, stdout write, and stderr formatting.

#[no_mangle]
pub extern "C" fn fol_rt_echo_i64(v: i64) {
    crate::std::echo_ref(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_u64(v: u64) {
    crate::std::echo_ref(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_f64(v: f64) {
    crate::std::echo_ref(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_f32(v: f32) {
    crate::std::echo_ref(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_bool(v: u8) {
    let b = v != 0;
    crate::std::echo_ref(&b);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_char(v: u32) {
    let ch = decode_char(v);
    crate::std::echo_ref(&ch);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_str(ptr: *const u8, len: u64) {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let mut out = std::io::stdout().lock();
    if let Err(error) = out.write_all(bytes).and_then(|()| out.write_all(b"\n")) {
        handle_stdout_error(error);
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_write_i64(v: i64) {
    write_stdout_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_u64(v: u64) {
    write_stdout_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_f64(v: f64) {
    write_stdout_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_f32(v: f32) {
    write_stdout_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_bool(v: u8) {
    let b = v != 0;
    write_stdout_display(&b);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_char(v: u32) {
    let ch = decode_char(v);
    write_stdout_display(&ch);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_str(ptr: *const u8, len: u64) {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let mut out = std::io::stdout().lock();
    if let Err(error) = out.write_all(bytes).and_then(|()| out.flush()) {
        handle_stdout_error(error);
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_write_err_str(ptr: *const u8, len: u64) {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(bytes);
    let _ = err.flush();
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_str(ptr: *const u8, len: u64) {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(bytes);
    let _ = err.write_all(b"\n");
    let _ = err.flush();
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_i64(v: i64) {
    write_stderr_line_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_u64(v: u64) {
    write_stderr_line_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_f64(v: f64) {
    write_stderr_line_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_f32(v: f32) {
    write_stderr_line_display(&v);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_bool(v: u8) {
    let b = v != 0;
    write_stderr_line_display(&b);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_char(v: u32) {
    let ch = decode_char(v);
    write_stderr_line_display(&ch);
}

// String, character, parsing, and hashing operations.

#[no_mangle]
pub extern "C" fn fol_rt_str_concat(
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
    out: *mut FolCStr,
) {
    if out.is_null() {
        return;
    }
    let a = unsafe { slice_from_c_str(a_ptr, a_len) };
    let b = unsafe { slice_from_c_str(b_ptr, b_len) };
    let total = a
        .len()
        .checked_add(b.len())
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"));
    if total == 0 {
        write_c_str(out, empty_c_str());
        return;
    }
    let dst = alloc_c_str_zeroed(total);
    unsafe {
        if !a.is_empty() {
            std::ptr::copy_nonoverlapping(a.as_ptr(), dst, a.len());
        }
        if !b.is_empty() {
            std::ptr::copy_nonoverlapping(b.as_ptr(), dst.add(a.len()), b.len());
        }
    }
    write_c_str(
        out,
        FolCStr {
            ptr: dst as *const u8,
            len: total as u64,
        },
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_str_cmp(
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
) -> i64 {
    let a = unsafe { slice_from_c_str(a_ptr, a_len) };
    let b = unsafe { slice_from_c_str(b_ptr, b_len) };
    match a.cmp(b) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_str_eq(a_ptr: *const u8, a_len: u64, b_ptr: *const u8, b_len: u64) -> u8 {
    let a = unsafe { slice_from_c_str(a_ptr, a_len) };
    let b = unsafe { slice_from_c_str(b_ptr, b_len) };
    u8::from(a == b)
}

#[no_mangle]
pub extern "C" fn fol_rt_str_char_len(ptr: *const u8, len: u64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        return bytes.len() as i64;
    }
    if crate::simd::utf8_valid_prefix_len(bytes) == bytes.len() {
        return crate::simd::count_utf8_chars(bytes) as i64;
    }
    let text = String::from_utf8_lossy(bytes);
    crate::std::str_char_len(text.as_ref())
}

#[no_mangle]
pub extern "C" fn fol_rt_str_width(ptr: *const u8, len: u64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        return crate::simd::ascii_printable_count(bytes) as i64;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    crate::std::str_width(text.as_ref())
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_width(c: u32) -> i64 {
    crate::std::chr_width(decode_char(c))
}

#[no_mangle]
pub extern "C" fn fol_rt_str_sub(
    ptr: *const u8,
    len: u64,
    start: i64,
    count: i64,
    out: *mut FolCStr,
) {
    if out.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        let total = bytes.len();
        let from = start.clamp(0, total as i64) as usize;
        let until = (start.max(0) as usize)
            .saturating_add(count.max(0) as usize)
            .min(total)
            .max(from);
        write_c_str(out, alloc_c_str_from_bytes(&bytes[from..until]));
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let source = text.as_ref();
    let total = source.len();
    let mut from = start.clamp(0, total as i64) as usize;
    while from < total && !source.is_char_boundary(from) {
        from += 1;
    }
    let mut until = (start.max(0) as usize)
        .saturating_add(count.max(0) as usize)
        .min(total)
        .max(from);
    while until < total && !source.is_char_boundary(until) {
        until += 1;
    }
    write_c_str(out, alloc_c_str_from_bytes(&source.as_bytes()[from..until]));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_char(ptr: *const u8, len: u64, idx: i64) -> u32 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        if let Some(&b) = usize::try_from(idx).ok().and_then(|i| bytes.get(i)) {
            return u32::from(b);
        }
        if has_active_attempt() {
            try_abort_active_attempt();
            abort_fault("fol runtime fault: char index out of bounds");
        }
        let char_len = bytes.len();
        abort_fault(&format!(
            "fol runtime fault: char index out of bounds: the char len is {char_len} but the index is {idx}"
        ));
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    match usize::try_from(idx).ok().and_then(|i| text.chars().nth(i)) {
        Some(ch) => ch as u32,
        None => {
            if has_active_attempt() {
                drop(text);
                try_abort_active_attempt();
                abort_fault("fol runtime fault: char index out of bounds");
            }
            let char_len = text.chars().count();
            drop(text);
            abort_fault(&format!(
                "fol runtime fault: char index out of bounds: the char len is {char_len} but the index is {idx}"
            ))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_str_byte(ptr: *const u8, len: u64, idx: i64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    usize::try_from(idx)
        .ok()
        .and_then(|i| bytes.get(i))
        .map_or(-1, |&byte| i64::from(byte))
}

#[no_mangle]
pub extern "C" fn fol_rt_byte_to_str(b: i64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    if (0..=127).contains(&b) {
        write_c_str(out, ascii_byte_c_str(b as u8));
    } else {
        write_c_str(out, empty_c_str());
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_to_str(c: u32, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let ch = decode_char(c);
    let code = ch as u32;
    if code < 128 {
        write_c_str(out, ascii_byte_c_str(code as u8));
        return;
    }
    let mut buf = [0u8; 4];
    let encoded = ch.encode_utf8(&mut buf);
    write_c_str(out, alloc_c_str_from_bytes(encoded.as_bytes()));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_find(
    h_ptr: *const u8,
    h_len: u64,
    n_ptr: *const u8,
    n_len: u64,
) -> i64 {
    let h_bytes = unsafe { slice_from_c_str(h_ptr, h_len) };
    let n_bytes = unsafe { slice_from_c_str(n_ptr, n_len) };
    if crate::simd::utf8_valid_prefix_len(h_bytes) == h_bytes.len()
        && crate::simd::utf8_valid_prefix_len(n_bytes) == n_bytes.len()
    {
        return crate::simd::find_subslice(h_bytes, n_bytes).map_or(-1, |idx| idx as i64);
    }
    let haystack = String::from_utf8_lossy(h_bytes);
    let needle = String::from_utf8_lossy(n_bytes);
    crate::std::str_find(haystack.as_ref(), needle.as_ref())
}

#[no_mangle]
pub extern "C" fn fol_rt_str_find_from(
    h_ptr: *const u8,
    h_len: u64,
    n_ptr: *const u8,
    n_len: u64,
    start: i64,
) -> i64 {
    let Ok(start_idx) = usize::try_from(start) else {
        return -1;
    };
    let h_bytes = unsafe { slice_from_c_str(h_ptr, h_len) };
    let n_bytes = unsafe { slice_from_c_str(n_ptr, n_len) };
    if crate::simd::is_ascii_simd(h_bytes) && crate::simd::is_ascii_simd(n_bytes) {
        if start_idx > h_bytes.len() {
            return -1;
        }
        return crate::simd::find_subslice(&h_bytes[start_idx..], n_bytes)
            .map_or(-1, |hit| (start_idx + hit) as i64);
    }
    let haystack = unsafe { cow_str_from_c_str(h_ptr, h_len) };
    let needle = unsafe { cow_str_from_c_str(n_ptr, n_len) };
    crate::std::str_find_from(haystack.as_ref(), needle.as_ref(), start)
}

#[no_mangle]
pub extern "C" fn fol_rt_str_replace(
    s_ptr: *const u8,
    s_len: u64,
    f_ptr: *const u8,
    f_len: u64,
    t_ptr: *const u8,
    t_len: u64,
    out: *mut FolCStr,
) {
    if out.is_null() {
        return;
    }
    let s_bytes = unsafe { slice_from_c_str(s_ptr, s_len) };
    let f_bytes = unsafe { slice_from_c_str(f_ptr, f_len) };
    let t_bytes = unsafe { slice_from_c_str(t_ptr, t_len) };
    if crate::simd::is_ascii_simd(s_bytes)
        && crate::simd::is_ascii_simd(f_bytes)
        && crate::simd::is_ascii_simd(t_bytes)
    {
        if f_bytes.is_empty() {
            write_c_str(out, alloc_c_str_from_bytes(s_bytes));
            return;
        }
        let Some(first) = crate::simd::find_subslice(s_bytes, f_bytes) else {
            write_c_str(out, alloc_c_str_from_bytes(s_bytes));
            return;
        };
        let flen = f_bytes.len();
        if flen == t_bytes.len() {
            let dst_ptr = alloc_c_str_zeroed(s_bytes.len());
            let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, s_bytes.len()) };
            dst.copy_from_slice(s_bytes);
            let mut pos = first;
            loop {
                dst[pos..pos + flen].copy_from_slice(t_bytes);
                let next_start = pos + flen;
                let Some(rel) = crate::simd::find_subslice(&s_bytes[next_start..], f_bytes) else {
                    break;
                };
                pos = next_start + rel;
            }
            write_c_str(
                out,
                FolCStr {
                    ptr: dst_ptr as *const u8,
                    len: s_bytes.len() as u64,
                },
            );
            return;
        }
        let mut buf = Vec::with_capacity(s_bytes.len());
        let mut cursor = 0usize;
        let mut hit = first;
        loop {
            buf.extend_from_slice(&s_bytes[cursor..hit]);
            buf.extend_from_slice(t_bytes);
            cursor = hit + flen;
            let Some(rel) = crate::simd::find_subslice(&s_bytes[cursor..], f_bytes) else {
                break;
            };
            hit = cursor + rel;
        }
        buf.extend_from_slice(&s_bytes[cursor..]);
        let res = if buf.len() <= STR_BUMP_MAX_INLINE {
            alloc_c_str_from_bytes(&buf)
        } else {
            let len = buf.len() as u64;
            let ptr = buf.as_ptr();
            std::mem::forget(buf);
            FolCStr { ptr, len }
        };
        write_c_str(out, res);
        return;
    }
    let text = unsafe { cow_str_from_c_str(s_ptr, s_len) };
    let from = unsafe { cow_str_from_c_str(f_ptr, f_len) };
    let to = unsafe { cow_str_from_c_str(t_ptr, t_len) };
    let result = crate::std::str_replace(text.as_ref(), from.as_ref(), to.as_ref());
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_trim(ptr: *const u8, len: u64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out, empty_c_str());
        return;
    }
    if crate::simd::is_ascii_simd(bytes) {
        let mut start = 0usize;
        let mut end = bytes.len();
        while start < end && is_ascii_unicode_whitespace(bytes[start]) {
            start += 1;
        }
        while end > start && is_ascii_unicode_whitespace(bytes[end - 1]) {
            end -= 1;
        }
        write_c_str(out, alloc_c_str_from_bytes(&bytes[start..end]));
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    write_c_str(out, alloc_c_str_from_bytes(text.trim().as_bytes()));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_upper(ptr: *const u8, len: u64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out, empty_c_str());
        return;
    }
    if crate::simd::is_ascii_simd(bytes) {
        let dst_ptr = alloc_c_str_zeroed(bytes.len());
        let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, bytes.len()) };
        crate::simd::ascii_change_case(bytes, dst, true);
        write_c_str(
            out,
            FolCStr {
                ptr: dst_ptr as *const u8,
                len: bytes.len() as u64,
            },
        );
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    write_c_str(out, alloc_c_str_from_string(text.to_uppercase()));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_lower(ptr: *const u8, len: u64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out, empty_c_str());
        return;
    }
    if crate::simd::is_ascii_simd(bytes) {
        let dst_ptr = alloc_c_str_zeroed(bytes.len());
        let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, bytes.len()) };
        crate::simd::ascii_change_case(bytes, dst, false);
        write_c_str(
            out,
            FolCStr {
                ptr: dst_ptr as *const u8,
                len: bytes.len() as u64,
            },
        );
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    write_c_str(out, alloc_c_str_from_string(text.to_lowercase()));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_valid_utf8(ptr: *const u8, len: u64) -> u8 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    u8::from(crate::std::bytes_valid_utf8(bytes))
}

#[no_mangle]
pub extern "C" fn fol_rt_str_normalize(ptr: *const u8, len: u64, form: i64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out, empty_c_str());
        return;
    }
    if crate::simd::is_ascii_simd(bytes) {
        write_c_str(out, alloc_c_str_from_bytes(bytes));
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    if let Some(norm_form) = crate::normalize::Form::from_selector(form) {
        let normalized = crate::normalize::normalize(text.as_ref(), norm_form);
        write_c_str(out, alloc_c_str_from_string(normalized));
    } else {
        write_c_str(out, alloc_c_str_from_bytes(text.as_bytes()));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_str_is_normalized(ptr: *const u8, len: u64, form: i64) -> u8 {
    if !(0..=3).contains(&form) {
        return 0;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        return 1;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    u8::from(crate::std::str_is_normalized(text.as_ref(), form))
}

#[no_mangle]
pub extern "C" fn fol_rt_int_to_str(v: i64, out: *mut FolCStr) {
    if out.is_null() {
        return;
    }
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    let neg = v < 0;
    let mut n = v.unsigned_abs();
    while n >= 100 {
        let idx = ((n % 100) as usize) * 2;
        n /= 100;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[idx];
        buf[pos + 1] = DEC_DIGITS_LUT[idx + 1];
    }
    if n >= 10 {
        let idx = (n as usize) * 2;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[idx];
        buf[pos + 1] = DEC_DIGITS_LUT[idx + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + (n as u8);
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    write_c_str(out, alloc_c_str_from_bytes(&buf[pos..]));
}

#[no_mangle]
pub extern "C" fn fol_rt_float_to_str(v: f64, out: *mut FolCStr) {
    let result = crate::std::flt_to_str_exact(v);
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_float_to_str_fixed(v: f64, decimals: i64, out: *mut FolCStr) {
    let result = crate::std::float_to_str(v, decimals);
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_parse_int(ptr: *const u8, len: u64, out_ok: *mut u8) -> i64 {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    match text.trim().parse::<i64>() {
        Ok(value) => {
            if !out_ok.is_null() {
                unsafe { *out_ok = 1 };
            }
            value
        }
        Err(_) => {
            if !out_ok.is_null() {
                unsafe { *out_ok = 0 };
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_parse_flt(ptr: *const u8, len: u64, out_ok: *mut u8) -> f64 {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    match text.trim().parse::<f64>() {
        Ok(value) => {
            if !out_ok.is_null() {
                unsafe { *out_ok = 1 };
            }
            value
        }
        Err(_) => {
            if !out_ok.is_null() {
                unsafe { *out_ok = 0 };
            }
            0.0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_upper(c: u32) -> u32 {
    crate::std::chr_upper(decode_char(c)) as u32
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_lower(c: u32) -> u32 {
    crate::std::chr_lower(decode_char(c)) as u32
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_is_alpha(c: u32) -> u8 {
    u8::from(crate::std::chr_is_alpha(decode_char(c)))
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_is_digit(c: u32) -> u8 {
    u8::from(crate::std::chr_is_digit(decode_char(c)))
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_is_space(c: u32) -> u8 {
    u8::from(crate::std::chr_is_space(decode_char(c)))
}

#[no_mangle]
pub extern "C" fn fol_rt_hash_bytes(ptr: *const u8, len: u64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    crate::std::hash_bytes(bytes)
}

// Dynamic vectors.

#[no_mangle]
pub extern "C" fn fol_rt_vec_new(
    elem_size: u64,
    elem_align: u64,
    initial_cap: u64,
    out: *mut FolCVec,
) {
    if out.is_null() {
        return;
    }
    let align = normalize_align(elem_align);
    if elem_size == 0 || initial_cap == 0 {
        unsafe {
            *out = FolCVec {
                ptr: align as *mut u8,
                len: 0,
                cap: if elem_size == 0 { initial_cap } else { 0 },
            };
        }
        return;
    }
    let total_bytes = initial_cap
        .checked_mul(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: vector capacity overflow"));
    let ptr = fol_rt_alloc(total_bytes, align as u64);
    unsafe {
        *out = FolCVec {
            ptr,
            len: 0,
            cap: initial_cap,
        };
    }
}

fn vec_reserve_positive(vec: *mut FolCVec, additional: u64, elem_size: u64, elem_align: u64) {
    if vec.is_null() || additional == 0 {
        return;
    }
    let header = unsafe { &mut *vec };
    let needed = header
        .len
        .checked_add(additional)
        .unwrap_or_else(|| abort_fault("fol runtime fault: vector capacity overflow"));
    if needed <= header.cap {
        return;
    }
    if elem_size == 0 {
        header.cap = needed;
        return;
    }
    let new_cap = header.cap.saturating_mul(2).max(needed).max(4);
    let old_bytes = header
        .cap
        .checked_mul(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: vector capacity overflow"));
    let new_bytes = new_cap
        .checked_mul(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: vector capacity overflow"));
    let new_ptr = if header.cap == 0 || header.ptr.is_null() {
        fol_rt_alloc(new_bytes, elem_align)
    } else {
        fol_rt_realloc(header.ptr, old_bytes, new_bytes, elem_align)
    };
    header.ptr = new_ptr;
    header.cap = new_cap;
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_reserve(
    vec: *mut FolCVec,
    additional: i64,
    elem_size: u64,
    elem_align: u64,
) {
    if vec.is_null() || additional <= 0 {
        return;
    }
    vec_reserve_positive(vec, additional as u64, elem_size, elem_align);
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_push(
    vec: *mut FolCVec,
    elem: *const u8,
    elem_size: u64,
    elem_align: u64,
) {
    if vec.is_null() {
        return;
    }
    vec_reserve_positive(vec, 1, elem_size, elem_align);
    let header = unsafe { &mut *vec };
    let idx = header.len as usize;
    let es = elem_size as usize;
    if es > 0 {
        if elem.is_null() {
            abort_fault("fol runtime fault: null element pointer in vec_push");
        }
        unsafe {
            let dst = header.ptr.add(idx * es);
            std::ptr::copy_nonoverlapping(elem, dst, es);
        }
    }
    header.len += 1;
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_pop(vec: *mut FolCVec, out_elem: *mut u8, elem_size: u64) -> u8 {
    if vec.is_null() {
        return 0;
    }
    let header = unsafe { &mut *vec };
    if header.len == 0 {
        return 0;
    }
    header.len -= 1;
    let es = elem_size as usize;
    if es > 0 && !out_elem.is_null() {
        unsafe {
            let src = header.ptr.add((header.len as usize) * es);
            std::ptr::copy_nonoverlapping(src, out_elem, es);
        }
    }
    1
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_insert(
    vec: *mut FolCVec,
    idx: i64,
    elem: *const u8,
    elem_size: u64,
    elem_align: u64,
) {
    if vec.is_null() {
        return;
    }
    let len = unsafe { (*vec).len };
    let pos = match usize::try_from(idx) {
        Ok(pos) if (pos as u64) <= len => pos,
        _ => {
            try_abort_active_attempt();
            abort_fault(&format!(
                "fol runtime fault: insert index out of bounds: the len is {len} but the index is {idx}"
            ))
        }
    };
    vec_reserve_positive(vec, 1, elem_size, elem_align);
    let header = unsafe { &mut *vec };
    let es = elem_size as usize;
    let len_usize = header.len as usize;
    if es > 0 {
        if elem.is_null() {
            abort_fault("fol runtime fault: null element pointer in vec_insert");
        }
        unsafe {
            let slot = header.ptr.add(pos * es);
            if pos < len_usize {
                std::ptr::copy(slot, header.ptr.add((pos + 1) * es), (len_usize - pos) * es);
            }
            std::ptr::copy_nonoverlapping(elem, slot, es);
        }
    }
    header.len += 1;
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_remove(
    vec: *mut FolCVec,
    idx: i64,
    out_elem: *mut u8,
    elem_size: u64,
) {
    if vec.is_null() {
        return;
    }
    let header = unsafe { &mut *vec };
    let len = header.len;
    let pos = match usize::try_from(idx) {
        Ok(pos) if (pos as u64) < len => pos,
        _ => {
            try_abort_active_attempt();
            abort_fault(&format!(
                "fol runtime fault: index out of bounds: the len is {len} but the index is {idx}"
            ))
        }
    };
    let es = elem_size as usize;
    let len_usize = len as usize;
    if es > 0 {
        unsafe {
            let slot = header.ptr.add(pos * es);
            if !out_elem.is_null() {
                std::ptr::copy_nonoverlapping(slot, out_elem, es);
            }
            if pos + 1 < len_usize {
                std::ptr::copy(
                    header.ptr.add((pos + 1) * es),
                    slot,
                    (len_usize - pos - 1) * es,
                );
            }
        }
    }
    header.len -= 1;
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_clear(vec: *mut FolCVec) {
    if !vec.is_null() {
        unsafe {
            (*vec).len = 0;
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_truncate(vec: *mut FolCVec, new_len: i64) {
    if vec.is_null() {
        return;
    }
    if new_len < 0 {
        try_abort_active_attempt();
        abort_fault(&format!(
            "fol runtime fault: truncate count cannot be negative: {new_len}"
        ));
    }
    let header = unsafe { &mut *vec };
    let target = new_len as u64;
    if target < header.len {
        header.len = target;
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_swap(vec: *mut FolCVec, a: i64, b: i64, elem_size: u64) {
    if vec.is_null() {
        return;
    }
    let header = unsafe { &mut *vec };
    let len = header.len;
    let left = match usize::try_from(a) {
        Ok(pos) if (pos as u64) < len => pos,
        _ => {
            try_abort_active_attempt();
            abort_fault(&format!(
                "fol runtime fault: index out of bounds: the len is {len} but the index is {a}"
            ))
        }
    };
    let right = match usize::try_from(b) {
        Ok(pos) if (pos as u64) < len => pos,
        _ => {
            try_abort_active_attempt();
            abort_fault(&format!(
                "fol runtime fault: index out of bounds: the len is {len} but the index is {b}"
            ))
        }
    };
    let es = elem_size as usize;
    if left == right || es == 0 {
        return;
    }
    unsafe {
        let pa = header.ptr.add(left * es);
        let pb = header.ptr.add(right * es);
        std::ptr::swap_nonoverlapping(pa, pb, es);
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_slice(
    vec: *const FolCVec,
    start: i64,
    end: i64,
    elem_size: u64,
    elem_align: u64,
    out: *mut FolCVec,
) {
    if out.is_null() {
        return;
    }
    if vec.is_null() {
        fol_rt_vec_new(elem_size, elem_align, 0, out);
        return;
    }
    let (src_ptr, len) = unsafe { ((*vec).ptr, (*vec).len as usize) };
    let s = crate::portable_index::slice_bound(start, len);
    let e = crate::portable_index::slice_bound(end, len).max(s);
    let count = (e - s) as u64;
    let mut fresh = FolCVec {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    fol_rt_vec_new(elem_size, elem_align, count, &mut fresh);
    fresh.len = count;
    let es = elem_size as usize;
    if count > 0 && es > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(src_ptr.add(s * es), fresh.ptr, (count as usize) * es);
        }
    }
    unsafe {
        *out = fresh;
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_sort_i64(vec: *mut FolCVec) {
    if vec.is_null() {
        return;
    }
    let header = unsafe { &mut *vec };
    if header.len <= 1 || header.ptr.is_null() {
        return;
    }
    let slice =
        unsafe { std::slice::from_raw_parts_mut(header.ptr as *mut i64, header.len as usize) };
    slice.sort();
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_sort_u64(vec: *mut FolCVec) {
    if vec.is_null() {
        return;
    }
    let header = unsafe { &mut *vec };
    if header.len <= 1 || header.ptr.is_null() {
        return;
    }
    let slice =
        unsafe { std::slice::from_raw_parts_mut(header.ptr as *mut u64, header.len as usize) };
    slice.sort();
}

#[no_mangle]
pub extern "C" fn fol_rt_vec_sort_f64(vec: *mut FolCVec) {
    if vec.is_null() {
        return;
    }
    let header = unsafe { &mut *vec };
    if header.len <= 1 || header.ptr.is_null() {
        return;
    }
    let slice =
        unsafe { std::slice::from_raw_parts_mut(header.ptr as *mut f64, header.len as usize) };
    slice.sort_by(|left, right| match (left.is_nan(), right.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left.partial_cmp(right).unwrap_or(Ordering::Equal),
    });
}

// Shared and weak reference-counted heap blocks.

unsafe fn rc_header_mut(payload_ptr: *mut u8) -> &'static mut FolRcHeader {
    &mut *(payload_ptr.sub(std::mem::size_of::<FolRcHeader>()) as *mut FolRcHeader)
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_new(elem_size: u64, elem_align: u64) -> *mut u8 {
    let align = normalize_align(elem_align).max(std::mem::size_of::<FolRcHeader>());
    let total = (align as u64)
        .checked_add(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: rc allocation size overflow"));
    let base = fol_rt_alloc(total, align as u64);
    unsafe {
        let payload = base.add(align);
        let header = payload.sub(std::mem::size_of::<FolRcHeader>()) as *mut FolRcHeader;
        header.write(FolRcHeader {
            strong: 1,
            weak: 1,
            alloc_size: total,
            alloc_align: align as u64,
        });
        payload
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_inc(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let header = unsafe { rc_header_mut(payload_ptr) };
    header.strong = header
        .strong
        .checked_add(1)
        .unwrap_or_else(|| abort_fault("fol runtime fault: reference count overflow"));
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_dec(payload_ptr: *mut u8) -> u8 {
    if payload_ptr.is_null() {
        return 0;
    }
    let header = unsafe { rc_header_mut(payload_ptr) };
    if header.strong <= 0 {
        return 0;
    }
    header.strong -= 1;
    if header.strong == 0 {
        return 1;
    }
    0
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_weak_downgrade(payload_ptr: *mut u8) -> *mut u8 {
    if payload_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let header = unsafe { rc_header_mut(payload_ptr) };
    header.weak = header
        .weak
        .checked_add(1)
        .unwrap_or_else(|| abort_fault("fol runtime fault: weak reference count overflow"));
    payload_ptr
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_weak_upgrade(payload_ptr: *mut u8) -> *mut u8 {
    if payload_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let header = unsafe { rc_header_mut(payload_ptr) };
    if header.strong > 0 {
        header.strong = header
            .strong
            .checked_add(1)
            .unwrap_or_else(|| abort_fault("fol runtime fault: reference count overflow"));
        return payload_ptr;
    }
    std::ptr::null_mut()
}

#[no_mangle]
pub extern "C" fn fol_rt_rc_weak_dec(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let header = unsafe { rc_header_mut(payload_ptr) };
    if header.weak <= 0 {
        return;
    }
    header.weak -= 1;
    if header.weak == 0 && header.strong == 0 {
        let alloc_size = header.alloc_size;
        let alloc_align = header.alloc_align;
        let base = unsafe { payload_ptr.sub(alloc_align as usize) };
        fol_rt_free(base, alloc_size, alloc_align);
    }
}

// Math, time, process, and environment.

#[no_mangle]
pub extern "C" fn fol_rt_pow_i64(base: i64, exp: i64) -> i64 {
    if exp < 0 {
        try_abort_active_attempt();
        abort_fault(&format!(
            "fol runtime fault: negative integer exponent: {exp}"
        ));
    }
    if exp == 0 {
        return 1;
    }
    if let Ok(u_exp) = u32::try_from(exp) {
        return base.checked_pow(u_exp).unwrap_or_else(|| {
            abort_fault("fol runtime fault: integer exponentiation overflowed")
        });
    }
    match base {
        0 => 0,
        1 => 1,
        -1 => {
            if exp & 1 == 0 {
                1
            } else {
                -1
            }
        }
        _ => abort_fault("fol runtime fault: integer exponentiation overflowed"),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_pow_u64(base: u64, exp: u64) -> u64 {
    if exp == 0 {
        return 1;
    }
    if let Ok(u_exp) = u32::try_from(exp) {
        return base.checked_pow(u_exp).unwrap_or_else(|| {
            abort_fault("fol runtime fault: integer exponentiation overflowed")
        });
    }
    match base {
        0 => 0,
        1 => 1,
        _ => abort_fault("fol runtime fault: integer exponentiation overflowed"),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_pow_f64(base: f64, exp: f64) -> f64 {
    crate::builtins::pow_float(base, exp)
}

#[no_mangle]
pub extern "C" fn fol_rt_sqrt_f64(v: f64) -> f64 {
    if v < 0.0 {
        try_abort_active_attempt();
        abort_fault(&format!(
            "fol runtime fault: sqrt of a negative number: {v}"
        ));
    }
    v.sqrt()
}

#[no_mangle]
pub extern "C" fn fol_rt_sin_f64(v: f64) -> f64 {
    crate::builtins::sin(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_cos_f64(v: f64) -> f64 {
    crate::builtins::cos(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_tan_f64(v: f64) -> f64 {
    crate::builtins::tan(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_asin_f64(v: f64) -> f64 {
    crate::builtins::asin(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_acos_f64(v: f64) -> f64 {
    crate::builtins::acos(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_atan_f64(v: f64) -> f64 {
    crate::builtins::atan(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_atan2_f64(y: f64, x: f64) -> f64 {
    crate::builtins::atan2(y, x)
}

#[no_mangle]
pub extern "C" fn fol_rt_ln_f64(v: f64) -> f64 {
    crate::builtins::ln(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_log2_f64(v: f64) -> f64 {
    crate::builtins::log2(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_log10_f64(v: f64) -> f64 {
    crate::builtins::log10(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_exp_f64(v: f64) -> f64 {
    crate::builtins::exp(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_hypot_f64(x: f64, y: f64) -> f64 {
    crate::builtins::hypot(x, y)
}

#[no_mangle]
pub extern "C" fn fol_rt_floor_f64(v: f64) -> f64 {
    crate::builtins::flt_floor_f(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_ceil_f64(v: f64) -> f64 {
    crate::builtins::flt_ceil_f(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_trunc_f64(v: f64) -> f64 {
    crate::builtins::flt_trunc_f(v)
}

#[no_mangle]
pub extern "C" fn fol_rt_round_f64(v: f64) -> f64 {
    v.round()
}

#[no_mangle]
pub extern "C" fn fol_rt_rem_f64(left: f64, right: f64) -> f64 {
    crate::builtins::flt_rem(left, right)
}

#[no_mangle]
pub extern "C" fn fol_rt_mul_add_f64(v: f64, mul: f64, add: f64) -> f64 {
    crate::builtins::flt_mul_add(v, mul, add)
}

#[no_mangle]
pub extern "C" fn fol_rt_copysign_f64(v: f64, sign: f64) -> f64 {
    crate::builtins::flt_copysign(v, sign)
}

#[no_mangle]
pub extern "C" fn fol_rt_next_after_f64(v: f64, target: f64) -> f64 {
    crate::builtins::flt_next_after(v, target)
}

#[no_mangle]
pub extern "C" fn fol_rt_now_ms() -> i64 {
    crate::std::now_ms()
}

#[no_mangle]
pub extern "C" fn fol_rt_now_ns() -> i64 {
    crate::std::now_ns()
}

#[no_mangle]
pub extern "C" fn fol_rt_mono_ns() -> i64 {
    crate::std::mono_ns()
}

#[no_mangle]
pub extern "C" fn fol_rt_clock_monotonic_ns() -> u64 {
    crate::std::clock_monotonic_ns()
}

#[no_mangle]
pub extern "C" fn fol_rt_sleep_ms(ms: i64) -> i64 {
    crate::std::sleep_ms(ms)
}

#[no_mangle]
pub extern "C" fn fol_rt_process_id() -> i64 {
    crate::std::process_id()
}

#[no_mangle]
pub extern "C" fn fol_rt_arg_count() -> i64 {
    if let Some(args) = CLI_ARGS.get() {
        return args.len().saturating_sub(1) as i64;
    }
    crate::std::arg_count()
}

#[no_mangle]
pub extern "C" fn fol_rt_arg_program(out: *mut FolCStr) {
    if let Some(args) = CLI_ARGS.get() {
        let program = args.first().map(String::as_str).unwrap_or("");
        write_c_str(out, alloc_c_str_from_bytes(program.as_bytes()));
        return;
    }
    let program = crate::std::arg_program();
    write_c_str(out, alloc_c_str_from_fol_str(program));
}

#[no_mangle]
pub extern "C" fn fol_rt_arg_at(idx: i64, out: *mut FolCStr) -> u8 {
    let Some(arg_index) = usize::try_from(idx).ok().and_then(|pos| pos.checked_add(1)) else {
        write_c_str(out, empty_c_str());
        return 0;
    };
    if let Some(args) = CLI_ARGS.get() {
        match args.get(arg_index) {
            Some(arg) => {
                write_c_str(out, alloc_c_str_from_bytes(arg.as_bytes()));
                return 1;
            }
            None => {
                write_c_str(out, empty_c_str());
                return 0;
            }
        }
    }
    match std::env::args_os().nth(arg_index) {
        Some(arg) => {
            let owned = arg.to_string_lossy().into_owned();
            write_c_str(out, alloc_c_str_from_string(owned));
            1
        }
        None => {
            write_c_str(out, empty_c_str());
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_env_var(k_ptr: *const u8, k_len: u64, out: *mut FolCStr) -> u8 {
    let key = unsafe { cow_str_from_c_str(k_ptr, k_len) };
    match std::env::var(key.as_ref()) {
        Ok(value) => {
            write_c_str(out, alloc_c_str_from_string(value));
            1
        }
        Err(_) => {
            write_c_str(out, empty_c_str());
            0
        }
    }
}

// Aligned byte storage and ordered sets / maps.

const INLINE_BYTES_CAP: usize = 16;
const INLINE_BYTES_ALIGN: usize = 8;

#[derive(Clone, Copy)]
union AlignedData {
    inline: [u64; 2],
    heap: *mut u8,
}

struct AlignedBytes {
    data: AlignedData,
    size: u32,
    align: u32,
}

unsafe impl Send for AlignedBytes {}

#[repr(transparent)]
struct SendPtr(*mut u8);

unsafe impl Send for SendPtr {}

impl AlignedBytes {
    #[inline]
    fn fits_inline(size: usize, align: usize) -> bool {
        size <= INLINE_BYTES_CAP && align <= INLINE_BYTES_ALIGN
    }

    #[inline]
    fn pack_dims(size: usize, align: usize) -> (u32, u32) {
        let s = u32::try_from(size)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: item size exceeds u32 range"));
        let a = u32::try_from(align)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: item alignment exceeds u32 range"));
        (s, a)
    }

    fn zeroed(size: usize, align: usize) -> Self {
        let (s, a) = Self::pack_dims(size, align);
        if size == 0 || Self::fits_inline(size, align) {
            return Self {
                data: AlignedData { inline: [0, 0] },
                size: s,
                align: a,
            };
        }
        let layout = Layout::from_size_align(size, align)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            abort_fault("fol runtime fault: allocation failed");
        }
        Self {
            data: AlignedData { heap: ptr },
            size: s,
            align: a,
        }
    }

    fn from_raw(src: *const u8, size: usize, align: usize, null_fault: &str) -> Self {
        let (s, a) = Self::pack_dims(size, align);
        if size == 0 {
            return Self {
                data: AlignedData { inline: [0, 0] },
                size: 0,
                align: a,
            };
        }
        if src.is_null() {
            abort_fault(null_fault);
        }
        if Self::fits_inline(size, align) {
            let mut inline = [0u64; 2];
            unsafe {
                std::ptr::copy_nonoverlapping(src, inline.as_mut_ptr() as *mut u8, size);
            }
            return Self {
                data: AlignedData { inline },
                size: s,
                align: a,
            };
        }
        let layout = Layout::from_size_align(size, align)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
        let ptr = unsafe { std::alloc::alloc(layout) };
        if ptr.is_null() {
            abort_fault("fol runtime fault: allocation failed");
        }
        unsafe {
            std::ptr::copy_nonoverlapping(src, ptr, size);
        }
        Self {
            data: AlignedData { heap: ptr },
            size: s,
            align: a,
        }
    }

    #[inline]
    fn byte_len(&self) -> usize {
        self.size as usize
    }

    #[inline]
    fn is_heap(&self) -> bool {
        let size = self.size as usize;
        size > 0 && !Self::fits_inline(size, self.align as usize)
    }

    #[inline]
    fn as_ptr(&self) -> *const u8 {
        if self.size == 0 {
            return self.align as usize as *const u8;
        }
        if self.is_heap() {
            unsafe { self.data.heap as *const u8 }
        } else {
            unsafe { self.data.inline.as_ptr() as *const u8 }
        }
    }

    #[inline]
    fn as_mut_ptr(&mut self) -> *mut u8 {
        if self.size == 0 {
            return self.align as usize as *mut u8;
        }
        if self.is_heap() {
            unsafe { self.data.heap }
        } else {
            unsafe { self.data.inline.as_mut_ptr() as *mut u8 }
        }
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        let size = self.size as usize;
        if size == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.as_ptr(), size) }
        }
    }
}

impl Clone for AlignedBytes {
    #[inline]
    fn clone(&self) -> Self {
        if !self.is_heap() {
            Self {
                data: self.data,
                size: self.size,
                align: self.align,
            }
        } else {
            Self::from_raw(
                self.as_ptr(),
                self.size as usize,
                self.align as usize,
                "fol runtime fault: null pointer in container clone",
            )
        }
    }
}

impl Drop for AlignedBytes {
    #[inline]
    fn drop(&mut self) {
        if self.is_heap() {
            let ptr = unsafe { self.data.heap };
            if let Ok(layout) = Layout::from_size_align(self.size as usize, self.align as usize) {
                unsafe {
                    std::alloc::dealloc(ptr, layout);
                }
            }
        }
    }
}

#[derive(Clone)]
struct CmpBytes {
    bytes: AlignedBytes,
    cmp_fn: Option<FolCmpFn>,
}

impl Ord for CmpBytes {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.cmp_fn {
            Some(cmp) => cmp(self.bytes.as_ptr(), other.bytes.as_ptr()).cmp(&0),
            None => self.bytes.as_slice().cmp(other.bytes.as_slice()),
        }
    }
}

impl PartialOrd for CmpBytes {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for CmpBytes {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for CmpBytes {}

#[derive(Clone)]
struct FolCSet {
    inner: BTreeSet<CmpBytes>,
    elem_size: usize,
    elem_align: usize,
    cmp_fn: Option<FolCmpFn>,
}

#[derive(Clone)]
struct FolCMap {
    inner: BTreeMap<CmpBytes, AlignedBytes>,
    key_size: usize,
    key_align: usize,
    val_size: usize,
    val_align: usize,
    key_cmp_fn: Option<FolCmpFn>,
}

fn validate_item_layout(size: u64, align: u64) -> (usize, usize) {
    let align_usize = normalize_align(align);
    let size_usize = isize::try_from(size)
        .ok()
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or_else(|| abort_fault("fol runtime fault: allocation size overflow"));
    if size_usize > 0 {
        let _ = Layout::from_size_align(size_usize, align_usize)
            .unwrap_or_else(|_| abort_fault("fol runtime fault: invalid allocation layout"));
    }
    (size_usize, align_usize)
}

fn validate_opt_payload_offset(payload_offset: u64, val_size: usize) -> usize {
    let offset = isize::try_from(payload_offset)
        .ok()
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or_else(|| abort_fault("fol runtime fault: invalid optional payload offset"));
    if val_size > 0 && offset == 0 {
        abort_fault("fol runtime fault: invalid optional payload offset");
    }
    let total = offset
        .checked_add(val_size)
        .filter(|&end| end <= isize::MAX as usize)
        .unwrap_or_else(|| abort_fault("fol runtime fault: invalid optional payload offset"));
    let _ = total;
    offset
}

fn write_opt_val(
    out_opt_val: *mut u8,
    payload_offset: u64,
    val_size: usize,
    value: Option<&AlignedBytes>,
) {
    if out_opt_val.is_null() {
        return;
    }
    let offset = validate_opt_payload_offset(payload_offset, val_size);
    unsafe {
        match value {
            Some(bytes) => {
                *out_opt_val = 1;
                if offset > 1 {
                    std::ptr::write_bytes(out_opt_val.add(1), 0, offset - 1);
                }
                if val_size > 0 {
                    std::ptr::copy(bytes.as_ptr(), out_opt_val.add(offset), val_size);
                }
            }
            None => {
                *out_opt_val = 0;
                if offset > 1 {
                    std::ptr::write_bytes(out_opt_val.add(1), 0, offset - 1);
                }
                if val_size > 0 {
                    std::ptr::write_bytes(out_opt_val.add(offset), 0, val_size);
                }
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_set_new(
    elem_size: u64,
    elem_align: u64,
    cmp_fn: Option<extern "C" fn(*const u8, *const u8) -> i32>,
) -> *mut u8 {
    let (elem_size, elem_align) = validate_item_layout(elem_size, elem_align);
    let set = Box::new(FolCSet {
        inner: BTreeSet::new(),
        elem_size,
        elem_align,
        cmp_fn,
    });
    Box::into_raw(set) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_set_insert(set: *mut u8, elem: *const u8) {
    if set.is_null() {
        return;
    }
    let target = unsafe { &mut *(set as *mut FolCSet) };
    let item = CmpBytes {
        bytes: AlignedBytes::from_raw(
            elem,
            target.elem_size,
            target.elem_align,
            "fol runtime fault: null element pointer in set_insert",
        ),
        cmp_fn: target.cmp_fn,
    };
    target.inner.insert(item);
}

#[no_mangle]
pub extern "C" fn fol_rt_set_contains(set: *mut u8, elem: *const u8) -> u8 {
    if set.is_null() {
        return 0;
    }
    let target = unsafe { &*(set as *const FolCSet) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            elem,
            target.elem_size,
            target.elem_align,
            "fol runtime fault: null element pointer in set_contains",
        ),
        cmp_fn: target.cmp_fn,
    };
    u8::from(target.inner.contains(&probe))
}

#[no_mangle]
pub extern "C" fn fol_rt_set_len(set: *mut u8) -> i64 {
    if set.is_null() {
        return 0;
    }
    let target = unsafe { &*(set as *const FolCSet) };
    i64::try_from(target.inner.len())
        .unwrap_or_else(|_| abort_fault("fol runtime fault: set length overflow"))
}

#[no_mangle]
pub extern "C" fn fol_rt_set_get_at(set: *mut u8, idx: i64, out_elem: *mut u8) {
    if set.is_null() {
        fol_rt_panic_bounds(idx, 0);
    }
    let target = unsafe { &*(set as *const FolCSet) };
    let len = target.inner.len();
    let len_i64 = i64::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: set length overflow"));
    let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
        fol_rt_panic_bounds(idx, len_i64);
    };
    let Some(item) = target.inner.iter().nth(pos) else {
        fol_rt_panic_bounds(idx, len_i64);
    };
    if target.elem_size > 0 && !out_elem.is_null() {
        unsafe {
            std::ptr::copy(item.bytes.as_ptr(), out_elem, target.elem_size);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_set_clone(set: *mut u8) -> *mut u8 {
    if set.is_null() {
        return std::ptr::null_mut();
    }
    let source = unsafe { &*(set as *const FolCSet) };
    Box::into_raw(Box::new(source.clone())) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_set_free(set: *mut u8) {
    if set.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(set as *mut FolCSet));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_map_new(
    key_size: u64,
    key_align: u64,
    val_size: u64,
    val_align: u64,
    key_cmp_fn: Option<extern "C" fn(*const u8, *const u8) -> i32>,
) -> *mut u8 {
    let (key_size, key_align) = validate_item_layout(key_size, key_align);
    let (val_size, val_align) = validate_item_layout(val_size, val_align);
    let map = Box::new(FolCMap {
        inner: BTreeMap::new(),
        key_size,
        key_align,
        val_size,
        val_align,
        key_cmp_fn,
    });
    Box::into_raw(map) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_map_insert_opt(
    map: *mut u8,
    key: *const u8,
    val: *const u8,
    out_opt_val: *mut u8,
    payload_offset: u64,
) {
    if map.is_null() {
        write_opt_val(out_opt_val, payload_offset, 0, None);
        return;
    }
    let target = unsafe { &mut *(map as *mut FolCMap) };
    let key_item = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_insert",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    let val_item = AlignedBytes::from_raw(
        val,
        target.val_size,
        target.val_align,
        "fol runtime fault: null value pointer in map_insert",
    );
    let prev = target.inner.insert(key_item, val_item);
    write_opt_val(out_opt_val, payload_offset, target.val_size, prev.as_ref());
}

#[no_mangle]
pub extern "C" fn fol_rt_map_insert(map: *mut u8, key: *const u8, val: *const u8) {
    fol_rt_map_insert_opt(map, key, val, std::ptr::null_mut(), 1);
}

#[no_mangle]
pub extern "C" fn fol_rt_map_get(
    map: *mut u8,
    key: *const u8,
    out_opt_val: *mut u8,
    payload_offset: u64,
) {
    if out_opt_val.is_null() {
        return;
    }
    if map.is_null() {
        write_opt_val(out_opt_val, payload_offset, 0, None);
        return;
    }
    let target = unsafe { &*(map as *const FolCMap) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_get",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    let found = target.inner.get(&probe);
    write_opt_val(out_opt_val, payload_offset, target.val_size, found);
}

#[no_mangle]
pub extern "C" fn fol_rt_map_lookup(map: *mut u8, key: *const u8, out_val: *mut u8) {
    if map.is_null() {
        abort_fault("fol runtime fault: map key not found");
    }
    let target = unsafe { &*(map as *const FolCMap) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_lookup",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    match target.inner.get(&probe) {
        Some(value) => {
            if target.val_size > 0 && !out_val.is_null() {
                unsafe {
                    std::ptr::copy(value.as_ptr(), out_val, target.val_size);
                }
            }
        }
        None => {
            drop(probe);
            abort_fault("fol runtime fault: map key not found");
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_map_remove(
    map: *mut u8,
    key: *const u8,
    out_opt_val: *mut u8,
    payload_offset: u64,
) {
    if map.is_null() {
        write_opt_val(out_opt_val, payload_offset, 0, None);
        return;
    }
    let target = unsafe { &mut *(map as *mut FolCMap) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_remove",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    let removed = target.inner.remove(&probe);
    write_opt_val(
        out_opt_val,
        payload_offset,
        target.val_size,
        removed.as_ref(),
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_map_remove_entry(
    map: *mut u8,
    key: *const u8,
    out_key: *mut u8,
    out_opt_val: *mut u8,
    payload_offset: u64,
) -> u8 {
    if map.is_null() {
        write_opt_val(out_opt_val, payload_offset, 0, None);
        return 0;
    }
    let target = unsafe { &mut *(map as *mut FolCMap) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_remove_entry",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    match target.inner.remove_entry(&probe) {
        Some((old_key, old_val)) => {
            if target.key_size > 0 && !out_key.is_null() {
                unsafe {
                    std::ptr::copy(old_key.bytes.as_ptr(), out_key, target.key_size);
                }
            }
            write_opt_val(out_opt_val, payload_offset, target.val_size, Some(&old_val));
            1
        }
        None => {
            write_opt_val(out_opt_val, payload_offset, target.val_size, None);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_map_contains(map: *mut u8, key: *const u8) -> u8 {
    if map.is_null() {
        return 0;
    }
    let target = unsafe { &*(map as *const FolCMap) };
    let probe = CmpBytes {
        bytes: AlignedBytes::from_raw(
            key,
            target.key_size,
            target.key_align,
            "fol runtime fault: null key pointer in map_contains",
        ),
        cmp_fn: target.key_cmp_fn,
    };
    u8::from(target.inner.contains_key(&probe))
}

#[no_mangle]
pub extern "C" fn fol_rt_map_clear(map: *mut u8) {
    if map.is_null() {
        return;
    }
    let target = unsafe { &mut *(map as *mut FolCMap) };
    target.inner.clear();
}

#[no_mangle]
pub extern "C" fn fol_rt_map_len(map: *mut u8) -> i64 {
    if map.is_null() {
        return 0;
    }
    let target = unsafe { &*(map as *const FolCMap) };
    i64::try_from(target.inner.len())
        .unwrap_or_else(|_| abort_fault("fol runtime fault: map length overflow"))
}

#[no_mangle]
pub extern "C" fn fol_rt_map_keys(map: *const u8, out_vec: *mut FolCVec) {
    if out_vec.is_null() {
        return;
    }
    if map.is_null() {
        fol_rt_vec_new(0, 16, 0, out_vec);
        return;
    }
    let target = unsafe { &*(map as *const FolCMap) };
    let count = target.inner.len() as u64;
    let mut fresh = FolCVec {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    fol_rt_vec_new(
        target.key_size as u64,
        target.key_align as u64,
        count,
        &mut fresh,
    );
    if target.key_size > 0 {
        for (idx, key) in target.inner.keys().enumerate() {
            unsafe {
                let dst = fresh.ptr.add(idx * target.key_size);
                std::ptr::copy_nonoverlapping(key.bytes.as_ptr(), dst, target.key_size);
            }
        }
    }
    fresh.len = count;
    unsafe {
        *out_vec = fresh;
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_map_values(map: *const u8, out_vec: *mut FolCVec) {
    if out_vec.is_null() {
        return;
    }
    if map.is_null() {
        fol_rt_vec_new(0, 16, 0, out_vec);
        return;
    }
    let target = unsafe { &*(map as *const FolCMap) };
    let count = target.inner.len() as u64;
    let mut fresh = FolCVec {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    fol_rt_vec_new(
        target.val_size as u64,
        target.val_align as u64,
        count,
        &mut fresh,
    );
    if target.val_size > 0 {
        for (idx, val) in target.inner.values().enumerate() {
            unsafe {
                let dst = fresh.ptr.add(idx * target.val_size);
                std::ptr::copy_nonoverlapping(val.as_ptr(), dst, target.val_size);
            }
        }
    }
    fresh.len = count;
    unsafe {
        *out_vec = fresh;
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_map_clone(map: *mut u8) -> *mut u8 {
    if map.is_null() {
        return std::ptr::null_mut();
    }
    let source = unsafe { &*(map as *const FolCMap) };
    Box::into_raw(Box::new(source.clone())) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_map_free(map: *mut u8) {
    if map.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(map as *mut FolCMap));
    }
}

// 128-bit integer arithmetic and formatting.

fn u128_from_lo_hi(lo: u64, hi: u64) -> u128 {
    (u128::from(hi) << 64) | u128::from(lo)
}

fn i128_from_lo_hi(lo: u64, hi: u64) -> i128 {
    u128_from_lo_hi(lo, hi) as i128
}

fn write_u128_le(out: *mut u8, value: u128) {
    if out.is_null() {
        abort_fault("fol runtime fault: null output pointer for 128-bit integer");
    }
    let bytes = value.to_le_bytes();
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, 16);
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_i128_div(
    a_lo: u64,
    a_hi: u64,
    b_lo: u64,
    b_hi: u64,
    checked: u8,
    out: *mut u8,
) {
    let a = i128_from_lo_hi(a_lo, a_hi);
    let b = i128_from_lo_hi(b_lo, b_hi);
    if b == 0 {
        abort_fault("fol runtime fault: division by zero");
    }
    let result = match a.checked_div(b) {
        Some(value) => value,
        None if checked != 0 => abort_fault("fol runtime fault: integer division overflowed"),
        None => a.wrapping_div(b),
    };
    write_u128_le(out, result as u128);
}

#[no_mangle]
pub extern "C" fn fol_rt_i128_mod(
    a_lo: u64,
    a_hi: u64,
    b_lo: u64,
    b_hi: u64,
    checked: u8,
    out: *mut u8,
) {
    let a = i128_from_lo_hi(a_lo, a_hi);
    let b = i128_from_lo_hi(b_lo, b_hi);
    if b == 0 {
        abort_fault("fol runtime fault: modulo by zero");
    }
    let result = match a.checked_rem(b) {
        Some(value) => value,
        None if checked != 0 => abort_fault("fol runtime fault: integer remainder overflowed"),
        None => a.wrapping_rem(b),
    };
    write_u128_le(out, result as u128);
}

#[no_mangle]
pub extern "C" fn fol_rt_u128_div(
    a_lo: u64,
    a_hi: u64,
    b_lo: u64,
    b_hi: u64,
    checked: u8,
    out: *mut u8,
) {
    let _ = checked;
    let a = u128_from_lo_hi(a_lo, a_hi);
    let b = u128_from_lo_hi(b_lo, b_hi);
    if b == 0 {
        abort_fault("fol runtime fault: division by zero");
    }
    write_u128_le(out, a / b);
}

#[no_mangle]
pub extern "C" fn fol_rt_u128_mod(
    a_lo: u64,
    a_hi: u64,
    b_lo: u64,
    b_hi: u64,
    checked: u8,
    out: *mut u8,
) {
    let _ = checked;
    let a = u128_from_lo_hi(a_lo, a_hi);
    let b = u128_from_lo_hi(b_lo, b_hi);
    if b == 0 {
        abort_fault("fol runtime fault: modulo by zero");
    }
    write_u128_le(out, a % b);
}

#[no_mangle]
pub extern "C" fn fol_rt_i128_pow(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64, out: *mut u8) {
    let base = i128_from_lo_hi(a_lo, a_hi);
    let exp = i128_from_lo_hi(b_lo, b_hi);
    if exp < 0 {
        try_abort_active_attempt();
        abort_fault(&format!(
            "fol runtime fault: negative integer exponent: {exp}"
        ));
    }
    let result = if exp == 0 {
        1
    } else if let Ok(u_exp) = u32::try_from(exp) {
        base.checked_pow(u_exp)
            .unwrap_or_else(|| abort_fault("fol runtime fault: integer exponentiation overflowed"))
    } else {
        match base {
            0 => 0,
            1 => 1,
            -1 => {
                if exp & 1 == 0 {
                    1
                } else {
                    -1
                }
            }
            _ => abort_fault("fol runtime fault: integer exponentiation overflowed"),
        }
    };
    write_u128_le(out, result as u128);
}

#[no_mangle]
pub extern "C" fn fol_rt_u128_pow(a_lo: u64, a_hi: u64, b_lo: u64, b_hi: u64, out: *mut u8) {
    let base = u128_from_lo_hi(a_lo, a_hi);
    let exp = u128_from_lo_hi(b_lo, b_hi);
    let result = if exp == 0 {
        1
    } else if let Ok(u_exp) = u32::try_from(exp) {
        base.checked_pow(u_exp)
            .unwrap_or_else(|| abort_fault("fol runtime fault: integer exponentiation overflowed"))
    } else {
        match base {
            0 => 0,
            1 => 1,
            _ => abort_fault("fol runtime fault: integer exponentiation overflowed"),
        }
    };
    write_u128_le(out, result);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_i128(lo: u64, hi: u64) {
    let value = i128_from_lo_hi(lo, hi);
    crate::std::echo_ref(&value);
}

#[no_mangle]
pub extern "C" fn fol_rt_echo_u128(lo: u64, hi: u64) {
    let value = u128_from_lo_hi(lo, hi);
    crate::std::echo_ref(&value);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_i128(lo: u64, hi: u64) {
    let value = i128_from_lo_hi(lo, hi);
    write_stdout_display(&value);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_u128(lo: u64, hi: u64) {
    let value = u128_from_lo_hi(lo, hi);
    write_stdout_display(&value);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_i128(lo: u64, hi: u64) {
    let value = i128_from_lo_hi(lo, hi);
    write_stderr_line_display(&value);
}

#[no_mangle]
pub extern "C" fn fol_rt_eprintln_u128(lo: u64, hi: u64) {
    let value = u128_from_lo_hi(lo, hi);
    write_stderr_line_display(&value);
}

// Parameterized main CLI entry argument parsers.

fn format_missing_entry_arg_msg(index: u64, expected: &str) -> String {
    format!(
        "fol: missing command-line argument #{} for entry parameter of type `{expected}`",
        index.saturating_add(1)
    )
}

fn format_invalid_entry_arg_msg(index: u64, expected: &str, raw: &str) -> String {
    format!(
        "fol: command-line argument #{} is not a valid `{expected}`: `{raw}`",
        index.saturating_add(1)
    )
}

fn exit_entry_arg_usage(msg: &str) -> ! {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{msg}");
    let _ = err.flush();
    std::process::exit(ENTRY_ARG_USAGE_EXIT_STATUS);
}

fn entry_cli_arg(index: u64) -> Option<String> {
    let arg_index = usize::try_from(index).ok()?.checked_add(1)?;
    if let Some(args) = CLI_ARGS.get() {
        return args.get(arg_index).cloned();
    }
    std::env::args_os()
        .nth(arg_index)
        .map(|arg| arg.to_string_lossy().into_owned())
}

fn entry_arg_raw(index: u64, expected: &str) -> String {
    match entry_cli_arg(index) {
        Some(raw) => raw,
        None => exit_entry_arg_usage(&format_missing_entry_arg_msg(index, expected)),
    }
}

fn entry_arg_invalid(index: u64, expected: &str, raw: &str) -> ! {
    exit_entry_arg_usage(&format_invalid_entry_arg_msg(index, expected, raw))
}

fn parse_entry_arg_i64(raw: &str, min: i64, max: i64) -> Option<i64> {
    raw.parse::<i64>().ok().filter(|&v| v >= min && v <= max)
}

fn parse_entry_arg_u64(raw: &str, max: u64) -> Option<u64> {
    raw.parse::<u64>().ok().filter(|&v| v <= max)
}

fn parse_entry_arg_f64(raw: &str, is_f32: u8) -> Option<f64> {
    if is_f32 != 0 {
        raw.parse::<f32>().ok().map(f64::from)
    } else {
        raw.parse::<f64>().ok()
    }
}

fn parse_entry_arg_bool(raw: &str) -> Option<u8> {
    match raw {
        "true" | "1" | "yes" | "on" => Some(1),
        "false" | "0" | "no" | "off" => Some(0),
        _ => None,
    }
}

fn parse_entry_arg_char(raw: &str) -> Option<u32> {
    let mut chars = raw.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        None
    } else {
        Some(first as u32)
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_i64(
    index: u64,
    min: i64,
    max: i64,
    type_name_ptr: *const u8,
    type_name_len: u64,
) -> i64 {
    let raw_name = unsafe { cow_str_from_c_str(type_name_ptr, type_name_len) };
    let expected = if raw_name.is_empty() {
        "int"
    } else {
        raw_name.as_ref()
    };
    let raw = entry_arg_raw(index, expected);
    match parse_entry_arg_i64(&raw, min, max) {
        Some(value) => value,
        None => entry_arg_invalid(index, expected, &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_u64(
    index: u64,
    max: u64,
    type_name_ptr: *const u8,
    type_name_len: u64,
) -> u64 {
    let raw_name = unsafe { cow_str_from_c_str(type_name_ptr, type_name_len) };
    let expected = if raw_name.is_empty() {
        "u64"
    } else {
        raw_name.as_ref()
    };
    let raw = entry_arg_raw(index, expected);
    match parse_entry_arg_u64(&raw, max) {
        Some(value) => value,
        None => entry_arg_invalid(index, expected, &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_f64(
    index: u64,
    is_f32: u8,
    type_name_ptr: *const u8,
    type_name_len: u64,
) -> f64 {
    let raw_name = unsafe { cow_str_from_c_str(type_name_ptr, type_name_len) };
    let expected = if raw_name.is_empty() {
        if is_f32 != 0 {
            "f32"
        } else {
            "flt"
        }
    } else {
        raw_name.as_ref()
    };
    let raw = entry_arg_raw(index, expected);
    match parse_entry_arg_f64(&raw, is_f32) {
        Some(value) => value,
        None => entry_arg_invalid(index, expected, &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_bool(index: u64) -> u8 {
    let raw = entry_arg_raw(index, "bol");
    match parse_entry_arg_bool(&raw) {
        Some(value) => value,
        None => entry_arg_invalid(index, "bol", &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_char(index: u64) -> u32 {
    let raw = entry_arg_raw(index, "chr");
    match parse_entry_arg_char(&raw) {
        Some(value) => value,
        None => entry_arg_invalid(index, "chr", &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_str(index: u64, out: *mut FolCStr) {
    let raw = entry_arg_raw(index, "str");
    write_c_str(out, alloc_c_str_from_string(raw));
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_i128(index: u64, out: *mut u8) {
    let raw = entry_arg_raw(index, "i128");
    match raw.parse::<i128>() {
        Ok(value) => write_u128_le(out, value as u128),
        Err(_) => entry_arg_invalid(index, "i128", &raw),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_entry_arg_u128(index: u64, out: *mut u8) {
    let raw = entry_arg_raw(index, "u128");
    match raw.parse::<u128>() {
        Ok(value) => write_u128_le(out, value),
        Err(_) => entry_arg_invalid(index, "u128", &raw),
    }
}

// Aggregate formatting buffer helpers.

#[no_mangle]
pub extern "C" fn fol_rt_write_lit(ptr: *const u8, len: u64) {
    fol_rt_write_str(ptr, len);
}

#[no_mangle]
pub extern "C" fn fol_rt_write_newline() {
    let mut out = std::io::stdout().lock();
    if let Err(error) = out.write_all(b"\n").and_then(|()| out.flush()) {
        handle_stdout_error(error);
    }
}

// Atomic shared and weak reference-counted heap blocks.

#[repr(C)]
struct FolArcHeader {
    strong: AtomicI64,
    weak: AtomicI64,
    alloc_size: u64,
    alloc_align: u64,
}

unsafe fn arc_header_ref(payload_ptr: *mut u8) -> &'static FolArcHeader {
    &*(payload_ptr.sub(std::mem::size_of::<FolArcHeader>()) as *const FolArcHeader)
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_new(elem_size: u64, elem_align: u64) -> *mut u8 {
    let align = normalize_align(elem_align).max(std::mem::size_of::<FolArcHeader>());
    let total = (align as u64)
        .checked_add(elem_size)
        .unwrap_or_else(|| abort_fault("fol runtime fault: arc allocation size overflow"));
    let base = fol_rt_alloc(total, align as u64);
    unsafe {
        let payload = base.add(align);
        let header = payload.sub(std::mem::size_of::<FolArcHeader>()) as *mut FolArcHeader;
        header.write(FolArcHeader {
            strong: AtomicI64::new(1),
            weak: AtomicI64::new(1),
            alloc_size: total,
            alloc_align: align as u64,
        });
        payload
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_inc(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let header = unsafe { arc_header_ref(payload_ptr) };
    let old = header.strong.fetch_add(1, AtomicOrdering::Relaxed);
    if old <= 0 || old == i64::MAX {
        abort_fault("fol runtime fault: reference count overflow");
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_dec(payload_ptr: *mut u8) -> u8 {
    if payload_ptr.is_null() {
        return 0;
    }
    let header = unsafe { arc_header_ref(payload_ptr) };
    let old = header.strong.fetch_sub(1, AtomicOrdering::Release);
    if old <= 0 {
        abort_fault("fol runtime fault: reference count underflow");
    }
    if old == 1 {
        std::sync::atomic::fence(AtomicOrdering::Acquire);
        return 1;
    }
    0
}

/// Whether a closure environment is reference counted.
///
/// A null environment has no captures, and an odd address marks one that the
/// caller of an exported routine lends.
fn closure_env_is_counted(env: *mut u8) -> bool {
    !env.is_null() && env as usize & 1 == 0
}

/// Adds an owner to a closure environment.
#[no_mangle]
pub extern "C" fn fol_rt_closure_retain(env: *mut u8) {
    if closure_env_is_counted(env) {
        fol_rt_arc_inc(env);
    }
}

/// Removes an owner from a closure environment.
///
/// The first word of an environment is the function that drops its captures, or
/// zero when none of them owns anything.
#[no_mangle]
pub extern "C" fn fol_rt_closure_drop(env: *mut u8) {
    if !closure_env_is_counted(env) || fol_rt_arc_dec(env) == 0 {
        return;
    }
    let drop_captures = unsafe { *(env as *const Option<extern "C" fn(*mut u8)>) };
    if let Some(drop_captures) = drop_captures {
        drop_captures(env);
    }
    fol_rt_arc_weak_dec(env);
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_weak_downgrade(payload_ptr: *mut u8) -> *mut u8 {
    if payload_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let header = unsafe { arc_header_ref(payload_ptr) };
    let old = header.weak.fetch_add(1, AtomicOrdering::Relaxed);
    if old <= 0 || old == i64::MAX {
        abort_fault("fol runtime fault: weak reference count overflow");
    }
    payload_ptr
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_weak_upgrade(payload_ptr: *mut u8) -> *mut u8 {
    if payload_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let header = unsafe { arc_header_ref(payload_ptr) };
    let mut current = header.strong.load(AtomicOrdering::Relaxed);
    loop {
        if current <= 0 {
            return std::ptr::null_mut();
        }
        if current == i64::MAX {
            abort_fault("fol runtime fault: reference count overflow");
        }
        match header.strong.compare_exchange_weak(
            current,
            current + 1,
            AtomicOrdering::Acquire,
            AtomicOrdering::Relaxed,
        ) {
            Ok(_) => return payload_ptr,
            Err(observed) => current = observed,
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_arc_weak_dec(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let header = unsafe { arc_header_ref(payload_ptr) };
    let alloc_size = header.alloc_size;
    let alloc_align = header.alloc_align;
    let old = header.weak.fetch_sub(1, AtomicOrdering::Release);
    if old <= 0 {
        abort_fault("fol runtime fault: weak reference count underflow");
    }
    if old == 1 {
        std::sync::atomic::fence(AtomicOrdering::Acquire);
        let base = unsafe { payload_ptr.sub(alloc_align as usize) };
        fol_rt_free(base, alloc_size, alloc_align);
    }
}

// Tasks, eventuals, channels, mutexes, and yield.

fn catch_ffi_panic<R, F: FnOnce() -> R + std::panic::UnwindSafe>(fallback_msg: &str, f: F) -> R {
    match std::panic::catch_unwind(f) {
        Ok(val) => val,
        Err(payload) => {
            if has_active_attempt() {
                drop(payload);
                try_abort_active_attempt();
                abort_fault(fallback_msg);
            }
            let msg = if let Some(text) = payload.downcast_ref::<&str>() {
                (*text).to_string()
            } else if let Some(text) = payload.downcast_ref::<String>() {
                text.clone()
            } else {
                fallback_msg.to_string()
            };
            drop(payload);
            abort_fault(&msg);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_spawn_task(entry: extern "C" fn(*mut u8), ctx: *mut u8, detached: u8) {
    let send_ctx = SendPtr(ctx);
    let task = move || {
        let ptr = send_ctx;
        entry(ptr.0);
    };
    catch_ffi_panic("fol runtime fault: failed to spawn task", move || {
        if detached == 0 {
            crate::std::spawn_task(task);
        } else {
            crate::std::spawn_detached(task);
        }
    });
}

#[no_mangle]
pub extern "C" fn fol_rt_join_all_tasks() {
    catch_ffi_panic(
        "fol runtime fault: spawned task panicked",
        crate::std::join_all_tasks,
    );
}

type FolDropFn = extern "C" fn(*mut u8);

struct OwnedPayload {
    bytes: AlignedBytes,
    drop_fn: Option<FolDropFn>,
}

impl OwnedPayload {
    fn new(bytes: AlignedBytes, drop_fn: Option<FolDropFn>) -> Self {
        Self { bytes, drop_fn }
    }

    fn take_into_raw(mut self, out_ptr: *mut u8, expected_size: usize) {
        if expected_size != self.bytes.byte_len() {
            abort_fault("fol runtime fault: payload size mismatch");
        }
        if expected_size > 0 && !out_ptr.is_null() {
            unsafe {
                std::ptr::copy(self.bytes.as_ptr(), out_ptr, expected_size);
            }
        }
        self.drop_fn = None;
    }

    fn disarm(&mut self) {
        self.drop_fn = None;
    }
}

impl Drop for OwnedPayload {
    fn drop(&mut self) {
        if let Some(drop_fn) = self.drop_fn.take() {
            if self.bytes.byte_len() > 0 {
                drop_fn(self.bytes.as_mut_ptr());
            }
        }
    }
}

struct CEventual {
    receiver: mpsc::Receiver<OwnedPayload>,
    result_size: usize,
}

#[no_mangle]
pub extern "C" fn fol_rt_eventual_spawn(
    entry: extern "C" fn(*mut u8, *mut u8),
    ctx: *mut u8,
    result_size: u64,
    result_align: u64,
    drop_fn: Option<FolDropFn>,
) -> *mut u8 {
    let (size, align) = validate_item_layout(result_size, result_align);
    let (sender, receiver) = mpsc::channel();
    let send_ctx = SendPtr(ctx);
    catch_ffi_panic(
        "fol runtime fault: failed to spawn eventual task",
        move || {
            crate::std::spawn_task(move || {
                let ptr = send_ctx;
                let mut buf = AlignedBytes::zeroed(size, align);
                entry(ptr.0, buf.as_mut_ptr());
                let _ = sender.send(OwnedPayload::new(buf, drop_fn));
            });
        },
    );
    Box::into_raw(Box::new(CEventual {
        receiver,
        result_size: size,
    })) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_eventual_await(handle: *mut u8, out_result: *mut u8, result_size: u64) {
    if handle.is_null() {
        abort_fault("fol runtime fault: null eventual handle");
    }
    let eventual = unsafe { Box::from_raw(handle as *mut CEventual) };
    let req = usize::try_from(result_size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: eventual result size overflow"));
    if req != eventual.result_size {
        abort_fault("fol runtime fault: eventual result size mismatch");
    }
    match eventual.receiver.recv() {
        Ok(payload) => payload.take_into_raw(out_result, req),
        Err(_) => abort_fault("fol runtime fault: eventual producer ended without a value"),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_eventual_drop(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(handle as *mut CEventual));
    }
}

struct CChannel {
    inner: crate::std::FolChannel<OwnedPayload>,
    elem_size: usize,
    elem_align: usize,
    drop_fn: Option<FolDropFn>,
}

#[derive(Clone)]
struct CSender {
    inner: crate::std::FolSender<OwnedPayload>,
    elem_size: usize,
    elem_align: usize,
    drop_fn: Option<FolDropFn>,
}

struct CReceiver {
    inner: crate::std::FolReceiver<OwnedPayload>,
    elem_size: usize,
}

fn check_chan_elem_size(expected: usize, requested: u64) -> usize {
    let req = usize::try_from(requested)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: channel element size overflow"));
    if req != expected {
        abort_fault("fol runtime fault: channel element size mismatch");
    }
    req
}

fn copy_chan_received(
    received: crate::shell::FolOption<OwnedPayload>,
    out_val: *mut u8,
    expected_size: usize,
    requested_size: u64,
) -> u8 {
    let req = check_chan_elem_size(expected_size, requested_size);
    match received {
        crate::shell::FolOption::Some(payload) => {
            payload.take_into_raw(out_val, req);
            1
        }
        crate::shell::FolOption::Nil => 0,
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_new(
    elem_size: u64,
    elem_align: u64,
    drop_fn: Option<FolDropFn>,
) -> *mut u8 {
    let (elem_size, elem_align) = validate_item_layout(elem_size, elem_align);
    let ch = Box::new(CChannel {
        inner: crate::std::FolChannel::default(),
        elem_size,
        elem_align,
        drop_fn,
    });
    Box::into_raw(ch) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_drop(ch: *mut u8) {
    if ch.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(ch as *mut CChannel));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_acquire_sender(ch: *mut u8) -> *mut u8 {
    if ch.is_null() {
        abort_fault("fol runtime fault: channel transmitter must be acquired before receiver use");
    }
    let target = unsafe { &*(ch as *const CChannel) };
    match target.inner.acquire_sender() {
        Some(sender) => Box::into_raw(Box::new(CSender {
            inner: sender,
            elem_size: target.elem_size,
            elem_align: target.elem_align,
            drop_fn: target.drop_fn,
        })) as *mut u8,
        None => abort_fault(
            "fol runtime fault: channel transmitter must be acquired before receiver use",
        ),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_acquire_receiver(ch: *mut u8) -> *mut u8 {
    if ch.is_null() {
        abort_fault(
            "fol runtime fault: channel receiver must be transferred before it is received on again",
        );
    }
    let target = unsafe { &*(ch as *const CChannel) };
    match target.inner.acquire_receiver() {
        Some(receiver) => Box::into_raw(Box::new(CReceiver {
            inner: receiver,
            elem_size: target.elem_size,
        })) as *mut u8,
        None => abort_fault(
            "fol runtime fault: channel receiver must be transferred before it is received on again",
        ),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_send(ch: *mut u8, val: *const u8, elem_size: u64) -> u8 {
    if ch.is_null() {
        return 1;
    }
    let target = unsafe { &*(ch as *const CChannel) };
    let size = check_chan_elem_size(target.elem_size, elem_size);
    let item = OwnedPayload::new(
        AlignedBytes::from_raw(
            val,
            size,
            target.elem_align,
            "fol runtime fault: null element pointer in chan_send",
        ),
        target.drop_fn,
    );
    match target.inner.send(item) {
        Ok(()) => 0,
        Err(mut unsent) => {
            unsent.disarm();
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_recv(ch: *mut u8, out_val: *mut u8, elem_size: u64) -> u8 {
    if ch.is_null() {
        return 0;
    }
    let target = unsafe { &*(ch as *const CChannel) };
    let _ = check_chan_elem_size(target.elem_size, elem_size);
    copy_chan_received(
        target.inner.receive_optional(),
        out_val,
        target.elem_size,
        elem_size,
    )
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_try_recv(ch: *mut u8, out_val: *mut u8, elem_size: u64) -> u8 {
    if ch.is_null() {
        return 0;
    }
    let target = unsafe { &*(ch as *const CChannel) };
    copy_chan_received(
        target.inner.try_receive(),
        out_val,
        target.elem_size,
        elem_size,
    )
}

#[no_mangle]
pub extern "C" fn fol_rt_chan_is_closed(ch: *mut u8) -> u8 {
    if ch.is_null() {
        return 1;
    }
    let target = unsafe { &*(ch as *const CChannel) };
    u8::from(target.inner.is_closed())
}

#[no_mangle]
pub extern "C" fn fol_rt_sender_clone(tx: *mut u8) -> *mut u8 {
    if tx.is_null() {
        return std::ptr::null_mut();
    }
    let source = unsafe { &*(tx as *const CSender) };
    Box::into_raw(Box::new(source.clone())) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_sender_drop(tx: *mut u8) {
    if tx.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(tx as *mut CSender));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_sender_send(tx: *mut u8, val: *const u8, elem_size: u64) -> u8 {
    if tx.is_null() {
        return 1;
    }
    let target = unsafe { &*(tx as *const CSender) };
    let size = check_chan_elem_size(target.elem_size, elem_size);
    let item = OwnedPayload::new(
        AlignedBytes::from_raw(
            val,
            size,
            target.elem_align,
            "fol runtime fault: null element pointer in sender_send",
        ),
        target.drop_fn,
    );
    match target.inner.send(item) {
        Ok(()) => 0,
        Err(mut unsent) => {
            unsent.disarm();
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_receiver_drop(rx: *mut u8) {
    if rx.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(rx as *mut CReceiver));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_receiver_recv(rx: *mut u8, out_val: *mut u8, elem_size: u64) -> u8 {
    if rx.is_null() {
        return 0;
    }
    let target = unsafe { &*(rx as *const CReceiver) };
    let _ = check_chan_elem_size(target.elem_size, elem_size);
    copy_chan_received(
        target.inner.receive_optional(),
        out_val,
        target.elem_size,
        elem_size,
    )
}

#[no_mangle]
pub extern "C" fn fol_rt_receiver_try_recv(rx: *mut u8, out_val: *mut u8, elem_size: u64) -> u8 {
    if rx.is_null() {
        return 0;
    }
    let target = unsafe { &*(rx as *const CReceiver) };
    copy_chan_received(
        target.inner.try_receive(),
        out_val,
        target.elem_size,
        elem_size,
    )
}

#[no_mangle]
pub extern "C" fn fol_rt_receiver_is_closed(rx: *mut u8) -> u8 {
    if rx.is_null() {
        return 1;
    }
    let target = unsafe { &*(rx as *const CReceiver) };
    u8::from(target.inner.is_closed())
}

#[no_mangle]
pub extern "C" fn fol_rt_yield() {
    crate::std::yield_processor();
}

struct RawCMutex {
    locked: Mutex<bool>,
    cvar: Condvar,
    elem_size: usize,
    elem_align: usize,
    payload: UnsafeCell<OwnedPayload>,
}

unsafe impl Send for RawCMutex {}
unsafe impl Sync for RawCMutex {}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_new(
    elem_size: u64,
    elem_align: u64,
    init_val: *const u8,
    drop_fn: Option<FolDropFn>,
) -> *mut u8 {
    let (size, align) = validate_item_layout(elem_size, elem_align);
    let bytes = if init_val.is_null() {
        AlignedBytes::zeroed(size, align)
    } else {
        AlignedBytes::from_raw(
            init_val,
            size,
            align,
            "fol runtime fault: null initial value pointer in mutex_new",
        )
    };
    let mutex = Arc::new(RawCMutex {
        locked: Mutex::new(false),
        cvar: Condvar::new(),
        elem_size: size,
        elem_align: align,
        payload: UnsafeCell::new(OwnedPayload::new(bytes, drop_fn)),
    });
    Arc::into_raw(mutex) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_clone(handle: *mut u8) -> *mut u8 {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        Arc::increment_strong_count(handle as *const RawCMutex);
    }
    handle
}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_drop(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    unsafe {
        drop(Arc::from_raw(handle as *const RawCMutex));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_lock(handle: *mut u8) -> *mut u8 {
    if handle.is_null() {
        abort_fault("fol runtime fault: null mutex handle");
    }
    let target = unsafe { &*(handle as *const RawCMutex) };
    let guard = target
        .locked
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut guard = target
        .cvar
        .wait_while(guard, |locked| *locked)
        .unwrap_or_else(|error| error.into_inner());
    *guard = true;
    drop(guard);
    unsafe { (*target.payload.get()).bytes.as_mut_ptr() }
}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_unlock(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    let target = unsafe { &*(handle as *const RawCMutex) };
    let mut guard = target
        .locked
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *guard = false;
    drop(guard);
    target.cvar.notify_one();
}

#[no_mangle]
pub extern "C" fn fol_rt_mutex_replace(handle: *mut u8, val: *const u8, elem_size: u64) {
    if handle.is_null() {
        abort_fault("fol runtime fault: null mutex handle");
    }
    let target = unsafe { &*(handle as *const RawCMutex) };
    let req = usize::try_from(elem_size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: mutex element size overflow"));
    if req != target.elem_size {
        abort_fault("fol runtime fault: mutex element size mismatch");
    }
    let snapshot = AlignedBytes::from_raw(
        val,
        req,
        target.elem_align,
        "fol runtime fault: null value pointer in mutex_replace",
    );
    let dst = fol_rt_mutex_lock(handle);
    if req > 0 {
        if let Some(drop_fn) = unsafe { (*target.payload.get()).drop_fn } {
            drop_fn(dst);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(snapshot.as_ptr(), dst, req);
        }
    }
    fol_rt_mutex_unlock(handle);
}

// Terminal hooks.

#[no_mangle]
pub extern "C" fn fol_rt_term_cols() -> i64 {
    crate::std::term_cols()
}

#[no_mangle]
pub extern "C" fn fol_rt_term_rows() -> i64 {
    crate::std::term_rows()
}

#[no_mangle]
pub extern "C" fn fol_rt_raw_mode(enable: u8) -> u8 {
    u8::from(crate::std::raw_mode(enable != 0))
}

#[no_mangle]
pub extern "C" fn fol_rt_read_key() -> i64 {
    crate::std::read_key()
}

#[no_mangle]
pub extern "C" fn fol_rt_read_key_ms(ms: i64) -> i64 {
    crate::std::read_key_ms(ms)
}

// Flat vector/string conversion helpers.

unsafe fn slice_from_c_vec<'a, T>(vec: *const FolCVec) -> &'a [T] {
    if vec.is_null() {
        return &[];
    }
    let header = &*vec;
    if header.ptr.is_null() || header.len == 0 {
        return &[];
    }
    if !(header.ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        abort_fault("fol runtime fault: unaligned vector pointer");
    }
    let len = usize::try_from(header.len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: vector length overflow"));
    let _ = len
        .checked_mul(std::mem::size_of::<T>())
        .filter(|&bytes| bytes <= isize::MAX as usize)
        .unwrap_or_else(|| abort_fault("fol runtime fault: vector length overflow"));
    std::slice::from_raw_parts(header.ptr as *const T, len)
}

fn write_c_vec_from_slice<T: Copy>(out: *mut FolCVec, items: &[T]) {
    if out.is_null() {
        return;
    }
    let elem_size = std::mem::size_of::<T>() as u64;
    let elem_align = std::mem::align_of::<T>() as u64;
    let count = items.len() as u64;
    let mut fresh = FolCVec {
        ptr: std::ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    fol_rt_vec_new(elem_size, elem_align, count, &mut fresh);
    if count > 0 && elem_size > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                items.as_ptr() as *const u8,
                fresh.ptr,
                std::mem::size_of_val(items),
            );
        }
    }
    fresh.len = count;
    unsafe {
        *out = fresh;
    }
}

unsafe fn fol_str_from_c_str(ptr: *const u8, len: u64) -> crate::memo::FolStr {
    crate::memo::FolStr::new(cow_str_from_c_str(ptr, len).into_owned())
}

unsafe fn fol_vec_i64_from_c_vec(vec: *const FolCVec) -> crate::memo::FolVec<i64> {
    crate::memo::FolVec::from_items(slice_from_c_vec::<i64>(vec).to_vec())
}

unsafe fn fol_vec_u8_from_c_vec(vec: *const FolCVec) -> crate::memo::FolVec<u8> {
    crate::memo::FolVec::from_items(slice_from_c_vec::<u8>(vec).to_vec())
}

unsafe fn fol_vec_str_from_c_vec(vec: *const FolCVec) -> crate::memo::FolVec<crate::memo::FolStr> {
    let raw = slice_from_c_vec::<FolCStr>(vec);
    let mut items = Vec::with_capacity(raw.len());
    for item in raw {
        items.push(fol_str_from_c_str(item.ptr, item.len));
    }
    crate::memo::FolVec::from_items(items)
}

fn write_c_str_from_fol_str(out: *mut FolCStr, value: crate::memo::FolStr) {
    if !out.is_null() {
        write_c_str(out, alloc_c_str_from_fol_str(value));
    }
}

fn write_c_vec_i64(out: *mut FolCVec, vec: crate::memo::FolVec<i64>) {
    write_c_vec_from_slice(out, vec.as_slice());
}

fn write_c_vec_u8(out: *mut FolCVec, vec: crate::memo::FolVec<u8>) {
    write_c_vec_from_slice(out, vec.as_slice());
}

fn write_c_vec_str(out: *mut FolCVec, vec: crate::memo::FolVec<crate::memo::FolStr>) {
    if out.is_null() {
        return;
    }
    let items: Vec<FolCStr> = vec
        .into_vec()
        .into_iter()
        .map(alloc_c_str_from_fol_str)
        .collect();
    write_c_vec_from_slice(out, &items);
}

fn run_hosted<R, F: FnOnce() -> R>(f: F) -> R {
    catch_ffi_panic(
        "fol runtime fault: hosted call panicked",
        std::panic::AssertUnwindSafe(f),
    )
}

// Strings, bytes, floats, threads, and randomness.

#[no_mangle]
pub extern "C" fn fol_rt_str_char_index(ptr: *const u8, len: u64, char_idx: i64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if crate::simd::is_ascii_simd(bytes) {
        return match usize::try_from(char_idx) {
            Ok(idx) if idx <= bytes.len() => idx as i64,
            _ => -1,
        };
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    crate::std::str_char_index(text.as_ref(), char_idx)
}

#[no_mangle]
pub extern "C" fn fol_rt_utf8_prefix_len(vec: *const FolCVec) -> i64 {
    let bytes = unsafe { slice_from_c_vec::<u8>(vec) };
    crate::std::utf8_prefix_len(bytes)
}

#[no_mangle]
pub extern "C" fn fol_rt_bytes_valid_utf8(vec: *const FolCVec) -> u8 {
    let bytes = unsafe { slice_from_c_vec::<u8>(vec) };
    u8::from(crate::std::bytes_valid_utf8(bytes))
}

#[no_mangle]
pub extern "C" fn fol_rt_str_bytes(ptr: *const u8, len: u64, out_vec: *mut FolCVec) {
    if out_vec.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    write_c_vec_from_slice(out_vec, bytes);
}

#[no_mangle]
pub extern "C" fn fol_rt_str_from_bytes(vec: *const FolCVec, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_vec::<u8>(vec) };
    let result = crate::std::str_from_bytes(crate::memo::FolVec::from_items(bytes.to_vec()));
    write_c_str(out_str, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_chars(ptr: *const u8, len: u64, out_vec: *mut FolCVec) {
    if out_vec.is_null() {
        return;
    }
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let chars: Vec<u32> = crate::std::str_chars(text.as_ref())
        .as_slice()
        .iter()
        .map(|&ch| ch as u32)
        .collect();
    write_c_vec_from_slice(out_vec, &chars);
}

#[no_mangle]
pub extern "C" fn fol_rt_str_from_chars(vec: *const FolCVec, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let raw = unsafe { slice_from_c_vec::<u32>(vec) };
    let chars: Vec<char> = raw.iter().map(|&code| decode_char(code)).collect();
    let result = crate::std::str_from_chars(crate::memo::FolVec::from_items(chars));
    write_c_str(out_str, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_bytes_equal_ct(
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
) -> u8 {
    let left = unsafe { slice_from_c_str(a_ptr, a_len) };
    let right = unsafe { slice_from_c_str(b_ptr, b_len) };
    u8::from(crate::simd::bytes_equal_ct(left, right))
}

#[no_mangle]
pub extern "C" fn fol_rt_parse_flt_strict(ptr: *const u8, len: u64, out_ok: *mut u8) -> f64 {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let value = crate::builtins::parse_flt_strict(text.as_ref());
    if !out_ok.is_null() {
        unsafe {
            *out_ok = u8::from(value.is_finite());
        }
    }
    value
}

#[no_mangle]
pub extern "C" fn fol_rt_sleep_ns(ns: i64) -> i64 {
    crate::std::sleep_ns(ns)
}

#[no_mangle]
pub extern "C" fn fol_rt_cpu_count() -> i64 {
    crate::std::cpu_count()
}

#[no_mangle]
pub extern "C" fn fol_rt_thread_id() -> i64 {
    crate::std::thread_id()
}

#[no_mangle]
pub extern "C" fn fol_rt_thread_yield() -> i64 {
    crate::std::thread_yield()
}

#[no_mangle]
pub extern "C" fn fol_rt_random_int(low: i64, high: i64) -> i64 {
    catch_ffi_panic("fol runtime fault: no entropy source available", || {
        crate::std::random_int(low, high)
    })
}

#[no_mangle]
pub extern "C" fn fol_rt_random_flt() -> f64 {
    catch_ffi_panic(
        "fol runtime fault: no entropy source available",
        crate::std::random_flt,
    )
}

#[no_mangle]
pub extern "C" fn fol_rt_random_bytes(count: i64, out_vec: *mut FolCVec) {
    let bytes = catch_ffi_panic("fol runtime fault: no entropy source available", || {
        crate::std::random_bytes(count)
    });
    write_c_vec_from_slice(out_vec, bytes.as_slice());
}

// Environment and process execution.

#[no_mangle]
pub extern "C" fn fol_rt_set_env_var(
    k_ptr: *const u8,
    k_len: u64,
    v_ptr: *const u8,
    v_len: u64,
) -> i64 {
    let key = unsafe { fol_str_from_c_str(k_ptr, k_len) };
    let val = unsafe { fol_str_from_c_str(v_ptr, v_len) };
    crate::std::set_env_var(key, val)
}

#[no_mangle]
pub extern "C" fn fol_rt_unset_env_var(k_ptr: *const u8, k_len: u64) -> i64 {
    let key = unsafe { fol_str_from_c_str(k_ptr, k_len) };
    crate::std::unset_env_var(key)
}

#[no_mangle]
pub extern "C" fn fol_rt_run_status(
    cmd_ptr: *const u8,
    cmd_len: u64,
    args_vec: *const FolCVec,
) -> i64 {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let raw_args = unsafe { slice_from_c_vec::<FolCStr>(args_vec) };
    let mut args = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        args.push(unsafe { fol_str_from_c_str(arg.ptr, arg.len) });
    }
    crate::std::run_status(cmd, crate::memo::FolVec::from_items(args))
}

#[no_mangle]
pub extern "C" fn fol_rt_shell(cmd_ptr: *const u8, cmd_len: u64) -> i64 {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    catch_ffi_panic("fol runtime fault: shell invocation failed", move || {
        crate::std::shell(cmd)
    })
}

#[no_mangle]
pub extern "C" fn fol_rt_shell_out(cmd_ptr: *const u8, cmd_len: u64, out_str: *mut FolCStr) {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let result = crate::std::shell_out(cmd);
    if !out_str.is_null() {
        write_c_str(out_str, alloc_c_str_from_fol_str(result));
    }
}

// Filesystem helpers.

#[no_mangle]
pub extern "C" fn fol_rt_file_exists(p_ptr: *const u8, p_len: u64) -> u8 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    u8::from(crate::std::file_exists(path))
}

#[no_mangle]
pub extern "C" fn fol_rt_is_file(p_ptr: *const u8, p_len: u64) -> u8 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    u8::from(crate::std::is_file(path))
}

#[no_mangle]
pub extern "C" fn fol_rt_is_dir(p_ptr: *const u8, p_len: u64) -> u8 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    u8::from(crate::std::is_dir(path))
}

#[no_mangle]
pub extern "C" fn fol_rt_file_size(p_ptr: *const u8, p_len: u64) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    crate::std::file_size(path)
}

#[no_mangle]
pub extern "C" fn fol_rt_file_mtime(p_ptr: *const u8, p_len: u64) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    crate::std::file_mtime(path)
}

#[no_mangle]
pub extern "C" fn fol_rt_read_file(p_ptr: *const u8, p_len: u64, out_str: *mut FolCStr) -> u8 {
    let path = unsafe { cow_str_from_c_str(p_ptr, p_len) };
    match std::fs::read_to_string(path.as_ref()) {
        Ok(text) => {
            crate::std::clear_os_error();
            if !out_str.is_null() {
                write_c_str(out_str, alloc_c_str_from_string(text));
            }
            1
        }
        Err(error) => {
            crate::std::note_os_error(&error);
            write_c_str(out_str, empty_c_str());
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_write_file(
    p_ptr: *const u8,
    p_len: u64,
    c_ptr: *const u8,
    c_len: u64,
) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let contents = unsafe { fol_str_from_c_str(c_ptr, c_len) };
    crate::std::write_file(path, contents)
}

#[no_mangle]
pub extern "C" fn fol_rt_append_file(
    p_ptr: *const u8,
    p_len: u64,
    c_ptr: *const u8,
    c_len: u64,
) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let contents = unsafe { fol_str_from_c_str(c_ptr, c_len) };
    crate::std::append_file(path, contents)
}

#[no_mangle]
pub extern "C" fn fol_rt_remove_file(p_ptr: *const u8, p_len: u64) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    crate::std::remove_file(path)
}

#[no_mangle]
pub extern "C" fn fol_rt_make_dir(p_ptr: *const u8, p_len: u64) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    crate::std::make_dir(path)
}

#[no_mangle]
pub extern "C" fn fol_rt_rename_file(
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
) -> i64 {
    let from = unsafe { fol_str_from_c_str(a_ptr, a_len) };
    let to = unsafe { fol_str_from_c_str(b_ptr, b_len) };
    crate::std::rename_file(from, to)
}

#[no_mangle]
pub extern "C" fn fol_rt_copy_file(
    a_ptr: *const u8,
    a_len: u64,
    b_ptr: *const u8,
    b_len: u64,
) -> i64 {
    let from = unsafe { fol_str_from_c_str(a_ptr, a_len) };
    let to = unsafe { fol_str_from_c_str(b_ptr, b_len) };
    crate::std::copy_file(from, to)
}

#[no_mangle]
pub extern "C" fn fol_rt_current_dir(out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    write_c_str(out_str, alloc_c_str_from_fol_str(crate::std::current_dir()));
}

#[no_mangle]
pub extern "C" fn fol_rt_temp_dir(out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    write_c_str(out_str, alloc_c_str_from_fol_str(crate::std::temp_dir()));
}

#[no_mangle]
pub extern "C" fn fol_rt_home_dir(out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    write_c_str(out_str, alloc_c_str_from_fol_str(crate::std::home_dir()));
}

#[no_mangle]
pub extern "C" fn fol_rt_read_bytes(p_ptr: *const u8, p_len: u64, out_vec: *mut FolCVec) -> u8 {
    let path = unsafe { cow_str_from_c_str(p_ptr, p_len) };
    match std::fs::read(path.as_ref()) {
        Ok(bytes) => {
            crate::std::clear_os_error();
            write_c_vec_from_slice(out_vec, &bytes);
            1
        }
        Err(error) => {
            crate::std::note_os_error(&error);
            write_c_vec_from_slice::<u8>(out_vec, &[]);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_write_bytes(p_ptr: *const u8, p_len: u64, data: *const FolCVec) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let bytes = unsafe { slice_from_c_vec::<u8>(data) };
    crate::std::write_bytes(path, crate::memo::FolVec::from_items(bytes.to_vec()))
}

// Hosted runtime hooks (stdin, diagnostics, atomics, FS, subprocesses, networking, POSIX/Unix).

macro_rules! export_void_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name() -> i64 {
                run_hosted(crate::std::$rust_fn)
            }
        )*
    };
}

macro_rules! export_void_to_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(out: *mut FolCStr) {
                let res = run_hosted(crate::std::$rust_fn);
                write_c_str_from_fol_str(out, res);
            }
        )*
    };
}

macro_rules! export_void_to_vec_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(out: *mut FolCVec) {
                let res = run_hosted(crate::std::$rust_fn);
                write_c_vec_i64(out, res);
            }
        )*
    };
}

macro_rules! export_void_to_vec_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(out: *mut FolCVec) {
                let res = run_hosted(crate::std::$rust_fn);
                write_c_vec_str(out, res);
            }
        )*
    };
}

macro_rules! export_i64_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64) -> i64 {
                run_hosted(move || crate::std::$rust_fn(a))
            }
        )*
    };
}

macro_rules! export_i64_to_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, out: *mut FolCStr) {
                let res = run_hosted(move || crate::std::$rust_fn(a));
                write_c_str_from_fol_str(out, res);
            }
        )*
    };
}

macro_rules! export_i64_to_vec_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, out: *mut FolCVec) {
                let res = run_hosted(move || crate::std::$rust_fn(a));
                write_c_vec_i64(out, res);
            }
        )*
    };
}

macro_rules! export_i64_to_vec_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, out: *mut FolCVec) {
                let res = run_hosted(move || crate::std::$rust_fn(a));
                write_c_vec_str(out, res);
            }
        )*
    };
}

macro_rules! export_i64_2_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64) -> i64 {
                run_hosted(move || crate::std::$rust_fn(a, b))
            }
        )*
    };
}

macro_rules! export_i64_bool_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: u8) -> i64 {
                run_hosted(move || crate::std::$rust_fn(a, b != 0))
            }
        )*
    };
}

macro_rules! export_i64_2_to_vec_u8 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, out: *mut FolCVec) {
                let res = run_hosted(move || crate::std::$rust_fn(a, b));
                write_c_vec_u8(out, res);
            }
        )*
    };
}

macro_rules! export_i64_3_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, c: i64) -> i64 {
                run_hosted(move || crate::std::$rust_fn(a, b, c))
            }
        )*
    };
}

macro_rules! export_i64_3_to_vec_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, c: i64, out: *mut FolCVec) {
                let res = run_hosted(move || crate::std::$rust_fn(a, b, c));
                write_c_vec_i64(out, res);
            }
        )*
    };
}

macro_rules! export_i64_3_to_vec_u8 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, c: i64, out: *mut FolCVec) {
                let res = run_hosted(move || crate::std::$rust_fn(a, b, c));
                write_c_vec_u8(out, res);
            }
        )*
    };
}

macro_rules! export_i64_4_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, c: i64, d: i64) -> i64 {
                run_hosted(move || crate::std::$rust_fn(a, b, c, d))
            }
        )*
    };
}

macro_rules! export_str_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(ptr: *const u8, len: u64) -> i64 {
                let s = unsafe { fol_str_from_c_str(ptr, len) };
                run_hosted(move || crate::std::$rust_fn(s))
            }
        )*
    };
}

macro_rules! export_str_to_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(ptr: *const u8, len: u64, out: *mut FolCStr) {
                let s = unsafe { fol_str_from_c_str(ptr, len) };
                let res = run_hosted(move || crate::std::$rust_fn(s));
                write_c_str_from_fol_str(out, res);
            }
        )*
    };
}

macro_rules! export_str_to_vec_str {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(ptr: *const u8, len: u64, out: *mut FolCVec) {
                let s = unsafe { fol_str_from_c_str(ptr, len) };
                let res = run_hosted(move || crate::std::$rust_fn(s));
                write_c_vec_str(out, res);
            }
        )*
    };
}

macro_rules! export_str_i64_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(ptr: *const u8, len: u64, a: i64) -> i64 {
                let s = unsafe { fol_str_from_c_str(ptr, len) };
                run_hosted(move || crate::std::$rust_fn(s, a))
            }
        )*
    };
}

macro_rules! export_str_i64_2_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(ptr: *const u8, len: u64, a: i64, b: i64) -> i64 {
                let s = unsafe { fol_str_from_c_str(ptr, len) };
                run_hosted(move || crate::std::$rust_fn(s, a, b))
            }
        )*
    };
}

macro_rules! export_str2_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(
                a_ptr: *const u8,
                a_len: u64,
                b_ptr: *const u8,
                b_len: u64,
            ) -> i64 {
                let a = unsafe { fol_str_from_c_str(a_ptr, a_len) };
                let b = unsafe { fol_str_from_c_str(b_ptr, b_len) };
                run_hosted(move || crate::std::$rust_fn(a, b))
            }
        )*
    };
}

macro_rules! export_vec_i64_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(v: *const FolCVec) -> i64 {
                let items = unsafe { fol_vec_i64_from_c_vec(v) };
                run_hosted(move || crate::std::$rust_fn(items))
            }
        )*
    };
}

macro_rules! export_vec_i64_i64_to_vec_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(v: *const FolCVec, a: i64, out: *mut FolCVec) {
                let items = unsafe { fol_vec_i64_from_c_vec(v) };
                let res = run_hosted(move || crate::std::$rust_fn(items, a));
                write_c_vec_i64(out, res);
            }
        )*
    };
}

macro_rules! export_i64_vec_u8_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, bytes: *const FolCVec) -> i64 {
                let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
                run_hosted(move || crate::std::$rust_fn(a, data))
            }
        )*
    };
}

macro_rules! export_i64_2_vec_u8_to_i64 {
    ($($c_name:ident => $rust_fn:ident),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $c_name(a: i64, b: i64, bytes: *const FolCVec) -> i64 {
                let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
                run_hosted(move || crate::std::$rust_fn(a, b, data))
            }
        )*
    };
}

export_void_to_i64!(
    fol_rt_os_error_kind => os_error_kind,
    fol_rt_signal_pending => signal_pending,
    fol_rt_inotify_open => inotify_open,
    fol_rt_epoll_open => epoll_open,
    fol_rt_fd_ioctl_rc => fd_ioctl_rc,
    fol_rt_process_ppid => process_ppid,
    fol_rt_process_setsid => process_setsid,
);

export_void_to_str!(
    fol_rt_read_line => read_line,
    fol_rt_read_all => read_all,
    fol_rt_backtrace => backtrace,
    fol_rt_os_error => os_error,
    fol_rt_sys_hostname => sys_hostname,
);

export_void_to_vec_i64!(
    fol_rt_pipe_open => pipe_open,
    fol_rt_process_ids => process_ids,
);

export_void_to_vec_str!(
    fol_rt_env_vars => env_vars,
    fol_rt_sys_uname => sys_uname,
);

export_i64_to_i64!(
    fol_rt_tz_offset_sec => tz_offset_sec,
    fol_rt_atomic_new => atomic_new,
    fol_rt_atomic_load => atomic_load,
    fol_rt_file_flush => file_flush,
    fol_rt_file_sync => file_sync,
    fol_rt_file_close => file_close,
    fol_rt_file_unlock => file_unlock,
    fol_rt_child_pid => child_pid,
    fol_rt_child_try_wait => child_try_wait,
    fol_rt_child_wait => child_wait,
    fol_rt_tcp_accept => tcp_accept,
    fol_rt_tcp_close => tcp_close,
    fol_rt_signal_trap => signal_trap,
    fol_rt_fs_umask => fs_umask,
    fol_rt_fd_close => fd_close,
    fol_rt_fd_dup => fd_dup,
    fol_rt_fd_adopt => fd_adopt,
    fol_rt_fd_raw => fd_raw,
    fol_rt_timerfd_read => timerfd_read,
    fol_rt_eventfd_open => eventfd_open,
    fol_rt_eventfd_read => eventfd_read,
    fol_rt_unix_accept => unix_accept,
    fol_rt_mmap_close => mmap_close,
    fol_rt_mmap_len => mmap_len,
    fol_rt_mmap_sync => mmap_sync,
    fol_rt_tty_getpgrp => tty_getpgrp,
    fol_rt_process_getpgid => process_getpgid,
    fol_rt_process_set_pdeathsig => process_set_pdeathsig,
    fol_rt_sys_conf => sys_conf,
);

export_i64_to_str!(
    fol_rt_tcp_read => tcp_read,
    fol_rt_tcp_local_addr => tcp_local_addr,
    fol_rt_tcp_try_read => tcp_try_read,
    fol_rt_tcp_peer_addr => tcp_peer_addr,
    fol_rt_tty_name => tty_name,
);

export_i64_to_vec_i64!(
    fol_rt_time_parts => time_parts,
    fol_rt_fd_stat => fd_stat,
    fol_rt_signalfd_read => signalfd_read,
    fol_rt_unix_socketpair => unix_socketpair,
    fol_rt_unix_peer_cred => unix_peer_cred,
    fol_rt_tty_size => tty_size,
    fol_rt_tty_getattr => tty_getattr,
    fol_rt_sys_getrlimit => sys_getrlimit,
);

export_i64_to_vec_str!(
    fol_rt_udp_recv_from => udp_recv_from,
    fol_rt_inotify_read => inotify_read,
);

export_i64_2_to_i64!(
    fol_rt_atomic_store => atomic_store,
    fol_rt_atomic_add => atomic_add,
    fol_rt_child_kill => child_kill,
    fol_rt_tcp_set_timeout => tcp_set_timeout,
    fol_rt_tcp_shutdown => tcp_shutdown,
    fol_rt_fd_chmod => fd_chmod,
    fol_rt_fd_truncate => fd_truncate,
    fol_rt_inotify_unwatch => inotify_unwatch,
    fol_rt_fd_dup2 => fd_dup2,
    fol_rt_eventfd_signal => eventfd_signal,
    fol_rt_sock_get_opt => sock_get_opt,
    fol_rt_mmap_read_u32 => mmap_read_u32,
    fol_rt_tty_setpgrp => tty_setpgrp,
    fol_rt_process_setpgid => process_setpgid,
    fol_rt_kill_pid => kill_pid,
);

export_i64_bool_to_i64!(
    fol_rt_tcp_set_nodelay => tcp_set_nodelay,
    fol_rt_fd_set_nonblock => fd_set_nonblock,
);

export_i64_2_to_vec_u8!(
    fol_rt_file_read => file_read,
    fol_rt_tcp_read_bytes => tcp_read_bytes,
    fol_rt_tcp_try_read_bytes => tcp_try_read_bytes,
    fol_rt_udp_recv_bytes => udp_recv_bytes,
    fol_rt_fd_read => fd_read,
);

export_i64_3_to_i64!(
    fol_rt_atomic_cas => atomic_cas,
    fol_rt_file_seek => file_seek,
    fol_rt_fd_chown => fd_chown,
    fol_rt_timerfd_arm => timerfd_arm,
    fol_rt_fd_ioctl_int => fd_ioctl_int,
    fol_rt_sock_set_opt => sock_set_opt,
    fol_rt_mmap_write_u32 => mmap_write_u32,
    fol_rt_sys_setrlimit => sys_setrlimit,
);

export_i64_3_to_vec_i64!(
    fol_rt_epoll_wait => epoll_wait,
    fol_rt_unix_recv_fds => unix_recv_fds,
);

export_i64_3_to_vec_u8!(
    fol_rt_file_pread => file_pread,
    fol_rt_mmap_read_bytes => mmap_read_bytes,
);

export_i64_4_to_i64!(
    fol_rt_epoll_ctl => epoll_ctl,
    fol_rt_mmap_fill_u32 => mmap_fill_u32,
);

export_str_to_i64!(
    fol_rt_remove_dir_all => remove_dir_all,
    fol_rt_permissions => permissions,
    fol_rt_set_current_dir => set_current_dir,
    fol_rt_tcp_listen => tcp_listen,
    fol_rt_tcp_connect => tcp_connect,
    fol_rt_udp_bind => udp_bind,
    fol_rt_shm_unlink => shm_unlink,
    fol_rt_process_set_name => process_set_name,
);

export_str_to_str!(
    fol_rt_dir_list => dir_list,
    fol_rt_read_link => read_link,
    fol_rt_realpath => realpath,
    fol_rt_temp_file => temp_file,
);

export_str_to_vec_str!(
    fol_rt_dir_entries => dir_entries,
    fol_rt_dns_resolve => dns_resolve,
);

export_str_i64_to_i64!(
    fol_rt_set_permissions => set_permissions,
    fol_rt_file_open => file_open,
    fol_rt_tcp_connect_timeout => tcp_connect_timeout,
    fol_rt_file_chmod => file_chmod,
    fol_rt_file_truncate => file_truncate,
    fol_rt_file_mkfifo => file_mkfifo,
    fol_rt_unix_connect => unix_connect,
    fol_rt_memfd_create => memfd_create,
);

export_str_i64_2_to_i64!(
    fol_rt_file_utimens => file_utimens,
    fol_rt_unix_listen => unix_listen,
    fol_rt_shm_open => shm_open,
);

export_str2_to_i64!(
    fol_rt_make_symlink => make_symlink,
    fol_rt_create_file_new => create_file_new,
    fol_rt_file_hard_link => file_hard_link,
);

export_vec_i64_to_i64!(
    fol_rt_time_from_parts => time_from_parts,
    fol_rt_signalfd_open => signalfd_open,
);

export_vec_i64_i64_to_vec_i64!(
    fol_rt_file_poll_read => file_poll_read,
    fol_rt_poll_read => poll_read,
);

export_i64_vec_u8_to_i64!(
    fol_rt_file_write => file_write,
    fol_rt_tcp_write_bytes => tcp_write_bytes,
    fol_rt_fd_write => fd_write,
);

export_i64_2_vec_u8_to_i64!(
    fol_rt_file_pwrite => file_pwrite,
    fol_rt_mmap_write_bytes => mmap_write_bytes,
);

// Hosted hooks with unique parameter or return shapes.

#[no_mangle]
pub extern "C" fn fol_rt_tty_isatty(handle: i64) -> u8 {
    u8::from(run_hosted(move || crate::std::tty_isatty(handle)))
}

#[no_mangle]
pub extern "C" fn fol_rt_timerfd_open(monotonic: u8) -> i64 {
    run_hosted(move || crate::std::timerfd_open(monotonic != 0))
}

#[no_mangle]
pub extern "C" fn fol_rt_sys_getrusage(children: u8, out: *mut FolCVec) {
    let res = run_hosted(move || crate::std::sys_getrusage(children != 0));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_child_wait_info(handle: i64, block: u8, out: *mut FolCVec) {
    let res = run_hosted(move || crate::std::child_wait_info(handle, block != 0));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_file_lock(handle: i64, exclusive: u8, wait: u8) -> i64 {
    run_hosted(move || crate::std::file_lock(handle, exclusive != 0, wait != 0))
}

#[no_mangle]
pub extern "C" fn fol_rt_pty_open(cols: i64, rows: i64, xpix: i64, ypix: i64, out: *mut FolCVec) {
    let res = run_hosted(move || crate::std::pty_open(cols, rows, xpix, ypix));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_pty_resize(
    master: i64,
    cols: i64,
    rows: i64,
    xpix: i64,
    ypix: i64,
) -> i64 {
    run_hosted(move || crate::std::pty_resize(master, cols, rows, xpix, ypix))
}

#[no_mangle]
pub extern "C" fn fol_rt_mmap_open(
    handle: i64,
    offset: i64,
    length: i64,
    prot: i64,
    shared: u8,
) -> i64 {
    run_hosted(move || crate::std::mmap_open(handle, offset, length, prot, shared != 0))
}

#[no_mangle]
pub extern "C" fn fol_rt_mmap_fill_rect_u32(
    map: i64,
    stride_px: i64,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    value: i64,
) -> i64 {
    run_hosted(move || crate::std::mmap_fill_rect_u32(map, stride_px, x, y, w, h, value))
}

#[no_mangle]
pub extern "C" fn fol_rt_file_is_link(p_ptr: *const u8, p_len: u64) -> u8 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    u8::from(run_hosted(move || crate::std::file_is_link(path)))
}

#[no_mangle]
pub extern "C" fn fol_rt_fs_statvfs(p_ptr: *const u8, p_len: u64, out: *mut FolCVec) {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let res = run_hosted(move || crate::std::fs_statvfs(path));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_file_stat(
    p_ptr: *const u8,
    p_len: u64,
    follow_links: u8,
    out: *mut FolCVec,
) {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let res = run_hosted(move || crate::std::file_stat(path, follow_links != 0));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_file_chown(
    p_ptr: *const u8,
    p_len: u64,
    uid: i64,
    gid: i64,
    follow: u8,
) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    run_hosted(move || crate::std::file_chown(path, uid, gid, follow != 0))
}

#[no_mangle]
pub extern "C" fn fol_rt_temp_file_in(
    d_ptr: *const u8,
    d_len: u64,
    p_ptr: *const u8,
    p_len: u64,
    out: *mut FolCStr,
) {
    let dir = unsafe { fol_str_from_c_str(d_ptr, d_len) };
    let prefix = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    let res = run_hosted(move || crate::std::temp_file_in(dir, prefix));
    write_c_str_from_fol_str(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_tcp_write(handle: i64, p_ptr: *const u8, p_len: u64) -> i64 {
    let payload = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    run_hosted(move || crate::std::tcp_write(handle, payload))
}

#[no_mangle]
pub extern "C" fn fol_rt_inotify_watch(
    handle: i64,
    p_ptr: *const u8,
    p_len: u64,
    mask: i64,
) -> i64 {
    let path = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    run_hosted(move || crate::std::inotify_watch(handle, path, mask))
}

#[no_mangle]
pub extern "C" fn fol_rt_udp_send_to(
    handle: i64,
    a_ptr: *const u8,
    a_len: u64,
    p_ptr: *const u8,
    p_len: u64,
) -> i64 {
    let addr = unsafe { fol_str_from_c_str(a_ptr, a_len) };
    let payload = unsafe { fol_str_from_c_str(p_ptr, p_len) };
    run_hosted(move || crate::std::udp_send_to(handle, addr, payload))
}

#[no_mangle]
pub extern "C" fn fol_rt_udp_send_bytes(
    handle: i64,
    a_ptr: *const u8,
    a_len: u64,
    bytes: *const FolCVec,
) -> i64 {
    let addr = unsafe { fol_str_from_c_str(a_ptr, a_len) };
    let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
    run_hosted(move || crate::std::udp_send_bytes(handle, addr, data))
}

#[no_mangle]
pub extern "C" fn fol_rt_fd_poll(
    handles: *const FolCVec,
    events: *const FolCVec,
    timeout_ms: i64,
    out: *mut FolCVec,
) {
    let h = unsafe { fol_vec_i64_from_c_vec(handles) };
    let e = unsafe { fol_vec_i64_from_c_vec(events) };
    let res = run_hosted(move || crate::std::fd_poll(h, e, timeout_ms));
    write_c_vec_i64(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_tcp_try_write_bytes(
    handle: i64,
    bytes: *const FolCVec,
    offset: i64,
) -> i64 {
    let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
    run_hosted(move || crate::std::tcp_try_write_bytes(handle, data, offset))
}

#[no_mangle]
pub extern "C" fn fol_rt_fd_ioctl(
    handle: i64,
    request: i64,
    bytes: *const FolCVec,
    out: *mut FolCVec,
) {
    let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
    let res = run_hosted(move || crate::std::fd_ioctl(handle, request, data));
    write_c_vec_u8(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_unix_send_fds(
    handle: i64,
    bytes: *const FolCVec,
    fds: *const FolCVec,
) -> i64 {
    let data = unsafe { fol_vec_u8_from_c_vec(bytes) };
    let fd_list = unsafe { fol_vec_i64_from_c_vec(fds) };
    run_hosted(move || crate::std::unix_send_fds(handle, data, fd_list))
}

#[no_mangle]
pub extern "C" fn fol_rt_tty_setattr(handle: i64, action: i64, attrs: *const FolCVec) -> i64 {
    let values = unsafe { fol_vec_i64_from_c_vec(attrs) };
    run_hosted(move || crate::std::tty_setattr(handle, action, values))
}

#[no_mangle]
pub extern "C" fn fol_rt_child_spawn(
    cmd_ptr: *const u8,
    cmd_len: u64,
    args: *const FolCVec,
) -> i64 {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    run_hosted(move || crate::std::child_spawn(cmd, argv))
}

#[no_mangle]
pub extern "C" fn fol_rt_run_capture(
    cmd_ptr: *const u8,
    cmd_len: u64,
    args: *const FolCVec,
    out: *mut FolCVec,
) {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    let res = run_hosted(move || crate::std::run_capture(cmd, argv));
    write_c_vec_str(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_run_input(
    cmd_ptr: *const u8,
    cmd_len: u64,
    args: *const FolCVec,
    in_ptr: *const u8,
    in_len: u64,
    out: *mut FolCVec,
) {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    let input = unsafe { fol_str_from_c_str(in_ptr, in_len) };
    let res = run_hosted(move || crate::std::run_input(cmd, argv, input));
    write_c_vec_str(out, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_child_spawn_io(
    cmd_ptr: *const u8,
    cmd_len: u64,
    args: *const FolCVec,
    streams: *const FolCVec,
) -> i64 {
    let cmd = unsafe { fol_str_from_c_str(cmd_ptr, cmd_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    let stdio = unsafe { fol_vec_i64_from_c_vec(streams) };
    run_hosted(move || crate::std::child_spawn_io(cmd, argv, stdio))
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "C" fn fol_rt_mmap_blit_alpha(
    map: i64,
    stride_px: i64,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    alpha: *const FolCVec,
    fg_rgb: i64,
    bg_rgb: i64,
) -> i64 {
    let mask = unsafe { fol_vec_u8_from_c_vec(alpha) };
    run_hosted(move || {
        crate::std::mmap_blit_alpha(map, stride_px, x, y, w, h, mask, fg_rgb, bg_rgb)
    })
}

#[no_mangle]
pub extern "C" fn fol_rt_pty_spawn(
    slave: i64,
    prog_ptr: *const u8,
    prog_len: u64,
    args: *const FolCVec,
    cwd_ptr: *const u8,
    cwd_len: u64,
    env_overrides: *const FolCVec,
) -> i64 {
    let prog = unsafe { fol_str_from_c_str(prog_ptr, prog_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    let cwd = unsafe { fol_str_from_c_str(cwd_ptr, cwd_len) };
    let env = unsafe { fol_vec_str_from_c_vec(env_overrides) };
    run_hosted(move || crate::std::pty_spawn(slave, prog, argv, cwd, env))
}

#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub extern "C" fn fol_rt_child_spawn_ex(
    prog_ptr: *const u8,
    prog_len: u64,
    args: *const FolCVec,
    cwd_ptr: *const u8,
    cwd_len: u64,
    env: *const FolCVec,
    streams: *const FolCVec,
    flags: i64,
) -> i64 {
    let prog = unsafe { fol_str_from_c_str(prog_ptr, prog_len) };
    let argv = unsafe { fol_vec_str_from_c_vec(args) };
    let cwd = unsafe { fol_str_from_c_str(cwd_ptr, cwd_len) };
    let env_list = unsafe { fol_vec_str_from_c_vec(env) };
    let stdio = unsafe { fol_vec_i64_from_c_vec(streams) };
    run_hosted(move || crate::std::child_spawn_ex(prog, argv, cwd, env_list, stdio, flags))
}

// Crypto and codec fast-paths.

const HEX_LOWER_LUT: &[u8; 16] = b"0123456789abcdef";
const B64_ENC_LUT: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const fn build_c_abi_hex_decode_table() -> [u8; 256] {
    let mut t = [0xffu8; 256];
    let mut i = 0;
    while i < 10 {
        t[(b'0' as usize) + i] = i as u8;
        i += 1;
    }
    let mut j = 0;
    while j < 6 {
        t[(b'a' as usize) + j] = (10 + j) as u8;
        t[(b'A' as usize) + j] = (10 + j) as u8;
        j += 1;
    }
    t
}

const fn build_c_abi_b64_decode_table() -> [u8; 256] {
    let mut t = [0xffu8; 256];
    let mut i = 0;
    while i < 26 {
        t[(b'A' as usize) + i] = i as u8;
        t[(b'a' as usize) + i] = (26 + i) as u8;
        i += 1;
    }
    let mut d = 0;
    while d < 10 {
        t[(b'0' as usize) + d] = (52 + d) as u8;
        d += 1;
    }
    t[b'+' as usize] = 62;
    t[b'/' as usize] = 63;
    t
}

static HEX_DEC_LUT: [u8; 256] = build_c_abi_hex_decode_table();
static B64_DEC_LUT: [u8; 256] = build_c_abi_b64_decode_table();

const SHA256_K_FAST: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_IV_FAST: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[inline]
fn sha256_compress_blocks_fast(state: &mut [u32; 8], blocks: &[u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("sha")
            && std::arch::is_x86_feature_detected!("sse4.1")
        {
            unsafe { sha256_compress_x86_shani_fast(state, blocks) };
            return;
        }
    }
    for block in blocks.chunks_exact(64) {
        sha256_compress_scalar_fast(state, block);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha", enable = "sse4.1")]
unsafe fn sha256_compress_x86_shani_fast(state: &mut [u32; 8], blocks: &[u8]) {
    use core::arch::x86_64::*;

    let shuf_mask = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let tmp0 = _mm_loadu_si128(state.as_ptr() as *const __m128i);
    let tmp1 = _mm_loadu_si128(state.as_ptr().add(4) as *const __m128i);
    let mut state0 = _mm_shuffle_epi32::<0xB1>(tmp0);
    let mut state1 = _mm_shuffle_epi32::<0x1B>(tmp1);
    let mut abef = _mm_alignr_epi8::<8>(state0, state1);
    let mut cdgh = _mm_blend_epi16::<0xF0>(state1, state0);

    macro_rules! load_msg {
        ($ptr:expr, $off:expr) => {
            _mm_shuffle_epi8(_mm_loadu_si128($ptr.add($off) as *const __m128i), shuf_mask)
        };
    }

    macro_rules! round4 {
        ($k:expr, $m:expr) => {{
            let msg = _mm_add_epi32(
                $m,
                _mm_loadu_si128(SHA256_K_FAST.as_ptr().add($k) as *const __m128i),
            );
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, msg);
            let msg = _mm_shuffle_epi32::<0x0E>(msg);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, msg);
        }};
    }

    macro_rules! schedule {
        ($m0:expr, $m1:expr, $m2:expr, $m3:expr) => {{
            let t = _mm_alignr_epi8::<4>($m3, $m2);
            $m0 = _mm_add_epi32(_mm_sha256msg1_epu32($m0, $m1), t);
            $m0 = _mm_sha256msg2_epu32($m0, $m3);
        }};
    }

    for block in blocks.chunks_exact(64) {
        let ptr = block.as_ptr();
        let abef_save = abef;
        let cdgh_save = cdgh;

        let mut msg0 = load_msg!(ptr, 0);
        let mut msg1 = load_msg!(ptr, 16);
        let mut msg2 = load_msg!(ptr, 32);
        let mut msg3 = load_msg!(ptr, 48);

        round4!(0, msg0);
        round4!(4, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(8, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(12, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(16, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(20, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(24, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(28, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(32, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(36, msg1);
        schedule!(msg0, msg1, msg2, msg3);
        round4!(40, msg2);
        schedule!(msg1, msg2, msg3, msg0);
        round4!(44, msg3);
        schedule!(msg2, msg3, msg0, msg1);

        round4!(48, msg0);
        schedule!(msg3, msg0, msg1, msg2);
        round4!(52, msg1);
        round4!(56, msg2);
        round4!(60, msg3);

        abef = _mm_add_epi32(abef, abef_save);
        cdgh = _mm_add_epi32(cdgh, cdgh_save);
    }

    state0 = _mm_shuffle_epi32::<0x1B>(abef);
    state1 = _mm_shuffle_epi32::<0xB1>(cdgh);
    let out0 = _mm_blend_epi16::<0xF0>(state0, state1);
    let out1 = _mm_alignr_epi8::<8>(state1, state0);
    _mm_storeu_si128(state.as_mut_ptr() as *mut __m128i, out0);
    _mm_storeu_si128(state.as_mut_ptr().add(4) as *mut __m128i, out1);
}

#[inline]
fn sha256_compress_scalar_fast(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K_FAST[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[inline]
fn hex_encode_into_fast(src: &[u8], dst: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        if src.len() >= 16 && std::arch::is_x86_feature_detected!("avx2") {
            unsafe { hex_encode_avx2_fast(src, dst) };
            return;
        }
        if src.len() >= 16 && std::arch::is_x86_feature_detected!("ssse3") {
            unsafe { hex_encode_ssse3_fast(src, dst) };
            return;
        }
    }
    hex_encode_scalar_fast(src, dst);
}

#[inline]
fn hex_encode_scalar_fast(src: &[u8], dst: &mut [u8]) {
    for (i, &b) in src.iter().enumerate() {
        dst[i * 2] = HEX_LOWER_LUT[(b >> 4) as usize];
        dst[i * 2 + 1] = HEX_LOWER_LUT[(b & 0xf) as usize];
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn hex_encode_avx2_fast(src: &[u8], dst: &mut [u8]) {
    use core::arch::x86_64::*;
    let lut =
        _mm256_broadcastsi128_si256(_mm_loadu_si128(HEX_LOWER_LUT.as_ptr() as *const __m128i));
    let mask = _mm256_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= src.len() {
        let inp = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
        let wide = _mm256_cvtepu8_epi16(inp);
        let lo_nib = _mm256_and_si256(wide, mask);
        let hi_nib = _mm256_and_si256(_mm256_srli_epi16::<4>(wide), mask);
        let interleaved = _mm256_or_si256(hi_nib, _mm256_slli_epi16::<8>(lo_nib));
        let ascii = _mm256_shuffle_epi8(lut, interleaved);
        _mm256_storeu_si256(dst.as_mut_ptr().add(i * 2) as *mut __m256i, ascii);
        i += 16;
    }
    hex_encode_scalar_fast(&src[i..], &mut dst[i * 2..]);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn hex_encode_ssse3_fast(src: &[u8], dst: &mut [u8]) {
    use core::arch::x86_64::*;
    let lut = _mm_loadu_si128(HEX_LOWER_LUT.as_ptr() as *const __m128i);
    let mask = _mm_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= src.len() {
        let inp = _mm_loadu_si128(src.as_ptr().add(i) as *const __m128i);
        let hi = _mm_and_si128(_mm_srli_epi16::<4>(inp), mask);
        let lo = _mm_and_si128(inp, mask);
        let first = _mm_shuffle_epi8(lut, _mm_unpacklo_epi8(hi, lo));
        let second = _mm_shuffle_epi8(lut, _mm_unpackhi_epi8(hi, lo));
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 2) as *mut __m128i, first);
        _mm_storeu_si128(dst.as_mut_ptr().add(i * 2 + 16) as *mut __m128i, second);
        i += 16;
    }
    hex_encode_scalar_fast(&src[i..], &mut dst[i * 2..]);
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_fnv1a_32(ptr: *const u8, len: u64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    crate::crypto_codec::fast_fnv1a_32(bytes)
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_crc32(ptr: *const u8, len: u64) -> i64 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    crate::crypto_codec::fast_crc32(bytes)
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_crc32_hex(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let v = crate::crypto_codec::fast_crc32(bytes) as u32;
    let dst_ptr = alloc_c_str_zeroed(8);
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, 8) };
    dst[0] = HEX_LOWER_LUT[((v >> 28) & 0xf) as usize];
    dst[1] = HEX_LOWER_LUT[((v >> 24) & 0xf) as usize];
    dst[2] = HEX_LOWER_LUT[((v >> 20) & 0xf) as usize];
    dst[3] = HEX_LOWER_LUT[((v >> 16) & 0xf) as usize];
    dst[4] = HEX_LOWER_LUT[((v >> 12) & 0xf) as usize];
    dst[5] = HEX_LOWER_LUT[((v >> 8) & 0xf) as usize];
    dst[6] = HEX_LOWER_LUT[((v >> 4) & 0xf) as usize];
    dst[7] = HEX_LOWER_LUT[(v & 0xf) as usize];
    write_c_str(
        out_str,
        FolCStr {
            ptr: dst_ptr as *const u8,
            len: 8,
        },
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_sha256_bytes_hex(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let mut state = SHA256_IV_FAST;
    let full_len = bytes.len() & !63;
    if full_len > 0 {
        sha256_compress_blocks_fast(&mut state, &bytes[..full_len]);
    }
    let rem = &bytes[full_len..];
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let pad_len = if rem.len() < 56 { 64 } else { 128 };
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    tail[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress_blocks_fast(&mut state, &tail[..pad_len]);

    let dst_ptr = alloc_c_str_zeroed(64);
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, 64) };
    for (i, &word) in state.iter().enumerate() {
        let base = i * 8;
        dst[base] = HEX_LOWER_LUT[((word >> 28) & 0xf) as usize];
        dst[base + 1] = HEX_LOWER_LUT[((word >> 24) & 0xf) as usize];
        dst[base + 2] = HEX_LOWER_LUT[((word >> 20) & 0xf) as usize];
        dst[base + 3] = HEX_LOWER_LUT[((word >> 16) & 0xf) as usize];
        dst[base + 4] = HEX_LOWER_LUT[((word >> 12) & 0xf) as usize];
        dst[base + 5] = HEX_LOWER_LUT[((word >> 8) & 0xf) as usize];
        dst[base + 6] = HEX_LOWER_LUT[((word >> 4) & 0xf) as usize];
        dst[base + 7] = HEX_LOWER_LUT[(word & 0xf) as usize];
    }
    write_c_str(
        out_str,
        FolCStr {
            ptr: dst_ptr as *const u8,
            len: 64,
        },
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_hex_encode(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out_str, empty_c_str());
        return;
    }
    let out_len = bytes
        .len()
        .checked_mul(2)
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"));
    let dst_ptr = alloc_c_str_zeroed(out_len);
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, out_len) };
    hex_encode_into_fast(bytes, dst);
    write_c_str(
        out_str,
        FolCStr {
            ptr: dst_ptr as *const u8,
            len: out_len as u64,
        },
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_hex_decode(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() || (bytes.len() & 1) != 0 {
        write_c_str(out_str, empty_c_str());
        return;
    }
    let out_len = bytes.len() / 2;
    let res = alloc_c_str_try_write(out_len, |dst| {
        for (d, pair) in dst.iter_mut().zip(bytes.chunks_exact(2)) {
            let hi = HEX_DEC_LUT[pair[0] as usize];
            let lo = HEX_DEC_LUT[pair[1] as usize];
            if (hi | lo) >= 16 {
                return false;
            }
            *d = (hi << 4) | lo;
        }
        crate::simd::utf8_valid_prefix_len(dst) == dst.len()
    });
    write_c_str(out_str, res);
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_base64_encode(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    if bytes.is_empty() {
        write_c_str(out_str, empty_c_str());
        return;
    }
    let out_len = bytes
        .len()
        .div_ceil(3)
        .checked_mul(4)
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"));
    let dst_ptr = alloc_c_str_zeroed(out_len);
    let dst = unsafe { std::slice::from_raw_parts_mut(dst_ptr, out_len) };
    let mut si = 0usize;
    let mut di = 0usize;
    while si + 3 <= bytes.len() {
        let v = ((bytes[si] as u32) << 16) | ((bytes[si + 1] as u32) << 8) | (bytes[si + 2] as u32);
        dst[di] = B64_ENC_LUT[((v >> 18) & 63) as usize];
        dst[di + 1] = B64_ENC_LUT[((v >> 12) & 63) as usize];
        dst[di + 2] = B64_ENC_LUT[((v >> 6) & 63) as usize];
        dst[di + 3] = B64_ENC_LUT[(v & 63) as usize];
        si += 3;
        di += 4;
    }
    let rem = bytes.len() - si;
    if rem == 1 {
        let v = (bytes[si] as u32) << 16;
        dst[di] = B64_ENC_LUT[((v >> 18) & 63) as usize];
        dst[di + 1] = B64_ENC_LUT[((v >> 12) & 63) as usize];
        dst[di + 2] = b'=';
        dst[di + 3] = b'=';
    } else if rem == 2 {
        let v = ((bytes[si] as u32) << 16) | ((bytes[si + 1] as u32) << 8);
        dst[di] = B64_ENC_LUT[((v >> 18) & 63) as usize];
        dst[di + 1] = B64_ENC_LUT[((v >> 12) & 63) as usize];
        dst[di + 2] = B64_ENC_LUT[((v >> 6) & 63) as usize];
        dst[di + 3] = b'=';
    }
    write_c_str(
        out_str,
        FolCStr {
            ptr: dst_ptr as *const u8,
            len: out_len as u64,
        },
    );
}

#[no_mangle]
pub extern "C" fn fol_rt_fast_base64_decode(ptr: *const u8, len: u64, out_str: *mut FolCStr) {
    if out_str.is_null() {
        return;
    }
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    let total = bytes.len();
    if total == 0 || (total & 3) != 0 {
        write_c_str(out_str, empty_c_str());
        return;
    }
    let mut pad = 0usize;
    if bytes[total - 1] == b'=' {
        pad = 1;
        if bytes[total - 2] == b'=' {
            pad = 2;
        }
    }
    let out_len = (total / 4) * 3 - pad;
    let res = alloc_c_str_try_write(out_len, |dst| {
        let full_in = total - 4;
        let mut si = 0usize;
        let mut di = 0usize;
        while si < full_in {
            let v0 = B64_DEC_LUT[bytes[si] as usize];
            let v1 = B64_DEC_LUT[bytes[si + 1] as usize];
            let v2 = B64_DEC_LUT[bytes[si + 2] as usize];
            let v3 = B64_DEC_LUT[bytes[si + 3] as usize];
            if (v0 | v1 | v2 | v3) >= 64 {
                return false;
            }
            let packed =
                ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
            dst[di] = ((packed >> 16) & 0xff) as u8;
            dst[di + 1] = ((packed >> 8) & 0xff) as u8;
            dst[di + 2] = (packed & 0xff) as u8;
            si += 4;
            di += 3;
        }
        let v0 = B64_DEC_LUT[bytes[si] as usize];
        let v1 = B64_DEC_LUT[bytes[si + 1] as usize];
        if (v0 | v1) >= 64 {
            return false;
        }
        if pad == 2 {
            let packed = ((v0 as u32) << 18) | ((v1 as u32) << 12);
            dst[di] = ((packed >> 16) & 0xff) as u8;
        } else if pad == 1 {
            let v2 = B64_DEC_LUT[bytes[si + 2] as usize];
            if v2 >= 64 {
                return false;
            }
            let packed = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6);
            dst[di] = ((packed >> 16) & 0xff) as u8;
            dst[di + 1] = ((packed >> 8) & 0xff) as u8;
        } else {
            let v2 = B64_DEC_LUT[bytes[si + 2] as usize];
            let v3 = B64_DEC_LUT[bytes[si + 3] as usize];
            if (v2 | v3) >= 64 {
                return false;
            }
            let packed =
                ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
            dst[di] = ((packed >> 16) & 0xff) as u8;
            dst[di + 1] = ((packed >> 8) & 0xff) as u8;
            dst[di + 2] = (packed & 0xff) as u8;
        }
        crate::simd::utf8_valid_prefix_len(dst) == dst.len()
    });
    write_c_str(out_str, res);
}

// Logic fault containment and type-erased relations.

#[cfg(all(
    unix,
    not(target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[no_mangle]
pub extern "C" fn fol_rt_logic_attempt(func: extern "C" fn(*mut u8), ctx: *mut u8) -> u8 {
    install_attempt_panic_hook();
    let mut jmp_buf = AttemptBuf([0u64; 64]);
    let buf_ptr = jmp_buf.0.as_mut_ptr();
    LOGIC_ATTEMPT_STACK.with(|stack| stack.borrow_mut().push(Attempt::begin(buf_ptr)));
    let ok = unsafe { fol_rt_attempt_enter_asm(buf_ptr, func, ctx) };
    if ok != 0 {
        LOGIC_ATTEMPT_STACK.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
    ok
}

#[cfg(all(
    unix,
    not(all(
        not(target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
))]
#[inline(never)]
#[no_mangle]
pub extern "C" fn fol_rt_logic_attempt(func: extern "C" fn(*mut u8), ctx: *mut u8) -> u8 {
    install_attempt_panic_hook();
    let mut jmp_buf = AttemptBuf([0u64; 64]);
    let buf_ptr = jmp_buf.0.as_mut_ptr();
    LOGIC_ATTEMPT_STACK.with(|stack| stack.borrow_mut().push(Attempt::begin(buf_ptr)));
    if unsafe { _setjmp(buf_ptr) } == 0 {
        func(ctx);
        LOGIC_ATTEMPT_STACK.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
        1
    } else {
        0
    }
}

#[cfg(not(unix))]
#[inline(never)]
#[no_mangle]
pub extern "C" fn fol_rt_logic_attempt(func: extern "C" fn(*mut u8), ctx: *mut u8) -> u8 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| func(ctx)));
    u8::from(result.is_ok())
}

// Fast non-cryptographic hasher for integer relation and index keys.

#[derive(Default)]
struct FxHasher {
    hash: u64,
}

impl FxHasher {
    const K: u64 = 0x517cc1b727220a95;

    #[inline]
    fn mix(&mut self, value: u64) {
        self.hash = (self.hash.rotate_left(5) ^ value).wrapping_mul(Self::K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.mix(u64::from_ne_bytes(chunk.try_into().unwrap()));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= (b as u64) << (i * 8);
            }
            self.mix(tail);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.mix(i as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

type FxBuildHasher = BuildHasherDefault<FxHasher>;

#[inline]
fn read_i64_pair(ptr: *const u8, null_fault: &str) -> (i64, i64) {
    if ptr.is_null() {
        abort_fault(null_fault);
    }
    unsafe {
        let a = std::ptr::read_unaligned(ptr as *const i64);
        let b = std::ptr::read_unaligned(ptr.add(8) as *const i64);
        (a, b)
    }
}

#[inline]
fn write_i64_pair(out: *mut u8, pair: (i64, i64)) {
    if !out.is_null() {
        unsafe {
            std::ptr::write_unaligned(out as *mut i64, pair.0);
            std::ptr::write_unaligned(out.add(8) as *mut i64, pair.1);
        }
    }
}

#[inline]
fn read_i64_key(ptr: *const u8, null_fault: &str) -> i64 {
    if ptr.is_null() {
        abort_fault(null_fault);
    }
    unsafe { std::ptr::read_unaligned(ptr as *const i64) }
}

fn sorted_i64_pair_snapshot<'a>(
    inner: &HashSet<(i64, i64), FxBuildHasher>,
    snapshot: &'a OnceLock<Vec<(i64, i64)>>,
) -> &'a [(i64, i64)] {
    snapshot.get_or_init(|| {
        let mut rows: Vec<(i64, i64)> = inner.iter().copied().collect();
        rows.sort_unstable();
        rows
    })
}

enum RelStorage {
    Generic {
        inner: BTreeSet<CmpBytes>,
        snapshot: OnceLock<Vec<AlignedBytes>>,
        row_size: usize,
        row_align: usize,
        cmp_fn: Option<FolCmpFn>,
    },
    I64Pair {
        inner: HashSet<(i64, i64), FxBuildHasher>,
        snapshot: OnceLock<Vec<(i64, i64)>>,
    },
}

struct FolCRel {
    storage: RelStorage,
}

impl Clone for FolCRel {
    fn clone(&self) -> Self {
        let storage = match &self.storage {
            RelStorage::Generic {
                inner,
                row_size,
                row_align,
                cmp_fn,
                ..
            } => RelStorage::Generic {
                inner: inner.clone(),
                snapshot: OnceLock::new(),
                row_size: *row_size,
                row_align: *row_align,
                cmp_fn: *cmp_fn,
            },
            RelStorage::I64Pair { inner, .. } => RelStorage::I64Pair {
                inner: inner.clone(),
                snapshot: OnceLock::new(),
            },
        };
        Self { storage }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_new(
    row_size: u64,
    row_align: u64,
    cmp_fn: Option<FolCmpFn>,
) -> *mut u8 {
    let (row_size, row_align) = validate_item_layout(row_size, row_align);
    let rel = Box::new(FolCRel {
        storage: RelStorage::Generic {
            inner: BTreeSet::new(),
            snapshot: OnceLock::new(),
            row_size,
            row_align,
            cmp_fn,
        },
    });
    Box::into_raw(rel) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_new_i64_pair() -> *mut u8 {
    let rel = Box::new(FolCRel {
        storage: RelStorage::I64Pair {
            inner: HashSet::with_hasher(FxBuildHasher::default()),
            snapshot: OnceLock::new(),
        },
    });
    Box::into_raw(rel) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_clone(rel: *mut u8) -> *mut u8 {
    if rel.is_null() {
        return std::ptr::null_mut();
    }
    let source = unsafe { &*(rel as *const FolCRel) };
    Box::into_raw(Box::new(source.clone())) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_drop(rel: *mut u8) {
    if rel.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(rel as *mut FolCRel));
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_add(rel: *mut u8, row: *const u8) -> u8 {
    if rel.is_null() {
        return 0;
    }
    let target = unsafe { &mut *(rel as *mut FolCRel) };
    match &mut target.storage {
        RelStorage::Generic {
            inner,
            snapshot,
            row_size,
            row_align,
            cmp_fn,
        } => {
            let item = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rel_add",
                ),
                cmp_fn: *cmp_fn,
            };
            let inserted = inner.insert(item);
            if inserted {
                let _ = snapshot.take();
            }
            u8::from(inserted)
        }
        RelStorage::I64Pair { inner, snapshot } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rel_add");
            let inserted = inner.insert(pair);
            if inserted {
                let _ = snapshot.take();
            }
            u8::from(inserted)
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_remove(rel: *mut u8, row: *const u8) -> u8 {
    if rel.is_null() {
        return 0;
    }
    let target = unsafe { &mut *(rel as *mut FolCRel) };
    match &mut target.storage {
        RelStorage::Generic {
            inner,
            snapshot,
            row_size,
            row_align,
            cmp_fn,
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rel_remove",
                ),
                cmp_fn: *cmp_fn,
            };
            let removed = inner.remove(&probe);
            if removed {
                let _ = snapshot.take();
            }
            u8::from(removed)
        }
        RelStorage::I64Pair { inner, snapshot } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rel_remove");
            let removed = inner.remove(&pair);
            if removed {
                let _ = snapshot.take();
            }
            u8::from(removed)
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_has(rel: *mut u8, row: *const u8) -> u8 {
    if rel.is_null() {
        return 0;
    }
    let target = unsafe { &*(rel as *const FolCRel) };
    match &target.storage {
        RelStorage::Generic {
            inner,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rel_has",
                ),
                cmp_fn: *cmp_fn,
            };
            u8::from(inner.contains(&probe))
        }
        RelStorage::I64Pair { inner, .. } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rel_has");
            u8::from(inner.contains(&pair))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_len(rel: *mut u8) -> i64 {
    if rel.is_null() {
        return 0;
    }
    let target = unsafe { &*(rel as *const FolCRel) };
    let len = match &target.storage {
        RelStorage::Generic { inner, .. } => inner.len(),
        RelStorage::I64Pair { inner, .. } => inner.len(),
    };
    i64::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: relation length overflow"))
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_is_empty(rel: *mut u8) -> u8 {
    if rel.is_null() {
        return 1;
    }
    let target = unsafe { &*(rel as *const FolCRel) };
    let empty = match &target.storage {
        RelStorage::Generic { inner, .. } => inner.is_empty(),
        RelStorage::I64Pair { inner, .. } => inner.is_empty(),
    };
    u8::from(empty)
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_eq(a: *mut u8, b: *mut u8) -> u8 {
    if a == b {
        return 1;
    }
    if a.is_null() || b.is_null() {
        return 0;
    }
    let lhs = unsafe { &*(a as *const FolCRel) };
    let rhs = unsafe { &*(b as *const FolCRel) };
    match (&lhs.storage, &rhs.storage) {
        (
            RelStorage::Generic {
                inner: l_inner,
                row_size: l_size,
                row_align: l_align,
                cmp_fn: l_cmp,
                ..
            },
            RelStorage::Generic {
                inner: r_inner,
                row_size: r_size,
                row_align: r_align,
                cmp_fn: r_cmp,
                ..
            },
        ) => {
            if l_size != r_size
                || l_align != r_align
                || l_cmp.map(|f| f as usize) != r_cmp.map(|f| f as usize)
                || l_inner.len() != r_inner.len()
            {
                return 0;
            }
            u8::from(l_inner.iter().eq(r_inner.iter()))
        }
        (
            RelStorage::I64Pair { inner: l_inner, .. },
            RelStorage::I64Pair { inner: r_inner, .. },
        ) => u8::from(l_inner.len() == r_inner.len() && l_inner == r_inner),
        (RelStorage::Generic { .. }, RelStorage::I64Pair { .. })
        | (RelStorage::I64Pair { .. }, RelStorage::Generic { .. }) => 0,
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_cmp(a: *mut u8, b: *mut u8) -> i32 {
    if a == b {
        return 0;
    }
    if a.is_null() {
        return -1;
    }
    if b.is_null() {
        return 1;
    }
    let lhs = unsafe { &*(a as *const FolCRel) };
    let rhs = unsafe { &*(b as *const FolCRel) };
    let ord = match (&lhs.storage, &rhs.storage) {
        (
            RelStorage::Generic {
                inner: l_inner,
                row_size: l_size,
                row_align: l_align,
                cmp_fn: l_cmp,
                ..
            },
            RelStorage::Generic {
                inner: r_inner,
                row_size: r_size,
                row_align: r_align,
                cmp_fn: r_cmp,
                ..
            },
        ) => (*l_size, *l_align, l_cmp.map(|f| f as usize))
            .cmp(&(*r_size, *r_align, r_cmp.map(|f| f as usize)))
            .then_with(|| l_inner.iter().cmp(r_inner.iter())),
        (
            RelStorage::I64Pair {
                inner: l_inner,
                snapshot: l_snap,
            },
            RelStorage::I64Pair {
                inner: r_inner,
                snapshot: r_snap,
            },
        ) => {
            let ls = sorted_i64_pair_snapshot(l_inner, l_snap);
            let rs = sorted_i64_pair_snapshot(r_inner, r_snap);
            ls.cmp(rs)
        }
        (RelStorage::Generic { .. }, RelStorage::I64Pair { .. }) => Ordering::Less,
        (RelStorage::I64Pair { .. }, RelStorage::Generic { .. }) => Ordering::Greater,
    };
    match ord {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_get_at(rel: *mut u8, idx: i64, out_row: *mut u8) {
    if rel.is_null() {
        fol_rt_panic_bounds(idx, 0);
    }
    let target = unsafe { &*(rel as *const FolCRel) };
    match &target.storage {
        RelStorage::Generic {
            inner,
            snapshot,
            row_size,
            ..
        } => {
            let len = inner.len();
            let len_i64 = i64::try_from(len)
                .unwrap_or_else(|_| abort_fault("fol runtime fault: relation length overflow"));
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            let snap =
                snapshot.get_or_init(|| inner.iter().map(|item| item.bytes.clone()).collect());
            let Some(item) = snap.get(pos) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            if *row_size > 0 && !out_row.is_null() {
                unsafe {
                    std::ptr::copy(item.as_ptr(), out_row, *row_size);
                }
            }
        }
        RelStorage::I64Pair { inner, snapshot } => {
            let len = inner.len();
            let len_i64 = i64::try_from(len)
                .unwrap_or_else(|_| abort_fault("fol runtime fault: relation length overflow"));
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            let snap = sorted_i64_pair_snapshot(inner, snapshot);
            let Some(&pair) = snap.get(pos) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            write_i64_pair(out_row, pair);
        }
    }
}

// Semi-naive recursive relations for fixpoint logic components.

enum RecStorage {
    Generic {
        stable: BTreeSet<CmpBytes>,
        recent: BTreeSet<CmpBytes>,
        next: BTreeSet<CmpBytes>,
        stable_vec: Vec<AlignedBytes>,
        recent_vec: Vec<AlignedBytes>,
        stable_dirty: bool,
        row_size: usize,
        row_align: usize,
        cmp_fn: Option<FolCmpFn>,
    },
    I64Pair {
        stable: HashSet<(i64, i64), FxBuildHasher>,
        recent: HashSet<(i64, i64), FxBuildHasher>,
        next: Vec<(i64, i64)>,
        stable_vec: Vec<(i64, i64)>,
        recent_vec: Vec<(i64, i64)>,
        stable_dirty: bool,
    },
}

struct FolCRecRel {
    storage: RecStorage,
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_new(
    row_size: u64,
    row_align: u64,
    cmp_fn: Option<FolCmpFn>,
) -> *mut u8 {
    let (row_size, row_align) = validate_item_layout(row_size, row_align);
    let rec = Box::new(FolCRecRel {
        storage: RecStorage::Generic {
            stable: BTreeSet::new(),
            recent: BTreeSet::new(),
            next: BTreeSet::new(),
            stable_vec: Vec::new(),
            recent_vec: Vec::new(),
            stable_dirty: false,
            row_size,
            row_align,
            cmp_fn,
        },
    });
    Box::into_raw(rec) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_new_i64_pair() -> *mut u8 {
    let rec = Box::new(FolCRecRel {
        storage: RecStorage::I64Pair {
            stable: HashSet::with_hasher(FxBuildHasher::default()),
            recent: HashSet::with_hasher(FxBuildHasher::default()),
            next: Vec::new(),
            stable_vec: Vec::new(),
            recent_vec: Vec::new(),
            stable_dirty: false,
        },
    });
    Box::into_raw(rec) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_insert(rec: *mut u8, row: *const u8) {
    if rec.is_null() {
        return;
    }
    let target = unsafe { &mut *(rec as *mut FolCRecRel) };
    match &mut target.storage {
        RecStorage::Generic {
            stable,
            recent,
            next,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            let item = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rec_insert",
                ),
                cmp_fn: *cmp_fn,
            };
            if !stable.contains(&item) && !recent.contains(&item) {
                next.insert(item);
            }
        }
        RecStorage::I64Pair {
            stable,
            recent,
            next,
            ..
        } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rec_insert");
            if !stable.contains(&pair) && !recent.contains(&pair) {
                next.push(pair);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_advance(rec: *mut u8) -> u8 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &mut *(rec as *mut FolCRecRel) };
    match &mut target.storage {
        RecStorage::Generic {
            stable,
            recent,
            next,
            recent_vec,
            stable_dirty,
            ..
        } => {
            if !recent.is_empty() {
                let mut old_recent = std::mem::take(recent);
                if stable.len() < old_recent.len() {
                    std::mem::swap(stable, &mut old_recent);
                }
                stable.append(&mut old_recent);
                *stable_dirty = true;
            }
            *recent = std::mem::take(next);
            recent_vec.clear();
            recent_vec.reserve(recent.len());
            for item in recent.iter() {
                recent_vec.push(item.bytes.clone());
            }
            u8::from(!recent.is_empty())
        }
        RecStorage::I64Pair {
            stable,
            recent,
            next,
            recent_vec,
            stable_dirty,
            ..
        } => {
            if !recent.is_empty() {
                if stable.len() < recent.len() {
                    std::mem::swap(stable, recent);
                }
                stable.extend(recent.drain());
                *stable_dirty = true;
            }
            recent_vec.clear();
            for pair in next.drain(..) {
                if !stable.contains(&pair) && recent.insert(pair) {
                    recent_vec.push(pair);
                }
            }
            u8::from(!recent.is_empty())
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_contains(rec: *mut u8, row: *const u8) -> u8 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    match &target.storage {
        RecStorage::Generic {
            stable,
            recent,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rec_contains",
                ),
                cmp_fn: *cmp_fn,
            };
            u8::from(stable.contains(&probe) || recent.contains(&probe))
        }
        RecStorage::I64Pair { stable, recent, .. } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rec_contains");
            u8::from(stable.contains(&pair) || recent.contains(&pair))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_stable_has(rec: *mut u8, row: *const u8) -> u8 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    match &target.storage {
        RecStorage::Generic {
            stable,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rec_stable_has",
                ),
                cmp_fn: *cmp_fn,
            };
            u8::from(stable.contains(&probe))
        }
        RecStorage::I64Pair { stable, .. } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rec_stable_has");
            u8::from(stable.contains(&pair))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_recent_has(rec: *mut u8, row: *const u8) -> u8 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    match &target.storage {
        RecStorage::Generic {
            recent,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    row,
                    *row_size,
                    *row_align,
                    "fol runtime fault: null row pointer in rec_recent_has",
                ),
                cmp_fn: *cmp_fn,
            };
            u8::from(recent.contains(&probe))
        }
        RecStorage::I64Pair { recent, .. } => {
            let pair = read_i64_pair(row, "fol runtime fault: null row pointer in rec_recent_has");
            u8::from(recent.contains(&pair))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_stable_len(rec: *mut u8) -> i64 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    let len = match &target.storage {
        RecStorage::Generic { stable, .. } => stable.len(),
        RecStorage::I64Pair { stable, .. } => stable.len(),
    };
    i64::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: recursive relation length overflow"))
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_recent_len(rec: *mut u8) -> i64 {
    if rec.is_null() {
        return 0;
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    let len = match &target.storage {
        RecStorage::Generic { recent, .. } => recent.len(),
        RecStorage::I64Pair { recent, .. } => recent.len(),
    };
    i64::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: recursive relation length overflow"))
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_stable_get_at(rec: *mut u8, idx: i64, out_row: *mut u8) {
    if rec.is_null() {
        fol_rt_panic_bounds(idx, 0);
    }
    let target = unsafe { &mut *(rec as *mut FolCRecRel) };
    match &mut target.storage {
        RecStorage::Generic {
            stable,
            stable_vec,
            stable_dirty,
            row_size,
            ..
        } => {
            let len = stable.len();
            let len_i64 = i64::try_from(len).unwrap_or_else(|_| {
                abort_fault("fol runtime fault: recursive relation length overflow")
            });
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            if *stable_dirty {
                *stable_vec = stable.iter().map(|item| item.bytes.clone()).collect();
                *stable_dirty = false;
            }
            let Some(item) = stable_vec.get(pos) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            if *row_size > 0 && !out_row.is_null() {
                unsafe {
                    std::ptr::copy(item.as_ptr(), out_row, *row_size);
                }
            }
        }
        RecStorage::I64Pair {
            stable,
            stable_vec,
            stable_dirty,
            ..
        } => {
            let len = stable.len();
            let len_i64 = i64::try_from(len).unwrap_or_else(|_| {
                abort_fault("fol runtime fault: recursive relation length overflow")
            });
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            if *stable_dirty {
                stable_vec.clear();
                stable_vec.reserve(stable.len());
                stable_vec.extend(stable.iter().copied());
                *stable_dirty = false;
            }
            let Some(&pair) = stable_vec.get(pos) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            write_i64_pair(out_row, pair);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_recent_get_at(rec: *mut u8, idx: i64, out_row: *mut u8) {
    if rec.is_null() {
        fol_rt_panic_bounds(idx, 0);
    }
    let target = unsafe { &*(rec as *const FolCRecRel) };
    match &target.storage {
        RecStorage::Generic {
            recent_vec,
            row_size,
            ..
        } => {
            let len = recent_vec.len();
            let len_i64 = i64::try_from(len).unwrap_or_else(|_| {
                abort_fault("fol runtime fault: recursive relation length overflow")
            });
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            let item = &recent_vec[pos];
            if *row_size > 0 && !out_row.is_null() {
                unsafe {
                    std::ptr::copy(item.as_ptr(), out_row, *row_size);
                }
            }
        }
        RecStorage::I64Pair { recent_vec, .. } => {
            let len = recent_vec.len();
            let len_i64 = i64::try_from(len).unwrap_or_else(|_| {
                abort_fault("fol runtime fault: recursive relation length overflow")
            });
            let Some(pos) = usize::try_from(idx).ok().filter(|&i| i < len) else {
                fol_rt_panic_bounds(idx, len_i64);
            };
            write_i64_pair(out_row, recent_vec[pos]);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_complete(rec: *mut u8) -> *mut u8 {
    if rec.is_null() {
        return std::ptr::null_mut();
    }
    let target = unsafe { Box::from_raw(rec as *mut FolCRecRel) };
    let rel = match target.storage {
        RecStorage::Generic {
            mut stable,
            mut recent,
            mut next,
            row_size,
            row_align,
            cmp_fn,
            ..
        } => {
            if !recent.is_empty() {
                if stable.len() < recent.len() {
                    std::mem::swap(&mut stable, &mut recent);
                }
                stable.append(&mut recent);
            }
            if !next.is_empty() {
                stable.append(&mut next);
            }
            Box::new(FolCRel {
                storage: RelStorage::Generic {
                    inner: stable,
                    snapshot: OnceLock::new(),
                    row_size,
                    row_align,
                    cmp_fn,
                },
            })
        }
        RecStorage::I64Pair {
            mut stable,
            mut recent,
            next,
            ..
        } => {
            if !recent.is_empty() {
                if stable.len() < recent.len() {
                    std::mem::swap(&mut stable, &mut recent);
                }
                stable.extend(recent);
            }
            if !next.is_empty() {
                stable.extend(next);
            }
            Box::new(FolCRel {
                storage: RelStorage::I64Pair {
                    inner: stable,
                    snapshot: OnceLock::new(),
                },
            })
        }
    };
    Box::into_raw(rel) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rec_drop(rec: *mut u8) {
    if rec.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(rec as *mut FolCRecRel));
    }
}

// Indexed relation multimap for joins and antijoins.

enum IndexStorage {
    Generic {
        map: BTreeMap<CmpBytes, Vec<AlignedBytes>>,
        key_size: usize,
        key_align: usize,
        key_cmp_fn: Option<FolCmpFn>,
        row_size: usize,
        row_align: usize,
    },
    I64Key {
        map: HashMap<i64, Vec<AlignedBytes>, FxBuildHasher>,
        row_size: usize,
        row_align: usize,
    },
}

struct FolCIndex {
    storage: IndexStorage,
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_new(
    key_size: u64,
    key_align: u64,
    key_cmp_fn: Option<FolCmpFn>,
    row_size: u64,
    row_align: u64,
) -> *mut u8 {
    let (key_size, key_align) = validate_item_layout(key_size, key_align);
    let (row_size, row_align) = validate_item_layout(row_size, row_align);
    let index = Box::new(FolCIndex {
        storage: IndexStorage::Generic {
            map: BTreeMap::new(),
            key_size,
            key_align,
            key_cmp_fn,
            row_size,
            row_align,
        },
    });
    Box::into_raw(index) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_new_i64_key(row_size: u64, row_align: u64) -> *mut u8 {
    let (row_size, row_align) = validate_item_layout(row_size, row_align);
    let index = Box::new(FolCIndex {
        storage: IndexStorage::I64Key {
            map: HashMap::with_hasher(FxBuildHasher::default()),
            row_size,
            row_align,
        },
    });
    Box::into_raw(index) as *mut u8
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_insert(idx: *mut u8, key: *const u8, row: *const u8) {
    if idx.is_null() {
        return;
    }
    let target = unsafe { &mut *(idx as *mut FolCIndex) };
    match &mut target.storage {
        IndexStorage::Generic {
            map,
            key_size,
            key_align,
            key_cmp_fn,
            row_size,
            row_align,
        } => {
            if *key_size > 0 && key.is_null() {
                abort_fault("fol runtime fault: null key pointer in rel_index_insert");
            }
            if *row_size > 0 && row.is_null() {
                abort_fault("fol runtime fault: null row pointer in rel_index_insert");
            }
            let key_item = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    key,
                    *key_size,
                    *key_align,
                    "fol runtime fault: null key pointer in rel_index_insert",
                ),
                cmp_fn: *key_cmp_fn,
            };
            let row_item = AlignedBytes::from_raw(
                row,
                *row_size,
                *row_align,
                "fol runtime fault: null row pointer in rel_index_insert",
            );
            map.entry(key_item).or_default().push(row_item);
        }
        IndexStorage::I64Key {
            map,
            row_size,
            row_align,
        } => {
            if key.is_null() {
                abort_fault("fol runtime fault: null key pointer in rel_index_insert");
            }
            if *row_size > 0 && row.is_null() {
                abort_fault("fol runtime fault: null row pointer in rel_index_insert");
            }
            let key_val = read_i64_key(
                key,
                "fol runtime fault: null key pointer in rel_index_insert",
            );
            let row_item = AlignedBytes::from_raw(
                row,
                *row_size,
                *row_align,
                "fol runtime fault: null row pointer in rel_index_insert",
            );
            map.entry(key_val).or_default().push(row_item);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_contains(idx: *mut u8, key: *const u8) -> u8 {
    if idx.is_null() {
        return 0;
    }
    let target = unsafe { &*(idx as *const FolCIndex) };
    match &target.storage {
        IndexStorage::Generic {
            map,
            key_size,
            key_align,
            key_cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    key,
                    *key_size,
                    *key_align,
                    "fol runtime fault: null key pointer in rel_index_contains",
                ),
                cmp_fn: *key_cmp_fn,
            };
            u8::from(map.contains_key(&probe))
        }
        IndexStorage::I64Key { map, .. } => {
            let key_val = read_i64_key(
                key,
                "fol runtime fault: null key pointer in rel_index_contains",
            );
            u8::from(map.contains_key(&key_val))
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_lookup(
    idx: *mut u8,
    key: *const u8,
    out_len: *mut i64,
) -> *const u8 {
    if idx.is_null() {
        if !out_len.is_null() {
            unsafe {
                *out_len = 0;
            }
        }
        return std::ptr::null();
    }
    let target = unsafe { &*(idx as *const FolCIndex) };
    let bucket = match &target.storage {
        IndexStorage::Generic {
            map,
            key_size,
            key_align,
            key_cmp_fn,
            ..
        } => {
            let probe = CmpBytes {
                bytes: AlignedBytes::from_raw(
                    key,
                    *key_size,
                    *key_align,
                    "fol runtime fault: null key pointer in rel_index_lookup",
                ),
                cmp_fn: *key_cmp_fn,
            };
            map.get(&probe)
        }
        IndexStorage::I64Key { map, .. } => {
            let key_val = read_i64_key(
                key,
                "fol runtime fault: null key pointer in rel_index_lookup",
            );
            map.get(&key_val)
        }
    };
    match bucket {
        Some(bucket) => {
            let len_i64 = i64::try_from(bucket.len())
                .unwrap_or_else(|_| abort_fault("fol runtime fault: index bucket length overflow"));
            if !out_len.is_null() {
                unsafe {
                    *out_len = len_i64;
                }
            }
            (bucket as *const Vec<AlignedBytes>) as *const u8
        }
        None => {
            if !out_len.is_null() {
                unsafe {
                    *out_len = 0;
                }
            }
            std::ptr::null()
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_bucket_get_at(
    bucket: *const u8,
    pos: i64,
    row_size: u64,
    out_row: *mut u8,
) {
    if bucket.is_null() {
        fol_rt_panic_bounds(pos, 0);
    }
    let items = unsafe { &*(bucket as *const Vec<AlignedBytes>) };
    let len = items.len();
    let len_i64 = i64::try_from(len)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: index bucket length overflow"));
    let Some(index) = usize::try_from(pos).ok().filter(|&i| i < len) else {
        fol_rt_panic_bounds(pos, len_i64);
    };
    let item = &items[index];
    let row_size_usize = usize::try_from(row_size)
        .unwrap_or_else(|_| abort_fault("fol runtime fault: bucket row size mismatch"));
    if item.byte_len() != row_size_usize {
        abort_fault("fol runtime fault: bucket row size mismatch");
    }
    if row_size_usize > 0 && !out_row.is_null() {
        unsafe {
            std::ptr::copy(item.as_ptr(), out_row, row_size_usize);
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_clear(idx: *mut u8) {
    if idx.is_null() {
        return;
    }
    let target = unsafe { &mut *(idx as *mut FolCIndex) };
    match &mut target.storage {
        IndexStorage::Generic { map, .. } => map.clear(),
        IndexStorage::I64Key { map, .. } => map.clear(),
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_rel_index_drop(idx: *mut u8) {
    if idx.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(idx as *mut FolCIndex));
    }
}

// Per-slot atomic once cache for stratified logic components and fact tables.

const LOGIC_ONCE_UNINIT: u64 = 0;
const LOGIC_ONCE_RUNNING: u64 = 1;
const LOGIC_ONCE_DONE: u64 = 2;

#[repr(C)]
struct FolLogicOnceSlot {
    state: AtomicU64,
    value: AtomicU64,
}

struct LogicOnceResetGuard<'a> {
    state: &'a AtomicU64,
    completed: bool,
}

impl Drop for LogicOnceResetGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.state.store(LOGIC_ONCE_UNINIT, AtomicOrdering::Release);
        }
    }
}

struct LogicOnceInitCtx {
    init_fn: extern "C" fn() -> *mut u8,
    result: *mut u8,
}

extern "C" fn run_logic_once_init(ctx: *mut u8) {
    let ctx = unsafe { &mut *(ctx as *mut LogicOnceInitCtx) };
    ctx.result = (ctx.init_fn)();
}

#[no_mangle]
pub extern "C" fn fol_rt_logic_once_get_or_init(
    slot: *mut u8,
    init_fn: extern "C" fn() -> *mut u8,
) -> *mut u8 {
    if slot.is_null() || (slot as usize) % std::mem::align_of::<FolLogicOnceSlot>() != 0 {
        abort_fault("fol runtime fault: invalid logic cache slot");
    }
    let cell = unsafe { &*(slot as *const FolLogicOnceSlot) };
    loop {
        match cell.state.load(AtomicOrdering::Acquire) {
            LOGIC_ONCE_DONE => {
                return cell.value.load(AtomicOrdering::Relaxed) as usize as *mut u8;
            }
            LOGIC_ONCE_UNINIT => {
                if cell
                    .state
                    .compare_exchange(
                        LOGIC_ONCE_UNINIT,
                        LOGIC_ONCE_RUNNING,
                        AtomicOrdering::Acquire,
                        AtomicOrdering::Relaxed,
                    )
                    .is_ok()
                {
                    let mut guard = LogicOnceResetGuard {
                        state: &cell.state,
                        completed: false,
                    };
                    let value = if has_active_attempt() {
                        let mut ctx = LogicOnceInitCtx {
                            init_fn,
                            result: std::ptr::null_mut(),
                        };
                        let ok = fol_rt_logic_attempt(
                            run_logic_once_init,
                            (&mut ctx as *mut LogicOnceInitCtx).cast::<u8>(),
                        );
                        if ok == 0 {
                            drop(guard);
                            try_abort_active_attempt();
                            abort_fault("fol runtime fault: logic cache init failed");
                        }
                        ctx.result
                    } else {
                        init_fn()
                    };
                    cell.value
                        .store(value as usize as u64, AtomicOrdering::Relaxed);
                    cell.state.store(LOGIC_ONCE_DONE, AtomicOrdering::Release);
                    guard.completed = true;
                    return value;
                }
            }
            LOGIC_ONCE_RUNNING => {
                std::thread::yield_now();
            }
            _ => {
                abort_fault("fol runtime fault: corrupted logic cache slot");
            }
        }
    }
}

static NEXT_ABI_HANDLE_TOKEN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1);

struct AbiHandleSlot {
    hidden_address: usize,
    size: usize,
    align: usize,
    drop_fn: Option<extern "C" fn(*mut u8)>,
    loans: usize,
    writes: bool,
    poisoned: bool,
}

fn abi_handle_registry() -> &'static Mutex<BTreeMap<(u64, usize), AbiHandleSlot>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<(u64, usize), AbiHandleSlot>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_adopt(
    domain_id: u64,
    src_ptr: *const u8,
    size: u64,
    align: u64,
    drop_fn: Option<extern "C" fn(*mut u8)>,
) -> *mut u8 {
    let Ok(byte_size) = usize::try_from(size) else {
        return std::ptr::null_mut();
    };
    if byte_size > 0 && src_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let alloc_align = if align == 0 {
        1usize
    } else {
        let Ok(a) = usize::try_from(align) else {
            return std::ptr::null_mut();
        };
        if !a.is_power_of_two() {
            return std::ptr::null_mut();
        }
        a
    };
    let alloc_size = byte_size.max(1);
    let Ok(layout) = Layout::from_size_align(alloc_size, alloc_align) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and power-of-two alignment.
    let raw_ptr = unsafe { std::alloc::alloc(layout) };
    if raw_ptr.is_null() {
        return std::ptr::null_mut();
    }
    if byte_size > 0 {
        // SAFETY: src_ptr is non-null and points to `byte_size` valid bytes.
        unsafe { std::ptr::copy_nonoverlapping(src_ptr, raw_ptr, byte_size) };
    }
    let token = match NEXT_ABI_HANDLE_TOKEN.fetch_update(
        AtomicOrdering::Relaxed,
        AtomicOrdering::Relaxed,
        |next| next.checked_add(1),
    ) {
        Ok(tok) => tok,
        Err(_) => {
            // SAFETY: raw_ptr was allocated with this exact layout above.
            unsafe { std::alloc::dealloc(raw_ptr, layout) };
            return std::ptr::null_mut();
        }
    };
    let hidden_address = !(raw_ptr.expose_provenance());
    let mut slots = abi_handle_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    slots.insert(
        (domain_id, token),
        AbiHandleSlot {
            hidden_address,
            size: byte_size,
            align: alloc_align,
            drop_fn,
            loans: 0,
            writes: false,
            poisoned: false,
        },
    );
    core::ptr::without_provenance_mut(token)
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_lend(domain_id: u64, token: *mut u8) -> *const u8 {
    if token.is_null() {
        return std::ptr::null();
    }
    let mut slots = abi_handle_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(slot) = slots.get_mut(&(domain_id, token.addr())) else {
        return std::ptr::null();
    };
    if slot.writes || slot.poisoned {
        return std::ptr::null();
    }
    let Some(next_loans) = slot.loans.checked_add(1) else {
        return std::ptr::null();
    };
    slot.loans = next_loans;
    core::ptr::with_exposed_provenance(!slot.hidden_address)
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_unlend(domain_id: u64, token: *mut u8) {
    if token.is_null() {
        return;
    }
    let mut slots = abi_handle_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(slot) = slots.get_mut(&(domain_id, token.addr())) {
        slot.loans = slot.loans.saturating_sub(1);
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_lend_mut(domain_id: u64, token: *mut u8) -> *mut u8 {
    if token.is_null() {
        return std::ptr::null_mut();
    }
    let mut slots = abi_handle_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(slot) = slots.get_mut(&(domain_id, token.addr())) else {
        return std::ptr::null_mut();
    };
    if slot.loans != 0 || slot.writes || slot.poisoned {
        return std::ptr::null_mut();
    }
    slot.writes = true;
    core::ptr::with_exposed_provenance_mut(!slot.hidden_address)
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_unlend_mut(domain_id: u64, token: *mut u8, poisoned: u8) {
    if token.is_null() {
        return;
    }
    let mut slots = abi_handle_registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(slot) = slots.get_mut(&(domain_id, token.addr())) {
        slot.writes = false;
        if poisoned != 0 {
            slot.poisoned = true;
        }
    }
}

#[no_mangle]
pub extern "C" fn fol_rt_abi_handle_take(
    domain_id: u64,
    token: *mut u8,
    dst_ptr: *mut u8,
    out_poisoned: *mut u8,
) -> i32 {
    if token.is_null() {
        return 0;
    }
    let slot = {
        let mut slots = abi_handle_registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (domain_id, token.addr());
        let Some(existing) = slots.get(&key) else {
            return 0;
        };
        if existing.loans != 0 || existing.writes {
            return 0;
        }
        slots.remove(&key).expect("verified key")
    };
    if !out_poisoned.is_null() {
        // SAFETY: caller provided a valid writable byte pointer.
        unsafe { *out_poisoned = u8::from(slot.poisoned) };
    }
    let raw_ptr = core::ptr::with_exposed_provenance_mut::<u8>(!slot.hidden_address);
    if slot.poisoned || dst_ptr.is_null() {
        if let Some(drop_fn) = slot.drop_fn {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = fol_rt_logic_attempt(drop_fn, raw_ptr);
            }));
        }
    } else if slot.size > 0 {
        // SAFETY: dst_ptr points to at least `slot.size` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(raw_ptr, dst_ptr, slot.size) };
    }
    let alloc_size = slot.size.max(1);
    if let Ok(layout) = Layout::from_size_align(alloc_size, slot.align) {
        // SAFETY: raw_ptr was allocated with this exact layout in fol_rt_abi_handle_adopt.
        unsafe { std::alloc::dealloc(raw_ptr, layout) };
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn read_c_str(s: FolCStr) -> String {
        unsafe { cow_str_from_c_str(s.ptr, s.len).into_owned() }
    }

    #[test]
    fn alloc_realloc_free_handle_zero_and_aligned_blocks() {
        let zero = fol_rt_alloc(0, 16);
        assert!(!zero.is_null());
        assert_eq!((zero as usize) % 16, 0);
        fol_rt_free(zero, 0, 16);

        let ptr = fol_rt_alloc(16, 32);
        assert!(!ptr.is_null());
        assert_eq!((ptr as usize) % 32, 0);
        unsafe {
            assert_eq!(std::slice::from_raw_parts(ptr, 16), &[0u8; 16]);
            *ptr = 0xAB;
            *ptr.add(15) = 0xCD;
        }

        let grown = fol_rt_realloc(ptr, 16, 64, 32);
        assert!(!grown.is_null());
        assert_eq!((grown as usize) % 32, 0);
        unsafe {
            assert_eq!(*grown, 0xAB);
            assert_eq!(*grown.add(15), 0xCD);
            assert_eq!(std::slice::from_raw_parts(grown.add(16), 48), &[0u8; 48]);
        }

        let zeroed = fol_rt_realloc(grown, 64, 0, 32);
        assert!(!zeroed.is_null());
        assert_eq!((zeroed as usize) % 32, 0);
    }

    #[test]
    fn string_and_char_c_abi_match_fol_runtime() {
        let a = "héllo";
        let b = " 日本";
        let mut concat = empty_c_str();
        fol_rt_str_concat(
            a.as_ptr(),
            a.len() as u64,
            b.as_ptr(),
            b.len() as u64,
            &mut concat,
        );
        assert_eq!(read_c_str(concat), "héllo 日本");
        assert_eq!(fol_rt_str_char_len(concat.ptr, concat.len), 8);
        assert_eq!(fol_rt_str_width(concat.ptr, concat.len), 10);
        assert_eq!(fol_rt_chr_width('日' as u32), 2);
        assert_eq!(fol_rt_chr_width('\u{0301}' as u32), 0);

        assert_eq!(
            fol_rt_str_cmp(a.as_ptr(), a.len() as u64, a.as_ptr(), a.len() as u64),
            0
        );
        assert_eq!(fol_rt_str_cmp(b"abc".as_ptr(), 3, b"abd".as_ptr(), 3), -1);
        assert_eq!(fol_rt_str_cmp(b"abd".as_ptr(), 3, b"abc".as_ptr(), 3), 1);
        assert_eq!(
            fol_rt_str_eq(a.as_ptr(), a.len() as u64, a.as_ptr(), a.len() as u64),
            1
        );
        assert_eq!(
            fol_rt_str_eq(a.as_ptr(), a.len() as u64, b.as_ptr(), b.len() as u64),
            0
        );

        let mut sub = empty_c_str();
        fol_rt_str_sub(a.as_ptr(), a.len() as u64, 2, 0, &mut sub);
        assert_eq!(read_c_str(sub), "");
        fol_rt_str_sub("unié".as_ptr(), "unié".len() as u64, 3, 1, &mut sub);
        assert_eq!(read_c_str(sub), "é");

        assert_eq!(fol_rt_str_char(a.as_ptr(), a.len() as u64, 1), 'é' as u32);
        assert_eq!(fol_rt_str_byte(a.as_ptr(), a.len() as u64, 0), b'h' as i64);
        assert_eq!(fol_rt_str_byte(a.as_ptr(), a.len() as u64, -1), -1);
        assert_eq!(fol_rt_str_byte(a.as_ptr(), a.len() as u64, 99), -1);

        let mut bs = empty_c_str();
        fol_rt_byte_to_str(65, &mut bs);
        assert_eq!(read_c_str(bs), "A");
        fol_rt_byte_to_str(200, &mut bs);
        assert_eq!(read_c_str(bs), "");

        let mut cs = empty_c_str();
        fol_rt_chr_to_str('λ' as u32, &mut cs);
        assert_eq!(read_c_str(cs), "λ");

        let hay = "xαxα";
        let needle = "α";
        assert_eq!(
            fol_rt_str_find(
                hay.as_ptr(),
                hay.len() as u64,
                needle.as_ptr(),
                needle.len() as u64
            ),
            1
        );
        assert_eq!(
            fol_rt_str_find_from(
                hay.as_ptr(),
                hay.len() as u64,
                needle.as_ptr(),
                needle.len() as u64,
                3
            ),
            4
        );
        assert_eq!(
            fol_rt_str_find_from(
                hay.as_ptr(),
                hay.len() as u64,
                needle.as_ptr(),
                needle.len() as u64,
                2
            ),
            -1
        );

        let mut replaced = empty_c_str();
        fol_rt_str_replace(
            hay.as_ptr(),
            hay.len() as u64,
            needle.as_ptr(),
            needle.len() as u64,
            "Z".as_ptr(),
            1,
            &mut replaced,
        );
        assert_eq!(read_c_str(replaced), "xZxZ");

        let mut trimmed = empty_c_str();
        let spaced = "  hi \n";
        fol_rt_str_trim(spaced.as_ptr(), spaced.len() as u64, &mut trimmed);
        assert_eq!(read_c_str(trimmed), "hi");

        let mut upper = empty_c_str();
        let mut lower = empty_c_str();
        fol_rt_str_upper(a.as_ptr(), a.len() as u64, &mut upper);
        assert_eq!(read_c_str(upper), "HÉLLO");
        fol_rt_str_lower(upper.ptr, upper.len, &mut lower);
        assert_eq!(read_c_str(lower), "héllo");

        assert_eq!(fol_rt_str_valid_utf8(a.as_ptr(), a.len() as u64), 1);
        let invalid = [0xFFu8, 0xFEu8];
        assert_eq!(fol_rt_str_valid_utf8(invalid.as_ptr(), 2), 0);

        let decomposed = "e\u{0301}";
        let mut normalized = empty_c_str();
        fol_rt_str_normalize(
            decomposed.as_ptr(),
            decomposed.len() as u64,
            0,
            &mut normalized,
        );
        assert_eq!(read_c_str(normalized), "é");
        assert_eq!(
            fol_rt_str_is_normalized(normalized.ptr, normalized.len, 0),
            1
        );
        assert_eq!(
            fol_rt_str_is_normalized(decomposed.as_ptr(), decomposed.len() as u64, 0),
            0
        );

        assert_eq!(fol_rt_chr_upper('a' as u32), 'A' as u32);
        assert_eq!(fol_rt_chr_lower('É' as u32), 'é' as u32);
        assert_eq!(fol_rt_chr_is_alpha('λ' as u32), 1);
        assert_eq!(fol_rt_chr_is_digit('7' as u32), 1);
        assert_eq!(fol_rt_chr_is_space(' ' as u32), 1);
        assert_eq!(fol_rt_chr_is_digit('a' as u32), 0);

        let payload = b"fol";
        assert_eq!(
            fol_rt_hash_bytes(payload.as_ptr(), payload.len() as u64),
            crate::std::hash_bytes(payload)
        );
    }

    #[test]
    fn number_formatting_and_parsing_match_fol_runtime() {
        let mut s = empty_c_str();
        fol_rt_int_to_str(-123456, &mut s);
        assert_eq!(read_c_str(s), "-123456");

        fol_rt_float_to_str(0.1, &mut s);
        assert_eq!(read_c_str(s), "0.1");
        fol_rt_float_to_str_fixed(std::f64::consts::PI, 2, &mut s);
        assert_eq!(read_c_str(s), "3.14");
        fol_rt_float_to_str(f64::INFINITY, &mut s);
        assert_eq!(read_c_str(s), "inf");
        fol_rt_float_to_str(f64::NAN, &mut s);
        assert_eq!(read_c_str(s), "nan");

        let mut ok = 0u8;
        assert_eq!(fol_rt_parse_int("  -42 \n".as_ptr(), 7, &mut ok), -42);
        assert_eq!(ok, 1);
        assert_eq!(fol_rt_parse_int("nope".as_ptr(), 4, &mut ok), 0);
        assert_eq!(ok, 0);

        assert_eq!(fol_rt_parse_flt(" 3.5 ".as_ptr(), 5, &mut ok), 3.5);
        assert_eq!(ok, 1);
        assert_eq!(fol_rt_parse_flt("bad".as_ptr(), 3, &mut ok), 0.0);
        assert_eq!(ok, 0);
    }

    #[test]
    fn dynamic_vector_operations_and_sorting_work() {
        let es = std::mem::size_of::<i64>() as u64;
        let ea = std::mem::align_of::<i64>() as u64;
        let mut v = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 2, &mut v);
        assert_eq!(v.len, 0);
        assert_eq!(v.cap, 2);

        for item in [30i64, 10, 50, 20, 40] {
            fol_rt_vec_push(&mut v, &item as *const i64 as *const u8, es, ea);
        }
        assert_eq!(v.len, 5);

        let inserted = 25i64;
        fol_rt_vec_insert(&mut v, 2, &inserted as *const i64 as *const u8, es, ea);
        assert_eq!(v.len, 6);
        let mut removed = 0i64;
        fol_rt_vec_remove(&mut v, 2, &mut removed as *mut i64 as *mut u8, es);
        assert_eq!(removed, 25);
        assert_eq!(v.len, 5);

        fol_rt_vec_swap(&mut v, 0, 4, es);
        let view = unsafe { std::slice::from_raw_parts(v.ptr as *const i64, v.len as usize) };
        assert_eq!(view, &[40, 10, 50, 20, 30]);

        let mut sliced = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_slice(&v, -3, 100, es, ea, &mut sliced);
        let slice_view =
            unsafe { std::slice::from_raw_parts(sliced.ptr as *const i64, sliced.len as usize) };
        assert_eq!(slice_view, &[50, 20, 30]);

        fol_rt_vec_sort_i64(&mut v);
        let sorted = unsafe { std::slice::from_raw_parts(v.ptr as *const i64, v.len as usize) };
        assert_eq!(sorted, &[10, 20, 30, 40, 50]);

        let mut popped = 0i64;
        assert_eq!(
            fol_rt_vec_pop(&mut v, &mut popped as *mut i64 as *mut u8, es),
            1
        );
        assert_eq!(popped, 50);
        assert_eq!(v.len, 4);

        fol_rt_vec_truncate(&mut v, 2);
        assert_eq!(v.len, 2);
        fol_rt_vec_truncate(&mut v, 10);
        assert_eq!(v.len, 2);

        fol_rt_vec_clear(&mut v);
        assert_eq!(v.len, 0);
        assert_eq!(
            fol_rt_vec_pop(&mut v, &mut popped as *mut i64 as *mut u8, es),
            0
        );

        let mut vu = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 0, &mut vu);
        for item in [u64::MAX, 1, 0, 42] {
            fol_rt_vec_push(&mut vu, &item as *const u64 as *const u8, es, ea);
        }
        fol_rt_vec_sort_u64(&mut vu);
        let uview = unsafe { std::slice::from_raw_parts(vu.ptr as *const u64, vu.len as usize) };
        assert_eq!(uview, &[0, 1, 42, u64::MAX]);

        let mut vf = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 0, &mut vf);
        for item in [3.5f64, -1.0, 0.0, 2.25] {
            fol_rt_vec_push(&mut vf, &item as *const f64 as *const u8, es, ea);
        }
        fol_rt_vec_sort_f64(&mut vf);
        let fview = unsafe { std::slice::from_raw_parts(vf.ptr as *const f64, vf.len as usize) };
        assert_eq!(fview, &[-1.0, 0.0, 2.25, 3.5]);
    }

    #[test]
    fn vec_slice_in_place_handles_aliasing_without_data_loss() {
        let es = std::mem::size_of::<i64>() as u64;
        let ea = std::mem::align_of::<i64>() as u64;
        let mut v = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 0, &mut v);
        for item in [10i64, 20, 30, 40, 50] {
            fol_rt_vec_push(&mut v, &item as *const i64 as *const u8, es, ea);
        }
        let ptr_alias = &mut v as *mut FolCVec;
        fol_rt_vec_slice(ptr_alias as *const FolCVec, 1, 3, es, ea, ptr_alias);
        let view = unsafe { std::slice::from_raw_parts(v.ptr as *const i64, v.len as usize) };
        assert_eq!(view, &[20, 30]);
        fol_rt_free(v.ptr, v.cap * es, ea);
    }

    #[test]
    fn vec_sort_f64_uses_strict_total_order_with_nans_last() {
        let es = std::mem::size_of::<f64>() as u64;
        let ea = std::mem::align_of::<f64>() as u64;
        let mut vf = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 0, &mut vf);
        for item in [
            3.0f64,
            f64::NAN,
            1.0,
            f64::NAN,
            2.0,
            f64::NEG_INFINITY,
            f64::INFINITY,
        ] {
            fol_rt_vec_push(&mut vf, &item as *const f64 as *const u8, es, ea);
        }
        fol_rt_vec_sort_f64(&mut vf);
        let fview = unsafe { std::slice::from_raw_parts(vf.ptr as *const f64, vf.len as usize) };
        assert_eq!(
            fview[..5],
            [f64::NEG_INFINITY, 1.0, 2.0, 3.0, f64::INFINITY]
        );
        assert!(fview[5].is_nan());
        assert!(fview[6].is_nan());
        fol_rt_free(vf.ptr, vf.cap * es, ea);
    }

    #[test]
    fn vec_reserve_ignores_non_positive_additional_and_grows_on_positive() {
        let es = std::mem::size_of::<i64>() as u64;
        let ea = std::mem::align_of::<i64>() as u64;
        let mut v = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_vec_new(es, ea, 2, &mut v);
        let orig_ptr = v.ptr;
        fol_rt_vec_reserve(&mut v, -1, es, ea);
        fol_rt_vec_reserve(&mut v, i64::MIN, es, ea);
        fol_rt_vec_reserve(&mut v, 0, es, ea);
        assert_eq!(v.cap, 2);
        assert_eq!(v.len, 0);
        assert_eq!(v.ptr, orig_ptr);

        fol_rt_vec_reserve(&mut v, 10, es, ea);
        assert!(v.cap >= 10);
        fol_rt_free(v.ptr, v.cap * es, ea);
    }

    #[test]
    fn invalid_utf8_preserves_lossy_content_instead_of_collapsing_to_empty() {
        let raw = b" a\xFFb ";
        let mut out = empty_c_str();
        fol_rt_str_trim(raw.as_ptr(), raw.len() as u64, &mut out);
        assert_eq!(read_c_str(out), "a\u{FFFD}b");
        fol_rt_str_upper(out.ptr, out.len, &mut out);
        assert_eq!(read_c_str(out), "A\u{FFFD}B");
    }

    #[test]
    fn rc_strong_and_weak_lifecycle_tracks_counts_alignment_and_dealloc() {
        let payload = fol_rt_rc_new(16, 64);
        assert!(!payload.is_null());
        assert_eq!((payload as usize) % 64, 0);
        unsafe {
            *(payload as *mut i64) = 99;
        }

        let weak = fol_rt_rc_weak_downgrade(payload);
        assert_eq!(weak, payload);
        let upgraded = fol_rt_rc_weak_upgrade(weak);
        assert_eq!(upgraded, payload);

        fol_rt_rc_inc(payload);
        assert_eq!(fol_rt_rc_dec(payload), 0);
        assert_eq!(fol_rt_rc_dec(payload), 0);
        assert_eq!(fol_rt_rc_dec(payload), 1);
        assert_eq!(unsafe { *(payload as *const i64) }, 99);
        assert!(fol_rt_rc_weak_upgrade(weak).is_null());
        fol_rt_rc_weak_dec(payload);
        fol_rt_rc_weak_dec(weak);

        let direct = fol_rt_rc_new(24, 8);
        assert!(!direct.is_null());
        assert_eq!((direct as usize) % 32, 0);
        fol_rt_rc_inc(direct);
        assert_eq!(fol_rt_rc_dec(direct), 0);
        assert_eq!(fol_rt_rc_dec(direct), 1);
        fol_rt_rc_weak_dec(direct);
    }

    #[test]
    fn math_time_process_and_env_c_abi_work() {
        assert_eq!(fol_rt_pow_i64(2, 10), 1024);
        assert_eq!(fol_rt_pow_i64(0, 0), 1);
        assert_eq!(fol_rt_pow_i64(-1, (1i64 << 33) + 1), -1);
        assert_eq!(fol_rt_pow_f64(2.0, 3.0), 8.0);
        assert_eq!(fol_rt_sqrt_f64(9.0), 3.0);
        assert_eq!(fol_rt_floor_f64(-0.5), -1.0);
        assert_eq!(fol_rt_ceil_f64(0.5), 1.0);
        assert_eq!(fol_rt_trunc_f64(-2.9), -2.0);
        assert_eq!(fol_rt_round_f64(2.6), 3.0);
        assert_eq!(fol_rt_rem_f64(-7.5, 2.0), -1.5);
        assert_eq!(fol_rt_mul_add_f64(2.0, 3.0, 4.0), 10.0);
        assert_eq!(
            fol_rt_copysign_f64(1.0, -0.0).to_bits(),
            (-1.0f64).to_bits()
        );
        assert!(fol_rt_next_after_f64(1.0, 2.0) > 1.0);
        assert!((fol_rt_hypot_f64(3.0, 4.0) - 5.0).abs() < 1e-12);
        assert!((fol_rt_ln_f64(fol_rt_exp_f64(2.0)) - 2.0).abs() < 1e-12);
        assert!((fol_rt_log2_f64(8.0) - 3.0).abs() < 1e-12);
        assert!((fol_rt_log10_f64(1000.0) - 3.0).abs() < 1e-12);
        assert!((fol_rt_sin_f64(0.0)).abs() < 1e-12);
        assert!((fol_rt_cos_f64(0.0) - 1.0).abs() < 1e-12);
        assert!((fol_rt_tan_f64(0.0)).abs() < 1e-12);
        assert!((fol_rt_asin_f64(0.0)).abs() < 1e-12);
        assert!((fol_rt_acos_f64(1.0)).abs() < 1e-12);
        assert!((fol_rt_atan_f64(0.0)).abs() < 1e-12);
        assert!((fol_rt_atan2_f64(0.0, 1.0)).abs() < 1e-12);

        assert!(fol_rt_now_ms() > 0);
        assert!(fol_rt_now_ns() > 0);
        let t0 = fol_rt_mono_ns();
        assert_eq!(fol_rt_sleep_ms(1), 1);
        assert!(fol_rt_mono_ns() >= t0);
        assert_eq!(fol_rt_process_id(), std::process::id() as i64);

        let key = "FOL_RT_C_ABI_TEST_ENV";
        std::env::set_var(key, "present");
        let mut out = empty_c_str();
        assert_eq!(fol_rt_env_var(key.as_ptr(), key.len() as u64, &mut out), 1);
        assert_eq!(read_c_str(out), "present");
        std::env::remove_var(key);
        assert_eq!(fol_rt_env_var(key.as_ptr(), key.len() as u64, &mut out), 0);
        assert_eq!(read_c_str(out), "");

        let raw_args = [
            CString::new("prog").unwrap(),
            CString::new("alpha").unwrap(),
            CString::new("beta").unwrap(),
        ];
        let ptrs: Vec<*const c_char> = raw_args.iter().map(|s| s.as_ptr()).collect();
        fol_rt_init_args(ptrs.len() as i32, ptrs.as_ptr());
        assert_eq!(fol_rt_arg_count(), 2);
        fol_rt_arg_program(&mut out);
        assert_eq!(read_c_str(out), "prog");
        assert_eq!(fol_rt_arg_at(0, &mut out), 1);
        assert_eq!(read_c_str(out), "alpha");
        assert_eq!(fol_rt_arg_at(1, &mut out), 1);
        assert_eq!(read_c_str(out), "beta");
        assert_eq!(fol_rt_arg_at(2, &mut out), 0);
        assert_eq!(read_c_str(out), "");
        assert_eq!(fol_rt_arg_at(-1, &mut out), 0);
        assert_eq!(read_c_str(out), "");
        assert_eq!(fol_rt_arg_at(i64::MAX, &mut out), 0);
        assert_eq!(read_c_str(out), "");
        assert_eq!(format!("{}", FolEchoDisplay(&1.5f32)), "1.5");
        let _: extern "C" fn(f32) = fol_rt_write_f32;
        let _: extern "C" fn(f32) = fol_rt_eprintln_f32;
    }

    extern "C" fn cmp_i64(a: *const u8, b: *const u8) -> i32 {
        assert_eq!((a as usize) % std::mem::align_of::<i64>(), 0);
        assert_eq!((b as usize) % std::mem::align_of::<i64>(), 0);
        let left = unsafe { *(a as *const i64) };
        let right = unsafe { *(b as *const i64) };
        match left.cmp(&right) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    #[test]
    fn c_set_supports_custom_comparator_bytewise_order_clone_and_zst() {
        let es = std::mem::size_of::<i64>() as u64;
        let ea = std::mem::align_of::<i64>() as u64;
        let set = fol_rt_set_new(es, ea, Some(cmp_i64));
        assert_eq!(fol_rt_set_len(set), 0);

        for item in [10i64, -5, 3, -5, 0, 10] {
            fol_rt_set_insert(set, &item as *const i64 as *const u8);
        }
        assert_eq!(fol_rt_set_len(set), 4);

        let probe_present = -5i64;
        let probe_missing = 99i64;
        assert_eq!(
            fol_rt_set_contains(set, &probe_present as *const i64 as *const u8),
            1
        );
        assert_eq!(
            fol_rt_set_contains(set, &probe_missing as *const i64 as *const u8),
            0
        );

        let mut got = Vec::new();
        for idx in 0..4 {
            let mut val = 0i64;
            fol_rt_set_get_at(set, idx, &mut val as *mut i64 as *mut u8);
            got.push(val);
        }
        assert_eq!(got, vec![-5, 0, 3, 10]);

        let cloned = fol_rt_set_clone(set);
        let extra = 42i64;
        fol_rt_set_insert(cloned, &extra as *const i64 as *const u8);
        assert_eq!(fol_rt_set_len(set), 4);
        assert_eq!(fol_rt_set_len(cloned), 5);
        assert_eq!(
            fol_rt_set_contains(set, &extra as *const i64 as *const u8),
            0
        );
        assert_eq!(
            fol_rt_set_contains(cloned, &extra as *const i64 as *const u8),
            1
        );
        fol_rt_set_free(cloned);
        fol_rt_set_free(set);

        let byte_set = fol_rt_set_new(3, 1, None);
        for item in [b"cat", b"ant", b"bat", b"ant"] {
            fol_rt_set_insert(byte_set, item.as_ptr());
        }
        assert_eq!(fol_rt_set_len(byte_set), 3);
        let mut buf = [0u8; 3];
        fol_rt_set_get_at(byte_set, 0, buf.as_mut_ptr());
        assert_eq!(&buf, b"ant");
        fol_rt_set_get_at(byte_set, 2, buf.as_mut_ptr());
        assert_eq!(&buf, b"cat");
        fol_rt_set_free(byte_set);

        let zst_set = fol_rt_set_new(0, 1, None);
        fol_rt_set_insert(zst_set, std::ptr::null());
        fol_rt_set_insert(zst_set, std::ptr::null());
        assert_eq!(fol_rt_set_len(zst_set), 1);
        assert_eq!(fol_rt_set_contains(zst_set, std::ptr::null()), 1);
        fol_rt_set_get_at(zst_set, 0, std::ptr::null_mut());
        fol_rt_set_free(zst_set);

        assert_eq!(fol_rt_set_len(std::ptr::null_mut()), 0);
        assert_eq!(
            fol_rt_set_contains(std::ptr::null_mut(), std::ptr::null()),
            0
        );
        assert!(fol_rt_set_clone(std::ptr::null_mut()).is_null());
        fol_rt_set_free(std::ptr::null_mut());
    }

    #[test]
    fn c_map_supports_insert_get_lookup_remove_keys_values_clone_and_clear() {
        let ks = std::mem::size_of::<i64>() as u64;
        let ka = std::mem::align_of::<i64>() as u64;
        let vs = std::mem::size_of::<i64>() as u64;
        let va = std::mem::align_of::<i64>() as u64;

        let map = fol_rt_map_new(ks, ka, vs, va, Some(cmp_i64));
        assert_eq!(fol_rt_map_len(map), 0);

        for (k, v) in [(20i64, 200i64), (-10, -100), (5, 50), (20, 202)] {
            fol_rt_map_insert(
                map,
                &k as *const i64 as *const u8,
                &v as *const i64 as *const u8,
            );
        }
        assert_eq!(fol_rt_map_len(map), 3);

        let k20 = 20i64;
        let k_missing = 999i64;
        assert_eq!(fol_rt_map_contains(map, &k20 as *const i64 as *const u8), 1);
        assert_eq!(
            fol_rt_map_contains(map, &k_missing as *const i64 as *const u8),
            0
        );

        let mut opt_buf = [0xFFu8; 16];
        fol_rt_map_get(
            map,
            &k20 as *const i64 as *const u8,
            opt_buf.as_mut_ptr(),
            8,
        );
        assert_eq!(opt_buf[0], 1);
        assert_eq!(&opt_buf[1..8], &[0u8; 7]);
        let found_val = i64::from_ne_bytes(opt_buf[8..16].try_into().unwrap());
        assert_eq!(found_val, 202);

        opt_buf.fill(0xAA);
        fol_rt_map_get(
            map,
            &k_missing as *const i64 as *const u8,
            opt_buf.as_mut_ptr(),
            8,
        );
        assert_eq!(opt_buf, [0u8; 16]);

        let mut looked_up = 0i64;
        fol_rt_map_lookup(
            map,
            &k20 as *const i64 as *const u8,
            &mut looked_up as *mut i64 as *mut u8,
        );
        assert_eq!(looked_up, 202);

        let mut keys_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        let mut vals_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_map_keys(map, &mut keys_vec);
        fol_rt_map_values(map, &mut vals_vec);
        let keys_slice = unsafe {
            std::slice::from_raw_parts(keys_vec.ptr as *const i64, keys_vec.len as usize)
        };
        let vals_slice = unsafe {
            std::slice::from_raw_parts(vals_vec.ptr as *const i64, vals_vec.len as usize)
        };
        assert_eq!(keys_slice, &[-10, 5, 20]);
        assert_eq!(vals_slice, &[-100, 50, 202]);
        fol_rt_free(keys_vec.ptr, keys_vec.cap * ks, ka);
        fol_rt_free(vals_vec.ptr, vals_vec.cap * vs, va);

        let cloned = fol_rt_map_clone(map);
        let k5 = 5i64;
        opt_buf.fill(0xCC);
        fol_rt_map_remove(map, &k5 as *const i64 as *const u8, opt_buf.as_mut_ptr(), 8);
        assert_eq!(opt_buf[0], 1);
        assert_eq!(i64::from_ne_bytes(opt_buf[8..16].try_into().unwrap()), 50);
        assert_eq!(fol_rt_map_len(map), 2);
        assert_eq!(fol_rt_map_len(cloned), 3);

        fol_rt_map_remove(
            map,
            &k20 as *const i64 as *const u8,
            std::ptr::null_mut(),
            8,
        );
        assert_eq!(fol_rt_map_len(map), 1);

        fol_rt_map_clear(map);
        assert_eq!(fol_rt_map_len(map), 0);
        assert_eq!(fol_rt_map_len(cloned), 3);

        fol_rt_map_free(cloned);
        fol_rt_map_free(map);
    }

    #[test]
    fn i128_and_u128_c_abi_helpers_compute_exact_results() {
        fn split_i128(v: i128) -> (u64, u64) {
            let bits = v as u128;
            (bits as u64, (bits >> 64) as u64)
        }
        fn split_u128(v: u128) -> (u64, u64) {
            (v as u64, (v >> 64) as u64)
        }
        fn read_i128(buf: [u8; 16]) -> i128 {
            i128::from_le_bytes(buf)
        }
        fn read_u128(buf: [u8; 16]) -> u128 {
            u128::from_le_bytes(buf)
        }

        let mut out = [0u8; 16];
        let (a_lo, a_hi) = split_i128(-1_000_000_000_000_000_000_000_000i128);
        let (b_lo, b_hi) = split_i128(7i128);
        fol_rt_i128_div(a_lo, a_hi, b_lo, b_hi, 1, out.as_mut_ptr());
        assert_eq!(
            read_i128(out),
            -1_000_000_000_000_000_000_000_000i128 / 7i128
        );
        fol_rt_i128_mod(a_lo, a_hi, b_lo, b_hi, 1, out.as_mut_ptr());
        assert_eq!(
            read_i128(out),
            -1_000_000_000_000_000_000_000_000i128 % 7i128
        );

        let (min_lo, min_hi) = split_i128(i128::MIN);
        let (neg1_lo, neg1_hi) = split_i128(-1);
        fol_rt_i128_div(min_lo, min_hi, neg1_lo, neg1_hi, 0, out.as_mut_ptr());
        assert_eq!(read_i128(out), i128::MIN);
        fol_rt_i128_mod(min_lo, min_hi, neg1_lo, neg1_hi, 0, out.as_mut_ptr());
        assert_eq!(read_i128(out), 0);

        let (ua_lo, ua_hi) = split_u128(u128::MAX);
        let (ub_lo, ub_hi) = split_u128(10u128);
        fol_rt_u128_div(ua_lo, ua_hi, ub_lo, ub_hi, 1, out.as_mut_ptr());
        assert_eq!(read_u128(out), u128::MAX / 10);
        fol_rt_u128_mod(ua_lo, ua_hi, ub_lo, ub_hi, 1, out.as_mut_ptr());
        assert_eq!(read_u128(out), u128::MAX % 10);

        let (base_lo, base_hi) = split_i128(2);
        let (exp_lo, exp_hi) = split_i128(100);
        fol_rt_i128_pow(base_lo, base_hi, exp_lo, exp_hi, out.as_mut_ptr());
        assert_eq!(read_i128(out), 1i128 << 100);

        let (ubase_lo, ubase_hi) = split_u128(2);
        let (uexp_lo, uexp_hi) = split_u128(120);
        fol_rt_u128_pow(ubase_lo, ubase_hi, uexp_lo, uexp_hi, out.as_mut_ptr());
        assert_eq!(read_u128(out), 1u128 << 120);

        let (neg_lo, neg_hi) = split_i128(-1);
        let (big_odd_lo, big_odd_hi) = split_i128((1i128 << 40) + 1);
        fol_rt_i128_pow(neg_lo, neg_hi, big_odd_lo, big_odd_hi, out.as_mut_ptr());
        assert_eq!(read_i128(out), -1);

        let _: extern "C" fn(u64, u64) = fol_rt_echo_i128;
        let _: extern "C" fn(u64, u64) = fol_rt_echo_u128;
        let _: extern "C" fn(u64, u64) = fol_rt_write_i128;
        let _: extern "C" fn(u64, u64) = fol_rt_write_u128;
        let _: extern "C" fn(u64, u64) = fol_rt_eprintln_i128;
        let _: extern "C" fn(u64, u64) = fol_rt_eprintln_u128;
    }

    #[test]
    fn entry_arg_parsers_and_formatting_helpers_match_backend_contracts() {
        assert_eq!(ENTRY_ARG_USAGE_EXIT_STATUS, 2);
        assert_eq!(
            format_missing_entry_arg_msg(0, "int[8]"),
            "fol: missing command-line argument #1 for entry parameter of type `int[8]`"
        );
        assert_eq!(
            format_invalid_entry_arg_msg(2, "bol", "maybe"),
            "fol: command-line argument #3 is not a valid `bol`: `maybe`"
        );

        assert_eq!(parse_entry_arg_i64("-128", -128, 127), Some(-128));
        assert_eq!(parse_entry_arg_i64("127", -128, 127), Some(127));
        assert_eq!(parse_entry_arg_i64("128", -128, 127), None);
        assert_eq!(parse_entry_arg_i64("abc", i64::MIN, i64::MAX), None);

        assert_eq!(parse_entry_arg_u64("255", 255), Some(255));
        assert_eq!(parse_entry_arg_u64("256", 255), None);
        assert_eq!(parse_entry_arg_u64("-1", u64::MAX), None);

        assert_eq!(parse_entry_arg_f64("3.5", 0), Some(3.5));
        assert_eq!(parse_entry_arg_f64("1.25", 1), Some(1.25));
        assert_eq!(parse_entry_arg_f64("nope", 0), None);

        for truthy in ["true", "1", "yes", "on"] {
            assert_eq!(parse_entry_arg_bool(truthy), Some(1));
        }
        for falsy in ["false", "0", "no", "off"] {
            assert_eq!(parse_entry_arg_bool(falsy), Some(0));
        }
        assert_eq!(parse_entry_arg_bool("maybe"), None);

        assert_eq!(parse_entry_arg_char("A"), Some('A' as u32));
        assert_eq!(parse_entry_arg_char("λ"), Some('λ' as u32));
        assert_eq!(parse_entry_arg_char(""), None);
        assert_eq!(parse_entry_arg_char("ab"), None);

        let _: extern "C" fn(u64, i64, i64, *const u8, u64) -> i64 = fol_rt_entry_arg_i64;
        let _: extern "C" fn(u64, u64, *const u8, u64) -> u64 = fol_rt_entry_arg_u64;
        let _: extern "C" fn(u64, u8, *const u8, u64) -> f64 = fol_rt_entry_arg_f64;
        let _: extern "C" fn(u64) -> u8 = fol_rt_entry_arg_bool;
        let _: extern "C" fn(u64) -> u32 = fol_rt_entry_arg_char;
        let _: extern "C" fn(u64, *mut FolCStr) = fol_rt_entry_arg_str;
        let _: extern "C" fn(u64, *mut u8) = fol_rt_entry_arg_i128;
        let _: extern "C" fn(u64, *mut u8) = fol_rt_entry_arg_u128;
        let _: extern "C" fn(*const u8, u64) = fol_rt_write_lit;
        let _: extern "C" fn() = fol_rt_write_newline;
    }

    #[test]
    fn c_map_insert_opt_and_null_map_vecs_preserve_layout() {
        let ks = std::mem::size_of::<i64>() as u64;
        let ka = std::mem::align_of::<i64>() as u64;
        let map = fol_rt_map_new(ks, ka, ks, ka, Some(cmp_i64));

        let k = 7i64;
        let v1 = 100i64;
        let v2 = 200i64;
        let mut opt_buf = [0xFFu8; 16];
        fol_rt_map_insert_opt(
            map,
            &k as *const i64 as *const u8,
            &v1 as *const i64 as *const u8,
            opt_buf.as_mut_ptr(),
            8,
        );
        assert_eq!(opt_buf, [0u8; 16]);

        opt_buf.fill(0xEE);
        fol_rt_map_insert_opt(
            map,
            &k as *const i64 as *const u8,
            &v2 as *const i64 as *const u8,
            opt_buf.as_mut_ptr(),
            8,
        );
        assert_eq!(opt_buf[0], 1);
        assert_eq!(&opt_buf[1..8], &[0u8; 7]);
        assert_eq!(i64::from_ne_bytes(opt_buf[8..16].try_into().unwrap()), 100);
        fol_rt_map_free(map);

        let mut null_opt = [0xAAu8; 8];
        fol_rt_map_insert_opt(
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            null_opt.as_mut_ptr(),
            1,
        );
        assert_eq!(null_opt[0], 0);

        let mut vec_out = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 9,
            cap: 9,
        };
        fol_rt_map_keys(std::ptr::null(), &mut vec_out);
        assert_eq!(vec_out.len, 0);
        assert_eq!((vec_out.ptr as usize) % 16, 0);
        fol_rt_map_values(std::ptr::null(), &mut vec_out);
        assert_eq!(vec_out.len, 0);
        assert_eq!((vec_out.ptr as usize) % 16, 0);
    }

    #[test]
    fn arc_atomic_strong_and_weak_lifecycle_is_thread_safe() {
        let payload = fol_rt_arc_new(16, 64);
        assert!(!payload.is_null());
        assert_eq!((payload as usize) % 64, 0);
        unsafe {
            *(payload as *mut i64) = 777;
        }

        let weak = fol_rt_arc_weak_downgrade(payload);
        assert_eq!(weak, payload);

        let mut threads = Vec::new();
        for _ in 0..4 {
            fol_rt_arc_inc(payload);
            let p = payload as usize;
            threads.push(std::thread::spawn(move || {
                let ptr = p as *mut u8;
                for _ in 0..200 {
                    let upgraded = fol_rt_arc_weak_upgrade(ptr);
                    assert_eq!(upgraded, ptr);
                    assert_eq!(unsafe { *(upgraded as *const i64) }, 777);
                    assert_eq!(fol_rt_arc_dec(upgraded), 0);
                }
                assert_eq!(fol_rt_arc_dec(ptr), 0);
            }));
        }
        for handle in threads {
            handle.join().unwrap();
        }

        assert_eq!(fol_rt_arc_dec(payload), 1);
        assert!(fol_rt_arc_weak_upgrade(weak).is_null());
        fol_rt_arc_weak_dec(payload);
        fol_rt_arc_weak_dec(weak);
    }

    #[test]
    fn tasks_eventuals_channels_mutexes_and_terminal_c_abi_work() {
        let _task_registry = crate::std::tests::task_registry_test_guard();

        extern "C" fn add_one(ctx: *mut u8) {
            let counter = unsafe { &*(ctx as *const AtomicI64) };
            counter.fetch_add(1, AtomicOrdering::SeqCst);
        }

        let counter = Box::new(AtomicI64::new(0));
        let counter_ptr = &*counter as *const AtomicI64 as *mut u8;
        fol_rt_spawn_task(add_one, counter_ptr, 0);
        fol_rt_spawn_task(add_one, counter_ptr, 0);
        fol_rt_join_all_tasks();
        assert_eq!(counter.load(AtomicOrdering::SeqCst), 2);

        extern "C" fn compute_pair(ctx: *mut u8, out: *mut u8) {
            let seed = unsafe { *(ctx as *const i64) };
            let out_pair = out as *mut [i64; 2];
            unsafe {
                *out_pair = [seed, seed * 3];
            }
        }

        let seed = Box::new(14i64);
        let ev = fol_rt_eventual_spawn(compute_pair, &*seed as *const i64 as *mut u8, 16, 8, None);
        let mut pair = [0i64; 2];
        fol_rt_eventual_await(ev, pair.as_mut_ptr() as *mut u8, 16);
        assert_eq!(pair, [14, 42]);

        let dropped_ev =
            fol_rt_eventual_spawn(compute_pair, &*seed as *const i64 as *mut u8, 16, 8, None);
        fol_rt_eventual_drop(dropped_ev);
        fol_rt_eventual_drop(std::ptr::null_mut());
        fol_rt_join_all_tasks();

        // Channel, sender, receiver, and local-sender closure semantics.
        let ch = fol_rt_chan_new(8, 8, None);
        let tx = fol_rt_chan_acquire_sender(ch);
        let tx2 = fol_rt_sender_clone(tx);
        let rx = fol_rt_chan_acquire_receiver(ch);
        assert_eq!(fol_rt_receiver_is_closed(rx), 0);

        let mut out_val = 0i64;
        assert_eq!(
            fol_rt_receiver_try_recv(rx, &mut out_val as *mut i64 as *mut u8, 8),
            0
        );
        assert_eq!(fol_rt_receiver_is_closed(rx), 0);

        let v1 = 11i64;
        let v2 = 22i64;
        assert_eq!(fol_rt_sender_send(tx, &v1 as *const i64 as *const u8, 8), 0);
        assert_eq!(
            fol_rt_sender_send(tx2, &v2 as *const i64 as *const u8, 8),
            0
        );
        assert_eq!(
            fol_rt_receiver_recv(rx, &mut out_val as *mut i64 as *mut u8, 8),
            1
        );
        assert_eq!(out_val, 11);
        assert_eq!(
            fol_rt_receiver_try_recv(rx, &mut out_val as *mut i64 as *mut u8, 8),
            1
        );
        assert_eq!(out_val, 22);

        fol_rt_sender_drop(tx);
        fol_rt_sender_drop(tx2);
        fol_rt_chan_drop(ch);
        assert_eq!(
            fol_rt_receiver_try_recv(rx, &mut out_val as *mut i64 as *mut u8, 8),
            0
        );
        assert_eq!(fol_rt_receiver_is_closed(rx), 1);
        fol_rt_receiver_drop(rx);

        // Channel direct receive closes local sender so disconnected channel terminates.
        let ch2 = fol_rt_chan_new(8, 8, None);
        let msg = 99i64;
        assert_eq!(fol_rt_chan_send(ch2, &msg as *const i64 as *const u8, 8), 0);
        assert_eq!(
            fol_rt_chan_recv(ch2, &mut out_val as *mut i64 as *mut u8, 8),
            1
        );
        assert_eq!(out_val, 99);
        assert_eq!(fol_rt_chan_is_closed(ch2), 0);
        assert_eq!(
            fol_rt_chan_try_recv(ch2, &mut out_val as *mut i64 as *mut u8, 8),
            0
        );
        assert_eq!(fol_rt_chan_is_closed(ch2), 1);
        fol_rt_chan_drop(ch2);
        fol_rt_yield();

        // Mutex mutual exclusion across threads and replace_value.
        let init = 0i64;
        let mtx = fol_rt_mutex_new(8, 8, &init as *const i64 as *const u8, None);
        let mut workers = Vec::new();
        for _ in 0..4 {
            let h = fol_rt_mutex_clone(mtx) as usize;
            workers.push(std::thread::spawn(move || {
                let handle = h as *mut u8;
                for _ in 0..250 {
                    let ptr = fol_rt_mutex_lock(handle) as *mut i64;
                    unsafe {
                        *ptr += 1;
                    }
                    fol_rt_mutex_unlock(handle);
                }
                fol_rt_mutex_drop(handle);
            }));
        }
        for w in workers {
            w.join().unwrap();
        }
        let locked_ptr = fol_rt_mutex_lock(mtx) as *mut i64;
        assert_eq!(unsafe { *locked_ptr }, 1000);
        fol_rt_mutex_unlock(mtx);

        let replaced = 55i64;
        fol_rt_mutex_replace(mtx, &replaced as *const i64 as *const u8, 8);
        let locked_ptr = fol_rt_mutex_lock(mtx) as *mut i64;
        assert_eq!(unsafe { *locked_ptr }, 55);
        fol_rt_mutex_unlock(mtx);
        fol_rt_mutex_drop(mtx);

        // Terminal hooks exist with exact C ABI signatures.
        assert!(fol_rt_term_cols() > 0);
        assert!(fol_rt_term_rows() > 0);
        let _: extern "C" fn(u8) -> u8 = fol_rt_raw_mode;
        let _: extern "C" fn() -> i64 = fol_rt_read_key;
        let _: extern "C" fn(i64) -> i64 = fol_rt_read_key_ms;

        // Payload destructors fire on unread channel items, dropped eventuals, and dropped/replaced mutexes.
        static DROP_COUNT: AtomicI64 = AtomicI64::new(0);
        extern "C" fn count_drop(ptr: *mut u8) {
            let val = unsafe { *(ptr as *const i64) };
            DROP_COUNT.fetch_add(val, AtomicOrdering::SeqCst);
        }
        extern "C" fn write_seven(_ctx: *mut u8, out: *mut u8) {
            unsafe {
                *(out as *mut i64) = 7;
            }
        }
        DROP_COUNT.store(0, AtomicOrdering::SeqCst);
        let drop_ch = fol_rt_chan_new(8, 8, Some(count_drop));
        let item_a = 10i64;
        let item_b = 20i64;
        assert_eq!(
            fol_rt_chan_send(drop_ch, &item_a as *const i64 as *const u8, 8),
            0
        );
        assert_eq!(
            fol_rt_chan_send(drop_ch, &item_b as *const i64 as *const u8, 8),
            0
        );
        let mut recv_a = 0i64;
        assert_eq!(
            fol_rt_chan_recv(drop_ch, &mut recv_a as *mut i64 as *mut u8, 8),
            1
        );
        assert_eq!(recv_a, 10);
        assert_eq!(DROP_COUNT.load(AtomicOrdering::SeqCst), 0);
        fol_rt_chan_drop(drop_ch);
        assert_eq!(DROP_COUNT.load(AtomicOrdering::SeqCst), 20);

        let ev_drop =
            fol_rt_eventual_spawn(write_seven, std::ptr::null_mut(), 8, 8, Some(count_drop));
        fol_rt_eventual_drop(ev_drop);
        fol_rt_join_all_tasks();
        assert_eq!(DROP_COUNT.load(AtomicOrdering::SeqCst), 27);

        let m_init = 3i64;
        let m_next = 5i64;
        let drop_mtx = fol_rt_mutex_new(8, 8, &m_init as *const i64 as *const u8, Some(count_drop));
        fol_rt_mutex_replace(drop_mtx, &m_next as *const i64 as *const u8, 8);
        assert_eq!(DROP_COUNT.load(AtomicOrdering::SeqCst), 30);
        fol_rt_mutex_drop(drop_mtx);
        assert_eq!(DROP_COUNT.load(AtomicOrdering::SeqCst), 35);
    }

    #[test]
    fn hosted_strings_bytes_floats_threads_and_random_c_abi_work() {
        let sample = "hél日本";
        assert_eq!(
            fol_rt_str_char_index(sample.as_ptr(), sample.len() as u64, 0),
            0
        );
        assert_eq!(
            fol_rt_str_char_index(sample.as_ptr(), sample.len() as u64, 2),
            3
        );
        assert_eq!(
            fol_rt_str_char_index(sample.as_ptr(), sample.len() as u64, 99),
            -1
        );

        let partial = [b'h', 0xC3u8];
        let mut partial_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        write_c_vec_from_slice(&mut partial_vec, &partial);
        assert_eq!(fol_rt_utf8_prefix_len(&partial_vec), 1);
        fol_rt_free(partial_vec.ptr, partial_vec.cap, 1);

        let complete = [b'h', 0xC3u8, 0xA9u8];
        let mut complete_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        write_c_vec_from_slice(&mut complete_vec, &complete);
        assert_eq!(fol_rt_utf8_prefix_len(&complete_vec), 3);
        fol_rt_free(complete_vec.ptr, complete_vec.cap, 1);
        assert_eq!(fol_rt_utf8_prefix_len(std::ptr::null()), 0);

        let mut bytes_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_str_bytes(sample.as_ptr(), sample.len() as u64, &mut bytes_vec);
        assert_eq!(bytes_vec.len, sample.len() as u64);
        assert_eq!(fol_rt_bytes_valid_utf8(&bytes_vec), 1);

        let mut roundtrip = empty_c_str();
        fol_rt_str_from_bytes(&bytes_vec, &mut roundtrip);
        assert_eq!(read_c_str(roundtrip), sample);
        fol_rt_str_from_bytes(&bytes_vec, std::ptr::null_mut());

        assert_eq!(
            fol_rt_bytes_equal_ct(
                sample.as_ptr(),
                sample.len() as u64,
                sample.as_ptr(),
                sample.len() as u64
            ),
            1
        );
        let diff = "Hél日本";
        assert_eq!(
            fol_rt_bytes_equal_ct(
                sample.as_ptr(),
                sample.len() as u64,
                diff.as_ptr(),
                diff.len() as u64
            ),
            0
        );

        let invalid = [0xFFu8, 0xFEu8];
        let mut invalid_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        write_c_vec_from_slice(&mut invalid_vec, &invalid);
        assert_eq!(fol_rt_bytes_valid_utf8(&invalid_vec), 0);
        fol_rt_str_from_bytes(&invalid_vec, &mut roundtrip);
        assert_eq!(read_c_str(roundtrip), "");

        fol_rt_free(bytes_vec.ptr, bytes_vec.cap, 1);
        fol_rt_free(invalid_vec.ptr, invalid_vec.cap, 1);

        let mut chars_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_str_chars(sample.as_ptr(), sample.len() as u64, &mut chars_vec);
        assert_eq!(chars_vec.len, 5);
        let chars_slice = unsafe {
            std::slice::from_raw_parts(chars_vec.ptr as *const u32, chars_vec.len as usize)
        };
        assert_eq!(
            chars_slice,
            &['h' as u32, 'é' as u32, 'l' as u32, '日' as u32, '本' as u32]
        );
        fol_rt_str_from_chars(&chars_vec, &mut roundtrip);
        assert_eq!(read_c_str(roundtrip), sample);
        fol_rt_str_from_chars(&chars_vec, std::ptr::null_mut());
        fol_rt_free(chars_vec.ptr, chars_vec.cap * 4, 4);

        extern "C" fn read_unaligned_chars(ctx: *mut u8) {
            let mut out = empty_c_str();
            fol_rt_str_from_chars(ctx as *const FolCVec, &mut out);
        }
        let mut unaligned_buf = [0u8; 8];
        let unaligned_vec = FolCVec {
            ptr: unsafe { unaligned_buf.as_mut_ptr().add(1) },
            len: 1,
            cap: 1,
        };
        assert_eq!(
            fol_rt_logic_attempt(
                read_unaligned_chars,
                &unaligned_vec as *const FolCVec as *mut u8
            ),
            0
        );

        let mut ok = 0u8;
        assert_eq!(fol_rt_parse_flt_strict("3.25".as_ptr(), 4, &mut ok), 3.25);
        assert_eq!(ok, 1);
        assert!(fol_rt_parse_flt_strict(" 3.25 ".as_ptr(), 6, &mut ok).is_nan());
        assert_eq!(ok, 0);
        assert!(fol_rt_parse_flt_strict("inf".as_ptr(), 3, &mut ok).is_nan());
        assert_eq!(ok, 0);
        assert!(fol_rt_parse_flt_strict("".as_ptr(), 0, &mut ok).is_nan());
        assert_eq!(ok, 0);

        assert_eq!(fol_rt_sleep_ns(1), 0);
        assert!(fol_rt_cpu_count() >= 1);
        let tid = fol_rt_thread_id();
        assert!(tid > 0);
        assert_eq!(fol_rt_thread_id(), tid);
        assert_eq!(fol_rt_thread_yield(), 0);

        let r = fol_rt_random_int(10, 20);
        assert!((10..20).contains(&r));
        assert_eq!(fol_rt_random_int(5, 5), 5);
        assert_eq!(fol_rt_random_int(9, 2), 9);
        let rf = fol_rt_random_flt();
        assert!((0.0..1.0).contains(&rf));
        let mut rbytes = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        fol_rt_random_bytes(16, &mut rbytes);
        assert_eq!(rbytes.len, 16);
        fol_rt_free(rbytes.ptr, rbytes.cap, 1);
    }

    #[test]
    fn hosted_env_process_and_filesystem_c_abi_work() {
        let key = "FOL_RT_C_ABI_PHASE5D1_ENV";
        let val = "ok-value";
        assert_eq!(
            fol_rt_set_env_var(
                key.as_ptr(),
                key.len() as u64,
                val.as_ptr(),
                val.len() as u64
            ),
            0
        );
        let mut out = empty_c_str();
        assert_eq!(fol_rt_env_var(key.as_ptr(), key.len() as u64, &mut out), 1);
        assert_eq!(read_c_str(out), val);
        assert_eq!(fol_rt_unset_env_var(key.as_ptr(), key.len() as u64), 0);
        assert_eq!(fol_rt_env_var(key.as_ptr(), key.len() as u64, &mut out), 0);
        assert_eq!(
            fol_rt_set_env_var("".as_ptr(), 0, val.as_ptr(), val.len() as u64),
            -1
        );
        assert_eq!(fol_rt_unset_env_var("BAD=KEY".as_ptr(), 7), -1);

        let sh_cmd = "true";
        assert_eq!(fol_rt_shell(sh_cmd.as_ptr(), sh_cmd.len() as u64), 0);
        let echo_cmd = "printf hello";
        fol_rt_shell_out(echo_cmd.as_ptr(), echo_cmd.len() as u64, &mut out);
        assert_eq!(read_c_str(out), "hello");
        fol_rt_shell_out(
            echo_cmd.as_ptr(),
            echo_cmd.len() as u64,
            std::ptr::null_mut(),
        );

        let mut args_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        let arg0 = FolCStr {
            ptr: "-c".as_ptr(),
            len: 2,
        };
        let arg1 = FolCStr {
            ptr: "exit 7".as_ptr(),
            len: 6,
        };
        let args = [arg0, arg1];
        write_c_vec_from_slice(&mut args_vec, &args);
        assert_eq!(fol_rt_run_status("sh".as_ptr(), 2, &args_vec), 7);
        fol_rt_free(
            args_vec.ptr,
            args_vec.cap * (std::mem::size_of::<FolCStr>() as u64),
            std::mem::align_of::<FolCStr>() as u64,
        );

        let mut cur = empty_c_str();
        let mut tmp = empty_c_str();
        let mut home = empty_c_str();
        fol_rt_current_dir(&mut cur);
        fol_rt_temp_dir(&mut tmp);
        fol_rt_home_dir(&mut home);
        fol_rt_current_dir(std::ptr::null_mut());
        fol_rt_temp_dir(std::ptr::null_mut());
        fol_rt_home_dir(std::ptr::null_mut());
        assert!(!read_c_str(cur).is_empty());
        assert!(!read_c_str(tmp).is_empty());
        let _ = read_c_str(home);

        let base = std::env::temp_dir().join(format!(
            "fol_rt_c_abi_5d1_{}_{}",
            std::process::id(),
            fol_rt_mono_ns()
        ));
        let base_str = base.display().to_string();
        assert_eq!(fol_rt_make_dir(base_str.as_ptr(), base_str.len() as u64), 0);
        assert_eq!(
            fol_rt_file_exists(base_str.as_ptr(), base_str.len() as u64),
            1
        );
        assert_eq!(fol_rt_is_dir(base_str.as_ptr(), base_str.len() as u64), 1);
        assert_eq!(fol_rt_is_file(base_str.as_ptr(), base_str.len() as u64), 0);

        let f1 = base.join("a.txt").display().to_string();
        let f2 = base.join("b.txt").display().to_string();
        let f3 = base.join("c.txt").display().to_string();
        let missing = base.join("missing.txt").display().to_string();
        assert_eq!(
            fol_rt_read_file(missing.as_ptr(), missing.len() as u64, &mut out),
            0
        );
        assert_eq!(read_c_str(out), "");
        assert_eq!(
            fol_rt_remove_file(missing.as_ptr(), missing.len() as u64),
            -1
        );

        let body = "hello";
        assert_eq!(
            fol_rt_write_file(
                f1.as_ptr(),
                f1.len() as u64,
                body.as_ptr(),
                body.len() as u64
            ),
            0
        );
        let tail = " world";
        assert_eq!(
            fol_rt_append_file(
                f1.as_ptr(),
                f1.len() as u64,
                tail.as_ptr(),
                tail.len() as u64
            ),
            0
        );
        assert_eq!(fol_rt_is_file(f1.as_ptr(), f1.len() as u64), 1);
        assert_eq!(fol_rt_file_size(f1.as_ptr(), f1.len() as u64), 11);
        assert!(fol_rt_file_mtime(f1.as_ptr(), f1.len() as u64) > 0);
        assert_eq!(fol_rt_read_file(f1.as_ptr(), f1.len() as u64, &mut out), 1);
        assert_eq!(read_c_str(out), "hello world");

        assert_eq!(
            fol_rt_copy_file(f1.as_ptr(), f1.len() as u64, f2.as_ptr(), f2.len() as u64),
            0
        );
        assert_eq!(
            fol_rt_rename_file(f2.as_ptr(), f2.len() as u64, f3.as_ptr(), f3.len() as u64),
            0
        );
        assert_eq!(fol_rt_file_exists(f2.as_ptr(), f2.len() as u64), 0);
        assert_eq!(fol_rt_read_file(f3.as_ptr(), f3.len() as u64, &mut out), 1);
        assert_eq!(read_c_str(out), "hello world");
        assert_eq!(fol_rt_remove_file(f3.as_ptr(), f3.len() as u64), 0);
        assert_eq!(fol_rt_file_exists(f3.as_ptr(), f3.len() as u64), 0);

        let empty_f = base.join("empty.txt").display().to_string();
        assert_eq!(
            fol_rt_write_file(empty_f.as_ptr(), empty_f.len() as u64, "".as_ptr(), 0),
            0
        );
        assert_eq!(
            fol_rt_read_file(empty_f.as_ptr(), empty_f.len() as u64, &mut out),
            1
        );
        assert_eq!(read_c_str(out), "");

        let bin_f = base.join("raw.bin").display().to_string();
        let raw_payload = [0x00u8, 0xFF, 0x10, 0xAB];
        let mut raw_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        write_c_vec_from_slice(&mut raw_vec, &raw_payload);
        assert_eq!(
            fol_rt_write_bytes(bin_f.as_ptr(), bin_f.len() as u64, &raw_vec),
            0
        );
        let mut read_vec = FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        };
        assert_eq!(
            fol_rt_read_bytes(bin_f.as_ptr(), bin_f.len() as u64, &mut read_vec),
            1
        );
        assert_eq!(unsafe { slice_from_c_vec::<u8>(&read_vec) }, &raw_payload);
        fol_rt_free(read_vec.ptr, read_vec.cap, 1);
        assert_eq!(
            fol_rt_read_bytes(missing.as_ptr(), missing.len() as u64, &mut read_vec),
            0
        );
        assert_eq!(read_vec.len, 0);
        fol_rt_free(raw_vec.ptr, raw_vec.cap, 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn crypto_and_codec_fast_paths_c_abi_match_runtime() {
        let data = b"123456789";
        assert_eq!(
            fol_rt_fast_fnv1a_32(data.as_ptr(), data.len() as u64),
            crate::crypto_codec::fast_fnv1a_32(data)
        );
        assert_eq!(
            fol_rt_fast_crc32(data.as_ptr(), data.len() as u64),
            0xcbf4_3926
        );

        let mut out = empty_c_str();
        fol_rt_fast_crc32_hex(data.as_ptr(), data.len() as u64, &mut out);
        assert_eq!(read_c_str(out), "cbf43926");
        fol_rt_fast_crc32_hex(data.as_ptr(), data.len() as u64, std::ptr::null_mut());

        fol_rt_fast_sha256_bytes_hex(b"abc".as_ptr(), 3, &mut out);
        assert_eq!(
            read_c_str(out),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        fol_rt_fast_sha256_bytes_hex(b"abc".as_ptr(), 3, std::ptr::null_mut());

        let text = "café";
        fol_rt_fast_hex_encode(text.as_ptr(), text.len() as u64, &mut out);
        let hex_str = read_c_str(out);
        assert_eq!(hex_str, "636166c3a9");
        fol_rt_fast_hex_encode(text.as_ptr(), text.len() as u64, std::ptr::null_mut());

        fol_rt_fast_hex_decode(hex_str.as_ptr(), hex_str.len() as u64, &mut out);
        assert_eq!(read_c_str(out), text);
        fol_rt_fast_hex_decode("123".as_ptr(), 3, &mut out);
        assert_eq!(read_c_str(out), "");
        fol_rt_fast_hex_decode("fffe".as_ptr(), 4, &mut out);
        assert_eq!(read_c_str(out), "");
        fol_rt_fast_hex_decode(hex_str.as_ptr(), hex_str.len() as u64, std::ptr::null_mut());

        let long_msg = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!!";
        fol_rt_fast_base64_encode(long_msg.as_ptr(), long_msg.len() as u64, &mut out);
        let b64_str = read_c_str(out);
        fol_rt_fast_base64_decode(b64_str.as_ptr(), b64_str.len() as u64, &mut out);
        assert_eq!(read_c_str(out), long_msg);

        fol_rt_fast_base64_decode("Zg==".as_ptr(), 4, &mut out);
        assert_eq!(read_c_str(out), "f");
        fol_rt_fast_base64_decode("abc".as_ptr(), 3, &mut out);
        assert_eq!(read_c_str(out), "");
        fol_rt_fast_base64_decode("====".as_ptr(), 4, &mut out);
        assert_eq!(read_c_str(out), "");
        fol_rt_fast_base64_encode(
            long_msg.as_ptr(),
            long_msg.len() as u64,
            std::ptr::null_mut(),
        );
        fol_rt_fast_base64_decode(b64_str.as_ptr(), b64_str.len() as u64, std::ptr::null_mut());
    }

    #[test]
    fn logic_attempt_catches_faults_silently_including_nested() {
        extern "C" fn write_answer(ctx: *mut u8) {
            unsafe {
                *(ctx as *mut i64) = 42;
            }
        }
        extern "C" fn fault_div_zero(_ctx: *mut u8) {
            fol_rt_panic_div_zero();
        }
        extern "C" fn fault_overflow(_ctx: *mut u8) {
            fol_rt_panic_overflow();
        }
        extern "C" fn fault_msg(_ctx: *mut u8) {
            let msg = "clause broken";
            fol_rt_panic_msg(msg.as_ptr(), msg.len() as u64);
        }
        extern "C" fn fault_u64(_ctx: *mut u8) {
            fol_rt_panic_u64(77);
        }
        extern "C" fn fault_i128(_ctx: *mut u8) {
            fol_rt_panic_i128(1, u64::MAX);
        }
        extern "C" fn fault_u128(_ctx: *mut u8) {
            fol_rt_panic_u128(9, 2);
        }
        extern "C" fn fault_assert(_ctx: *mut u8) {
            let msg = "bad state";
            fol_rt_assert_fail(msg.as_ptr(), msg.len() as u64);
        }
        extern "C" fn fault_str_char(_ctx: *mut u8) {
            let _ = fol_rt_str_char("hi".as_ptr(), 2, 9);
        }
        extern "C" fn nested_recover(ctx: *mut u8) {
            let inner = fol_rt_logic_attempt(fault_div_zero, std::ptr::null_mut());
            unsafe {
                *(ctx as *mut i64) = if inner == 0 { 99 } else { -1 };
            }
        }
        extern "C" fn nested_then_fault(_ctx: *mut u8) {
            let mut inner_out = 0i64;
            let inner = fol_rt_logic_attempt(write_answer, &mut inner_out as *mut i64 as *mut u8);
            assert_eq!(inner, 1);
            assert_eq!(inner_out, 42);
            fol_rt_panic_overflow();
        }

        let mut value = 0i64;
        assert_eq!(
            fol_rt_logic_attempt(write_answer, &mut value as *mut i64 as *mut u8),
            1
        );
        assert_eq!(value, 42);

        assert_eq!(
            fol_rt_logic_attempt(fault_div_zero, std::ptr::null_mut()),
            0
        );
        assert_eq!(
            fol_rt_logic_attempt(fault_overflow, std::ptr::null_mut()),
            0
        );
        assert_eq!(fol_rt_logic_attempt(fault_msg, std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_logic_attempt(fault_u64, std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_logic_attempt(fault_i128, std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_logic_attempt(fault_u128, std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_logic_attempt(fault_assert, std::ptr::null_mut()), 0);
        assert_eq!(
            fol_rt_logic_attempt(fault_str_char, std::ptr::null_mut()),
            0
        );

        let mut recovered = 0i64;
        assert_eq!(
            fol_rt_logic_attempt(nested_recover, &mut recovered as *mut i64 as *mut u8),
            1
        );
        assert_eq!(recovered, 99);

        assert_eq!(
            fol_rt_logic_attempt(nested_then_fault, std::ptr::null_mut()),
            0
        );

        #[cfg(unix)]
        LOGIC_ATTEMPT_STACK.with(|stack| assert!(stack.borrow().is_empty()));
    }

    #[test]
    fn logic_relation_c_abi_matches_relation_semantics() {
        let rs = std::mem::size_of::<i64>() as u64;
        let ra = std::mem::align_of::<i64>() as u64;
        let rel = fol_rt_rel_new(rs, ra, Some(cmp_i64));
        assert_eq!(fol_rt_rel_len(rel), 0);

        let r1 = 20i64;
        let r2 = -3i64;
        let r3 = 7i64;
        assert_eq!(fol_rt_rel_add(rel, &r1 as *const i64 as *const u8), 1);
        assert_eq!(fol_rt_rel_add(rel, &r2 as *const i64 as *const u8), 1);
        assert_eq!(fol_rt_rel_add(rel, &r3 as *const i64 as *const u8), 1);
        assert_eq!(fol_rt_rel_add(rel, &r2 as *const i64 as *const u8), 0);
        assert_eq!(fol_rt_rel_len(rel), 3);

        assert_eq!(fol_rt_rel_has(rel, &r2 as *const i64 as *const u8), 1);
        let missing = 100i64;
        assert_eq!(fol_rt_rel_has(rel, &missing as *const i64 as *const u8), 0);

        let mut ordered = Vec::new();
        for idx in 0..3 {
            let mut row = 0i64;
            fol_rt_rel_get_at(rel, idx, &mut row as *mut i64 as *mut u8);
            ordered.push(row);
        }
        assert_eq!(ordered, vec![-3, 7, 20]);

        let cloned = fol_rt_rel_clone(rel);
        assert_eq!(fol_rt_rel_remove(rel, &r3 as *const i64 as *const u8), 1);
        assert_eq!(fol_rt_rel_remove(rel, &r3 as *const i64 as *const u8), 0);
        assert_eq!(fol_rt_rel_len(rel), 2);
        assert_eq!(fol_rt_rel_len(cloned), 3);
        assert_eq!(fol_rt_rel_has(cloned, &r3 as *const i64 as *const u8), 1);

        extern "C" fn read_oob_pos(ctx: *mut u8) {
            let mut row = 0i64;
            fol_rt_rel_get_at(ctx, 99, &mut row as *mut i64 as *mut u8);
        }
        extern "C" fn read_oob_neg(ctx: *mut u8) {
            let mut row = 0i64;
            fol_rt_rel_get_at(ctx, -1, &mut row as *mut i64 as *mut u8);
        }
        assert_eq!(fol_rt_logic_attempt(read_oob_pos, rel), 0);
        assert_eq!(fol_rt_logic_attempt(read_oob_neg, rel), 0);

        fol_rt_rel_drop(cloned);
        fol_rt_rel_drop(rel);

        let zst_rel = fol_rt_rel_new(0, 1, None);
        assert_eq!(fol_rt_rel_add(zst_rel, std::ptr::null()), 1);
        assert_eq!(fol_rt_rel_add(zst_rel, std::ptr::null()), 0);
        assert_eq!(fol_rt_rel_len(zst_rel), 1);
        assert_eq!(fol_rt_rel_has(zst_rel, std::ptr::null()), 1);
        fol_rt_rel_get_at(zst_rel, 0, std::ptr::null_mut());
        assert_eq!(fol_rt_rel_remove(zst_rel, std::ptr::null()), 1);
        assert_eq!(fol_rt_rel_len(zst_rel), 0);
        fol_rt_rel_drop(zst_rel);

        assert_eq!(fol_rt_rel_len(std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_rel_is_empty(std::ptr::null_mut()), 1);
        assert_eq!(fol_rt_rel_add(std::ptr::null_mut(), std::ptr::null()), 0);
        assert_eq!(fol_rt_rel_remove(std::ptr::null_mut(), std::ptr::null()), 0);
        assert_eq!(fol_rt_rel_has(std::ptr::null_mut(), std::ptr::null()), 0);
        assert!(fol_rt_rel_clone(std::ptr::null_mut()).is_null());
        fol_rt_rel_drop(std::ptr::null_mut());
    }

    extern "C" fn cmp_pair_i64(a: *const u8, b: *const u8) -> i32 {
        let lhs = unsafe { *(a as *const [i64; 2]) };
        let rhs = unsafe { *(b as *const [i64; 2]) };
        match lhs.cmp(&rhs) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    #[test]
    fn logic_relation_snapshot_cache_structural_ops_and_threads() {
        let rs = std::mem::size_of::<i64>() as u64;
        let ra = std::mem::align_of::<i64>() as u64;
        let a = fol_rt_rel_new(rs, ra, Some(cmp_i64));
        let b = fol_rt_rel_new(rs, ra, Some(cmp_i64));

        assert_eq!(fol_rt_rel_is_empty(a), 1);
        assert_eq!(fol_rt_rel_eq(std::ptr::null_mut(), std::ptr::null_mut()), 1);
        assert_eq!(fol_rt_rel_eq(a, std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_rel_eq(std::ptr::null_mut(), b), 0);
        assert_eq!(fol_rt_rel_eq(a, b), 1);
        assert_eq!(
            fol_rt_rel_cmp(std::ptr::null_mut(), std::ptr::null_mut()),
            0
        );
        assert_eq!(fol_rt_rel_cmp(std::ptr::null_mut(), a), -1);
        assert_eq!(fol_rt_rel_cmp(a, std::ptr::null_mut()), 1);
        assert_eq!(fol_rt_rel_cmp(a, b), 0);

        for value in [30i64, 10, 20] {
            assert_eq!(fol_rt_rel_add(a, &value as *const i64 as *const u8), 1);
        }
        assert_eq!(fol_rt_rel_is_empty(a), 0);

        let read_all = |rel: *mut u8| -> Vec<i64> {
            let n = fol_rt_rel_len(rel);
            (0..n)
                .map(|i| {
                    let mut out = 0i64;
                    fol_rt_rel_get_at(rel, i, &mut out as *mut i64 as *mut u8);
                    out
                })
                .collect()
        };

        assert_eq!(read_all(a), vec![10, 20, 30]);

        let mid = 15i64;
        assert_eq!(fol_rt_rel_add(a, &mid as *const i64 as *const u8), 1);
        assert_eq!(read_all(a), vec![10, 15, 20, 30]);

        assert_eq!(fol_rt_rel_add(a, &mid as *const i64 as *const u8), 0);
        assert_eq!(read_all(a), vec![10, 15, 20, 30]);

        let twenty = 20i64;
        assert_eq!(fol_rt_rel_remove(a, &twenty as *const i64 as *const u8), 1);
        assert_eq!(read_all(a), vec![10, 15, 30]);

        let clone_a = fol_rt_rel_clone(a);
        let five = 5i64;
        assert_eq!(fol_rt_rel_add(a, &five as *const i64 as *const u8), 1);
        assert_eq!(read_all(a), vec![5, 10, 15, 30]);
        assert_eq!(read_all(clone_a), vec![10, 15, 30]);
        assert_eq!(fol_rt_rel_eq(a, clone_a), 0);
        assert_eq!(fol_rt_rel_cmp(a, clone_a), -1);
        assert_eq!(fol_rt_rel_cmp(clone_a, a), 1);

        for value in [30i64, 15, 10] {
            assert_eq!(fol_rt_rel_add(b, &value as *const i64 as *const u8), 1);
        }
        assert_eq!(fol_rt_rel_eq(clone_a, b), 1);
        assert_eq!(fol_rt_rel_cmp(clone_a, b), 0);

        let extra = 40i64;
        assert_eq!(fol_rt_rel_add(b, &extra as *const i64 as *const u8), 1);
        assert_eq!(fol_rt_rel_eq(clone_a, b), 0);
        assert_eq!(fol_rt_rel_cmp(clone_a, b), -1);
        assert_eq!(fol_rt_rel_cmp(b, clone_a), 1);

        let other_size = fol_rt_rel_new(
            std::mem::size_of::<[i64; 2]>() as u64,
            std::mem::align_of::<[i64; 2]>() as u64,
            Some(cmp_pair_i64),
        );
        assert_eq!(fol_rt_rel_eq(a, other_size), 0);
        assert_eq!(fol_rt_rel_cmp(a, other_size), -1);
        assert_eq!(fol_rt_rel_cmp(other_size, a), 1);

        extern "C" fn cmp_i64_rev(x: *const u8, y: *const u8) -> i32 {
            cmp_i64(y, x)
        }
        let same_size_bytewise = fol_rt_rel_new(rs, ra, None);
        let same_size_rev = fol_rt_rel_new(rs, ra, Some(cmp_i64_rev));
        let same_size_align16 = fol_rt_rel_new(rs, 16, Some(cmp_i64));
        for rel in [same_size_bytewise, same_size_rev, same_size_align16] {
            for value in [5i64, 10, 15, 30] {
                assert_eq!(fol_rt_rel_add(rel, &value as *const i64 as *const u8), 1);
            }
        }
        for (lhs, rhs) in [
            (a, same_size_bytewise),
            (a, same_size_rev),
            (a, same_size_align16),
            (same_size_bytewise, same_size_rev),
        ] {
            assert_eq!(fol_rt_rel_eq(lhs, rhs), 0);
            assert_eq!(fol_rt_rel_eq(rhs, lhs), 0);
            let fwd = fol_rt_rel_cmp(lhs, rhs);
            let rev = fol_rt_rel_cmp(rhs, lhs);
            assert_ne!(fwd, 0);
            assert_eq!(fwd, -rev);
        }

        let shared = SendPtr(a);
        let mut handles = Vec::new();
        for _ in 0..4 {
            let ptr_val = shared.0 as usize;
            handles.push(std::thread::spawn(move || {
                let rel = ptr_val as *mut u8;
                let mut rows = Vec::new();
                for i in 0..fol_rt_rel_len(rel) {
                    let mut out = 0i64;
                    fol_rt_rel_get_at(rel, i, &mut out as *mut i64 as *mut u8);
                    rows.push(out);
                }
                rows
            }));
        }
        for handle in handles {
            assert_eq!(handle.join().expect("thread"), vec![5, 10, 15, 30]);
        }

        fol_rt_rel_drop(same_size_align16);
        fol_rt_rel_drop(same_size_rev);
        fol_rt_rel_drop(same_size_bytewise);
        fol_rt_rel_drop(other_size);
        fol_rt_rel_drop(clone_a);
        fol_rt_rel_drop(b);
        fol_rt_rel_drop(a);
    }

    #[test]
    fn logic_recursive_relation_transitive_closure_cyclic_graph() {
        let rs = std::mem::size_of::<[i64; 2]>() as u64;
        let ra = std::mem::align_of::<[i64; 2]>() as u64;
        let edges: [[i64; 2]; 4] = [[1, 2], [2, 3], [3, 4], [4, 1]];

        let rec = fol_rt_rec_new(rs, ra, Some(cmp_pair_i64));
        for edge in &edges {
            fol_rt_rec_insert(rec, edge.as_ptr() as *const u8);
            fol_rt_rec_insert(rec, edge.as_ptr() as *const u8);
        }
        assert_eq!(fol_rt_rec_stable_len(rec), 0);
        assert_eq!(fol_rt_rec_recent_len(rec), 0);
        assert_eq!(fol_rt_rec_contains(rec, edges[0].as_ptr() as *const u8), 0);

        let mut rounds = 0usize;
        while fol_rt_rec_advance(rec) != 0 {
            rounds += 1;
            let stable_len = fol_rt_rec_stable_len(rec);
            let recent_len = fol_rt_rec_recent_len(rec);
            assert_eq!(stable_len, ((rounds - 1) * 4) as i64);
            assert_eq!(recent_len, 4);

            let mut stable_rows = Vec::new();
            for i in 0..stable_len {
                let mut row = [0i64; 2];
                fol_rt_rec_stable_get_at(rec, i, row.as_mut_ptr() as *mut u8);
                assert_eq!(fol_rt_rec_stable_has(rec, row.as_ptr() as *const u8), 1);
                assert_eq!(fol_rt_rec_recent_has(rec, row.as_ptr() as *const u8), 0);
                assert_eq!(fol_rt_rec_contains(rec, row.as_ptr() as *const u8), 1);
                stable_rows.push(row);
            }
            assert!(stable_rows.windows(2).all(|w| w[0] < w[1]));

            for i in 0..recent_len {
                let mut row = [0i64; 2];
                fol_rt_rec_recent_get_at(rec, i, row.as_mut_ptr() as *mut u8);
                assert_eq!(fol_rt_rec_recent_has(rec, row.as_ptr() as *const u8), 1);
                assert_eq!(fol_rt_rec_stable_has(rec, row.as_ptr() as *const u8), 0);
                assert_eq!(fol_rt_rec_contains(rec, row.as_ptr() as *const u8), 1);
                fol_rt_rec_insert(rec, row.as_ptr() as *const u8);
                for edge in &edges {
                    if row[1] == edge[0] {
                        let derived = [row[0], edge[1]];
                        fol_rt_rec_insert(rec, derived.as_ptr() as *const u8);
                    }
                }
            }
        }
        assert_eq!(rounds, 4);
        assert_eq!(fol_rt_rec_stable_len(rec), 16);
        assert_eq!(fol_rt_rec_recent_len(rec), 0);

        extern "C" fn rec_stable_oob(ctx: *mut u8) {
            let mut row = [0i64; 2];
            fol_rt_rec_stable_get_at(ctx, 16, row.as_mut_ptr() as *mut u8);
        }
        extern "C" fn rec_recent_oob(ctx: *mut u8) {
            let mut row = [0i64; 2];
            fol_rt_rec_recent_get_at(ctx, 0, row.as_mut_ptr() as *mut u8);
        }
        assert_eq!(fol_rt_logic_attempt(rec_stable_oob, rec), 0);
        assert_eq!(fol_rt_logic_attempt(rec_recent_oob, rec), 0);

        let completed = fol_rt_rec_complete(rec);
        assert_eq!(fol_rt_rel_len(completed), 16);
        let mut expected = Vec::new();
        for x in 1..=4 {
            for y in 1..=4 {
                expected.push([x, y]);
            }
        }
        let mut actual = Vec::new();
        for i in 0..fol_rt_rel_len(completed) {
            let mut row = [0i64; 2];
            fol_rt_rel_get_at(completed, i, row.as_mut_ptr() as *mut u8);
            actual.push(row);
        }
        assert_eq!(actual, expected);
        fol_rt_rel_drop(completed);

        let early = fol_rt_rec_new(rs, ra, Some(cmp_pair_i64));
        fol_rt_rec_insert(early, edges[0].as_ptr() as *const u8);
        assert_eq!(fol_rt_rec_advance(early), 1);
        fol_rt_rec_insert(early, edges[1].as_ptr() as *const u8);
        let merged = fol_rt_rec_complete(early);
        assert_eq!(fol_rt_rel_len(merged), 2);
        fol_rt_rel_drop(merged);

        let dropped = fol_rt_rec_new(rs, ra, Some(cmp_pair_i64));
        fol_rt_rec_insert(dropped, edges[0].as_ptr() as *const u8);
        fol_rt_rec_drop(dropped);

        assert_eq!(fol_rt_rec_advance(std::ptr::null_mut()), 0);
        assert_eq!(
            fol_rt_rec_contains(std::ptr::null_mut(), std::ptr::null()),
            0
        );
        assert_eq!(
            fol_rt_rec_stable_has(std::ptr::null_mut(), std::ptr::null()),
            0
        );
        assert_eq!(
            fol_rt_rec_recent_has(std::ptr::null_mut(), std::ptr::null()),
            0
        );
        assert_eq!(fol_rt_rec_stable_len(std::ptr::null_mut()), 0);
        assert_eq!(fol_rt_rec_recent_len(std::ptr::null_mut()), 0);
        assert!(fol_rt_rec_complete(std::ptr::null_mut()).is_null());
        fol_rt_rec_insert(std::ptr::null_mut(), std::ptr::null());
        fol_rt_rec_drop(std::ptr::null_mut());
    }

    #[test]
    fn logic_relation_index_lookup_buckets_and_clear() {
        let ks = std::mem::size_of::<i64>() as u64;
        let ka = std::mem::align_of::<i64>() as u64;
        let rs = std::mem::size_of::<[i64; 2]>() as u64;
        let ra = std::mem::align_of::<[i64; 2]>() as u64;
        let idx = fol_rt_rel_index_new(ks, ka, Some(cmp_i64), rs, ra);

        let rows: [[i64; 2]; 4] = [[1, 10], [1, 20], [1, 30], [2, 40]];
        for row in &rows {
            fol_rt_rel_index_insert(
                idx,
                &row[0] as *const i64 as *const u8,
                row.as_ptr() as *const u8,
            );
        }

        let k1 = 1i64;
        let k2 = 2i64;
        let k9 = 9i64;
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k1 as *const i64 as *const u8),
            1
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k2 as *const i64 as *const u8),
            1
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k9 as *const i64 as *const u8),
            0
        );

        let mut bucket_len = -1i64;
        let bucket = fol_rt_rel_index_lookup(idx, &k1 as *const i64 as *const u8, &mut bucket_len);
        assert!(!bucket.is_null());
        assert_eq!(bucket_len, 3);

        let mut found = Vec::new();
        for pos in 0..bucket_len {
            let mut row = [0i64; 2];
            fol_rt_rel_bucket_get_at(bucket, pos, rs, row.as_mut_ptr() as *mut u8);
            found.push(row);
        }
        assert_eq!(found, vec![[1, 10], [1, 20], [1, 30]]);

        let bucket_no_len =
            fol_rt_rel_index_lookup(idx, &k2 as *const i64 as *const u8, std::ptr::null_mut());
        assert!(!bucket_no_len.is_null());
        let mut single = [0i64; 2];
        fol_rt_rel_bucket_get_at(bucket_no_len, 0, rs, single.as_mut_ptr() as *mut u8);
        assert_eq!(single, [2, 40]);

        bucket_len = 99;
        let missing = fol_rt_rel_index_lookup(idx, &k9 as *const i64 as *const u8, &mut bucket_len);
        assert!(missing.is_null());
        assert_eq!(bucket_len, 0);

        extern "C" fn bucket_oob(ctx: *mut u8) {
            let mut row = [0i64; 2];
            fol_rt_rel_bucket_get_at(
                ctx as *const u8,
                3,
                std::mem::size_of::<[i64; 2]>() as u64,
                row.as_mut_ptr() as *mut u8,
            );
        }
        extern "C" fn bucket_bad_size(ctx: *mut u8) {
            let mut row = 0i64;
            fol_rt_rel_bucket_get_at(
                ctx as *const u8,
                0,
                std::mem::size_of::<i64>() as u64,
                &mut row as *mut i64 as *mut u8,
            );
        }
        assert_eq!(fol_rt_logic_attempt(bucket_oob, bucket as *mut u8), 0);
        assert_eq!(fol_rt_logic_attempt(bucket_bad_size, bucket as *mut u8), 0);

        extern "C" fn insert_null_row(ctx: *mut u8) {
            let k = 7i64;
            fol_rt_rel_index_insert(ctx, &k as *const i64 as *const u8, std::ptr::null());
        }
        extern "C" fn insert_null_key(ctx: *mut u8) {
            let row = [7i64, 70];
            fol_rt_rel_index_insert(ctx, std::ptr::null(), row.as_ptr() as *const u8);
        }
        assert_eq!(fol_rt_logic_attempt(insert_null_row, idx), 0);
        assert_eq!(fol_rt_logic_attempt(insert_null_key, idx), 0);

        fol_rt_rel_index_clear(idx);
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k1 as *const i64 as *const u8),
            0
        );
        assert!(
            fol_rt_rel_index_lookup(idx, &k1 as *const i64 as *const u8, &mut bucket_len).is_null()
        );
        assert_eq!(bucket_len, 0);

        fol_rt_rel_index_insert(
            idx,
            &k9 as *const i64 as *const u8,
            [9i64, 90].as_ptr() as *const u8,
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k9 as *const i64 as *const u8),
            1
        );

        fol_rt_rel_index_drop(idx);

        assert_eq!(
            fol_rt_rel_index_contains(std::ptr::null_mut(), std::ptr::null()),
            0
        );
        bucket_len = 5;
        assert!(
            fol_rt_rel_index_lookup(std::ptr::null_mut(), std::ptr::null(), &mut bucket_len)
                .is_null()
        );
        assert_eq!(bucket_len, 0);
        fol_rt_rel_index_insert(std::ptr::null_mut(), std::ptr::null(), std::ptr::null());
        fol_rt_rel_index_clear(std::ptr::null_mut());
        fol_rt_rel_index_drop(std::ptr::null_mut());
    }

    #[test]
    fn logic_relation_i64_pair_specialized_storage_and_mixed_cmp() {
        let a = fol_rt_rel_new_i64_pair();
        let b = fol_rt_rel_new_i64_pair();
        assert_eq!(fol_rt_rel_len(a), 0);
        assert_eq!(fol_rt_rel_is_empty(a), 1);
        assert_eq!(fol_rt_rel_eq(a, b), 1);
        assert_eq!(fol_rt_rel_cmp(a, b), 0);

        let rows: [[i64; 2]; 5] = [[2, 10], [-1, 5], [2, -3], [0, 0], [-1, -2]];
        for row in &rows {
            assert_eq!(fol_rt_rel_add(a, row.as_ptr() as *const u8), 1);
        }
        assert_eq!(fol_rt_rel_add(a, rows[0].as_ptr() as *const u8), 0);
        assert_eq!(fol_rt_rel_len(a), 5);
        assert_eq!(fol_rt_rel_is_empty(a), 0);
        assert_eq!(fol_rt_rel_has(a, rows[2].as_ptr() as *const u8), 1);
        let absent = [99i64, -99];
        assert_eq!(fol_rt_rel_has(a, absent.as_ptr() as *const u8), 0);

        let read_all = |rel: *mut u8| -> Vec<[i64; 2]> {
            let n = fol_rt_rel_len(rel);
            (0..n)
                .map(|i| {
                    let mut out = [0i64; 2];
                    fol_rt_rel_get_at(rel, i, out.as_mut_ptr() as *mut u8);
                    out
                })
                .collect()
        };

        assert_eq!(
            read_all(a),
            vec![[-1, -2], [-1, 5], [0, 0], [2, -3], [2, 10]]
        );

        let extra = [1i64, 1];
        assert_eq!(fol_rt_rel_add(a, extra.as_ptr() as *const u8), 1);
        assert_eq!(
            read_all(a),
            vec![[-1, -2], [-1, 5], [0, 0], [1, 1], [2, -3], [2, 10]]
        );

        assert_eq!(fol_rt_rel_remove(a, extra.as_ptr() as *const u8), 1);
        assert_eq!(fol_rt_rel_remove(a, extra.as_ptr() as *const u8), 0);
        assert_eq!(
            read_all(a),
            vec![[-1, -2], [-1, 5], [0, 0], [2, -3], [2, 10]]
        );

        let cloned = fol_rt_rel_clone(a);
        assert_eq!(fol_rt_rel_eq(a, cloned), 1);
        assert_eq!(fol_rt_rel_cmp(a, cloned), 0);

        for row in rows.iter().rev() {
            assert_eq!(fol_rt_rel_add(b, row.as_ptr() as *const u8), 1);
        }
        assert_eq!(fol_rt_rel_eq(a, b), 1);
        assert_eq!(fol_rt_rel_cmp(a, b), 0);

        assert_eq!(fol_rt_rel_add(b, extra.as_ptr() as *const u8), 1);
        assert_eq!(fol_rt_rel_eq(a, b), 0);
        assert_eq!(fol_rt_rel_eq(b, a), 0);
        assert_eq!(fol_rt_rel_cmp(a, b), 1);
        assert_eq!(fol_rt_rel_cmp(b, a), -1);

        let generic = fol_rt_rel_new(
            std::mem::size_of::<[i64; 2]>() as u64,
            std::mem::align_of::<[i64; 2]>() as u64,
            Some(cmp_pair_i64),
        );
        for row in &rows {
            assert_eq!(fol_rt_rel_add(generic, row.as_ptr() as *const u8), 1);
        }
        assert_eq!(fol_rt_rel_eq(generic, a), 0);
        assert_eq!(fol_rt_rel_eq(a, generic), 0);
        assert_eq!(fol_rt_rel_cmp(generic, a), -1);
        assert_eq!(fol_rt_rel_cmp(a, generic), 1);

        extern "C" fn i64_pair_oob_pos(ctx: *mut u8) {
            let mut out = [0i64; 2];
            fol_rt_rel_get_at(ctx, 5, out.as_mut_ptr() as *mut u8);
        }
        extern "C" fn i64_pair_oob_neg(ctx: *mut u8) {
            let mut out = [0i64; 2];
            fol_rt_rel_get_at(ctx, -1, out.as_mut_ptr() as *mut u8);
        }
        extern "C" fn i64_pair_null_add(ctx: *mut u8) {
            fol_rt_rel_add(ctx, std::ptr::null());
        }
        assert_eq!(fol_rt_logic_attempt(i64_pair_oob_pos, a), 0);
        assert_eq!(fol_rt_logic_attempt(i64_pair_oob_neg, a), 0);
        assert_eq!(fol_rt_logic_attempt(i64_pair_null_add, a), 0);

        fol_rt_rel_drop(generic);
        fol_rt_rel_drop(cloned);
        fol_rt_rel_drop(b);
        fol_rt_rel_drop(a);
    }

    #[test]
    fn logic_recursive_i64_pair_transitive_closure_and_complete() {
        let edges: [[i64; 2]; 4] = [[1, 2], [2, 3], [3, 4], [4, 1]];
        let rec = fol_rt_rec_new_i64_pair();
        for edge in &edges {
            fol_rt_rec_insert(rec, edge.as_ptr() as *const u8);
            fol_rt_rec_insert(rec, edge.as_ptr() as *const u8);
        }
        assert_eq!(fol_rt_rec_stable_len(rec), 0);
        assert_eq!(fol_rt_rec_recent_len(rec), 0);
        assert_eq!(fol_rt_rec_contains(rec, edges[0].as_ptr() as *const u8), 0);

        let mut rounds = 0usize;
        while fol_rt_rec_advance(rec) != 0 {
            rounds += 1;
            let stable_len = fol_rt_rec_stable_len(rec);
            let recent_len = fol_rt_rec_recent_len(rec);
            assert_eq!(stable_len, ((rounds - 1) * 4) as i64);
            assert_eq!(recent_len, 4);

            for i in 0..stable_len {
                let mut row = [0i64; 2];
                fol_rt_rec_stable_get_at(rec, i, row.as_mut_ptr() as *mut u8);
                assert_eq!(fol_rt_rec_stable_has(rec, row.as_ptr() as *const u8), 1);
                assert_eq!(fol_rt_rec_recent_has(rec, row.as_ptr() as *const u8), 0);
                assert_eq!(fol_rt_rec_contains(rec, row.as_ptr() as *const u8), 1);
            }

            for i in 0..recent_len {
                let mut row = [0i64; 2];
                fol_rt_rec_recent_get_at(rec, i, row.as_mut_ptr() as *mut u8);
                assert_eq!(fol_rt_rec_recent_has(rec, row.as_ptr() as *const u8), 1);
                assert_eq!(fol_rt_rec_stable_has(rec, row.as_ptr() as *const u8), 0);
                assert_eq!(fol_rt_rec_contains(rec, row.as_ptr() as *const u8), 1);
                fol_rt_rec_insert(rec, row.as_ptr() as *const u8);
                for edge in &edges {
                    if row[1] == edge[0] {
                        let derived = [row[0], edge[1]];
                        fol_rt_rec_insert(rec, derived.as_ptr() as *const u8);
                    }
                }
            }
        }
        assert_eq!(rounds, 4);
        assert_eq!(fol_rt_rec_stable_len(rec), 16);
        assert_eq!(fol_rt_rec_recent_len(rec), 0);

        let completed = fol_rt_rec_complete(rec);
        assert_eq!(fol_rt_rel_len(completed), 16);

        let expected_rel = fol_rt_rel_new_i64_pair();
        let mut expected = Vec::new();
        for x in 1..=4 {
            for y in 1..=4 {
                let row = [x, y];
                expected.push(row);
                fol_rt_rel_add(expected_rel, row.as_ptr() as *const u8);
            }
        }
        assert_eq!(fol_rt_rel_eq(completed, expected_rel), 1);
        assert_eq!(fol_rt_rel_cmp(completed, expected_rel), 0);

        let mut actual = Vec::new();
        for i in 0..fol_rt_rel_len(completed) {
            let mut row = [0i64; 2];
            fol_rt_rel_get_at(completed, i, row.as_mut_ptr() as *mut u8);
            actual.push(row);
        }
        assert_eq!(actual, expected);
        fol_rt_rel_drop(expected_rel);
        fol_rt_rel_drop(completed);

        let early = fol_rt_rec_new_i64_pair();
        fol_rt_rec_insert(early, edges[0].as_ptr() as *const u8);
        assert_eq!(fol_rt_rec_advance(early), 1);
        fol_rt_rec_insert(early, edges[1].as_ptr() as *const u8);
        let merged = fol_rt_rec_complete(early);
        assert_eq!(fol_rt_rel_len(merged), 2);
        fol_rt_rel_drop(merged);

        let dropped = fol_rt_rec_new_i64_pair();
        fol_rt_rec_insert(dropped, edges[0].as_ptr() as *const u8);
        fol_rt_rec_drop(dropped);
    }

    #[test]
    fn logic_relation_index_i64_key_lookup_clear_and_null_checks() {
        let rs = std::mem::size_of::<[i64; 2]>() as u64;
        let ra = std::mem::align_of::<[i64; 2]>() as u64;
        let idx = fol_rt_rel_index_new_i64_key(rs, ra);

        let rows: [[i64; 2]; 4] = [[1, 10], [1, 20], [1, 30], [-2, 40]];
        for row in &rows {
            fol_rt_rel_index_insert(
                idx,
                &row[0] as *const i64 as *const u8,
                row.as_ptr() as *const u8,
            );
        }

        let k1 = 1i64;
        let k2 = -2i64;
        let k9 = 9i64;
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k1 as *const i64 as *const u8),
            1
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k2 as *const i64 as *const u8),
            1
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k9 as *const i64 as *const u8),
            0
        );

        let mut bucket_len = -1i64;
        let bucket = fol_rt_rel_index_lookup(idx, &k1 as *const i64 as *const u8, &mut bucket_len);
        assert!(!bucket.is_null());
        assert_eq!(bucket_len, 3);

        let mut found = Vec::new();
        for pos in 0..bucket_len {
            let mut row = [0i64; 2];
            fol_rt_rel_bucket_get_at(bucket, pos, rs, row.as_mut_ptr() as *mut u8);
            found.push(row);
        }
        assert_eq!(found, vec![[1, 10], [1, 20], [1, 30]]);

        extern "C" fn insert_null_row_i64(ctx: *mut u8) {
            let k = 7i64;
            fol_rt_rel_index_insert(ctx, &k as *const i64 as *const u8, std::ptr::null());
        }
        extern "C" fn insert_null_key_i64(ctx: *mut u8) {
            let row = [7i64, 70];
            fol_rt_rel_index_insert(ctx, std::ptr::null(), row.as_ptr() as *const u8);
        }
        assert_eq!(fol_rt_logic_attempt(insert_null_row_i64, idx), 0);
        assert_eq!(fol_rt_logic_attempt(insert_null_key_i64, idx), 0);
        let k7 = 7i64;
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k7 as *const i64 as *const u8),
            0
        );

        fol_rt_rel_index_clear(idx);
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k1 as *const i64 as *const u8),
            0
        );
        assert!(
            fol_rt_rel_index_lookup(idx, &k1 as *const i64 as *const u8, &mut bucket_len).is_null()
        );
        assert_eq!(bucket_len, 0);

        fol_rt_rel_index_insert(
            idx,
            &k9 as *const i64 as *const u8,
            [9i64, 90].as_ptr() as *const u8,
        );
        assert_eq!(
            fol_rt_rel_index_contains(idx, &k9 as *const i64 as *const u8),
            1
        );

        fol_rt_rel_index_drop(idx);
    }

    #[test]
    fn logic_once_cache_reentrant_multithreaded_and_fault_safe() {
        static SLOT_A: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
        static SLOT_B: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
        static INIT_A_COUNT: AtomicU64 = AtomicU64::new(0);
        static INIT_B_COUNT: AtomicU64 = AtomicU64::new(0);

        extern "C" fn init_b() -> *mut u8 {
            INIT_B_COUNT.fetch_add(1, AtomicOrdering::SeqCst);
            let rel = fol_rt_rel_new(
                std::mem::size_of::<i64>() as u64,
                std::mem::align_of::<i64>() as u64,
                Some(cmp_i64),
            );
            let v = 7i64;
            fol_rt_rel_add(rel, &v as *const i64 as *const u8);
            rel
        }

        extern "C" fn init_a() -> *mut u8 {
            INIT_A_COUNT.fetch_add(1, AtomicOrdering::SeqCst);
            let b_ptr = fol_rt_logic_once_get_or_init(SLOT_B.as_ptr() as *mut u8, init_b);
            let mut b_val = 0i64;
            fol_rt_rel_get_at(b_ptr, 0, &mut b_val as *mut i64 as *mut u8);
            let rel = fol_rt_rel_new(
                std::mem::size_of::<i64>() as u64,
                std::mem::align_of::<i64>() as u64,
                Some(cmp_i64),
            );
            let derived = b_val * 6;
            fol_rt_rel_add(rel, &derived as *const i64 as *const u8);
            rel
        }

        let ptr_a1 = fol_rt_logic_once_get_or_init(SLOT_A.as_ptr() as *mut u8, init_a);
        let ptr_a2 = fol_rt_logic_once_get_or_init(SLOT_A.as_ptr() as *mut u8, init_a);
        let ptr_b = fol_rt_logic_once_get_or_init(SLOT_B.as_ptr() as *mut u8, init_b);
        assert_eq!(ptr_a1, ptr_a2);
        assert_eq!(INIT_A_COUNT.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(INIT_B_COUNT.load(AtomicOrdering::SeqCst), 1);
        let mut out = 0i64;
        fol_rt_rel_get_at(ptr_a1, 0, &mut out as *mut i64 as *mut u8);
        assert_eq!(out, 42);
        fol_rt_rel_drop(ptr_a1);
        fol_rt_rel_drop(ptr_b);

        static RACE_SLOT: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
        static RACE_INIT_COUNT: AtomicU64 = AtomicU64::new(0);

        extern "C" fn race_init() -> *mut u8 {
            RACE_INIT_COUNT.fetch_add(1, AtomicOrdering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(15));
            let rel = fol_rt_rel_new(
                std::mem::size_of::<i64>() as u64,
                std::mem::align_of::<i64>() as u64,
                Some(cmp_i64),
            );
            let v = 123i64;
            fol_rt_rel_add(rel, &v as *const i64 as *const u8);
            rel
        }

        let barrier = Arc::new(std::sync::Barrier::new(4));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let b = Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                b.wait();
                fol_rt_logic_once_get_or_init(RACE_SLOT.as_ptr() as *mut u8, race_init) as usize
            }));
        }
        let results: Vec<usize> = threads
            .into_iter()
            .map(|h| h.join().expect("thread"))
            .collect();
        assert_eq!(RACE_INIT_COUNT.load(AtomicOrdering::SeqCst), 1);
        assert_ne!(results[0], 0);
        assert!(results.iter().all(|&p| p == results[0]));
        fol_rt_rel_drop(results[0] as *mut u8);

        static RECOVER_SLOT: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

        extern "C" fn failing_init() -> *mut u8 {
            fol_rt_panic_div_zero();
        }
        extern "C" fn invoke_failing_once(_ctx: *mut u8) {
            let _ = fol_rt_logic_once_get_or_init(RECOVER_SLOT.as_ptr() as *mut u8, failing_init);
        }
        extern "C" fn succeeding_init() -> *mut u8 {
            fol_rt_rel_new(
                std::mem::size_of::<i64>() as u64,
                std::mem::align_of::<i64>() as u64,
                Some(cmp_i64),
            )
        }

        assert_eq!(
            fol_rt_logic_attempt(invoke_failing_once, std::ptr::null_mut()),
            0
        );
        let recovered =
            fol_rt_logic_once_get_or_init(RECOVER_SLOT.as_ptr() as *mut u8, succeeding_init);
        assert!(!recovered.is_null());
        fol_rt_rel_drop(recovered);

        static CORRUPT_SLOT: [AtomicU64; 2] = [AtomicU64::new(99), AtomicU64::new(0)];
        extern "C" fn invoke_corrupt_once(_ctx: *mut u8) {
            let _ =
                fol_rt_logic_once_get_or_init(CORRUPT_SLOT.as_ptr() as *mut u8, succeeding_init);
        }
        assert_eq!(
            fol_rt_logic_attempt(invoke_corrupt_once, std::ptr::null_mut()),
            0
        );
    }

    fn empty_c_vec() -> FolCVec {
        FolCVec {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn read_c_vec_i64(vec: FolCVec) -> Vec<i64> {
        unsafe { slice_from_c_vec::<i64>(&vec).to_vec() }
    }

    fn read_c_vec_u8(vec: FolCVec) -> Vec<u8> {
        unsafe { slice_from_c_vec::<u8>(&vec).to_vec() }
    }

    fn read_c_vec_str(vec: FolCVec) -> Vec<String> {
        unsafe { slice_from_c_vec::<FolCStr>(&vec) }
            .iter()
            .map(|item| read_c_str(*item))
            .collect()
    }

    fn make_c_vec_str(items: &[&str]) -> FolCVec {
        let mut out = empty_c_vec();
        let raw: Vec<FolCStr> = items
            .iter()
            .map(|s| FolCStr {
                ptr: s.as_ptr(),
                len: s.len() as u64,
            })
            .collect();
        write_c_vec_from_slice(&mut out, &raw);
        out
    }

    #[test]
    fn hosted_atomics_time_env_and_diagnostics_roundtrip() {
        let h = fol_rt_atomic_new(10);
        assert!(h > 0);
        assert_eq!(fol_rt_atomic_load(h), 10);
        assert_eq!(fol_rt_atomic_store(h, 25), 0);
        assert_eq!(fol_rt_atomic_load(h), 25);
        assert_eq!(fol_rt_atomic_add(h, 5), 25);
        assert_eq!(fol_rt_atomic_load(h), 30);
        assert_eq!(fol_rt_atomic_cas(h, 99, 100), 30);
        assert_eq!(fol_rt_atomic_cas(h, 30, 42), 30);
        assert_eq!(fol_rt_atomic_load(h), 42);

        let millis = 1_700_000_000_123i64;
        let mut parts = empty_c_vec();
        fol_rt_time_parts(millis, &mut parts);
        let p = read_c_vec_i64(parts);
        assert_eq!(p.len(), 9);
        assert_eq!(p[0], 2023);
        assert_eq!(p[6], 123);
        assert_eq!(fol_rt_time_from_parts(&parts), millis);

        let tz = fol_rt_tz_offset_sec(1_700_000_000);
        assert!((-12 * 3600..=14 * 3600).contains(&tz));

        let mut env = empty_c_vec();
        fol_rt_env_vars(&mut env);
        let vars = read_c_vec_str(env);
        assert!(!vars.is_empty());
        assert!(vars.iter().all(|entry| entry.contains('=')));

        let missing = "/nonexistent/fol/c_abi/os_error_probe";
        let mut ignored = empty_c_str();
        assert_eq!(
            fol_rt_read_file(missing.as_ptr(), missing.len() as u64, &mut ignored),
            0
        );
        assert_eq!(fol_rt_os_error_kind(), 1);
        let mut err_msg = empty_c_str();
        fol_rt_os_error(&mut err_msg);
        assert!(!read_c_str(err_msg).is_empty());

        let mut bt = empty_c_str();
        fol_rt_backtrace(&mut bt);
        assert!(!read_c_str(bt).is_empty());
    }

    #[test]
    fn hosted_filesystem_handles_and_posix_fs_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "fol_c_abi_fs_{}_{}",
            std::process::id(),
            crate::std::mono_ns()
        ));
        let dir_str = dir.to_string_lossy().into_owned();
        assert_eq!(fol_rt_make_dir(dir_str.as_ptr(), dir_str.len() as u64), 0);

        let mut tmp_in = empty_c_str();
        let prefix = "probe-";
        fol_rt_temp_file_in(
            dir_str.as_ptr(),
            dir_str.len() as u64,
            prefix.as_ptr(),
            prefix.len() as u64,
            &mut tmp_in,
        );
        let file_path = read_c_str(tmp_in);
        assert!(!file_path.is_empty());

        let h = fol_rt_file_open(file_path.as_ptr(), file_path.len() as u64, 3);
        assert!(h > 0);
        let mut payload = empty_c_vec();
        write_c_vec_from_slice(&mut payload, b"abcdef");
        assert_eq!(fol_rt_file_write(h, &payload), 6);
        assert_eq!(fol_rt_file_flush(h), 0);
        assert_eq!(fol_rt_file_seek(h, 2, 0), 2);
        let mut read_buf = empty_c_vec();
        fol_rt_file_read(h, 4, &mut read_buf);
        assert_eq!(read_c_vec_u8(read_buf), b"cdef");

        let mut fstat = empty_c_vec();
        fol_rt_fd_stat(h, &mut fstat);
        let fs_vals = read_c_vec_i64(fstat);
        assert_eq!(fs_vals.len(), 13);
        assert_eq!(fs_vals[7], 6);

        let mut pwrite_buf = empty_c_vec();
        write_c_vec_from_slice(&mut pwrite_buf, b"XY");
        assert_eq!(fol_rt_file_pwrite(h, 1, &pwrite_buf), 2);
        let mut pread_buf = empty_c_vec();
        fol_rt_file_pread(h, 0, 6, &mut pread_buf);
        assert_eq!(read_c_vec_u8(pread_buf), b"aXYdef");
        assert_eq!(fol_rt_file_close(h), 0);

        let mut pstat = empty_c_vec();
        fol_rt_file_stat(file_path.as_ptr(), file_path.len() as u64, 1, &mut pstat);
        assert_eq!(read_c_vec_i64(pstat)[7], 6);

        let mut resolved = empty_c_str();
        fol_rt_realpath(file_path.as_ptr(), file_path.len() as u64, &mut resolved);
        assert!(!read_c_str(resolved).is_empty());

        let link_path = dir.join("sym.lnk").to_string_lossy().into_owned();
        assert_eq!(
            fol_rt_make_symlink(
                file_path.as_ptr(),
                file_path.len() as u64,
                link_path.as_ptr(),
                link_path.len() as u64,
            ),
            0
        );
        assert_eq!(
            fol_rt_file_is_link(link_path.as_ptr(), link_path.len() as u64),
            1
        );
        let mut link_target = empty_c_str();
        fol_rt_read_link(link_path.as_ptr(), link_path.len() as u64, &mut link_target);
        assert_eq!(read_c_str(link_target), file_path);

        let mut entries = empty_c_vec();
        fol_rt_dir_entries(dir_str.as_ptr(), dir_str.len() as u64, &mut entries);
        assert_eq!(read_c_vec_str(entries).len(), 2);

        let mut listed = empty_c_str();
        fol_rt_dir_list(dir_str.as_ptr(), dir_str.len() as u64, &mut listed);
        assert!(read_c_str(listed).contains("sym.lnk"));

        let mut tmp_global = empty_c_str();
        fol_rt_temp_file(prefix.as_ptr(), prefix.len() as u64, &mut tmp_global);
        let global_path = read_c_str(tmp_global);
        assert!(!global_path.is_empty());
        assert_eq!(
            fol_rt_remove_file(global_path.as_ptr(), global_path.len() as u64),
            0
        );

        let mut vfs = empty_c_vec();
        fol_rt_fs_statvfs(dir_str.as_ptr(), dir_str.len() as u64, &mut vfs);
        assert_eq!(read_c_vec_i64(vfs).len(), 8);

        assert_eq!(
            fol_rt_remove_dir_all(dir_str.as_ptr(), dir_str.len() as u64),
            0
        );
    }

    #[test]
    fn hosted_pipes_subprocesses_eventfd_and_epoll_roundtrip() {
        let mut pipe = empty_c_vec();
        fol_rt_pipe_open(&mut pipe);
        let fds = read_c_vec_i64(pipe);
        assert_eq!(fds.len(), 2);
        let (pr, pw) = (fds[0], fds[1]);
        assert!(pr > 0 && pw > 0);

        let mut msg = empty_c_vec();
        write_c_vec_from_slice(&mut msg, b"ping");
        assert_eq!(fol_rt_fd_write(pw, &msg), 4);

        let mut poll_fds = empty_c_vec();
        let mut poll_evs = empty_c_vec();
        write_c_vec_from_slice(&mut poll_fds, &[pr]);
        write_c_vec_from_slice(&mut poll_evs, &[1i64]);
        let mut ready = empty_c_vec();
        fol_rt_fd_poll(&poll_fds, &poll_evs, 1000, &mut ready);
        assert_eq!(read_c_vec_i64(ready), vec![pr, 1]);

        let mut out_bytes = empty_c_vec();
        fol_rt_fd_read(pr, 4, &mut out_bytes);
        assert_eq!(read_c_vec_u8(out_bytes), b"ping");
        assert_eq!(fol_rt_fd_close(pr), 0);
        assert_eq!(fol_rt_fd_close(pw), 0);

        let sh = "/bin/sh";
        let cap_args = make_c_vec_str(&["-c", "printf hello"]);
        let mut cap_out = empty_c_vec();
        fol_rt_run_capture(sh.as_ptr(), sh.len() as u64, &cap_args, &mut cap_out);
        let cap_res = read_c_vec_str(cap_out);
        assert_eq!(cap_res, vec!["0", "hello", ""]);

        let cat_args = make_c_vec_str(&["-c", "IFS= read -r line; printf '%s' \"$line\""]);
        let stdin_data = "via-stdin\n";
        let mut input_out = empty_c_vec();
        fol_rt_run_input(
            sh.as_ptr(),
            sh.len() as u64,
            &cat_args,
            stdin_data.as_ptr(),
            stdin_data.len() as u64,
            &mut input_out,
        );
        assert_eq!(read_c_vec_str(input_out), vec!["0", "via-stdin", ""]);

        let ev = fol_rt_eventfd_open(0);
        assert!(ev > 0);
        assert_eq!(fol_rt_eventfd_signal(ev, 3), 0);
        let ep = fol_rt_epoll_open();
        assert!(ep > 0);
        assert_eq!(fol_rt_epoll_ctl(ep, 1, ev, 1), 0);
        let mut ep_ready = empty_c_vec();
        fol_rt_epoll_wait(ep, 4, 1000, &mut ep_ready);
        assert_eq!(read_c_vec_i64(ep_ready), vec![ev, 1]);
        assert_eq!(fol_rt_eventfd_read(ev), 3);
        assert_eq!(fol_rt_fd_close(ep), 0);
        assert_eq!(fol_rt_fd_close(ev), 0);
    }

    #[test]
    fn hosted_unix_socketpair_mmap_and_sys_info_roundtrip() {
        let mut pair = empty_c_vec();
        fol_rt_unix_socketpair(1, &mut pair);
        let sp = read_c_vec_i64(pair);
        assert_eq!(sp.len(), 2);
        let (sa, sb) = (sp[0], sp[1]);
        assert!(sa > 0 && sb > 0);

        let mut payload = empty_c_vec();
        write_c_vec_from_slice(&mut payload, b"unix!");
        assert_eq!(fol_rt_fd_write(sa, &payload), 5);
        let mut recv = empty_c_vec();
        fol_rt_fd_read(sb, 5, &mut recv);
        assert_eq!(read_c_vec_u8(recv), b"unix!");

        let mut cred = empty_c_vec();
        fol_rt_unix_peer_cred(sa, &mut cred);
        let cred_vals = read_c_vec_i64(cred);
        assert_eq!(cred_vals.len(), 3);
        assert_eq!(cred_vals[0], fol_rt_process_id());
        assert_eq!(fol_rt_fd_close(sa), 0);
        assert_eq!(fol_rt_fd_close(sb), 0);

        let name = "c_abi_mem";
        let mem = fol_rt_memfd_create(name.as_ptr(), name.len() as u64, 64);
        assert!(mem > 0);
        let map = fol_rt_mmap_open(mem, 0, 64, 3, 1);
        assert!(map > 0);
        assert_eq!(fol_rt_mmap_len(map), 64);
        assert_eq!(fol_rt_mmap_write_u32(map, 4, 0x1234_5678), 0);
        assert_eq!(fol_rt_mmap_read_u32(map, 4), 0x1234_5678);
        assert_eq!(fol_rt_mmap_close(map), 0);
        assert_eq!(fol_rt_fd_close(mem), 0);

        let mut uname = empty_c_vec();
        fol_rt_sys_uname(&mut uname);
        let u = read_c_vec_str(uname);
        assert_eq!(u.len(), 5);
        assert_eq!(u[0], "Linux");

        let mut host = empty_c_str();
        fol_rt_sys_hostname(&mut host);
        assert!(!read_c_str(host).is_empty());

        assert!(fol_rt_sys_conf(1) >= 4096);
        assert!(fol_rt_process_ppid() > 0);

        let mut ids = empty_c_vec();
        fol_rt_process_ids(&mut ids);
        assert_eq!(read_c_vec_i64(ids).len(), 4);
    }

    #[test]
    fn hosted_tcp_loopback_roundtrip() {
        let bind_addr = "127.0.0.1:0";
        let listener = fol_rt_tcp_listen(bind_addr.as_ptr(), bind_addr.len() as u64);
        assert!(listener > 0);

        let mut local = empty_c_str();
        fol_rt_tcp_local_addr(listener, &mut local);
        let addr = read_c_str(local);
        assert!(addr.starts_with("127.0.0.1:"));

        let addr_for_client = addr.clone();
        let client_thread = std::thread::spawn(move || {
            let client = fol_rt_tcp_connect(addr_for_client.as_ptr(), addr_for_client.len() as u64);
            assert!(client > 0);
            let msg = "hello-tcp";
            assert_eq!(fol_rt_tcp_write(client, msg.as_ptr(), msg.len() as u64), 0);
            let mut reply = empty_c_str();
            fol_rt_tcp_read(client, &mut reply);
            assert_eq!(read_c_str(reply), "ack-tcp");
            assert_eq!(fol_rt_tcp_close(client), 0);
        });

        let server = fol_rt_tcp_accept(listener);
        assert!(server > 0);
        let mut received = empty_c_str();
        fol_rt_tcp_read(server, &mut received);
        assert_eq!(read_c_str(received), "hello-tcp");
        let ack = "ack-tcp";
        assert_eq!(fol_rt_tcp_write(server, ack.as_ptr(), ack.len() as u64), 0);
        assert_eq!(fol_rt_tcp_close(server), 0);
        assert_eq!(fol_rt_tcp_close(listener), 0);
        client_thread.join().expect("tcp client thread");
    }

    #[test]
    fn foreign_cstr_marshaling_roundtrip_and_traps() {
        let src = "hello-ffi-π";
        let cstr = fol_rt_cstr_new(src.as_ptr(), src.len() as u64);
        assert!(!cstr.is_null());
        unsafe {
            assert_eq!(*cstr.add(src.len()), 0);
            assert_eq!(CStr::from_ptr(cstr as *const c_char).to_str().unwrap(), src);
        }

        let mut out = empty_c_str();
        fol_rt_str_from_cstr(cstr as *const u8, &mut out);
        assert_eq!(read_c_str(out), src);
        fol_rt_str_from_cstr(cstr as *const u8, std::ptr::null_mut());
        fol_rt_cstr_validate(src.as_ptr(), src.len() as u64);
        fol_rt_cstr_validate(std::ptr::null(), 0);
        fol_rt_cstr_free(cstr, src.len() as u64);

        let empty_cstr = fol_rt_cstr_new(std::ptr::null(), 0);
        assert!(!empty_cstr.is_null());
        unsafe {
            assert_eq!(*empty_cstr, 0);
        }
        let mut empty_out = empty_c_str();
        fol_rt_str_from_cstr(empty_cstr as *const u8, &mut empty_out);
        assert_eq!(read_c_str(empty_out), "");
        fol_rt_cstr_free(empty_cstr, 0);

        let mut null_out = empty_c_str();
        fol_rt_str_from_cstr(std::ptr::null(), &mut null_out);
        assert_eq!(read_c_str(null_out), "");

        let invalid_utf8: [u8; 4] = [b'a', 0xff, b'z', 0];
        let mut lossy_out = empty_c_str();
        fol_rt_str_from_cstr(invalid_utf8.as_ptr(), &mut lossy_out);
        assert_eq!(read_c_str(lossy_out), "a\u{fffd}z");

        extern "C" fn trigger_interior_nul(_ctx: *mut u8) {
            let bad = b"abc\0def";
            let _ = fol_rt_cstr_new(bad.as_ptr(), bad.len() as u64);
        }
        extern "C" fn trigger_validate_interior_nul(_ctx: *mut u8) {
            let bad = b"xy\0z";
            fol_rt_cstr_validate(bad.as_ptr(), bad.len() as u64);
        }
        extern "C" fn trigger_validate_null_ptr(_ctx: *mut u8) {
            fol_rt_cstr_validate(std::ptr::null(), 3);
        }
        extern "C" fn trigger_null_handle(_ctx: *mut u8) {
            fol_rt_panic_null_foreign_handle();
        }
        assert_eq!(
            fol_rt_logic_attempt(trigger_interior_nul, std::ptr::null_mut()),
            0
        );
        assert_eq!(
            fol_rt_logic_attempt(trigger_validate_interior_nul, std::ptr::null_mut()),
            0
        );
        assert_eq!(
            fol_rt_logic_attempt(trigger_validate_null_ptr, std::ptr::null_mut()),
            0
        );
        assert_eq!(
            fol_rt_logic_attempt(trigger_null_handle, std::ptr::null_mut()),
            0
        );
    }

    #[test]
    fn fast_string_paths_match_runtime_across_edge_cases() {
        let ascii_long =
            "  \t\n\x0b\x0c\rThe Quick Brown Fox Jumps Over 1234567890 Lazy Dogs! \x0b\t\n ";
        let ascii_controls: Vec<u8> = (0u8..=127u8).collect();
        let invalid_utf8: &[u8] = &[b' ', b'a', 0xff, b'B', 0xfe, b' '];
        let unicode_cases: &[&[u8]] = &[
            b"",
            b"a",
            b"hello world",
            ascii_long.as_bytes(),
            &ascii_controls,
            "   \u{00a0}héllo ß İ 日本\u{2003}\t".as_bytes(),
            "e\u{0301} ﬁle Ａ \u{AC01}".as_bytes(),
            invalid_utf8,
        ];

        for b in 0u8..128u8 {
            assert_eq!(
                is_ascii_unicode_whitespace(b),
                char::from(b).is_whitespace(),
                "ascii byte {b:#x}"
            );
        }

        for &raw in unicode_cases {
            let lossy = String::from_utf8_lossy(raw);
            let ref_s = lossy.as_ref();

            assert_eq!(
                fol_rt_str_char_len(raw.as_ptr(), raw.len() as u64),
                crate::std::str_char_len(ref_s)
            );
            assert_eq!(
                fol_rt_str_width(raw.as_ptr(), raw.len() as u64),
                crate::std::str_width(ref_s)
            );

            let mut out = empty_c_str();
            fol_rt_str_trim(raw.as_ptr(), raw.len() as u64, &mut out);
            assert_eq!(read_c_str(out), crate::std::str_trim(ref_s).as_str());

            fol_rt_str_upper(raw.as_ptr(), raw.len() as u64, &mut out);
            assert_eq!(read_c_str(out), crate::std::str_upper(ref_s).as_str());

            fol_rt_str_lower(raw.as_ptr(), raw.len() as u64, &mut out);
            assert_eq!(read_c_str(out), crate::std::str_lower(ref_s).as_str());

            for form in -1..=4 {
                fol_rt_str_normalize(raw.as_ptr(), raw.len() as u64, form, &mut out);
                assert_eq!(
                    read_c_str(out),
                    crate::std::str_normalize(ref_s, form).as_str(),
                    "normalize form={form}"
                );
                assert_eq!(
                    fol_rt_str_is_normalized(raw.as_ptr(), raw.len() as u64, form),
                    u8::from(crate::std::str_is_normalized(ref_s, form)),
                    "is_normalized form={form}"
                );
            }

            for start in [-2, 0, 1, 3, 10, 999] {
                for count in [-1, 0, 1, 5, 999] {
                    fol_rt_str_sub(raw.as_ptr(), raw.len() as u64, start, count, &mut out);
                    assert_eq!(
                        read_c_str(out),
                        crate::std::str_sub(ref_s, start, count).as_str()
                    );
                }
            }

            for idx in [-1, 0, 1, 2, ref_s.len() as i64, ref_s.len() as i64 + 1] {
                assert_eq!(
                    fol_rt_str_char_index(raw.as_ptr(), raw.len() as u64, idx),
                    crate::std::str_char_index(ref_s, idx)
                );
            }
        }

        // Verify str_find, str_find_from, and str_replace edge cases.
        let hay = "alpha-beta-gamma-beta-delta-0123456789abcdefghijklmnopqrstuvwxyz";
        for needle in ["", "a", "beta", "xyz", "0123456789abcdef"] {
            assert_eq!(
                fol_rt_str_find(
                    hay.as_ptr(),
                    hay.len() as u64,
                    needle.as_ptr(),
                    needle.len() as u64
                ),
                crate::std::str_find(hay, needle)
            );
            for start in [-1, 0, 6, 7, 17, hay.len() as i64, hay.len() as i64 + 1] {
                assert_eq!(
                    fol_rt_str_find_from(
                        hay.as_ptr(),
                        hay.len() as u64,
                        needle.as_ptr(),
                        needle.len() as u64,
                        start
                    ),
                    crate::std::str_find_from(hay, needle, start)
                );
            }
            for repl in ["", "Z", "BETA", "LONGER_REPLACEMENT"] {
                let mut out = empty_c_str();
                fol_rt_str_replace(
                    hay.as_ptr(),
                    hay.len() as u64,
                    needle.as_ptr(),
                    needle.len() as u64,
                    repl.as_ptr(),
                    repl.len() as u64,
                    &mut out,
                );
                assert_eq!(
                    read_c_str(out),
                    crate::std::str_replace(hay, needle, repl).as_str()
                );
            }
        }

        // Verify int_to_str across boundary and multi-digit values.
        for v in [
            i64::MIN,
            i64::MIN + 1,
            -100_000,
            -100,
            -99,
            -10,
            -9,
            -1,
            0,
            1,
            9,
            10,
            99,
            100,
            100_000,
            i64::MAX - 1,
            i64::MAX,
        ] {
            let mut out = empty_c_str();
            fol_rt_int_to_str(v, &mut out);
            assert_eq!(read_c_str(out), crate::std::int_to_str(v).as_str());
        }

        // Verify bump chunk rollover, large (>4096B) allocations, and cross-thread survival.
        let large = "AbCdEfGh".repeat(700);
        let mut large_up = empty_c_str();
        fol_rt_str_upper(large.as_ptr(), large.len() as u64, &mut large_up);
        assert_eq!(read_c_str(large_up), large.to_ascii_uppercase());

        let mut bumped = Vec::new();
        for i in 0..1000i64 {
            let mut s = empty_c_str();
            let base = "hello world 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
            fol_rt_str_upper(base.as_ptr(), base.len() as u64, &mut s);
            bumped.push(s);
            let mut n = empty_c_str();
            fol_rt_int_to_str(i, &mut n);
            bumped.push(n);
        }
        assert_eq!(
            read_c_str(bumped[0]),
            "HELLO WORLD 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMNOPQRSTUVWXYZ"
        );
        assert_eq!(read_c_str(bumped[1]), "0");
        assert_eq!(read_c_str(*bumped.last().unwrap()), "999");

        let from_worker = std::thread::spawn(|| {
            let mut out = empty_c_str();
            fol_rt_int_to_str(42_4242, &mut out);
            (out.ptr as usize, out.len)
        })
        .join()
        .expect("worker thread");
        let survived = FolCStr {
            ptr: from_worker.0 as *const u8,
            len: from_worker.1,
        };
        assert_eq!(read_c_str(survived), "424242");
    }

    #[test]
    fn fast_crypto_codec_paths_match_runtime_across_lengths_and_errors() {
        for len in [
            0usize, 1, 2, 3, 15, 16, 31, 32, 55, 56, 63, 64, 65, 119, 120, 128, 257, 5000,
        ] {
            let data: Vec<u8> = (0..len).map(|i| b'a' + ((i * 7 + 3) % 26) as u8).collect();
            let mut out = empty_c_str();

            fol_rt_fast_sha256_bytes_hex(data.as_ptr(), data.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_sha256_bytes_hex(&data).as_str(),
                "sha256 len={len}"
            );

            fol_rt_fast_crc32_hex(data.as_ptr(), data.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_crc32_hex(&data).as_str(),
                "crc32_hex len={len}"
            );

            fol_rt_fast_hex_encode(data.as_ptr(), data.len() as u64, &mut out);
            let hex = read_c_str(out);
            assert_eq!(
                hex,
                crate::crypto_codec::fast_hex_encode(&data).as_str(),
                "hex_encode len={len}"
            );

            fol_rt_fast_hex_decode(hex.as_ptr(), hex.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_hex_decode(hex.as_bytes()).as_str(),
                "hex_decode len={len}"
            );

            fol_rt_fast_base64_encode(data.as_ptr(), data.len() as u64, &mut out);
            let b64 = read_c_str(out);
            assert_eq!(
                b64,
                crate::crypto_codec::fast_base64_encode(&data).as_str(),
                "base64_encode len={len}"
            );

            fol_rt_fast_base64_decode(b64.as_ptr(), b64.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_base64_decode(b64.as_bytes()).as_str(),
                "base64_decode len={len}"
            );
        }

        // Verify invalid hex, invalid base64, padding, and non-UTF-8 decoded payloads.
        let bad_hex: &[&[u8]] = &[
            b"",
            b"a",
            b"zz",
            b"486g",
            b"fffe",
            b"4869",
            b"4869c3a9",
            b"4869ff",
        ];
        for &inp in bad_hex {
            let mut out = empty_c_str();
            fol_rt_fast_hex_decode(inp.as_ptr(), inp.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_hex_decode(inp).as_str(),
                "hex_decode inp={inp:?}"
            );
        }

        let b64_cases: &[&[u8]] = &[
            b"",
            b"a",
            b"ab",
            b"abc",
            b"====",
            b"A===",
            b"AA=A",
            b"Zg==",
            b"Zm8=",
            b"Zm9v",
            b"Zg==Zg==",
            b"//8=",
            b"Y2Fmw6k=",
            b"!!!!",
        ];
        for &inp in b64_cases {
            let mut out = empty_c_str();
            fol_rt_fast_base64_decode(inp.as_ptr(), inp.len() as u64, &mut out);
            assert_eq!(
                read_c_str(out),
                crate::crypto_codec::fast_base64_decode(inp).as_str(),
                "base64_decode inp={inp:?}"
            );
        }
    }

    #[test]
    fn abi_handle_registry_adopt_lend_poison_zst_and_validation() {
        assert!(fol_rt_abi_handle_adopt(1, std::ptr::null(), 8, 8, None).is_null());
        assert!(fol_rt_abi_handle_adopt(1, std::ptr::null(), 0, 3, None).is_null());

        let zst_tok = fol_rt_abi_handle_adopt(77, std::ptr::null(), 0, 1, None);
        assert!(!zst_tok.is_null());
        assert!(!fol_rt_abi_handle_lend(77, zst_tok).is_null());
        assert!(
            fol_rt_abi_handle_take(77, zst_tok, std::ptr::null_mut(), std::ptr::null_mut()) == 0
        );
        fol_rt_abi_handle_unlend(77, zst_tok);
        let mut poisoned = 99u8;
        assert_eq!(
            fol_rt_abi_handle_take(77, zst_tok, std::ptr::null_mut(), &mut poisoned),
            1
        );
        assert_eq!(poisoned, 0);
        assert_eq!(
            fol_rt_abi_handle_take(77, zst_tok, std::ptr::null_mut(), &mut poisoned),
            0
        );

        let val: i64 = 12345;
        let tok = fol_rt_abi_handle_adopt(88, (&val as *const i64).cast::<u8>(), 8, 8, None);
        assert!(!tok.is_null());
        assert!(fol_rt_abi_handle_lend(89, tok).is_null());
        let ptr_mut = fol_rt_abi_handle_lend_mut(88, tok);
        assert!(!ptr_mut.is_null());
        assert!(fol_rt_abi_handle_lend(88, tok).is_null());
        fol_rt_abi_handle_unlend_mut(88, tok, 1);
        assert!(fol_rt_abi_handle_lend(88, tok).is_null());
        let mut out_val: i64 = 0;
        assert_eq!(
            fol_rt_abi_handle_take(
                88,
                tok,
                (&mut out_val as *mut i64).cast::<u8>(),
                &mut poisoned
            ),
            1
        );
        assert_eq!(poisoned, 1);
        assert_eq!(out_val, 0);
    }
}
