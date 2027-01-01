//! Frame slots that temporaries of one block share.

use super::layout::TypeLayout;
use super::opt::{collect_instr_reads, collect_place_reads, collect_term_reads};
use fol_lower::{LoweredInstrKind, LoweredLocalId, LoweredRoutine, LoweredType, LoweredTypeTable};
use fol_types::tables::{HashMap, HashSet};

/// Offsets of the shared slots in a region, and the size of the region.
#[derive(Default)]
pub(super) struct SharedSlots {
    pub offsets: HashMap<LoweredLocalId, u64>,
    pub bytes: u64,
}

impl SharedSlots {
    /// Places the locals that one block sets, reads by value and forgets.
    pub fn new(
        routine: &LoweredRoutine,
        types: &LoweredTypeTable,
        layouts: &HashMap<LoweredLocalId, TypeLayout>,
    ) -> Self {
        let mut slots = Self::default();
        let candidates = candidates(routine, types);
        let mut read = Vec::new();
        for block in routine.blocks.iter() {
            let mut last = HashMap::default();
            for (at, &id) in block.instructions.iter().enumerate() {
                let Some(instr) = routine.instructions.get(id) else {
                    continue;
                };
                read.clear();
                collect_instr_reads(&instr.kind, &mut read);
                for &local in read.iter().chain(&instr.result) {
                    last.insert(local, at);
                }
            }
            read.clear();
            if let Some(terminator) = &block.terminator {
                collect_term_reads(terminator, &mut read);
            }
            for &local in &read {
                last.insert(local, usize::MAX);
            }

            let mut live: Vec<(u64, u64, usize)> = Vec::new();
            for (at, &id) in block.instructions.iter().enumerate() {
                let result = routine.instructions.get(id).and_then(|instr| instr.result);
                live.retain(|&(_, _, end)| end >= at);
                let Some(local) = result.filter(|local| candidates.contains(local)) else {
                    continue;
                };
                if slots.offsets.contains_key(&local) {
                    continue;
                }
                let Some(layout) = layouts.get(&local).filter(|layout| layout.size > 0) else {
                    continue;
                };
                let mut start = 0u64;
                for &(from, to, _) in &live {
                    if start + layout.size <= from {
                        break;
                    }
                    start = start.max(to).next_multiple_of(layout.align.max(1));
                }
                let end = start + layout.size;
                let index = live.partition_point(|&(from, _, _)| from < start);
                live.insert(index, (start, end, last.get(&local).copied().unwrap_or(at)));
                slots.offsets.insert(local, start);
                slots.bytes = slots.bytes.max(end);
            }
        }
        slots.bytes = slots.bytes.next_multiple_of(16);
        slots
    }
}

/// The locals whose every use is a read by value after a result in the same
/// block.
fn candidates(routine: &LoweredRoutine, types: &LoweredTypeTable) -> HashSet<LoweredLocalId> {
    let mut homes = HashMap::default();
    let mut refused: HashSet<LoweredLocalId> = routine
        .params
        .iter()
        .chain(&routine.body_result)
        .copied()
        .collect();
    let may_hold_address = |local: LoweredLocalId| {
        let id = routine.locals.get(local).and_then(|local| local.type_id);
        !matches!(
            id.and_then(|id| types.get(id)),
            Some(
                LoweredType::Builtin(_)
                    | LoweredType::Array { .. }
                    | LoweredType::Record { .. }
                    | LoweredType::Entry { .. }
                    | LoweredType::Named { .. }
            )
        )
    };
    let mut read = Vec::new();
    let mut taken: HashSet<LoweredLocalId> = HashSet::default();
    for block in routine.blocks.iter() {
        let mut set = HashSet::default();
        let mut visit = |read: &[LoweredLocalId], set: &HashSet<LoweredLocalId>| {
            for &local in read {
                if !set.contains(&local) || *homes.entry(local).or_insert(block.id) != block.id {
                    refused.insert(local);
                }
            }
        };
        for &id in &block.instructions {
            let Some(instr) = routine.instructions.get(id) else {
                continue;
            };
            read.clear();
            collect_instr_reads(&instr.kind, &mut read);
            visit(&read, &set);
            if let Some(result) = instr.result {
                set.insert(result);
                visit(&[result], &set);
            }
            let kept = instr.result.is_some_and(may_hold_address);
            read.clear();
            held(&instr.kind, kept, &mut read);
            taken.extend(&read);
        }
        read.clear();
        if let Some(terminator) = &block.terminator {
            collect_term_reads(terminator, &mut read);
        }
        visit(&read, &set);
    }
    homes
        .into_keys()
        .filter(|local| {
            !refused.contains(local)
                && !taken.contains(local)
                && routine.recoverable_error_type(*local).is_none()
        })
        .collect()
}

/// Collects the locals whose own memory an instruction changes or refers to.
/// `kept` tells whether its result may hold an address.
fn held(kind: &LoweredInstrKind, kept: bool, out: &mut Vec<LoweredLocalId>) {
    match kind {
        LoweredInstrKind::StoreLocal { local, .. } => out.push(*local),
        LoweredInstrKind::StoreField { base, .. } | LoweredInstrKind::StoreIndex { base, .. } => {
            out.push(*base);
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            if kept {
                out.push(*base);
            }
            collect_place_reads(path, out);
        }
        LoweredInstrKind::FieldAccess { .. }
        | LoweredInstrKind::IndexAccess { .. }
        | LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadLocal { .. }
        | LoweredInstrKind::Call { .. }
        | LoweredInstrKind::ConstructRecord { .. }
        | LoweredInstrKind::ConstructEntry { .. }
        | LoweredInstrKind::ConstructLinear { .. }
            if kept =>
        {
            collect_instr_reads(kind, out);
        }
        LoweredInstrKind::FieldAccess { .. }
        | LoweredInstrKind::IndexAccess { .. }
        | LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadLocal { .. }
        | LoweredInstrKind::ConstructRecord { .. }
        | LoweredInstrKind::ConstructEntry { .. }
        | LoweredInstrKind::ConstructLinear { .. }
        | LoweredInstrKind::BinaryOp { .. }
        | LoweredInstrKind::UnaryOp { .. }
        | LoweredInstrKind::Cast { .. }
        | LoweredInstrKind::IntrinsicCall { .. }
        | LoweredInstrKind::RuntimeHook { .. }
        | LoweredInstrKind::Call { .. }
        | LoweredInstrKind::StoreGlobal { .. } => {}
        _ => collect_instr_reads(kind, out),
    }
}
