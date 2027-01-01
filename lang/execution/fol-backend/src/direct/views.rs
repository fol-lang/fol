//! Lets the arms of a `when` look at a payload inside a borrowed entry, in place
//! of a copy that the switch would make for each of them.

use super::opt::{collect_instr_reads, collect_term_reads};
use fol_lower::{
    LoweredBuiltinType, LoweredInstrKind, LoweredLocalId, LoweredRoutine, LoweredSwitchCase,
    LoweredTerminator, LoweredType, LoweredTypeId, LoweredTypeTable, LoweredWorkspace,
};
use fol_types::tables::{HashMap, HashSet};

/// Turns every payload that an arm only reads into a view of the entry.
pub(super) fn view_payloads(workspace: &mut LoweredWorkspace) {
    let mut found = Vec::new();
    let table = workspace.type_table();
    for package in workspace.packages() {
        for (id, routine) in &package.routine_decls {
            let payloads = viewed_payloads(table, routine);
            if !payloads.is_empty() {
                found.push((*id, payloads));
            }
        }
    }
    let table = workspace.type_table_mut();
    let views: HashMap<_, Vec<_>> = found
        .into_iter()
        .map(|(id, payloads)| {
            let typed = payloads.into_iter().map(|(local, inner)| {
                let mutable = false;
                let view = table.intern(LoweredType::Borrowed { inner, mutable });
                (local, view)
            });
            (id, typed.collect())
        })
        .collect();
    for package in workspace.packages_mut() {
        for (id, routine) in package.routine_decls.iter_mut() {
            for (local, view) in views.get(id).into_iter().flatten() {
                view_payload(routine, *local, *view);
            }
        }
    }
}

fn view_payload(routine: &mut LoweredRoutine, payload: LoweredLocalId, view: LoweredTypeId) {
    if let Some(local) = routine.locals.get_mut(payload) {
        local.type_id = Some(view);
    }
    for instr in routine.instructions.iter_mut() {
        if let LoweredInstrKind::LoadLocal { local } | LoweredInstrKind::CloneLocal { local } =
            instr.kind
        {
            if local == payload {
                instr.kind = LoweredInstrKind::ReadBorrow { borrow: payload };
            }
        }
    }
}

/// The payloads of borrowed entries that their arms only read, with their types.
fn viewed_payloads(
    table: &LoweredTypeTable,
    routine: &LoweredRoutine,
) -> Vec<(LoweredLocalId, LoweredTypeId)> {
    let mut bound = Vec::new();
    for block in routine.blocks.iter() {
        let Some(LoweredTerminator::Switch {
            scrutinee, cases, ..
        }) = &block.terminator
        else {
            continue;
        };
        bound.extend(cases.iter().filter_map(|(case, _)| match case {
            LoweredSwitchCase::EntryVariant {
                payload_binding, ..
            } => Some((payload_binding.as_ref().copied()?, *scrutinee)),
            _ => None,
        }));
    }
    if bound.is_empty() {
        return Vec::new();
    }
    let type_of = |local: LoweredLocalId| routine.locals.get(local)?.type_id;
    let is_loan = |local: LoweredLocalId| {
        type_of(local).is_some_and(|id| {
            matches!(
                table.get(id),
                Some(LoweredType::Borrowed { mutable: false, .. })
            )
        })
    };
    let changed = changed_locals(routine);
    let mut fixed: HashSet<LoweredLocalId> = routine
        .params
        .iter()
        .copied()
        .filter(|param| is_loan(*param) && !changed.contains_key(param))
        .collect();
    let mut viewed = Vec::new();
    loop {
        let before = fixed.len();
        for instr in routine.instructions.iter() {
            let Some(result) = instr.result else {
                continue;
            };
            let source = match &instr.kind {
                LoweredInstrKind::LoadLocal { local } => *local,
                LoweredInstrKind::ConstructBorrow {
                    owner,
                    mutable: false,
                    ..
                } => *owner,
                _ => continue,
            };
            if fixed.contains(&source) && is_loan(result) && changed.get(&result) == Some(&1) {
                fixed.insert(result);
            }
        }
        for (payload, scrutinee) in &bound {
            let Some(type_id) = type_of(*payload).filter(|id| holds_memory(table, *id)) else {
                continue;
            };
            if fixed.contains(scrutinee)
                && !fixed.contains(payload)
                && changed.get(payload) == Some(&1)
                && only_read(routine, *payload)
            {
                fixed.insert(*payload);
                viewed.push((*payload, type_id));
            }
        }
        if fixed.len() == before {
            return viewed;
        }
    }
}

/// How many places give each local a value or change the one that it has.
fn changed_locals(routine: &LoweredRoutine) -> HashMap<LoweredLocalId, usize> {
    let mut changed = HashMap::default();
    let mut note = |local: LoweredLocalId| *changed.entry(local).or_default() += 1;
    for instr in routine.instructions.iter() {
        instr.result.into_iter().for_each(&mut note);
        match &instr.kind {
            LoweredInstrKind::StoreLocal { local: base, .. }
            | LoweredInstrKind::StoreField { base, .. }
            | LoweredInstrKind::StoreIndex { base, .. }
            | LoweredInstrKind::RelationOp { base, .. }
            | LoweredInstrKind::StoreMutexValue { mutex: base, .. }
            | LoweredInstrKind::ConstructBorrow {
                owner: base,
                mutable: true,
                ..
            } => note(*base),
            LoweredInstrKind::ContainerMutate { base, op, .. } if !op.is_read_only() => {
                note(*base);
            }
            _ => {}
        }
    }
    for block in routine.blocks.iter() {
        if let Some(LoweredTerminator::Switch { cases, .. }) = &block.terminator {
            for (case, _) in cases {
                if let LoweredSwitchCase::EntryVariant {
                    payload_binding: Some(payload),
                    ..
                } = case
                {
                    note(*payload);
                }
            }
        }
    }
    changed
}

/// Whether a copy of a value of the type `id` costs more than its address.
fn holds_memory(table: &LoweredTypeTable, id: LoweredTypeId) -> bool {
    match table.get(id) {
        Some(LoweredType::Builtin(builtin)) => *builtin == LoweredBuiltinType::Str,
        Some(
            LoweredType::Named { .. }
            | LoweredType::Record { .. }
            | LoweredType::Entry { .. }
            | LoweredType::Array { .. }
            | LoweredType::Vector { .. }
            | LoweredType::Sequence { .. }
            | LoweredType::Set { .. }
            | LoweredType::Map { .. }
            | LoweredType::Optional { .. },
        ) => true,
        _ => false,
    }
}

/// Whether everything that uses `payload` takes a loan of its value as well.
fn only_read(routine: &LoweredRoutine, payload: LoweredLocalId) -> bool {
    let type_of = |local: LoweredLocalId| routine.locals.get(local)?.type_id;
    let mut reads = Vec::new();
    let is_read = routine.instructions.iter().all(|instr| {
        reads.clear();
        collect_instr_reads(&instr.kind, &mut reads);
        if !reads.contains(&payload) {
            return true;
        }
        let looked_at = match &instr.kind {
            LoweredInstrKind::LoadLocal { local: base }
            | LoweredInstrKind::CloneLocal { local: base }
                if instr.result.and_then(type_of) == type_of(*base) =>
            {
                *base
            }
            LoweredInstrKind::DropLocal { local: base }
            | LoweredInstrKind::LengthOf { operand: base }
            | LoweredInstrKind::LengthOfPlace { base, .. }
            | LoweredInstrKind::ReadPlace { base, .. }
            | LoweredInstrKind::FieldAccess { base, .. }
            | LoweredInstrKind::IndexAccess {
                container: base, ..
            }
            | LoweredInstrKind::ConstructBorrow {
                owner: base,
                mutable: false,
                ..
            } => *base,
            LoweredInstrKind::ContainerMutate { base, op, .. } if op.is_read_only() => *base,
            _ => return false,
        };
        looked_at == payload && reads.iter().filter(|read| **read == payload).count() == 1
    });
    is_read
        && routine.blocks.iter().all(|block| match &block.terminator {
            Some(LoweredTerminator::Switch { .. }) | None => true,
            Some(terminator) => {
                reads.clear();
                collect_term_reads(terminator, &mut reads);
                !reads.contains(&payload)
            }
        })
}
