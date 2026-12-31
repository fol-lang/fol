//! Positions of the buffer in the text that was last analyzed in full.

use std::collections::HashMap;

use crate::{LspPosition, LspRange};

/// Which lines of two versions of a text belong together.
pub(super) struct Drift<'a> {
    old: Vec<&'a str>,
    new: Vec<&'a str>,
    old_of_new: Vec<Option<usize>>,
    new_of_old: Vec<Option<usize>>,
}

fn shared<T: PartialEq>(a: impl Iterator<Item = T>, b: impl Iterator<Item = T>) -> usize {
    a.zip(b).take_while(|(a, b)| a == b).count()
}

/// Pairs the lines of `old` with those of `new`: equal ones first, then the
/// ones between them where both sides have as many.
fn pair_lines(old: &[&str], new: &[&str], at: (usize, usize), pairs: &mut Vec<(usize, usize)>) {
    let before = shared(old.iter(), new.iter());
    pairs.extend((0..before).map(|line| (at.0 + line, at.1 + line)));
    let (old, new) = (&old[before..], &new[before..]);
    let at = (at.0 + before, at.1 + before);
    let after = shared(old.iter().rev(), new.iter().rev());
    let (old_end, new_end) = (old.len() - after, new.len() - after);
    pairs.extend((0..after).map(|line| (at.0 + old_end + line, at.1 + new_end + line)));
    let (old, new) = (&old[..old_end], &new[..new_end]);

    let mut seen: HashMap<&str, [Vec<usize>; 2]> = HashMap::new();
    for (side, lines) in [old, new].into_iter().enumerate() {
        for (line, text) in lines.iter().enumerate() {
            if !text.trim().is_empty() {
                seen.entry(text).or_default()[side].push(line);
            }
        }
    }
    // A line that both texts have exactly once splits the problem. The one
    // nearest to the middle keeps the recursion shallow.
    let anchor = seen
        .values()
        .filter_map(|[a, b]| match (a.as_slice(), b.as_slice()) {
            ([a], [b]) => Some((*a, *b)),
            _ => None,
        })
        .min_by_key(|&(a, b)| (a.abs_diff(old.len() / 2) + b.abs_diff(new.len() / 2), a));
    if let Some((a, b)) = anchor {
        pair_lines(&old[..a], &new[..b], at, pairs);
        pair_lines(&old[a..], &new[b..], (at.0 + a, at.1 + b), pairs);
    } else if old.len() == new.len() {
        pairs.extend((0..old.len()).map(|line| (at.0 + line, at.1 + line)));
    }
}

impl<'a> Drift<'a> {
    pub(super) fn between(old: &'a str, new: &'a str) -> Self {
        let old: Vec<&str> = old.split('\n').collect();
        let new: Vec<&str> = new.split('\n').collect();
        let mut pairs = Vec::new();
        pair_lines(&old, &new, (0, 0), &mut pairs);
        let mut drift = Self {
            old_of_new: vec![None; new.len()],
            new_of_old: vec![None; old.len()],
            old,
            new,
        };
        for (old, new) in pairs {
            drift.old_of_new[new] = Some(old);
            drift.new_of_old[old] = Some(new);
        }
        drift
    }

    /// Where the character at `position` of the new text was before, if it was.
    pub(super) fn to_old(&self, position: LspPosition) -> Option<LspPosition> {
        let line = (*self.old_of_new.get(position.line as usize)?)?;
        let from = self.new[position.line as usize];
        Some(LspPosition {
            line: line as u32,
            character: moved(position.character, from, self.old[line])?,
        })
    }

    /// Like [`Self::to_old`], but for text that is new, the end of the last
    /// line before it that is not.
    pub(super) fn near_old(&self, position: LspPosition) -> LspPosition {
        if let Some(found) = self.to_old(position) {
            return found;
        }
        let known = self.old_of_new.iter().take(position.line as usize + 1);
        let line = known.rev().flatten().next().copied().unwrap_or(0);
        LspPosition {
            line: line as u32,
            character: self.old[line].chars().count() as u32,
        }
    }

    pub(super) fn to_new(&self, position: LspPosition) -> Option<LspPosition> {
        let line = (*self.new_of_old.get(position.line as usize)?)?;
        let from = self.old[position.line as usize];
        Some(LspPosition {
            line: line as u32,
            character: moved(position.character, from, self.new[line])?,
        })
    }

    /// The same characters in the new text, when none of them changed.
    pub(super) fn range_to_new(&self, range: LspRange) -> Option<LspRange> {
        let start = self.to_new(range.start)?;
        // The end is behind the last character, which has to be there still.
        let end = if range.start == range.end {
            start
        } else if range.end.character == 0 {
            self.to_new(range.end)?
        } else {
            let last = self.to_new(LspPosition {
                line: range.end.line,
                character: range.end.character - 1,
            })?;
            LspPosition {
                line: last.line,
                character: last.character + 1,
            }
        };
        Some(LspRange { start, end })
    }
}

/// Where the character `at` of the line `from` stands in `to`, if it is left
/// or right of what changed.
fn moved(at: u32, from: &str, to: &str) -> Option<u32> {
    if from == to {
        return Some(at);
    }
    let (length, target) = (from.chars().count(), to.chars().count());
    let before = shared(from.chars(), to.chars());
    let rest = length.min(target) - before;
    let after = shared(from.chars().rev().take(rest), to.chars().rev().take(rest));
    let at = at as usize;
    if at < before {
        Some(at as u32)
    } else if at + after >= length {
        Some((at + target - length) as u32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Drift;
    use crate::LspPosition;

    fn at(line: u32, character: u32) -> LspPosition {
        LspPosition { line, character }
    }

    #[test]
    fn lines_around_an_insertion_keep_their_text() {
        let drift = Drift::between("a\nb\nc\n", "a\nx\ny\nb\nc\n");
        assert_eq!(drift.to_old(at(0, 1)), Some(at(0, 1)));
        assert_eq!(drift.to_old(at(1, 0)), None);
        assert_eq!(drift.to_old(at(3, 0)), Some(at(1, 0)));
        assert_eq!(drift.to_new(at(2, 0)), Some(at(4, 0)));
        assert_eq!(drift.to_old(at(9, 0)), None);
    }

    #[test]
    fn an_edited_line_keeps_what_is_left_and_right_of_the_edit() {
        let drift = Drift::between("p\nvar q = mk();\nz", "p\nvar q = mk(1, ;\nz");
        assert_eq!(drift.to_old(at(1, 4)), Some(at(1, 4)));
        assert_eq!(drift.to_old(at(1, 12)), None);
        assert_eq!(drift.to_old(at(2, 0)), Some(at(2, 0)));
    }

    #[test]
    fn lines_between_two_edits_keep_their_text() {
        let drift = Drift::between("a\nb\nc\nd\ne", "\n\na\nb\nc\nnew\nd\ne");
        for (line, character) in [(2, 0), (3, 0), (4, 1), (6, 0)] {
            let old = drift.to_old(at(line, character)).unwrap();
            assert_eq!(drift.to_new(old), Some(at(line, character)));
        }
        assert_eq!(drift.to_old(at(3, 0)), Some(at(1, 0)));
        assert_eq!(drift.to_old(at(5, 0)), None);
    }
}
