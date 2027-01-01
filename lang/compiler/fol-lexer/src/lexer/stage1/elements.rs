use crate::lexer::stage0;
use crate::lexer::stage1::Element;
use crate::token::{help, KEYWORD::*, VOID};
use crate::{Con, LexerError};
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
    pub fn curr(&self) -> Result<&Element, LexerError> {
        known(&self.curr)
    }
    pub fn next_vec(&self) -> Vec<Con<Element>> {
        self.next.iter().cloned().collect()
    }
    pub fn peek(&self, indx: usize) -> Result<&Element, LexerError> {
        let u = indx.min(SLIDER - 1);
        known(&self.next[u])
    }
    pub fn prev_vec(&self) -> Vec<Con<Element>> {
        self.prev.iter().rev().cloned().collect()
    }
    pub fn seek(&self, indx: usize) -> Result<&Element, LexerError> {
        let u = indx.min(SLIDER - 1);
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
    let mut txt = Box::new(stage0::Elements::init(file));
    let mut deep = 0;
    std::iter::from_fn(move || {
        if let Some(v) = txt.bump() {
            match v {
                Ok((first, mut loc)) => {
                    if help::is_open_bracket(&first) {
                        deep += 1;
                    } else if help::is_close_bracket(&first) {
                        deep -= 1;
                    }

                    loc.set_len(1);
                    loc.set_deep(deep);
                    let mut result = Element::init(Void(VOID::EndFile), loc, String::new());
                    if let Err(err) = result.analyze(&mut txt) {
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
