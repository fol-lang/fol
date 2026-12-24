//! IR-level optimization passes for the direct x86_64 backend.

use super::eligibility::{classify_hosted_std_fast_path, DirectEligibilityPlan};
use crate::BackendBuildProfile;
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    IdTable, LoweredBinaryOp, LoweredBlock, LoweredBlockId, LoweredBuiltinType, LoweredGlobalId,
    LoweredGlobalInit, LoweredInstr, LoweredInstrId, LoweredInstrKind, LoweredLinearKind,
    LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPlaceProj, LoweredQueryRelation,
    LoweredRoutine, LoweredRoutineId, LoweredSwitchCase, LoweredTerminator, LoweredType,
    LoweredTypeDeclKind, LoweredTypeId, LoweredTypeTable, LoweredUnaryOp, LoweredWorkspace,
};
use fol_resolver::{PackageIdentity, SymbolId};
use fol_types::IntWidth;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Default)]
pub struct DirectOptHints {
    pub routines: HashMap<LoweredRoutineId, RoutineOptHints>,
}

#[derive(Debug, Clone, Default)]
pub struct RoutineOptHints {
    pub hoisted_ptrs: Vec<HoistedLoopPtr>,
}

#[derive(Debug, Clone)]
pub struct HoistedLoopPtr {
    pub id: usize,
    pub preheader: LoweredBlockId,
    pub header: LoweredBlockId,
    pub container: LoweredLocalId,
    pub is_heap_vec: bool,
    pub proven_instrs: HashSet<LoweredInstrId>,
}

pub fn optimize_direct_workspace(
    workspace: &mut LoweredWorkspace,
    plan: &mut DirectEligibilityPlan,
    profile: BackendBuildProfile,
) -> DirectOptHints {
    let type_info = TypeInfo::from_workspace(workspace);
    let pointer_width = workspace.pointer_width();

    write_out_constants(workspace, &type_info);
    if profile.is_release() {
        shorten_routines(workspace, plan, &type_info);
    }
    let inlined_any = inline_small_routines(workspace, plan, &type_info, profile);
    if inlined_any {
        recompute_reachable_routines(workspace, plan);
    }
    if profile.is_release() && !takes_backtraces(workspace, plan) {
        unroll_recursion(workspace, plan, &type_info);
    }

    let mut hints = DirectOptHints::default();
    let reachable = plan.reachable_routines.clone();
    for package in workspace.packages_mut() {
        let pkg_identity = package.identity.clone();
        for (&rid, routine) in &mut package.routine_decls {
            if !reachable.contains(&rid) || routine.blocks.is_empty() {
                continue;
            }
            if classify_hosted_std_fast_path(&pkg_identity, routine, &type_info.table).is_some() {
                continue;
            }
            if routine
                .asm_spec
                .as_ref()
                .is_some_and(|spec| !spec.has_fallback)
            {
                continue;
            }
            simplify_cfg(routine);
            read_values_in_place(routine, &type_info);
            propagate_copies_and_dce(routine, &type_info);
            simplify_algebra(routine, &type_info, pointer_width);
            propagate_copies_and_dce(routine, &type_info);
            simplify_cfg(routine);
            if eliminate_self_tail_calls(routine, &type_info) {
                propagate_copies_and_dce(routine, &type_info);
                simplify_cfg(routine);
            }
            let routine_hints = hoist_loop_checks(routine, &type_info, pointer_width);
            if !routine_hints.hoisted_ptrs.is_empty() {
                hints.routines.insert(rid, routine_hints);
            }
        }
    }
    hints
}

/// Leaves out what routines need not do, so that more of them can be inlined.
fn shorten_routines(
    workspace: &mut LoweredWorkspace,
    plan: &DirectEligibilityPlan,
    type_info: &TypeInfo,
) {
    for package in workspace.packages_mut() {
        let identity = package.identity.clone();
        for (rid, routine) in &mut package.routine_decls {
            let is_own = classify_hosted_std_fast_path(&identity, routine, &type_info.table)
                .is_none()
                && routine.asm_spec.is_none();
            if plan.reachable_routines.contains(rid) && !routine.blocks.is_empty() && is_own {
                simplify_cfg(routine);
                read_values_in_place(routine, type_info);
                propagate_copies_and_dce(routine, type_info);
                simplify_cfg(routine);
            }
        }
    }
}

/// Replaces the loads of globals that always hold the same number by the number.
fn write_out_constants(workspace: &mut LoweredWorkspace, type_info: &TypeInfo) {
    let mut known: HashMap<LoweredGlobalId, (LoweredTypeId, LoweredOperand)> = HashMap::new();
    let mut names = HashMap::new();
    let mut links = Vec::new();
    for package in workspace.packages() {
        for global in package.global_decls.values() {
            names.insert((package.identity.clone(), global.symbol_id), global.id);
            let is_number = matches!(
                type_info.table.get(global.type_id),
                Some(LoweredType::Builtin(
                    LoweredBuiltinType::Int(_)
                        | LoweredBuiltinType::Float(_)
                        | LoweredBuiltinType::Bool
                        | LoweredBuiltinType::Char(_)
                ))
            );
            if global.mutable || !is_number {
                continue;
            }
            match &global.initializer {
                Some(LoweredGlobalInit::Operand(
                    operand @ (LoweredOperand::Int(_)
                    | LoweredOperand::UInt(_)
                    | LoweredOperand::Float(_)
                    | LoweredOperand::Bool(_)
                    | LoweredOperand::Char(_)),
                )) => {
                    known.insert(global.id, (global.type_id, operand.clone()));
                }
                Some(LoweredGlobalInit::GlobalRef { package, symbol }) => {
                    links.push((global.id, global.type_id, (package.clone(), *symbol)));
                }
                _ => {}
            }
        }
    }
    for _ in 0..links.len() {
        let before = known.len();
        for (id, type_id, target) in &links {
            let found = names.get(target).and_then(|target| known.get(target));
            if let Some(same) = found.filter(|(other, _)| other == type_id) {
                known.insert(*id, same.clone());
            }
        }
        if known.len() == before {
            break;
        }
    }
    for package in workspace.packages_mut() {
        for routine in package.routine_decls.values_mut() {
            let locals = &routine.locals;
            for instr in routine.instructions.iter_mut() {
                let LoweredInstrKind::LoadGlobal { global } = &instr.kind else {
                    continue;
                };
                let result = instr.result.and_then(|result| locals.get(result)?.type_id);
                if let Some((type_id, operand)) = known.get(global) {
                    if result == Some(*type_id) {
                        instr.kind = LoweredInstrKind::Const(operand.clone());
                    }
                }
            }
        }
    }
}

struct TypeInfo {
    table: LoweredTypeTable,
    named_targets: HashMap<(PackageIdentity, SymbolId), LoweredTypeId>,
}

impl TypeInfo {
    fn from_workspace(workspace: &LoweredWorkspace) -> Self {
        let mut named_targets = HashMap::new();
        for package in workspace.packages() {
            for (&symbol_id, decl) in &package.type_decls {
                let target = match decl.kind {
                    LoweredTypeDeclKind::Alias { target_type } => target_type,
                    LoweredTypeDeclKind::Record { .. } | LoweredTypeDeclKind::Entry { .. } => {
                        decl.runtime_type
                    }
                };
                named_targets.insert((package.identity.clone(), symbol_id), target);
            }
        }
        Self {
            table: workspace.type_table().clone(),
            named_targets,
        }
    }

    fn resolve(&self, mut type_id: LoweredTypeId) -> Option<LoweredTypeId> {
        let mut visited = HashSet::new();
        loop {
            if !visited.insert(type_id) {
                return None;
            }
            match self.table.get(type_id)? {
                LoweredType::Named {
                    package, symbol, ..
                } => {
                    type_id = *self.named_targets.get(&(package.clone(), *symbol))?;
                }
                _ => return Some(type_id),
            }
        }
    }

    fn get_resolved(&self, type_id: LoweredTypeId) -> Option<&LoweredType> {
        let id = self.resolve(type_id)?;
        self.table.get(id)
    }

    fn peel_borrows_and_owned(&self, mut type_id: LoweredTypeId) -> Option<LoweredTypeId> {
        loop {
            type_id = self.resolve(type_id)?;
            match self.table.get(type_id)? {
                LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. } => {
                    type_id = *inner;
                }
                _ => return Some(type_id),
            }
        }
    }

    fn is_borrowed(&self, type_id: LoweredTypeId) -> bool {
        matches!(
            self.get_resolved(type_id),
            Some(LoweredType::Borrowed { .. })
        )
    }

    fn borrows(&self, type_id: LoweredTypeId) -> bool {
        matches!(
            self.get_resolved(type_id),
            Some(LoweredType::Borrowed { .. })
        )
    }

    /// Whether the type borrows something that is no borrow itself.
    fn borrows_value(&self, type_id: LoweredTypeId) -> bool {
        match self.get_resolved(type_id) {
            Some(LoweredType::Borrowed { inner, .. }) => !self.borrows(*inner),
            _ => false,
        }
    }

    /// Whether a value may be copied and forgotten without further ado.
    fn is_plain(&self, type_id: LoweredTypeId) -> bool {
        !self.needs_drop(type_id) && !self.needs_clone(type_id) && !self.is_mut_borrowed(type_id)
    }

    /// Whether nothing can observe the release of a value.
    fn is_released_quietly(&self, type_id: LoweredTypeId) -> bool {
        let mut seen = HashSet::new();
        let mut open = vec![type_id];
        while let Some(type_id) = open.pop() {
            let Some(type_id) = self.resolve(type_id) else {
                return false;
            };
            if !seen.insert(type_id) || self.is_plain(type_id) {
                continue;
            }
            match self.table.get(type_id) {
                Some(LoweredType::Builtin(LoweredBuiltinType::Str)) => {}
                Some(
                    LoweredType::Array { element_type, .. }
                    | LoweredType::Vector { element_type }
                    | LoweredType::Sequence { element_type },
                ) => open.push(*element_type),
                Some(LoweredType::Optional { inner }) => open.push(*inner),
                Some(LoweredType::Record {
                    fields,
                    finalized: false,
                    ..
                }) => open.extend(fields.values()),
                Some(LoweredType::Entry { variants }) => {
                    open.extend(variants.values().flatten());
                }
                _ => return false,
            }
        }
        true
    }

    /// Whether a value is plain or a text, whose release nothing can observe.
    fn is_plain_or_text(&self, type_id: LoweredTypeId) -> bool {
        let text = LoweredType::Builtin(LoweredBuiltinType::Str);
        self.is_plain(type_id) || self.get_resolved(type_id) == Some(&text)
    }

    fn is_mut_borrowed(&self, type_id: LoweredTypeId) -> bool {
        matches!(
            self.get_resolved(type_id),
            Some(LoweredType::Borrowed { mutable: true, .. })
        )
    }

    fn is_pointer(&self, type_id: LoweredTypeId) -> bool {
        matches!(
            self.get_resolved(type_id),
            Some(LoweredType::Pointer { .. })
        )
    }

    fn is_signed_i64_value(&self, type_id: LoweredTypeId, pointer_width: u16) -> bool {
        match self.get_resolved(type_id) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::I64))) => true,
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(IntWidth::Arch))) => {
                pointer_width == 64
            }
            _ => false,
        }
    }

    fn scalar_int_width(&self, type_id: LoweredTypeId) -> Option<IntWidth> {
        let peeled = self.peel_borrows_and_owned(type_id)?;
        match self.table.get(peeled)? {
            LoweredType::Builtin(LoweredBuiltinType::Int(width)) => Some(*width),
            _ => None,
        }
    }

    fn is_non_float_eq_scalar(&self, type_id: LoweredTypeId) -> bool {
        let Some(peeled) = self.peel_borrows_and_owned(type_id) else {
            return false;
        };
        matches!(
            self.table.get(peeled),
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Int(_) | LoweredBuiltinType::Bool | LoweredBuiltinType::Char(_)
            ))
        )
    }

    fn is_scalar_foldable_value(&self, type_id: LoweredTypeId) -> bool {
        match self.get_resolved(type_id) {
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Bool
                | LoweredBuiltinType::Char(_)
                | LoweredBuiltinType::Float(_),
            )) => true,
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) => {
                !matches!(width, IntWidth::I128 | IntWidth::U128)
            }
            Some(LoweredType::Borrowed { .. }) => true,
            _ => false,
        }
    }

    fn is_linear_container(&self, type_id: LoweredTypeId) -> bool {
        let Some(peeled) = self.peel_borrows_and_owned(type_id) else {
            return false;
        };
        matches!(
            self.table.get(peeled),
            Some(
                LoweredType::Vector { .. }
                    | LoweredType::Sequence { .. }
                    | LoweredType::Array { .. }
            )
        )
    }

    fn is_heap_linear_container(&self, type_id: LoweredTypeId) -> bool {
        let Some(peeled) = self.peel_borrows_and_owned(type_id) else {
            return false;
        };
        matches!(
            self.table.get(peeled),
            Some(LoweredType::Vector { .. } | LoweredType::Sequence { .. })
        )
    }

    fn linear_element_is_scalar(&self, type_id: LoweredTypeId) -> bool {
        let Some(peeled) = self.peel_borrows_and_owned(type_id) else {
            return false;
        };
        let elem_ty = match self.table.get(peeled) {
            Some(
                LoweredType::Vector { element_type }
                | LoweredType::Sequence { element_type }
                | LoweredType::Array { element_type, .. },
            ) => *element_type,
            _ => return false,
        };
        matches!(
            self.get_resolved(elem_ty),
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Int(_)
                    | LoweredBuiltinType::Float(_)
                    | LoweredBuiltinType::Bool
                    | LoweredBuiltinType::Char(_)
            ))
        )
    }

    fn is_sret_return(&self, sig: &fol_lower::LoweredRoutineType) -> bool {
        if sig.error_type.is_some() {
            return true;
        }
        let Some(ret_ty) = sig.return_type else {
            return false;
        };
        match self.get_resolved(ret_ty) {
            Some(LoweredType::Builtin(
                LoweredBuiltinType::Bool
                | LoweredBuiltinType::Char(_)
                | LoweredBuiltinType::Float(_)
                | LoweredBuiltinType::Never,
            )) => false,
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) => {
                matches!(width, IntWidth::I128 | IntWidth::U128)
            }
            Some(
                LoweredType::Borrowed { .. }
                | LoweredType::Owned { .. }
                | LoweredType::Pointer { .. }
                | LoweredType::ForeignHandle { .. }
                | LoweredType::Set { .. }
                | LoweredType::Map { .. }
                | LoweredType::Relation { .. }
                | LoweredType::Channel { .. }
                | LoweredType::ChannelSender { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. },
            ) => false,
            _ => true,
        }
    }

    fn needs_drop(&self, type_id: LoweredTypeId) -> bool {
        let mut visited = HashSet::new();
        self.needs_drop_inner(type_id, &mut visited)
    }

    fn needs_drop_inner(
        &self,
        type_id: LoweredTypeId,
        visited: &mut HashSet<LoweredTypeId>,
    ) -> bool {
        let Some(resolved) = self.resolve(type_id) else {
            return true;
        };
        if !visited.insert(resolved) {
            return false;
        }
        match self.table.get(resolved) {
            Some(
                LoweredType::Pointer { raw: false, .. }
                | LoweredType::Builtin(LoweredBuiltinType::Str)
                | LoweredType::Routine(_)
                | LoweredType::Owned { .. }
                | LoweredType::Vector { .. }
                | LoweredType::Sequence { .. }
                | LoweredType::Set { .. }
                | LoweredType::Map { .. }
                | LoweredType::Relation { .. }
                | LoweredType::Channel { .. }
                | LoweredType::ChannelSender { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. },
            ) => true,
            Some(LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) }) => {
                self.needs_drop_inner(*inner, visited)
            }
            Some(LoweredType::Array { element_type, .. }) => {
                self.needs_drop_inner(*element_type, visited)
            }
            Some(LoweredType::Record { fields, .. }) => fields
                .values()
                .any(|&fty| self.needs_drop_inner(fty, visited)),
            Some(LoweredType::ForeignRecord { fields, .. }) => fields
                .iter()
                .any(|(_, fty)| self.needs_drop_inner(*fty, visited)),
            Some(LoweredType::Entry { variants }) => variants
                .values()
                .flatten()
                .any(|&pty| self.needs_drop_inner(pty, visited)),
            _ => false,
        }
    }

    fn needs_clone(&self, type_id: LoweredTypeId) -> bool {
        let mut visited = HashSet::new();
        self.needs_clone_inner(type_id, &mut visited)
    }

    fn needs_clone_inner(
        &self,
        type_id: LoweredTypeId,
        visited: &mut HashSet<LoweredTypeId>,
    ) -> bool {
        let Some(resolved) = self.resolve(type_id) else {
            return true;
        };
        if !visited.insert(resolved) {
            return false;
        }
        match self.table.get(resolved) {
            Some(
                LoweredType::Pointer {
                    shared: false,
                    weak: false,
                    raw: false,
                    ..
                }
                | LoweredType::Vector { .. }
                | LoweredType::Sequence { .. }
                | LoweredType::Owned { .. }
                | LoweredType::Set { .. }
                | LoweredType::Map { .. }
                | LoweredType::Relation { .. }
                | LoweredType::Channel { .. }
                | LoweredType::ChannelSender { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. },
            ) => true,
            Some(LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) }) => {
                self.needs_clone_inner(*inner, visited)
            }
            Some(LoweredType::Array { element_type, .. }) => {
                self.needs_clone_inner(*element_type, visited)
            }
            Some(LoweredType::Record { fields, .. }) => fields
                .values()
                .any(|&fty| self.needs_clone_inner(fty, visited)),
            Some(LoweredType::ForeignRecord { fields, .. }) => fields
                .iter()
                .any(|(_, fty)| self.needs_clone_inner(*fty, visited)),
            Some(LoweredType::Entry { variants }) => variants
                .values()
                .flatten()
                .any(|&pty| self.needs_clone_inner(pty, visited)),
            _ => false,
        }
    }

    fn same_storage_type(&self, a: LoweredTypeId, b: LoweredTypeId) -> bool {
        let Some(ra) = self.resolve(a) else {
            return false;
        };
        let Some(rb) = self.resolve(b) else {
            return false;
        };
        ra == rb
    }
}

fn compute_recoverable_locals(routine: &LoweredRoutine) -> HashSet<LoweredLocalId> {
    let mut found = HashSet::new();
    let mut joins = Vec::new();
    for instr in routine.instructions.iter() {
        match &instr.kind {
            LoweredInstrKind::Call {
                error_type: Some(_),
                ..
            }
            | LoweredInstrKind::CallIndirect {
                error_type: Some(_),
                ..
            }
            | LoweredInstrKind::AwaitEventual {
                error_type: Some(_),
                ..
            }
            | LoweredInstrKind::RuntimeHook {
                error_type: Some(_),
                ..
            } => {
                if let Some(res) = instr.result {
                    found.insert(res);
                }
            }
            LoweredInstrKind::ForeignCall(fc) if fc.error_type.is_some() => {
                if let Some(res) = instr.result {
                    found.insert(res);
                }
            }
            LoweredInstrKind::StoreLocal { local, value } => joins.push((*local, *value)),
            _ => {}
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &(local, value) in &joins {
            if found.contains(&value) && found.insert(local) {
                changed = true;
            }
        }
    }
    found
}

fn live_instr_count(routine: &LoweredRoutine) -> usize {
    routine.blocks.iter().map(|b| b.instructions.len()).sum()
}

/// The parameters of a routine and the locals that its blocks read or set.
fn locals_in_use(routine: &LoweredRoutine) -> HashSet<LoweredLocalId> {
    let mut used = routine.params.clone();
    for block in routine.blocks.iter() {
        let placed = block.instructions.iter();
        for instr in placed.filter_map(|&id| routine.instructions.get(id)) {
            collect_instr_reads(&instr.kind, &mut used);
            used.extend(instr.result);
            if let LoweredInstrKind::StoreLocal { local, .. }
            | LoweredInstrKind::DropLocal { local } = instr.kind
            {
                used.push(local);
            }
        }
        if let Some(terminator) = &block.terminator {
            collect_term_reads(terminator, &mut used);
        }
        if let Some(LoweredTerminator::Switch { cases, .. }) = &block.terminator {
            used.extend(cases.iter().filter_map(|(case, _)| match case {
                LoweredSwitchCase::EntryVariant {
                    payload_binding, ..
                } => *payload_binding,
                _ => None,
            }));
        }
    }
    used.into_iter().collect()
}

fn is_inline_candidate(
    routine: &LoweredRoutine,
    plan: &DirectEligibilityPlan,
    type_info: &TypeInfo,
    max_instrs: usize,
    leaf_only: bool,
    calls_itself: bool,
) -> bool {
    if Some(routine.id) == plan.entry_routine {
        return false;
    }
    if routine.asm_spec.is_some() || !routine.mutex_params.is_empty() || routine.blocks.is_empty() {
        return false;
    }
    if live_instr_count(routine) > max_instrs {
        return false;
    }
    let Some(sig_id) = routine.signature else {
        return false;
    };
    match type_info.get_resolved(sig_id) {
        Some(LoweredType::Routine(_)) => {}
        _ => return false,
    }
    let is_once = max_instrs == MOST_CALLED_ONCE;
    let is_plain = |ty| match leaf_only {
        true => type_info.is_plain(ty),
        false if is_once => type_info.is_released_quietly(ty),
        false => type_info.is_plain_or_text(ty),
    };
    let fails_plainly = routine.instructions.iter().all(|instr| match &instr.kind {
        LoweredInstrKind::RuntimeHook { error_type, .. }
        | LoweredInstrKind::Call { error_type, .. } => error_type.is_none_or(is_plain),
        _ => true,
    });
    if !fails_plainly {
        return false;
    }

    let used = locals_in_use(routine);
    for local in routine.locals.iter() {
        let Some(ty) = local
            .type_id
            .filter(|_| !is_once || used.contains(&local.id))
        else {
            continue;
        };
        let is_borrowed = type_info.is_mut_borrowed(ty);
        if !(is_plain(ty) || is_borrowed) || type_info.is_pointer(ty) {
            return false;
        }
    }

    let param_set: HashSet<LoweredLocalId> = routine.params.iter().copied().collect();
    for block in routine.blocks.iter() {
        for &instr_id in &block.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                return false;
            };
            match &instr.kind {
                LoweredInstrKind::Call { callee, .. } => {
                    if *callee == routine.id && !calls_itself || leaf_only {
                        return false;
                    }
                }
                LoweredInstrKind::CallIndirect { .. }
                | LoweredInstrKind::SpawnCall { .. }
                | LoweredInstrKind::AsyncCall { .. }
                | LoweredInstrKind::AwaitEventual { .. }
                | LoweredInstrKind::InitChannel { .. }
                | LoweredInstrKind::ChannelSender { .. }
                | LoweredInstrKind::ChannelReceiver { .. }
                | LoweredInstrKind::ChannelSend { .. }
                | LoweredInstrKind::ChannelReceiveOptional { .. }
                | LoweredInstrKind::ChannelTryReceive { .. }
                | LoweredInstrKind::ChannelIsClosed { .. }
                | LoweredInstrKind::ProcessorYield
                | LoweredInstrKind::MutexLock { .. }
                | LoweredInstrKind::MutexUnlock { .. }
                | LoweredInstrKind::StoreMutexValue { .. }
                | LoweredInstrKind::DropLocal { .. }
                | LoweredInstrKind::ConstructOwned { .. }
                | LoweredInstrKind::ConsumeOwned { .. }
                | LoweredInstrKind::ConstructPointer { .. }
                | LoweredInstrKind::WeakDowngrade { .. }
                | LoweredInstrKind::WeakUpgrade { .. }
                | LoweredInstrKind::DerefPointer { .. }
                | LoweredInstrKind::StoreDeref { .. }
                | LoweredInstrKind::ConstructSet { .. }
                | LoweredInstrKind::ConstructMap { .. }
                | LoweredInstrKind::ConstructRelation { .. }
                | LoweredInstrKind::RelationOp { .. }
                | LoweredInstrKind::Query(_)
                | LoweredInstrKind::ForeignCall(_)
                | LoweredInstrKind::ConstraintCall { .. }
                | LoweredInstrKind::FinalizeEach { .. }
                | LoweredInstrKind::ClosureRef { .. }
                | LoweredInstrKind::RoutineRef { .. }
                | LoweredInstrKind::ConstructLinear {
                    kind: LoweredLinearKind::Vector | LoweredLinearKind::Sequence,
                    ..
                }
                | LoweredInstrKind::SliceAccess { .. } => return false,
                kind if is_backtrace(kind) => return false,
                LoweredInstrKind::ContainerMutate { op, .. } => {
                    use fol_lower::ContainerMutateOp as Change;
                    let on_vector = matches!(
                        op,
                        Change::VecPush
                            | Change::VecPop
                            | Change::VecClear
                            | Change::VecTruncate
                            | Change::VecSwap
                            | Change::VecReserve
                    );
                    if leaf_only || !on_vector {
                        return false;
                    }
                }
                LoweredInstrKind::ConstructBorrow { type_id, owner, .. } => {
                    // What a borrowed parameter leads to outlives the call.
                    let ty = |local| routine.locals.get(local)?.type_id;
                    let passes_on = ty(*owner).is_some_and(|ty| type_info.borrows(ty))
                        && type_info.borrows_value(*type_id);
                    if param_set.contains(owner) && !passes_on {
                        return false;
                    }
                }
                _ => {}
            }
        }
        match &block.terminator {
            Some(
                LoweredTerminator::Jump { .. }
                | LoweredTerminator::Branch { .. }
                | LoweredTerminator::Switch { .. }
                | LoweredTerminator::Return { .. }
                | LoweredTerminator::Report { .. }
                | LoweredTerminator::Panic { .. }
                | LoweredTerminator::Unreachable,
            ) => {}
            None => return false,
        }
    }

    // Verify every local read is definitely initialized on all paths from entry,
    // since inlined locals persist across iterations when inlined into a loop.
    let n_blocks = routine.blocks.len();
    let cfg = CfgInfo::build(routine);
    let mut def_in: Vec<Option<HashSet<LoweredLocalId>>> = vec![None; n_blocks];
    let mut def_out: Vec<Option<HashSet<LoweredLocalId>>> = vec![None; n_blocks];
    def_in[routine.entry_block.0] = Some(param_set);

    let mut changed = true;
    while changed {
        changed = false;
        for b_idx in 0..n_blocks {
            let mut cur = if b_idx == routine.entry_block.0 {
                def_in[b_idx].clone().unwrap()
            } else {
                let mut merged: Option<HashSet<LoweredLocalId>> = None;
                for &pred in &cfg.preds[b_idx] {
                    if let Some(pred_out) = &def_out[pred.0] {
                        merged = Some(match merged {
                            None => pred_out.clone(),
                            Some(acc) => acc.intersection(pred_out).copied().collect(),
                        });
                    }
                }
                let Some(m) = merged else {
                    continue;
                };
                def_in[b_idx] = Some(m.clone());
                m
            };
            let Some(blk) = routine.blocks.get(LoweredBlockId(b_idx)) else {
                return false;
            };
            for &instr_id in &blk.instructions {
                let Some(instr) = routine.instructions.get(instr_id) else {
                    return false;
                };
                mark_instr_written(instr, &mut cur);
            }
            if def_out[b_idx].as_ref() != Some(&cur) {
                def_out[b_idx] = Some(cur);
                changed = true;
            }
        }
    }

    for blk in routine.blocks.iter() {
        let Some(mut cur) = def_in[blk.id.0].clone() else {
            continue;
        };
        for &instr_id in &blk.instructions {
            let Some(instr) = routine.instructions.get(instr_id) else {
                return false;
            };
            let mut reads = Vec::new();
            collect_instr_reads(&instr.kind, &mut reads);
            if reads.iter().any(|r| !cur.contains(r)) {
                return false;
            }
            mark_instr_written(instr, &mut cur);
        }
        if let Some(term) = &blk.terminator {
            let mut reads = Vec::new();
            collect_term_reads(term, &mut reads);
            if reads.iter().any(|r| !cur.contains(r)) {
                return false;
            }
        }
    }
    true
}

fn mark_instr_written(instr: &LoweredInstr, defined: &mut HashSet<LoweredLocalId>) {
    if let Some(res) = instr.result {
        defined.insert(res);
    }
    if let LoweredInstrKind::StoreLocal { local, .. } = &instr.kind {
        defined.insert(*local);
    }
}

/// The most instructions of a routine that is written out in callers of any size.
const ALWAYS_SMALL: usize = 24;

/// The most instructions of a routine that is written out at its only call.
const MOST_CALLED_ONCE: usize = 1500;

/// The routines that a single instruction of the program calls.
fn routines_called_once(
    workspace: &LoweredWorkspace,
    plan: &DirectEligibilityPlan,
) -> HashSet<LoweredRoutineId> {
    let mut calls: HashMap<LoweredRoutineId, usize> = HashMap::new();
    for package in workspace.packages() {
        for (rid, routine) in &package.routine_decls {
            if !plan.reachable_routines.contains(rid) {
                continue;
            }
            let placed = routine.blocks.iter().flat_map(|block| &block.instructions);
            for instr in placed.filter_map(|&id| routine.instructions.get(id)) {
                if let LoweredInstrKind::Call { callee, .. } = instr.kind {
                    *calls.entry(callee).or_default() += 1;
                }
            }
        }
    }
    let once = calls.into_iter().filter(|&(_, count)| count == 1);
    once.map(|(rid, _)| rid).collect()
}

fn inline_small_routines(
    workspace: &mut LoweredWorkspace,
    plan: &DirectEligibilityPlan,
    type_info: &TypeInfo,
    profile: BackendBuildProfile,
) -> bool {
    let (rounds, max_callee_instrs, max_caller_instrs, leaf_only) = if profile.is_release() {
        (4usize, 26usize, 4000usize, false)
    } else {
        (1usize, 20usize, 400usize, true)
    };

    let mut any_inlined = false;
    for _ in 0..rounds {
        let once = match profile.is_release() {
            true => routines_called_once(workspace, plan),
            false => HashSet::new(),
        };
        let mut candidates: HashMap<LoweredRoutineId, LoweredRoutine> = HashMap::new();
        for package in workspace.packages() {
            for (&rid, routine) in &package.routine_decls {
                let max_callee_instrs = match once.contains(&rid) {
                    true => MOST_CALLED_ONCE,
                    false => max_callee_instrs,
                };
                if plan.reachable_routines.contains(&rid)
                    && classify_hosted_std_fast_path(&package.identity, routine, &type_info.table)
                        .is_none()
                    && is_inline_candidate(
                        routine,
                        plan,
                        type_info,
                        max_callee_instrs,
                        leaf_only,
                        false,
                    )
                {
                    candidates.insert(rid, routine.clone());
                }
            }
        }
        if candidates.is_empty() {
            break;
        }

        let mut round_changed = false;
        for package in workspace.packages_mut() {
            let pkg_identity = package.identity.clone();
            for (&caller_id, caller) in &mut package.routine_decls {
                if !plan.reachable_routines.contains(&caller_id) {
                    continue;
                }
                if classify_hosted_std_fast_path(&pkg_identity, caller, &type_info.table).is_some()
                {
                    continue;
                }
                if caller
                    .asm_spec
                    .as_ref()
                    .is_some_and(|spec| !spec.has_fallback)
                {
                    continue;
                }
                if inline_calls_in_routine(caller, &candidates, type_info, max_caller_instrs, 0) {
                    round_changed = true;
                    any_inlined = true;
                }
            }
        }
        if !round_changed {
            break;
        }
    }
    any_inlined
}

fn is_backtrace(kind: &LoweredInstrKind) -> bool {
    let LoweredInstrKind::RuntimeHook { intrinsic, .. } = kind else {
        return false;
    };
    intrinsic_by_id(*intrinsic).is_some_and(|hook| hook.name == "backtrace")
}

/// Whether the program asks which routines are active.
fn takes_backtraces(workspace: &LoweredWorkspace, plan: &DirectEligibilityPlan) -> bool {
    let mut routines = workspace
        .packages()
        .flat_map(|package| &package.routine_decls)
        .filter(|(rid, _)| plan.reachable_routines.contains(rid));
    routines.any(|(_, routine)| {
        let mut instrs = routine.instructions.iter();
        instrs.any(|instr| is_backtrace(&instr.kind))
    })
}

/// Writes small routines that call themselves out once at each of these calls.
fn unroll_recursion(
    workspace: &mut LoweredWorkspace,
    plan: &DirectEligibilityPlan,
    type_info: &TypeInfo,
) {
    const MOST: usize = 160;
    for package in workspace.packages_mut() {
        let identity = package.identity.clone();
        for (rid, routine) in &mut package.routine_decls {
            let calls_itself = routine.blocks.iter().any(|block| {
                let mut placed = block.instructions.iter();
                placed.any(|&id| {
                    let kind = routine.instructions.get(id).map(|instr| &instr.kind);
                    matches!(kind, Some(LoweredInstrKind::Call { callee, .. }) if callee == rid)
                })
            });
            if calls_itself
                && plan.reachable_routines.contains(rid)
                && classify_hosted_std_fast_path(&identity, routine, &type_info.table).is_none()
                && is_inline_candidate(routine, plan, type_info, ALWAYS_SMALL, false, true)
            {
                let own = routine.instructions.len();
                let body = HashMap::from([(*rid, routine.clone())]);
                inline_calls_in_routine(routine, &body, type_info, MOST, own);
            }
        }
    }
}

/// A call that is about to be replaced by the body of its callee.
struct CallSite {
    pos: usize,
    callee: LoweredRoutineId,
    args: Vec<LoweredLocalId>,
    result: Option<LoweredLocalId>,
    fallible: Option<Fallible>,
}

fn inline_calls_in_routine(
    caller: &mut LoweredRoutine,
    candidates: &HashMap<LoweredRoutineId, LoweredRoutine>,
    type_info: &TypeInfo,
    max_caller_instrs: usize,
    own_instrs: usize,
) -> bool {
    let mut caller_recoverable = compute_recoverable_locals(caller);
    let mut changed = false;
    let mut caller_size = live_instr_count(caller);
    let mut b_idx = 0usize;

    while b_idx < caller.blocks.len() {
        let block_id = LoweredBlockId(b_idx);
        let instr_ids = match caller.blocks.get(block_id) {
            Some(b) => b.instructions.clone(),
            None => break,
        };
        let mut found_site = None;

        for (pos, &instr_id) in instr_ids.iter().enumerate() {
            let Some(instr) = caller.instructions.get(instr_id) else {
                continue;
            };
            let LoweredInstrKind::Call {
                callee,
                args,
                error_type,
            } = &instr.kind
            else {
                continue;
            };
            if *callee == caller.id && instr_id.0 >= own_instrs {
                continue;
            }
            let Some(callee_routine) = candidates.get(callee) else {
                continue;
            };
            let callee_size = live_instr_count(callee_routine);
            if callee_size > ALWAYS_SMALL && caller_size + callee_size > max_caller_instrs {
                continue;
            }
            let fallible = match (error_type, instr.result) {
                (None, _) if may_report(callee_routine) => continue,
                (None, _) => None,
                (Some(error), Some(result)) if type_info.is_plain_or_text(*error) => {
                    match Fallible::find(caller, callee_routine, result, *error) {
                        Some(found) => Some(found),
                        None => continue,
                    }
                }
                (Some(_), _) => continue,
            };
            if !call_site_compatible(
                caller,
                &caller_recoverable,
                callee_routine,
                args,
                instr.result,
                fallible.is_some(),
                type_info,
            ) {
                continue;
            }
            found_site = Some(CallSite {
                pos,
                callee: *callee,
                args: args.clone(),
                result: instr.result,
                fallible,
            });
            break;
        }

        if let Some(site) = found_site {
            let callee = &candidates[&site.callee];
            let outcome = match site.fallible {
                Some(fallible) => fallible.split(caller, site.result),
                None => Outcome::plain(site.result),
            };
            perform_inline(caller, block_id, site.pos, callee, &site.args, outcome);
            caller_recoverable = compute_recoverable_locals(caller);
            caller_size = live_instr_count(caller);
            changed = true;
            // Re-scan newly created after_call block in subsequent iterations.
        }
        b_idx += 1;
    }

    changed
}

fn call_site_compatible(
    caller: &LoweredRoutine,
    caller_recoverable: &HashSet<LoweredLocalId>,
    callee: &LoweredRoutine,
    args: &[LoweredLocalId],
    call_result: Option<LoweredLocalId>,
    is_fallible: bool,
    type_info: &TypeInfo,
) -> bool {
    if args.len() != callee.params.len() {
        return false;
    }
    for (&arg_id, &param_id) in args.iter().zip(callee.params.iter()) {
        if caller.mutex_params.contains(&arg_id) || caller_recoverable.contains(&arg_id) {
            return false;
        }
        let Some(arg_ty) = caller.locals.get(arg_id).and_then(|l| l.type_id) else {
            return false;
        };
        let Some(param_ty) = callee.locals.get(param_id).and_then(|l| l.type_id) else {
            return false;
        };
        if !type_info.same_storage_type(arg_ty, param_ty) {
            return false;
        }
    }
    if let Some(res_id) = call_result {
        let is_wrapped = caller_recoverable.contains(&res_id) && !is_fallible;
        if caller.mutex_params.contains(&res_id) || is_wrapped {
            return false;
        }
        let Some(res_ty) = caller.locals.get(res_id).and_then(|l| l.type_id) else {
            return false;
        };
        if !type_info.is_plain_or_text(res_ty) {
            return false;
        }
    }
    true
}

/// Whether a routine has a way out with an error.
fn may_report(routine: &LoweredRoutine) -> bool {
    let is_report = |term: &LoweredTerminator| matches!(term, LoweredTerminator::Report { .. });
    let mut ends = routine
        .blocks
        .iter()
        .filter_map(|block| block.terminator.as_ref());
    ends.any(is_report)
}

/// The result of a call that may fail, and how the caller looks at it.
struct Fallible {
    checks: Vec<LoweredInstrId>,
    values: Vec<LoweredInstrId>,
    errors: Vec<LoweredInstrId>,
    flag_type: Option<LoweredTypeId>,
    error_type: LoweredTypeId,
}

/// Where a routine that was written into its caller leaves its result.
#[derive(Clone, Copy)]
struct Outcome {
    value: Option<LoweredLocalId>,
    /// The locals that tell whether the routine failed, and with what.
    failure: Option<(LoweredLocalId, LoweredLocalId)>,
}

impl Outcome {
    fn plain(value: Option<LoweredLocalId>) -> Self {
        Self {
            value,
            failure: None,
        }
    }
}

impl Fallible {
    /// Finds the uses of a result if one check decides about all of them.
    fn find(
        caller: &LoweredRoutine,
        callee: &LoweredRoutine,
        result: LoweredLocalId,
        error_type: LoweredTypeId,
    ) -> Option<Self> {
        let wrapped = compute_recoverable_locals(callee);
        let gives_all = callee.blocks.iter().all(|block| match block.terminator {
            Some(LoweredTerminator::Return { value } | LoweredTerminator::Report { value }) => {
                value.is_some_and(|value| !wrapped.contains(&value))
            }
            _ => true,
        });
        let (defs, reads) = count_defs_and_reads(caller);
        if !gives_all || defs[result.0] != 1 {
            return None;
        }
        let mut found = Self {
            checks: Vec::new(),
            values: Vec::new(),
            errors: Vec::new(),
            flag_type: None,
            error_type,
        };
        let mut check = None;
        let mut used = Vec::new();
        for block in caller.blocks.iter() {
            for &id in &block.instructions {
                let instr = caller.instructions.get(id)?;
                match instr.kind {
                    LoweredInstrKind::CheckRecoverable { operand } if operand == result => {
                        found.checks.push(id);
                        check = Some((block, instr.result?));
                    }
                    LoweredInstrKind::UnwrapRecoverable { operand } if operand == result => {
                        found.values.push(id);
                        used.push((block.id, false));
                    }
                    LoweredInstrKind::ExtractRecoverableError { operand } if operand == result => {
                        found.errors.push(id);
                        used.push((block.id, true));
                    }
                    _ => {}
                }
            }
        }
        let (decides, flag) = check?;
        let Some(LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        }) = decides.terminator
        else {
            return None;
        };
        let all_uses = found.checks.len() + used.len();
        if found.checks.len() != 1
            || condition != flag
            || defs[flag.0] != 1
            || then_block == else_block
            || reads[result.0] as usize != all_uses
        {
            return None;
        }
        let cfg = CfgInfo::build(caller);
        let is_behind = |(mut at, failed): (LoweredBlockId, bool)| {
            let edge = if failed { then_block } else { else_block };
            (0..caller.blocks.len()).any(|_| match cfg.preds[at.0].as_slice() {
                [only] if *only == decides.id => at == edge,
                [only] => {
                    at = *only;
                    false
                }
                _ => false,
            })
        };
        found.flag_type = caller.locals.get(flag)?.type_id;
        used.into_iter().all(is_behind).then_some(found)
    }

    /// Gives the value, the error and the flag locals of their own.
    fn split(self, caller: &mut LoweredRoutine, result: Option<LoweredLocalId>) -> Outcome {
        let value_type = result.and_then(|result| caller.locals.get(result)?.type_id);
        let mut add = |type_id, uses: &[LoweredInstrId]| {
            let local = LoweredLocalId(caller.locals.len());
            caller.locals.push(LoweredLocal {
                id: local,
                type_id,
                name: None,
            });
            for &id in uses {
                if let Some(instr) = caller.instructions.get_mut(id) {
                    instr.kind = LoweredInstrKind::LoadLocal { local };
                }
            }
            local
        };
        let value = add(value_type, &self.values);
        let flag = add(self.flag_type, &self.checks);
        let error = add(Some(self.error_type), &self.errors);
        Outcome {
            value: Some(value),
            failure: Some((flag, error)),
        }
    }
}

fn perform_inline(
    caller: &mut LoweredRoutine,
    call_block_id: LoweredBlockId,
    call_pos: usize,
    callee: &LoweredRoutine,
    args: &[LoweredLocalId],
    outcome: Outcome,
) {
    let (tail_instrs, orig_term) = {
        let blk = caller.blocks.get_mut(call_block_id).expect("call block");
        let tail = blk.instructions.split_off(call_pos + 1);
        blk.instructions.pop();
        let term = blk.terminator.take();
        (tail, term)
    };

    let after_block_id = LoweredBlockId(caller.blocks.len());
    caller.blocks.push(LoweredBlock {
        id: after_block_id,
        instructions: tail_instrs,
        terminator: orig_term,
    });

    // Allocate remapped locals for every callee local.
    let mut local_map: HashMap<LoweredLocalId, LoweredLocalId> =
        HashMap::with_capacity(callee.locals.len());
    for local in callee.locals.iter() {
        let new_id = LoweredLocalId(caller.locals.len());
        caller.locals.push(LoweredLocal {
            id: new_id,
            type_id: local.type_id,
            name: None,
        });
        local_map.insert(local.id, new_id);
    }

    // Copy call arguments into remapped parameter locals before entering callee.
    for (&param_id, &arg_id) in callee.params.iter().zip(args.iter()) {
        let remapped_param = local_map[&param_id];
        let store_id = LoweredInstrId(caller.instructions.len());
        caller.instructions.push(LoweredInstr {
            id: store_id,
            result: None,
            kind: LoweredInstrKind::StoreLocal {
                local: remapped_param,
                value: arg_id,
            },
        });
        caller
            .blocks
            .get_mut(call_block_id)
            .expect("call block")
            .instructions
            .push(store_id);
    }

    // Reserve remapped block IDs for every callee block.
    let mut block_map: HashMap<LoweredBlockId, LoweredBlockId> =
        HashMap::with_capacity(callee.blocks.len());
    for blk in callee.blocks.iter() {
        let new_bid = LoweredBlockId(caller.blocks.len());
        caller.blocks.push(LoweredBlock {
            id: new_bid,
            instructions: Vec::new(),
            terminator: None,
        });
        block_map.insert(blk.id, new_bid);
    }

    let callee_entry_mapped = block_map[&callee.entry_block];
    caller
        .blocks
        .get_mut(call_block_id)
        .expect("call block")
        .terminator = Some(LoweredTerminator::Jump {
        target: callee_entry_mapped,
    });

    for blk in callee.blocks.iter() {
        let new_bid = block_map[&blk.id];
        let mut new_instrs = Vec::with_capacity(blk.instructions.len() + 1);
        for &old_iid in &blk.instructions {
            let old_instr = callee.instructions.get(old_iid).expect("callee instr");
            let new_iid = LoweredInstrId(caller.instructions.len());
            let new_kind = remap_instr_kind(&old_instr.kind, &local_map);
            let new_res = old_instr.result.map(|r| local_map[&r]);
            caller.instructions.push(LoweredInstr {
                id: new_iid,
                result: new_res,
                kind: new_kind,
            });
            if callee.proven_safe_instrs.contains(&old_iid) {
                caller.proven_safe_instrs.insert(new_iid);
            }
            caller.set_place(new_iid, callee.place(old_iid).cloned());
            new_instrs.push(new_iid);
        }

        let new_term = match blk.terminator.as_ref().expect("callee terminator") {
            term @ (LoweredTerminator::Return { value } | LoweredTerminator::Report { value }) => {
                let failed = matches!(term, LoweredTerminator::Report { .. });
                let into = match outcome.failure {
                    Some((_, error)) if failed => Some(error),
                    _ => outcome.value,
                };
                let mut add = |result, kind| {
                    let id = LoweredInstrId(caller.instructions.len());
                    caller.instructions.push(LoweredInstr { id, result, kind });
                    new_instrs.push(id);
                };
                if let (Some(local), Some(value)) = (into, value) {
                    let value = local_map[value];
                    add(None, LoweredInstrKind::StoreLocal { local, value });
                }
                if let Some((flag, _)) = outcome.failure {
                    let failed = LoweredOperand::Bool(failed);
                    add(Some(flag), LoweredInstrKind::Const(failed));
                }
                LoweredTerminator::Jump {
                    target: after_block_id,
                }
            }
            LoweredTerminator::Jump { target } => LoweredTerminator::Jump {
                target: block_map[target],
            },
            LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            } => LoweredTerminator::Branch {
                condition: local_map[condition],
                then_block: block_map[then_block],
                else_block: block_map[else_block],
            },
            LoweredTerminator::Switch {
                scrutinee,
                cases,
                default,
            } => LoweredTerminator::Switch {
                scrutinee: local_map[scrutinee],
                cases: cases
                    .iter()
                    .map(|(case, target)| {
                        let new_case = match case {
                            LoweredSwitchCase::Int(v) => LoweredSwitchCase::Int(*v),
                            LoweredSwitchCase::EntryVariant {
                                variant,
                                payload_binding,
                            } => LoweredSwitchCase::EntryVariant {
                                variant: variant.clone(),
                                payload_binding: payload_binding.map(|b| local_map[&b]),
                            },
                        };
                        (new_case, block_map[target])
                    })
                    .collect(),
                default: default.map(|d| block_map[&d]),
            },
            LoweredTerminator::Panic { value, place } => LoweredTerminator::Panic {
                value: value.map(|v| local_map[&v]),
                place: place.clone(),
            },
            LoweredTerminator::Unreachable => LoweredTerminator::Unreachable,
        };

        let target_blk = caller.blocks.get_mut(new_bid).expect("remapped block");
        target_blk.instructions = new_instrs;
        target_blk.terminator = Some(new_term);
    }
}

fn remap_place(
    path: &[LoweredPlaceProj],
    map: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> Vec<LoweredPlaceProj> {
    path.iter()
        .map(|proj| match proj {
            LoweredPlaceProj::Field(name) => LoweredPlaceProj::Field(name.clone()),
            LoweredPlaceProj::Index(idx) => LoweredPlaceProj::Index(map[idx]),
        })
        .collect()
}

fn remap_instr_kind(
    kind: &LoweredInstrKind,
    map: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> LoweredInstrKind {
    match kind {
        LoweredInstrKind::Const(op) => LoweredInstrKind::Const(match op {
            LoweredOperand::Local(l) => LoweredOperand::Local(map[l]),
            other => other.clone(),
        }),
        LoweredInstrKind::LoadGlobal { global } => LoweredInstrKind::LoadGlobal { global: *global },
        LoweredInstrKind::LoadLocal { local } => LoweredInstrKind::LoadLocal { local: map[local] },
        LoweredInstrKind::CloneLocal { local } => {
            LoweredInstrKind::CloneLocal { local: map[local] }
        }
        LoweredInstrKind::StoreLocal { local, value } => LoweredInstrKind::StoreLocal {
            local: map[local],
            value: map[value],
        },
        LoweredInstrKind::StoreGlobal { global, value } => LoweredInstrKind::StoreGlobal {
            global: *global,
            value: map[value],
        },
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => LoweredInstrKind::StoreField {
            base: map[base],
            path: remap_place(path, map),
            field: field.clone(),
            value: map[value],
        },
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => LoweredInstrKind::StoreIndex {
            base: map[base],
            path: remap_place(path, map),
            index: map[index],
            value: map[value],
        },
        LoweredInstrKind::ReadPlace { base, path } => LoweredInstrKind::ReadPlace {
            base: map[base],
            path: remap_place(path, map),
        },
        LoweredInstrKind::LengthOfPlace { base, path } => LoweredInstrKind::LengthOfPlace {
            base: map[base],
            path: remap_place(path, map),
        },
        LoweredInstrKind::Call {
            callee,
            args,
            error_type,
        } => LoweredInstrKind::Call {
            callee: *callee,
            args: args.iter().map(|a| map[a]).collect(),
            error_type: *error_type,
        },
        LoweredInstrKind::OptionalHasValue { operand } => LoweredInstrKind::OptionalHasValue {
            operand: map[operand],
        },
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => LoweredInstrKind::IntrinsicCall {
            intrinsic: *intrinsic,
            args: args.iter().map(|a| map[a]).collect(),
        },
        LoweredInstrKind::RuntimeHook {
            intrinsic,
            args,
            error_type,
        } => LoweredInstrKind::RuntimeHook {
            intrinsic: *intrinsic,
            args: args.iter().map(|a| map[a]).collect(),
            error_type: *error_type,
        },
        LoweredInstrKind::LengthOf { operand } => LoweredInstrKind::LengthOf {
            operand: map[operand],
        },
        LoweredInstrKind::TypeNameOf { operand } => LoweredInstrKind::TypeNameOf {
            operand: map[operand],
        },
        LoweredInstrKind::SizeOfValue { operand } => LoweredInstrKind::SizeOfValue {
            operand: map[operand],
        },
        LoweredInstrKind::ConstructRecord { type_id, fields } => {
            LoweredInstrKind::ConstructRecord {
                type_id: *type_id,
                fields: fields.iter().map(|(n, l)| (n.clone(), map[l])).collect(),
            }
        }
        LoweredInstrKind::ConstructEntry {
            type_id,
            variant,
            payload,
        } => LoweredInstrKind::ConstructEntry {
            type_id: *type_id,
            variant: variant.clone(),
            payload: payload.map(|p| map[&p]),
        },
        LoweredInstrKind::ConstructLinear {
            kind,
            type_id,
            elements,
        } => LoweredInstrKind::ConstructLinear {
            kind: *kind,
            type_id: *type_id,
            elements: elements.iter().map(|e| map[e]).collect(),
        },
        LoweredInstrKind::ConstructOptional { type_id, value } => {
            LoweredInstrKind::ConstructOptional {
                type_id: *type_id,
                value: value.map(|v| map[&v]),
            }
        }
        LoweredInstrKind::ConstructError { type_id, value } => LoweredInstrKind::ConstructError {
            type_id: *type_id,
            value: value.map(|v| map[&v]),
        },
        LoweredInstrKind::ConstructBorrow {
            type_id,
            owner,
            path,
            mutable,
        } => LoweredInstrKind::ConstructBorrow {
            type_id: *type_id,
            owner: map[owner],
            path: remap_place(path, map),
            mutable: *mutable,
        },
        LoweredInstrKind::ReadBorrow { borrow } => LoweredInstrKind::ReadBorrow {
            borrow: map[borrow],
        },
        LoweredInstrKind::GiveBackBorrow { borrow } => LoweredInstrKind::GiveBackBorrow {
            borrow: map[borrow],
        },
        LoweredInstrKind::FieldAccess { base, field } => LoweredInstrKind::FieldAccess {
            base: map[base],
            field: field.clone(),
        },
        LoweredInstrKind::IndexAccess { container, index } => LoweredInstrKind::IndexAccess {
            container: map[container],
            index: map[index],
        },
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => LoweredInstrKind::Cast {
            operand: map[operand],
            target_type: *target_type,
        },
        LoweredInstrKind::UnwrapShell { operand } => LoweredInstrKind::UnwrapShell {
            operand: map[operand],
        },
        LoweredInstrKind::ContainerMutate {
            base,
            path,
            op,
            args,
        } => LoweredInstrKind::ContainerMutate {
            base: map[base],
            path: remap_place(path, map),
            op: *op,
            args: args.iter().map(|a| map[a]).collect(),
        },
        LoweredInstrKind::CheckRecoverable { operand } => LoweredInstrKind::CheckRecoverable {
            operand: map[operand],
        },
        LoweredInstrKind::UnwrapRecoverable { operand } => LoweredInstrKind::UnwrapRecoverable {
            operand: map[operand],
        },
        LoweredInstrKind::ExtractRecoverableError { operand } => {
            LoweredInstrKind::ExtractRecoverableError {
                operand: map[operand],
            }
        }
        LoweredInstrKind::BinaryOp { op, left, right } => LoweredInstrKind::BinaryOp {
            op: *op,
            left: map[left],
            right: map[right],
        },
        LoweredInstrKind::UnaryOp { op, operand } => LoweredInstrKind::UnaryOp {
            op: *op,
            operand: map[operand],
        },
        other => other.clone(),
    }
}

fn recompute_reachable_routines(workspace: &LoweredWorkspace, plan: &mut DirectEligibilityPlan) {
    let mut by_id: HashMap<LoweredRoutineId, (&PackageIdentity, &LoweredRoutine)> = HashMap::new();
    for package in workspace.packages() {
        for (&rid, routine) in &package.routine_decls {
            by_id.insert(rid, (&package.identity, routine));
        }
    }

    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    if let Some(entry_id) = plan.entry_routine {
        visited.insert(entry_id);
        queue.push_back(entry_id);
    } else if !plan.abi_exported_routines.is_empty() {
        for &rid in &plan.abi_exported_routines {
            if visited.insert(rid) {
                queue.push_back(rid);
            }
        }
    } else {
        for &rid in workspace.entry_package().routine_decls.keys() {
            if plan.reachable_routines.contains(&rid) && visited.insert(rid) {
                queue.push_back(rid);
            }
        }
    }

    for (pkg_id, comp_idx) in &plan.reachable_logic_components {
        if let Some(logic) = workspace.package(pkg_id).and_then(|pkg| pkg.logic.as_ref()) {
            if let Some(stratum) = logic.strata.iter().find(|s| s.component == *comp_idx) {
                for &rel_id in &stratum.relations {
                    if let Some(rules) = logic.program.program().relation(rel_id).rules() {
                        for clause in &rules.clauses {
                            for lit in &clause.body {
                                if let fol_logic::Literal::Compare(cmp) = lit {
                                    collect_logic_expr_routines(
                                        &cmp.lhs,
                                        &logic.functions,
                                        &mut visited,
                                        &mut queue,
                                    );
                                    collect_logic_expr_routines(
                                        &cmp.rhs,
                                        &logic.functions,
                                        &mut visited,
                                        &mut queue,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    while let Some(rid) = queue.pop_front() {
        let Some(&(pkg_identity, routine)) = by_id.get(&rid) else {
            continue;
        };
        if classify_hosted_std_fast_path(pkg_identity, routine, workspace.type_table()).is_some() {
            continue;
        }
        if matches!(
            super::x86_64::classify_native_asm(routine, plan.arch),
            Some(
                super::x86_64::NativeAsmPlan::External(_)
                    | super::x86_64::NativeAsmPlan::BaselineOnly(_, _)
                    | super::x86_64::NativeAsmPlan::Dispatched {
                        baseline_arm: Some(_),
                        ..
                    }
            )
        ) {
            continue;
        }
        for block in routine.blocks.iter() {
            for &iid in &block.instructions {
                let Some(instr) = routine.instructions.get(iid) else {
                    continue;
                };
                match &instr.kind {
                    LoweredInstrKind::Call { callee, .. }
                    | LoweredInstrKind::SpawnCall { callee, .. }
                    | LoweredInstrKind::AsyncCall { callee, .. } => {
                        if visited.insert(*callee) {
                            queue.push_back(*callee);
                        }
                    }
                    LoweredInstrKind::RoutineRef { routine: target }
                    | LoweredInstrKind::ClosureRef {
                        routine: target, ..
                    } => {
                        if visited.insert(*target) {
                            queue.push_back(*target);
                        }
                    }
                    LoweredInstrKind::FinalizeEach {
                        callee,
                        secondary_callee,
                        ..
                    } => {
                        if visited.insert(*callee) {
                            queue.push_back(*callee);
                        }
                        if let Some(sec) = secondary_callee {
                            if visited.insert(*sec) {
                                queue.push_back(*sec);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    plan.reachable_routines = visited;
}

fn collect_logic_expr_routines(
    expr: &fol_logic::Expr,
    functions: &[LoweredRoutineId],
    visited: &mut BTreeSet<LoweredRoutineId>,
    queue: &mut VecDeque<LoweredRoutineId>,
) {
    match expr {
        fol_logic::Expr::Var(_) | fol_logic::Expr::Const(_) => {}
        fol_logic::Expr::Neg { operand, .. } => {
            collect_logic_expr_routines(operand, functions, visited, queue);
        }
        fol_logic::Expr::Arith { lhs, rhs, .. } => {
            collect_logic_expr_routines(lhs, functions, visited, queue);
            collect_logic_expr_routines(rhs, functions, visited, queue);
        }
        fol_logic::Expr::Call { function, args } => {
            if let Some(&rid) = functions.get(function.index()) {
                if visited.insert(rid) {
                    queue.push_back(rid);
                }
            }
            for arg in args {
                collect_logic_expr_routines(arg, functions, visited, queue);
            }
        }
    }
}

/// Merges single-predecessor jump chains and compacts unreachable blocks and dead instructions.
fn simplify_cfg(routine: &mut LoweredRoutine) -> bool {
    let mut changed = false;

    // Merge A -> Jump(B) when B has exactly one predecessor (A) and B != entry_block.
    loop {
        let mut pred_count = vec![0usize; routine.blocks.len()];
        for blk in routine.blocks.iter() {
            if let Some(term) = &blk.terminator {
                for_each_term_target(term, |t| {
                    if t.0 < pred_count.len() {
                        pred_count[t.0] += 1;
                    }
                });
            }
        }
        let mut merged_one = false;
        for b_idx in 0..routine.blocks.len() {
            let bid = LoweredBlockId(b_idx);
            let Some(LoweredTerminator::Jump { target }) =
                routine.blocks.get(bid).and_then(|b| b.terminator.as_ref())
            else {
                continue;
            };
            let target = *target;
            if target == bid || target == routine.entry_block || pred_count[target.0] != 1 {
                continue;
            }
            let (target_instrs, target_term) = {
                let tb = routine.blocks.get_mut(target).expect("target block");
                (std::mem::take(&mut tb.instructions), tb.terminator.take())
            };
            let src_blk = routine.blocks.get_mut(bid).expect("source block");
            src_blk.instructions.extend(target_instrs);
            src_blk.terminator = target_term;
            merged_one = true;
            changed = true;
            break;
        }
        if !merged_one {
            break;
        }
    }

    changed |= compact_blocks_and_instrs(routine);
    changed
}

fn compact_blocks_and_instrs(routine: &mut LoweredRoutine) -> bool {
    let n_blocks = routine.blocks.len();
    if n_blocks == 0 {
        return false;
    }

    // BFS reachable blocks from entry_block.
    let mut reachable = vec![false; n_blocks];
    let mut queue = VecDeque::new();
    if routine.entry_block.0 < n_blocks {
        reachable[routine.entry_block.0] = true;
        queue.push_back(routine.entry_block);
    }
    while let Some(bid) = queue.pop_front() {
        if let Some(term) = routine.blocks.get(bid).and_then(|b| b.terminator.as_ref()) {
            for_each_term_target(term, |t| {
                if t.0 < n_blocks && !reachable[t.0] {
                    reachable[t.0] = true;
                    queue.push_back(t);
                }
            });
        }
    }

    let mut live_instr_set = vec![false; routine.instructions.len()];
    for blk in routine.blocks.iter() {
        if reachable[blk.id.0] {
            for &iid in &blk.instructions {
                if iid.0 < live_instr_set.len() {
                    live_instr_set[iid.0] = true;
                }
            }
        }
    }

    let all_blocks_live = reachable.iter().all(|&r| r);
    let all_instrs_live = live_instr_set.iter().all(|&l| l);
    if all_blocks_live && all_instrs_live {
        return false;
    }

    let mut block_map: HashMap<LoweredBlockId, LoweredBlockId> = HashMap::new();
    let mut new_blocks = IdTable::new();
    let mut instr_map: HashMap<LoweredInstrId, LoweredInstrId> = HashMap::new();
    let mut new_instrs = IdTable::new();
    let mut new_proven_safe = BTreeSet::new();
    let mut new_places = Vec::new();

    for blk in routine.blocks.iter() {
        if reachable[blk.id.0] {
            let new_bid = LoweredBlockId(block_map.len());
            block_map.insert(blk.id, new_bid);
        }
    }

    for blk in routine.blocks.iter() {
        if !reachable[blk.id.0] {
            continue;
        }
        let new_bid = block_map[&blk.id];
        let mut remapped_instrs = Vec::with_capacity(blk.instructions.len());
        for &old_iid in &blk.instructions {
            let new_iid = if let Some(&mapped) = instr_map.get(&old_iid) {
                mapped
            } else {
                let old_instr = routine.instructions.get(old_iid).expect("live instr");
                let nid = LoweredInstrId(new_instrs.len());
                new_instrs.push(LoweredInstr {
                    id: nid,
                    result: old_instr.result,
                    kind: old_instr.kind.clone(),
                });
                if routine.proven_safe_instrs.contains(&old_iid) {
                    new_proven_safe.insert(nid);
                }
                new_places.push(routine.place(old_iid).cloned());
                instr_map.insert(old_iid, nid);
                nid
            };
            remapped_instrs.push(new_iid);
        }

        let new_term = blk.terminator.as_ref().map(|term| match term {
            LoweredTerminator::Jump { target } => LoweredTerminator::Jump {
                target: block_map[target],
            },
            LoweredTerminator::Branch {
                condition,
                then_block,
                else_block,
            } => LoweredTerminator::Branch {
                condition: *condition,
                then_block: block_map[then_block],
                else_block: block_map[else_block],
            },
            LoweredTerminator::Switch {
                scrutinee,
                cases,
                default,
            } => LoweredTerminator::Switch {
                scrutinee: *scrutinee,
                cases: cases
                    .iter()
                    .map(|(c, t)| (c.clone(), block_map[t]))
                    .collect(),
                default: default.map(|d| block_map[&d]),
            },
            other => other.clone(),
        });

        new_blocks.push(LoweredBlock {
            id: new_bid,
            instructions: remapped_instrs,
            terminator: new_term,
        });
    }

    routine.entry_block = block_map[&routine.entry_block];
    routine.loop_headers = routine
        .loop_headers
        .iter()
        .filter_map(|&(node, bid)| block_map.get(&bid).map(|&nb| (node, nb)))
        .collect();
    routine.blocks = new_blocks;
    routine.instructions = new_instrs;
    routine.proven_safe_instrs = new_proven_safe;
    routine.set_places(new_places);
    true
}

/// The operands that an instruction only looks at, if they are texts or routines.
fn looked_at(kind: &mut LoweredInstrKind) -> Vec<&mut LoweredLocalId> {
    match kind {
        LoweredInstrKind::CallIndirect { callee, .. } => vec![callee],
        LoweredInstrKind::BinaryOp { left, right, .. } => vec![left, right],
        _ => Vec::new(),
    }
}

/// Reads texts and routine values where they are kept, without a copy made for
/// the instruction that looks at them.
fn read_values_in_place(routine: &mut LoweredRoutine, type_info: &TypeInfo) {
    const FAR: usize = 64;
    let recoverable = compute_recoverable_locals(routine);
    let (defs, reads) = count_defs_and_reads(routine);
    let changed: HashSet<LoweredLocalId> = routine
        .instructions
        .iter()
        .filter_map(|instr| match instr.kind {
            LoweredInstrKind::ConstructBorrow {
                owner,
                mutable: true,
                ..
            } => Some(owner),
            _ => None,
        })
        .collect();
    let counted: Vec<bool> = routine
        .locals
        .iter()
        .map(|local| {
            let ty = local.type_id.and_then(|ty| type_info.get_resolved(ty));
            let text = LoweredType::Builtin(LoweredBuiltinType::Str);
            ty.is_some_and(|ty| *ty == text || matches!(ty, LoweredType::Routine(_)))
        })
        .collect();
    let is_kept = |local: &LoweredLocalId| {
        !routine.mutex_params.contains(local)
            && !recoverable.contains(local)
            && !changed.contains(local)
    };
    let type_of = |local: LoweredLocalId| routine.locals.get(local).and_then(|kept| kept.type_id);
    let mut moved = Vec::new();
    for block in routine.blocks.iter() {
        for (at, &id) in block.instructions.iter().enumerate() {
            let Some(mut kind) = routine.instructions.get(id).map(|instr| instr.kind.clone())
            else {
                continue;
            };
            for (nth, copy) in looked_at(&mut kind).into_iter().enumerate() {
                let once = defs[copy.0] == 1 && reads[copy.0] == 1;
                if !counted[copy.0] || !once || !is_kept(copy) {
                    continue;
                }
                let mut passed = Vec::new();
                for &earlier in block.instructions[..at].iter().rev().take(FAR) {
                    let Some(instr) = routine.instructions.get(earlier) else {
                        break;
                    };
                    if instr.result != Some(*copy) {
                        passed.push(instr);
                        continue;
                    }
                    if let LoweredInstrKind::LoadLocal { local: kept } = instr.kind {
                        let stays = !passed.iter().any(|instr| instr_writes_local(instr, kept));
                        if stays && is_kept(&kept) && type_of(kept) == type_of(*copy) {
                            moved.push((block.id, earlier, id, nth, kept));
                        }
                    }
                    break;
                }
            }
        }
    }
    for (block, load, user, nth, kept) in moved {
        if let Some(instr) = routine.instructions.get_mut(user) {
            if let Some(operand) = looked_at(&mut instr.kind).into_iter().nth(nth) {
                *operand = kept;
            }
        }
        if let Some(block) = routine.blocks.get_mut(block) {
            block.instructions.retain(|&id| id != load);
        }
    }
}

fn propagate_copies_and_dce(routine: &mut LoweredRoutine, type_info: &TypeInfo) -> bool {
    let local_count = routine.locals.len();
    if local_count == 0 || routine.instructions.is_empty() {
        return false;
    }

    let recoverable = compute_recoverable_locals(routine);
    let mut address_taken = vec![false; local_count];
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            if let Some(instr) = routine.instructions.get(iid) {
                if let LoweredInstrKind::ConstructBorrow { owner, .. } = &instr.kind {
                    if owner.0 < local_count {
                        address_taken[owner.0] = true;
                    }
                }
            }
        }
    }

    let mut changed = false;

    // 0. Global single-def copy propagation (eliminates inlined parameter copies across blocks).
    changed |= propagate_global_single_def_copies(routine, &recoverable, &address_taken, type_info);

    // 1. Intra-block copy propagation for LoadLocal and unnamed StoreLocal temps.
    for b_idx in 0..routine.blocks.len() {
        let instr_ids = routine
            .blocks
            .get(LoweredBlockId(b_idx))
            .unwrap()
            .instructions
            .clone();
        let mut alias: HashMap<LoweredLocalId, LoweredLocalId> = HashMap::new();

        for &iid in &instr_ids {
            let rewritten = {
                let Some(instr) = routine.instructions.get_mut(iid) else {
                    continue;
                };
                let mut r = false;
                if let LoweredInstrKind::LengthOfPlace { base, path } = &instr.kind {
                    if path.is_empty() {
                        instr.kind = LoweredInstrKind::LengthOf { operand: *base };
                        r = true;
                    }
                }
                if !alias.is_empty() {
                    r |= rewrite_instr_reads(&mut instr.kind, &alias);
                }
                r
            };
            if rewritten {
                changed = true;
            }

            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            let copy_edge = match &instr.kind {
                LoweredInstrKind::LoadLocal { local } => instr.result.map(|res| (res, *local)),
                LoweredInstrKind::StoreLocal { local, value } => Some((*local, *value)),
                _ => None,
            };

            invalidate_aliases_for_instr(instr, &mut alias, &address_taken, routine, type_info);

            if let Some((dst, src)) = copy_edge {
                if dst != src && can_alias_copy(routine, &recoverable, type_info, dst, src) {
                    let root = alias.get(&src).copied().unwrap_or(src);
                    if root != dst {
                        alias.insert(dst, root);
                    }
                }
            }
        }

        if !alias.is_empty() {
            if let Some(term) = routine
                .blocks
                .get_mut(LoweredBlockId(b_idx))
                .and_then(|b| b.terminator.as_mut())
            {
                if rewrite_term_reads(term, &alias) {
                    changed = true;
                }
            }
        }
    }

    // 2. Fold `tmp = PureOp(...); StoreLocal { local: dst, value: tmp }` -> `dst = PureOp(...)`.
    let (def_counts, read_counts) = count_defs_and_reads(routine);
    for b_idx in 0..routine.blocks.len() {
        let instr_ids = routine
            .blocks
            .get(LoweredBlockId(b_idx))
            .unwrap()
            .instructions
            .clone();
        let mut removed = HashSet::new();
        for pair in instr_ids.windows(2) {
            let prod_id = pair[0];
            let store_id = pair[1];
            let Some(store_instr) = routine.instructions.get(store_id) else {
                continue;
            };
            let LoweredInstrKind::StoreLocal {
                local: dst,
                value: tmp,
            } = store_instr.kind
            else {
                continue;
            };
            let Some(prod_instr) = routine.instructions.get(prod_id) else {
                continue;
            };
            if prod_instr.result != Some(tmp) || tmp == dst {
                continue;
            }
            if !can_fold_into_store(
                routine,
                &recoverable,
                &address_taken,
                &def_counts,
                &read_counts,
                type_info,
                prod_instr,
                dst,
                tmp,
            ) {
                continue;
            }
            routine.instructions.get_mut(prod_id).unwrap().result = Some(dst);
            removed.insert(store_id);
            changed = true;
        }
        if !removed.is_empty() {
            routine
                .blocks
                .get_mut(LoweredBlockId(b_idx))
                .unwrap()
                .instructions
                .retain(|id| !removed.contains(id));
        }
    }

    // 3. Eliminate dead pure unnamed definitions and dead unnamed StoreLocal instructions.
    loop {
        let (def_counts, read_counts) = count_defs_and_reads(routine);
        let mut removed_any = false;
        for b_idx in 0..routine.blocks.len() {
            let old_instrs = routine
                .blocks
                .get(LoweredBlockId(b_idx))
                .unwrap()
                .instructions
                .clone();
            let before = old_instrs.len();
            let kept: Vec<LoweredInstrId> = old_instrs
                .into_iter()
                .filter(|&iid| {
                    let Some(instr) = routine.instructions.get(iid) else {
                        return false;
                    };
                    !is_dead_removable_instr(
                        routine,
                        &recoverable,
                        &address_taken,
                        &def_counts,
                        &read_counts,
                        type_info,
                        instr,
                    )
                })
                .collect();
            if kept.len() != before {
                routine
                    .blocks
                    .get_mut(LoweredBlockId(b_idx))
                    .unwrap()
                    .instructions = kept;
                removed_any = true;
                changed = true;
            }
        }
        if !removed_any {
            break;
        }
    }

    changed
}

fn propagate_global_single_def_copies(
    routine: &mut LoweredRoutine,
    recoverable: &HashSet<LoweredLocalId>,
    address_taken: &[bool],
    type_info: &TypeInfo,
) -> bool {
    let n_locals = routine.locals.len();
    let n_blocks = routine.blocks.len();
    if n_locals == 0 || n_blocks == 0 {
        return false;
    }

    let param_set: HashSet<LoweredLocalId> = routine.params.iter().copied().collect();
    let mut write_counts = vec![0u32; n_locals];
    let mut def_site: Vec<Option<(LoweredBlockId, usize)>> = vec![None; n_locals];
    let mut copy_source: Vec<Option<LoweredLocalId>> = vec![None; n_locals];
    let mut read_sites: Vec<Vec<(LoweredBlockId, Option<usize>)>> = vec![Vec::new(); n_locals];
    let mut reads_buf = Vec::new();

    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            reads_buf.clear();
            collect_instr_reads(&instr.kind, &mut reads_buf);
            for &r in &reads_buf {
                if r.0 < n_locals {
                    read_sites[r.0].push((blk.id, Some(pos)));
                }
            }
            if let Some(res) = instr.result {
                if res.0 < n_locals {
                    write_counts[res.0] = write_counts[res.0].saturating_add(1);
                    def_site[res.0] = Some((blk.id, pos));
                    if let LoweredInstrKind::LoadLocal { local } = instr.kind {
                        copy_source[res.0] = Some(local);
                    }
                }
            }
            match &instr.kind {
                LoweredInstrKind::StoreLocal { local, value } => {
                    if local.0 < n_locals {
                        write_counts[local.0] = write_counts[local.0].saturating_add(1);
                        def_site[local.0] = Some((blk.id, pos));
                        copy_source[local.0] = Some(*value);
                    }
                }
                LoweredInstrKind::StoreField { base: local, .. }
                | LoweredInstrKind::StoreIndex { base: local, .. }
                | LoweredInstrKind::ContainerMutate { base: local, .. }
                | LoweredInstrKind::RelationOp { base: local, .. }
                | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
                | LoweredInstrKind::ConstructBorrow { owner: local, .. } => {
                    if local.0 < n_locals {
                        write_counts[local.0] = write_counts[local.0].saturating_add(2);
                    }
                }
                _ => {}
            }
        }
        if let Some(term) = &blk.terminator {
            reads_buf.clear();
            collect_term_reads(term, &mut reads_buf);
            for &r in &reads_buf {
                if r.0 < n_locals {
                    read_sites[r.0].push((blk.id, None));
                }
            }
            if let LoweredTerminator::Switch { cases, .. } = term {
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(b),
                        ..
                    } = case
                    {
                        if b.0 < n_locals {
                            write_counts[b.0] = write_counts[b.0].saturating_add(2);
                        }
                    }
                }
            }
        }
    }

    let cfg = CfgInfo::build(routine);

    // Mark blocks inside any natural loop so loop-variant single-def locals are excluded.
    let mut in_loop = vec![false; n_blocks];
    if n_blocks >= 2 {
        for h_idx in 0..n_blocks {
            let header = LoweredBlockId(h_idx);
            let latches: Vec<LoweredBlockId> = cfg.preds[h_idx]
                .iter()
                .copied()
                .filter(|&p| cfg.dominates(header, p))
                .collect();
            if latches.is_empty() {
                continue;
            }
            let mut visited = HashSet::new();
            visited.insert(header);
            let mut work = VecDeque::new();
            for latch in latches {
                if visited.insert(latch) {
                    work.push_back(latch);
                }
            }
            while let Some(cur) = work.pop_front() {
                for &pred in &cfg.preds[cur.0] {
                    if visited.insert(pred) {
                        work.push_back(pred);
                    }
                }
            }
            for bid in visited {
                in_loop[bid.0] = true;
            }
        }
    }

    let mut global_alias: HashMap<LoweredLocalId, LoweredLocalId> = HashMap::new();
    for idx in 0..n_locals {
        let dst = LoweredLocalId(idx);
        if write_counts[idx] != 1
            || param_set.contains(&dst)
            || routine.body_result == Some(dst)
            || address_taken.get(idx).copied().unwrap_or(true)
        {
            continue;
        }
        let Some((dst_blk, dst_pos)) = def_site[idx] else {
            continue;
        };
        let Some(src) = copy_source[idx] else {
            continue;
        };
        if dst == src
            || address_taken.get(src.0).copied().unwrap_or(true)
            || !can_alias_copy(routine, recoverable, type_info, dst, src)
        {
            continue;
        }
        let src_is_valid = if param_set.contains(&src) {
            write_counts[src.0] == 0
        } else if write_counts[src.0] == 1 {
            match def_site[src.0] {
                Some((src_blk, src_pos)) => {
                    let dominates_dst = (src_blk == dst_blk && src_pos < dst_pos)
                        || (src_blk != dst_blk && cfg.dominates(src_blk, dst_blk));
                    let invariant =
                        !in_loop[src_blk.0] || (src_blk == dst_blk && src_pos < dst_pos);
                    dominates_dst && invariant
                }
                None => false,
            }
        } else {
            false
        };
        if !src_is_valid {
            continue;
        }
        if !cfg.def_strictly_dominates_all(dst_blk, dst_pos, &read_sites[idx]) {
            continue;
        }
        global_alias.insert(dst, src);
    }

    if global_alias.is_empty() {
        return false;
    }

    // Resolve transitive alias chains.
    let keys: Vec<LoweredLocalId> = global_alias.keys().copied().collect();
    for k in keys {
        let mut cur = k;
        let mut steps = 0;
        while let Some(&next) = global_alias.get(&cur) {
            cur = next;
            steps += 1;
            if steps > global_alias.len() {
                break;
            }
        }
        if cur != k {
            global_alias.insert(k, cur);
        }
    }

    let mut changed = false;
    for b_idx in 0..n_blocks {
        let instr_ids = routine
            .blocks
            .get(LoweredBlockId(b_idx))
            .unwrap()
            .instructions
            .clone();
        for iid in instr_ids {
            if let Some(instr) = routine.instructions.get_mut(iid) {
                changed |= rewrite_instr_reads(&mut instr.kind, &global_alias);
            }
        }
        if let Some(term) = routine
            .blocks
            .get_mut(LoweredBlockId(b_idx))
            .and_then(|b| b.terminator.as_mut())
        {
            changed |= rewrite_term_reads(term, &global_alias);
        }
    }
    changed
}

fn can_alias_copy(
    routine: &LoweredRoutine,
    recoverable: &HashSet<LoweredLocalId>,
    type_info: &TypeInfo,
    dst: LoweredLocalId,
    src: LoweredLocalId,
) -> bool {
    let Some(dst_local) = routine.locals.get(dst) else {
        return false;
    };
    if dst_local.name.is_some()
        || routine.params.contains(&dst)
        || routine.mutex_params.contains(&dst)
        || routine.mutex_params.contains(&src)
        || recoverable.contains(&dst)
        || recoverable.contains(&src)
    {
        return false;
    }
    let (Some(dst_ty), Some(src_ty)) = (
        dst_local.type_id,
        routine.locals.get(src).and_then(|l| l.type_id),
    ) else {
        return false;
    };
    if !type_info.same_storage_type(dst_ty, src_ty) {
        return false;
    }
    if type_info.needs_drop(dst_ty)
        || type_info.needs_clone(dst_ty)
        || type_info.is_mut_borrowed(dst_ty)
    {
        return false;
    }
    true
}

fn invalidate_aliases_for_instr(
    instr: &LoweredInstr,
    alias: &mut HashMap<LoweredLocalId, LoweredLocalId>,
    address_taken: &[bool],
    routine: &LoweredRoutine,
    type_info: &TypeInfo,
) {
    if alias.is_empty() {
        return;
    }
    if let Some(res) = instr.result {
        alias.retain(|&k, &mut v| k != res && v != res);
    }
    let mut clobber_local = |target: LoweredLocalId| {
        alias.retain(|&k, &mut v| k != target && v != target);
    };
    let mut may_mutate_memory = false;
    match &instr.kind {
        LoweredInstrKind::StoreLocal { local, .. } => {
            clobber_local(*local);
            if routine
                .locals
                .get(*local)
                .and_then(|l| l.type_id)
                .is_some_and(|t| type_info.is_mut_borrowed(t))
            {
                may_mutate_memory = true;
            }
        }
        LoweredInstrKind::StoreField { base, .. }
        | LoweredInstrKind::StoreIndex { base, .. }
        | LoweredInstrKind::ContainerMutate { base, .. }
        | LoweredInstrKind::RelationOp { base, .. }
        | LoweredInstrKind::ConstructBorrow { owner: base, .. }
        | LoweredInstrKind::StoreMutexValue { mutex: base, .. }
        | LoweredInstrKind::DropLocal { local: base } => {
            clobber_local(*base);
            may_mutate_memory = true;
        }
        LoweredInstrKind::Call { .. }
        | LoweredInstrKind::CallIndirect { .. }
        | LoweredInstrKind::SpawnCall { .. }
        | LoweredInstrKind::AsyncCall { .. }
        | LoweredInstrKind::ForeignCall(_)
        | LoweredInstrKind::RuntimeHook { .. }
        | LoweredInstrKind::StoreDeref { .. }
        | LoweredInstrKind::FinalizeEach { .. }
        | LoweredInstrKind::ConstructRelation { .. }
        | LoweredInstrKind::Query(_) => {
            may_mutate_memory = true;
        }
        _ => {}
    }
    if may_mutate_memory {
        alias.retain(|_, &mut v| {
            let is_addr_taken = address_taken.get(v.0).copied().unwrap_or(true);
            let is_ptr_or_bor = routine
                .locals
                .get(v)
                .and_then(|l| l.type_id)
                .is_some_and(|t| type_info.is_borrowed(t) || type_info.is_pointer(t));
            !is_addr_taken && !is_ptr_or_bor
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn can_fold_into_store(
    routine: &LoweredRoutine,
    recoverable: &HashSet<LoweredLocalId>,
    address_taken: &[bool],
    def_counts: &[u32],
    read_counts: &[u32],
    type_info: &TypeInfo,
    prod_instr: &LoweredInstr,
    dst: LoweredLocalId,
    tmp: LoweredLocalId,
) -> bool {
    let Some(tmp_local) = routine.locals.get(tmp) else {
        return false;
    };
    let Some(dst_local) = routine.locals.get(dst) else {
        return false;
    };
    if tmp_local.name.is_some()
        || routine.params.contains(&tmp)
        || routine.body_result == Some(tmp)
        || routine.mutex_params.contains(&tmp)
        || routine.mutex_params.contains(&dst)
        || recoverable.contains(&tmp)
        || recoverable.contains(&dst)
        || address_taken.get(tmp.0).copied().unwrap_or(true)
        || def_counts.get(tmp.0).copied().unwrap_or(0) != 1
        || read_counts.get(tmp.0).copied().unwrap_or(0) != 1
    {
        return false;
    }
    let (Some(tmp_ty), Some(dst_ty)) = (tmp_local.type_id, dst_local.type_id) else {
        return false;
    };
    if !type_info.same_storage_type(tmp_ty, dst_ty)
        || type_info.needs_drop(dst_ty)
        || type_info.needs_clone(dst_ty)
        || type_info.is_mut_borrowed(dst_ty)
        || !type_info.is_scalar_foldable_value(dst_ty)
    {
        return false;
    }
    match &prod_instr.kind {
        LoweredInstrKind::Const(op) => !matches!(op, LoweredOperand::Local(_)),
        LoweredInstrKind::BinaryOp { .. }
        | LoweredInstrKind::UnaryOp { .. }
        | LoweredInstrKind::LengthOf { .. } => true,
        LoweredInstrKind::IndexAccess { container, .. } => {
            *container != dst
                && routine
                    .locals
                    .get(*container)
                    .and_then(|l| l.type_id)
                    .is_some_and(|t| type_info.is_linear_container(t))
        }
        _ => false,
    }
}

fn is_dead_removable_instr(
    routine: &LoweredRoutine,
    recoverable: &HashSet<LoweredLocalId>,
    address_taken: &[bool],
    def_counts: &[u32],
    read_counts: &[u32],
    type_info: &TypeInfo,
    instr: &LoweredInstr,
) -> bool {
    if let LoweredInstrKind::StoreLocal { local, value } = &instr.kind {
        let Some(dst_local) = routine.locals.get(*local) else {
            return false;
        };
        if dst_local.name.is_some()
            || routine.params.contains(local)
            || routine.body_result == Some(*local)
            || routine.mutex_params.contains(local)
            || routine.mutex_params.contains(value)
            || recoverable.contains(local)
            || address_taken.get(local.0).copied().unwrap_or(true)
            || read_counts.get(local.0).copied().unwrap_or(1) != 0
        {
            return false;
        }
        return dst_local.type_id.is_some_and(|ty| {
            !type_info.needs_drop(ty)
                && !type_info.needs_clone(ty)
                && !type_info.is_mut_borrowed(ty)
        });
    }

    let Some(res) = instr.result else {
        return false;
    };
    let Some(res_local) = routine.locals.get(res) else {
        return false;
    };
    if res_local.name.is_some()
        || routine.params.contains(&res)
        || routine.body_result == Some(res)
        || routine.mutex_params.contains(&res)
        || recoverable.contains(&res)
        || address_taken.get(res.0).copied().unwrap_or(true)
        || def_counts.get(res.0).copied().unwrap_or(0) != 1
        || read_counts.get(res.0).copied().unwrap_or(1) != 0
    {
        return false;
    }
    let Some(res_ty) = res_local.type_id else {
        return false;
    };
    if type_info.needs_drop(res_ty) || type_info.needs_clone(res_ty) {
        return false;
    }

    match &instr.kind {
        LoweredInstrKind::Const(_) => true,
        LoweredInstrKind::LoadLocal { local } => !routine.mutex_params.contains(local),
        LoweredInstrKind::LengthOf { operand } => !routine.mutex_params.contains(operand),
        LoweredInstrKind::UnaryOp { op, operand } => {
            !routine.mutex_params.contains(operand)
                && (*op == LoweredUnaryOp::Not || routine.proven_safe_instrs.contains(&instr.id))
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            if routine.mutex_params.contains(left) || routine.mutex_params.contains(right) {
                return false;
            }
            let pure_op = matches!(
                op,
                LoweredBinaryOp::Eq
                    | LoweredBinaryOp::Ne
                    | LoweredBinaryOp::Lt
                    | LoweredBinaryOp::Le
                    | LoweredBinaryOp::Gt
                    | LoweredBinaryOp::Ge
                    | LoweredBinaryOp::And
                    | LoweredBinaryOp::Or
                    | LoweredBinaryOp::Xor
            );
            let float_arith = routine
                .locals
                .get(*left)
                .and_then(|l| l.type_id)
                .and_then(|t| type_info.peel_borrows_and_owned(t))
                .and_then(|t| type_info.table.get(t))
                .is_some_and(|t| matches!(t, LoweredType::Builtin(LoweredBuiltinType::Float(_))));
            pure_op || float_arith || routine.proven_safe_instrs.contains(&instr.id)
        }
        _ => false,
    }
}

fn count_defs_and_reads(routine: &LoweredRoutine) -> (Vec<u32>, Vec<u32>) {
    let n = routine.locals.len();
    let mut defs = vec![0u32; n];
    let mut reads = vec![0u32; n];
    for &p in &routine.params {
        if p.0 < n {
            defs[p.0] = defs[p.0].saturating_add(2);
        }
    }
    let mut tmp_reads = Vec::new();
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            if let Some(res) = instr.result {
                if res.0 < n {
                    defs[res.0] = defs[res.0].saturating_add(1);
                }
            }
            match &instr.kind {
                LoweredInstrKind::StoreLocal { local, .. }
                | LoweredInstrKind::StoreField { base: local, .. }
                | LoweredInstrKind::StoreIndex { base: local, .. }
                | LoweredInstrKind::ContainerMutate { base: local, .. }
                | LoweredInstrKind::RelationOp { base: local, .. }
                | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
                | LoweredInstrKind::ConstructBorrow { owner: local, .. } => {
                    if local.0 < n {
                        defs[local.0] = defs[local.0].saturating_add(2);
                    }
                }
                _ => {}
            }
            tmp_reads.clear();
            collect_instr_reads(&instr.kind, &mut tmp_reads);
            for &r in &tmp_reads {
                if r.0 < n {
                    reads[r.0] = reads[r.0].saturating_add(1);
                }
            }
        }
        if let Some(term) = &blk.terminator {
            if let LoweredTerminator::Switch { cases, .. } = term {
                for (case, _) in cases {
                    if let LoweredSwitchCase::EntryVariant {
                        payload_binding: Some(b),
                        ..
                    } = case
                    {
                        if b.0 < n {
                            defs[b.0] = defs[b.0].saturating_add(2);
                        }
                    }
                }
            }
            tmp_reads.clear();
            collect_term_reads(term, &mut tmp_reads);
            for &r in &tmp_reads {
                if r.0 < n {
                    reads[r.0] = reads[r.0].saturating_add(1);
                }
            }
        }
    }
    (defs, reads)
}

fn collect_all_read_sites(routine: &LoweredRoutine) -> Vec<Vec<(LoweredBlockId, Option<usize>)>> {
    let n = routine.locals.len();
    let mut read_sites = vec![Vec::new(); n];
    let mut buf = Vec::new();
    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            if let Some(instr) = routine.instructions.get(iid) {
                buf.clear();
                collect_instr_reads(&instr.kind, &mut buf);
                for &r in &buf {
                    if r.0 < n {
                        read_sites[r.0].push((blk.id, Some(pos)));
                    }
                }
            }
        }
        if let Some(term) = &blk.terminator {
            buf.clear();
            collect_term_reads(term, &mut buf);
            for &r in &buf {
                if r.0 < n {
                    read_sites[r.0].push((blk.id, None));
                }
            }
        }
    }
    read_sites
}

fn simplify_algebra(
    routine: &mut LoweredRoutine,
    type_info: &TypeInfo,
    pointer_width: u16,
) -> bool {
    let n = routine.locals.len();
    if n == 0 || routine.instructions.is_empty() {
        return false;
    }

    let cfg = CfgInfo::build(routine);
    let (def_counts, _) = count_defs_and_reads(routine);
    let read_sites = collect_all_read_sites(routine);
    let mut const_vals: Vec<Option<LoweredOperand>> = vec![None; n];
    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            if let Some(instr) = routine.instructions.get(iid) {
                if let (Some(res), LoweredInstrKind::Const(op)) = (instr.result, &instr.kind) {
                    if res.0 < n
                        && def_counts[res.0] == 1
                        && cfg.def_strictly_dominates_all(blk.id, pos, &read_sites[res.0])
                    {
                        const_vals[res.0] = Some(op.clone());
                    }
                }
            }
        }
    }

    let mut changed = false;
    let mut iter_changed = true;
    while iter_changed {
        iter_changed = false;
        for blk_idx in 0..routine.blocks.len() {
            let blk_id = LoweredBlockId(blk_idx);
            let instr_ids = routine.blocks.get(blk_id).unwrap().instructions.clone();
            for (pos, iid) in instr_ids.into_iter().enumerate() {
                let Some(instr) = routine.instructions.get(iid) else {
                    continue;
                };
                let Some(res) = instr.result else {
                    continue;
                };
                let res_ty_id = routine.locals.get(res).and_then(|l| l.type_id);
                let res_type = res_ty_id.and_then(|id| type_info.get_resolved(id));
                let single_def_res = res.0 < n
                    && def_counts[res.0] == 1
                    && cfg.def_strictly_dominates_all(blk_id, pos, &read_sites[res.0]);

                let replacement: Option<(LoweredInstrKind, Option<LoweredOperand>)> =
                    match &instr.kind {
                        LoweredInstrKind::UnaryOp { op, operand } => const_vals
                            .get(operand.0)
                            .and_then(|v| v.as_ref())
                            .and_then(|v| fold_unary(*op, v, res_type, pointer_width))
                            .map(|val| (LoweredInstrKind::Const(val.clone()), Some(val))),
                        LoweredInstrKind::BinaryOp { op, left, right } => {
                            let lhs_const = const_vals.get(left.0).and_then(|v| v.as_ref());
                            let rhs_const = const_vals.get(right.0).and_then(|v| v.as_ref());
                            let left_ty_id = routine.locals.get(*left).and_then(|l| l.type_id);
                            let left_type = left_ty_id.and_then(|id| type_info.get_resolved(id));

                            if let (Some(lhs), Some(rhs)) = (lhs_const, rhs_const) {
                                fold_binary(*op, lhs, rhs, left_type, res_type, pointer_width)
                                    .map(|val| (LoweredInstrKind::Const(val.clone()), Some(val)))
                            } else {
                                simplify_algebraic_binary(
                                    *op,
                                    *left,
                                    *right,
                                    lhs_const,
                                    rhs_const,
                                    left_ty_id,
                                    type_info,
                                    &routine.mutex_params,
                                )
                            }
                        }
                        _ => None,
                    };

                if let Some((new_kind, new_const)) = replacement {
                    routine.instructions.get_mut(iid).unwrap().kind = new_kind;
                    if single_def_res {
                        const_vals[res.0] = new_const;
                    }
                    changed = true;
                    iter_changed = true;
                }
            }
        }
    }

    // Fold branches whose condition is a known single-def boolean constant.
    for blk in routine.blocks.iter_mut() {
        if let Some(LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        }) = blk.terminator
        {
            if let Some(Some(LoweredOperand::Bool(flag))) = const_vals.get(condition.0) {
                blk.terminator = Some(LoweredTerminator::Jump {
                    target: if *flag { then_block } else { else_block },
                });
                changed = true;
            }
        }
    }

    changed
}

#[allow(clippy::too_many_arguments)]
fn simplify_algebraic_binary(
    op: LoweredBinaryOp,
    left: LoweredLocalId,
    right: LoweredLocalId,
    lhs_const: Option<&LoweredOperand>,
    rhs_const: Option<&LoweredOperand>,
    left_ty_id: Option<LoweredTypeId>,
    type_info: &TypeInfo,
    mutex_params: &BTreeSet<LoweredLocalId>,
) -> Option<(LoweredInstrKind, Option<LoweredOperand>)> {
    let ty_id = left_ty_id?;
    let is_int = type_info.scalar_int_width(ty_id).is_some();
    let is_zero = |c: Option<&LoweredOperand>| {
        matches!(c, Some(LoweredOperand::Int(0) | LoweredOperand::UInt(0)))
    };
    let is_one = |c: Option<&LoweredOperand>| {
        matches!(c, Some(LoweredOperand::Int(1) | LoweredOperand::UInt(1)))
    };

    if is_int {
        match op {
            LoweredBinaryOp::Add if is_zero(rhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: left }, None));
            }
            LoweredBinaryOp::Add if is_zero(lhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: right }, None));
            }
            LoweredBinaryOp::Sub if is_zero(rhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: left }, None));
            }
            LoweredBinaryOp::Mul if is_one(rhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: left }, None));
            }
            LoweredBinaryOp::Mul if is_one(lhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: right }, None));
            }
            LoweredBinaryOp::Div if is_one(rhs_const) => {
                return Some((LoweredInstrKind::LoadLocal { local: left }, None));
            }
            _ => {}
        }
    }

    if left == right && !mutex_params.contains(&left) && type_info.is_non_float_eq_scalar(ty_id) {
        match op {
            LoweredBinaryOp::Eq => {
                return Some((
                    LoweredInstrKind::Const(LoweredOperand::Bool(true)),
                    Some(LoweredOperand::Bool(true)),
                ));
            }
            LoweredBinaryOp::Ne => {
                return Some((
                    LoweredInstrKind::Const(LoweredOperand::Bool(false)),
                    Some(LoweredOperand::Bool(false)),
                ));
            }
            _ => {}
        }
    }

    None
}

fn int_bounds(width: IntWidth, pointer_width: u16) -> Option<(i128, i128)> {
    match width {
        IntWidth::I8 => Some((i8::MIN as i128, i8::MAX as i128)),
        IntWidth::I16 => Some((i16::MIN as i128, i16::MAX as i128)),
        IntWidth::I32 => Some((i32::MIN as i128, i32::MAX as i128)),
        IntWidth::I64 => Some((i64::MIN as i128, i64::MAX as i128)),
        IntWidth::I128 => Some((i128::MIN, i128::MAX)),
        IntWidth::Arch => {
            if pointer_width == 32 {
                Some((i32::MIN as i128, i32::MAX as i128))
            } else {
                Some((i64::MIN as i128, i64::MAX as i128))
            }
        }
        IntWidth::U8 => Some((0, u8::MAX as i128)),
        IntWidth::U16 => Some((0, u16::MAX as i128)),
        IntWidth::U32 => Some((0, u32::MAX as i128)),
        IntWidth::U64 => Some((0, u64::MAX as i128)),
        IntWidth::UArch => {
            if pointer_width == 32 {
                Some((0, u32::MAX as i128))
            } else {
                Some((0, u64::MAX as i128))
            }
        }
        IntWidth::U128 => None,
    }
}

fn fits_int(val: i128, ty: Option<&LoweredType>, pointer_width: u16) -> bool {
    let Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) = ty else {
        return false;
    };
    int_bounds(*width, pointer_width).is_some_and(|(lo, hi)| val >= lo && val <= hi)
}

fn fold_unary(
    op: LoweredUnaryOp,
    operand: &LoweredOperand,
    res_type: Option<&LoweredType>,
    pointer_width: u16,
) -> Option<LoweredOperand> {
    match (op, operand) {
        (LoweredUnaryOp::Not, LoweredOperand::Bool(b)) => Some(LoweredOperand::Bool(!b)),
        (LoweredUnaryOp::Neg, LoweredOperand::Int(v)) => {
            let neg = v.checked_neg()?;
            fits_int(neg, res_type, pointer_width).then_some(LoweredOperand::Int(neg))
        }
        _ => None,
    }
}

fn fold_binary(
    op: LoweredBinaryOp,
    lhs: &LoweredOperand,
    rhs: &LoweredOperand,
    op_type: Option<&LoweredType>,
    res_type: Option<&LoweredType>,
    pointer_width: u16,
) -> Option<LoweredOperand> {
    match (lhs, rhs) {
        (LoweredOperand::Bool(a), LoweredOperand::Bool(b)) => match op {
            LoweredBinaryOp::And => Some(LoweredOperand::Bool(*a && *b)),
            LoweredBinaryOp::Or => Some(LoweredOperand::Bool(*a || *b)),
            LoweredBinaryOp::Xor => Some(LoweredOperand::Bool(*a ^ *b)),
            LoweredBinaryOp::Eq => Some(LoweredOperand::Bool(*a == *b)),
            LoweredBinaryOp::Ne => Some(LoweredOperand::Bool(*a != *b)),
            _ => None,
        },
        (LoweredOperand::Int(a), LoweredOperand::Int(b)) => {
            if !fits_int(*a, op_type, pointer_width) || !fits_int(*b, op_type, pointer_width) {
                return None;
            }
            match op {
                LoweredBinaryOp::Add => {
                    let v = a.checked_add(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Sub => {
                    let v = a.checked_sub(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Mul => {
                    let v = a.checked_mul(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Div if *b != 0 => {
                    let v = a.checked_div(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Mod if *b != 0 => {
                    let q = a.checked_div(*b)?;
                    if !fits_int(q, op_type, pointer_width) {
                        return None;
                    }
                    let v = a.checked_rem(*b)?;
                    fits_int(v, res_type, pointer_width).then_some(LoweredOperand::Int(v))
                }
                LoweredBinaryOp::Eq => Some(LoweredOperand::Bool(a == b)),
                LoweredBinaryOp::Ne => Some(LoweredOperand::Bool(a != b)),
                LoweredBinaryOp::Lt => Some(LoweredOperand::Bool(a < b)),
                LoweredBinaryOp::Le => Some(LoweredOperand::Bool(a <= b)),
                LoweredBinaryOp::Gt => Some(LoweredOperand::Bool(a > b)),
                LoweredBinaryOp::Ge => Some(LoweredOperand::Bool(a >= b)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Converts direct self-recursive tail calls into parameter reassignments and a jump to entry.
fn eliminate_self_tail_calls(routine: &mut LoweredRoutine, type_info: &TypeInfo) -> bool {
    if routine.blocks.is_empty()
        || routine.asm_spec.is_some()
        || !routine.mutex_params.is_empty()
        || !compute_recoverable_locals(routine).is_empty()
    {
        return false;
    }
    let Some(sig_id) = routine.signature else {
        return false;
    };
    let Some(LoweredType::Routine(sig)) = type_info.get_resolved(sig_id) else {
        return false;
    };
    if sig.error_type.is_some() || type_info.is_sret_return(sig) {
        return false;
    }
    for local in routine.locals.iter() {
        let Some(ty) = local.type_id else {
            continue;
        };
        if type_info.needs_drop(ty) {
            return false;
        }
    }
    for &param_id in &routine.params {
        let Some(ty) = routine.locals.get(param_id).and_then(|l| l.type_id) else {
            return false;
        };
        if type_info.needs_clone(ty) {
            return false;
        }
    }

    // Reject routines with DropLocal or local borrows that could alias overwritten params.
    for blk in routine.blocks.iter() {
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                return false;
            };
            if matches!(
                instr.kind,
                LoweredInstrKind::DropLocal { .. } | LoweredInstrKind::ConstructBorrow { .. }
            ) {
                return false;
            }
        }
    }

    // Verify every local read is definitely initialized on all paths from entry_block,
    // since TCO reuses the same frame across recursive iterations.
    let is_full_store_local = |local: LoweredLocalId, value: LoweredLocalId| -> bool {
        let dst_is_mut_bor = routine
            .locals
            .get(local)
            .and_then(|l| l.type_id)
            .is_some_and(|t| type_info.is_mut_borrowed(t));
        if !dst_is_mut_bor {
            return true;
        }
        routine
            .locals
            .get(value)
            .and_then(|l| l.type_id)
            .is_some_and(|t| type_info.is_borrowed(t))
    };

    let n_blocks = routine.blocks.len();
    let cfg = CfgInfo::build(routine);
    let param_set: HashSet<LoweredLocalId> = routine.params.iter().copied().collect();
    let mut def_in: Vec<Option<HashSet<LoweredLocalId>>> = vec![None; n_blocks];
    let mut def_out: Vec<Option<HashSet<LoweredLocalId>>> = vec![None; n_blocks];
    if routine.entry_block.0 >= n_blocks {
        return false;
    }
    def_in[routine.entry_block.0] = Some(param_set);

    let mut def_changed = true;
    while def_changed {
        def_changed = false;
        for b_idx in 0..n_blocks {
            let mut cur = if b_idx == routine.entry_block.0 {
                def_in[b_idx].clone().unwrap()
            } else {
                let mut merged: Option<HashSet<LoweredLocalId>> = None;
                for &pred in &cfg.preds[b_idx] {
                    if let Some(pred_out) = &def_out[pred.0] {
                        merged = Some(match merged {
                            None => pred_out.clone(),
                            Some(acc) => acc.intersection(pred_out).copied().collect(),
                        });
                    }
                }
                let Some(m) = merged else {
                    continue;
                };
                def_in[b_idx] = Some(m.clone());
                m
            };
            let Some(blk) = routine.blocks.get(LoweredBlockId(b_idx)) else {
                return false;
            };
            for &iid in &blk.instructions {
                let Some(instr) = routine.instructions.get(iid) else {
                    return false;
                };
                if let Some(res) = instr.result {
                    cur.insert(res);
                }
                if let LoweredInstrKind::StoreLocal { local, value } = instr.kind {
                    if is_full_store_local(local, value) {
                        cur.insert(local);
                    }
                }
            }
            if def_out[b_idx].as_ref() != Some(&cur) {
                def_out[b_idx] = Some(cur);
                def_changed = true;
            }
        }
    }

    let mut reads_buf = Vec::new();
    for blk in routine.blocks.iter() {
        let Some(mut cur) = def_in[blk.id.0].clone() else {
            continue;
        };
        for &iid in &blk.instructions {
            let Some(instr) = routine.instructions.get(iid) else {
                return false;
            };
            reads_buf.clear();
            collect_instr_reads(&instr.kind, &mut reads_buf);
            if let LoweredInstrKind::StoreLocal { local, value } = instr.kind {
                if !is_full_store_local(local, value) {
                    reads_buf.push(local);
                }
            }
            if reads_buf.iter().any(|r| !cur.contains(r)) {
                return false;
            }
            if let Some(res) = instr.result {
                cur.insert(res);
            }
            if let LoweredInstrKind::StoreLocal { local, value } = instr.kind {
                if is_full_store_local(local, value) {
                    cur.insert(local);
                }
            }
        }
        if let Some(term) = &blk.terminator {
            reads_buf.clear();
            collect_term_reads(term, &mut reads_buf);
            if reads_buf.iter().any(|r| !cur.contains(r)) {
                return false;
            }
        }
    }

    // Precompute pure return blocks (`Return` with optional single `LoadLocal`).
    let mut pure_ret_blocks: HashMap<LoweredBlockId, Option<LoweredLocalId>> = HashMap::new();
    for blk in routine.blocks.iter() {
        let Some(LoweredTerminator::Return { value }) = blk.terminator else {
            continue;
        };
        if blk.instructions.is_empty() {
            pure_ret_blocks.insert(blk.id, value);
        } else if blk.instructions.len() == 1 {
            if let (Some(ret_v), Some(instr)) =
                (value, routine.instructions.get(blk.instructions[0]))
            {
                if instr.result == Some(ret_v) {
                    if let LoweredInstrKind::LoadLocal { local } = instr.kind {
                        pure_ret_blocks.insert(blk.id, Some(local));
                    }
                }
            }
        }
    }

    let mut sites: Vec<(LoweredBlockId, usize, Vec<LoweredLocalId>)> = Vec::new();
    for blk in routine.blocks.iter() {
        let expected_ret: Option<Option<LoweredLocalId>> = match blk.terminator {
            Some(LoweredTerminator::Return { value }) => Some(value),
            Some(LoweredTerminator::Jump { target }) => pure_ret_blocks.get(&target).copied(),
            _ => None,
        };
        let Some(ret_local) = expected_ret else {
            continue;
        };
        let len = blk.instructions.len();
        if len == 0 {
            continue;
        }
        let last_instr = match routine.instructions.get(blk.instructions[len - 1]) {
            Some(i) => i,
            None => continue,
        };

        let matched: Option<(usize, Vec<LoweredLocalId>)> = match ret_local {
            None => match &last_instr.kind {
                LoweredInstrKind::Call {
                    callee,
                    args,
                    error_type: None,
                } if *callee == routine.id => Some((1, args.clone())),
                _ => None,
            },
            Some(r) => match &last_instr.kind {
                LoweredInstrKind::Call {
                    callee,
                    args,
                    error_type: None,
                } if *callee == routine.id && last_instr.result == Some(r) => {
                    Some((1, args.clone()))
                }
                LoweredInstrKind::StoreLocal { local, value } if *local == r && len >= 2 => routine
                    .instructions
                    .get(blk.instructions[len - 2])
                    .and_then(|prev| match &prev.kind {
                        LoweredInstrKind::Call {
                            callee,
                            args,
                            error_type: None,
                        } if *callee == routine.id && prev.result == Some(*value) => {
                            Some((2, args.clone()))
                        }
                        _ => None,
                    }),
                LoweredInstrKind::LoadLocal { local }
                    if last_instr.result == Some(r) && len >= 2 =>
                {
                    routine
                        .instructions
                        .get(blk.instructions[len - 2])
                        .and_then(|prev| match &prev.kind {
                            LoweredInstrKind::Call {
                                callee,
                                args,
                                error_type: None,
                            } if *callee == routine.id && prev.result == Some(*local) => {
                                Some((2, args.clone()))
                            }
                            _ => None,
                        })
                }
                _ => None,
            },
        };

        let Some((strip_count, args)) = matched else {
            continue;
        };
        if args.len() != routine.params.len() {
            continue;
        }
        let types_ok = args.iter().zip(routine.params.iter()).all(|(&a, &p)| {
            let a_ty = routine.locals.get(a).and_then(|l| l.type_id);
            let p_ty = routine.locals.get(p).and_then(|l| l.type_id);
            matches!((a_ty, p_ty), (Some(at), Some(pt)) if type_info.same_storage_type(at, pt))
        });
        if !types_ok {
            continue;
        }
        sites.push((blk.id, strip_count, args));
    }

    if sites.is_empty() {
        return false;
    }

    let params = routine.params.clone();
    let entry_block = routine.entry_block;
    for (bid, strip_count, args) in sites {
        let mut staged: Vec<(LoweredLocalId, LoweredLocalId)> = Vec::new();
        let mut extra_instrs: Vec<LoweredInstrId> = Vec::new();
        for (&arg, &param) in args.iter().zip(params.iter()) {
            if arg == param {
                continue;
            }
            let param_ty = routine.locals.get(param).and_then(|l| l.type_id);
            let tmp_id = LoweredLocalId(routine.locals.len());
            routine.locals.push(LoweredLocal {
                id: tmp_id,
                type_id: param_ty,
                name: None,
            });
            let copy_id = LoweredInstrId(routine.instructions.len());
            routine.instructions.push(LoweredInstr {
                id: copy_id,
                result: None,
                kind: LoweredInstrKind::StoreLocal {
                    local: tmp_id,
                    value: arg,
                },
            });
            extra_instrs.push(copy_id);
            staged.push((param, tmp_id));
        }
        for (param, tmp_id) in staged {
            let store_id = LoweredInstrId(routine.instructions.len());
            routine.instructions.push(LoweredInstr {
                id: store_id,
                result: None,
                kind: LoweredInstrKind::StoreLocal {
                    local: param,
                    value: tmp_id,
                },
            });
            extra_instrs.push(store_id);
        }

        let blk = routine.blocks.get_mut(bid).expect("tail call block");
        let new_len = blk.instructions.len() - strip_count;
        blk.instructions.truncate(new_len);
        blk.instructions.extend(extra_instrs);
        blk.terminator = Some(LoweredTerminator::Jump {
            target: entry_block,
        });
    }

    true
}

/// Computes dominators and detects natural counted loops to mark provably safe
/// `IndexAccess` bounds checks, `idx + 1` induction increments, and hoistable container pointers.
fn hoist_loop_checks(
    routine: &mut LoweredRoutine,
    type_info: &TypeInfo,
    pointer_width: u16,
) -> RoutineOptHints {
    let mut hints = RoutineOptHints::default();
    let n_blocks = routine.blocks.len();
    if n_blocks < 2 {
        return hints;
    }

    let cfg = CfgInfo::build(routine);
    let (def_counts, _) = count_defs_and_reads(routine);
    let read_sites = collect_all_read_sites(routine);
    let mut single_int_consts: HashMap<LoweredLocalId, i128> = HashMap::new();
    let mut address_taken = HashSet::new();
    let mut mut_borrowed_owners = HashSet::new();

    for blk in routine.blocks.iter() {
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            let Some(instr) = routine.instructions.get(iid) else {
                continue;
            };
            if let (Some(res), LoweredInstrKind::Const(LoweredOperand::Int(v))) =
                (instr.result, &instr.kind)
            {
                if res.0 < def_counts.len()
                    && def_counts[res.0] == 1
                    && cfg.def_strictly_dominates_all(blk.id, pos, &read_sites[res.0])
                {
                    single_int_consts.insert(res, *v);
                }
            }
            if let LoweredInstrKind::ConstructBorrow { owner, mutable, .. } = &instr.kind {
                address_taken.insert(*owner);
                if *mutable {
                    mut_borrowed_owners.insert(*owner);
                }
            }
        }
    }

    let mut newly_proven = Vec::new();

    for h_idx in 0..n_blocks {
        let header = LoweredBlockId(h_idx);
        let back_edges: Vec<LoweredBlockId> = cfg.preds[h_idx]
            .iter()
            .copied()
            .filter(|&p| cfg.dominates(header, p))
            .collect();
        if back_edges.is_empty() {
            continue;
        }
        let outside_preds: Vec<LoweredBlockId> = cfg.preds[h_idx]
            .iter()
            .copied()
            .filter(|&p| !cfg.dominates(header, p))
            .collect();
        if outside_preds.is_empty() {
            continue;
        }

        // Collect all blocks in the natural loop for header.
        let mut loop_blocks = HashSet::new();
        loop_blocks.insert(header);
        let mut work = VecDeque::new();
        for latch in back_edges {
            if loop_blocks.insert(latch) {
                work.push_back(latch);
            }
        }
        while let Some(cur) = work.pop_front() {
            for &pred in &cfg.preds[cur.0] {
                if loop_blocks.insert(pred) {
                    work.push_back(pred);
                }
            }
        }

        let Some(header_blk) = routine.blocks.get(header) else {
            continue;
        };
        let Some(LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        }) = header_blk.terminator
        else {
            continue;
        };
        if !loop_blocks.contains(&then_block) || loop_blocks.contains(&else_block) {
            continue;
        }

        // Find the comparison defining `condition` inside `header`.
        let Some((cmp_pos, idx_raw, bound_raw)) =
            find_header_lt_check(routine, header_blk, condition)
        else {
            continue;
        };
        let idx = unwrap_in_block_load(routine, header_blk, cmp_pos, idx_raw);
        let bound_local = unwrap_in_block_load(routine, header_blk, cmp_pos, bound_raw);

        // Verify `idx` is a non-address-taken signed i64 local.
        if address_taken.contains(&idx) || routine.mutex_params.contains(&idx) {
            continue;
        }
        let Some(idx_ty) = routine.locals.get(idx).and_then(|l| l.type_id) else {
            continue;
        };
        if !type_info.is_signed_i64_value(idx_ty, pointer_width) {
            continue;
        }

        // Verify `idx` is initialized to a non-negative constant in every outside predecessor.
        if !outside_preds
            .iter()
            .all(|&pred| block_sets_nonneg_const(routine, pred, idx, &single_int_consts))
        {
            continue;
        }

        // Find the single write to `idx` inside `loop_blocks`.
        let Some((step_block, step_pos, add_instr_id)) =
            find_unique_unit_increment(routine, &loop_blocks, header, idx, &single_int_consts)
        else {
            continue;
        };

        // Ensure `step_block` cannot reach itself inside `loop_blocks \ {header}`.
        if can_reach_without_header(&cfg, &loop_blocks, header, step_block, step_block) {
            continue;
        }

        // `0 <= idx < bound <= i64::MAX` at `add_instr_id`, so `idx + 1` cannot overflow.
        newly_proven.push(add_instr_id);

        // Identify if `bound_local` is the length of an invariant linear container.
        let Some(container) = resolve_bound_container(
            routine,
            &cfg,
            &loop_blocks,
            header,
            cmp_pos,
            bound_local,
            &address_taken,
            &mut_borrowed_owners,
            type_info,
        ) else {
            continue;
        };

        // Mark `IndexAccess` / `StoreIndex` using `(container, idx)` that strictly precede `step_pos`.
        let container_is_bor = routine
            .locals
            .get(container)
            .and_then(|l| l.type_id)
            .is_some_and(|t| type_info.is_borrowed(t));
        let mut loop_proven_indexing = HashSet::new();
        for &bid in &loop_blocks {
            if bid == header {
                continue;
            }
            if bid != step_block
                && can_reach_without_header(&cfg, &loop_blocks, header, step_block, bid)
            {
                continue;
            }
            let Some(blk) = routine.blocks.get(bid) else {
                continue;
            };
            let limit = if bid == step_block {
                step_pos
            } else {
                blk.instructions.len()
            };
            for (pos, &iid) in blk.instructions[..limit].iter().enumerate() {
                let Some(instr) = routine.instructions.get(iid) else {
                    continue;
                };
                match &instr.kind {
                    LoweredInstrKind::IndexAccess {
                        container: c,
                        index,
                    } => {
                        let c_root = unwrap_in_block_load(routine, blk, pos, *c);
                        let i_root = unwrap_in_block_load(routine, blk, pos, *index);
                        if c_root == container && i_root == idx {
                            newly_proven.push(iid);
                            let same_ptr = *c == container
                                || (container_is_bor
                                    && routine
                                        .locals
                                        .get(*c)
                                        .and_then(|l| l.type_id)
                                        .is_some_and(|t| type_info.is_borrowed(t)));
                            if same_ptr {
                                loop_proven_indexing.insert(iid);
                            }
                        }
                    }
                    LoweredInstrKind::StoreIndex {
                        base: c,
                        path,
                        index,
                        ..
                    } if path.is_empty() => {
                        let c_root = unwrap_in_block_load(routine, blk, pos, *c);
                        let i_root = unwrap_in_block_load(routine, blk, pos, *index);
                        if c_root == container && i_root == idx {
                            newly_proven.push(iid);
                            let same_ptr = *c == container
                                || (container_is_bor
                                    && routine
                                        .locals
                                        .get(*c)
                                        .and_then(|l| l.type_id)
                                        .is_some_and(|t| type_info.is_borrowed(t)));
                            if same_ptr {
                                loop_proven_indexing.insert(iid);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // Record a hoistable container data pointer when header has a unique Jump preheader.
        if !loop_proven_indexing.is_empty() && outside_preds.len() == 1 {
            let preheader = outside_preds[0];
            let preheader_jumps_to_header = matches!(
                routine.blocks.get(preheader).and_then(|b| b.terminator.as_ref()),
                Some(LoweredTerminator::Jump { target }) if *target == header
            );
            if preheader_jumps_to_header
                && cfg.dominates(preheader, header)
                && container_defined_by_preheader(routine, &cfg, preheader, container)
                && header_prefix_preserves_container(
                    routine, header_blk, cmp_pos, container, type_info,
                )
            {
                if let Some(cont_ty) = routine.locals.get(container).and_then(|l| l.type_id) {
                    let hint_id = hints.hoisted_ptrs.len();
                    hints.hoisted_ptrs.push(HoistedLoopPtr {
                        id: hint_id,
                        preheader,
                        header,
                        container,
                        is_heap_vec: type_info.is_heap_linear_container(cont_ty),
                        proven_instrs: loop_proven_indexing,
                    });
                }
            }
        }
    }

    for iid in newly_proven {
        routine.proven_safe_instrs.insert(iid);
    }
    hints
}

fn container_defined_by_preheader(
    routine: &LoweredRoutine,
    cfg: &CfgInfo,
    preheader: LoweredBlockId,
    container: LoweredLocalId,
) -> bool {
    if routine.params.contains(&container) {
        return true;
    }
    for blk in routine.blocks.iter() {
        if !cfg.dominates(blk.id, preheader) {
            continue;
        }
        for &iid in &blk.instructions {
            if let Some(instr) = routine.instructions.get(iid) {
                if instr.result == Some(container)
                    || matches!(
                        instr.kind,
                        LoweredInstrKind::StoreLocal { local, .. } if local == container
                    )
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_pure_scalar_runtime_hook(intrinsic: fol_intrinsics::IntrinsicId) -> bool {
    intrinsic_by_id(intrinsic).is_some_and(|entry| {
        matches!(
            entry.name,
            "widen"
                | "min"
                | "max"
                | "abs"
                | "bit_and"
                | "bit_or"
                | "bit_xor"
                | "bit_not"
                | "shl"
                | "shr"
                | "ushr"
                | "ult"
                | "rotl"
                | "rotr"
                | "pop_count"
                | "clz"
                | "ctz"
                | "wrapping_add"
                | "wrapping_sub"
                | "wrapping_mul"
                | "saturating_add"
                | "saturating_sub"
                | "saturating_mul"
                | "chr_to_int"
        )
    })
}

fn instr_may_invalidate_container(
    routine: &LoweredRoutine,
    instr: &LoweredInstr,
    container: LoweredLocalId,
    container_ty: LoweredTypeId,
    type_info: &TypeInfo,
) -> bool {
    if instr.result == Some(container) {
        return true;
    }
    let container_is_bor = type_info.is_borrowed(container_ty);
    let is_mut_bor = type_info.is_mut_borrowed(container_ty);
    match &instr.kind {
        LoweredInstrKind::StoreLocal { local, .. }
        | LoweredInstrKind::StoreField { base: local, .. }
        | LoweredInstrKind::DropLocal { local }
        | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
        | LoweredInstrKind::ConsumeOwned { value: local }
            if *local == container =>
        {
            true
        }
        LoweredInstrKind::ConstructBorrow {
            owner,
            mutable: true,
            ..
        } if *owner == container => true,
        LoweredInstrKind::StoreLocal { local, .. }
            if container_is_bor
                && routine
                    .locals
                    .get(*local)
                    .and_then(|l| l.type_id)
                    .is_some_and(|t| type_info.is_mut_borrowed(t)) =>
        {
            true
        }
        LoweredInstrKind::StoreField { .. } if container_is_bor => true,
        LoweredInstrKind::StoreIndex { base, path, .. } if container_is_bor => {
            *base != container
                || !path.is_empty()
                || !type_info.linear_element_is_scalar(container_ty)
        }
        LoweredInstrKind::StoreDeref { .. } => true,
        LoweredInstrKind::ContainerMutate { base, op, .. }
            if !op.is_read_only() && (*base == container || container_is_bor) =>
        {
            true
        }
        LoweredInstrKind::Call { args, .. } | LoweredInstrKind::CallIndirect { args, .. } => {
            container_is_bor
                || is_mut_bor
                || args.contains(&container)
                || args.iter().any(|a| {
                    routine
                        .locals
                        .get(*a)
                        .and_then(|l| l.type_id)
                        .is_some_and(|t| type_info.is_mut_borrowed(t))
                })
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic, args, ..
        } => {
            if is_pure_scalar_runtime_hook(*intrinsic) {
                args.contains(&container)
                    || args.iter().any(|a| {
                        routine
                            .locals
                            .get(*a)
                            .and_then(|l| l.type_id)
                            .is_some_and(|t| type_info.is_mut_borrowed(t))
                    })
            } else {
                container_is_bor
                    || is_mut_bor
                    || args.contains(&container)
                    || args.iter().any(|a| {
                        routine
                            .locals
                            .get(*a)
                            .and_then(|l| l.type_id)
                            .is_some_and(|t| type_info.is_mut_borrowed(t))
                    })
            }
        }
        LoweredInstrKind::ForeignCall(_)
        | LoweredInstrKind::FinalizeEach { .. }
        | LoweredInstrKind::SpawnCall { .. }
        | LoweredInstrKind::AsyncCall { .. } => true,
        _ => false,
    }
}

fn header_prefix_preserves_container(
    routine: &LoweredRoutine,
    header_blk: &LoweredBlock,
    cmp_pos: usize,
    container: LoweredLocalId,
    type_info: &TypeInfo,
) -> bool {
    let Some(container_ty) = routine.locals.get(container).and_then(|l| l.type_id) else {
        return false;
    };
    let end = (cmp_pos + 1).min(header_blk.instructions.len());
    for &iid in &header_blk.instructions[..end] {
        let Some(instr) = routine.instructions.get(iid) else {
            return false;
        };
        if instr_may_invalidate_container(routine, instr, container, container_ty, type_info) {
            return false;
        }
    }
    true
}

fn find_header_lt_check(
    routine: &LoweredRoutine,
    header_blk: &LoweredBlock,
    condition: LoweredLocalId,
) -> Option<(usize, LoweredLocalId, LoweredLocalId)> {
    for (pos, &iid) in header_blk.instructions.iter().enumerate().rev() {
        let instr = routine.instructions.get(iid)?;
        if instr.result == Some(condition) {
            return match &instr.kind {
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Lt,
                    left,
                    right,
                } => Some((pos, *left, *right)),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Gt,
                    left,
                    right,
                } => Some((pos, *right, *left)),
                LoweredInstrKind::IntrinsicCall { intrinsic, args } if args.len() == 2 => {
                    match intrinsic_by_id(*intrinsic)?.name {
                        "lt" => Some((pos, args[0], args[1])),
                        "gt" => Some((pos, args[1], args[0])),
                        _ => None,
                    }
                }
                _ => None,
            };
        }
        if instr_writes_local(instr, condition) {
            return None;
        }
    }
    None
}

fn instr_writes_local(instr: &LoweredInstr, target: LoweredLocalId) -> bool {
    instr.result == Some(target)
        || matches!(
            instr.kind,
            LoweredInstrKind::StoreLocal { local, .. }
                | LoweredInstrKind::StoreField { base: local, .. }
                | LoweredInstrKind::StoreIndex { base: local, .. }
                | LoweredInstrKind::ContainerMutate { base: local, .. }
                | LoweredInstrKind::RelationOp { base: local, .. }
                | LoweredInstrKind::StoreMutexValue { mutex: local, .. }
                | LoweredInstrKind::DropLocal { local }
                | LoweredInstrKind::ConstructBorrow {
                    owner: local,
                    mutable: true,
                    ..
                }
                if local == target
        )
}

fn unwrap_in_block_load(
    routine: &LoweredRoutine,
    blk: &LoweredBlock,
    before_pos: usize,
    local: LoweredLocalId,
) -> LoweredLocalId {
    let limit = before_pos.min(blk.instructions.len());
    for pos in (0..limit).rev() {
        let iid = blk.instructions[pos];
        if let Some(instr) = routine.instructions.get(iid) {
            if instr.result == Some(local) {
                if let LoweredInstrKind::LoadLocal { local: src } = instr.kind {
                    let src_modified = blk.instructions[(pos + 1)..limit].iter().any(|&mid_iid| {
                        routine
                            .instructions
                            .get(mid_iid)
                            .is_none_or(|mid| instr_writes_local(mid, src))
                    });
                    if !src_modified {
                        return src;
                    }
                }
                break;
            }
            if instr_writes_local(instr, local) {
                break;
            }
        }
    }
    local
}

fn block_sets_nonneg_const(
    routine: &LoweredRoutine,
    pred: LoweredBlockId,
    target_local: LoweredLocalId,
    single_int_consts: &HashMap<LoweredLocalId, i128>,
) -> bool {
    let Some(blk) = routine.blocks.get(pred) else {
        return false;
    };
    for &iid in blk.instructions.iter().rev() {
        let Some(instr) = routine.instructions.get(iid) else {
            continue;
        };
        if instr.result == Some(target_local) {
            return matches!(
                instr.kind,
                LoweredInstrKind::Const(LoweredOperand::Int(v))
                    if (0..=i64::MAX as i128).contains(&v)
            );
        }
        if let LoweredInstrKind::StoreLocal { local, value } = instr.kind {
            if local == target_local {
                return single_int_consts
                    .get(&value)
                    .is_some_and(|&v| (0..=i64::MAX as i128).contains(&v));
            }
        }
        if instr_writes_local(instr, target_local) {
            return false;
        }
    }
    false
}

fn find_unique_unit_increment(
    routine: &LoweredRoutine,
    loop_blocks: &HashSet<LoweredBlockId>,
    header: LoweredBlockId,
    idx: LoweredLocalId,
    single_int_consts: &HashMap<LoweredLocalId, i128>,
) -> Option<(LoweredBlockId, usize, LoweredInstrId)> {
    let mut found: Option<(LoweredBlockId, usize, LoweredInstrId)> = None;

    for &bid in loop_blocks {
        let blk = routine.blocks.get(bid)?;
        if let Some(LoweredTerminator::Switch { cases, .. }) = &blk.terminator {
            for (case, _) in cases {
                if let LoweredSwitchCase::EntryVariant {
                    payload_binding: Some(b),
                    ..
                } = case
                {
                    if *b == idx {
                        return None;
                    }
                }
            }
        }
        for (pos, &iid) in blk.instructions.iter().enumerate() {
            let instr = routine.instructions.get(iid)?;
            if !instr_writes_local(instr, idx) {
                continue;
            }
            if bid == header || found.is_some() {
                return None;
            }

            let add_id = match instr.kind {
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Add,
                    left,
                    right,
                } if instr.result == Some(idx) => {
                    if is_idx_plus_one(routine, blk, pos, left, right, idx, single_int_consts) {
                        iid
                    } else {
                        return None;
                    }
                }
                LoweredInstrKind::StoreLocal { local, value } if local == idx => {
                    let (add_pos, add_iid) = find_def_in_block_before(routine, blk, pos, value)?;
                    let add_instr = routine.instructions.get(add_iid)?;
                    let LoweredInstrKind::BinaryOp {
                        op: LoweredBinaryOp::Add,
                        left,
                        right,
                    } = add_instr.kind
                    else {
                        return None;
                    };
                    if is_idx_plus_one(routine, blk, add_pos, left, right, idx, single_int_consts) {
                        add_iid
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            found = Some((bid, pos, add_id));
        }
    }
    found
}

fn find_def_in_block_before(
    routine: &LoweredRoutine,
    blk: &LoweredBlock,
    before_pos: usize,
    target: LoweredLocalId,
) -> Option<(usize, LoweredInstrId)> {
    for pos in (0..before_pos).rev() {
        let iid = blk.instructions[pos];
        let instr = routine.instructions.get(iid)?;
        if instr.result == Some(target) {
            return Some((pos, iid));
        }
        if instr_writes_local(instr, target) {
            return None;
        }
    }
    None
}

fn is_idx_plus_one(
    routine: &LoweredRoutine,
    blk: &LoweredBlock,
    before_pos: usize,
    left: LoweredLocalId,
    right: LoweredLocalId,
    idx: LoweredLocalId,
    single_int_consts: &HashMap<LoweredLocalId, i128>,
) -> bool {
    let l_root = if left == idx {
        idx
    } else {
        unwrap_in_block_load(routine, blk, before_pos, left)
    };
    let r_root = if right == idx {
        idx
    } else {
        unwrap_in_block_load(routine, blk, before_pos, right)
    };
    (l_root == idx && single_int_consts.get(&right) == Some(&1))
        || (r_root == idx && single_int_consts.get(&left) == Some(&1))
}

#[allow(clippy::too_many_arguments)]
fn resolve_bound_container(
    routine: &LoweredRoutine,
    cfg: &CfgInfo,
    loop_blocks: &HashSet<LoweredBlockId>,
    header: LoweredBlockId,
    cmp_pos: usize,
    bound_local: LoweredLocalId,
    address_taken: &HashSet<LoweredLocalId>,
    mut_borrowed_owners: &HashSet<LoweredLocalId>,
    type_info: &TypeInfo,
) -> Option<LoweredLocalId> {
    if address_taken.contains(&bound_local) || routine.mutex_params.contains(&bound_local) {
        return None;
    }

    // Check if `bound_local` is defined by `LengthOf(container)` in `header` (before `cmp_pos`)
    // or uniquely in a dominating block outside the loop.
    let mut candidate_container: Option<(LoweredLocalId, bool, LoweredBlockId, usize)> = None;

    if let Some(header_blk) = routine.blocks.get(header) {
        for pos in (0..cmp_pos).rev() {
            let iid = header_blk.instructions[pos];
            let instr = routine.instructions.get(iid)?;
            if instr.result == Some(bound_local) {
                if let LoweredInstrKind::LengthOf { operand } = instr.kind {
                    let root = unwrap_in_block_load(routine, header_blk, pos, operand);
                    candidate_container = Some((root, true, header, pos));
                }
                break;
            }
            if instr_writes_local(instr, bound_local) {
                break;
            }
        }
    }

    if candidate_container.is_none() {
        let mut def_in_dom: Option<(LoweredBlockId, usize, LoweredLocalId)> = None;
        let mut total_defs = 0usize;
        for blk in routine.blocks.iter() {
            for (pos, &iid) in blk.instructions.iter().enumerate() {
                let instr = routine.instructions.get(iid)?;
                let writes_bound = instr.result == Some(bound_local)
                    || matches!(
                        instr.kind,
                        LoweredInstrKind::StoreLocal { local, .. } if local == bound_local
                    );
                if !writes_bound {
                    continue;
                }
                total_defs += 1;
                if loop_blocks.contains(&blk.id) || !cfg.dominates(blk.id, header) {
                    return None;
                }
                if instr.result == Some(bound_local) {
                    if let LoweredInstrKind::LengthOf { operand } = instr.kind {
                        let root = unwrap_in_block_load(routine, blk, pos, operand);
                        def_in_dom = Some((blk.id, pos, root));
                    }
                } else if let LoweredInstrKind::StoreLocal { local, value } = instr.kind {
                    if local == bound_local {
                        if let Some((prev_pos, prev_iid)) =
                            find_def_in_block_before(routine, blk, pos, value)
                        {
                            if let Some(prev) = routine.instructions.get(prev_iid) {
                                if let LoweredInstrKind::LengthOf { operand } = prev.kind {
                                    let root =
                                        unwrap_in_block_load(routine, blk, prev_pos, operand);
                                    def_in_dom = Some((blk.id, prev_pos, root));
                                }
                            }
                        }
                    }
                }
            }
        }
        if total_defs == 1 {
            if let Some((def_blk, def_pos, container)) = def_in_dom {
                candidate_container = Some((container, false, def_blk, def_pos));
            }
        }
    }

    let (container, defined_in_header, def_blk, def_pos) = candidate_container?;
    if routine.mutex_params.contains(&container) || mut_borrowed_owners.contains(&container) {
        return None;
    }
    let container_ty = routine.locals.get(container).and_then(|l| l.type_id)?;
    if !type_info.is_linear_container(container_ty) {
        return None;
    }

    // Compute exact blocks that can execute between `(def_blk, def_pos)` and `loop_blocks`
    // without re-executing `def_blk`.
    let relevant_blocks: HashSet<LoweredBlockId> = if defined_in_header {
        loop_blocks.clone()
    } else {
        let mut fwd = HashSet::new();
        let mut q = VecDeque::new();
        for &s in &cfg.succs[def_blk.0] {
            if s != def_blk && fwd.insert(s) {
                q.push_back(s);
            }
        }
        while let Some(cur) = q.pop_front() {
            for &s in &cfg.succs[cur.0] {
                if s != def_blk && fwd.insert(s) {
                    q.push_back(s);
                }
            }
        }

        let mut bwd = HashSet::new();
        let mut bq = VecDeque::new();
        for &lb in loop_blocks {
            if bwd.insert(lb) {
                bq.push_back(lb);
            }
        }
        while let Some(cur) = bq.pop_front() {
            for &p in &cfg.preds[cur.0] {
                if p != def_blk && bwd.insert(p) {
                    bq.push_back(p);
                }
            }
        }

        let mut rel: HashSet<LoweredBlockId> = fwd.intersection(&bwd).copied().collect();
        rel.extend(loop_blocks.iter().copied());
        rel.insert(def_blk);
        rel
    };

    // Reject any mutation, reassignment, or aliasing call affecting `container`
    // along any path from `(def_blk, def_pos)` through `loop_blocks`.
    for &bid in &relevant_blocks {
        let blk = routine.blocks.get(bid)?;
        let start_pos = if blk.id == def_blk {
            (def_pos + 1).min(blk.instructions.len())
        } else {
            0
        };
        for &iid in &blk.instructions[start_pos..] {
            let instr = routine.instructions.get(iid)?;
            if instr_may_invalidate_container(routine, instr, container, container_ty, type_info) {
                return None;
            }
        }
    }

    Some(container)
}

fn can_reach_without_header(
    cfg: &CfgInfo,
    loop_blocks: &HashSet<LoweredBlockId>,
    header: LoweredBlockId,
    start: LoweredBlockId,
    goal: LoweredBlockId,
) -> bool {
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    for &succ in &cfg.succs[start.0] {
        if succ != header && loop_blocks.contains(&succ) && visited.insert(succ) {
            if succ == goal {
                return true;
            }
            queue.push_back(succ);
        }
    }
    while let Some(cur) = queue.pop_front() {
        for &succ in &cfg.succs[cur.0] {
            if succ != header && loop_blocks.contains(&succ) && visited.insert(succ) {
                if succ == goal {
                    return true;
                }
                queue.push_back(succ);
            }
        }
    }
    false
}

pub(crate) struct CfgInfo {
    pub succs: Vec<Vec<LoweredBlockId>>,
    pub preds: Vec<Vec<LoweredBlockId>>,
    dom_words: Vec<Vec<u64>>,
    word_count: usize,
}

impl CfgInfo {
    pub(crate) fn build(routine: &LoweredRoutine) -> Self {
        let n = routine.blocks.len();
        let mut succs = vec![Vec::new(); n];
        let mut preds = vec![Vec::new(); n];

        for blk in routine.blocks.iter() {
            if let Some(term) = &blk.terminator {
                for_each_term_target(term, |t| {
                    if t.0 < n {
                        succs[blk.id.0].push(t);
                        preds[t.0].push(blk.id);
                    }
                });
            }
        }

        let word_count = n.div_ceil(64).max(1);
        let mut all_ones = vec![u64::MAX; word_count];
        let tail_bits = n % 64;
        if tail_bits != 0 {
            all_ones[word_count - 1] = (1u64 << tail_bits) - 1;
        }

        let mut dom_words = vec![all_ones; n];
        let entry = routine.entry_block.0;
        if entry < n {
            dom_words[entry].fill(0);
            dom_words[entry][entry / 64] |= 1u64 << (entry % 64);
        }

        // Compute RPO order for fast dominator convergence.
        let mut visited = vec![false; n];
        let mut postorder = Vec::with_capacity(n);
        if entry < n {
            let mut stack = vec![(entry, 0usize)];
            visited[entry] = true;
            while let Some((node, next_i)) = stack.last_mut() {
                let u = *node;
                if *next_i < succs[u].len() {
                    let v = succs[u][*next_i].0;
                    *next_i += 1;
                    if !visited[v] {
                        visited[v] = true;
                        stack.push((v, 0));
                    }
                } else {
                    postorder.push(u);
                    stack.pop();
                }
            }
        }
        postorder.reverse();

        for (b, &was_visited) in visited.iter().enumerate() {
            if !was_visited {
                dom_words[b].fill(0);
            }
        }

        let mut changed = true;
        while changed {
            changed = false;
            for &b in &postorder {
                if b == entry {
                    continue;
                }
                let mut first = true;
                let mut new_dom = vec![0u64; word_count];
                for &p in &preds[b] {
                    if !visited[p.0] {
                        continue;
                    }
                    if first {
                        new_dom.copy_from_slice(&dom_words[p.0]);
                        first = false;
                    } else {
                        for (dst, &src) in new_dom.iter_mut().zip(dom_words[p.0].iter()) {
                            *dst &= src;
                        }
                    }
                }
                new_dom[b / 64] |= 1u64 << (b % 64);
                if new_dom != dom_words[b] {
                    dom_words[b] = new_dom;
                    changed = true;
                }
            }
        }

        Self {
            succs,
            preds,
            dom_words,
            word_count,
        }
    }

    pub(crate) fn dominates(&self, a: LoweredBlockId, b: LoweredBlockId) -> bool {
        if a.0 / 64 >= self.word_count || b.0 >= self.dom_words.len() {
            return false;
        }
        (self.dom_words[b.0][a.0 / 64] & (1u64 << (a.0 % 64))) != 0
    }

    pub(crate) fn def_strictly_dominates_all(
        &self,
        def_blk: LoweredBlockId,
        def_pos: usize,
        reads: &[(LoweredBlockId, Option<usize>)],
    ) -> bool {
        reads.iter().all(|&(read_blk, read_pos)| {
            if read_blk == def_blk {
                read_pos.is_none_or(|rp| rp > def_pos)
            } else {
                self.dominates(def_blk, read_blk)
            }
        })
    }
}

pub(crate) fn for_each_term_target(term: &LoweredTerminator, mut f: impl FnMut(LoweredBlockId)) {
    match term {
        LoweredTerminator::Jump { target } => f(*target),
        LoweredTerminator::Branch {
            then_block,
            else_block,
            ..
        } => {
            f(*then_block);
            f(*else_block);
        }
        LoweredTerminator::Switch { cases, default, .. } => {
            for &(_, target) in cases {
                f(target);
            }
            if let Some(d) = default {
                f(*d);
            }
        }
        LoweredTerminator::Return { .. }
        | LoweredTerminator::Report { .. }
        | LoweredTerminator::Panic { .. }
        | LoweredTerminator::Unreachable => {}
    }
}

fn rewrite_local(
    slot: &mut LoweredLocalId,
    alias: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> bool {
    if let Some(&rep) = alias.get(slot) {
        if rep != *slot {
            *slot = rep;
            return true;
        }
    }
    false
}

fn rewrite_place(
    path: &mut [LoweredPlaceProj],
    alias: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> bool {
    let mut changed = false;
    for proj in path {
        if let LoweredPlaceProj::Index(idx) = proj {
            changed |= rewrite_local(idx, alias);
        }
    }
    changed
}

fn rewrite_instr_reads(
    kind: &mut LoweredInstrKind,
    alias: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> bool {
    let mut changed = false;
    match kind {
        LoweredInstrKind::Const(LoweredOperand::Local(l)) => changed |= rewrite_local(l, alias),
        LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadGlobal { .. }
        | LoweredInstrKind::ProcessorYield
        | LoweredInstrKind::RoutineRef { .. } => {}
        LoweredInstrKind::LoadLocal { local }
        | LoweredInstrKind::CloneLocal { local }
        | LoweredInstrKind::CheckRecoverable { operand: local }
        | LoweredInstrKind::UnwrapRecoverable { operand: local }
        | LoweredInstrKind::ExtractRecoverableError { operand: local }
        | LoweredInstrKind::StoreGlobal { value: local, .. }
        | LoweredInstrKind::AwaitEventual {
            eventual: local, ..
        }
        | LoweredInstrKind::OptionalHasValue { operand: local }
        | LoweredInstrKind::LengthOf { operand: local }
        | LoweredInstrKind::TypeNameOf { operand: local }
        | LoweredInstrKind::SizeOfValue { operand: local }
        | LoweredInstrKind::ConstructOwned { value: local, .. }
        | LoweredInstrKind::ReadBorrow { borrow: local }
        | LoweredInstrKind::ConstructPointer { value: local, .. }
        | LoweredInstrKind::WeakDowngrade { pointer: local, .. }
        | LoweredInstrKind::WeakUpgrade { pointer: local, .. }
        | LoweredInstrKind::DerefPointer { pointer: local, .. }
        | LoweredInstrKind::FieldAccess { base: local, .. }
        | LoweredInstrKind::Cast { operand: local, .. }
        | LoweredInstrKind::UnwrapShell { operand: local }
        | LoweredInstrKind::UnaryOp { operand: local, .. } => {
            changed |= rewrite_local(local, alias);
        }
        LoweredInstrKind::DropLocal { .. }
        | LoweredInstrKind::InitChannel { .. }
        | LoweredInstrKind::ChannelSender { .. }
        | LoweredInstrKind::ChannelReceiver { .. }
        | LoweredInstrKind::ChannelReceiveOptional { .. }
        | LoweredInstrKind::ChannelTryReceive { .. }
        | LoweredInstrKind::ChannelIsClosed { .. }
        | LoweredInstrKind::MutexLock { .. }
        | LoweredInstrKind::MutexUnlock { .. }
        | LoweredInstrKind::ConsumeOwned { .. }
        | LoweredInstrKind::GiveBackBorrow { .. }
        | LoweredInstrKind::FinalizeEach { .. } => {}
        LoweredInstrKind::StoreLocal { value, .. } => changed |= rewrite_local(value, alias),
        LoweredInstrKind::StoreField { path, value, .. } => {
            changed |= rewrite_place(path, alias);
            changed |= rewrite_local(value, alias);
        }
        LoweredInstrKind::StoreIndex {
            path, index, value, ..
        } => {
            changed |= rewrite_place(path, alias);
            changed |= rewrite_local(index, alias);
            changed |= rewrite_local(value, alias);
        }
        LoweredInstrKind::ContainerMutate { path, args, .. } => {
            changed |= rewrite_place(path, alias);
            for a in args {
                changed |= rewrite_local(a, alias);
            }
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path } => {
            changed |= rewrite_local(base, alias);
            changed |= rewrite_place(path, alias);
        }
        LoweredInstrKind::ConstructBorrow { path, .. } => {
            changed |= rewrite_place(path, alias);
        }
        LoweredInstrKind::Call { args, .. }
        | LoweredInstrKind::SpawnCall { args, .. }
        | LoweredInstrKind::AsyncCall { args, .. }
        | LoweredInstrKind::IntrinsicCall { args, .. }
        | LoweredInstrKind::RuntimeHook { args, .. }
        | LoweredInstrKind::ConstructLinear { elements: args, .. }
        | LoweredInstrKind::ConstructSet { members: args, .. }
        | LoweredInstrKind::ClosureRef { env: args, .. }
        | LoweredInstrKind::ConstraintCall { args, .. } => {
            for a in args {
                changed |= rewrite_local(a, alias);
            }
        }
        LoweredInstrKind::ForeignCall(fc) => {
            for a in &mut fc.args {
                changed |= rewrite_local(a, alias);
            }
        }
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            changed |= rewrite_local(callee, alias);
            for a in args {
                changed |= rewrite_local(a, alias);
            }
        }
        LoweredInstrKind::ChannelSend { value, .. }
        | LoweredInstrKind::StoreMutexValue { value, .. } => {
            changed |= rewrite_local(value, alias);
        }
        LoweredInstrKind::StoreDeref { pointer, value }
        | LoweredInstrKind::IndexAccess {
            container: pointer,
            index: value,
        }
        | LoweredInstrKind::BinaryOp {
            left: pointer,
            right: value,
            ..
        } => {
            changed |= rewrite_local(pointer, alias);
            changed |= rewrite_local(value, alias);
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            changed |= rewrite_local(container, alias);
            changed |= rewrite_local(start, alias);
            changed |= rewrite_local(end, alias);
        }
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            for (_, l) in fields {
                changed |= rewrite_local(l, alias);
            }
        }
        LoweredInstrKind::ConstructEntry { payload, .. }
        | LoweredInstrKind::ConstructOptional { value: payload, .. }
        | LoweredInstrKind::ConstructError { value: payload, .. } => {
            if let Some(l) = payload {
                changed |= rewrite_local(l, alias);
            }
        }
        LoweredInstrKind::ConstructMap { entries, .. } => {
            for (k, v) in entries {
                changed |= rewrite_local(k, alias);
                changed |= rewrite_local(v, alias);
            }
        }
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            for tuple in tuples {
                for v in tuple {
                    changed |= rewrite_local(v, alias);
                }
            }
        }
        LoweredInstrKind::RelationOp { values, .. } => {
            for v in values {
                changed |= rewrite_local(v, alias);
            }
        }
        LoweredInstrKind::Query(q) => {
            if let LoweredQueryRelation::Value(local) = &mut q.relation {
                changed |= rewrite_local(local, alias);
            }
            for a in q.rel_args.iter_mut().chain(q.args.iter_mut()) {
                changed |= rewrite_local(a, alias);
            }
        }
    }
    changed
}

fn rewrite_term_reads(
    term: &mut LoweredTerminator,
    alias: &HashMap<LoweredLocalId, LoweredLocalId>,
) -> bool {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => false,
        LoweredTerminator::Branch { condition, .. } => rewrite_local(condition, alias),
        LoweredTerminator::Switch { scrutinee, .. } => rewrite_local(scrutinee, alias),
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value, .. } => {
            value.as_mut().is_some_and(|v| rewrite_local(v, alias))
        }
    }
}

pub(crate) fn collect_place_reads(path: &[LoweredPlaceProj], out: &mut Vec<LoweredLocalId>) {
    for proj in path {
        if let LoweredPlaceProj::Index(idx) = proj {
            out.push(*idx);
        }
    }
}

pub(crate) fn collect_instr_reads(kind: &LoweredInstrKind, out: &mut Vec<LoweredLocalId>) {
    match kind {
        LoweredInstrKind::Const(LoweredOperand::Local(l)) => out.push(*l),
        LoweredInstrKind::Const(_)
        | LoweredInstrKind::LoadGlobal { .. }
        | LoweredInstrKind::ProcessorYield
        | LoweredInstrKind::RoutineRef { .. } => {}
        LoweredInstrKind::LoadLocal { local }
        | LoweredInstrKind::CloneLocal { local }
        | LoweredInstrKind::DropLocal { local }
        | LoweredInstrKind::CheckRecoverable { operand: local }
        | LoweredInstrKind::UnwrapRecoverable { operand: local }
        | LoweredInstrKind::ExtractRecoverableError { operand: local }
        | LoweredInstrKind::StoreGlobal { value: local, .. }
        | LoweredInstrKind::AwaitEventual {
            eventual: local, ..
        }
        | LoweredInstrKind::InitChannel { channel: local }
        | LoweredInstrKind::ChannelSender { channel: local }
        | LoweredInstrKind::ChannelReceiver { channel: local }
        | LoweredInstrKind::ChannelReceiveOptional { channel: local }
        | LoweredInstrKind::ChannelTryReceive { channel: local }
        | LoweredInstrKind::ChannelIsClosed { channel: local }
        | LoweredInstrKind::MutexLock { mutex: local }
        | LoweredInstrKind::MutexUnlock { mutex: local }
        | LoweredInstrKind::OptionalHasValue { operand: local }
        | LoweredInstrKind::LengthOf { operand: local }
        | LoweredInstrKind::TypeNameOf { operand: local }
        | LoweredInstrKind::SizeOfValue { operand: local }
        | LoweredInstrKind::ConstructOwned { value: local, .. }
        | LoweredInstrKind::ConsumeOwned { value: local }
        | LoweredInstrKind::ReadBorrow { borrow: local }
        | LoweredInstrKind::ConstructPointer { value: local, .. }
        | LoweredInstrKind::WeakDowngrade { pointer: local, .. }
        | LoweredInstrKind::WeakUpgrade { pointer: local, .. }
        | LoweredInstrKind::DerefPointer { pointer: local, .. }
        | LoweredInstrKind::GiveBackBorrow { borrow: local }
        | LoweredInstrKind::FieldAccess { base: local, .. }
        | LoweredInstrKind::FinalizeEach {
            container: local, ..
        }
        | LoweredInstrKind::Cast { operand: local, .. }
        | LoweredInstrKind::UnwrapShell { operand: local }
        | LoweredInstrKind::UnaryOp { operand: local, .. } => out.push(*local),
        LoweredInstrKind::StoreLocal { value, .. } => out.push(*value),
        LoweredInstrKind::StoreField {
            base, path, value, ..
        } => {
            out.push(*base);
            collect_place_reads(path, out);
            out.push(*value);
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            out.push(*base);
            collect_place_reads(path, out);
            out.push(*index);
            out.push(*value);
        }
        LoweredInstrKind::ContainerMutate {
            base, path, args, ..
        } => {
            out.push(*base);
            collect_place_reads(path, out);
            out.extend_from_slice(args);
        }
        LoweredInstrKind::ReadPlace { base, path }
        | LoweredInstrKind::LengthOfPlace { base, path }
        | LoweredInstrKind::ConstructBorrow {
            owner: base, path, ..
        } => {
            out.push(*base);
            collect_place_reads(path, out);
        }
        LoweredInstrKind::Call { args, .. }
        | LoweredInstrKind::SpawnCall { args, .. }
        | LoweredInstrKind::AsyncCall { args, .. }
        | LoweredInstrKind::IntrinsicCall { args, .. }
        | LoweredInstrKind::RuntimeHook { args, .. }
        | LoweredInstrKind::ConstructLinear { elements: args, .. }
        | LoweredInstrKind::ConstructSet { members: args, .. }
        | LoweredInstrKind::ClosureRef { env: args, .. }
        | LoweredInstrKind::ConstraintCall { args, .. } => out.extend_from_slice(args),
        LoweredInstrKind::ForeignCall(fc) => out.extend_from_slice(&fc.args),
        LoweredInstrKind::CallIndirect { callee, args, .. } => {
            out.push(*callee);
            out.extend_from_slice(args);
        }
        LoweredInstrKind::ChannelSend { channel, value }
        | LoweredInstrKind::StoreMutexValue {
            mutex: channel,
            value,
        }
        | LoweredInstrKind::StoreDeref {
            pointer: channel,
            value,
        }
        | LoweredInstrKind::IndexAccess {
            container: channel,
            index: value,
        }
        | LoweredInstrKind::BinaryOp {
            left: channel,
            right: value,
            ..
        } => {
            out.push(*channel);
            out.push(*value);
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            out.push(*container);
            out.push(*start);
            out.push(*end);
        }
        LoweredInstrKind::ConstructRecord { fields, .. } => {
            for &(_, l) in fields {
                out.push(l);
            }
        }
        LoweredInstrKind::ConstructEntry { payload, .. }
        | LoweredInstrKind::ConstructOptional { value: payload, .. }
        | LoweredInstrKind::ConstructError { value: payload, .. } => {
            if let Some(l) = payload {
                out.push(*l);
            }
        }
        LoweredInstrKind::ConstructMap { entries, .. } => {
            for &(k, v) in entries {
                out.push(k);
                out.push(v);
            }
        }
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            for tuple in tuples {
                out.extend_from_slice(tuple);
            }
        }
        LoweredInstrKind::RelationOp { base, values, .. } => {
            out.push(*base);
            out.extend_from_slice(values);
        }
        LoweredInstrKind::Query(q) => {
            if let LoweredQueryRelation::Value(local) = q.relation {
                out.push(local);
            }
            out.extend_from_slice(&q.rel_args);
            out.extend_from_slice(&q.args);
        }
    }
}

pub(crate) fn collect_term_reads(term: &LoweredTerminator, out: &mut Vec<LoweredLocalId>) {
    match term {
        LoweredTerminator::Jump { .. } | LoweredTerminator::Unreachable => {}
        LoweredTerminator::Branch { condition, .. } => out.push(*condition),
        LoweredTerminator::Switch { scrutinee, .. } => out.push(*scrutinee),
        LoweredTerminator::Return { value }
        | LoweredTerminator::Report { value }
        | LoweredTerminator::Panic { value, .. } => {
            if let Some(local) = value {
                out.push(*local);
            }
        }
    }
}
