use crate::lexer::stage1;
use crate::lexer::stage2::Element;
use crate::token::KEYWORD;
use crate::{Con, LexerError, Vod};
use fol_stream::FileStream;
use fol_types::SLIDER;
use std::collections::VecDeque;

pub struct Elements {
    elem: Box<dyn Iterator<Item = Con<Element>>>,
    prev: VecDeque<Con<Element>>,
    curr: Con<Element>,
    next: VecDeque<Con<Element>>,
    _in_count: usize,
}

impl Elements {
    fn shift_window(&mut self, incoming: Con<Element>) {
        self.prev.pop_front();
        let next_curr = self
            .next
            .pop_front()
            .unwrap_or_else(|| Ok(Element::default()));
        let old_curr = std::mem::replace(&mut self.curr, next_curr);
        self.prev.push_back(old_curr);
        self.next.push_back(incoming);
    }
    pub fn init(file: &mut FileStream) -> Self {
        let mut prev = VecDeque::with_capacity(SLIDER);
        let mut next = VecDeque::with_capacity(SLIDER);
        let mut elem = Box::new(elements(file));
        for _ in 0..SLIDER {
            prev.push_back(Ok(Element::default()));
        }
        for _ in 0..SLIDER {
            next.push_back(elem.next().unwrap_or(Ok(Element::default())));
        }
        Self {
            elem,
            prev,
            curr: Ok(Element::default()),
            next,
            _in_count: SLIDER,
        }
    }
    pub fn curr(&self, ignore: bool) -> Result<&Element, LexerError> {
        if ignore && self.curr.as_ref().is_ok_and(|tok| tok.key().is_space()) {
            self.peek(0, false)
        } else {
            known(&self.curr)
        }
    }
    pub fn next_vec(&self) -> Vec<Con<Element>> {
        self.next.iter().cloned().collect()
    }
    pub fn peek(&self, index: usize, ignore: bool) -> Result<&Element, LexerError> {
        let mut u = index.min(SLIDER - 1);
        if ignore && self.next[u].as_ref().is_ok_and(|tok| tok.key().is_space()) && u + 1 < SLIDER {
            u += 1;
        }
        known(&self.next[u])
    }
    pub fn prev_vec(&self) -> Vec<Con<Element>> {
        self.prev.iter().rev().cloned().collect()
    }
    pub fn seek(&self, index: usize, ignore: bool) -> Result<&Element, LexerError> {
        let mut u = index.min(SLIDER - 1);
        if ignore
            && self.prev[SLIDER - 1 - u]
                .as_ref()
                .is_ok_and(|tok| tok.key().is_space())
            && u + 1 < SLIDER
        {
            u += 1;
        }
        known(&self.prev[SLIDER - 1 - u])
    }
    /// Moves to the next token and returns whether there is one.
    pub fn advance(&mut self) -> bool {
        match self.elem.next() {
            Some(next) => self.shift_window(next),
            None if self._in_count > 0 => {
                self.shift_window(Ok(Element::default()));
                self._in_count -= 1;
            }
            None => return false,
        }
        true
    }
    pub fn bump(&mut self) -> Option<Con<Element>> {
        self.advance().then(|| self.curr.clone())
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
            match self.bump() {
                Some(Err(e)) => {
                    self.until_term(true)?;
                    return Err(e);
                }
                Some(Ok(_)) => {}
                None => break,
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

/// A token of the window, or the error in its place.
fn known(token: &Con<Element>) -> Result<&Element, LexerError> {
    token.as_ref().map_err(Clone::clone)
}

/// Creates a iterator that produces tokens from the input string.
pub fn elements(file: &mut FileStream) -> impl Iterator<Item = Con<Element>> {
    let mut stg = Box::new(stage1::Elements::init(file));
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
