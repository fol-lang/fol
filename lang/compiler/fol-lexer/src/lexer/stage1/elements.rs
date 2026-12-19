use crate::lexer::stage0;
use crate::lexer::stage1::Element;
use crate::token::{help, KEYWORD::*, VOID};
use crate::Con;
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
    fn shift_window(&mut self, incoming: Con<Element>) -> Con<Element> {
        self.prev.pop_front();
        let next_curr = self
            .next
            .pop_front()
            .unwrap_or_else(|| Ok(Element::default()));
        let old_curr = std::mem::replace(&mut self.curr, next_curr);
        self.prev.push_back(old_curr);
        self.next.push_back(incoming);
        self.curr.clone()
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
    pub fn curr(&self) -> Con<Element> {
        self.curr.clone()
    }
    pub fn next_vec(&self) -> Vec<Con<Element>> {
        self.next.iter().cloned().collect()
    }
    pub fn peek(&self, indx: usize) -> Con<Element> {
        let u = indx.min(SLIDER - 1);
        self.next[u].clone()
    }
    pub fn prev_vec(&self) -> Vec<Con<Element>> {
        self.prev.iter().rev().cloned().collect()
    }
    pub fn seek(&self, indx: usize) -> Con<Element> {
        let u = indx.min(SLIDER - 1);
        self.prev[SLIDER - 1 - u].clone()
    }
    pub fn bump(&mut self) -> Option<Con<Element>> {
        match self.elem.next() {
            Some(v) => Some(self.shift_window(v)),
            None => {
                if self._in_count > 0 {
                    let current = self.shift_window(Ok(Element::default()));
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
    type Item = Con<Element>;
    fn next(&mut self) -> Option<Self::Item> {
        self.bump()
    }
}

/// Creates a iterator that produces tokens from the input string.
pub fn elements(file: &mut FileStream) -> impl Iterator<Item = Con<Element>> {
    let mut txt = Box::new(stage0::Elements::init(file));
    let mut deep = 0;
    std::iter::from_fn(move || {
        if let Some(v) = txt.bump() {
            match v {
                Ok(i) => {
                    let mut loc = i.1.clone();
                    if help::is_open_bracket(&i.0) {
                        deep += 1;
                    } else if help::is_close_bracket(&i.0) {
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
