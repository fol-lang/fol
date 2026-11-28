//! Source text positions: 1-based line/column to byte offsets and back, and
//! the bracket-aware scans that find where a tactic or block ends.

/// One source file's text with its line starts.
#[derive(Clone, Debug, Default)]
pub struct SourceText {
    pub path: String,
    pub text: String,
    line_starts: Vec<usize>,
}

impl SourceText {
    pub fn new(path: &str, text: String) -> SourceText {
        let mut line_starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        SourceText {
            path: path.to_string(),
            text,
            line_starts,
        }
    }

    /// The byte offset of 1-based `line` and character `column`.
    pub fn offset(&self, line: usize, column: usize) -> u32 {
        let Some(&start) = self.line_starts.get(line.saturating_sub(1)) else {
            return self.text.len() as u32;
        };
        let rest = &self.text[start..];
        let skip: usize = rest
            .chars()
            .take(column.saturating_sub(1))
            .take_while(|c| *c != '\n')
            .map(char::len_utf8)
            .sum();
        (start + skip) as u32
    }

    /// The byte offset `length` characters after `offset`.
    pub fn advance(&self, offset: u32, length: usize) -> u32 {
        let start = (offset as usize).min(self.text.len());
        let skip: usize = self.text[start..]
            .chars()
            .take(length)
            .map(char::len_utf8)
            .sum();
        (start + skip) as u32
    }

    /// 1-based line and character column of a byte offset.
    pub fn position(&self, offset: u32) -> (usize, usize) {
        let offset = (offset as usize).min(self.text.len());
        let line = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let start = self.line_starts[line];
        let column = self.text[start..offset].chars().count() + 1;
        (line + 1, column)
    }

    /// Characters between two offsets on the same line (at least one).
    pub fn char_len(&self, start: u32, end: u32) -> usize {
        let s = (start as usize).min(self.text.len());
        let e = (end as usize).clamp(s, self.text.len());
        let slice = &self.text[s..e];
        let first_line = slice.split('\n').next().unwrap_or("");
        first_line.chars().count().max(1)
    }

    /// The offset just past the first `terminator` at bracket depth zero
    /// from `start`, skipping strings and comments; an unbalanced closing
    /// bracket ends the scan before it.
    pub fn scan_to(&self, start: u32, terminator: u8) -> u32 {
        let bytes = self.text.as_bytes();
        let mut i = start as usize;
        let mut depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            match b {
                b'"' | b'\'' => i = skip_quoted(bytes, i),
                b'/' if bytes.get(i + 1) == Some(&b'/') => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                        i += 1;
                    }
                    i += 2;
                }
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    i += 1;
                }
                b')' | b']' | b'}' => {
                    if depth == 0 {
                        return i as u32;
                    }
                    depth -= 1;
                    i += 1;
                    if depth == 0 && b == terminator {
                        return i as u32;
                    }
                }
                _ if b == terminator && depth == 0 => return (i + 1) as u32,
                _ => i += 1,
            }
        }
        bytes.len() as u32
    }

    /// The offset of the next occurrence of byte `b` at or after `start`.
    pub fn find_byte(&self, start: u32, b: u8) -> Option<u32> {
        let s = (start as usize).min(self.text.len());
        self.text.as_bytes()[s..]
            .iter()
            .position(|x| *x == b)
            .map(|p| (s + p) as u32)
    }

    /// The offset of the last occurrence of `word` that ends at or before `end`.
    pub fn rfind_word(&self, end: u32, word: &str) -> Option<u32> {
        let e = (end as usize).min(self.text.len());
        self.text[..e].rfind(word).map(|p| p as u32)
    }
}

fn skip_quoted(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            b'\n' if quote == b'\'' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_round_trip() {
        let s = SourceText::new("a.fol", "ab\ncdé f\n".to_string());
        assert_eq!(s.offset(2, 1), 3);
        assert_eq!(s.offset(2, 5), 8);
        assert_eq!(s.position(8), (2, 5));
        assert_eq!(s.advance(3, 3), 7);
    }

    #[test]
    fn scans_stop_at_depth_zero() {
        let s = SourceText::new("a.fol", "cas h { is a -> { x; }; }; rfl;".to_string());
        assert_eq!(s.scan_to(0, b';'), 26);
        let b = SourceText::new("a.fol", "prf { a; \"};\" }; x".to_string());
        assert_eq!(b.scan_to(4, b'}'), 15);
    }
}
