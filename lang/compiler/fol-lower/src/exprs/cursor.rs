use crate::{
    control::{LoweredInstr, LoweredInstrKind, LoweredLocal, LoweredOperand},
    ids::{LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredTypeId},
    LoweredGlobalId, LoweredPackage, LoweredRoutine, LoweredRoutineId, LoweringError,
    LoweringErrorKind, SourcePlace,
};
use fol_parser::ast::{AstNode, Literal};
use fol_resolver::{
    MountedSymbolProvenance, PackageIdentity, ResolvedSymbol, SourceUnitId, SymbolId, SymbolKind,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoweredValue {
    pub local_id: LoweredLocalId,
    pub type_id: LoweredTypeId,
    pub recoverable_error_type: Option<LoweredTypeId>,
}

#[derive(Debug, Clone)]
pub(crate) struct EntryVariantLowering {
    pub type_id: LoweredTypeId,
    pub payload_type: Option<LoweredTypeId>,
    pub default: Option<AstNode>,
}

#[derive(Debug, Clone)]
pub(crate) struct RoutineDefaultLowering {
    pub package_identity: PackageIdentity,
    pub source_unit_id: SourceUnitId,
    pub scope_id: fol_resolver::ScopeId,
    pub defaults: Vec<Option<AstNode>>,
    pub variadic_index: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeferScopeKind {
    Ordinary,
    Loop,
}

#[derive(Debug, Clone)]
pub(crate) struct DeferredBody {
    pub source_unit_id: SourceUnitId,
    pub scope_id: fol_resolver::ScopeId,
    pub body: Vec<AstNode>,
    pub error_only: bool,
}

/// A `fin` local that must run its custom finalizer at scope exit (V3_MEM §6),
/// unless the value has been moved out of its declaring scope (then its new
/// owner finalizes it). `symbol` lets scope-exit lowering consult the typed
/// move state to skip a moved-out local.
#[derive(Debug, Clone)]
pub(crate) struct FinalizeEntry {
    pub local: LoweredLocalId,
    pub symbol: SymbolId,
    pub callee: LoweredRoutineId,
    pub secondary_callee: Option<LoweredRoutineId>,
    /// Field names from the local down to the `fin` value, empty when the local
    /// *is* the value. A record holding a `fin` field is finalized through this
    /// path at scope exit: the field is read out and consumed, which is why the
    /// holder's structural lexical drop is suppressed (the partial move makes a
    /// whole-value drop invalid).
    pub path: Vec<String>,
    /// Set when the value at the end of `path` is a container: its elements are
    /// finalized by iteration rather than a direct call.
    pub form: Option<crate::FinalizeEachForm>,
    /// Set when the value at the end of `path` is a channel handle: the messages
    /// nobody received are taken out and finalized one by one.
    pub messages: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveDeferScope {
    pub kind: DeferScopeKind,
    pub entries: Vec<DeferredBody>,
    pub mutex_guards: Vec<LoweredLocalId>,
    pub finalizations: Vec<FinalizeEntry>,
    pub lexical_drops: Vec<LoweredLocalId>,
}

#[derive(Debug, Default)]
pub(crate) struct WorkspaceDeclIndex<'a> {
    typed_packages: BTreeMap<PackageIdentity, &'a fol_typecheck::TypedPackage>,
    globals: BTreeMap<(PackageIdentity, SymbolId), LoweredGlobalId>,
    global_const_ints: BTreeMap<(PackageIdentity, SymbolId), i64>,
    routines: BTreeMap<(PackageIdentity, SymbolId), LoweredRoutineId>,
    routine_params: BTreeMap<(PackageIdentity, LoweredRoutineId), Vec<LoweredTypeId>>,
    routine_param_names: BTreeMap<(PackageIdentity, LoweredRoutineId), Vec<String>>,
    routine_param_defaults: BTreeMap<(PackageIdentity, LoweredRoutineId), RoutineDefaultLowering>,
    routine_has_receiver: BTreeMap<(PackageIdentity, LoweredRoutineId), bool>,
    entry_variants: BTreeMap<(PackageIdentity, SymbolId, String), EntryVariantLowering>,
    entry_runtime_types: BTreeMap<(PackageIdentity, SymbolId), LoweredTypeId>,
    alias_targets: BTreeMap<(PackageIdentity, SymbolId), LoweredTypeId>,
    record_fields: BTreeMap<(PackageIdentity, SymbolId, String), LoweredTypeId>,
    record_runtime_types: BTreeMap<(PackageIdentity, SymbolId), LoweredTypeId>,
}

impl<'a> WorkspaceDeclIndex<'a> {
    pub(crate) fn from_workspace(
        typed: &'a fol_typecheck::TypedWorkspace,
        packages: &BTreeMap<PackageIdentity, LoweredPackage>,
    ) -> Self {
        let mut index = Self::default();
        for typed_package in typed.packages() {
            index
                .typed_packages
                .insert(typed_package.identity.clone(), typed_package);
            let Some(lowered_package) = packages.get(&typed_package.identity) else {
                continue;
            };
            index.extend_package(typed_package, lowered_package);
        }
        index.populate_global_const_ints(packages);
        index
    }

    fn populate_global_const_ints(&mut self, packages: &BTreeMap<PackageIdentity, LoweredPackage>) {
        for (identity, package) in packages {
            for global in package.global_decls.values() {
                if global.mutable {
                    continue;
                }
                let mut seen = std::collections::BTreeSet::new();
                if let Some(value) =
                    Self::resolve_global_const_int(packages, identity, global.symbol_id, &mut seen)
                {
                    self.global_const_ints
                        .insert((identity.clone(), global.symbol_id), value);
                }
            }
        }
    }

    fn resolve_global_const_int(
        packages: &BTreeMap<PackageIdentity, LoweredPackage>,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
        seen: &mut std::collections::BTreeSet<(PackageIdentity, SymbolId)>,
    ) -> Option<i64> {
        if !seen.insert((identity.clone(), symbol_id)) {
            return None;
        }
        let global = packages
            .get(identity)?
            .global_decls
            .values()
            .find(|g| g.symbol_id == symbol_id)?;
        if global.mutable {
            return None;
        }
        match &global.initializer {
            Some(crate::LoweredGlobalInit::Operand(LoweredOperand::Int(value))) => {
                i64::try_from(*value).ok()
            }
            Some(crate::LoweredGlobalInit::Operand(LoweredOperand::UInt(value))) => {
                i64::try_from(*value).ok()
            }
            Some(crate::LoweredGlobalInit::GlobalRef { package, symbol }) => {
                Self::resolve_global_const_int(packages, package, *symbol, seen)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn build(workspace: &crate::LoweredWorkspace) -> Self {
        let mut index = Self::default();
        for package in workspace.packages() {
            for global in package.global_decls.values() {
                index
                    .globals
                    .insert((package.identity.clone(), global.symbol_id), global.id);
            }
            for routine in package.routine_decls.values() {
                if let Some(symbol_id) = routine.symbol_id {
                    index
                        .routines
                        .insert((package.identity.clone(), symbol_id), routine.id);
                }
                let params = routine
                    .params
                    .iter()
                    .filter_map(|param| routine.locals.get(*param).and_then(|local| local.type_id))
                    .collect::<Vec<_>>();
                let param_names = routine
                    .params
                    .iter()
                    .filter_map(|param| {
                        routine
                            .locals
                            .get(*param)
                            .and_then(|local| local.name.clone())
                    })
                    .collect::<Vec<_>>();
                let routine_key = (package.identity.clone(), routine.id);
                index.routine_params.insert(routine_key.clone(), params);
                index
                    .routine_param_names
                    .insert(routine_key.clone(), param_names);
                index
                    .routine_has_receiver
                    .insert(routine_key, routine.receiver_type.is_some());
            }
        }
        index
    }

    pub(crate) fn extend_package(
        &mut self,
        typed_package: &fol_typecheck::TypedPackage,
        package: &LoweredPackage,
    ) {
        for global in package.global_decls.values() {
            self.globals
                .insert((package.identity.clone(), global.symbol_id), global.id);
        }
        for routine in package.routine_decls.values() {
            if let Some(symbol_id) = routine.symbol_id {
                self.routines
                    .insert((package.identity.clone(), symbol_id), routine.id);
                if let Some(typed_symbol) = typed_package.program.typed_symbol(symbol_id) {
                    if let Some(fol_typecheck::CheckedType::Routine(signature)) = typed_symbol
                        .declared_type
                        .and_then(|type_id| typed_package.program.type_table().get(type_id))
                    {
                        let mut defaults = typed_symbol.param_defaults.clone();
                        let mut variadic_index = signature.variadic_index;
                        if typed_symbol.receiver_type.is_some() {
                            defaults.insert(0, None);
                            variadic_index = variadic_index.map(|index| index + 1);
                        }
                        self.routine_param_defaults.insert(
                            (package.identity.clone(), routine.id),
                            RoutineDefaultLowering {
                                package_identity: package.identity.clone(),
                                source_unit_id: typed_symbol.source_unit_id,
                                scope_id: typed_symbol.scope_id,
                                defaults,
                                variadic_index,
                            },
                        );
                    }
                }
            }
            let params = routine
                .params
                .iter()
                .filter_map(|param| routine.locals.get(*param).and_then(|local| local.type_id))
                .collect::<Vec<_>>();
            let param_names = routine
                .params
                .iter()
                .filter_map(|param| {
                    routine
                        .locals
                        .get(*param)
                        .and_then(|local| local.name.clone())
                })
                .collect::<Vec<_>>();
            let routine_key = (package.identity.clone(), routine.id);
            self.routine_params.insert(routine_key.clone(), params);
            self.routine_param_names
                .insert(routine_key.clone(), param_names);
            self.routine_has_receiver
                .insert(routine_key, routine.receiver_type.is_some());
        }
        self.extend_entry_variants(typed_package, package);
        for (symbol_id, type_decl) in &package.type_decls {
            match &type_decl.kind {
                crate::LoweredTypeDeclKind::Record { fields } => {
                    self.record_runtime_types.insert(
                        (package.identity.clone(), *symbol_id),
                        type_decl.runtime_type,
                    );
                    for field in fields {
                        self.record_fields.insert(
                            (package.identity.clone(), *symbol_id, field.name.clone()),
                            field.type_id,
                        );
                    }
                }
                crate::LoweredTypeDeclKind::Entry { .. } => {
                    self.entry_runtime_types.insert(
                        (package.identity.clone(), *symbol_id),
                        type_decl.runtime_type,
                    );
                }
                crate::LoweredTypeDeclKind::Alias { target_type } => {
                    self.alias_targets
                        .insert((package.identity.clone(), *symbol_id), *target_type);
                }
            }
        }
    }

    pub(crate) fn routine_has_receiver(
        &self,
        identity: &PackageIdentity,
        routine_id: LoweredRoutineId,
    ) -> bool {
        self.routine_has_receiver
            .get(&(identity.clone(), routine_id))
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn global_id_for_symbol(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> Option<LoweredGlobalId> {
        self.globals.get(&(identity.clone(), symbol_id)).copied()
    }

    pub(crate) fn global_const_int(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> Option<i64> {
        self.global_const_ints
            .get(&(identity.clone(), symbol_id))
            .copied()
    }

    pub(crate) fn routine_id_for_symbol(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> Option<LoweredRoutineId> {
        self.routines.get(&(identity.clone(), symbol_id)).copied()
    }

    pub(crate) fn routine_param_types(
        &self,
        identity: &PackageIdentity,
        routine_id: LoweredRoutineId,
    ) -> Option<&[LoweredTypeId]> {
        self.routine_params
            .get(&(identity.clone(), routine_id))
            .map(Vec::as_slice)
    }

    pub(crate) fn routine_param_names(
        &self,
        identity: &PackageIdentity,
        routine_id: LoweredRoutineId,
    ) -> Option<&[String]> {
        self.routine_param_names
            .get(&(identity.clone(), routine_id))
            .map(Vec::as_slice)
    }

    pub(crate) fn routine_param_defaults(
        &self,
        identity: &PackageIdentity,
        routine_id: LoweredRoutineId,
    ) -> Option<&RoutineDefaultLowering> {
        self.routine_param_defaults
            .get(&(identity.clone(), routine_id))
    }

    pub(crate) fn typed_package(
        &self,
        identity: &PackageIdentity,
    ) -> Option<&fol_typecheck::TypedPackage> {
        self.typed_packages.get(identity).copied()
    }

    pub(crate) fn entry_variant(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
        variant: &str,
    ) -> Option<&EntryVariantLowering> {
        self.entry_variants
            .get(&(identity.clone(), symbol_id, variant.to_string()))
    }

    pub(crate) fn is_entry_type(&self, identity: &PackageIdentity, symbol_id: SymbolId) -> bool {
        self.entry_runtime_types
            .contains_key(&(identity.clone(), symbol_id))
    }

    /// The structural type behind a named type, or the type itself.
    pub(crate) fn resolve_named(
        &self,
        type_table: &crate::LoweredTypeTable,
        mut type_id: LoweredTypeId,
    ) -> LoweredTypeId {
        while let Some(crate::LoweredType::Named {
            package, symbol, ..
        }) = type_table.get(type_id)
        {
            let key = (package.clone(), *symbol);
            let target = self
                .alias_targets
                .get(&key)
                .or_else(|| self.record_runtime_types.get(&key))
                .or_else(|| self.entry_runtime_types.get(&key));
            match target {
                Some(target) if *target != type_id => type_id = *target,
                _ => break,
            }
        }
        type_id
    }

    pub(crate) fn alias_target(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> Option<LoweredTypeId> {
        self.alias_targets
            .get(&(identity.clone(), symbol_id))
            .copied()
    }

    pub(crate) fn record_field(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
        field: &str,
    ) -> Option<LoweredTypeId> {
        self.record_fields
            .get(&(identity.clone(), symbol_id, field.to_string()))
            .copied()
    }

    pub(crate) fn record_runtime_type(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> Option<LoweredTypeId> {
        self.record_runtime_types
            .get(&(identity.clone(), symbol_id))
            .copied()
    }

    pub(crate) fn record_fields(
        &self,
        identity: &PackageIdentity,
        symbol_id: SymbolId,
    ) -> BTreeMap<String, LoweredTypeId> {
        self.record_fields
            .iter()
            .filter_map(|((package, symbol, field), type_id)| {
                (package == identity && *symbol == symbol_id).then_some((field.clone(), *type_id))
            })
            .collect()
    }

    fn extend_entry_variants(
        &mut self,
        typed_package: &fol_typecheck::TypedPackage,
        package: &LoweredPackage,
    ) {
        for (source_unit_index, source_unit) in typed_package
            .program
            .resolved()
            .syntax()
            .source_units
            .iter()
            .enumerate()
        {
            if source_unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build {
                continue;
            }
            let source_unit_id = SourceUnitId(source_unit_index);
            for item in source_unit
                .items
                .iter()
                .filter(|item| !item.node.is_erased_declaration())
            {
                let AstNode::TypeDecl {
                    name,
                    type_def: fol_parser::ast::TypeDefinition::Entry { variant_meta, .. },
                    ..
                } = &item.node
                else {
                    continue;
                };
                let Some(symbol_id) = crate::decls::find_local_symbol_id(
                    &typed_package.program,
                    source_unit_id,
                    SymbolKind::Type,
                    name,
                ) else {
                    continue;
                };
                let Some(type_decl) = package.type_decls.get(&symbol_id) else {
                    continue;
                };
                let crate::LoweredTypeDeclKind::Entry { variants } = &type_decl.kind else {
                    continue;
                };
                for variant in variants {
                    let default = variant_meta
                        .get(&variant.name)
                        .and_then(|meta| meta.default.clone());
                    self.entry_variants.insert(
                        (package.identity.clone(), symbol_id, variant.name.clone()),
                        EntryVariantLowering {
                            type_id: type_decl.runtime_type,
                            payload_type: variant.payload_type,
                            default,
                        },
                    );
                }
            }
        }
    }
}

pub(crate) struct RoutineCursor<'a> {
    pub(crate) routine: &'a mut LoweredRoutine,
    pub(crate) block_id: LoweredBlockId,
    next_local_index: usize,
    next_instr_index: usize,
    next_block_index: usize,
    pub(crate) loop_exit_blocks: Vec<LoweredBlockId>,
    loop_break_fin: Vec<Option<PathFinState>>,
    pub(crate) defer_scopes: Vec<ActiveDeferScope>,
    pub(crate) anonymous_routines: Vec<LoweredRoutine>,
    pub(crate) next_routine_index: usize,
    /// Bindings already consumed by an explicit `[fin]value` on the current path.
    pub(crate) early_finalized: std::collections::BTreeSet<SymbolId>,
    /// Bindings moved out of their local slot on the current path.
    pub(crate) moved_symbols: std::collections::BTreeSet<SymbolId>,
    /// Bindings consumed on some merged predecessor paths but live on others.
    pub(crate) maybe_consumed: std::collections::BTreeSet<SymbolId>,
    /// Per-binding runtime `bol` drop-flag local (`true` while live).
    pub(crate) fin_drop_flags: std::collections::BTreeMap<SymbolId, LoweredLocalId>,
    /// Set for a block or statement whose value is taken, with the type that
    /// the value has to have where one is known.
    pub(crate) taken_value: Option<Option<LoweredTypeId>>,
    /// Where the code that is being lowered stands in the source.
    pub(crate) place: Option<SourcePlace>,
}

#[derive(Debug, Clone)]
pub(crate) struct PathFinState {
    pub(crate) early_finalized: std::collections::BTreeSet<SymbolId>,
    pub(crate) moved_symbols: std::collections::BTreeSet<SymbolId>,
    pub(crate) maybe_consumed: std::collections::BTreeSet<SymbolId>,
}

impl PathFinState {
    pub(crate) fn is_definitely_consumed(&self, symbol: &SymbolId) -> bool {
        !self.maybe_consumed.contains(symbol)
            && (self.early_finalized.contains(symbol) || self.moved_symbols.contains(symbol))
    }

    pub(crate) fn merge_fallthrough(acc: &mut Option<Self>, branch: &Self) {
        match acc {
            None => *acc = Some(branch.clone()),
            Some(existing) => {
                let mut all_symbols = std::collections::BTreeSet::new();
                all_symbols.extend(existing.early_finalized.iter().copied());
                all_symbols.extend(existing.moved_symbols.iter().copied());
                all_symbols.extend(existing.maybe_consumed.iter().copied());
                all_symbols.extend(branch.early_finalized.iter().copied());
                all_symbols.extend(branch.moved_symbols.iter().copied());
                all_symbols.extend(branch.maybe_consumed.iter().copied());

                let mut next_early = std::collections::BTreeSet::new();
                let mut next_moved = std::collections::BTreeSet::new();
                let mut next_maybe = std::collections::BTreeSet::new();
                for symbol in all_symbols {
                    if existing.is_definitely_consumed(&symbol)
                        && branch.is_definitely_consumed(&symbol)
                    {
                        if existing.moved_symbols.contains(&symbol)
                            && branch.moved_symbols.contains(&symbol)
                        {
                            next_moved.insert(symbol);
                        } else {
                            next_early.insert(symbol);
                        }
                    } else {
                        next_maybe.insert(symbol);
                    }
                }
                existing.early_finalized = next_early;
                existing.moved_symbols = next_moved;
                existing.maybe_consumed = next_maybe;
            }
        }
    }
}

impl<'a> RoutineCursor<'a> {
    pub(crate) fn new(routine: &'a mut LoweredRoutine, block_id: LoweredBlockId) -> Self {
        Self {
            next_local_index: routine.locals.len(),
            next_instr_index: routine.instructions.len(),
            next_block_index: routine.blocks.len(),
            routine,
            block_id,
            loop_exit_blocks: Vec::new(),
            loop_break_fin: Vec::new(),
            defer_scopes: Vec::new(),
            early_finalized: std::collections::BTreeSet::new(),
            moved_symbols: std::collections::BTreeSet::new(),
            maybe_consumed: std::collections::BTreeSet::new(),
            fin_drop_flags: std::collections::BTreeMap::new(),
            taken_value: None,
            anonymous_routines: Vec::new(),
            next_routine_index: 0,
            place: None,
        }
    }

    /// Moves to the place of a node, if it is known, and returns the last place.
    pub(crate) fn enter_node(
        &mut self,
        typed_package: &fol_typecheck::TypedPackage,
        node: &AstNode,
    ) -> Option<SourcePlace> {
        const NESTED: usize = 8;
        let syntax = typed_package.program.resolved().syntax();
        let origin = first_syntax_id(node, NESTED).and_then(|id| syntax.syntax_index.origin(id));
        let place = origin.and_then(|origin| {
            Some(SourcePlace {
                file: origin.file.clone()?,
                line: u32::try_from(origin.line).ok()?,
            })
        });
        match place {
            Some(place) => self.place.replace(place),
            None => self.place.clone(),
        }
    }

    pub(crate) fn snapshot_fin_state(&self) -> PathFinState {
        PathFinState {
            early_finalized: self.early_finalized.clone(),
            moved_symbols: self.moved_symbols.clone(),
            maybe_consumed: self.maybe_consumed.clone(),
        }
    }

    pub(crate) fn restore_fin_state(&mut self, state: PathFinState) {
        self.early_finalized = state.early_finalized;
        self.moved_symbols = state.moved_symbols;
        self.maybe_consumed = state.maybe_consumed;
    }

    pub(crate) fn is_definitely_consumed(&self, symbol: &SymbolId) -> bool {
        !self.maybe_consumed.contains(symbol)
            && (self.early_finalized.contains(symbol) || self.moved_symbols.contains(symbol))
    }

    fn set_fin_drop_flag(&mut self, symbol: SymbolId, live: bool) -> Result<(), LoweringError> {
        let Some(flag_local) = self.fin_drop_flags.get(&symbol).copied() else {
            return Ok(());
        };
        if self.current_block_terminated()? {
            return Ok(());
        }
        let Some(bool_type) = self
            .routine
            .locals
            .get(flag_local)
            .and_then(|local| local.type_id)
        else {
            return Ok(());
        };
        let flag_val = self.allocate_local(bool_type, None);
        self.push_instr(
            Some(flag_val),
            LoweredInstrKind::Const(crate::LoweredOperand::Bool(live)),
        )?;
        self.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: flag_local,
                value: flag_val,
            },
        )?;
        Ok(())
    }

    pub(crate) fn mark_symbol_moved(&mut self, symbol: SymbolId) -> Result<(), LoweringError> {
        self.moved_symbols.insert(symbol);
        self.maybe_consumed.remove(&symbol);
        self.set_fin_drop_flag(symbol, false)
    }

    pub(crate) fn mark_symbol_early_finalized(
        &mut self,
        symbol: SymbolId,
    ) -> Result<(), LoweringError> {
        self.early_finalized.insert(symbol);
        self.maybe_consumed.remove(&symbol);
        self.set_fin_drop_flag(symbol, false)
    }

    pub(crate) fn mark_symbol_reassigned(&mut self, symbol: SymbolId) -> Result<(), LoweringError> {
        self.moved_symbols.remove(&symbol);
        self.early_finalized.remove(&symbol);
        self.maybe_consumed.remove(&symbol);
        self.set_fin_drop_flag(symbol, true)
    }

    /// Where the current block ends right now, so instructions appended after
    /// this point can be taken back if they turn out to be unwanted.
    pub(crate) fn instruction_mark(&self) -> (LoweredBlockId, usize) {
        let length = self
            .routine
            .blocks
            .get(self.block_id)
            .map(|block| block.instructions.len())
            .unwrap_or(0);
        (self.block_id, length)
    }

    /// Unlink instructions appended since `mark`. Only for instructions that
    /// compute a value and do nothing else -- a retracted borrow is invisible,
    /// a retracted call is not. Refuses if lowering has since moved to another
    /// block, because then the appended work is not what the mark describes.
    pub(crate) fn discard_instructions_after(&mut self, mark: (LoweredBlockId, usize)) -> bool {
        let (block_id, length) = mark;
        if block_id != self.block_id {
            return false;
        }
        let Some(block) = self.routine.blocks.get_mut(block_id) else {
            return false;
        };
        if block.instructions.len() <= length {
            return false;
        }
        block.instructions.truncate(length);
        true
    }

    pub(crate) fn switch_block(&mut self, block_id: LoweredBlockId) -> Result<(), LoweringError> {
        if self.routine.blocks.get(block_id).is_none() {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "lowered routine '{}' lost block {}",
                    self.routine.name, block_id.0
                ),
            ));
        }
        self.block_id = block_id;
        Ok(())
    }

    pub(crate) fn create_block(&mut self) -> LoweredBlockId {
        let block_id = self.routine.blocks.push(crate::LoweredBlock {
            id: LoweredBlockId(self.next_block_index),
            instructions: Vec::new(),
            terminator: None,
        });
        self.next_block_index += 1;
        block_id
    }

    pub(crate) fn push_loop_exit(&mut self, block_id: LoweredBlockId) {
        self.loop_exit_blocks.push(block_id);
        self.loop_break_fin.push(None);
    }

    pub(crate) fn pop_loop_exit_with_fin(&mut self) -> Option<PathFinState> {
        self.loop_exit_blocks.pop();
        self.loop_break_fin.pop().flatten()
    }

    pub(crate) fn record_loop_break_fin(&mut self) {
        let state = self.snapshot_fin_state();
        if let Some(slot) = self.loop_break_fin.last_mut() {
            PathFinState::merge_fallthrough(slot, &state);
        }
    }

    pub(crate) fn current_loop_exit(&self) -> Option<LoweredBlockId> {
        self.loop_exit_blocks.last().copied()
    }

    pub(crate) fn push_defer_scope(&mut self, kind: DeferScopeKind) {
        self.defer_scopes.push(ActiveDeferScope {
            kind,
            entries: Vec::new(),
            mutex_guards: Vec::new(),
            finalizations: Vec::new(),
            lexical_drops: Vec::new(),
        });
    }

    pub(crate) fn pop_defer_scope(&mut self) -> Option<ActiveDeferScope> {
        self.defer_scopes.pop()
    }

    pub(crate) fn defer_scope_depth(&self) -> usize {
        self.defer_scopes.len()
    }

    pub(crate) fn defer_scopes_snapshot(&self) -> Vec<ActiveDeferScope> {
        self.defer_scopes.clone()
    }

    pub(crate) fn restore_defer_scopes(&mut self, scopes: Vec<ActiveDeferScope>) {
        self.defer_scopes = scopes;
    }

    pub(crate) fn pop_top_defer_entry(&mut self) -> Option<DeferredBody> {
        self.defer_scopes.last_mut()?.entries.pop()
    }

    pub(crate) fn nearest_loop_defer_depth(&self) -> Option<usize> {
        self.defer_scopes
            .iter()
            .rposition(|scope| scope.kind == DeferScopeKind::Loop)
    }

    pub(crate) fn register_defer(
        &mut self,
        source_unit_id: SourceUnitId,
        scope_id: fol_resolver::ScopeId,
        body: &[AstNode],
        error_only: bool,
    ) -> Result<(), LoweringError> {
        let Some(scope) = self.defer_scopes.last_mut() else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "dfr registration requires an active dfr scope",
            ));
        };
        scope.entries.push(DeferredBody {
            source_unit_id,
            scope_id,
            body: body.to_vec(),
            error_only,
        });
        Ok(())
    }

    pub(crate) fn register_lexical_drop(
        &mut self,
        local: LoweredLocalId,
    ) -> Result<(), LoweringError> {
        let Some(scope) = self.defer_scopes.last_mut() else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "owned local registration requires an active lexical scope",
            ));
        };
        scope.lexical_drops.push(local);
        Ok(())
    }

    pub(crate) fn register_finalization(
        &mut self,
        type_table: &crate::LoweredTypeTable,
        entry: FinalizeEntry,
    ) -> Result<(), LoweringError> {
        let symbol = entry.symbol;
        let already_in_scope = self
            .defer_scopes
            .last()
            .is_some_and(|scope| scope.finalizations.iter().any(|e| e.symbol == symbol));
        let Some(scope) = self.defer_scopes.last_mut() else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "fin local registration requires an active lexical scope",
            ));
        };
        scope.finalizations.push(entry);
        if !already_in_scope {
            if !self.fin_drop_flags.contains_key(&symbol) {
                if let Some(bool_type) = type_table.find(&crate::LoweredType::Builtin(
                    crate::LoweredBuiltinType::Bool,
                )) {
                    let flag_local = self.allocate_local(bool_type, None);
                    self.fin_drop_flags.insert(symbol, flag_local);
                }
            }
            self.moved_symbols.remove(&symbol);
            self.early_finalized.remove(&symbol);
            self.maybe_consumed.remove(&symbol);
            self.set_fin_drop_flag(symbol, true)?;
        }
        Ok(())
    }

    pub(crate) fn register_mutex_guard(
        &mut self,
        local: LoweredLocalId,
    ) -> Result<(), LoweringError> {
        if self
            .defer_scopes
            .iter()
            .any(|scope| scope.mutex_guards.contains(&local))
        {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "mutex parameter is already locked",
            ));
        }
        let Some(scope) = self.defer_scopes.last_mut() else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "mutex lock requires an active lexical scope",
            ));
        };
        scope.mutex_guards.push(local);
        Ok(())
    }

    pub(crate) fn release_mutex_guard(&mut self, local: LoweredLocalId) -> bool {
        let Some(scope) = self.defer_scopes.last_mut() else {
            return false;
        };
        let Some(index) = scope.mutex_guards.iter().rposition(|guard| *guard == local) else {
            return false;
        };
        scope.mutex_guards.remove(index);
        true
    }

    pub(crate) fn current_block_terminated(&self) -> Result<bool, LoweringError> {
        self.routine
            .blocks
            .get(self.block_id)
            .map(|block| block.is_terminated())
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "lowered routine '{}' lost block {}",
                        self.routine.name, self.block_id.0
                    ),
                )
            })
    }

    pub(crate) fn terminate_current_block(
        &mut self,
        terminator: crate::LoweredTerminator,
    ) -> Result<(), LoweringError> {
        let Some(block) = self.routine.blocks.get_mut(self.block_id) else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "lowered routine '{}' lost block {}",
                    self.routine.name, self.block_id.0
                ),
            ));
        };
        if block.terminator.is_some() {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "lowered routine '{}' attempted to terminate block {} twice",
                    self.routine.name, self.block_id.0
                ),
            ));
        }
        block.terminator = Some(terminator);
        Ok(())
    }

    pub(crate) fn allocate_local(
        &mut self,
        type_id: LoweredTypeId,
        name: Option<String>,
    ) -> LoweredLocalId {
        let local_id = self.routine.locals.push(LoweredLocal {
            id: LoweredLocalId(self.next_local_index),
            type_id: Some(type_id),
            name,
        });
        self.next_local_index += 1;
        local_id
    }

    pub(crate) fn push_instr(
        &mut self,
        result: Option<LoweredLocalId>,
        kind: LoweredInstrKind,
    ) -> Result<LoweredInstrId, LoweringError> {
        if self.current_block_terminated()? {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "lowered routine '{}' attempted to append instructions after block {} terminated",
                    self.routine.name, self.block_id.0
                ),
            ));
        }
        let instr_id = self.routine.instructions.push(LoweredInstr {
            id: LoweredInstrId(self.next_instr_index),
            result,
            kind,
        });
        self.next_instr_index += 1;
        self.routine.set_place(instr_id, self.place.clone());
        let Some(block) = self.routine.blocks.get_mut(self.block_id) else {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "lowered routine '{}' lost block {}",
                    self.routine.name, self.block_id.0
                ),
            ));
        };
        block.instructions.push(instr_id);
        Ok(instr_id)
    }

    pub(crate) fn lower_literal(
        &mut self,
        literal: &Literal,
        type_id: LoweredTypeId,
    ) -> Result<LoweredValue, LoweringError> {
        let operand = match literal {
            Literal::Integer(value) => LoweredOperand::integer(*value),
            Literal::Float(value) => LoweredOperand::Float(value.to_bits()),
            Literal::String(value) => LoweredOperand::Str(value.clone()),
            Literal::Character(value) => LoweredOperand::Char(*value),
            Literal::Boolean(value) => LoweredOperand::Bool(*value),
            Literal::Nil => {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    "nil lowering is part of the shell-lowering phase, not the core expression phase",
                ));
            }
        };
        self.lower_constant(operand, type_id)
    }

    /// Stores one constant operand into a fresh local of `type_id`.
    pub(crate) fn lower_constant(
        &mut self,
        operand: LoweredOperand,
        type_id: LoweredTypeId,
    ) -> Result<LoweredValue, LoweringError> {
        let local_id = self.allocate_local(type_id, None);
        self.push_instr(Some(local_id), LoweredInstrKind::Const(operand))?;
        Ok(LoweredValue {
            local_id,
            type_id,
            recoverable_error_type: None,
        })
    }

    /// Negates the constant the current block's last instruction stored into
    /// `local_id`. Returns `false`, changing nothing, when that instruction is
    /// not a constant store into `local_id`.
    pub(crate) fn negate_last_constant(&mut self, local_id: LoweredLocalId) -> bool {
        let Some(&instr_id) = self
            .routine
            .blocks
            .get(self.block_id)
            .and_then(|block| block.instructions.last())
        else {
            return false;
        };
        let Some(instr) = self.routine.instructions.get_mut(instr_id) else {
            return false;
        };
        if instr.result != Some(local_id) {
            return false;
        }
        let LoweredInstrKind::Const(operand) = &mut instr.kind else {
            return false;
        };
        *operand = std::mem::replace(operand, LoweredOperand::Nil).negated();
        true
    }

    pub(crate) fn lower_identifier_reference(
        &mut self,
        current_identity: &PackageIdentity,
        decl_index: &WorkspaceDeclIndex,
        type_table: &crate::LoweredTypeTable,
        resolved_symbol: &ResolvedSymbol,
        result_type: LoweredTypeId,
    ) -> Result<LoweredValue, LoweringError> {
        if let Some(local_id) = self.routine.local_symbols.get(&resolved_symbol.id).copied() {
            // A guard binding (`var[mut, bor] guard = ([bor]state).lock()`) shares
            // the mutex local's slot, but reading it whole snapshots the protected
            // value out of the held lock rather than handing over a second handle
            // to the mutex (V3_MEM §8.3). The read is a value, so it neither keeps
            // the binding's borrow type nor forwards the `mux[T]` marking.
            let reads_guard_value = self.routine.mutex_params.contains(&local_id)
                && matches!(
                    type_table.get(result_type),
                    Some(crate::types::LoweredType::Borrowed { .. })
                );
            let result_type = if reads_guard_value {
                let mut peeled = result_type;
                while let Some(crate::types::LoweredType::Borrowed { inner, .. }) =
                    type_table.get(peeled)
                {
                    peeled = *inner;
                }
                peeled
            } else {
                result_type
            };
            let result_local = self.allocate_local(result_type, None);
            if self.routine.mutex_params.contains(&local_id) && !reads_guard_value {
                self.routine.mutex_params.insert(result_local);
                self.register_lexical_drop(result_local)?;
            }
            self.push_instr(
                Some(result_local),
                LoweredInstrKind::LoadLocal { local: local_id },
            )?;
            return Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            });
        }

        let (owning_identity, owning_symbol_id) = canonical_symbol_key(
            current_identity,
            resolved_symbol.mounted_from.as_ref(),
            resolved_symbol.id,
        );
        if let Some(global_id) = decl_index.global_id_for_symbol(&owning_identity, owning_symbol_id)
        {
            let result_local = self.allocate_local(result_type, None);
            self.push_instr(
                Some(result_local),
                LoweredInstrKind::LoadGlobal { global: global_id },
            )?;
            return Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            });
        }

        // Fall back to routine reference — the symbol may be a named routine
        // used as a function value (e.g. passed as an argument)
        if let Some(routine_id) =
            decl_index.routine_id_for_symbol(&owning_identity, owning_symbol_id)
        {
            let result_local = self.allocate_local(result_type, None);
            self.push_instr(
                Some(result_local),
                LoweredInstrKind::RoutineRef {
                    routine: routine_id,
                },
            )?;
            return Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            });
        }

        Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "value symbol '{}' does not map to a lowered local, global, or routine definition",
                resolved_symbol.name
            ),
        ))
    }
}

/// The syntax node of a node or of the first one within it that has one.
fn first_syntax_id(node: &AstNode, nested: usize) -> Option<fol_parser::ast::SyntaxNodeId> {
    let mut found = node.syntax_id();
    if found.is_none() && nested > 0 {
        node.for_each_child(&mut |child| {
            if found.is_none() {
                found = first_syntax_id(child, nested - 1);
            }
        });
    }
    found
}

pub(crate) fn canonical_symbol_key(
    current_identity: &PackageIdentity,
    mounted_from: Option<&MountedSymbolProvenance>,
    symbol_id: SymbolId,
) -> (PackageIdentity, SymbolId) {
    mounted_from
        .map(|provenance| {
            (
                provenance.package_identity.clone(),
                provenance.foreign_symbol,
            )
        })
        .unwrap_or_else(|| (current_identity.clone(), symbol_id))
}
