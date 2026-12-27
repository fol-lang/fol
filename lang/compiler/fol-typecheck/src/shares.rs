//! Typing the routines of a package in shares, each on its own thread.
//!
//! Every share starts from the same typed declarations and finds types and
//! facts of its own. The shares are joined in source order, and how a package
//! is split depends on its source alone, so its types always get the same ids.

use crate::{
    CheckedType, CheckedTypeId, GenericConstraint, RoutineType, TypeTable, TypecheckError,
    TypedProgram,
};
use fol_parser::ast::ParsedTopLevel;
use fol_resolver::SourceUnitId;

/// How many shares a package is split into at most.
const SHARES: usize = 16;

/// The syntax nodes that make a share worth a thread.
const NODES_PER_SHARE: usize = 4_000;

/// A routine at the root of a source unit.
#[derive(Clone, Copy)]
pub(crate) struct RootItem<'a> {
    pub(crate) unit: SourceUnitId,
    pub(crate) item: &'a ParsedTopLevel,
}

/// Splits items into runs of about the same amount of source, never inside a
/// source unit. `nodes` tells the size of a unit.
pub(crate) fn split(
    items: Vec<RootItem<'_>>,
    nodes: impl Fn(SourceUnitId) -> usize,
) -> Vec<Vec<RootItem<'_>>> {
    let mut units: Vec<(usize, Vec<RootItem<'_>>)> = Vec::new();
    for item in items {
        match units.last_mut() {
            Some((_, unit)) if unit.last().is_some_and(|last| last.unit == item.unit) => {
                unit.push(item);
            }
            _ => units.push((nodes(item.unit), vec![item])),
        }
    }
    let total: usize = units.iter().map(|(size, _)| size).sum();
    let target = total.div_ceil(SHARES).max(NODES_PER_SHARE);
    let mut shares = Vec::new();
    let mut filled = target;
    for (size, unit) in units {
        if filled >= target {
            shares.push(Vec::new());
            filled = 0;
        }
        filled += size;
        shares.last_mut().expect("a share is open").extend(unit);
    }
    shares
}

/// Runs `check` on every share and joins what they found into `typed`.
pub(crate) fn check_shares<'a>(
    typed: &mut TypedProgram,
    mut shares: Vec<Vec<RootItem<'a>>>,
    check: impl Fn(&mut TypedProgram, &[RootItem<'a>]) -> Vec<(RootKey, TypecheckError)> + Sync,
) -> Vec<(RootKey, TypecheckError)> {
    if shares.len() < 2 {
        let share = shares.pop().unwrap_or_default();
        return check(typed, &share);
    }
    let base: &TypedProgram = typed;
    let checked = fol_stack::map_parallel(shares, |share| {
        let mut part = base.clone();
        let errors = check(&mut part, &share);
        (part, errors)
    });
    let shared_types = typed.type_table().len();
    let mut errors = Vec::new();
    for (part, found) in checked {
        errors.extend(found);
        typed.absorb(part, shared_types);
    }
    typed.settle();
    errors
}

/// Where an item stands in its package.
pub(crate) type RootKey = (SourceUnitId, usize);

/// The ids that the types of a share have in the joined table.
pub(crate) struct Renumbered {
    shared: usize,
    own: Vec<CheckedTypeId>,
}

impl Renumbered {
    /// Adds the types of `part` behind the first `shared` ones to `table`.
    pub(crate) fn join(table: &mut TypeTable, part: &TypeTable, shared: usize) -> Self {
        let mut ids = Self {
            shared,
            own: Vec::with_capacity(part.len() - shared),
        };
        for at in shared..part.len() {
            let ty = part.get(CheckedTypeId(at)).expect("a type of the table");
            let ty = ids.in_type(ty);
            ids.own.push(table.intern(ty));
        }
        ids
    }

    pub(crate) fn of(&self, id: CheckedTypeId) -> CheckedTypeId {
        match id.0.checked_sub(self.shared) {
            Some(own) => self.own[own],
            None => id,
        }
    }

    pub(crate) fn in_place(&self, id: &mut CheckedTypeId) {
        *id = self.of(*id);
    }

    pub(crate) fn in_all<'a>(&self, ids: impl IntoIterator<Item = &'a mut CheckedTypeId>) {
        ids.into_iter().for_each(|id| self.in_place(id));
    }

    pub(crate) fn in_constraints<'a>(
        &self,
        constraints: impl IntoIterator<Item = &'a mut Vec<GenericConstraint>>,
    ) {
        for constraint in constraints.into_iter().flatten() {
            self.in_all(&mut constraint.args);
        }
    }

    pub(crate) fn in_routine(&self, routine: &mut RoutineType) {
        self.in_constraints(routine.generic_constraints.values_mut());
        self.in_all(&mut routine.params);
        self.in_all(&mut routine.return_type);
        self.in_all(&mut routine.error_type);
    }

    fn in_type(&self, ty: &CheckedType) -> CheckedType {
        let mut ty = ty.clone();
        match &mut ty {
            CheckedType::Builtin(_) | CheckedType::ForeignHandle { .. } => {}
            CheckedType::Declared { args: ids, .. }
            | CheckedType::Set { member_types: ids }
            | CheckedType::Relation { columns: ids } => self.in_all(ids),
            CheckedType::Array { element_type, .. }
            | CheckedType::Vector { element_type }
            | CheckedType::Sequence { element_type }
            | CheckedType::Channel { element_type }
            | CheckedType::ChannelSender { element_type }
            | CheckedType::ChannelReceiver { element_type } => self.in_place(element_type),
            CheckedType::Map {
                key_type,
                value_type,
            } => {
                self.in_place(key_type);
                self.in_place(value_type);
            }
            CheckedType::Eventual {
                value_type,
                error_type,
            } => {
                self.in_place(value_type);
                self.in_all(error_type);
            }
            CheckedType::Optional { inner }
            | CheckedType::Owned { inner }
            | CheckedType::Borrowed { inner, .. }
            | CheckedType::Pointer { target: inner, .. } => self.in_place(inner),
            CheckedType::Error { inner } => self.in_all(inner),
            CheckedType::Record { fields } => self.in_all(fields.values_mut()),
            CheckedType::Entry { variants } => self.in_all(variants.values_mut().flatten()),
            CheckedType::Routine(routine) => self.in_routine(routine),
        }
        ty
    }
}
