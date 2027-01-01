//! Answers about types that are kept once they are found.

use crate::LoweredTypeId;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};

/// A question about a type.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Fact {
    Generic = 0,
    Moves = 1,
    Finalized = 2,
    Linear = 3,
    GenericStructure = 4,
    Copies = 5,
}

/// The known answers for the types of one table.
#[derive(Debug, Default)]
pub(crate) struct TypeFacts {
    /// Two bits for each fact: whether it is known, and its answer.
    known: Vec<AtomicU16>,
    used: AtomicBool,
}

impl TypeFacts {
    pub(crate) fn for_types(count: usize) -> Self {
        let mut facts = Self::default();
        facts.grow(count);
        facts
    }

    /// Makes room for the answers of `count` types.
    pub(crate) fn grow(&mut self, count: usize) {
        self.known.resize_with(count, AtomicU16::default);
    }

    /// The answer for `id`, from `find` when it is not known.
    pub(crate) fn get(&self, id: LoweredTypeId, fact: Fact, find: impl FnOnce() -> bool) -> bool {
        self.known(id, fact).unwrap_or_else(|| {
            let answer = find();
            self.note(id, fact, answer);
            answer
        })
    }

    pub(crate) fn known(&self, id: LoweredTypeId, fact: Fact) -> Option<bool> {
        let known = self.known.get(id.0)?.load(Relaxed) >> (fact as u16 * 2);
        (known & 0b01 != 0).then_some(known & 0b10 != 0)
    }

    /// Keeps an answer when there is room for it.
    pub(crate) fn note(&self, id: LoweredTypeId, fact: Fact, answer: bool) {
        if let Some(known) = self.known.get(id.0) {
            known.fetch_or(
                (0b01 | u16::from(answer) << 1) << (fact as u16 * 2),
                Relaxed,
            );
            self.used.store(true, Relaxed);
        }
    }

    /// Drops every answer, for when the meaning of a type changes.
    pub(crate) fn forget(&mut self) {
        if std::mem::take(self.used.get_mut()) {
            self.known.iter_mut().for_each(|known| *known.get_mut() = 0);
        }
    }
}

impl Clone for TypeFacts {
    fn clone(&self) -> Self {
        Self::for_types(self.known.len())
    }
}

/// Known answers follow from the types, so they make no difference.
impl PartialEq for TypeFacts {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for TypeFacts {}
