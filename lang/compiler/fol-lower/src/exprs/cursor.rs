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
    /// The outer bindings that the block took by value, with the local that
    /// holds each one for it.
    pub captured: Vec<(SymbolId, LoweredLocalId)>,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveDeferScope {
    pub kind: DeferScopeKind,
    pub entries: Vec<DeferredBody>,
    pub mutex_guards: Vec<LoweredLocalId>,
    pub lexical_drops: Vec<LoweredLocalId>,
    /// The first local that the running statement of this scope may allocate.
    pub statement_from: usize,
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
    needs_releases: std::cell::OnceCell<bool>,
    finalizer_owners: std::cell::RefCell<BTreeMap<LoweredTypeId, bool>>,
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

    /// Whether releasing a value of `type_id` may run a finalizer.
    pub(crate) fn owns_finalizer(
        &self,
        type_table: &crate::LoweredTypeTable,
        type_id: LoweredTypeId,
    ) -> bool {
        if !*self
            .needs_releases
            .get_or_init(|| crate::finalize::needs_releases(type_table))
        {
            return false;
        }
        if let Some(known) = self.finalizer_owners.borrow().get(&type_id) {
            return *known;
        }
        let owns = crate::finalize::owns_finalizer(
            type_table,
            &|id| self.resolve_named(type_table, id),
            type_id,
        );
        self.finalizer_owners.borrow_mut().insert(type_id, owns);
        owns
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
    pub(crate) defer_scopes: Vec<ActiveDeferScope>,
    pub(crate) anonymous_routines: Vec<LoweredRoutine>,
    pub(crate) next_routine_index: usize,
    /// Locals whose cleanup belongs to the next scope that opens.
    next_scope_drops: Vec<LoweredLocalId>,
    /// The error type of each local that holds a still-wrapped result.
    carriers: BTreeMap<LoweredLocalId, LoweredTypeId>,
    /// Set for a block or statement whose value is taken, with the type that
    /// the value has to have where one is known.
    pub(crate) taken_value: Option<Option<LoweredTypeId>>,
    /// Where the code that is being lowered stands in the source.
    pub(crate) place: Option<SourcePlace>,
    /// The indexes of the compound assignment that is being lowered.
    pub(crate) shared_indexes: Vec<super::compound::SharedIndex>,
    /// The locals of `when` arms that look at a payload.
    pub(crate) payload_views: BTreeMap<LoweredLocalId, super::payloads::PayloadView>,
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
            defer_scopes: Vec::new(),
            taken_value: None,
            anonymous_routines: Vec::new(),
            next_routine_index: 0,
            next_scope_drops: Vec::new(),
            carriers: BTreeMap::new(),
            place: None,
            shared_indexes: Vec::new(),
            payload_views: BTreeMap::new(),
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
    }

    pub(crate) fn pop_loop_exit(&mut self) {
        self.loop_exit_blocks.pop();
    }

    pub(crate) fn current_loop_exit(&self) -> Option<LoweredBlockId> {
        self.loop_exit_blocks.last().copied()
    }

    pub(crate) fn push_defer_scope(&mut self, kind: DeferScopeKind) {
        self.defer_scopes.push(ActiveDeferScope {
            kind,
            entries: Vec::new(),
            mutex_guards: Vec::new(),
            lexical_drops: std::mem::take(&mut self.next_scope_drops),
            statement_from: self.next_local_index,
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
        captured: Vec<(SymbolId, LoweredLocalId)>,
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
            captured,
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

    /// Releases `local` at the exit of the current scope, when its type needs it.
    pub(crate) fn register_cleanup(
        &mut self,
        type_table: &crate::LoweredTypeTable,
        decl_index: &WorkspaceDeclIndex,
        local: LoweredLocalId,
        type_id: LoweredTypeId,
    ) -> Result<(), LoweringError> {
        if type_table.moves_on_transfer(type_id) || decl_index.owns_finalizer(type_table, type_id) {
            self.register_lexical_drop(local)?;
        }
        Ok(())
    }

    /// Releases `local` at the exit of the next scope that opens, when its type
    /// has a finalizer.
    pub(crate) fn register_next_scope_cleanup(
        &mut self,
        type_table: &crate::LoweredTypeTable,
        decl_index: &WorkspaceDeclIndex,
        local: LoweredLocalId,
        type_id: LoweredTypeId,
    ) {
        if decl_index.owns_finalizer(type_table, type_id) {
            self.next_scope_drops.push(local);
        }
    }

    /// The number of locals so far, which is where the next one goes.
    pub(crate) fn local_mark(&self) -> usize {
        self.next_local_index
    }

    pub(crate) fn begin_statement(&mut self) {
        let from = self.next_local_index;
        if let Some(scope) = self.defer_scopes.last_mut() {
            scope.statement_from = from;
        }
    }

    /// The unnamed locals from `from` on whose release may run a finalizer,
    /// newest first.
    pub(crate) fn temporaries(
        &self,
        type_table: &crate::LoweredTypeTable,
        decl_index: &WorkspaceDeclIndex,
        from: usize,
    ) -> Vec<LoweredLocalId> {
        (from..self.next_local_index)
            .rev()
            .filter_map(|index| self.routine.locals.get(LoweredLocalId(index)))
            .filter(|local| {
                local.name.is_none()
                    && !self.routine.mutex_params.contains(&local.id)
                    && local
                        .type_id
                        .into_iter()
                        .chain(self.carriers.get(&local.id).copied())
                        .any(|type_id| decl_index.owns_finalizer(type_table, type_id))
            })
            .map(|local| local.id)
            .collect()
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
        let carried = match &kind {
            LoweredInstrKind::Call { error_type, .. }
            | LoweredInstrKind::CallIndirect { error_type, .. }
            | LoweredInstrKind::ConstraintCall { error_type, .. }
            | LoweredInstrKind::AwaitEventual { error_type, .. } => result.zip(*error_type),
            LoweredInstrKind::StoreLocal { local, value } => self
                .carriers
                .get(value)
                .map(|error_type| (*local, *error_type)),
            _ => None,
        };
        self.carriers.extend(carried);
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
