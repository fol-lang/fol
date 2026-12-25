//! Calls through constraints in the instances of generic routines.
//!
//! Once the type of a receiver is known, so is the routine that the call
//! reaches. A routine with a borrowed receiver is lent the place of the
//! receiver. One that takes its receiver gets the value itself, which the
//! instance may not use again, or a copy of a value that can be copied.

use super::{unify_template_type, GenericBindings, Template};
use crate::{
    control::{
        ConstraintReceiver, LoweredInstr, LoweredInstrKind, LoweredLocal, LoweredPlaceProj,
        LoweredRoutine, LoweredSwitchCase, LoweredTerminator, PayloadPlace,
    },
    finalize::runs_finalizer,
    ids::{LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredRoutineId, LoweredTypeId},
    opt::{collect_instr_reads, collect_term_reads},
    payloads::{payload_origins, Origin},
    types::{LoweredType, LoweredTypeTable},
    LoweredPackage, LoweringError, LoweringErrorKind,
};
use fol_resolver::PackageIdentity;
use std::collections::{BTreeMap, BTreeSet};

/// True when the generic receiver `template` (`Box[T]`) has `concrete`
/// (`Box[int]`) as an instance: the same declared record, with its generic
/// parameters bound to concrete types.
fn receiver_instantiates(
    type_table: &LoweredTypeTable,
    template: LoweredTypeId,
    concrete: LoweredTypeId,
) -> bool {
    if !type_table.contains_generic_parameter(template) {
        return false;
    }
    let nominal = |id: LoweredTypeId| match type_table.get(id) {
        Some(LoweredType::Record { nominal, .. } | LoweredType::Entry { nominal, .. }) => {
            nominal.clone()
        }
        _ => None,
    };
    if nominal(template) != nominal(concrete) {
        return false;
    }
    let mut bindings = GenericBindings::new();
    unify_template_type(type_table, template, concrete, &mut bindings).is_ok()
        && bindings
            .values()
            .all(|bound| !type_table.contains_generic_parameter(*bound))
}

/// The routine that a call through a constraint reaches.
#[derive(Clone, Copy)]
enum Target {
    /// One that takes its receiver, which may be a linear value.
    Taking {
        callee: LoweredRoutineId,
        linear: bool,
    },
    Borrowing {
        callee: LoweredRoutineId,
        mutable: bool,
    },
    /// The default body of the standard, which has no receiver.
    Default(LoweredRoutineId),
}

fn find_target(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    method: &str,
    type_id: LoweredTypeId,
) -> Option<Target> {
    let mut instance = None;
    let mut borrowing = None;
    for candidate in packages
        .values()
        .flat_map(|package| package.routine_decls.values())
        .filter(|candidate| candidate.name == method)
    {
        let Some(receiver) = candidate.receiver_type else {
            continue;
        };
        let callee = candidate.id;
        if let Some(LoweredType::Borrowed { inner, mutable }) = type_table.get(receiver) {
            if *inner == type_id || receiver_instantiates(type_table, *inner, type_id) {
                borrowing = Some(Target::Borrowing {
                    callee,
                    mutable: *mutable,
                });
            }
            continue;
        }
        let taking = Target::Taking {
            callee,
            linear: candidate.linear_receiver.is_some(),
        };
        if receiver == type_id {
            return Some(taking);
        }
        if receiver_instantiates(type_table, receiver, type_id) {
            instance.get_or_insert(taking);
        }
    }
    instance.or(borrowing)
}

/// A value that a call takes out of a place.
struct Take {
    call: LoweredInstrId,
    receiver: ConstraintReceiver,
    owner: LoweredLocalId,
    fields: Vec<String>,
    /// The locals that stand for a payload which is taken.
    views: Vec<LoweredLocalId>,
}

/// What the callee is given for its receiver.
enum Passed {
    Nothing,
    Lent {
        mutable: bool,
    },
    Copied,
    Taken {
        owner: LoweredLocalId,
        fields: Vec<String>,
    },
    /// The value that the shell or pointer at `fields` holds, which goes too.
    Opened {
        fields: Vec<String>,
        shell: LoweredTypeId,
    },
    Payload {
        place: PayloadPlace,
        /// The place that is empty once the payload is gone.
        owner: LoweredLocalId,
        fields: Vec<String>,
    },
}

struct Rewrite {
    call: LoweredInstrId,
    callee: LoweredRoutineId,
    receiver: ConstraintReceiver,
    passed: Passed,
}

/// Turns every constraint call of a fresh instance into a call of the routine
/// that the type of its receiver has.
pub(super) fn resolve_constraint_calls(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &mut LoweredTypeTable,
    template: &Template,
    routine: &mut LoweredRoutine,
) -> Result<(), LoweringError> {
    let mut rewrites = Vec::new();
    for (index, instr) in routine.instructions.iter().enumerate() {
        let LoweredInstrKind::ConstraintCall {
            receiver,
            args,
            default_callee,
            ..
        } = &instr.kind
        else {
            continue;
        };
        let method = &receiver.method;
        let invalid = |detail: &str| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "constraint call '{method}' in routine '{}' {detail}",
                    template.routine.name
                ),
            )
        };
        let root = *args
            .first()
            .ok_or_else(|| invalid("has no receiver argument"))?;
        let target = find_target(packages, type_table, method, receiver.type_id)
            .or(default_callee.map(Target::Default))
            .ok_or_else(|| {
                invalid("does not resolve to a conformer routine or standard default body after monomorphization")
            })?;
        let (callee, passed) = match target {
            Target::Default(callee) => (callee, Passed::Nothing),
            Target::Borrowing { callee, mutable } => {
                if mutable && !receiver.mutable {
                    return Err(cannot_change(type_table, receiver));
                }
                (callee, Passed::Lent { mutable })
            }
            Target::Taking { callee, linear } => {
                let passed = pass_value(packages, type_table, routine, root, receiver, linear)?;
                (callee, passed)
            }
        };
        rewrites.push(Rewrite {
            call: LoweredInstrId(index),
            callee,
            receiver: receiver.as_ref().clone(),
            passed,
        });
    }

    let takes: Vec<Take> = rewrites
        .into_iter()
        .filter_map(|rewrite| rewrite.apply(type_table, routine))
        .collect();
    let refused = takes
        .iter()
        .find_map(|take| Some((take, take.used_again(&takes, routine)?)));
    match refused {
        Some((take, reason)) => Err(cannot_take(type_table, &take.receiver, reason)),
        None => Ok(()),
    }
}

/// The receiver of a call as an error names it.
fn receiver_text(receiver: &ConstraintReceiver) -> String {
    match &receiver.name {
        Some(name) => format!("'{name}'"),
        None => "the value".to_string(),
    }
}

/// The error for a receiver that a routine takes and the call cannot give.
fn cannot_take(
    type_table: &LoweredTypeTable,
    receiver: &ConstraintReceiver,
    reason: &str,
) -> LoweringError {
    LoweringError::with_kind(
        LoweringErrorKind::Ownership,
        format!(
            "with '{concrete}' for '{}', '{method}' takes {} itself, but {reason}; give '{method}' of '{concrete}' a '[bor]' receiver",
            receiver.parameter,
            receiver_text(receiver),
            method = receiver.method,
            concrete = type_table.render_type(receiver.type_id),
        ),
    )
    .with_fallback_origin(receiver.origin.clone())
}

/// The error for a receiver that a routine changes in an immutable place.
fn cannot_change(type_table: &LoweredTypeTable, receiver: &ConstraintReceiver) -> LoweringError {
    LoweringError::with_kind(
        LoweringErrorKind::Ownership,
        format!(
            "with '{}' for '{}', '{method}' changes {}, which is not mutable here; declare it with 'var[mut]' or lend it as '[mut, bor]'",
            type_table.render_type(receiver.type_id),
            receiver.parameter,
            receiver_text(receiver),
            method = receiver.method,
        ),
    )
    .with_fallback_origin(receiver.origin.clone())
}

/// How a routine that takes its receiver gets the one at the place of a call.
fn pass_value(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    root: LoweredLocalId,
    receiver: &ConstraintReceiver,
    linear: bool,
) -> Result<Passed, LoweringError> {
    let moves = type_table.moves_on_transfer(receiver.type_id);
    let resources = linear || (moves && runs_finalizer(packages, type_table, receiver.type_id));
    let lent = |local: LoweredLocalId| {
        let type_id = routine.locals.get(local).and_then(|local| local.type_id);
        matches!(
            type_id.and_then(|type_id| type_table.get(type_id)),
            Some(LoweredType::Borrowed { .. })
        )
    };
    if !resources && (lent(root) || !moves) {
        return Ok(Passed::Copied);
    }
    let refuse = |reason: &str| Err(cannot_take(type_table, receiver, reason));
    if let Some(payload) = &receiver.payload {
        let origin = payload_origins(type_table, routine)
            .remove(&payload.owner)
            .unwrap_or_else(|| Origin {
                owner: payload.owner,
                fields: payload.fields.clone(),
                lent: lent(payload.owner),
            });
        if origin.lent {
            return refuse("it is only borrowed here");
        }
        return Ok(Passed::Payload {
            place: payload.clone(),
            owner: origin.owner,
            fields: origin.fields,
        });
    }
    if lent(root) {
        return refuse("it is only borrowed here");
    }
    let (fields, opened) = match receiver.path.split_last() {
        Some((LoweredPlaceProj::Payload, holder)) => (field_names(holder), true),
        _ => (field_names(&receiver.path), false),
    };
    let shell = fields
        .as_ref()
        .filter(|_| opened)
        .and_then(|fields| field_type(type_table, routine, root, fields));
    let shared = matches!(
        shell.and_then(|shell| type_table.get(shell)),
        Some(LoweredType::Pointer { shared: true, .. })
    );
    let Some(fields) = fields.filter(|_| !shared && shell.is_some() == opened) else {
        return refuse("it is an element that stays where it is");
    };
    if leaves_a_finalized_value(type_table, routine, root, &fields) {
        return refuse("it is a field of a value with a finalizer");
    }
    Ok(match shell {
        Some(shell) => Passed::Opened { fields, shell },
        None => Passed::Taken {
            owner: root,
            fields,
        },
    })
}

/// The type of the place at `fields` of the owned value in `root`.
fn field_type(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    root: LoweredLocalId,
    fields: &[String],
) -> Option<LoweredTypeId> {
    let owned = |mut type_id: LoweredTypeId| {
        while let Some(LoweredType::Owned { inner }) = type_table.get(type_id) {
            type_id = *inner;
        }
        type_table.meant_type(type_id)
    };
    let mut place = owned(routine.locals.get(root)?.type_id?);
    for field in fields {
        let Some(LoweredType::Record { fields, .. }) = type_table.get(place) else {
            return None;
        };
        place = owned(*fields.get(field)?);
    }
    Some(place)
}

fn field_names(path: &[LoweredPlaceProj]) -> Option<Vec<String>> {
    path.iter()
        .map(|step| step.field_name().map(str::to_string))
        .collect()
}

/// Whether a record on the way to `fields` runs its own finalizer, which needs
/// all of its fields. The finalizer itself may give its fields away.
fn leaves_a_finalized_value(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    root: LoweredLocalId,
    fields: &[String],
) -> bool {
    let ends_itself = routine.name == "finalize"
        && routine.receiver_type.is_some()
        && routine.params.first() == Some(&root);
    let mut holder = routine.locals.get(root).and_then(|local| local.type_id);
    for (depth, field) in fields.iter().enumerate() {
        while let Some(LoweredType::Owned { inner }) =
            holder.and_then(|holder| type_table.get(holder))
        {
            holder = Some(*inner);
        }
        let Some(LoweredType::Record {
            fields, finalized, ..
        }) = holder.and_then(|holder| type_table.get(holder))
        else {
            return false;
        };
        if *finalized && !(depth == 0 && ends_itself) {
            return true;
        }
        holder = fields.get(field).copied();
    }
    false
}

impl Rewrite {
    /// Rewrites the call and names the place it takes a value out of.
    fn apply(
        self,
        type_table: &mut LoweredTypeTable,
        routine: &mut LoweredRoutine,
    ) -> Option<Take> {
        let Self {
            call,
            callee,
            receiver,
            passed,
        } = self;
        let Some(LoweredInstrKind::ConstraintCall {
            args, error_type, ..
        }) = routine.instructions.get(call).map(|instr| &instr.kind)
        else {
            return None;
        };
        let (mut args, error_type) = (args.clone(), *error_type);
        let root = args[0];
        let type_id = receiver.type_id;
        let read = |path: &[LoweredPlaceProj]| match path {
            [] => LoweredInstrKind::LoadLocal { local: root },
            path => LoweredInstrKind::ReadPlace {
                base: root,
                path: path.to_vec(),
            },
        };
        let mut take = None;
        match passed {
            Passed::Nothing => {
                args.remove(0);
            }
            Passed::Lent { mutable } => {
                let lent = type_table.intern(LoweredType::Borrowed {
                    inner: type_id,
                    mutable,
                });
                let borrow = LoweredInstrKind::ConstructBorrow {
                    type_id: lent,
                    owner: root,
                    path: receiver.path.clone(),
                    mutable,
                };
                args[0] = insert_before(routine, call, lent, borrow);
            }
            Passed::Copied => {
                let root_type = routine.locals.get(root).and_then(|local| local.type_id);
                let shown = matches!(
                    root_type.and_then(|type_id| type_table.get(type_id)),
                    Some(LoweredType::Borrowed { .. })
                );
                let copy = match receiver.path.as_slice() {
                    [] if shown => LoweredInstrKind::CloneLocal { local: root },
                    path => read(path),
                };
                args[0] = insert_before(routine, call, type_id, copy);
            }
            Passed::Taken { owner, fields } => {
                args[0] = insert_before(routine, call, type_id, read(&receiver.path));
                take = Some((owner, fields, Vec::new()));
            }
            Passed::Opened { fields, shell } => {
                let is_pointer = matches!(type_table.get(shell), Some(LoweredType::Pointer { .. }));
                let holder = &receiver.path[..fields.len()];
                let operand = insert_before(routine, call, shell, read(holder));
                let kind = match is_pointer {
                    true => LoweredInstrKind::DerefPointer {
                        pointer: operand,
                        consuming: true,
                    },
                    false => LoweredInstrKind::UnwrapShell { operand },
                };
                args[0] = insert_before(routine, call, type_id, kind);
                take = Some((root, fields, Vec::new()));
            }
            Passed::Payload {
                place,
                owner,
                fields,
            } => {
                let held = place.owner;
                let kind = match place.shell {
                    None => LoweredInstrKind::LoadLocal { local: held },
                    Some(_) if place.fields.is_empty() => {
                        LoweredInstrKind::UnwrapShell { operand: held }
                    }
                    Some(shell) => {
                        let path = place.fields.into_iter().map(LoweredPlaceProj::Field);
                        let whole = LoweredInstrKind::ReadPlace {
                            base: held,
                            path: path.collect(),
                        };
                        LoweredInstrKind::UnwrapShell {
                            operand: insert_before(routine, call, shell, whole),
                        }
                    }
                };
                args[0] = insert_before(routine, call, type_id, kind);
                take = Some((owner, fields, vec![root, held]));
            }
        }
        if let Some(instr) = routine.instructions.get_mut(call) {
            instr.kind = LoweredInstrKind::Call {
                callee,
                args,
                error_type,
            };
        }
        take.map(|(owner, fields, views)| Take {
            call,
            receiver,
            owner,
            fields,
            views,
        })
    }
}

/// What an instruction does with a place whose value is gone.
enum Touch {
    Nothing,
    Uses,
    Renews,
}

impl Take {
    /// What a way from the call uses although the call, one of `takes`, took it.
    fn used_again(&self, takes: &[Self], routine: &LoweredRoutine) -> Option<&'static str> {
        let itself = "it is used again afterwards";
        let mut views = self.views.iter().filter(|view| **view != self.owner);
        if views.any(|view| self.reaches_use(routine, *view, &[])) {
            return Some(itself);
        }
        if !self.reaches_use(routine, self.owner, &self.fields) {
            return None;
        }
        let same = takes.iter().filter(|take| take.views == self.views);
        match self.views.is_empty() || same.count() > 1 {
            true => Some(itself),
            false => Some("what held it is used again afterwards"),
        }
    }

    fn reaches_use(
        &self,
        routine: &LoweredRoutine,
        local: LoweredLocalId,
        fields: &[String],
    ) -> bool {
        let start = routine.blocks.iter().find_map(|block| {
            let at = block.instructions.iter().position(|id| *id == self.call)?;
            Some((block.id, at + 1))
        });
        let mut seen = BTreeSet::new();
        let mut work: Vec<(LoweredBlockId, usize)> = start.into_iter().collect();
        if let Some(LoweredInstrKind::Call { args, .. }) =
            routine.instructions.get(self.call).map(|instr| &instr.kind)
        {
            if args.contains(&local) {
                return true;
            }
        }
        'ways: while let Some((id, from)) = work.pop() {
            let Some(block) = routine.blocks.get(id) else {
                continue;
            };
            for instr in block.instructions[from..]
                .iter()
                .filter_map(|id| routine.instructions.get(*id))
            {
                match touch(instr, local, fields) {
                    Touch::Nothing => {}
                    Touch::Uses => return true,
                    Touch::Renews => continue 'ways,
                }
            }
            let Some(terminator) = &block.terminator else {
                continue;
            };
            let mut reads = Vec::new();
            collect_term_reads(terminator, &mut reads);
            if reads.contains(&local) {
                return true;
            }
            for next in next_blocks(terminator, local) {
                if seen.insert(next) {
                    work.push((next, 0));
                }
            }
        }
        false
    }
}

/// The blocks after `terminator` in which `local` has no new value yet.
fn next_blocks(terminator: &LoweredTerminator, local: LoweredLocalId) -> Vec<LoweredBlockId> {
    match terminator {
        LoweredTerminator::Jump { target } => vec![*target],
        LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        LoweredTerminator::Switch { cases, default, .. } => cases
            .iter()
            .filter(|(case, _)| {
                !matches!(case, LoweredSwitchCase::EntryVariant { payload_binding, .. }
                    if *payload_binding == Some(local))
            })
            .map(|(_, target)| *target)
            .chain(*default)
            .collect(),
        _ => Vec::new(),
    }
}

fn touch(instr: &LoweredInstr, local: LoweredLocalId, fields: &[String]) -> Touch {
    let overlaps = |path: &[LoweredPlaceProj]| {
        path.iter().zip(fields).all(|(step, field)| match step {
            LoweredPlaceProj::Field(name) => name == field,
            LoweredPlaceProj::Index(_) | LoweredPlaceProj::Key(_) | LoweredPlaceProj::Payload => {
                true
            }
        })
    };
    let mut reads = Vec::new();
    collect_instr_reads(&instr.kind, &mut reads);
    let elsewhere = match &instr.kind {
        LoweredInstrKind::DropLocal { local: ended } if *ended == local => return Touch::Renews,
        LoweredInstrKind::GiveBackBorrow { .. } => true,
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } if *base == local && *value != local => {
            let mut stored = path.clone();
            stored.push(LoweredPlaceProj::Field(field.clone()));
            if !overlaps(&stored) {
                true
            } else if stored.len() <= fields.len() {
                return Touch::Renews;
            } else {
                false
            }
        }
        LoweredInstrKind::FieldAccess { base, field } if *base == local => {
            fields.first().is_some_and(|first| first != field)
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path }
        | LoweredInstrKind::ConstructBorrow {
            owner: base, path, ..
        } if *base == local => !overlaps(path),
        _ => false,
    };
    if !elsewhere && reads.contains(&local) {
        return Touch::Uses;
    }
    let stored =
        matches!(&instr.kind, LoweredInstrKind::StoreLocal { local: into, .. } if *into == local);
    match stored || instr.result == Some(local) {
        true => Touch::Renews,
        false => Touch::Nothing,
    }
}

/// Puts an instruction right before `next` and returns the local of its result.
fn insert_before(
    routine: &mut LoweredRoutine,
    next: LoweredInstrId,
    type_id: LoweredTypeId,
    kind: LoweredInstrKind,
) -> LoweredLocalId {
    let result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(routine.locals.len()),
        type_id: Some(type_id),
        name: None,
    });
    let instr = routine.instructions.push(LoweredInstr {
        id: LoweredInstrId(routine.instructions.len()),
        result: Some(result),
        kind,
    });
    for block in routine.blocks.iter_mut() {
        if let Some(at) = block.instructions.iter().position(|&id| id == next) {
            block.instructions.insert(at, instr);
        }
    }
    result
}
