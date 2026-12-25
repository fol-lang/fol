use crate::{TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{QualifiedPath, SyntaxNodeId};
use fol_resolver::{ReferenceKind, ResolvedProgram};

use super::calls::{find_reference_by_syntax, type_for_reference};
use super::helpers::origin_for;
use super::{TypeContext, TypedExpr};

pub(crate) fn type_identifier_reference(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    name: &str,
    syntax_id: Option<SyntaxNodeId>,
) -> Result<TypedExpr, TypecheckError> {
    let syntax_id = syntax_id.ok_or_else(|| {
        TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("identifier '{name}' does not retain a syntax id"),
        )
    })?;
    let reference_id =
        find_reference_by_syntax(resolved, syntax_id, ReferenceKind::Identifier, name)?;
    if let Some(symbol) = resolved
        .reference(reference_id)
        .and_then(|reference| reference.resolved)
    {
        if typed.log_signature(symbol).is_some() {
            let message = format!(
                "'{name}' is a 'log'; query it with one argument per column, '_' for an output column"
            );
            return Err(match origin_for(resolved, syntax_id) {
                Some(origin) => {
                    TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
                }
                None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
            });
        }
        if context.inside_error_deferred_block
            && typed
                .typed_symbol(symbol)
                .and_then(|symbol| symbol.declared_type)
                .and_then(|type_id| typed.type_table().get(type_id))
                .is_some_and(|typ| matches!(typ, crate::CheckedType::Eventual { .. }))
        {
            return Err(origin_for(resolved, syntax_id).map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        format!(
                            "eventual binding '{name}' cannot be accessed inside edf; await or transfer it in ordinary control flow"
                        ),
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::Unsupported,
                        format!(
                            "eventual binding '{name}' cannot be accessed inside edf; await or transfer it in ordinary control flow"
                        ),
                        origin,
                    )
                },
            ));
        }
        if typed
            .typed_symbol(symbol)
            .is_some_and(|symbol| symbol.is_mutex)
            && !context.allow_mutex_handle
        {
            return Err(origin_for(resolved, syntax_id).map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "mutex '{name}' cannot be used as an unguarded whole value; access fields after '{name}.lock()' or pass the handle to another mux[T] parameter"
                        ),
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "mutex '{name}' cannot be used as an unguarded whole value; access fields after '{name}.lock()' or pass the handle to another mux[T] parameter"
                        ),
                        origin,
                    )
                },
            ));
        }
        if let Some(move_origin) = typed.moved_binding_origin(symbol).cloned() {
            let used = origin_for(resolved, syntax_id);
            if let Some(error) = typed.repeated_move_error(symbol, None, &move_origin, used) {
                return Err(error);
            }
            let eventual = typed
                .typed_symbol(symbol)
                .and_then(|symbol| symbol.declared_type)
                .and_then(|type_id| typed.type_table().get(type_id))
                .is_some_and(|typ| matches!(typ, crate::CheckedType::Eventual { .. }));
            let channel = typed
                .typed_symbol(symbol)
                .and_then(|symbol| symbol.declared_type)
                .and_then(|type_id| typed.type_table().get(type_id))
                .is_some_and(|typ| matches!(typ, crate::CheckedType::Channel { .. }));
            let eventual_move = typed.eventual_move_kind(symbol);
            let message = match eventual_move {
                Some(crate::model::EventualMoveKind::Await) => {
                    format!("use of consumed eventual binding '{name}'")
                }
                Some(crate::model::EventualMoveKind::Transfer) => {
                    format!("use of moved eventual binding '{name}'")
                }
                None if eventual => format!("use of moved eventual binding '{name}'"),
                None if channel => format!("use of moved channel receiver binding '{name}'"),
                None => {
                    // A move-only binding (heap-owned `@var`, pointer, ...) keeps
                    // the "heap-owned" wording; a copy-safe binding invalidated by
                    // an explicit `[mov]` (V3_MEM §2.1) uses the generic form.
                    let move_only = typed
                        .typed_symbol(symbol)
                        .and_then(|symbol| symbol.declared_type)
                        .is_some_and(|type_id| {
                            super::bindings::ownership_moves_on_transfer(typed, type_id)
                        });
                    if move_only {
                        format!("use of moved heap-owned binding '{name}'")
                    } else {
                        format!("use of moved binding '{name}'")
                    }
                }
            };
            let mut error = origin_for(resolved, syntax_id).map_or_else(
                || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::Ownership,
                        message.clone(),
                        origin,
                    )
                },
            );
            error = error.with_related_origin(
                move_origin,
                match eventual_move {
                    Some(crate::model::EventualMoveKind::Await) => {
                        "eventual consumed by await here"
                    }
                    Some(crate::model::EventualMoveKind::Transfer) => {
                        "eventual ownership transferred here"
                    }
                    None => "ownership moved here",
                },
            );
            return Err(error);
        }
        // A partially moved aggregate (a single field moved out under Slice C
        // §3.1) cannot be read as a whole value: the moved field no longer
        // exists. Projecting a surviving field is still allowed, so this
        // rejection is suppressed while typing a field-access receiver.
        if !context.field_projection_root {
            if let Some((field, field_origin)) = typed
                .first_moved_field(symbol)
                .map(|(field, origin)| (field.clone(), origin.clone()))
            {
                let used = origin_for(resolved, syntax_id);
                if let Some(error) =
                    typed.repeated_move_error(symbol, Some(&field), &field_origin, used)
                {
                    return Err(error);
                }
                let message =
                    format!("use of partially moved binding '{name}'; field '.{field}' was moved");
                let mut error = origin_for(resolved, syntax_id).map_or_else(
                    || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                    |origin| {
                        TypecheckError::with_origin(
                            TypecheckErrorKind::Ownership,
                            message.clone(),
                            origin,
                        )
                    },
                );
                error = error.with_related_origin(field_origin, "field moved here");
                return Err(error);
            }
        }
        let lent = typed.active_borrow_for_owner(symbol).cloned();
        if let Some(borrow) = lent.filter(|_| !context.reads_unlent_field) {
            let mut error = origin_for(resolved, syntax_id).map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::OwnerBorrowed,
                        format!("owner '{name}' is inaccessible while borrowed"),
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::OwnerBorrowed,
                        format!("owner '{name}' is inaccessible while borrowed"),
                        origin,
                    )
                },
            );
            error = error.with_related_origin(borrow.origin, "borrow created here");
            return Err(error);
        }
        if let Some(return_origin) = typed.returned_borrow_origin(symbol).cloned() {
            let mut error = origin_for(resolved, syntax_id).map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::BorrowReturned,
                        format!("borrow binding '{name}' was already returned"),
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::BorrowReturned,
                        format!("borrow binding '{name}' was already returned"),
                        origin,
                    )
                },
            );
            error = error.with_related_origin(return_origin, "borrow returned here");
            return Err(error);
        }
    }
    let typed_expr = type_for_reference(
        typed,
        resolved,
        reference_id,
        origin_for(resolved, syntax_id),
    )?;
    if let Some(type_id) = typed_expr.value_type {
        typed.record_node_type(syntax_id, context.source_unit_id, type_id)?;
    }
    if let Some(effect) = typed_expr.recoverable_effect {
        typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
    }
    Ok(typed_expr)
}

/// Refuses a name that stands for a type or a standard where a value is needed.
pub(crate) fn reject_name_of_a_type(
    resolved: &ResolvedProgram,
    name: &str,
    syntax_id: Option<SyntaxNodeId>,
) -> Result<(), TypecheckError> {
    let Some(symbol) = syntax_id
        .and_then(|syntax_id| resolved.references_at(syntax_id).next())
        .and_then(|reference| reference.resolved)
        .and_then(|symbol_id| resolved.symbol(symbol_id))
    else {
        return Ok(());
    };
    let last_segment = name.rsplit("::").next().unwrap_or(name);
    if fol_types::canonical_identifier_key(&symbol.name)
        != fol_types::canonical_identifier_key(last_segment)
    {
        return Ok(());
    }
    let described = match symbol.kind {
        fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias => "a type",
        fol_resolver::SymbolKind::GenericParameter => "a type parameter",
        fol_resolver::SymbolKind::Standard => "a standard",
        _ => return Ok(()),
    };
    let error = TypecheckError::new(
        TypecheckErrorKind::InvalidInput,
        format!("'{name}' is {described}, not a value"),
    );
    Err(
        match syntax_id.and_then(|syntax_id| origin_for(resolved, syntax_id)) {
            Some(origin) => error.with_fallback_origin(origin),
            None => error,
        },
    )
}

pub(crate) fn type_qualified_identifier_reference(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    path: &QualifiedPath,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let syntax_id = path.syntax_id().ok_or_else(|| {
        TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "qualified identifier '{}' does not retain a syntax id",
                path.joined()
            ),
        )
    })?;
    let reference_id = find_reference_by_syntax(
        resolved,
        syntax_id,
        ReferenceKind::QualifiedIdentifier,
        &path.joined(),
    )?;
    if let Some(symbol_id) = resolved
        .reference(reference_id)
        .and_then(|reference| reference.resolved)
    {
        let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
        if resolved.symbol(symbol_id).is_some_and(|symbol| {
            matches!(
                symbol.kind,
                fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias
            ) && fol_types::canonical_identifier_key(&symbol.name)
                != fol_types::canonical_identifier_key(variant_name)
        }) {
            let instance = super::helpers::expected_instance(typed, symbol_id, expected_type);
            let declared_type = typed
                .typed_symbol(symbol_id)
                .and_then(|symbol| symbol.declared_type);
            let named_type = super::helpers::declared_type_of_name(typed, symbol_id);
            let entry_type = instance.or(named_type).or(declared_type).ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::Internal,
                    format!(
                        "entry type in '{}' does not retain a checked type",
                        path.joined()
                    ),
                )
            })?;
            let apparent = super::helpers::apparent_type_id(typed, entry_type)?;
            let origin = origin_for(resolved, syntax_id);
            let Some(crate::CheckedType::Entry { variants }) =
                typed.type_table().get(apparent).cloned()
            else {
                let message = format!(
                    "'{}' does not refer to an entry type variant",
                    path.joined()
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            };
            let Some(payload) = variants.get(variant_name).copied() else {
                let message = super::helpers::unknown_variant_message(
                    typed,
                    entry_type,
                    variant_name,
                    &variants,
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            };
            let has_default = typed.entry_layout(entry_type).is_none_or(|layout| {
                layout
                    .iter()
                    .find(|v| v.name == variant_name)
                    .is_none_or(|v| v.default.is_some())
            });
            if payload.is_some() && !has_default {
                let message = format!(
                    "entry variant '{variant_name}' of type '{}' requires a payload; construct it as '{}(...)'",
                    super::helpers::describe_type(typed, entry_type),
                    path.joined()
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                });
            }
            let is_generic = typed
                .typed_symbol(symbol_id)
                .is_some_and(|symbol| !symbol.generic_params.is_empty());
            if is_generic && instance.is_none() {
                let owner = path.segments[..path.segments.len() - 1].join("::");
                let error = TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "the type arguments of '{owner}' are not known here; store '{}' at a declared type such as '{owner}[int]' first",
                        path.joined()
                    ),
                );
                return Err(match origin {
                    Some(origin) => error.with_fallback_origin(origin),
                    None => error,
                });
            }
            let result_type = if let Some(expected_type) = expected_type {
                let expected_apparent = super::helpers::apparent_type_id(typed, expected_type)?;
                if super::helpers::same_assignment_type(typed, expected_type, entry_type)? {
                    expected_type
                } else if let Some(inner) =
                    super::helpers::shell_payload_of_shape(typed, expected_type, entry_type)?
                {
                    inner
                } else if matches!(
                    typed.type_table().get(expected_apparent),
                    Some(crate::CheckedType::Entry { .. })
                ) {
                    entry_type
                } else if let Some(payload_type) = payload {
                    payload_type
                } else {
                    entry_type
                }
            } else {
                entry_type
            };
            if let Some(typed_reference) = typed.typed_reference_mut(reference_id) {
                typed_reference.resolved_type = Some(result_type);
            }
            typed.record_node_type(syntax_id, context.source_unit_id, result_type)?;
            return Ok(TypedExpr::value(result_type));
        }
    }
    let typed_expr = type_for_reference(
        typed,
        resolved,
        reference_id,
        origin_for(resolved, syntax_id),
    )?;
    if let Some(type_id) = typed_expr.value_type {
        typed.record_node_type(syntax_id, context.source_unit_id, type_id)?;
    }
    if let Some(effect) = typed_expr.recoverable_effect {
        typed.record_node_recoverable_effect(syntax_id, context.source_unit_id, effect)?;
    }
    Ok(typed_expr)
}
