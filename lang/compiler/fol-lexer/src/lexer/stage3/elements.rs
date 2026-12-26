use crate::lexer::stage2;
use crate::lexer::stage3::Element;
use crate::token::*;
use crate::{Con, Vod};
use fol_stream::FileStream;
use fol_stream::Source;

/// Fixed window width returned by `prev_vec` and `next_vec`.
pub const LOOKAHEAD: usize = 32;
const SLIDER: usize = LOOKAHEAD;

pub struct Elements {
    tokens: Vec<Con<Element>>,
    cursor: usize,
    real_end: usize,
    end_cursor: usize,
    position: usize,
    sources: Vec<Source>,
}

impl Elements {
    pub fn default(&self) -> Element {
        Element::default()
    }

    pub fn init(file: &mut FileStream) -> Self {
        let sources = file.sources().to_vec();
        let mut tokens = Vec::with_capacity(SLIDER * 3);
        for _ in 0..SLIDER {
            tokens.push(Ok(Element::default()));
        }
        let raw_start = tokens.len();
        tokens.extend(elements(file));
        let real_end = tokens.len();
        let raw_len = real_end - raw_start;
        let end_cursor = SLIDER + raw_len.max(SLIDER) - 1;
        let required_len = end_cursor + 1 + SLIDER;
        while tokens.len() < required_len {
            tokens.push(Ok(Element::default()));
        }
        Self {
            tokens,
            cursor: SLIDER,
            real_end,
            end_cursor,
            position: 1,
            sources,
        }
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    pub fn token_position(&self) -> usize {
        self.position
    }

    pub fn snapshot(&self) -> (usize, usize) {
        (self.cursor, self.position)
    }

    pub fn restore(&mut self, state: (usize, usize)) {
        self.cursor = state.0.clamp(SLIDER, self.end_cursor);
        self.position = state.1;
    }

    /// The tokens in front of the current one.
    pub fn before(&self) -> &[Con<Element>] {
        self.up_to(self.snapshot())
    }

    /// The tokens in front of a snapshot.
    pub fn up_to(&self, state: (usize, usize)) -> &[Con<Element>] {
        &self.tokens[SLIDER..state.0.clamp(SLIDER, self.real_end.max(SLIDER))]
    }

    /// The tokens from a snapshot on.
    pub fn after(&self, state: (usize, usize)) -> &[Con<Element>] {
        &self.tokens[state.0.clamp(SLIDER, self.real_end)..self.real_end]
    }

    pub fn set_key(&mut self, key: KEYWORD) -> Vod {
        if self.tokens[self.cursor]
            .as_ref()
            .map_err(Clone::clone)?
            .key()
            .is_space()
            || self.tokens[self.cursor + 1].is_ok()
        {
            self.advance();
        }
        if let Ok(a) = &mut self.tokens[self.cursor] {
            a.set_key(key);
        }
        Ok(())
    }

    #[inline]
    pub fn curr_ref(&self, ignore: bool) -> Option<&Element> {
        let token = self.tokens[self.cursor].as_ref().ok()?;
        if ignore && token.key().is_space() {
            self.peek_ref(0, true)
        } else {
            Some(token)
        }
    }

    #[inline]
    pub fn peek_ref(&self, index: usize, ignore: bool) -> Option<&Element> {
        let target = (self.cursor + 1 + index).min(self.tokens.len() - 1);
        let token = &self.tokens[target];
        if ignore && token.as_ref().is_ok_and(|token| token.key().is_space()) {
            let mut next = target + 1;
            while next < self.tokens.len()
                && self.tokens[next]
                    .as_ref()
                    .is_ok_and(|token| token.key().is_space())
            {
                next += 1;
            }
            self.tokens[next.min(self.tokens.len() - 1)].as_ref().ok()
        } else {
            token.as_ref().ok()
        }
    }

    #[inline]
    pub fn advance(&mut self) -> bool {
        if self.cursor < self.end_cursor {
            self.cursor += 1;
            self.position += 1;
            true
        } else {
            false
        }
    }

    pub fn curr(&self, ignore: bool) -> Con<Element> {
        if ignore
            && self.tokens[self.cursor]
                .as_ref()
                .is_ok_and(|token| token.key().is_space())
        {
            self.peek(0, true)
        } else {
            self.tokens[self.cursor].clone()
        }
    }

    pub fn next_slice(&self) -> &[Con<Element>] {
        let start = self.cursor + 1;
        if start < self.real_end {
            &self.tokens[start..self.real_end]
        } else {
            &[]
        }
    }

    pub fn next_vec(&self) -> Vec<Con<Element>> {
        self.tokens[self.cursor + 1..self.cursor + 1 + SLIDER].to_vec()
    }

    pub fn peek(&self, index: usize, ignore: bool) -> Con<Element> {
        let target = (self.cursor + 1 + index).min(self.tokens.len() - 1);
        let token = &self.tokens[target];
        if ignore && token.as_ref().is_ok_and(|token| token.key().is_space()) {
            let mut next = target + 1;
            while next < self.tokens.len()
                && self.tokens[next]
                    .as_ref()
                    .is_ok_and(|token| token.key().is_space())
            {
                next += 1;
            }
            self.tokens[next.min(self.tokens.len() - 1)].clone()
        } else {
            token.clone()
        }
    }

    pub fn prev_iter(&self) -> impl DoubleEndedIterator<Item = &Con<Element>> {
        self.tokens[self.cursor - SLIDER..self.cursor].iter().rev()
    }

    pub fn prev_vec(&self) -> Vec<Con<Element>> {
        let mut rev = self.tokens[self.cursor - SLIDER..self.cursor].to_vec();
        rev.reverse();
        rev
    }

    pub fn seek(&self, index: usize, ignore: bool) -> Con<Element> {
        let u = SLIDER - 1 - index.min(SLIDER - 1);
        let prev_start = self.cursor - SLIDER;
        let token = &self.tokens[prev_start + u];
        if ignore && u > 0 && token.as_ref().is_ok_and(|token| token.key().is_space()) {
            self.tokens[prev_start + u - 1].clone()
        } else {
            token.clone()
        }
    }

    pub fn bump(&mut self) -> Option<Con<Element>> {
        if self.cursor < self.end_cursor {
            self.cursor += 1;
            self.position += 1;
            Some(self.tokens[self.cursor].clone())
        } else {
            None
        }
    }
    pub fn jump(&mut self, loops: isize, elem: bool) -> Vod {
        for _ in 0..loops + 1 {
            if (elem && self.curr(false)?.key().is_void()) && !self.peek(0, true)?.key().is_eof() {
                match self.bump() {
                    Some(Err(e)) => {
                        self.until_term(true)?;
                        return Err(e);
                    }
                    Some(Ok(_)) => {}
                    None => break,
                }
            }
            if !self.curr(false)?.key().is_eof() {
                match self.bump() {
                    Some(Err(e)) => {
                        self.until_term(true)?;
                        return Err(e);
                    }
                    Some(Ok(_)) => {}
                    None => break,
                }
            }
        }
        Ok(())
    }
    pub fn eat(&mut self) {
        if let Ok(e) = self.curr(false) {
            if matches!(e.key(), KEYWORD::Void(_)) && !e.key().is_terminal() {
                self.bump();
            };
        }
    }
    pub fn until_term(&mut self, term: bool) -> Vod {
        while !self.curr(true)?.key().is_eof() {
            if self.curr(false)?.key().is_terminal() {
                if term {
                    self.bump();
                }
                break;
            }
            self.bump();
        }
        Ok(())
    }
}

impl Iterator for Elements {
    type Item = Con<Element>;
    fn next(&mut self) -> Option<Self::Item> {
        self.bump()
    }
}

/// Creates a iterator that produces tokens from the input string.
pub fn elements(file: &mut FileStream) -> impl Iterator<Item = Con<Element>> {
    let mut stg = Box::new(stage2::Elements::init(file));
    std::iter::from_fn(move || {
        if let Some(v) = stg.bump() {
            match v {
                Ok(el) => {
                    let mut result: Element = el.into();
                    if let Err(err) = result.analyze(&mut stg) {
                        return Some(Err(err));
                    }
                    return Some(Ok(result));
                }
                Err(e) => {
                    return Some(Err(e));
                }
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::{literal::LITERAL, symbol::SYMBOL, KEYWORD};
    use fol_stream::{FileStream, Source};

    fn lex_elements(files: &[(&str, &str)]) -> Elements {
        let mut overlay = fol_stream::SourceOverlay::new();
        let mut sources = Vec::new();
        for (path, code) in files {
            overlay.insert(
                std::path::PathBuf::from(path),
                std::sync::Arc::<str>::from(*code),
            );
            sources.push(Source {
                call: (*path).to_string(),
                path: (*path).to_string(),
                data: String::new(),
                namespace: "test".to_string(),
                package: "test".to_string(),
            });
        }
        fol_stream::with_source_overlay(&overlay, || {
            let mut stream = FileStream::from_sources(sources).expect("stream should build");
            Elements::init(&mut stream)
        })
    }

    fn lex_significant(code: &str) -> Vec<(KEYWORD, String)> {
        let mut elements = lex_elements(&[("test.fol", code)]);
        let mut out = Vec::new();
        loop {
            let Ok(tok) = elements.curr(false) else {
                break;
            };
            let key = tok.key();
            if key.is_eof() {
                break;
            }
            if !key.is_void() {
                out.push((key, tok.con().clone()));
            }
            if elements.bump().is_none() {
                break;
            }
        }
        out
    }

    #[test]
    fn stage3_preserves_radix_after_operators() {
        let tokens = lex_significant("x +=0xff; y +=0b10; z +=0o7;");
        assert!(tokens.contains(&(KEYWORD::Literal(LITERAL::Hexadecimal), "0xff".to_string())));
        assert!(tokens.contains(&(KEYWORD::Literal(LITERAL::Binary), "0b10".to_string())));
        assert!(tokens.contains(&(KEYWORD::Literal(LITERAL::Octal), "0o7".to_string())));
    }

    #[test]
    fn stage3_lexes_leading_dot_float_after_unary_symbols_and_rejects_dot_hex() {
        let neg = lex_significant("-.5");
        assert_eq!(
            neg,
            vec![
                (KEYWORD::Symbol(SYMBOL::Minus), "-".to_string()),
                (KEYWORD::Literal(LITERAL::Float), ".5".to_string()),
            ]
        );

        let pos = lex_significant("+.5");
        assert_eq!(
            pos,
            vec![
                (KEYWORD::Symbol(SYMBOL::Plus), "+".to_string()),
                (KEYWORD::Literal(LITERAL::Float), ".5".to_string()),
            ]
        );

        let dot_hex = lex_significant(".0xff");
        assert_eq!(
            dot_hex,
            vec![
                (KEYWORD::Symbol(SYMBOL::Dot), ".".to_string()),
                (KEYWORD::Literal(LITERAL::Hexadecimal), "0xff".to_string()),
            ]
        );
    }

    #[test]
    fn stage3_next_slice_looks_past_thirty_two_raw_tokens() {
        let mut code = String::from("x");
        for _ in 0..45 {
            code.push_str(" // c\n");
        }
        code.push_str("= 1;");
        let elements = lex_elements(&[("long.fol", &code)]);
        assert!(elements
            .next_slice()
            .iter()
            .filter_map(|t| t.as_ref().ok())
            .any(|t| matches!(t.key(), KEYWORD::Symbol(SYMBOL::Equal))));
    }

    #[test]
    fn stage1_unterminated_block_comment_stops_at_source_boundary_and_errors_at_eof() {
        let elements = lex_elements(&[("a.fol", "/* unterminated"), ("b.fol", "var x = 1;")]);
        let first = elements.curr(false).expect("boundary illegal token");
        assert_eq!(first.key(), KEYWORD::Illegal);

        let eof_elements = lex_elements(&[("only.fol", "/* unterminated")]);
        assert!(eof_elements.curr(false).is_err());
    }
}
