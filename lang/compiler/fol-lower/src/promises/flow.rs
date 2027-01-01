//! What is known about the values of a routine where it uses them.

use crate::control::{
    LoweredBlock, LoweredInstrKind, LoweredRoutine, LoweredSwitchCase, LoweredTerminator,
};
use crate::ids::{LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredTypeId};
use std::collections::{BTreeMap, BTreeSet};

/// The blocks that a routine can reach, and where its locals get their values.
pub(super) struct Flow<'a> {
    routine: &'a LoweredRoutine,
    /// The reached blocks with those that lead to them.
    before: BTreeMap<LoweredBlockId, BTreeSet<LoweredBlockId>>,
    /// The instruction that gives a local its value, or `None` if it can change.
    given: BTreeMap<LoweredLocalId, Option<LoweredInstrId>>,
}

impl<'a> Flow<'a> {
    pub(super) fn new(routine: &'a LoweredRoutine) -> Self {
        let mut before = BTreeMap::from([(routine.entry_block, BTreeSet::new())]);
        let mut open = vec![routine.entry_block];
        while let Some(id) = open.pop() {
            let block = routine.blocks.get(id);
            let Some(terminator) = block.and_then(|block| block.terminator.as_ref()) else {
                continue;
            };
            for target in targets(terminator) {
                if !before.contains_key(&target) {
                    open.push(target);
                }
                before.entry(target).or_default().insert(id);
            }
        }

        let mut given: BTreeMap<LoweredLocalId, Option<LoweredInstrId>> = BTreeMap::new();
        for instr in routine.instructions.iter() {
            let (stored, changed) = written(&instr.kind);
            for local in instr.result.into_iter().chain(stored) {
                // A parameter has a value from the start.
                let first = Some(instr.id).filter(|_| !routine.params.contains(&local));
                let known = given.entry(local).and_modify(|known| *known = None);
                known.or_insert(first);
            }
            if let Some(local) = changed {
                given.insert(local, None);
            }
        }
        for block in routine.blocks.iter() {
            if let Some(LoweredTerminator::Switch { cases, .. }) = &block.terminator {
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(local),
                        ..
                    } = case
                    {
                        given.insert(*local, None);
                    }
                }
            }
        }
        Self {
            routine,
            before,
            given,
        }
    }

    pub(super) fn blocks(&self) -> impl Iterator<Item = &'a LoweredBlock> + '_ {
        let ids = self.before.keys();
        ids.filter_map(|id| self.routine.blocks.get(*id))
    }

    pub(super) fn type_of(&self, local: LoweredLocalId) -> Option<LoweredTypeId> {
        self.routine.locals.get(local)?.type_id
    }

    /// The one instruction that gives `local` its value as a result.
    pub(super) fn source(&self, local: LoweredLocalId) -> Option<&'a LoweredInstrKind> {
        let id = (*self.given.get(&local)?)?;
        let instr = self.routine.instructions.get(id)?;
        (instr.result == Some(local)).then_some(&instr.kind)
    }

    /// The local that `local` is a copy of, as far as neither can change.
    fn original(&self, mut local: LoweredLocalId) -> LoweredLocalId {
        let can_change = |local| matches!(self.given.get(&local), Some(None));
        while let Some(
            LoweredInstrKind::LoadLocal { local: from }
            | LoweredInstrKind::CloneLocal { local: from },
        ) = self.source(local)
        {
            if can_change(*from) {
                break;
            }
            local = *from;
        }
        local
    }

    /// What a test of `operand` has found on every way to `block`: whether a
    /// shell holds a value, or whether a result is an error.
    pub(super) fn tested(&self, block: LoweredBlockId, operand: LoweredLocalId) -> Option<bool> {
        if matches!(self.given.get(&operand), Some(None)) {
            return None;
        }
        let operand = self.original(operand);
        let mut at = block;
        while at != self.routine.entry_block {
            let before = self.before.get(&at)?;
            let only = *before.first().filter(|_| before.len() == 1)?;
            if let Some(LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            }) = self.routine.blocks.get(only)?.terminator
            {
                let tested = match self.source(condition) {
                    Some(
                        LoweredInstrKind::CheckRecoverable { operand }
                        | LoweredInstrKind::OptionalHasValue { operand },
                    ) => Some(self.original(*operand)),
                    _ => None,
                };
                if tested == Some(operand) && then_block != else_block {
                    return Some(then_block == at);
                }
            }
            at = only;
        }
        None
    }
}

/// The local that an instruction stores to as a whole, and one that it changes
/// in place or lends for that.
fn written(kind: &LoweredInstrKind) -> (Option<LoweredLocalId>, Option<LoweredLocalId>) {
    match kind {
        LoweredInstrKind::StoreLocal { local, .. } => (Some(*local), None),
        LoweredInstrKind::StoreField { base, .. }
        | LoweredInstrKind::StoreIndex { base, .. }
        | LoweredInstrKind::ContainerMutate { base, .. }
        | LoweredInstrKind::RelationOp { base, .. }
        | LoweredInstrKind::StoreMutexValue { mutex: base, .. }
        | LoweredInstrKind::ConstructBorrow {
            owner: base,
            mutable: true,
            ..
        } => (None, Some(*base)),
        _ => (None, None),
    }
}

fn targets(terminator: &LoweredTerminator) -> Vec<LoweredBlockId> {
    match terminator {
        LoweredTerminator::Jump { target } => vec![*target],
        LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        LoweredTerminator::Switch { cases, default, .. } => {
            let cases = cases.iter().map(|(_, target)| *target);
            cases.chain(*default).collect()
        }
        LoweredTerminator::Return { .. }
        | LoweredTerminator::Report { .. }
        | LoweredTerminator::Panic { .. }
        | LoweredTerminator::Unreachable => Vec::new(),
    }
}
