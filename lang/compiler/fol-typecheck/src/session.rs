use crate::{
    decls, exprs, CheckedType, CheckedTypeId, TypecheckConfig, TypecheckError, TypecheckErrorKind,
    TypecheckResult, TypedExportMount, TypedPackage, TypedProgram, TypedWorkspace,
};
use fol_resolver::{MountedSymbolProvenance, PackageIdentity, ScopeKind, SymbolId, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct TypecheckSession {
    config: TypecheckConfig,
    /// Checked C imports whose namespaces this program may call.
    ///
    /// Held on the session rather than in `TypecheckConfig` because it is an
    /// input to one compilation, not a mode: the config is a small `Copy`
    /// value that hundreds of call sites construct literally, and a per-run
    /// list of interfaces does not belong in it.
    c_imports: Vec<fol_abi::ImportedInterface>,
    target_board: Option<fol_types::TargetBoard>,
    pointer_width: u16,
    /// What was learned of the packages that did not check, for tooling that
    /// keeps working on code with errors.
    partial_packages: BTreeMap<PackageIdentity, TypedPackage>,
}

impl Default for TypecheckSession {
    fn default() -> Self {
        Self::new()
    }
}

impl TypecheckSession {
    pub fn new() -> Self {
        Self::with_config(TypecheckConfig::default())
    }

    pub fn with_config(config: TypecheckConfig) -> Self {
        Self {
            config,
            c_imports: Vec::new(),
            target_board: None,
            pointer_width: fol_types::IntWidth::DEFAULT_POINTER_WIDTH,
            partial_packages: BTreeMap::new(),
        }
    }

    /// Supply the checked C imports the resolver mounted for this program.
    pub fn with_c_imports(mut self, c_imports: Vec<fol_abi::ImportedInterface>) -> Self {
        self.c_imports = c_imports;
        self
    }

    pub fn config(&self) -> &TypecheckConfig {
        &self.config
    }

    pub(crate) fn with_target_board(mut self, board: Option<fol_types::TargetBoard>) -> Self {
        self.target_board = board;
        self
    }

    pub(crate) fn with_pointer_width(mut self, pointer_width: u16) -> Self {
        self.pointer_width = pointer_width;
        self
    }

    pub fn check_resolved_program(
        &mut self,
        resolved: fol_resolver::ResolvedProgram,
    ) -> TypecheckResult<TypedProgram> {
        validate_import_capability_model(&resolved, self.config.capability_model)?;
        validate_implicit_closure_captures(&resolved)?;
        let mut typed =
            TypedProgram::from_resolved_with_model(resolved, self.config.capability_model);
        typed.target_board = self.target_board;
        typed.pointer_width = self.pointer_width;
        crate::c_import::hydrate_c_import_symbol_types(&mut typed, &self.c_imports)?;
        decls::lower_declaration_signatures(&mut typed)?;
        exprs::type_program(&mut typed)?;
        Ok(typed)
    }

    pub fn check_resolved_workspace(
        &mut self,
        resolved: fol_resolver::ResolvedWorkspace,
    ) -> TypecheckResult<TypedWorkspace> {
        let (typed, errors) = self.check_resolved_workspace_partially(resolved);
        if errors.is_empty() {
            Ok(typed)
        } else {
            Err(errors)
        }
    }

    /// Checks `resolved` and returns whatever was typed together with the
    /// errors. A package with errors is present as far as it could be typed,
    /// so its program is for reading only, never for lowering.
    pub fn check_resolved_workspace_partially(
        &mut self,
        resolved: fol_resolver::ResolvedWorkspace,
    ) -> (TypedWorkspace, Vec<TypecheckError>) {
        let (entry_identity, mut packages) = resolved.into_parts();
        let mut typed_packages = BTreeMap::new();
        let mut in_progress = BTreeSet::new();
        let mut failed = BTreeSet::new();
        let identities = packages.keys().cloned().collect::<Vec<_>>();
        let mut errors = Vec::new();

        for identity in identities {
            if !packages.contains_key(&identity) {
                continue;
            }
            if let Err(mut package_errors) = self.check_workspace_package(
                &mut packages,
                &identity,
                &mut typed_packages,
                &mut in_progress,
                &mut failed,
            ) {
                errors.append(&mut package_errors);
            }
        }

        let partial = std::mem::take(&mut self.partial_packages);
        for (identity, package) in partial {
            typed_packages.entry(identity).or_insert(package);
        }
        let typed = TypedWorkspace::new(
            self.config.capability_model,
            self.pointer_width,
            entry_identity,
            typed_packages,
        );
        (typed, errors)
    }

    /// Checks one package after its dependencies. A package behind a failed
    /// dependency fails too, and its error list then holds only what is not
    /// reported yet, so it may be empty. `failed` holds both kinds.
    fn check_workspace_package(
        &mut self,
        packages: &mut BTreeMap<fol_resolver::PackageIdentity, fol_resolver::ResolvedPackage>,
        identity: &fol_resolver::PackageIdentity,
        typed_packages: &mut BTreeMap<fol_resolver::PackageIdentity, TypedPackage>,
        in_progress: &mut BTreeSet<fol_resolver::PackageIdentity>,
        failed: &mut BTreeSet<fol_resolver::PackageIdentity>,
    ) -> TypecheckResult<()> {
        if typed_packages.contains_key(identity) {
            return Ok(());
        }

        if !in_progress.insert(identity.clone()) {
            return Err(vec![TypecheckError::new(
                TypecheckErrorKind::Internal,
                format!(
                    "typecheck workspace entered a package cycle at '{}'",
                    identity.canonical_root
                ),
            )]);
        }

        let dependency_identities = {
            let package = packages.get(identity).ok_or_else(|| {
                vec![TypecheckError::new(
                    TypecheckErrorKind::Internal,
                    format!(
                        "resolved workspace lost package '{}'",
                        identity.canonical_root
                    ),
                )]
            })?;
            package
                .program
                .symbols
                .iter()
                .filter_map(|symbol| symbol.mounted_from.as_ref())
                .map(|provenance| provenance.package_identity.clone())
                .filter(|dependency| dependency != identity)
                .collect::<BTreeSet<_>>()
        };

        let mut errors = Vec::new();
        let mut blocked = false;
        for dependency in dependency_identities {
            if failed.contains(&dependency) {
                blocked = true;
                continue;
            }
            if !packages.contains_key(&dependency) && !typed_packages.contains_key(&dependency) {
                continue;
            }
            if let Err(mut dependency_errors) = self.check_workspace_package(
                packages,
                &dependency,
                typed_packages,
                in_progress,
                failed,
            ) {
                blocked = true;
                let undeclared = (self.config.capability_model
                    == crate::TypecheckCapabilityModel::Memo)
                    .then(|| packages.get(identity))
                    .flatten()
                    .and_then(|importer| {
                        undeclared_std_import(&importer.program, &dependency, &dependency_errors)
                    });
                match undeclared {
                    Some(error) => errors.push(error),
                    None => errors.append(&mut dependency_errors),
                }
            }
        }

        let package = packages.remove(identity).ok_or_else(|| {
            vec![TypecheckError::new(
                TypecheckErrorKind::Internal,
                format!(
                    "resolved workspace lost package '{}'",
                    identity.canonical_root
                ),
            )]
        })?;

        if let Err(mut package_errors) =
            validate_import_capability_model(&package.program, self.config.capability_model)
        {
            errors.append(&mut package_errors);
        }
        if let Err(mut package_errors) = validate_implicit_closure_captures(&package.program) {
            errors.append(&mut package_errors);
        }

        let export_mounts = package
            .prepared
            .exports
            .iter()
            .map(|mount| TypedExportMount {
                source_namespace: mount.source_namespace.clone(),
                mounted_namespace_suffix: mount.mounted_namespace_suffix.clone(),
            })
            .collect();
        let mut typed =
            TypedProgram::from_resolved_with_model(package.program, self.config.capability_model);
        typed.target_board = self.target_board;
        typed.pointer_width = self.pointer_width;
        let t_pkg_0 = std::time::Instant::now();
        if blocked || !errors.is_empty() {
            let _ = self.hydrate_mounted_symbol_types(&mut typed, typed_packages);
        } else if let Err(mut package_errors) =
            self.hydrate_mounted_symbol_types(&mut typed, typed_packages)
        {
            errors.append(&mut package_errors);
        } else if let Err(mut package_errors) =
            crate::c_import::hydrate_c_import_symbol_types(&mut typed, &self.c_imports)
        {
            errors.append(&mut package_errors);
        } else if let Err(mut package_errors) = decls::lower_declaration_signatures(&mut typed) {
            errors.append(&mut package_errors);
        } else {
            let t_decls = t_pkg_0.elapsed();
            let t_exprs_0 = std::time::Instant::now();
            if let Err(mut package_errors) = exprs::type_program(&mut typed) {
                errors.append(&mut package_errors);
            } else if std::env::var_os("FOL_TIMINGS").is_some() {
                eprintln!(
                    "[fol-timings] typecheck pkg={} decls={:.1}ms bodies={:.1}ms",
                    identity.display_name,
                    t_decls.as_secs_f64() * 1000.0,
                    t_exprs_0.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        let typed = TypedPackage::new(identity.clone(), export_mounts, typed);
        if errors.is_empty() && !blocked {
            typed_packages.insert(identity.clone(), typed);
        } else {
            self.partial_packages.insert(identity.clone(), typed);
        }

        in_progress.remove(identity);
        if blocked || !errors.is_empty() {
            failed.insert(identity.clone());
        }

        if errors.is_empty() && !blocked {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn hydrate_mounted_symbol_types(
        &mut self,
        typed: &mut TypedProgram,
        typed_packages: &BTreeMap<PackageIdentity, TypedPackage>,
    ) -> TypecheckResult<()> {
        let mounted_symbols = typed
            .resolved()
            .symbols
            .iter_with_ids()
            .filter_map(|(symbol_id, symbol)| {
                symbol
                    .mounted_from
                    .as_ref()
                    .map(|provenance| (symbol_id, provenance.clone()))
            })
            .collect::<Vec<_>>();

        if mounted_symbols.is_empty() {
            return Ok(());
        }

        let mounted_symbol_map = mounted_symbols
            .iter()
            .map(|(local_symbol_id, provenance)| {
                (
                    (
                        provenance.package_identity.clone(),
                        provenance.foreign_symbol,
                    ),
                    *local_symbol_id,
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut imported_cache = BTreeMap::new();
        let mut errors = Vec::new();

        for (local_symbol_id, provenance) in mounted_symbols {
            match self.import_mounted_symbol_type(
                typed,
                typed_packages,
                &mounted_symbol_map,
                &mut imported_cache,
                local_symbol_id,
                &provenance,
            ) {
                Ok(()) => {}
                Err(error) => errors.push(error),
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    fn import_mounted_symbol_type(
        &mut self,
        typed: &mut TypedProgram,
        typed_packages: &BTreeMap<PackageIdentity, TypedPackage>,
        mounted_symbol_map: &BTreeMap<(PackageIdentity, SymbolId), SymbolId>,
        imported_cache: &mut BTreeMap<(PackageIdentity, CheckedTypeId), CheckedTypeId>,
        local_symbol_id: SymbolId,
        provenance: &MountedSymbolProvenance,
    ) -> Result<(), TypecheckError> {
        let foreign_package = typed_packages
            .get(&provenance.package_identity)
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::TypeImportFailed,
                    format!(
                        "type import failed: package '{}' not found in typed workspace \
                         while importing symbol {} for local symbol {}",
                        provenance.package_identity.canonical_root,
                        provenance.foreign_symbol.0,
                        local_symbol_id.0,
                    ),
                )
            })?;
        if foreign_package
            .program
            .is_erased_symbol(provenance.foreign_symbol)
        {
            typed.mark_erased_symbol(local_symbol_id);
            return Ok(());
        }
        if let Some(foreign_std) = foreign_package
            .program
            .typed_standard(provenance.foreign_symbol)
            .cloned()
        {
            let mut required_routines = Vec::with_capacity(foreign_std.required_routines.len());
            for routine in &foreign_std.required_routines {
                let params = routine
                    .params
                    .iter()
                    .map(|p| {
                        self.import_type_id(
                            typed,
                            &foreign_package.identity,
                            &foreign_package.program,
                            *p,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let return_type = routine
                    .return_type
                    .map(|r| {
                        self.import_type_id(
                            typed,
                            &foreign_package.identity,
                            &foreign_package.program,
                            r,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                let error_type = routine
                    .error_type
                    .map(|e| {
                        self.import_type_id(
                            typed,
                            &foreign_package.identity,
                            &foreign_package.program,
                            e,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                required_routines.push(crate::TypedStandardRoutine {
                    symbol_id: routine.symbol_id,
                    name: routine.name.clone(),
                    params,
                    return_type,
                    error_type,
                    has_default_body: routine.has_default_body,
                    procedure: routine.procedure,
                });
            }
            let mut required_fields = Vec::with_capacity(foreign_std.required_fields.len());
            for field in &foreign_std.required_fields {
                let field_type = self.import_type_id(
                    typed,
                    &foreign_package.identity,
                    &foreign_package.program,
                    field.field_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                required_fields.push(crate::TypedStandardField {
                    symbol_id: field.symbol_id,
                    name: field.name.clone(),
                    field_type,
                });
            }
            let translated_generic_params = foreign_std
                .generic_params
                .iter()
                .map(|sym| {
                    translate_symbol_id(
                        typed,
                        &foreign_package.identity,
                        &foreign_package.program,
                        *sym,
                        mounted_symbol_map,
                    )
                })
                .collect();
            typed.record_typed_standard(crate::TypedStandard {
                symbol_id: local_symbol_id,
                scope_id: foreign_std.scope_id,
                kind: foreign_std.kind,
                generic_params: translated_generic_params,
                required_routines,
                required_fields,
            });
            return Ok(());
        }
        let foreign_type = foreign_package
            .program
            .typed_symbol(provenance.foreign_symbol)
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::TypeImportFailed,
                    format!(
                        "type import failed: symbol {} in package '{}' has no typed entry \
                         (local symbol {})",
                        provenance.foreign_symbol.0,
                        provenance.package_identity.canonical_root,
                        local_symbol_id.0,
                    ),
                )
            })?;
        let foreign_declared_type = foreign_type.declared_type.ok_or_else(|| {
            TypecheckError::new(
                TypecheckErrorKind::TypeImportFailed,
                format!(
                    "type import failed: symbol {} in package '{}' has no declared type \
                     (local symbol {})",
                    provenance.foreign_symbol.0,
                    provenance.package_identity.canonical_root,
                    local_symbol_id.0,
                ),
            )
        })?;
        let translated = self.import_type_id(
            typed,
            &foreign_package.identity,
            &foreign_package.program,
            foreign_declared_type,
            mounted_symbol_map,
            imported_cache,
        )?;
        let translated_receiver = foreign_type
            .receiver_type
            .map(|receiver_type| {
                self.import_type_id(
                    typed,
                    &foreign_package.identity,
                    &foreign_package.program,
                    receiver_type,
                    mounted_symbol_map,
                    imported_cache,
                )
            })
            .transpose()?;
        let translated_generic_params: Vec<SymbolId> = foreign_type
            .generic_params
            .iter()
            .map(|sym| {
                translate_symbol_id(
                    typed,
                    &foreign_package.identity,
                    &foreign_package.program,
                    *sym,
                    mounted_symbol_map,
                )
            })
            .collect();
        let translated_generic_constraints = self.import_generic_constraints(
            typed,
            &foreign_package.identity,
            &foreign_package.program,
            &foreign_type.generic_constraints,
            mounted_symbol_map,
            imported_cache,
        )?;
        for (source_sym, local_sym) in foreign_type
            .generic_params
            .iter()
            .zip(translated_generic_params.iter())
        {
            if let Some(capabilities) = foreign_package
                .program
                .generic_capability_constraints(*source_sym)
            {
                for capability in capabilities.clone() {
                    typed.record_generic_capability_constraint(*local_sym, capability);
                }
            }
        }
        if let Some(capabilities) = foreign_package
            .program
            .capability_claims(provenance.foreign_symbol)
        {
            for capability in capabilities.clone() {
                typed.record_capability_claim(local_symbol_id, capability);
            }
        }
        typed.copy_layout(
            &foreign_package.program,
            provenance.foreign_symbol,
            local_symbol_id,
        );
        let typed_symbol = typed.typed_symbol_mut(local_symbol_id).ok_or_else(|| {
            TypecheckError::new(
                TypecheckErrorKind::SymbolTableCorrupted,
                format!(
                    "symbol table corrupted: local symbol {} (imported from package '{}' symbol {}) \
                     is missing from the typed program",
                    local_symbol_id.0,
                    provenance.package_identity.canonical_root,
                    provenance.foreign_symbol.0,
                ),
            )
        })?;
        typed_symbol.declared_type = Some(translated);
        typed_symbol.receiver_type = translated_receiver;
        typed_symbol.param_defaults = foreign_type.param_defaults.clone();
        typed_symbol.generic_params = translated_generic_params;
        typed_symbol.generic_constraints = translated_generic_constraints;
        typed_symbol.is_mutex = foreign_type.is_mutex;
        typed_symbol.is_channel_sender_capture = foreign_type.is_channel_sender_capture;
        typed_symbol.channel_receiver_params = foreign_type.channel_receiver_params.clone();
        typed_symbol.is_procedure = foreign_type.is_procedure;
        self.import_mounted_relation(
            typed,
            foreign_package,
            mounted_symbol_map,
            imported_cache,
            local_symbol_id,
            provenance.foreign_symbol,
        )
    }

    /// A mounted `log` keeps its signature, and a mounted `log` or `con`
    /// relation records the relation of the dependency's table it stands for.
    fn import_mounted_relation(
        &mut self,
        typed: &mut TypedProgram,
        foreign_package: &TypedPackage,
        mounted_symbol_map: &BTreeMap<(PackageIdentity, SymbolId), SymbolId>,
        imported_cache: &mut BTreeMap<(PackageIdentity, CheckedTypeId), CheckedTypeId>,
        local_symbol_id: SymbolId,
        foreign_symbol: SymbolId,
    ) -> Result<(), TypecheckError> {
        let foreign = &foreign_package.program;
        let signature = foreign.log_signature(foreign_symbol).cloned();
        if let Some(signature) = &signature {
            let mut params = Vec::with_capacity(signature.params.len());
            for param in &signature.params {
                let type_id = self.import_type_id(
                    typed,
                    &foreign_package.identity,
                    foreign,
                    param.type_id(),
                    mounted_symbol_map,
                    imported_cache,
                )?;
                let name = param.name().to_string();
                params.push(match param {
                    crate::logic::LogParam::Relation { .. } => crate::logic::LogParam::Relation {
                        symbol: local_symbol_id,
                        name,
                        type_id,
                    },
                    crate::logic::LogParam::Column { .. } => crate::logic::LogParam::Column {
                        symbol: local_symbol_id,
                        name,
                        type_id,
                    },
                });
            }
            let relation_type = self.import_type_id(
                typed,
                &foreign_package.identity,
                foreign,
                signature.relation_type,
                mounted_symbol_map,
                imported_cache,
            )?;
            typed.record_log_signature(
                local_symbol_id,
                crate::logic::LogSignature {
                    name: signature.name.clone(),
                    params,
                    relation_type,
                },
            );
        }
        if let Some(relation) = foreign
            .logic()
            .and_then(|logic| logic.relation_of(foreign_symbol))
        {
            typed.record_imported_relation(
                local_symbol_id,
                crate::logic::ImportedRelation {
                    package: foreign_package.identity.clone(),
                    relation,
                    rules: signature.is_some(),
                    params: signature
                        .as_ref()
                        .map_or(0, |signature| signature.relation_params().count()),
                },
            );
        }
        Ok(())
    }

    // Keep recursive type translation attached to the mutable import session;
    // the receiver is the extension point for session-level import state.
    #[allow(clippy::only_used_in_recursion)]
    fn import_type_id(
        &mut self,
        target_program: &mut TypedProgram,
        source_identity: &PackageIdentity,
        source_program: &TypedProgram,
        source_type_id: CheckedTypeId,
        mounted_symbol_map: &BTreeMap<(PackageIdentity, SymbolId), SymbolId>,
        imported_cache: &mut BTreeMap<(PackageIdentity, CheckedTypeId), CheckedTypeId>,
    ) -> Result<CheckedTypeId, TypecheckError> {
        if let Some(existing) = imported_cache.get(&(source_identity.clone(), source_type_id)) {
            return Ok(*existing);
        }

        let source_type = source_program
            .type_table()
            .get(source_type_id)
            .cloned()
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::TypeImportFailed,
                    format!(
                        "type import failed: type {} is missing from package '{}' type table",
                        source_type_id.0, source_identity.canonical_root,
                    ),
                )
            })?;

        let translated = match source_type {
            CheckedType::Builtin(builtin) => {
                target_program.type_table_mut().intern_builtin(builtin)
            }
            // A foreign handle's identity is its alias and domain, both of
            // which travel with the type, so importing one is re-interning it.
            CheckedType::ForeignHandle {
                alias,
                domain,
                released,
            } => target_program
                .type_table_mut()
                .intern(CheckedType::ForeignHandle {
                    alias,
                    domain,
                    released,
                }),
            CheckedType::Declared {
                symbol,
                name,
                kind,
                args,
            } => {
                // A generic instantiation carries type args in the SOURCE
                // program; translate each into the target program so the
                // imported instance keeps its nominal `(symbol, args)` identity.
                let translated_args = args
                    .iter()
                    .map(|arg| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            *arg,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if kind == crate::DeclaredTypeKind::GenericParameter {
                    let local_symbol = translate_symbol_id(
                        target_program,
                        source_identity,
                        source_program,
                        symbol,
                        mounted_symbol_map,
                    );
                    if let Some(capabilities) =
                        source_program.generic_capability_constraints(symbol)
                    {
                        for capability in capabilities.clone() {
                            target_program
                                .record_generic_capability_constraint(local_symbol, capability);
                        }
                    }
                    target_program
                        .type_table_mut()
                        .intern(CheckedType::Declared {
                            symbol: local_symbol,
                            name,
                            kind,
                            args: translated_args,
                        })
                } else {
                    let origin = source_program
                        .declaration_origin(symbol)
                        .cloned()
                        .unwrap_or_else(|| MountedSymbolProvenance {
                            package_identity: source_identity.clone(),
                            foreign_symbol: symbol,
                        });
                    let key = (origin.package_identity.clone(), origin.foreign_symbol);
                    let mounted = mounted_symbol_map.get(&key).copied();
                    let syntax_origin = source_program.declaration_syntax_origin(symbol);
                    let local_symbol = mounted.unwrap_or_else(|| {
                        target_program.intern_external_declaration(origin, syntax_origin)
                    });
                    if let Some(capabilities) = source_program.capability_claims(symbol) {
                        for capability in capabilities.clone() {
                            target_program.record_capability_claim(local_symbol, capability);
                        }
                    }
                    target_program.copy_layout(source_program, symbol, local_symbol);
                    let shell_type =
                        target_program
                            .type_table_mut()
                            .intern(CheckedType::Declared {
                                symbol: local_symbol,
                                name,
                                kind,
                                args: translated_args,
                            });
                    let template = source_program
                        .generic_template(symbol)
                        .filter(|(params, _)| mounted.is_none() && !params.is_empty());
                    if let Some((params, shape)) = template {
                        let params = params
                            .into_iter()
                            .map(|param| {
                                translate_symbol_id(
                                    target_program,
                                    source_identity,
                                    source_program,
                                    param,
                                    mounted_symbol_map,
                                )
                            })
                            .collect();
                        if target_program.expect_external_template(local_symbol, params) {
                            let shape = self.import_type_id(
                                target_program,
                                source_identity,
                                source_program,
                                shape,
                                mounted_symbol_map,
                                imported_cache,
                            )?;
                            target_program.record_external_template(local_symbol, shape);
                        }
                    }
                    let source_apparent = source_program
                        .apparent_type_override(source_type_id)
                        .or_else(|| {
                            if mounted.is_some() {
                                None
                            } else {
                                source_program
                                    .typed_symbol(symbol)
                                    .and_then(|t| t.declared_type)
                            }
                        });
                    if let Some(source_apparent) = source_apparent {
                        imported_cache
                            .insert((source_identity.clone(), source_type_id), shell_type);
                        let apparent_type = self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            source_apparent,
                            mounted_symbol_map,
                            imported_cache,
                        )?;
                        if apparent_type != shell_type {
                            target_program.record_apparent_type_override(shell_type, apparent_type);
                        }
                    }
                    shell_type
                }
            }
            CheckedType::Array { element_type, size } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Array { element_type, size })
            }
            CheckedType::Vector { element_type } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Vector { element_type })
            }
            CheckedType::Sequence { element_type } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Sequence { element_type })
            }
            CheckedType::Channel { element_type } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Channel { element_type })
            }
            CheckedType::ChannelSender { element_type } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::ChannelSender { element_type })
            }
            CheckedType::ChannelReceiver { element_type } => {
                let element_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    element_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::ChannelReceiver { element_type })
            }
            CheckedType::Eventual {
                value_type,
                error_type,
            } => {
                let value_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    value_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                let error_type = error_type
                    .map(|error_type| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            error_type,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Eventual {
                        value_type,
                        error_type,
                    })
            }
            CheckedType::Set { member_types } => {
                let member_types = member_types
                    .into_iter()
                    .map(|member| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            member,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Set { member_types })
            }
            CheckedType::Relation { columns } => {
                let columns = columns
                    .into_iter()
                    .map(|column| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            column,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Relation { columns })
            }
            CheckedType::Map {
                key_type,
                value_type,
            } => {
                let key_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    key_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                let value_type = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    value_type,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program.type_table_mut().intern(CheckedType::Map {
                    key_type,
                    value_type,
                })
            }
            CheckedType::Optional { inner } => {
                let inner = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    inner,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Optional { inner })
            }
            CheckedType::Owned { inner } => {
                let inner = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    inner,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Owned { inner })
            }
            CheckedType::Borrowed {
                inner,
                mutable,
                lifetime,
            } => {
                let inner = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    inner,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Borrowed {
                        inner,
                        mutable,
                        lifetime,
                    })
            }
            CheckedType::Pointer {
                target,
                shared,
                weak,
                sync,
                raw,
                mutable,
            } => {
                let target = self.import_type_id(
                    target_program,
                    source_identity,
                    source_program,
                    target,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Pointer {
                        target,
                        shared,
                        weak,
                        sync,
                        raw,
                        mutable,
                    })
            }
            CheckedType::Error { inner } => {
                let inner = inner
                    .map(|inner| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            inner,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                target_program
                    .type_table_mut()
                    .intern(CheckedType::Error { inner })
            }
            CheckedType::Record { fields } => {
                let mut translated_fields = BTreeMap::new();
                for (field_name, field_type) in fields {
                    translated_fields.insert(
                        field_name,
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            field_type,
                            mounted_symbol_map,
                            imported_cache,
                        )?,
                    );
                }
                target_program.type_table_mut().intern(CheckedType::Record {
                    fields: translated_fields,
                })
            }
            CheckedType::Entry { variants } => {
                let mut translated_variants = BTreeMap::new();
                for (variant_name, variant_type) in variants {
                    translated_variants.insert(
                        variant_name,
                        variant_type
                            .map(|variant| {
                                self.import_type_id(
                                    target_program,
                                    source_identity,
                                    source_program,
                                    variant,
                                    mounted_symbol_map,
                                    imported_cache,
                                )
                            })
                            .transpose()?,
                    );
                }
                target_program.type_table_mut().intern(CheckedType::Entry {
                    variants: translated_variants,
                })
            }
            CheckedType::Routine(signature) => {
                let params = signature
                    .params
                    .into_iter()
                    .map(|param| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            param,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let return_type = signature
                    .return_type
                    .map(|return_type| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            return_type,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                let error_type = signature
                    .error_type
                    .map(|error_type| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            error_type,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .transpose()?;
                let translated_generic_params: Vec<SymbolId> = signature
                    .generic_params
                    .iter()
                    .map(|sym| {
                        translate_symbol_id(
                            target_program,
                            source_identity,
                            source_program,
                            *sym,
                            mounted_symbol_map,
                        )
                    })
                    .collect();
                let translated_generic_constraints = self.import_generic_constraints(
                    target_program,
                    source_identity,
                    source_program,
                    &signature.generic_constraints,
                    mounted_symbol_map,
                    imported_cache,
                )?;
                let interned = target_program.type_table_mut().intern(CheckedType::Routine(
                    crate::RoutineType {
                        generic_params: translated_generic_params.clone(),
                        generic_constraints: translated_generic_constraints,
                        param_names: signature.param_names.clone(),
                        param_defaults: signature.param_defaults.clone(),
                        variadic_index: signature.variadic_index,
                        mutex_params: signature.mutex_params.clone(),
                        params,
                        return_type,
                        error_type,
                        env_lifetime: signature.env_lifetime,
                        procedure: signature.procedure,
                    },
                ));
                for (source_sym, local_sym) in signature
                    .generic_params
                    .iter()
                    .zip(translated_generic_params.iter())
                {
                    if let Some(capabilities) =
                        source_program.generic_capability_constraints(*source_sym)
                    {
                        for capability in capabilities.clone() {
                            target_program
                                .record_generic_capability_constraint(*local_sym, capability);
                        }
                    }
                }
                interned
            }
        };

        imported_cache.insert((source_identity.clone(), source_type_id), translated);
        Ok(translated)
    }

    fn import_generic_constraints(
        &mut self,
        target_program: &mut TypedProgram,
        source_identity: &PackageIdentity,
        source_program: &TypedProgram,
        constraints: &BTreeMap<SymbolId, Vec<crate::GenericConstraint>>,
        mounted_symbol_map: &BTreeMap<(PackageIdentity, SymbolId), SymbolId>,
        imported_cache: &mut BTreeMap<(PackageIdentity, CheckedTypeId), CheckedTypeId>,
    ) -> Result<BTreeMap<SymbolId, Vec<crate::GenericConstraint>>, TypecheckError> {
        let mut translated = BTreeMap::new();
        for (param_symbol, list) in constraints {
            let local_param = translate_symbol_id(
                target_program,
                source_identity,
                source_program,
                *param_symbol,
                mounted_symbol_map,
            );
            let mut translated_list = Vec::with_capacity(list.len());
            for constraint in list {
                let local_standard = translate_symbol_id(
                    target_program,
                    source_identity,
                    source_program,
                    constraint.standard,
                    mounted_symbol_map,
                );
                let args = constraint
                    .args
                    .iter()
                    .map(|arg| {
                        self.import_type_id(
                            target_program,
                            source_identity,
                            source_program,
                            *arg,
                            mounted_symbol_map,
                            imported_cache,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                translated_list.push(crate::GenericConstraint {
                    standard: local_standard,
                    args,
                });
            }
            translated.insert(local_param, translated_list);
        }
        Ok(translated)
    }
}

fn translate_symbol_id(
    target_program: &mut TypedProgram,
    source_identity: &PackageIdentity,
    source_program: &TypedProgram,
    symbol: SymbolId,
    mounted_symbol_map: &BTreeMap<(PackageIdentity, SymbolId), SymbolId>,
) -> SymbolId {
    let origin = source_program
        .declaration_origin(symbol)
        .cloned()
        .unwrap_or_else(|| MountedSymbolProvenance {
            package_identity: source_identity.clone(),
            foreign_symbol: symbol,
        });
    let key = (origin.package_identity.clone(), origin.foreign_symbol);
    let syntax_origin = source_program.declaration_syntax_origin(symbol);
    mounted_symbol_map
        .get(&key)
        .copied()
        .unwrap_or_else(|| target_program.intern_external_declaration(origin, syntax_origin))
}

fn validate_implicit_closure_captures(
    resolved: &fol_resolver::ResolvedProgram,
) -> TypecheckResult<()> {
    fn nearest_routine_scope(
        resolved: &fol_resolver::ResolvedProgram,
        mut scope: fol_resolver::ScopeId,
    ) -> Option<fol_resolver::ScopeId> {
        loop {
            let resolved_scope = resolved.scope(scope)?;
            if resolved_scope.kind == ScopeKind::Routine {
                return Some(scope);
            }
            scope = resolved_scope.parent?;
        }
    }

    let mut errors = Vec::new();
    for reference in resolved.all_references() {
        let Some(symbol_id) = reference.resolved else {
            continue;
        };
        let Some(symbol) = resolved.symbol(symbol_id) else {
            continue;
        };
        if !matches!(
            symbol.kind,
            SymbolKind::ValueBinding
                | SymbolKind::LabelBinding
                | SymbolKind::DestructureBinding
                | SymbolKind::Parameter
                | SymbolKind::Capture
                | SymbolKind::LoopBinder
                | SymbolKind::RollingBinder
        ) {
            continue;
        }
        let declaration_routine = nearest_routine_scope(resolved, symbol.scope);
        let reference_routine = nearest_routine_scope(resolved, reference.scope);
        if declaration_routine.is_none() || declaration_routine == reference_routine {
            continue;
        }
        let message = format!(
            "implicit closure capture of outer local '{}' is not supported; pass the value as a routine parameter instead",
            symbol.name
        );
        let origin = reference
            .syntax_id
            .and_then(|syntax_id| resolved.syntax_index().origin(syntax_id).cloned());
        errors.push(origin.map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Unsupported, message.clone()),
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::Unsupported,
                    message.clone(),
                    origin,
                )
            },
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// The import of the standard library behind errors inside that library, which
/// come from a build file that does not declare it.
fn undeclared_std_import(
    importer: &fol_resolver::ResolvedProgram,
    dependency: &PackageIdentity,
    dependency_errors: &[TypecheckError],
) -> Option<TypecheckError> {
    if dependency.display_name != "std"
        || !dependency_errors
            .iter()
            .any(|error| error.message().contains("requires hosted std support"))
    {
        return None;
    }
    let origin = importer
        .imports
        .iter()
        .find(|import| import.import_target.split('/').next() == Some("std"))
        .and_then(|import| importer.symbol(import.alias_symbol))
        .and_then(|symbol| symbol.origin.clone())?;
    Some(TypecheckError::with_origin(
        TypecheckErrorKind::Unsupported,
        format!(
            "'std' requires hosted std support, which the build file does not declare; {}",
            crate::exprs::calls::DECLARE_DEP
        ),
        origin,
    ))
}

fn validate_import_capability_model(
    resolved: &fol_resolver::ResolvedProgram,
    capability_model: crate::TypecheckCapabilityModel,
) -> TypecheckResult<()> {
    if capability_model != crate::TypecheckCapabilityModel::Core {
        return Ok(());
    }

    let mut errors = Vec::new();
    for import in resolved.imports.iter() {
        let Some(target_scope) = import.target_scope else {
            continue;
        };
        let Some(scope) = resolved.scope(target_scope) else {
            continue;
        };
        let fol_resolver::ScopeKind::ProgramRoot { package } = &scope.kind else {
            continue;
        };
        if package != "std" {
            continue;
        }
        let origin = resolved
            .symbol(import.alias_symbol)
            .and_then(|symbol| symbol.origin.clone());
        let message = format!(
            "bundled std imports require 'fol_model = memo'; current artifact model is '{}'",
            capability_model.as_str()
        );
        errors.push(match origin {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        });
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
