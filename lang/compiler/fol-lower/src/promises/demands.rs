//! What each instruction can do that a promise rules out.

use super::{flow::Flow, Checker};
use crate::{
    control::{
        ContainerMutateOp, LoweredBinaryOp, LoweredInstr, LoweredInstrKind, LoweredLinearKind,
        LoweredOperand, LoweredPlaceProj, LoweredRoutine, LoweredSwitchCase, LoweredTerminator,
        LoweredUnaryOp, RelationOp, SourcePlace,
    },
    ids::{LoweredBlockId, LoweredLocalId, LoweredRoutineId, LoweredTypeId},
    opt::{fold_binary, fold_unary},
    types::{LoweredBuiltinType, LoweredType},
    LoweredGlobalInit,
};
use fol_intrinsics::{
    intrinsic_by_id, intrinsic_demands, intrinsic_effect, IntrinsicEffect, IntrinsicId,
};
use fol_parser::ast::Promise;
use std::collections::BTreeSet;

/// What an instruction does besides its result, each in words that follow "it".
#[derive(Debug, Default)]
pub(super) struct Demands {
    fault: Option<String>,
    memory: Option<String>,
    outside: Option<String>,
    /// The routines that it runs.
    pub(super) calls: Vec<LoweredRoutineId>,
}

impl Demands {
    /// Nothing that a promise rules out.
    fn none() -> Self {
        Self::default()
    }

    /// Something of which nothing is known.
    fn unknown(what: impl Into<String>) -> Self {
        let what = what.into();
        Self {
            fault: Some(what.clone()),
            memory: Some(what.clone()),
            outside: Some(what),
            calls: Vec::new(),
        }
    }

    fn fault(mut self, what: impl Into<Option<String>>) -> Self {
        self.fault = self.fault.or(what.into());
        self
    }

    fn memory(mut self, what: impl Into<Option<String>>) -> Self {
        self.memory = self.memory.or(what.into());
        self
    }

    fn outside(mut self, what: impl Into<Option<String>>) -> Self {
        self.outside = self.outside.or(what.into());
        self
    }

    fn calls(mut self, routines: impl IntoIterator<Item = LoweredRoutineId>) -> Self {
        self.calls.extend(routines);
        self
    }

    /// What breaks `promise`.
    pub(super) fn of(&self, promise: Promise) -> Option<String> {
        match promise {
            Promise::NoPanic => self.fault.clone(),
            Promise::NoAlloc => self.memory.clone(),
            Promise::NoIo => self.outside.clone(),
        }
    }
}

fn says(what: &str) -> Option<String> {
    Some(what.to_string())
}

/// Whether a proof that a routine ends without a fault looks at the faults of
/// this instruction. The model of a vector has no room to run out of, and a
/// routine value can be a routine that reserves some.
pub(super) fn is_covered_by_proofs(kind: &LoweredInstrKind) -> bool {
    !matches!(
        kind,
        LoweredInstrKind::ContainerMutate {
            op: ContainerMutateOp::VecReserve,
            ..
        } | LoweredInstrKind::CallIndirect { .. }
    )
}

impl Checker<'_> {
    pub(super) fn instr_demands(
        &self,
        routine: &LoweredRoutine,
        flow: &Flow<'_>,
        block: LoweredBlockId,
        instr: &LoweredInstr,
    ) -> Demands {
        use LoweredInstrKind as K;
        let is_safe = routine.proven_safe_instrs.contains_key(&instr.id);
        let none = Demands::none;
        let type_of = |local: LoweredLocalId| routine.locals.get(local).and_then(|l| l.type_id);
        let copied = || {
            instr
                .result
                .and_then(|result| self.copy(routine, result, false))
        };
        let passed = |values: &[LoweredLocalId]| {
            let mut values = values.iter();
            values.find_map(|value| self.copy(routine, *value, true))
        };
        let way =
            |base, path: &[LoweredPlaceProj]| self.follow_place(flow, type_of(base), path, is_safe);

        match &instr.kind {
            K::Const(operand) => match operand {
                LoweredOperand::Local(local) => none().memory(passed(&[*local])),
                LoweredOperand::Global(_) => none().memory(copied()),
                LoweredOperand::Int(_)
                | LoweredOperand::UInt(_)
                | LoweredOperand::Float(_)
                | LoweredOperand::Bool(_)
                | LoweredOperand::Char(_)
                | LoweredOperand::Str(_)
                | LoweredOperand::Nil => none(),
            },
            K::LoadGlobal { .. } | K::ReadBorrow { .. } | K::DerefPointer { .. } => {
                none().memory(copied())
            }
            K::LoadLocal { local } | K::ConsumeOwned { value: local } => {
                none().memory(passed(&[*local]))
            }
            K::CloneLocal { local } => none().memory(self.copy(routine, *local, false)),
            K::StoreLocal { value, .. }
            | K::StoreGlobal { value, .. }
            | K::StoreDeref { value, .. } => none().memory(passed(&[*value])),

            K::CheckRecoverable { .. }
            | K::DropLocal { .. }
            | K::OptionalHasValue { .. }
            | K::LengthOf { .. }
            | K::TypeNameOf { .. }
            | K::SizeOfValue { .. }
            | K::WeakDowngrade { .. }
            | K::WeakUpgrade { .. }
            | K::GiveBackBorrow { .. }
            | K::Cast { .. }
            | K::RoutineRef { .. } => none(),

            K::UnwrapRecoverable { operand } => {
                let is_error = flow.tested(block, *operand) != Some(false);
                let what = is_error.then(|| "can take the value of a failed call".to_string());
                none().fault(what).memory(copied())
            }
            K::ExtractRecoverableError { operand } => {
                let is_value = flow.tested(block, *operand) != Some(true);
                let what = is_value.then(|| "can take the error of a call that worked".to_string());
                none().fault(what).memory(copied())
            }
            K::UnwrapShell { operand } => {
                let is_optional = type_of(*operand).is_some_and(|id| {
                    matches!(self.peeled(id), Some(LoweredType::Optional { .. }))
                });
                let is_full = is_optional && flow.tested(block, *operand) == Some(true);
                let what = (!is_full).then(|| "can unwrap an empty shell".to_string());
                none().fault(what).memory(copied())
            }

            K::StoreField {
                base, path, value, ..
            } => none().fault(way(*base, path).0).memory(passed(&[*value])),
            K::StoreIndex {
                base,
                path,
                index,
                value,
            } => {
                let (fault, container) = way(*base, path);
                none()
                    .fault(fault)
                    .fault(self.index_fault(flow, container, *index, is_safe))
                    .memory(passed(&[*value]))
            }
            K::ReadPlace { base, path } => none().fault(way(*base, path).0).memory(copied()),
            K::LengthOfPlace { base, path } => none().fault(way(*base, path).0),
            K::ConstructBorrow { owner, path, .. } => none().fault(way(*owner, path).0),
            K::ContainerMutate {
                base,
                path,
                op,
                args,
            } => {
                let (fault, memory) = container_demands(*op);
                let count = self.fixed(flow, args.first().copied());
                let is_short = *op == ContainerMutateOp::VecTruncate
                    && matches!(count, Some(LoweredOperand::Int(0..)));
                let fault = fault.filter(|_| !is_short);
                let (missed, container) = way(*base, path);
                let dropping = container.filter(|_| drops_items(*op));
                let dropped = |promise| {
                    let id = self.peeled_id(dropping?);
                    self.release(id, promise, &mut Vec::new(), &mut BTreeSet::new())
                };
                none()
                    .fault(missed)
                    .fault(fault)
                    .fault(dropped(Promise::NoPanic))
                    .memory(memory)
                    .memory(copied())
                    .memory(dropped(Promise::NoAlloc))
                    .outside(dropped(Promise::NoIo))
            }

            K::Call { callee, args, .. } => none().memory(passed(args)).calls([*callee]),
            K::FinalizeEach {
                callee,
                secondary_callee,
                ..
            } => none().calls([*callee]).calls(*secondary_callee),
            K::ForeignCall(call) => {
                Demands::unknown(format!("calls the C function `{}`", call.symbol))
            }
            K::CallIndirect { .. } => {
                Demands::unknown("calls a routine value, which cannot be followed")
            }
            K::ConstraintCall { receiver, .. } => Demands::unknown(format!(
                "calls `{}` of a type that is not known here",
                receiver.method
            )),
            K::SpawnCall { callee, .. } | K::AsyncCall { callee, .. } => {
                Demands::unknown("starts a task").calls([*callee])
            }
            K::AwaitEventual { .. } => Demands::unknown("waits for a task"),
            K::ProcessorYield => none().outside(says("gives up the processor")),

            K::InitChannel { .. }
            | K::ChannelSender { .. }
            | K::ChannelReceiver { .. }
            | K::ChannelSend { .. }
            | K::ChannelReceiveOptional { .. }
            | K::ChannelTryReceive { .. }
            | K::ChannelIsClosed { .. } => none()
                .fault(says("uses a channel"))
                .memory(says("uses a channel")),
            K::MutexLock { .. } | K::MutexUnlock { .. } | K::StoreMutexValue { .. } => none()
                .fault(says("uses a mutex"))
                .memory(says("uses a mutex")),

            K::IntrinsicCall { intrinsic, args }
            | K::RuntimeHook {
                intrinsic, args, ..
            } => self.intrinsic_demands(routine, flow, *intrinsic, args),

            K::ConstructRecord { fields, .. } => {
                let fields: Vec<_> = fields.iter().map(|(_, value)| *value).collect();
                none().memory(passed(&fields))
            }
            K::ConstructEntry { payload: value, .. }
            | K::ConstructOptional { value, .. }
            | K::ConstructError { value, .. } => none().memory(value.and_then(|v| passed(&[v]))),
            K::ConstructLinear { kind, elements, .. } => none().memory(match kind {
                LoweredLinearKind::Array => passed(elements),
                LoweredLinearKind::Vector => says("builds a vector"),
                LoweredLinearKind::Sequence => says("builds a sequence"),
            }),
            K::ConstructSet { .. } => none().memory(says("builds a set")),
            K::ConstructMap { .. } => none().memory(says("builds a map")),
            K::ConstructRelation { .. } => none().memory(says("builds a relation")),
            K::ConstructOwned { .. } | K::ConstructPointer { .. } => {
                none().memory(says("puts a value on the heap"))
            }
            K::RelationOp { op, .. } => match op {
                RelationOp::Has | RelationOp::Len => none(),
                RelationOp::Add | RelationOp::Remove => none().memory(says("changes a relation")),
            },
            K::Query(_) => Demands::unknown("asks a relation"),
            K::ClosureRef { env, .. } => {
                let keeps = !env.is_empty();
                none().memory(keeps.then(|| "builds a closure that keeps values".to_string()))
            }

            K::FieldAccess { .. } => none().memory(copied()),
            K::IndexAccess { container, index } => none()
                .fault(self.index_fault(flow, type_of(*container), *index, is_safe))
                .memory(copied()),
            K::SliceAccess { .. } => none()
                .fault(says("can slice past the end"))
                .memory(says("copies a slice")),
            K::BinaryOp { op, left, right } => {
                let demands =
                    self.binary_demands(flow, type_of(*left), instr.result, *op, [*left, *right]);
                match is_safe {
                    true => none().memory(demands.memory),
                    false => demands,
                }
            }
            K::UnaryOp { op, operand } => {
                let is_int = type_of(*operand).is_some_and(|id| {
                    !matches!(
                        self.peeled(id),
                        Some(LoweredType::Builtin(LoweredBuiltinType::Float(_)))
                    )
                });
                let can_overflow = *op == LoweredUnaryOp::Neg
                    && is_int
                    && self.fixed(flow, instr.result).is_none();
                none().fault(can_overflow.then(|| "can overflow in a negation".to_string()))
            }
        }
    }

    pub(super) fn terminator_demands(
        &self,
        routine: &LoweredRoutine,
        terminator: &LoweredTerminator,
    ) -> (Demands, Option<SourcePlace>) {
        match terminator {
            LoweredTerminator::Jump { .. }
            | LoweredTerminator::Branch { .. }
            | LoweredTerminator::Unreachable => (Demands::none(), None),
            // Each arm can get a copy of the payload that it names.
            LoweredTerminator::Switch { cases, .. } => {
                let copy = cases.iter().find_map(|(case, _)| match case {
                    LoweredSwitchCase::EntryVariant {
                        payload_binding, ..
                    } => self.copy(routine, (*payload_binding)?, false),
                    LoweredSwitchCase::Int(_) => None,
                });
                (Demands::none().memory(copy), None)
            }
            LoweredTerminator::Return { value } | LoweredTerminator::Report { value } => {
                let copy = value.and_then(|value| self.copy(routine, value, true));
                (Demands::none().memory(copy), None)
            }
            LoweredTerminator::Panic { place, .. } => {
                (Demands::none().fault(says("panics")), place.clone())
            }
        }
    }

    /// What breaks `promise` when the values of the routine's locals end. A
    /// mutex is on the heap, and each use of it looks whether it is locked.
    pub(super) fn release_demand(
        &self,
        routine: &LoweredRoutine,
        promise: Promise,
    ) -> Option<String> {
        if promise != Promise::NoIo && !routine.mutex_params.is_empty() {
            return says("uses a mutex");
        }
        let mut done = BTreeSet::new();
        let mut types = routine.locals.iter().filter_map(|local| local.type_id);
        types.find_map(|id| self.release(id, promise, &mut Vec::new(), &mut done))
    }

    fn release(
        &self,
        id: LoweredTypeId,
        promise: Promise,
        open: &mut Vec<LoweredTypeId>,
        done: &mut BTreeSet<LoweredTypeId>,
    ) -> Option<String> {
        let id = self.resolve(id);
        let table = self.workspace.type_table();
        if open.contains(&id) {
            let what = || {
                format!(
                    "can take memory to release a deep `{}`",
                    table.render_type(id)
                )
            };
            return (promise == Promise::NoAlloc).then(what);
        }
        if !done.insert(id) {
            return None;
        }
        let demands = match table.get(id)? {
            LoweredType::Builtin(_)
            | LoweredType::Borrowed { .. }
            | LoweredType::ForeignRecord { .. } => return None,
            LoweredType::Routine(_) => {
                return (promise == Promise::NoAlloc)
                    .then(|| "can release what a routine value keeps".to_string())
            }
            LoweredType::ForeignHandle { .. }
            | LoweredType::GenericParameter { .. }
            | LoweredType::Named { .. } => {
                Demands::unknown(format!("can release a `{}`", table.render_type(id)))
            }
            LoweredType::Channel { .. }
            | LoweredType::ChannelSender { .. }
            | LoweredType::ChannelReceiver { .. }
            | LoweredType::Eventual { .. } => {
                let what = format!("can release a `{}`", table.render_type(id));
                Demands::none().fault(what.clone()).memory(what)
            }
            LoweredType::Owned { .. }
            | LoweredType::Pointer { .. }
            | LoweredType::Array { .. }
            | LoweredType::Vector { .. }
            | LoweredType::Sequence { .. }
            | LoweredType::Set { .. }
            | LoweredType::Map { .. }
            | LoweredType::Relation { .. }
            | LoweredType::Optional { .. }
            | LoweredType::Error { .. }
            | LoweredType::Record { .. }
            | LoweredType::Entry { .. } => Demands::none(),
        };
        demands.of(promise).or_else(|| {
            open.push(id);
            let mut parts = table.parts(id).into_iter();
            let found = parts.find_map(|part| self.release(part, promise, open, done));
            open.pop();
            found
        })
    }

    fn resolve(&self, id: LoweredTypeId) -> LoweredTypeId {
        self.named.get(&id).copied().unwrap_or(id)
    }

    /// The type behind borrows and owners.
    pub(super) fn peeled_id(&self, mut id: LoweredTypeId) -> LoweredTypeId {
        let table = self.workspace.type_table();
        while let Some(LoweredType::Borrowed { inner, .. } | LoweredType::Owned { inner }) =
            table.get(self.resolve(id))
        {
            id = *inner;
        }
        self.resolve(id)
    }

    fn peeled(&self, id: LoweredTypeId) -> Option<&LoweredType> {
        self.workspace.type_table().get(self.peeled_id(id))
    }

    /// Whether `visit` holds for `id` or for a part of it. The parts of a type
    /// are looked at when `visit` does not decide.
    fn any_part(&self, id: LoweredTypeId, visit: impl Fn(&LoweredType) -> Option<bool>) -> bool {
        let table = self.workspace.type_table();
        let mut open = vec![id];
        let mut seen = BTreeSet::new();
        while let Some(id) = open.pop().map(|id| self.resolve(id)) {
            if !seen.insert(id) {
                continue;
            }
            match table.get(id).map(&visit) {
                Some(Some(false)) => {}
                Some(None) => open.extend(table.parts(id)),
                Some(Some(true)) | None => return true,
            }
        }
        false
    }

    /// The copy on the heap that giving away the value of `local` can need. A
    /// value of a type that only moves needs none when it `can_move`.
    fn copy(
        &self,
        routine: &LoweredRoutine,
        local: LoweredLocalId,
        can_move: bool,
    ) -> Option<String> {
        let table = self.workspace.type_table();
        let error = routine.recoverable_error_type(local);
        let moves = |id| can_move && error.is_none() && table.moves_on_transfer(self.resolve(id));
        let own = routine.locals.get(local).and_then(|local| local.type_id);
        let mut types = own.into_iter().chain(error);
        let id = types.find(|id| !moves(*id) && self.any_part(*id, is_copied_on_heap))?;
        Some(format!("can copy a `{}`", table.render_type(id)))
    }

    /// The fault that going from a value of the type `id` along `path` can end
    /// in, and the type at its end.
    fn follow_place(
        &self,
        flow: &Flow<'_>,
        id: Option<LoweredTypeId>,
        path: &[LoweredPlaceProj],
        is_safe: bool,
    ) -> (Option<String>, Option<LoweredTypeId>) {
        let mut at = id;
        let mut fault = None;
        for step in path {
            let (found, next) = match step {
                LoweredPlaceProj::Field(name) => {
                    let next = match at.and_then(|id| self.peeled(id)) {
                        Some(LoweredType::Record { fields, .. }) => fields.get(name).copied(),
                        _ => None,
                    };
                    (None, next)
                }
                LoweredPlaceProj::Index(index) => {
                    let found = self.index_fault(flow, at, *index, is_safe);
                    let next = match at.and_then(|id| self.peeled(id)) {
                        Some(
                            LoweredType::Array { element_type, .. }
                            | LoweredType::Vector { element_type }
                            | LoweredType::Sequence { element_type },
                        ) => Some(*element_type),
                        _ => None,
                    };
                    (found, next)
                }
                LoweredPlaceProj::Key(_) => {
                    let next = match at.and_then(|id| self.peeled(id)) {
                        Some(LoweredType::Map { value_type, .. }) => Some(*value_type),
                        _ => None,
                    };
                    (says("can miss a key in a map"), next)
                }
                LoweredPlaceProj::Payload => match at.and_then(|id| self.payload(id)) {
                    Some((true, next)) => (None, Some(next)),
                    Some((false, next)) => (says("can open an empty shell"), Some(next)),
                    None => (says("can open an empty shell"), None),
                },
            };
            fault = fault.or(found);
            at = next;
        }
        (fault, at)
    }

    /// What a pointer or a shell of the type `id` holds, and whether there
    /// always is something in it.
    fn payload(&self, mut id: LoweredTypeId) -> Option<(bool, LoweredTypeId)> {
        loop {
            match self.workspace.type_table().get(self.resolve(id))? {
                LoweredType::Borrowed { inner, .. } => id = *inner,
                LoweredType::Owned { inner } => return Some((true, *inner)),
                LoweredType::Pointer {
                    target,
                    weak: false,
                    raw: false,
                    ..
                } => return Some((true, *target)),
                LoweredType::Optional { inner } => return Some((false, *inner)),
                _ => return None,
            }
        }
    }

    fn index_fault(
        &self,
        flow: &Flow<'_>,
        container: Option<LoweredTypeId>,
        index: LoweredLocalId,
        is_safe: bool,
    ) -> Option<String> {
        let size = match container.and_then(|id| self.peeled(id)) {
            Some(LoweredType::Array { size, .. }) => *size,
            _ => None,
        };
        let is_inside = match (size, self.fixed(flow, Some(index))) {
            (Some(size), Some(LoweredOperand::Int(at))) => {
                usize::try_from(at).is_ok_and(|at| at < size)
            }
            _ => false,
        };
        (!is_safe && !is_inside).then(|| "can use an index out of range".to_string())
    }

    /// The value of a local that is the same each time the program runs.
    fn fixed(&self, flow: &Flow<'_>, local: Option<LoweredLocalId>) -> Option<LoweredOperand> {
        let local = local?;
        let table = self.workspace.type_table();
        let width = self.workspace.pointer_width();
        let type_of = |local| {
            flow.type_of(local)
                .and_then(|id| table.get(self.resolve(id)))
        };
        match flow.source(local)? {
            LoweredInstrKind::Const(
                operand @ (LoweredOperand::Int(_) | LoweredOperand::UInt(_)),
            ) => Some(operand.clone()),
            LoweredInstrKind::LoadGlobal { global } => {
                let mut packages = self.workspace.packages();
                let global = packages.find_map(|package| package.global_decls.get(global))?;
                match &global.initializer {
                    Some(LoweredGlobalInit::Operand(operand)) if !global.mutable => {
                        Some(operand.clone())
                    }
                    _ => None,
                }
            }
            LoweredInstrKind::UnaryOp { op, operand } => {
                let operand = self.fixed(flow, Some(*operand))?;
                fold_unary(*op, &operand, type_of(local), width)
            }
            LoweredInstrKind::BinaryOp { op, left, right } => {
                let values = [*left, *right].map(|side| self.fixed(flow, Some(side)));
                let [Some(a), Some(b)] = values else {
                    return None;
                };
                fold_binary(*op, &a, &b, type_of(*left), type_of(local), width)
            }
            _ => None,
        }
    }

    fn binary_demands(
        &self,
        flow: &Flow<'_>,
        operand: Option<LoweredTypeId>,
        result: Option<LoweredLocalId>,
        op: LoweredBinaryOp,
        sides: [LoweredLocalId; 2],
    ) -> Demands {
        let none = Demands::none();
        let overflow = |what: &str| {
            let is_fixed = self.fixed(flow, result).is_some();
            (!is_fixed).then(|| format!("can overflow in {what}"))
        };
        let builtin = match operand.and_then(|id| self.peeled(id)) {
            Some(LoweredType::Builtin(builtin)) => Some(*builtin),
            _ => None,
        };
        match op {
            LoweredBinaryOp::Eq
            | LoweredBinaryOp::Ne
            | LoweredBinaryOp::Lt
            | LoweredBinaryOp::Le
            | LoweredBinaryOp::Gt
            | LoweredBinaryOp::Ge => none.memory(self.comparison(operand)),
            LoweredBinaryOp::And | LoweredBinaryOp::Or | LoweredBinaryOp::Xor => none,
            LoweredBinaryOp::Add
            | LoweredBinaryOp::Sub
            | LoweredBinaryOp::Mul
            | LoweredBinaryOp::Div
            | LoweredBinaryOp::Mod
            | LoweredBinaryOp::Pow => match builtin {
                Some(LoweredBuiltinType::Float(_)) => none,
                Some(LoweredBuiltinType::Str) => none.memory(says("joins texts")),
                Some(LoweredBuiltinType::Int(_)) => none.fault(match op {
                    LoweredBinaryOp::Add => overflow("an addition"),
                    LoweredBinaryOp::Sub => overflow("a subtraction"),
                    LoweredBinaryOp::Mul => overflow("a multiplication"),
                    LoweredBinaryOp::Div | LoweredBinaryOp::Mod => {
                        match self.fixed(flow, Some(sides[1])) {
                            Some(LoweredOperand::Int(-1)) => says("can overflow in a division"),
                            Some(LoweredOperand::Int(by)) if by != 0 => None,
                            _ => says("can divide by zero"),
                        }
                    }
                    _ => overflow("a power"),
                }),
                _ => Demands::unknown("computes with values of a type that is not known here"),
            },
        }
    }

    /// The memory that comparing two values of the type `id` takes.
    fn comparison(&self, id: Option<LoweredTypeId>) -> Option<String> {
        let lists = id.is_none_or(|id| self.any_part(id, lists_to_compare));
        lists.then(|| "compares values that hold a map".to_string())
    }

    fn intrinsic_demands(
        &self,
        routine: &LoweredRoutine,
        flow: &Flow<'_>,
        intrinsic: IntrinsicId,
        args: &[LoweredLocalId],
    ) -> Demands {
        let found = intrinsic_by_id(intrinsic);
        let Some((entry, demands)) = found.and_then(|one| Some((one, intrinsic_demands(one)?)))
        else {
            return Demands::unknown("uses an operation that is not known here");
        };
        let name = entry.name;
        let fixed = |at: usize| self.fixed(flow, args.get(at).copied());
        let faults = match name {
            // Every integer has at least 8 bits.
            "shl" | "shr" | "ushr" => {
                !matches!(fixed(1), Some(LoweredOperand::Int(count)) if (0..8).contains(&count))
            }
            _ => demands.faults,
        };
        let memory = match name {
            "eq" | "nq" | "lt" | "gt" | "ge" | "le" => {
                let operand = args.first().and_then(|arg| routine.locals.get(*arg));
                self.comparison(operand.and_then(|operand| operand.type_id))
            }
            _ => demands
                .allocates
                .then(|| format!("uses `.{name}`, which takes memory")),
        };
        let outside = match intrinsic_effect(entry) {
            // Tasks share memory inside of the program.
            None | Some(IntrinsicEffect::Atomics) => None,
            Some(effect) => Some(format!("uses `.{name}`, which reaches {}", effect.as_str())),
        };
        Demands::none()
            .fault(faults.then(|| format!("uses `.{name}`, which can fault")))
            .memory(memory)
            .outside(outside)
    }
}

/// The fault and the memory of an operation on a vector or a map.
fn container_demands(op: ContainerMutateOp) -> (Option<String>, Option<String>) {
    let index = || says("can use an index out of range");
    match op {
        ContainerMutateOp::VecPush => (None, says("pushes to a vector")),
        ContainerMutateOp::VecInsertAt => (index(), says("inserts into a vector")),
        ContainerMutateOp::VecReserve => {
            let what = "reserves memory for a vector";
            (says(what), says(what))
        }
        ContainerMutateOp::VecRemoveAt | ContainerMutateOp::VecSwap => (index(), None),
        ContainerMutateOp::VecTruncate => (says("can cut a vector to a negative length"), None),
        ContainerMutateOp::VecSort => (None, says("sorts a vector")),
        ContainerMutateOp::MapInsert => (None, says("inserts into a map")),
        ContainerMutateOp::MapKeys | ContainerMutateOp::MapValues => (None, says("lists a map")),
        // A large value is kept on the heap on its way out.
        ContainerMutateOp::MapRemove => (None, says("takes a value out of a map")),
        ContainerMutateOp::VecPop
        | ContainerMutateOp::VecClear
        | ContainerMutateOp::MapGet
        | ContainerMutateOp::MapContains
        | ContainerMutateOp::MapClear => (None, None),
    }
}

/// Whether the operation can release items of its container.
fn drops_items(op: ContainerMutateOp) -> bool {
    match op {
        ContainerMutateOp::VecPop
        | ContainerMutateOp::VecRemoveAt
        | ContainerMutateOp::VecTruncate
        | ContainerMutateOp::VecClear
        | ContainerMutateOp::MapInsert
        | ContainerMutateOp::MapRemove
        | ContainerMutateOp::MapClear => true,
        ContainerMutateOp::VecPush
        | ContainerMutateOp::VecInsertAt
        | ContainerMutateOp::VecReserve
        | ContainerMutateOp::VecSwap
        | ContainerMutateOp::VecSort
        | ContainerMutateOp::MapGet
        | ContainerMutateOp::MapContains
        | ContainerMutateOp::MapKeys
        | ContainerMutateOp::MapValues => false,
    }
}

/// Whether a copy of a value of the type takes heap memory, or `None` when its
/// parts decide. Shared values are counted and not copied.
fn is_copied_on_heap(ty: &LoweredType) -> Option<bool> {
    match ty {
        LoweredType::Builtin(_) | LoweredType::Borrowed { .. } | LoweredType::Routine(_) => {
            Some(false)
        }
        LoweredType::Pointer {
            shared, weak, raw, ..
        } => Some(!(*shared || *weak || *raw)),
        LoweredType::Owned { .. }
        | LoweredType::Vector { .. }
        | LoweredType::Sequence { .. }
        | LoweredType::Set { .. }
        | LoweredType::Map { .. }
        | LoweredType::Relation { .. }
        | LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::GenericParameter { .. }
        | LoweredType::Named { .. } => Some(true),
        LoweredType::Array { .. }
        | LoweredType::Optional { .. }
        | LoweredType::Error { .. }
        | LoweredType::Record { .. }
        | LoweredType::Entry { .. }
        | LoweredType::ForeignRecord { .. } => None,
    }
}

/// Whether comparing values of the type lists the keys of a map, or `None` when
/// its parts decide.
fn lists_to_compare(ty: &LoweredType) -> Option<bool> {
    match ty {
        LoweredType::Builtin(_) => Some(false),
        LoweredType::Map { .. }
        | LoweredType::Relation { .. }
        | LoweredType::Routine(_)
        | LoweredType::Channel { .. }
        | LoweredType::ChannelSender { .. }
        | LoweredType::ChannelReceiver { .. }
        | LoweredType::Eventual { .. }
        | LoweredType::ForeignHandle { .. }
        | LoweredType::GenericParameter { .. }
        | LoweredType::Named { .. } => Some(true),
        LoweredType::Borrowed { .. }
        | LoweredType::Owned { .. }
        | LoweredType::Pointer { .. }
        | LoweredType::Array { .. }
        | LoweredType::Vector { .. }
        | LoweredType::Sequence { .. }
        | LoweredType::Set { .. }
        | LoweredType::Optional { .. }
        | LoweredType::Error { .. }
        | LoweredType::Record { .. }
        | LoweredType::Entry { .. }
        | LoweredType::ForeignRecord { .. } => None,
    }
}
