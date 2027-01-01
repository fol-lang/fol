//! Finalizer insertion.
//!
//! Lowering marks the end of each owner's lifetime with `DropLocal`. This pass
//! follows which `fin` values every local owns at each point and turns those
//! marks, and every store that replaces a value, into finalizer calls.

use crate::{
    control::{
        ContainerMutateOp, FinalizeEachForm, LoweredBlock, LoweredInstr, LoweredInstrKind,
        LoweredLocal, LoweredOperand, LoweredPlaceProj, LoweredRoutine, LoweredSwitchCase,
        LoweredTerminator,
    },
    ids::{LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredRoutineId, LoweredTypeId},
    keys::RoutineKey,
    payloads::{payload_origins, tested_origins, Origin},
    type_facts::{Fact, TypeFacts},
    types::{LoweredBuiltinType, LoweredRoutineType, LoweredType, LoweredTypeTable},
    LoweredPackage, LoweredTypeDeclKind, LoweringError, LoweringErrorKind, LoweringResult,
};
use fol_parser::ast::SyntaxOrigin;
use fol_resolver::{PackageIdentity, SymbolId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;

pub(crate) type NamedTypes = BTreeMap<(PackageIdentity, SymbolId), LoweredTypeId>;

/// Whether the end of a value matters for any type in `table`.
pub(crate) fn needs_releases(table: &LoweredTypeTable) -> bool {
    (0..table.len())
        .filter_map(|index| table.get(LoweredTypeId(index)))
        .any(|found| found.is_finalized() || table.is_linear(found))
}

/// Whether the end of a value of `type_id` matters: it may run a finalizer, as
/// the instances of a generic parameter do, or lose a linear value.
pub(crate) fn owns_release(
    table: &LoweredTypeTable,
    resolve: &dyn Fn(LoweredTypeId) -> LoweredTypeId,
    type_id: LoweredTypeId,
) -> bool {
    owns(table, resolve, type_id, Tracked::Finalized) || owns_linear(table, resolve, type_id)
}

/// Whether a value of `type_id` is or holds a linear one.
fn owns_linear(
    table: &LoweredTypeTable,
    resolve: &dyn Fn(LoweredTypeId) -> LoweredTypeId,
    type_id: LoweredTypeId,
) -> bool {
    table.has_linear() && owns(table, resolve, type_id, Tracked::Linear)
}

/// Whether releasing a value of `type_id` may run a finalizer. A generic
/// parameter counts, since its instances may.
fn owns_finalizer(
    table: &LoweredTypeTable,
    resolve: &dyn Fn(LoweredTypeId) -> LoweredTypeId,
    type_id: LoweredTypeId,
) -> bool {
    owns(table, resolve, type_id, Tracked::Finalized)
}

/// The values whose places a flow follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tracked {
    /// Those with a finalizer.
    Finalized,
    /// Those that a routine has to give away or release itself.
    Linear,
}

impl Tracked {
    /// Whether a value of the type `found` is one, or `None` when its parts
    /// decide.
    fn includes(self, table: &LoweredTypeTable, found: &LoweredType) -> Option<bool> {
        match (self, found) {
            (Tracked::Finalized, LoweredType::GenericParameter { .. }) => Some(true),
            (Tracked::Finalized, found) => found.is_finalized().then_some(true),
            (Tracked::Linear, found) if table.is_linear(found) => Some(true),
            (
                Tracked::Linear,
                LoweredType::Channel { .. } | LoweredType::ChannelReceiver { .. },
            ) => Some(false),
            (Tracked::Linear, found) => found.is_finalized().then_some(false),
        }
    }
}

/// Whether a value of `type_id` is or owns a tracked one.
fn owns(
    table: &LoweredTypeTable,
    resolve: &dyn Fn(LoweredTypeId) -> LoweredTypeId,
    type_id: LoweredTypeId,
    tracked: Tracked,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![type_id];
    while let Some(next) = work.pop() {
        let id = resolve(next);
        if !seen.insert(id) {
            continue;
        }
        match table
            .get(id)
            .and_then(|found| tracked.includes(table, found))
        {
            Some(true) => return true,
            Some(false) => continue,
            None => {}
        }
        match table.get(id) {
            Some(LoweredType::Record { fields, .. }) => work.extend(fields.values()),
            Some(LoweredType::Entry { variants, .. }) => work.extend(variants.values().flatten()),
            Some(LoweredType::Set { member_types }) => work.extend(member_types),
            Some(LoweredType::Eventual {
                value_type,
                error_type,
            }) if tracked == Tracked::Linear => {
                work.push(*value_type);
                work.extend(error_type);
            }
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => work.extend([key_type, value_type]),
            Some(
                LoweredType::Owned { inner }
                | LoweredType::Optional { inner }
                | LoweredType::Error { inner: Some(inner) }
                | LoweredType::Channel {
                    element_type: inner,
                }
                | LoweredType::ChannelReceiver {
                    element_type: inner,
                }
                | LoweredType::Vector {
                    element_type: inner,
                }
                | LoweredType::Sequence {
                    element_type: inner,
                }
                | LoweredType::Array {
                    element_type: inner,
                    ..
                }
                | LoweredType::Pointer {
                    target: inner,
                    shared: false,
                    weak: false,
                    raw: false,
                    ..
                },
            ) => work.push(*inner),
            _ => {}
        }
    }
    false
}

/// Inserts finalizer calls into every concrete routine outside `done`.
pub(crate) fn insert_finalizers(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    table: &mut LoweredTypeTable,
    next_routine_index: &mut usize,
    done: &BTreeSet<LoweredRoutineId>,
    origin_of: &dyn Fn(&str) -> Option<SyntaxOrigin>,
) -> LoweringResult<()> {
    if !needs_releases(table) {
        return Ok(());
    }
    let bool_type = table.intern_builtin(LoweredBuiltinType::Bool);
    let facts = TypeFacts::for_types(table.len());
    let mut inserter = Inserter {
        table,
        origin_of,
        named: named_types(packages),
        facts,
        finalizers: BTreeMap::new(),
        releasers: BTreeMap::new(),
        next_routine_index,
        bool_type,
        created: Vec::new(),
    };
    let mut work = VecDeque::new();
    for (identity, package) in packages.iter() {
        for (id, routine) in &package.routine_decls {
            if let Some(receiver) = finalizer_receiver(inserter.table, routine) {
                let receiver = inserter.resolve(receiver);
                inserter.finalizers.insert(receiver, *id);
            }
            if !done.contains(id)
                && routine.asm_spec.is_none()
                && !crate::mono::routine_is_generic(inserter.table, routine)
            {
                work.push_back((identity.clone(), *id));
            }
        }
    }

    let mut errors = Vec::new();
    while let Some((identity, id)) = work.pop_front() {
        let Some(package) = packages.get_mut(&identity) else {
            continue;
        };
        let Some(routine) = package.routine_decls.get_mut(&id) else {
            continue;
        };
        match inserter.rewrite(routine) {
            Ok(Some(rewritten)) => *routine = rewritten,
            Ok(None) => {}
            Err(error) if errors.contains(&error) => {}
            Err(error) => errors.push(error),
        }
        for created in std::mem::take(&mut inserter.created) {
            work.push_back((identity.clone(), created.id));
            package.routines.push(created.id);
            package.routine_decls.insert(created.id, created);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn nominal_of(found: &LoweredType) -> Option<&String> {
    match found {
        LoweredType::Record { nominal, .. } | LoweredType::Entry { nominal, .. } => {
            nominal.as_ref()
        }
        _ => None,
    }
}

/// The type that `id` stands for once its names are looked up.
fn resolve_named(
    table: &LoweredTypeTable,
    named: &NamedTypes,
    mut id: LoweredTypeId,
) -> LoweredTypeId {
    while let Some(LoweredType::Named {
        package, symbol, ..
    }) = table.get(id)
    {
        match named.get(&(package.clone(), *symbol)) {
            Some(target) if *target != id => id = *target,
            _ => break,
        }
    }
    id
}

/// What the types of `table` mean that stand only for a declaration.
pub(crate) fn named_targets(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    table: &LoweredTypeTable,
) -> BTreeMap<LoweredTypeId, LoweredTypeId> {
    let named = named_types(packages);
    (0..table.len())
        .map(LoweredTypeId)
        .map(|id| (id, resolve_named(table, &named, id)))
        .filter(|(id, target)| id != target)
        .collect()
}

/// Whether releasing a value of `type_id`, a type of `packages`, may run a
/// finalizer.
pub(crate) fn runs_finalizer(
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> bool {
    let named = named_types(packages);
    owns_finalizer(table, &|id| resolve_named(table, &named, id), type_id)
}

pub(crate) fn named_types(packages: &BTreeMap<PackageIdentity, LoweredPackage>) -> NamedTypes {
    let mut named = BTreeMap::new();
    for (identity, package) in packages {
        for (symbol, decl) in &package.type_decls {
            let target = match decl.kind {
                LoweredTypeDeclKind::Alias { target_type } => target_type,
                _ => decl.runtime_type,
            };
            named.insert((identity.clone(), *symbol), target);
        }
    }
    named
}

/// The fields that `path` names before its first other step.
fn leading_fields(path: &[LoweredPlaceProj]) -> Vec<String> {
    path.iter()
        .map_while(|step| step.field_name().map(str::to_string))
        .collect()
}

/// The receiver type of `routine` when it is the finalizer of a `fin` type.
fn finalizer_receiver(table: &LoweredTypeTable, routine: &LoweredRoutine) -> Option<LoweredTypeId> {
    let receiver = routine.receiver_type?;
    (routine.name == "finalize" && table.get(receiver).is_some_and(LoweredType::is_finalized))
        .then_some(receiver)
}

/// What releasing a place runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Release {
    /// The value's own finalizer.
    Itself,
    /// The finalizer of everything a container or shell holds.
    Each(FinalizeEachForm),
    /// The release of the pointee.
    Pointer,
    /// The release of the payload of the variant that an entry holds.
    Payload,
    /// The release of every message still queued in a channel.
    Messages,
    /// The release of whichever side a recoverable result carries.
    Carrier,
}

/// One value with a finalizer that a local owns, at a path of record fields.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    local: LoweredLocalId,
    path: Vec<String>,
    release: Release,
}

/// A value that a store replaces without the local's own state knowing it.
#[derive(Debug, Clone)]
enum Replaced {
    Through(LoweredLocalId),
    At(LoweredLocalId, Vec<LoweredPlaceProj>),
    Pointee(LoweredLocalId),
}

/// A container that an instruction is about to empty, whole or from an index on.
#[derive(Debug, Clone)]
struct Emptied {
    base: LoweredLocalId,
    path: Vec<LoweredPlaceProj>,
    type_id: LoweredTypeId,
    start: Option<LoweredLocalId>,
}

#[derive(Debug, Clone)]
enum Step {
    Release(usize),
    /// Release a replaced value, when the guarding place is live.
    Replace {
        old: Replaced,
        type_id: LoweredTypeId,
        guard: Option<usize>,
    },
    /// Release what a container loses, when the guarding place is live.
    Empty {
        emptied: Emptied,
        guard: Option<usize>,
    },
    Make(usize),
    Kill(usize),
    Copy {
        from: usize,
        to: usize,
    },
}

/// The places that may hold a value, and those that may not.
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    live: Vec<bool>,
    dead: Vec<bool>,
}

impl State {
    fn empty(count: usize) -> Self {
        Self {
            live: vec![false; count],
            dead: vec![true; count],
        }
    }

    fn unsure(&self, place: usize) -> bool {
        self.live[place] && self.dead[place]
    }

    fn join(&mut self, other: &Self) -> bool {
        let before = self.clone();
        for place in 0..self.live.len() {
            self.live[place] |= other.live[place];
            self.dead[place] |= other.dead[place];
        }
        *self != before
    }

    fn apply(&mut self, step: &Step) {
        match *step {
            Step::Make(place) => (self.live[place], self.dead[place]) = (true, false),
            Step::Kill(place) => (self.live[place], self.dead[place]) = (false, true),
            Step::Copy { from, to } => {
                (self.live[to], self.dead[to]) = (self.live[from], self.dead[from]);
            }
            Step::Release(_) | Step::Replace { .. } | Step::Empty { .. } => {}
        }
    }
}

/// The steps around one instruction.
#[derive(Debug, Default)]
struct Steps {
    before: Vec<Step>,
    after: Vec<Step>,
}

struct Inserter<'a> {
    table: &'a mut LoweredTypeTable,
    /// Where the type with a `nominal` key is declared.
    origin_of: &'a dyn Fn(&str) -> Option<SyntaxOrigin>,
    named: NamedTypes,
    facts: TypeFacts,
    finalizers: BTreeMap<LoweredTypeId, LoweredRoutineId>,
    releasers: BTreeMap<LoweredTypeId, LoweredRoutineId>,
    next_routine_index: &'a mut usize,
    bool_type: LoweredTypeId,
    created: Vec<LoweredRoutine>,
}

/// Which values of each type are tracked.
pub(crate) struct Owners<'a> {
    table: &'a LoweredTypeTable,
    named: &'a NamedTypes,
    facts: &'a TypeFacts,
    tracked: Tracked,
}

impl<'a> Owners<'a> {
    pub(crate) fn linear(
        table: &'a LoweredTypeTable,
        named: &'a NamedTypes,
        facts: &'a TypeFacts,
    ) -> Self {
        Self {
            table,
            named,
            facts,
            tracked: Tracked::Linear,
        }
    }

    fn resolve(&self, id: LoweredTypeId) -> LoweredTypeId {
        resolve_named(self.table, self.named, id)
    }

    pub(crate) fn owns(&self, id: LoweredTypeId) -> bool {
        let fact = match self.tracked {
            Tracked::Finalized => Fact::Finalized,
            Tracked::Linear => Fact::Linear,
        };
        self.facts.get(id, fact, || {
            owns(self.table, &|id| self.resolve(id), id, self.tracked)
        })
    }

    /// The type of the messages with tracked values that the channel or the
    /// endpoint behind `id` carries.
    pub(crate) fn linear_message(&self, mut id: LoweredTypeId) -> Option<LoweredTypeId> {
        loop {
            id = self.resolve(id);
            match self.table.get(id)? {
                LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => id = *inner,
                LoweredType::Channel { element_type }
                | LoweredType::ChannelSender { element_type }
                | LoweredType::ChannelReceiver { element_type } => {
                    return self.owns(*element_type).then_some(*element_type);
                }
                _ => return None,
            }
        }
    }

    pub(crate) fn render(&self, id: LoweredTypeId) -> String {
        self.table.render_type(id)
    }

    /// The target of the pointer behind `id`, through borrows and boxes.
    fn pointee(&self, mut id: LoweredTypeId) -> Option<LoweredTypeId> {
        loop {
            id = self.resolve(id);
            match self.table.get(id)? {
                LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => id = *inner,
                LoweredType::Pointer { target, .. } => return Some(*target),
                _ => return None,
            }
        }
    }

    /// The type behind `id` without borrows and boxes.
    fn unwrapped(&self, mut id: LoweredTypeId) -> LoweredTypeId {
        loop {
            id = self.resolve(id);
            match self.table.get(id) {
                Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) => {
                    id = *inner;
                }
                _ => return id,
            }
        }
    }

    /// The type of what lies at `path` in a value of the type `id`.
    fn at_path(&self, id: LoweredTypeId, path: &[LoweredPlaceProj]) -> Option<LoweredTypeId> {
        let mut id = self.unwrapped(id);
        for step in path {
            let part = match (step, self.table.get(id)?) {
                (LoweredPlaceProj::Field(name), LoweredType::Record { fields, .. }) => {
                    *fields.get(name)?
                }
                (
                    LoweredPlaceProj::Index(_),
                    LoweredType::Array { element_type, .. }
                    | LoweredType::Vector { element_type }
                    | LoweredType::Sequence { element_type },
                ) => *element_type,
                (LoweredPlaceProj::Key(_), LoweredType::Map { value_type, .. }) => *value_type,
                (
                    LoweredPlaceProj::Payload,
                    LoweredType::Pointer { target: inner, .. }
                    | LoweredType::Optional { inner }
                    | LoweredType::Error { inner: Some(inner) },
                ) => *inner,
                _ => return None,
            };
            id = self.unwrapped(part);
        }
        Some(id)
    }

    /// The variants with a tracked payload of the entry behind `id`.
    fn owning_variants(&self, mut id: LoweredTypeId) -> Option<BTreeSet<String>> {
        loop {
            id = self.resolve(id);
            match self.table.get(id)? {
                LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => id = *inner,
                LoweredType::Entry { variants, .. } => {
                    let owning = variants
                        .iter()
                        .filter(|(_, payload)| payload.is_some_and(|payload| self.owns(payload)));
                    return Some(owning.map(|(variant, _)| variant.clone()).collect());
                }
                _ => return None,
            }
        }
    }

    /// Collects the places a value of `type_id` owns, in field order.
    fn places_of(
        &self,
        type_id: LoweredTypeId,
        path: &mut Vec<String>,
        found: &mut Vec<(Vec<String>, Release)>,
    ) -> Result<(), LoweringError> {
        let id = self.resolve(type_id);
        let included = self
            .table
            .get(id)
            .and_then(|found| self.tracked.includes(self.table, found));
        if included == Some(false) {
            return Ok(());
        }
        let release = match self.table.get(id) {
            Some(_) if included == Some(true) => Release::Itself,
            Some(LoweredType::Record { fields, .. }) => {
                for (name, field) in fields {
                    if self.owns(*field) {
                        path.push(name.clone());
                        self.places_of(*field, path, found)?;
                        path.pop();
                    }
                }
                return Ok(());
            }
            Some(LoweredType::Owned { inner }) => return self.places_of(*inner, path, found),
            Some(LoweredType::Pointer { .. }) => Release::Pointer,
            Some(LoweredType::Eventual { .. }) => Release::Carrier,
            Some(LoweredType::Entry { .. }) => Release::Payload,
            Some(LoweredType::Channel { .. } | LoweredType::ChannelReceiver { .. }) => {
                Release::Messages
            }
            Some(LoweredType::Vector { .. } | LoweredType::Sequence { .. }) => {
                Release::Each(FinalizeEachForm::Linear)
            }
            Some(LoweredType::Array { .. }) => Release::Each(FinalizeEachForm::Array),
            Some(LoweredType::Optional { .. }) => Release::Each(FinalizeEachForm::OptionalPayload),
            Some(LoweredType::Error { .. }) => Release::Each(FinalizeEachForm::ErrorPayload),
            Some(LoweredType::Set { member_types }) => {
                if member_types.len() > 1 && self.owns(id) {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::Unsupported,
                        "heterogeneous sets with 'fin' members are not supported; sets must have a single member type",
                    ));
                }
                Release::Each(FinalizeEachForm::Set)
            }
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => Release::Each(match (self.owns(*key_type), self.owns(*value_type)) {
                (true, true) => FinalizeEachForm::MapKeyValue,
                (true, false) => FinalizeEachForm::MapKey,
                _ => FinalizeEachForm::MapValue,
            }),
            _ => return Ok(()),
        };
        if self.owns(id) {
            found.push((path.clone(), release));
        }
        Ok(())
    }
}

impl Inserter<'_> {
    fn owners(&self) -> Owners<'_> {
        Owners {
            table: self.table,
            named: &self.named,
            facts: &self.facts,
            tracked: Tracked::Finalized,
        }
    }

    fn resolve(&self, id: LoweredTypeId) -> LoweredTypeId {
        self.owners().resolve(id)
    }

    fn owns(&self, id: LoweredTypeId) -> bool {
        self.owners().owns(id)
    }

    fn rewrite(
        &mut self,
        routine: &LoweredRoutine,
    ) -> Result<Option<LoweredRoutine>, LoweringError> {
        let source = routine.clone();
        let flow = Flow::build(&self.owners(), &source)?;
        let marked = source
            .instructions
            .iter()
            .any(|instr| matches!(instr.kind, LoweredInstrKind::DropLocal { .. }));
        if flow.places.is_empty() && flow.emptied.is_empty() && !marked {
            return Ok(None);
        }
        let states = flow.solve(&source);
        let flagged = flow.flagged(&source, &states);

        let mut writer = Writer {
            inserter: self,
            routine: source.clone(),
            block: source.entry_block,
            code: Vec::new(),
            flags: BTreeMap::new(),
        };
        for place in flagged {
            let flag = writer.local(writer.inserter.bool_type);
            writer.flags.insert(place, flag);
        }
        for block in source.blocks.iter() {
            writer.block = block.id;
            if block.id == source.entry_block {
                for (place, flag) in writer.flags.clone() {
                    let given = source.params.contains(&flow.places[place].local);
                    writer.store_flag(flag, given);
                }
            }
            let mut state = states[block.id.0].clone();
            for id in &block.instructions {
                let Some(instr) = source.instructions.get(*id) else {
                    continue;
                };
                let Some(state) = &mut state else {
                    if !flow.is_mark(&source, instr) {
                        writer.code.push(*id);
                    }
                    continue;
                };
                let steps = flow.steps(&source, instr);
                for step in &steps.before {
                    writer.step(&flow, state, step)?;
                }
                if !flow.is_mark(&source, instr) {
                    writer.code.push(*id);
                }
                for step in &steps.after {
                    writer.step(&flow, state, step)?;
                }
            }
            writer.finish_block(block.terminator.clone());
        }
        Ok(Some(writer.routine))
    }

    /// The routine that releases one value of `type_id`.
    fn element_releaser(
        &mut self,
        type_id: LoweredTypeId,
        source_unit_id: Option<fol_resolver::SourceUnitId>,
    ) -> Result<LoweredRoutineId, LoweringError> {
        let resolved = self.resolve(type_id);
        if self
            .table
            .get(resolved)
            .is_some_and(LoweredType::is_finalized)
        {
            return self.finalizer(resolved);
        }
        if let Some(existing) = self.releasers.get(&resolved) {
            return Ok(*existing);
        }
        let id = LoweredRoutineId(*self.next_routine_index);
        *self.next_routine_index += 1;
        let mut routine = LoweredRoutine::new(id, format!("__release_{}", id.0), LoweredBlockId(0));
        routine.key = Some(RoutineKey::Release(resolved));
        routine.source_unit_id = source_unit_id;
        routine.signature = Some(self.table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![type_id],
            return_type: None,
            error_type: None,
        })));
        let value = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(type_id),
            name: Some("value".to_string()),
        });
        routine.params.push(value);
        let mark = routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(0),
            result: None,
            kind: LoweredInstrKind::DropLocal { local: value },
        });
        routine.blocks.push(LoweredBlock {
            id: LoweredBlockId(0),
            instructions: vec![mark],
            terminator: Some(LoweredTerminator::Return { value: None }),
        });
        self.releasers.insert(resolved, id);
        self.created.push(routine);
        Ok(id)
    }

    fn finalizer(&self, type_id: LoweredTypeId) -> Result<LoweredRoutineId, LoweringError> {
        self.finalizers
            .get(&self.resolve(type_id))
            .copied()
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    format!(
                        "no concrete 'finalize' exists for the 'fin' type '{}'",
                        self.table.render_type(type_id)
                    ),
                )
                .with_fallback_origin(
                    self.table
                        .get(self.resolve(type_id))
                        .and_then(nominal_of)
                        .and_then(|nominal| (self.origin_of)(nominal)),
                )
            })
    }
}

/// How a routine loses a value that it has to give away or release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LossKind {
    /// Its lifetime ends on every way to this point.
    Ends,
    /// Its lifetime ends on some of the ways to this point.
    MayEnd,
    Replaced,
    /// The container that holds it is emptied.
    Emptied,
    Captured,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Loss {
    pub local: LoweredLocalId,
    pub path: Vec<String>,
    pub kind: LossKind,
}

/// The values of types with `lin` that `routine` loses.
pub(crate) fn linear_losses(
    owners: &Owners<'_>,
    routine: &LoweredRoutine,
) -> Result<Vec<Loss>, LoweringError> {
    let flow = Flow::build(owners, routine)?;
    let mut losses = Vec::new();
    if flow.places.is_empty() && flow.emptied.is_empty() {
        return Ok(losses);
    }
    let states = flow.solve(routine);
    let doomed = doomed_blocks(routine);
    for block in routine.blocks.iter() {
        let Some(mut state) = states[block.id.0].clone() else {
            continue;
        };
        if doomed.contains(&block.id) {
            continue;
        }
        for id in &block.instructions {
            let Some(instr) = routine.instructions.get(*id) else {
                continue;
            };
            let steps = flow.steps(routine, instr);
            for step in &steps.before {
                losses.extend(flow.loss(owners, routine, instr, &state, step)?);
            }
            if let LoweredInstrKind::ClosureRef { env, .. } = &instr.kind {
                losses.extend(
                    env.iter()
                        .filter(|held| flow.owners.contains_key(held))
                        .map(|held| Loss {
                            local: *held,
                            path: Vec::new(),
                            kind: LossKind::Captured,
                        }),
                );
            }
            for step in &steps.after {
                state.apply(step);
            }
        }
    }
    Ok(losses)
}

/// The blocks from which every way ends the program.
fn doomed_blocks(routine: &LoweredRoutine) -> BTreeSet<LoweredBlockId> {
    let mut doomed = BTreeSet::new();
    loop {
        let before = doomed.len();
        for block in routine.blocks.iter() {
            let ends = match &block.terminator {
                Some(LoweredTerminator::Panic { .. } | LoweredTerminator::Unreachable) => true,
                Some(LoweredTerminator::Return { .. } | LoweredTerminator::Report { .. })
                | None => false,
                Some(_) => successors(block).iter().all(|next| doomed.contains(next)),
            };
            if ends {
                doomed.insert(block.id);
            }
        }
        if doomed.len() == before {
            return doomed;
        }
    }
}

/// The places of one routine and how its instructions move them.
struct Flow {
    tracked: Tracked,
    places: Vec<Place>,
    of: BTreeMap<LoweredLocalId, Range<usize>>,
    /// The mutable borrows whose target may own finalized values.
    borrows: BTreeMap<LoweredLocalId, LoweredTypeId>,
    /// The locals that hold something with a finalizer.
    owners: BTreeMap<LoweredLocalId, LoweredTypeId>,
    /// Which sides of each recoverable result need a release: success, error.
    carriers: BTreeMap<LoweredLocalId, (bool, bool)>,
    errors: BTreeMap<LoweredLocalId, LoweredTypeId>,
    /// What each pointer local points at.
    pointees: BTreeMap<LoweredLocalId, LoweredTypeId>,
    /// The places that hold the payloads which switches bind.
    origins: BTreeMap<LoweredLocalId, Origin>,
    /// The locals a `DropLocal` keeps after its finalizers have run.
    kept: BTreeSet<LoweredLocalId>,
    /// An owned linear receiver, whose own finalizer runs only when asked for.
    linear: Option<LoweredLocalId>,
    /// The types of the containers that instructions empty and that own values.
    emptied: BTreeMap<LoweredInstrId, LoweredTypeId>,
    /// The places of the shells and entries that branches look into.
    tested: BTreeMap<LoweredLocalId, Origin>,
    /// The variants with a tracked payload of each entry that a switch reads.
    payloads: BTreeMap<LoweredLocalId, BTreeSet<String>>,
}

impl Flow {
    fn build(owners: &Owners<'_>, routine: &LoweredRoutine) -> Result<Self, LoweringError> {
        let tracked = owners.tracked;
        let mut flow = Self {
            tracked,
            places: Vec::new(),
            of: BTreeMap::new(),
            borrows: BTreeMap::new(),
            owners: BTreeMap::new(),
            carriers: BTreeMap::new(),
            errors: BTreeMap::new(),
            pointees: BTreeMap::new(),
            origins: payload_origins(owners.table, routine),
            kept: BTreeSet::new(),
            linear: None,
            emptied: BTreeMap::new(),
            tested: match tracked {
                Tracked::Finalized => BTreeMap::new(),
                Tracked::Linear => tested_origins(owners.table, routine),
            },
            payloads: BTreeMap::new(),
        };
        for scrutinee in flow.tested.keys() {
            let owning = routine
                .locals
                .get(*scrutinee)
                .and_then(|local| owners.owning_variants(local.type_id?));
            flow.payloads
                .extend(owning.map(|owning| (*scrutinee, owning)));
        }
        for instr in routine.instructions.iter() {
            let LoweredInstrKind::ContainerMutate {
                base,
                path,
                op:
                    ContainerMutateOp::VecClear
                    | ContainerMutateOp::VecTruncate
                    | ContainerMutateOp::MapClear,
                ..
            } = &instr.kind
            else {
                continue;
            };
            let container = routine
                .locals
                .get(*base)
                .and_then(|local| owners.at_path(local.type_id?, path))
                .filter(|container| owners.owns(*container));
            flow.emptied
                .extend(container.map(|container| (instr.id, container)));
        }
        let mut own_receiver = finalizer_receiver(owners.table, routine);
        let given_up = routine
            .receiver_type
            .and_then(|receiver| owners.table.get(owners.resolve(receiver)))
            .filter(|receiver| tracked == Tracked::Linear && owners.table.is_linear(receiver))
            .and(routine.params.first().copied());
        if tracked == Tracked::Finalized
            && own_receiver.is_none()
            && routine.linear_receiver.is_some()
        {
            own_receiver = routine
                .receiver_type
                .map(|receiver| owners.resolve(receiver));
            flow.linear = routine.params.first().copied();
        }
        let linear_fields = routine
            .linear_receiver
            .iter()
            .filter(|_| flow.linear.is_some())
            .flatten()
            .collect::<BTreeSet<_>>();
        let own_receiver = routine.params.first().copied().zip(own_receiver);
        for local in routine.locals.iter() {
            let Some(type_id) = local.type_id else {
                continue;
            };
            if routine.mutex_params.contains(&local.id) || given_up == Some(local.id) {
                flow.kept.insert(local.id);
                continue;
            }
            if let Some(target) = owners.pointee(type_id) {
                flow.pointees.insert(local.id, target);
            }
            let mut found = Vec::new();
            let carried = routine.recoverable_error_type(local.id);
            let sides = (
                owners.owns(type_id),
                carried.is_some_and(|error| owners.owns(error)),
            );
            if let Some(error) = carried {
                if sides.0 || sides.1 {
                    flow.errors.insert(local.id, error);
                    found.push((Vec::new(), Release::Carrier));
                    flow.carriers.insert(local.id, sides);
                }
            } else if let Some((_, receiver)) =
                own_receiver.filter(|(receiver, _)| *receiver == local.id)
            {
                match owners.table.get(receiver) {
                    Some(LoweredType::Record { fields, .. }) => {
                        for (name, field) in fields {
                            if linear_fields.contains(name) {
                                continue;
                            }
                            owners.places_of(*field, &mut vec![name.clone()], &mut found)?;
                        }
                    }
                    Some(LoweredType::Entry { variants, .. })
                        if variants
                            .values()
                            .flatten()
                            .any(|payload| owners.owns(*payload)) =>
                    {
                        found.push((Vec::new(), Release::Payload));
                    }
                    _ => {}
                }
            } else if let Some(LoweredType::Borrowed {
                inner,
                mutable: true,
            }) = owners.table.get(owners.resolve(type_id))
            {
                if owners.owns(*inner) {
                    flow.borrows.insert(local.id, *inner);
                }
            } else {
                owners.places_of(type_id, &mut Vec::new(), &mut found)?;
            }
            let ends_itself = found
                .iter()
                .all(|(path, release)| path.is_empty() && *release == Release::Messages);
            if ends_itself
                && owners.table.moves_on_transfer(type_id)
                && local.name.is_some()
                && !routine.params.contains(&local.id)
            {
                flow.kept.insert(local.id);
            }
            if found.is_empty() {
                continue;
            }
            let start = flow.places.len();
            flow.places
                .extend(found.into_iter().map(|(path, release)| Place {
                    local: local.id,
                    path,
                    release,
                }));
            flow.of.insert(local.id, start..flow.places.len());
            flow.owners.insert(local.id, type_id);
        }
        Ok(flow)
    }

    fn all(&self, local: LoweredLocalId) -> Range<usize> {
        self.of.get(&local).cloned().unwrap_or(0..0)
    }

    fn under(&self, local: LoweredLocalId, prefix: &[String]) -> Vec<usize> {
        self.all(local)
            .filter(|place| self.places[*place].path.starts_with(prefix))
            .collect()
    }

    /// Whether `instr` only marks the end of a lifetime this pass resolves.
    fn is_mark(&self, routine: &LoweredRoutine, instr: &LoweredInstr) -> bool {
        let LoweredInstrKind::DropLocal { local } = instr.kind else {
            return false;
        };
        routine.locals.get(local).is_some() && !self.kept.contains(&local)
    }

    /// Moves the `from` places into `to`, pair by pair where the shapes agree.
    fn moved(&self, from: Vec<usize>, to: Vec<usize>, steps: &mut Vec<Step>) {
        let agree = from.len() == to.len()
            && from
                .iter()
                .zip(&to)
                .all(|(from, to)| self.places[*from].release == self.places[*to].release);
        if from.is_empty() {
            steps.extend(to.into_iter().map(Step::Kill));
        } else if agree {
            steps.extend(
                from.iter()
                    .zip(to)
                    .map(|(from, to)| Step::Copy { from: *from, to }),
            );
        } else {
            steps.extend(to.into_iter().map(Step::Make));
        }
        steps.extend(from.into_iter().map(Step::Kill));
    }

    /// Takes the content of the shell, pointer, entry or carrier at the places
    /// `from` into `to`.
    fn opened(&self, from: Vec<usize>, to: Vec<usize>, steps: &mut Vec<Step>) {
        match from.as_slice() {
            [place] => {
                steps.extend(to.into_iter().map(|to| Step::Copy { from: *place, to }));
            }
            _ => steps.extend(to.into_iter().map(Step::Kill)),
        }
        steps.extend(from.into_iter().map(Step::Kill));
    }

    fn steps(&self, routine: &LoweredRoutine, instr: &LoweredInstr) -> Steps {
        let mut steps = Steps::default();
        let after = &mut steps.after;
        let whole = |local: &LoweredLocalId| self.all(*local).collect::<Vec<_>>();
        let result = instr.result.map(|local| whole(&local)).unwrap_or_default();
        let kill = |locals: &mut dyn Iterator<Item = &LoweredLocalId>, after: &mut Vec<Step>| {
            for local in locals {
                after.extend(self.all(*local).map(Step::Kill));
            }
        };
        let make = |after: &mut Vec<Step>| after.extend(result.iter().copied().map(Step::Make));
        let view = |after: &mut Vec<Step>| after.extend(result.iter().copied().map(Step::Kill));
        if self.tracked == Tracked::Linear && self.is_empty_value(instr) {
            view(after);
            return steps;
        }

        match &instr.kind {
            LoweredInstrKind::DropLocal { local } => {
                steps
                    .before
                    .extend(self.all(*local).rev().map(Step::Release));
                after.extend(self.all(*local).map(Step::Kill));
            }
            LoweredInstrKind::LoadLocal { local }
            | LoweredInstrKind::Const(LoweredOperand::Local(local))
                if self.linear == Some(*local) =>
            {
                after.extend(result.into_iter().map(Step::Make));
                after.extend(self.all(*local).map(Step::Kill));
            }
            LoweredInstrKind::LoadLocal { local } if self.origins.contains_key(local) => {
                let holder = self.origins.get(local).filter(|origin| !origin.lent);
                let places = holder
                    .map(|origin| self.under(origin.owner, &origin.fields))
                    .unwrap_or_default();
                self.opened(places, result, after);
            }
            LoweredInstrKind::LoadLocal { local }
            | LoweredInstrKind::Const(LoweredOperand::Local(local))
            | LoweredInstrKind::ChannelReceiver { channel: local }
            | LoweredInstrKind::Cast { operand: local, .. }
            | LoweredInstrKind::ConstructOwned { value: local, .. }
            | LoweredInstrKind::ConsumeOwned { value: local } => {
                self.moved(whole(local), result, after);
            }
            LoweredInstrKind::InitChannel { channel } => {
                after.extend(self.all(*channel).map(Step::Make));
            }
            LoweredInstrKind::StoreLocal { local, value } => {
                if let Some(inner) = self.borrows.get(local) {
                    if self.owners.contains_key(value) {
                        steps.before.push(Step::Replace {
                            old: Replaced::Through(*local),
                            type_id: *inner,
                            guard: None,
                        });
                    }
                    kill(&mut [*value].iter(), after);
                } else {
                    steps
                        .before
                        .extend(self.all(*local).rev().map(Step::Release));
                    self.moved(whole(value), whole(local), after);
                }
            }
            LoweredInstrKind::StoreField {
                base,
                path,
                field,
                value,
            } => self.store_field(base, path, field, value, &mut steps),
            LoweredInstrKind::StoreIndex {
                base,
                path,
                index,
                value,
            } => {
                if let Some(type_id) = self.owners.get(value) {
                    let mut place = path.clone();
                    place.push(LoweredPlaceProj::Index(*index));
                    steps.before.push(Step::Replace {
                        old: Replaced::At(*base, place),
                        type_id: *type_id,
                        guard: None,
                    });
                }
                kill(&mut [*value].iter(), after);
            }
            LoweredInstrKind::StoreDeref { pointer, value } => {
                if let (true, Some(type_id)) =
                    (self.owners.contains_key(value), self.pointees.get(pointer))
                {
                    steps.before.push(Step::Replace {
                        old: Replaced::Pointee(*pointer),
                        type_id: *type_id,
                        guard: None,
                    });
                }
                kill(&mut [*value].iter(), after);
            }
            LoweredInstrKind::FieldAccess { base, field } => {
                self.moved(
                    self.under(*base, std::slice::from_ref(field)),
                    result,
                    after,
                );
            }
            LoweredInstrKind::ReadPlace { base, path } if !result.is_empty() => {
                match field_path(path) {
                    Some(fields) => self.moved(self.under(*base, &fields), result, after),
                    None => view(after),
                }
            }
            LoweredInstrKind::UnwrapShell { operand }
            | LoweredInstrKind::UnwrapRecoverable { operand }
            | LoweredInstrKind::ExtractRecoverableError { operand }
            | LoweredInstrKind::DerefPointer {
                pointer: operand,
                consuming: true,
            } => self.opened(whole(operand), result, after),
            LoweredInstrKind::IndexAccess { container, .. } => {
                let bound = instr
                    .result
                    .and_then(|local| routine.locals.get(local))
                    .is_some_and(|local| local.name.is_some());
                if bound && !result.is_empty() {
                    kill(&mut [*container].iter(), after);
                    make(after);
                } else {
                    view(after);
                }
            }
            LoweredInstrKind::ConstructBorrow {
                owner,
                path,
                mutable: true,
                ..
            } => {
                let lent = self.under(*owner, &leading_fields(path));
                after.extend(lent.into_iter().map(Step::Make));
            }
            LoweredInstrKind::ContainerMutate {
                base,
                path,
                op,
                args,
            } => {
                if let Some(type_id) = self.emptied.get(&instr.id) {
                    let fields = leading_fields(path);
                    let start = match op {
                        ContainerMutateOp::VecTruncate => args.first().copied(),
                        _ => None,
                    };
                    steps.before.push(Step::Empty {
                        guard: self
                            .all(*base)
                            .find(|place| fields.starts_with(&self.places[*place].path)),
                        emptied: Emptied {
                            base: *base,
                            path: path.clone(),
                            type_id: *type_id,
                            start,
                        },
                    });
                }
                if args.iter().any(|arg| self.owners.contains_key(arg)) {
                    let holder = self.under(*base, &leading_fields(path));
                    after.extend(holder.into_iter().map(Step::Make));
                }
                kill(&mut args.iter(), after);
                match op {
                    ContainerMutateOp::VecPop
                    | ContainerMutateOp::VecRemoveAt
                    | ContainerMutateOp::MapInsert
                    | ContainerMutateOp::MapRemove => make(after),
                    _ => view(after),
                }
            }
            LoweredInstrKind::Call { args, .. }
            | LoweredInstrKind::SpawnCall { args, .. }
            | LoweredInstrKind::AsyncCall { args, .. }
            | LoweredInstrKind::CallIndirect { args, .. }
            | LoweredInstrKind::ConstraintCall { args, .. }
            | LoweredInstrKind::ConstructLinear { elements: args, .. }
            | LoweredInstrKind::ConstructSet { members: args, .. }
            | LoweredInstrKind::ClosureRef { env: args, .. } => {
                kill(&mut args.iter(), after);
                make(after);
            }
            LoweredInstrKind::ForeignCall(call) => {
                kill(&mut call.args.iter(), after);
                make(after);
            }
            LoweredInstrKind::ConstructRecord { fields, .. } => {
                kill(&mut fields.iter().map(|(_, value)| value), after);
                make(after);
            }
            LoweredInstrKind::ConstructMap { entries, .. } => {
                kill(
                    &mut entries.iter().flat_map(|(key, value)| [key, value]),
                    after,
                );
                make(after);
            }
            LoweredInstrKind::ConstructEntry { payload: value, .. }
            | LoweredInstrKind::ConstructOptional { value, .. }
            | LoweredInstrKind::ConstructError { value, .. } => {
                kill(&mut value.iter(), after);
                make(after);
            }
            LoweredInstrKind::ChannelSend { value, .. } if self.tracked == Tracked::Linear => {
                kill(&mut [*value].iter(), after);
                view(after);
            }
            LoweredInstrKind::ConstructPointer { value, .. }
            | LoweredInstrKind::StoreGlobal { value, .. }
            | LoweredInstrKind::StoreMutexValue { value, .. }
            | LoweredInstrKind::ChannelSend { value, .. } => {
                kill(&mut [*value].iter(), after);
                make(after);
            }
            LoweredInstrKind::AwaitEventual { eventual, .. } => {
                kill(&mut [*eventual].iter(), after);
                make(after);
            }
            LoweredInstrKind::CloneLocal { .. }
            | LoweredInstrKind::ChannelReceiveOptional { .. }
            | LoweredInstrKind::ChannelTryReceive { .. } => make(after),
            _ => view(after),
        }
        steps
    }

    /// The value that is lost where `step` releases a tracked one.
    fn loss(
        &self,
        owners: &Owners<'_>,
        routine: &LoweredRoutine,
        instr: &LoweredInstr,
        state: &State,
        step: &Step,
    ) -> Result<Option<Loss>, LoweringError> {
        let ends = match instr.kind {
            LoweredInstrKind::DropLocal { local } if routine.released.contains(&local) => {
                return Ok(None)
            }
            LoweredInstrKind::DropLocal { .. } => true,
            _ => false,
        };
        Ok(match step {
            Step::Release(place) if state.live[*place] => {
                let Place { local, path, .. } = self.places[*place].clone();
                let kind = match (ends, state.dead[*place]) {
                    (false, _) => LossKind::Replaced,
                    (true, false) => LossKind::Ends,
                    (true, true) => LossKind::MayEnd,
                };
                Some(Loss { local, path, kind })
            }
            Step::Replace {
                old,
                type_id,
                guard,
            } if guard.is_none_or(|place| state.live[place]) => {
                let mut held = Vec::new();
                owners.places_of(*type_id, &mut Vec::new(), &mut held)?;
                let (local, path) = match old {
                    Replaced::Through(local) | Replaced::Pointee(local) => (*local, Vec::new()),
                    Replaced::At(local, path) => (*local, leading_fields(path)),
                };
                held.iter()
                    .any(|(_, release)| *release == Release::Itself)
                    .then_some(Loss {
                        local,
                        path,
                        kind: LossKind::Replaced,
                    })
            }
            Step::Empty { emptied, guard } if guard.is_none_or(|place| state.live[place]) => {
                Some(Loss {
                    local: emptied.base,
                    path: leading_fields(&emptied.path),
                    kind: LossKind::Emptied,
                })
            }
            _ => None,
        })
    }

    /// Whether `instr` makes a shell, entry or container that holds nothing.
    fn is_empty_value(&self, instr: &LoweredInstr) -> bool {
        let is_itself = instr.result.is_some_and(|result| {
            self.all(result)
                .any(|place| self.places[place].release == Release::Itself)
        });
        !is_itself
            && match &instr.kind {
                LoweredInstrKind::ConstructOptional { value, .. }
                | LoweredInstrKind::ConstructError { value, .. }
                | LoweredInstrKind::ConstructEntry { payload: value, .. } => value.is_none(),
                LoweredInstrKind::ConstructLinear { elements, .. } => elements.is_empty(),
                LoweredInstrKind::ConstructSet { members, .. } => members.is_empty(),
                LoweredInstrKind::ConstructMap { entries, .. } => entries.is_empty(),
                _ => false,
            }
    }

    fn store_field(
        &self,
        base: &LoweredLocalId,
        path: &[LoweredPlaceProj],
        field: &str,
        value: &LoweredLocalId,
        steps: &mut Steps,
    ) {
        let mut place = path.to_vec();
        place.push(LoweredPlaceProj::Field(field.to_string()));
        let fields = field_path(&place);
        let targets = fields
            .as_ref()
            .map(|fields| self.under(*base, fields))
            .unwrap_or_default();
        if !targets.is_empty() {
            steps
                .before
                .extend(targets.iter().rev().copied().map(Step::Release));
            self.moved(self.all(*value).collect(), targets, &mut steps.after);
            return;
        }
        let holder = fields.and_then(|fields| {
            self.all(*base)
                .find(|place| fields.starts_with(&self.places[*place].path))
        });
        if let Some(type_id) = self.owners.get(value) {
            steps.before.push(Step::Replace {
                old: Replaced::At(*base, place),
                type_id: *type_id,
                guard: holder,
            });
        }
        steps.after.extend(self.all(*value).map(Step::Kill));
        steps.after.extend(holder.map(Step::Make));
    }

    /// The places that hold nothing on one edge out of `block`.
    fn emptied(
        &self,
        routine: &LoweredRoutine,
        block: &LoweredBlock,
        next: LoweredBlockId,
    ) -> Vec<usize> {
        let (condition, then_block, else_block) = match &block.terminator {
            Some(LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            }) => (condition, then_block, else_block),
            Some(LoweredTerminator::Switch {
                scrutinee,
                cases,
                default,
            }) => return self.without_payload(*scrutinee, cases, *default, next),
            _ => return Vec::new(),
        };
        if then_block == else_block {
            return Vec::new();
        }
        let test = block
            .instructions
            .iter()
            .rev()
            .filter_map(|id| routine.instructions.get(*id))
            .find(|instr| instr.result == Some(*condition));
        let (local, empty) = match test.map(|instr| &instr.kind) {
            Some(LoweredInstrKind::CheckRecoverable { operand }) => {
                let (success, error) = self.carriers.get(operand).copied().unwrap_or_default();
                (
                    *operand,
                    if next == *then_block {
                        !error
                    } else {
                        !success
                    },
                )
            }
            Some(LoweredInstrKind::OptionalHasValue { operand })
                if self.tested.contains_key(operand) =>
            {
                return match next == *else_block {
                    true => self.tested_places(*operand),
                    false => Vec::new(),
                };
            }
            Some(LoweredInstrKind::OptionalHasValue { operand }) => (
                *operand,
                next == *else_block
                    && routine
                        .locals
                        .get(*operand)
                        .is_some_and(|local| local.name.is_none()),
            ),
            _ => return Vec::new(),
        };
        if empty {
            self.all(local).collect()
        } else {
            Vec::new()
        }
    }

    /// The places that a branch finds empty when its test of `operand` fails.
    fn tested_places(&self, operand: LoweredLocalId) -> Vec<usize> {
        self.tested
            .get(&operand)
            .filter(|origin| !origin.lent)
            .map(|origin| self.under(origin.owner, &origin.fields))
            .unwrap_or_default()
    }

    /// The places of the entry `scrutinee` when no variant that leads to
    /// `next` has a tracked payload.
    fn without_payload(
        &self,
        scrutinee: LoweredLocalId,
        cases: &[(LoweredSwitchCase, LoweredBlockId)],
        default: Option<LoweredBlockId>,
        next: LoweredBlockId,
    ) -> Vec<usize> {
        let Some(owning) = self.payloads.get(&scrutinee) else {
            return Vec::new();
        };
        let variant = |case: &LoweredSwitchCase| match case {
            LoweredSwitchCase::EntryVariant { variant, .. } => Some(variant.clone()),
            _ => None,
        };
        let leads = cases
            .iter()
            .filter(|(_, target)| *target == next)
            .any(|(case, _)| variant(case).is_none_or(|variant| owning.contains(&variant)));
        let named: BTreeSet<_> = cases.iter().filter_map(|(case, _)| variant(case)).collect();
        if leads || default == Some(next) && !owning.is_subset(&named) {
            return Vec::new();
        }
        let mut places = self.tested_places(scrutinee);
        places.retain(|place| self.places[*place].release == Release::Payload);
        places
    }

    /// The state at the start of each reachable block.
    fn solve(&self, routine: &LoweredRoutine) -> Vec<Option<State>> {
        let mut states: Vec<Option<State>> = vec![None; routine.blocks.len()];
        let mut entry = State::empty(self.places.len());
        for param in &routine.params {
            for place in self.all(*param) {
                entry.apply(&Step::Make(place));
            }
        }
        states[routine.entry_block.0] = Some(entry);
        let mut work = vec![routine.entry_block];
        while let Some(id) = work.pop() {
            let (Some(block), Some(mut state)) = (routine.blocks.get(id), states[id.0].clone())
            else {
                continue;
            };
            for instr in block
                .instructions
                .iter()
                .filter_map(|id| routine.instructions.get(*id))
            {
                for step in self.steps(routine, instr).after {
                    state.apply(&step);
                }
            }
            for next in successors(block) {
                if self.tracked == Tracked::Linear && !leads_on(routine, block, next) {
                    continue;
                }
                let mut out = state.clone();
                for place in self.emptied(routine, block, next) {
                    out.apply(&Step::Kill(place));
                }
                let changed = match &mut states[next.0] {
                    Some(known) => known.join(&out),
                    slot => {
                        *slot = Some(out);
                        true
                    }
                };
                if changed {
                    work.push(next);
                }
            }
        }
        states
    }

    /// The places whose release depends on the path taken at run time.
    fn flagged(&self, routine: &LoweredRoutine, states: &[Option<State>]) -> BTreeSet<usize> {
        let mut flagged = BTreeSet::new();
        let mut copies = Vec::new();
        for block in routine.blocks.iter() {
            let Some(mut state) = states[block.id.0].clone() else {
                continue;
            };
            for instr in block
                .instructions
                .iter()
                .filter_map(|id| routine.instructions.get(*id))
            {
                let steps = self.steps(routine, instr);
                for step in steps.before.iter().chain(&steps.after) {
                    match step {
                        Step::Release(place)
                        | Step::Replace {
                            guard: Some(place), ..
                        }
                        | Step::Empty {
                            guard: Some(place), ..
                        } if state.unsure(*place) => {
                            flagged.insert(*place);
                        }
                        Step::Copy { from, to } if state.unsure(*from) => {
                            copies.push((*from, *to));
                        }
                        _ => {}
                    }
                    state.apply(step);
                }
            }
        }
        loop {
            let before = flagged.len();
            for (from, to) in &copies {
                if flagged.contains(to) {
                    flagged.insert(*from);
                }
            }
            if flagged.len() == before {
                return flagged;
            }
        }
    }
}

fn field_path(path: &[LoweredPlaceProj]) -> Option<Vec<String>> {
    path.iter()
        .map(|step| step.field_name().map(str::to_string))
        .collect()
}

/// Whether `block` can go on to `next`, which the end of a `loop (true)` cannot.
fn leads_on(routine: &LoweredRoutine, block: &LoweredBlock, next: LoweredBlockId) -> bool {
    let is_head = routine
        .loop_headers
        .iter()
        .any(|(_, header)| *header == block.id);
    let Some(LoweredTerminator::Branch {
        condition,
        then_block,
        ..
    }) = &block.terminator
    else {
        return true;
    };
    let always = block
        .instructions
        .iter()
        .filter_map(|id| routine.instructions.get(*id))
        .any(|instr| {
            instr.result == Some(*condition)
                && matches!(
                    instr.kind,
                    LoweredInstrKind::Const(LoweredOperand::Bool(true))
                )
        });
    !is_head || !always || next == *then_block
}

fn successors(block: &LoweredBlock) -> Vec<LoweredBlockId> {
    match &block.terminator {
        Some(LoweredTerminator::Jump { target }) => vec![*target],
        Some(LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        }) => vec![*then_block, *else_block],
        Some(LoweredTerminator::Switch { cases, default, .. }) => cases
            .iter()
            .map(|(_, target)| *target)
            .chain(*default)
            .collect(),
        _ => Vec::new(),
    }
}

/// Appends the rewritten code of one routine.
struct Writer<'w, 'a> {
    inserter: &'w mut Inserter<'a>,
    routine: LoweredRoutine,
    block: LoweredBlockId,
    code: Vec<LoweredInstrId>,
    /// The run-time flag of each place whose state the path decides.
    flags: BTreeMap<usize, LoweredLocalId>,
}

impl Writer<'_, '_> {
    fn local(&mut self, type_id: LoweredTypeId) -> LoweredLocalId {
        let id = LoweredLocalId(self.routine.locals.len());
        self.routine.locals.push(LoweredLocal {
            id,
            type_id: Some(type_id),
            name: None,
        })
    }

    fn push(&mut self, result: Option<LoweredLocalId>, kind: LoweredInstrKind) {
        let id = LoweredInstrId(self.routine.instructions.len());
        self.routine
            .instructions
            .push(LoweredInstr { id, result, kind });
        self.code.push(id);
    }

    fn value(&mut self, type_id: LoweredTypeId, kind: LoweredInstrKind) -> LoweredLocalId {
        let local = self.local(type_id);
        self.push(Some(local), kind);
        local
    }

    fn store_flag(&mut self, flag: LoweredLocalId, live: bool) {
        let value = self.value(
            self.inserter.bool_type,
            LoweredInstrKind::Const(LoweredOperand::Bool(live)),
        );
        self.push(None, LoweredInstrKind::StoreLocal { local: flag, value });
    }

    fn new_block(&mut self) -> LoweredBlockId {
        let id = LoweredBlockId(self.routine.blocks.len());
        self.routine.blocks.push(LoweredBlock {
            id,
            instructions: Vec::new(),
            terminator: None,
        })
    }

    fn finish_block(&mut self, terminator: Option<LoweredTerminator>) {
        let instructions = std::mem::take(&mut self.code);
        if let Some(block) = self.routine.blocks.get_mut(self.block) {
            block.instructions = instructions;
            block.terminator = terminator;
        }
    }

    /// Ends the block with a branch and continues in the `then` block.
    fn branch(&mut self, condition: LoweredLocalId) -> (LoweredBlockId, LoweredBlockId) {
        let (then_block, else_block) = (self.new_block(), self.new_block());
        self.finish_block(Some(LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        }));
        self.block = then_block;
        (then_block, else_block)
    }

    fn step(&mut self, flow: &Flow, state: &mut State, step: &Step) -> Result<(), LoweringError> {
        let guard = match step {
            Step::Release(place) => Some(*place),
            Step::Replace { guard, .. } | Step::Empty { guard, .. } => *guard,
            _ => None,
        };
        if matches!(
            step,
            Step::Release(_) | Step::Replace { .. } | Step::Empty { .. }
        ) {
            if guard.is_some_and(|place| !state.live[place]) {
                return Ok(());
            }
            let flag = guard
                .filter(|place| state.unsure(*place))
                .and_then(|place| self.flags.get(&place).copied());
            let after = flag.map(|flag| {
                let condition = self.value(
                    self.inserter.bool_type,
                    LoweredInstrKind::LoadLocal { local: flag },
                );
                self.branch(condition).1
            });
            match step {
                Step::Release(place) => self.release_place(flow, &flow.places[*place])?,
                Step::Replace { old, type_id, .. } => self.release_replaced(old, *type_id)?,
                Step::Empty { emptied, .. } => self.release_emptied(emptied)?,
                _ => {}
            }
            if let Some(after) = after {
                self.finish_block(Some(LoweredTerminator::Jump { target: after }));
                self.block = after;
            }
            return Ok(());
        }
        match *step {
            Step::Make(place) => {
                if let Some(flag) = self.flags.get(&place).copied() {
                    if state.dead[place] {
                        self.store_flag(flag, true);
                    }
                }
            }
            Step::Kill(place) => {
                if let Some(flag) = self.flags.get(&place).copied() {
                    if state.live[place] {
                        self.store_flag(flag, false);
                    }
                }
            }
            Step::Copy { from, to } => {
                if let Some(flag) = self.flags.get(&to).copied() {
                    match self.flags.get(&from).copied() {
                        Some(value) if state.unsure(from) => {
                            self.push(None, LoweredInstrKind::StoreLocal { local: flag, value });
                        }
                        _ => self.store_flag(flag, state.live[from]),
                    }
                }
            }
            Step::Release(_) | Step::Replace { .. } | Step::Empty { .. } => {}
        }
        state.apply(step);
        Ok(())
    }

    fn release_replaced(
        &mut self,
        old: &Replaced,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        let value = self.value(
            type_id,
            match old {
                Replaced::Through(local) => LoweredInstrKind::LoadLocal { local: *local },
                Replaced::At(base, path) => LoweredInstrKind::ReadPlace {
                    base: *base,
                    path: path.clone(),
                },
                Replaced::Pointee(pointer) => LoweredInstrKind::DerefPointer {
                    pointer: *pointer,
                    consuming: false,
                },
            },
        );
        self.release_value(value, type_id)
    }

    /// Releases what a container is about to lose, looking at it in place.
    fn release_emptied(&mut self, emptied: &Emptied) -> Result<(), LoweringError> {
        let mut container = emptied.base;
        if !emptied.path.is_empty() {
            let view = self.inserter.table.intern(LoweredType::Borrowed {
                inner: emptied.type_id,
                mutable: false,
            });
            container = self.value(
                view,
                LoweredInstrKind::ConstructBorrow {
                    type_id: view,
                    owner: emptied.base,
                    path: emptied.path.clone(),
                    mutable: false,
                },
            );
        }
        let mut held = Vec::new();
        self.inserter
            .owners()
            .places_of(emptied.type_id, &mut Vec::new(), &mut held)?;
        for (_, release) in held {
            if let Release::Each(form) = release {
                self.release_each(container, emptied.type_id, form, emptied.start)?;
            }
        }
        Ok(())
    }

    fn release_place(&mut self, flow: &Flow, place: &Place) -> Result<(), LoweringError> {
        let Some(type_id) = flow.owners.get(&place.local).copied() else {
            return Ok(());
        };
        if place.release == Release::Carrier {
            let error = flow.errors.get(&place.local).copied();
            return self.release_carrier(place.local, type_id, error);
        }
        self.release_at(place.local, type_id, &place.path, place.release)
    }

    /// Releases every place of a value that is live as a whole.
    fn release_value(
        &mut self,
        value: LoweredLocalId,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        let mut found = Vec::new();
        self.inserter
            .owners()
            .places_of(type_id, &mut Vec::new(), &mut found)?;
        for (path, release) in found.into_iter().rev() {
            self.release_at(value, type_id, &path, release)?;
        }
        Ok(())
    }

    fn release_at(
        &mut self,
        base: LoweredLocalId,
        type_id: LoweredTypeId,
        path: &[String],
        release: Release,
    ) -> Result<(), LoweringError> {
        let (mut value, mut type_id) = (base, type_id);
        for field in path {
            let mut holder = self.inserter.resolve(type_id);
            while let Some(LoweredType::Owned { inner }) = self.inserter.table.get(holder) {
                holder = self.inserter.resolve(*inner);
            }
            let field_type = match self.inserter.table.get(holder) {
                Some(LoweredType::Record { fields, .. }) => fields.get(field).copied(),
                _ => None,
            }
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Internal,
                    format!("finalizer path field '.{field}' is not a record field"),
                )
            })?;
            value = self.value(
                field_type,
                LoweredInstrKind::FieldAccess {
                    base: value,
                    field: field.clone(),
                },
            );
            type_id = field_type;
        }
        while let Some(LoweredType::Owned { inner }) =
            self.inserter.table.get(self.inserter.resolve(type_id))
        {
            type_id = *inner;
            value = self.value(type_id, LoweredInstrKind::ConsumeOwned { value });
        }
        let resolved = self.inserter.resolve(type_id);
        match release {
            Release::Itself => {
                let callee = self.inserter.finalizer(resolved)?;
                self.push(
                    None,
                    LoweredInstrKind::Call {
                        callee,
                        args: vec![value],
                        error_type: None,
                    },
                );
            }
            Release::Each(form) => self.release_each(value, resolved, form, None)?,
            Release::Pointer => {
                if let Some(LoweredType::Pointer { target, .. }) = self.inserter.table.get(resolved)
                {
                    let target = *target;
                    let pointee = self.value(
                        target,
                        LoweredInstrKind::DerefPointer {
                            pointer: value,
                            consuming: true,
                        },
                    );
                    self.call_releaser(pointee, target)?;
                }
            }
            Release::Payload => self.release_payload(value, resolved)?,
            Release::Messages => self.release_messages(value, resolved)?,
            Release::Carrier => {}
        }
        Ok(())
    }

    /// Releases `value` in a routine of its own.
    fn call_releaser(
        &mut self,
        value: LoweredLocalId,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        let unit = self.routine.source_unit_id;
        let callee = self.inserter.element_releaser(type_id, unit)?;
        self.push(
            None,
            LoweredInstrKind::Call {
                callee,
                args: vec![value],
                error_type: None,
            },
        );
        Ok(())
    }

    /// Releases the payload of the variant that `entry` holds.
    fn release_payload(
        &mut self,
        entry: LoweredLocalId,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        let Some(LoweredType::Entry { variants, .. }) = self.inserter.table.get(type_id) else {
            return Ok(());
        };
        let owning: Vec<(String, LoweredTypeId)> = variants
            .iter()
            .filter_map(|(variant, payload)| Some((variant.clone(), (*payload)?)))
            .filter(|(_, payload)| self.inserter.owns(*payload))
            .collect();
        let after = self.new_block();
        let mut cases = Vec::new();
        let mut arms = Vec::new();
        for (variant, type_id) in owning {
            let (payload, block) = (self.local(type_id), self.new_block());
            cases.push((
                LoweredSwitchCase::EntryVariant {
                    variant,
                    payload_binding: Some(payload),
                },
                block,
            ));
            arms.push((block, payload, type_id));
        }
        self.finish_block(Some(LoweredTerminator::Switch {
            scrutinee: entry,
            cases,
            default: Some(after),
        }));
        for (block, payload, type_id) in arms {
            self.block = block;
            self.call_releaser(payload, type_id)?;
            self.finish_block(Some(LoweredTerminator::Jump { target: after }));
        }
        self.block = after;
        Ok(())
    }

    /// Takes every message out of `channel` and releases it.
    fn release_messages(
        &mut self,
        channel: LoweredLocalId,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        let element = match self.inserter.table.get(type_id) {
            Some(
                LoweredType::Channel { element_type }
                | LoweredType::ChannelReceiver { element_type },
            ) => *element_type,
            _ => return Ok(()),
        };
        let received_type = self
            .inserter
            .table
            .intern(LoweredType::Optional { inner: element });
        let take_block = self.new_block();
        self.finish_block(Some(LoweredTerminator::Jump { target: take_block }));
        self.block = take_block;
        let received = self.value(
            received_type,
            LoweredInstrKind::ChannelTryReceive { channel },
        );
        let found = self.value(
            self.inserter.bool_type,
            LoweredInstrKind::OptionalHasValue { operand: received },
        );
        let (_, done_block) = self.branch(found);
        let message = self.value(element, LoweredInstrKind::UnwrapShell { operand: received });
        self.release_value(message, element)?;
        self.finish_block(Some(LoweredTerminator::Jump { target: take_block }));
        self.block = done_block;
        Ok(())
    }

    fn release_each(
        &mut self,
        container: LoweredLocalId,
        type_id: LoweredTypeId,
        form: FinalizeEachForm,
        start: Option<LoweredLocalId>,
    ) -> Result<(), LoweringError> {
        let (element, second) = match self.inserter.table.get(type_id) {
            Some(
                LoweredType::Vector { element_type }
                | LoweredType::Sequence { element_type }
                | LoweredType::Array { element_type, .. },
            ) => (Some(*element_type), None),
            Some(LoweredType::Set { member_types }) => (member_types.first().copied(), None),
            Some(LoweredType::Optional { inner }) => (Some(*inner), None),
            Some(LoweredType::Error { inner }) => (*inner, None),
            Some(LoweredType::Map {
                key_type,
                value_type,
            }) => match form {
                FinalizeEachForm::MapKeyValue => (Some(*key_type), Some(*value_type)),
                FinalizeEachForm::MapKey => (Some(*key_type), None),
                _ => (Some(*value_type), None),
            },
            _ => (None, None),
        };
        let Some(element) = element else {
            return Ok(());
        };
        let unit = self.routine.source_unit_id;
        let callee = self.inserter.element_releaser(element, unit)?;
        let secondary_callee = second
            .map(|second| self.inserter.element_releaser(second, unit))
            .transpose()?;
        self.push(
            None,
            LoweredInstrKind::FinalizeEach {
                container,
                start,
                callee,
                secondary_callee,
                form,
            },
        );
        Ok(())
    }

    /// Releases the side that a recoverable result carries.
    fn release_carrier(
        &mut self,
        carrier: LoweredLocalId,
        success: LoweredTypeId,
        error: Option<LoweredTypeId>,
    ) -> Result<(), LoweringError> {
        let failed = self.value(
            self.inserter.bool_type,
            LoweredInstrKind::CheckRecoverable { operand: carrier },
        );
        let (_, success_block) = self.branch(failed);
        let after = self.new_block();
        if let Some(error) = error.filter(|error| self.inserter.owns(*error)) {
            let value = self.value(
                error,
                LoweredInstrKind::ExtractRecoverableError { operand: carrier },
            );
            self.release_value(value, error)?;
        }
        self.finish_block(Some(LoweredTerminator::Jump { target: after }));
        self.block = success_block;
        if self.inserter.owns(success) {
            let value = self.value(
                success,
                LoweredInstrKind::UnwrapRecoverable { operand: carrier },
            );
            self.release_value(value, success)?;
        }
        self.finish_block(Some(LoweredTerminator::Jump { target: after }));
        self.block = after;
        Ok(())
    }
}
