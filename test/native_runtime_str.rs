//! Tests of the runtime's text routines.
//!
//! The archive is compiled by folc, linked into a shared object and called
//! through its C signatures. Results must agree with a model on the standard
//! library; Unicode mappings, faults and exit statuses with recorded ones.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

#[path = "native_runtime_common/expected.rs"]
mod expected;

#[path = "native_runtime_common/layout.rs"]
mod layout;

#[path = "native_runtime_str/model.rs"]
mod model;

use expected::{expect, Digest};
use layout::{FolCStr, FolCVec};
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dup2(from: c_int, to: c_int) -> c_int;
}

const RTLD_NOW: c_int = 2;
const CASE_ENV: &str = "FOL_RT_TEXT_CASE";
const LIB_ENV: &str = "FOL_RT_TEXT_LIB";
const OUT_ENV: &str = "FOL_RT_TEXT_OUT";

/// Declares the table of routines. Those listed under `unmodelled` have no
/// counterpart in the `model` module.
macro_rules! runtime_api {
    (
        $($known:ident($($known_arg:ty),*) -> $known_ret:ty;)*
        [unmodelled]
        $($plain:ident($($plain_arg:ty),*) -> $plain_ret:ty;)*
    ) => {
        runtime_table! {
            $($known($($known_arg),*) -> $known_ret;)*
            $($plain($($plain_arg),*) -> $plain_ret;)*
        }

        impl Api {
            fn model() -> Self {
                $(extern "C" fn $plain($(_: $plain_arg),*) -> $plain_ret {
                    panic!(concat!(stringify!($plain), " has no model"));
                })*
                Self { $($known: model::$known,)* $($plain,)* }
            }
        }
    };
}

macro_rules! runtime_table {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)*) => {
        #[derive(Clone, Copy)]
        struct Api {
            $($name: extern "C" fn($($arg),*) -> $ret,)*
        }

        const NAMES: &[&str] = &[$(stringify!($name),)*];

        impl Api {
            fn loaded(handle: *mut c_void) -> Self {
                Self {
                    $($name: unsafe {
                        std::mem::transmute::<*mut c_void, extern "C" fn($($arg),*) -> $ret>(
                            symbol(handle, stringify!($name)),
                        )
                    },)*
                }
            }
        }
    };
}

type Bytes = *const u8;
type OutStr = *mut FolCStr;
type OutVec = *mut FolCVec;
type InVec = *const FolCVec;

runtime_api! {
    fol_rt_str_concat(Bytes, u64, Bytes, u64, OutStr) -> ();
    fol_rt_str_cmp(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_str_eq(Bytes, u64, Bytes, u64) -> u8;
    fol_rt_str_char_len(Bytes, u64) -> i64;
    fol_rt_str_sub(Bytes, u64, i64, i64, OutStr) -> ();
    fol_rt_str_char(Bytes, u64, i64) -> u32;
    fol_rt_str_byte(Bytes, u64, i64) -> i64;
    fol_rt_str_find(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_str_find_from(Bytes, u64, Bytes, u64, i64) -> i64;
    fol_rt_str_replace(Bytes, u64, Bytes, u64, Bytes, u64, OutStr) -> ();
    fol_rt_str_trim(Bytes, u64, OutStr) -> ();
    fol_rt_str_valid_utf8(Bytes, u64) -> u8;
    fol_rt_str_char_index(Bytes, u64, i64) -> i64;
    fol_rt_str_bytes(Bytes, u64, OutVec) -> ();
    fol_rt_str_from_bytes(InVec, OutStr) -> ();
    fol_rt_str_chars(Bytes, u64, OutVec) -> ();
    fol_rt_str_from_chars(InVec, OutStr) -> ();
    fol_rt_str_from_cstr(Bytes, OutStr) -> ();
    fol_rt_utf8_prefix_len(InVec) -> i64;
    fol_rt_bytes_valid_utf8(InVec) -> u8;
    fol_rt_bytes_equal_ct(Bytes, u64, Bytes, u64) -> u8;
    fol_rt_hash_bytes(Bytes, u64) -> i64;
    fol_rt_byte_to_str(i64, OutStr) -> ();
    fol_rt_chr_to_str(u32, OutStr) -> ();
    fol_rt_chr_is_space(u32) -> u8;
    fol_rt_cstr_validate(Bytes, u64) -> ();
    fol_rt_cstr_new(Bytes, u64) -> *mut u8;
    fol_rt_cstr_free(*mut u8, u64) -> ();
    fol_rt_int_to_str(i64, OutStr) -> ();
    fol_rt_float_to_str(f64, OutStr) -> ();
    fol_rt_float_to_str_fixed(f64, i64, OutStr) -> ();
    fol_rt_parse_int(Bytes, u64, *mut u8) -> i64;
    fol_rt_parse_flt(Bytes, u64, *mut u8) -> f64;
    fol_rt_parse_flt_strict(Bytes, u64, *mut u8) -> f64;
    fol_rt_fast_fnv1a_32(Bytes, u64) -> i64;
    fol_rt_fast_crc32(Bytes, u64) -> i64;
    fol_rt_fast_crc32_hex(Bytes, u64, OutStr) -> ();
    fol_rt_fast_sha256_bytes_hex(Bytes, u64, OutStr) -> ();
    fol_rt_fast_hex_encode(Bytes, u64, OutStr) -> ();
    fol_rt_fast_hex_decode(Bytes, u64, OutStr) -> ();
    fol_rt_fast_base64_encode(Bytes, u64, OutStr) -> ();
    fol_rt_fast_base64_decode(Bytes, u64, OutStr) -> ();
    fol_rt_echo_i64(i64) -> ();
    fol_rt_echo_u64(u64) -> ();
    fol_rt_echo_f64(f64) -> ();
    fol_rt_echo_f32(f32) -> ();
    fol_rt_echo_bool(u8) -> ();
    fol_rt_echo_char(u32) -> ();
    fol_rt_echo_str(Bytes, u64) -> ();
    fol_rt_echo_i128(u64, u64) -> ();
    fol_rt_echo_u128(u64, u64) -> ();
    fol_rt_write_i64(i64) -> ();
    fol_rt_write_u64(u64) -> ();
    fol_rt_write_f64(f64) -> ();
    fol_rt_write_f32(f32) -> ();
    fol_rt_write_bool(u8) -> ();
    fol_rt_write_char(u32) -> ();
    fol_rt_write_str(Bytes, u64) -> ();
    fol_rt_write_i128(u64, u64) -> ();
    fol_rt_write_u128(u64, u64) -> ();
    fol_rt_write_err_str(Bytes, u64) -> ();
    fol_rt_write_lit(Bytes, u64) -> ();
    fol_rt_write_newline() -> ();
    fol_rt_write_file(Bytes, u64, Bytes, u64) -> i64;
    fol_rt_write_bytes(Bytes, u64, InVec) -> i64;
    fol_rt_eprintln_i64(i64) -> ();
    fol_rt_eprintln_u64(u64) -> ();
    fol_rt_eprintln_f64(f64) -> ();
    fol_rt_eprintln_f32(f32) -> ();
    fol_rt_eprintln_bool(u8) -> ();
    fol_rt_eprintln_char(u32) -> ();
    fol_rt_eprintln_str(Bytes, u64) -> ();
    fol_rt_eprintln_i128(u64, u64) -> ();
    fol_rt_eprintln_u128(u64, u64) -> ();
    [unmodelled]
    fol_rt_str_width(Bytes, u64) -> i64;
    fol_rt_chr_width(u32) -> i64;
    fol_rt_chr_upper(u32) -> u32;
    fol_rt_chr_lower(u32) -> u32;
    fol_rt_chr_is_alpha(u32) -> u8;
    fol_rt_chr_is_digit(u32) -> u8;
    fol_rt_str_upper(Bytes, u64, OutStr) -> ();
    fol_rt_str_lower(Bytes, u64, OutStr) -> ();
    fol_rt_str_normalize(Bytes, u64, i64, OutStr) -> ();
    fol_rt_str_is_normalized(Bytes, u64, i64) -> u8;
    fol_rt_panic_msg(Bytes, u64) -> !;
    fol_rt_panic_u64(u64) -> !;
    fol_rt_panic_i128(u64, u64) -> !;
    fol_rt_panic_u128(u64, u64) -> !;
    fol_rt_panic_overflow() -> !;
    fol_rt_panic_div_zero() -> !;
    fol_rt_panic_bounds(i64, i64) -> !;
    fol_rt_panic_unwrap() -> !;
    fol_rt_panic_unwrap_opt() -> !;
    fol_rt_panic_unwrap_err() -> !;
    fol_rt_panic_null_foreign_handle() -> !;
    fol_rt_assert_fail(Bytes, u64) -> !;
}

fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
    let name = CString::new(format!("test_{name}")).expect("symbol name");
    let slot = unsafe { dlsym(handle, name.as_ptr()) } as *const *mut c_void;
    assert!(!slot.is_null(), "missing symbol {name:?}");
    unsafe { *slot }
}

/// C source publishing the address of each archive routine under a `test_`
/// name, since the archive keeps its own symbols hidden.
fn address_table() -> String {
    NAMES
        .iter()
        .chain(&["__fol_rt_fmt_f32"])
        .map(|name| format!("extern void {name}(void);\nvoid (*test_{name})(void) = {name};\n"))
        .collect()
}

fn open_library(path: &Path) -> *mut c_void {
    let raw = CString::new(path.to_str().expect("utf-8 path")).expect("library path");
    let handle = unsafe { dlopen(raw.as_ptr(), RTLD_NOW) };
    assert!(!handle.is_null(), "dlopen {}", path.display());
    handle
}

fn build_library() -> Option<PathBuf> {
    let compiler = ["cc", "gcc", "clang"].into_iter().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    })?;
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native_runtime_str_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let package = root.join("fol_runtime_fol");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lang/execution/fol-runtime-fol");
    fol_testkit::copy_tree(&source, &package);
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build"])
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_BACKEND", "direct")
        .env("FOL_CACHE_DIR", root.join("cache"))
        .output()
        .expect("run folc");
    assert!(
        build.status.success(),
        "{}{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let library = root.join("libfol_runtime_fol.so");
    let table = root.join("addresses.c");
    std::fs::write(&table, address_table()).expect("address table");
    let link = Command::new(compiler)
        .args(["-shared", "-fPIC", "-Wl,-z,defs", "-o"])
        .arg(&library)
        .arg(&table)
        .arg(package.join(".fol/install/lib/libfol_runtime_fol.a"))
        .output()
        .expect("link shared object");
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    Some(library)
}

fn library() -> Option<&'static PathBuf> {
    static LIBRARY: OnceLock<Option<PathBuf>> = OnceLock::new();
    LIBRARY.get_or_init(build_library).as_ref()
}

struct Pair {
    model: Api,
    fol: Api,
}

fn pair() -> Option<Pair> {
    let Some(path) = library() else {
        fol_testkit::skip("no C compiler on PATH");
        return None;
    };
    Some(Pair {
        model: Api::model(),
        fol: Api::loaded(open_library(path)),
    })
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const FRAGMENTS: &[&[u8]] = &[
    b"a",
    b"b",
    b"ab",
    b" ",
    b"\t",
    b"\n",
    b"\x00",
    b"\x7f",
    b"Z",
    b"0",
    b"-",
    "é".as_bytes(),
    "ß".as_bytes(),
    "日".as_bytes(),
    "本".as_bytes(),
    "😀".as_bytes(),
    "\u{0301}".as_bytes(),
    "\u{200b}".as_bytes(),
    "\u{a0}".as_bytes(),
    "\u{85}".as_bytes(),
    "\u{2003}".as_bytes(),
    "\u{3000}".as_bytes(),
    "\u{fffd}".as_bytes(),
    "\u{7ff}".as_bytes(),
    "\u{800}".as_bytes(),
    "\u{ffff}".as_bytes(),
    "\u{10000}".as_bytes(),
    "\u{10ffff}".as_bytes(),
    "\u{d7ff}".as_bytes(),
    "\u{e000}".as_bytes(),
];

const BROKEN: &[&[u8]] = &[
    b"\x80",
    b"\xbf",
    b"\xc0\x80",
    b"\xc1\xbf",
    b"\xc2",
    b"\xe0\x80\x80",
    b"\xe0\x9f\xbf",
    b"\xe0\xa0",
    b"\xe1\x80",
    b"\xed\xa0\x80",
    b"\xed\x9f",
    b"\xef\xbf",
    b"\xf0\x80\x80\x80",
    b"\xf0\x90",
    b"\xf0\x90\x80",
    b"\xf3\xbf\xbf",
    b"\xf4\x8f\xbf",
    b"\xf4\x90\x80\x80",
    b"\xf5\x80",
    b"\xff",
    b"\xfe",
];

fn random_text(rng: &mut Rng) -> Vec<u8> {
    let mut text = Vec::new();
    let style = rng.below(5);
    let pieces = rng.below(24);
    for _ in 0..pieces {
        match style {
            0 => text.push(b'a' + rng.below(3) as u8),
            1 => text.push(rng.below(128) as u8),
            2 => text.extend_from_slice(rng.pick::<&[u8]>(FRAGMENTS)),
            3 if rng.below(4) == 0 => text.extend_from_slice(rng.pick::<&[u8]>(BROKEN)),
            3 => text.extend_from_slice(rng.pick::<&[u8]>(FRAGMENTS)),
            _ => text.push(rng.next() as u8),
        }
    }
    text
}

fn texts() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = FRAGMENTS.iter().chain(BROKEN).map(|b| b.to_vec()).collect();
    out.push(Vec::new());
    out.push("  héllo wörld  ".as_bytes().to_vec());
    out.push("\u{2003}\u{3000}x\u{a0}\u{85}".as_bytes().to_vec());
    out.push(b" \t\r\n ".to_vec());
    out.push(b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab".to_vec());
    for len in [
        1, 7, 8, 15, 16, 17, 22, 23, 24, 31, 32, 33, 63, 64, 65, 255, 4095, 4096, 4097,
    ] {
        out.push((0..len).map(|i| b'a' + (i % 26) as u8).collect());
        let mut wide = "é".repeat(len / 2).into_bytes();
        wide.resize(len, b'x');
        out.push(wide.clone());
        *wide.last_mut().expect("non-empty") = 0xe2;
        out.push(wide);
    }
    out.push("0123456789日本".repeat(6000).into_bytes());
    let mut rng = Rng(11);
    out.extend((0..4000).map(|_| random_text(&mut rng)));
    out
}

fn take_str(call: impl FnOnce(OutStr)) -> Vec<u8> {
    let mut slot = FolCStr {
        ptr: std::ptr::null(),
        len: u64::MAX,
    };
    call(&mut slot);
    assert!(
        !slot.ptr.is_null(),
        "text results never carry a null pointer"
    );
    unsafe { std::slice::from_raw_parts(slot.ptr, slot.len as usize) }.to_vec()
}

fn take_vec(elem: usize, call: impl FnOnce(OutVec)) -> (Vec<u8>, u64, u64) {
    let mut slot = FolCVec {
        ptr: std::ptr::null_mut(),
        len: u64::MAX,
        cap: u64::MAX,
    };
    call(&mut slot);
    let bytes = unsafe { std::slice::from_raw_parts(slot.ptr, slot.len as usize * elem) };
    (bytes.to_vec(), slot.len, slot.cap)
}

fn header<T>(items: &[T]) -> FolCVec {
    FolCVec {
        ptr: items.as_ptr() as *mut u8,
        len: items.len() as u64,
        cap: items.len() as u64,
    }
}

macro_rules! same {
    ($pair:expr, $input:expr, |$api:ident| $call:expr) => {{
        let run = |$api: &Api| $call;
        let (model, fol) = (run(&$pair.model), run(&$pair.fol));
        assert_eq!(model, fol, "{} for {:?}", stringify!($call), $input);
        model
    }};
}

#[test]
fn unary_text_routines_match() {
    let Some(p) = pair() else { return };
    for text in texts() {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        let shown = String::from_utf8_lossy(&text[..text.len().min(80)]).into_owned();
        let bytes = header(&text);
        same!(p, shown, |a| (a.fol_rt_str_char_len)(t, n));
        let columns = String::from_utf8_lossy(&text)
            .chars()
            .map(|letter| (p.fol.fol_rt_chr_width)(letter.into()))
            .sum::<i64>();
        assert_eq!(
            (p.fol.fol_rt_str_width)(t, n),
            columns,
            "width of {shown:?}"
        );
        same!(p, shown, |a| (a.fol_rt_str_valid_utf8)(t, n));
        same!(p, shown, |a| (a.fol_rt_utf8_prefix_len)(&bytes));
        same!(p, shown, |a| (a.fol_rt_bytes_valid_utf8)(&bytes));
        same!(p, shown, |a| (a.fol_rt_hash_bytes)(t, n));
        same!(p, shown, |a| take_str(|out| (a.fol_rt_str_trim)(t, n, out)));
        same!(p, shown, |a| take_str(|out| (a.fol_rt_str_from_bytes)(
            &bytes, out
        )));
        same!(p, shown, |a| take_vec(1, |out| (a.fol_rt_str_bytes)(
            t, n, out
        )));
        same!(p, shown, |a| take_vec(4, |out| (a.fol_rt_str_chars)(
            t, n, out
        )));
        same!(p, shown, |a| (a.fol_rt_fast_fnv1a_32)(t, n));
        same!(p, shown, |a| (a.fol_rt_fast_crc32)(t, n));
        same!(p, shown, |a| take_str(|out| (a.fol_rt_fast_crc32_hex)(
            t, n, out
        )));
        same!(p, shown, |a| take_str(|out| (a
            .fol_rt_fast_sha256_bytes_hex)(
            t, n, out
        )));
        let mut terminated = text.clone();
        terminated.push(0);
        same!(p, shown, |a| take_str(|out| (a.fol_rt_str_from_cstr)(
            terminated.as_ptr(),
            out
        )));
        if !text.contains(&0) {
            same!(p, shown, |a| {
                (a.fol_rt_cstr_validate)(t, n);
                let copy = (a.fol_rt_cstr_new)(t, n);
                let bytes = unsafe { std::slice::from_raw_parts(copy, text.len() + 1) }.to_vec();
                (a.fol_rt_cstr_free)(copy, n);
                bytes
            });
        }
    }
}

#[test]
fn indexed_text_routines_match() {
    let Some(p) = pair() else { return };
    let mut rng = Rng(12);
    for text in texts() {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        let chars = (p.model.fol_rt_str_char_len)(t, n);
        let mut picks = vec![
            0,
            1,
            -1,
            n as i64 - 1,
            n as i64,
            n as i64 + 1,
            i64::MIN,
            i64::MAX,
        ];
        picks.extend((0..6).map(|_| rng.below(text.len() + 2) as i64));
        for &at in &picks {
            same!(p, (&text, at), |a| (a.fol_rt_str_byte)(t, n, at));
            same!(p, (&text, at), |a| (a.fol_rt_str_char_index)(t, n, at));
            if (0..chars).contains(&at) {
                same!(p, (&text, at), |a| (a.fol_rt_str_char)(t, n, at));
            }
            for count in [
                0,
                1,
                2,
                -1,
                i64::MIN,
                i64::MAX,
                rng.below(text.len() + 2) as i64,
            ] {
                same!(p, (&text, at, count), |a| take_str(|out| (a
                    .fol_rt_str_sub)(
                    t, n, at, count, out
                )));
            }
        }
    }
}

#[test]
fn binary_and_search_routines_match() {
    let Some(p) = pair() else { return };
    let pool = texts();
    let mut rng = Rng(13);
    for round in 0..30_000 {
        let left = if round % 2 == 0 {
            random_text(&mut rng)
        } else {
            rng.pick(&pool).clone()
        };
        let mut right = random_text(&mut rng);
        if round % 3 == 0 && !left.is_empty() {
            let from = rng.below(left.len());
            let until = from + rng.below((left.len() - from).min(40) + 1);
            right = left[from..until].to_vec();
        }
        if round % 7 == 0 {
            right.clone_from(&left);
        }
        let to = random_text(&mut rng);
        let (l, ln) = (left.as_ptr(), left.len() as u64);
        let (r, rn) = (right.as_ptr(), right.len() as u64);
        let input = (
            &left[..left.len().min(80)],
            &right[..right.len().min(80)],
            &to,
        );
        same!(p, input, |a| (a.fol_rt_str_cmp)(l, ln, r, rn));
        same!(p, input, |a| (a.fol_rt_str_eq)(l, ln, r, rn));
        same!(p, input, |a| (a.fol_rt_bytes_equal_ct)(l, ln, r, rn));
        same!(p, input, |a| (a.fol_rt_str_find)(l, ln, r, rn));
        let start = rng.below(left.len() + 3) as i64 - 1;
        same!(p, (input, start), |a| (a.fol_rt_str_find_from)(
            l, ln, r, rn, start
        ));
        same!(p, input, |a| take_str(|out| (a.fol_rt_str_concat)(
            l, ln, r, rn, out
        )));
        same!(p, input, |a| take_str(|out| (a.fol_rt_str_replace)(
            l,
            ln,
            r,
            rn,
            to.as_ptr(),
            to.len() as u64,
            out
        )));
        same!(p, input, |a| take_str(|out| (a.fol_rt_str_replace)(
            l,
            ln,
            b"a".as_ptr(),
            1,
            to.as_ptr(),
            to.len() as u64,
            out
        )));
    }
}

#[test]
fn null_and_empty_arguments_match() {
    let Some(p) = pair() else { return };
    let null: Bytes = std::ptr::null();
    let x = b"x".as_ptr();
    for len in [0u64, 5] {
        same!(p, len, |a| (a.fol_rt_str_char_len)(null, len));
        assert_eq!((p.fol.fol_rt_str_width)(null, len), 0);
        same!(p, len, |a| (a.fol_rt_str_valid_utf8)(null, len));
        same!(p, len, |a| (a.fol_rt_str_cmp)(null, len, x, 1));
        same!(p, len, |a| (a.fol_rt_str_eq)(null, len, x, 0));
        same!(p, len, |a| (a.fol_rt_str_find)(x, 1, null, len));
        same!(p, len, |a| (a.fol_rt_hash_bytes)(null, len));
        same!(p, len, |a| take_str(|out| (a.fol_rt_str_concat)(
            null, len, x, 1, out
        )));
        same!(p, len, |a| take_str(|out| (a.fol_rt_str_trim)(
            null, len, out
        )));
        same!(p, len, |a| take_vec(1, |out| (a.fol_rt_str_bytes)(
            null, len, out
        )));
        same!(p, len, |a| take_vec(4, |out| (a.fol_rt_str_chars)(
            null, len, out
        )));
        same!(p, len, |a| take_str(|out| (a.fol_rt_fast_hex_encode)(
            null, len, out
        )));
        same!(p, len, |a| take_str(|out| (a.fol_rt_fast_base64_decode)(
            null, len, out
        )));
        same!(p, len, |a| take_str(
            |out| (a.fol_rt_fast_sha256_bytes_hex)(null, len, out)
        ));
    }
    let hollow = FolCVec {
        ptr: std::ptr::null_mut(),
        len: 4,
        cap: 4,
    };
    for vec in [std::ptr::null(), &hollow as InVec] {
        same!(p, vec, |a| (a.fol_rt_utf8_prefix_len)(vec));
        same!(p, vec, |a| take_str(|out| (a.fol_rt_str_from_bytes)(
            vec, out
        )));
        same!(p, vec, |a| take_str(|out| (a.fol_rt_str_from_chars)(
            vec, out
        )));
    }
    let api = p.fol;
    let (no_str, no_vec): (OutStr, OutVec) = (std::ptr::null_mut(), std::ptr::null_mut());
    (api.fol_rt_str_concat)(x, 1, x, 1, no_str);
    (api.fol_rt_str_sub)(x, 1, 0, 1, no_str);
    (api.fol_rt_str_replace)(x, 1, x, 1, x, 1, no_str);
    (api.fol_rt_str_trim)(x, 1, no_str);
    (api.fol_rt_str_bytes)(x, 1, no_vec);
    (api.fol_rt_str_chars)(x, 1, no_vec);
    (api.fol_rt_str_from_bytes)(&hollow, no_str);
    (api.fol_rt_str_from_chars)(&hollow, no_str);
    (api.fol_rt_str_from_cstr)(null, no_str);
    (api.fol_rt_int_to_str)(1, no_str);
    (api.fol_rt_float_to_str)(1.5, no_str);
    (api.fol_rt_float_to_str_fixed)(1.5, 2, no_str);
    (api.fol_rt_byte_to_str)(65, no_str);
    (api.fol_rt_chr_to_str)(65, no_str);
    (api.fol_rt_fast_crc32_hex)(x, 1, no_str);
    (api.fol_rt_fast_sha256_bytes_hex)(x, 1, no_str);
    (api.fol_rt_fast_hex_encode)(x, 1, no_str);
    (api.fol_rt_fast_hex_decode)(x, 1, no_str);
    (api.fol_rt_fast_base64_encode)(x, 1, no_str);
    (api.fol_rt_fast_base64_decode)(x, 1, no_str);
    (api.fol_rt_cstr_free)(std::ptr::null_mut(), 3);
    same!(p, "null", |a| take_str(|out| (a.fol_rt_str_from_cstr)(
        null, out
    )));
    same!(p, "no ok slot", |a| (a.fol_rt_parse_int)(
        x,
        1,
        std::ptr::null_mut()
    ));
}

#[test]
fn every_code_point_matches() {
    let Some(p) = pair() else { return };
    let odd = [0x11_0000, 0x20_0000, 0x7fff_ffff, 0x8000_0000, u32::MAX];
    for code in (0..=0x11_0100).chain(odd) {
        same!(p, code, |a| (a.fol_rt_chr_is_space)(code));
        if code < 0x3100 || code % 31 == 0 || (0xd700..0xe100).contains(&code) {
            same!(p, code, |a| take_str(|out| (a.fol_rt_chr_to_str)(
                code, out
            )));
        }
    }
    let mut rng = Rng(14);
    for _ in 0..3000 {
        let codes: Vec<u32> = (0..rng.below(40))
            .map(|_| (rng.next() >> (32 + rng.below(28))) as u32)
            .collect();
        let vec = header(&codes);
        same!(p, codes, |a| take_str(|out| (a.fol_rt_str_from_chars)(
            &vec, out
        )));
    }
    for byte in (-3..300).chain([i64::MIN, i64::MAX]) {
        same!(p, byte, |a| take_str(|out| (a.fol_rt_byte_to_str)(
            byte, out
        )));
    }
}

/// The code points above a bound of the largest block, as one block.
const ODD_CODES: [u32; 5] = [0x11_0000, 0x20_0000, 0x7fff_ffff, 0x8000_0000, u32::MAX];

/// Records the ranges of code points on which a property has the same value,
/// without those of the value `usual`, eight ranges to a line.
fn expect_ranges(property: &str, usual: i64, value: impl Fn(u32) -> i64) {
    let mut ranges = Vec::new();
    let mut start = 0;
    for code in 0..=0x11_0000 {
        let held = value(start);
        if code == 0x11_0000 || value(code) != held {
            if held != usual {
                ranges.push(format!("{start:x}..{:x} {held}", code - 1));
            }
            start = code;
        }
    }
    let lines: Vec<String> = ranges.chunks(8).map(|line| line.join(", ")).collect();
    expect("str_unicode", property, &lines.join("\n"));
    for code in ODD_CODES {
        assert_eq!(value(code), value(0xfffd), "{property} of {code:#x}");
    }
}

#[test]
fn code_point_properties_are_as_recorded() {
    let Some(p) = pair() else { return };
    let api = p.fol;
    expect_ranges("width", 1, |code| (api.fol_rt_chr_width)(code));
    expect_ranges("digits", 0, |code| (api.fol_rt_chr_is_digit)(code).into());
    expect_ranges("letters", 0, |code| (api.fol_rt_chr_is_alpha)(code).into());
}

#[test]
fn code_point_mappings_are_as_recorded() {
    let Some(p) = pair() else { return };
    let mappings = [
        ("upper", p.fol.fol_rt_chr_upper),
        ("lower", p.fol.fol_rt_chr_lower),
    ];
    for (name, map) in mappings {
        let mut blocks = Vec::new();
        for block in 0..0x1100_u32 {
            let codes = block << 8..(block + 1) << 8;
            let changed: Vec<String> = codes
                .map(|code| (code, map(code)))
                .filter(|&(code, mapped)| code != mapped)
                .map(|(code, mapped)| format!("{code:x}>{mapped:x}"))
                .collect();
            if let Some(first) = changed.first() {
                let digest = Digest::of(changed.iter().map(String::as_bytes));
                blocks.push(format!("{digest} {} from {first}", changed.len()));
            }
        }
        expect("str_unicode", name, &blocks.join("\n"));
        for code in ODD_CODES {
            assert_eq!(map(code), map(0xfffd), "{name} of {code:#x}");
        }
    }
}

/// Digests case mapping and every normalization form of one text.
fn digest_unicode(p: &Pair, text: &[u8], digest: &mut Digest) {
    let (t, n) = (text.as_ptr(), text.len() as u64);
    digest.add(&take_str(|out| (p.fol.fol_rt_str_upper)(t, n, out)));
    digest.add(&take_str(|out| (p.fol.fol_rt_str_lower)(t, n, out)));
    let read = String::from_utf8_lossy(text);
    for form in 0..4 {
        let normal = take_str(|out| (p.fol.fol_rt_str_normalize)(t, n, form, out));
        let kept = (p.fol.fol_rt_str_is_normalized)(t, n, form);
        assert_eq!(
            kept == 1,
            normal == read.as_bytes(),
            "form {form} of {read:?}"
        );
        digest.add(&normal);
    }
}

#[test]
fn every_code_point_maps_and_normalizes() {
    if library().is_none() {
        return;
    }
    // Every worker takes every eighth block of 4096 code points.
    let digests = |worker: usize| {
        let p = pair().expect("library built");
        let blocks = (0..0x110_u32).skip(worker).step_by(8);
        let digest = |block: u32| {
            let mut digest = Digest::new();
            for value in (block << 12..(block + 1) << 12).filter_map(char::from_u32) {
                digest_unicode(&p, value.encode_utf8(&mut [0; 4]).as_bytes(), &mut digest);
            }
            (block, digest)
        };
        blocks.map(digest).collect::<Vec<_>>()
    };
    let mut blocks: Vec<(u32, Digest)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|worker| scope.spawn(move || digests(worker)))
            .collect();
        let results = workers
            .into_iter()
            .map(|worker| worker.join().expect("worker"));
        results.flatten().collect()
    });
    blocks.sort_by_key(|(block, _)| *block);
    let lines: Vec<String> = blocks
        .iter()
        .map(|(block, digest)| format!("{:x} {digest}", block << 12))
        .collect();
    expect(
        "str_unicode",
        "mapping and normalization by block",
        &lines.join("\n"),
    );
}

/// Picks a character that interacts with its neighbours: Hangul parts, marks of
/// many classes, letters with compositions, sigmas and case-ignorable signs.
fn interacting(rng: &mut Rng, marks: &[u32]) -> char {
    let code = match rng.below(12) {
        0 => 0x1100 + rng.below(20) as u32,
        1 => 0x1160 + rng.below(23) as u32,
        2 => 0x11a7 + rng.below(29) as u32,
        3 => 0xac00 + 28 * rng.below(399) as u32,
        4 => 0xac00 + rng.below(11_172) as u32,
        5 | 6 => *rng.pick(marks),
        7 => b'A' as u32 + rng.below(58) as u32,
        8 => *rng.pick(&[
            0x3a3, 0x3c3, 0x3c2, 0x27, 0xad, 0x345, 0x2e, 0x3a, 0x130, 0x20,
        ]),
        9 => 0xc0 + rng.below(0x190) as u32,
        10 => 0x1e00 + rng.below(0x200) as u32,
        _ => rng.below(0x11_0000) as u32,
    };
    char::from_u32(code).unwrap_or('\u{fdfa}')
}

#[test]
fn interacting_characters_map_and_normalize() {
    let Some(p) = pair() else { return };
    let mut rng = Rng(21);
    // Marks decompose to themselves and trade places with a mark next to them.
    let nfd = |text: &str| {
        take_str(|out| (p.fol.fol_rt_str_normalize)(text.as_ptr(), text.len() as u64, 1, out))
    };
    let marks: Vec<u32> = (0x300..0x1_f000)
        .filter_map(char::from_u32)
        .filter(|mark| {
            let moves = [format!("q\u{345}{mark}"), format!("q{mark}\u{334}")]
                .iter()
                .any(|text| nfd(text) != text.as_bytes());
            moves && nfd(&mark.to_string()) == mark.to_string().as_bytes()
        })
        .map(u32::from)
        .collect();
    assert!(
        (700..1100).contains(&marks.len()),
        "found only {} marks",
        marks.len()
    );
    let mut digests = Vec::new();
    let mut digest = Digest::new();
    for round in 0..60_000 {
        let mut text = Vec::new();
        for _ in 0..rng.below(14) {
            let value = interacting(&mut rng, &marks);
            text.extend_from_slice(value.encode_utf8(&mut [0; 4]).as_bytes());
            if round % 9 == 0 && rng.below(6) == 0 {
                text.extend_from_slice(rng.pick::<&[u8]>(BROKEN));
            }
        }
        digest_unicode(&p, &text, &mut digest);
        if round % 1000 == 999 {
            digests.push(format!("mixed {:02} {digest}", round / 1000));
            digest = Digest::new();
        }
    }
    // Runs of marks on both sides of the length where sorting changes method.
    for length in (28..40).chain([64, 300, 5000]) {
        for _ in 0..20 {
            let mut text = String::from("e");
            text.extend((0..length).filter_map(|_| char::from_u32(*rng.pick(&marks))));
            text.push_str("\u{1100}\u{1161}");
            digest_unicode(&p, text.as_bytes(), &mut digest);
        }
        digests.push(format!("marks {length} {digest}"));
        digest = Digest::new();
    }
    for text in texts() {
        digest_unicode(&p, &text, &mut digest);
    }
    digests.push(format!("texts {digest}"));
    expect("str_unicode", "interacting characters", &digests.join("\n"));
}

#[test]
fn normalization_forms_and_empty_text_match() {
    let Some(p) = pair() else { return };
    let api = p.fol;
    // Unknown forms leave a text as it is and hold for none.
    for form in [-1, 4, 5, i64::MIN, i64::MAX] {
        for text in ["", "ascii", "e\u{301}\u{fb01}", "\u{ac00}\u{11a8}"] {
            let (t, n) = (text.as_ptr(), text.len() as u64);
            let normal = take_str(|out| (api.fol_rt_str_normalize)(t, n, form, out));
            assert_eq!(normal, text.as_bytes(), "form {form}");
            assert_eq!((api.fol_rt_str_is_normalized)(t, n, form), 0, "form {form}");
        }
    }
    for len in [0, 5] {
        let null = std::ptr::null();
        let texts = [
            take_str(|out| (api.fol_rt_str_upper)(null, len, out)),
            take_str(|out| (api.fol_rt_str_lower)(null, len, out)),
            take_str(|out| (api.fol_rt_str_normalize)(null, len, 0, out)),
        ];
        assert_eq!(texts, [const { Vec::new() }; 3]);
        assert_eq!((api.fol_rt_str_is_normalized)(null, len, 0), 1);
    }
    let (x, none) = ("\u{e9}".as_ptr(), std::ptr::null_mut());
    (p.fol.fol_rt_str_upper)(x, 2, none);
    (p.fol.fol_rt_str_lower)(x, 2, none);
    (p.fol.fol_rt_str_normalize)(x, 2, 1, none);
}

/// Examples of the Unicode standard, and for every code point that a form
/// changes nothing when applied again.
#[test]
fn normalization_follows_the_standard() {
    let Some(p) = pair() else { return };
    let form = |text: &str, form| {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        let bytes = take_str(|out| (p.fol.fol_rt_str_normalize)(t, n, form, out));
        String::from_utf8(bytes).expect("utf-8 text")
    };
    const NFC: i64 = 0;
    const NFD: i64 = 1;
    const NFKC: i64 = 2;
    const NFKD: i64 = 3;
    for (kind, text, expected) in [
        (NFC, "e\u{301}llo", "\u{e9}llo"),
        (NFD, "\u{e9}llo", "e\u{301}llo"),
        (NFKC, "\u{fb01}le", "file"),
        (NFKC, "\u{ff21}", "A"),
        (NFC, "\u{fb01}le", "\u{fb01}le"),
        (NFD, "\u{ac01}", "\u{1100}\u{1161}\u{11a8}"),
        (NFC, "\u{1100}\u{1161}\u{11a8}", "\u{ac01}"),
        (NFD, "\u{ac00}", "\u{1100}\u{1161}"),
        (NFC, "\u{1100}\u{1161}", "\u{ac00}"),
        (NFC, "o\u{31b}\u{301}", "\u{1edb}"),
        (NFC, "o\u{301}\u{31b}", "\u{1edb}"),
        (NFD, "\u{1edb}", "o\u{31b}\u{301}"),
        (NFD, "q\u{301}\u{323}", "q\u{323}\u{301}"),
        (NFD, "q\u{323}\u{301}", "q\u{323}\u{301}"),
        (NFC, "e\u{304}\u{301}", "\u{1e17}"),
        (NFC, "a\u{345}\u{301}", "\u{e1}\u{345}"),
        (NFC, "q\u{301}\u{300}", "q\u{301}\u{300}"),
    ] {
        assert_eq!(form(text, kind), expected, "form {kind} of {text:?}");
    }
    for code in '\u{80}'..=char::MAX {
        let text = code.to_string();
        let [composed, parted] = [NFC, NFD].map(|kind| form(&text, kind));
        assert_eq!(form(&parted, NFC), composed, "{code:?}");
        for (kind, once) in [
            (NFC, composed),
            (NFD, parted),
            (NFKC, form(&text, NFKC)),
            (NFKD, form(&text, NFKD)),
        ] {
            assert_eq!(form(&once, kind), once, "form {kind} of {code:?}");
        }
    }
}

#[test]
fn codecs_match() {
    let Some(p) = pair() else { return };
    let mut rng = Rng(15);
    for round in 0..20_000 {
        let size = if round % 50 == 0 { 5000 } else { rng.below(90) };
        let ascii = round % 2 == 0;
        let data: Vec<u8> = (0..rng.below(size + 1))
            .map(|_| {
                if ascii {
                    rng.below(128) as u8
                } else {
                    rng.next() as u8
                }
            })
            .collect();
        let (d, n) = (data.as_ptr(), data.len() as u64);
        let hex = same!(p, data, |a| take_str(|out| (a.fol_rt_fast_hex_encode)(
            d, n, out
        )));
        let b64 = same!(p, data, |a| take_str(|out| (a.fol_rt_fast_base64_encode)(
            d, n, out
        )));
        same!(p, data, |a| (a.fol_rt_fast_crc32)(d, n));
        same!(p, data, |a| take_str(|out| (a
            .fol_rt_fast_sha256_bytes_hex)(
            d, n, out
        )));
        for mut coded in [hex, b64] {
            if round % 4 == 3 && !coded.is_empty() {
                let at = rng.below(coded.len());
                coded[at] = *rng.pick(b"=gG+/ \x80A0");
            }
            if round % 16 == 5 {
                coded.pop();
            }
            coded
                .iter_mut()
                .filter(|_| round % 3 == 0)
                .for_each(u8::make_ascii_uppercase);
            let (c, m) = (coded.as_ptr(), coded.len() as u64);
            same!(p, coded, |a| take_str(|out| (a.fol_rt_fast_hex_decode)(
                c, m, out
            )));
            same!(p, coded, |a| take_str(|out| (a.fol_rt_fast_base64_decode)(
                c, m, out
            )));
        }
    }
}

fn doubles(random: usize) -> Vec<f64> {
    let mut out = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1,
        0.2,
        0.3,
        0.5,
        1.5,
        2.5,
        3.5,
        0.05,
        0.25,
        0.125,
        1e15,
        1e16,
        1e17,
        1e21,
        1e22,
        1e23,
        1e-5,
        1e-7,
        123456.789,
        9.995,
        0.995,
        999.9999999999999,
        9007199254740991.0,
        9007199254740992.0,
        9007199254740993.0,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::EPSILON,
        5e-324,
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        std::f64::consts::PI,
        std::f64::consts::E,
    ];
    for exponent in 0..2047u64 {
        for mantissa in [0, 1, 2, (1 << 52) - 1, 1 << 51] {
            out.push(f64::from_bits(exponent << 52 | mantissa));
        }
    }
    for exponent in -330..310 {
        for digit in 1..10 {
            out.push(format!("{digit}e{exponent}").parse().expect("literal"));
        }
    }
    let mut rng = Rng(16);
    for _ in 0..random {
        out.push(f64::from_bits(rng.next()));
        out.push((rng.next() as i64 >> rng.below(64)) as f64 / 10f64.powi(rng.below(20) as i32));
        out.push((rng.next() >> rng.below(64)) as f64 / (1u64 << rng.below(60)) as f64);
    }
    out
}

#[test]
fn float_formatting_matches() {
    let Some(p) = pair() else { return };
    let mut rng = Rng(17);
    for value in doubles(60_000) {
        let bits = value.to_bits();
        same!(p, bits, |a| take_str(|out| (a.fol_rt_float_to_str)(
            value, out
        )));
        let places = rng.below(20) as i64 - 1;
        same!(p, (bits, places), |a| take_str(|out| (a
            .fol_rt_float_to_str_fixed)(
            value, places, out
        )));
    }
    for places in -2..20 {
        for value in [
            0.5, 1.5, 2.5, -0.5, 0.125, 0.375, 1e300, -2e-9, 9.9999999, 0.0, -0.0,
        ] {
            same!(p, (value, places), |a| take_str(|out| (a
                .fol_rt_float_to_str_fixed)(
                value, places, out
            )));
        }
    }
    let library = library().expect("library built");
    let format: extern "C" fn(u32, *mut u8) -> u64 =
        unsafe { std::mem::transmute(symbol(open_library(library), "__fol_rt_fmt_f32")) };
    let sweep = (0..256u32).flat_map(|e| [0, 1, 0x40_0000, 0x7f_ffff].map(|m| e << 23 | m));
    for bits in sweep.chain((0..400_000).map(|_| rng.next() as u32)) {
        let mut buffer = [0u8; 512];
        let len = format(bits, buffer.as_mut_ptr()) as usize;
        let expected = f32::from_bits(bits).to_string();
        assert_eq!(
            std::str::from_utf8(&buffer[..len]),
            Ok(expected.as_str()),
            "{bits:#x}"
        );
    }
}

#[test]
fn integer_text_matches() {
    let Some(p) = pair() else { return };
    let mut rng = Rng(18);
    let mut values = vec![0, 1, -1, 9, 10, 99, 100, i64::MIN, i64::MIN + 1, i64::MAX];
    values.extend((0..50_000).map(|_| rng.next() as i64 >> rng.below(64)));
    for value in values {
        let text = same!(p, value, |a| take_str(|out| (a.fol_rt_int_to_str)(
            value, out
        )));
        same!(p, value, |a| parsed(|ok| (a.fol_rt_parse_int)(
            text.as_ptr(),
            text.len() as u64,
            ok
        )));
    }
    for text in [
        "",
        "+",
        "-",
        "+5",
        "-0",
        "--5",
        "5-",
        " 42\n",
        "\u{3000}-7\u{a0}",
        "0x10",
        "1_000",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "00000000000000000000000000012",
        "99999999999999999999",
        "1 2",
    ] {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        same!(p, text, |a| parsed(|ok| (a.fol_rt_parse_int)(t, n, ok)));
    }
    for text in texts() {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        same!(p, text, |a| parsed(|ok| (a.fol_rt_parse_int)(t, n, ok)));
    }
}

fn parsed<T>(call: impl FnOnce(*mut u8) -> T) -> (T, u8) {
    let mut ok = 7u8;
    let value = call(&mut ok);
    (value, ok)
}

/// The exact decimal expansion of mant * 2^exp.
fn exact_decimal(mant: u64, exp: i32) -> String {
    let mut digits: Vec<u8> = mant.to_string().bytes().rev().map(|b| b - b'0').collect();
    let factor = if exp < 0 { 5 } else { 2 };
    for _ in 0..exp.unsigned_abs() {
        let mut carry = 0;
        for digit in &mut digits {
            let value = *digit * factor + carry;
            *digit = value % 10;
            carry = value / 10;
        }
        if carry > 0 {
            digits.push(carry);
        }
    }
    let text: String = digits.iter().rev().map(|d| (d + b'0') as char).collect();
    if exp < 0 {
        format!("{text}e{exp}")
    } else {
        text
    }
}

#[test]
fn float_parsing_matches() {
    let Some(p) = pair() else { return };
    let check = |text: &[u8]| {
        let (t, n) = (text.as_ptr(), text.len() as u64);
        let shown = String::from_utf8_lossy(&text[..text.len().min(120)]).into_owned();
        same!(p, shown, |a| parsed(
            |ok| (a.fol_rt_parse_flt)(t, n, ok).to_bits()
        ));
        same!(p, shown, |a| parsed(|ok| (a.fol_rt_parse_flt_strict)(
            t, n, ok
        )
        .to_bits()));
    };
    for text in [
        "",
        ".",
        "+",
        "-",
        "e5",
        "1e",
        "1e+",
        "1e-",
        ".e1",
        "1.",
        ".5",
        "+.5",
        "-1.e2",
        "1..2",
        "1.2.3",
        "1e5x",
        "1e5.0",
        "0x1p3",
        "inf",
        "-inf",
        "+Infinity",
        "INFINITY",
        "infinit",
        "nan",
        "-NaN",
        "+nan",
        "nano",
        " 1.5 ",
        "\u{3000}2.5\u{a0}",
        "1 .5",
        "1e400",
        "-1e400",
        "1e-400",
        "1e99999999999999999999",
        "1e-99999999999999999999",
        "0e99999999999999999999",
        "0.0000000000000000000000000000000000000001e40",
        "2.2250738585072011e-308",
        "2.2250738585072012e-308",
        "4.9406564584124654e-324",
        "2.4703282292062327e-324",
        "2.4703282292062328e-324",
        "1.7976931348623157e308",
        "1.7976931348623158e308",
        "1.7976931348623159e308",
        "9007199254740993",
        "9007199254740992.5",
        "9007199254740993.0001",
        "123456789012345678901234567890",
        "0.1",
        "1E5",
        "1e+5",
        "00012.500",
        "-0",
        "-0.0e0",
    ] {
        check(text.as_bytes());
    }
    for zeros in [1, 100, 400, 70_000] {
        check(format!("0.{}1e{}", "0".repeat(zeros), zeros).as_bytes());
        check(format!("1{}e-{}", "0".repeat(zeros), zeros).as_bytes());
        check(format!("1.{}1", "0".repeat(zeros)).as_bytes());
        check(format!("9007199254740993.{}1", "0".repeat(zeros)).as_bytes());
        check(format!("9007199254740993.{}", "0".repeat(zeros)).as_bytes());
    }
    for text in texts() {
        check(&text);
    }
    for value in doubles(30_000) {
        check(value.to_string().as_bytes());
        check(format!("{value:e}").as_bytes());
    }
    let mut rng = Rng(19);
    for round in 0..60_000 {
        let digits: String = (0..1 + rng.below(if round % 9 == 0 { 60 } else { 22 }))
            .map(|_| (b'0' + rng.below(10) as u8) as char)
            .collect();
        let (whole, rest) = digits.split_at(rng.below(digits.len() + 1));
        let range = if round % 2 == 0 { 700 } else { 50 };
        let exponent = rng.below(range) as i64 - range as i64 / 2;
        check(format!("{whole}.{rest}e{exponent}").as_bytes());
    }
    for round in 0..3000 {
        let bits = (rng.next() >> 1) % (0x7fe << 52);
        let bits = if round % 4 == 0 {
            bits % (1 << 52)
        } else {
            bits
        };
        let (field, fraction) = ((bits >> 52) as i32, bits % (1 << 52));
        let (mant, exp) = if field == 0 {
            (fraction, -1074)
        } else {
            (fraction | 1 << 52, field - 1075)
        };
        let midpoint = exact_decimal(2 * mant + 1, exp - 1);
        check(midpoint.as_bytes());
        let (head, tail) = midpoint
            .split_once('e')
            .map_or((midpoint.as_str(), String::new()), |(h, t)| {
                (h, format!("e{t}"))
            });
        check(format!("{head}.{}1{tail}", "0".repeat(rng.below(900))).as_bytes());
        let mut below = head.as_bytes().to_vec();
        if let Some(last) = below.iter().rposition(|&b| b != b'0') {
            below[last] -= 1;
            below[last + 1..].fill(b'9');
        }
        below.extend_from_slice(tail.as_bytes());
        check(&below);
    }
}

fn show_all(api: &Api, kind: &str) {
    let mut rng = Rng(20);
    let ints: Vec<u64> = [
        0,
        1,
        9,
        10,
        u64::MAX,
        i64::MAX as u64,
        i64::MIN as u64,
        10u64.pow(19),
    ]
    .into_iter()
    .chain((0..300).map(|_| rng.next() >> rng.below(64)))
    .collect();
    let floats: Vec<f64> = doubles(0)
        .into_iter()
        .step_by(17)
        .chain([f64::NAN, -0.0])
        .collect();
    let singles = [
        0.0,
        -0.0,
        0.1,
        1.1,
        16777216.0,
        3.4028235e38,
        1e-45,
        f32::NAN,
        f32::INFINITY,
        -f32::INFINITY,
    ];
    let codes = [
        0, 65, 0x7f, 0x80, 0x7ff, 0x800, 0xd800, 0xdfff, 0xffff, 0x1_0000, 0x10_ffff, 0x11_0000,
    ];
    let mut words = texts();
    words.truncate(500);
    words.push(vec![b'q'; 100_000]);
    macro_rules! family {
        ($i64:ident $u64:ident $i128:ident $u128:ident $f64:ident $f32:ident $bool:ident $char:ident $str:ident) => {{
            for (at, &v) in ints.iter().enumerate() {
                let hi = ints[(at * 7 + 3) % ints.len()];
                (api.$i64)(v as i64);
                (api.$u64)(v);
                (api.$i128)(v, hi);
                (api.$i128)(v, (v as i64 >> 63) as u64);
                (api.$u128)(v, hi);
                (api.$u128)(v, hi % 5);
            }
            floats.iter().for_each(|&v| (api.$f64)(v));
            singles.iter().for_each(|&v| (api.$f32)(v));
            [0, 1, 2, 255].into_iter().for_each(|v| (api.$bool)(v));
            codes.into_iter().for_each(|v| (api.$char)(v));
            words
                .iter()
                .for_each(|w| (api.$str)(w.as_ptr(), w.len() as u64));
            (api.$str)(std::ptr::null(), 3);
        }};
    }
    match kind {
        "echo" => family!(fol_rt_echo_i64 fol_rt_echo_u64 fol_rt_echo_i128 fol_rt_echo_u128
            fol_rt_echo_f64 fol_rt_echo_f32 fol_rt_echo_bool fol_rt_echo_char fol_rt_echo_str),
        "write" => {
            family!(fol_rt_write_i64 fol_rt_write_u64 fol_rt_write_i128 fol_rt_write_u128
                fol_rt_write_f64 fol_rt_write_f32 fol_rt_write_bool fol_rt_write_char fol_rt_write_str);
            for word in &words {
                (api.fol_rt_write_lit)(word.as_ptr(), word.len() as u64);
                (api.fol_rt_write_newline)();
                (api.fol_rt_write_err_str)(word.as_ptr(), word.len() as u64);
            }
        }
        _ => {
            family!(fol_rt_eprintln_i64 fol_rt_eprintln_u64 fol_rt_eprintln_i128 fol_rt_eprintln_u128
            fol_rt_eprintln_f64 fol_rt_eprintln_f32 fol_rt_eprintln_bool fol_rt_eprintln_char fol_rt_eprintln_str)
        }
    }
}

type Fault = (&'static str, fn(&Api));

fn message(call: extern "C" fn(Bytes, u64) -> !, text: &[u8]) -> ! {
    call(text.as_ptr(), text.len() as u64)
}

const FAULTS: &[Fault] = &[
    ("panic_plain", |a| message(a.fol_rt_panic_msg, b"boom")),
    ("panic_empty", |a| message(a.fol_rt_panic_msg, b"")),
    ("panic_null", |a| (a.fol_rt_panic_msg)(std::ptr::null(), 9)),
    ("panic_prefixed", |a| {
        message(a.fol_rt_panic_msg, b"fol runtime fault: x")
    }),
    ("panic_bare_prefix", |a| {
        message(a.fol_rt_panic_msg, b"fol runtime fault:")
    }),
    ("panic_short_prefix", |a| {
        message(a.fol_rt_panic_msg, b"fol runtime fault")
    }),
    ("panic_wide", |a| {
        message(a.fol_rt_panic_msg, "é日😀".as_bytes())
    }),
    ("panic_broken", |a| {
        message(a.fol_rt_panic_msg, b"a\xff\xe2\x82b")
    }),
    ("panic_oversized", |a| {
        (a.fol_rt_panic_msg)(b"x".as_ptr(), u64::MAX)
    }),
    ("panic_u64", |a| (a.fol_rt_panic_u64)(u64::MAX)),
    ("panic_i128_min", |a| (a.fol_rt_panic_i128)(0, 1 << 63)),
    ("panic_i128_small", |a| {
        (a.fol_rt_panic_i128)(u64::MAX, u64::MAX)
    }),
    ("panic_u128", |a| (a.fol_rt_panic_u128)(u64::MAX, u64::MAX)),
    ("panic_overflow", |a| (a.fol_rt_panic_overflow)()),
    ("panic_div_zero", |a| (a.fol_rt_panic_div_zero)()),
    ("panic_bounds", |a| (a.fol_rt_panic_bounds)(7, 3)),
    ("panic_bounds_negative", |a| {
        (a.fol_rt_panic_bounds)(i64::MIN, 0)
    }),
    ("panic_unwrap", |a| (a.fol_rt_panic_unwrap)()),
    ("panic_unwrap_opt", |a| (a.fol_rt_panic_unwrap_opt)()),
    ("panic_unwrap_err", |a| (a.fol_rt_panic_unwrap_err)()),
    ("panic_null_handle", |a| {
        (a.fol_rt_panic_null_foreign_handle)()
    }),
    ("assert_empty", |a| message(a.fol_rt_assert_fail, b"")),
    ("assert_message", |a| {
        message(a.fol_rt_assert_fail, b"x > \xc3 0")
    }),
    ("char_ascii", |a| {
        (a.fol_rt_str_char)(b"abc".as_ptr(), 3, 3);
    }),
    ("char_negative", |a| {
        (a.fol_rt_str_char)(b"abc".as_ptr(), 3, -1);
    }),
    ("char_empty", |a| {
        (a.fol_rt_str_char)(std::ptr::null(), 0, 0);
    }),
    ("char_wide", |a| {
        (a.fol_rt_str_char)("é日\u{ff}".as_ptr(), 7, 40);
    }),
    ("char_broken", |a| {
        (a.fol_rt_str_char)(b"\xffa\xe2\x82".as_ptr(), 4, 3);
    }),
    ("length_overflow", |a| {
        (a.fol_rt_str_char_len)(b"x".as_ptr(), 1 << 63);
    }),
    ("cstr_null", |a| {
        (a.fol_rt_cstr_validate)(std::ptr::null(), 1)
    }),
    ("cstr_interior", |a| {
        (a.fol_rt_cstr_validate)(b"a\0b".as_ptr(), 3)
    }),
    ("cstr_overflow", |a| {
        (a.fol_rt_cstr_validate)(b"a".as_ptr(), i64::MAX as u64)
    }),
    ("cstr_new_interior", |a| {
        (a.fol_rt_cstr_new)([0u8].as_ptr(), 1);
    }),
    ("vec_unaligned", |a| {
        let words = [0u32; 2];
        let vec = FolCVec {
            ptr: unsafe { (words.as_ptr() as *mut u8).add(1) },
            len: 1,
            cap: 1,
        };
        take_str(|out| (a.fol_rt_str_from_chars)(&vec, out));
    }),
    ("vec_oversized", |a| {
        let words = [0u32; 2];
        let vec = FolCVec {
            ptr: words.as_ptr() as *mut u8,
            len: 1 << 61,
            cap: 1 << 61,
        };
        take_str(|out| (a.fol_rt_str_from_chars)(&vec, out));
    }),
];

/// Prints to a stream that rejects writes, then exits with status 3.
fn print_to_unwritable(api: &Api, target: &str) -> ! {
    use std::os::fd::AsRawFd;

    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let full = std::fs::File::create("/dev/full").expect("/dev/full");
    let (from, to) = match target {
        "closed_stdout" => (writer.as_raw_fd(), 1),
        "closed_stderr" => (writer.as_raw_fd(), 2),
        _ => (full.as_raw_fd(), 1),
    };
    assert_eq!(unsafe { dup2(from, to) }, to);
    (api.fol_rt_eprintln_i64)(5);
    (api.fol_rt_echo_i64)(5);
    (api.fol_rt_write_str)(b"x".as_ptr(), 1);
    std::process::exit(3);
}

/// Runs one case in a child process with both output streams on files.
#[test]
fn child_case() {
    use std::os::fd::AsRawFd;

    let Ok(case) = std::env::var(CASE_ENV) else {
        return;
    };
    let out = PathBuf::from(std::env::var_os(OUT_ENV).expect("output path"));
    let library = std::env::var_os(LIB_ENV).expect("library");
    let api = Api::loaded(open_library(Path::new(&library)));
    for (suffix, fd) in [("out", 1), ("err", 2)] {
        let file = std::fs::File::create(out.with_extension(suffix)).expect("capture file");
        assert_eq!(unsafe { dup2(file.as_raw_fd(), fd) }, fd);
    }
    if let Some(target) = case.strip_prefix("unwritable_") {
        print_to_unwritable(&api, target);
    }
    match FAULTS.iter().find(|(name, _)| *name == case) {
        Some((_, fault)) => fault(&api),
        None => show_all(&api, &case),
    }
    std::process::exit(0);
}

fn run_child(library: &Path, case: &str) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    let out = library.with_file_name(case);
    let status = Command::new(std::env::current_exe().expect("test binary"))
        .args(["child_case", "--exact", "--nocapture"])
        .env(CASE_ENV, case)
        .env(LIB_ENV, library)
        .env(OUT_ENV, &out)
        .output()
        .expect("run child")
        .status;
    let read = |suffix| std::fs::read(out.with_extension(suffix)).expect("captured output");
    (status.code(), read("out"), read("err"))
}

/// Checks the exit status of a case and its recorded output.
fn expect_child(library: &Path, case: &str, status: i32) {
    let (code, out, err) = run_child(library, case);
    assert_eq!(code, Some(status), "{case}");
    let [out, err] = [out, err].map(|text| String::from_utf8_lossy(&text).into_owned());
    expect("str_faults", case, &format!("printed {out:?}\n{err}"));
}

#[test]
fn printed_output_matches() {
    let Some(library) = library() else { return };
    for case in ["echo", "write", "eprintln"] {
        show_all(&Api::model(), case);
        let [out, err] = model::PRINTED.take();
        assert!(out.len() + err.len() > 100_000, "{case} printed too little");
        let printed = run_child(library, case);
        assert!(printed == (Some(0), out, err), "{case} output differs");
    }
}

#[test]
fn unwritable_streams_match() {
    let Some(library) = library() else { return };
    for (case, status) in [
        ("unwritable_closed_stdout", 0),
        ("unwritable_closed_stderr", 3),
        ("unwritable_full_stdout", 3),
    ] {
        expect_child(library, case, status);
    }
}

#[test]
fn faults_match() {
    let Some(library) = library() else { return };
    for (case, _) in FAULTS {
        expect_child(library, case, 101);
    }
}

#[test]
fn stored_files_match() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let Some(p) = pair() else { return };
    let root = library().expect("library built").with_file_name("stored");
    std::fs::create_dir_all(root.join("folder")).expect("store dir");
    let base = root.as_os_str().as_bytes();
    let under = |name: &[u8]| [base, b"/", name].concat();
    let deep = format!("{}deep", "./".repeat(300));
    let endless = format!("{}deep", "./".repeat(3000));
    let mut contents = texts();
    contents.truncate(200);
    contents.push(b"long \xff".repeat(300_000));
    contents.push(b"short".to_vec());
    let store = |api: &Api, path: &[u8], data: &[u8], raw: bool| {
        let (at, len) = (path.as_ptr(), path.len() as u64);
        let status = if raw {
            (api.fol_rt_write_bytes)(at, len, &header(data))
        } else {
            (api.fol_rt_write_file)(at, len, data.as_ptr(), data.len() as u64)
        };
        let real = PathBuf::from(String::from_utf8_lossy(path).into_owned());
        let regular = std::fs::metadata(&real).ok().filter(|meta| meta.is_file());
        let mode = regular.map(|meta| meta.permissions().mode());
        (status, mode, mode.and_then(|_| std::fs::read(&real).ok()))
    };
    for raw in [false, true] {
        let target = under(b"target");
        for data in &contents {
            let (status, _, _) = same!(p, data.len(), |a| store(a, &target, data, raw));
            assert_eq!(status, 0);
        }
        for (name, status) in [
            (under(deep.as_bytes()), 0),
            (under("é日".as_bytes()), 0),
            (under(b"broken\xff"), 0),
            (under(endless.as_bytes()), -1),
            (under(b"missing/x"), -1),
            (under(b"folder"), -1),
            (under(b"nul\0byte"), -1),
            (Vec::new(), -1),
            (b"/dev/full".to_vec(), -1),
        ] {
            let expected = store(&p.model, &name, b"data", raw);
            if name.starts_with(base) {
                let _ = std::fs::remove_file(String::from_utf8_lossy(&name).as_ref());
            }
            let fol = store(&p.fol, &name, b"data", raw);
            assert_eq!(
                expected,
                fol,
                "{}",
                String::from_utf8_lossy(&name[..name.len().min(120)])
            );
            assert_eq!(expected.0, status);
        }
    }
}

#[test]
fn concurrent_allocation_keeps_payloads_apart() {
    let Some(p) = pair() else { return };
    let api = p.fol;
    let workers: Vec<_> = (0..8u64)
        .map(|worker| {
            std::thread::spawn(move || {
                let mut rng = Rng(worker);
                let mut kept = Vec::new();
                for _ in 0..20_000 {
                    let value = rng.next() as i64;
                    let mut slot = FolCStr {
                        ptr: std::ptr::null(),
                        len: 0,
                    };
                    (api.fol_rt_int_to_str)(value, &mut slot);
                    kept.push((value, slot.ptr as usize, slot.len as usize));
                }
                kept.iter().all(|&(value, at, len)| {
                    let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, len) };
                    bytes == value.to_string().as_bytes()
                })
            })
        })
        .collect();
    for worker in workers {
        assert!(worker.join().expect("worker"), "payload overwritten");
    }
}
