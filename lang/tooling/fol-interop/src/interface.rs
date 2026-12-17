//! Projecting one accepted GERC bundle into a FOL-callable surface.
//!
//! This is the join between three things written by different parties: the
//! header (the provider author), the overlay (the FOL author), and the
//! measurement (the provider's own compiler, through PARC/LINC/GERC). A
//! declaration becomes callable only when all three agree.
//!
//! FOL does not re-derive any of it. GERC decides what the raw declaration is
//! and LINC decides which provider defines it; what happens here is acceptance,
//! and every path out is either an `ImportedRoutine` or a refusal that names
//! the symbol.

use fol_abi::{
    scalar_for_measured_float, scalar_for_measured_integer, verify_effects, verify_status_mapping,
    AbiCallingConvention, AbiDirection, AbiEscape, AbiMutability, AbiNullability, AbiOwnership,
    AbiParameter, AbiSourceOrigin, AbiType, AbiTypeId, AbiTypeTable, AnnotationOverlay,
    CapabilityModel, ImportRejection, ImportedInterface, ImportedRoutine,
};
use gerc::{GenerationBundle, RustAbi, RustFunction, RustItem, RustScalar, RustType, RustTypeKind};
use parc::contract::CompleteSourcePackage;

/// Build the accepted surface for one import.
///
/// Rejections are collected rather than returned one at a time: a header with
/// four unimportable declarations should report four problems, not make the
/// author rediscover them one build at a time.
pub fn project_imported_interface(
    alias: &str,
    target: fol_types::ResolvedTarget,
    source: &CompleteSourcePackage,
    bundle: &GenerationBundle,
    overlay: &AnnotationOverlay,
    model: CapabilityModel,
) -> Result<(ImportedInterface, HandlePointees), Vec<ImportRejection>> {
    project_imported_interface_with_loaders(
        alias,
        target,
        source,
        bundle,
        overlay,
        model,
        &[],
        &crate::source::LoaderTypeContext::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_imported_interface_with_loaders(
    alias: &str,
    target: fol_types::ResolvedTarget,
    source: &CompleteSourcePackage,
    bundle: &GenerationBundle,
    overlay: &AnnotationOverlay,
    model: CapabilityModel,
    loader_decls: &[crate::source::LoaderFunctionDecl],
    loader_ctx: &crate::source::LoaderTypeContext,
) -> Result<(ImportedInterface, HandlePointees), Vec<ImportRejection>> {
    let mut types = AbiTypeTable::new();
    let mut routines = Vec::new();
    let mut rejections = Vec::new();

    let char_signed = source.source().target().c_data_model().char_signedness
        == parc::contract::CharSignedness::Signed;
    let mut shapes = collect_shapes(bundle, overlay, char_signed);
    augment_shapes_from_loaders(&mut shapes, overlay, loader_decls, loader_ctx);

    let mut projected: Vec<&str> = Vec::new();
    for item in bundle.projection().items() {
        let RustItem::Function(function) = item else {
            continue;
        };
        let symbol = function.link_name();
        projected.push(symbol);
        let Some(annotation) = overlay.routine(symbol) else {
            continue;
        };
        match project_routine(
            function, annotation, overlay, source, &mut types, model, &shapes,
        ) {
            Ok(routine) => routines.push(routine),
            Err(rejection) => rejections.push(rejection),
        }
    }
    for decl in loader_decls {
        let symbol = decl.symbol.as_str();
        projected.push(symbol);
        let Some(annotation) = overlay.routine(symbol) else {
            continue;
        };
        match project_loader_routine(
            decl, annotation, overlay, source, loader_ctx, &mut types, model, &shapes,
        ) {
            Ok(routine) => routines.push(routine),
            Err(rejection) => rejections.push(rejection),
        }
    }

    // The reverse direction: an overlay entry with no declaration behind it is
    // a typo that would otherwise fail much later, as a missing symbol.
    for annotation in overlay.routines() {
        if !projected.contains(&annotation.symbol.as_str()) {
            rejections.push(ImportRejection::UnknownDeclaration {
                symbol: annotation.symbol.clone(),
            });
        }
    }

    if !rejections.is_empty() {
        rejections.sort_by(|left, right| left.symbol().cmp(right.symbol()));
        return Err(rejections);
    }

    routines.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    // A domain's context setter is FOL's to call, not a program's: it takes
    // exactly the handle and a `void *`, and it is marked so it is rendered
    // without being mounted.
    for domain in overlay.handles() {
        let Some(setter) = domain.context_setter.as_deref() else {
            continue;
        };
        let Some(routine) = routines.iter_mut().find(|routine| routine.symbol == setter) else {
            continue;
        };
        let shape = routine.parameters.len() == 2
            && matches!(
                types.get(routine.parameters[0].type_id),
                Some(AbiType::OpaqueHandle { name }) if name == &domain.name
            )
            && matches!(
                types.get(routine.parameters[1].type_id),
                Some(AbiType::Pointer { target, .. })
                    if matches!(types.get(*target), Some(AbiType::Void))
            );
        if !shape {
            rejections.push(ImportRejection::ContextSetterShape {
                symbol: setter.to_string(),
                domain: domain.name.clone(),
            });
            continue;
        }
        routine.context_setter_for = Some(domain.name.clone());
    }
    // Each field a domain declares becomes a getter reading it through a
    // borrowed handle. No provider symbol stands behind one; the adapter
    // reads the field itself.
    for domain in overlay.handles() {
        for field in &domain.fields {
            match field_getter(
                domain, field, &routines, &mut types, &shapes, overlay, source,
            ) {
                Ok(getter) => routines.push(getter),
                Err(rejection) => rejections.push(rejection),
            }
        }
        for field in &domain.string_fields {
            match string_field_getter(domain, field, &routines, &mut types, &shapes, source) {
                Ok(getter) => routines.push(getter),
                Err(rejection) => rejections.push(rejection),
            }
        }
        for field in &domain.byte_fields {
            match byte_field_getter(domain, field, &routines, &mut types, &shapes, source) {
                Ok(getter) => routines.push(getter),
                Err(rejection) => rejections.push(rejection),
            }
        }
        for field in &domain.array_fields {
            match array_field_getter(
                domain, field, &routines, &mut types, &shapes, overlay, source,
            ) {
                Ok(getter) => routines.push(getter),
                Err(rejection) => rejections.push(rejection),
            }
        }
    }
    routines.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    if !rejections.is_empty() {
        rejections.sort_by(|left, right| left.symbol().cmp(right.symbol()));
        return Err(rejections);
    }
    let mut pointees: HandlePointees = shapes
        .handle_records
        .iter()
        .map(|(declaration, domain)| {
            let rust_name = shapes
                .records
                .get(declaration)
                .map(|record| record.rust_name().as_str().to_string())
                .unwrap_or_else(|| "core::ffi::c_void".to_string());
            (domain.clone(), rust_name)
        })
        .collect();
    for domain in &shapes.void_handle_domains {
        pointees
            .entry(domain.clone())
            .or_insert_with(|| "core::ffi::c_void".to_string());
    }
    let type_aliases = record_type_aliases(bundle, &shapes, &types);
    let constants = enum_constants(bundle, &mut types, char_signed)?;
    Ok((
        ImportedInterface {
            alias: alias.to_string(),
            target,
            types,
            routines,
            type_aliases,
            constants,
        },
        pointees,
    ))
}

/// The enumerators of every enum the bundle projects, each typed at its enum's
/// storage scalar.
///
/// The bundle holds only what the selected routines reach, so these are the
/// enums a bound signature, or a record one passes, uses. GERC has already
/// checked each value against the provider compiler's measurement and the
/// storage it fits.
fn enum_constants(
    bundle: &GenerationBundle,
    types: &mut AbiTypeTable,
    char_signed: bool,
) -> Result<std::collections::BTreeMap<String, fol_abi::ImportedConstant>, Vec<ImportRejection>> {
    let mut constants = std::collections::BTreeMap::new();
    for item in bundle.projection().items() {
        let RustItem::Enum(entry) = item else {
            continue;
        };
        let scalar = project_scalar(entry.rust_name().as_str(), entry.storage(), char_signed)
            .map_err(|rejection| vec![rejection])?;
        let type_id = types.intern(AbiType::Scalar(scalar));
        for variant in entry.variants() {
            let value = match variant.value() {
                parc::contract::ExactInteger::Signed { value } => value,
                parc::contract::ExactInteger::Unsigned { value } => {
                    i128::try_from(value).map_err(|_| {
                        vec![ImportRejection::UnsupportedDeclaration {
                            symbol: variant.source_name().original.clone(),
                            detail: "the enumerator's value is wider than any C enum storage"
                                .to_string(),
                        }]
                    })?
                }
            };
            constants
                .entry(variant.source_name().original.clone())
                .or_insert(fol_abi::ImportedConstant { type_id, value });
        }
    }
    Ok(constants)
}

/// A getter for one field of a handle domain's record: `face->num_glyphs` as
/// `FT_Face_num_glyphs([bor]face)`.
///
/// A scalar field is copied out. A pointer to another domain's record, or an
/// embedded one, is that domain's handle -- borrowed, so only a borrow-only
/// domain qualifies: the provider owns what its own record points at, and FOL
/// must never owe a release for it.
fn field_getter(
    domain: &fol_abi::HandleDomain,
    field: &str,
    routines: &[ImportedRoutine],
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    overlay: &AnnotationOverlay,
    source: &CompleteSourcePackage,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = format!("{}_{field}", domain.name);
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.clone(),
        detail,
    };
    if routines
        .iter()
        .any(|routine| routine.symbol == symbol || routine.fol_name == symbol)
    {
        return Err(reject(format!(
            "the getter for '{}' field '{field}' is named like a routine the overlay already binds",
            domain.name
        )));
    }
    let record = shapes
        .handle_records
        .iter()
        .find(|(_, name)| *name == &domain.name)
        .and_then(|(declaration, _)| shapes.records.get(declaration))
        .ok_or_else(|| {
            reject(format!(
                "handle domain '{}' has no record to read '{field}' from",
                domain.name
            ))
        })?;
    if record.kind() != gerc::RustRecordKind::Struct {
        return Err(reject(format!(
            "'{}' is not a complete struct, so '{field}' cannot be read through a '{}' handle",
            record.rust_name().as_str(),
            domain.name
        )));
    }
    let member = record
        .fields()
        .iter()
        .find(|member| {
            member
                .source_name()
                .is_some_and(|name| name.original == field)
        })
        .ok_or_else(|| {
            reject(format!(
                "'{}' has no field '{field}'",
                record.rust_name().as_str()
            ))
        })?;

    // The domain a pointer or an embedded record belongs to, when the overlay
    // declares one for its record.
    let domain_of = |ty: &RustType| -> Option<&String> {
        match resolve_alias(ty, &shapes.aliases).kind() {
            RustTypeKind::Named { declaration, .. } => shapes.handle_records.get(declaration),
            _ => None,
        }
    };
    let ty = resolve_alias(member.ty(), &shapes.aliases);
    let reached = match ty.kind() {
        RustTypeKind::Pointer(target) => domain_of(target).map(|name| (name, false)),
        RustTypeKind::Named { .. } => domain_of(ty).map(|name| (name, true)),
        _ => None,
    };
    let handle_type = types.intern(AbiType::OpaqueHandle {
        name: domain.name.clone(),
    });
    let (result, handle, handle_borrows, by_address) = match reached {
        Some((reached, by_address)) => {
            if overlay
                .handle(reached)
                .is_some_and(|reached| reached.destroy.is_some())
            {
                return Err(reject(format!(
                    "'{field}' is a '{reached}' handle, and '{reached}' has a destroy: the \
                     provider owns what its record holds, so only a borrow-only domain can be \
                     read out of one"
                )));
            }
            (
                types.intern(AbiType::OpaqueHandle {
                    name: reached.clone(),
                }),
                fol_abi::HandleUse {
                    domain: reached.clone(),
                    role: fol_abi::HandleRole::Produces,
                },
                std::collections::BTreeSet::from(["handle".to_string()]),
                by_address,
            )
        }
        None => {
            let projected = project_type(
                &symbol,
                member.ty(),
                types,
                shapes,
                &fol_abi::PointerContract::default(),
                false,
            )?;
            if !matches!(types.get(projected), Some(AbiType::Scalar(_))) {
                return Err(reject(format!(
                    "'{field}' is not a scalar or a declared borrow-only domain's record, so \
                     there is no value FOL could copy out of it"
                )));
            }
            (
                projected,
                fol_abi::HandleUse {
                    domain: domain.name.clone(),
                    role: fol_abi::HandleRole::Borrows,
                },
                std::collections::BTreeSet::new(),
                false,
            )
        }
    };
    Ok(ImportedRoutine {
        symbol: symbol.clone(),
        fol_name: symbol,
        convention: AbiCallingConvention::C,
        parameters: vec![AbiParameter {
            name: "handle".to_string(),
            type_id: handle_type,
            direction: AbiDirection::In,
        }],
        result,
        error: fol_abi::ImportErrorConvention::Infallible,
        effects: fol_abi::ImportEffects::default(),
        handle: Some(handle),
        callback: None,
        buffers: Vec::new(),
        strings: std::collections::BTreeSet::new(),
        string_lists: Vec::new(),
        loader: None,
        nullable_result: false,
        borrowed_array_length: None,
        out_string: false,
        handle_borrows,
        pass_null: std::collections::BTreeSet::new(),
        owned_buffer: None,
        owned_destroy: None,
        context_setter_for: None,
        result_is_function_pointer: false,
        releases_kept: None,
        written: None,
        upcasts: Default::default(),
        callback_table: None,
        field_read: Some(fol_abi::FieldRead {
            field: member.rust_name().as_str().to_string(),
            by_address,
            kind: fol_abi::FieldReadKind::ScalarOrHandle,
        }),
        origin: origin_of(record.occurrences(), source),
    })
}

/// Every typedef naming a record some routine projected, other than the tag.
///
/// `typedef struct yaml_parser_s {...} yaml_parser_t` projects the record under
/// its tag, and a program writes the typedef as C code does; an anonymous
/// `typedef struct {...} point_t` has only the typedef to be written by.
fn record_type_aliases(
    bundle: &GenerationBundle,
    shapes: &Shapes<'_>,
    types: &AbiTypeTable,
) -> std::collections::BTreeMap<String, fol_abi::AbiTypeId> {
    let projected: std::collections::HashMap<&str, fol_abi::AbiTypeId> = types
        .iter()
        .filter_map(|(id, ty)| match ty {
            AbiType::Record { name, .. } => Some((name.as_str(), id)),
            _ => None,
        })
        .collect();
    bundle
        .projection()
        .items()
        .iter()
        .filter_map(|item| {
            let RustItem::TypeAlias(alias) = item else {
                return None;
            };
            let RustTypeKind::Named { declaration, .. } =
                resolve_alias(alias.target(), &shapes.aliases).kind()
            else {
                return None;
            };
            let record = shapes.records.get(declaration)?.rust_name().as_str();
            let id = *projected.get(record)?;
            let name = alias.rust_name().as_str();
            (name != record).then(|| (name.to_string(), id))
        })
        .collect()
}

/// Each handle domain's provider-side Rust type name, by domain.
///
/// A handle is the same machine address in all three generated crates and a
/// different Rust *type* in each: FOL's `rt::FolHandle`, the adapter's
/// `*mut c_void`, and GERC's `*mut T`. That is invisible until one appears
/// inside a function pointer, where Rust's nominal typing makes the three
/// spellings incompatible even though `FolHandle` is `repr(transparent)` over
/// exactly the address the others carry.
///
/// No cast fixes it -- `as` does not convert between function-pointer types,
/// and this tree contains no `transmute` -- so instead the adapter re-exports
/// one name and the other crates spell that. This map is what it needs to do
/// so, and it is carried beside the interface rather than inside it because
/// the interface is also built from a parsed manifest, where no provider type
/// is in scope and none is needed.
pub type HandlePointees = std::collections::BTreeMap<String, String>;

fn project_routine(
    function: &RustFunction,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    source: &CompleteSourcePackage,
    types: &mut AbiTypeTable,
    model: CapabilityModel,
    shapes: &Shapes<'_>,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = function.link_name().to_string();

    // PARC/GERC already decided this declaration is not fully understood;
    // section 4.13 makes that a hard gate rather than a warning.
    if !function.source().support().is_supported() {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: "the C front end could not fully model this declaration".to_string(),
        });
    }
    if function.variadic() {
        return Err(ImportRejection::Variadic { symbol });
    }
    if function.abi() != RustAbi::C {
        return Err(ImportRejection::UnsupportedConvention {
            symbol,
            convention: format!("{:?}", function.abi()),
        });
    }

    // Where the handle sits, decided before any type is projected.
    //
    // A handle's pointee is a C incomplete type, which `project_type` refuses
    // by design -- nothing may read through it. So the handle position is
    // identified first and skipped, rather than projected and then replaced:
    // projecting it would mean refusing the one shape the overlay just
    // declared legal.
    let handle_positions = handle_positions(&symbol, function, annotation, shapes)?;
    // The callback's two positions, and the `AbiType::Callback` its function
    // pointer becomes. Resolved before projection for the same reason a handle
    // is: `project_type` refuses a function pointer by design, so replacing it
    // afterwards would mean refusing the shape the overlay just declared legal.
    let callbacks = callback_positions(&symbol, function, annotation, overlay, types, shapes)?;
    // A table of callbacks is one C parameter and several FOL ones: each named
    // field stands in the table's position as a callback of its own.
    let table = annotation
        .callback_table
        .as_deref()
        .map(|table| callback_table_record(&symbol, function, table, shapes))
        .transpose()?;
    // The buffer's two positions and the slice its address becomes. Resolved
    // before projection because the pair is one FOL value: projecting the
    // pointer on its own would produce the two unrelated parameters the
    // pairing exists to replace.
    let buffers = annotation
        .buffers
        .iter()
        .map(|use_| buffer_positions(&symbol, function, use_, types, shapes))
        .collect::<Result<Vec<_>, _>>()?;
    let string_lists = annotation
        .string_lists
        .iter()
        .map(|use_| string_list_positions(&symbol, function, use_, types, shapes))
        .collect::<Result<Vec<_>, _>>()?;
    // An output buffer with no input length: the address is a mutable slice,
    // and its written count comes back through a pointer the adapter owns.
    let written = annotation
        .written
        .as_ref()
        .map(|written| written_positions(&symbol, function, written, types, shapes))
        .transpose()?;

    // An owned buffer's result is a transferred pointer carrying the symbol
    // that frees it. Resolved before the ordinary projection because a bare
    // pointer result has no ownership and would be refused.
    let owned = owned_buffer_result(&symbol, function, annotation, overlay, types, shapes)?;
    let borrowed_array = borrowed_array_result(&symbol, function, annotation, types, shapes)?;

    let result = match handle_positions.result {
        Some(domain) => types.intern(AbiType::OpaqueHandle { name: domain }),
        None if owned.is_some() => owned.as_ref().expect("checked").type_id,
        None if borrowed_array.is_some() => borrowed_array.expect("checked"),
        // Declared text. Checked against the header rather than believed: the
        // overlay saying "string" about something that is not a pointer to
        // characters would have the adapter read a NUL terminator off an
        // address that has none.
        None if annotation.string_result => copied_string_result(&symbol, function, types, shapes)?,
        // A function pointer handed back -- `lua_atpanic` returns the previous
        // handler -- is an address FOL holds and hands on, never calls. Only as
        // a result: `project_type` still refuses one as a parameter, because
        // handing the provider an address it cannot spell would need a cast
        // this tree does not make.
        None if matches!(
            resolve_alias(function.return_type(), &shapes.aliases).kind(),
            RustTypeKind::FunctionPointer { .. }
        ) =>
        {
            let token = opaque_token(types, true);
            types.intern(token)
        }
        None => project_type(
            &symbol,
            function.return_type(),
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            false,
        )?,
    };
    let result_is_function_pointer = matches!(
        resolve_alias(function.return_type(), &shapes.aliases).kind(),
        RustTypeKind::FunctionPointer { .. }
    );
    // A nulled slot must be a pointer: nothing else has a null the provider
    // would recognise, and a declaration C contradicts is refused rather than
    // silently believed.
    for name in &annotation.pass_null {
        let found = function.parameters().iter().enumerate().find(|(index, p)| {
            p.source_name()
                .map(|source| source.original == *name)
                .unwrap_or_else(|| format!("arg{index}") == *name)
        });
        let is_pointer = found.is_some_and(|(_, p)| {
            matches!(
                resolve_alias(p.ty(), &shapes.aliases).kind(),
                RustTypeKind::Pointer(_) | RustTypeKind::FunctionPointer { .. }
            )
        });
        if !is_pointer {
            return Err(ImportRejection::UnnullablePassNull {
                symbol: symbol.to_string(),
                parameter: name.clone(),
            });
        }
    }
    let mut parameters = Vec::new();
    let default_contract = fol_abi::PointerContract::default();
    for (index, parameter) in function.parameters().iter().enumerate() {
        // A C parameter may be unnamed; the position is the only stable
        // identity then, and the overlay has to be able to name it. Computed
        // before projection because the overlay's pointer contract is keyed by
        // this same name.
        let name = parameter
            .source_name()
            .map(|name| name.original.clone())
            .unwrap_or_else(|| format!("arg{index}"));
        if table
            .as_ref()
            .is_some_and(|(table_index, _)| *table_index == index)
        {
            let names = &annotation
                .callback
                .as_ref()
                .expect("a table is refused without callbacks")
                .parameters;
            for (callback, position) in names.iter().zip(&callbacks) {
                parameters.push(AbiParameter {
                    name: callback.clone(),
                    type_id: position.type_id,
                    direction: AbiDirection::In,
                });
            }
            continue;
        }
        let type_id = match handle_positions.parameter.as_ref() {
            Some((position, domain)) if *position == index => {
                let handle = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                // The address of the consumed handle: FOL hands over the handle,
                // the adapter hands C the address of a slot holding it.
                if handle_positions.by_address {
                    types.intern(AbiType::Pointer {
                        target: handle,
                        mutability: fol_abi::AbiMutability::Mutable,
                        nullability: fol_abi::AbiNullability::NonNull,
                        ownership: fol_abi::AbiOwnership::Transferred,
                        escape: fol_abi::AbiEscape::CallScoped,
                        destructor: None,
                    })
                } else {
                    handle
                }
            }
            // A handle this routine is handed but does not own. Which domain it
            // is comes from the header rather than the overlay: the pointee is
            // the same record that domain's own destroy takes.
            _ if annotation.handle_borrows.contains(&name) => {
                let explicit = annotation
                    .handle_borrow_domains
                    .get(&name)
                    .map(String::as_str);
                let domain =
                    borrowed_handle_domain(&symbol, &name, parameter.ty(), explicit, shapes)?;
                types.intern(AbiType::OpaqueHandle { name: domain })
            }
            // The out-parameter keeps its pointer layer, because that is what
            // the status convention writes through and what
            // `verify_status_mapping` requires. Only the pointee changes: an
            // opaque record FOL cannot read becomes the domain's handle.
            _ if handle_positions
                .out_parameter
                .as_ref()
                .is_some_and(|(position, _)| *position == index) =>
            {
                let (_, domain) = handle_positions.out_parameter.as_ref().expect("checked");
                let handle = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                types.intern(AbiType::Pointer {
                    target: handle,
                    mutability: fol_abi::AbiMutability::Mutable,
                    nullability: fol_abi::AbiNullability::NonNull,
                    ownership: fol_abi::AbiOwnership::Borrowed,
                    escape: fol_abi::AbiEscape::CallScoped,
                    destructor: None,
                })
            }
            _ if callbacks.iter().any(|c| c.parameter == index) => {
                callbacks
                    .iter()
                    .find(|c| c.parameter == index)
                    .expect("checked")
                    .type_id
            }
            _ if annotation
                .upcasts
                .iter()
                .any(|upcast| upcast.parameter == name) =>
            {
                let upcast = annotation
                    .upcasts
                    .iter()
                    .find(|upcast| upcast.parameter == name)
                    .expect("checked");
                upcast_parameter(
                    &symbol,
                    &name,
                    parameter.ty(),
                    &upcast.derived,
                    types,
                    shapes,
                )?
            }
            _ if written
                .as_ref()
                .is_some_and(|written| written.parameter == index) =>
            {
                written.as_ref().expect("checked").type_id
            }
            _ if buffers.iter().any(|b| b.parameter == index) => {
                buffers
                    .iter()
                    .find(|b| b.parameter == index)
                    .expect("checked")
                    .type_id
            }
            // A nulled function pointer. Its signature is never called, so
            // it is not projected; what the adapter needs to know is that the
            // provider's null for this slot is `None`, not a null address.
            _ if annotation.pass_null.contains(&name)
                && matches!(
                    resolve_alias(parameter.ty(), &shapes.aliases).kind(),
                    RustTypeKind::FunctionPointer { .. }
                ) =>
            {
                let void = types.intern(AbiType::Void);
                types.intern(AbiType::Callback {
                    parameters: Vec::new(),
                    result: void,
                    context: fol_abi::CallbackContextSlot::Absent,
                    keeper_record: None,
                })
            }
            // A nulled opaque handle -- `EVP_DigestInit_ex(ctx, md, NULL)`
            // leaves the ENGINE slot null. The pointee is a declared domain's
            // record, so the slot is that domain's handle; the adapter passes
            // null for it, so its type only has to be nameable.
            _ if annotation.pass_null.contains(&name)
                && pass_null_handle_domain(parameter.ty(), shapes).is_some() =>
            {
                let domain = pass_null_handle_domain(parameter.ty(), shapes).expect("checked");
                types.intern(AbiType::OpaqueHandle { name: domain })
            }
            _ if annotation.pass_null.contains(&name) => {
                match project_type(
                    &symbol,
                    parameter.ty(),
                    types,
                    shapes,
                    annotation.pointers.get(&name).unwrap_or(&default_contract),
                    false,
                ) {
                    Ok(id) => id,
                    Err(_) => {
                        let mutable = !matches!(
                            resolve_alias(parameter.ty(), &shapes.aliases).kind(),
                            RustTypeKind::Pointer(target) if target.qualifiers().is_const
                        );
                        let token = opaque_token(types, mutable);
                        types.intern(token)
                    }
                }
            }
            // A declared C string. Checked here rather than projected as an
            // ordinary pointer, because a pointer is what the projection would
            // produce and a pointer is what FOL cannot surface.
            _ if annotation.out_string
                && matches!(
                    &annotation.error,
                    fol_abi::ImportErrorConvention::Status { out_parameter, .. } if out_parameter == &name
                ) =>
            {
                out_string_parameter(&symbol, &name, parameter.ty(), shapes, types)?
            }
            _ if annotation.strings.contains(&name) => {
                string_parameter(&symbol, &name, parameter.ty(), shapes, types)?
            }
            _ if annotation.bytes.contains(&name) => raw_bytes_parameter(
                &symbol,
                &name,
                parameter.ty(),
                annotation.pointers.get(&name).unwrap_or(&default_contract),
                shapes,
                types,
            )?,
            _ if annotation.slices.contains(&name) => raw_slice_parameter(
                &symbol,
                &name,
                parameter.ty(),
                annotation.pointers.get(&name).unwrap_or(&default_contract),
                shapes,
                types,
            )?,
            _ if annotation.offset_ptrs.contains(&name) => {
                offset_pointer_parameter(&symbol, &name, parameter.ty(), shapes, types)?
            }
            _ if string_lists.iter().any(|sl| sl.parameter == index) => {
                string_lists
                    .iter()
                    .find(|sl| sl.parameter == index)
                    .expect("checked")
                    .type_id
            }
            _ => project_type(
                &symbol,
                parameter.ty(),
                types,
                shapes,
                annotation.pointers.get(&name).unwrap_or(&default_contract),
                false,
            )?,
        };
        let direction = direction_for(
            &symbol,
            &name,
            parameter.ty(),
            annotation.pointers.get(&name).unwrap_or(&default_contract),
        )?;
        parameters.push(AbiParameter {
            name,
            type_id,
            direction,
        });
    }

    // Every field of a callback table, in declaration order: a named callback,
    // or a scalar the adapter zeroes. Anything else has no value FOL could
    // choose for it, so the table is refused.
    let callback_table = match &table {
        Some((table_index, record)) => {
            let names = &annotation
                .callback
                .as_ref()
                .expect("a table is refused without callbacks")
                .parameters;
            let mut fields = Vec::new();
            for field in record.fields() {
                let source = field.source_name().map(|name| name.original.clone());
                let callback = source
                    .as_ref()
                    .and_then(|source| names.iter().position(|name| name == source));
                let type_id = match callback {
                    Some(position) => callbacks[position].type_id,
                    None => {
                        project_type(&symbol, field.ty(), types, shapes, &default_contract, false)
                            .ok()
                            .filter(|id| matches!(types.get(*id), Some(AbiType::Scalar(_))))
                            .ok_or_else(|| ImportRejection::UnsupportedDeclaration {
                                symbol: symbol.clone(),
                                detail: format!(
                            "callback table field '{}' is neither a named callback nor a scalar \
                             FOL can zero",
                            source.clone().unwrap_or_default()
                        ),
                            })?
                    }
                };
                fields.push(fol_abi::CallbackTableField {
                    field: field.rust_name().as_str().to_string(),
                    callback: callback.map(|position| names[position].clone()),
                    type_id,
                });
            }
            Some(fol_abi::CallbackTable {
                parameter: function.parameters()[*table_index]
                    .source_name()
                    .map(|name| name.original.clone())
                    .unwrap_or_default(),
                record: record.rust_name().as_str().to_string(),
                fields,
            })
        }
        None => None,
    };

    verify_status_mapping(annotation, &parameters, result, types)?;
    verify_effects(annotation, model)?;
    verify_nullable_result(annotation, &parameters, result, types)?;

    // What a record keeps is released through a record: the named parameter
    // must be one this routine is lent, by address.
    if let Some(released) = &annotation.releases_kept {
        let parameter = parameters
            .iter()
            .find(|parameter| &parameter.name == released)
            .ok_or_else(|| ImportRejection::UnknownCallbackParameter {
                symbol: symbol.clone(),
                parameter: released.clone(),
                role: "released keeper",
            })?;
        let is_record = matches!(
            types.get(parameter.type_id),
            Some(AbiType::Pointer { target, .. })
                if matches!(types.get(*target), Some(AbiType::Record { .. }))
        );
        let is_handle = matches!(
            types.get(parameter.type_id),
            Some(AbiType::OpaqueHandle { .. })
        );
        if !is_record && !is_handle {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.clone(),
                detail: format!(
                    "'{released}' is named by 'releases_kept', but it is not a record or handle \
                     parameter this routine receives"
                ),
            });
        }
    }

    Ok(ImportedRoutine {
        symbol,
        fol_name: annotation.fol_name.clone(),
        context_setter_for: None,
        result_is_function_pointer,
        releases_kept: annotation.releases_kept.clone(),
        field_read: None,
        written: annotation.written.clone(),
        callback_table,
        upcasts: annotation
            .upcasts
            .iter()
            .map(|upcast| upcast.parameter.clone())
            .collect(),
        convention: AbiCallingConvention::C,
        parameters,
        result,
        error: annotation.error.clone(),
        effects: annotation.effects,
        handle: annotation.handle.clone(),
        callback: annotation.callback.clone().map(|mut use_| {
            use_.context_setter = callbacks
                .first()
                .and_then(|positions| positions.context_setter.clone());
            use_
        }),
        buffers: annotation.buffers.clone(),
        handle_borrows: annotation.handle_borrows.clone(),
        pass_null: annotation.pass_null.clone(),
        strings: annotation.strings.clone(),
        string_lists: annotation.string_lists.clone(),
        loader: annotation.loader.clone(),
        nullable_result: annotation.nullable_result,
        borrowed_array_length: annotation.borrowed_array_length.clone(),
        out_string: annotation.out_string,
        owned_buffer: annotation.owned_buffer.clone(),
        owned_destroy: annotation
            .owned_buffer
            .as_ref()
            .and_then(|use_| overlay.buffer(&use_.domain))
            .map(|domain| domain.destroy.clone()),
        origin: origin_for(function, source),
    })
}

/// Where a routine's callback sits, and what its FOL-visible type is.
struct CallbackPositions {
    /// The index of the function-pointer parameter.
    parameter: usize,
    /// The interned `AbiType::Callback`.
    type_id: AbiTypeId,
    /// The keeper domain's context setter, by FOL name, when the kept closure
    /// is found through the user data that routine installs.
    context_setter: Option<String>,
}

/// Validate the canonical callback shape and intern the callback type.
///
/// V4 imports exactly one shape: a function pointer whose own first parameter
/// is the `void *` context, plus a separate `void *` parameter carrying that
/// context. Every other arrangement is refused rather than guessed at, because
/// guessing which argument is the context is how a provider gets handed an
/// address that is not one.
/// Every callback the overlay names, each validated against its own
/// signature; the context, keeper, and setter are shared by all of them.
fn callback_positions(
    symbol: &str,
    function: &RustFunction,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<Vec<CallbackPositions>, ImportRejection> {
    let Some(use_) = &annotation.callback else {
        return Ok(Vec::new());
    };
    let table = annotation
        .callback_table
        .as_deref()
        .map(|table| callback_table_record(symbol, function, table, shapes))
        .transpose()?;
    use_.parameters
        .iter()
        .map(|parameter_name| {
            let table_field = match &table {
                Some((index, record)) => Some((
                    *index,
                    record
                        .fields()
                        .iter()
                        .find(|field| {
                            field
                                .source_name()
                                .is_some_and(|name| name.original == *parameter_name)
                        })
                        .map(|field| field.ty())
                        .ok_or_else(|| ImportRejection::UnknownCallbackParameter {
                            symbol: symbol.to_string(),
                            parameter: parameter_name.clone(),
                            role: "callback table field",
                        })?,
                )),
                None => None,
            };
            callback_position_for(
                symbol,
                function,
                use_,
                annotation,
                overlay,
                types,
                shapes,
                parameter_name,
                table_field,
            )
        })
        .collect()
}

/// The parameter holding a callback table, and the struct it points at.
fn callback_table_record<'a>(
    symbol: &str,
    function: &RustFunction,
    table: &str,
    shapes: &Shapes<'a>,
) -> Result<(usize, &'a gerc::RustRecord), ImportRejection> {
    let index = function
        .parameters()
        .iter()
        .position(|parameter| {
            parameter
                .source_name()
                .is_some_and(|name| name.original == table)
        })
        .ok_or_else(|| ImportRejection::UnknownCallbackParameter {
            symbol: symbol.to_string(),
            parameter: table.to_string(),
            role: "callback table",
        })?;
    let record = match resolve_alias(function.parameters()[index].ty(), &shapes.aliases).kind() {
        RustTypeKind::Pointer(target) => match resolve_alias(target, &shapes.aliases).kind() {
            RustTypeKind::Named { declaration, .. } => shapes.records.get(declaration).copied(),
            _ => None,
        },
        _ => None,
    }
    .filter(|record| record.kind() == gerc::RustRecordKind::Struct)
    .ok_or_else(|| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail: format!(
            "'{table}' is named by 'callback_table', but it is not a pointer to a struct"
        ),
    })?;
    Ok((index, record))
}

/// One callback's position and type.
#[allow(clippy::too_many_arguments)]
fn callback_position_for(
    symbol: &str,
    function: &RustFunction,
    use_: &fol_abi::CallbackUse,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    parameter_name: &str,
    table_field: Option<(usize, &RustType)>,
) -> Result<CallbackPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        function
            .parameters()
            .iter()
            .enumerate()
            .position(|(index, parameter)| {
                parameter
                    .source_name()
                    .map(|name| name.original == wanted)
                    .unwrap_or_else(|| format!("arg{index}") == wanted)
            })
    };
    // A callback held in a table's field stands in the table's position, and
    // its type is the field's.
    let parameter = match table_field {
        Some((table, _)) => table,
        None => named(parameter_name).ok_or_else(|| ImportRejection::UnknownCallbackParameter {
            symbol: symbol.to_string(),
            parameter: parameter_name.to_string(),
            role: "function pointer",
        })?,
    };
    let context =
        match &use_.context {
            Some(fol_abi::CallbackContext::Parameter(name)) => Some(named(name).ok_or_else(
                || ImportRejection::UnknownCallbackParameter {
                    symbol: symbol.to_string(),
                    parameter: name.clone(),
                    role: "context",
                },
            )?),
            Some(fol_abi::CallbackContext::Keeper) | None => None,
        };
    let by_keeper = matches!(&use_.context, Some(fol_abi::CallbackContext::Keeper));

    // Both halves are read through their aliases first. A real header almost
    // always names its callback type -- `typedef int (*F)(void *, int)` -- and
    // asking whether a `Named` type is a function pointer answers no for every
    // one of them. The scalar path already resolves; this one did not, so the
    // shape a provider actually ships was refused as "not a function pointer".
    let callback_type = resolve_alias(
        table_field.map_or(function.parameters()[parameter].ty(), |(_, field)| field),
        &shapes.aliases,
    );

    // A keeper may also be storage the caller owns: libuv's `uv_timer_t`, a
    // record FOL allocates and lends by address. While it is lent its address
    // is as stable as a handle's, and it is the key the closure is kept under.
    let keeper_record = use_.kept_by.as_deref().and_then(named).and_then(|keeper| {
        let RustTypeKind::Pointer(target) =
            resolve_alias(function.parameters()[keeper].ty(), &shapes.aliases).kind()
        else {
            return None;
        };
        let RustTypeKind::Named { declaration, .. } = resolve_alias(target, &shapes.aliases).kind()
        else {
            return None;
        };
        let record = shapes.records.get(declaration)?;
        (record.kind() == gerc::RustRecordKind::Struct)
            .then(|| record.rust_name().as_str().to_owned())
    });

    // A kept closure is found through the context and released with its
    // keeper, so both must exist: a context the provider hands back, and a
    // handle this routine is lent whose destroy bounds the closure's life, or
    // a record the caller owns.
    if let Some(keeper) = &use_.kept_by {
        if use_.context.is_none() {
            return Err(ImportRejection::KeptCallbackWithoutContext {
                symbol: symbol.to_string(),
                parameter: parameter_name.to_string(),
            });
        }
        let return_keeper = keeper == "return"
            && annotation
                .handle
                .as_ref()
                .is_some_and(|handle| handle.role == fol_abi::HandleRole::Produces);
        if !return_keeper
            && (named(keeper).is_none()
                || (!annotation.handle_borrows.contains(keeper) && keeper_record.is_none()))
        {
            return Err(ImportRejection::KeptCallbackKeeperNotHandle {
                symbol: symbol.to_string(),
                parameter: keeper.clone(),
            });
        }
    }
    // Found by its keeper: only a kept closure has a keeper to be found by.
    if by_keeper && use_.kept_by.is_none() {
        return Err(ImportRejection::KeptCallbackKeeperNotHandle {
            symbol: symbol.to_string(),
            parameter: parameter_name.to_string(),
        });
    }

    // The context must be a pointer FOL can hand an arbitrary address through.
    if let Some(context) = context {
        let context_type = resolve_alias(function.parameters()[context].ty(), &shapes.aliases);
        if !matches!(context_type.kind(), RustTypeKind::Pointer(_)) {
            return Err(ImportRejection::CallbackShapeMismatch {
                symbol: symbol.to_string(),
                parameter: match &use_.context {
                    Some(fol_abi::CallbackContext::Parameter(name)) => name.clone(),
                    _ => String::new(),
                },
                expected: "a pointer",
            });
        }
    }

    let RustTypeKind::FunctionPointer {
        abi,
        parameters: signature,
        return_type,
        variadic,
    } = callback_type.kind()
    else {
        return Err(ImportRejection::CallbackShapeMismatch {
            symbol: symbol.to_string(),
            parameter: parameter_name.to_string(),
            expected: "a function pointer",
        });
    };

    if *variadic {
        return Err(ImportRejection::UnsupportedCallbackSignature {
            symbol: symbol.to_string(),
            parameter: parameter_name.to_string(),
            detail: "it is variadic, and FOL has no call form that supplies a variadic list"
                .to_string(),
        });
    }
    if *abi != RustAbi::C {
        return Err(ImportRejection::UnsupportedCallbackSignature {
            symbol: symbol.to_string(),
            parameter: parameter_name.to_string(),
            detail: format!("its calling convention is {abi:?}, and only C is imported"),
        });
    }
    // With a context, the function pointer hands it back as the parameter of
    // the context argument's own type, first (expat, SQLite) or last (libgit2,
    // curl). When both ends have that type -- GLib's `GFunc(gpointer data,
    // gpointer user_data)` -- the type cannot say which, so the overlay must:
    // `callback_context_slot`. Any other position is refused -- guessing it is
    // how a closure gets handed the wrong address -- and so is a first
    // parameter that is merely *a* pointer: `git_reference_foreach_cb(
    // git_reference *, void *payload)` is not a context-first shape. Without a
    // context, every parameter belongs to the FOL closure.
    let slot = match context {
        None => fol_abi::CallbackContextSlot::Absent,
        Some(context) => {
            let wanted = resolve_alias(function.parameters()[context].ty(), &shapes.aliases);
            let is_context = |argument: Option<&RustType>| {
                argument.is_some_and(|argument| same_pointee(argument, wanted, &shapes.aliases))
            };
            let first = is_context(signature.first());
            let last = signature.len() > 1 && is_context(signature.last());
            match (use_.context_slot, first, last) {
                (Some(fol_abi::CallbackContextSlot::First), true, _) => {
                    fol_abi::CallbackContextSlot::First
                }
                (Some(fol_abi::CallbackContextSlot::Last), _, true) => {
                    fol_abi::CallbackContextSlot::Last
                }
                (Some(declared), _, _) => {
                    return Err(ImportRejection::CallbackContextSlotMismatch {
                        symbol: symbol.to_string(),
                        parameter: parameter_name.to_string(),
                        slot: match declared {
                            fol_abi::CallbackContextSlot::Last => "last",
                            _ => "first",
                        },
                    });
                }
                (None, true, true) => {
                    return Err(ImportRejection::CallbackContextAmbiguous {
                        symbol: symbol.to_string(),
                        parameter: parameter_name.to_string(),
                    });
                }
                (None, true, false) => fol_abi::CallbackContextSlot::First,
                (None, false, true) => fol_abi::CallbackContextSlot::Last,
                (None, false, false) => {
                    return Err(ImportRejection::CallbackContextPosition {
                        symbol: symbol.to_string(),
                        parameter: parameter_name.to_string(),
                    });
                }
            }
        }
    };
    // Found by its keeper: the callback's first parameter is the keeper's
    // own handle, which is the same pointee the keeper parameter has. It is
    // not hidden -- the closure receives it, as `lua_CFunction` receives its
    // state -- so it is projected below like any other parameter.
    // Or the keeper's user data: the callback's first parameter is a `void *`
    // the provider fills from a slot another routine installs -- expat's
    // `XML_SetUserData` -- and the keeper's domain names that routine. FOL
    // owns the slot and installs the keeper's address there, so the first
    // parameter is hidden from the closure exactly as a context is.
    let mut context_setter = None;
    let mut record_keeper = false;
    if by_keeper {
        let keeper_name = use_.kept_by.as_deref().expect("checked above");
        let keeper = named(keeper_name).expect("checked above");
        let keeper_type = resolve_alias(function.parameters()[keeper].ty(), &shapes.aliases);
        let first = signature
            .first()
            .map(|first| resolve_alias(first, &shapes.aliases));
        let same_pointee = match (first.as_ref().map(|first| first.kind()), keeper_type.kind()) {
            (Some(RustTypeKind::Pointer(first)), RustTypeKind::Pointer(keeper)) => {
                resolve_alias(first, &shapes.aliases) == resolve_alias(keeper, &shapes.aliases)
            }
            _ => false,
        };
        let user_data = keeper_record.is_none()
            && matches!(
                first.as_ref().map(|first| first.kind()),
                Some(RustTypeKind::Pointer(target))
                    if matches!(resolve_alias(target, &shapes.aliases).kind(), RustTypeKind::Void)
            );
        // A record keeper handed back first is the key and nothing the closure
        // needs -- it already holds whatever it captured -- so it is hidden.
        record_keeper = keeper_record.is_some() && same_pointee;
        if user_data {
            let explicit = annotation
                .handle_borrow_domains
                .get(keeper_name)
                .map(String::as_str);
            let domain = borrowed_handle_domain(
                symbol,
                keeper_name,
                function.parameters()[keeper].ty(),
                explicit,
                shapes,
            )?;
            context_setter = overlay
                .handle(&domain)
                .and_then(|domain| domain.context_setter.as_deref())
                .and_then(|setter| overlay.routine(setter))
                .map(|setter| setter.fol_name.clone());
        }
        if !same_pointee && context_setter.is_none() {
            return Err(ImportRejection::KeeperContextNotFirst {
                symbol: symbol.to_string(),
                parameter: parameter_name.to_string(),
            });
        }
    }

    // Everything but the context is what a FOL routine value receives. A
    // keeper's installed user data arrives first, exactly as a context does.
    let slot = match slot {
        fol_abi::CallbackContextSlot::Absent if context_setter.is_some() || record_keeper => {
            fol_abi::CallbackContextSlot::First
        }
        slot => slot,
    };
    let hidden = match slot {
        fol_abi::CallbackContextSlot::Absent => None,
        fol_abi::CallbackContextSlot::First => Some(0),
        fol_abi::CallbackContextSlot::Last => signature.len().checked_sub(1),
    };
    for position in &use_.strings {
        // A position another of this routine's callbacks has and this one
        // lacks is not this callback's to refuse.
        if signature.get(*position).is_none() {
            continue;
        }
        // A declared text position must exist, be visible, and be `const
        // char *`: the closure is handed a copy, and only text has one.
        let is_text = signature.get(*position).is_some_and(|argument| {
            matches!(
                resolve_alias(argument, &shapes.aliases).kind(),
                RustTypeKind::Pointer(target)
                    if target.qualifiers().is_const
                        && matches!(
                            resolve_alias(target, &shapes.aliases).kind(),
                            RustTypeKind::Scalar(
                                RustScalar::CChar { .. }
                                    | RustScalar::CSignedChar { .. }
                                    | RustScalar::CUnsignedChar { .. }
                            )
                        )
            )
        });
        if !is_text || hidden == Some(*position) {
            return Err(ImportRejection::CallbackStringNotText {
                symbol: symbol.to_string(),
                position: *position,
            });
        }
    }
    for position in &use_.string_lists {
        if signature.get(*position).is_none() {
            continue;
        }
        // A list of text is a pointer to `const char *`; the terminator is a
        // convention the overlay vouches for, not something the type shows.
        let is_list = signature.get(*position).is_some_and(|argument| {
            matches!(
                resolve_alias(argument, &shapes.aliases).kind(),
                RustTypeKind::Pointer(element)
                    if !element.qualifiers().is_const
                        && matches!(
                        resolve_alias(element, &shapes.aliases).kind(),
                        RustTypeKind::Pointer(target)
                            if target.qualifiers().is_const
                                && matches!(
                                    resolve_alias(target, &shapes.aliases).kind(),
                                    RustTypeKind::Scalar(
                                        RustScalar::CChar { .. }
                                            | RustScalar::CSignedChar { .. }
                                            | RustScalar::CUnsignedChar { .. }
                                    )
                                )
                    )
            )
        });
        if !is_list || hidden == Some(*position) {
            return Err(ImportRejection::CallbackStringListNotText {
                symbol: symbol.to_string(),
                position: *position,
            });
        }
    }
    let mut projected = Vec::new();
    for (position, argument) in signature.iter().enumerate() {
        if hidden == Some(position) {
            continue;
        }
        if use_.strings.contains(&position) {
            projected.push(types.intern(AbiType::CopiedString));
            continue;
        }
        if use_.string_lists.contains(&position) {
            projected.push(types.intern(AbiType::CopiedStringList));
            continue;
        }
        projected.push(callback_type_at(symbol, argument, types, shapes)?);
    }
    let result = callback_type_at(symbol, return_type, types, shapes)?;
    let type_id = types.intern(AbiType::Callback {
        parameters: projected,
        result,
        context: slot,
        keeper_record: keeper_record.filter(|_| record_keeper),
    });
    Ok(CallbackPositions {
        parameter,
        type_id,
        context_setter,
    })
}

/// Which of a routine's positions carry the handle.
#[derive(Default)]
struct HandlePositions {
    /// The domain, when the C result is the handle.
    result: Option<String>,
    /// The parameter index and domain, when a parameter is the handle.
    parameter: Option<(usize, String)>,
    /// The parameter index and domain, when the handle is *written through* a
    /// `T **` out-parameter and the C result is a status code.
    out_parameter: Option<(usize, String)>,
    /// The consumed handle is passed by its address -- `avcodec_free_context(
    /// AVCodecContext **)` frees the handle and nulls the caller's slot.
    by_address: bool,
}

/// Decide which position is the handle, or say why it is not decidable.
///
/// Getting this wrong means calling a destroy on the wrong address, so it is
/// never resolved by position: a producer's handle is its result, and a
/// borrower's or consumer's is its *single* pointer parameter. Anything else
/// is refused.
fn handle_positions(
    symbol: &str,
    function: &RustFunction,
    annotation: &fol_abi::RoutineAnnotation,
    shapes: &Shapes<'_>,
) -> Result<HandlePositions, ImportRejection> {
    let Some(use_) = &annotation.handle else {
        return Ok(HandlePositions::default());
    };

    if use_.role == fol_abi::HandleRole::Produces {
        // A producer that returns a status hands the handle back through the
        // out-parameter the status convention already names. `sqlite3_open` is
        // the canonical shape, and so is every `thing_create(&out)` in C.
        //
        // No new overlay key: `error = "status"` must name its `out`
        // parameter anyway, and a second spelling of the same fact is a second
        // thing that can disagree.
        if let fol_abi::ImportErrorConvention::Status { out_parameter, .. } = &annotation.error {
            let found = function
                .parameters()
                .iter()
                .enumerate()
                .find(|(index, parameter)| {
                    parameter
                        .source_name()
                        .map(|name| name.original == *out_parameter)
                        .unwrap_or_else(|| format!("arg{index}") == *out_parameter)
                });
            let Some((index, parameter)) = found else {
                return Err(ImportRejection::UnknownOutParameter {
                    symbol: symbol.to_string(),
                    parameter: out_parameter.clone(),
                });
            };
            // `T **` and nothing else. A single pointer would make the handle
            // the address itself, which is the borrow shape, and the release
            // this domain owes would be owed on the wrong address.
            // Through aliases at both layers: `XML_Parser` is
            // `struct XML_ParserStruct *`, so a `T **` may be spelled with the
            // pointer on either side of the typedef, or on neither.
            let doubly = match resolve_alias(parameter.ty(), &shapes.aliases).kind() {
                RustTypeKind::Pointer(target) => matches!(
                    resolve_alias(target, &shapes.aliases).kind(),
                    RustTypeKind::Pointer(_)
                ),
                _ => false,
            };
            if !doubly {
                return Err(ImportRejection::HandleOutIsNotAPointerToPointer {
                    symbol: symbol.to_string(),
                    domain: use_.domain.clone(),
                    parameter: out_parameter.clone(),
                    found: format!("{:?}", parameter.ty().kind()),
                });
            }
            return Ok(HandlePositions {
                out_parameter: Some((index, use_.domain.clone())),
                ..HandlePositions::default()
            });
        }
        if !matches!(
            resolve_alias(function.return_type(), &shapes.aliases).kind(),
            RustTypeKind::Pointer(_)
        ) {
            return Err(ImportRejection::HandleResultIsNotAPointer {
                symbol: symbol.to_string(),
                domain: use_.domain.clone(),
                found: format!("{:?}", function.return_type().kind()),
            });
        }
        return Ok(HandlePositions {
            result: Some(use_.domain.clone()),
            ..HandlePositions::default()
        });
    }

    // Only the pointers the overlay has *not* accounted for: the handle is the
    // one pointer nothing else claims, and counting a declared string or a
    // nulled slot made routines ambiguous about a fact that was never in doubt.
    let pointers: Vec<usize> = function
        .parameters()
        .iter()
        .enumerate()
        .filter(|(index, parameter)| {
            let named = parameter
                .source_name()
                .map(|name| name.original.clone())
                .unwrap_or_else(|| format!("arg{index}"));
            matches!(
                resolve_alias(parameter.ty(), &shapes.aliases).kind(),
                RustTypeKind::Pointer(_)
            ) && !overlay_claims_parameter(annotation, &named)
        })
        .map(|(index, _)| index)
        .collect();
    let [index] = pointers[..] else {
        return Err(ImportRejection::AmbiguousHandleParameter {
            symbol: symbol.to_string(),
            domain: use_.domain.clone(),
            found: pointers.len(),
        });
    };
    // A `T **` is the handle's address, not the handle. A consumer taking it
    // frees the handle and nulls the slot, which the adapter provides; a
    // borrower taking it could replace the handle behind FOL's back.
    let by_address = matches!(
        resolve_alias(function.parameters()[index].ty(), &shapes.aliases).kind(),
        RustTypeKind::Pointer(target)
            if matches!(resolve_alias(target, &shapes.aliases).kind(), RustTypeKind::Pointer(_))
    );
    if by_address && use_.role != fol_abi::HandleRole::Consumes {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: format!(
                "borrows handle domain '{}' through a pointer to it; only a routine that \
                 consumes the handle may take its address",
                use_.domain
            ),
        });
    }
    Ok(HandlePositions {
        result: None,
        parameter: Some((index, use_.domain.clone())),
        out_parameter: None,
        by_address,
    })
}

/// A `const` pointer is an input; a writable one may be written through.
///
/// This is a default, not a promise: the overlay's status mapping is what
/// actually makes a parameter an out-parameter, and it is checked separately.
/// One parameter's direction: what the overlay declared, or what constness
/// suggests when it declared nothing.
///
/// Constness is a poor witness. `void *base` in `qsort` is read and written,
/// `char *dst` in `strcpy` is only written, and a mutable pointer a provider
/// happens never to write is indistinguishable from either. The inference
/// stays as the default because most parameters are unremarkable, but a
/// declaration overrides it -- and a declaration C contradicts is refused
/// rather than silently believed.
fn direction_for(
    symbol: &str,
    name: &str,
    ty: &RustType,
    contract: &fol_abi::PointerContract,
) -> Result<AbiDirection, ImportRejection> {
    let Some(declared) = contract.direction else {
        return Ok(match ty.kind() {
            RustTypeKind::Pointer(target) if !target.qualifiers().is_const => AbiDirection::Out,
            _ => AbiDirection::In,
        });
    };
    let RustTypeKind::Pointer(target) = ty.kind() else {
        // A by-value parameter is read and nothing else; there is no second
        // reading for a direction to select between.
        return Err(ImportRejection::ContradictoryDirection {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            declared: declared.as_str(),
            detail: "only a pointer parameter has a direction",
        });
    };
    if declared != AbiDirection::In && target.qualifiers().is_const {
        return Err(ImportRejection::ContradictoryDirection {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            declared: declared.as_str(),
            detail: "C declares its pointee const, so the provider cannot write through it",
        });
    }
    Ok(declared)
}

/// Whether the overlay has already said what a parameter is.
///
/// The handle is resolved as "the one pointer parameter", and that rule is
/// only sound over the pointers nothing else has claimed. `lua_pushstring`
/// takes the state and a string; `lua_tolstring` takes the state, an index and
/// a length slot it is told to leave null. Neither is ambiguous about which
/// pointer is the handle -- the overlay named the others -- and counting them
/// anyway refused both.
fn overlay_claims_parameter(annotation: &fol_abi::RoutineAnnotation, name: &str) -> bool {
    annotation.handle_borrows.contains(name)
        || annotation.pass_null.contains(name)
        || annotation.strings.contains(name)
        || annotation.bytes.contains(name)
        || annotation.slices.contains(name)
        || annotation.offset_ptrs.contains(name)
        || annotation.borrowed_array_length.as_deref() == Some(name)
        || annotation
            .string_lists
            .iter()
            .any(|use_| use_.parameter == name || use_.length.as_deref() == Some(name))
        || annotation
            .buffers
            .iter()
            .any(|use_| use_.parameter == name || use_.length == name)
        || annotation.callback.as_ref().is_some_and(|use_| {
            use_.parameters.iter().any(|parameter| parameter == name)
                || matches!(
                    &use_.context,
                    Some(fol_abi::CallbackContext::Parameter(context)) if context == name
                )
        })
        || annotation
            .owned_buffer
            .as_ref()
            .is_some_and(|use_| use_.length == name || use_.capacity.as_deref() == Some(name))
        || annotation
            .written
            .as_ref()
            .is_some_and(|use_| use_.parameter == name || use_.length == name)
        || matches!(
            &annotation.error,
            fol_abi::ImportErrorConvention::Status { out_parameter, .. } if out_parameter == name
        )
}

/// A parameter the overlay declared a NUL-terminated C string.
///
/// The declaration is the whole of it: `const char *` is how C spells text and
/// equally how it spells a pointer to one byte, so nothing measured can tell
/// them apart. What is checked here is that the declaration is not absurd --
/// the parameter has to be a pointer to a character-sized scalar.
fn string_parameter(
    symbol: &str,
    name: &str,
    ty: &RustType,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<fol_abi::AbiTypeId, ImportRejection> {
    let ty = resolve_alias(ty, &shapes.aliases);
    let RustTypeKind::Pointer(target) = ty.kind() else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer, so it can carry a string",
        });
    };
    let element = project_type(
        symbol,
        target,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width)))
            if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a character-sized scalar",
        });
    }
    Ok(types.intern(AbiType::CString {
        mutability: if rust_type_is_const(target, &shapes.aliases) {
            fol_abi::AbiMutability::Const
        } else {
            fol_abi::AbiMutability::Mutable
        },
    }))
}

fn raw_bytes_parameter(
    symbol: &str,
    name: &str,
    ty: &RustType,
    contract: &fol_abi::PointerContract,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<fol_abi::AbiTypeId, ImportRejection> {
    let ty = resolve_alias(ty, &shapes.aliases);
    let RustTypeKind::Pointer(target) = ty.kind() else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to void or bytes",
        });
    };
    let is_valid_target = if matches!(
        resolve_alias(target, &shapes.aliases).kind(),
        RustTypeKind::Void
    ) {
        true
    } else {
        let element = project_type(
            symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        matches!(
            types.get(element),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
        )
    };
    if !is_valid_target {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to void or an 8-bit integer",
        });
    }
    let target_is_const = rust_type_is_const(target, &shapes.aliases);
    let mutability = match contract.direction {
        Some(AbiDirection::In) => fol_abi::AbiMutability::Const,
        Some(AbiDirection::Out | AbiDirection::InOut) if !target_is_const => {
            fol_abi::AbiMutability::Mutable
        }
        _ if target_is_const => fol_abi::AbiMutability::Const,
        _ => fol_abi::AbiMutability::Mutable,
    };
    Ok(types.intern(AbiType::RawBytes { mutability }))
}

fn string_list_positions(
    symbol: &str,
    function: &RustFunction,
    use_: &fol_abi::StringListUse,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        function
            .parameters()
            .iter()
            .enumerate()
            .position(|(index, parameter)| {
                parameter
                    .source_name()
                    .map(|name| name.original == wanted)
                    .unwrap_or_else(|| format!("arg{index}") == wanted)
            })
    };
    let parameter =
        named(&use_.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            role: "string list",
        })?;
    if let Some(len_name) = use_.length.as_deref() {
        let length = named(len_name).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            role: "string list length",
        })?;
        let length_type = project_type(
            symbol,
            function.parameters()[length].ty(),
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            false,
        )?;
        if !matches!(
            types.get(length_type),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: len_name.to_string(),
                expected: "an integer",
            });
        }
    }
    let is_char_ptr_ptr = matches!(
        resolve_alias(function.parameters()[parameter].ty(), &shapes.aliases).kind(),
        RustTypeKind::Pointer(inner)
            if matches!(
                resolve_alias(inner, &shapes.aliases).kind(),
                RustTypeKind::Pointer(ch)
                    if matches!(
                        resolve_alias(ch, &shapes.aliases).kind(),
                        RustTypeKind::Scalar(
                            RustScalar::CChar { .. }
                                | RustScalar::CSignedChar { .. }
                                | RustScalar::CUnsignedChar { .. }
                        )
                    )
            )
    );
    if !is_char_ptr_ptr {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            expected: "a pointer to a C string array (const char *const *)",
        });
    }
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::CStringList {
            counted: use_.length.is_some(),
        }),
    })
}

/// The result of a routine the overlay declared returns text.
///
/// Same check as a string parameter, and the same reason: `const char *` is
/// how C spells text and equally how it spells a pointer to one byte, so the
/// declaration is what says which, and what is verified is that it is not
/// absurd.
///
/// The type it interns is not the parameter's. FOL is handed a *copy*: the
/// address belongs to the provider, which is free to reuse it on its next call
/// -- `sqlite3_errmsg` documents exactly that -- so a loan of it would be a
/// loan with no lifetime to bound it.
fn copied_string_result(
    symbol: &str,
    function: &RustFunction,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<fol_abi::AbiTypeId, ImportRejection> {
    let ty = resolve_alias(function.return_type(), &shapes.aliases);
    let RustTypeKind::Pointer(target) = ty.kind() else {
        return Err(ImportRejection::StringResultIsNotAPointer {
            symbol: symbol.to_string(),
            found: format!("{:?}", ty.kind()),
        });
    };
    let element = project_type(
        symbol,
        target,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width)))
            if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::StringResultIsNotAPointer {
            symbol: symbol.to_string(),
            found: format!("a pointer to {:?}", target.kind()),
        });
    }
    Ok(types.intern(AbiType::CopiedString))
}

/// The result type of a routine that produces an owned buffer.
///
/// Modelled as a transferred pointer carrying its destroy symbol, which is
/// what `AbiType::Pointer` was built to say and what nothing had yet used: the
/// address is memory FOL did not allocate and must not free itself.
struct OwnedBufferResult {
    type_id: fol_abi::AbiTypeId,
}

fn owned_buffer_result(
    symbol: &str,
    function: &RustFunction,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<Option<OwnedBufferResult>, ImportRejection> {
    let Some(use_) = &annotation.owned_buffer else {
        return Ok(None);
    };
    // Only a producer has a buffer-shaped result. The destroy takes one back,
    // and FOL never calls it: the adapter does, before returning the copy.
    if use_.role != fol_abi::BufferRole::Produces {
        return Ok(None);
    }
    let Some(domain) = overlay.buffer(&use_.domain) else {
        return Err(ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.domain.clone(),
            role: "domain",
        });
    };

    let named = |wanted: &str| -> Option<usize> {
        function.parameters().iter().position(|parameter| {
            parameter
                .source_name()
                .is_some_and(|name| name.original == wanted)
        })
    };
    // The length and the capacity come back through out-parameters, so each
    // has to be a pointer to a count rather than a count.
    for (name, role) in [
        (Some(&use_.length), "length"),
        (use_.capacity.as_ref(), "capacity"),
    ] {
        let Some(name) = name else { continue };
        let Some(index) = named(name) else {
            return Err(ImportRejection::UnknownBufferParameter {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                role,
            });
        };
        let RustTypeKind::Pointer(target) =
            resolve_alias(function.parameters()[index].ty(), &shapes.aliases).kind()
        else {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                expected: "a pointer, so the provider can report through it",
            });
        };
        let reported = project_type(
            symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(reported),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if !width.is_signed()
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                expected: "a pointer to an unsigned integer",
            });
        }
    }

    let RustTypeKind::Pointer(target) =
        resolve_alias(function.return_type(), &shapes.aliases).kind()
    else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: "<result>".to_string(),
            expected: "a pointer",
        });
    };
    let element = if matches!(
        resolve_alias(target, &shapes.aliases).kind(),
        RustTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_type(
            symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(types.get(projected), Some(AbiType::Scalar(_))) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: "<result>".to_string(),
                expected: "a pointer to a sized scalar or void",
            });
        }
        projected
    };

    Ok(Some(OwnedBufferResult {
        type_id: types.intern(AbiType::Pointer {
            target: element,
            mutability: fol_abi::AbiMutability::Mutable,
            // A provider is entitled to report failure by returning NULL, and
            // the adapter checks rather than assuming.
            nullability: fol_abi::AbiNullability::Nullable,
            ownership: fol_abi::AbiOwnership::Transferred,
            escape: fol_abi::AbiEscape::CallScoped,
            destructor: Some(domain.destroy.clone()),
        }),
    }))
}

/// Where a paired buffer sits, and the slice type its address becomes.
struct BufferPositions {
    parameter: usize,
    type_id: fol_abi::AbiTypeId,
}

/// Resolve and check one of the overlay's pointer/length pairs.
///
/// Both halves have to be real parameters of this signature, the address has
/// to point at something with a size, and the length has to be a count. None
/// of that is inferable: C's two parameters are as unrelated to each other as
/// any other two.
fn buffer_positions(
    symbol: &str,
    function: &RustFunction,
    use_: &fol_abi::BufferUse,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        function.parameters().iter().position(|parameter| {
            parameter
                .source_name()
                .is_some_and(|name| name.original == wanted)
        })
    };
    let parameter =
        named(&use_.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            role: "address",
        })?;
    let length = named(&use_.length).ok_or_else(|| ImportRejection::UnknownBufferParameter {
        symbol: symbol.to_string(),
        parameter: use_.length.clone(),
        role: "length",
    })?;

    // A count, not a number. C spells one either way -- `size_t` in zlib,
    // `int` in expat -- so both are accepted and the difference is carried to
    // the adapter, which is where a length that does not fit the provider's
    // width has to be refused rather than wrapped.
    let length_type = project_type(
        symbol,
        function.parameters()[length].ty(),
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        false,
    )?;
    let counts = matches!(
        types.get(length_type),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
    );
    if !counts {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.length.clone(),
            expected: "an integer",
        });
    }

    let RustTypeKind::Pointer(target) =
        resolve_alias(function.parameters()[parameter].ty(), &shapes.aliases).kind()
    else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            expected: "a pointer",
        });
    };
    // An array of handles -- `git_commit_create(..., size_t parent_count,
    // const git_commit *parents[])`: each element is a pointer to a declared
    // domain's record, so the buffer is a list of that domain's handles, lent
    // for the call. The provider only reads the addresses.
    if let RustTypeKind::Pointer(element) = resolve_alias(target, &shapes.aliases).kind() {
        if let RustTypeKind::Named { declaration, .. } =
            resolve_alias(element, &shapes.aliases).kind()
        {
            if let Some(domain) = shapes.handle_records.get(declaration) {
                let element = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                return Ok(BufferPositions {
                    parameter,
                    type_id: types.intern(AbiType::BorrowedSlice {
                        element,
                        mutability: fol_abi::AbiMutability::Const,
                    }),
                });
            }
        }
    }
    // `void *` is C's untyped byte buffer -- `memcpy`, `write(2)`,
    // `EVP_DigestUpdate`. It has no element type of its own, so it is read as
    // bytes, the only thing a length measured in bytes can count.
    let element = if matches!(
        resolve_alias(target, &shapes.aliases).kind(),
        RustTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_type(
            symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(projected),
            Some(AbiType::Scalar(_) | AbiType::Record { .. })
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: use_.parameter.clone(),
                expected: "a pointer to a sized scalar, record, or void",
            });
        }
        projected
    };

    let mutability = if rust_type_is_const(target, &shapes.aliases) {
        fol_abi::AbiMutability::Const
    } else {
        fol_abi::AbiMutability::Mutable
    };
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::BorrowedSlice {
            element,
            mutability,
        }),
    })
}

/// A pointer to a base record handed a derived one: `uv_close(uv_handle_t *)`
/// given a `uv_timer_t`. Accepted only when the derived record's fields begin
/// with every field of the base, at the same offsets and sizes -- libuv's
/// `UV_HANDLE_FIELDS` idiom -- so the provider reading a base through the
/// address reads the derived record's own leading fields.
fn upcast_parameter(
    symbol: &str,
    parameter: &str,
    ty: &RustType,
    derived: &str,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<AbiTypeId, ImportRejection> {
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail,
    };
    let RustTypeKind::Pointer(target) = resolve_alias(ty, &shapes.aliases).kind() else {
        return Err(reject(format!(
            "'{parameter}' is named by 'upcast', but it is not a pointer to a record"
        )));
    };
    let base = match resolve_alias(target, &shapes.aliases).kind() {
        RustTypeKind::Named { declaration, .. } => shapes.records.get(declaration).copied(),
        _ => None,
    }
    .filter(|record| record.kind() == gerc::RustRecordKind::Struct)
    .ok_or_else(|| {
        reject(format!(
            "'{parameter}' is named by 'upcast', but it does not point at a complete struct"
        ))
    })?;
    let derived_id = shapes
        .record_named(derived)
        .ok_or_else(|| reject(format!("'{derived}' is not a record this header defines")))?;
    let derived_record = shapes
        .records
        .get(&derived_id)
        .copied()
        .filter(|record| record.kind() == gerc::RustRecordKind::Struct)
        .ok_or_else(|| reject(format!("'{derived}' is not a complete struct")))?;
    let prefix =
        base.fields().len() <= derived_record.fields().len()
            && base.fields().iter().zip(derived_record.fields()).all(
                |(base_field, derived_field)| {
                    base_field.rust_name().as_str() == derived_field.rust_name().as_str()
                        && base_field.offset_bits() == derived_field.offset_bits()
                        && base_field.size_bits() == derived_field.size_bits()
                },
            );
    if !prefix {
        return Err(reject(format!(
            "'{derived}' does not begin with every field of '{}' at the same offsets, so it \
             cannot be handed to '{parameter}' in its place",
            base.rust_name().as_str()
        )));
    }
    let record = project_named(
        symbol,
        derived_id,
        derived_record.rust_name(),
        types,
        shapes,
        true,
    )?;
    Ok(types.intern(AbiType::Pointer {
        target: record,
        mutability: if target.qualifiers().is_const {
            AbiMutability::Const
        } else {
            AbiMutability::Mutable
        },
        nullability: AbiNullability::NonNull,
        ownership: AbiOwnership::Borrowed,
        escape: AbiEscape::CallScoped,
        destructor: None,
    }))
}

/// An output buffer whose written count the provider reports through a
/// pointer: `EVP_DigestFinal_ex(ctx, unsigned char *md, unsigned int *s)`.
fn written_positions(
    symbol: &str,
    function: &RustFunction,
    written: &fol_abi::WrittenBuffer,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        function.parameters().iter().position(|parameter| {
            parameter
                .source_name()
                .is_some_and(|name| name.original == wanted)
        })
    };
    let parameter =
        named(&written.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: written.parameter.clone(),
            role: "address",
        })?;
    let length = named(&written.length).ok_or_else(|| ImportRejection::UnknownBufferParameter {
        symbol: symbol.to_string(),
        parameter: written.length.clone(),
        role: "written length",
    })?;
    // The count comes back through a writable pointer to an integer.
    let counts_back =
        match resolve_alias(function.parameters()[length].ty(), &shapes.aliases).kind() {
            RustTypeKind::Pointer(target) if !target.qualifiers().is_const => matches!(
                project_type(
                    symbol,
                    target,
                    types,
                    shapes,
                    &fol_abi::PointerContract::default(),
                    true,
                ),
                Ok(id) if matches!(types.get(id), Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_))))
            ),
            _ => false,
        };
    if !counts_back {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: written.length.clone(),
            expected: "a writable pointer to an integer",
        });
    }
    // The buffer is written, so its elements must be a sized scalar behind a
    // writable pointer.
    let element =
        match resolve_alias(function.parameters()[parameter].ty(), &shapes.aliases).kind() {
            RustTypeKind::Pointer(target) if !target.qualifiers().is_const => {
                if matches!(
                    resolve_alias(target, &shapes.aliases).kind(),
                    RustTypeKind::Void
                ) {
                    Some(types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
                        fol_types::IntWidth::U8,
                    ))))
                } else {
                    project_type(
                        symbol,
                        target,
                        types,
                        shapes,
                        &fol_abi::PointerContract::default(),
                        true,
                    )
                    .ok()
                    .filter(|id| matches!(types.get(*id), Some(AbiType::Scalar(_))))
                }
            }
            _ => None,
        }
        .ok_or_else(|| ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: written.parameter.clone(),
            expected: "a writable pointer to a sized scalar or void",
        })?;
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::BorrowedSlice {
            element,
            mutability: fol_abi::AbiMutability::Mutable,
        }),
    })
}

/// Resolve a declaration's header location into a path and a line.
///
/// PARC records a byte offset against a file id; a diagnostic needs a path and
/// a line, and `line_starts` is what converts between them. Doing it here
/// means every later consumer gets a location it can print or navigate to.
fn origin_for(function: &RustFunction, source: &CompleteSourcePackage) -> AbiSourceOrigin {
    origin_of(function.source().occurrences(), source)
}

/// The location of a declaration's first occurrence.
fn origin_of(
    occurrences: &[parc::contract::DeclarationOccurrence],
    source: &CompleteSourcePackage,
) -> AbiSourceOrigin {
    let Some(occurrence) = occurrences.first() else {
        return AbiSourceOrigin::default();
    };
    let range = occurrence.range;
    let Some(file) = source
        .source()
        .files()
        .iter()
        .find(|file| file.id == range.file)
    else {
        return AbiSourceOrigin::default();
    };
    // `line_starts` is sorted, so the last start at or before the offset is
    // the line the offset falls on.
    let line_index = file
        .line_starts
        .partition_point(|start| *start <= range.start)
        .saturating_sub(1);
    let line_start = file.line_starts.get(line_index).copied().unwrap_or(0);
    AbiSourceOrigin {
        file: file.logical_path.clone(),
        line: (line_index as u32).saturating_add(1),
        column: u32::try_from(range.start.saturating_sub(line_start))
            .unwrap_or(u32::MAX)
            .saturating_add(1),
    }
}

/// Every `typedef` in the projection, by the declaration a `Named` refers to.
type TypeAliases<'a> = std::collections::HashMap<parc::contract::DeclarationId, &'a RustType>;

/// The named declarations a `Named` type can resolve to.
///
/// Collected once per import rather than searched per occurrence: a header of
/// any size has every type referenced many times over.
struct Shapes<'a> {
    aliases: TypeAliases<'a>,
    /// Each typedef by the name the header gives it.
    alias_names: std::collections::HashMap<String, &'a RustType>,
    records: std::collections::HashMap<parc::contract::DeclarationId, &'a gerc::RustRecord>,
    enums: std::collections::HashMap<parc::contract::DeclarationId, &'a gerc::RustEnum>,
    /// Records currently being projected, innermost last.
    ///
    /// `struct node { struct node *next; }` is an ordinary header shape and a
    /// cycle in the type graph: the pointer's target resolves back to the
    /// record being projected. Without this the projection recurses until the
    /// stack ends.
    in_progress: std::cell::RefCell<Vec<parc::contract::DeclarationId>>,
    /// The record each declared handle domain is a pointer to, and its domain.
    ///
    /// A `[handle.X]` table names a domain and its destroy, never a C type, so
    /// nothing here says which record `X` is. The destroy answers it: a
    /// consumer's handle *is* its single pointer parameter, which is the rule
    /// the overlay already resolves consumers by. Learning it once means a
    /// pointer to that record is recognisable where no overlay key can reach --
    /// inside a callback's signature, which is where `lua_CFunction` and
    /// `sqlite3_exec`'s row callback live.
    handle_records: std::collections::HashMap<parc::contract::DeclarationId, String>,
    void_handle_domains: Vec<String>,
    char_signed: bool,
}

impl Shapes<'_> {
    /// The declaration of a record by the name the header gives it.
    ///
    /// Only a borrow-only domain needs this: every other domain's record is
    /// the pointee of its own destroy, which is measured rather than named.
    fn record_named(&self, wanted: &str) -> Option<parc::contract::DeclarationId> {
        // By the name the *header* gives it. An opaque record's projected Rust
        // name carries a content hash, because two headers may each declare a
        // `struct Ctx` that is not the same type -- so the overlay names what
        // the C source says and the match is made here.
        let by_tag = self
            .records
            .iter()
            .find(|(_, record)| {
                record
                    .source()
                    .name()
                    .is_some_and(|name| name.original == wanted)
                    || record.rust_name().as_str() == wanted
            })
            .map(|(declaration, _)| *declaration);
        // Or by a typedef naming it, or naming a pointer to it: FreeType's
        // public name for `struct FT_CharMapRec_` is `FT_CharMap`, its pointer.
        by_tag.or_else(|| {
            let target = resolve_alias(self.alias_names.get(wanted)?, &self.aliases);
            let record = match target.kind() {
                RustTypeKind::Pointer(pointee) => resolve_alias(pointee, &self.aliases),
                _ => target,
            };
            let RustTypeKind::Named { declaration, .. } = record.kind() else {
                return None;
            };
            self.records
                .contains_key(declaration)
                .then_some(*declaration)
        })
    }
}

/// The domain a declared borrowed-handle parameter belongs to.
///
/// The overlay names the parameter; the header says which domain it is, because
/// a domain's record is the pointee of its own destroy. Refused rather than
/// guessed when the parameter is not a pointer to such a record: the author has
/// said "this is a handle" about something that is not one, and treating it as
/// an address anyway is how a destroy ends up called on the wrong thing.
fn borrowed_handle_domain(
    symbol: &str,
    parameter: &str,
    ty: &RustType,
    explicit_domain: Option<&str>,
    shapes: &Shapes<'_>,
) -> Result<String, ImportRejection> {
    if let RustTypeKind::Pointer(pointee) = resolve_alias(ty, &shapes.aliases).kind() {
        match resolve_alias(pointee, &shapes.aliases).kind() {
            RustTypeKind::Named { declaration, .. } => {
                if let Some(domain) = shapes.handle_records.get(declaration) {
                    if explicit_domain.is_none_or(|wanted| wanted == domain) {
                        return Ok(domain.clone());
                    }
                }
            }
            RustTypeKind::Void => {
                if let Some(wanted) = explicit_domain {
                    if shapes.void_handle_domains.iter().any(|d| d == wanted) {
                        return Ok(wanted.to_string());
                    }
                } else if let [sole] = shapes.void_handle_domains.as_slice() {
                    return Ok(sole.clone());
                }
            }
            _ => {}
        }
    }
    Err(ImportRejection::UnknownHandleBorrow {
        symbol: symbol.to_string(),
        parameter: parameter.to_string(),
    })
}

/// The domain of a nulled parameter whose pointee is a declared handle record,
/// or `None` when it is not one. Unlike a borrowed handle this never fails: a
/// slot that is not a handle is simply projected the ordinary way.
fn pass_null_handle_domain(ty: &RustType, shapes: &Shapes<'_>) -> Option<String> {
    if let RustTypeKind::Pointer(pointee) = resolve_alias(ty, &shapes.aliases).kind() {
        match resolve_alias(pointee, &shapes.aliases).kind() {
            RustTypeKind::Named { declaration, .. } => {
                return shapes.handle_records.get(declaration).cloned();
            }
            RustTypeKind::Void => {
                if let [sole] = shapes.void_handle_domains.as_slice() {
                    return Some(sole.clone());
                }
            }
            _ => {}
        }
    }
    None
}

/// One position inside a callback's signature.
///
/// A declared handle domain is recognised here and nowhere else in a callback,
/// because a callback's positions cannot be named by the overlay: `handle` and
/// `handle_role` describe the *routine's* own signature. Without this a
/// provider that hands its handle back to the closure -- `lua_CFunction` takes
/// `lua_State *`, `sqlite3_exec`'s row callback takes the connection -- was
/// refused as "incomplete, so it cannot be read through", naming a record the
/// author had already declared a domain for.
///
/// The handle is borrowed: it is live for the call the provider is making, and
/// a closure that consumed it would release something the provider still owns.
fn callback_type_at(
    symbol: &str,
    ty: &RustType,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<AbiTypeId, ImportRejection> {
    if let RustTypeKind::Pointer(pointee) = resolve_alias(ty, &shapes.aliases).kind() {
        if let RustTypeKind::Named { declaration, .. } =
            resolve_alias(pointee, &shapes.aliases).kind()
        {
            if let Some(domain) = shapes.handle_records.get(declaration) {
                return Ok(types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                }));
            }
        }
    }
    project_type(
        symbol,
        ty,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        false,
    )
}

fn collect_shapes<'a>(
    bundle: &'a GenerationBundle,
    overlay: &AnnotationOverlay,
    char_signed: bool,
) -> Shapes<'a> {
    let mut shapes = Shapes {
        aliases: TypeAliases::new(),
        alias_names: std::collections::HashMap::new(),
        records: std::collections::HashMap::new(),
        enums: std::collections::HashMap::new(),
        in_progress: std::cell::RefCell::new(Vec::new()),
        handle_records: std::collections::HashMap::new(),
        void_handle_domains: Vec::new(),
        char_signed,
    };
    for item in bundle.projection().items() {
        match item {
            RustItem::TypeAlias(alias) => {
                shapes.aliases.insert(alias.declaration(), alias.target());
                if let Some(name) = alias.source().name() {
                    shapes
                        .alias_names
                        .insert(name.original.clone(), alias.target());
                }
            }
            RustItem::Record(record) => {
                shapes.records.insert(record.declaration(), record);
            }
            RustItem::Enum(entry) => {
                shapes.enums.insert(entry.declaration(), entry);
            }
            _ => {}
        }
    }

    // Each domain's record. Read off its destroy where there is one, because a
    // real header spells that parameter as the typedef (`void lua_close(
    // lua_State *)`) rather than the tag -- and read off the domain's own
    // `record` key where there is not, which is how a borrow-only domain says
    // which type it is.
    for domain in overlay.handles() {
        if domain.void_handle {
            shapes.void_handle_domains.push(domain.name.clone());
            continue;
        }
        if let Some(named) = domain.record.as_deref() {
            if named == "void" {
                shapes.void_handle_domains.push(domain.name.clone());
            } else if let Some(declaration) = shapes.record_named(named) {
                shapes
                    .handle_records
                    .insert(declaration, domain.name.clone());
            }
            continue;
        }
        let Some(destroy_symbol) = domain.destroy.as_deref() else {
            continue;
        };
        let Some(destroy) = bundle
            .projection()
            .items()
            .iter()
            .find_map(|item| match item {
                RustItem::Function(function) if function.link_name() == destroy_symbol => {
                    Some(function)
                }
                _ => None,
            })
        else {
            continue;
        };
        // Only the pointers the destroy's own overlay has not accounted for:
        // a destroy that is also handed another domain's handle names it, and
        // that name is what keeps its own handle unambiguous.
        let claimed = domain.destroy.as_deref().and_then(|d| overlay.routine(d));
        let pointers: Vec<&RustType> = destroy
            .parameters()
            .iter()
            .enumerate()
            .filter(|(index, parameter)| {
                let named = parameter
                    .source_name()
                    .map(|name| name.original.clone())
                    .unwrap_or_else(|| format!("arg{index}"));
                !claimed.is_some_and(|annotation| overlay_claims_parameter(annotation, &named))
            })
            .map(|(_, parameter)| resolve_alias(parameter.ty(), &shapes.aliases))
            .filter(|ty| matches!(ty.kind(), RustTypeKind::Pointer(_)))
            .collect();
        // Exactly one, for the same reason a consumer is resolved that way: a
        // destroy with two pointers has no unambiguous handle.
        let [only] = pointers[..] else {
            continue;
        };
        let RustTypeKind::Pointer(pointee) = only.kind() else {
            continue;
        };
        // A destroy taking the handle's address (`T **`) names the same record
        // one level further down.
        let mut pointee = resolve_alias(pointee, &shapes.aliases);
        if let RustTypeKind::Pointer(inner) = pointee.kind() {
            pointee = resolve_alias(inner, &shapes.aliases);
        }
        match pointee.kind() {
            RustTypeKind::Named { declaration, .. } => {
                shapes
                    .handle_records
                    .insert(*declaration, domain.name.clone());
            }
            RustTypeKind::Void => {
                shapes.void_handle_domains.push(domain.name.clone());
            }
            _ => {}
        }
    }
    shapes
}

/// Follow a chain of typedefs to the type they finally name.
///
/// `fol_status_t` is `int32_t` is `int`, so one hop is not enough. The bound is
/// the alias count: C forbids a cycle, but a malformed projection must not
/// spin here.
fn resolve_alias<'a>(ty: &'a RustType, aliases: &TypeAliases<'a>) -> &'a RustType {
    let mut current = ty;
    for _ in 0..aliases.len().saturating_add(1) {
        let RustTypeKind::Named { declaration, .. } = current.kind() else {
            return current;
        };
        match aliases.get(declaration) {
            Some(target) => current = target,
            None => return current,
        }
    }
    current
}

fn rust_type_is_const(ty: &RustType, aliases: &TypeAliases<'_>) -> bool {
    let mut current = ty;
    for _ in 0..aliases.len().saturating_add(1) {
        if current.qualifiers().is_const {
            return true;
        }
        let RustTypeKind::Named { declaration, .. } = current.kind() else {
            break;
        };
        match aliases.get(declaration) {
            Some(target) => current = target,
            None => break,
        }
    }
    false
}

/// Whether two types are pointers to the same pointee, through typedefs and
/// regardless of `const`: `void *payload` handed back as `void *`.
fn same_pointee<'a>(left: &'a RustType, right: &'a RustType, aliases: &TypeAliases<'a>) -> bool {
    match (
        resolve_alias(left, aliases).kind(),
        resolve_alias(right, aliases).kind(),
    ) {
        (RustTypeKind::Pointer(left), RustTypeKind::Pointer(right)) => {
            resolve_alias(left, aliases).kind() == resolve_alias(right, aliases).kind()
        }
        _ => false,
    }
}

/// Resolve a `Named` type to the declaration behind it.
///
/// A typedef has already been followed by `resolve_alias`, so what is left is
/// a record, an enum, or a name with no definition in this projection.
fn project_named(
    symbol: &str,
    declaration: parc::contract::DeclarationId,
    rust_name: &gerc::RustName,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    by_address: bool,
) -> Result<AbiTypeId, ImportRejection> {
    if let Some(record) = shapes.records.get(&declaration) {
        return project_record(symbol, record, types, shapes, by_address);
    }
    if let Some(entry) = shapes.enums.get(&declaration) {
        // A C enum is an integer with named constants, not a tagged union. It
        // crosses as the integer the target actually gave it -- projecting it
        // as a FOL entry would invent a discriminant contract C never made.
        return Ok(types.intern(AbiType::Scalar(project_scalar(
            symbol,
            entry.storage(),
            shapes.char_signed,
        )?)));
    }
    Err(ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail: format!(
            "'{}' is named but not defined in this header, so its size and layout are unknown; \
             an incomplete type crosses only as an opaque handle",
            rust_name.as_str()
        ),
    })
}

/// Project one C struct as a FOL-visible record, or say why it does not cross.
///
/// Only the shape Section 4.13 admits: a `struct` with natural `repr(C)`
/// layout and byte-aligned fields. A union has no discriminant to read, an
/// incomplete record is the handle path and must not be read through, and a
/// packed or bitfield layout has no independently addressable field.
fn project_record(
    symbol: &str,
    record: &gerc::RustRecord,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    by_address: bool,
) -> Result<AbiTypeId, ImportRejection> {
    let name = record.rust_name().as_str().to_owned();
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail,
    };

    match record.kind() {
        gerc::RustRecordKind::Struct => {}
        // A union crosses only behind a pointer. By value the SysV call
        // classifies its eightbytes SSE or INTEGER member by member, which an
        // opaque integer blob cannot reproduce; by address there is no
        // classification, only bytes at an offset.
        gerc::RustRecordKind::Union if !by_address => {
            return Err(reject(format!(
                "'{name}' is a union passed by value: C classifies its bytes by member, so it \
                 crosses only behind a pointer, never as a value or a by-value field"
            )))
        }
        gerc::RustRecordKind::Union => {
            // C carries no discriminant, so FOL cannot read a union's members.
            // It still crosses by address with the union's exact size and
            // alignment -- an opaque blob of alignment-width cells the provider
            // fills and FOL passes back. A sibling discriminant, like
            // `yaml_event_t`'s `type`, is read as an ordinary field beside it.
            let size_bits = record
                .size_bits()
                .ok_or_else(|| reject(format!("'{name}' is a union with no measured size")))?;
            let align_bits = record
                .alignment_bits()
                .ok_or_else(|| reject(format!("'{name}' is a union with no measured alignment")))?;
            let cell = match align_bits {
                8 => fol_types::IntWidth::U8,
                16 => fol_types::IntWidth::U16,
                32 => fol_types::IntWidth::U32,
                64 => fol_types::IntWidth::U64,
                other => {
                    return Err(reject(format!(
                        "'{name}' is a union whose {other}-bit alignment has no opaque cell"
                    )))
                }
            };
            if size_bits % u64::from(align_bits) != 0 {
                return Err(reject(format!(
                    "'{name}' is a union whose size is not a multiple of its alignment"
                )));
            }
            let element = types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(cell)));
            return Ok(types.intern(AbiType::Array {
                element,
                len: size_bits / u64::from(align_bits),
            }));
        }
        gerc::RustRecordKind::Opaque => {
            return Err(reject(format!(
                "'{name}' is incomplete, so it cannot be read through; declare a handle domain \
                 for it, then name it: 'handle'/'handle_role' for the handle this routine \
                 owns or releases, 'handle_borrows' for one it is only handed"
            )))
        }
    }
    if record.packing_bits().is_some() {
        return Err(reject(format!(
            "'{name}' has a packed layout, whose fields are not independently addressable"
        )));
    }

    // A record reachable from itself has no finite projection. C forbids
    // containing itself *by value*, but a pointer back to it is ordinary --
    // a list node -- and that is the cycle to stop.
    if shapes.in_progress.borrow().contains(&record.declaration()) {
        return Err(reject(format!(
            "'{name}' refers to itself, so it has no finite FOL shape; pass it as a pointer \
             the overlay declares, or as a handle domain"
        )));
    }
    shapes.in_progress.borrow_mut().push(record.declaration());
    let projected = project_record_fields(symbol, record, &name, types, shapes, by_address);
    shapes.in_progress.borrow_mut().pop();
    let fields = projected?;

    // A measured alignment past the fields' own -- `aligned(64)` -- is kept, so
    // FOL's storage for the record is aligned like the provider's.
    let align = record
        .forced_alignment_bits()
        .map(|bits| u64::from(bits) / 8);
    Ok(types.intern(AbiType::Record {
        name,
        fields,
        align,
    }))
}

/// The union a pointer points straight at, if it does.
fn union_behind<'a>(target: &'a RustType, shapes: &Shapes<'a>) -> Option<&'a gerc::RustRecord> {
    let RustTypeKind::Named { declaration, .. } = resolve_alias(target, &shapes.aliases).kind()
    else {
        return None;
    };
    shapes
        .records
        .get(declaration)
        .copied()
        .filter(|record| record.kind() == gerc::RustRecordKind::Union)
}

/// A union a routine takes by pointer -- `SDL_PollEvent(SDL_Event *)` --
/// projected as a record FOL can own, lend, and read the tag of.
///
/// C carries no discriminant, but the idiom that makes such a union usable
/// puts one in every arm: a lone scalar member at offset 0 (`Uint32 type`)
/// that each arm's own first field shares. That member becomes the record's
/// one named field; the rest of the union's bytes are opaque cells, so the
/// record has the union's exact size and alignment and the provider fills it
/// in place. A union with no such member, or several, stays the bare blob a
/// field crosses as, and is refused here.
fn project_union_record(
    symbol: &str,
    union: &gerc::RustRecord,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<AbiTypeId, ImportRejection> {
    let name = union.rust_name().as_str().to_owned();
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail: format!("'{name}' is a union behind a pointer {detail}"),
    };
    let (Some(size_bits), Some(align_bits)) = (union.size_bits(), union.alignment_bits()) else {
        return Err(reject("with no measured layout".to_string()));
    };
    let scalars = union
        .fields()
        .iter()
        .filter(|field| {
            matches!(
                resolve_alias(field.ty(), &shapes.aliases).kind(),
                RustTypeKind::Scalar(_)
            )
        })
        .collect::<Vec<_>>();
    let [tag] = scalars.as_slice() else {
        return Err(reject(
            "without a single scalar member for its tag, so FOL cannot read which arm it holds"
                .to_string(),
        ));
    };
    let tag_name = tag
        .source_name()
        .map(|source| source.original.clone())
        .unwrap_or_else(|| tag.rust_name().as_str().to_owned());
    let tag_type = project_type(
        symbol,
        tag.ty(),
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let mut fields = vec![fol_abi::AbiField {
        name: tag_name,
        type_id: tag_type,
    }];

    // The rest as the widest cells each offset allows, up to the union's own
    // alignment, grouped into runs.
    let (size, align) = (size_bits / 8, u64::from(align_bits) / 8);
    let cell_width = |offset: u64| {
        [8, 4, 2, 1]
            .into_iter()
            .find(|width| *width <= align && offset % width == 0 && offset + width <= size)
            .unwrap_or(1)
    };
    let mut offset = tag.size_bits() / 8;
    let mut widest = offset;
    while offset < size {
        let width = cell_width(offset);
        let mut len = 0;
        while offset < size && cell_width(offset) == width {
            offset += width;
            len += 1;
        }
        let cell = match width {
            8 => fol_types::IntWidth::U64,
            4 => fol_types::IntWidth::U32,
            2 => fol_types::IntWidth::U16,
            _ => fol_types::IntWidth::U8,
        };
        let element = types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(cell)));
        fields.push(fol_abi::AbiField {
            name: format!("{}{}", fol_abi::OPAQUE_FIELD_PREFIX, fields.len() - 1),
            type_id: types.intern(AbiType::Array { element, len }),
        });
        widest = widest.max(width);
    }
    if widest < align {
        return Err(reject(format!(
            "whose {}-byte alignment no run of cells reproduces",
            align
        )));
    }
    Ok(types.intern(AbiType::Record {
        name,
        fields,
        align: None,
    }))
}

/// The field walk, split out so the cycle guard above is released on every
/// path including a rejection.
fn project_record_fields(
    symbol: &str,
    record: &gerc::RustRecord,
    name: &str,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    by_address: bool,
) -> Result<Vec<fol_abi::AbiField>, ImportRejection> {
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail,
    };
    let mut fields = Vec::new();
    for field in record.fields() {
        let field_name = field
            .source_name()
            .map(|source| source.original.clone())
            .unwrap_or_else(|| field.rust_name().as_str().to_owned());
        if !field.support().is_supported() {
            return Err(reject(format!(
                "'{name}' has field '{field_name}', which the C front end could not model"
            )));
        }
        // A bitfield neither starts nor ends on a byte, which is exactly why
        // it cannot be projected: there is no field to take the address of.
        if field.offset_bits() % 8 != 0 || field.size_bits() % 8 != 0 {
            return Err(reject(format!(
                "'{name}' has bitfield '{field_name}', which has no addressable storage"
            )));
        }
        // A fixed array *field* is `N` elements inline at the field's offset,
        // which is what FOL's `arr[T, N]` is, so it crosses inside the record
        // by address like any other field. Only an array *parameter* decays to
        // a pointer, and `project_type` still refuses that -- which is why the
        // field is recognised here, before the general projection sees it.
        let type_id = match resolve_alias(field.ty(), &shapes.aliases).kind() {
            // Any pointer a record carries is an address the provider fills and
            // FOL never dereferences: `lua_Debug`'s private `CallInfo *`, its
            // `const char *` name fields, a nested `struct *`. FOL cannot own
            // the pointee at C's layout -- a FOL string is not a `char *` -- so
            // the field crosses as a raw token FOL holds, compares, and hands
            // back. The mutability is the pointee's constness.
            RustTypeKind::Pointer(target) => {
                let token = opaque_token(types, !rust_type_is_const(target, &shapes.aliases));
                types.intern(token)
            }
            // A function pointer field -- `sqlite3_vfs`'s methods -- is an address
            // the provider reads and FOL never calls.
            RustTypeKind::FunctionPointer { .. } => {
                let token = opaque_token(types, true);
                types.intern(token)
            }
            RustTypeKind::FixedArray { element, elements } => {
                let element = project_type(
                    symbol,
                    element,
                    types,
                    shapes,
                    &fol_abi::PointerContract::default(),
                    by_address,
                )?;
                types.intern(AbiType::Array {
                    element,
                    len: *elements,
                })
            }
            // A field of an at-address record is itself at an address, so a
            // union field crosses only when its record does.
            _ => project_type(
                symbol,
                field.ty(),
                types,
                shapes,
                &fol_abi::PointerContract::default(),
                by_address,
            )?,
        };
        // An anonymous member is still refused, and not for the flattening's
        // sake: C makes its fields part of the outer struct, so `o.x` is valid
        // there, while the projection puts them behind a GERC-generated field
        // name that is a content hash. FOL's view of the struct would not be
        // C's, and the name is not one a program could write.
        //
        // A *named* record field flattens like any other, one level further
        // down. The walk is depth-first and sorted by name at each level, on
        // both sides of the adapter boundary.
        if matches!(types.get(type_id), Some(AbiType::Record { .. }))
            && (field.source_name().is_none() || field_name.starts_with("__gerc_"))
        {
            return Err(reject(format!(
                "'{name}' has an anonymous struct member. In C its fields belong to '{name}' itself, and the projection cannot reproduce that: give the member a name, or lift it into a named struct"
            )));
        }
        fields.push(fol_abi::AbiField {
            name: field_name,
            type_id,
        });
    }
    Ok(fields)
}

/// Intern one measured C type, or say why it does not cross.
fn project_type(
    symbol: &str,
    ty: &RustType,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    contract: &fol_abi::PointerContract,
    by_address: bool,
) -> Result<AbiTypeId, ImportRejection> {
    // Resolved first: a typedef's own qualifiers and support status are the
    // spelling's, and what matters is the type underneath.
    let ty = resolve_alias(ty, &shapes.aliases);
    if !ty.support().is_supported() {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: "one of its types could not be fully modelled".to_string(),
        });
    }
    // A volatile or atomic value has access rules FOL does not reproduce, so
    // reading one through an ordinary load would be wrong rather than slow.
    let qualifiers = ty.qualifiers();
    if qualifiers.is_volatile || qualifiers.is_atomic {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: "a volatile or atomic type does not have FOL's access rules".to_string(),
        });
    }

    let abi_type = match ty.kind() {
        RustTypeKind::Void => AbiType::Void,
        RustTypeKind::Scalar(scalar) => {
            AbiType::Scalar(project_scalar(symbol, *scalar, shapes.char_signed)?)
        }
        RustTypeKind::Pointer(target) => {
            let target_id = match union_behind(target, shapes) {
                Some(union) => project_union_record(symbol, union, types, shapes)?,
                None => project_type(symbol, target, types, shapes, contract, true)?,
            };
            AbiType::Pointer {
                target: target_id,
                mutability: if rust_type_is_const(target, &shapes.aliases) {
                    AbiMutability::Const
                } else {
                    AbiMutability::Mutable
                },
                // C says none of this, so the overlay does. Undeclared means
                // the conservative reading: a pointer that must not be null,
                // is not owned, and does not outlive the call.
                nullability: if contract.nullable {
                    AbiNullability::Nullable
                } else {
                    AbiNullability::NonNull
                },
                ownership: if contract.transferred {
                    AbiOwnership::Transferred
                } else {
                    AbiOwnership::Borrowed
                },
                escape: if contract.retained {
                    AbiEscape::Retained
                } else {
                    AbiEscape::CallScoped
                },
                destructor: None,
            }
        }
        // As a parameter a function pointer is refused: the adapter could hand
        // the provider an address only by reinterpreting it, and this tree
        // contains no transmute. As a result or a field it is an address FOL
        // holds and hands back -- see `project_result_type` and the fields.
        RustTypeKind::FunctionPointer { .. } => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: "a function pointer parameter has no FOL counterpart yet".to_string(),
            })
        }
        RustTypeKind::FlexibleArray { .. } => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: "a flexible array member has no fixed size".to_string(),
            })
        }
        RustTypeKind::FixedArray { .. } => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: "an array parameter decays to a pointer whose length C does not carry"
                    .to_string(),
            })
        }
        RustTypeKind::Named {
            declaration,
            rust_name,
        } => return project_named(symbol, *declaration, rust_name, types, shapes, by_address),
    };
    Ok(types.intern(abi_type))
}

fn project_scalar(
    symbol: &str,
    scalar: RustScalar,
    char_signed: bool,
) -> Result<fol_abi::AbiScalar, ImportRejection> {
    let (signed, storage_bits, alignment_bits) = match scalar {
        RustScalar::Bool => return Ok(fol_abi::AbiScalar::Bool),
        RustScalar::CChar {
            storage_bits,
            alignment_bits,
        } => (char_signed, storage_bits, alignment_bits),
        RustScalar::CSignedChar {
            storage_bits,
            alignment_bits,
        } => (true, storage_bits, alignment_bits),
        RustScalar::CUnsignedChar {
            storage_bits,
            alignment_bits,
        } => (false, storage_bits, alignment_bits),
        RustScalar::CShort {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CInt {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CLong {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CLongLong {
            storage_bits,
            alignment_bits,
        } => (true, storage_bits, alignment_bits),
        RustScalar::CUnsignedShort {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CUnsignedInt {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CUnsignedLong {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CUnsignedLongLong {
            storage_bits,
            alignment_bits,
        } => (false, storage_bits, alignment_bits),
        RustScalar::CFloat {
            storage_bits,
            alignment_bits,
        }
        | RustScalar::CDouble {
            storage_bits,
            alignment_bits,
        } => return scalar_for_measured_float(symbol, storage_bits, alignment_bits),
        RustScalar::I8 => (true, 8, 8),
        RustScalar::U8 => (false, 8, 8),
        RustScalar::I16 => (true, 16, 16),
        RustScalar::U16 => (false, 16, 16),
        RustScalar::I32 => (true, 32, 32),
        RustScalar::U32 => (false, 32, 32),
        RustScalar::I64 => (true, 64, 64),
        RustScalar::U64 => (false, 64, 64),
        RustScalar::F32 => return scalar_for_measured_float(symbol, 32, 32),
        RustScalar::F64 => return scalar_for_measured_float(symbol, 64, 64),
    };
    scalar_for_measured_integer(symbol, signed, storage_bits, alignment_bits)
}

/// An address FOL holds without reading: no pointee, nullable, retained.
fn opaque_token(types: &mut AbiTypeTable, mutable: bool) -> AbiType {
    let void = types.intern(AbiType::Void);
    AbiType::Pointer {
        target: void,
        mutability: if mutable {
            AbiMutability::Mutable
        } else {
            AbiMutability::Const
        },
        nullability: AbiNullability::Nullable,
        ownership: AbiOwnership::Borrowed,
        escape: AbiEscape::Retained,
        destructor: None,
    }
}

pub const DYNAMIC_LOAD_SYMBOL: &str = "__fol_dl_load";
pub const DYNAMIC_AVAILABLE_SYMBOL: &str = "__fol_dl_available";
pub const DYNAMIC_ERROR_SYMBOL: &str = "__fol_dl_error";

/// Mounts synthetic `load(path)`, `available()`, and `load_error()` routines on
/// a `provider_kind = "dynamic"` import unless the C library already uses those names.
pub fn attach_dynamic_loader_routines(interface: &mut ImportedInterface) {
    let has_name = |routines: &[ImportedRoutine], wanted: &str| {
        routines
            .iter()
            .any(|r| r.fol_name == wanted || r.symbol == wanted)
    };
    let bool_ty = interface
        .types
        .intern(AbiType::Scalar(fol_abi::AbiScalar::Bool));
    let cstr_ty = interface.types.intern(AbiType::CString {
        mutability: AbiMutability::Const,
    });
    let copied_str_ty = interface.types.intern(AbiType::CopiedString);

    if !has_name(&interface.routines, "load") {
        interface.routines.push(ImportedRoutine {
            symbol: DYNAMIC_LOAD_SYMBOL.to_string(),
            fol_name: "load".to_string(),
            convention: AbiCallingConvention::C,
            parameters: vec![AbiParameter {
                name: "path".to_string(),
                type_id: cstr_ty,
                direction: AbiDirection::In,
            }],
            result: bool_ty,
            error: fol_abi::ImportErrorConvention::Infallible,
            effects: fol_abi::ImportEffects {
                allocates: true,
                hosted: true,
            },
            handle: None,
            callback: None,
            buffers: Vec::new(),
            strings: std::iter::once("path".to_string()).collect(),
            string_lists: Vec::new(),
            loader: None,
            nullable_result: false,
            borrowed_array_length: None,
            out_string: false,
            handle_borrows: Default::default(),
            pass_null: Default::default(),
            owned_buffer: None,
            owned_destroy: None,
            context_setter_for: None,
            result_is_function_pointer: false,
            releases_kept: None,
            field_read: None,
            written: None,
            upcasts: Default::default(),
            callback_table: None,
            origin: AbiSourceOrigin::default(),
        });
    }
    if !has_name(&interface.routines, "available") {
        interface.routines.push(ImportedRoutine {
            symbol: DYNAMIC_AVAILABLE_SYMBOL.to_string(),
            fol_name: "available".to_string(),
            convention: AbiCallingConvention::C,
            parameters: Vec::new(),
            result: bool_ty,
            error: fol_abi::ImportErrorConvention::Infallible,
            effects: fol_abi::ImportEffects {
                allocates: true,
                hosted: true,
            },
            handle: None,
            callback: None,
            buffers: Vec::new(),
            strings: Default::default(),
            string_lists: Vec::new(),
            loader: None,
            nullable_result: false,
            borrowed_array_length: None,
            out_string: false,
            handle_borrows: Default::default(),
            pass_null: Default::default(),
            owned_buffer: None,
            owned_destroy: None,
            context_setter_for: None,
            result_is_function_pointer: false,
            releases_kept: None,
            field_read: None,
            written: None,
            upcasts: Default::default(),
            callback_table: None,
            origin: AbiSourceOrigin::default(),
        });
    }
    if !has_name(&interface.routines, "load_error") {
        interface.routines.push(ImportedRoutine {
            symbol: DYNAMIC_ERROR_SYMBOL.to_string(),
            fol_name: "load_error".to_string(),
            convention: AbiCallingConvention::C,
            parameters: Vec::new(),
            result: copied_str_ty,
            error: fol_abi::ImportErrorConvention::Infallible,
            effects: fol_abi::ImportEffects {
                allocates: true,
                hosted: true,
            },
            handle: None,
            callback: None,
            buffers: Vec::new(),
            strings: Default::default(),
            string_lists: Vec::new(),
            loader: None,
            nullable_result: false,
            borrowed_array_length: None,
            out_string: false,
            handle_borrows: Default::default(),
            pass_null: Default::default(),
            owned_buffer: None,
            owned_destroy: None,
            context_setter_for: None,
            result_is_function_pointer: false,
            releases_kept: None,
            field_read: None,
            written: None,
            upcasts: Default::default(),
            callback_table: None,
            origin: AbiSourceOrigin::default(),
        });
    }
    interface
        .routines
        .sort_by(|left, right| left.symbol.cmp(&right.symbol));
}

pub type RawFnSignatures = std::collections::BTreeMap<String, String>;

pub(crate) fn collect_raw_fn_signatures_with_loaders(
    bundle: &GenerationBundle,
    overlay: &AnnotationOverlay,
    raw_crate: &str,
    loader_decls: &[crate::source::LoaderFunctionDecl],
    loader_ctx: &crate::source::LoaderTypeContext,
) -> Result<RawFnSignatures, Vec<ImportRejection>> {
    let mut shapes = collect_shapes(bundle, overlay, true);
    augment_shapes_from_loaders(&mut shapes, overlay, loader_decls, loader_ctx);
    let mut sigs = RawFnSignatures::new();
    let mut rejections = Vec::new();
    for item in bundle.projection().items() {
        let RustItem::Function(function) = item else {
            continue;
        };
        let symbol = function.link_name();
        let selected = overlay.routine(symbol).is_some();
        let params: Result<Vec<String>, String> = function
            .parameters()
            .iter()
            .map(|p| render_gerc_rust_type(p.ty(), raw_crate, &shapes))
            .collect();
        let ret = resolve_alias(function.return_type(), &shapes.aliases);
        let ret_str = if matches!(ret.kind(), RustTypeKind::Void) {
            Ok(String::new())
        } else {
            render_gerc_rust_type(ret, raw_crate, &shapes).map(|ty| format!(" -> {ty}"))
        };
        match (params, ret_str) {
            (Ok(params), Ok(ret_str)) => {
                sigs.insert(
                    symbol.to_string(),
                    format!("unsafe extern \"C\" fn({}){ret_str}", params.join(", ")),
                );
            }
            (Err(detail), _) | (_, Err(detail)) if selected => {
                rejections.push(ImportRejection::UnsupportedDeclaration {
                    symbol: symbol.to_string(),
                    detail,
                });
            }
            _ => {}
        }
    }
    for decl in loader_decls {
        let selected = overlay.routine(&decl.symbol).is_some();
        let params: Result<Vec<String>, String> = decl
            .parameters
            .iter()
            .map(|p| render_parc_c_type(&p.ty, raw_crate, &shapes, loader_ctx, true))
            .collect();
        let ret = resolve_c_alias(&decl.return_type, loader_ctx);
        let ret_str = if matches!(ret.kind, parc::contract::CTypeKind::Void) {
            Ok(String::new())
        } else {
            render_parc_c_type(&decl.return_type, raw_crate, &shapes, loader_ctx, false)
                .map(|ty| format!(" -> {ty}"))
        };
        match (params, ret_str) {
            (Ok(params), Ok(ret_str)) => {
                sigs.insert(
                    decl.symbol.clone(),
                    format!("unsafe extern \"C\" fn({}){ret_str}", params.join(", ")),
                );
            }
            (Err(detail), _) | (_, Err(detail)) if selected => {
                rejections.push(ImportRejection::UnsupportedDeclaration {
                    symbol: decl.symbol.clone(),
                    detail,
                });
            }
            _ => {}
        }
    }
    if !rejections.is_empty() {
        return Err(rejections);
    }
    Ok(sigs)
}

fn render_gerc_rust_type(
    ty: &RustType,
    raw_crate: &str,
    shapes: &Shapes<'_>,
) -> Result<String, String> {
    let ty = resolve_alias(ty, &shapes.aliases);
    Ok(match ty.kind() {
        RustTypeKind::Void => "core::ffi::c_void".to_string(),
        RustTypeKind::Scalar(scalar) => match scalar {
            RustScalar::Bool => "bool".to_string(),
            RustScalar::CChar { .. } => "core::ffi::c_char".to_string(),
            RustScalar::CSignedChar { .. } => "core::ffi::c_schar".to_string(),
            RustScalar::CUnsignedChar { .. } => "core::ffi::c_uchar".to_string(),
            RustScalar::CShort { .. } => "core::ffi::c_short".to_string(),
            RustScalar::CUnsignedShort { .. } => "core::ffi::c_ushort".to_string(),
            RustScalar::CInt { .. } => "core::ffi::c_int".to_string(),
            RustScalar::CUnsignedInt { .. } => "core::ffi::c_uint".to_string(),
            RustScalar::CLong { .. } => "core::ffi::c_long".to_string(),
            RustScalar::CUnsignedLong { .. } => "core::ffi::c_ulong".to_string(),
            RustScalar::CLongLong { .. } => "core::ffi::c_longlong".to_string(),
            RustScalar::CUnsignedLongLong { .. } => "core::ffi::c_ulonglong".to_string(),
            RustScalar::CFloat { .. } | RustScalar::F32 => "f32".to_string(),
            RustScalar::CDouble { .. } | RustScalar::F64 => "f64".to_string(),
            RustScalar::I8 => "i8".to_string(),
            RustScalar::U8 => "u8".to_string(),
            RustScalar::I16 => "i16".to_string(),
            RustScalar::U16 => "u16".to_string(),
            RustScalar::I32 => "i32".to_string(),
            RustScalar::U32 => "u32".to_string(),
            RustScalar::I64 => "i64".to_string(),
            RustScalar::U64 => "u64".to_string(),
        },
        RustTypeKind::Pointer(target) => {
            let mutability = if rust_type_is_const(target, &shapes.aliases) {
                "const"
            } else {
                "mut"
            };
            format!(
                "*{mutability} {}",
                render_gerc_rust_type(target, raw_crate, shapes)?
            )
        }
        RustTypeKind::FixedArray { element, elements } => {
            format!(
                "[{}; {elements}]",
                render_gerc_rust_type(element, raw_crate, shapes)?
            )
        }
        RustTypeKind::FlexibleArray { element } => {
            format!(
                "[{}; 0]",
                render_gerc_rust_type(element, raw_crate, shapes)?
            )
        }
        RustTypeKind::Named { declaration, .. } => {
            if let Some(record) = shapes.records.get(declaration) {
                format!("{raw_crate}::{}", record.rust_name().as_str())
            } else if let Some(entry) = shapes.enums.get(declaration) {
                format!("{raw_crate}::{}", entry.rust_name().as_str())
            } else {
                "core::ffi::c_void".to_string()
            }
        }
        RustTypeKind::FunctionPointer {
            parameters,
            return_type,
            ..
        } => {
            let params: Vec<String> = parameters
                .iter()
                .map(|p| render_gerc_rust_type(p, raw_crate, shapes))
                .collect::<Result<_, _>>()?;
            let ret = resolve_alias(return_type, &shapes.aliases);
            let ret_str = if matches!(ret.kind(), RustTypeKind::Void) {
                String::new()
            } else {
                format!(" -> {}", render_gerc_rust_type(ret, raw_crate, shapes)?)
            };
            format!(
                "Option<unsafe extern \"C\" fn({}){ret_str}>",
                params.join(", ")
            )
        }
    })
}

fn resolve_c_alias<'a>(
    mut ty: &'a parc::contract::CType,
    ctx: &'a crate::source::LoaderTypeContext,
) -> &'a parc::contract::CType {
    for _ in 0..=ctx.aliases.len() {
        let parc::contract::CTypeKind::AliasRef(id) = ty.kind else {
            break;
        };
        let Some(next) = ctx.aliases.get(&id) else {
            break;
        };
        ty = next;
    }
    ty
}

fn c_type_is_const(ty: &parc::contract::CType, ctx: &crate::source::LoaderTypeContext) -> bool {
    let mut current = ty;
    for _ in 0..=ctx.aliases.len() {
        if current.qualifiers.is_const {
            return true;
        }
        let parc::contract::CTypeKind::AliasRef(id) = current.kind else {
            break;
        };
        let Some(next) = ctx.aliases.get(&id) else {
            break;
        };
        current = next;
    }
    false
}

fn c_pointer_target<'a>(
    ty: &'a parc::contract::CType,
    ctx: &'a crate::source::LoaderTypeContext,
) -> Option<&'a parc::contract::CType> {
    match &resolve_c_alias(ty, ctx).kind {
        parc::contract::CTypeKind::Pointer(inner) => Some(inner.as_ref()),
        parc::contract::CTypeKind::Array { element, .. } => Some(element.as_ref()),
        _ => None,
    }
}

fn c_is_function_pointer(
    ty: &parc::contract::CType,
    ctx: &crate::source::LoaderTypeContext,
) -> bool {
    let Some(target) = c_pointer_target(ty, ctx) else {
        return false;
    };
    matches!(
        resolve_c_alias(target, ctx).kind,
        parc::contract::CTypeKind::Function(_)
    )
}

fn augment_shapes_from_loaders(
    shapes: &mut Shapes<'_>,
    overlay: &AnnotationOverlay,
    loader_decls: &[crate::source::LoaderFunctionDecl],
    ctx: &crate::source::LoaderTypeContext,
) {
    if loader_decls.is_empty() {
        return;
    }
    for domain in overlay.handles() {
        if shapes.void_handle_domains.contains(&domain.name)
            || shapes.handle_records.values().any(|n| n == &domain.name)
        {
            continue;
        }
        if domain.void_handle {
            shapes.void_handle_domains.push(domain.name.clone());
            continue;
        }
        if let Some(named) = domain.record.as_deref() {
            if named == "void" {
                shapes.void_handle_domains.push(domain.name.clone());
                continue;
            }
            if let Some((id, _)) = ctx.record_names.iter().find(|(_, n)| n.as_str() == named) {
                shapes.handle_records.insert(*id, domain.name.clone());
                continue;
            }
            if let Some(target) = ctx.alias_names.get(named) {
                let resolved = resolve_c_alias(target, ctx);
                let inner = match &resolved.kind {
                    parc::contract::CTypeKind::Pointer(p) => resolve_c_alias(p, ctx),
                    _ => resolved,
                };
                if let parc::contract::CTypeKind::RecordRef(id) = inner.kind {
                    shapes.handle_records.insert(id, domain.name.clone());
                } else if matches!(inner.kind, parc::contract::CTypeKind::Void) {
                    shapes.void_handle_domains.push(domain.name.clone());
                }
            }
            continue;
        }
        let Some(destroy_symbol) = domain.destroy.as_deref() else {
            continue;
        };
        let Some(destroy) = loader_decls.iter().find(|d| d.symbol == destroy_symbol) else {
            continue;
        };
        let claimed = overlay.routine(destroy_symbol);
        let pointers: Vec<&parc::contract::CType> = destroy
            .parameters
            .iter()
            .enumerate()
            .filter(|(index, parameter)| {
                let named = parameter
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("arg{index}"));
                !claimed.is_some_and(|annotation| overlay_claims_parameter(annotation, &named))
            })
            .filter_map(|(_, parameter)| c_pointer_target(&parameter.ty, ctx))
            .collect();
        let [only] = pointers[..] else {
            continue;
        };
        let mut pointee = resolve_c_alias(only, ctx);
        if let parc::contract::CTypeKind::Pointer(inner) = &pointee.kind {
            pointee = resolve_c_alias(inner, ctx);
        }
        match pointee.kind {
            parc::contract::CTypeKind::RecordRef(id) => {
                shapes.handle_records.insert(id, domain.name.clone());
            }
            parc::contract::CTypeKind::Void => {
                shapes.void_handle_domains.push(domain.name.clone());
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn project_loader_routine(
    decl: &crate::source::LoaderFunctionDecl,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    source: &CompleteSourcePackage,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    model: CapabilityModel,
    shapes: &Shapes<'_>,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = decl.symbol.clone();
    if decl.variadic {
        return Err(ImportRejection::Variadic { symbol });
    }
    if decl.calling_convention != parc::contract::CallingConvention::C {
        return Err(ImportRejection::UnsupportedConvention {
            symbol,
            convention: format!("{:?}", decl.calling_convention),
        });
    }
    if annotation.callback.is_some() || annotation.callback_table.is_some() {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: "callback annotations are not supported on loader-resolved routines"
                .to_string(),
        });
    }
    let target = source.source().target();
    let handle_positions = loader_handle_positions(&symbol, decl, annotation, ctx)?;
    let buffers = annotation
        .buffers
        .iter()
        .map(|use_| loader_buffer_positions(&symbol, decl, use_, target, ctx, types, shapes))
        .collect::<Result<Vec<_>, _>>()?;
    let string_lists = annotation
        .string_lists
        .iter()
        .map(|use_| loader_string_list_positions(&symbol, decl, use_, target, ctx, types, shapes))
        .collect::<Result<Vec<_>, _>>()?;
    let written = annotation
        .written
        .as_ref()
        .map(|w| loader_written_positions(&symbol, decl, w, target, ctx, types, shapes))
        .transpose()?;
    let owned = loader_owned_buffer_result(
        &symbol, decl, annotation, overlay, target, ctx, types, shapes,
    )?;
    let borrowed_array =
        loader_borrowed_array_result(&symbol, decl, annotation, target, ctx, types, shapes)?;

    let result_is_function_pointer = c_is_function_pointer(&decl.return_type, ctx);
    let result = match handle_positions.result {
        Some(domain) => types.intern(AbiType::OpaqueHandle { name: domain }),
        None if owned.is_some() => owned.as_ref().expect("checked").type_id,
        None if borrowed_array.is_some() => borrowed_array.expect("checked"),
        None if annotation.string_result => {
            loader_copied_string_result(&symbol, &decl.return_type, target, ctx, types, shapes)?
        }
        None if result_is_function_pointer => {
            let token = opaque_token(types, true);
            types.intern(token)
        }
        None => project_c_type(
            &symbol,
            &decl.return_type,
            target,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            false,
        )?,
    };

    for name in &annotation.pass_null {
        let found = decl.parameters.iter().enumerate().find(|(index, p)| {
            p.name
                .as_deref()
                .map(|n| n == name.as_str())
                .unwrap_or_else(|| format!("arg{index}") == *name)
        });
        let is_pointer = found.is_some_and(|(_, p)| c_pointer_target(&p.ty, ctx).is_some());
        if !is_pointer {
            return Err(ImportRejection::UnnullablePassNull {
                symbol: symbol.clone(),
                parameter: name.clone(),
            });
        }
    }

    let mut parameters = Vec::new();
    let default_contract = fol_abi::PointerContract::default();
    for (index, parameter) in decl.parameters.iter().enumerate() {
        let name = parameter
            .name
            .clone()
            .unwrap_or_else(|| format!("arg{index}"));
        let contract = annotation.pointers.get(&name).unwrap_or(&default_contract);
        let type_id = match handle_positions.parameter.as_ref() {
            Some((position, domain)) if *position == index => {
                let handle = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                if handle_positions.by_address {
                    types.intern(AbiType::Pointer {
                        target: handle,
                        mutability: AbiMutability::Mutable,
                        nullability: AbiNullability::NonNull,
                        ownership: AbiOwnership::Transferred,
                        escape: AbiEscape::CallScoped,
                        destructor: None,
                    })
                } else {
                    handle
                }
            }
            _ if annotation.handle_borrows.contains(&name) => {
                let explicit = annotation
                    .handle_borrow_domains
                    .get(&name)
                    .map(String::as_str);
                let domain = loader_borrowed_handle_domain(
                    &symbol,
                    &name,
                    &parameter.ty,
                    explicit,
                    ctx,
                    shapes,
                )?;
                types.intern(AbiType::OpaqueHandle { name: domain })
            }
            _ if handle_positions
                .out_parameter
                .as_ref()
                .is_some_and(|(position, _)| *position == index) =>
            {
                let (_, domain) = handle_positions.out_parameter.as_ref().expect("checked");
                let handle = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                types.intern(AbiType::Pointer {
                    target: handle,
                    mutability: AbiMutability::Mutable,
                    nullability: AbiNullability::NonNull,
                    ownership: AbiOwnership::Borrowed,
                    escape: AbiEscape::CallScoped,
                    destructor: None,
                })
            }
            _ if written.as_ref().is_some_and(|w| w.parameter == index) => {
                written.as_ref().expect("checked").type_id
            }
            _ if buffers.iter().any(|b| b.parameter == index) => {
                buffers
                    .iter()
                    .find(|b| b.parameter == index)
                    .expect("checked")
                    .type_id
            }
            _ if annotation.pass_null.contains(&name)
                && c_is_function_pointer(&parameter.ty, ctx) =>
            {
                let void = types.intern(AbiType::Void);
                types.intern(AbiType::Callback {
                    parameters: Vec::new(),
                    result: void,
                    context: fol_abi::CallbackContextSlot::Absent,
                    keeper_record: None,
                })
            }
            _ if annotation.pass_null.contains(&name)
                && loader_pass_null_handle_domain(&parameter.ty, ctx, shapes).is_some() =>
            {
                let domain =
                    loader_pass_null_handle_domain(&parameter.ty, ctx, shapes).expect("checked");
                types.intern(AbiType::OpaqueHandle { name: domain })
            }
            _ if annotation.pass_null.contains(&name) => {
                match project_c_type(
                    &symbol,
                    &parameter.ty,
                    target,
                    ctx,
                    types,
                    shapes,
                    contract,
                    false,
                ) {
                    Ok(id) => id,
                    Err(_) => {
                        let mutable = !matches!(
                            c_pointer_target(&parameter.ty, ctx),
                            Some(target_ty) if c_type_is_const(target_ty, ctx)
                        );
                        let token = opaque_token(types, mutable);
                        types.intern(token)
                    }
                }
            }
            _ if annotation.out_string
                && matches!(
                    &annotation.error,
                    fol_abi::ImportErrorConvention::Status { out_parameter, .. } if out_parameter == &name
                ) =>
            {
                loader_out_string_parameter(
                    &symbol,
                    &name,
                    &parameter.ty,
                    target,
                    ctx,
                    shapes,
                    types,
                )?
            }
            _ if annotation.strings.contains(&name) => {
                loader_string_parameter(&symbol, &name, &parameter.ty, target, ctx, shapes, types)?
            }
            _ if annotation.bytes.contains(&name) => loader_raw_bytes_parameter(
                &symbol,
                &name,
                &parameter.ty,
                contract,
                target,
                ctx,
                shapes,
                types,
            )?,
            _ if annotation.slices.contains(&name) => loader_raw_slice_parameter(
                &symbol,
                &name,
                &parameter.ty,
                contract,
                target,
                ctx,
                shapes,
                types,
            )?,
            _ if annotation.offset_ptrs.contains(&name) => {
                loader_offset_pointer_parameter(&symbol, &name, &parameter.ty, ctx, types)?
            }
            _ if string_lists.iter().any(|sl| sl.parameter == index) => {
                string_lists
                    .iter()
                    .find(|sl| sl.parameter == index)
                    .expect("checked")
                    .type_id
            }
            _ => project_c_type(
                &symbol,
                &parameter.ty,
                target,
                ctx,
                types,
                shapes,
                contract,
                false,
            )?,
        };
        let direction = loader_direction_for(&symbol, &name, &parameter.ty, contract, ctx)?;
        parameters.push(AbiParameter {
            name,
            type_id,
            direction,
        });
    }

    verify_status_mapping(annotation, &parameters, result, types)?;
    verify_effects(annotation, model)?;
    verify_nullable_result(annotation, &parameters, result, types)?;

    Ok(ImportedRoutine {
        symbol,
        fol_name: annotation.fol_name.clone(),
        context_setter_for: None,
        result_is_function_pointer,
        releases_kept: annotation.releases_kept.clone(),
        field_read: None,
        written: annotation.written.clone(),
        callback_table: None,
        upcasts: annotation
            .upcasts
            .iter()
            .map(|upcast| upcast.parameter.clone())
            .collect(),
        convention: AbiCallingConvention::C,
        parameters,
        result,
        error: annotation.error.clone(),
        effects: annotation.effects,
        handle: annotation.handle.clone(),
        callback: None,
        buffers: annotation.buffers.clone(),
        handle_borrows: annotation.handle_borrows.clone(),
        pass_null: annotation.pass_null.clone(),
        strings: annotation.strings.clone(),
        string_lists: annotation.string_lists.clone(),
        loader: annotation.loader.clone(),
        nullable_result: annotation.nullable_result,
        borrowed_array_length: annotation.borrowed_array_length.clone(),
        out_string: annotation.out_string,
        owned_buffer: annotation.owned_buffer.clone(),
        owned_destroy: annotation
            .owned_buffer
            .as_ref()
            .and_then(|use_| overlay.buffer(&use_.domain))
            .map(|domain| domain.destroy.clone()),
        origin: origin_in_files(&decl.occurrences, &ctx.files),
    })
}

fn origin_in_files(
    occurrences: &[parc::contract::DeclarationOccurrence],
    files: &[parc::contract::SourceFile],
) -> AbiSourceOrigin {
    let Some(occurrence) = occurrences.first() else {
        return AbiSourceOrigin::default();
    };
    let range = occurrence.range;
    let Some(file) = files.iter().find(|file| file.id == range.file) else {
        return AbiSourceOrigin::default();
    };
    let line_index = file
        .line_starts
        .partition_point(|start| *start <= range.start)
        .saturating_sub(1);
    let line_start = file.line_starts.get(line_index).copied().unwrap_or(0);
    AbiSourceOrigin {
        file: file.logical_path.clone(),
        line: (line_index as u32).saturating_add(1),
        column: u32::try_from(range.start.saturating_sub(line_start))
            .unwrap_or(u32::MAX)
            .saturating_add(1),
    }
}

fn loader_handle_positions(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    annotation: &fol_abi::RoutineAnnotation,
    ctx: &crate::source::LoaderTypeContext,
) -> Result<HandlePositions, ImportRejection> {
    let Some(use_) = &annotation.handle else {
        return Ok(HandlePositions::default());
    };
    if use_.role == fol_abi::HandleRole::Produces {
        if let fol_abi::ImportErrorConvention::Status { out_parameter, .. } = &annotation.error {
            let found = decl
                .parameters
                .iter()
                .enumerate()
                .find(|(index, parameter)| {
                    parameter
                        .name
                        .as_deref()
                        .map(|n| n == out_parameter.as_str())
                        .unwrap_or_else(|| format!("arg{index}") == *out_parameter)
                });
            let Some((index, parameter)) = found else {
                return Err(ImportRejection::UnknownOutParameter {
                    symbol: symbol.to_string(),
                    parameter: out_parameter.clone(),
                });
            };
            let doubly = c_pointer_target(&parameter.ty, ctx)
                .is_some_and(|inner| c_pointer_target(inner, ctx).is_some());
            if !doubly {
                return Err(ImportRejection::HandleOutIsNotAPointerToPointer {
                    symbol: symbol.to_string(),
                    domain: use_.domain.clone(),
                    parameter: out_parameter.clone(),
                    found: format!("{:?}", parameter.ty.kind),
                });
            }
            return Ok(HandlePositions {
                out_parameter: Some((index, use_.domain.clone())),
                ..HandlePositions::default()
            });
        }
        if c_pointer_target(&decl.return_type, ctx).is_none() {
            return Err(ImportRejection::HandleResultIsNotAPointer {
                symbol: symbol.to_string(),
                domain: use_.domain.clone(),
                found: format!("{:?}", decl.return_type.kind),
            });
        }
        return Ok(HandlePositions {
            result: Some(use_.domain.clone()),
            ..HandlePositions::default()
        });
    }
    let pointers: Vec<usize> = decl
        .parameters
        .iter()
        .enumerate()
        .filter(|(index, parameter)| {
            let named = parameter
                .name
                .clone()
                .unwrap_or_else(|| format!("arg{index}"));
            c_pointer_target(&parameter.ty, ctx).is_some()
                && !overlay_claims_parameter(annotation, &named)
        })
        .map(|(index, _)| index)
        .collect();
    let [index] = pointers[..] else {
        return Err(ImportRejection::AmbiguousHandleParameter {
            symbol: symbol.to_string(),
            domain: use_.domain.clone(),
            found: pointers.len(),
        });
    };
    let by_address = c_pointer_target(&decl.parameters[index].ty, ctx)
        .is_some_and(|inner| c_pointer_target(inner, ctx).is_some());
    if by_address && use_.role != fol_abi::HandleRole::Consumes {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: format!(
                "borrows handle domain '{}' through a pointer to it; only a routine that consumes the handle may take its address",
                use_.domain
            ),
        });
    }
    Ok(HandlePositions {
        result: None,
        parameter: Some((index, use_.domain.clone())),
        out_parameter: None,
        by_address,
    })
}

fn loader_borrowed_handle_domain(
    symbol: &str,
    parameter: &str,
    ty: &parc::contract::CType,
    explicit_domain: Option<&str>,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
) -> Result<String, ImportRejection> {
    if let Some(pointee) = c_pointer_target(ty, ctx) {
        match resolve_c_alias(pointee, ctx).kind {
            parc::contract::CTypeKind::RecordRef(id) => {
                if let Some(domain) = shapes.handle_records.get(&id) {
                    if explicit_domain.is_none_or(|wanted| wanted == domain) {
                        return Ok(domain.clone());
                    }
                }
            }
            parc::contract::CTypeKind::Void => {
                if let Some(wanted) = explicit_domain {
                    if shapes.void_handle_domains.iter().any(|d| d == wanted) {
                        return Ok(wanted.to_string());
                    }
                } else if let [sole] = shapes.void_handle_domains.as_slice() {
                    return Ok(sole.clone());
                }
            }
            _ => {}
        }
    }
    Err(ImportRejection::UnknownHandleBorrow {
        symbol: symbol.to_string(),
        parameter: parameter.to_string(),
    })
}

fn loader_pass_null_handle_domain(
    ty: &parc::contract::CType,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
) -> Option<String> {
    let pointee = c_pointer_target(ty, ctx)?;
    match resolve_c_alias(pointee, ctx).kind {
        parc::contract::CTypeKind::RecordRef(id) => shapes.handle_records.get(&id).cloned(),
        parc::contract::CTypeKind::Void => {
            if let [sole] = shapes.void_handle_domains.as_slice() {
                Some(sole.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn loader_direction_for(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    contract: &fol_abi::PointerContract,
    ctx: &crate::source::LoaderTypeContext,
) -> Result<AbiDirection, ImportRejection> {
    let Some(declared) = contract.direction else {
        return Ok(match c_pointer_target(ty, ctx) {
            Some(target) if !c_type_is_const(target, ctx) => AbiDirection::Out,
            _ => AbiDirection::In,
        });
    };
    let Some(target) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::ContradictoryDirection {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            declared: declared.as_str(),
            detail: "only a pointer parameter has a direction",
        });
    };
    if declared != AbiDirection::In && c_type_is_const(target, ctx) {
        return Err(ImportRejection::ContradictoryDirection {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            declared: declared.as_str(),
            detail: "C declares its pointee const, so the provider cannot write through it",
        });
    }
    Ok(declared)
}

fn loader_string_parameter(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let Some(target) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer, so it can carry a string",
        });
    };
    let element = project_c_type(
        symbol,
        target,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a character-sized scalar",
        });
    }
    Ok(types.intern(AbiType::CString {
        mutability: if c_type_is_const(target, ctx) {
            AbiMutability::Const
        } else {
            AbiMutability::Mutable
        },
    }))
}

#[allow(clippy::too_many_arguments)]
fn loader_raw_bytes_parameter(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    contract: &fol_abi::PointerContract,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let Some(target) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to void or bytes",
        });
    };
    let is_const = c_type_is_const(target, ctx);
    let is_valid = if matches!(
        resolve_c_alias(target, ctx).kind,
        parc::contract::CTypeKind::Void
    ) {
        true
    } else {
        let element = project_c_type(
            symbol,
            target,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        matches!(
            types.get(element),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
        )
    };
    if !is_valid {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to void or an 8-bit integer",
        });
    }
    let mutability = match contract.direction {
        Some(AbiDirection::In) => AbiMutability::Const,
        Some(AbiDirection::Out | AbiDirection::InOut) if !is_const => AbiMutability::Mutable,
        _ if is_const => AbiMutability::Const,
        _ => AbiMutability::Mutable,
    };
    Ok(types.intern(AbiType::RawBytes { mutability }))
}

fn loader_copied_string_result(
    symbol: &str,
    ty: &parc::contract::CType,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<AbiTypeId, ImportRejection> {
    let Some(target) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::StringResultIsNotAPointer {
            symbol: symbol.to_string(),
            found: format!("{:?}", ty.kind),
        });
    };
    let element = project_c_type(
        symbol,
        target,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::StringResultIsNotAPointer {
            symbol: symbol.to_string(),
            found: format!("a pointer to {:?}", target.kind),
        });
    }
    Ok(types.intern(AbiType::CopiedString))
}

fn loader_buffer_positions(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    use_: &fol_abi::BufferUse,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        decl.parameters.iter().enumerate().position(|(index, p)| {
            p.name
                .as_deref()
                .map(|n| n == wanted)
                .unwrap_or_else(|| format!("arg{index}") == wanted)
        })
    };
    let parameter =
        named(&use_.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            role: "address",
        })?;
    let length = named(&use_.length).ok_or_else(|| ImportRejection::UnknownBufferParameter {
        symbol: symbol.to_string(),
        parameter: use_.length.clone(),
        role: "length",
    })?;
    let length_type = project_c_type(
        symbol,
        &decl.parameters[length].ty,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        false,
    )?;
    if !matches!(
        types.get(length_type),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
    ) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.length.clone(),
            expected: "an integer",
        });
    }
    let Some(target) = c_pointer_target(&decl.parameters[parameter].ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            expected: "a pointer",
        });
    };
    if let Some(element) = c_pointer_target(target, ctx) {
        if let parc::contract::CTypeKind::RecordRef(id) = resolve_c_alias(element, ctx).kind {
            if let Some(domain) = shapes.handle_records.get(&id) {
                let elem = types.intern(AbiType::OpaqueHandle {
                    name: domain.clone(),
                });
                return Ok(BufferPositions {
                    parameter,
                    type_id: types.intern(AbiType::BorrowedSlice {
                        element: elem,
                        mutability: AbiMutability::Const,
                    }),
                });
            }
        }
    }
    let element = if matches!(
        resolve_c_alias(target, ctx).kind,
        parc::contract::CTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_c_type(
            symbol,
            target,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(projected),
            Some(AbiType::Scalar(_) | AbiType::Record { .. })
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: use_.parameter.clone(),
                expected: "a pointer to a sized scalar, record, or void",
            });
        }
        projected
    };
    let mutability = if c_type_is_const(target, ctx) {
        AbiMutability::Const
    } else {
        AbiMutability::Mutable
    };
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::BorrowedSlice {
            element,
            mutability,
        }),
    })
}

fn loader_string_list_positions(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    use_: &fol_abi::StringListUse,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        decl.parameters.iter().enumerate().position(|(index, p)| {
            p.name
                .as_deref()
                .map(|n| n == wanted)
                .unwrap_or_else(|| format!("arg{index}") == wanted)
        })
    };
    let parameter =
        named(&use_.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            role: "string list",
        })?;
    if let Some(len_name) = use_.length.as_deref() {
        let length = named(len_name).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            role: "string list length",
        })?;
        let length_type = project_c_type(
            symbol,
            &decl.parameters[length].ty,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            false,
        )?;
        if !matches!(
            types.get(length_type),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: len_name.to_string(),
                expected: "an integer",
            });
        }
    }
    let is_char_ptr_ptr = c_pointer_target(&decl.parameters[parameter].ty, ctx)
        .and_then(|inner| c_pointer_target(inner, ctx))
        .is_some_and(|ch| {
            matches!(
                resolve_c_alias(ch, ctx).kind,
                parc::contract::CTypeKind::Integer(parc::contract::CIntegerType::Char { .. })
            )
        });
    if !is_char_ptr_ptr {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: use_.parameter.clone(),
            expected: "a pointer to a C string array (const char *const *)",
        });
    }
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::CStringList {
            counted: use_.length.is_some(),
        }),
    })
}

fn loader_written_positions(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    written: &fol_abi::WrittenBuffer,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<BufferPositions, ImportRejection> {
    let named = |wanted: &str| -> Option<usize> {
        decl.parameters.iter().enumerate().position(|(index, p)| {
            p.name
                .as_deref()
                .map(|n| n == wanted)
                .unwrap_or_else(|| format!("arg{index}") == wanted)
        })
    };
    let parameter =
        named(&written.parameter).ok_or_else(|| ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: written.parameter.clone(),
            role: "address",
        })?;
    let length = named(&written.length).ok_or_else(|| ImportRejection::UnknownBufferParameter {
        symbol: symbol.to_string(),
        parameter: written.length.clone(),
        role: "written length",
    })?;
    let counts_back = c_pointer_target(&decl.parameters[length].ty, ctx)
        .filter(|target| !c_type_is_const(target, ctx))
        .is_some_and(|target| {
            matches!(
                project_c_type(
                    symbol,
                    target,
                    target_spec,
                    ctx,
                    types,
                    shapes,
                    &fol_abi::PointerContract::default(),
                    true,
                ),
                Ok(id) if matches!(types.get(id), Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_))))
            )
        });
    if !counts_back {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: written.length.clone(),
            expected: "a writable pointer to an integer",
        });
    }
    let element = c_pointer_target(&decl.parameters[parameter].ty, ctx)
        .filter(|target| !c_type_is_const(target, ctx))
        .and_then(|target| {
            if matches!(
                resolve_c_alias(target, ctx).kind,
                parc::contract::CTypeKind::Void
            ) {
                Some(types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
                    fol_types::IntWidth::U8,
                ))))
            } else {
                project_c_type(
                    symbol,
                    target,
                    target_spec,
                    ctx,
                    types,
                    shapes,
                    &fol_abi::PointerContract::default(),
                    true,
                )
                .ok()
                .filter(|id| matches!(types.get(*id), Some(AbiType::Scalar(_))))
            }
        })
        .ok_or_else(|| ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: written.parameter.clone(),
            expected: "a writable pointer to a sized scalar or void",
        })?;
    Ok(BufferPositions {
        parameter,
        type_id: types.intern(AbiType::BorrowedSlice {
            element,
            mutability: AbiMutability::Mutable,
        }),
    })
}

#[allow(clippy::too_many_arguments)]
fn loader_owned_buffer_result(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    annotation: &fol_abi::RoutineAnnotation,
    overlay: &AnnotationOverlay,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<Option<OwnedBufferResult>, ImportRejection> {
    let Some(use_) = &annotation.owned_buffer else {
        return Ok(None);
    };
    if use_.role != fol_abi::BufferRole::Produces {
        return Ok(None);
    }
    let Some(domain) = overlay.buffer(&use_.domain) else {
        return Err(ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: use_.domain.clone(),
            role: "domain",
        });
    };
    let named = |wanted: &str| -> Option<usize> {
        decl.parameters.iter().enumerate().position(|(index, p)| {
            p.name
                .as_deref()
                .map(|n| n == wanted)
                .unwrap_or_else(|| format!("arg{index}") == wanted)
        })
    };
    for (name, role) in [
        (Some(&use_.length), "length"),
        (use_.capacity.as_ref(), "capacity"),
    ] {
        let Some(name) = name else { continue };
        let Some(index) = named(name) else {
            return Err(ImportRejection::UnknownBufferParameter {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                role,
            });
        };
        let Some(target) = c_pointer_target(&decl.parameters[index].ty, ctx) else {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                expected: "a pointer, so the provider can report through it",
            });
        };
        let reported = project_c_type(
            symbol,
            target,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(reported),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if !width.is_signed()
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: name.clone(),
                expected: "a pointer to an unsigned integer",
            });
        }
    }
    let Some(target) = c_pointer_target(&decl.return_type, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: "<result>".to_string(),
            expected: "a pointer",
        });
    };
    let element = if matches!(
        resolve_c_alias(target, ctx).kind,
        parc::contract::CTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_c_type(
            symbol,
            target,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(types.get(projected), Some(AbiType::Scalar(_))) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: "<result>".to_string(),
                expected: "a pointer to a sized scalar or void",
            });
        }
        projected
    };
    Ok(Some(OwnedBufferResult {
        type_id: types.intern(AbiType::Pointer {
            target: element,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::Nullable,
            ownership: AbiOwnership::Transferred,
            escape: AbiEscape::CallScoped,
            destructor: Some(domain.destroy.clone()),
        }),
    }))
}

#[allow(clippy::too_many_arguments)]
fn project_c_type(
    symbol: &str,
    ty: &parc::contract::CType,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    contract: &fol_abi::PointerContract,
    by_address: bool,
) -> Result<AbiTypeId, ImportRejection> {
    let resolved = resolve_c_alias(ty, ctx);
    if !resolved.support.is_supported() {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: "one of its types could not be fully modelled".to_string(),
        });
    }
    if resolved.qualifiers.is_volatile || resolved.qualifiers.is_atomic {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: symbol.to_string(),
            detail: "a volatile or atomic type does not have FOL's access rules".to_string(),
        });
    }
    let abi_type = match &resolved.kind {
        parc::contract::CTypeKind::Void => AbiType::Void,
        parc::contract::CTypeKind::Bool => AbiType::Scalar(fol_abi::AbiScalar::Bool),
        parc::contract::CTypeKind::Integer(int_ty) => {
            AbiType::Scalar(project_c_integer(symbol, int_ty, target_spec)?)
        }
        parc::contract::CTypeKind::Floating(flt_ty) => {
            AbiType::Scalar(project_c_float(symbol, flt_ty, target_spec)?)
        }
        parc::contract::CTypeKind::Pointer(target) => {
            let target_id = project_c_type(
                symbol,
                target,
                target_spec,
                ctx,
                types,
                shapes,
                contract,
                true,
            )?;
            AbiType::Pointer {
                target: target_id,
                mutability: if c_type_is_const(target, ctx) {
                    AbiMutability::Const
                } else {
                    AbiMutability::Mutable
                },
                nullability: if contract.nullable {
                    AbiNullability::Nullable
                } else {
                    AbiNullability::NonNull
                },
                ownership: if contract.transferred {
                    AbiOwnership::Transferred
                } else {
                    AbiOwnership::Borrowed
                },
                escape: if contract.retained {
                    AbiEscape::Retained
                } else {
                    AbiEscape::CallScoped
                },
                destructor: None,
            }
        }
        parc::contract::CTypeKind::RecordRef(id) => {
            let Some(record) = shapes.records.get(id) else {
                return Err(ImportRejection::UnsupportedDeclaration {
                    symbol: symbol.to_string(),
                    detail: "record type has no complete measured layout".to_string(),
                });
            };
            return project_named(symbol, *id, record.rust_name(), types, shapes, by_address);
        }
        parc::contract::CTypeKind::EnumRef(id) => {
            let Some(entry) = shapes.enums.get(id) else {
                return Err(ImportRejection::UnsupportedDeclaration {
                    symbol: symbol.to_string(),
                    detail: "enum type has no measured storage layout".to_string(),
                });
            };
            AbiType::Scalar(project_scalar(symbol, entry.storage(), shapes.char_signed)?)
        }
        other => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: format!("C type {other:?} has no FOL counterpart"),
            });
        }
    };
    Ok(types.intern(abi_type))
}

fn project_c_integer(
    symbol: &str,
    int_ty: &parc::contract::CIntegerType,
    target_spec: &parc::contract::TargetSpec,
) -> Result<fol_abi::AbiScalar, ImportRejection> {
    let model = target_spec.c_data_model();
    let (signed, layout) = match int_ty {
        parc::contract::CIntegerType::Char { signedness } => {
            let signed = match signedness {
                parc::contract::CharTypeSignedness::Signed => true,
                parc::contract::CharTypeSignedness::Unsigned => false,
                parc::contract::CharTypeSignedness::Plain => {
                    model.char_signedness == parc::contract::CharSignedness::Signed
                }
            };
            (signed, model.char_layout)
        }
        parc::contract::CIntegerType::Short { signedness } => (
            *signedness == parc::contract::Signedness::Signed,
            model.short_layout,
        ),
        parc::contract::CIntegerType::Int { signedness } => (
            *signedness == parc::contract::Signedness::Signed,
            model.int_layout,
        ),
        parc::contract::CIntegerType::Long { signedness } => (
            *signedness == parc::contract::Signedness::Signed,
            model.long_layout,
        ),
        parc::contract::CIntegerType::LongLong { signedness } => (
            *signedness == parc::contract::Signedness::Signed,
            model.long_long_layout,
        ),
        other => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: format!("integer type {other:?} has no FOL counterpart"),
            });
        }
    };
    scalar_for_measured_integer(symbol, signed, layout.storage_bits, layout.alignment_bits)
}

fn project_c_float(
    symbol: &str,
    flt_ty: &parc::contract::CFloatingType,
    target_spec: &parc::contract::TargetSpec,
) -> Result<fol_abi::AbiScalar, ImportRejection> {
    let model = target_spec.c_data_model();
    let layout = match flt_ty {
        parc::contract::CFloatingType::Float => model.float_layout.scalar,
        parc::contract::CFloatingType::Double => model.double_layout.scalar,
        other => {
            return Err(ImportRejection::UnsupportedDeclaration {
                symbol: symbol.to_string(),
                detail: format!("floating type {other:?} has no FOL counterpart"),
            });
        }
    };
    scalar_for_measured_float(symbol, layout.storage_bits, layout.alignment_bits)
}

fn render_parc_c_type(
    ty: &parc::contract::CType,
    raw_crate: &str,
    shapes: &Shapes<'_>,
    ctx: &crate::source::LoaderTypeContext,
    is_param: bool,
) -> Result<String, String> {
    let resolved = resolve_c_alias(ty, ctx);
    Ok(match &resolved.kind {
        parc::contract::CTypeKind::Void => "core::ffi::c_void".to_string(),
        parc::contract::CTypeKind::Bool => "bool".to_string(),
        parc::contract::CTypeKind::Integer(int_ty) => match int_ty {
            parc::contract::CIntegerType::Char {
                signedness: parc::contract::CharTypeSignedness::Plain,
            } => "core::ffi::c_char".to_string(),
            parc::contract::CIntegerType::Char {
                signedness: parc::contract::CharTypeSignedness::Signed,
            } => "core::ffi::c_schar".to_string(),
            parc::contract::CIntegerType::Char {
                signedness: parc::contract::CharTypeSignedness::Unsigned,
            } => "core::ffi::c_uchar".to_string(),
            parc::contract::CIntegerType::Short {
                signedness: parc::contract::Signedness::Signed,
            } => "core::ffi::c_short".to_string(),
            parc::contract::CIntegerType::Short {
                signedness: parc::contract::Signedness::Unsigned,
            } => "core::ffi::c_ushort".to_string(),
            parc::contract::CIntegerType::Int {
                signedness: parc::contract::Signedness::Signed,
            } => "core::ffi::c_int".to_string(),
            parc::contract::CIntegerType::Int {
                signedness: parc::contract::Signedness::Unsigned,
            } => "core::ffi::c_uint".to_string(),
            parc::contract::CIntegerType::Long {
                signedness: parc::contract::Signedness::Signed,
            } => "core::ffi::c_long".to_string(),
            parc::contract::CIntegerType::Long {
                signedness: parc::contract::Signedness::Unsigned,
            } => "core::ffi::c_ulong".to_string(),
            parc::contract::CIntegerType::LongLong {
                signedness: parc::contract::Signedness::Signed,
            } => "core::ffi::c_longlong".to_string(),
            parc::contract::CIntegerType::LongLong {
                signedness: parc::contract::Signedness::Unsigned,
            } => "core::ffi::c_ulonglong".to_string(),
            other => {
                return Err(format!(
                    "unsupported C integer type {other:?} in raw function signature"
                ))
            }
        },
        parc::contract::CTypeKind::Floating(parc::contract::CFloatingType::Float) => {
            "f32".to_string()
        }
        parc::contract::CTypeKind::Floating(parc::contract::CFloatingType::Double) => {
            "f64".to_string()
        }
        parc::contract::CTypeKind::Pointer(target) => {
            if let parc::contract::CTypeKind::Function(fn_ty) = &resolve_c_alias(target, ctx).kind {
                let params: Vec<String> = fn_ty
                    .parameters
                    .iter()
                    .map(|p| render_parc_c_type(&p.ty, raw_crate, shapes, ctx, true))
                    .collect::<Result<_, _>>()?;
                let ret = resolve_c_alias(&fn_ty.return_type, ctx);
                let ret_str = if matches!(ret.kind, parc::contract::CTypeKind::Void) {
                    String::new()
                } else {
                    format!(
                        " -> {}",
                        render_parc_c_type(&fn_ty.return_type, raw_crate, shapes, ctx, false)?
                    )
                };
                return Ok(format!(
                    "Option<unsafe extern \"C\" fn({}){ret_str}>",
                    params.join(", ")
                ));
            }
            let mutability = if c_type_is_const(target, ctx) {
                "const"
            } else {
                "mut"
            };
            format!(
                "*{mutability} {}",
                render_parc_c_type(target, raw_crate, shapes, ctx, false)?
            )
        }
        parc::contract::CTypeKind::Array { element, bound, .. } => {
            if is_param {
                let mutability = if c_type_is_const(element, ctx) {
                    "const"
                } else {
                    "mut"
                };
                format!(
                    "*{mutability} {}",
                    render_parc_c_type(element, raw_crate, shapes, ctx, false)?
                )
            } else if let parc::contract::ArrayBound::Fixed { elements } = bound {
                format!(
                    "[{}; {elements}]",
                    render_parc_c_type(element, raw_crate, shapes, ctx, false)?
                )
            } else {
                format!(
                    "[{}; 0]",
                    render_parc_c_type(element, raw_crate, shapes, ctx, false)?
                )
            }
        }
        parc::contract::CTypeKind::RecordRef(id) => {
            if let Some(record) = shapes.records.get(id) {
                format!("{raw_crate}::{}", record.rust_name().as_str())
            } else {
                "core::ffi::c_void".to_string()
            }
        }
        parc::contract::CTypeKind::EnumRef(id) => {
            if let Some(entry) = shapes.enums.get(id) {
                format!("{raw_crate}::{}", entry.rust_name().as_str())
            } else {
                "core::ffi::c_int".to_string()
            }
        }
        other => {
            return Err(format!(
                "unsupported C type {other:?} in raw function signature"
            ))
        }
    })
}

fn verify_nullable_result(
    annotation: &fol_abi::RoutineAnnotation,
    parameters: &[AbiParameter],
    result: AbiTypeId,
    types: &AbiTypeTable,
) -> Result<(), ImportRejection> {
    if !annotation.nullable_result {
        return Ok(());
    }
    let success_type = match &annotation.error {
        fol_abi::ImportErrorConvention::Infallible => types.get(result),
        fol_abi::ImportErrorConvention::Status { out_parameter, .. } => parameters
            .iter()
            .find(|p| p.name == *out_parameter)
            .and_then(|p| match types.get(p.type_id) {
                Some(AbiType::Pointer { target, .. }) => types.get(*target),
                _ => None,
            }),
    };
    if !matches!(success_type, Some(AbiType::OpaqueHandle { .. })) {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol: annotation.symbol.clone(),
            detail: "'nullable_result = true' requires a routine that produces an opaque handle"
                .to_string(),
        });
    }
    Ok(())
}

fn raw_slice_parameter(
    symbol: &str,
    name: &str,
    ty: &RustType,
    contract: &fol_abi::PointerContract,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let ty = resolve_alias(ty, &shapes.aliases);
    let RustTypeKind::Pointer(target) = ty.kind() else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a scalar or record",
        });
    };
    let element = project_type(
        symbol,
        target,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    if !matches!(
        types.get(element),
        Some(AbiType::Scalar(_) | AbiType::Record { .. })
    ) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a scalar or complete record",
        });
    }
    let target_is_const = rust_type_is_const(target, &shapes.aliases);
    let mutability = match contract.direction {
        Some(AbiDirection::In) => AbiMutability::Const,
        Some(AbiDirection::Out | AbiDirection::InOut) if !target_is_const => AbiMutability::Mutable,
        _ if target_is_const => AbiMutability::Const,
        _ => AbiMutability::Mutable,
    };
    Ok(types.intern(AbiType::RawSlice {
        element,
        mutability,
    }))
}

fn offset_pointer_parameter(
    symbol: &str,
    name: &str,
    ty: &RustType,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let ty = resolve_alias(ty, &shapes.aliases);
    let is_void_ptr = matches!(
        ty.kind(),
        RustTypeKind::Pointer(target)
            if matches!(resolve_alias(target, &shapes.aliases).kind(), RustTypeKind::Void)
    );
    if !is_void_ptr {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a `const void *` or `void *` offset pointer",
        });
    }
    Ok(types.intern(AbiType::OffsetPointer))
}

fn out_string_parameter(
    symbol: &str,
    name: &str,
    ty: &RustType,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let ty = resolve_alias(ty, &shapes.aliases);
    let RustTypeKind::Pointer(inner) = ty.kind() else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a writable pointer to a C string pointer (`char **` or `unsigned char **`)",
        });
    };
    if inner.qualifiers().is_const {
        return Err(ImportRejection::UnwritableOutParameter {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
        });
    }
    let RustTypeKind::Pointer(ch) = resolve_alias(inner, &shapes.aliases).kind() else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a C string pointer (`char **` or `unsigned char **`)",
        });
    };
    let element = project_type(
        symbol,
        ch,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a pointer to an 8-bit character",
        });
    }
    let copied = types.intern(AbiType::CopiedString);
    Ok(types.intern(AbiType::Pointer {
        target: copied,
        mutability: AbiMutability::Mutable,
        nullability: AbiNullability::NonNull,
        ownership: AbiOwnership::Borrowed,
        escape: AbiEscape::CallScoped,
        destructor: None,
    }))
}

fn borrowed_array_result(
    symbol: &str,
    function: &RustFunction,
    annotation: &fol_abi::RoutineAnnotation,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<Option<AbiTypeId>, ImportRejection> {
    let Some(len_name) = annotation.borrowed_array_length.as_deref() else {
        return Ok(None);
    };
    let Some(index) = function.parameters().iter().enumerate().position(|(i, p)| {
        p.source_name()
            .map(|n| n.original == len_name)
            .unwrap_or_else(|| format!("arg{i}") == len_name)
    }) else {
        return Err(ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            role: "borrowed array length",
        });
    };
    let RustTypeKind::Pointer(len_target) =
        resolve_alias(function.parameters()[index].ty(), &shapes.aliases).kind()
    else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    };
    if len_target.qualifiers().is_const {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    }
    let len_ty = project_type(
        symbol,
        len_target,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    if !matches!(
        types.get(len_ty),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
    ) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    }
    let RustTypeKind::Pointer(target) =
        resolve_alias(function.return_type(), &shapes.aliases).kind()
    else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: "<result>".to_string(),
            expected: "a pointer to a scalar or record",
        });
    };
    let element = if matches!(
        resolve_alias(target, &shapes.aliases).kind(),
        RustTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_type(
            symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(projected),
            Some(AbiType::Scalar(_) | AbiType::Record { .. })
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: "<result>".to_string(),
                expected: "a pointer to a scalar, complete record, or void",
            });
        }
        projected
    };
    Ok(Some(types.intern(AbiType::CopiedSlice { element })))
}

fn lookup_handle_field<'a>(
    domain: &fol_abi::HandleDomain,
    field: &str,
    symbol: &str,
    routines: &[ImportedRoutine],
    shapes: &Shapes<'a>,
) -> Result<(&'a gerc::RustRecord, &'a gerc::RustField), ImportRejection> {
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.to_string(),
        detail,
    };
    if routines
        .iter()
        .any(|routine| routine.symbol == symbol || routine.fol_name == symbol)
    {
        return Err(reject(format!(
            "the getter for '{}' field '{field}' is named like a routine the overlay already binds",
            domain.name
        )));
    }
    let record = shapes
        .handle_records
        .iter()
        .find(|(_, name)| *name == &domain.name)
        .and_then(|(declaration, _)| shapes.records.get(declaration))
        .copied()
        .ok_or_else(|| {
            reject(format!(
                "handle domain '{}' has no record to read '{field}' from",
                domain.name
            ))
        })?;
    if record.kind() != gerc::RustRecordKind::Struct {
        return Err(reject(format!(
            "'{}' is not a complete struct, so '{field}' cannot be read through a '{}' handle",
            record.rust_name().as_str(),
            domain.name
        )));
    }
    let member = record
        .fields()
        .iter()
        .find(|member| {
            member
                .source_name()
                .is_some_and(|name| name.original == field)
        })
        .ok_or_else(|| {
            reject(format!(
                "'{}' has no field '{field}'",
                record.rust_name().as_str()
            ))
        })?;
    Ok((record, member))
}

fn string_field_getter(
    domain: &fol_abi::HandleDomain,
    field: &str,
    routines: &[ImportedRoutine],
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    source: &CompleteSourcePackage,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = format!("{}_{field}", domain.name);
    let (record, member) = lookup_handle_field(domain, field, &symbol, routines, shapes)?;
    let RustTypeKind::Pointer(target) = resolve_alias(member.ty(), &shapes.aliases).kind() else {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: format!("string_field '{field}' is not a pointer to characters"),
        });
    };
    let elem = project_type(
        &symbol,
        target,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(elem),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: format!("string_field '{field}' is not a pointer to an 8-bit character"),
        });
    }
    let handle_type = types.intern(AbiType::OpaqueHandle {
        name: domain.name.clone(),
    });
    let result = types.intern(AbiType::CopiedString);
    Ok(ImportedRoutine {
        symbol: symbol.clone(),
        fol_name: symbol,
        convention: AbiCallingConvention::C,
        parameters: vec![AbiParameter {
            name: "handle".to_string(),
            type_id: handle_type,
            direction: AbiDirection::In,
        }],
        result,
        error: fol_abi::ImportErrorConvention::Infallible,
        effects: fol_abi::ImportEffects {
            allocates: true,
            hosted: false,
        },
        handle: Some(fol_abi::HandleUse {
            domain: domain.name.clone(),
            role: fol_abi::HandleRole::Borrows,
        }),
        callback: None,
        buffers: Vec::new(),
        strings: Default::default(),
        string_lists: Vec::new(),
        loader: None,
        nullable_result: false,
        borrowed_array_length: None,
        out_string: false,
        handle_borrows: Default::default(),
        pass_null: Default::default(),
        owned_buffer: None,
        owned_destroy: None,
        context_setter_for: None,
        result_is_function_pointer: false,
        releases_kept: None,
        written: None,
        upcasts: Default::default(),
        callback_table: None,
        field_read: Some(fol_abi::FieldRead {
            field: member.rust_name().as_str().to_string(),
            by_address: false,
            kind: fol_abi::FieldReadKind::CopiedString,
        }),
        origin: origin_of(record.occurrences(), source),
    })
}

fn byte_field_getter(
    domain: &fol_abi::HandleDomain,
    field: &str,
    routines: &[ImportedRoutine],
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    source: &CompleteSourcePackage,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = format!("{}_{field}", domain.name);
    let (record, member) = lookup_handle_field(domain, field, &symbol, routines, shapes)?;
    let RustTypeKind::Pointer(target) = resolve_alias(member.ty(), &shapes.aliases).kind() else {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: format!("byte_field '{field}' is not a pointer"),
        });
    };
    let is_valid = if matches!(
        resolve_alias(target, &shapes.aliases).kind(),
        RustTypeKind::Void
    ) {
        true
    } else {
        let elem = project_type(
            &symbol,
            target,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        matches!(
            types.get(elem),
            Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
        )
    };
    if !is_valid {
        return Err(ImportRejection::UnsupportedDeclaration {
            symbol,
            detail: format!("byte_field '{field}' is not a pointer to void or 8-bit bytes"),
        });
    }
    let handle_type = types.intern(AbiType::OpaqueHandle {
        name: domain.name.clone(),
    });
    let count_type = types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
        fol_types::IntWidth::I64,
    )));
    let u8_type = types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
        fol_types::IntWidth::U8,
    )));
    let result = types.intern(AbiType::CopiedSlice { element: u8_type });
    Ok(ImportedRoutine {
        symbol: symbol.clone(),
        fol_name: symbol,
        convention: AbiCallingConvention::C,
        parameters: vec![
            AbiParameter {
                name: "handle".to_string(),
                type_id: handle_type,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "count".to_string(),
                type_id: count_type,
                direction: AbiDirection::In,
            },
        ],
        result,
        error: fol_abi::ImportErrorConvention::Infallible,
        effects: fol_abi::ImportEffects {
            allocates: true,
            hosted: false,
        },
        handle: Some(fol_abi::HandleUse {
            domain: domain.name.clone(),
            role: fol_abi::HandleRole::Borrows,
        }),
        callback: None,
        buffers: Vec::new(),
        strings: Default::default(),
        string_lists: Vec::new(),
        loader: None,
        nullable_result: false,
        borrowed_array_length: None,
        out_string: false,
        handle_borrows: Default::default(),
        pass_null: Default::default(),
        owned_buffer: None,
        owned_destroy: None,
        context_setter_for: None,
        result_is_function_pointer: false,
        releases_kept: None,
        written: None,
        upcasts: Default::default(),
        callback_table: None,
        field_read: Some(fol_abi::FieldRead {
            field: member.rust_name().as_str().to_string(),
            by_address: false,
            kind: fol_abi::FieldReadKind::ByteSlice,
        }),
        origin: origin_of(record.occurrences(), source),
    })
}

fn array_field_getter(
    domain: &fol_abi::HandleDomain,
    field: &str,
    routines: &[ImportedRoutine],
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
    overlay: &AnnotationOverlay,
    source: &CompleteSourcePackage,
) -> Result<ImportedRoutine, ImportRejection> {
    let symbol = format!("{}_{field}_at", domain.name);
    let reject = |detail: String| ImportRejection::UnsupportedDeclaration {
        symbol: symbol.clone(),
        detail,
    };
    let (record, member) = lookup_handle_field(domain, field, &symbol, routines, shapes)?;
    let RustTypeKind::Pointer(target) = resolve_alias(member.ty(), &shapes.aliases).kind() else {
        return Err(reject(format!(
            "array_field '{field}' is not a pointer to an array"
        )));
    };
    let target_resolved = resolve_alias(target, &shapes.aliases);
    let domain_of = |ty: &RustType| -> Option<&String> {
        match resolve_alias(ty, &shapes.aliases).kind() {
            RustTypeKind::Named { declaration, .. } => shapes.handle_records.get(declaration),
            _ => None,
        }
    };
    let handle_type = types.intern(AbiType::OpaqueHandle {
        name: domain.name.clone(),
    });
    let index_type = types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
        fol_types::IntWidth::I64,
    )));
    let (result, handle, handle_borrows, by_address, double_indirection, nullable_result) =
        if let RustTypeKind::Pointer(inner) = target_resolved.kind() {
            let Some(reached) = domain_of(inner) else {
                return Err(reject(format!(
                    "array_field '{field}' is a pointer-to-pointer whose element is not a declared handle domain"
                )));
            };
            if overlay.handle(reached).is_some_and(|h| h.destroy.is_some()) {
                return Err(reject(format!(
                    "array_field '{field}' yields '{reached}' handles, which must be borrow-only"
                )));
            }
            (
                types.intern(AbiType::OpaqueHandle {
                    name: reached.clone(),
                }),
                fol_abi::HandleUse {
                    domain: reached.clone(),
                    role: fol_abi::HandleRole::Produces,
                },
                std::collections::BTreeSet::from(["handle".to_string()]),
                false,
                true,
                true,
            )
        } else if let Some(reached) = domain_of(target_resolved) {
            if overlay.handle(reached).is_some_and(|h| h.destroy.is_some()) {
                return Err(reject(format!(
                    "array_field '{field}' yields '{reached}' handles, which must be borrow-only"
                )));
            }
            (
                types.intern(AbiType::OpaqueHandle {
                    name: reached.clone(),
                }),
                fol_abi::HandleUse {
                    domain: reached.clone(),
                    role: fol_abi::HandleRole::Produces,
                },
                std::collections::BTreeSet::from(["handle".to_string()]),
                true,
                false,
                true,
            )
        } else {
            let projected = project_type(
                &symbol,
                target,
                types,
                shapes,
                &fol_abi::PointerContract::default(),
                true,
            )?;
            if !matches!(
                types.get(projected),
                Some(AbiType::Scalar(_) | AbiType::Record { .. })
            ) {
                return Err(reject(format!(
                    "array_field '{field}' element is not a scalar, complete record, or borrow-only handle"
                )));
            }
            (
                projected,
                fol_abi::HandleUse {
                    domain: domain.name.clone(),
                    role: fol_abi::HandleRole::Borrows,
                },
                std::collections::BTreeSet::new(),
                false,
                false,
                false,
            )
        };
    Ok(ImportedRoutine {
        symbol: symbol.clone(),
        fol_name: symbol,
        convention: AbiCallingConvention::C,
        parameters: vec![
            AbiParameter {
                name: "handle".to_string(),
                type_id: handle_type,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "index".to_string(),
                type_id: index_type,
                direction: AbiDirection::In,
            },
        ],
        result,
        error: fol_abi::ImportErrorConvention::Infallible,
        effects: fol_abi::ImportEffects::default(),
        handle: Some(handle),
        callback: None,
        buffers: Vec::new(),
        strings: Default::default(),
        string_lists: Vec::new(),
        loader: None,
        nullable_result,
        borrowed_array_length: None,
        out_string: false,
        handle_borrows,
        pass_null: Default::default(),
        owned_buffer: None,
        owned_destroy: None,
        context_setter_for: None,
        result_is_function_pointer: false,
        releases_kept: None,
        written: None,
        upcasts: Default::default(),
        callback_table: None,
        field_read: Some(fol_abi::FieldRead {
            field: member.rust_name().as_str().to_string(),
            by_address,
            kind: fol_abi::FieldReadKind::ArrayElement { double_indirection },
        }),
        origin: origin_of(record.occurrences(), source),
    })
}

#[allow(clippy::too_many_arguments)]
fn loader_raw_slice_parameter(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    contract: &fol_abi::PointerContract,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let Some(target) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a scalar or record",
        });
    };
    let element = project_c_type(
        symbol,
        target,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    if !matches!(
        types.get(element),
        Some(AbiType::Scalar(_) | AbiType::Record { .. })
    ) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a scalar or complete record",
        });
    }
    let is_const = c_type_is_const(target, ctx);
    let mutability = match contract.direction {
        Some(AbiDirection::In) => AbiMutability::Const,
        Some(AbiDirection::Out | AbiDirection::InOut) if !is_const => AbiMutability::Mutable,
        _ if is_const => AbiMutability::Const,
        _ => AbiMutability::Mutable,
    };
    Ok(types.intern(AbiType::RawSlice {
        element,
        mutability,
    }))
}

fn loader_offset_pointer_parameter(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let is_void_ptr = c_pointer_target(ty, ctx).is_some_and(|t| {
        matches!(
            resolve_c_alias(t, ctx).kind,
            parc::contract::CTypeKind::Void
        )
    });
    if !is_void_ptr {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a `const void *` or `void *` offset pointer",
        });
    }
    Ok(types.intern(AbiType::OffsetPointer))
}

fn loader_out_string_parameter(
    symbol: &str,
    name: &str,
    ty: &parc::contract::CType,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    shapes: &Shapes<'_>,
    types: &mut AbiTypeTable,
) -> Result<AbiTypeId, ImportRejection> {
    let Some(inner) = c_pointer_target(ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a writable pointer to a C string pointer (`char **` or `unsigned char **`)",
        });
    };
    if c_type_is_const(inner, ctx) {
        return Err(ImportRejection::UnwritableOutParameter {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
        });
    }
    let Some(ch) = c_pointer_target(inner, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a C string pointer (`char **` or `unsigned char **`)",
        });
    };
    let element = project_c_type(
        symbol,
        ch,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    let byte_sized = matches!(
        types.get(element),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(width))) if width.bits() == Some(8)
    );
    if !byte_sized {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: name.to_string(),
            expected: "a pointer to a pointer to an 8-bit character",
        });
    }
    let copied = types.intern(AbiType::CopiedString);
    Ok(types.intern(AbiType::Pointer {
        target: copied,
        mutability: AbiMutability::Mutable,
        nullability: AbiNullability::NonNull,
        ownership: AbiOwnership::Borrowed,
        escape: AbiEscape::CallScoped,
        destructor: None,
    }))
}

fn loader_borrowed_array_result(
    symbol: &str,
    decl: &crate::source::LoaderFunctionDecl,
    annotation: &fol_abi::RoutineAnnotation,
    target_spec: &parc::contract::TargetSpec,
    ctx: &crate::source::LoaderTypeContext,
    types: &mut AbiTypeTable,
    shapes: &Shapes<'_>,
) -> Result<Option<AbiTypeId>, ImportRejection> {
    let Some(len_name) = annotation.borrowed_array_length.as_deref() else {
        return Ok(None);
    };
    let Some(index) = decl.parameters.iter().enumerate().position(|(i, p)| {
        p.name
            .as_deref()
            .map(|n| n == len_name)
            .unwrap_or_else(|| format!("arg{i}") == len_name)
    }) else {
        return Err(ImportRejection::UnknownBufferParameter {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            role: "borrowed array length",
        });
    };
    let Some(len_target) = c_pointer_target(&decl.parameters[index].ty, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    };
    if c_type_is_const(len_target, ctx) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    }
    let len_ty = project_c_type(
        symbol,
        len_target,
        target_spec,
        ctx,
        types,
        shapes,
        &fol_abi::PointerContract::default(),
        true,
    )?;
    if !matches!(
        types.get(len_ty),
        Some(AbiType::Scalar(fol_abi::AbiScalar::Int(_)))
    ) {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: len_name.to_string(),
            expected: "a writable pointer to an integer",
        });
    }
    let Some(target) = c_pointer_target(&decl.return_type, ctx) else {
        return Err(ImportRejection::BufferShapeMismatch {
            symbol: symbol.to_string(),
            parameter: "<result>".to_string(),
            expected: "a pointer to a scalar or record",
        });
    };
    let element = if matches!(
        resolve_c_alias(target, ctx).kind,
        parc::contract::CTypeKind::Void
    ) {
        types.intern(AbiType::Scalar(fol_abi::AbiScalar::Int(
            fol_types::IntWidth::U8,
        )))
    } else {
        let projected = project_c_type(
            symbol,
            target,
            target_spec,
            ctx,
            types,
            shapes,
            &fol_abi::PointerContract::default(),
            true,
        )?;
        if !matches!(
            types.get(projected),
            Some(AbiType::Scalar(_) | AbiType::Record { .. })
        ) {
            return Err(ImportRejection::BufferShapeMismatch {
                symbol: symbol.to_string(),
                parameter: "<result>".to_string(),
                expected: "a pointer to a scalar, complete record, or void",
            });
        }
        projected
    };
    Ok(Some(types.intern(AbiType::CopiedSlice { element })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_shapes(char_signed: bool) -> Shapes<'static> {
        Shapes {
            aliases: TypeAliases::new(),
            alias_names: std::collections::HashMap::new(),
            records: std::collections::HashMap::new(),
            enums: std::collections::HashMap::new(),
            in_progress: std::cell::RefCell::new(Vec::new()),
            handle_records: std::collections::HashMap::new(),
            void_handle_domains: Vec::new(),
            char_signed,
        }
    }

    #[test]
    fn project_scalar_respects_target_char_signedness_and_64bit_ints() {
        let signed = project_scalar(
            "f",
            RustScalar::CChar {
                storage_bits: 8,
                alignment_bits: 8,
            },
            true,
        )
        .unwrap();
        assert_eq!(signed, fol_abi::AbiScalar::Int(fol_types::IntWidth::I8));

        let unsigned = project_scalar(
            "f",
            RustScalar::CChar {
                storage_bits: 8,
                alignment_bits: 8,
            },
            false,
        )
        .unwrap();
        assert_eq!(unsigned, fol_abi::AbiScalar::Int(fol_types::IntWidth::U8));

        assert_eq!(
            project_scalar("f", RustScalar::I64, true).unwrap(),
            fol_abi::AbiScalar::Int(fol_types::IntWidth::I64)
        );
        assert_eq!(
            project_scalar("f", RustScalar::U64, true).unwrap(),
            fol_abi::AbiScalar::Int(fol_types::IntWidth::U64)
        );
    }

    fn plain_qualifiers() -> parc::contract::TypeQualifiers {
        parc::contract::TypeQualifiers {
            is_const: false,
            is_volatile: false,
            is_restrict: false,
            is_atomic: false,
        }
    }

    #[test]
    fn render_parc_c_type_rejects_unsupported_integer_and_float_types() {
        let shapes = empty_shapes(true);
        let ctx = crate::source::LoaderTypeContext::default();
        let int128 = parc::contract::CType {
            kind: parc::contract::CTypeKind::Integer(parc::contract::CIntegerType::Int128 {
                signedness: parc::contract::Signedness::Signed,
            }),
            qualifiers: plain_qualifiers(),
            nullability: parc::contract::Nullability::Unspecified,
            support: parc::contract::SupportStatus::Supported,
        };
        assert!(render_parc_c_type(&int128, "fol_raw", &shapes, &ctx, false).is_err());

        let long_double = parc::contract::CType {
            kind: parc::contract::CTypeKind::Floating(parc::contract::CFloatingType::LongDouble),
            qualifiers: plain_qualifiers(),
            nullability: parc::contract::Nullability::Unspecified,
            support: parc::contract::SupportStatus::Supported,
        };
        assert!(render_parc_c_type(&long_double, "fol_raw", &shapes, &ctx, false).is_err());
    }

    #[test]
    fn project_loader_routine_rejects_callback_annotations() {
        let fixture = fol_testkit::TempFixture::new("fol_loader_cb_reject");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let header = fixture.path().join("h.h");
        std::fs::write(&header, b"int dummy(void);\n").unwrap();
        let source = crate::source::scan_complete_header(
            fixture.path(),
            &header,
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &crate::source::HeaderSearch::default(),
        )
        .unwrap();

        let decl = crate::source::LoaderFunctionDecl {
            symbol: "gl_cb".to_string(),
            calling_convention: parc::contract::CallingConvention::C,
            variadic: false,
            parameters: Vec::new(),
            return_type: parc::contract::CType {
                kind: parc::contract::CTypeKind::Void,
                qualifiers: plain_qualifiers(),
                nullability: parc::contract::Nullability::Unspecified,
                support: parc::contract::SupportStatus::Supported,
            },
            occurrences: Vec::new(),
        };
        let spec = fol_abi::RoutineSpec {
            fol_name: Some("cb".to_string()),
            error: Some("infallible".to_string()),
            callback: Some(vec!["fn_cb".to_string()]),
            callback_context: Some("ctx".to_string()),
            ..Default::default()
        };
        let mut builder = fol_abi::AnnotationOverlayBuilder::new();
        builder.add_routine("gl_cb", spec).unwrap();
        let overlay = builder.build().unwrap();
        let annotation = overlay.routine("gl_cb").unwrap();
        let ctx = crate::source::LoaderTypeContext::default();
        let shapes = empty_shapes(true);
        let mut types = AbiTypeTable::new();

        let err = project_loader_routine(
            &decl,
            annotation,
            &overlay,
            &source,
            &ctx,
            &mut types,
            CapabilityModel::Memo,
            &shapes,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ImportRejection::UnsupportedDeclaration { .. }
        ));
    }
}
