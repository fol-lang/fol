//! Port of serde_json (MIT OR Apache-2.0, Copyright David Tolnay).

use super::error::{Error, ErrorCode};
use super::ryu;
use super::ToJson;

/// Output sink for [ToJson]: appends compact or pretty JSON to a byte buffer.
pub struct Writer {
    buf: Vec<u8>,
    pretty: bool,
    indent: usize,
    has_value: bool,
    value_mode: bool,
    error: Option<Error>,
}

/// State of an open object or array.
#[derive(Clone, Copy)]
pub struct Compound {
    first: bool,
    tag: Option<&'static str>,
}

impl Compound {
    #[doc(hidden)]
    #[inline]
    pub fn __reject_key(&mut self, key: &'static str) {
        self.tag = Some(key);
    }
}

impl Default for Writer {
    fn default() -> Self {
        Writer::new()
    }
}

impl Writer {
    /// Compact writer.
    pub fn new() -> Self {
        Writer::with_buffer(Vec::with_capacity(128), false)
    }

    /// Pretty writer: two-space indent, `": "` separators.
    pub fn pretty() -> Self {
        Writer::with_buffer(Vec::with_capacity(128), true)
    }

    /// Writer appending to an existing buffer.
    pub fn with_buffer(buf: Vec<u8>, pretty: bool) -> Self {
        Writer {
            buf,
            pretty,
            indent: 0,
            has_value: false,
            value_mode: false,
            error: None,
        }
    }

    pub(super) fn for_value() -> Self {
        let mut w = Writer::new();
        w.value_mode = true;
        w
    }

    /// True while building the text of a `to_value` conversion.
    pub fn is_value_mode(&self) -> bool {
        self.value_mode
    }

    /// Records the first error; the output is discarded by the caller.
    #[cold]
    pub fn fail(&mut self, error: Error) {
        if self.error.is_none() {
            self.error = Some(error);
        }
    }

    pub fn has_failed(&self) -> bool {
        self.error.is_some()
    }

    /// Returns the buffer, or the first recorded error.
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        match self.error {
            Some(error) => Err(error),
            None => Ok(self.buf),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn write_null(&mut self) {
        self.buf.extend_from_slice(b"null");
    }

    #[inline]
    pub fn write_bool(&mut self, value: bool) {
        if value {
            self.buf.extend_from_slice(b"true");
        } else {
            self.buf.extend_from_slice(b"false");
        }
    }

    #[inline]
    pub fn write_u64(&mut self, value: u64) {
        write_u64(&mut self.buf, value);
    }

    #[inline]
    pub fn write_i64(&mut self, value: i64) {
        if value < 0 {
            self.buf.push(b'-');
        }
        write_u64(&mut self.buf, value.unsigned_abs());
    }

    pub fn write_u128(&mut self, value: u128) {
        if self.value_mode && value > u64::MAX as u128 {
            self.fail(Error::syntax(ErrorCode::NumberOutOfRange, 0, 0));
            return;
        }
        write_u128(&mut self.buf, value);
    }

    pub fn write_i128(&mut self, value: i128) {
        if self.value_mode && (value < i64::MIN as i128 || value > u64::MAX as i128) {
            self.fail(Error::syntax(ErrorCode::NumberOutOfRange, 0, 0));
            return;
        }
        if value < 0 {
            self.buf.push(b'-');
        }
        write_u128(&mut self.buf, value.unsigned_abs());
    }

    #[inline]
    pub fn write_f64(&mut self, value: f64) {
        if value.is_finite() {
            ryu::write_f64(value, &mut self.buf);
        } else {
            self.write_null();
        }
    }

    #[inline]
    pub fn write_f32(&mut self, value: f32) {
        if self.value_mode {
            self.write_f64(value as f64);
        } else if value.is_finite() {
            ryu::write_f32(value, &mut self.buf);
        } else {
            self.write_null();
        }
    }

    /// Writes a quoted, escaped string.
    #[inline]
    pub fn write_str(&mut self, value: &str) {
        write_quoted(&mut self.buf, value.as_bytes());
    }

    /// Writes `value` verbatim; it must already be valid JSON.
    #[inline]
    pub fn write_raw(&mut self, value: &str) {
        self.buf.extend_from_slice(value.as_bytes());
    }

    #[inline]
    pub fn begin_object(&mut self) -> Compound {
        if self.pretty {
            self.indent += 1;
            self.has_value = false;
        }
        self.buf.push(b'{');
        Compound {
            first: true,
            tag: None,
        }
    }

    /// Writes the separator before a key; the key itself follows.
    #[inline]
    pub fn begin_key(&mut self, state: &mut Compound) {
        if self.pretty {
            self.pretty_separator(state.first);
        } else if !state.first {
            self.buf.push(b',');
        }
        state.first = false;
    }

    /// Writes the separator between a key and its value.
    #[inline]
    pub fn begin_value(&mut self) {
        if self.pretty {
            self.buf.extend_from_slice(b": ");
        } else {
            self.buf.push(b':');
        }
    }

    /// Marks the end of an object value or array element.
    #[inline]
    pub fn end_value(&mut self) {
        self.has_value = true;
    }

    /// Writes a string key followed by its separator.
    #[inline]
    pub fn key(&mut self, state: &mut Compound, key: &str) {
        if let Some(tag) = state.tag {
            if key == tag {
                self.fail(Error::duplicate_field(tag));
                return;
            }
        }
        self.begin_key(state);
        self.write_str(key);
        self.begin_value();
    }

    /// Writes one `"key": value` entry.
    #[inline]
    pub fn field<T: ?Sized + ToJson>(&mut self, state: &mut Compound, key: &str, value: &T) {
        self.key(state, key);
        value.to_json(self);
        self.end_value();
    }

    #[inline]
    pub fn end_object(&mut self, _state: Compound) {
        if self.pretty {
            self.pretty_close();
        }
        self.buf.push(b'}');
    }

    #[inline]
    pub fn begin_array(&mut self) -> Compound {
        if self.pretty {
            self.indent += 1;
            self.has_value = false;
        }
        self.buf.push(b'[');
        Compound {
            first: true,
            tag: None,
        }
    }

    /// Writes the separator before an array element.
    #[inline]
    pub fn begin_element(&mut self, state: &mut Compound) {
        if self.pretty {
            self.pretty_separator(state.first);
        } else if !state.first {
            self.buf.push(b',');
        }
        state.first = false;
    }

    /// Writes one array element.
    #[inline]
    pub fn element<T: ?Sized + ToJson>(&mut self, state: &mut Compound, value: &T) {
        self.begin_element(state);
        value.to_json(self);
        self.end_value();
    }

    #[inline]
    pub fn end_array(&mut self, _state: Compound) {
        if self.pretty {
            self.pretty_close();
        }
        self.buf.push(b']');
    }

    /// Writes `{"name": value}`, the externally tagged form of a variant.
    pub fn variant<T: ?Sized + ToJson>(&mut self, name: &str, value: &T) {
        let mut state = self.begin_object();
        self.field(&mut state, name, value);
        self.end_object(state);
    }

    /// Writes the key of a member named by a literal; `lit` is `,"key":` and `plain`
    /// says that `key` needs no escaping.
    #[doc(hidden)]
    #[inline(always)]
    pub fn __key(&mut self, state: &mut Compound, plain: bool, key: &str, lit: &'static str) {
        if !plain {
            self.key(state, key);
            return;
        }
        if let Some(tag) = state.tag {
            if key == tag {
                self.fail(Error::duplicate_field(tag));
                return;
            }
        }
        if self.pretty {
            self.begin_key(state);
            self.pretty_member(lit.as_bytes());
        } else if state.first {
            state.first = false;
            self.buf.extend_from_slice(&lit.as_bytes()[1..]);
        } else {
            self.buf.extend_from_slice(lit.as_bytes());
        }
    }

    /// Writes a string value given as a literal; `quoted` is `"value"`.
    #[doc(hidden)]
    #[inline(always)]
    pub fn __str(&mut self, plain: bool, value: &str, quoted: &'static str) {
        if plain {
            self.buf.extend_from_slice(quoted.as_bytes());
        } else {
            self.write_str(value);
        }
    }

    /// Opens an object and writes its first key, a literal; `lit` is `{"key":`.
    #[doc(hidden)]
    #[inline(always)]
    pub fn __open(&mut self, plain: bool, key: &str, lit: &'static str) -> Compound {
        if plain && !self.pretty {
            self.buf.extend_from_slice(lit.as_bytes());
            return Compound {
                first: false,
                tag: None,
            };
        }
        let mut state = self.begin_object();
        if plain {
            self.begin_key(&mut state);
            self.pretty_member(lit.as_bytes());
        } else {
            self.key(&mut state, key);
        }
        state
    }

    /// Opens an object and writes its first member, a literal key with a literal string
    /// value; `lit` is `{"key":"value"`.
    #[doc(hidden)]
    #[inline(always)]
    pub fn __open_entry(
        &mut self,
        plain: bool,
        key: &str,
        value: &str,
        lit: &'static str,
    ) -> Compound {
        if plain && !self.pretty {
            self.buf.extend_from_slice(lit.as_bytes());
            return Compound {
                first: false,
                tag: None,
            };
        }
        let mut state = self.begin_object();
        if plain {
            let (head, tail) = lit.as_bytes().split_at(key.len() + 4);
            self.begin_key(&mut state);
            self.pretty_member(head);
            self.buf.extend_from_slice(tail);
        } else {
            self.key(&mut state, key);
            self.write_str(value);
        }
        self.end_value();
        state
    }

    /// Pretty form of a member opener `X"key":`: writes `"key": `.
    #[inline(always)]
    fn pretty_member(&mut self, lit: &[u8]) {
        self.buf.extend_from_slice(&lit[1..lit.len() - 1]);
        self.buf.extend_from_slice(b": ");
    }

    #[inline]
    fn pretty_separator(&mut self, first: bool) {
        if !first {
            self.buf.push(b',');
        }
        self.buf.push(b'\n');
        self.write_indent();
    }

    #[inline]
    fn pretty_close(&mut self) {
        self.indent -= 1;
        if self.has_value {
            self.buf.push(b'\n');
            self.write_indent();
        }
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.buf.extend_from_slice(b"  ");
        }
    }
}

/// True when `s` can be written between quotes as is (nothing to escape).
#[doc(hidden)]
pub const fn __plain(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte < 0x20 || byte == b'"' || byte == b'\\' {
            return false;
        }
        i += 1;
    }
    true
}

const BB: u8 = b'b';
const TT: u8 = b't';
const NN: u8 = b'n';
const FF: u8 = b'f';
const RR: u8 = b'r';
const QU: u8 = b'"';
const BS: u8 = b'\\';
const UU: u8 = b'u';
const __: u8 = 0;

#[rustfmt::skip]
static ESCAPE: [u8; 256] = [
    UU, UU, UU, UU, UU, UU, UU, UU, BB, TT, NN, UU, FF, RR, UU, UU,
    UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU, UU,
    __, __, QU, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, BS, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
    __, __, __, __, __, __, __, __, __, __, __, __, __, __, __, __,
];

static HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

const LANES: u64 = 0x0101_0101_0101_0101;
const HIGH: u64 = 0x8080_8080_8080_8080;

/// High bit of each byte of `x` that needs escaping; the lowest one set is exact.
#[inline(always)]
fn escape_mask(x: u64) -> u64 {
    let quote = x ^ (LANES * b'"' as u64);
    let slash = x ^ (LANES * b'\\' as u64);
    let control = x.wrapping_sub(LANES * 0x20) & !x;
    let quote = quote.wrapping_sub(LANES) & !quote;
    let slash = slash.wrapping_sub(LANES) & !slash;
    (control | quote | slash) & HIGH
}

/// Appends `"`, the escaped string and `"`.
fn write_quoted(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'"');
    write_escaped(out, bytes);
    out.push(b'"');
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "avx2")]
unsafe fn find_escape_avx2(bytes: &[u8]) -> Option<usize> {
    use core::arch::x86_64::*;
    let zero = _mm256_setzero_si256();
    let ctrl_max = _mm256_set1_epi8(0x1f);
    let quote = _mm256_set1_epi8(b'"' as i8);
    let slash = _mm256_set1_epi8(b'\\' as i8);
    let mut i = 0usize;
    let ptr = bytes.as_ptr();
    while i + 32 <= bytes.len() {
        let v = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let is_ctrl = _mm256_cmpeq_epi8(_mm256_subs_epu8(v, ctrl_max), zero);
        let is_quote = _mm256_cmpeq_epi8(v, quote);
        let is_slash = _mm256_cmpeq_epi8(v, slash);
        let mask = _mm256_movemask_epi8(_mm256_or_si256(
            is_ctrl,
            _mm256_or_si256(is_quote, is_slash),
        )) as u32;
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 32;
    }
    None
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "sse2")]
unsafe fn find_escape_sse2(bytes: &[u8]) -> Option<usize> {
    use core::arch::x86_64::*;
    let zero = _mm_setzero_si128();
    let ctrl_max = _mm_set1_epi8(0x1f);
    let quote = _mm_set1_epi8(b'"' as i8);
    let slash = _mm_set1_epi8(b'\\' as i8);
    let mut i = 0usize;
    let ptr = bytes.as_ptr();
    while i + 16 <= bytes.len() {
        let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let is_ctrl = _mm_cmpeq_epi8(_mm_subs_epu8(v, ctrl_max), zero);
        let is_quote = _mm_cmpeq_epi8(v, quote);
        let is_slash = _mm_cmpeq_epi8(v, slash);
        let mask =
            _mm_movemask_epi8(_mm_or_si128(is_ctrl, _mm_or_si128(is_quote, is_slash))) as u32;
        if mask != 0 {
            return Some(i + mask.trailing_zeros() as usize);
        }
        i += 16;
    }
    None
}

/// Appends the escaped contents of a string (without quotes).
pub(super) fn write_escaped(out: &mut Vec<u8>, bytes: &[u8]) {
    let mut start = 0;
    let mut i = 0;
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            while i + 32 <= bytes.len() {
                #[allow(unsafe_code)]
                let hit = unsafe { find_escape_avx2(&bytes[i..]) };
                match hit {
                    Some(off) => {
                        i += off;
                        write_escape(out, &bytes[start..i], bytes[i]);
                        i += 1;
                        start = i;
                    }
                    None => {
                        i += (bytes.len() - i) & !31;
                        break;
                    }
                }
            }
        } else if bytes.len() >= 16 {
            while i + 16 <= bytes.len() {
                #[allow(unsafe_code)]
                let hit = unsafe { find_escape_sse2(&bytes[i..]) };
                match hit {
                    Some(off) => {
                        i += off;
                        write_escape(out, &bytes[start..i], bytes[i]);
                        i += 1;
                        start = i;
                    }
                    None => {
                        i += (bytes.len() - i) & !15;
                        break;
                    }
                }
            }
        }
    }
    while let Some(chunk) = bytes.get(i..i + 8) {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        let mask = escape_mask(u64::from_le_bytes(word));
        if mask == 0 {
            i += 8;
            continue;
        }
        i += (mask.trailing_zeros() / 8) as usize;
        write_escape(out, &bytes[start..i], bytes[i]);
        i += 1;
        start = i;
    }
    while i < bytes.len() {
        let byte = bytes[i];
        if ESCAPE[byte as usize] != 0 {
            write_escape(out, &bytes[start..i], byte);
            start = i + 1;
        }
        i += 1;
    }
    out.extend_from_slice(&bytes[start..]);
}

/// Appends the unescaped run before `byte`, then the escape sequence of `byte`.
#[inline]
fn write_escape(out: &mut Vec<u8>, run: &[u8], byte: u8) {
    out.extend_from_slice(run);
    match ESCAPE[byte as usize] {
        UU => out.extend_from_slice(&[
            b'\\',
            b'u',
            b'0',
            b'0',
            HEX_DIGITS[(byte >> 4) as usize],
            HEX_DIGITS[(byte & 0xF) as usize],
        ]),
        escape => out.extend_from_slice(&[b'\\', escape]),
    }
}

#[inline]
pub(super) fn write_u64(out: &mut Vec<u8>, n: u64) {
    if n < 10 {
        out.push(b'0' + n as u8);
    } else if n < 100 {
        let d = n as usize * 2;
        out.extend_from_slice(&ryu::DIGIT_TABLE[d..d + 2]);
    } else {
        write_u64_long(out, n);
    }
}

fn write_u64_long(out: &mut Vec<u8>, mut n: u64) {
    let lut = &ryu::DIGIT_TABLE;
    let mut buf = [0u8; 20];
    let mut curr = buf.len();
    while n >= 10000 {
        let rem = (n % 10000) as usize;
        n /= 10000;
        let d1 = (rem / 100) * 2;
        let d2 = (rem % 100) * 2;
        curr -= 4;
        buf[curr..curr + 2].copy_from_slice(&lut[d1..d1 + 2]);
        buf[curr + 2..curr + 4].copy_from_slice(&lut[d2..d2 + 2]);
    }
    let mut n = n as usize;
    if n >= 100 {
        let d1 = (n % 100) * 2;
        n /= 100;
        curr -= 2;
        buf[curr..curr + 2].copy_from_slice(&lut[d1..d1 + 2]);
    }
    if n < 10 {
        curr -= 1;
        buf[curr] = b'0' + n as u8;
    } else {
        let d1 = n * 2;
        curr -= 2;
        buf[curr..curr + 2].copy_from_slice(&lut[d1..d1 + 2]);
    }
    out.extend_from_slice(&buf[curr..]);
}

fn write_u128(out: &mut Vec<u8>, n: u128) {
    const TEN19: u128 = 10_000_000_000_000_000_000;
    if n <= u64::MAX as u128 {
        write_u64(out, n as u64);
        return;
    }
    let low = (n % TEN19) as u64;
    let rest = n / TEN19;
    if rest <= u64::MAX as u128 {
        write_u64(out, rest as u64);
    } else {
        write_u64(out, (rest / TEN19) as u64);
        write_padded19(out, (rest % TEN19) as u64);
    }
    write_padded19(out, low);
}

fn write_padded19(out: &mut Vec<u8>, n: u64) {
    let mut digits = Vec::with_capacity(20);
    write_u64(&mut digits, n);
    for _ in digits.len()..19 {
        out.push(b'0');
    }
    out.extend_from_slice(&digits);
}
