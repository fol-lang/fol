use crate::{decls, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{
    AstNode, BinaryOperator, ChannelEndpoint, LoopCondition, SelectArm, WhenCase,
};
use fol_resolver::{ResolvedProgram, SymbolKind};

use super::helpers::{
    apparent_type_id, ensure_assignable, invalid_binary_operator_error, is_equality_type,
    is_v1_assignable, loop_body_scope, merge_recoverable_effects, node_origin, plain_value_expr,
    record_symbol_type, reject_recoverable_error_shell_conversion, unsupported_node_surface,
    with_node_origin,
};
use super::{
    type_body, type_body_with_expectation, type_inline_body, type_node, type_node_with_expectation,
};
use super::{TypeContext, TypedExpr};

/// Whether an `on(v)` arm only looks at its payload: the scrutinee is a borrow,
/// or a field or element that its owner keeps.
fn scrutinee_keeps_payload(
    typed: &TypedProgram,
    scrutinee: &AstNode,
    selector_type: crate::CheckedTypeId,
) -> bool {
    matches!(
        typed.type_table().get(selector_type),
        Some(crate::CheckedType::Borrowed { .. })
    ) || matches!(
        super::helpers::strip_comments(scrutinee),
        AstNode::FieldAccess { .. } | AstNode::IndexAccess { .. }
    )
}

pub(crate) fn type_when(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    expr: &AstNode,
    cases: &[WhenCase],
    default: Option<&[AstNode]>,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let discards_value = context.discards_value;
    let failures = typed.failure_count();
    let selector_raw = type_node(
        typed,
        resolved,
        TypeContext {
            discards_value: false,
            ..context
        },
        expr,
    )?;
    let selector_expr = plain_value_expr(
        typed,
        context,
        selector_raw,
        node_origin(resolved, expr),
        "when selector",
    )?;
    let selector_type = selector_expr.required_value("when selector does not have a type")?;
    let selector_apparent = apparent_type_id(typed, selector_type)?;
    if cases.is_empty() {
        ensure_assignable(
            typed,
            typed.builtin_types().bool_,
            selector_type,
            "case-less when condition".to_string(),
            node_origin(resolved, expr),
        )?;
        let Some(default) = default else {
            return Err(unsupported_node_surface(
                resolved,
                expr,
                "when statements require a default branch",
            ));
        };
        let entry_flow = typed.ownership_flow_state();
        let default_expr = type_arm_body(typed, resolved, context, default, None);
        if typed.failure_count() > failures {
            return Err(TypecheckError::reported());
        }
        let mut branch_flows = vec![entry_flow.clone()];
        if !default_expr.is_never(typed) {
            branch_flows.push(typed.ownership_flow_state());
        }
        typed.merge_ownership_flows(&entry_flow, &branch_flows);
        let merged = merge_recoverable_effects(
            typed,
            node_origin(resolved, expr),
            "case-less when statement",
            [
                selector_expr.recoverable_effect,
                default_expr.recoverable_effect,
            ],
        )?;
        return Ok(TypedExpr::none().with_optional_effect(merged));
    }
    let mut case_types = Vec::new();
    let entry_flow = typed.ownership_flow_state();
    let mut branch_flows = Vec::new();
    let mut covered_entry_variants = std::collections::BTreeSet::new();
    let selector_entry_variants = match typed.type_table().get(selector_apparent) {
        Some(crate::CheckedType::Entry { variants }) => Some(variants.clone()),
        _ => None,
    };

    for case in cases {
        match case {
            // Membership and channel arms are declared syntax, but their
            // semantics (container membership, range matching, channels)
            // are later-milestone surfaces; keep the boundary explicit
            // instead of silently lowering them as equality checks.
            WhenCase::Has { .. } => {
                return Err(unsupported_node_surface(
                    resolved,
                    expr,
                    "membership when/has branches are not yet supported",
                ));
            }
            WhenCase::In { .. } => {
                return Err(unsupported_node_surface(
                    resolved,
                    expr,
                    "range/set when/in branches are not yet supported",
                ));
            }
            WhenCase::On { channel, body } => {
                // Safe shell choice (V3_MEM §3.3): the scrutinee must be a
                // nil-able shell, and `on(v)` binds its present payload `T`. Both
                // `opt[T]` (present branch = some) and `err[T]` (present branch =
                // a stored error payload; `nil` = no error) are nil-able shells.
                let payload_type = match typed.type_table().get(selector_apparent) {
                    Some(crate::CheckedType::Optional { inner }) => *inner,
                    Some(crate::CheckedType::Error { inner: Some(inner) }) => *inner,
                    _ => {
                        return Err(unsupported_node_surface(
                            resolved,
                            expr,
                            "an 'on' branch requires an 'opt[T]' or 'err[T]' scrutinee; channel 'on' is not supported (use select)",
                        ));
                    }
                };
                let (on_scope, symbol) = match channel {
                    AstNode::Identifier {
                        name,
                        syntax_id: Some(syntax_id),
                    } => {
                        let scope = resolved.scope_for_syntax(*syntax_id).ok_or_else(|| {
                            TypecheckError::new(
                                TypecheckErrorKind::Internal,
                                "'on' branch lost its resolver scope",
                            )
                        })?;
                        let symbol = decls::find_symbol_id_in_scope(
                            resolved,
                            context.source_unit_id,
                            scope,
                            &[SymbolKind::ValueBinding],
                            name,
                        )?;
                        (scope, symbol)
                    }
                    _ => {
                        return Err(node_origin(resolved, expr).map_or_else(
                            || {
                                TypecheckError::new(
                                    TypecheckErrorKind::InvalidInput,
                                    "an 'on' branch requires a payload binding name, e.g. 'on(value)'",
                                )
                            },
                            |origin| {
                                TypecheckError::with_origin(
                                    TypecheckErrorKind::InvalidInput,
                                    "an 'on' branch requires a payload binding name, e.g. 'on(value)'",
                                    origin,
                                )
                            },
                        ));
                    }
                };
                let moves = super::bindings::ownership_moves_on_transfer(typed, payload_type);
                let viewed = moves && scrutinee_keeps_payload(typed, expr, selector_type);
                let binding_type = if viewed {
                    super::bindings::intern_views(typed, selector_type, payload_type)
                } else {
                    payload_type
                };
                decls::record_symbol_type(typed, symbol, binding_type)?;
                let body_context = TypeContext {
                    scope_id: on_scope,
                    ..context
                };
                let body_entry_flow = typed.ownership_flow_state();
                if moves && !viewed {
                    if let (AstNode::Identifier { .. }, Some(origin)) = (
                        super::helpers::strip_comments(expr),
                        node_origin(resolved, expr),
                    ) {
                        typed.note_move_way(origin, crate::model::MoveWay::Opened);
                    }
                    super::bindings::track_value_transfer(
                        typed,
                        resolved,
                        context,
                        Some(expr),
                        selector_type,
                    )?;
                }
                let body_type = type_body_with_expectation(
                    typed,
                    resolved,
                    body_context,
                    body,
                    true,
                    true,
                    expected_type,
                );
                let body_type = settle_arm(typed, body_type);
                if !body_type.is_never(typed) {
                    branch_flows.push(typed.ownership_flow_state());
                }
                typed.restore_ownership_flow(&body_entry_flow);
                case_types.push(body_type);
            }
            WhenCase::Is { value, body } => {
                if let Some((variant_name, body_type)) = try_type_entry_is_case(
                    typed,
                    resolved,
                    context,
                    selector_type,
                    selector_entry_variants.as_ref(),
                    value,
                    body,
                    expected_type,
                    &mut branch_flows,
                )? {
                    covered_entry_variants.insert(variant_name);
                    case_types.push(body_type);
                    continue;
                }
                let selector_value_type =
                    super::bindings::owned_or_borrowed_inner(typed, selector_type);
                let condition_raw = type_node_with_expectation(
                    typed,
                    resolved,
                    context,
                    value,
                    Some(selector_value_type),
                )?;
                let condition_expr = plain_value_expr(
                    typed,
                    context,
                    condition_raw,
                    node_origin(resolved, value),
                    "when condition",
                )?;
                let condition_type =
                    condition_expr.required_value("when condition does not have a type")?;
                ensure_assignable(
                    typed,
                    selector_value_type,
                    condition_type,
                    "when condition".to_string(),
                    node_origin(resolved, value),
                )?;
                let condition_apparent = apparent_type_id(typed, condition_type)?;
                if selector_apparent != condition_apparent
                    || !is_equality_type(typed, selector_apparent)
                {
                    let error = invalid_binary_operator_error(
                        typed,
                        &BinaryOperator::Eq,
                        selector_value_type,
                        condition_type,
                    );
                    return Err(node_origin(resolved, value)
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin)));
                }
                if selector_entry_variants.is_some() {
                    if let Some(variant) = entry_variant_name_from_expr(value) {
                        covered_entry_variants.insert(variant);
                    }
                }
                let body_entry_flow = typed.ownership_flow_state();
                let body_type = type_arm_body(typed, resolved, context, body, expected_type);
                if !body_type.is_never(typed) {
                    branch_flows.push(typed.ownership_flow_state());
                }
                typed.restore_ownership_flow(&body_entry_flow);
                case_types.push(body_type);
            }
            WhenCase::Case { condition, body } => {
                // The scrutinee is what the arm is compared against, so it is
                // also what the arm expects. An entry variant read needs that
                // expectation to narrow to the value it stands for.
                let selector_value_type =
                    super::bindings::owned_or_borrowed_inner(typed, selector_type);
                let condition_raw = type_node_with_expectation(
                    typed,
                    resolved,
                    context,
                    condition,
                    Some(selector_value_type),
                )?;
                let condition_expr = plain_value_expr(
                    typed,
                    context,
                    condition_raw,
                    node_origin(resolved, condition),
                    "when condition",
                )?;
                let condition_type =
                    condition_expr.required_value("when condition does not have a type")?;
                if is_true_literal(condition)
                    && !is_v1_assignable(typed, selector_value_type, condition_type)?
                {
                    return Err(not_a_condition_error(typed, resolved, expr, selector_type));
                }
                ensure_assignable(
                    typed,
                    selector_value_type,
                    condition_type,
                    "when condition".to_string(),
                    node_origin(resolved, condition),
                )?;
                let condition_apparent = apparent_type_id(typed, condition_type)?;
                if selector_apparent != condition_apparent
                    || !is_equality_type(typed, selector_apparent)
                {
                    let error = invalid_binary_operator_error(
                        typed,
                        &BinaryOperator::Eq,
                        selector_value_type,
                        condition_type,
                    );
                    return Err(node_origin(resolved, condition)
                        .map_or(error.clone(), |origin| error.with_fallback_origin(origin)));
                }
                if selector_entry_variants.is_some() {
                    if let Some(variant) = entry_variant_name_from_expr(condition) {
                        covered_entry_variants.insert(variant);
                    }
                }
                let body_entry_flow = typed.ownership_flow_state();
                let body_type = type_arm_body(typed, resolved, context, body, expected_type);
                if !body_type.is_never(typed) {
                    branch_flows.push(typed.ownership_flow_state());
                }
                typed.restore_ownership_flow(&body_entry_flow);
                case_types.push(body_type);
            }
            WhenCase::Of { .. } => {
                return Err(unsupported_node_surface(
                    resolved,
                    expr,
                    "type-matching when/of branches are not yet supported",
                ));
            }
        }
    }

    let default_expr = if let Some(default) = default {
        let default_expr = type_arm_body(typed, resolved, context, default, expected_type);
        if !default_expr.is_never(typed) {
            branch_flows.push(typed.ownership_flow_state());
        }
        Some(default_expr)
    } else if let Some(variants) = &selector_entry_variants {
        let ordered_names: Vec<String> = if let Some(layout) = typed.entry_layout(selector_type) {
            layout.iter().map(|variant| variant.name.clone()).collect()
        } else {
            variants.keys().cloned().collect()
        };
        let missing: Vec<&str> = ordered_names
            .iter()
            .filter(|name| !covered_entry_variants.contains(*name))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let message = format!(
                "non-exhaustive when over entry '{}': missing {} (add arms or a '*' default branch)",
                super::helpers::describe_type(typed, selector_type),
                missing.join(", ")
            );
            return Err(with_node_origin(
                resolved,
                expr,
                TypecheckErrorKind::InvalidInput,
                message,
            ));
        }
        None
    } else if bool_arms_cover(cases) {
        None
    } else {
        return Err(unsupported_node_surface(
            resolved,
            expr,
            "when expressions require a default branch",
        ));
    };

    if typed.failure_count() > failures {
        return Err(TypecheckError::reported());
    }

    typed.merge_ownership_flows(&entry_flow, &branch_flows);
    let mut all_branches: Vec<&TypedExpr> = case_types.iter().collect();
    if let Some(default_expr) = default_expr.as_ref() {
        all_branches.push(default_expr);
    }

    let branch_effects = all_branches
        .iter()
        .map(|branch| branch.recoverable_effect)
        .chain(std::iter::once(selector_expr.recoverable_effect))
        .collect::<Vec<_>>();
    let merged = merge_recoverable_effects(
        typed,
        node_origin(resolved, expr),
        "when expression",
        branch_effects,
    )?;

    if discards_value && all_branches.iter().any(|branch| !branch.is_never(typed)) {
        return Ok(TypedExpr::none().with_optional_effect(merged));
    }
    let Some(arm_types) = all_branches
        .iter()
        .map(|branch| branch.value_type)
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(TypedExpr::none().with_optional_effect(merged));
    };
    let value_type = common_arm_type(typed, resolved, expr, &arm_types, expected_type)?;
    Ok(TypedExpr::maybe_value(value_type).with_optional_effect(merged))
}

/// Whether the arms `is (true)` and `is (false)` are both among `cases`.
pub fn bool_arms_cover(cases: &[WhenCase]) -> bool {
    [true, false].iter().all(|wanted| {
        cases.iter().any(|case| {
            matches!(
                case,
                WhenCase::Is { value, .. } if matches!(
                    super::helpers::strip_comments(value),
                    AstNode::Literal(fol_parser::ast::Literal::Boolean(value)) if value == wanted
                )
            )
        })
    })
}

/// The entry type that the pattern `path` names, with the arguments of the
/// matched value where the type is generic.
fn named_pattern_entry(
    typed: &mut TypedProgram,
    selector_type: crate::CheckedTypeId,
    symbol_id: fol_resolver::SymbolId,
    path: &str,
) -> Result<crate::CheckedTypeId, TypecheckError> {
    let selector_value = super::bindings::owned_or_borrowed_inner(typed, selector_type);
    if let Some(crate::CheckedType::Declared { symbol, .. }) =
        typed.type_table().get(selector_value)
    {
        if *symbol == symbol_id {
            return Ok(selector_value);
        }
    }
    super::helpers::declared_type_of_name(typed, symbol_id)
        .or_else(|| {
            typed
                .typed_symbol(symbol_id)
                .and_then(|symbol| symbol.declared_type)
        })
        .ok_or_else(|| {
            TypecheckError::new(
                TypecheckErrorKind::Internal,
                format!("entry pattern '{path}' lost its checked type"),
            )
        })
}

fn is_true_literal(node: &AstNode) -> bool {
    matches!(
        super::helpers::strip_comments(node),
        AstNode::Literal(fol_parser::ast::Literal::Boolean(true))
    )
}

/// The error for an `if` or `when` that tests a value which is no `bol`.
fn not_a_condition_error(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    selector: &AstNode,
    selector_type: crate::CheckedTypeId,
) -> TypecheckError {
    let mut message = format!(
        "the condition has to be a 'bol' but it is '{}'",
        super::helpers::describe_type(typed, selector_type)
    );
    let is_shell = apparent_type_id(typed, selector_type).is_ok_and(|apparent| {
        matches!(
            typed.type_table().get(apparent),
            Some(crate::CheckedType::Optional { .. } | crate::CheckedType::Error { .. })
        )
    });
    message.push_str(if is_shell {
        "; test the shell with 'when (value) { on (inner) { ... } * { ... } }'"
    } else {
        "; compare it with something, as in 'value != 0'"
    });
    with_node_origin(
        resolved,
        selector,
        TypecheckErrorKind::IncompatibleType,
        message,
    )
}

/// The type that the arms of a value-giving `when` share.
fn common_arm_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    expr: &AstNode,
    arm_types: &[crate::CheckedTypeId],
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<Option<crate::CheckedTypeId>, TypecheckError> {
    let never = typed.builtin_types().never;
    let mut valued = arm_types.iter().copied().filter(|arm| *arm != never);
    let Some(first) = valued.next() else {
        return Ok(arm_types.first().copied());
    };
    let mut other = None;
    for arm in valued {
        if arm != first {
            other = Some(arm);
            break;
        }
    }
    let Some(other) = other else {
        return Ok(Some(first));
    };
    if let Some(expected) = expected_type {
        for arm in arm_types.iter().copied().filter(|arm| *arm != never) {
            ensure_assignable(
                typed,
                expected,
                arm,
                "when branch".to_string(),
                node_origin(resolved, expr),
            )?;
        }
        return Ok(Some(expected));
    }
    let mut pairwise = true;
    for arm in arm_types.iter().copied().filter(|arm| *arm != never) {
        pairwise &= apparent_type_id(typed, arm)? == apparent_type_id(typed, first)?
            && is_v1_assignable(typed, first, arm)?;
    }
    if pairwise {
        return Ok(Some(first));
    }
    Err(with_node_origin(
        resolved,
        expr,
        TypecheckErrorKind::IncompatibleType,
        format!(
            "the branches of this when give '{}' and '{}'; every branch has to give the same type",
            super::helpers::describe_type(typed, first),
            super::helpers::describe_type(typed, other)
        ),
    ))
}

/// Types the body of one `when` arm. A failing arm is reported and stands for
/// one that never ends, so the other arms are still checked.
fn type_arm_body(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    body: &[AstNode],
    expected_type: Option<crate::CheckedTypeId>,
) -> TypedExpr {
    let result = type_inline_body(typed, resolved, context, body, true, expected_type);
    settle_arm(typed, result)
}

fn settle_arm(typed: &mut TypedProgram, result: Result<TypedExpr, TypecheckError>) -> TypedExpr {
    result.unwrap_or_else(|error| {
        typed.report_error(error);
        TypedExpr::value(typed.builtin_types().never)
    })
}

fn entry_variant_name_from_expr(node: &AstNode) -> Option<String> {
    match super::helpers::strip_comments(node) {
        AstNode::FieldAccess { field, .. } => Some(field.clone()),
        AstNode::QualifiedIdentifier { path } => path.segments.last().cloned(),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn try_type_entry_is_case(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    selector_type: crate::CheckedTypeId,
    selector_entry_variants: Option<
        &std::collections::BTreeMap<String, Option<crate::CheckedTypeId>>,
    >,
    value: &AstNode,
    body: &[AstNode],
    expected_type: Option<crate::CheckedTypeId>,
    branch_flows: &mut Vec<crate::model::OwnershipFlowState>,
) -> Result<Option<(String, TypedExpr)>, TypecheckError> {
    match super::helpers::strip_comments(value) {
        AstNode::QualifiedFunctionCall {
            path,
            type_args,
            args,
        } => {
            let Some(syntax_id) = path.syntax_id() else {
                return Ok(None);
            };
            let Some(reference_id) = resolved
                .reference_at(
                    syntax_id,
                    fol_resolver::ReferenceKind::QualifiedFunctionCall,
                )
                .map(|r| r.id)
            else {
                return Ok(None);
            };
            let Some(symbol_id) = resolved
                .reference(reference_id)
                .and_then(|reference| reference.resolved)
            else {
                return Ok(None);
            };
            if !resolved
                .symbol(symbol_id)
                .is_some_and(|symbol| matches!(symbol.kind, SymbolKind::Type | SymbolKind::Alias))
            {
                return Ok(None);
            }
            let origin = super::helpers::origin_for(resolved, syntax_id);
            let Some(variants) = selector_entry_variants else {
                let message = format!(
                    "entry pattern '{}' requires an entry scrutinee, got '{}'",
                    path.joined(),
                    super::helpers::describe_type(typed, selector_type)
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
            let has_generic_params = typed
                .typed_symbol(symbol_id)
                .is_some_and(|symbol| !symbol.generic_params.is_empty());
            let entry_type = if !type_args.is_empty() {
                if !has_generic_params {
                    let message = format!(
                        "explicit generic type arguments supplied to '{}', which is not a generic entry type",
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
                let lowered_args = type_args
                    .iter()
                    .map(|arg| crate::decls::lower_type(typed, resolved, context.scope_id, arg))
                    .collect::<Result<Vec<_>, _>>()?;
                crate::decls::instantiate_declared_generic_type(
                    typed,
                    resolved,
                    symbol_id,
                    &lowered_args,
                    origin.clone(),
                )?
            } else {
                named_pattern_entry(typed, selector_type, symbol_id, &path.joined())?
            };
            if !super::helpers::same_assignment_type(typed, selector_type, entry_type)? {
                let message = format!(
                    "entry pattern '{}' matches '{}', not scrutinee type '{}'",
                    path.joined(),
                    super::helpers::describe_type(typed, entry_type),
                    super::helpers::describe_type(typed, selector_type)
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::IncompatibleType,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
                });
            }
            let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
            let Some(payload_opt) = variants.get(variant_name).copied() else {
                let message = super::helpers::unknown_variant_message(
                    typed,
                    entry_type,
                    variant_name,
                    variants,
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
            let Some(payload_type) = payload_opt else {
                let message = format!(
                    "unit entry variant '{variant_name}' of type '{}' has no payload to bind; write 'is({})'",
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
            };
            if args.len() != 1 {
                let message = format!(
                    "entry variant pattern '{}(...)' expects 1 binding or '_', got {}",
                    path.joined(),
                    args.len()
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
            let arm_scope = match &args[0] {
                AstNode::Identifier {
                    name,
                    syntax_id: Some(binding_syntax_id),
                } if name != "_" => {
                    let scope = resolved
                        .scope_for_syntax(*binding_syntax_id)
                        .ok_or_else(|| {
                            TypecheckError::new(
                                TypecheckErrorKind::Internal,
                                "entry pattern arm lost its resolver scope",
                            )
                        })?;
                    let symbol = decls::find_symbol_id_in_scope(
                        resolved,
                        context.source_unit_id,
                        scope,
                        &[SymbolKind::ValueBinding],
                        name,
                    )?;
                    decls::record_symbol_type(typed, symbol, payload_type)?;
                    scope
                }
                AstNode::Wildcard { .. } => resolved
                    .scope_for_syntax(syntax_id)
                    .unwrap_or(context.scope_id),
                AstNode::Identifier { name, .. } if name == "_" => resolved
                    .scope_for_syntax(syntax_id)
                    .unwrap_or(context.scope_id),
                _ => {
                    let message = format!(
                        "entry variant pattern '{}(...)' expects a binding name or '_'",
                        path.joined()
                    );
                    return Err(match node_origin(resolved, &args[0]).or(origin) {
                        Some(origin) => TypecheckError::with_origin(
                            TypecheckErrorKind::InvalidInput,
                            message,
                            origin,
                        ),
                        None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
                    });
                }
            };
            if let Some(typed_reference) = typed.typed_reference_mut(reference_id) {
                typed_reference.resolved_type = Some(entry_type);
            }
            typed.record_node_type(syntax_id, context.source_unit_id, entry_type)?;
            let body_context = TypeContext {
                scope_id: arm_scope,
                ..context
            };
            let body_entry_flow = typed.ownership_flow_state();
            let body_type = type_body_with_expectation(
                typed,
                resolved,
                body_context,
                body,
                true,
                true,
                expected_type,
            );
            let body_type = settle_arm(typed, body_type);
            if !body_type.is_never(typed) {
                branch_flows.push(typed.ownership_flow_state());
            }
            typed.restore_ownership_flow(&body_entry_flow);
            Ok(Some((variant_name.to_string(), body_type)))
        }
        AstNode::QualifiedIdentifier { path } => {
            let Some(syntax_id) = path.syntax_id() else {
                return Ok(None);
            };
            let Some(reference_id) = resolved
                .reference_at(syntax_id, fol_resolver::ReferenceKind::QualifiedIdentifier)
                .map(|r| r.id)
            else {
                return Ok(None);
            };
            let Some(symbol_id) = resolved
                .reference(reference_id)
                .and_then(|reference| reference.resolved)
            else {
                return Ok(None);
            };
            if !resolved
                .symbol(symbol_id)
                .is_some_and(|symbol| matches!(symbol.kind, SymbolKind::Type | SymbolKind::Alias))
            {
                return Ok(None);
            }
            let origin = super::helpers::origin_for(resolved, syntax_id);
            let Some(variants) = selector_entry_variants else {
                return Ok(None);
            };
            let entry_type = named_pattern_entry(typed, selector_type, symbol_id, &path.joined())?;
            if !super::helpers::same_assignment_type(typed, selector_type, entry_type)? {
                let message = format!(
                    "entry pattern '{}' matches '{}', not scrutinee type '{}'",
                    path.joined(),
                    super::helpers::describe_type(typed, entry_type),
                    super::helpers::describe_type(typed, selector_type)
                );
                return Err(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::IncompatibleType,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
                });
            }
            let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
            let Some(payload_opt) = variants.get(variant_name).copied() else {
                let message = super::helpers::unknown_variant_message(
                    typed,
                    entry_type,
                    variant_name,
                    variants,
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
            if payload_opt.is_some() && !has_default {
                let message = format!(
                    "entry variant '{variant_name}' carries a payload; match it as 'is({}(x))' or 'is({}(_))'",
                    path.joined(),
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
            if let Some(typed_reference) = typed.typed_reference_mut(reference_id) {
                typed_reference.resolved_type = Some(entry_type);
            }
            typed.record_node_type(syntax_id, context.source_unit_id, entry_type)?;
            let body_entry_flow = typed.ownership_flow_state();
            let body_type = type_arm_body(typed, resolved, context, body, expected_type);
            if !body_type.is_never(typed) {
                branch_flows.push(typed.ownership_flow_state());
            }
            typed.restore_ownership_flow(&body_entry_flow);
            Ok(Some((variant_name.to_string(), body_type)))
        }
        _ => Ok(None),
    }
}

pub(crate) fn type_loop(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    condition: &LoopCondition,
    body: &[AstNode],
) -> Result<TypedExpr, TypecheckError> {
    let body_scope = loop_body_scope(resolved, syntax_id)?;
    let endless = condition.is_always_true();
    let never_ends = condition.never_ends(body);
    match condition {
        LoopCondition::Condition(condition) => {
            let loop_context = TypeContext {
                scope_id: body_scope,
                repeating_loop_scope: Some(body_scope),
                ..context
            };
            let condition_context = TypeContext {
                scope_id: context.scope_id,
                ..loop_context
            };
            type_loop_rounds(typed, resolved, body_scope, endless, |typed| {
                let condition_raw = type_node(typed, resolved, condition_context, condition)?;
                let condition_type = plain_value_expr(
                    typed,
                    condition_context,
                    condition_raw,
                    node_origin(resolved, condition),
                    "loop condition",
                )?
                .required_value("loop condition does not have a type")?;
                ensure_assignable(
                    typed,
                    typed.builtin_types().bool_,
                    condition_type,
                    "loop condition".to_string(),
                    None,
                )?;
                let tested = typed.ownership_flow_state();
                let body_expr = type_body(typed, resolved, loop_context, body)?;
                let back = (!body_expr.is_never(typed)).then(|| typed.ownership_flow_state());
                Ok(LoopRound {
                    tested,
                    back: back.into_iter().collect(),
                })
            })?;
        }
        LoopCondition::Iteration {
            var,
            type_hint,
            iterable,
            condition,
        } => {
            let item_type = if let AstNode::ChannelAccess {
                channel,
                endpoint: ChannelEndpoint::Rx,
            } = super::helpers::strip_comments(iterable)
            {
                if !typed.capability_model().supports_processor() {
                    return Err(unsupported_node_surface(
                        resolved,
                        iterable,
                        "channel iteration requires hosted std support; declare the bundled internal standard dependency",
                    ));
                }
                super::helpers::require_direct_channel_binding(
                    resolved,
                    context.scope_id,
                    channel,
                )?;
                super::reject_sender_capture_receive(typed, resolved, channel)?;
                super::helpers::reject_bound_guard_boundary(
                    typed,
                    "blocking channel iteration",
                    node_origin(resolved, iterable),
                )?;
                let channel_raw = type_node(typed, resolved, context, channel)?;
                let channel_type = plain_value_expr(
                    typed,
                    context,
                    channel_raw,
                    node_origin(resolved, channel),
                    "channel loop receiver",
                )?
                .required_value("channel loop receiver does not have a type")?;
                let item_type = super::helpers::channel_receiver_element_type(typed, channel_type)?;
                // Channel iteration lowers each blocking receive through an
                // optional shell so channel closure can terminate the loop.
                // Retain that synthetic shell type in compiler truth even
                // though it is not written explicitly in the source.
                typed
                    .type_table_mut()
                    .intern(crate::CheckedType::Optional { inner: item_type });
                item_type
            } else {
                let iterable_raw = type_node(typed, resolved, context, iterable)?;
                let iterable_type = plain_value_expr(
                    typed,
                    context,
                    iterable_raw,
                    node_origin(resolved, iterable),
                    "loop iterable",
                )?
                .required_value("loop iterable does not have a type")?;
                let element_type = iterable_element_type(typed, iterable_type)?;
                let collection_type = match typed.type_table().get(iterable_type) {
                    Some(crate::CheckedType::Borrowed { inner, .. }) => *inner,
                    _ => iterable_type,
                };
                if super::bindings::ownership_moves_on_transfer(typed, collection_type) {
                    return Err(with_node_origin(
                        resolved,
                        iterable,
                        TypecheckErrorKind::Ownership,
                        "iteration over a move-only collection is not supported; index-based iteration would clone move-only elements",
                    ));
                }
                element_type
            };
            let binder_scope = body_scope;
            if let Some(type_hint) = type_hint {
                let hinted = decls::lower_type(typed, resolved, binder_scope, type_hint)?;
                ensure_assignable(
                    typed,
                    hinted,
                    item_type,
                    format!("loop binder '{var}'"),
                    None,
                )?;
                record_symbol_type(
                    typed,
                    resolved,
                    context.source_unit_id,
                    binder_scope,
                    var,
                    SymbolKind::LoopBinder,
                    hinted,
                )?;
            } else {
                record_symbol_type(
                    typed,
                    resolved,
                    context.source_unit_id,
                    binder_scope,
                    var,
                    SymbolKind::LoopBinder,
                    item_type,
                )?;
            }
            let loop_context = TypeContext {
                source_unit_id: context.source_unit_id,
                scope_id: binder_scope,
                routine_return_type: context.routine_return_type,
                routine_error_type: context.routine_error_type,
                error_call_mode: context.error_call_mode,
                processor_task_call: context.processor_task_call,
                allow_mutex_handle: false,
                repeating_loop_scope: Some(binder_scope),
                inside_deferred_block: context.inside_deferred_block,
                inside_error_deferred_block: context.inside_error_deferred_block,
                field_projection_root: false,
                lends_place: false,
                reads_unlent_field: false,
                direct_spawn_anonymous: false,
                direct_binding_anonymous: false,
                discards_value: false,
            };
            let received = match super::helpers::strip_comments(iterable) {
                AstNode::ChannelAccess { channel, .. } => Some(channel),
                _ => None,
            };
            type_loop_rounds(typed, resolved, body_scope, false, |typed| {
                if let Some(channel) = received {
                    type_node(typed, resolved, context, channel)?;
                }
                if let Some(condition) = condition.as_deref() {
                    let guard_raw = type_node(typed, resolved, loop_context, condition)?;
                    let condition_type = plain_value_expr(
                        typed,
                        loop_context,
                        guard_raw,
                        node_origin(resolved, condition),
                        "loop guard",
                    )?
                    .required_value("loop guard does not have a type")?;
                    ensure_assignable(
                        typed,
                        typed.builtin_types().bool_,
                        condition_type,
                        "loop guard".to_string(),
                        None,
                    )?;
                }
                let tested = typed.ownership_flow_state();
                let mut back = vec![tested.clone()];
                let body_expr = type_body(typed, resolved, loop_context, body)?;
                if !body_expr.is_never(typed) {
                    back.push(typed.ownership_flow_state());
                }
                Ok(LoopRound { tested, back })
            })?;
        }
    }

    Ok(if never_ends {
        TypedExpr::value(typed.builtin_types().never)
    } else {
        TypedExpr::none()
    })
}

/// The ownership at the edges of one round of a loop.
struct LoopRound {
    /// After the condition or guard, before the body.
    tested: crate::model::OwnershipFlowState,
    /// On each way back to the start.
    back: Vec<crate::model::OwnershipFlowState>,
}

/// Types the rounds of a loop: one from the ownership before the loop and, when
/// a way back to the start carries a move of an outer binding, one that starts
/// with that move. Continues with the ownership of every way out.
fn type_loop_rounds(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    loop_scope: fol_resolver::ScopeId,
    endless: bool,
    mut round: impl FnMut(&mut TypedProgram) -> Result<LoopRound, TypecheckError>,
) -> Result<(), TypecheckError> {
    let mut start = typed.ownership_flow_state();
    let failures = typed.failure_count();
    typed.enter_loop_round(false);
    let first = round(typed);
    let mut exits = typed.leave_loop_round(false);
    let mut last = first?;

    let outer = |symbol| {
        resolved.symbol(symbol).is_some_and(|symbol| {
            !super::scope_is_same_or_ancestor(resolved, loop_scope, symbol.scope)
        })
    };
    let mut carried = false;
    for back in &last.back {
        carried |= start.carry_moves(back, outer);
    }
    if carried && typed.failure_count() == failures {
        let reported = typed.reported_error_count();
        typed.restore_ownership_flow(&start);
        typed.enter_loop_round(true);
        let repeated = round(typed);
        exits = typed.leave_loop_round(true);
        typed.keep_first_error_since(reported);
        last = repeated?;
    }

    if endless {
        for (exit, back) in exits
            .iter_mut()
            .flat_map(|exit| last.back.first().map(|back| (exit, back)))
        {
            exit.carry_returned_borrows(back);
        }
    } else {
        exits.push(last.tested.clone());
        exits.append(&mut last.back);
    }
    typed.merge_ownership_flows(&last.tested, &exits);
    Ok(())
}

pub(crate) fn type_select(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    arms: &[SelectArm],
    default: Option<&[AstNode]>,
) -> Result<TypedExpr, TypecheckError> {
    if !typed.capability_model().supports_processor() {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Unsupported,
            "select requires hosted std support; declare the bundled internal standard dependency",
        ));
    }
    if arms.is_empty() && default.is_none() {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::InvalidInput,
            "blocking select requires at least one channel arm",
        ));
    }
    super::helpers::reject_bound_guard_boundary(
        typed,
        "blocking select",
        node_origin(resolved, node),
    )?;
    let entry_flow = typed.ownership_flow_state();
    let mut branch_flows = Vec::new();
    let mut used_scopes = std::collections::BTreeSet::new();
    for arm in arms {
        // Select arms are mutually exclusive. Type every arm from the same
        // ownership state, then conservatively merge the continuing paths.
        // Otherwise a reinitialization in a later arm can erase a move from
        // an earlier arm even though that earlier runtime path never executes
        // the reinitialization.
        typed.restore_ownership_flow(&entry_flow);
        let channel_node = match &arm.channel {
            AstNode::ChannelAccess {
                channel,
                endpoint: ChannelEndpoint::Rx,
            } => channel.as_ref(),
            AstNode::ChannelAccess { .. } => {
                return Err(unsupported_node_surface(
                    resolved,
                    &arm.channel,
                    "select arms wait on receivers; use a channel binding or c[rx]",
                ));
            }
            channel => channel,
        };
        super::helpers::require_direct_channel_binding(resolved, context.scope_id, channel_node)?;
        super::reject_sender_capture_receive(typed, resolved, channel_node)?;
        let channel_raw = type_node(typed, resolved, context, channel_node)?;
        let channel_type = plain_value_expr(
            typed,
            context,
            channel_raw,
            node_origin(resolved, channel_node),
            "select receiver",
        )?
        .required_value("select receiver does not have a type")?;
        let item_type = super::helpers::channel_receiver_element_type(typed, channel_type)?;
        typed
            .type_table_mut()
            .intern(crate::CheckedType::Optional { inner: item_type });

        let arm_scope = arm
            .binding_syntax_id
            .and_then(|id| resolved.scope_for_syntax(id))
            .or_else(|| {
                resolved
                    .scopes
                    .iter_with_ids()
                    .find_map(|(scope_id, scope)| {
                        (scope.parent == Some(context.scope_id)
                            && scope.source_unit == Some(context.source_unit_id)
                            && !used_scopes.contains(&scope_id)
                            && scope.symbols.iter().any(|symbol_id| {
                                resolved.symbol(*symbol_id).is_some_and(|symbol| {
                                    symbol.kind == SymbolKind::ValueBinding
                                        && symbol.name == arm.binding
                                })
                            }))
                        .then_some(scope_id)
                    })
            })
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "select arm binding '{}' lost its resolver scope",
                        arm.binding
                    ),
                )
            })?;
        used_scopes.insert(arm_scope);
        record_symbol_type(
            typed,
            resolved,
            context.source_unit_id,
            arm_scope,
            &arm.binding,
            SymbolKind::ValueBinding,
            item_type,
        )?;
        let arm_context = TypeContext {
            scope_id: arm_scope,
            ..context
        };
        let arm_expr = type_body(typed, resolved, arm_context, &arm.body)?;
        if !arm_expr.is_never(typed) {
            branch_flows.push(typed.ownership_flow_state());
        }
    }
    if let Some(default) = default {
        typed.restore_ownership_flow(&entry_flow);
        let default_scope = node
            .syntax_id()
            .and_then(|id| resolved.scope_for_syntax(id))
            .or_else(|| {
                resolved
                    .scopes
                    .iter_with_ids()
                    .find_map(|(scope_id, scope)| {
                        (scope.parent == Some(context.scope_id)
                            && scope.source_unit == Some(context.source_unit_id)
                            && !used_scopes.contains(&scope_id))
                        .then_some(scope_id)
                    })
            })
            .unwrap_or(context.scope_id);
        let default_expr = type_body(
            typed,
            resolved,
            TypeContext {
                scope_id: default_scope,
                ..context
            },
            default,
        )?;
        if !default_expr.is_never(typed) {
            branch_flows.push(typed.ownership_flow_state());
        }
    } else {
        // A blocking select can still continue without choosing an arm when
        // every receiver is closed, so preserve the unchanged entry path.
        branch_flows.push(entry_flow.clone());
    }
    typed.merge_ownership_flows(&entry_flow, &branch_flows);
    Ok(if branch_flows.is_empty() {
        TypedExpr::value(typed.builtin_types().never)
    } else {
        TypedExpr::none()
    })
}

pub(crate) fn type_return(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    value: Option<&AstNode>,
    exit_origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<TypedExpr, TypecheckError> {
    let Some(expected) = context.routine_return_type else {
        return match value {
            Some(_) => Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                "return with a value requires a declared routine return type",
            )),
            None => {
                super::helpers::reject_all_recoverable_eventuals(
                    typed,
                    resolved,
                    context.scope_id,
                    exit_origin,
                    "returning from the routine",
                )?;
                Ok(TypedExpr::value(typed.builtin_types().never))
            }
        };
    };

    let Some(value) = value else {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            "return requires a value for routines with a declared return type",
        ));
    };
    // Returning exits the routine, so every transfer nested in the expression
    // is single-shot even when the return itself is inside a repeating loop.
    let return_context = TypeContext {
        repeating_loop_scope: None,
        ..context
    };
    let actual = type_node_with_expectation(typed, resolved, return_context, value, Some(expected))
        .map_err(|error| {
            node_origin(resolved, value)
                .map_or(error.clone(), |origin| error.with_fallback_origin(origin))
        })?;
    reject_recoverable_error_shell_conversion(
        typed,
        expected,
        &actual,
        node_origin(resolved, value),
        "return",
    )?;
    let actual = plain_value_expr(
        typed,
        return_context,
        actual,
        node_origin(resolved, value),
        "return expression",
    )?
    .required_value("return expression does not have a type")?;
    super::bindings::reject_escaping_bor_env_closure(typed, resolved, value)?;
    ensure_assignable(
        typed,
        expected,
        actual,
        "return".to_string(),
        node_origin(resolved, value),
    )?;
    // A returned borrow must originate outside the routine. Returning a borrow
    // of an owned local or by-value parameter leaves the borrow dangling after
    // the routine returns, so it is rejected. Borrows of already-borrowed
    // sources are handled by the reborrow rule elsewhere, and a borrow that is
    // read out of the value holding it is followed by the loan analysis.
    let place = match super::helpers::strip_comments(value) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => operand,
        value => value,
    };
    let read_out = matches!(
        super::helpers::strip_comments(place),
        AstNode::FieldAccess { .. } | AstNode::IndexAccess { .. } | AstNode::PatternAccess { .. }
    );
    if !read_out
        && matches!(
            typed.type_table().get(actual),
            Some(crate::CheckedType::Borrowed { .. })
        )
    {
        // A borrow of a temporary has no owner to trace; it dangles the moment
        // the enclosing expression ends, so it can never be returned.
        if super::calls::is_borrow_of_temporary(value) {
            let message =
                "cannot return a borrow of a temporary value; the borrow would dangle after the routine returns"
                    .to_string();
            return Err(match node_origin(resolved, value) {
                Some(origin) => {
                    TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin)
                }
                None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
            });
        }
        if let Some(source) = super::bindings::borrow_source_symbol(resolved, value) {
            // Trace the borrow chain to its root owner. A reborrow of a borrow
            // that ultimately roots in an owned routine-local still dangles; only
            // a chain that roots in a borrowed input (whose value is Borrowed and
            // is not itself a loan of a local) escapes soundly.
            let mut root = source;
            while let Some(borrow) = typed.borrow_for_binding(root) {
                if borrow.owner == root {
                    break;
                }
                root = borrow.owner;
            }
            let root_borrow_info = typed
                .typed_symbol(root)
                .and_then(|symbol| symbol.declared_type)
                .and_then(|type_id| typed.type_table().get(type_id))
                .and_then(|typ| match typ {
                    crate::CheckedType::Borrowed { lifetime, .. } => Some(lifetime.clone()),
                    _ => None,
                });
            let Some(root_lifetime) = root_borrow_info else {
                let name = resolved
                    .symbol(root)
                    .map(|symbol| symbol.name.clone())
                    .unwrap_or_else(|| "value".to_string());
                let message = format!(
                    "cannot return a borrow of the owned local '{name}'; the borrow would dangle after the routine returns"
                );
                return Err(match node_origin(resolved, value) {
                    Some(origin) => {
                        TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin)
                    }
                    None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
                });
            };
            if let Some(crate::CheckedType::Borrowed {
                lifetime: Some(expected_lt),
                ..
            }) = typed.type_table().get(expected)
            {
                if root_lifetime.as_deref() != Some(expected_lt.as_str()) {
                    let name = resolved
                        .symbol(root)
                        .map(|symbol| symbol.name.clone())
                        .unwrap_or_else(|| "value".to_string());
                    let actual_label = root_lifetime.as_deref().unwrap_or("anonymous");
                    let message = format!(
                        "cannot return a borrow from '{name}' (lifetime '{actual_label}') as lifetime '{expected_lt}'"
                    );
                    return Err(match node_origin(resolved, value) {
                        Some(origin) => TypecheckError::with_origin(
                            TypecheckErrorKind::Ownership,
                            message,
                            origin,
                        ),
                        None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
                    });
                }
            }
        }
    }
    // §2.2: returning an existing owned value is a transfer boundary and must
    // state its operation explicitly.
    super::bindings::reject_untagged_owned_transfer(typed, resolved, value, actual, "returned")?;
    super::bindings::track_value_transfer(typed, resolved, return_context, Some(value), actual)?;
    super::helpers::reject_all_recoverable_eventuals(
        typed,
        resolved,
        context.scope_id,
        exit_origin,
        "returning from the routine",
    )?;
    Ok(TypedExpr::value(typed.builtin_types().never))
}

/// The fields of the positional record a relation tuple iterates as.
pub(crate) fn relation_row_fields(
    columns: &[crate::CheckedTypeId],
) -> std::collections::BTreeMap<String, crate::CheckedTypeId> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| (format!("c{index}"), *column))
        .collect()
}

fn iterable_element_type(
    typed: &mut TypedProgram,
    iterable_type: crate::CheckedTypeId,
) -> Result<crate::CheckedTypeId, TypecheckError> {
    use super::helpers::{apparent_type_id, describe_type};
    use crate::CheckedType;

    let apparent = apparent_type_id(typed, iterable_type)?;
    match typed.type_table().get(apparent) {
        Some(CheckedType::Array { element_type, .. })
        | Some(CheckedType::Vector { element_type })
        | Some(CheckedType::Sequence { element_type }) => Ok(*element_type),
        // One column iterates as its value; wider relations as a positional
        // record with fields `c0`, `c1`, ...
        Some(CheckedType::Relation { columns }) => match columns.as_slice() {
            [] => Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                "a relation without columns has no tuples to iterate; query it as a 'bol'",
            )),
            [single] => Ok(*single),
            columns => {
                let fields = relation_row_fields(columns);
                Ok(typed
                    .type_table_mut()
                    .intern(CheckedType::Record { fields }))
            }
        },
        Some(CheckedType::Set { member_types }) => {
            let Some(first) = member_types.first().copied() else {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "cannot infer an iteration element type from an empty set",
                ));
            };
            if member_types.iter().all(|member| *member == first) {
                Ok(first)
            } else {
                Err(TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    "heterogeneous set iteration is not yet supported",
                ))
            }
        }
        _ => Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "loop iteration requires an array, vector, sequence, or homogeneous set receiver, got '{}'",
                describe_type(typed, iterable_type)
            ),
        )),
    }
}
