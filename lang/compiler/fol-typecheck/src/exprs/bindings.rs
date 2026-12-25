use crate::model::ActiveBorrow;
use crate::{CheckedType, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::AstNode;
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};
use std::collections::BTreeSet;

use super::helpers::{
    ensure_assignable, find_symbol_in_scope_chain, internal_error, is_recoverable_eventual_type,
    merge_recoverable_effects, node_origin, plain_value_expr,
    reject_recoverable_error_shell_conversion, reject_recoverable_plain_use,
};
use super::type_node_with_expectation;
use super::{TypeContext, TypedExpr};

// Binding initialization needs the complete declaration mode in addition to
// the shared type context; retaining explicit booleans keeps call sites clear.
#[allow(clippy::too_many_arguments)]
pub(crate) fn type_binding_initializer(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    name: &str,
    value: Option<&AstNode>,
    symbol_kind: fol_resolver::SymbolKind,
    heap_owned: bool,
    borrowing: bool,
    mutable_borrow: bool,
) -> Result<TypedExpr, TypecheckError> {
    let binding_origin = find_symbol_in_scope_chain(
        resolved,
        context.source_unit_id,
        context.scope_id,
        name,
        symbol_kind,
    )
    .and_then(|symbol_id| resolved.symbol(symbol_id))
    .and_then(|symbol| symbol.origin.clone());

    if heap_owned && typed.capability_model() == crate::TypecheckCapabilityModel::Core {
        let message =
            "heap allocation binding requires heap support and is unavailable in 'fol_model = core'";
        return Err(binding_origin.clone().map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Unsupported, message),
            |origin| TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin),
        ));
    }

    let Some(symbol_id) = find_symbol_in_scope_chain(
        resolved,
        context.source_unit_id,
        context.scope_id,
        name,
        symbol_kind,
    ) else {
        let initializer_expr = value
            .map(|value| {
                type_node_with_expectation(typed, resolved, context, value, None).map_err(|error| {
                    node_origin(resolved, value)
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
                })
            })
            .transpose()?;
        return Ok(initializer_expr.unwrap_or_else(TypedExpr::none));
    };
    let declared_type = typed
        .typed_symbol(symbol_id)
        .and_then(|symbol| symbol.declared_type);
    if let Some(declared_type) = declared_type {
        if typed
            .typed_symbol(symbol_id)
            .is_some_and(|symbol| symbol.is_mutex)
        {
            super::helpers::reject_fin_in_mutex(
                typed,
                declared_type,
                binding_origin.clone(),
                name,
            )?;
        }
        reject_unsupported_top_level_binding_type(
            typed,
            resolved,
            symbol_id,
            declared_type,
            binding_origin.clone(),
        )?;
        super::helpers::reject_nested_fin_storage(
            typed,
            declared_type,
            binding_origin.clone(),
            &format!("binding '{name}'"),
        )?;
    }
    // An anonymous routine that is the whole initializer becomes a local,
    // nonescaping closure binding; only there may its captures borrow (§5.3).
    let initializer_is_anonymous = value
        .map(super::helpers::strip_comments)
        .is_some_and(|node| {
            matches!(
                node,
                AstNode::AnonymousFun { .. } | AstNode::AnonymousPro { .. }
            )
        });
    let initializer_context = TypeContext {
        direct_binding_anonymous: initializer_is_anonymous,
        lends_place: borrowing,
        ..context
    };
    let initializer_expr = value
        .map(|value| {
            let typed_value = if borrowing {
                type_borrow_source(typed, resolved, value)
            } else {
                None
            };
            typed_value
                .unwrap_or_else(|| {
                    type_node_with_expectation(
                        typed,
                        resolved,
                        initializer_context,
                        value,
                        declared_type,
                    )
                })
                .map_err(|error| {
                    binding_origin
                        .clone()
                        .or_else(|| node_origin(resolved, value))
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
                })
        })
        .transpose()?;

    // Remember which local bindings are closures holding borrowed captures;
    // the transfer boundaries reject those symbols from escaping (§5.3).
    if initializer_is_anonymous {
        let holds_borrowed_capture =
            value
                .map(super::helpers::strip_comments)
                .is_some_and(|node| match node {
                    AstNode::AnonymousFun { captures, .. }
                    | AstNode::AnonymousPro { captures, .. } => captures.iter().any(|capture| {
                        capture.operation == Some(fol_parser::ast::OwnershipOption::Borrow)
                    }),
                    _ => false,
                });
        if holds_borrowed_capture {
            typed.mark_bor_env_closure(symbol_id);
        }
    }

    match (declared_type, initializer_expr) {
        (Some(expected), Some(actual_expr)) => {
            reject_recoverable_error_shell_conversion(
                typed,
                expected,
                &actual_expr,
                value.and_then(|node| node_origin(resolved, node)),
                format!("initializer for '{name}'"),
            )?;
            let actual_expr = plain_value_expr(
                typed,
                context,
                actual_expr,
                (resolved, value),
                format!("initializer for '{name}'"),
            )?;
            let actual = actual_expr
                .required_value(format!("initializer for '{name}' does not have a type"))?;
            reject_nested_eventual_value(
                typed,
                actual,
                (resolved, value),
                format!("initializer for '{name}'"),
            )?;
            let actual_view = owned_or_borrowed_inner(typed, actual);
            ensure_assignable(
                typed,
                expected,
                actual_view,
                format!("initializer for '{name}'"),
                (resolved, value),
            )?;
            if borrowing {
                let borrowed = register_borrow_binding(
                    typed,
                    resolved,
                    context,
                    symbol_id,
                    value,
                    expected,
                    mutable_borrow,
                )?;
                reject_unsupported_top_level_binding_type(
                    typed,
                    resolved,
                    symbol_id,
                    borrowed,
                    binding_origin.clone(),
                )?;
                Ok(TypedExpr::value(borrowed))
            } else {
                // §2.2: transferring an existing owned value into a binding must
                // state the operation explicitly.
                if let Some(v) = value {
                    reject_untagged_owned_transfer(
                        typed,
                        resolved,
                        v,
                        actual,
                        &format!("transferred into '{name}'"),
                    )?;
                }
                track_value_transfer(typed, resolved, context, value, actual)?;
                register_recoverable_eventual_binding(
                    typed,
                    symbol_id,
                    actual,
                    context.scope_id,
                    binding_origin
                        .clone()
                        .or_else(|| value.and_then(|node| node_origin(resolved, node))),
                );
                Ok(TypedExpr::value(expected))
            }
        }
        (None, Some(inferred_expr)) => {
            if inferred_expr.recoverable_effect.is_some() {
                let error = reject_recoverable_plain_use(
                    value.and_then(|node| node_origin(resolved, node)),
                    format!("initializer for '{name}'"),
                )
                .expect_err("recoverable plain-use rejection should always return an error");
                return Err(error);
            }
            let inferred = inferred_expr
                .required_value(format!("initializer for '{name}' does not have a type"))?;
            if (heap_owned || borrowing) && type_contains_eventual(typed, inferred) {
                return Err(value
                    .and_then(|node| node_origin(resolved, node))
                    .map_or_else(
                        || {
                            TypecheckError::new(
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "initializer for '{name}' cannot wrap the internal eventual type in an ownership or borrow shell"
                                ),
                            )
                        },
                        |origin| {
                            TypecheckError::with_origin(
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "initializer for '{name}' cannot wrap the internal eventual type in an ownership or borrow shell"
                                ),
                                origin,
                            )
                        },
                    ));
            }
            let inferred_view = owned_or_borrowed_inner(typed, inferred);
            let inferred_borrow_from = !heap_owned
                && !borrowing
                && value.is_some_and(is_borrow_from_expression)
                && matches!(
                    typed.type_table().get(inferred),
                    Some(CheckedType::Borrowed { .. })
                );
            let inferred = if borrowing || inferred_borrow_from {
                register_borrow_binding(
                    typed,
                    resolved,
                    context,
                    symbol_id,
                    value,
                    inferred_view,
                    borrowing && mutable_borrow,
                )?
            } else if heap_owned {
                typed
                    .type_table_mut()
                    .intern(CheckedType::Owned { inner: inferred })
            } else {
                inferred
            };
            reject_unsupported_top_level_binding_type(
                typed,
                resolved,
                symbol_id,
                inferred,
                binding_origin.clone(),
            )?;
            super::helpers::reject_nested_fin_storage(
                typed,
                inferred,
                binding_origin.clone(),
                &format!("binding '{name}'"),
            )?;
            reject_nested_eventual_value(
                typed,
                inferred,
                (resolved, value),
                format!("initializer for '{name}'"),
            )?;
            let symbol = typed.typed_symbol_mut(symbol_id).ok_or_else(|| {
                internal_error("typed symbol table lost an inferred binding", None)
            })?;
            symbol.declared_type = Some(inferred);
            if !borrowing && !inferred_borrow_from {
                track_value_transfer(
                    typed,
                    resolved,
                    context,
                    value,
                    inferred_expr.value_type.unwrap(),
                )?;
                register_recoverable_eventual_binding(
                    typed,
                    symbol_id,
                    inferred,
                    context.scope_id,
                    binding_origin
                        .clone()
                        .or_else(|| value.and_then(|node| node_origin(resolved, node))),
                );
            }
            Ok(TypedExpr::value(inferred))
        }
        (Some(expected), None) => {
            reject_uninitialized_ownership_binding(name, borrowing, heap_owned, binding_origin)?;
            Ok(TypedExpr::value(expected))
        }
        (None, None) => {
            reject_uninitialized_ownership_binding(name, borrowing, heap_owned, binding_origin)?;
            Ok(TypedExpr::none())
        }
    }
}

/// A borrowed or heap-allocating declaration must identify its source at the
/// declaration site. `var[bor] view: T;` and `@var owned: T;` without an
/// initializer are rejected: a borrow has no owner to loan from, and a heap
/// allocation has no value to move or clone in. Only a plain `var[mut] slot: T;`
/// may be declared uninitialized, and definite-initialization then guards its
/// first use.
fn reject_uninitialized_ownership_binding(
    name: &str,
    borrowing: bool,
    heap_owned: bool,
    binding_origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let message = if borrowing {
        Some(format!(
            "borrow binding '{name}' requires an initializer; a 'var[bor]' declaration must identify the owner it loans from"
        ))
    } else if heap_owned {
        Some(format!(
            "heap-allocating binding '{name}' requires an initializer; '@var'/'[new]' must be given a value to move or clone into the allocation"
        ))
    } else {
        None
    };
    let Some(message) = message else {
        return Ok(());
    };
    Err(match binding_origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::Uninitialized, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::Uninitialized, message),
    })
}

pub(crate) fn register_recoverable_eventual_binding(
    typed: &mut TypedProgram,
    symbol: SymbolId,
    type_id: crate::CheckedTypeId,
    activation_scope: fol_resolver::ScopeId,
    origin: Option<fol_parser::ast::SyntaxOrigin>,
) {
    if !is_recoverable_eventual_type(typed, type_id) {
        return;
    }
    let Some(scope) = typed.typed_symbol(symbol).map(|symbol| symbol.scope_id) else {
        return;
    };
    typed.register_recoverable_eventual_obligation(symbol, scope, activation_scope, origin);
}

pub(crate) fn reject_recoverable_eventual_overwrite(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    symbol: SymbolId,
    overwrite_origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let Some(obligation) = typed.recoverable_eventual_obligation(symbol).cloned() else {
        return Ok(());
    };
    let name = resolved
        .symbol(symbol)
        .map(|symbol| symbol.name.as_str())
        .unwrap_or("<unknown>");
    let message = format!(
        "recoverable eventual binding '{name}' cannot be overwritten before it is awaited and handled with '||' or check(...)"
    );
    let primary = overwrite_origin
        .clone()
        .or_else(|| obligation.origin.clone());
    let mut error = primary.map_or_else(
        || TypecheckError::new(TypecheckErrorKind::InvalidInput, message.clone()),
        |origin| {
            TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message.clone(), origin)
        },
    );
    if let (Some(overwrite_origin), Some(origin)) = (overwrite_origin.as_ref(), obligation.origin) {
        if overwrite_origin != &origin {
            error = error.with_related_origin(origin, "recoverable eventual created here");
        }
    }
    Err(error)
}

pub(crate) fn reject_unsupported_top_level_binding_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    symbol: SymbolId,
    type_id: crate::CheckedTypeId,
    origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let mut scope = resolved.symbol(symbol).map(|symbol| symbol.scope);
    while let Some(scope_id) = scope {
        let Some(resolved_scope) = resolved.scope(scope_id) else {
            break;
        };
        if matches!(resolved_scope.kind, fol_resolver::ScopeKind::Routine) {
            return Ok(());
        }
        scope = resolved_scope.parent;
    }
    let apparent = super::helpers::apparent_type_id(typed, type_id)?;
    if matches!(
        typed.type_table().get(apparent),
        Some(CheckedType::Channel { .. })
    ) {
        let message =
            "top-level channel bindings are not supported; declare the channel inside its receiving routine";
        return Err(origin.map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Unsupported, message),
            |origin| TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin),
        ));
    }
    let message = if super::helpers::type_contains_fin(typed, type_id) {
        Some(
            "top-level bindings of a 'fin' type are forbidden; a finalized value must be owned by a routine scope, not global storage",
        )
    } else if ownership_moves_on_transfer(typed, type_id) {
        Some(
            "top-level move-only bindings are not supported; global loads cannot transfer unique ownership, so declare the value inside a routine",
        )
    } else if super::helpers::type_contains_borrowed(typed, type_id) {
        Some(
            "top-level bindings containing borrowed values are not supported; global storage cannot preserve lexical borrow lifetimes",
        )
    } else if super::helpers::type_contains_shared_pointer(typed, type_id) {
        Some(
            "top-level bindings containing ptr[shared, T] are not supported; Rc-backed values are not thread-safe global storage",
        )
    } else {
        None
    };
    let Some(message) = message else {
        return Ok(());
    };
    Err(origin.map_or_else(
        || TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        |origin| TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin),
    ))
}

fn is_borrow_from_expression(node: &AstNode) -> bool {
    let node = super::helpers::strip_comments(node);
    if let AstNode::OwnershipOp { options, .. } = node {
        return options.contains(&fol_parser::ast::OwnershipOption::Borrow);
    }
    false
}

fn borrow_source_identifier(node: &AstNode) -> Option<(&AstNode, fol_parser::ast::SyntaxNodeId)> {
    let node = match node {
        // The borrow operation `[bor]owner` / `[mut, bor]owner` peels to its
        // owner operand.
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => operand.as_ref(),
        other => other,
    };
    // A borrow of a place rooted in a binding is a place-borrow of the whole
    // aggregate: `[bor]obj.field`, `[bor]slot[]`, and `[bor]arr[i]` all lock the
    // root binding while the borrow is live (V3_MEM §3.3 inner-place borrows).
    fn root_identifier(node: &AstNode) -> Option<(&AstNode, fol_parser::ast::SyntaxNodeId)> {
        match node {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => Some((node, *syntax_id)),
            AstNode::FieldAccess { object, .. } => root_identifier(object),
            AstNode::IndexAccess { container, .. } => root_identifier(container),
            AstNode::PatternAccess { container, .. } => root_identifier(container),
            AstNode::Commented { node, .. } => root_identifier(node),
            _ => None,
        }
    }
    root_identifier(node)
}

/// The name of a binding, for messages about it.
pub(crate) fn owner_name(resolved: &ResolvedProgram, owner: SymbolId) -> &str {
    resolved
        .symbol(owner)
        .map_or("the owner", |symbol| symbol.name.as_str())
}

/// The field of the owner that a borrow of `owner.field`, or of a place inside
/// it, covers.
pub(crate) fn borrow_source_field(node: &AstNode) -> Option<&str> {
    let mut place = super::helpers::strip_comments(node);
    let mut lent = None;
    loop {
        match place {
            AstNode::OwnershipOp {
                options, operand, ..
            } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => {
                place = super::helpers::strip_comments(operand);
            }
            AstNode::FieldAccess { object, field } => {
                lent = Some(field.as_str());
                place = super::helpers::strip_comments(object);
            }
            AstNode::IndexAccess { container, .. } | AstNode::PatternAccess { container, .. } => {
                lent = None;
                place = super::helpers::strip_comments(container);
            }
            AstNode::Identifier { .. } => return lent,
            _ => return None,
        }
    }
}

pub(crate) fn borrow_source_symbol(resolved: &ResolvedProgram, node: &AstNode) -> Option<SymbolId> {
    let (_, syntax_id) = borrow_source_identifier(node)?;
    resolved
        .reference_at(syntax_id, ReferenceKind::Identifier)?
        .resolved
}

/// Reborrowing is permitted (Slice C §5.2): a borrowed place may be borrowed
/// again, producing a child loan whose owner is the parent borrow binding. The
/// existing scope-stack machinery enforces the reborrow rules — the parent is
/// inaccessible while the child is active (owner-inaccessible check), a second
/// conflicting loan is rejected (register_borrow conflict check), and a reborrow
/// that ultimately roots in an owned local cannot escape the routine (the
/// transitive escaping-borrow check at `return`). Kept as a named seam so the
/// call sites read intentionally and future reborrow-specific rules have a home.
pub(crate) fn reject_reborrow_source(
    _typed: &TypedProgram,
    _symbol: SymbolId,
    _origin: fol_parser::ast::SyntaxOrigin,
) -> Result<(), TypecheckError> {
    Ok(())
}

pub(crate) fn owned_or_borrowed_inner(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
) -> crate::CheckedTypeId {
    match typed.type_table().get(type_id) {
        Some(CheckedType::Owned { inner }) | Some(CheckedType::Borrowed { inner, .. }) => *inner,
        _ => type_id,
    }
}

pub(crate) fn type_contains_eventual(typed: &TypedProgram, type_id: crate::CheckedTypeId) -> bool {
    if !typed.type_table().has_channel_or_eventual() {
        return false;
    }
    fn contains(
        typed: &TypedProgram,
        type_id: crate::CheckedTypeId,
        visited: &mut BTreeSet<crate::CheckedTypeId>,
    ) -> bool {
        if !visited.insert(type_id) {
            return false;
        }
        if let Some(apparent) = typed.apparent_type_override(type_id) {
            return contains(typed, apparent, visited);
        }
        match typed.type_table().get(type_id) {
            Some(CheckedType::Eventual { .. }) => true,
            Some(CheckedType::Declared { args, .. }) => {
                args.iter().any(|arg| contains(typed, *arg, visited))
            }
            Some(CheckedType::Array { element_type, .. })
            | Some(CheckedType::Vector { element_type })
            | Some(CheckedType::Sequence { element_type })
            | Some(CheckedType::Channel { element_type })
            | Some(CheckedType::ChannelSender { element_type })
            | Some(CheckedType::ChannelReceiver { element_type }) => {
                contains(typed, *element_type, visited)
            }
            Some(CheckedType::Optional { inner })
            | Some(CheckedType::Owned { inner })
            | Some(CheckedType::Borrowed { inner, .. }) => contains(typed, *inner, visited),
            Some(CheckedType::Pointer { target, .. }) => contains(typed, *target, visited),
            Some(CheckedType::Error { inner }) => {
                inner.is_some_and(|inner| contains(typed, inner, visited))
            }
            Some(CheckedType::Set { member_types })
            | Some(CheckedType::Relation {
                columns: member_types,
            }) => member_types
                .iter()
                .any(|member| contains(typed, *member, visited)),
            Some(CheckedType::Map {
                key_type,
                value_type,
            }) => contains(typed, *key_type, visited) || contains(typed, *value_type, visited),
            Some(CheckedType::Record { fields }) => fields
                .values()
                .any(|field| contains(typed, *field, visited)),
            Some(CheckedType::Entry { variants }) => variants
                .values()
                .flatten()
                .any(|variant| contains(typed, *variant, visited)),
            Some(CheckedType::Routine(signature)) => {
                signature
                    .params
                    .iter()
                    .any(|param| contains(typed, *param, visited))
                    || signature
                        .return_type
                        .is_some_and(|ret| contains(typed, ret, visited))
                    || signature
                        .error_type
                        .is_some_and(|error| contains(typed, error, visited))
            }
            Some(CheckedType::ForeignHandle { .. }) | Some(CheckedType::Builtin(_)) | None => false,
        }
    }

    contains(typed, type_id, &mut BTreeSet::new())
}

pub(crate) fn type_has_nested_eventual(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
) -> bool {
    match typed.type_table().get(type_id) {
        Some(CheckedType::Eventual {
            value_type,
            error_type,
        }) => {
            type_contains_eventual(typed, *value_type)
                || error_type.is_some_and(|error| type_contains_eventual(typed, error))
        }
        _ => type_contains_eventual(typed, type_id),
    }
}

pub(crate) fn reject_nested_eventual_value(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
    origin: impl super::helpers::IntoLazyOrigin,
    surface: impl Into<String>,
) -> Result<(), TypecheckError> {
    if !typed.type_table().has_channel_or_eventual() || !type_has_nested_eventual(typed, type_id) {
        return Ok(());
    }
    let message = format!(
        "{} cannot embed the internal eventual type in a composite value; transfer or await the eventual directly",
        surface.into()
    );
    Err(match origin.into_origin() {
        Some(origin) => TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin),
        None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
    })
}

fn type_borrow_source(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
) -> Option<Result<TypedExpr, TypecheckError>> {
    // Only short-circuit a borrow of a bare identifier owner, whose borrowed type
    // is the owner's value type. A borrow through an accessor (`[bor]slot[]`,
    // `[bor]obj.field`) must be typed fully so the borrowed type is the accessed
    // place's type, not the whole aggregate's type.
    let operand = match super::helpers::strip_comments(value) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => operand.as_ref(),
        other => other,
    };
    if !matches!(
        super::helpers::strip_comments(operand),
        AstNode::Identifier { .. }
    ) {
        return None;
    }
    let symbol = borrow_source_symbol(resolved, value)?;
    let type_id = typed.typed_symbol(symbol)?.declared_type?;
    Some(Ok(TypedExpr::value(owned_or_borrowed_inner(
        typed, type_id,
    ))))
}

/// Collect the owner symbols of borrow arguments reachable inside a
/// borrow-returning call initializer. When the callee returns a named lifetime
/// `T[bor=L]`, only parameters annotated with the same lifetime `L` are locked;
/// otherwise every explicit borrow argument is locked conservatively.
fn collect_call_borrow_owners(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
    out: &mut Vec<SymbolId>,
) {
    let node = super::helpers::strip_comments(node);
    let is_explicit_borrow = matches!(
        node,
        AstNode::OwnershipOp { options, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Borrow)
    );
    if is_explicit_borrow {
        if let Some(owner) = borrow_source_symbol(resolved, node) {
            if !out.contains(&owner) {
                out.push(owner);
            }
        }
        return;
    }
    match node {
        AstNode::FunctionCall {
            syntax_id, args, ..
        } => {
            if let Some(callee_sym) = syntax_id
                .and_then(|id| resolved.reference_at(id, fol_resolver::ReferenceKind::FunctionCall))
                .and_then(|r| r.resolved)
            {
                if let Some(sig) = typed
                    .typed_symbol(callee_sym)
                    .and_then(|s| s.declared_type)
                    .and_then(|t| typed.type_table().get(t))
                    .and_then(|ct| match ct {
                        CheckedType::Routine(r) => Some(r),
                        _ => None,
                    })
                {
                    if let Some(CheckedType::Borrowed {
                        lifetime: Some(ret_lt),
                        ..
                    }) = sig.return_type.and_then(|rt| typed.type_table().get(rt))
                    {
                        for (idx, arg) in args.iter().enumerate() {
                            let param_ty = match arg {
                                AstNode::NamedArgument { name, .. } => sig
                                    .param_names
                                    .iter()
                                    .position(|pn| pn == name)
                                    .and_then(|pos| sig.params.get(pos))
                                    .copied(),
                                _ => sig.params.get(idx).copied(),
                            };
                            let matches_lt = param_ty
                                .and_then(|pt| typed.type_table().get(pt))
                                .is_some_and(|ct| match ct {
                                    CheckedType::Borrowed {
                                        lifetime: Some(param_lt),
                                        ..
                                    } => param_lt == ret_lt,
                                    _ => false,
                                });
                            if matches_lt {
                                collect_call_borrow_owners(typed, resolved, arg, out);
                            }
                        }
                        return;
                    }
                }
            }
            for arg in args {
                collect_call_borrow_owners(typed, resolved, arg, out);
            }
        }
        AstNode::QualifiedFunctionCall { path, args, .. } => {
            if let Some(callee_sym) = path
                .syntax_id()
                .and_then(|id| {
                    resolved.reference_at(id, fol_resolver::ReferenceKind::QualifiedFunctionCall)
                })
                .and_then(|r| r.resolved)
            {
                if let Some(sig) = typed
                    .typed_symbol(callee_sym)
                    .and_then(|s| s.declared_type)
                    .and_then(|t| typed.type_table().get(t))
                    .and_then(|ct| match ct {
                        CheckedType::Routine(r) => Some(r),
                        _ => None,
                    })
                {
                    if let Some(CheckedType::Borrowed {
                        lifetime: Some(ret_lt),
                        ..
                    }) = sig.return_type.and_then(|rt| typed.type_table().get(rt))
                    {
                        for (idx, arg) in args.iter().enumerate() {
                            let param_ty = match arg {
                                AstNode::NamedArgument { name, .. } => sig
                                    .param_names
                                    .iter()
                                    .position(|pn| pn == name)
                                    .and_then(|pos| sig.params.get(pos))
                                    .copied(),
                                _ => sig.params.get(idx).copied(),
                            };
                            let matches_lt = param_ty
                                .and_then(|pt| typed.type_table().get(pt))
                                .is_some_and(|ct| match ct {
                                    CheckedType::Borrowed {
                                        lifetime: Some(param_lt),
                                        ..
                                    } => param_lt == ret_lt,
                                    _ => false,
                                });
                            if matches_lt {
                                collect_call_borrow_owners(typed, resolved, arg, out);
                            }
                        }
                        return;
                    }
                }
            }
            for arg in args {
                collect_call_borrow_owners(typed, resolved, arg, out);
            }
        }
        AstNode::MethodCall {
            syntax_id,
            object,
            args,
            ..
        } => {
            if let Some(callee_sym) = syntax_id.and_then(|id| typed.method_call_target(id)) {
                let receiver_ty = typed.typed_symbol(callee_sym).and_then(|s| s.receiver_type);
                if let Some(sig) = typed
                    .typed_symbol(callee_sym)
                    .and_then(|s| s.declared_type)
                    .and_then(|t| typed.type_table().get(t))
                    .and_then(|ct| match ct {
                        CheckedType::Routine(r) => Some(r),
                        _ => None,
                    })
                {
                    if let Some(CheckedType::Borrowed {
                        lifetime: Some(ret_lt),
                        ..
                    }) = sig.return_type.and_then(|rt| typed.type_table().get(rt))
                    {
                        let receiver_matches = receiver_ty
                            .and_then(|rt| typed.type_table().get(rt))
                            .is_some_and(|ct| match ct {
                                CheckedType::Borrowed {
                                    lifetime: Some(lt), ..
                                } => lt == ret_lt,
                                _ => false,
                            });
                        if receiver_matches {
                            collect_call_borrow_owners(typed, resolved, object, out);
                        }
                        for (idx, arg) in args.iter().enumerate() {
                            let param_ty = sig.params.get(idx).copied();
                            let matches_lt = param_ty
                                .and_then(|pt| typed.type_table().get(pt))
                                .is_some_and(|ct| match ct {
                                    CheckedType::Borrowed {
                                        lifetime: Some(param_lt),
                                        ..
                                    } => param_lt == ret_lt,
                                    _ => false,
                                });
                            if matches_lt {
                                collect_call_borrow_owners(typed, resolved, arg, out);
                            }
                        }
                        return;
                    }
                }
            }
            collect_call_borrow_owners(typed, resolved, object, out);
            for arg in args {
                collect_call_borrow_owners(typed, resolved, arg, out);
            }
        }
        AstNode::NamedArgument { value, .. } => {
            collect_call_borrow_owners(typed, resolved, value, out);
        }
        _ => {}
    }
}

fn register_borrow_binding(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    binding: SymbolId,
    value: Option<&AstNode>,
    inner: crate::CheckedTypeId,
    mutable: bool,
) -> Result<crate::CheckedTypeId, TypecheckError> {
    let value = value.ok_or_else(|| {
        TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            "borrow bindings require an owner initializer",
        )
    })?;
    let origin = node_origin(resolved, value)
        .or_else(|| {
            resolved
                .symbol(binding)
                .and_then(|symbol| symbol.origin.clone())
        })
        .ok_or_else(|| internal_error("borrow binding lost its syntax origin", None))?;

    // The initializer is either a direct owner (`#owner` / an identifier) or a
    // borrow-returning call whose lent-in owners must all be locked.
    let direct_owner = borrow_source_symbol(resolved, value);
    let lent_field = direct_owner.and_then(|_| borrow_source_field(value));
    let owners = match direct_owner {
        Some(owner) => vec![owner],
        None => {
            let mut owners = Vec::new();
            collect_call_borrow_owners(typed, resolved, value, &mut owners);
            if owners.is_empty() {
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    "borrow bindings require an identifier owner, '[bor]owner', or a borrow-returning call",
                    origin,
                ));
            }
            owners
        }
    };

    for owner in &owners {
        if let Some(move_origin) = typed.moved_binding_origin(*owner).cloned() {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::Ownership,
                format!(
                    "cannot borrow from '{0}', whose value was already moved; borrow it before the move, or give '{0}' a new value first",
                    owner_name(resolved, *owner)
                ),
                origin,
            )
            .with_related_origin(move_origin, "ownership moved here"));
        }
        reject_reborrow_source(typed, *owner, origin.clone())?;

        // A `mux[T]` owner is interior-mutable: `([bor]state).lock()` yields a
        // mutable guard over `T` without the handle being `var[mut]` (V3_MEM
        // §8.3). Exempt mutex owners from the mutable-borrow `var[mut]` rule.
        let owner_is_mutex = typed
            .typed_symbol(*owner)
            .is_some_and(|symbol| symbol.is_mutex);
        if mutable && !super::helpers::symbol_allows_mutable_borrow(typed, *owner) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::BorrowMutability,
                "mutable borrow requires an owner declared with 'var[mut]'",
                origin,
            ));
        }
        // Capturing a `mux[T]` lock into a `var[mut, bor]` binding is the
        // lifetime-scoped guard-VALUE form: promote the active lock so it is
        // rejected from crossing spawn/await/blocking-receive/blocking-select
        // while live (V3_MEM §8.3). The handle-lock form stays unbound. The
        // binding itself is also flagged so the whole guard cannot be moved,
        // copied, or cloned as a value.
        if mutable && owner_is_mutex {
            typed.mark_guard_bound(*owner);
            if let Some(guard_symbol) = typed.typed_symbol_mut(binding) {
                guard_symbol.is_mutex_guard = true;
            }
        }
    }

    for owner in &owners {
        let borrow = ActiveBorrow {
            owner: *owner,
            binding,
            scope: context.scope_id,
            mutable,
            field: lent_field
                .filter(|_| {
                    !typed
                        .typed_symbol(*owner)
                        .is_some_and(|symbol| symbol.is_mutex)
                })
                .map(str::to_string),
            origin: origin.clone(),
        };
        if let Some(conflict) = typed.register_borrow(borrow) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::BorrowConflict,
                format!(
                    "borrow conflicts with an active {}borrow of the same owner '{}'",
                    if conflict.mutable { "mutable " } else { "" },
                    owner_name(resolved, *owner)
                ),
                origin,
            )
            .with_related_origin(conflict.origin, "conflicting borrow created here"));
        }
    }

    let borrowed = typed.type_table_mut().intern(CheckedType::Borrowed {
        inner,
        mutable,
        lifetime: None,
    });
    let symbol = typed
        .typed_symbol_mut(binding)
        .ok_or_else(|| internal_error("typed borrow binding disappeared", None))?;
    symbol.declared_type = Some(borrowed);
    Ok(borrowed)
}

pub(crate) fn track_value_transfer(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: Option<&AstNode>,
    actual_type: crate::CheckedTypeId,
) -> Result<(), TypecheckError> {
    let Some(value) = value else {
        return Ok(());
    };
    match super::helpers::strip_comments(value) {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            name,
        } => track_identifier_transfer(
            typed,
            resolved,
            context,
            value,
            *syntax_id,
            name,
            actual_type,
        ),
        AstNode::FieldAccess { object, field }
            if ownership_moves_on_transfer(typed, actual_type) =>
        {
            track_move_only_field_transfer(
                typed,
                resolved,
                context,
                value,
                object,
                field,
                actual_type,
            )
        }
        AstNode::IndexAccess { .. } if ownership_moves_on_transfer(typed, actual_type) => {
            reject_move_only_projection_transfer(resolved, value, "indexed projection")
        }
        AstNode::PatternAccess {
            container,
            patterns,
        } if patterns.is_empty() && ownership_moves_on_transfer(typed, actual_type) => {
            track_payload_transfer(typed, resolved, context, value, container, actual_type)
        }
        _ => Ok(()),
    }
}

/// Record the read-only views of a shell and of its payload, and return the
/// view of the payload.
pub(crate) fn intern_views(
    typed: &mut TypedProgram,
    shell: crate::CheckedTypeId,
    payload: crate::CheckedTypeId,
) -> crate::CheckedTypeId {
    let shell = match typed.type_table().get(shell) {
        Some(CheckedType::Borrowed { inner, .. }) => *inner,
        _ => shell,
    };
    let mut view = |inner| {
        typed.type_table_mut().intern(CheckedType::Borrowed {
            inner,
            mutable: false,
            lifetime: None,
        })
    };
    view(shell);
    view(payload)
}

/// Moving the payload out of `container[]` consumes the shell or unique pointer
/// that held it.
fn track_payload_transfer(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: &AstNode,
    container: &AstNode,
    payload_type: crate::CheckedTypeId,
) -> Result<(), TypecheckError> {
    let holder = match super::helpers::strip_comments(container) {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            name,
        } => resolved
            .reference_at(*syntax_id, fol_resolver::ReferenceKind::Identifier)
            .and_then(|reference| reference.resolved)
            .and_then(|symbol| typed.typed_symbol(symbol))
            .and_then(|symbol| symbol.declared_type)
            .map(|declared| (name, declared)),
        _ => None,
    };
    let Some((name, declared)) = holder else {
        return track_value_transfer(typed, resolved, context, Some(container), payload_type);
    };
    let apparent = super::helpers::apparent_type_id(typed, declared)?;
    if matches!(
        typed.type_table().get(apparent),
        Some(CheckedType::Pointer { shared: true, .. })
    ) {
        return Err(super::helpers::with_node_origin(
            resolved,
            value,
            TypecheckErrorKind::Ownership,
            format!(
                "cannot move the value out of the shared pointer '{name}', which other owners can still read; read a field through '{name}[]', or copy the value with '[cln]'"
            ),
        ));
    }
    track_value_transfer(typed, resolved, context, Some(container), declared)
}

fn track_identifier_transfer(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: &AstNode,
    syntax_id: fol_parser::ast::SyntaxNodeId,
    name: &str,
    actual_type: crate::CheckedTypeId,
) -> Result<(), TypecheckError> {
    if let Some(CheckedType::Borrowed { inner, .. }) = typed.type_table().get(actual_type) {
        if ownership_moves_on_transfer(typed, *inner) {
            let message =
                format!("move-only value cannot be transferred out of borrow binding '{name}'; use it through the borrow, or move it from its owner");
            return Err(node_origin(resolved, value).map_or_else(
                || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::Ownership,
                        message.clone(),
                        origin,
                    )
                },
            ));
        }
    }
    let eventual = matches!(
        typed.type_table().get(actual_type),
        Some(CheckedType::Eventual { .. })
    );
    let ownership_move = ownership_moves_on_transfer(typed, actual_type);
    if !eventual && !ownership_move {
        return Ok(());
    }
    let Some(reference) = resolved.reference_at(syntax_id, fol_resolver::ReferenceKind::Identifier)
    else {
        return Ok(());
    };
    let Some(symbol) = reference.resolved else {
        return Ok(());
    };
    reject_repeated_outer_move(resolved, context, value, symbol, name)?;
    if let Some(origin) = node_origin(resolved, value) {
        if eventual {
            typed.mark_eventual_transferred(symbol, origin);
        } else {
            typed.mark_binding_moved(symbol, origin);
        }
    }
    Ok(())
}

fn track_move_only_field_transfer(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: &AstNode,
    object: &AstNode,
    field: &str,
    actual_type: crate::CheckedTypeId,
) -> Result<(), TypecheckError> {
    let Some((root, syntax_id, name)) = projection_root_identifier(object) else {
        // A temporary record can surrender a move-only field directly; there
        // is no source binding that remains available afterward.
        return Ok(());
    };
    let symbol = resolved
        .reference_at(syntax_id, fol_resolver::ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved);
    // A variant that is named through its type is a new value each time.
    let names_type = symbol
        .and_then(|symbol| resolved.symbol(symbol))
        .is_some_and(|symbol| matches!(symbol.kind, SymbolKind::Type | SymbolKind::Alias));
    if names_type {
        return Ok(());
    }
    let root_symbol = symbol.and_then(|symbol| typed.typed_symbol(symbol));
    let borrowed_root = root_symbol
        .and_then(|symbol| symbol.declared_type)
        .is_some_and(|type_id| {
            matches!(
                typed.type_table().get(type_id),
                Some(CheckedType::Borrowed { .. })
            )
        });
    let mutex_root = root_symbol.is_some_and(|symbol| symbol.is_mutex);
    if borrowed_root || mutex_root {
        let surface = if borrowed_root {
            "borrowed"
        } else {
            "mutex-guarded"
        };
        let message = format!(
            "move-only field projection '.{field}' cannot be transferred from a {surface} value"
        );
        return Err(node_origin(resolved, value).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
            |origin| {
                TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
            },
        ));
    }

    // Static-place partial move (Slice C §3.1): transferring a single named
    // field of a direct owned binding invalidates only that field. The rest of
    // the aggregate stays readable, matching the Rust field-move emission.
    let object_is_direct_identifier = matches!(
        super::helpers::strip_comments(object),
        AstNode::Identifier { .. }
    );
    if object_is_direct_identifier {
        if let (Some(symbol), Some(origin)) = (symbol, node_origin(resolved, value)) {
            reject_repeated_outer_move(resolved, context, value, symbol, name)?;
            // A `fin` value must be moved whole-value; a partial field move is
            // rejected because its finalizer requires the complete value (plan
            // §3). The whole-value move path (below) remains allowed.
            if root_binding_type_claims_fin(typed, symbol) {
                let message = format!(
                    "cannot partially move field '.{field}' out of the 'fin' value '{name}'; a finalized value must be moved whole so its finalizer sees the complete value"
                );
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::Ownership,
                    message,
                    origin,
                ));
            }
            typed.mark_field_moved(symbol, field, origin);
            return Ok(());
        }
    }
    // A deeper projection (`base.inner.field`) has no single-level place we can
    // track precisely; conservatively consume the entire root binding.
    track_identifier_transfer(typed, resolved, context, root, syntax_id, name, actual_type)
}

/// Whether the binding's declared type is (or peels/resolves to) a type that
/// claims custom finalization, so a partial move out of it must be rejected.
fn root_binding_type_claims_fin(typed: &TypedProgram, symbol: SymbolId) -> bool {
    typed
        .typed_symbol(symbol)
        .and_then(|symbol| symbol.declared_type)
        .is_some_and(|type_id| typed.type_resolves_to_fin(type_id))
}

fn projection_root_identifier(
    node: &AstNode,
) -> Option<(&AstNode, fol_parser::ast::SyntaxNodeId, &str)> {
    match super::helpers::strip_comments(node) {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            name,
        } => Some((node, *syntax_id, name.as_str())),
        AstNode::FieldAccess { object, .. } => projection_root_identifier(object),
        _ => None,
    }
}

fn reject_move_only_projection_transfer(
    resolved: &ResolvedProgram,
    value: &AstNode,
    surface: impl std::fmt::Display,
) -> Result<(), TypecheckError> {
    let message =
        format!("move-only {surface} cannot be transferred; partial moves are not supported");
    Err(node_origin(resolved, value).map_or_else(
        || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
        |origin| {
            TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
        },
    ))
}

pub(crate) fn reject_repeated_outer_move(
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: &AstNode,
    symbol: SymbolId,
    name: &str,
) -> Result<(), TypecheckError> {
    let Some(loop_scope) = context.repeating_loop_scope else {
        return Ok(());
    };
    let declaration = resolved.symbol(symbol).ok_or_else(|| {
        internal_error(
            "resolved move-only binding disappeared before move checking",
            None,
        )
    })?;
    let declared_inside_loop = std::iter::successors(Some(declaration.scope), |scope_id| {
        resolved.scope(*scope_id).and_then(|scope| scope.parent)
    })
    .any(|scope_id| scope_id == loop_scope);
    if declared_inside_loop {
        return Ok(());
    }

    let message = format!(
        "move-only binding '{name}' declared outside a repeating loop cannot be transferred from the loop body"
    );
    let error = node_origin(resolved, value).map_or_else(
        || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
        |origin| {
            TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
        },
    );
    Err(declaration.origin.clone().map_or(error.clone(), |origin| {
        error.with_related_origin(origin, "move-only binding declared here")
    }))
}

/// Rejects a bare borrowed-environment closure identifier escaping its scope.
pub(crate) fn reject_escaping_bor_env_closure(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
) -> Result<(), TypecheckError> {
    if let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = super::helpers::strip_comments(value)
    {
        let escaping_closure = resolved
            .reference_at(*syntax_id, fol_resolver::ReferenceKind::Identifier)
            .and_then(|reference| reference.resolved)
            .filter(|symbol| typed.is_bor_env_closure(*symbol));
        if let Some(symbol) = escaping_closure {
            let name = resolved
                .symbol(symbol)
                .map(|symbol| symbol.name.as_str())
                .unwrap_or("<unknown>");
            let message = format!(
                "closure '{name}' holds borrowed captures and cannot escape its scope; call it locally, or capture with '[cpy]' or '[cln]'"
            );
            return Err(node_origin(resolved, value).map_or_else(
                || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::Ownership,
                        message.clone(),
                        origin,
                    )
                },
            ));
        }
    }
    Ok(())
}

/// §2.2: reject an untagged transfer of a CONCRETE move-only value at a transfer
/// boundary (assignment, return, call argument, ...). Fires only for a bare
/// identifier whose type moves on transfer and is not a generic parameter —
/// generic-`T` transfers are conditional obligations tagged at the concrete call
/// site. `describe` names the boundary in the diagnostic.
pub(crate) fn reject_untagged_owned_transfer(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
    actual: crate::CheckedTypeId,
    describe: &str,
) -> Result<(), TypecheckError> {
    reject_escaping_bor_env_closure(typed, resolved, value)?;
    if matches!(
        super::helpers::strip_comments(value),
        AstNode::Identifier { .. }
    ) && ownership_moves_on_transfer(typed, actual)
        && !crate::decls::checked_type_contains_generic_param(typed, actual)
    {
        let message = format!(
            "an owned value {describe} must state its operation: use '[mov]', '[cpy]', or '[cln]'"
        );
        return Err(node_origin(resolved, value).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
            |origin| {
                TypecheckError::with_origin(TypecheckErrorKind::Ownership, message.clone(), origin)
            },
        ));
    }
    Ok(())
}

/// Whether transferring a checked value consumes its source.
///
/// Lowering also uses this compiler-owned classification when an operation's
/// value category cannot be recovered faithfully from structural lowered
/// types alone (notably nominal pointer pointees).
pub fn ownership_moves_on_transfer(typed: &TypedProgram, type_id: crate::CheckedTypeId) -> bool {
    if let Some(cached) = typed.moves_on_transfer_cache().get(type_id) {
        return cached;
    }
    let mut visited = std::collections::HashSet::new();
    let mut hit_cycle = false;
    ownership_moves_on_transfer_inner(typed, type_id, &mut visited, &mut hit_cycle)
}

fn ownership_moves_on_transfer_inner(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
    visited: &mut std::collections::HashSet<crate::CheckedTypeId>,
    hit_cycle: &mut bool,
) -> bool {
    if let Some(cached) = typed.moves_on_transfer_cache().get(type_id) {
        return cached;
    }
    if !visited.insert(type_id) {
        *hit_cycle = true;
        return false;
    }
    let mut child_cycle = false;
    let moves = if typed.type_claims_fin(type_id) {
        true
    } else if let Some(apparent) = typed.apparent_type_override(type_id) {
        ownership_moves_on_transfer_inner(typed, apparent, visited, &mut child_cycle)
    } else {
        match typed.type_table().get(type_id) {
            Some(CheckedType::Owned { .. })
            | Some(CheckedType::ForeignHandle { .. })
            | Some(CheckedType::Pointer {
                shared: false,
                weak: false,
                ..
            })
            | Some(CheckedType::Eventual { .. })
            | Some(CheckedType::Channel { .. })
            | Some(CheckedType::ChannelReceiver { .. }) => true,
            Some(CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                symbol,
                ..
            }) => !typed
                .generic_capability_constraints(*symbol)
                .is_some_and(|bounds| bounds.contains("copy") || bounds.contains("clone")),
            Some(CheckedType::Declared { symbol, args, .. }) => {
                args.iter().any(|arg| {
                    ownership_moves_on_transfer_inner(typed, *arg, visited, &mut child_cycle)
                }) || typed
                    .typed_symbol(*symbol)
                    .and_then(|symbol| symbol.declared_type)
                    .is_some_and(|declared| {
                        ownership_moves_on_transfer_inner(
                            typed,
                            declared,
                            visited,
                            &mut child_cycle,
                        )
                    })
            }
            Some(CheckedType::Array { element_type, .. })
            | Some(CheckedType::Vector { element_type })
            | Some(CheckedType::Sequence { element_type }) => {
                ownership_moves_on_transfer_inner(typed, *element_type, visited, &mut child_cycle)
            }
            Some(CheckedType::Optional { inner })
            | Some(CheckedType::Error { inner: Some(inner) }) => {
                ownership_moves_on_transfer_inner(typed, *inner, visited, &mut child_cycle)
            }
            Some(CheckedType::Set { member_types })
            | Some(CheckedType::Relation {
                columns: member_types,
            }) => member_types.iter().any(|member| {
                ownership_moves_on_transfer_inner(typed, *member, visited, &mut child_cycle)
            }),
            Some(CheckedType::Map {
                key_type,
                value_type,
            }) => {
                ownership_moves_on_transfer_inner(typed, *key_type, visited, &mut child_cycle)
                    || ownership_moves_on_transfer_inner(
                        typed,
                        *value_type,
                        visited,
                        &mut child_cycle,
                    )
            }
            Some(CheckedType::Record { fields }) => fields.values().any(|field| {
                ownership_moves_on_transfer_inner(typed, *field, visited, &mut child_cycle)
            }),
            Some(CheckedType::Entry { variants }) => variants.values().flatten().any(|variant| {
                ownership_moves_on_transfer_inner(typed, *variant, visited, &mut child_cycle)
            }),
            Some(CheckedType::Builtin(_))
            | Some(CheckedType::Borrowed { .. })
            | Some(CheckedType::Pointer { shared: true, .. })
            | Some(CheckedType::Pointer {
                shared: false,
                weak: true,
                ..
            })
            | Some(CheckedType::ChannelSender { .. })
            | Some(CheckedType::Error { inner: None })
            | Some(CheckedType::Routine(_))
            | None => false,
        }
    };
    if moves || !child_cycle {
        typed.moves_on_transfer_cache().insert(type_id, moves);
    } else {
        *hit_cycle = true;
    }
    moves
}

pub(crate) fn type_record_init(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    fields: &[fol_parser::ast::RecordInitField],
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    use super::helpers::{apparent_type_id, describe_type};
    use crate::CheckedType;

    let initializer_origin = fields
        .first()
        .and_then(|field| node_origin(resolved, &field.value));
    let Some(expected_type) = expected_type else {
        return Err(initializer_origin.clone().map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    "record initializers require an expected record type",
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::Unsupported,
                    "record initializers require an expected record type",
                    origin,
                )
            },
        ));
    };
    let apparent = apparent_type_id(typed, expected_type)?;
    let Some(CheckedType::Record {
        fields: expected_fields,
    }) = typed.type_table().get(apparent)
    else {
        return Err(initializer_origin.clone().map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "record initializer requires a record expected type, got '{}'",
                        describe_type(typed, expected_type)
                    ),
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "record initializer requires a record expected type, got '{}'",
                        describe_type(typed, expected_type)
                    ),
                    origin,
                )
            },
        ));
    };
    let expected_fields = expected_fields.clone();
    // An imported C record is declared in a mounted C-import namespace. Its
    // fields have no FOL literal a caller could write -- an opaque pointer, a
    // char array wider than any spelling -- so a partial initializer defaults
    // the ones it omits: the value exists to be passed to a provider that
    // fills it, so what FOL wrote first does not matter.
    let is_foreign_record = matches!(
        typed.type_table().get(expected_type),
        Some(CheckedType::Declared { symbol, .. })
            if resolved
                .symbol(*symbol)
                .is_some_and(|symbol| resolved.is_c_import_scope(symbol.scope))
    );
    let mut seen = BTreeSet::new();
    let mut field_effects = Vec::new();

    for field in fields {
        let name_origin = field
            .syntax_id
            .and_then(|id| super::helpers::origin_for(resolved, id))
            .or_else(|| node_origin(resolved, &field.value));
        let field_origin = node_origin(resolved, &field.value).or_else(|| name_origin.clone());
        let Some(field_type) = expected_fields.get(&field.name).copied() else {
            let message = format!(
                "the record type '{}' does not define a field named '{}'{}",
                describe_type(typed, expected_type),
                field.name,
                super::helpers::known_names_hint(
                    &field.name,
                    "fields",
                    expected_fields.keys().cloned().collect()
                )
            );
            let kind = TypecheckErrorKind::InvalidInput;
            return Err(match name_origin {
                Some(origin) => TypecheckError::with_origin(kind, message, origin),
                None => TypecheckError::new(kind, message),
            });
        };
        if !seen.insert(field.name.clone()) {
            let message = format!("record initializer repeats the field '{}'", field.name);
            let kind = TypecheckErrorKind::InvalidInput;
            return Err(match name_origin {
                Some(origin) => TypecheckError::with_origin(kind, message, origin),
                None => TypecheckError::new(kind, message),
            });
        }
        let actual_expr =
            type_node_with_expectation(typed, resolved, context, &field.value, Some(field_type))
                .map_err(|error| {
                    field_origin
                        .clone()
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
                })?;
        reject_recoverable_error_shell_conversion(
            typed,
            field_type,
            &actual_expr,
            field_origin.clone(),
            format!("record field '{}'", field.name),
        )?;
        let actual_expr = plain_value_expr(
            typed,
            context,
            actual_expr,
            field_origin.clone(),
            format!("record field '{}'", field.name),
        )?;
        field_effects.push(actual_expr.recoverable_effect);
        let actual = actual_expr
            .required_value(format!(
                "record initializer field '{}' does not have a type",
                field.name
            ))
            .map_err(|_| {
                field_origin.clone().map_or_else(
                    || {
                        TypecheckError::new(
                            TypecheckErrorKind::InvalidInput,
                            format!(
                                "record initializer field '{}' does not have a type",
                                field.name
                            ),
                        )
                    },
                    |origin| {
                        TypecheckError::with_origin(
                            TypecheckErrorKind::InvalidInput,
                            format!(
                                "record initializer field '{}' does not have a type",
                                field.name
                            ),
                            origin,
                        )
                    },
                )
            })?;
        ensure_assignable(
            typed,
            field_type,
            actual,
            format!("record field '{}'", field.name),
            field_origin.clone(),
        )?;
        // §2.2: initializing a record field from an existing owned value is a
        // transfer boundary and must state its operation explicitly.
        reject_untagged_owned_transfer(
            typed,
            resolved,
            &field.value,
            actual,
            &format!("assigned to field '{}'", field.name),
        )?;
        track_value_transfer(typed, resolved, context, Some(&field.value), actual)?;
    }

    // Fields carrying a declared default may be omitted; the default fills
    // them during lowering. Only fields without a default stay required.
    let defaulted: BTreeSet<String> = typed
        .record_layout(expected_type)
        .map(|layout| {
            layout
                .iter()
                .filter(|field| field.default.is_some())
                .map(|field| field.name.clone())
                .collect()
        })
        .unwrap_or_default();
    let missing = expected_fields
        .keys()
        .filter(|name| !seen.contains(*name) && !defaulted.contains(*name))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() && !is_foreign_record {
        return Err(initializer_origin.map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::IncompatibleType,
                    format!(
                        "record initializer is missing required fields: {}",
                        missing.join(", ")
                    ),
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::IncompatibleType,
                    format!(
                        "record initializer is missing required fields: {}",
                        missing.join(", ")
                    ),
                    origin,
                )
            },
        ));
    }

    let merged = merge_recoverable_effects(
        typed,
        initializer_origin.clone(),
        "record initializer",
        field_effects,
    )?;
    Ok(TypedExpr::value(expected_type).with_optional_effect(merged))
}
