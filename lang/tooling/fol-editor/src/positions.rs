//! Conversion between FOL's compiler columns and LSP UTF-16 positions.
//!
//! Compiler locations count Unicode scalar values. LSP positions count UTF-16
//! code units unless the server negotiates another encoding. Keep that
//! boundary explicit instead of letting byte, scalar, and wire columns mix.

use crate::{LspPosition, LspRange};

pub(crate) fn utf16_position_to_scalar(text: &str, position: LspPosition) -> Option<LspPosition> {
    let line = source_line(text, position.line)?;
    let character = utf16_character_to_scalar(line, position.character)?;
    Some(LspPosition {
        line: position.line,
        character,
    })
}

/// Convert an LSP request position while retaining the server's historical
/// tolerance for stale/out-of-bounds cursors. Positions past an existing line
/// or on a not-yet-synced line pass through unchanged. A position inside an
/// astral character's surrogate pair remains invalid.
pub(crate) fn utf16_position_to_scalar_tolerant(
    text: &str,
    position: LspPosition,
) -> Option<LspPosition> {
    let Some(line) = source_line(text, position.line) else {
        return Some(position);
    };
    let character = utf16_character_to_scalar(line, position.character).or_else(|| {
        (position.character > line.encode_utf16().count() as u32).then_some(position.character)
    })?;
    Some(LspPosition {
        line: position.line,
        character,
    })
}

pub(crate) fn scalar_position_to_utf16(text: &str, position: LspPosition) -> Option<LspPosition> {
    let line = source_line(text, position.line)?;
    let character = scalar_character_to_utf16(line, position.character)?;
    Some(LspPosition {
        line: position.line,
        character,
    })
}

pub(crate) fn utf16_range_to_scalar_tolerant(text: &str, range: LspRange) -> Option<LspRange> {
    Some(LspRange {
        start: utf16_position_to_scalar_tolerant(text, range.start)?,
        end: utf16_position_to_scalar_tolerant(text, range.end)?,
    })
}

pub(crate) fn scalar_range_to_utf16(text: &str, range: LspRange) -> Option<LspRange> {
    Some(LspRange {
        start: scalar_position_to_utf16(text, range.start)?,
        end: scalar_position_to_utf16(text, range.end)?,
    })
}

pub(crate) fn utf16_character_to_byte_clamped(line: &str, character: u32) -> Option<usize> {
    let mut utf16_col = 0u32;
    for (byte_idx, ch) in line.char_indices() {
        if utf16_col == character {
            return Some(byte_idx);
        }
        let width = ch.len_utf16() as u32;
        if utf16_col + width > character {
            return None;
        }
        utf16_col += width;
    }
    Some(line.len())
}

pub(crate) fn scalar_position_to_offset(text: &str, position: LspPosition) -> Option<usize> {
    let line_start = line_start_offset(text, position.line)?;
    let line = source_line(text, position.line)?;
    let byte_in_line = scalar_character_to_byte(line, position.character)?;
    Some(line_start + byte_in_line)
}

pub(crate) fn utf16_position_to_offset(text: &str, position: LspPosition) -> Option<usize> {
    scalar_position_to_offset(text, utf16_position_to_scalar(text, position)?)
}

/// Precomputed byte offsets of each line start, built with SIMD newline scanning.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn build(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = Vec::with_capacity((bytes.len() / 32).max(8));
        starts.push(0);
        collect_newline_starts(bytes, &mut starts);
        Self { starts }
    }

    #[inline]
    fn line<'a>(&self, text: &'a str, line: u32) -> Option<&'a str> {
        let idx = line as usize;
        let start = *self.starts.get(idx)?;
        let end = self
            .starts
            .get(idx + 1)
            .map_or(text.len(), |next| next.saturating_sub(1));
        let raw = text.get(start..end)?;
        Some(raw.strip_suffix('\r').unwrap_or(raw))
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn collect_newline_starts_avx2(bytes: &[u8], starts: &mut Vec<usize>) -> usize {
    use core::arch::x86_64::*;
    let nl = _mm256_set1_epi8(b'\n' as i8);
    let ptr = bytes.as_ptr();
    let mut i = 0usize;
    while i + 32 <= bytes.len() {
        let chunk = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let mut mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(chunk, nl)) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            starts.push(i + bit + 1);
            mask &= mask - 1;
        }
        i += 32;
    }
    i
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn collect_newline_starts_sse2(bytes: &[u8], starts: &mut Vec<usize>) -> usize {
    use core::arch::x86_64::*;
    let nl = _mm_set1_epi8(b'\n' as i8);
    let ptr = bytes.as_ptr();
    let mut i = 0usize;
    while i + 16 <= bytes.len() {
        let chunk = _mm_loadu_si128(ptr.add(i) as *const __m128i);
        let mut mask = _mm_movemask_epi8(_mm_cmpeq_epi8(chunk, nl)) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            starts.push(i + bit + 1);
            mask &= mask - 1;
        }
        i += 16;
    }
    i
}

fn collect_newline_starts(bytes: &[u8], starts: &mut Vec<usize>) {
    let mut i = 0usize;
    #[cfg(target_arch = "x86_64")]
    {
        if bytes.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            i = unsafe { collect_newline_starts_avx2(bytes, starts) };
        } else if bytes.len() >= 16 {
            i = unsafe { collect_newline_starts_sse2(bytes, starts) };
        }
    }
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            starts.push(i + 1);
        }
        i += 1;
    }
}

/// Convert delta-encoded semantic tokens whose starts and lengths use compiler
/// scalar columns into the UTF-16 columns required on the LSP wire.
pub(crate) fn scalar_semantic_tokens_to_utf16(text: &str, data: &[u32]) -> Option<Vec<u32>> {
    if !data.len().is_multiple_of(5) {
        return None;
    }
    let index = LineIndex::build(text);

    let mut absolute = Vec::with_capacity(data.len() / 5);
    let mut line = 0_u32;
    let mut start = 0_u32;
    for chunk in data.chunks_exact(5) {
        if chunk[0] == 0 {
            start = start.saturating_add(chunk[1]);
        } else {
            line = line.saturating_add(chunk[0]);
            start = chunk[1];
        }
        let Some(line_text) = index.line(text, line) else {
            continue;
        };
        let line_chars = line_text.chars().count() as u32;
        if start >= line_chars {
            continue;
        }
        let scalar_end = start.saturating_add(chunk[2]).min(line_chars);
        let Some(utf16_start) = scalar_character_to_utf16(line_text, start) else {
            continue;
        };
        let Some(utf16_end) = scalar_character_to_utf16(line_text, scalar_end) else {
            continue;
        };
        let utf16_len = utf16_end.saturating_sub(utf16_start);
        if utf16_len == 0 {
            continue;
        }
        if let Some(&(prev_line, prev_start, prev_len, _, _)) = absolute.last() {
            if prev_line == line && utf16_start < prev_start + prev_len {
                continue;
            }
        }
        absolute.push((line, utf16_start, utf16_len, chunk[3], chunk[4]));
    }

    let mut converted = Vec::with_capacity(data.len());
    let mut previous_line = 0_u32;
    let mut previous_start = 0_u32;
    for (index, (line, start, length, token_type, modifiers)) in absolute.into_iter().enumerate() {
        let delta_line = if index == 0 {
            line
        } else {
            line.checked_sub(previous_line)?
        };
        let delta_start = if index == 0 || delta_line != 0 {
            start
        } else {
            start.checked_sub(previous_start)?
        };
        converted.extend([delta_line, delta_start, length, token_type, modifiers]);
        previous_line = line;
        previous_start = start;
    }
    Some(converted)
}

fn source_line(text: &str, line: u32) -> Option<&str> {
    text.split('\n')
        .nth(line as usize)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

fn line_start_offset(text: &str, line: u32) -> Option<usize> {
    if line == 0 {
        return Some(0);
    }
    text.match_indices('\n')
        .nth(line.saturating_sub(1) as usize)
        .map(|(offset, _)| offset + 1)
}

fn utf16_character_to_scalar(line: &str, character: u32) -> Option<u32> {
    if character == 0 {
        return Some(0);
    }
    if line.is_ascii() {
        return ((character as usize) <= line.len()).then_some(character);
    }
    let mut utf16 = 0_u32;
    for (scalar, ch) in line.chars().enumerate() {
        utf16 = utf16.checked_add(ch.len_utf16() as u32)?;
        if utf16 == character {
            return Some(scalar as u32 + 1);
        }
        if utf16 > character {
            return None;
        }
    }
    None
}

fn scalar_character_to_utf16(line: &str, character: u32) -> Option<u32> {
    if line.is_ascii() {
        return ((character as usize) <= line.len()).then_some(character);
    }
    let mut scalars = 0_u32;
    let mut utf16 = 0_u32;
    for ch in line.chars().take(character as usize) {
        scalars += 1;
        utf16 += ch.len_utf16() as u32;
    }
    (scalars == character).then_some(utf16)
}

fn scalar_character_to_byte(line: &str, character: u32) -> Option<usize> {
    if character == 0 {
        return Some(0);
    }
    if line.is_ascii() {
        let idx = character as usize;
        return (idx <= line.len()).then_some(idx);
    }
    line.char_indices()
        .nth(character as usize)
        .map(|(offset, _)| offset)
        .or_else(|| (line.chars().count() == character as usize).then_some(line.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn astral_characters_use_two_utf16_code_units() {
        let text = "a😀b\n🌱";

        assert_eq!(
            utf16_position_to_scalar(
                text,
                LspPosition {
                    line: 0,
                    character: 3,
                },
            ),
            Some(LspPosition {
                line: 0,
                character: 2,
            })
        );
        assert_eq!(
            scalar_position_to_utf16(
                text,
                LspPosition {
                    line: 0,
                    character: 2,
                },
            ),
            Some(LspPosition {
                line: 0,
                character: 3,
            })
        );
        assert_eq!(
            utf16_position_to_offset(
                text,
                LspPosition {
                    line: 0,
                    character: 3,
                },
            ),
            Some("a😀".len())
        );
    }

    #[test]
    fn positions_inside_surrogate_pairs_are_rejected() {
        assert_eq!(
            utf16_position_to_scalar(
                "😀",
                LspPosition {
                    line: 0,
                    character: 1,
                },
            ),
            None
        );
    }

    #[test]
    fn semantic_token_columns_and_lengths_convert_to_utf16() {
        // Scalar token starts at column 2 and covers the astral character plus
        // the following ASCII character (two scalars, three UTF-16 units).
        let converted = scalar_semantic_tokens_to_utf16("x 😀z", &[0, 2, 2, 4, 0]).unwrap();
        assert_eq!(converted, vec![0, 2, 3, 4, 0]);
    }
}
