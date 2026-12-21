//! Flat C-ABI runtime entrypoints for direct native executables.

#![allow(clippy::not_unsafe_ptr_arg_deref)]

use crate::aggregate::FolEchoDisplay;
use std::alloc::Layout;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{c_char, CStr};
use std::io::Write as _;
use std::sync::OnceLock;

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

fn abort_fault(msg: &str) -> ! {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{msg}");
    let _ = err.flush();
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

fn empty_c_str() -> FolCStr {
    FolCStr {
        ptr: EMPTY_C_STR_BUF.as_ptr(),
        len: 0,
    }
}

fn checked_c_str_capacity(len: usize) -> usize {
    len.checked_add(1)
        .filter(|&cap| cap <= isize::MAX as usize)
        .unwrap_or_else(|| abort_fault("fol runtime fault: string length overflow"))
}

fn alloc_c_str_from_bytes(bytes: &[u8]) -> FolCStr {
    if bytes.is_empty() {
        return empty_c_str();
    }
    let cap = checked_c_str_capacity(bytes.len());
    let len = bytes.len() as u64;
    let mut owned = Vec::with_capacity(cap);
    owned.extend_from_slice(bytes);
    owned.push(0);
    let ptr = Box::into_raw(owned.into_boxed_slice()) as *const u8;
    FolCStr { ptr, len }
}

fn alloc_c_str_from_string(mut value: String) -> FolCStr {
    if value.is_empty() {
        return empty_c_str();
    }
    let _ = checked_c_str_capacity(value.len());
    let len = value.len() as u64;
    value.push('\0');
    let ptr = Box::into_raw(value.into_bytes().into_boxed_slice()) as *const u8;
    FolCStr { ptr, len }
}

fn alloc_c_str_from_fol_str(value: crate::memo::FolStr) -> FolCStr {
    alloc_c_str_from_string(value.into_inner())
}

fn write_c_str(out: *mut FolCStr, value: FolCStr) {
    if !out.is_null() {
        unsafe {
            *out = value;
        }
    }
}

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

unsafe fn cow_str_from_c_str<'a>(ptr: *const u8, len: u64) -> Cow<'a, str> {
    String::from_utf8_lossy(slice_from_c_str(ptr, len))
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
    abort_fault(&format!("fol runtime fault: {v}"));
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
    let msg = unsafe { cow_str_from_c_str(ptr, len) };
    if msg.is_empty() {
        abort_fault("fol runtime fault: assertion failed");
    }
    abort_fault(&format!("fol runtime fault: assertion failed: {msg}"));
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
    let cap = checked_c_str_capacity(total);
    let mut buf = Vec::with_capacity(cap);
    buf.extend_from_slice(a);
    buf.extend_from_slice(b);
    buf.push(0);
    let ptr = Box::into_raw(buf.into_boxed_slice()) as *const u8;
    write_c_str(
        out,
        FolCStr {
            ptr,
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
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    crate::std::str_char_len(text.as_ref())
}

#[no_mangle]
pub extern "C" fn fol_rt_str_width(ptr: *const u8, len: u64) -> i64 {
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
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let result = crate::std::str_sub(text.as_ref(), start, count);
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_char(ptr: *const u8, len: u64, idx: i64) -> u32 {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    match usize::try_from(idx).ok().and_then(|i| text.chars().nth(i)) {
        Some(ch) => ch as u32,
        None => abort_fault(&format!(
            "fol runtime fault: char index out of bounds: the char len is {} but the index is {idx}",
            text.chars().count()
        )),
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
    let result = crate::std::byte_to_str(b);
    write_c_str(out, alloc_c_str_from_bytes(result.as_str().as_bytes()));
}

#[no_mangle]
pub extern "C" fn fol_rt_chr_to_str(c: u32, out: *mut FolCStr) {
    let result = crate::builtins::chr_to_str(decode_char(c));
    write_c_str(out, alloc_c_str_from_bytes(result.as_str().as_bytes()));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_find(
    h_ptr: *const u8,
    h_len: u64,
    n_ptr: *const u8,
    n_len: u64,
) -> i64 {
    let haystack = unsafe { cow_str_from_c_str(h_ptr, h_len) };
    let needle = unsafe { cow_str_from_c_str(n_ptr, n_len) };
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
    let text = unsafe { cow_str_from_c_str(s_ptr, s_len) };
    let from = unsafe { cow_str_from_c_str(f_ptr, f_len) };
    let to = unsafe { cow_str_from_c_str(t_ptr, t_len) };
    let result = crate::std::str_replace(text.as_ref(), from.as_ref(), to.as_ref());
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_trim(ptr: *const u8, len: u64, out: *mut FolCStr) {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let result = crate::std::str_trim(text.as_ref());
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_upper(ptr: *const u8, len: u64, out: *mut FolCStr) {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let result = crate::std::str_upper(text.as_ref());
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_lower(ptr: *const u8, len: u64, out: *mut FolCStr) {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let result = crate::std::str_lower(text.as_ref());
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_valid_utf8(ptr: *const u8, len: u64) -> u8 {
    let bytes = unsafe { slice_from_c_str(ptr, len) };
    u8::from(crate::std::bytes_valid_utf8(bytes))
}

#[no_mangle]
pub extern "C" fn fol_rt_str_normalize(ptr: *const u8, len: u64, form: i64, out: *mut FolCStr) {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    let result = crate::std::str_normalize(text.as_ref(), form);
    write_c_str(out, alloc_c_str_from_fol_str(result));
}

#[no_mangle]
pub extern "C" fn fol_rt_str_is_normalized(ptr: *const u8, len: u64, form: i64) -> u8 {
    let text = unsafe { cow_str_from_c_str(ptr, len) };
    u8::from(crate::std::str_is_normalized(text.as_ref(), form))
}

#[no_mangle]
pub extern "C" fn fol_rt_int_to_str(v: i64, out: *mut FolCStr) {
    let result = crate::std::int_to_str(v);
    write_c_str(out, alloc_c_str_from_fol_str(result));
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
        _ => abort_fault(&format!(
            "fol runtime fault: insert index out of bounds: the len is {len} but the index is {idx}"
        )),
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
        _ => abort_fault(&format!(
            "fol runtime fault: index out of bounds: the len is {len} but the index is {idx}"
        )),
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
        _ => abort_fault(&format!(
            "fol runtime fault: index out of bounds: the len is {len} but the index is {a}"
        )),
    };
    let right = match usize::try_from(b) {
        Ok(pos) if (pos as u64) < len => pos,
        _ => abort_fault(&format!(
            "fol runtime fault: index out of bounds: the len is {len} but the index is {b}"
        )),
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
}
