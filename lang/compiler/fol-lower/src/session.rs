use crate::{
    decls, exprs,
    ids::{LoweredPackageId, LoweredTypeId},
    types::{LoweredBuiltinType, LoweredRoutineType, LoweredType, LoweredTypeTable},
    verify, LoweredEntryCandidate, LoweredExportMount, LoweredPackage, LoweredRecoverableAbi,
    LoweredSourceMap, LoweredSourceMapEntry, LoweredSourceSymbol, LoweredSourceUnit,
    LoweredSymbolOwnership, LoweredWorkspace, LoweringError, LoweringErrorKind, LoweringResult,
};
use fol_resolver::PackageIdentity;
use fol_typecheck::{BuiltinType, CheckedType, CheckedTypeId, DeclaredTypeKind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct LoweringSession {
    typed: fol_typecheck::TypedWorkspace,
}

impl LoweringSession {
    pub fn new(typed: fol_typecheck::TypedWorkspace) -> Self {
        Self { typed }
    }

    pub fn typed_workspace(&self) -> &fol_typecheck::TypedWorkspace {
        &self.typed
    }

    pub fn lower_workspace(self) -> LoweringResult<LoweredWorkspace> {
        let entry_identity = self.typed.entry_identity().clone();
        let mut packages = BTreeMap::new();
        let mut type_table = LoweredTypeTable::new();
        let mut lowered_type_cache = TranslatedTypes::default();
        let mut next_global_index = 0;
        let mut next_routine_index = 0;

        for (index, package) in self.typed.packages().enumerate() {
            let mut lowered =
                LoweredPackage::new(LoweredPackageId(index), package.identity.clone());
            lowered.exports = package
                .export_mounts
                .iter()
                .map(|mount| LoweredExportMount {
                    source_namespace: mount.source_namespace.clone(),
                    mounted_namespace_suffix: mount.mounted_namespace_suffix.clone(),
                })
                .collect();
            lowered.source_units = package
                .program
                .ordinary_source_units()
                .map(|unit| LoweredSourceUnit {
                    source_unit_id: unit.source_unit_id,
                    path: unit.path.clone(),
                    package: unit.package.clone(),
                    namespace: unit.namespace.clone(),
                })
                .collect();
            lowered.symbol_ownership = package
                .program
                .resolved()
                .symbols
                .iter_with_ids()
                .map(|(symbol_id, symbol)| {
                    let mounted_from = symbol.mounted_from.clone();
                    (
                        symbol_id,
                        LoweredSymbolOwnership {
                            symbol_id,
                            source_unit_id: symbol.source_unit,
                            owning_package: mounted_from
                                .as_ref()
                                .map(|provenance| provenance.package_identity.clone())
                                .unwrap_or_else(|| package.identity.clone()),
                            mounted_from,
                        },
                    )
                })
                .collect();
            let first_type = type_table.len();
            lowered.checked_type_map = (0..package.program.type_table().len())
                .map(|raw_type_id| {
                    let checked_type_id = CheckedTypeId(raw_type_id);
                    translate_checked_type(
                        &mut type_table,
                        &mut lowered_type_cache,
                        &package.identity,
                        &package.program,
                        checked_type_id,
                    )
                    .map(|lowered_type_id| (checked_type_id, lowered_type_id))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            intern_views(&mut type_table, first_type);
            exprs::pre_intern_anonymous_capture_signatures(
                package,
                &mut type_table,
                &lowered.checked_type_map,
            );
            decls::lower_routine_signatures(package, &mut lowered)?;
            decls::lower_alias_declarations(package, &mut lowered)?;
            decls::lower_record_declarations(package, &mut lowered)?;
            decls::lower_entry_declarations(package, &mut lowered)?;
            decls::lower_standard_declarations(package, &mut lowered)?;
            decls::synthesize_structural_runtime_type_declarations(package, &mut lowered)?;
            decls::lower_global_declarations(package, &mut lowered, &mut next_global_index)?;
            decls::lower_routine_declarations(package, &mut lowered, &mut next_routine_index)?;
            packages.insert(package.identity.clone(), lowered);
        }

        let decl_index = exprs::WorkspaceDeclIndex::from_workspace(&self.typed, &packages);

        for package in self.typed.packages() {
            let Some(logic) = package.program.logic() else {
                continue;
            };
            let lowered_logic = lower_logic(package, logic, &decl_index)?;
            if let Some(lowered) = packages.get_mut(&package.identity) {
                lowered.logic = Some(lowered_logic);
            }
        }

        for package in self.typed.packages() {
            let Some(lowered) = packages.get_mut(&package.identity) else {
                continue;
            };
            exprs::lower_routine_bodies(
                package,
                &type_table,
                &decl_index,
                lowered,
                &mut next_routine_index,
            )?;
        }

        for package in self.typed.packages() {
            if let Some(lowered) = packages.get_mut(&package.identity) {
                note_origins(package, &type_table, lowered);
            }
        }

        crate::mono::monomorphize_generic_receiver_routines(
            &mut packages,
            &mut type_table,
            &mut next_routine_index,
            &|identity, symbol| {
                let package = self
                    .typed
                    .packages()
                    .find(|typed| typed.identity == *identity)?;
                package.program.resolved().symbol(symbol)?.origin.clone()
            },
        )?;
        crate::mono::refuse_losing_routines(
            &packages,
            &type_table,
            &std::collections::BTreeSet::new(),
        )?;
        crate::finalize::insert_finalizers(
            &mut packages,
            &mut type_table,
            &mut next_routine_index,
            &std::collections::BTreeSet::new(),
            &|nominal| {
                let (root, symbol) = nominal_declaration(nominal)?;
                let package = self
                    .typed
                    .packages()
                    .find(|typed| typed.identity.canonical_root == root)?;
                package.program.resolved().symbol(symbol)?.origin.clone()
            },
        )?;
        prune_unused_synthetic_type_decls(&mut packages, &type_table);

        let source_map = build_workspace_source_map(&self.typed, &packages);

        let entry_candidates = packages
            .get(&entry_identity)
            .into_iter()
            .flat_map(|package| {
                package
                    .routine_decls
                    .iter()
                    .filter(|(_, routine)| routine.name == "main")
                    .map(|(routine_id, routine)| LoweredEntryCandidate {
                        package_identity: entry_identity.clone(),
                        routine_id: *routine_id,
                        name: routine.name.clone(),
                    })
            })
            .collect::<Vec<_>>();

        let recoverable_abi =
            LoweredRecoverableAbi::v1(type_table.intern_builtin(LoweredBuiltinType::Bool));
        let workspace = LoweredWorkspace::new(
            entry_identity,
            packages,
            entry_candidates,
            type_table,
            source_map,
            recoverable_abi,
        )
        .with_pointer_width(self.typed.pointer_width());
        verify::verify_workspace(&workspace)?;
        Ok(workspace)
    }
}

pub(crate) fn prune_unused_synthetic_type_decls(
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    type_table: &LoweredTypeTable,
) {
    let mut reachable = std::collections::BTreeSet::new();
    let mut worklist = Vec::new();
    let mut enqueue = |type_id: LoweredTypeId| {
        if reachable.insert(type_id) {
            worklist.push(type_id);
        }
    };

    for package in packages.values() {
        for (symbol_id, decl) in &package.type_decls {
            if *symbol_id == fol_resolver::SymbolId(usize::MAX - decl.runtime_type.0) {
                continue;
            }
            enqueue(decl.runtime_type);
            match &decl.kind {
                crate::LoweredTypeDeclKind::Record { fields } => {
                    for field in fields {
                        enqueue(field.type_id);
                    }
                }
                crate::LoweredTypeDeclKind::Entry { variants } => {
                    for variant in variants {
                        if let Some(payload) = variant.payload_type {
                            enqueue(payload);
                        }
                    }
                }
                crate::LoweredTypeDeclKind::Alias { target_type } => enqueue(*target_type),
            }
        }
        for generic in package.generic_types.values() {
            enqueue(generic.decl.runtime_type);
        }
        for global in package.global_decls.values() {
            enqueue(global.type_id);
        }
        for routine in package.routine_decls.values() {
            if let Some(sig) = routine.signature {
                enqueue(sig);
            }
            if let Some(recv) = routine.receiver_type {
                enqueue(recv);
            }
            for local in routine.locals.iter() {
                if let Some(type_id) = local.type_id {
                    enqueue(type_id);
                }
            }
            for instr in routine.instructions.iter() {
                use crate::LoweredInstrKind as K;
                match &instr.kind {
                    K::Call { error_type, .. }
                    | K::AsyncCall { error_type, .. }
                    | K::AwaitEventual { error_type, .. }
                    | K::RuntimeHook { error_type, .. }
                    | K::CallIndirect { error_type, .. }
                    | K::ConstraintCall { error_type, .. } => {
                        if let Some(error_type) = *error_type {
                            enqueue(error_type);
                        }
                    }
                    K::ForeignCall(fc) => {
                        if let Some(error_type) = fc.error_type {
                            enqueue(error_type);
                        }
                    }
                    K::ConstructRecord { type_id, .. }
                    | K::ConstructEntry { type_id, .. }
                    | K::ConstructLinear { type_id, .. }
                    | K::ConstructSet { type_id, .. }
                    | K::ConstructMap { type_id, .. }
                    | K::ConstructRelation { type_id, .. }
                    | K::ConstructOptional { type_id, .. }
                    | K::ConstructOwned { type_id, .. }
                    | K::ConstructBorrow { type_id, .. }
                    | K::ConstructPointer { type_id, .. }
                    | K::WeakDowngrade { type_id, .. }
                    | K::WeakUpgrade { type_id, .. }
                    | K::ConstructError { type_id, .. } => enqueue(*type_id),
                    K::Cast { target_type, .. } => enqueue(*target_type),
                    _ => {}
                }
            }
        }
    }

    while let Some(type_id) = worklist.pop() {
        let Some(ty) = type_table.get(type_id) else {
            continue;
        };
        let mut push_child = |child: LoweredTypeId| {
            if reachable.insert(child) {
                worklist.push(child);
            }
        };
        match ty {
            LoweredType::Builtin(_)
            | LoweredType::GenericParameter { .. }
            | LoweredType::ForeignHandle { .. } => {}
            LoweredType::Named {
                package, symbol, ..
            } => {
                if let Some(decl) = packages
                    .get(package)
                    .and_then(|pkg| pkg.type_decls.get(symbol))
                {
                    push_child(decl.runtime_type);
                    match &decl.kind {
                        crate::LoweredTypeDeclKind::Record { fields } => {
                            for field in fields {
                                push_child(field.type_id);
                            }
                        }
                        crate::LoweredTypeDeclKind::Entry { variants } => {
                            for variant in variants {
                                if let Some(payload) = variant.payload_type {
                                    push_child(payload);
                                }
                            }
                        }
                        crate::LoweredTypeDeclKind::Alias { target_type } => {
                            push_child(*target_type);
                        }
                    }
                }
            }
            LoweredType::Owned { inner }
            | LoweredType::Borrowed { inner, .. }
            | LoweredType::Optional { inner } => push_child(*inner),
            LoweredType::Pointer { target, .. } => push_child(*target),
            LoweredType::ForeignRecord { fields, .. } => {
                for (_, field_ty) in fields {
                    push_child(*field_ty);
                }
            }
            LoweredType::Array { element_type, .. }
            | LoweredType::Vector { element_type }
            | LoweredType::Sequence { element_type }
            | LoweredType::Channel { element_type }
            | LoweredType::ChannelSender { element_type }
            | LoweredType::ChannelReceiver { element_type } => push_child(*element_type),
            LoweredType::Eventual {
                value_type,
                error_type,
            } => {
                push_child(*value_type);
                if let Some(error_type) = *error_type {
                    push_child(error_type);
                }
            }
            LoweredType::Set { member_types } => {
                for member in member_types {
                    push_child(*member);
                }
            }
            LoweredType::Map {
                key_type,
                value_type,
            } => {
                push_child(*key_type);
                push_child(*value_type);
            }
            LoweredType::Relation { columns } => {
                for column in columns {
                    push_child(*column);
                }
            }
            LoweredType::Error { inner } => {
                if let Some(inner) = *inner {
                    push_child(inner);
                }
            }
            LoweredType::Record { fields, .. } => {
                for field_ty in fields.values() {
                    push_child(*field_ty);
                }
            }
            LoweredType::Entry { variants, .. } => {
                for payload in variants.values().flatten() {
                    push_child(*payload);
                }
            }
            LoweredType::Routine(sig) => {
                for param in &sig.params {
                    push_child(*param);
                }
                if let Some(ret) = sig.return_type {
                    push_child(ret);
                }
                if let Some(err) = sig.error_type {
                    push_child(err);
                }
            }
        }
    }

    for package in packages.values_mut() {
        package.type_decls.retain(|symbol_id, decl| {
            *symbol_id != fol_resolver::SymbolId(usize::MAX - decl.runtime_type.0)
                || reachable.contains(&decl.runtime_type)
        });
    }
}

/// The relation table of one package: its checked rule IR, one stratum per
/// component with the clause plans to emit, and the routine behind each
/// clause-callable `fun`.
fn lower_logic(
    package: &fol_typecheck::TypedPackage,
    logic: &fol_typecheck::TypedLogic,
    decl_index: &exprs::WorkspaceDeclIndex,
) -> LoweringResult<crate::LoweredLogic> {
    let checked = logic.checked().clone();
    let strata = (0..checked.components().len())
        .map(|component| crate::LoweredLogicStratum::new(&checked, component))
        .collect();
    let mut functions = Vec::new();
    for symbol in logic.function_symbols() {
        let resolved = package.program.resolved().symbol(*symbol);
        let (identity, owning) = exprs::canonical_symbol_key(
            &package.identity,
            resolved.and_then(|symbol| symbol.mounted_from.as_ref()),
            *symbol,
        );
        let routine = decl_index
            .routine_id_for_symbol(&identity, owning)
            .ok_or_else(|| {
                vec![LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "clause function '{}' has no lowered routine",
                        resolved.map(|symbol| symbol.name.as_str()).unwrap_or("?")
                    ),
                )]
            })?;
        functions.push(routine);
    }
    let resolved = package.program.resolved();
    let namespaces = (0..checked.program().relations.len())
        .map(|index| {
            logic
                .symbol_of(fol_logic::RelId(index as u32))
                .and_then(|symbol| resolved.symbol(symbol))
                .and_then(|symbol| resolved.source_unit(symbol.source_unit))
                .map(|unit| unit.namespace.clone())
                .unwrap_or_default()
        })
        .collect();
    let imports = logic
        .imports()
        .iter()
        .map(|(relation, imported)| {
            (
                *relation,
                crate::LoweredLogicImport {
                    package: imported.package.clone(),
                    relation: imported.relation,
                    rules: imported.rules,
                },
            )
        })
        .collect();
    Ok(crate::LoweredLogic {
        program: checked,
        strata,
        functions,
        namespaces,
        imports,
    })
}

fn build_workspace_source_map(
    typed: &fol_typecheck::TypedWorkspace,
    packages: &BTreeMap<PackageIdentity, LoweredPackage>,
) -> LoweredSourceMap {
    let mut source_map = LoweredSourceMap::new();

    for typed_package in typed.packages() {
        let Some(lowered_package) = packages.get(&typed_package.identity) else {
            continue;
        };

        for source_unit in typed_package.program.source_units() {
            if source_unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build {
                continue;
            }
            for syntax_id in &source_unit.top_level_nodes {
                if let Some(origin) = typed_package
                    .program
                    .resolved()
                    .syntax_index()
                    .origin(*syntax_id)
                {
                    source_map.push(LoweredSourceMapEntry {
                        symbol: LoweredSourceSymbol::Package(lowered_package.id),
                        origin: origin.clone(),
                    });
                }
            }
        }
        let routines = lowered_package
            .routine_decls
            .values()
            .map(|routine| (LoweredSourceSymbol::Routine(routine.id), routine.symbol_id));
        let globals = lowered_package.global_decls.values().map(|global| {
            (
                LoweredSourceSymbol::Global(global.id),
                Some(global.symbol_id),
            )
        });
        for (symbol, declared) in routines.chain(globals) {
            let origin = declared
                .and_then(|declared| typed_package.program.resolved().symbol(declared))
                .and_then(|declared| declared.origin.clone());
            if let Some(origin) = origin {
                source_map.push(LoweredSourceMapEntry { symbol, origin });
            }
        }
    }

    source_map
}

/// The key of a declared type: the package that declares it, the declaration
/// in that package, and its name. Every package that sees the type gets the
/// same key.
fn nominal_name(
    program: &fol_typecheck::TypedProgram,
    package: &PackageIdentity,
    symbol: fol_resolver::SymbolId,
    name: &str,
) -> String {
    let (root, declaration) = program
        .declaration_origin(symbol)
        .map(|origin| {
            (
                origin.package_identity.canonical_root.as_str(),
                origin.foreign_symbol,
            )
        })
        .unwrap_or((package.canonical_root.as_str(), symbol));
    format!("{root}#{}::{name}", declaration.0)
}

/// The root of the declaring package and the declaration in a `nominal_name`.
fn nominal_declaration(nominal: &str) -> Option<(&str, fol_resolver::SymbolId)> {
    let (declaration, _) = nominal.rsplit_once("::")?;
    let (root, symbol) = declaration.rsplit_once('#')?;
    Some((root, fol_resolver::SymbolId(symbol.parse().ok()?)))
}

/// Notes where the generic routines of `package` and their bindings are declared.
fn note_origins(
    package: &fol_typecheck::TypedPackage,
    lowered_types: &LoweredTypeTable,
    lowered: &mut LoweredPackage,
) {
    let resolved = package.program.resolved();
    let origin_of = |symbol| resolved.symbol(symbol)?.origin.clone();
    let linear = lowered_types.has_linear();
    for routine in lowered.routine_decls.values_mut() {
        if !linear && !crate::mono::routine_is_generic(lowered_types, routine) {
            continue;
        }
        let bindings = routine.local_symbols.iter();
        routine.origins = crate::control::RoutineOrigins {
            routine: routine.symbol_id.and_then(origin_of),
            locals: bindings
                .filter_map(|(symbol, local)| Some((*local, origin_of(*symbol)?)))
                .collect(),
        };
    }
}

/// Interns the borrows through which a `when` or a comparison reads the
/// move-only entries, options, errors and pointers from `first` on.
fn intern_views(lowered_types: &mut LoweredTypeTable, first: usize) {
    let moves = lowered_types.moving_types();
    for id in (first..moves.len()).map(LoweredTypeId) {
        let viewed = match lowered_types.get(id) {
            Some(LoweredType::Entry {
                nominal: Some(_), ..
            }) => vec![id],
            Some(LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) }) => {
                vec![id, *inner]
            }
            Some(LoweredType::Pointer { shared: false, .. }) => vec![id],
            _ => continue,
        };
        if moves[id.0] {
            for inner in viewed {
                lowered_types.intern(LoweredType::Borrowed {
                    inner,
                    mutable: false,
                });
            }
        }
    }
}

/// The lowered types of the checked types so far.
#[derive(Default)]
struct TranslatedTypes {
    known: BTreeMap<(PackageIdentity, CheckedTypeId), LoweredTypeId>,
    /// The types being translated since the last record or entry began.
    open: BTreeSet<CheckedTypeId>,
}

/// Translates a declared type whose definition is `body`. The type is known
/// before its members are, so they can hold it.
fn translate_declared(
    lowered_types: &mut LoweredTypeTable,
    cache: &mut TranslatedTypes,
    package_identity: &PackageIdentity,
    program: &fol_typecheck::TypedProgram,
    checked_type_id: CheckedTypeId,
    body: CheckedTypeId,
) -> Result<LoweredTypeId, Vec<LoweringError>> {
    let translate = |lowered_types: &mut LoweredTypeTable, cache: &mut _, type_id| {
        translate_checked_type(lowered_types, cache, package_identity, program, type_id)
    };
    let (
        Some(CheckedType::Declared {
            symbol, name, args, ..
        }),
        Some(members),
    ) = (
        program.type_table().get(checked_type_id),
        program
            .type_table()
            .get(body)
            .filter(|body| matches!(body, CheckedType::Record { .. } | CheckedType::Entry { .. })),
    )
    else {
        return translate(lowered_types, cache, body);
    };

    // The declaration itself has its own parameters for arguments.
    let mut lowered_args = Vec::new();
    for arg in args {
        lowered_args.push(translate(lowered_types, cache, *arg)?);
    }
    if let (true, Some(declaration)) = (args.is_empty(), program.typed_symbol(*symbol)) {
        for param in &declaration.generic_params {
            if let Some(param) = program.resolved().symbol(*param) {
                let name = param.name.clone();
                lowered_args.push(lowered_types.intern(LoweredType::GenericParameter { name }));
            }
        }
    }

    let nominal = nominal_name(program, package_identity, *symbol, name);
    note_declared_members(lowered_types, program, checked_type_id, &nominal);
    let (declared, is_new) = lowered_types.declare(&nominal, &lowered_args);
    cache
        .known
        .insert((package_identity.clone(), checked_type_id), declared);
    if !is_new {
        return Ok(declared);
    }
    let outer = std::mem::take(&mut cache.open);

    let finalized = program.type_resolves_to_fin(checked_type_id);
    if program.type_resolves_to_lin(checked_type_id) {
        lowered_types.note_linear(&nominal);
    }
    let nominal = Some(nominal);
    let definition = match members {
        CheckedType::Entry { variants } => LoweredType::Entry {
            variants: variants
                .iter()
                .map(|(name, payload)| {
                    let payload = payload
                        .map(|payload| translate(lowered_types, cache, payload))
                        .transpose()?;
                    Ok((name.clone(), payload))
                })
                .collect::<Result<_, Vec<LoweringError>>>()?,
            finalized,
            nominal,
        },
        CheckedType::Record { fields } => LoweredType::Record {
            fields: fields
                .iter()
                .map(|(name, field)| Ok((name.clone(), translate(lowered_types, cache, *field)?)))
                .collect::<Result<_, Vec<LoweringError>>>()?,
            finalized,
            nominal,
        },
        _ => unreachable!("only records and entries have members"),
    };
    lowered_types.define(declared, definition);
    cache.open = outer;
    Ok(declared)
}

/// Notes the declaration order and tags of the record or entry `type_id`.
fn note_declared_members(
    lowered_types: &mut LoweredTypeTable,
    program: &fol_typecheck::TypedProgram,
    type_id: fol_typecheck::CheckedTypeId,
    nominal: &str,
) {
    let fields = program.record_layout(type_id).map(|fields| {
        fields
            .into_iter()
            .map(|field| (field.name, 0, false))
            .collect::<Vec<_>>()
    });
    let members = fields.or_else(|| {
        let variants = program.entry_layout(type_id)?;
        Some(
            variants
                .into_iter()
                .map(|variant| (variant.name, variant.discriminant, variant.explicit))
                .collect(),
        )
    });
    let Some(members) = members else {
        return;
    };
    let members = members
        .into_iter()
        .map(
            |(name, discriminant, explicit)| crate::types::DeclaredMember {
                name,
                discriminant,
                explicit,
            },
        )
        .collect();
    lowered_types.note_declared_members(nominal, members);
}

fn translate_checked_type(
    lowered_types: &mut LoweredTypeTable,
    cache: &mut TranslatedTypes,
    package_identity: &PackageIdentity,
    program: &fol_typecheck::TypedProgram,
    checked_type_id: CheckedTypeId,
) -> Result<LoweredTypeId, Vec<LoweringError>> {
    let cache_key = (package_identity.clone(), checked_type_id);
    if let Some(existing) = cache.known.get(&cache_key) {
        return Ok(*existing);
    }
    // The type expands to itself without a record or an entry in between.
    if !cache.open.insert(checked_type_id) {
        let name = match program.type_table().get(checked_type_id) {
            Some(CheckedType::Declared { name, .. }) => format!("'{name}'"),
            _ => format!("checked type {}", checked_type_id.0),
        };
        return Err(vec![LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "type {name} is defined in terms of itself; a type name cannot expand to itself, directly or through a cycle"
            ),
        )]);
    }
    let lowered = translate_type_shape(
        lowered_types,
        cache,
        package_identity,
        program,
        checked_type_id,
    );
    cache.open.remove(&checked_type_id);
    let lowered = lowered?;
    cache.known.insert(cache_key, lowered);
    Ok(lowered)
}

/// Translates a type that `translate_checked_type` does not know yet.
fn translate_type_shape(
    lowered_types: &mut LoweredTypeTable,
    cache: &mut TranslatedTypes,
    package_identity: &PackageIdentity,
    program: &fol_typecheck::TypedProgram,
    checked_type_id: CheckedTypeId,
) -> Result<LoweredTypeId, Vec<LoweringError>> {
    let checked_type = program
        .type_table()
        .get(checked_type_id)
        .cloned()
        .ok_or_else(|| {
            vec![LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("typed program lost checked type {}", checked_type_id.0),
            )]
        })?;

    Ok(match checked_type {
        CheckedType::Builtin(builtin) => lowered_types.intern_builtin(lower_builtin(builtin)),
        CheckedType::ForeignHandle {
            alias,
            domain,
            released,
            ..
        } => {
            if released {
                lowered_types.note_linear_handle(&alias, &domain);
            }
            lowered_types.intern(LoweredType::ForeignHandle { alias, domain })
        }
        CheckedType::Declared {
            symbol,
            name,
            kind,
            args,
        } => {
            // A mounted C record: FOL emits its own struct for it, and the
            // provider's own struct is built inside the adapter. The distinct
            // lowered type is what lets the call boundary tell the two apart.
            if let Some(binding) = program.resolved().foreign_record(symbol) {
                let alias = binding.alias.clone();
                let record_name = binding.name.clone();
                let align = binding.align;
                let field_order = binding.field_order.clone();
                let mut fields = Vec::new();
                if let Some(CheckedType::Record { fields: declared }) = program
                    .typed_symbol(symbol)
                    .and_then(|typed_symbol| typed_symbol.declared_type)
                    .and_then(|id| program.type_table().get(id))
                    .cloned()
                {
                    let mut declared: Vec<_> = declared.into_iter().collect();
                    declared.sort_by_key(|(name, _)| {
                        field_order
                            .iter()
                            .position(|ordered| ordered == name)
                            .unwrap_or(usize::MAX)
                    });
                    for (field_name, field_type) in declared {
                        let lowered = translate_checked_type(
                            lowered_types,
                            cache,
                            package_identity,
                            program,
                            field_type,
                        )?;
                        fields.push((field_name, lowered));
                    }
                }
                return Ok(lowered_types.intern(LoweredType::ForeignRecord {
                    alias,
                    name: record_name,
                    fields,
                    align,
                }));
            }
            if kind == DeclaredTypeKind::GenericParameter {
                return Ok(lowered_types.intern(LoweredType::GenericParameter { name }));
            }
            // Apparent overrides carry the layout of generic instances and hidden imports.
            if let Some(apparent) = program.apparent_type_override(checked_type_id) {
                return if kind == DeclaredTypeKind::Type
                    && (!args.is_empty() || program.external_declaration(symbol).is_some())
                {
                    translate_declared(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        checked_type_id,
                        apparent,
                    )
                } else {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        apparent,
                    )
                };
            }
            let typed_symbol = program.typed_symbol(symbol);
            let runtime_type = typed_symbol
                .and_then(|typed_symbol| typed_symbol.declared_type)
                .ok_or_else(|| {
                    let detail = program
                        .resolved()
                        .symbol(symbol)
                        .map(|resolved_symbol| {
                            format!(
                                "{} '{}' in scope {}",
                                match resolved_symbol.kind {
                                    fol_resolver::SymbolKind::Type => "type",
                                    fol_resolver::SymbolKind::Alias => "alias",
                                    fol_resolver::SymbolKind::Routine => "routine",
                                    fol_resolver::SymbolKind::ValueBinding => "value",
                                    fol_resolver::SymbolKind::LabelBinding => "label",
                                    fol_resolver::SymbolKind::DestructureBinding => "destructure",
                                    fol_resolver::SymbolKind::Definition => "definition",
                                    fol_resolver::SymbolKind::Segment => "segment",
                                    fol_resolver::SymbolKind::ImportAlias => "import-alias",
                                    fol_resolver::SymbolKind::Parameter => "parameter",
                                    fol_resolver::SymbolKind::GenericParameter => "generic",
                                    fol_resolver::SymbolKind::Standard => "standard",
                                    fol_resolver::SymbolKind::Capture => "capture",
                                    fol_resolver::SymbolKind::LoopBinder => "loop-binder",
                                    fol_resolver::SymbolKind::RollingBinder => "rolling-binder",
                                    fol_resolver::SymbolKind::Theorem => "theorem",
                                    fol_resolver::SymbolKind::ClauseLabel => "clause-label",
                                },
                                resolved_symbol.name,
                                resolved_symbol.scope.0
                            )
                        })
                        .unwrap_or_else(|| format!("symbol {}", symbol.0));
                    vec![LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "typed declared {detail} does not retain a lowered runtime shape yet"
                        ),
                    )]
                })?;
            translate_declared(
                lowered_types,
                cache,
                package_identity,
                program,
                checked_type_id,
                runtime_type,
            )?
        }
        CheckedType::Array { element_type, size } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::Array { element_type, size })
        }
        CheckedType::Vector { element_type } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::Vector { element_type })
        }
        CheckedType::Sequence { element_type } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::Sequence { element_type })
        }
        CheckedType::Channel { element_type } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::Channel { element_type })
        }
        CheckedType::ChannelSender { element_type } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::ChannelSender { element_type })
        }
        CheckedType::ChannelReceiver { element_type } => {
            let element_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                element_type,
            )?;
            lowered_types.intern(LoweredType::ChannelReceiver { element_type })
        }
        CheckedType::Eventual {
            value_type,
            error_type,
        } => {
            let value_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                value_type,
            )?;
            let error_type = error_type
                .map(|error_type| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        error_type,
                    )
                })
                .transpose()?;
            lowered_types.intern(LoweredType::Eventual {
                value_type,
                error_type,
            })
        }
        CheckedType::Owned { inner } => {
            let inner = match program.type_table().get(inner).cloned() {
                Some(CheckedType::Declared {
                    symbol,
                    name,
                    kind,
                    args,
                }) if kind != DeclaredTypeKind::GenericParameter && args.is_empty() => {
                    lowered_types.intern(declared_reference(
                        package_identity,
                        program,
                        symbol,
                        name,
                    ))
                }
                _ => {
                    translate_checked_type(lowered_types, cache, package_identity, program, inner)?
                }
            };
            lowered_types.intern(LoweredType::Owned { inner })
        }
        CheckedType::Borrowed { inner, mutable, .. } => {
            let inner =
                translate_checked_type(lowered_types, cache, package_identity, program, inner)?;
            lowered_types.intern(LoweredType::Borrowed { inner, mutable })
        }
        CheckedType::Pointer {
            target,
            shared,
            weak,
            sync,
            raw,
            mutable,
        } => {
            // A pointer to a declared type is a nominal reference, which is what
            // lets a record point at itself. A generic parameter is not a
            // declaration: naming it would hide it from monomorphization and
            // leave `T` for the backend to find no declaration behind.
            let target = match program.type_table().get(target).cloned() {
                Some(CheckedType::Declared {
                    symbol,
                    name,
                    kind,
                    args,
                }) if kind != DeclaredTypeKind::GenericParameter && args.is_empty() => {
                    lowered_types.intern(declared_reference(
                        package_identity,
                        program,
                        symbol,
                        name,
                    ))
                }
                _ => {
                    translate_checked_type(lowered_types, cache, package_identity, program, target)?
                }
            };
            // Raw-ness and mutability cross with the type. Defaulting them
            // here would erase an ABI fact the checked type had recorded.
            lowered_types.intern(LoweredType::Pointer {
                target,
                shared,
                weak,
                sync,
                raw,
                mutable,
            })
        }
        CheckedType::Set { member_types } => {
            let member_types = member_types
                .into_iter()
                .map(|member_type| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        member_type,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            lowered_types.intern(LoweredType::Set { member_types })
        }
        CheckedType::Relation { columns } => {
            let columns = columns
                .into_iter()
                .map(|column| {
                    translate_checked_type(lowered_types, cache, package_identity, program, column)
                })
                .collect::<Result<Vec<_>, _>>()?;
            lowered_types.intern(LoweredType::Relation { columns })
        }
        CheckedType::Map {
            key_type,
            value_type,
        } => {
            let key_type =
                translate_checked_type(lowered_types, cache, package_identity, program, key_type)?;
            let value_type = translate_checked_type(
                lowered_types,
                cache,
                package_identity,
                program,
                value_type,
            )?;
            lowered_types.intern(LoweredType::Map {
                key_type,
                value_type,
            })
        }
        CheckedType::Optional { inner } => {
            let inner =
                translate_checked_type(lowered_types, cache, package_identity, program, inner)?;
            lowered_types.intern(LoweredType::Optional { inner })
        }
        CheckedType::Error { inner } => {
            let inner = inner
                .map(|inner| {
                    translate_checked_type(lowered_types, cache, package_identity, program, inner)
                })
                .transpose()?;
            lowered_types.intern(LoweredType::Error { inner })
        }
        CheckedType::Record { fields } => {
            let fields = fields
                .into_iter()
                .map(|(field_name, field_type)| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        field_type,
                    )
                    .map(|lowered_field_type| (field_name, lowered_field_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            // Structural on its own; the declaring name is attached by the
            // `Declared` arm, which is the only place that knows it.
            lowered_types.intern(LoweredType::Record {
                fields,
                finalized: false,
                nominal: None,
            })
        }
        CheckedType::Entry { variants } => {
            let variants = variants
                .into_iter()
                .map(|(variant_name, variant_type)| {
                    variant_type
                        .map(|variant_type| {
                            translate_checked_type(
                                lowered_types,
                                cache,
                                package_identity,
                                program,
                                variant_type,
                            )
                        })
                        .transpose()
                        .map(|lowered_variant_type| (variant_name, lowered_variant_type))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            lowered_types.intern(LoweredType::Entry {
                variants,
                finalized: false,
                nominal: None,
            })
        }
        CheckedType::Routine(signature) => {
            let params = signature
                .params
                .into_iter()
                .map(|param_type| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        param_type,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let return_type = signature
                .return_type
                .map(|return_type| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        return_type,
                    )
                })
                .transpose()?;
            let error_type = signature
                .error_type
                .map(|error_type| {
                    translate_checked_type(
                        lowered_types,
                        cache,
                        package_identity,
                        program,
                        error_type,
                    )
                })
                .transpose()?;
            lowered_types.intern(LoweredType::Routine(LoweredRoutineType {
                params,
                return_type,
                error_type,
            }))
        }
    })
}

fn declared_reference(
    package: &PackageIdentity,
    program: &fol_typecheck::TypedProgram,
    symbol: fol_resolver::SymbolId,
    name: String,
) -> LoweredType {
    let (package, symbol) = program
        .declaration_origin(symbol)
        .map(|origin| (origin.package_identity.clone(), origin.foreign_symbol))
        .unwrap_or_else(|| (package.clone(), symbol));
    LoweredType::Named {
        package,
        symbol,
        name,
    }
}

fn lower_builtin(builtin: BuiltinType) -> LoweredBuiltinType {
    match builtin {
        BuiltinType::Int(width) => LoweredBuiltinType::Int(width),
        BuiltinType::Float(width) => LoweredBuiltinType::Float(width),
        BuiltinType::Bool => LoweredBuiltinType::Bool,
        BuiltinType::Char(encoding) => LoweredBuiltinType::Char(encoding),
        BuiltinType::Str => LoweredBuiltinType::Str,
        BuiltinType::Never | BuiltinType::Nothing => LoweredBuiltinType::Never,
    }
}

#[cfg(test)]
mod tests {
    use super::LoweringSession;
    use crate::types::{LoweredBuiltinType, LoweredType};
    use fol_parser::ast::AstParser;
    use fol_resolver::{
        resolve_package_workspace, resolve_package_workspace_with_config, ResolverConfig,
    };
    use fol_stream::FileStream;
    use fol_typecheck::Typechecker;

    #[test]
    fn lowering_session_keeps_typed_workspace_identity_and_size() {
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../test/parser/simple_var.fol"
        );
        let mut stream = FileStream::from_file(fixture_path).expect("Should open lowering fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering fixture should parse");
        let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering fixture should typecheck");

        let session = LoweringSession::new(typed);

        assert_eq!(
            session.typed_workspace().entry_identity().display_name,
            "parser"
        );
        assert_eq!(session.typed_workspace().package_count(), 1);
    }

    #[test]
    fn lowering_session_translates_single_package_source_units_and_symbols() {
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../test/parser/simple_var.fol"
        );
        let mut stream = FileStream::from_file(fixture_path).expect("Should open lowering fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering fixture should parse");
        let resolved = resolve_package_workspace(syntax).expect("Lowering fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering fixture should typecheck");

        // Capture the int id before the typed workspace is moved: the builtin
        // table interns one type per width, so slot 0 is no longer `int`.
        let int_checked = typed.entry_package().program.builtin_types().int;
        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering shell should now translate workspace shells");

        assert_eq!(lowered.package_count(), 1);
        let entry = lowered.entry_package();
        assert_eq!(entry.source_units.len(), 1);
        assert!(!entry.symbol_ownership.is_empty());
        assert!(!entry.checked_type_map.is_empty());
        assert!(!lowered.source_map().is_empty());
        assert_eq!(
            lowered
                .type_table()
                .get(
                    *entry
                        .checked_type_map
                        .get(&int_checked)
                        .expect("int builtin should translate")
                )
                .expect("lowered builtin type should exist"),
            &LoweredType::Builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT))
        );
    }

    #[test]
    fn lowering_session_translates_loaded_package_identity_boundaries() {
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_workspace");
        let app_dir = root.join("app");
        let shared_dir = root.join("shared");
        fs::create_dir_all(&app_dir).expect("should create app dir");
        fs::create_dir_all(&shared_dir).expect("should create shared dir");
        fs::write(
            app_dir.join("main.fol"),
            "use shared: loc = {\"../shared\"};\nfun[] main(): int = { return answer; };",
        )
        .expect("should write app entry");
        fs::write(shared_dir.join("lib.fol"), "var[exp] answer: int = 7;")
            .expect("should write shared library");

        let mut stream = FileStream::from_folder(app_dir.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering folder fixture should parse");
        let resolved =
            resolve_package_workspace(syntax).expect("Lowering folder fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering folder fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering shell should translate loaded package shells");

        assert_eq!(lowered.package_count(), 2);
        assert!(lowered
            .packages()
            .any(|package| package.identity.display_name == "shared"));
        let lowered_files = lowered
            .source_map()
            .entries()
            .iter()
            .filter_map(|entry| entry.origin.file.clone())
            .collect::<Vec<_>>();
        assert!(lowered_files
            .iter()
            .any(|path| path.ends_with("app/main.fol")));
        assert!(lowered_files
            .iter()
            .any(|path| path.ends_with("shared/lib.fol")));
        let app_package = lowered.entry_package();
        let imported_symbol = app_package
            .symbol_ownership
            .values()
            .find(|ownership| ownership.mounted_from.is_some())
            .expect("entry package should retain at least one mounted imported symbol");
        assert_eq!(imported_symbol.owning_package.display_name, "shared");
        assert_eq!(
            imported_symbol
                .mounted_from
                .as_ref()
                .expect("mounted symbol should keep foreign provenance")
                .package_identity
                .display_name,
            "shared"
        );
    }

    #[test]
    fn lowering_session_retains_prepared_package_export_mounts() {
        use fol_package::{
            PackageBuildDefinition, PackageBuildMode, PackageMetadata, PreparedExportMount,
            PreparedPackage,
        };
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_pkg_exports");
        let json_root = root.join("json");
        fs::create_dir_all(json_root.join("src/fmt")).expect("should create package source dirs");
        fs::write(
            json_root.join("main.fol"),
            "fun[] main(): int = { return src::answer; };\n",
        )
        .expect("should write package entry");
        fs::write(
            json_root.join("src/lib.fol"),
            "var[exp] answer: int = 42;\n",
        )
        .expect("should write exported root source");
        fs::write(
            json_root.join("src/fmt/render.fol"),
            "var[exp] label: str = \"fmt\";\n",
        )
        .expect("should write exported fmt source");

        let mut stream = FileStream::from_folder(json_root.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering folder fixture should parse");
        let prepared = PreparedPackage::with_controls(
            fol_package::PackageIdentity {
                source_kind: fol_package::PackageSourceKind::Entry,
                canonical_root: json_root.to_string_lossy().into_owned(),
                display_name: "json".to_string(),
            },
            PackageMetadata {
                name: "json".to_string(),
                version: "1.0.0".to_string(),
                kind: None,
                description: None,
                license: None,
                dependencies: Vec::new(),
                overrides: Vec::new(),
            },
            PackageBuildDefinition {
                mode: PackageBuildMode::ModernOnly,
            },
            vec![
                PreparedExportMount {
                    source_namespace: "json::src".to_string(),
                    mounted_namespace_suffix: None,
                },
                PreparedExportMount {
                    source_namespace: "json::src::fmt".to_string(),
                    mounted_namespace_suffix: Some("fmt".to_string()),
                },
            ],
            None,
            None,
            syntax,
        );
        let resolved = fol_resolver::resolve_prepared_workspace(prepared)
            .expect("Lowering folder fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering folder fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering should retain pkg export mounts");

        let json_package = lowered
            .packages()
            .find(|package| package.identity.display_name == "json")
            .expect("lowered workspace should retain the prepared package");
        assert_eq!(json_package.exports.len(), 2);
        assert!(json_package.exports.iter().any(|mount| {
            mount.source_namespace == "json::src" && mount.mounted_namespace_suffix.is_none()
        }));
        assert!(json_package.exports.iter().any(|mount| {
            mount.source_namespace == "json::src::fmt"
                && mount.mounted_namespace_suffix.as_deref() == Some("fmt")
        }));
    }

    #[test]
    fn lowering_session_marks_entry_package_main_routines_as_entry_candidates() {
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_entry_candidates");
        let app_dir = root.join("app");
        let shared_dir = root.join("shared");
        fs::create_dir_all(&app_dir).expect("should create app dir");
        fs::create_dir_all(&shared_dir).expect("should create shared dir");
        fs::write(
            app_dir.join("main.fol"),
            "use shared: loc = {\"../shared\"};\nfun[] main(): int = { return helper(); };\nfun[] helper(): int = { return 1; };\n",
        )
        .expect("should write app entry");
        fs::write(
            shared_dir.join("lib.fol"),
            "fun[exp] main(): int = { return 7; };\nfun[exp] helper(): int = { return 0; };\n",
        )
        .expect("should write shared library");

        let mut stream = FileStream::from_folder(app_dir.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering folder fixture should parse");
        let resolved =
            resolve_package_workspace(syntax).expect("Lowering folder fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering folder fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering should record entry candidates");

        assert_eq!(lowered.entry_candidates().len(), 1);
        assert_eq!(lowered.entry_candidates()[0].name, "main");
        assert_eq!(
            lowered.entry_candidates()[0].package_identity,
            *lowered.entry_identity()
        );
    }

    #[test]
    fn lowering_session_dedupes_packages_mounted_multiple_times() {
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_duplicate_mounts");
        let app_dir = root.join("app");
        let shared_dir = root.join("shared");
        fs::create_dir_all(&app_dir).expect("should create app dir");
        fs::create_dir_all(&shared_dir).expect("should create shared dir");
        fs::write(
            app_dir.join("main.fol"),
            "use alpha: loc = {\"../shared\"};\nuse beta: loc = {\"../shared\"};\nfun[] main(): int = { return answer; };\n",
        )
        .expect("should write app entry");
        fs::write(shared_dir.join("lib.fol"), "var[exp] answer: int = 9;\n")
            .expect("should write shared library");

        let mut stream = FileStream::from_folder(app_dir.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering folder fixture should parse");
        let resolved =
            resolve_package_workspace(syntax).expect("Lowering folder fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering folder fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering should dedupe repeated imported packages");

        assert_eq!(lowered.package_count(), 2);
        assert_eq!(
            lowered
                .packages()
                .filter(|package| package.identity.display_name == "shared")
                .count(),
            1
        );
    }

    #[test]
    fn lowering_session_keeps_loc_std_and_pkg_packages_in_one_workspace() {
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_all_package_kinds");
        let app_dir = root.join("app");
        let shared_dir = root.join("shared");
        let store_root = root.join("store");
        // The bundled standard library reaches source imports as a
        // store-materialized `std` package (the frontend fetch step projects
        // the internal `standard` dependency into the package store).
        let std_store_root = store_root.join("std");
        let json_root = store_root.join("json");

        fs::create_dir_all(&app_dir).expect("should create app dir");
        fs::create_dir_all(&shared_dir).expect("should create shared dir");
        fs::create_dir_all(std_store_root.join("src")).expect("should create std store dirs");
        fs::create_dir_all(json_root.join("src")).expect("should create pkg json dirs");

        fs::write(
            app_dir.join("main.fol"),
            "use shared: loc = {\"../shared\"};\nuse std: pkg = {\"std\"};\nuse json: pkg = {\"json\"};\nfun[] main(): int = { return shared::answer; };\n",
        )
        .expect("should write app entry");
        fs::write(shared_dir.join("lib.fol"), "var[exp] answer: int = 1;\n")
            .expect("should write local import");
        fs::write(
            std_store_root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"std\", version = \"1.0.0\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("should write std package build definition");
        fs::write(
            std_store_root.join("src/lib.fol"),
            "var[exp] answer: int = 2;\n",
        )
        .expect("should write std import");
        fs::write(
            json_root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"json\", version = \"1.0.0\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("should write package build definition");
        fs::write(json_root.join("src/lib.fol"), "var[exp] answer: int = 3;\n")
            .expect("should write package source");

        let mut stream = FileStream::from_folder(app_dir.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Lowering folder fixture should parse");
        let resolved = resolve_package_workspace_with_config(
            syntax,
            ResolverConfig {
                std_root: None,
                package_store_root: Some(store_root.to_string_lossy().into_owned()),
                ..ResolverConfig::default()
            },
        )
        .expect("Lowering folder fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("Lowering folder fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("Lowering should keep all package kinds coherent");

        assert_eq!(lowered.package_count(), 4);
        for expected in ["app", "shared", "std", "json"] {
            let package = lowered
                .packages()
                .find(|package| package.identity.display_name == expected)
                .unwrap_or_else(|| panic!("{expected} package should be present"));
            assert!(
                !package.source_units.is_empty(),
                "{expected} package should retain at least one lowered source unit"
            );
        }
    }

    #[test]
    fn lowering_session_excludes_build_source_units_from_runtime_outputs() {
        use std::fs;

        let root = fol_testkit::TempFixture::new("fol_lower_build_units");
        fs::create_dir_all(root.join("src")).expect("should create temp source dir");
        fs::write(root.join("build.fol"), "`build`\n").expect("should write build file");
        fs::write(
            root.join("src/main.fol"),
            "fun[] main(): int = { return 1 };\n",
        )
        .expect("should write runtime source");

        let mut stream = FileStream::from_folder(root.to_str().expect("utf8 temp path"))
            .expect("should open folder fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("lowering fixture should parse");
        let resolved = resolve_package_workspace(syntax).expect("lowering fixture should resolve");
        let typed = Typechecker::new()
            .check_resolved_workspace(resolved)
            .expect("lowering fixture should typecheck");

        let lowered = LoweringSession::new(typed)
            .lower_workspace()
            .expect("lowering fixture should lower");

        assert_eq!(lowered.entry_package().source_units.len(), 1);
        assert!(lowered.entry_package().source_units[0]
            .path
            .ends_with("src/main.fol"));
        assert!(lowered.source_map().entries().iter().all(|entry| entry
            .origin
            .file
            .as_deref()
            .is_none_or(|file| !file.ends_with("build.fol"))));

        fs::remove_dir_all(root).ok();
    }
}
