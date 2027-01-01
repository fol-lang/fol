//! Finds the locals that a routine reads before it sets them.

use super::opt::{collect_instr_reads, collect_term_reads, CfgInfo};
use super::regalloc::BitSet;
use crate::BackendResult;
use fol_lower::{LoweredBlockId, LoweredInstr, LoweredInstrKind, LoweredLocalId, LoweredRoutine};
use fol_types::tables::{HashMap, HashSet};

/// The locals that some path reads before it sets them. Releasing a local does
/// not count as reading it, a store that is not full does. The locals in
/// `bound` are set on the way to their blocks.
pub(crate) fn locals_read_unset(
    routine: &LoweredRoutine,
    cfg: &CfgInfo,
    bound: &HashMap<LoweredBlockId, LoweredLocalId>,
    is_full_store: impl Fn(LoweredLocalId, LoweredLocalId) -> BackendResult<bool>,
) -> BackendResult<HashSet<LoweredLocalId>> {
    let set_by = |instr: &LoweredInstr| -> BackendResult<[Option<LoweredLocalId>; 2]> {
        let stored = match instr.kind {
            LoweredInstrKind::StoreLocal { local, value } if is_full_store(local, value)? => {
                Some(local)
            }
            _ => None,
        };
        Ok([instr.result, stored])
    };
    let mut own = vec![BitSet::new(most_locals(routine)); routine.blocks.len()];
    for block in routine.blocks.iter() {
        for instr in placed(routine, &block.instructions) {
            for local in set_by(instr)?.into_iter().flatten() {
                own[block.id.0].insert(local.0);
            }
        }
    }

    let starts = set_at_starts(routine, cfg, bound, &own);
    let mut unset = HashSet::default();
    let mut reads = Vec::new();
    for block in routine.blocks.iter() {
        let Some(mut set) = starts[block.id.0].clone() else {
            continue;
        };
        for instr in placed(routine, &block.instructions) {
            if !matches!(instr.kind, LoweredInstrKind::DropLocal { .. }) {
                collect_instr_reads(&instr.kind, &mut reads);
            }
            let written = set_by(instr)?;
            if let (LoweredInstrKind::StoreLocal { local, .. }, None) = (&instr.kind, written[1]) {
                reads.push(*local);
            }
            unset.extend(reads.drain(..).filter(|local| !set.contains(local.0)));
            for local in written.into_iter().flatten() {
                set.insert(local.0);
            }
        }
        if let Some(terminator) = &block.terminator {
            collect_term_reads(terminator, &mut reads);
            unset.extend(reads.drain(..).filter(|local| !set.contains(local.0)));
        }
    }
    Ok(unset)
}

/// One more than the highest number of a local that the routine sets.
fn most_locals(routine: &LoweredRoutine) -> usize {
    let set = routine.instructions.iter().flat_map(|instr| {
        let stored = match instr.kind {
            LoweredInstrKind::StoreLocal { local, .. } => Some(local),
            _ => None,
        };
        [instr.result, stored].into_iter().flatten()
    });
    let set = set.chain(routine.params.iter().copied());
    set.fold(routine.locals.len(), |most, local| most.max(local.0 + 1))
}

fn placed<'a>(
    routine: &'a LoweredRoutine,
    ids: &'a [fol_lower::LoweredInstrId],
) -> impl Iterator<Item = &'a LoweredInstr> {
    ids.iter().filter_map(|&id| routine.instructions.get(id))
}

/// The locals that every path has set where each block starts, or nothing for
/// a block that no path reaches.
fn set_at_starts(
    routine: &LoweredRoutine,
    cfg: &CfgInfo,
    bound: &HashMap<LoweredBlockId, LoweredLocalId>,
    own: &[BitSet],
) -> Vec<Option<BitSet>> {
    let entry = routine.entry_block.0;
    let mut starts: Vec<Option<BitSet>> = vec![None; own.len()];
    let mut ends: Vec<Option<BitSet>> = vec![None; own.len()];
    let mut params = BitSet::new(most_locals(routine));
    routine
        .params
        .iter()
        .for_each(|param| params.insert(param.0));
    if entry < own.len() {
        starts[entry] = Some(params);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &at in &cfg.order {
            if at != entry {
                let before = cfg.preds[at].iter();
                let mut before = before.filter_map(|pred| ends[pred.0].as_ref());
                let Some(mut start) = before.next().cloned() else {
                    continue;
                };
                before.for_each(|end| start.intersect_with(end));
                if let Some(local) = bound.get(&LoweredBlockId(at)) {
                    start.insert(local.0);
                }
                starts[at] = Some(start);
            }
            let mut end = starts[at].clone();
            if let Some(end) = &mut end {
                end.union_from(&own[at]);
            }
            if ends[at] != end {
                ends[at] = end;
                changed = true;
            }
        }
    }
    starts
}
