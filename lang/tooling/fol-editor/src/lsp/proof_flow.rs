//! Which goals are left after a tactic. The checker's trace holds the goals
//! before every tactic, in the order it ran them, and that order leaves one
//! `cas` arm for the next. The blocks of the source say what belongs together.

use fol_proof::tactic::{GoalView, TraceEntry};

pub(super) enum After<'a> {
    /// These goals are left.
    Goals(Vec<&'a GoalView>),
    /// The tactic closed the arm it stands in.
    ArmClosed,
    /// The checker ran no tactic after this one.
    End { in_arm: bool },
}

/// Byte ranges of the `{ }` blocks of a source, each with its parent.
pub(super) struct Blocks(Vec<(usize, usize, Option<usize>)>);

impl Blocks {
    pub(super) fn of(source: &str) -> Self {
        let masked = crate::source_scan::mask_non_code(source);
        let mut blocks: Vec<(usize, usize, Option<usize>)> = Vec::new();
        let mut open = Vec::new();
        for (offset, byte) in masked.bytes().enumerate() {
            match byte {
                b'{' => {
                    blocks.push((offset, masked.len(), open.last().copied()));
                    open.push(blocks.len() - 1);
                }
                b'}' => {
                    if let Some(block) = open.pop() {
                        blocks[block].1 = offset;
                    }
                }
                _ => {}
            }
        }
        Self(blocks)
    }

    /// The innermost block around an offset.
    fn around(&self, offset: usize) -> Option<usize> {
        self.0
            .iter()
            .rposition(|(open, close, _)| *open < offset && offset < *close)
    }

    /// Whether tactics in `inner` run directly for a tactic in `outer`: `inner`
    /// is its proof block, or an arm between its braces.
    fn runs_for(&self, inner: usize, outer: Option<usize>, trace: &[TraceEntry]) -> bool {
        let around = self.0[inner].2;
        around == outer
            || around.is_some_and(|braces| {
                self.0[braces].2 == outer
                    && !trace
                        .iter()
                        .any(|entry| self.around(entry.span.start as usize) == Some(braces))
            })
    }
}

/// The goals that are left after the tactic at `index` of the trace.
pub(super) fn after<'a>(trace: &'a [TraceEntry], index: usize, blocks: &Blocks) -> After<'a> {
    // An entry without a tactic marks the end of the whole proof.
    let end = trace.last().filter(|entry| entry.tactic.is_empty());
    let steps = &trace[..trace.len() - usize::from(end.is_some())];
    let start = |entry: &TraceEntry| entry.span.start as usize;
    let here = start(&trace[index]);
    let block = blocks.around(here);
    let next = steps
        .iter()
        .filter(|entry| start(entry) > here && blocks.around(start(entry)) == block)
        .min_by_key(|entry| start(entry));
    let limit = next.map_or(usize::MAX, start);

    // A tactic with blocks of its own leaves the first goals of each of them.
    let mut arms = std::collections::BTreeMap::new();
    for entry in steps {
        let at = start(entry);
        let inner = blocks.around(at).filter(|inner| {
            at > here
                && at < limit
                && Some(*inner) != block
                && blocks.runs_for(*inner, block, steps)
        });
        if let Some(inner) = inner {
            let first = arms.entry(inner).or_insert(entry);
            if at < start(first) {
                *first = entry;
            }
        }
    }
    let goals: Vec<&GoalView> = arms.values().flat_map(|entry| &entry.goals).collect();
    if !goals.is_empty() {
        return After::Goals(goals);
    }

    let in_arm = block.is_some_and(|block| blocks.0[block].2.is_some());
    match (next, end) {
        (Some(entry), _) => After::Goals(entry.goals.iter().collect()),
        (None, Some(end)) if !in_arm && !end.goals.is_empty() => {
            After::Goals(end.goals.iter().collect())
        }
        (None, _) if in_arm && (end.is_some() || index + 1 < steps.len()) => After::ArmClosed,
        _ => After::End { in_arm },
    }
}
