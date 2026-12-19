use crate::{
    instructions::{
        reads_relation_position, reads_set_position, relation_walk_name,
        render_core_instruction_for_execution_with_cache, render_mutex_guard_name, set_walk_name,
        validate_global_storage_type,
    },
    mangle_global_name, mangle_local_name, mangle_routine_name, render_rust_type_in_workspace,
    BackendError, BackendErrorKind, BackendResult,
};
use fol_lower::{
    LoweredGlobal, LoweredRoutine, LoweredRoutineType, LoweredTerminator, LoweredType,
    LoweredTypeId, LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;
use fol_types::TargetExecution;

fn collect_generic_params_from_type(
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    params: &mut Vec<String>,
) {
    let Some(ty) = type_table.get(type_id) else {
        return;
    };
    match ty {
        LoweredType::ForeignRecord { .. } => {}
        LoweredType::GenericParameter { name } => {
            if !params.iter().any(|existing| existing == name) {
                params.push(name.clone());
            }
        }
        LoweredType::Array { element_type, .. }
        | LoweredType::Vector { element_type }
        | LoweredType::Sequence { element_type }
        | LoweredType::Channel { element_type }
        | LoweredType::ChannelSender { element_type }
        | LoweredType::ChannelReceiver { element_type }
        | LoweredType::Optional {
            inner: element_type,
        }
        | LoweredType::Owned {
            inner: element_type,
        }
        | LoweredType::Borrowed {
            inner: element_type,
            ..
        }
        | LoweredType::Pointer {
            target: element_type,
            ..
        } => {
            collect_generic_params_from_type(type_table, *element_type, params);
        }
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            collect_generic_params_from_type(type_table, *key_type, params);
            collect_generic_params_from_type(type_table, *value_type, params);
        }
        LoweredType::Error { inner } => {
            if let Some(inner) = inner {
                collect_generic_params_from_type(type_table, *inner, params);
            }
        }
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            collect_generic_params_from_type(type_table, *value_type, params);
            if let Some(error_type) = error_type {
                collect_generic_params_from_type(type_table, *error_type, params);
            }
        }
        LoweredType::Set { member_types }
        | LoweredType::Relation {
            columns: member_types,
        } => {
            for member in member_types {
                collect_generic_params_from_type(type_table, *member, params);
            }
        }
        LoweredType::Record { fields, .. } => {
            for field in fields.values() {
                collect_generic_params_from_type(type_table, *field, params);
            }
        }
        LoweredType::Entry { variants } => {
            for variant in variants.values().flatten() {
                collect_generic_params_from_type(type_table, *variant, params);
            }
        }
        LoweredType::Routine(signature) => {
            for param in &signature.params {
                collect_generic_params_from_type(type_table, *param, params);
            }
            if let Some(ret) = signature.return_type {
                collect_generic_params_from_type(type_table, ret, params);
            }
            if let Some(err) = signature.error_type {
                collect_generic_params_from_type(type_table, err, params);
            }
        }
        LoweredType::ForeignHandle { .. } | LoweredType::Builtin(_) | LoweredType::Named { .. } => {
        }
    }
}

/// The single named region emitted for every borrow in a routine signature.
/// FOL's borrow checker ties all `[bor=L]` params and the borrowed return to one
/// region (the shortest live input); emitting one unified Rust lifetime is the
/// sound rendering of that model and lets borrow-returning routines compile.
const SIGNATURE_LIFETIME: &str = "'a";

/// Attach the signature's unified lifetime to every reference sigil in a
/// rendered type. In a parameter or return type the only `&` come from borrow
/// types (`str`/pointers render to owned runtime types), so this is precise.
fn annotate_signature_lifetime(rendered: &str) -> String {
    rendered.replace('&', &format!("&{SIGNATURE_LIFETIME} "))
}

fn type_contains_direct_borrow(type_table: &LoweredTypeTable, id: LoweredTypeId) -> bool {
    let Some(ty) = type_table.get(id) else {
        return false;
    };
    match ty {
        LoweredType::Borrowed { .. } => true,
        LoweredType::Routine(_) => false,
        LoweredType::Array { element_type, .. }
        | LoweredType::Vector { element_type }
        | LoweredType::Sequence { element_type }
        | LoweredType::Channel { element_type }
        | LoweredType::ChannelSender { element_type }
        | LoweredType::ChannelReceiver { element_type }
        | LoweredType::Optional {
            inner: element_type,
        }
        | LoweredType::Owned {
            inner: element_type,
        }
        | LoweredType::Pointer {
            target: element_type,
            ..
        } => type_contains_direct_borrow(type_table, *element_type),
        LoweredType::Map {
            key_type,
            value_type,
        } => {
            type_contains_direct_borrow(type_table, *key_type)
                || type_contains_direct_borrow(type_table, *value_type)
        }
        LoweredType::Error { inner } => {
            inner.is_some_and(|inner| type_contains_direct_borrow(type_table, inner))
        }
        LoweredType::Eventual {
            value_type,
            error_type,
        } => {
            type_contains_direct_borrow(type_table, *value_type)
                || error_type.is_some_and(|err| type_contains_direct_borrow(type_table, err))
        }
        LoweredType::Set { member_types }
        | LoweredType::Relation {
            columns: member_types,
        } => member_types
            .iter()
            .any(|m| type_contains_direct_borrow(type_table, *m)),
        LoweredType::Record { fields, .. } => fields
            .values()
            .any(|f| type_contains_direct_borrow(type_table, *f)),
        LoweredType::Entry { variants } => variants
            .values()
            .flatten()
            .any(|v| type_contains_direct_borrow(type_table, *v)),
        LoweredType::Builtin(_)
        | LoweredType::Named { .. }
        | LoweredType::GenericParameter { .. }
        | LoweredType::ForeignRecord { .. }
        | LoweredType::ForeignHandle { .. } => false,
    }
}

fn signature_contains_borrow(
    routine: &LoweredRoutine,
    signature: &LoweredRoutineType,
    type_table: &LoweredTypeTable,
) -> bool {
    routine
        .receiver_type
        .is_some_and(|id| type_contains_direct_borrow(type_table, id))
        || signature
            .params
            .iter()
            .any(|id| type_contains_direct_borrow(type_table, *id))
        || signature
            .return_type
            .is_some_and(|id| type_contains_direct_borrow(type_table, id))
        || signature
            .error_type
            .is_some_and(|id| type_contains_direct_borrow(type_table, id))
}

/// FOL capabilities restated as the Rust bound that means the same thing, so a
/// routine emitted as generic code carries the obligation its FOL signature
/// declares. `copy`/`clone` need no entry: every generic parameter already
/// carries `Clone`.
///
/// `send` carries `'static` because it is *owned* access crossing a task
/// boundary (V3_MEM 4.1) -- a borrowed value cannot satisfy it, which the
/// call-site check enforces -- and the runtime's `spawn_task` needs the value to
/// outlive the spawning frame. `share` is the shared-access counterpart and
/// promises no such thing, so it maps to `Sync` alone.
const CAPABILITY_TRAIT_BOUNDS: &[(&str, &str)] = &[
    ("ord", "Ord"),
    ("send", "Send + 'static"),
    ("share", "Sync"),
];

fn render_generic_clause(
    routine: &LoweredRoutine,
    signature: &LoweredRoutineType,
    type_table: &LoweredTypeTable,
    has_borrow: bool,
) -> String {
    let mut params = Vec::new();
    if let Some(receiver_type) = routine.receiver_type {
        collect_generic_params_from_type(type_table, receiver_type, &mut params);
    }
    for param in &signature.params {
        collect_generic_params_from_type(type_table, *param, &mut params);
    }
    if let Some(ret) = signature.return_type {
        collect_generic_params_from_type(type_table, ret, &mut params);
    }
    if let Some(err) = signature.error_type {
        collect_generic_params_from_type(type_table, err, &mut params);
    }
    let mut entries = Vec::new();
    if has_borrow {
        entries.push(SIGNATURE_LIFETIME.to_string());
    }
    entries.extend(params.iter().map(|name| {
        let mut traits = vec!["Clone", "Default"];
        if let Some(capabilities) = routine.generic_bounds.get(name) {
            traits.extend(
                CAPABILITY_TRAIT_BOUNDS
                    .iter()
                    .filter(|(capability, _)| capabilities.contains(*capability))
                    .map(|(_, bound)| *bound),
            );
        }
        format!(
            "{}: {}",
            crate::mangle::sanitize_generic_param_name(name),
            traits.join(" + ")
        )
    }));
    if entries.is_empty() {
        String::new()
    } else {
        format!("<{}>", entries.join(", "))
    }
}

pub fn render_global_declaration(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    global: &LoweredGlobal,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    validate_global_storage_type(type_table, global.type_id)?;
    let name = mangle_global_name(package_identity, global.id, &global.name);
    let value_type = render_rust_type_in_workspace(Some(workspace), type_table, global.type_id)?;

    if crate::instructions::is_const_global(Some(workspace), type_table, package_identity, global) {
        let init_expr =
            crate::instructions::render_global_init_expr(Some(workspace), type_table, global)?;
        return Ok(format!("pub const {name}: {value_type} = {init_expr};\n"));
    }

    Ok(if global.mutable {
        format!(
            "pub static {name}: std::sync::OnceLock<std::sync::Mutex<{value_type}>> = std::sync::OnceLock::new();\n"
        )
    } else {
        format!(
            "pub static {name}: std::sync::OnceLock<{value_type}> = std::sync::OnceLock::new();\n"
        )
    })
}

pub fn render_routine_signature(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    render_routine_signature_for_execution(
        workspace,
        package_identity,
        routine,
        type_table,
        TargetExecution::Hosted,
    )
}

fn render_routine_signature_for_execution(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> BackendResult<String> {
    let signature = routine_signature(type_table, routine.signature)?;

    let mut params = Vec::new();
    if let Some(receiver_type) = routine.receiver_type {
        let receiver_local_id = routine.params.first().copied().ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "receiver-qualified routine '{}' does not retain a receiver local slot",
                    routine.name
                ),
            )
        })?;
        let receiver_local = routine.locals.get(receiver_local_id).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "receiver-qualified routine '{}' is missing its receiver local",
                    routine.name
                ),
            )
        })?;
        let receiver_mutability =
            if param_needs_mut_binding(routine, type_table, receiver_local_id, receiver_type) {
                "mut "
            } else {
                ""
            };
        params.push(format!(
            "{receiver_mutability}{}: {}",
            mangle_local_name(
                package_identity,
                routine.id,
                receiver_local_id,
                receiver_local.name.as_deref(),
            ),
            render_rust_type_in_workspace(Some(workspace), type_table, receiver_type)?
        ));
    }
    params.extend(render_param_list(
        workspace,
        package_identity,
        routine,
        signature,
        type_table,
    )?);

    let mut param_types = Vec::new();
    if let Some(receiver_type) = routine.receiver_type {
        param_types.push(receiver_type);
    }
    param_types.extend(signature.params.iter().copied());

    let mut return_type = render_routine_return_type(workspace, signature, type_table, execution)?;
    let return_has_direct_borrow = signature
        .return_type
        .is_some_and(|id| type_contains_direct_borrow(type_table, id))
        || signature
            .error_type
            .is_some_and(|id| type_contains_direct_borrow(type_table, id));
    let param_has_nested_borrow = params.iter().zip(param_types.iter()).any(|(param, ty)| {
        type_contains_direct_borrow(type_table, *ty) && param.matches('&').count() > 1
    });
    let has_borrow = signature_contains_borrow(routine, signature, type_table)
        && (return_has_direct_borrow || param_has_nested_borrow);
    if has_borrow {
        for (param, ty) in params.iter_mut().zip(param_types.iter()) {
            if type_contains_direct_borrow(type_table, *ty) {
                *param = annotate_signature_lifetime(param);
            }
        }
        if return_has_direct_borrow {
            return_type = annotate_signature_lifetime(&return_type);
        }
    }
    let generic_clause = render_generic_clause(routine, signature, type_table, has_borrow);

    Ok(format!(
        "pub fn {}{}({}){}",
        mangle_routine_name(package_identity, routine.id, &routine.name),
        generic_clause,
        params.join(", "),
        return_type
    ))
}

pub fn render_routine_shell(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    let header = render_routine_signature(workspace, package_identity, routine, type_table)?;
    let local_decls = routine
        .locals
        .iter_with_ids()
        .filter(|(local_id, _)| !routine.params.contains(local_id))
        .map(|(local_id, local)| {
            render_local_declaration(
                workspace,
                package_identity,
                routine,
                local_id,
                local,
                type_table,
                TargetExecution::Hosted,
            )
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");
    let stub = format!(
        "    unreachable!(\"backend routine shell '{}' should not be executed\");",
        routine.name
    );

    Ok(if local_decls.is_empty() {
        format!("{header} {{\n{stub}\n}}\n")
    } else {
        format!("{header} {{\n{local_decls}\n{stub}\n}}\n")
    })
}

pub fn render_routine_definition(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
) -> BackendResult<String> {
    render_routine_definition_for_execution(
        workspace,
        package_identity,
        routine,
        type_table,
        TargetExecution::Hosted,
    )
}

pub(crate) fn render_routine_definition_for_execution(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> BackendResult<String> {
    let mut type_cache = crate::types::TypeRenderCache::for_trait_flags();
    render_routine_definition_for_execution_with_cache(
        workspace,
        package_identity,
        routine,
        type_table,
        execution,
        &mut type_cache,
    )
}

fn try_render_hosted_std_fast_path(
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> Option<String> {
    if execution.is_portable() || routine.receiver_type.is_some() || routine.params.len() != 1 {
        return None;
    }
    let sig = routine_signature(type_table, routine.signature).ok()?;
    if sig.error_type.is_some() || sig.params.len() != 1 {
        return None;
    }
    let is_hash = (package_identity.source_kind == fol_resolver::PackageSourceKind::Standard
        && package_identity.display_name == "hash")
        || package_identity.canonical_root.ends_with("/std/hash")
        || package_identity.canonical_root.ends_with("\\std\\hash");
    let is_codec = (package_identity.source_kind == fol_resolver::PackageSourceKind::Standard
        && package_identity.display_name == "codec")
        || package_identity.canonical_root.ends_with("/std/codec")
        || package_identity.canonical_root.ends_with("\\std\\codec");
    if !is_hash && !is_codec {
        return None;
    }
    let param_id = routine.params[0];
    let param_local = routine.locals.get(param_id)?;
    let param_name = mangle_local_name(
        package_identity,
        routine.id,
        param_id,
        param_local.name.as_deref(),
    );
    let is_str = |ty: LoweredTypeId| {
        matches!(
            type_table.get(ty),
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str))
        )
    };
    let is_int = |ty: LoweredTypeId| {
        matches!(
            type_table.get(ty),
            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Int(
                fol_types::IntWidth::DEFAULT
            )))
        )
    };
    let is_borrowed_u8_vec = |ty: LoweredTypeId| match type_table.get(ty) {
        Some(LoweredType::Borrowed {
            inner,
            mutable: false,
        }) => match type_table.get(*inner) {
            Some(LoweredType::Vector { element_type }) => matches!(
                type_table.get(*element_type),
                Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Int(
                    fol_types::IntWidth::U8
                )))
            ),
            _ => false,
        },
        _ => false,
    };
    let param_ty = sig.params[0];
    let ret_ty = sig.return_type?;
    if is_hash {
        return match routine.name.as_str() {
            "sha256_bytes_hex" if is_borrowed_u8_vec(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_sha256_bytes_hex({param_name}.as_slice());"
            )),
            "sha256_hex" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_sha256_bytes_hex({param_name}.as_str().as_bytes());"
            )),
            "fnv1a" if is_str(param_ty) && is_int(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_fnv1a_32({param_name}.as_str().as_bytes());"
            )),
            _ => None,
        };
    }
    if is_codec {
        return match routine.name.as_str() {
            "crc32" if is_str(param_ty) && is_int(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_crc32({param_name}.as_str().as_bytes());"
            )),
            "crc32_hex" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_crc32_hex({param_name}.as_str().as_bytes());"
            )),
            "hex_encode" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_hex_encode({param_name}.as_str().as_bytes());"
            )),
            "hex_decode" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_hex_decode({param_name}.as_str().as_bytes());"
            )),
            "base64_encode" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_base64_encode({param_name}.as_str().as_bytes());"
            )),
            "base64_decode" if is_str(param_ty) && is_str(ret_ty) => Some(format!(
                "return fol_runtime::crypto_codec::fast_base64_decode({param_name}.as_str().as_bytes());"
            )),
            _ => None,
        };
    }
    None
}

pub(crate) fn render_routine_definition_for_execution_with_cache(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    type_cache: &mut crate::types::TypeRenderCache,
) -> BackendResult<String> {
    let header = render_routine_signature_for_execution(
        workspace,
        package_identity,
        routine,
        type_table,
        execution,
    )?;
    if let Some(fast_body) =
        try_render_hosted_std_fast_path(package_identity, routine, type_table, execution)
    {
        return Ok(format!("#[inline]\n{header} {{\n    {fast_body}\n}}\n"));
    }
    let mutex_guard_decls = routine
        .mutex_params
        .iter()
        .map(|local_id| {
            let local = routine.locals.get(*local_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "mutex local {:?} is missing from routine '{}'",
                        local_id, routine.name
                    ),
                )
            })?;
            let type_id = local.type_id.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "mutex local {:?} in routine '{}' is missing a lowered type",
                        local_id, routine.name
                    ),
                )
            })?;
            let inner = render_rust_type_in_workspace(Some(workspace), type_table, type_id)?;
            Ok(format!(
                "    let mut {}: Option<std::sync::MutexGuard<'_, {}>> = None;",
                render_mutex_guard_name(*local_id),
                inner
            ))
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");
    let walk_decls = routine
        .blocks
        .iter_with_ids()
        .flat_map(|(_, block)| block.instructions.iter())
        .filter_map(|instruction_id| routine.instructions.get(*instruction_id))
        .filter_map(|instruction| {
            if reads_relation_position(type_table, routine, instruction) {
                Some(format!(
                    "    let mut {} = fol_runtime::logic::Walk::new();",
                    relation_walk_name(instruction)
                ))
            } else if reads_set_position(type_table, routine, instruction) {
                Some(format!(
                    "    let mut {} = rt::FolSetWalk::new();",
                    set_walk_name(instruction)
                ))
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let extra_top_decls = [mutex_guard_decls.clone(), walk_decls.clone()];
    let inline_attr = if !routine.blocks.is_empty()
        && routine.blocks.len() <= 6
        && routine.instructions.len() <= 32
    {
        "#[inline]\n"
    } else {
        ""
    };

    if let Some(structured_body) = crate::structurer::try_render_structured_routine_with_cache(
        workspace,
        package_identity,
        routine,
        type_table,
        execution,
        &extra_top_decls,
        type_cache,
    )? {
        return Ok(format!("{inline_attr}{header} {{\n{structured_body}}}\n"));
    }

    let local_decls = routine
        .locals
        .iter_with_ids()
        .filter(|(local_id, _)| !routine.params.contains(local_id))
        .map(|(local_id, local)| {
            render_local_declaration(
                workspace,
                package_identity,
                routine,
                local_id,
                local,
                type_table,
                execution,
            )
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");
    let local_section = [local_decls, mutex_guard_decls, walk_decls]
        .into_iter()
        .filter(|section| !section.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let local_section = if local_section.is_empty() {
        String::new()
    } else {
        format!("{local_section}\n")
    };

    if routine.blocks.len() == 1 {
        if let Some(block) = routine.blocks.get(routine.entry_block) {
            if matches!(
                block.terminator.as_ref(),
                Some(
                    LoweredTerminator::Return { .. }
                        | LoweredTerminator::Report { .. }
                        | LoweredTerminator::Panic { .. }
                        | LoweredTerminator::Unreachable
                )
            ) {
                let body = render_block_body(
                    workspace,
                    package_identity,
                    routine,
                    block,
                    type_table,
                    "    ",
                    execution,
                    type_cache,
                )?;
                return Ok(format!("{header} {{\n{local_section}{body}\n}}\n"));
            }
        }
    }

    let rendered_blocks = routine
        .blocks
        .iter()
        .map(|block| {
            render_block(
                workspace,
                package_identity,
                routine,
                block,
                type_table,
                execution,
                type_cache,
            )
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");

    Ok(format!(
        "{header} {{\n{local_section}    let mut __fol_next_block: usize = {};\n    loop {{\n        match __fol_next_block {{\n{rendered_blocks}\n            _ => unreachable!(\"invalid lowered block {{}}\", __fol_next_block),\n        }}\n    }}\n}}\n",
        routine.entry_block.0
    ))
}

fn routine_signature(
    type_table: &LoweredTypeTable,
    signature_id: Option<LoweredTypeId>,
) -> BackendResult<&LoweredRoutineType> {
    let Some(signature_id) = signature_id else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            "routine is missing a lowered signature",
        ));
    };
    match type_table.get(signature_id) {
        Some(LoweredType::Routine(signature)) => Ok(signature),
        Some(other) => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine signature id did not point to a routine type: {other:?}"),
        )),
        None => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine signature type {:?} is missing", signature_id),
        )),
    }
}

fn render_param_list(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    signature: &LoweredRoutineType,
    type_table: &LoweredTypeTable,
) -> BackendResult<Vec<String>> {
    let param_ids = if routine.receiver_type.is_some() {
        routine.params.get(1..).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "receiver-qualified routine '{}' does not retain a receiver local slot",
                    routine.name
                ),
            )
        })?
    } else {
        routine.params.as_slice()
    };

    param_ids
        .iter()
        .enumerate()
        .map(|(index, local_id)| {
            let local = routine.locals.get(*local_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("routine parameter local {:?} is missing", local_id),
                )
            })?;
            let type_id = signature.params.get(index).copied().ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("routine parameter {} is missing a signature type", index),
                )
            })?;
            let rendered_type = if routine.mutex_params.contains(local_id) {
                format!(
                    "rt::FolMutex<{}>",
                    render_rust_type_in_workspace(Some(workspace), type_table, type_id)?
                )
            } else {
                render_rust_type_in_workspace(Some(workspace), type_table, type_id)?
            };
            let mutability = if param_needs_mut_binding(routine, type_table, *local_id, type_id) {
                "mut "
            } else {
                ""
            };
            Ok(format!(
                "{mutability}{}: {}",
                mangle_local_name(
                    package_identity,
                    routine.id,
                    *local_id,
                    local.name.as_deref()
                ),
                rendered_type
            ))
        })
        .collect()
}

pub(crate) fn param_needs_mut_binding(
    routine: &LoweredRoutine,
    type_table: &LoweredTypeTable,
    local_id: fol_lower::LoweredLocalId,
    type_id: LoweredTypeId,
) -> bool {
    if routine.mutex_params.contains(&local_id) {
        return false;
    }
    if type_table.moves_on_transfer(type_id) {
        return true;
    }
    routine.instructions.iter().any(|instr| match &instr.kind {
        fol_lower::LoweredInstrKind::StoreLocal { local, .. } => *local == local_id,
        fol_lower::LoweredInstrKind::StoreIndex { base, .. }
        | fol_lower::LoweredInstrKind::StoreField { base, .. }
        | fol_lower::LoweredInstrKind::ContainerMutate { base, .. } => *base == local_id,
        fol_lower::LoweredInstrKind::ConstructBorrow {
            owner,
            mutable: true,
            ..
        } => *owner == local_id,
        _ => false,
    })
}

fn render_local_declaration(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
    local: &fol_lower::LoweredLocal,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> BackendResult<String> {
    render_local_declaration_with_indent(
        workspace,
        package_identity,
        routine,
        local_id,
        local,
        type_table,
        execution,
        "    ",
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_local_declaration_with_indent(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
    local: &fol_lower::LoweredLocal,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    indent: &str,
) -> BackendResult<String> {
    render_local_declaration_with_indent_opt_init(
        workspace,
        package_identity,
        routine,
        local_id,
        local,
        type_table,
        execution,
        indent,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_local_declaration_with_indent_opt_init(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
    local: &fol_lower::LoweredLocal,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    indent: &str,
    defer_init: bool,
) -> BackendResult<String> {
    if execution == TargetExecution::Freestanding {
        if let Some(LoweredType::Routine(signature)) =
            local.type_id.and_then(|id| type_table.get(id))
        {
            let ty = crate::instructions::portable_callback::inline_type(
                Some(workspace),
                type_table,
                signature,
            )?;
            let name = mangle_local_name(
                package_identity,
                routine.id,
                local_id,
                local.name.as_deref(),
            );
            return Ok(format!(
                "{indent}let mut {name}: {ty} = Default::default();"
            ));
        }
    }
    let mut rendered_type = match (local.type_id, routine.recoverable_error_type(local_id)) {
        (Some(type_id), Some(error_type)) => format!(
            "rt::FolRecover<{}, {}>",
            render_rust_type_in_workspace(Some(workspace), type_table, type_id)?,
            crate::types::render_recover_error_type(
                Some(workspace),
                type_table,
                error_type,
                execution,
            )?,
        ),
        (Some(type_id), None) => {
            render_rust_type_in_workspace(Some(workspace), type_table, type_id)?
        }
        (None, _) => "_".to_string(),
    };
    if routine.mutex_params.contains(&local_id)
        && routine.recoverable_error_type(local_id).is_none()
    {
        rendered_type = format!("rt::FolMutex<{rendered_type}>");
    }
    if defer_init
        && !routine.mutex_params.contains(&local_id)
        && !matches!(
            local.type_id.and_then(|id| type_table.get(id)),
            Some(fol_lower::LoweredType::Borrowed { .. })
        )
    {
        let name = mangle_local_name(
            package_identity,
            routine.id,
            local_id,
            local.name.as_deref(),
        );
        return Ok(format!("{indent}let mut {name}: {rendered_type};"));
    }
    let initializer = match local.type_id.and_then(|id| type_table.get(id)) {
        Some(fol_lower::LoweredType::Borrowed { .. }) => {
            let name = mangle_local_name(
                package_identity,
                routine.id,
                local_id,
                local.name.as_deref(),
            );
            if crate::instructions::is_optional_borrow_slot(type_table, routine, local_id) {
                return Ok(format!(
                    "{indent}let mut {name}: Option<{rendered_type}> = None;"
                ));
            }
            return Ok(format!("{indent}let mut {name}: {rendered_type};"));
        }
        // A slot that reaches a routine value has no `Default` to fall back on
        // (`Rc<dyn Fn>` implements none), so it is built from its type's own
        // zero expression instead. A foreign handle deliberately has no
        // `Default` either: a default-constructible handle would be a forgeable
        // one, so it uses the same path and gets an explicit null placeholder.
        Some(_)
            if local.type_id.is_some_and(|type_id| {
                matches!(
                    type_table.get(type_id),
                    Some(LoweredType::ForeignHandle { .. })
                ) || crate::types::type_transitively_contains_routine(
                    workspace, type_table, type_id,
                ) || crate::types::type_transitively_contains_underivable_array(
                    workspace, type_table, type_id,
                )
            }) =>
        {
            let type_id = local
                .type_id
                .expect("routine-bearing local retains its lowered type");
            let inner = crate::instructions::render_type_default_expr_in_workspace(
                Some(workspace),
                type_table,
                type_id,
            )?;
            // The declared type carries the recoverable shell, so the
            // placeholder has to sit inside it. A fallible handle producer --
            // `sqlite3_open` and every `thing_create(&out)` -- is the shape
            // that reaches here with both a handle and an error channel.
            match routine.recoverable_error_type(local_id) {
                Some(_) => format!("rt::FolRecover::Ok({inner})"),
                None => inner,
            }
        }
        _ => "Default::default()".to_string(),
    };
    Ok(format!(
        "{indent}let mut {}: {} = {};",
        mangle_local_name(
            package_identity,
            routine.id,
            local_id,
            local.name.as_deref()
        ),
        rendered_type,
        initializer
    ))
}

fn render_block(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    block: &fol_lower::LoweredBlock,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
    type_cache: &mut crate::types::TypeRenderCache,
) -> BackendResult<String> {
    let body = render_block_body(
        workspace,
        package_identity,
        routine,
        block,
        type_table,
        "                ",
        execution,
        type_cache,
    )?;
    Ok(format!(
        "            {} => {{\n{body}\n            }},",
        block.id.0
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_block_body(
    workspace: &LoweredWorkspace,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    block: &fol_lower::LoweredBlock,
    type_table: &LoweredTypeTable,
    indentation: &str,
    execution: TargetExecution,
    type_cache: &mut crate::types::TypeRenderCache,
) -> BackendResult<String> {
    let instructions = block
        .instructions
        .iter()
        .map(|instruction_id| {
            let instruction = routine.instructions.get(*instruction_id).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("lowered instruction {:?} is missing", instruction_id),
                )
            })?;
            Ok(format!(
                "{indentation}{}",
                render_core_instruction_for_execution_with_cache(
                    Some(workspace),
                    package_identity,
                    type_table,
                    routine,
                    instruction,
                    execution,
                    None,
                    Some(type_cache),
                )?
            ))
        })
        .collect::<BackendResult<Vec<_>>>()?
        .join("\n");
    let terminator = block.terminator.as_ref().ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("lowered block {:?} is missing a terminator", block.id),
        )
    })?;
    let rendered_terminator = format!(
        "{indentation}{}",
        crate::control::render_terminator_for_execution(
            Some(workspace),
            package_identity,
            type_table,
            routine,
            terminator,
            execution,
        )?
    );
    Ok(if instructions.is_empty() {
        rendered_terminator
    } else {
        format!("{instructions}\n{rendered_terminator}")
    })
}

fn render_routine_return_type(
    workspace: &LoweredWorkspace,
    signature: &LoweredRoutineType,
    type_table: &LoweredTypeTable,
    execution: TargetExecution,
) -> BackendResult<String> {
    let success_type = match signature.return_type {
        Some(return_type) => {
            render_rust_type_in_workspace(Some(workspace), type_table, return_type)?
        }
        None => "()".to_string(),
    };
    Ok(match signature.error_type {
        Some(error_type) => format!(
            " -> rt::FolRecover<{}, {}>",
            success_type,
            crate::types::render_recover_error_type(
                Some(workspace),
                type_table,
                error_type,
                execution,
            )?
        ),
        None if signature.return_type.is_some() => format!(" -> {success_type}"),
        None => String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::{render_global_declaration, render_routine_shell, render_routine_signature};
    use crate::testing::{package_identity, sample_lowered_workspace};
    use crate::BackendErrorKind;
    use fol_lower::{
        LoweredBlockId, LoweredBuiltinType, LoweredGlobal, LoweredGlobalId, LoweredLocal,
        LoweredLocalId, LoweredRoutine, LoweredRoutineId, LoweredRoutineType, LoweredType,
        LoweredTypeTable,
    };
    use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};

    #[test]
    fn global_declaration_rendering_emits_const_for_scalars_and_lazy_shells_otherwise() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let vec_id = table.intern(LoweredType::Vector {
            element_type: int_id,
        });
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let immutable_int = LoweredGlobal {
            id: LoweredGlobalId(0),
            symbol_id: SymbolId(20),
            source_unit_id: SourceUnitId(0),
            name: "answer".to_string(),
            type_id: int_id,
            mutable: false,
            initializer: Some(fol_lower::LoweredGlobalInit::Operand(
                fol_lower::LoweredOperand::Int(42),
            )),
        };
        let immutable_str = LoweredGlobal {
            id: LoweredGlobalId(2),
            symbol_id: SymbolId(22),
            source_unit_id: SourceUnitId(0),
            name: "greeting".to_string(),
            type_id: str_id,
            mutable: false,
            initializer: Some(fol_lower::LoweredGlobalInit::Operand(
                fol_lower::LoweredOperand::Str("hello".to_string()),
            )),
        };
        let immutable_vec = LoweredGlobal {
            id: LoweredGlobalId(3),
            symbol_id: SymbolId(23),
            source_unit_id: SourceUnitId(0),
            name: "items".to_string(),
            type_id: vec_id,
            mutable: false,
            initializer: None,
        };
        let mutable = LoweredGlobal {
            id: LoweredGlobalId(1),
            symbol_id: SymbolId(21),
            source_unit_id: SourceUnitId(0),
            name: "counter".to_string(),
            type_id: int_id,
            mutable: true,
            initializer: None,
        };
        let workspace = sample_lowered_workspace();

        let immutable_int_rendered =
            render_global_declaration(&workspace, &package_identity, &immutable_int, &table)
                .expect("global");
        let immutable_str_rendered =
            render_global_declaration(&workspace, &package_identity, &immutable_str, &table)
                .expect("global");
        let immutable_vec_rendered =
            render_global_declaration(&workspace, &package_identity, &immutable_vec, &table)
                .expect("global");
        let mutable_rendered =
            render_global_declaration(&workspace, &package_identity, &mutable, &table)
                .expect("global");

        assert_eq!(
            immutable_int_rendered,
            "pub const g__pkg__entry__app__g0__answer: rt::FolInt = 42;\n"
        );
        assert_eq!(
            immutable_str_rendered,
            "pub const g__pkg__entry__app__g2__greeting: rt_model::FolStr = rt_model::FolStr::from_static(\"hello\");\n"
        );
        assert!(immutable_vec_rendered.contains("pub static g__pkg__entry__app__g3__items"));
        assert!(
            immutable_vec_rendered.contains("std::sync::OnceLock<rt_model::FolVec<rt::FolInt>>")
        );
        assert!(mutable_rendered.contains("pub static g__pkg__entry__app__g1__counter"));
        assert!(mutable_rendered.contains("std::sync::OnceLock<std::sync::Mutex<rt::FolInt>>"));

        let unique = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: false,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let borrowed = table.intern(LoweredType::Borrowed {
            inner: int_id,
            mutable: false,
        });
        let shared = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: true,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        for (type_id, expected) in [
            (unique, "move-only values"),
            (borrowed, "borrowed values"),
            (shared, "Rc-backed shared pointers"),
        ] {
            let rejected = LoweredGlobal {
                type_id,
                ..immutable_int.clone()
            };
            let error = render_global_declaration(&workspace, &package_identity, &rejected, &table)
                .expect_err("unsupported global storage must stop before static emission");
            assert_eq!(error.kind(), BackendErrorKind::InvalidInput);
            assert!(error.message().contains(expected));
        }
    }

    #[test]
    fn routine_signature_rendering_covers_plain_and_receiver_qualified_routines() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let signature_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![bool_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut plain = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
        plain.signature = Some(signature_id);
        let local_id = plain.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });
        plain.params.push(local_id);

        let mut method = LoweredRoutine::new(LoweredRoutineId(1), "tick", LoweredBlockId(0));
        method.signature = Some(signature_id);
        method.receiver_type = Some(int_id);
        let receiver_slot = method.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_id),
            name: Some("self".to_string()),
        });
        method.params.push(receiver_slot);
        let method_param = method.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });
        method.params.push(method_param);

        let plain_rendered =
            render_routine_signature(&workspace, &package_identity, &plain, &table)
                .expect("signature");
        let method_rendered =
            render_routine_signature(&workspace, &package_identity, &method, &table)
                .expect("signature");

        assert!(plain_rendered.contains("pub fn r__pkg__entry__app__r0__main("));
        assert!(plain_rendered.contains("l__pkg__entry__app__r0__l0__flag: rt::FolBool"));
        assert!(plain_rendered.ends_with(" -> rt::FolInt"));
        assert!(method_rendered.contains("l__pkg__entry__app__r1__l0__self_kw: rt::FolInt"));
        assert!(method_rendered.contains("l__pkg__entry__app__r1__l1__flag: rt::FolBool"));
    }

    #[test]
    fn routine_signatures_make_move_only_parameters_replaceable() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let pointer_id = table.intern(LoweredType::Pointer {
            target: int_id,
            shared: false,
            weak: false,
            sync: false,
            raw: false,
            mutable: false,
        });
        let signature_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![pointer_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(9), "read", LoweredBlockId(0));
        routine.signature = Some(signature_id);
        let pointer = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(pointer_id),
            name: Some("pointer".to_string()),
        });
        routine.params.push(pointer);

        let rendered = render_routine_signature(&workspace, &package_identity, &routine, &table)
            .expect("move-only signature");
        assert!(rendered.contains("mut l__pkg__entry__app__r9__l0__pointer: Box<rt::FolInt>"));
    }

    #[test]
    fn routine_signature_rendering_wraps_recoverable_returns_in_runtime_abi() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let signature_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: Some(str_id),
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(2), "load", LoweredBlockId(0));
        routine.signature = Some(signature_id);

        let rendered = render_routine_signature(&workspace, &package_identity, &routine, &table)
            .expect("signature");

        assert!(rendered.contains("pub fn r__pkg__entry__app__r2__load()"));
        assert!(rendered.ends_with(" -> rt::FolRecover<rt::FolInt, rt_model::FolStr>"));
    }

    #[test]
    fn routine_shell_rendering_adds_non_param_locals_as_backend_frame_slots() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let signature_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![bool_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(3), "compute", LoweredBlockId(0));
        routine.signature = Some(signature_id);
        let param_id = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });
        let temp_id = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(int_id),
            name: Some("temp".to_string()),
        });
        routine.params.push(param_id);

        let rendered = render_routine_shell(&workspace, &package_identity, &routine, &table)
            .expect("routine shell");

        assert!(rendered.contains("pub fn r__pkg__entry__app__r3__compute("));
        assert!(rendered.contains(
            "let mut l__pkg__entry__app__r3__l1__temp: rt::FolInt = Default::default();"
        ));
        assert!(!rendered
            .contains("l__pkg__entry__app__r3__l0__flag: rt::FolInt = Default::default();"));
        assert!(rendered
            .contains("unreachable!(\"backend routine shell 'compute' should not be executed\")"));
        assert_eq!(temp_id, LoweredLocalId(1));
    }

    #[test]
    fn combined_global_and_routine_signature_snapshot_stays_stable() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let signature_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![bool_id],
            return_type: Some(int_id),
            error_type: Some(str_id),
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let global = LoweredGlobal {
            id: LoweredGlobalId(0),
            symbol_id: SymbolId(20),
            source_unit_id: SourceUnitId(0),
            name: "answer".to_string(),
            type_id: int_id,
            mutable: false,
            initializer: None,
        };
        let mut routine = LoweredRoutine::new(LoweredRoutineId(4), "load", LoweredBlockId(0));
        routine.signature = Some(signature_id);
        let param_id = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });
        let local_id = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(int_id),
            name: Some("value".to_string()),
        });
        routine.params.push(param_id);

        let workspace = sample_lowered_workspace();
        let snapshot = [
            render_global_declaration(&workspace, &package_identity, &global, &table)
                .expect("global"),
            render_routine_signature(&workspace, &package_identity, &routine, &table)
                .expect("signature"),
            render_routine_shell(&workspace, &package_identity, &routine, &table).expect("shell"),
        ]
        .join("\n");

        assert!(snapshot.contains("g__pkg__entry__app__g0__answer"));
        assert!(snapshot.contains("r__pkg__entry__app__r4__load"));
        assert!(snapshot.contains("rt::FolRecover<rt::FolInt, rt_model::FolStr>"));
        assert!(snapshot.contains("l__pkg__entry__app__r4__l0__flag: rt::FolBool"));
        assert!(snapshot.contains(
            "let mut l__pkg__entry__app__r4__l1__value: rt::FolInt = Default::default();"
        ));
        assert_eq!(local_id, LoweredLocalId(1));
    }

    #[test]
    fn routine_shell_rendering_emits_unreachable_stub_for_function_pointer_locals() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let fn_type_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![int_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let outer_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(5), "caller", LoweredBlockId(0));
        routine.signature = Some(outer_sig);
        let _fn_local = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(fn_type_id),
            name: Some("callback".to_string()),
        });

        let rendered = render_routine_shell(&workspace, &package_identity, &routine, &table)
            .expect("routine shell with fn pointer");

        assert!(rendered.contains("l__pkg__entry__app__r5__l0__callback"));
        assert!(rendered.contains("unreachable!(\"uninitialized routine value\")"));
        assert!(rendered.contains("__fol_uninit"));
    }

    #[test]
    fn routine_shell_rendering_builds_routine_bearing_aggregates_without_default() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let fn_type_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![int_id],
            return_type: Some(int_id),
            error_type: None,
        }));
        let vec_id = table.intern(LoweredType::Vector {
            element_type: fn_type_id,
        });
        let array_id = table.intern(LoweredType::Array {
            element_type: fn_type_id,
            size: Some(1),
        });
        let outer_sig = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(6), "holder", LoweredBlockId(0));
        routine.signature = Some(outer_sig);
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(vec_id),
            name: Some("hooks".to_string()),
        });
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(array_id),
            name: Some("slots".to_string()),
        });

        let rendered = render_routine_shell(&workspace, &package_identity, &routine, &table)
            .expect("routine shell with routine-bearing aggregates");

        // `Rc<dyn Fn>` has no `Default`, so neither aggregate may lean on one.
        assert!(rendered.contains(
            "let mut l__pkg__entry__app__r6__l0__hooks: rt_model::FolVec<std::rc::Rc<dyn Fn(rt::FolInt) -> rt::FolInt>> = rt_model::FolVec::new(vec![]);"
        ));
        assert!(rendered.contains("l__pkg__entry__app__r6__l1__slots"));
        assert!(rendered.contains("core::array::from_fn"));
        assert!(!rendered.contains("__slots: rt::FolArray<std::rc::Rc<dyn Fn(rt::FolInt) -> rt::FolInt>, 1> = Default::default();"));
        // The array element coerces to the named handle type on the way in.
        // The placeholder is a closure, not a nested `fn`: an inner item cannot
        // name an enclosing generic routine's parameters.
        assert!(rendered.contains(
            "let __fol_uninit_value: std::rc::Rc<dyn Fn(rt::FolInt) -> rt::FolInt> = std::rc::Rc::new(|_p0: rt::FolInt|"
        ));
        assert!(!rendered.contains("fn __fol_uninit("));
    }

    #[test]
    fn receiver_only_generic_parameter_is_declared_in_routine_signature() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let gen_t = table.intern(LoweredType::GenericParameter {
            name: "T".to_string(),
        });
        let sig_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(12), "measure", LoweredBlockId(0));
        routine.receiver_type = Some(gen_t);
        routine.signature = Some(sig_id);
        routine.params.push(LoweredLocalId(0));
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(gen_t),
            name: Some("self".to_string()),
        });

        let rendered = render_routine_signature(&workspace, &package_identity, &routine, &table)
            .expect("receiver-only generic signature");
        assert!(
            rendered.contains("<T: Clone + Default>"),
            "missing receiver-only generic parameter in:\n{rendered}"
        );
        assert!(rendered.contains(": T) -> rt::FolInt"));
    }

    #[test]
    fn generic_parameters_folding_to_same_lowercase_remain_distinct() {
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let g1 = table.intern(LoweredType::GenericParameter {
            name: "A_B".to_string(),
        });
        let g2 = table.intern(LoweredType::GenericParameter {
            name: "a__b".to_string(),
        });
        let sig_id = table.intern(LoweredType::Routine(LoweredRoutineType {
            params: vec![g1, g2],
            return_type: Some(int_id),
            error_type: None,
        }));
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let workspace = sample_lowered_workspace();
        let mut routine = LoweredRoutine::new(LoweredRoutineId(13), "pair", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        routine.params.push(LoweredLocalId(0));
        routine.params.push(LoweredLocalId(1));
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(g1),
            name: Some("x".to_string()),
        });
        routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(g2),
            name: Some("y".to_string()),
        });

        let rendered = render_routine_signature(&workspace, &package_identity, &routine, &table)
            .expect("disambiguated generic signature");
        assert!(rendered.contains("A_B: Clone + Default"));
        assert!(rendered.contains("a__b: Clone + Default"));
        assert!(rendered.contains(": A_B,"));
        assert!(rendered.contains(": a__b)"));
    }
}
