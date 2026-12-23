//! The text routines written on the standard library's strings and numbers.
//!
//! Text results stay valid until the next one of the same thread. Printed
//! output is collected per thread.

use super::{Bytes, InVec, OutStr, OutVec};
use crate::layout::{FolCStr, FolCVec};
use std::cell::RefCell;
use std::hash::Hasher;

thread_local! {
    static TEXT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static WORDS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// What was printed to standard output and to standard error.
    pub static PRINTED: RefCell<[Vec<u8>; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}

fn bytes<'a>(text: Bytes, len: u64) -> &'a [u8] {
    if text.is_null() || len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(text, len as usize) }
}

fn lossy(text: Bytes, len: u64) -> String {
    String::from_utf8_lossy(bytes(text, len)).into_owned()
}

fn items<'a, T>(vec: InVec) -> &'a [T] {
    match unsafe { vec.as_ref() } {
        Some(vec) if !vec.ptr.is_null() => unsafe {
            std::slice::from_raw_parts(vec.ptr.cast(), vec.len as usize)
        },
        _ => &[],
    }
}

fn put(text: impl Into<Vec<u8>>, out: OutStr) {
    TEXT.with_borrow_mut(|kept| {
        *kept = text.into();
        let (ptr, len) = (kept.as_ptr(), kept.len() as u64);
        unsafe { out.write(FolCStr { ptr, len }) };
    });
}

fn vec_of<T>(items: &mut Vec<T>) -> FolCVec {
    FolCVec {
        ptr: items.as_mut_ptr().cast(),
        len: items.len() as u64,
        cap: items.len() as u64,
    }
}

fn letter(code: u32) -> char {
    char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// A position, or -1 without one.
fn position(found: Option<usize>) -> i64 {
    found.map_or(-1, |at| at as i64)
}

pub extern "C" fn fol_rt_str_concat(a: Bytes, a_len: u64, b: Bytes, b_len: u64, out: OutStr) {
    put([bytes(a, a_len), bytes(b, b_len)].concat(), out);
}

pub extern "C" fn fol_rt_str_cmp(a: Bytes, a_len: u64, b: Bytes, b_len: u64) -> i64 {
    bytes(a, a_len).cmp(bytes(b, b_len)) as i64
}

pub extern "C" fn fol_rt_str_eq(a: Bytes, a_len: u64, b: Bytes, b_len: u64) -> u8 {
    u8::from(bytes(a, a_len) == bytes(b, b_len))
}

pub use fol_rt_str_eq as fol_rt_bytes_equal_ct;

pub extern "C" fn fol_rt_str_char_len(text: Bytes, len: u64) -> i64 {
    lossy(text, len).chars().count() as i64
}

/// Moves a byte position up to the next start of a character.
fn boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

pub extern "C" fn fol_rt_str_sub(text: Bytes, len: u64, start: i64, count: i64, out: OutStr) {
    let text = lossy(text, len);
    let clamp = |at: i64| at.clamp(0, text.len() as i64) as usize;
    let from = boundary(&text, clamp(start));
    let until = clamp(start.max(0).saturating_add(count.max(0))).max(from);
    put(&text[from..boundary(&text, until)], out);
}

pub extern "C" fn fol_rt_str_char(text: Bytes, len: u64, at: i64) -> u32 {
    lossy(text, len).chars().nth(at as usize).unwrap().into()
}

pub extern "C" fn fol_rt_str_byte(text: Bytes, len: u64, at: i64) -> i64 {
    let at = usize::try_from(at).unwrap_or(usize::MAX);
    bytes(text, len).get(at).map_or(-1, |&byte| i64::from(byte))
}

pub extern "C" fn fol_rt_str_find(text: Bytes, len: u64, part: Bytes, part_len: u64) -> i64 {
    position(lossy(text, len).find(&lossy(part, part_len)))
}

pub extern "C" fn fol_rt_str_find_from(
    text: Bytes,
    len: u64,
    part: Bytes,
    part_len: u64,
    start: i64,
) -> i64 {
    let start = usize::try_from(start).unwrap_or(usize::MAX);
    let text = lossy(text, len);
    let found = text
        .get(start..)
        .and_then(|rest| rest.find(&lossy(part, part_len)));
    position(found.map(|at| start + at))
}

pub extern "C" fn fol_rt_str_replace(
    text: Bytes,
    len: u64,
    from: Bytes,
    from_len: u64,
    to: Bytes,
    to_len: u64,
    out: OutStr,
) {
    let (text, from) = (lossy(text, len), lossy(from, from_len));
    match from.as_str() {
        "" => put(text, out),
        from => put(text.replace(from, &lossy(to, to_len)), out),
    }
}

pub extern "C" fn fol_rt_str_trim(text: Bytes, len: u64, out: OutStr) {
    put(lossy(text, len).trim(), out);
}

pub extern "C" fn fol_rt_str_valid_utf8(text: Bytes, len: u64) -> u8 {
    u8::from(std::str::from_utf8(bytes(text, len)).is_ok())
}

pub extern "C" fn fol_rt_str_char_index(text: Bytes, len: u64, at: i64) -> i64 {
    let text = lossy(text, len);
    let mut starts = text.char_indices().map(|(at, _)| at).chain([text.len()]);
    position(usize::try_from(at).ok().and_then(|at| starts.nth(at)))
}

pub extern "C" fn fol_rt_str_bytes(text: Bytes, len: u64, out: OutVec) {
    TEXT.with_borrow_mut(|kept| {
        *kept = bytes(text, len).to_vec();
        unsafe { out.write(vec_of(kept)) };
    });
}

pub extern "C" fn fol_rt_str_from_bytes(vec: InVec, out: OutStr) {
    let text = std::str::from_utf8(items(vec));
    put(text.unwrap_or_default(), out);
}

pub extern "C" fn fol_rt_str_chars(text: Bytes, len: u64, out: OutVec) {
    WORDS.with_borrow_mut(|kept| {
        *kept = lossy(text, len).chars().map(u32::from).collect();
        unsafe { out.write(vec_of(kept)) };
    });
}

pub extern "C" fn fol_rt_str_from_chars(vec: InVec, out: OutStr) {
    let codes: &[u32] = items(vec);
    put(
        codes.iter().map(|&code| letter(code)).collect::<String>(),
        out,
    );
}

pub extern "C" fn fol_rt_str_from_cstr(text: Bytes, out: OutStr) {
    let len = match text.is_null() {
        true => 0,
        false => unsafe { std::ffi::CStr::from_ptr(text.cast()) }.count_bytes(),
    };
    put(lossy(text, len as u64), out);
}

pub extern "C" fn fol_rt_utf8_prefix_len(vec: InVec) -> i64 {
    let bytes = items(vec);
    std::str::from_utf8(bytes).map_or_else(|error| error.valid_up_to(), str::len) as i64
}

pub extern "C" fn fol_rt_bytes_valid_utf8(vec: InVec) -> u8 {
    u8::from(std::str::from_utf8(items(vec)).is_ok())
}

/// SipHash-2-4 with a zero key.
#[allow(deprecated)]
pub extern "C" fn fol_rt_hash_bytes(text: Bytes, len: u64) -> i64 {
    let mut hasher = std::hash::SipHasher::new();
    hasher.write(bytes(text, len));
    hasher.finish() as i64
}

pub extern "C" fn fol_rt_byte_to_str(byte: i64, out: OutStr) {
    let byte = u8::try_from(byte).ok().filter(u8::is_ascii);
    put(Vec::from_iter(byte), out);
}

pub extern "C" fn fol_rt_chr_to_str(code: u32, out: OutStr) {
    put(letter(code).to_string(), out);
}

pub extern "C" fn fol_rt_chr_is_space(code: u32) -> u8 {
    u8::from(letter(code).is_whitespace())
}

pub extern "C" fn fol_rt_cstr_validate(text: Bytes, len: u64) {
    assert!(!bytes(text, len).contains(&0));
}

pub extern "C" fn fol_rt_cstr_new(text: Bytes, len: u64) -> *mut u8 {
    let text = std::ffi::CString::new(bytes(text, len)).unwrap();
    text.into_raw().cast()
}

pub extern "C" fn fol_rt_cstr_free(text: *mut u8, _len: u64) {
    drop(unsafe { std::ffi::CString::from_raw(text.cast()) });
}

pub extern "C" fn fol_rt_int_to_str(value: i64, out: OutStr) {
    put(value.to_string(), out);
}

pub extern "C" fn fol_rt_float_to_str(value: f64, out: OutStr) {
    put(value.to_string().replace("NaN", "nan"), out);
}

pub extern "C" fn fol_rt_float_to_str_fixed(value: f64, places: i64, out: OutStr) {
    let places = places.clamp(0, 17) as usize;
    put(format!("{value:.places$}"), out);
}

fn parsed<T>(value: Option<T>, failed: T, ok: *mut u8) -> T {
    if !ok.is_null() {
        unsafe { ok.write(u8::from(value.is_some())) };
    }
    value.unwrap_or(failed)
}

pub extern "C" fn fol_rt_parse_int(text: Bytes, len: u64, ok: *mut u8) -> i64 {
    parsed(lossy(text, len).trim().parse().ok(), 0, ok)
}

pub extern "C" fn fol_rt_parse_flt(text: Bytes, len: u64, ok: *mut u8) -> f64 {
    parsed(lossy(text, len).trim().parse().ok(), 0.0, ok)
}

pub extern "C" fn fol_rt_parse_flt_strict(text: Bytes, len: u64, ok: *mut u8) -> f64 {
    let text = lossy(text, len);
    let value = text.parse().ok().filter(|value: &f64| value.is_finite());
    parsed(value.filter(|_| text.trim() == text), f64::NAN, ok)
}

pub extern "C" fn fol_rt_fast_fnv1a_32(text: Bytes, len: u64) -> i64 {
    let step = |hash: u32, &byte: &u8| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    bytes(text, len).iter().fold(0x811c_9dc5, step).into()
}

/// The reflected CRC-32 of IEEE 802.3, bit by bit.
pub extern "C" fn fol_rt_fast_crc32(text: Bytes, len: u64) -> i64 {
    let mut crc = u32::MAX;
    for &byte in bytes(text, len) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((crc & 1) * 0xedb8_8320);
        }
    }
    (!crc).into()
}

pub extern "C" fn fol_rt_fast_crc32_hex(text: Bytes, len: u64, out: OutStr) {
    put(format!("{:08x}", fol_rt_fast_crc32(text, len)), out);
}

/// The first 32 bits after the point of a root of each of the first primes.
fn root_bits<const COUNT: usize>(root: fn(f64) -> f64) -> [u32; COUNT] {
    let mut primes = (2_u32..).filter(|number| (2..*number).all(|part| number % part != 0));
    std::array::from_fn(|_| {
        let root = root(primes.next().unwrap().into());
        (root.fract() * 2_f64.powi(32)) as u32
    })
}

pub extern "C" fn fol_rt_fast_sha256_bytes_hex(text: Bytes, len: u64, out: OutStr) {
    static ROUNDS: std::sync::OnceLock<[u32; 64]> = std::sync::OnceLock::new();
    let rounds = ROUNDS.get_or_init(|| root_bits(f64::cbrt));
    let mut state: [u32; 8] = root_bits(f64::sqrt);
    let mut message = bytes(text, len).to_vec();
    message.push(0x80);
    message.resize((message.len() + 8).next_multiple_of(64) - 8, 0);
    message.extend((len * u64::from(!text.is_null()) * 8).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut words: Vec<u32> = block
            .chunks_exact(4)
            .map(|word| u32::from_be_bytes(word.try_into().unwrap()))
            .collect();
        for at in 16..64 {
            let (a, b) = (words[at - 15], words[at - 2]);
            let a = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
            let b = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
            let sum = [words[at - 16], a, words[at - 7], b];
            words.push(sum.into_iter().fold(0, u32::wrapping_add));
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (word, round) in words.into_iter().zip(rounds) {
            let mix = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let sum = [h, mix, e & f ^ !e & g, *round, word];
            let first = sum.into_iter().fold(0, u32::wrapping_add);
            let mix = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let second = mix.wrapping_add(a & b ^ a & c ^ b & c);
            (h, g, f, e) = (g, f, e, d.wrapping_add(first));
            (d, c, b, a) = (c, b, a, first.wrapping_add(second));
        }
        for (part, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *part = part.wrapping_add(value);
        }
    }
    put(state.map(|part| format!("{part:08x}")).concat(), out);
}

pub extern "C" fn fol_rt_fast_hex_encode(text: Bytes, len: u64, out: OutStr) {
    let pairs = bytes(text, len).iter().map(|byte| format!("{byte:02x}"));
    put(pairs.collect::<String>(), out);
}

/// Publishes decoded bytes if there are any and they are text.
fn put_decoded(decoded: Option<Vec<u8>>, out: OutStr) {
    let text = decoded.and_then(|bytes| String::from_utf8(bytes).ok());
    put(text.unwrap_or_default(), out);
}

pub extern "C" fn fol_rt_fast_hex_decode(text: Bytes, len: u64, out: OutStr) {
    let digit = |byte: u8| (byte as char).to_digit(16);
    let pairs = bytes(text, len).chunks(2).map(|pair| {
        let &[high, low] = pair else { return None };
        Some((digit(high)? * 16 + digit(low)?) as u8)
    });
    put_decoded(pairs.collect(), out);
}

fn digits() -> impl Iterator<Item = u8> {
    (b'A'..=b'Z')
        .chain(b'a'..=b'z')
        .chain(b'0'..=b'9')
        .chain(*b"+/")
}

pub extern "C" fn fol_rt_fast_base64_encode(text: Bytes, len: u64, out: OutStr) {
    let digits: Vec<u8> = digits().collect();
    let mut coded = Vec::new();
    for group in bytes(text, len).chunks(3) {
        let word = |at: usize| u32::from(*group.get(at).unwrap_or(&0));
        let bits = word(0) << 16 | word(1) << 8 | word(2);
        for place in 0..4 {
            let digit = digits[(bits >> (18 - 6 * place) & 63) as usize];
            coded.push(if place > group.len() { b'=' } else { digit });
        }
    }
    put(coded, out);
}

/// Bits left over in the last digit are ignored.
pub extern "C" fn fol_rt_fast_base64_decode(text: Bytes, len: u64, out: OutStr) {
    let text = bytes(text, len);
    let padding = text.iter().rev().take(2).take_while(|&&byte| byte == b'=');
    let coded = &text[..text.len() - padding.count()];
    let mut decoded = Vec::new();
    let (mut bits, mut count) = (0_u32, 0);
    for &byte in coded {
        let Some(digit) = digits().position(|digit| digit == byte) else {
            return put("", out);
        };
        bits = bits << 6 | digit as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            decoded.push((bits >> count) as u8);
        }
    }
    put_decoded((text.len() % 4 == 0).then_some(decoded), out);
}

fn print(stream: usize, text: &[u8], end: &str) {
    PRINTED.with_borrow_mut(|printed| {
        printed[stream].extend_from_slice(text);
        printed[stream].extend_from_slice(end.as_bytes());
    });
}

/// Printing routines by stream, line end and shown value.
macro_rules! printing {
    ($($name:ident($($argument:ident: $type:ty),*) = $stream:literal, $end:literal, $value:expr;)*) => {
        $(pub extern "C" fn $name($($argument: $type),*) {
            print($stream, $value.to_string().as_bytes(), $end);
        })*
    };
}

fn wide(low: u64, high: u64) -> u128 {
    u128::from(high) << 64 | u128::from(low)
}

printing! {
    fol_rt_echo_i64(value: i64) = 0, "\n", value;
    fol_rt_echo_u64(value: u64) = 0, "\n", value;
    fol_rt_echo_f64(value: f64) = 0, "\n", value;
    fol_rt_echo_f32(value: f32) = 0, "\n", value;
    fol_rt_echo_bool(value: u8) = 0, "\n", (value != 0);
    fol_rt_echo_char(value: u32) = 0, "\n", letter(value);
    fol_rt_echo_i128(low: u64, high: u64) = 0, "\n", (wide(low, high) as i128);
    fol_rt_echo_u128(low: u64, high: u64) = 0, "\n", wide(low, high);
    fol_rt_write_i64(value: i64) = 0, "", value;
    fol_rt_write_u64(value: u64) = 0, "", value;
    fol_rt_write_f64(value: f64) = 0, "", value;
    fol_rt_write_f32(value: f32) = 0, "", value;
    fol_rt_write_bool(value: u8) = 0, "", (value != 0);
    fol_rt_write_char(value: u32) = 0, "", letter(value);
    fol_rt_write_i128(low: u64, high: u64) = 0, "", (wide(low, high) as i128);
    fol_rt_write_u128(low: u64, high: u64) = 0, "", wide(low, high);
    fol_rt_write_newline() = 0, "\n", "";
    fol_rt_eprintln_i64(value: i64) = 1, "\n", value;
    fol_rt_eprintln_u64(value: u64) = 1, "\n", value;
    fol_rt_eprintln_f64(value: f64) = 1, "\n", value;
    fol_rt_eprintln_f32(value: f32) = 1, "\n", value;
    fol_rt_eprintln_bool(value: u8) = 1, "\n", (value != 0);
    fol_rt_eprintln_char(value: u32) = 1, "\n", letter(value);
    fol_rt_eprintln_i128(low: u64, high: u64) = 1, "\n", (wide(low, high) as i128);
    fol_rt_eprintln_u128(low: u64, high: u64) = 1, "\n", wide(low, high);
}

pub extern "C" fn fol_rt_echo_str(text: Bytes, len: u64) {
    print(0, bytes(text, len), "\n");
}

pub extern "C" fn fol_rt_write_str(text: Bytes, len: u64) {
    print(0, bytes(text, len), "");
}

pub use fol_rt_write_str as fol_rt_write_lit;

pub extern "C" fn fol_rt_write_err_str(text: Bytes, len: u64) {
    print(1, bytes(text, len), "");
}

pub extern "C" fn fol_rt_eprintln_str(text: Bytes, len: u64) {
    print(1, bytes(text, len), "\n");
}

fn stored(path: String, data: &[u8]) -> i64 {
    match std::fs::write(path, data) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

pub extern "C" fn fol_rt_write_file(path: Bytes, len: u64, text: Bytes, text_len: u64) -> i64 {
    stored(lossy(path, len), lossy(text, text_len).as_bytes())
}

pub extern "C" fn fol_rt_write_bytes(path: Bytes, len: u64, data: InVec) -> i64 {
    stored(lossy(path, len), items(data))
}
