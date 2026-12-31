use crate::{CheckedType, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{AstNode, BinaryOperator, ChannelEndpoint, OwnershipOption, UnaryOperator};
use fol_resolver::{ReferenceKind, ResolvedProgram};

use super::helpers::{
    apparent_type_id, invalid_binary_operator_error, invalid_unary_operator_error,
    is_equality_type, is_ordered_type, merge_recoverable_effects, node_origin, observe_context,
    plain_value_expr, unsupported_binary_surface, unwrap_shell_result_type, with_node_origin,
};
use super::type_node;
use super::type_node_with_expectation;
use super::{TypeContext, TypedExpr};

/// The value an entry stands for. A bare variant read keeps the entry as its
/// natural type -- generic inference and assignability both need that -- but
/// every variant carries a value of one type, and that value is what a
/// comparison actually tests. `None` when the entry's variants disagree, which
/// leaves the operand alone rather than picking one arbitrarily.
fn entry_value_type(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
) -> Option<crate::CheckedTypeId> {
    let Some(CheckedType::Entry { variants }) = typed.type_table().get(type_id) else {
        return None;
    };
    let mut shared: Option<crate::CheckedTypeId> = None;
    for payload in variants.values() {
        let payload = (*payload)?;
        match shared {
            None => shared = Some(payload),
            Some(existing) if existing == payload => {}
            Some(_) => return None,
        }
    }
    shared
}

/// Narrow a bare entry-variant read to the value it stands for when the other
/// operand is not itself an entry. Two entries compare as entries; an entry
/// against an `int` compares as the `int` it carries, and lowering has to see
/// that same narrowing or it emits the variant where a number belongs.
pub(crate) fn narrow_entry_variant_reads(
    typed: &TypedProgram,
    left: &AstNode,
    right: &AstNode,
    left_apparent: crate::CheckedTypeId,
    right_apparent: crate::CheckedTypeId,
) -> (crate::CheckedTypeId, crate::CheckedTypeId) {
    match (
        entry_value_type(typed, left_apparent),
        entry_value_type(typed, right_apparent),
    ) {
        (Some(value_type), None) => (
            narrow_variant_read(left, value_type).unwrap_or(left_apparent),
            right_apparent,
        ),
        (None, Some(value_type)) => (
            left_apparent,
            narrow_variant_read(right, value_type).unwrap_or(right_apparent),
        ),
        _ => (left_apparent, right_apparent),
    }
}

/// Narrow `node` to `value_type`, but only when it really is a variant read
/// (`Status.OK`). A binding that merely holds an entry stays an entry: it is a
/// variant at runtime, and narrowing it would describe it as a bare number.
/// Lowering makes the matching choice from the same shape.
fn narrow_variant_read(
    node: &AstNode,
    value_type: crate::CheckedTypeId,
) -> Option<crate::CheckedTypeId> {
    matches!(
        super::helpers::strip_comments(node),
        AstNode::FieldAccess { .. }
    )
    .then_some(value_type)
}

pub(crate) fn type_binary_op(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    op: &BinaryOperator,
    left: &AstNode,
    right: &AstNode,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    match op {
        BinaryOperator::Pipe
            if matches!(
                super::helpers::strip_comments(right),
                AstNode::ChannelAccess {
                    endpoint: ChannelEndpoint::Tx,
                    ..
                }
            ) =>
        {
            if !typed.capability_model().supports_processor() {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "channel send requires hosted std support; declare the bundled internal standard dependency",
                ));
            }
            let AstNode::ChannelAccess { channel, .. } = super::helpers::strip_comments(right)
            else {
                unreachable!("channel-send guard preserves the endpoint shape")
            };
            super::helpers::require_direct_channel_binding(resolved, context.scope_id, channel)?;
            let channel_raw = type_node(typed, resolved, context, channel)?;
            let channel_type = plain_value_expr(
                typed,
                context,
                channel_raw,
                node_origin(resolved, channel),
                "channel send target",
            )?
            .required_value("channel send target does not have a type")?;
            let element_type = super::helpers::channel_element_type(typed, channel_type)?;
            let value_raw =
                type_node_with_expectation(typed, resolved, context, left, Some(element_type))?;
            let value_type = plain_value_expr(
                typed,
                context,
                value_raw,
                node_origin(resolved, left),
                "channel send value",
            )?
            .required_value("channel send value does not have a type")?;
            super::helpers::ensure_assignable(
                typed,
                element_type,
                value_type,
                "channel send value".to_string(),
                node_origin(resolved, left),
            )?;
            super::bindings::reject_untagged_owned_transfer(
                typed,
                resolved,
                left,
                value_type,
                "sent on a channel",
            )?;
            super::bindings::track_value_transfer(
                typed,
                resolved,
                context,
                Some(left),
                value_type,
            )?;
            // A send produces a must-handle `err[T]` result (V3_MEM §8.2): `nil`
            // means the payload was delivered; the present branch owns the unsent
            // payload when the receiver has closed. A bare send that discards this
            // result is rejected as a statement (see reject_discarded_body_expr).
            let send_result = typed.type_table_mut().intern(CheckedType::Error {
                inner: Some(element_type),
            });
            return Ok(TypedExpr::value(send_result));
        }
        BinaryOperator::PipeOr
            if matches!(super::helpers::strip_comments(right), AstNode::AsyncStage) =>
        {
            return Err(unsupported_binary_surface(
                resolved,
                left,
                right,
                "async is only a '|' pipe stage; '|| async' is not a pipe stage",
            ));
        }
        BinaryOperator::Pipe
            if matches!(super::helpers::strip_comments(right), AstNode::AsyncStage) =>
        {
            if !typed.capability_model().supports_processor() {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "async pipe stages require hosted std support; declare the bundled internal standard dependency",
                ));
            }
            if !matches!(
                super::helpers::strip_comments(left),
                AstNode::FunctionCall { .. } | AstNode::QualifiedFunctionCall { .. }
            ) {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "| async requires a direct named routine call on its left side",
                ));
            }
            super::require_named_processor_call_target(resolved, left, "| async")?;
            super::reject_direct_spawn_channel_receiver(typed, resolved, left)?;
            let observed = type_node(
                typed,
                resolved,
                TypeContext {
                    error_call_mode: super::ErrorCallMode::Observe,
                    processor_task_call: super::processor_call_syntax_id(left),
                    ..context
                },
                left,
            )?;
            // A `| async` stage produces a scoped eventual; it is never detached.
            super::apply_spawn_argument_boundary(typed, resolved, left, false)?;
            let value_type = observed.value_type.unwrap_or(typed.builtin_types().nothing);
            let error_type = observed.recoverable_effect.map(|effect| effect.error_type);
            let blocker = std::iter::once(value_type)
                .chain(error_type)
                .find_map(|part| super::helpers::crossing_blocker(typed, part));
            if let Some(blocker) = blocker {
                return Err(with_node_origin(
                    resolved,
                    left,
                    TypecheckErrorKind::Ownership,
                    format!(
                        "an async result containing {} cannot cross the task boundary: {}",
                        blocker.contents(),
                        blocker.refusal()
                    ),
                ));
            }
            let eventual = typed.type_table_mut().intern(CheckedType::Eventual {
                value_type,
                error_type,
            });
            return Ok(TypedExpr::value(eventual));
        }
        BinaryOperator::PipeOr
            if matches!(super::helpers::strip_comments(right), AstNode::AwaitStage) =>
        {
            return Err(unsupported_binary_surface(
                resolved,
                left,
                right,
                "await is only a '|' pipe stage; '|| await' is not a pipe stage",
            ));
        }
        BinaryOperator::Pipe
            if matches!(super::helpers::strip_comments(right), AstNode::AwaitStage) =>
        {
            if context.inside_error_deferred_block {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "await is not allowed inside edf; error-only deferred cleanup cannot discharge eventual ownership on normal exits",
                ));
            }
            if !typed.capability_model().supports_processor() {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "await pipe stages require hosted std support; declare the bundled internal standard dependency",
                ));
            }
            let eventual_raw = type_node(typed, resolved, context, left)?;
            let eventual_type = eventual_raw
                .required_value("| await requires an eventual value on its left side")?;
            let Some(CheckedType::Eventual {
                value_type,
                error_type,
            }) = typed.type_table().get(eventual_type).cloned()
            else {
                return Err(unsupported_binary_surface(
                    resolved,
                    left,
                    right,
                    "| await requires the internal eventual produced by | async",
                ));
            };
            super::helpers::reject_bound_guard_boundary(
                typed,
                "await",
                node_origin(resolved, left),
            )?;
            mark_awaited_eventual_binding(typed, resolved, left)?;
            let awaited = (value_type != typed.builtin_types().nothing).then_some(value_type);
            return Ok(TypedExpr::maybe_value(awaited).with_optional_effect(
                error_type.map(|error_type| crate::RecoverableCallEffect { error_type }),
            ));
        }
        BinaryOperator::PipeOr => {
            return type_pipe_or(typed, resolved, context, left, right, expected_type)
        }
        BinaryOperator::Pipe => return type_sender_send(typed, resolved, context, left, right),
        _ => {}
    }

    // A literal operand is shaped by the OTHER side's type. Typed alone, a
    // one-character text literal is a `chr`, so `text == "a"` was rejected for
    // comparing a `str` with a `chr` even though `text + "a"` was accepted. Only
    // literal operands are reshaped; anything else types exactly as before.
    let left_is_literal = super::helpers::is_constant_operand(left);
    let right_is_literal = super::helpers::is_constant_operand(right);
    let destination = expected_type
        .map(|expected| super::literals::stored_value_type(typed, expected))
        .filter(|stored| {
            super::helpers::is_arithmetic(op)
                && matches!(
                    typed.type_table().get(*stored),
                    Some(CheckedType::Builtin(
                        crate::BuiltinType::Int(_)
                            | crate::BuiltinType::Float(_)
                            | crate::BuiltinType::Str
                    ))
                )
        });
    let type_operand = |typed: &mut TypedProgram,
                        node: &AstNode,
                        shape: Option<crate::CheckedTypeId>|
     -> Result<_, TypecheckError> {
        let raw = type_node_with_expectation(typed, resolved, context, node, shape)?;
        plain_value_expr(
            typed,
            context,
            raw,
            node_origin(resolved, node),
            "plain use of an errorful expression",
        )
    };
    let (left_expr, right_expr) = if right_is_literal && !left_is_literal {
        let left_expr = type_operand(typed, left, None)?;
        let shape = left_expr.value_type;
        let right_expr = type_operand(typed, right, shape)?;
        (left_expr, right_expr)
    } else if left_is_literal && !right_is_literal {
        // Mirrored, so `"a" == text` reads the same as `text == "a"`.
        let right_expr = type_operand(typed, right, None)?;
        let shape = right_expr.value_type;
        let left_expr = type_operand(typed, left, shape)?;
        (left_expr, right_expr)
    } else {
        let shape = destination.filter(|_| left_is_literal && right_is_literal);
        let left_expr = type_operand(typed, left, shape)?;
        let right_expr = type_operand(typed, right, shape)?;
        (left_expr, right_expr)
    };
    let left_type =
        left_expr.required_value("binary operator left operand does not have a type")?;
    let right_type =
        right_expr.required_value("binary operator right operand does not have a type")?;
    let left_apparent = apparent_type_id(typed, left_type)?;
    let right_apparent = apparent_type_id(typed, right_type)?;
    let (left_apparent, right_apparent) =
        narrow_entry_variant_reads(typed, left, right, left_apparent, right_apparent);
    let merged_effect = merge_recoverable_effects(
        typed,
        node_origin(resolved, left).or_else(|| node_origin(resolved, right)),
        "binary expression",
        [left_expr.recoverable_effect, right_expr.recoverable_effect],
    )?;

    match op {
        BinaryOperator::Add => {
            match (
                typed.type_table().get(left_apparent),
                typed.type_table().get(right_apparent),
            ) {
                // Widths never mix implicitly: both sides must already be the
                // same width, and the result keeps it. Converting is the
                // caller's job and is written down (V4_SCALAR_WIDTHS).
                (
                    Some(CheckedType::Builtin(crate::BuiltinType::Int(left_width))),
                    Some(CheckedType::Builtin(crate::BuiltinType::Int(right_width))),
                ) if left_width == right_width => {
                    Ok(TypedExpr::value(left_apparent).with_optional_effect(merged_effect))
                }
                (
                    Some(CheckedType::Builtin(crate::BuiltinType::Float(left_width))),
                    Some(CheckedType::Builtin(crate::BuiltinType::Float(right_width))),
                ) if left_width == right_width => {
                    Ok(TypedExpr::value(left_apparent).with_optional_effect(merged_effect))
                }
                (
                    Some(CheckedType::Builtin(crate::BuiltinType::Str)),
                    Some(CheckedType::Builtin(crate::BuiltinType::Str)),
                ) => Ok(TypedExpr::value(typed.builtin_types().str_)
                    .with_optional_effect(merged_effect)),
                // Concatenation absorbs single characters on either side —
                // without this, a one-character literal (which types as
                // `chr`) poisons every `text + "x"` expression.
                (
                    Some(CheckedType::Builtin(crate::BuiltinType::Str)),
                    Some(CheckedType::Builtin(crate::BuiltinType::Char(_))),
                )
                | (
                    Some(CheckedType::Builtin(crate::BuiltinType::Char(_))),
                    Some(CheckedType::Builtin(crate::BuiltinType::Str)),
                ) => Ok(TypedExpr::value(typed.builtin_types().str_)
                    .with_optional_effect(merged_effect)),
                _ => Err(invalid_binary_operator_error(
                    typed, op, left_type, right_type,
                )),
            }
        }
        BinaryOperator::Sub
        | BinaryOperator::Mul
        | BinaryOperator::Div
        | BinaryOperator::Mod
        | BinaryOperator::Pow => match (
            typed.type_table().get(left_apparent),
            typed.type_table().get(right_apparent),
        ) {
            (
                Some(CheckedType::Builtin(crate::BuiltinType::Int(left_width))),
                Some(CheckedType::Builtin(crate::BuiltinType::Int(right_width))),
            ) if left_width == right_width => {
                Ok(TypedExpr::value(left_apparent).with_optional_effect(merged_effect))
            }
            (
                Some(CheckedType::Builtin(crate::BuiltinType::Float(left_width))),
                Some(CheckedType::Builtin(crate::BuiltinType::Float(right_width))),
            ) if left_width == right_width => {
                Ok(TypedExpr::value(left_apparent).with_optional_effect(merged_effect))
            }
            _ => Err(invalid_binary_operator_error(
                typed, op, left_type, right_type,
            )),
        },
        BinaryOperator::Eq | BinaryOperator::Ne => {
            if super::helpers::same_operand_type(
                typed,
                (left_type, left_apparent),
                (right_type, right_apparent),
            )? && is_equality_type(typed, left_apparent)
            {
                Ok(TypedExpr::value(typed.builtin_types().bool_)
                    .with_optional_effect(merged_effect))
            } else {
                Err(invalid_binary_operator_error(
                    typed, op, left_type, right_type,
                ))
            }
        }
        BinaryOperator::Lt | BinaryOperator::Le | BinaryOperator::Gt | BinaryOperator::Ge => {
            if left_apparent == right_apparent && is_ordered_type(typed, left_apparent) {
                Ok(TypedExpr::value(typed.builtin_types().bool_)
                    .with_optional_effect(merged_effect))
            } else {
                Err(invalid_binary_operator_error(
                    typed, op, left_type, right_type,
                ))
            }
        }
        BinaryOperator::And | BinaryOperator::Or | BinaryOperator::Xor => {
            if left_apparent == typed.builtin_types().bool_
                && right_apparent == typed.builtin_types().bool_
            {
                Ok(TypedExpr::value(typed.builtin_types().bool_)
                    .with_optional_effect(merged_effect))
            } else {
                Err(invalid_binary_operator_error(
                    typed, op, left_type, right_type,
                ))
            }
        }
        BinaryOperator::In | BinaryOperator::Has => Err(unsupported_binary_surface(
            resolved,
            left,
            right,
            "membership operators 'in' and 'has' are not yet supported",
        )),
        BinaryOperator::Is => Err(unsupported_binary_surface(
            resolved,
            left,
            right,
            "type testing operator 'is' is not yet supported",
        )),
        BinaryOperator::Pipe | BinaryOperator::PipeOr => {
            unreachable!("handled before plain binary typing")
        }
    }
}

fn type_sender_send(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    left: &AstNode,
    right: &AstNode,
) -> Result<TypedExpr, TypecheckError> {
    // A send through a first-class sender value: `value | sender`, where
    // `sender` is a `chn[tx, T]` binding, parameter, or clone. The result is
    // the must-handle `err[T]` of a `value | channel[tx]` send.
    if !typed.capability_model().supports_processor() {
        return Err(unsupported_binary_surface(
            resolved,
            left,
            right,
            "channel send requires hosted std support; declare the bundled internal standard dependency",
        ));
    }
    let sender_raw = type_node(typed, resolved, context, right)?;
    let sender_type = plain_value_expr(
        typed,
        context,
        sender_raw,
        node_origin(resolved, right),
        "channel send target",
    )?
    .required_value("binary operator right operand does not have a type")?;
    let sender_apparent = super::helpers::apparent_type_id(typed, sender_type)?;
    let element_type = match typed.type_table().get(sender_apparent) {
        Some(CheckedType::ChannelSender { element_type }) => *element_type,
        _ => {
            return Err(unsupported_binary_surface(
                resolved,
                left,
                right,
                "the pipe target must be a channel transmitter ('channel[tx]' or a 'chn[tx, T]' sender value)",
            ));
        }
    };
    let value_raw = type_node_with_expectation(typed, resolved, context, left, Some(element_type))?;
    let value_type = plain_value_expr(
        typed,
        context,
        value_raw,
        node_origin(resolved, left),
        "channel send value",
    )?
    .required_value("channel send value does not have a type")?;
    super::helpers::ensure_assignable(
        typed,
        element_type,
        value_type,
        "channel send value".to_string(),
        node_origin(resolved, left),
    )?;
    super::bindings::reject_untagged_owned_transfer(
        typed,
        resolved,
        left,
        value_type,
        "sent on a channel",
    )?;
    super::bindings::track_value_transfer(typed, resolved, context, Some(left), value_type)?;
    let send_result = typed.type_table_mut().intern(CheckedType::Error {
        inner: Some(element_type),
    });
    Ok(TypedExpr::value(send_result))
}

pub(crate) fn type_pipe_or(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    left: &AstNode,
    right: &AstNode,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    // The fallback and the observed call produce the same type, so the
    // expectation reaches both sides. Without it a width conversion on the left
    // has nothing to read its target width from.
    let observed_left = type_node_with_expectation(
        typed,
        resolved,
        observe_context(context),
        left,
        expected_type,
    )?;
    let Some(left_effect) = observed_left.recoverable_effect else {
        let left_type = match observed_left.value_type {
            Some(type_id) => typed.type_table().get(apparent_type_id(typed, type_id)?),
            None => None,
        };
        let message = if matches!(left_type, Some(CheckedType::Optional { .. })) {
            "'||' answers a call that can fail, not an optional; take the optional apart with 'when (value) { on (held) { ... } * { ... } }'"
        } else if matches!(left_type, Some(CheckedType::Error { .. })) {
            "'||' handles recoverable '/ ErrorType' expressions (direct calls or awaited recoverable eventuals), not err[...] shell values"
        } else {
            "'||' requires a recoverable expression with '/ ErrorType' on the left (a direct call or awaited recoverable eventual)"
        };
        return Err(node_origin(resolved, left).map_or_else(
            || TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
            |origin| TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin),
        ));
    };

    let success_type = observed_left.value_type;
    let success = TypedExpr::maybe_value(success_type);

    // The fallback executes only when the observed call reports an error.
    // Preserve the post-call success flow as its own continuation so a
    // fallback-only reinitialization cannot erase a move that remains visible
    // when the call succeeds.
    let success_flow = typed.ownership_flow_state();
    let fallback_origin = |error: TypecheckError| match node_origin(resolved, left) {
        Some(origin) => error.with_fallback_origin(origin),
        None => error,
    };
    let stripped_right = super::helpers::strip_comments(right);
    if let AstNode::FunctionCall {
        name,
        args,
        syntax_id,
        ..
    } = stripped_right
    {
        if name == "report" && args.is_empty() {
            let origin = syntax_id
                .and_then(|id| super::helpers::origin_for(resolved, id))
                .or_else(|| node_origin(resolved, right));
            let Some(expected_error) = context.routine_error_type else {
                return Err(origin.map_or_else(
                    || {
                        TypecheckError::new(
                            TypecheckErrorKind::InvalidInput,
                            "'|| report' requires the enclosing routine to declare '/ ErrorType'",
                        )
                    },
                    |origin| {
                        TypecheckError::with_origin(
                            TypecheckErrorKind::InvalidInput,
                            "'|| report' requires the enclosing routine to declare '/ ErrorType'",
                            origin,
                        )
                    },
                ));
            };
            super::helpers::ensure_assignable(
                typed,
                expected_error,
                left_effect.error_type,
                "'|| report'".to_string(),
                origin.clone(),
            )?;
            super::helpers::reject_all_recoverable_eventuals(
                typed,
                resolved,
                context.scope_id,
                origin,
                "reporting from the routine",
            )?;
            typed.restore_ownership_flow(&success_flow);
            return Ok(success);
        }
    }

    if let AstNode::PipeOrHandler {
        syntax_id,
        binding,
        body,
        ..
    } = stripped_right
    {
        let origin = syntax_id
            .and_then(|id| super::helpers::origin_for(resolved, id))
            .or_else(|| node_origin(resolved, right));
        let handler_scope = syntax_id
            .and_then(|id| resolved.scope_for_syntax(id))
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::Internal,
                    "'|| on(...)' handler lost its resolver scope",
                )
            })?;
        let binding_symbol = crate::decls::find_symbol_id_in_scope(
            resolved,
            context.source_unit_id,
            handler_scope,
            &[fol_resolver::SymbolKind::ValueBinding],
            binding,
        )?;
        crate::decls::record_symbol_type(typed, binding_symbol, left_effect.error_type)?;
        let handler_context = TypeContext {
            scope_id: handler_scope,
            discards_value: context.discards_value || success_type.is_none(),
            ..context
        };
        let fallback = super::type_body_with_expectation(
            typed,
            resolved,
            handler_context,
            body,
            success_type.is_some(),
            true,
            success_type,
        )
        .map_err(fallback_origin)?;
        if success_type.is_none() {
            reject_fallback_value(resolved, body)?;
        }
        let fallback = plain_value_expr(
            typed,
            handler_context,
            fallback,
            origin.clone(),
            "'|| on(...)' handler",
        )?;
        let mut continuation_flows = vec![success_flow.clone()];
        if !fallback.is_never(typed) {
            continuation_flows.push(typed.ownership_flow_state());
        }
        let result = match (fallback.value_type, success_type) {
            (Some(actual), _) if actual == typed.builtin_types().never => {
                Ok(success.with_optional_effect(fallback.recoverable_effect))
            }
            (_, None) => Ok(success.with_optional_effect(fallback.recoverable_effect)),
            (Some(actual), Some(success_type)) => {
                super::helpers::ensure_assignable(
                    typed,
                    success_type,
                    actual,
                    "'|| on(...)' handler".to_string(),
                    origin,
                )?;
                Ok(success.with_optional_effect(fallback.recoverable_effect))
            }
            (None, Some(_)) => Err(origin.map_or_else(
                || {
                    TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        "'|| on(...)' handler must produce a fallback value or early-exit via 'report', 'return', or 'panic'",
                    )
                },
                |origin| {
                    TypecheckError::with_origin(
                        TypecheckErrorKind::InvalidInput,
                        "'|| on(...)' handler must produce a fallback value or early-exit via 'report', 'return', or 'panic'",
                        origin,
                    )
                },
            )),
        };
        typed.merge_ownership_flows(&success_flow, &continuation_flows);
        return result;
    }

    let fallback = match stripped_right {
        // After a call that gives a container or a record, `{}` is the empty one.
        block if block.is_empty_block() && takes_empty_literal(typed, success_type) => {
            type_node_with_expectation(
                typed,
                resolved,
                context,
                &AstNode::empty_literal(),
                success_type,
            )
            .map_err(|error| match node_origin(resolved, right) {
                Some(origin) => error.with_fallback_origin(origin),
                None => error,
            })
        }
        AstNode::Block { statements, .. } => super::type_inline_body(
            typed,
            resolved,
            TypeContext {
                discards_value: context.discards_value || success_type.is_none(),
                ..context
            },
            statements,
            success_type.is_some(),
            success_type,
        ),
        _ => type_node_with_expectation(typed, resolved, context, right, success_type),
    }
    .map_err(fallback_origin)?;
    let gives_value = fallback.value_type.is_some() && !fallback.is_never(typed);
    match stripped_right {
        _ if success_type.is_some() => {}
        AstNode::Block { statements, .. } => reject_fallback_value(resolved, statements)?,
        _ if gives_value => return Err(fallback_value_error(resolved, right)),
        _ => {}
    }
    let fallback = plain_value_expr(
        typed,
        context,
        fallback,
        node_origin(resolved, right),
        "recoverable-error fallback",
    )?;

    let result = match (fallback.value_type, success_type) {
        (Some(actual), _) if actual == typed.builtin_types().never => {
            Ok(success.with_optional_effect(fallback.recoverable_effect))
        }
        (_, None) => Ok(success.with_optional_effect(fallback.recoverable_effect)),
        (Some(actual), Some(success_type)) => {
            super::helpers::ensure_assignable(
                typed,
                success_type,
                actual,
                "recoverable-error fallback".to_string(),
                node_origin(resolved, right),
            )?;
            Ok(success.with_optional_effect(fallback.recoverable_effect))
        }
        (None, Some(_)) => Err(node_origin(resolved, right).map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "right side of '||' must produce a value or early-exit",
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::InvalidInput,
                    "right side of '||' must produce a value or early-exit",
                    origin,
                )
            },
        )),
    }?;

    let mut continuation_flows = vec![success_flow.clone()];
    if !fallback.is_never(typed) {
        continuation_flows.push(typed.ownership_flow_state());
    }
    typed.merge_ownership_flows(&success_flow, &continuation_flows);
    Ok(result)
}

fn takes_empty_literal(typed: &TypedProgram, type_id: Option<crate::CheckedTypeId>) -> bool {
    super::literals::expected_shell_payload(typed, type_id)
        .and_then(|type_id| apparent_type_id(typed, type_id).ok())
        .and_then(|type_id| typed.type_table().get(type_id))
        .is_some_and(|shape| {
            matches!(
                shape,
                CheckedType::Vector { .. }
                    | CheckedType::Sequence { .. }
                    | CheckedType::Array { .. }
                    | CheckedType::Set { .. }
                    | CheckedType::Map { .. }
                    | CheckedType::Relation { .. }
                    | CheckedType::Record { .. }
            )
        })
}

/// Refuses a fallback block that ends in a value nobody takes.
fn reject_fallback_value(
    resolved: &ResolvedProgram,
    body: &[AstNode],
) -> Result<(), TypecheckError> {
    let last = body
        .iter()
        .rfind(|node| !matches!(node, AstNode::Comment { .. }));
    match last {
        Some(node) if super::is_pure_read(node) => Err(fallback_value_error(resolved, node)),
        _ => Ok(()),
    }
}

fn fallback_value_error(resolved: &ResolvedProgram, node: &AstNode) -> TypecheckError {
    with_node_origin(
        resolved,
        node,
        TypecheckErrorKind::InvalidInput,
        "the call before '||' gives no value when it succeeds, so its fallback cannot give one; handle the error in a block, as in '|| on (e) { ... }', or leave with 'report', 'return' or 'panic'",
    )
}

fn mark_awaited_eventual_binding(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Result<(), TypecheckError> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = super::helpers::strip_comments(node)
    else {
        return Ok(());
    };
    let Some(symbol) = resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
    else {
        return Ok(());
    };
    if let Some(origin) = node_origin(resolved, node) {
        typed.mark_eventual_awaited(symbol, origin);
    }
    Ok(())
}

/// What a borrow in the place of `expected` expects of the value it lends.
fn lent_expectation(
    typed: &TypedProgram,
    expected: Option<crate::CheckedTypeId>,
) -> Option<crate::CheckedTypeId> {
    let expected = super::helpers::peel_declared_alias(typed, expected?);
    match typed.type_table().get(expected) {
        Some(CheckedType::Borrowed { inner, .. }) => Some(*inner),
        _ => None,
    }
}

/// Type the prefix ownership operation `[opt, ...]operand` — the only spelling
/// of the transfer, borrow, and allocation operations. Each option combination
/// maps onto the checked machinery for that operation.
pub(crate) fn type_ownership_op(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    options: &[OwnershipOption],
    operand: &AstNode,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let has = |option: OwnershipOption| options.contains(&option);
    let borrow = has(OwnershipOption::Borrow);
    let mutable = has(OwnershipOption::Mutable);
    let new = has(OwnershipOption::New);
    let mov = has(OwnershipOption::Move);
    let copy = has(OwnershipOption::Copy);
    let clone = has(OwnershipOption::Clone);
    let weak = has(OwnershipOption::Weak);
    let upgrade = has(OwnershipOption::Upgrade);
    let finalize = has(OwnershipOption::Finalize);

    // Reject nonsensical combinations up front.
    let source_ops = [mov, copy, clone, borrow, weak, upgrade, finalize]
        .iter()
        .filter(|present| **present)
        .count();
    if borrow {
        if source_ops > 1 {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                "'[bor]' cannot be combined with another source operation; use '[bor]' or '[mut, bor]'",
            ));
        }
    } else if mutable {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::InvalidInput,
            "'[mut]' is only valid combined with '[bor]' as '[mut, bor]'",
        ));
    } else if source_ops != 1 {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::InvalidInput,
            "an ownership operation needs exactly one source: '[mov]', '[cpy]', '[cln]', '[bor]', '[weak]', '[upg]', or '[fin]'",
        ));
    }

    // A lifetime-scoped mutex guard value cannot be moved, copied, or cloned as
    // a whole (V3_MEM §8.3). Duplicating or transferring the guard would alias
    // or leak the held lock; read its fields (`guard.value`) to snapshot the
    // protected data instead.
    if mov || copy || clone {
        if let AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } = super::helpers::strip_comments(operand)
        {
            let operand_symbol = resolved
                .reference_at(*syntax_id, ReferenceKind::Identifier)
                .and_then(|reference| reference.resolved);
            if operand_symbol
                .and_then(|symbol| typed.typed_symbol(symbol))
                .is_some_and(|symbol| symbol.is_mutex_guard)
            {
                let op = if mov {
                    "[mov]"
                } else if copy {
                    "[cpy]"
                } else {
                    "[cln]"
                };
                return Err(with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::Ownership,
                    format!(
                        "a mutex guard cannot be moved, copied, or cloned as a whole; read its fields (e.g. 'guard.value') instead of '{op}guard'"
                    ),
                ));
            }
            // §5.3: a closure whose environment holds loans is a local,
            // nonescaping value. An ownership operation is how it would leave
            // -- into a record, a call, a task -- so the operation itself is
            // refused, with the same words every other egress uses.
            if let Some(symbol) = operand_symbol.filter(|symbol| typed.is_bor_env_closure(*symbol))
            {
                let name = resolved
                    .symbol(symbol)
                    .map(|symbol| symbol.name.as_str())
                    .unwrap_or("<unknown>");
                return Err(with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::Ownership,
                    format!(
                        "closure '{name}' holds borrowed captures and cannot escape its scope; call it locally, or capture with '[cpy]' or '[cln]'"
                    ),
                ));
            }
        }
    }

    // Managed pointer family: `[weak]shared` downgrades a shared pointer to a
    // weak handle; `[upg]weak` upgrades a weak handle back to an optional shared
    // pointer. Neither consumes its operand (both observe it, like `[cpy]`).
    if weak || upgrade {
        let operand_raw = type_node(typed, resolved, context, operand)?;
        let operand_expr = plain_value_expr(
            typed,
            context,
            operand_raw,
            node_origin(resolved, operand),
            "operand of a managed pointer operation",
        )?;
        let operand_type = operand_expr
            .required_value("managed pointer operation operand does not have a type")?;
        let apparent = super::helpers::apparent_type_id(typed, operand_type)?;
        let pointer = match typed.type_table().get(apparent) {
            Some(CheckedType::Pointer {
                target,
                shared,
                weak,
                sync,
                ..
            }) => Some((*target, *shared, *weak, *sync)),
            _ => None,
        };
        if weak {
            let Some((target, true, false, sync)) = pointer else {
                return Err(with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::InvalidInput,
                    "'[weak]' requires a 'ptr[shared, T]' operand to downgrade",
                ));
            };
            // A weak handle keeps its source's thread-safety (Arc→sync Weak).
            let weak_ptr = typed.type_table_mut().intern(CheckedType::Pointer {
                target,
                shared: false,
                weak: true,
                sync,
                raw: false,
                mutable: false,
            });
            return Ok(TypedExpr::value(weak_ptr));
        }
        // upgrade
        let Some((target, _, true, sync)) = pointer else {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                "'[upg]' requires a 'ptr[weak, T]' operand to upgrade",
            ));
        };
        let shared_ptr = typed.type_table_mut().intern(CheckedType::Pointer {
            target,
            shared: true,
            weak: false,
            sync,
            raw: false,
            mutable: false,
        });
        let optional = typed
            .type_table_mut()
            .intern(CheckedType::Optional { inner: shared_ptr });
        return Ok(TypedExpr::value(optional));
    }

    // Borrow family: `[bor]owner` / `[mut, bor]owner`.
    if borrow {
        let Some(symbol) = super::bindings::borrow_source_symbol(resolved, operand) else {
            // Borrowing a temporary (a non-place value such as a call result):
            // valid for the enclosing expression only, with no owner to lock. It
            // cannot be stored (rejected at the binding site) or returned
            // (rejected at the return site) because it would dangle.
            let lent_type = lent_expectation(typed, expected_type);
            let operand_raw =
                super::type_node_with_expectation(typed, resolved, context, operand, lent_type)?;
            let operand_expr = plain_value_expr(
                typed,
                context,
                operand_raw,
                node_origin(resolved, operand),
                "operand of a borrow operation",
            )?;
            let operand_type =
                operand_expr.required_value("borrow operation operand does not have a type")?;
            let inner = super::bindings::owned_or_borrowed_inner(typed, operand_type);
            let borrowed = typed.type_table_mut().intern(CheckedType::Borrowed {
                inner,
                mutable,
                lifetime: None,
            });
            return Ok(TypedExpr::value(borrowed));
        };
        let origin = node_origin(resolved, node)
            .or_else(|| node_origin(resolved, operand))
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::Internal,
                    "borrow operation lost its syntax origin",
                )
            })?;
        if let Some(move_origin) = typed.moved_binding_origin(symbol).cloned() {
            if let Some(error) =
                typed.repeated_move_error(symbol, None, &move_origin, Some(origin.clone()))
            {
                return Err(error);
            }
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::Ownership,
                format!(
                    "cannot borrow from '{0}', whose value was already moved; borrow it before the move, or give '{0}' a new value first",
                    super::bindings::owner_name(resolved, symbol)
                ),
                origin,
            )
            .with_related_origin(move_origin, "ownership moved here"));
        }
        let lent_field = super::bindings::borrow_source_field(operand);
        if let Some(conflict) = typed.active_borrow_of_field(symbol, lent_field).cloned() {
            if conflict.mutable || mutable {
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::BorrowConflict,
                    format!(
                        "borrow conflicts with an active borrow of the same owner '{}'",
                        super::bindings::owner_name(resolved, symbol)
                    ),
                    origin,
                )
                .with_related_origin(conflict.origin, "conflicting borrow created here"));
            }
        }
        if mutable && !super::helpers::symbol_allows_mutable_borrow(typed, symbol) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::BorrowMutability,
                "mutable borrow requires an owner declared with 'var[mut]'",
                origin,
            ));
        }
        if mutable {
            super::places::reject_change_through(typed, resolved, operand, Some(origin.clone()))?;
        }
        super::bindings::reject_reborrow_source(typed, symbol, origin)?;
        let owner_type = typed
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
            .ok_or_else(|| {
                with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::Internal,
                    "borrow operation owner lost its checked type",
                )
            })?;
        // For a bare identifier owner the borrowed type is the owner's value
        // type. For a place-borrow through an accessor (`obj.field`, `slot[]`,
        // `arr[i]`) the borrowed type is the accessed place's type instead.
        let inner = if matches!(
            super::helpers::strip_comments(operand),
            AstNode::Identifier { .. }
        ) {
            // Type the operand identifier so its reference retains a resolved
            // type for lowering. Without this, an explicit borrow used as a
            // postfix receiver (`([bor]x).method()` / `([bor]x).field`, a
            // canonical V3_MEM §2.2 form) fails lowering with L1002 even though
            // passing `[bor]x` as an argument works. The borrowed inner type is
            // still the owner's value type, not the plain read result.
            let _ = type_node(typed, resolved, context, operand)?;
            super::bindings::owned_or_borrowed_inner(typed, owner_type)
        } else {
            let place_context = super::TypeContext {
                lends_place: true,
                ..context
            };
            let accessed_raw = type_node(typed, resolved, place_context, operand)?;
            let accessed = plain_value_expr(
                typed,
                context,
                accessed_raw,
                node_origin(resolved, operand),
                "operand of a borrow operation",
            )?;
            accessed.required_value("borrow operation operand does not have a type")?
        };
        let borrowed = typed.type_table_mut().intern(CheckedType::Borrowed {
            inner,
            mutable,
            lifetime: None,
        });
        return Ok(TypedExpr::value(borrowed));
    }

    // Value-source family: `[mov]`, `[cpy]`, `[cln]`, `[new, mov]`, `[new, cln]`,
    // `[fin]`. Type the operand once, then apply the transfer/allocation rule.
    let operand_raw = type_node(typed, resolved, context, operand)?;
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, operand),
        "operand of an ownership operation",
    )?;
    let operand_type =
        operand_expr.required_value("ownership operation operand does not have a type")?;
    let operand_type =
        super::payloads::viewed_payload_type(typed, resolved, operand).unwrap_or(operand_type);

    if new && typed.capability_model() == crate::TypecheckCapabilityModel::Core {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Unsupported,
            "heap allocation requires heap support; choose fol_model = 'memo'",
        ));
    }

    // `[mov]` and `[fin]` consume the source; `[cpy]`/`[cln]` leave it usable.
    if mov || finalize {
        super::bindings::track_value_transfer(
            typed,
            resolved,
            context,
            Some(operand),
            operand_type,
        )?;
    }

    // §2.1: an explicit `[mov]` invalidates the source even when the type is
    // copy-safe — the compiler must not silently turn `[mov]` into `[cpy]`. The
    // transfer tracking above marks only move-only types moved, so mark an
    // explicit `[mov]` of a bare binding (whole-value) or a direct field
    // (partial move) here so a later use is rejected. A sibling field stays
    // readable.
    if mov {
        let resolve_symbol = |syntax_id: fol_parser::ast::SyntaxNodeId| {
            resolved
                .reference_at(syntax_id, fol_resolver::ReferenceKind::Identifier)
                .and_then(|reference| reference.resolved)
        };
        match super::helpers::strip_comments(operand) {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => {
                if let (Some(symbol), Some(origin)) =
                    (resolve_symbol(*syntax_id), node_origin(resolved, operand))
                {
                    // §8.1: a binding borrowed by a spawned task is frozen
                    // until the scope joins; transferring it out is rejected.
                    if let Some(task_borrow) = typed.first_task_borrow(symbol).cloned() {
                        let name = resolved
                            .symbol(symbol)
                            .map(|symbol| symbol.name.as_str())
                            .unwrap_or("<unknown>");
                        return Err(TypecheckError::with_origin(
                            TypecheckErrorKind::Ownership,
                            format!(
                                "cannot move '{name}' while {} borrows it; the loan ends when the scope exits",
                                task_borrow.kind.describe()
                            ),
                            origin,
                        )
                        .with_related_origin(
                            task_borrow.origin,
                            "task borrow created here",
                        ));
                    }
                    typed.note_move_way(origin.clone(), crate::model::MoveWay::Stated);
                    typed.mark_binding_moved(symbol, origin);
                }
            }
            AstNode::FieldAccess { object, field } => {
                if let AstNode::Identifier {
                    syntax_id: Some(syntax_id),
                    ..
                } = super::helpers::strip_comments(object)
                {
                    if let (Some(symbol), Some(origin)) =
                        (resolve_symbol(*syntax_id), node_origin(resolved, operand))
                    {
                        if !super::bindings::names_type(resolved, symbol) {
                            typed.mark_field_moved(symbol, field, origin);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let _ = expected_type;

    // Capability conformance (V3_MEM §4.1): `[cpy]` requires `copy`, `[cln]`
    // requires `clone`. Enforcement is conservative — only types that are
    // definitively non-copy / non-clone are rejected here; the full structural
    // and capability-declared conformance model is a later Slice B step.
    // A generic parameter carries no structure to inspect, so the obligation
    // has to be declared. Without a bound the body would duplicate whatever the
    // call site supplies -- including a unique `ptr` -- while the identical
    // concrete code is rejected.
    if let Some((operator, capability)) = copy
        .then_some(("cpy", "copy"))
        .or_else(|| clone.then_some(("cln", "clone")))
    {
        if let Some(name) = generic_parameter_missing_capability(typed, operand_type, capability) {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::Ownership,
                format!(
                    "'[{operator}]' requires the '{capability}' capability, but the generic \
                     parameter '{name}' promises none; declare it as '({name}: {capability})' so \
                     each call site is checked, or use '[mov]'"
                ),
            ));
        }
    }
    if (copy || clone) && typed.type_resolves_to_lin(operand_type) {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Ownership,
            format!(
                "'{}' is a linear resource and cannot be duplicated; only '[mov]' and '[fin]' consume one",
                super::helpers::describe_type(typed, operand_type)
            ),
        ));
    }
    if copy && crate::decls::type_lacks_copy(typed, operand_type)? {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Ownership,
            format!(
                "'[cpy]' requires the 'copy' capability, but '{}' is not copy-safe; use '[mov]' to transfer it or '[cln]' if it supports 'clone'",
                super::helpers::describe_type(typed, operand_type)
            ),
        ));
    }
    // A nominal user aggregate must DECLARE `copy` — copy has no structural
    // default (§4.1). An all-copy-safe record without a `(copy)` header is
    // move/clone-only, so `[cpy]record` on it is rejected.
    if copy && crate::decls::type_is_nominal_aggregate_lacking_copy(typed, operand_type)? {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Ownership,
            format!(
                "'[cpy]' requires the 'copy' capability, but '{}' does not claim 'copy'; add a '(copy)' conformance header or use '[cln]'/'[mov]'",
                super::helpers::describe_type(typed, operand_type)
            ),
        ));
    }
    if clone && crate::decls::type_lacks_clone(typed, operand_type)? {
        return Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::Ownership,
            format!(
                "'[cln]' requires the 'clone' capability, but '{}' cannot be cloned; use '[mov]' to transfer it",
                super::helpers::describe_type(typed, operand_type)
            ),
        ));
    }

    if finalize {
        // `[fin]` on a linear resource is the record's explicit
        // discard-the-failure release, so it needs a finalizer to run. A `lin`
        // type without `fin` has no such body, and lowering would otherwise
        // fail with a message about IR rather than about the missing routine.
        if typed.type_resolves_to_lin(operand_type) && !typed.type_resolves_to_fin(operand_type) {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                "'[fin]' releases a linear resource by running its finalizer, but this type claims 'lin' without 'fin'; add 'fin' and a 'pro (T)finalize(): non', or release it with a consuming call",
            ));
        }
        return Ok(TypedExpr::none());
    }

    let inner_view = super::bindings::owned_or_borrowed_inner(typed, operand_type);
    let result = if new {
        typed
            .type_table_mut()
            .intern(CheckedType::Owned { inner: inner_view })
    } else {
        operand_type
    };
    Ok(TypedExpr::value(result))
}

pub(crate) fn type_unary_op(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    op: &UnaryOperator,
    operand: &AstNode,
    expected_type: Option<crate::CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    if matches!(op, UnaryOperator::GiveBack) {
        let AstNode::Identifier {
            syntax_id: Some(syntax_id),
            name,
        } = operand
        else {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                "give-back requires a borrow binding identifier",
            ));
        };
        let symbol = resolved
            .reference_at(*syntax_id, ReferenceKind::Identifier)
            .and_then(|reference| reference.resolved)
            .ok_or_else(|| {
                with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::InvalidInput,
                    format!("give-back target '{name}' does not resolve to a borrow binding"),
                )
            })?;
        let origin = node_origin(resolved, node)
            .or_else(|| node_origin(resolved, operand))
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::Internal,
                    "give-back expression lost its syntax origin",
                )
            })?;
        // A deferred (`dfr`/`edf`) block that reads this borrower re-extends its
        // loan to the scope exit where the block runs, so the loan cannot end
        // early.
        if let Some(deferred_use) = typed.first_deferred_binding_use(symbol) {
            let deferred_origin = deferred_use.origin.clone();
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::BorrowReturned,
                format!(
                    "borrow '{name}' is captured by a deferred (dfr/edf) block and cannot be given back early; its loan lives until the block runs at scope exit"
                ),
                origin,
            )
            .with_related_origin(deferred_origin, "borrow captured by deferred block here"));
        }
        // A guard-VALUE binding (`var[mut, bor] guard = ([bor]mux).lock()`)
        // guards its mutex owner; giving the guard back releases the lock early
        // (V3_MEM §8.3: "'[end]guard' or NLL unlocks it"). Lowering emits a
        // matching `MutexUnlock`, so a subsequent
        // spawn/await/blocking-receive/blocking-select is no longer gated.
        let released_mutex = typed
            .typed_symbol(symbol)
            .is_some_and(|guard_symbol| guard_symbol.is_mutex_guard)
            .then(|| {
                typed
                    .active_borrow_binding(symbol)
                    .map(|borrow| borrow.owner)
            })
            .flatten();
        if !typed.give_back_borrow(symbol, origin.clone()) {
            return Err(TypecheckError::with_origin(
                TypecheckErrorKind::BorrowReturned,
                format!("'{name}' is not an active borrow binding"),
                origin,
            ));
        }
        if let Some(mutex) = released_mutex {
            typed.release_mutex_guard(mutex, context.scope_id);
        }
        return Ok(TypedExpr::none());
    }

    if matches!(op, UnaryOperator::Unwrap) {
        let operand_expr = type_node(typed, resolved, observe_context(context), operand)?;
        if operand_expr.recoverable_effect.is_some() {
            return Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::Unsupported,
                "'[uwp]' applies to opt[...] and err[...] shell values, not to routine call results with '/ ErrorType'",
            ));
        }
        let operand_type =
            operand_expr.required_value("unary operator operand does not have a type")?;
        return if let Some(inner) = unwrap_shell_result_type(typed, operand_type)? {
            // Extracting a move-only shell payload consumes the shell even
            // when the unwrap appears as a standalone expression.
            super::bindings::track_value_transfer(
                typed,
                resolved,
                context,
                Some(operand),
                operand_type,
            )?;
            Ok(TypedExpr::value(inner))
        } else {
            Err(with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                "unwrap requires an opt[...] or err[...] shell with a value type",
            ))
        };
    }

    // A negative literal has no other spelling: `-1` is unary minus over `1`,
    // so it is checked as the one constant `-1`. Checking the bare `128` of
    // `-128` against `i8` would make each width's lowest value unwritable.
    if let (&UnaryOperator::Neg, Some(magnitude)) =
        (op, super::literals::bare_integer_literal(operand))
    {
        return Ok(TypedExpr::value(super::literals::integer_constant_type(
            typed,
            resolved,
            node,
            true,
            magnitude,
            expected_type,
        )?));
    }
    let operand_raw = match op {
        UnaryOperator::Neg => {
            super::type_node_with_expectation(typed, resolved, context, operand, expected_type)?
        }
        _ => type_node(typed, resolved, context, operand)?,
    };
    let operand_expr = plain_value_expr(
        typed,
        context,
        operand_raw,
        node_origin(resolved, operand),
        "plain use of an errorful expression",
    )?;
    let operand_type =
        operand_expr.required_value("unary operator operand does not have a type")?;
    let operand_type =
        super::payloads::viewed_payload_type(typed, resolved, operand).unwrap_or(operand_type);
    let apparent = apparent_type_id(typed, operand_type)?;

    match op {
        UnaryOperator::Neg => match typed.type_table().get(apparent) {
            // Negation keeps the operand's width. An unsigned width has no
            // negative values, so negating one is refused rather than wrapped.
            Some(CheckedType::Builtin(crate::BuiltinType::Int(width))) if width.is_signed() => Ok(
                TypedExpr::value(apparent).with_optional_effect(operand_expr.recoverable_effect),
            ),
            Some(CheckedType::Builtin(crate::BuiltinType::Float(_))) => Ok(TypedExpr::value(
                apparent,
            )
            .with_optional_effect(operand_expr.recoverable_effect)),
            _ => Err(invalid_unary_operator_error(typed, op, operand_type)),
        },
        UnaryOperator::Not => {
            if apparent == typed.builtin_types().bool_ {
                Ok(TypedExpr::value(typed.builtin_types().bool_)
                    .with_optional_effect(operand_expr.recoverable_effect))
            } else {
                Err(invalid_unary_operator_error(typed, op, operand_type))
            }
        }
        UnaryOperator::Ref => {
            if typed.capability_model() == crate::TypecheckCapabilityModel::Core {
                return Err(with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::Unsupported,
                    "pointer construction requires heap support; choose fol_model = 'memo'",
                ));
            }
            // Pointer construction stores the operand by value. Unique values
            // therefore leave their source binding at this point rather than
            // being silently cloned into the new allocation.
            super::bindings::track_value_transfer(
                typed,
                resolved,
                context,
                Some(operand),
                operand_type,
            )?;
            let (shared, sync) = expected_type
                .and_then(|expected| typed.type_table().get(expected))
                .and_then(|expected| match expected {
                    CheckedType::Pointer { shared, sync, .. } => Some((*shared, *sync)),
                    _ => None,
                })
                .unwrap_or((false, false));
            let pointer = typed.type_table_mut().intern(CheckedType::Pointer {
                target: operand_type,
                shared,
                weak: false,
                sync,
                raw: false,
                mutable: false,
            });
            Ok(TypedExpr::value(pointer))
        }
        UnaryOperator::Deref => match typed.type_table().get(apparent) {
            Some(CheckedType::Pointer {
                target,
                shared,
                weak,
                ..
            }) => {
                if *weak {
                    return Err(with_node_origin(
                        resolved,
                        operand,
                        TypecheckErrorKind::Ownership,
                        "a weak pointer 'ptr[weak, T]' cannot be dereferenced directly; upgrade it with '[upg]' to 'opt[ptr[shared, T]]' first",
                    ));
                }
                let target = *target;
                let shared = *shared;
                if super::bindings::ownership_moves_on_transfer(typed, operand_type)
                    && matches!(
                        super::helpers::strip_comments(operand),
                        AstNode::FieldAccess { .. }
                    )
                {
                    return Err(with_node_origin(
                        resolved,
                        operand,
                        TypecheckErrorKind::Ownership,
                        "dereferencing through a move-only field projection is not supported; pointer observation must not partially move its source",
                    ));
                }
                if super::bindings::ownership_moves_on_transfer(typed, target) {
                    if matches!(
                        typed.type_table().get(operand_type),
                        Some(CheckedType::Borrowed { .. })
                    ) {
                        return Err(with_node_origin(
                            resolved,
                            node,
                            TypecheckErrorKind::Ownership,
                            "cannot move a move-only pointee through a borrowed pointer; borrowed pointer dereference is read-only",
                        ));
                    }
                    if shared {
                        return Err(with_node_origin(
                            resolved,
                            node,
                            TypecheckErrorKind::Ownership,
                            "cannot move a move-only pointee out of ptr[shared, T]; shared pointer dereference is read-only and requires a clone-safe pointee",
                        ));
                    }
                    // A unique pointer is the sole owner of its pointee. A
                    // by-value dereference of a move-only T therefore consumes
                    // the pointer and transfers T out of its allocation, just
                    // as moving out of a Box<T> does. Clone-safe pointees keep
                    // the existing observational dereference behavior.
                    super::bindings::track_value_transfer(
                        typed,
                        resolved,
                        context,
                        Some(operand),
                        operand_type,
                    )?;
                }
                Ok(TypedExpr::value(target))
            }
            _ => Err(invalid_unary_operator_error(typed, op, operand_type)),
        },
        UnaryOperator::GiveBack => unreachable!("give-back is handled before unary typing"),
        UnaryOperator::Unwrap => unreachable!("unwrap is handled before plain unary typing"),
    }
}

/// The generic parameter's name when it does not promise `capability`. `clone`
/// is satisfied by either bound, since anything copyable also clones.
pub(super) fn generic_parameter_missing_capability(
    typed: &TypedProgram,
    type_id: crate::CheckedTypeId,
    capability: &str,
) -> Option<String> {
    let Some(crate::CheckedType::Declared {
        symbol,
        name,
        kind: crate::DeclaredTypeKind::GenericParameter,
        ..
    }) = typed.type_table().get(type_id)
    else {
        return None;
    };
    let promised = typed
        .generic_capability_constraints(*symbol)
        .is_some_and(|bounds| match capability {
            "clone" => bounds.contains("clone") || bounds.contains("copy"),
            other => bounds.contains(other),
        });
    (!promised).then(|| name.clone())
}
