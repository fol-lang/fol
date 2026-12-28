//! The tokens of a source, as far as an outline needs them.

/// A place in a source, counted in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Place {
    pub at: usize,
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    /// A number or a quoted text.
    Literal,
    Symbol(char),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Token {
    pub(super) kind: Kind,
    pub(super) start: Place,
    /// The place behind the token.
    pub(super) end: Place,
}

/// Splits `chars` into tokens without its comments. Gives nothing for text
/// that the lexer refuses or that ends inside of a token.
pub(super) fn tokens(chars: &[char]) -> Option<Vec<Token>> {
    let mut scan = Scan {
        chars,
        place: Place {
            at: 0,
            row: 1,
            col: 1,
        },
    };
    let mut tokens = Vec::new();
    loop {
        scan.skip_blanks()?;
        let start = scan.place;
        let Some(first) = scan.step() else {
            return Some(tokens);
        };
        let kind = match first {
            '"' => {
                loop {
                    match scan.step()? {
                        '\\' => _ = scan.step()?,
                        '"' => break,
                        _ => {}
                    }
                }
                Kind::Literal
            }
            '\'' => {
                scan.pass('\'')?;
                Kind::Literal
            }
            first if first.is_ascii_digit() => {
                scan.word();
                Kind::Literal
            }
            first if is_word(first) => {
                scan.word();
                Kind::Word
            }
            first if first.is_ascii_punctuation() => Kind::Symbol(first),
            _ => return None,
        };
        tokens.push(Token {
            kind,
            start,
            end: scan.place,
        });
    }
}

fn is_word(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

struct Scan<'a> {
    chars: &'a [char],
    place: Place,
}

impl Scan<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.place.at + ahead).copied()
    }

    fn step(&mut self) -> Option<char> {
        let ch = self.peek(0)?;
        self.place.at += 1;
        if ch == '\n' {
            self.place.row += 1;
            self.place.col = 1;
        } else {
            self.place.col += 1;
        }
        Some(ch)
    }

    fn word(&mut self) {
        while self.peek(0).is_some_and(is_word) {
            self.step();
        }
    }

    /// Goes on behind the next `end`.
    fn pass(&mut self, end: char) -> Option<()> {
        while self.step()? != end {}
        Some(())
    }

    fn skip_blanks(&mut self) -> Option<()> {
        loop {
            match (self.peek(0), self.peek(1)) {
                (Some(' ' | '\t' | '\r' | '\n'), _) => _ = self.step(),
                (Some('/'), Some('/')) => {
                    while self.peek(0).is_some_and(|ch| ch != '\n') {
                        self.step();
                    }
                }
                (Some('/'), Some('*')) => {
                    self.step();
                    while !(self.peek(0) == Some('*') && self.peek(1) == Some('/')) {
                        self.step()?;
                    }
                    self.step();
                    self.step();
                }
                (Some('`'), _) => {
                    self.step();
                    self.pass('`')?;
                }
                _ => return Some(()),
            }
        }
    }
}
