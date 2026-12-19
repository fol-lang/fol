//! Port of serde_json (MIT OR Apache-2.0, Copyright David Tolnay).

use std::fmt::Display;
use std::str;

use super::error::{Error, ErrorCode, ExpectedInSeq, Result, Unexpected};
use super::value::{Map, Number, Value};

/// Which deserializer semantics the reader currently emulates.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Reading JSON text directly: errors carry positions.
    Json,
    /// Reading buffered content of a tagged or untagged enum.
    Content,
    /// Reading the text of a `Value` for `from_value`.
    Value,
}

#[derive(Clone, Copy)]
enum Pending {
    None,
    SkipKey(&'static str),
    SkipFirst,
}

/// Saved reader position.
#[derive(Clone, Copy)]
pub struct Mark {
    index: usize,
    depth: u32,
}

/// Pull parser over a JSON document, the input of [FromJson](super::FromJson).
pub struct Reader<'de> {
    slice: &'de [u8],
    index: usize,
    depth: u32,
    mode: Mode,
    utf8: bool,
    exact: bool,
    fit_arrays: bool,
    num_start: usize,
    scratch: Vec<u8>,
    pending: Pending,
}

/// Iteration state of an object being read.
pub struct MapIter {
    first: bool,
    skip: Option<&'static str>,
    skipped: bool,
}

/// Iteration state of an array being read.
pub struct SeqIter {
    first: bool,
    count: usize,
}

/// Shape in which a struct was found: an object or an array of fields.
pub enum StructForm {
    Map(MapIter),
    Seq(SeqIter),
}

/// Shape of an externally tagged variant: `"name"` or `{"name": ...}`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EnumForm {
    Str,
    Map,
}

/// Remaining input of an internally tagged variant.
pub enum Body {
    Open(MapIter),
    AtMap(&'static str),
    AtSeq,
}

#[derive(Clone, Copy)]
enum ParserNumber {
    F64(f64),
    U64(u64),
    I64(i64),
}

impl ParserNumber {
    fn unexpected(self) -> Unexpected<'static> {
        match self {
            ParserNumber::F64(v) => Unexpected::Float(v),
            ParserNumber::U64(v) => Unexpected::Unsigned(v),
            ParserNumber::I64(v) => Unexpected::Signed(v),
        }
    }

    fn into_value(self) -> Value {
        Value::Number(match self {
            ParserNumber::F64(v) => Number::from_finite(v),
            ParserNumber::U64(v) => Number::from(v),
            ParserNumber::I64(v) => Number::from(v),
        })
    }
}

/// Narrows to `f32`, keeping the sign of NaN.
pub(super) fn narrow_f32(v: f64) -> f32 {
    let sign = if v.is_sign_positive() { 1.0 } else { -1.0 };
    (v as f32).copysign(sign)
}

macro_rules! overflow {
    ($a:ident * 10 + $b:ident, $c:expr) => {
        match $c {
            c => $a >= c / 10 && ($a > c / 10 || $b > c % 10),
        }
    };
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "avx2")]
unsafe fn skip_to_escape_avx2(bytes: &[u8]) -> usize {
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
            return i + mask.trailing_zeros() as usize;
        }
        i += 32;
    }
    i
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
#[target_feature(enable = "sse2")]
unsafe fn skip_to_escape_sse2(bytes: &[u8]) -> usize {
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
            return i + mask.trailing_zeros() as usize;
        }
        i += 16;
    }
    i
}

pub(super) const RAW_TOKEN: &str = "$serde_json::private::RawValue";

impl<'de> Reader<'de> {
    /// Reader over bytes whose strings are validated as UTF-8.
    pub fn from_slice(slice: &'de [u8]) -> Self {
        Reader::new(slice, true, Mode::Json)
    }

    /// Reader over text that is already valid UTF-8.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &'de str) -> Self {
        Reader::new(text.as_bytes(), false, Mode::Json)
    }

    pub(super) fn for_value(slice: &'de [u8]) -> Self {
        let mut reader = Reader::new(slice, false, Mode::Value);
        reader.exact = true;
        reader
    }

    fn with_depth(slice: &'de [u8], utf8: bool, mode: Mode, depth: u32) -> Self {
        let mut reader = Reader::new(slice, utf8, mode);
        reader.depth = depth;
        reader
    }

    /// Value-mode reader, in buffered-content mode when `content` is set.
    pub(super) fn for_value_part(slice: &'de [u8], content: bool) -> Self {
        let mut reader = Reader::for_value(slice);
        if content {
            reader.mode = Mode::Content;
        }
        reader
    }

    /// Value-mode reader whose arrays get exactly the capacity of their length.
    pub(super) fn for_to_value(slice: &'de [u8]) -> Self {
        let mut reader = Reader::for_value(slice);
        reader.fit_arrays = true;
        reader
    }

    fn new(slice: &'de [u8], utf8: bool, mode: Mode) -> Self {
        Reader {
            slice,
            index: 0,
            depth: 128,
            mode,
            utf8,
            exact: false,
            fit_arrays: false,
            num_start: 0,
            scratch: Vec::new(),
            pending: Pending::None,
        }
    }

    #[doc(hidden)]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    #[doc(hidden)]
    pub fn mark(&self) -> Mark {
        Mark {
            index: self.index,
            depth: self.depth,
        }
    }

    #[doc(hidden)]
    pub fn rewind(&mut self, mark: Mark) {
        self.index = mark.index;
        self.depth = mark.depth;
    }

    /// Fails unless only whitespace remains.
    pub fn end(&mut self) -> Result<()> {
        match self.parse_whitespace() {
            Some(_) => Err(self.peek_error(ErrorCode::TrailingCharacters)),
            None => Ok(()),
        }
    }

    fn position_of(&self, i: usize) -> (usize, usize) {
        let head = &self.slice[..i];
        let start_of_line = match head.iter().rposition(|&b| b == b'\n') {
            Some(position) => position + 1,
            None => 0,
        };
        let line = 1 + head[..start_of_line]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        (line, i - start_of_line)
    }

    #[cold]
    fn error(&self, code: ErrorCode) -> Error {
        if self.mode == Mode::Json {
            let (line, column) = self.position_of(self.index);
            Error::syntax(code, line, column)
        } else {
            Error::syntax(code, 0, 0)
        }
    }

    #[cold]
    fn peek_error(&self, code: ErrorCode) -> Error {
        if self.mode == Mode::Json {
            let (line, column) = self.position_of(self.slice.len().min(self.index + 1));
            Error::syntax(code, line, column)
        } else {
            Error::syntax(code, 0, 0)
        }
    }

    /// Gives a position-less error the current position (JSON text only).
    #[cold]
    pub fn fix_position(&self, err: Error) -> Error {
        if self.mode == Mode::Json {
            err.fix_position(|code| self.error(code))
        } else {
            err
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.slice.get(self.index).copied()
    }

    #[inline]
    fn peek_or_null(&self) -> u8 {
        self.peek().unwrap_or(0)
    }

    #[inline]
    fn eat_char(&mut self) {
        self.index += 1;
    }

    #[inline]
    fn next_char(&mut self) -> Option<u8> {
        let ch = self.peek();
        if ch.is_some() {
            self.index += 1;
        }
        ch
    }

    #[inline]
    fn next_char_or_null(&mut self) -> u8 {
        self.next_char().unwrap_or(0)
    }

    /// Skips whitespace and returns the next byte without consuming it.
    #[inline]
    pub fn parse_whitespace(&mut self) -> Option<u8> {
        loop {
            match self.peek() {
                Some(b' ' | b'\n' | b'\t' | b'\r') => self.eat_char(),
                other => return other,
            }
        }
    }

    #[inline]
    fn peek_value(&mut self) -> Result<u8> {
        match self.parse_whitespace() {
            Some(b) => Ok(b),
            None => Err(self.peek_error(ErrorCode::EofWhileParsingValue)),
        }
    }

    #[inline]
    fn enter(&mut self) -> Result<()> {
        self.depth -= 1;
        if self.depth == 0 {
            return Err(self.peek_error(ErrorCode::RecursionLimitExceeded));
        }
        Ok(())
    }

    fn take_pending(&mut self) -> Pending {
        std::mem::replace(&mut self.pending, Pending::None)
    }

    fn parse_ident(&mut self, ident: &[u8]) -> Result<()> {
        for expected in ident {
            match self.next_char() {
                None => return Err(self.error(ErrorCode::EofWhileParsingValue)),
                Some(next) => {
                    if next != *expected {
                        return Err(self.error(ErrorCode::ExpectedSomeIdent));
                    }
                }
            }
        }
        Ok(())
    }

    /* ---------------------------------------------------------------- numbers */

    fn parse_integer(&mut self, positive: bool) -> Result<ParserNumber> {
        self.num_start = if positive { self.index } else { self.index - 1 };
        let next = match self.next_char() {
            Some(b) => b,
            None => return Err(self.error(ErrorCode::EofWhileParsingValue)),
        };
        match next {
            b'0' => match self.peek_or_null() {
                b'0'..=b'9' => Err(self.peek_error(ErrorCode::InvalidNumber)),
                _ => self.parse_number(positive, 0),
            },
            c @ b'1'..=b'9' => {
                let mut significand = (c - b'0') as u64;
                loop {
                    match self.peek_or_null() {
                        c @ b'0'..=b'9' => {
                            let digit = (c - b'0') as u64;
                            if overflow!(significand * 10 + digit, u64::MAX) {
                                return Ok(ParserNumber::F64(
                                    self.parse_long_integer(positive, significand)?,
                                ));
                            }
                            self.eat_char();
                            significand = significand * 10 + digit;
                        }
                        _ => return self.parse_number(positive, significand),
                    }
                }
            }
            _ => Err(self.error(ErrorCode::InvalidNumber)),
        }
    }

    fn parse_number(&mut self, positive: bool, significand: u64) -> Result<ParserNumber> {
        Ok(match self.peek_or_null() {
            b'.' => ParserNumber::F64(self.parse_decimal(positive, significand, 0)?),
            b'e' | b'E' => ParserNumber::F64(self.parse_exponent(positive, significand, 0)?),
            _ => {
                if positive {
                    ParserNumber::U64(significand)
                } else {
                    let neg = (significand as i64).wrapping_neg();
                    if neg >= 0 {
                        ParserNumber::F64(-(significand as f64))
                    } else {
                        ParserNumber::I64(neg)
                    }
                }
            }
        })
    }

    fn parse_decimal(&mut self, positive: bool, mut significand: u64, before: i32) -> Result<f64> {
        self.eat_char();
        let mut after = 0;
        while let c @ b'0'..=b'9' = self.peek_or_null() {
            let digit = (c - b'0') as u64;
            if overflow!(significand * 10 + digit, u64::MAX) {
                return self.parse_decimal_overflow(positive, significand, before + after);
            }
            self.eat_char();
            significand = significand * 10 + digit;
            after -= 1;
        }
        if after == 0 {
            match self.peek() {
                Some(_) => return Err(self.peek_error(ErrorCode::InvalidNumber)),
                None => return Err(self.peek_error(ErrorCode::EofWhileParsingValue)),
            }
        }
        match self.peek_or_null() {
            b'e' | b'E' => self.parse_exponent(positive, significand, before + after),
            _ => self.f64_from_parts(positive, significand, before + after),
        }
    }

    fn parse_exponent(
        &mut self,
        positive: bool,
        significand: u64,
        starting_exp: i32,
    ) -> Result<f64> {
        self.eat_char();
        let positive_exp = match self.peek_or_null() {
            b'+' => {
                self.eat_char();
                true
            }
            b'-' => {
                self.eat_char();
                false
            }
            _ => true,
        };
        let next = match self.next_char() {
            Some(b) => b,
            None => return Err(self.error(ErrorCode::EofWhileParsingValue)),
        };
        let mut exp = match next {
            c @ b'0'..=b'9' => (c - b'0') as i32,
            _ => return Err(self.error(ErrorCode::InvalidNumber)),
        };
        while let c @ b'0'..=b'9' = self.peek_or_null() {
            self.eat_char();
            let digit = (c - b'0') as i32;
            if overflow!(exp * 10 + digit, i32::MAX) {
                let zero_significand = significand == 0;
                return self.parse_exponent_overflow(positive, zero_significand, positive_exp);
            }
            exp = exp * 10 + digit;
        }
        let final_exp = if positive_exp {
            starting_exp.saturating_add(exp)
        } else {
            starting_exp.saturating_sub(exp)
        };
        self.f64_from_parts(positive, significand, final_exp)
    }

    #[cold]
    #[inline(never)]
    fn parse_exponent_overflow(
        &mut self,
        positive: bool,
        zero_significand: bool,
        positive_exp: bool,
    ) -> Result<f64> {
        if !zero_significand && positive_exp {
            return Err(self.error(ErrorCode::NumberOutOfRange));
        }
        while let b'0'..=b'9' = self.peek_or_null() {
            self.eat_char();
        }
        Ok(if positive { 0.0 } else { -0.0 })
    }

    #[cold]
    #[inline(never)]
    fn parse_decimal_overflow(
        &mut self,
        positive: bool,
        significand: u64,
        exponent: i32,
    ) -> Result<f64> {
        while let b'0'..=b'9' = self.peek_or_null() {
            self.eat_char();
        }
        match self.peek_or_null() {
            b'e' | b'E' => self.parse_exponent(positive, significand, exponent),
            _ => self.f64_from_parts(positive, significand, exponent),
        }
    }

    #[cold]
    #[inline(never)]
    fn parse_long_integer(&mut self, positive: bool, significand: u64) -> Result<f64> {
        let mut exponent = 0i32;
        loop {
            match self.peek_or_null() {
                b'0'..=b'9' => {
                    self.eat_char();
                    exponent = exponent.saturating_add(1);
                }
                b'.' => return self.parse_decimal(positive, significand, exponent),
                b'e' | b'E' => return self.parse_exponent(positive, significand, exponent),
                _ => return self.f64_from_parts(positive, significand, exponent),
            }
        }
    }

    fn f64_from_parts(&mut self, positive: bool, significand: u64, exponent: i32) -> Result<f64> {
        if !self.exact && significand <= (1 << 53) && (-22..=22).contains(&exponent) {
            let f = significand as f64;
            let pow = POW10[exponent.unsigned_abs() as usize];
            let scaled = if exponent >= 0 { f * pow } else { f / pow };
            return Ok(if positive { scaled } else { -scaled });
        }
        self.exact_float()
    }

    #[cold]
    fn exact_float(&self) -> Result<f64> {
        let text = str::from_utf8(&self.slice[self.num_start..self.index])
            .map_err(|_| self.error(ErrorCode::InvalidNumber))?;
        let f: f64 = text
            .parse()
            .map_err(|_| self.error(ErrorCode::InvalidNumber))?;
        if f.is_infinite() {
            return Err(self.error(ErrorCode::NumberOutOfRange));
        }
        Ok(f)
    }

    fn ignore_integer(&mut self) -> Result<()> {
        match self.next_char_or_null() {
            b'0' => {
                if let b'0'..=b'9' = self.peek_or_null() {
                    return Err(self.peek_error(ErrorCode::InvalidNumber));
                }
            }
            b'1'..=b'9' => {
                while let b'0'..=b'9' = self.peek_or_null() {
                    self.eat_char();
                }
            }
            _ => return Err(self.error(ErrorCode::InvalidNumber)),
        }
        match self.peek_or_null() {
            b'.' => self.ignore_decimal(),
            b'e' | b'E' => self.ignore_exponent(),
            _ => Ok(()),
        }
    }

    fn ignore_decimal(&mut self) -> Result<()> {
        self.eat_char();
        let mut at_least_one_digit = false;
        while let b'0'..=b'9' = self.peek_or_null() {
            self.eat_char();
            at_least_one_digit = true;
        }
        if !at_least_one_digit {
            return Err(self.peek_error(ErrorCode::InvalidNumber));
        }
        match self.peek_or_null() {
            b'e' | b'E' => self.ignore_exponent(),
            _ => Ok(()),
        }
    }

    fn ignore_exponent(&mut self) -> Result<()> {
        self.eat_char();
        if let b'+' | b'-' = self.peek_or_null() {
            self.eat_char();
        }
        match self.next_char_or_null() {
            b'0'..=b'9' => {}
            _ => return Err(self.error(ErrorCode::InvalidNumber)),
        }
        while let b'0'..=b'9' = self.peek_or_null() {
            self.eat_char();
        }
        Ok(())
    }

    fn scan_int128_slice(&mut self, exp: &'static str) -> Result<(&'de str, bool)> {
        let peek = self.peek_value()?;
        let negative = match peek {
            b'-' => true,
            b'0'..=b'9' => false,
            _ => return Err(self.peek_invalid_type(&exp)),
        };
        let start = self.index;
        if negative {
            self.eat_char();
        }
        match self.next_char() {
            Some(b'0') => {
                if let b'0'..=b'9' = self.peek_or_null() {
                    return Err(self.peek_error(ErrorCode::InvalidNumber));
                }
            }
            Some(b'1'..=b'9') => {
                while let b'0'..=b'9' = self.peek_or_null() {
                    self.eat_char();
                }
            }
            Some(_) => return Err(self.error(ErrorCode::InvalidNumber)),
            None => return Err(self.error(ErrorCode::EofWhileParsingValue)),
        }
        if matches!(self.peek_or_null(), b'.' | b'e' | b'E') {
            self.index = start;
            let num = self.parse_number_value(&exp)?;
            return Err(self.fix_position(Error::invalid_type(num.unexpected(), &exp)));
        }
        let text = str::from_utf8(&self.slice[start..self.index])
            .map_err(|_| self.error(ErrorCode::InvalidNumber))?;
        Ok((text, negative))
    }

    /* ---------------------------------------------------------------- strings */

    #[inline]
    fn skip_to_escape(&mut self) {
        let slice = self.slice;
        if self.index == slice.len() || is_escape(slice[self.index]) {
            return;
        }
        self.index += 1;
        #[cfg(target_arch = "x86_64")]
        {
            let rest = &slice[self.index..];
            if rest.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
                #[allow(unsafe_code)]
                let advance = unsafe { skip_to_escape_avx2(rest) };
                self.index += advance;
                if self.index < slice.len() && is_escape(slice[self.index]) {
                    return;
                }
            } else if rest.len() >= 16 {
                #[allow(unsafe_code)]
                let advance = unsafe { skip_to_escape_sse2(rest) };
                self.index += advance;
                if self.index < slice.len() && is_escape(slice[self.index]) {
                    return;
                }
            }
        }
        let rest = &slice[self.index..];
        const ONE_BYTES: u64 = 0x0101_0101_0101_0101;
        let mut offset = 0;
        for chunk in rest.chunks_exact(8) {
            let chars = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            let contains_ctrl = chars.wrapping_sub(ONE_BYTES * 0x20) & !chars;
            let chars_quote = chars ^ (ONE_BYTES * u64::from(b'"'));
            let contains_quote = chars_quote.wrapping_sub(ONE_BYTES) & !chars_quote;
            let chars_backslash = chars ^ (ONE_BYTES * u64::from(b'\\'));
            let contains_backslash = chars_backslash.wrapping_sub(ONE_BYTES) & !chars_backslash;
            let masked = (contains_ctrl | contains_quote | contains_backslash) & (ONE_BYTES << 7);
            if masked != 0 {
                self.index += offset + masked.trailing_zeros() as usize / 8;
                return;
            }
            offset += 8;
        }
        self.index += offset;
        while self.index < slice.len() && !is_escape(slice[self.index]) {
            self.index += 1;
        }
    }

    /// Parses string contents after the opening quote.
    fn parse_str(&mut self) -> Result<&str> {
        self.scratch.clear();
        let mut start = self.index;
        loop {
            self.skip_to_escape();
            if self.index == self.slice.len() {
                return Err(self.error(ErrorCode::EofWhileParsingString));
            }
            match self.slice[self.index] {
                b'"' => {
                    if self.scratch.is_empty() {
                        let end = self.index;
                        self.index += 1;
                        return self.slice_str(start, end);
                    }
                    let slice = self.slice;
                    self.scratch.extend_from_slice(&slice[start..self.index]);
                    self.index += 1;
                    return self.scratch_str();
                }
                b'\\' => {
                    let slice = self.slice;
                    self.scratch.extend_from_slice(&slice[start..self.index]);
                    self.index += 1;
                    self.parse_escape()?;
                    start = self.index;
                }
                _ => {
                    self.index += 1;
                    return Err(self.error(ErrorCode::ControlCharacterWhileParsingString));
                }
            }
        }
    }

    #[allow(unsafe_code)]
    fn slice_str(&self, start: usize, end: usize) -> Result<&'de str> {
        let bytes: &'de [u8] = &self.slice[start..end];
        if self.utf8 {
            str::from_utf8(bytes).map_err(|_| self.error(ErrorCode::InvalidUnicodeCodePoint))
        } else {
            // SAFETY: input given as str (or produced by Writer); bytes between quotes are whole characters.
            Ok(unsafe { str::from_utf8_unchecked(bytes) })
        }
    }

    #[allow(unsafe_code)]
    fn scratch_str(&self) -> Result<&str> {
        if self.utf8 {
            str::from_utf8(&self.scratch)
                .map_err(|_| self.error(ErrorCode::InvalidUnicodeCodePoint))
        } else {
            // SAFETY: scratch holds whole characters of valid input plus UTF-8 encoded escapes.
            Ok(unsafe { str::from_utf8_unchecked(&self.scratch) })
        }
    }

    fn parse_escape(&mut self) -> Result<()> {
        let ch = match self.next_char() {
            Some(ch) => ch,
            None => return Err(self.error(ErrorCode::EofWhileParsingString)),
        };
        let byte = match ch {
            b'"' => b'"',
            b'\\' => b'\\',
            b'/' => b'/',
            b'b' => b'\x08',
            b'f' => b'\x0c',
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'u' => return self.parse_unicode_escape(),
            _ => return Err(self.error(ErrorCode::InvalidEscape)),
        };
        self.scratch.push(byte);
        Ok(())
    }

    fn parse_unicode_escape(&mut self) -> Result<()> {
        let code = self.decode_unicode_escape()?;
        push_code_point(code, &mut self.scratch);
        Ok(())
    }

    fn decode_unicode_escape(&mut self) -> Result<u32> {
        let n = self.decode_hex_escape()?;
        if (0xDC00..=0xDFFF).contains(&n) {
            return Err(self.error(ErrorCode::LoneLeadingSurrogateInHexEscape));
        }
        if !(0xD800..=0xDBFF).contains(&n) {
            return Ok(n as u32);
        }
        match self.peek() {
            Some(b'\\') => self.eat_char(),
            Some(_) => {
                self.eat_char();
                return Err(self.error(ErrorCode::UnexpectedEndOfHexEscape));
            }
            None => return Err(self.error(ErrorCode::EofWhileParsingString)),
        }
        match self.peek() {
            Some(b'u') => self.eat_char(),
            Some(_) => {
                self.eat_char();
                return Err(self.error(ErrorCode::UnexpectedEndOfHexEscape));
            }
            None => return Err(self.error(ErrorCode::EofWhileParsingString)),
        }
        let n2 = self.decode_hex_escape()?;
        if !(0xDC00..=0xDFFF).contains(&n2) {
            return Err(self.error(ErrorCode::LoneLeadingSurrogateInHexEscape));
        }
        Ok(((((n - 0xD800) as u32) << 10) | (n2 - 0xDC00) as u32) + 0x1_0000)
    }

    fn decode_hex_escape(&mut self) -> Result<u16> {
        let slice = self.slice;
        if slice.len() - self.index < 4 {
            self.index = slice.len();
            return Err(self.error(ErrorCode::EofWhileParsingString));
        }
        let digits = &slice[self.index..self.index + 4];
        self.index += 4;
        let mut value: u16 = 0;
        for &digit in digits {
            let nibble = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                b'A'..=b'F' => digit - b'A' + 10,
                _ => return Err(self.error(ErrorCode::InvalidEscape)),
            };
            value = (value << 4) | nibble as u16;
        }
        Ok(value)
    }

    fn ignore_str(&mut self) -> Result<()> {
        loop {
            self.skip_to_escape();
            if self.index == self.slice.len() {
                return Err(self.error(ErrorCode::EofWhileParsingString));
            }
            match self.slice[self.index] {
                b'"' => {
                    self.index += 1;
                    return Ok(());
                }
                b'\\' => {
                    self.index += 1;
                    self.ignore_escape()?;
                }
                _ => return Err(self.error(ErrorCode::ControlCharacterWhileParsingString)),
            }
        }
    }

    fn ignore_escape(&mut self) -> Result<()> {
        let ch = match self.next_char() {
            Some(ch) => ch,
            None => return Err(self.error(ErrorCode::EofWhileParsingString)),
        };
        match ch {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
            b'u' => {
                self.decode_unicode_escape()?;
            }
            _ => return Err(self.error(ErrorCode::InvalidEscape)),
        }
        Ok(())
    }

    /* ---------------------------------------------------------------- skipping */

    /// Skips one value, checking syntax and surrogate pairs.
    fn ignore_value(&mut self) -> Result<()> {
        let mut stack: Vec<u8> = Vec::new();
        let mut enclosing: Option<u8> = None;
        loop {
            let peek = self.peek_value()?;
            let frame = match peek {
                b'n' => {
                    self.eat_char();
                    self.parse_ident(b"ull")?;
                    None
                }
                b't' => {
                    self.eat_char();
                    self.parse_ident(b"rue")?;
                    None
                }
                b'f' => {
                    self.eat_char();
                    self.parse_ident(b"alse")?;
                    None
                }
                b'-' => {
                    self.eat_char();
                    self.ignore_integer()?;
                    None
                }
                b'0'..=b'9' => {
                    self.ignore_integer()?;
                    None
                }
                b'"' => {
                    self.eat_char();
                    self.ignore_str()?;
                    None
                }
                frame @ (b'[' | b'{') => {
                    stack.extend(enclosing.take());
                    self.eat_char();
                    Some(frame)
                }
                _ => return Err(self.peek_error(ErrorCode::ExpectedSomeValue)),
            };
            let (mut accept_comma, mut frame) = match frame {
                Some(frame) => (false, frame),
                None => match enclosing.take() {
                    Some(frame) => (true, frame),
                    None => match stack.pop() {
                        Some(frame) => (true, frame),
                        None => return Ok(()),
                    },
                },
            };
            loop {
                match self.parse_whitespace() {
                    Some(b',') if accept_comma => {
                        self.eat_char();
                        break;
                    }
                    Some(b']') if frame == b'[' => {}
                    Some(b'}') if frame == b'{' => {}
                    Some(_) => {
                        if accept_comma {
                            return Err(self.peek_error(if frame == b'[' {
                                ErrorCode::ExpectedListCommaOrEnd
                            } else {
                                ErrorCode::ExpectedObjectCommaOrEnd
                            }));
                        } else {
                            break;
                        }
                    }
                    None => {
                        return Err(self.peek_error(if frame == b'[' {
                            ErrorCode::EofWhileParsingList
                        } else {
                            ErrorCode::EofWhileParsingObject
                        }));
                    }
                }
                self.eat_char();
                frame = match stack.pop() {
                    Some(frame) => frame,
                    None => return Ok(()),
                };
                accept_comma = true;
            }
            if frame == b'{' {
                match self.parse_whitespace() {
                    Some(b'"') => self.eat_char(),
                    Some(_) => return Err(self.peek_error(ErrorCode::KeyMustBeAString)),
                    None => return Err(self.peek_error(ErrorCode::EofWhileParsingObject)),
                }
                self.ignore_str()?;
                match self.parse_whitespace() {
                    Some(b':') => self.eat_char(),
                    Some(_) => return Err(self.peek_error(ErrorCode::ExpectedColon)),
                    None => return Err(self.peek_error(ErrorCode::EofWhileParsingObject)),
                }
            }
            enclosing = Some(frame);
        }
    }

    /// Skips one value, validating it as fully as reading it would.
    fn skip_strict(&mut self) -> Result<()> {
        let peek = self.peek_value()?;
        let value = match peek {
            b'n' => {
                self.eat_char();
                return self.parse_ident(b"ull");
            }
            b't' => {
                self.eat_char();
                return self.parse_ident(b"rue");
            }
            b'f' => {
                self.eat_char();
                return self.parse_ident(b"alse");
            }
            b'-' => {
                self.eat_char();
                return self.parse_integer(false).map(drop);
            }
            b'0'..=b'9' => return self.parse_integer(true).map(drop),
            b'"' => {
                self.eat_char();
                return self.parse_str().map(drop);
            }
            b'[' => {
                self.enter()?;
                self.eat_char();
                let mut it = SeqIter::new();
                let ret = self.skip_elements(&mut it);
                self.depth += 1;
                let end = self.end_seq_check();
                ret.and(end)
            }
            b'{' => {
                self.enter()?;
                self.eat_char();
                let mut it = MapIter::new();
                let ret = self.skip_entries_strict(&mut it);
                self.depth += 1;
                let end = self.end_map_check();
                ret.and(end)
            }
            _ => Err(self.peek_error(ErrorCode::ExpectedSomeValue)),
        };
        value.map_err(|e| self.fix_position(e))
    }

    fn skip_elements(&mut self, it: &mut SeqIter) -> Result<()> {
        while self.next_element(it)? {
            self.skip_strict()?;
        }
        Ok(())
    }

    fn skip_entries_strict(&mut self, it: &mut MapIter) -> Result<()> {
        while self.next_key(it)?.is_some() {
            self.colon()?;
            self.skip_strict()?;
        }
        Ok(())
    }

    /// Skips the value of an ignored object entry.
    pub fn skip_value(&mut self) -> Result<()> {
        if self.mode == Mode::Content {
            self.skip_strict()
        } else {
            self.ignore_value()
        }
    }

    /* ---------------------------------------------------------------- containers */

    fn end_seq_check(&mut self) -> Result<()> {
        match self.parse_whitespace() {
            Some(b']') => {
                self.eat_char();
                Ok(())
            }
            Some(b',') => {
                self.eat_char();
                match self.parse_whitespace() {
                    Some(b']') => Err(self.peek_error(ErrorCode::TrailingComma)),
                    _ => Err(self.peek_error(ErrorCode::TrailingCharacters)),
                }
            }
            Some(_) => Err(self.peek_error(ErrorCode::TrailingCharacters)),
            None => Err(self.peek_error(ErrorCode::EofWhileParsingList)),
        }
    }

    fn end_map_check(&mut self) -> Result<()> {
        match self.parse_whitespace() {
            Some(b'}') => {
                self.eat_char();
                Ok(())
            }
            Some(b',') => Err(self.peek_error(ErrorCode::TrailingComma)),
            Some(_) => Err(self.peek_error(ErrorCode::TrailingCharacters)),
            None => Err(self.peek_error(ErrorCode::EofWhileParsingObject)),
        }
    }

    /// Advances to the next array element; false at `]`.
    #[inline]
    pub fn next_element(&mut self, it: &mut SeqIter) -> Result<bool> {
        let peek = match self.parse_whitespace() {
            Some(b']') => return Ok(false),
            Some(b',') if !it.first => {
                self.eat_char();
                self.parse_whitespace()
            }
            Some(b) => {
                if it.first {
                    it.first = false;
                    Some(b)
                } else {
                    return Err(self.peek_error(ErrorCode::ExpectedListCommaOrEnd));
                }
            }
            None => return Err(self.peek_error(ErrorCode::EofWhileParsingList)),
        };
        match peek {
            Some(b']') => Err(self.peek_error(ErrorCode::TrailingComma)),
            Some(_) => {
                it.count += 1;
                Ok(true)
            }
            None => Err(self.peek_error(ErrorCode::EofWhileParsingValue)),
        }
    }

    #[inline]
    fn has_next_key(&mut self, it: &mut MapIter) -> Result<bool> {
        let peek = match self.parse_whitespace() {
            Some(b'}') => return Ok(false),
            Some(b',') if !it.first => {
                self.eat_char();
                self.parse_whitespace()
            }
            Some(b) => {
                if it.first {
                    it.first = false;
                    Some(b)
                } else {
                    return Err(self.peek_error(ErrorCode::ExpectedObjectCommaOrEnd));
                }
            }
            None => return Err(self.peek_error(ErrorCode::EofWhileParsingObject)),
        };
        match peek {
            Some(b'"') => Ok(true),
            Some(b'}') => Err(self.peek_error(ErrorCode::TrailingComma)),
            Some(_) => Err(self.peek_error(ErrorCode::KeyMustBeAString)),
            None => Err(self.peek_error(ErrorCode::EofWhileParsingValue)),
        }
    }

    /// Reads the next object key; `None` at `}`. Follow with [Reader::colon].
    #[inline]
    pub fn next_key(&mut self, it: &mut MapIter) -> Result<Option<&str>> {
        loop {
            if !self.has_next_key(it)? {
                return Ok(None);
            }
            self.eat_char();
            if let Some(tag) = it.skip {
                let key_start = self.index;
                if self.parse_str()? == tag {
                    if it.skipped {
                        return Err(Error::duplicate_field(tag));
                    }
                    it.skipped = true;
                    self.colon()?;
                    self.skip_value()?;
                    continue;
                }
                self.index = key_start;
            }
            return self.parse_str().map(Some);
        }
    }

    /// Positions the reader at a map key for [FromJsonKey](super::FromJsonKey).
    #[inline]
    pub fn has_key(&mut self, it: &mut MapIter) -> Result<bool> {
        loop {
            if !self.has_next_key(it)? {
                return Ok(false);
            }
            if let Some(tag) = it.skip {
                let key_start = self.index;
                self.eat_char();
                if self.parse_str()? == tag {
                    if it.skipped {
                        return Err(Error::duplicate_field(tag));
                    }
                    it.skipped = true;
                    self.colon()?;
                    self.skip_value()?;
                    continue;
                }
                self.index = key_start;
            }
            return Ok(true);
        }
    }

    /// Consumes the `:` between a key and its value.
    #[inline]
    pub fn colon(&mut self) -> Result<()> {
        match self.parse_whitespace() {
            Some(b':') => {
                self.eat_char();
                Ok(())
            }
            Some(_) => Err(self.peek_error(ErrorCode::ExpectedColon)),
            None => Err(self.peek_error(ErrorCode::EofWhileParsingObject)),
        }
    }

    /// Opens an object for a map type.
    pub fn begin_map(&mut self, exp: &dyn Display) -> Result<MapIter> {
        let pending = self.take_pending();
        if self.peek_value()? != b'{' {
            return Err(self.peek_invalid_type(exp));
        }
        self.enter()?;
        self.eat_char();
        Ok(MapIter::with_pending(pending))
    }

    /// Closes an object opened by [Reader::begin_map], [Reader::begin_struct] and friends.
    #[inline]
    pub fn end_map<T>(&mut self, res: Result<T>) -> Result<T> {
        self.depth += 1;
        let end = self.end_map_check();
        match (res, end) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(err), _) | (_, Err(err)) => Err(self.fix_position(err)),
        }
    }

    /// Opens an array for a sequence type.
    pub fn begin_seq(&mut self, exp: &dyn Display) -> Result<SeqIter> {
        let pending = self.take_pending();
        if self.peek_value()? != b'[' {
            return Err(self.peek_invalid_type(exp));
        }
        self.enter()?;
        self.eat_char();
        self.open_seq(pending)
    }

    fn open_seq(&mut self, pending: Pending) -> Result<SeqIter> {
        let mut it = SeqIter::new();
        if let Pending::SkipFirst = pending {
            if self.next_element(&mut it)? {
                self.skip_value()?;
            }
            it.count = 0;
        }
        Ok(it)
    }

    /// Closes an array; checks for leftover elements the way the current mode does.
    pub fn end_seq<T>(&mut self, res: Result<T>, it: SeqIter) -> Result<T> {
        self.depth += 1;
        if self.mode == Mode::Json {
            let end = self.end_seq_check();
            return match (res, end) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(err), _) | (_, Err(err)) => Err(self.fix_position(err)),
            };
        }
        let value = res?;
        let mut it = it;
        let consumed = it.count;
        while self.next_element(&mut it)? {
            self.skip_value()?;
        }
        self.end_seq_check()?;
        if it.count == consumed {
            Ok(value)
        } else if self.mode == Mode::Content {
            Err(Error::invalid_length(it.count, &ExpectedInSeq(consumed)))
        } else {
            Err(Error::invalid_length(it.count, &"fewer elements in array"))
        }
    }

    /// Opens a struct written either as an object or as an array of fields.
    pub fn begin_struct(&mut self, exp: &dyn Display) -> Result<StructForm> {
        let pending = self.take_pending();
        match self.peek_value()? {
            b'{' => {
                self.enter()?;
                self.eat_char();
                Ok(StructForm::Map(MapIter::with_pending(pending)))
            }
            b'[' => {
                self.enter()?;
                self.eat_char();
                Ok(StructForm::Seq(self.open_seq(pending)?))
            }
            _ => Err(self.peek_invalid_type(exp)),
        }
    }

    /// Opens an object for a visitor that only accepts maps (untagged and adjacent struct variants).
    pub fn any_map(&mut self, exp: &dyn Display) -> Result<MapIter> {
        let pending = self.take_pending();
        match self.peek_value()? {
            b'{' => {
                self.enter()?;
                self.eat_char();
                Ok(MapIter::with_pending(pending))
            }
            b'[' if self.mode == Mode::Json => Err(self.reject_container(b'[', exp)),
            _ => Err(self.peek_invalid_type(exp)),
        }
    }

    /// Accepts only `null`; containers are rejected as invalid types.
    pub fn any_unit(&mut self, exp: &dyn Display) -> Result<()> {
        match self.peek_value()? {
            b'n' => {
                self.eat_char();
                self.parse_ident(b"ull")
            }
            c @ (b'[' | b'{') if self.mode == Mode::Json => Err(self.reject_container(c, exp)),
            _ => Err(self.peek_invalid_type(exp)),
        }
    }

    #[cold]
    fn reject_container(&mut self, open: u8, exp: &dyn Display) -> Error {
        if let Err(err) = self.enter() {
            return err;
        }
        self.eat_char();
        let err = if open == b'[' {
            Error::invalid_type(Unexpected::Seq, exp)
        } else {
            Error::invalid_type(Unexpected::Map, exp)
        };
        self.depth += 1;
        let _ = if open == b'[' {
            self.end_seq_check()
        } else {
            self.end_map_check()
        };
        self.fix_position(err)
    }

    /// Builds the invalid-type error for the value at the cursor, consuming scalars.
    #[cold]
    pub fn peek_invalid_type(&mut self, exp: &dyn Display) -> Error {
        let err = match self.peek_or_null() {
            b'n' => {
                self.eat_char();
                if let Err(err) = self.parse_ident(b"ull") {
                    return err;
                }
                Error::invalid_type(Unexpected::Unit, exp)
            }
            b't' => {
                self.eat_char();
                if let Err(err) = self.parse_ident(b"rue") {
                    return err;
                }
                Error::invalid_type(Unexpected::Bool(true), exp)
            }
            b'f' => {
                self.eat_char();
                if let Err(err) = self.parse_ident(b"alse") {
                    return err;
                }
                Error::invalid_type(Unexpected::Bool(false), exp)
            }
            b'-' => {
                self.eat_char();
                match self.parse_integer(false) {
                    Ok(n) => Error::invalid_type(n.unexpected(), exp),
                    Err(err) => return err,
                }
            }
            b'0'..=b'9' => match self.parse_integer(true) {
                Ok(n) => Error::invalid_type(n.unexpected(), exp),
                Err(err) => return err,
            },
            b'"' => {
                self.eat_char();
                match self.parse_str() {
                    Ok(s) => Error::invalid_type(Unexpected::Str(s), exp),
                    Err(err) => return err,
                }
            }
            b'[' => Error::invalid_type(Unexpected::Seq, exp),
            b'{' => Error::invalid_type(Unexpected::Map, exp),
            _ => self.peek_error(ErrorCode::ExpectedSomeValue),
        };
        self.fix_position(err)
    }

    /* ---------------------------------------------------------------- scalars */

    pub fn read_bool(&mut self) -> Result<bool> {
        match self.peek_value()? {
            b't' => {
                self.eat_char();
                self.parse_ident(b"rue")?;
                Ok(true)
            }
            b'f' => {
                self.eat_char();
                self.parse_ident(b"alse")?;
                Ok(false)
            }
            _ => Err(self.peek_invalid_type(&"a boolean")),
        }
    }

    #[inline]
    fn parse_number_value(&mut self, exp: &dyn Display) -> Result<ParserNumber> {
        match self.peek_value()? {
            b'-' => {
                self.eat_char();
                self.parse_integer(false)
            }
            b'0'..=b'9' => self.parse_integer(true),
            _ => Err(self.peek_invalid_type(exp)),
        }
    }

    /// Reads an unsigned integer no larger than `max`; `exp` names the type.
    #[inline]
    pub fn read_unsigned(&mut self, max: u64, exp: &'static str) -> Result<u64> {
        let res = match self.parse_number_value(&exp)? {
            ParserNumber::U64(v) if v <= max => return Ok(v),
            ParserNumber::U64(v) => Error::invalid_value(Unexpected::Unsigned(v), &exp),
            ParserNumber::I64(v) => Error::invalid_value(Unexpected::Signed(v), &exp),
            ParserNumber::F64(v) => Error::invalid_type(Unexpected::Float(v), &exp),
        };
        Err(self.fix_position(res))
    }

    /// Reads a signed integer within `min..=max`; `exp` names the type.
    #[inline]
    pub fn read_signed(&mut self, min: i64, max: i64, exp: &'static str) -> Result<i64> {
        let res = match self.parse_number_value(&exp)? {
            ParserNumber::U64(v) if v <= max as u64 => return Ok(v as i64),
            ParserNumber::U64(v) => Error::invalid_value(Unexpected::Unsigned(v), &exp),
            ParserNumber::I64(v) if min <= v && v <= max => return Ok(v),
            ParserNumber::I64(v) => Error::invalid_value(Unexpected::Signed(v), &exp),
            ParserNumber::F64(v) => Error::invalid_type(Unexpected::Float(v), &exp),
        };
        Err(self.fix_position(res))
    }

    pub fn read_f64(&mut self, exp: &'static str) -> Result<f64> {
        Ok(match self.parse_number_value(&exp)? {
            ParserNumber::F64(v) => v,
            ParserNumber::U64(v) => v as f64,
            ParserNumber::I64(v) => v as f64,
        })
    }

    /// Reads an `f32`, converting integers directly rather than through `f64`.
    pub fn read_f32(&mut self) -> Result<f32> {
        Ok(match self.parse_number_value(&"f32")? {
            ParserNumber::F64(v) => narrow_f32(v),
            ParserNumber::U64(v) => v as f32,
            ParserNumber::I64(v) => v as f32,
        })
    }

    pub fn read_u128(&mut self) -> Result<u128> {
        match self.mode {
            Mode::Content => return Err(Error::custom("u128 is not supported")),
            Mode::Value => {
                let err = match self.parse_number_value(&"u128")? {
                    ParserNumber::U64(v) => return Ok(v as u128),
                    ParserNumber::I64(v) => Error::invalid_value(Unexpected::Signed(v), &"u128"),
                    ParserNumber::F64(v) => Error::invalid_type(Unexpected::Float(v), &"u128"),
                };
                return Err(err);
            }
            Mode::Json => {}
        }
        let (text, negative) = self.scan_int128_slice("u128")?;
        if negative {
            if text == "-0" {
                return Err(
                    self.fix_position(Error::invalid_type(Unexpected::Float(-0.0), &"u128"))
                );
            }
            if let Ok(v) = text.parse::<i64>() {
                return Err(self.fix_position(Error::invalid_value(Unexpected::Signed(v), &"u128")));
            }
            return Err(self.error(ErrorCode::NumberOutOfRange));
        }
        text.parse()
            .map_err(|_| self.error(ErrorCode::NumberOutOfRange))
    }

    pub fn read_i128(&mut self) -> Result<i128> {
        match self.mode {
            Mode::Content => return Err(Error::custom("i128 is not supported")),
            Mode::Value => {
                return match self.parse_number_value(&"i128")? {
                    ParserNumber::U64(v) => Ok(v as i128),
                    ParserNumber::I64(v) => Ok(v as i128),
                    ParserNumber::F64(v) => Err(Error::invalid_type(Unexpected::Float(v), &"i128")),
                };
            }
            Mode::Json => {}
        }
        let (text, _) = self.scan_int128_slice("i128")?;
        if text == "-0" {
            return Err(self.fix_position(Error::invalid_type(Unexpected::Float(-0.0), &"i128")));
        }
        text.parse()
            .map_err(|_| self.error(ErrorCode::NumberOutOfRange))
    }

    /// Reads a string; `exp` describes the target for type errors.
    #[inline]
    pub fn read_str(&mut self, exp: &dyn Display) -> Result<&str> {
        if self.peek_value()? == b'"' {
            self.eat_char();
            self.parse_str()
        } else {
            Err(self.peek_invalid_type(exp))
        }
    }

    /// Consumes `null` if present, the test behind `Option`.
    #[inline]
    pub fn read_null(&mut self) -> Result<bool> {
        if self.parse_whitespace() == Some(b'n') {
            self.eat_char();
            self.parse_ident(b"ull")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Reads `null` (and `{}` for buffered enum content, ignoring a skipped tag).
    pub fn read_unit(&mut self, exp: &dyn Display) -> Result<()> {
        let pending = self.take_pending();
        let peek = self.peek_value()?;
        if peek == b'n' {
            self.eat_char();
            return self.parse_ident(b"ull");
        }
        if peek == b'{' && self.mode == Mode::Content {
            let mark = self.mark();
            self.enter()?;
            self.eat_char();
            if self
                .next_key(&mut MapIter::with_pending(pending))?
                .is_none()
            {
                self.eat_char();
                self.depth += 1;
                return Ok(());
            }
            self.rewind(mark);
        }
        Err(self.peek_invalid_type(exp))
    }

    /// Captures the exact text of the next value.
    #[allow(unsafe_code)]
    pub fn read_raw(&mut self) -> Result<&'de str> {
        self.parse_whitespace();
        let start = self.index;
        self.ignore_value()?;
        let bytes: &'de [u8] = &self.slice[start..self.index];
        if self.utf8 {
            str::from_utf8(bytes).map_err(|_| self.error(ErrorCode::InvalidUnicodeCodePoint))
        } else {
            // SAFETY: the value starts and ends at ASCII delimiters of valid UTF-8 input.
            Ok(unsafe { str::from_utf8_unchecked(bytes) })
        }
    }

    /// Reads a numeric map key, the reader being at the key's opening quote.
    pub fn numeric_key<T, F>(&mut self, exp: &dyn Display, read: F) -> Result<T>
    where
        F: Fn(&mut Reader<'_>) -> Result<T>,
    {
        match self.mode {
            Mode::Json => {
                self.eat_char();
                match self.peek() {
                    Some(b'0'..=b'9' | b'-') => {}
                    _ => return Err(self.error(ErrorCode::ExpectedNumericKey)),
                }
                let value = read(self)?;
                match self.peek() {
                    Some(b'"') => {
                        self.eat_char();
                        Ok(value)
                    }
                    _ => Err(self.peek_error(ErrorCode::ExpectedDoubleQuote)),
                }
            }
            Mode::Value => {
                self.eat_char();
                let key = self.parse_str()?.to_owned();
                let mut sub = Reader::from_str(&key);
                match sub.peek() {
                    Some(b'0'..=b'9' | b'-') => {}
                    _ => return Err(Error::syntax(ErrorCode::ExpectedNumericKey, 0, 0)),
                }
                let value = read(&mut sub)?;
                if sub.peek().is_some() {
                    return Err(Error::syntax(ErrorCode::ExpectedNumericKey, 0, 0));
                }
                Ok(value)
            }
            Mode::Content => {
                self.eat_char();
                let key = self.parse_str()?;
                Err(Error::invalid_type(Unexpected::Str(key), exp))
            }
        }
    }

    /// Reads a boolean map key, the reader being at the key's opening quote.
    pub fn bool_key(&mut self) -> Result<bool> {
        self.eat_char();
        if self.mode != Mode::Json {
            let key = self.parse_str()?;
            return match key {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(Error::invalid_type(Unexpected::Str(key), &"a boolean")),
            };
        }
        let peek = match self.next_char() {
            Some(b) => b,
            None => return Err(self.peek_error(ErrorCode::EofWhileParsingValue)),
        };
        match peek {
            b't' => {
                self.parse_ident(b"rue\"")?;
                Ok(true)
            }
            b'f' => {
                self.parse_ident(b"alse\"")?;
                Ok(false)
            }
            _ => {
                let err = match self.parse_str() {
                    Ok(s) => Error::invalid_type(Unexpected::Str(s), &"a boolean"),
                    Err(err) => return Err(err),
                };
                Err(self.fix_position(err))
            }
        }
    }

    /// Reads a string map key, the reader being at the key's opening quote.
    #[inline]
    pub fn string_key(&mut self) -> Result<&str> {
        self.eat_char();
        self.parse_str()
    }

    /* ---------------------------------------------------------------- values */

    /// Parses any JSON value into a [Value].
    pub fn read_value(&mut self) -> Result<Value> {
        let pending = self.take_pending();
        let value = match self.peek_value()? {
            b'n' => {
                self.eat_char();
                self.parse_ident(b"ull")?;
                Ok(Value::Null)
            }
            b't' => {
                self.eat_char();
                self.parse_ident(b"rue")?;
                Ok(Value::Bool(true))
            }
            b'f' => {
                self.eat_char();
                self.parse_ident(b"alse")?;
                Ok(Value::Bool(false))
            }
            b'-' => {
                self.eat_char();
                Ok(self.parse_integer(false)?.into_value())
            }
            b'0'..=b'9' => Ok(self.parse_integer(true)?.into_value()),
            b'"' => {
                self.eat_char();
                Ok(Value::String(self.parse_str()?.to_owned()))
            }
            b'[' => {
                self.enter()?;
                self.eat_char();
                let ret = match self.open_seq(pending) {
                    Ok(mut it) => self.read_array_body(&mut it),
                    Err(err) => Err(err),
                };
                self.depth += 1;
                let end = self.end_seq_check();
                match (ret, end) {
                    (Ok(value), Ok(())) => Ok(value),
                    (Err(err), _) | (_, Err(err)) => Err(err),
                }
            }
            b'{' => {
                self.enter()?;
                self.eat_char();
                let mut it = MapIter::with_pending(pending);
                let ret = self.read_object_body(&mut it);
                self.depth += 1;
                let end = self.end_map_check();
                match (ret, end) {
                    (Ok(value), Ok(())) => Ok(value),
                    (Err(err), _) | (_, Err(err)) => Err(err),
                }
            }
            _ => Err(self.peek_error(ErrorCode::ExpectedSomeValue)),
        };
        value.map_err(|e| self.fix_position(e))
    }

    fn read_array_body(&mut self, it: &mut SeqIter) -> Result<Value> {
        let mut vec = Vec::new();
        while self.next_element(it)? {
            vec.push(self.read_value()?);
        }
        if self.fit_arrays {
            vec.shrink_to_fit();
        }
        Ok(Value::Array(vec))
    }

    fn read_object_body(&mut self, it: &mut MapIter) -> Result<Value> {
        let first = match self.next_key(it)? {
            None => return Ok(Value::Object(Map::new())),
            Some(key) => key.to_owned(),
        };
        self.colon()?;
        if first == RAW_TOKEN {
            let text = self.read_str(&"raw value")?.to_owned();
            let mut sub = Reader::with_depth(text.as_bytes(), false, self.mode, self.depth);
            sub.exact = self.exact;
            sub.fit_arrays = self.fit_arrays;
            let value = sub.read_value()?;
            sub.end()?;
            return Ok(value);
        }
        let mut map = Map::new();
        map.insert(first, self.read_value()?);
        while let Some(key) = self.next_key(it)? {
            let key = key.to_owned();
            self.colon()?;
            map.insert(key, self.read_value()?);
        }
        Ok(Value::Object(map))
    }

    /* ---------------------------------------------------------------- enums */

    /// Reads a variant name (or, inside buffered content, a variant index).
    pub fn variant_ident(&mut self, variants: &'static [&'static str]) -> Result<usize> {
        let peek = self.peek_value()?;
        let res = if peek == b'"' {
            self.eat_char();
            let name = self.parse_str()?;
            match variants.iter().position(|v| *v == name) {
                Some(index) => Ok(index),
                None => Err(Error::unknown_variant(name, variants)),
            }
        } else if self.mode == Mode::Content && peek.is_ascii_digit() {
            match self.parse_integer(true)? {
                ParserNumber::U64(v) if v < variants.len() as u64 => Ok(v as usize),
                ParserNumber::U64(v) => Err(Error::invalid_value(
                    Unexpected::Unsigned(v),
                    &format_args!("variant index 0 <= i < {}", variants.len()),
                )),
                other => Err(Error::invalid_type(
                    other.unexpected(),
                    &"variant identifier",
                )),
            }
        } else {
            Err(self.peek_invalid_type(&"variant identifier"))
        };
        res.map_err(|e| self.fix_position(e))
    }

    /// Opens an externally tagged enum and identifies the variant.
    pub fn begin_enum(&mut self, variants: &'static [&'static str]) -> Result<(usize, EnumForm)> {
        let peek = self.peek_value()?;
        if self.mode == Mode::Json {
            return match peek {
                b'{' => {
                    self.enter()?;
                    self.eat_char();
                    let index = self.variant_ident(variants)?;
                    self.colon()?;
                    Ok((index, EnumForm::Map))
                }
                b'"' => Ok((self.variant_ident(variants)?, EnumForm::Str)),
                _ => Err(self.peek_error(ErrorCode::ExpectedSomeValue)),
            };
        }
        match peek {
            b'"' => Ok((self.variant_ident(variants)?, EnumForm::Str)),
            b'{' => {
                let mark = self.mark();
                let entries = self.count_entries()?;
                self.rewind(mark);
                if entries != 1 {
                    return Err(Error::invalid_value(
                        Unexpected::Map,
                        &"map with a single key",
                    ));
                }
                self.enter()?;
                self.eat_char();
                self.parse_whitespace();
                self.eat_char();
                let name = self.parse_str()?;
                let index = match variants.iter().position(|v| *v == name) {
                    Some(index) => index,
                    None => return Err(Error::unknown_variant(name, variants)),
                };
                self.colon()?;
                Ok((index, EnumForm::Map))
            }
            _ => Err(self.peek_invalid_type(&"string or map")),
        }
    }

    fn count_entries(&mut self) -> Result<usize> {
        self.enter()?;
        self.eat_char();
        let mut it = MapIter::new();
        let mut count = 0;
        while self.next_key(&mut it)?.is_some() {
            self.colon()?;
            self.skip_strict()?;
            count += 1;
        }
        self.depth += 1;
        self.end_map_check()?;
        Ok(count)
    }

    /// Content of a unit variant.
    pub fn enum_unit(&mut self, form: EnumForm) -> Result<()> {
        match form {
            EnumForm::Str => Ok(()),
            EnumForm::Map => self.read_unit(&"unit"),
        }
    }

    /// Checks that a newtype variant carries a value; the value follows.
    pub fn enum_newtype(&mut self, form: EnumForm) -> Result<()> {
        match form {
            EnumForm::Str => Err(Error::invalid_type(
                Unexpected::UnitVariant,
                &"newtype variant",
            )),
            EnumForm::Map => Ok(()),
        }
    }

    /// Opens the array of a tuple variant.
    pub fn enum_tuple(&mut self, form: EnumForm, exp: &dyn Display) -> Result<SeqIter> {
        if form == EnumForm::Str {
            return Err(Error::invalid_type(
                Unexpected::UnitVariant,
                &"tuple variant",
            ));
        }
        if self.mode == Mode::Json {
            return self.begin_seq(exp);
        }
        if self.peek_value()? != b'[' {
            return Err(self.peek_invalid_type(&"tuple variant"));
        }
        if self.mode == Mode::Value {
            let mark = self.mark();
            self.eat_char();
            if self.parse_whitespace() == Some(b']') {
                return Err(Error::invalid_type(Unexpected::Unit, exp));
            }
            self.rewind(mark);
        }
        self.begin_seq(exp)
    }

    /// Opens the fields of a struct variant.
    pub fn enum_struct(&mut self, form: EnumForm, exp: &dyn Display) -> Result<StructForm> {
        if form == EnumForm::Str {
            return Err(Error::invalid_type(
                Unexpected::UnitVariant,
                &"struct variant",
            ));
        }
        match (self.mode, self.peek_value()?) {
            (Mode::Json, _) | (Mode::Content, b'{' | b'[') | (Mode::Value, b'{') => {
                self.begin_struct(exp)
            }
            _ => Err(self.peek_invalid_type(&"struct variant")),
        }
    }

    /// Closes an externally tagged enum.
    pub fn end_enum(&mut self, form: EnumForm) -> Result<()> {
        if form == EnumForm::Str {
            return Ok(());
        }
        self.depth += 1;
        match self.parse_whitespace() {
            Some(b'}') => {
                self.eat_char();
                Ok(())
            }
            Some(_) => Err(self.error(ErrorCode::ExpectedSomeValue)),
            None => Err(self.error(ErrorCode::EofWhileParsingObject)),
        }
    }

    /// Reads an internally tagged enum; `body` parses the chosen variant.
    pub fn tagged<T, F>(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
        newtype: &'static [bool],
        exp: &dyn Display,
        body: F,
    ) -> Result<T>
    where
        F: FnOnce(&mut Self, usize, Body) -> Result<T>,
    {
        let start = self.mark();
        if let Some((index, it)) = self.tagged_fast(tag, variants, newtype) {
            let saved = self.mode;
            self.mode = Mode::Content;
            let res = body(self, index, Body::Open(it));
            self.mode = saved;
            self.pending = Pending::None;
            return match res {
                Ok(value) => Ok(value),
                Err(err) => {
                    self.rewind(start);
                    self.tagged_scan(tag, variants, exp)?;
                    Err(err)
                }
            };
        }
        let (index, at, is_map) = self.tagged_scan(tag, variants, exp)?;
        let end = self.mark();
        self.rewind(at);
        let saved = self.mode;
        self.mode = Mode::Content;
        let res = body(
            self,
            index,
            if is_map {
                Body::AtMap(tag)
            } else {
                Body::AtSeq
            },
        );
        self.mode = saved;
        self.pending = Pending::None;
        self.rewind(end);
        res
    }

    fn tagged_fast(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
        newtype: &'static [bool],
    ) -> Option<(usize, MapIter)> {
        let start = self.mark();
        let found = self.tagged_prefix(tag, variants);
        match found {
            Some(index) if !newtype[index] => Some((
                index,
                MapIter {
                    first: false,
                    skip: Some(tag),
                    skipped: true,
                },
            )),
            _ => {
                self.rewind(start);
                None
            }
        }
    }

    fn tagged_prefix(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
    ) -> Option<usize> {
        if self.parse_whitespace()? != b'{' || self.depth <= 1 {
            return None;
        }
        self.depth -= 1;
        self.eat_char();
        if self.parse_whitespace()? != b'"' {
            return None;
        }
        self.eat_char();
        let slice = self.slice;
        let key_end = self.index + tag.len();
        if slice.get(self.index..key_end)? != tag.as_bytes() || slice.get(key_end) != Some(&b'"') {
            return None;
        }
        self.index = key_end + 1;
        if self.parse_whitespace()? != b':' {
            return None;
        }
        self.eat_char();
        if self.parse_whitespace()? != b'"' {
            return None;
        }
        self.eat_char();
        let name = self.parse_str().ok()?;
        variants.iter().position(|v| *v == name)
    }

    fn tagged_scan(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
        exp: &dyn Display,
    ) -> Result<(usize, Mark, bool)> {
        let peek = self.peek_value()?;
        let at = self.mark();
        match peek {
            b'{' => {
                self.enter()?;
                self.eat_char();
                let ret = self.tagged_scan_map(tag, variants);
                self.depth += 1;
                let end = self.end_map_check();
                match (ret, end) {
                    (Ok(index), Ok(())) => Ok((index, at, true)),
                    (Err(err), _) | (_, Err(err)) => Err(self.fix_position(err)),
                }
            }
            b'[' => {
                self.enter()?;
                self.eat_char();
                let ret = self.tagged_scan_seq(tag, variants);
                self.depth += 1;
                let end = self.end_seq_check();
                match (ret, end) {
                    (Ok(index), Ok(())) => Ok((index, at, false)),
                    (Err(err), _) | (_, Err(err)) => Err(self.fix_position(err)),
                }
            }
            _ => Err(self.peek_invalid_type(exp)),
        }
    }

    fn tagged_scan_map(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
    ) -> Result<usize> {
        let mut it = MapIter::new();
        let mut found = None;
        while self.has_next_key(&mut it)? {
            self.eat_char();
            let is_tag = self.parse_str()? == tag;
            if is_tag {
                if found.is_some() {
                    return Err(Error::duplicate_field(tag));
                }
                self.colon()?;
                found = Some(self.variant_ident(variants)?);
            } else {
                self.colon()?;
                self.skip_strict()?;
            }
        }
        found.ok_or_else(|| Error::missing_field(tag))
    }

    fn tagged_scan_seq(
        &mut self,
        tag: &'static str,
        variants: &'static [&'static str],
    ) -> Result<usize> {
        let mut it = SeqIter::new();
        if !self.next_element(&mut it)? {
            return Err(Error::missing_field(tag));
        }
        let index = self.variant_ident(variants)?;
        self.skip_elements(&mut it)?;
        Ok(index)
    }

    /// Consumes the rest of an internally tagged unit variant.
    pub fn tagged_unit(&mut self, body: Body, deny_unknown: bool) -> Result<()> {
        let mut it = match body {
            Body::Open(it) => it,
            Body::AtMap(tag) => {
                self.enter()?;
                self.eat_char();
                MapIter {
                    first: true,
                    skip: Some(tag),
                    skipped: false,
                }
            }
            Body::AtSeq => {
                self.enter()?;
                self.eat_char();
                let mut it = self.open_seq(Pending::SkipFirst)?;
                self.skip_elements(&mut it)?;
                self.depth += 1;
                self.end_seq_check()?;
                return match it.count {
                    0 => Ok(()),
                    n => Err(Error::invalid_length(n, &ExpectedInSeq(0))),
                };
            }
        };
        let res = if deny_unknown {
            match self.next_key(&mut it) {
                Ok(Some(key)) => Err(Error::unknown_field(key, &[])),
                Ok(None) => Ok(()),
                Err(err) => Err(err),
            }
        } else {
            self.skip_entries(&mut it)
        };
        self.end_map(res)
    }

    fn skip_entries(&mut self, it: &mut MapIter) -> Result<()> {
        while self.next_key(it)?.is_some() {
            self.colon()?;
            self.skip_value()?;
        }
        Ok(())
    }

    /// Opens the fields of an internally tagged struct variant.
    pub fn tagged_struct(&mut self, body: Body) -> Result<StructForm> {
        match body {
            Body::Open(it) => Ok(StructForm::Map(it)),
            Body::AtMap(tag) => {
                self.pending = Pending::SkipKey(tag);
                self.begin_struct(&"")
            }
            Body::AtSeq => {
                self.pending = Pending::SkipFirst;
                self.begin_struct(&"")
            }
        }
    }

    /// Prepares the content of an internally tagged newtype variant; the inner value follows.
    pub fn tagged_newtype(&mut self, body: Body) {
        self.pending = match body {
            Body::AtMap(tag) => Pending::SkipKey(tag),
            _ => Pending::SkipFirst,
        };
    }

    /// Reads an adjacently tagged enum.
    #[allow(clippy::too_many_arguments)]
    pub fn adjacent<T, M, F>(
        &mut self,
        tag: &'static str,
        content: &'static str,
        variants: &'static [&'static str],
        deny_unknown: bool,
        exp: &dyn Display,
        missing: M,
        body: F,
    ) -> Result<T>
    where
        M: FnOnce(usize) -> Result<T>,
        F: FnOnce(&mut Self, usize) -> Result<T>,
    {
        let keys = AdjacentKeys {
            tag,
            content,
            deny_unknown,
        };
        match self.begin_struct(exp)? {
            StructForm::Map(mut it) => {
                let res = self.adjacent_map(&mut it, &keys, variants, missing, body);
                self.end_map(res)
            }
            StructForm::Seq(mut it) => {
                let res = self.adjacent_seq(&mut it, variants, exp, body);
                self.end_seq(res, it)
            }
        }
    }

    fn adjacent_key(&mut self, it: &mut MapIter, keys: &AdjacentKeys) -> Result<Option<bool>> {
        loop {
            let key = match self.next_key(it)? {
                None => return Ok(None),
                Some(key) => key,
            };
            if key == keys.tag {
                return Ok(Some(true));
            }
            if key == keys.content {
                return Ok(Some(false));
            }
            if keys.deny_unknown {
                return Err(Error::invalid_value(
                    Unexpected::Str(key),
                    &format_args!("{:?} or {:?}", keys.tag, keys.content),
                ));
            }
            self.colon()?;
            self.skip_value()?;
        }
    }

    fn adjacent_tag_value(&mut self, variants: &'static [&'static str]) -> Result<usize> {
        self.colon()?;
        let (index, form) = self.begin_enum(variants)?;
        self.enum_unit(form)?;
        self.end_enum(form)?;
        Ok(index)
    }

    fn adjacent_rest<T>(&mut self, it: &mut MapIter, keys: &AdjacentKeys, value: T) -> Result<T> {
        match self.adjacent_key(it, keys)? {
            Some(true) => Err(Error::duplicate_field(keys.tag)),
            Some(false) => Err(Error::duplicate_field(keys.content)),
            None => Ok(value),
        }
    }

    fn adjacent_map<T, M, F>(
        &mut self,
        it: &mut MapIter,
        keys: &AdjacentKeys,
        variants: &'static [&'static str],
        missing: M,
        body: F,
    ) -> Result<T>
    where
        M: FnOnce(usize) -> Result<T>,
        F: FnOnce(&mut Self, usize) -> Result<T>,
    {
        match self.adjacent_key(it, keys)? {
            Some(true) => {
                let index = self.adjacent_tag_value(variants)?;
                match self.adjacent_key(it, keys)? {
                    Some(true) => Err(Error::duplicate_field(keys.tag)),
                    Some(false) => {
                        self.colon()?;
                        let value = body(self, index)?;
                        self.adjacent_rest(it, keys, value)
                    }
                    None => missing(index),
                }
            }
            Some(false) => {
                self.colon()?;
                let content_at = self.mark();
                self.skip_strict()?;
                match self.adjacent_key(it, keys)? {
                    Some(true) => {
                        let index = self.adjacent_tag_value(variants)?;
                        let after = self.mark();
                        self.rewind(content_at);
                        let saved = self.mode;
                        self.mode = Mode::Content;
                        let res = body(self, index);
                        self.mode = saved;
                        self.rewind(after);
                        let value = res?;
                        self.adjacent_rest(it, keys, value)
                    }
                    Some(false) => Err(Error::duplicate_field(keys.content)),
                    None => Err(Error::missing_field(keys.tag)),
                }
            }
            None => Err(Error::missing_field(keys.tag)),
        }
    }

    fn adjacent_seq<T, F>(
        &mut self,
        it: &mut SeqIter,
        variants: &'static [&'static str],
        exp: &dyn Display,
        body: F,
    ) -> Result<T>
    where
        F: FnOnce(&mut Self, usize) -> Result<T>,
    {
        if !self.next_element(it)? {
            return Err(Error::invalid_length(0, exp));
        }
        let index = self.variant_ident(variants)?;
        if !self.next_element(it)? {
            return Err(Error::invalid_length(1, exp));
        }
        body(self, index)
    }

    /// Validates the next value for an untagged enum and returns its span.
    pub fn untagged_begin(&mut self) -> Result<(Mark, Mark)> {
        let start = self.mark();
        self.skip_strict()?;
        Ok((start, self.mark()))
    }

    /// Tries one untagged variant against the value; `None` if it does not match.
    pub fn untagged_try<T, F>(&mut self, span: (Mark, Mark), attempt: F) -> Option<T>
    where
        F: FnOnce(&mut Self) -> Result<T>,
    {
        self.rewind(span.0);
        let saved = self.mode;
        self.mode = Mode::Content;
        let res = attempt(self);
        self.mode = saved;
        self.pending = Pending::None;
        self.rewind(span.1);
        res.ok()
    }

    /// Error for a value that matched no untagged variant.
    pub fn untagged_fail<T>(&mut self, span: (Mark, Mark), msg: &'static str) -> Result<T> {
        self.rewind(span.1);
        Err(Error::custom(msg))
    }
}

struct AdjacentKeys {
    tag: &'static str,
    content: &'static str,
    deny_unknown: bool,
}

impl MapIter {
    fn new() -> Self {
        MapIter {
            first: true,
            skip: None,
            skipped: false,
        }
    }

    fn with_pending(pending: Pending) -> Self {
        MapIter {
            first: true,
            skip: match pending {
                Pending::SkipKey(tag) => Some(tag),
                _ => None,
            },
            skipped: false,
        }
    }
}

impl SeqIter {
    fn new() -> Self {
        SeqIter {
            first: true,
            count: 0,
        }
    }

    /// Number of elements read so far.
    pub fn count(&self) -> usize {
        self.count
    }
}

#[inline]
fn is_escape(ch: u8) -> bool {
    ch == b'"' || ch == b'\\' || ch < 0x20
}

fn push_code_point(code: u32, scratch: &mut Vec<u8>) {
    if code < 0x80 {
        scratch.push(code as u8);
        return;
    }
    let ch = char::from_u32(code).unwrap_or('\u{fffd}');
    let mut buf = [0u8; 4];
    scratch.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
}

static POW10: [f64; 23] = [
    1e00, 1e01, 1e02, 1e03, 1e04, 1e05, 1e06, 1e07, 1e08, 1e09, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
    1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];
