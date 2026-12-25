use crate::point;
use crate::Con;
use fol_stream::{CharacterProvider, FileStream};
use fol_types::SLIDER;
use std::collections::VecDeque;
use std::fmt;

// Stage 0 owns raw character windowing only.
// It preserves per-character locations and inserts explicit source-boundary
// markers so later token stages never infer cross-file joins from fake text.
type Part<T> = (T, point::Location);

pub const SOURCE_BOUNDARY_CHAR: char = '\u{001D}';

/// Stand-ins for the two characters of a source that mark the end of a file
/// in the window.
const MARKS: [(char, char); 2] = [('\0', '\u{FDD0}'), (SOURCE_BOUNDARY_CHAR, '\u{FDD1}')];

/// The character of the source behind a stand-in.
pub fn source_char(ch: char) -> char {
    MARKS
        .iter()
        .find(|(_, stand_in)| *stand_in == ch)
        .map_or(ch, |(original, _)| *original)
}

pub struct Elements {
    chars: Box<dyn Iterator<Item = Con<Part<char>>>>,
    prev: VecDeque<Con<Part<char>>>,
    curr: Con<Part<char>>,
    next: VecDeque<Con<Part<char>>>,
    _in_count: usize,
}

struct Gen {
    file: FileStream,
    previous_file: Option<std::sync::Arc<str>>,
    pending: Option<Con<Part<char>>>,
    emitted_eof: bool,
}

impl Iterator for Gen {
    type Item = Con<Part<char>>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(part) = self.pending.take() {
            return Some(part);
        }

        if let Some((ch, stream_loc)) = self.file.next_char() {
            let ch = MARKS
                .iter()
                .find(|(original, _)| *original == ch)
                .map_or(ch, |(_, stand_in)| *stand_in);
            let current_file = stream_loc.file.clone();
            let loc = point::Location::from_stream_location(&stream_loc);

            if self.previous_file.is_some() && self.previous_file.as_ref() != current_file.as_ref()
            {
                let mut boundary = point::Location::from_stream_location(&stream_loc);
                boundary.adjust(stream_loc.row, 0);
                self.pending = Some(Ok((ch, loc)));
                self.previous_file = current_file;
                return Some(Ok((SOURCE_BOUNDARY_CHAR, boundary)));
            }

            self.previous_file = current_file;
            return Some(Ok((ch, loc)));
        }

        if self.emitted_eof {
            return None;
        }

        // Downstream stages may fold trailing separators around EOF, so the
        // synthetic marker itself stays anchored to an explicit out-of-band point.
        let mut eof_loc = point::Location::default();
        eof_loc.adjust(1, 0);
        self.emitted_eof = true;
        Some(Ok(('\0', eof_loc)))
    }
}

impl Elements {
    fn shift_window(&mut self, incoming: Con<Part<char>>) -> Con<Part<char>> {
        self.prev.pop_front();
        let next_curr = self
            .next
            .pop_front()
            .unwrap_or_else(|| Ok(('\0', point::Location::default())));
        let old_curr = std::mem::replace(&mut self.curr, next_curr);
        self.prev.push_back(old_curr);
        self.next.push_back(incoming);
        self.curr.clone()
    }
    pub fn curr(&self) -> Con<Part<char>> {
        self.curr.clone()
    }
    pub fn curr_char(&self) -> Con<char> {
        match &self.curr {
            Ok((ch, _)) => Ok(*ch),
            Err(e) => Err(e.clone()),
        }
    }
    pub fn peek_char(&self, index: usize) -> Con<char> {
        let u = index.min(SLIDER - 1);
        match &self.next[u] {
            Ok((ch, _)) => Ok(*ch),
            Err(e) => Err(e.clone()),
        }
    }
    pub fn bump_void(&mut self) -> bool {
        match self.chars.next() {
            Some(v) => {
                self.prev.pop_front();
                let next_curr = self
                    .next
                    .pop_front()
                    .unwrap_or_else(|| Ok(('\0', point::Location::default())));
                let old_curr = std::mem::replace(&mut self.curr, next_curr);
                self.prev.push_back(old_curr);
                self.next.push_back(v);
                true
            }
            None => {
                if self._in_count > 0 {
                    self.prev.pop_front();
                    let next_curr = self
                        .next
                        .pop_front()
                        .unwrap_or_else(|| Ok(('\0', point::Location::default())));
                    let old_curr = std::mem::replace(&mut self.curr, next_curr);
                    self.prev.push_back(old_curr);
                    self.next.push_back(Ok(('\0', point::Location::default())));
                    self._in_count -= 1;
                    true
                } else {
                    false
                }
            }
        }
    }
    ///next vector
    pub fn next_vec(&self) -> Vec<Con<Part<char>>> {
        self.next.iter().cloned().collect()
    }
    pub fn peek(&self, index: usize) -> Con<Part<char>> {
        let u = index.min(SLIDER - 1);
        self.next[u].clone()
    }
    ///prev vector
    pub fn prev_vec(&self) -> Vec<Con<Part<char>>> {
        self.prev.iter().rev().cloned().collect()
    }
    pub fn seek(&self, index: usize) -> Con<Part<char>> {
        let u = index.min(SLIDER - 1);
        self.prev[SLIDER - 1 - u].clone()
    }

    pub fn init(file: &mut FileStream) -> Self {
        let mut prev = VecDeque::with_capacity(SLIDER);
        let mut next = VecDeque::with_capacity(SLIDER);
        let mut chars = Box::new(gen(std::mem::take(file)));
        for _ in 0..SLIDER {
            prev.push_back(Ok(('\0', point::Location::default())));
        }
        for _ in 0..SLIDER {
            next.push_back(
                chars
                    .next()
                    .unwrap_or(Ok(('\0', point::Location::default()))),
            );
        }
        Self {
            chars,
            prev,
            curr: Ok(('\0', point::Location::default())),
            next,
            _in_count: SLIDER,
        }
    }

    pub fn bump(&mut self) -> Option<Con<Part<char>>> {
        match self.chars.next() {
            Some(v) => Some(self.shift_window(v)),
            None => {
                if self._in_count > 0 {
                    let next = Ok(('\0', point::Location::default()));
                    let current = self.shift_window(next);
                    self._in_count -= 1;
                    Some(current)
                } else {
                    None
                }
            }
        }
    }
}

impl Iterator for Elements {
    type Item = Con<Part<char>>;
    fn next(&mut self) -> Option<Self::Item> {
        self.bump()
    }
}

impl fmt::Display for Elements {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.curr {
            Ok((ch, loc)) => write!(f, "{loc} {ch}"),
            Err(_) => write!(f, "ERROR"),
        }
    }
}

pub fn gen(file: FileStream) -> impl Iterator<Item = Con<Part<char>>> {
    Gen {
        file,
        previous_file: None,
        pending: None,
        emitted_eof: false,
    }
}
