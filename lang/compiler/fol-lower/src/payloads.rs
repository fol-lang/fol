//! Where the payloads that the arms of a `when` look at come from.

use crate::{
    control::{
        LoweredInstrKind, LoweredPlaceProj, LoweredRoutine, LoweredSwitchCase, LoweredTerminator,
    },
    ids::LoweredLocalId,
    types::{LoweredType, LoweredTypeTable},
};
use std::collections::BTreeMap;

/// The place whose value holds a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    pub owner: LoweredLocalId,
    pub fields: Vec<String>,
    /// Whether the routine only borrows the place.
    pub lent: bool,
}

/// The origin of every payload that a switch of `routine` binds.
pub(crate) fn payload_origins(
    table: &LoweredTypeTable,
    routine: &LoweredRoutine,
) -> BTreeMap<LoweredLocalId, Origin> {
    let bound = bound_payloads(routine);
    trace_origins(table, routine, &bound, &bound)
}

/// The origin of every shell and entry that a branch of `routine` looks into.
pub(crate) fn tested_origins(
    table: &LoweredTypeTable,
    routine: &LoweredRoutine,
) -> BTreeMap<LoweredLocalId, Origin> {
    let switched = routine
        .blocks
        .iter()
        .filter_map(|block| match block.terminator {
            Some(LoweredTerminator::Switch { scrutinee, .. }) => Some(scrutinee),
            _ => None,
        });
    let asked = routine
        .instructions
        .iter()
        .filter_map(|instr| match instr.kind {
            LoweredInstrKind::OptionalHasValue { operand } => Some(operand),
            _ => None,
        });
    let tested = switched.chain(asked).map(|local| (local, local)).collect();
    trace_origins(table, routine, &tested, &bound_payloads(routine))
}

/// The entry that each payload bound by a switch belongs to.
fn bound_payloads(routine: &LoweredRoutine) -> BTreeMap<LoweredLocalId, LoweredLocalId> {
    let mut bound = BTreeMap::new();
    for block in routine.blocks.iter() {
        let Some(LoweredTerminator::Switch {
            scrutinee, cases, ..
        }) = &block.terminator
        else {
            continue;
        };
        for (case, _) in cases {
            if let LoweredSwitchCase::EntryVariant {
                payload_binding: Some(payload),
                ..
            } = case
            {
                bound.insert(*payload, *scrutinee);
            }
        }
    }
    bound
}

/// The origin of the value at each key of `starts`, which its local holds.
fn trace_origins(
    table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    starts: &BTreeMap<LoweredLocalId, LoweredLocalId>,
    bound: &BTreeMap<LoweredLocalId, LoweredLocalId>,
) -> BTreeMap<LoweredLocalId, Origin> {
    if starts.is_empty() {
        return BTreeMap::new();
    }
    let made: BTreeMap<LoweredLocalId, &LoweredInstrKind> = routine
        .instructions
        .iter()
        .filter_map(|instr| Some((instr.result?, &instr.kind)))
        .collect();
    let is_view = |local: LoweredLocalId| {
        let type_id = routine.locals.get(local).and_then(|local| local.type_id);
        matches!(
            type_id.and_then(|type_id| table.get(type_id)),
            Some(LoweredType::Borrowed { .. })
        )
    };
    let trace = |scrutinee: LoweredLocalId| {
        let mut origin = Origin {
            owner: scrutinee,
            fields: Vec::new(),
            lent: false,
        };
        for _ in 0..=routine.locals.len() {
            if let Some(holder) = bound.get(&origin.owner) {
                origin.owner = *holder;
                origin.fields.clear();
                continue;
            }
            if !is_view(origin.owner) {
                return origin;
            }
            match made.get(&origin.owner) {
                Some(LoweredInstrKind::LoadLocal { local }) => origin.owner = *local,
                Some(LoweredInstrKind::UnwrapShell { operand }) => {
                    origin.owner = *operand;
                    origin.fields.clear();
                }
                Some(LoweredInstrKind::ConstructBorrow { owner, path, .. }) => {
                    let fields: Option<Vec<String>> = path
                        .iter()
                        .map(|step| match step {
                            LoweredPlaceProj::Field(name) => Some(name.clone()),
                            LoweredPlaceProj::Index(_) => None,
                        })
                        .collect();
                    let Some(mut fields) = fields else {
                        break;
                    };
                    fields.append(&mut origin.fields);
                    origin.owner = *owner;
                    origin.fields = fields;
                }
                _ => break,
            }
        }
        origin.lent = true;
        origin
    };
    starts
        .iter()
        .map(|(value, holder)| (*value, trace(*holder)))
        .collect()
}
