use super::calls::{
    lower_dot_intrinsic_call, lower_function_call, lower_keyword_intrinsic_expression,
    lower_pipe_or_expression, reference_type_id, resolve_method_target, resolve_reference_symbol,
};
use super::containers::{
    apply_expected_shell_wrap, field_access_type, index_access_type, lower_container_literal,
    lower_nil_literal, lower_record_initializer, slice_access_type,
};
use super::cursor::{LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use super::flow::lower_when_expression;
use super::helpers::{
    describe_binary_operator, describe_unary_operator, literal_type_id, lower_assignment_target,
    lower_entry_variant_access, lower_unwrap_expression,
};
use crate::{
    control::{LoweredBinaryOp, LoweredInstrKind, LoweredUnaryOp},
    ids::{LoweredBlockId, LoweredLocalId, LoweredTypeId},
    types::{LoweredRoutineType, LoweredType},
    LoweredBlock, LoweredLocal, LoweredRoutine, LoweringError, LoweringErrorKind,
};
use fol_intrinsics::{select_intrinsic, IntrinsicSurface};
use fol_parser::ast::{AstNode, CallSurface, ChannelEndpoint, FolType, Literal};
use fol_resolver::{PackageIdentity, ReferenceKind, ScopeId, SourceUnitId, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn channel_binding_local(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    cursor: &RoutineCursor<'_>,
    channel: &AstNode,
) -> Result<(crate::LoweredLocalId, LoweredTypeId), LoweringError> {
    let channel = match channel {
        AstNode::Commented { node, .. } => node.as_ref(),
        other => other,
    };
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        name,
    } = channel
    else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "channel endpoints currently require a local channel binding",
        ));
    };
    let symbol = typed_package
        .program
        .resolved()
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("channel binding '{name}' does not resolve"),
            )
        })?;
    let local = cursor
        .routine
        .local_symbols
        .get(&symbol)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("channel binding '{name}' does not retain a lowered local"),
            )
        })?;
    let type_id = cursor
        .routine
        .locals
        .get(local)
        .and_then(|local| local.type_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("channel binding '{name}' does not retain a lowered type"),
            )
        })?;
    if !matches!(
        type_table.get(type_id),
        Some(LoweredType::Channel { .. })
            | Some(LoweredType::ChannelSender { .. })
            | Some(LoweredType::ChannelReceiver { .. })
    ) {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("channel binding '{name}' is not a lowered chn[T] value"),
        ));
    }
    Ok((local, type_id))
}

/// The element type a receive reads out of a channel binding. Full channels and
/// first-class `chn[rx, T]` receiver values both receive; a `chn[tx, T]` sender
/// endpoint has no receive side, so it yields `None` and the caller reports it
/// as a diagnostic rather than assuming the binding was a channel.
pub(crate) fn receivable_element_type(
    type_table: &crate::LoweredTypeTable,
    type_id: LoweredTypeId,
) -> Option<LoweredTypeId> {
    match type_table.get(type_id) {
        Some(LoweredType::Channel { element_type })
        | Some(LoweredType::ChannelReceiver { element_type }) => Some(*element_type),
        _ => None,
    }
}

pub(crate) fn lower_channel_access(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    cursor: &mut RoutineCursor<'_>,
    channel: &AstNode,
    endpoint: ChannelEndpoint,
    expected_type: Option<LoweredTypeId>,
) -> Result<LoweredValue, LoweringError> {
    let (channel_local, channel_type) =
        channel_binding_local(typed_package, type_table, cursor, channel)?;
    // `source_is_receiver_value` distinguishes `receiver[rx]` (receiving through
    // a moved `chn[rx, T]` value) from `channel[rx]` on a full channel.
    let (element_type, sender_only, source_is_receiver_value) = match type_table.get(channel_type) {
        Some(LoweredType::Channel { element_type }) => (*element_type, false, false),
        Some(LoweredType::ChannelSender { element_type }) => (*element_type, true, false),
        Some(LoweredType::ChannelReceiver { element_type }) => (*element_type, false, true),
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "channel endpoint access needs a chn[T], chn[tx, T], or chn[rx, T] binding",
            ))
        }
    };
    if endpoint == ChannelEndpoint::Rx && sender_only {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "sender-only channel endpoints cannot lower a receive operation",
        ));
    }
    // `channel[rx]` under a `chn[rx, T]` expectation over a full channel
    // transfers the channel's unique receiver as a first-class value; every
    // other `[rx]` is a blocking receive (V3_MEM §8.2).
    let extract_receiver = endpoint == ChannelEndpoint::Rx
        && !source_is_receiver_value
        && expected_type.is_some_and(|expected| {
            matches!(
                type_table.get(expected),
                Some(LoweredType::ChannelReceiver { .. })
            )
        });
    let result_type = match endpoint {
        ChannelEndpoint::Tx => type_table
            .find(&LoweredType::ChannelSender { element_type })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "channel sender type was not translated into lowered IR",
                )
            })?,
        ChannelEndpoint::Rx if extract_receiver => type_table
            .find(&LoweredType::ChannelReceiver { element_type })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "channel receiver type was not translated into lowered IR",
                )
            })?,
        // A blocking receive yields `opt[T]`; `nil` means all senders closed.
        ChannelEndpoint::Rx => type_table
            .find(&LoweredType::Optional {
                inner: element_type,
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "channel receive optional type was not translated into lowered IR",
                )
            })?,
    };
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        match endpoint {
            ChannelEndpoint::Tx if sender_only => LoweredInstrKind::LoadLocal {
                local: channel_local,
            },
            ChannelEndpoint::Tx => LoweredInstrKind::ChannelSender {
                channel: channel_local,
            },
            ChannelEndpoint::Rx if extract_receiver => LoweredInstrKind::ChannelReceiver {
                channel: channel_local,
            },
            // `receive_optional` is defined on both `FolChannel` and the moved
            // `FolReceiver`, so a receiver-value receive lowers identically.
            ChannelEndpoint::Rx => LoweredInstrKind::ChannelReceiveOptional {
                channel: channel_local,
            },
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_channel_send(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    value: &AstNode,
    channel: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let (channel_local, channel_type) =
        channel_binding_local(typed_package, type_table, cursor, channel)?;
    // A `chn[rx, T]` receiver has no send side, so it lands in the error arm
    // rather than being assumed to be a channel.
    let element_type = match type_table.get(channel_type) {
        Some(LoweredType::Channel { element_type })
        | Some(LoweredType::ChannelSender { element_type }) => *element_type,
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "a send needs a chn[T] channel or a chn[tx, T] sender; a chn[rx, T] receiver cannot send",
            ))
        }
    };
    let lowered_value = lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        Some(element_type),
        value,
    )?;
    // A send yields a must-handle `err[T]`: `nil` on delivery, or the unsent
    // payload when the receiver has closed (V3_MEM §8.2).
    let result_type = type_table
        .find(&LoweredType::Error {
            inner: Some(element_type),
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "channel send result 'err[T]' was not translated into lowered IR",
            )
        })?;
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ChannelSend {
            channel: channel_local,
            value: lowered_value.local_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

/// Lower `value | sender`, sending through a first-class `chn[tx, T]` sender
/// value rather than a `channel[tx]` access place. Produces the same must-handle
/// `err[T]` result; the runtime `FolSender::send` returns the unsent payload.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_sender_send(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    value: &AstNode,
    sender: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let sender_value = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        sender,
    )?;
    let element_type = match type_table.get(sender_value.type_id) {
        Some(LoweredType::ChannelSender { element_type }) => *element_type,
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "sender-value send lowered a non-sender pipe target",
            ))
        }
    };
    let lowered_value = lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        Some(element_type),
        value,
    )?;
    let result_type = type_table
        .find(&LoweredType::Error {
            inner: Some(element_type),
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "channel send result 'err[T]' was not translated into lowered IR",
            )
        })?;
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ChannelSend {
            channel: sender_value.local_id,
            value: lowered_value.local_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        node,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_expression_expected(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    if let Some(borrowed) = lower_direct_borrow_reference(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        expected_type,
        node,
    )? {
        return Ok(borrowed);
    }
    if let Some(sender) =
        lower_direct_channel_sender(typed_package, type_table, cursor, expected_type, node)?
    {
        return Ok(sender);
    }
    if let Some(inner) = borrowed_shell_content(
        typed_package,
        type_table,
        decl_index,
        cursor,
        expected_type,
        node,
    ) {
        let lent = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            Some(inner),
            node,
        )?;
        return apply_expected_shell_wrap(type_table, decl_index, cursor, expected_type, lent);
    }
    let lowered = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        expected_type,
        node,
    )?;
    if let Some(error_type) = lowered.recoverable_error_type {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "recoverable value with lowered error type {} cannot enter plain expected lowering; handle it with '||' or check(...)",
                error_type.0
            ),
        ));
    }
    apply_expected_shell_wrap(type_table, decl_index, cursor, expected_type, lowered)
}

/// The borrowed type inside an optional or error shell that `node` fills with
/// a loan: `[bor]place`, or a place of the pointed-to type.
fn borrowed_shell_content(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Option<LoweredTypeId> {
    let content = match type_table.get(expected_type?)? {
        LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) } => *inner,
        _ => return None,
    };
    let Some(LoweredType::Borrowed { inner, .. }) = type_table.get(content) else {
        return None;
    };
    let mut place = node;
    while let AstNode::Commented { node, .. } = place {
        place = node;
    }
    let explicit = matches!(place, AstNode::OwnershipOp { options, .. }
        if options.contains(&fol_parser::ast::OwnershipOption::Borrow));
    let implicit = || {
        validate_lent_place_path(typed_package, type_table, decl_index, cursor, place).is_some_and(
            |(_, _, place_type)| {
                decl_index.resolve_named(type_table, place_type)
                    == decl_index.resolve_named(type_table, *inner)
            },
        )
    };
    (explicit || implicit()).then_some(content)
}

fn lower_direct_channel_sender(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    cursor: &mut RoutineCursor<'_>,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let Some(expected_type) = expected_type else {
        return Ok(None);
    };
    let Some(LoweredType::ChannelSender {
        element_type: expected_element,
    }) = type_table.get(expected_type)
    else {
        return Ok(None);
    };
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = (match node {
        AstNode::Commented { node, .. } => node.as_ref(),
        other => other,
    })
    else {
        return Ok(None);
    };
    let source = typed_package
        .program
        .resolved()
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .and_then(|symbol| cursor.routine.local_symbols.get(&symbol).copied());
    let Some(source) = source else {
        return Ok(None);
    };
    let Some(source_type) = cursor
        .routine
        .locals
        .get(source)
        .and_then(|local| local.type_id)
    else {
        return Ok(None);
    };
    let Some(LoweredType::Channel {
        element_type: source_element,
    }) = type_table.get(source_type)
    else {
        return Ok(None);
    };
    if source_element != expected_element {
        return Ok(None);
    }
    let result = cursor.allocate_local(expected_type, None);
    cursor.push_instr(
        Some(result),
        LoweredInstrKind::ChannelSender { channel: source },
    )?;
    Ok(Some(LoweredValue {
        local_id: result,
        type_id: expected_type,
        recoverable_error_type: None,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_direct_borrow_reference(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let Some(expected_type) = expected_type else {
        return Ok(None);
    };
    let mut unwrapped = node;
    while let AstNode::Commented { node: inner, .. } = unwrapped {
        unwrapped = inner;
    }
    let (borrow_type, mutable, explicit_borrow) = match type_table.get(expected_type) {
        Some(crate::LoweredType::Borrowed { mutable, .. }) => (expected_type, *mutable, false),
        Some(crate::LoweredType::Pointer { raw: true, .. }) => match unwrapped {
            AstNode::OwnershipOp { options, .. }
                if options.contains(&fol_parser::ast::OwnershipOption::Borrow) =>
            {
                let mutable = options.contains(&fol_parser::ast::OwnershipOption::Mutable);
                (expected_type, mutable, true)
            }
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let Some((owner, path, place_type)) = lower_lent_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        borrow_operand(unwrapped),
    )?
    else {
        return Ok(None);
    };
    let final_borrow_type = if explicit_borrow {
        if matches!(
            type_table.get(place_type),
            Some(crate::LoweredType::Borrowed { .. })
        ) {
            place_type
        } else if let Some(ty) = type_table.find(&crate::LoweredType::Borrowed {
            inner: place_type,
            mutable,
        }) {
            ty
        } else {
            return Ok(None);
        }
    } else if type_table.contains_generic_parameter(borrow_type) {
        // A parameter of a generic routine takes the type of what is lent.
        let lent = match type_table.get(place_type) {
            Some(crate::LoweredType::Borrowed { inner, .. }) => *inner,
            _ => place_type,
        };
        type_table
            .find(&crate::LoweredType::Borrowed {
                inner: lent,
                mutable,
            })
            .unwrap_or(borrow_type)
    } else {
        borrow_type
    };
    let result_local = cursor.allocate_local(final_borrow_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ConstructBorrow {
            type_id: final_borrow_type,
            owner,
            path,
            mutable,
        },
    )?;
    Ok(Some(LoweredValue {
        local_id: result_local,
        type_id: final_borrow_type,
        recoverable_error_type: None,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_expression_observed(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    if let Some(value) = cursor.shared_index(node) {
        return Ok(value);
    }
    // Expression lowering recurses with the AST; grow the stack in segments
    // so deep (but legal) nesting cannot overflow worker-thread stacks.
    let outer = cursor.enter_node(typed_package, node);
    let lowered = fol_stack::maybe_grow(256 * 1024, 4 * 1024 * 1024, || {
        lower_expression_observed_inner(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type,
            node,
        )
    });
    cursor.place = outer;
    if let Ok(value) = &lowered {
        cursor.keep_shared_index(node, *value);
    }
    lowered
}

#[allow(clippy::too_many_arguments)]
fn lower_expression_observed_inner(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    node: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let lowered = match node {
        AstNode::Literal(Literal::Nil) => lower_nil_literal(type_table, cursor, expected_type),
        AstNode::Literal(literal) => {
            // A numeric literal takes the width it is being stored at, the same
            // rule typecheck applied. `AstNode::Literal` carries no syntax id,
            // so the expected type is the only channel that reaches here — and
            // it is the one typecheck used too.
            let stored_type =
                expected_type.map(|expected| stored_value_type(type_table, expected));
            let narrowed = match literal {
                Literal::Integer(_) | Literal::Float(_) => stored_type.filter(|expected| {
                    matches!(
                        type_table.get(*expected),
                        Some(crate::LoweredType::Builtin(
                            crate::LoweredBuiltinType::Int(_) | crate::LoweredBuiltinType::Float(_)
                        ))
                    )
                }),
                _ => None,
            };
            let type_id = narrowed
                .or_else(|| literal_type_id(typed_package, checked_type_map, literal))
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "literal expression does not retain a lowering-owned type",
                    )
                })?;
            {
                // A width-classified character literal may have been typed as
                // a single-element string by the expected-type rule; lower it
                // as the string it denotes.
                let expected_is_str = stored_type.is_some_and(|expected| {
                    type_table.get(expected).is_some_and(|ty| {
                        matches!(
                            ty,
                            crate::LoweredType::Builtin(crate::LoweredBuiltinType::Str)
                        )
                    })
                });
                match literal {
                    Literal::Character(value) if expected_is_str => cursor.lower_literal(
                        &Literal::String(value.to_string()),
                        stored_type.expect("expected str type is present"),
                    ),
                    _ => cursor.lower_literal(literal, type_id),
                }
            }
        }
        // The canonical ownership operation is currently additive: typecheck has
        // already assigned the result type (Borrowed for `[bor]`, Owned for
        // `[new]`, the operand type for `[mov]`/`[cpy]`/`[cln]`), and the
        // expected-type coercion emits the matching ConstructBorrow/
        // ConstructOwned/clone/move. So the operation lowers by unwrapping to its
        // operand under the same expected type.
        AstNode::OwnershipOp { options, operand, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Weak)
                || options.contains(&fol_parser::ast::OwnershipOption::Upgrade) =>
        {
            lower_weak_op(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                expected_type,
                operand,
                options.contains(&fol_parser::ast::OwnershipOption::Upgrade),
            )
        }
        // `[fin]value` runs the custom finalizer immediately and invalidates the
        // source (V3_MEM §6.1). Typecheck has already recorded the operand as
        // moved, so the scope-exit finalizer skips it — this is the sole
        // finalization for that value.
        AstNode::OwnershipOp { options, operand, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Finalize) =>
        {
            lower_finalize_op(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                operand,
            )
        }
        // `[cln]value` dispatches to a user-defined custom clone override
        // (`fun (T[bor])clone(): T`, V3_MEM §4.1) when the operand's type
        // declares one; otherwise it falls through to the structural clone the
        // expected-type coercion emits. `[new, cln]` keeps its allocation path.
        AstNode::OwnershipOp { options, operand, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Clone)
                && !options.contains(&fol_parser::ast::OwnershipOption::New) =>
        {
            lower_clone_op(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                expected_type,
                operand,
            )
        }
        // A borrowed literal is built as the type that the borrow looks at.
        AstNode::OwnershipOp { options, operand, .. }
            if options.contains(&fol_parser::ast::OwnershipOption::Borrow)
                && is_literal_value(operand) =>
        {
            lower_expression_observed_inner(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                expected_type.map(|expected| lent_type(type_table, expected)),
                operand,
            )
        }
        AstNode::OwnershipOp { operand, .. } => lower_expression_observed_inner(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type,
            operand,
        ),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Unwrap,
            operand,
        } => lower_unwrap_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            operand,
        ),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Neg,
            operand,
        } => lower_unary_op(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            LoweredUnaryOp::Neg,
            expected_type,
            operand,
        ),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Not,
            operand,
        } => lower_unary_op(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            LoweredUnaryOp::Not,
            None,
            operand,
        ),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Ref,
            operand,
        } => lower_pointer_address(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type,
            operand,
        ),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Deref,
            operand,
        } => lower_pointer_deref(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            operand,
        ),
        AstNode::UnaryOp { op, .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!(
                "unary operator lowering for '{}' is not yet supported",
                describe_unary_operator(op)
            ),
        )),
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Pipe,
            left,
            right,
        } if matches!(
            right.as_ref(),
            AstNode::ChannelAccess {
                endpoint: ChannelEndpoint::Tx,
                ..
            }
        ) =>
        {
            let AstNode::ChannelAccess { channel, .. } = right.as_ref() else {
                unreachable!("channel-send guard preserves the endpoint shape")
            };
            lower_channel_send(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
                channel,
            )
        }
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Pipe,
            left,
            right,
        } if right
            .syntax_id()
            .and_then(|id| typed_package.program.typed_node(id))
            .and_then(|node| node.inferred_type)
            .and_then(|checked| typed_package.program.type_table().get(checked))
            .is_some_and(|checked| {
                matches!(checked, fol_typecheck::CheckedType::ChannelSender { .. })
            }) =>
        {
            lower_sender_send(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
                right,
            )
        }
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Pipe,
            left,
            right,
        } if matches!(right.as_ref(), AstNode::AsyncStage) => super::calls::lower_async_call(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            left,
        ),
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Pipe,
            left,
            right,
        } if matches!(right.as_ref(), AstNode::AwaitStage) => {
            let eventual = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
            )?;
            let Some(LoweredType::Eventual {
                value_type,
                error_type,
            }) = type_table.get(eventual.type_id)
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "| await requires a lowered eventual value",
                ));
            };
            let value_type = *value_type;
            let error_type = *error_type;
            let result_local = cursor.allocate_local(value_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::AwaitEventual {
                    eventual: eventual.local_id,
                    error_type,
                },
            )?;
            Ok(LoweredValue {
                local_id: result_local,
                type_id: value_type,
                recoverable_error_type: error_type,
            })
        }
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::PipeOr,
            left,
            right,
        } => lower_pipe_or_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            left,
            right,
        ),
        // `and`/`or` decide whether the right side runs at all, so they cannot
        // be lowered as a plain binary instruction: that evaluates both operands
        // into locals first, and any call on the right happens even when the
        // left already settled the answer.
        AstNode::BinaryOp {
            op: op @ (fol_parser::ast::BinaryOperator::And | fol_parser::ast::BinaryOperator::Or),
            left,
            right,
        } => lower_short_circuit_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            matches!(op, fol_parser::ast::BinaryOperator::And),
            left,
            right,
        ),
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Add,
            left,
            right,
        } if is_string_literal_concat_tree(left) && is_string_literal_concat_tree(right) => {
            let mut folded = String::new();
            collect_string_literal_concat(left, &mut folded);
            collect_string_literal_concat(right, &mut folded);
            let str_type = checked_type_map
                .get(&typed_package.program.builtin_types().str_)
                .copied()
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "str builtin type does not retain a lowering-owned type",
                    )
                })?;
            cursor.lower_literal(&Literal::String(folded), str_type)
        }
        AstNode::BinaryOp { op, left, right } => {
            let lowered_op = match op {
                fol_parser::ast::BinaryOperator::Add => LoweredBinaryOp::Add,
                fol_parser::ast::BinaryOperator::Sub => LoweredBinaryOp::Sub,
                fol_parser::ast::BinaryOperator::Mul => LoweredBinaryOp::Mul,
                fol_parser::ast::BinaryOperator::Div => LoweredBinaryOp::Div,
                fol_parser::ast::BinaryOperator::Mod => LoweredBinaryOp::Mod,
                fol_parser::ast::BinaryOperator::Pow => LoweredBinaryOp::Pow,
                fol_parser::ast::BinaryOperator::Eq => LoweredBinaryOp::Eq,
                fol_parser::ast::BinaryOperator::Ne => LoweredBinaryOp::Ne,
                fol_parser::ast::BinaryOperator::Lt => LoweredBinaryOp::Lt,
                fol_parser::ast::BinaryOperator::Le => LoweredBinaryOp::Le,
                fol_parser::ast::BinaryOperator::Gt => LoweredBinaryOp::Gt,
                fol_parser::ast::BinaryOperator::Ge => LoweredBinaryOp::Ge,
                fol_parser::ast::BinaryOperator::And => LoweredBinaryOp::And,
                fol_parser::ast::BinaryOperator::Or => LoweredBinaryOp::Or,
                fol_parser::ast::BinaryOperator::Xor => LoweredBinaryOp::Xor,
                other => {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::Unsupported,
                        format!(
                            "binary operator lowering for '{}' is not yet supported",
                            describe_binary_operator(other)
                        ),
                    ));
                }
            };
            lower_binary_op(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                lowered_op,
                left,
                right,
                expected_type,
            )
        }
        AstNode::RecordInit { fields, .. } => lower_record_initializer(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type.map(|expected| stored_value_type(type_table, expected)),
            fields,
        ),
        AstNode::ContainerLiteral {
            container_type,
            elements,
        } => lower_container_literal(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            container_type.clone(),
            expected_type.map(|expected| stored_value_type(type_table, expected)),
            elements,
        ),
        AstNode::Assignment { target, value } => {
            // An element store needs the index lowered and the value lowered
            // against the ELEMENT type, neither of which the identifier/field
            // path below can express, so it branches out here.
            if let AstNode::IndexAccess { container, index } = target.as_ref() {
                let shared = super::compound::shared_indexes(target, value);
                let outer = std::mem::replace(&mut cursor.shared_indexes, shared);
                let stored = super::helpers::lower_index_assignment_target(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    container,
                    index,
                    value,
                );
                cursor.shared_indexes = outer;
                return stored;
            }
            if let AstNode::FieldAccess { object, field } = target.as_ref() {
                let shared = super::compound::shared_indexes(target, value);
                let outer = std::mem::replace(&mut cursor.shared_indexes, shared);
                let stored = super::helpers::lower_field_place_assignment(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    object,
                    field,
                    value,
                );
                cursor.shared_indexes = outer;
                return stored;
            }
            let target_symbol = match target.as_ref() {
                AstNode::Identifier { syntax_id, name } => Some(resolve_reference_symbol(
                    typed_package,
                    *syntax_id,
                    ReferenceKind::Identifier,
                    name,
                )?),
                AstNode::QualifiedIdentifier { path } => Some(resolve_reference_symbol(
                    typed_package,
                    path.syntax_id(),
                    ReferenceKind::QualifiedIdentifier,
                    &path.joined(),
                )?),
                _ => None,
            };
            let binding_type = target_symbol.and_then(|symbol| {
                cursor
                    .routine
                    .local_symbols
                    .get(&symbol.id)
                    .and_then(|local| cursor.routine.locals.get(*local))
                    .and_then(|local| local.type_id)
                    .or_else(|| {
                        typed_package
                            .program
                            .typed_symbol(symbol.id)
                            .and_then(|typed| typed.declared_type)
                            .and_then(|checked| checked_type_map.get(&checked).copied())
                    })
            });
            let target_type = match target.as_ref() {
                AstNode::FieldAccess { object, field } => {
                    direct_local_identifier_value(typed_package, cursor, object).and_then(|base| {
                        super::containers::field_access_type(
                            type_table,
                            decl_index,
                            base.type_id,
                            field,
                        )
                    })
                }
                _ => binding_type.map(|tid| match type_table.get(tid) {
                    Some(LoweredType::Borrowed {
                        mutable: true,
                        inner,
                    }) => *inner,
                    _ => tid,
                }),
            };
            let lowered_value = lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                target_type,
                value,
            )?;
            lower_assignment_target(
                typed_package,
                current_identity,
                decl_index,
                cursor,
                target,
                lowered_value,
            )
        }
        AstNode::FunctionCall {
            surface: CallSurface::DotIntrinsic,
            syntax_id,
            name,
            args,
            ..
        } => lower_dot_intrinsic_call(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            *syntax_id,
            name,
            args,
        ),
        AstNode::FunctionCall {
            syntax_id,
            name,
            args,
            ..
        } => {
            if let Ok(entry) = select_intrinsic(IntrinsicSurface::KeywordCall, name) {
                lower_keyword_intrinsic_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    entry,
                    *syntax_id,
                    args,
                )
            } else {
                lower_function_call(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    *syntax_id,
                    ReferenceKind::FunctionCall,
                    name,
                    args,
                )
            }
        }
        AstNode::QualifiedFunctionCall { path, args, .. } => {
            if let Some(constructed) = try_lower_qualified_entry_constructor(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                path,
                args,
            )? {
                Ok(constructed)
            } else {
                lower_function_call(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    path.syntax_id(),
                    ReferenceKind::QualifiedFunctionCall,
                    &path.joined(),
                    args,
                )
            }
        }
        AstNode::MethodCall {
            syntax_id,
            object,
            method,
            args,
        } => {
            match super::helpers::lower_container_method_call(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                *syntax_id,
                object,
                method,
                args,
            )? {
                super::helpers::ContainerCallOutcome::Value(value) => return Ok(value),
                super::helpers::ContainerCallOutcome::Statement => {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("'.{method}' yields no value and cannot be used as one"),
                    ))
                }
                super::helpers::ContainerCallOutcome::NotContainer => {}
            }
            // The callee of a call through a constraint is known once the type
            // parameters are.
            if syntax_id
                .is_some_and(|syntax_id| typed_package.program.is_constraint_call_site(syntax_id))
            {
                return super::constraints::lower_constraint_call(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    *syntax_id,
                    object,
                    method,
                    args,
                )?
                .ok_or_else(|| super::constraints::no_value_error(method));
            }
            // The callee is only known after the object is lowered, so the
            // object's value is computed before anyone can say whether it is
            // needed. Remember where it starts in case it is not.
            let receiver_mark = cursor.instruction_mark();
            let receiver = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                object,
            )?;
            let (callee_identity, callee) = resolve_method_target(
                typed_package,
                checked_type_map,
                current_identity,
                decl_index,
                method,
                receiver.type_id,
                *syntax_id,
            )?;
            let typed_node =
                syntax_id.and_then(|syntax_id| typed_package.program.typed_node(syntax_id));
            let error_type = typed_node
                .and_then(|node| node.recoverable_effect)
                .and_then(|effect| checked_type_map.get(&effect.error_type).copied());
            let result_type = super::helpers::call_result_type(
                typed_package,
                checked_type_map,
                typed_node
                    .and_then(|node| node.inferred_type)
                    .and_then(|checked_type| checked_type_map.get(&checked_type).copied()),
                error_type,
            )
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    format!(
                        "procedure-style method call '{method}' cannot be used as an expression value"
                    ),
                )
            })?;
            let callee_has_receiver =
                decl_index.routine_has_receiver(&callee_identity, callee);
            let receiver_skip: usize = if callee_has_receiver { 1 } else { 0 };
            let param_types = decl_index
                .routine_param_types(&callee_identity, callee)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("method '{method}' does not retain lowered parameter types"),
                    )
                })?
                .to_vec();
            let (mut lowered_args, deferred_receiver_borrow) = if callee_has_receiver {
                let (receiver_arg, deferred) = lower_method_receiver(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    receiver_mark,
                    object,
                    receiver.local_id,
                    param_types.first().copied(),
                )?;
                (vec![receiver_arg], deferred)
            } else {
                leave_place(
                    typed_package,
                    type_table,
                    decl_index,
                    cursor,
                    receiver_mark,
                    object,
                );
                (Vec::new(), None)
            };
            let param_names = decl_index
                .routine_param_names(&callee_identity, callee)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("method '{method}' does not retain lowered parameter names"),
                    )
                })?;
            let param_defaults = decl_index
                .routine_param_defaults(&callee_identity, callee)
                .cloned()
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("method '{method}' does not retain lowered default arguments"),
                    )
                })?;
            let ordered_args = super::calls::bind_lowered_call_arguments(
                args,
                param_names.get(receiver_skip..).unwrap_or(&[]),
                param_defaults.defaults.get(receiver_skip..).unwrap_or(&[]),
                param_defaults
                    .variadic_index
                    .map(|index| index.saturating_sub(receiver_skip)),
                method,
            )?;
            lowered_args.extend(
                ordered_args
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let expected = super::calls::call_parameter_type(
                            typed_package,
                            type_table,
                            checked_type_map,
                            *syntax_id,
                            index,
                            param_types.get(index + receiver_skip).copied(),
                        );
                        match arg {
                            super::calls::BoundLoweredCallArg::Explicit(arg) => {
                                lower_expression_expected(
                                    typed_package,
                                    type_table,
                                    checked_type_map,
                                    current_identity,
                                    decl_index,
                                    cursor,
                                    source_unit_id,
                                    scope_id,
                                    expected,
                                    arg,
                                )
                            }
                            super::calls::BoundLoweredCallArg::Default(param_index) => {
                                super::calls::lower_default_call_argument(
                                    type_table,
                                    checked_type_map,
                                    decl_index,
                                    cursor,
                                    &callee_identity,
                                    callee,
                                    param_index + receiver_skip,
                                    expected,
                                )
                            }
                            super::calls::BoundLoweredCallArg::VariadicUnpack(arg) => {
                                lower_expression_expected(
                                    typed_package,
                                    type_table,
                                    checked_type_map,
                                    current_identity,
                                    decl_index,
                                    cursor,
                                    source_unit_id,
                                    scope_id,
                                    expected,
                                    arg,
                                )
                            }
                            super::calls::BoundLoweredCallArg::VariadicPack(args) => {
                                let packed = AstNode::ContainerLiteral {
                                    container_type: fol_parser::ast::ContainerType::Sequence,
                                    elements: args.iter().map(|arg| (*arg).clone()).collect(),
                                };
                                lower_expression_expected(
                                    typed_package,
                                    type_table,
                                    checked_type_map,
                                    current_identity,
                                    decl_index,
                                    cursor,
                                    source_unit_id,
                                    scope_id,
                                    expected,
                                    &packed,
                                )
                            }
                        }
                        .map(|value| value.local_id)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            );
            if let Some((borrow_local, instruction)) = deferred_receiver_borrow {
                cursor.push_instr(Some(borrow_local), instruction)?;
            }
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::Call {
                    callee,
                    args: lowered_args,
                    error_type,
                },
            )?;
            Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: error_type,
            })
        }
        AstNode::FieldAccess { object, field } => {
            if let Some(entry_value) = lower_entry_variant_access(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                object,
                field,
                expected_type,
            )? {
                return apply_expected_shell_wrap(type_table, decl_index, cursor, expected_type, entry_value);
            }
            if let Some(part) = lower_payload_part(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                node,
            )? {
                return apply_expected_shell_wrap(type_table, decl_index, cursor, expected_type, part);
            }
            if let Some((base, path, leaf_type)) = lower_multi_hop_read_place(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                node,
            )? {
                let result_local = cursor.allocate_local(leaf_type, None);
                cursor.push_instr(
                    Some(result_local),
                    LoweredInstrKind::ReadPlace { base, path },
                )?;
                return apply_expected_shell_wrap(
                    type_table,
                    decl_index,
                    cursor,
                    expected_type,
                    LoweredValue {
                        local_id: result_local,
                        type_id: leaf_type,
                        recoverable_error_type: None,
                    },
                );
            }
            let direct = match direct_local_identifier_value(typed_package, cursor, object) {
                Some(local) => Some(local),
                None => lower_observed_payload(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    object,
                )?,
            };
            let base = direct.map_or_else(
                || {
                    lower_expression(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        object,
                    )
                },
                Ok,
            )?;
            let Some(result_type) = field_access_type(type_table, decl_index, base.type_id, field)
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("field access '.{field}' does not map to a lowered record field"),
                ));
            };
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::FieldAccess {
                    base: base.local_id,
                    field: field.clone(),
                },
            )?;
            Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            })
        }
        AstNode::IndexAccess { container, index } => {
            if let Some((base, path, leaf_type)) = lower_multi_hop_read_place(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                node,
            )? {
                let result_local = cursor.allocate_local(leaf_type, None);
                cursor.push_instr(
                    Some(result_local),
                    LoweredInstrKind::ReadPlace { base, path },
                )?;
                return apply_expected_shell_wrap(
                    type_table,
                    decl_index,
                    cursor,
                    expected_type,
                    LoweredValue {
                        local_id: result_local,
                        type_id: leaf_type,
                        recoverable_error_type: None,
                    },
                );
            }
            // Index reads borrow their receiver in the backend. Preserve a
            // direct local here instead of manufacturing a transfer-oriented
            // LoadLocal, especially for maps that contain unique pointers.
            let lowered_container = direct_local_identifier_value(
                typed_package,
                cursor,
                container,
            )
            .map_or_else(
                || {
                    lower_expression(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        container,
                    )
                },
                Ok,
            )?;
            let expected_index_type =
                super::containers::index_key_type(type_table, lowered_container.type_id);
            // Map lookup also borrows its key. A direct unique-pointer key
            // therefore stays usable after the lookup.
            let lowered_index = direct_local_identifier_value(typed_package, cursor, index)
                .map_or_else(
                    || {
                        lower_expression_observed(
                            typed_package,
                            type_table,
                            checked_type_map,
                            current_identity,
                            decl_index,
                            cursor,
                            source_unit_id,
                            scope_id,
                            expected_index_type,
                            index,
                        )
                    },
                    Ok,
                )?;
            let Some(result_type) = index_access_type(type_table, lowered_container.type_id, index)
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "index access does not map to a lowered container element type",
                ));
            };
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::IndexAccess {
                    container: lowered_container.local_id,
                    index: lowered_index.local_id,
                },
            )?;
            Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            })
        }
        AstNode::When {
            expr,
            cases,
            default,
        } => lower_when_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expr,
            cases,
            default.as_deref(),
            expected_type,
        ),
        AstNode::Identifier { syntax_id, name } => {
            let syntax_id = syntax_id.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("identifier '{name}' does not retain a syntax id"),
                )
            })?;
            let Some(reference) =
                typed_package
                    .program
                    .resolved()
                    .reference_at(syntax_id, ReferenceKind::Identifier)
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("identifier '{name}' is missing from resolver output"),
                ));
            };
            let Some(symbol_id) = reference.resolved else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("identifier '{name}' does not resolve to a lowered symbol"),
                ));
            };
            if let Some(local) = cursor.routine.local_symbols.get(&symbol_id).copied() {
                let taken = super::payloads::taken_payload(
                    typed_package,
                    cursor,
                    Some(syntax_id),
                    local,
                )?;
                if let Some(taken) = taken {
                    return apply_expected_shell_wrap(
                        type_table,
                        decl_index,
                        cursor,
                        expected_type,
                        taken,
                    );
                }
            }
            let resolved_symbol = typed_package
                .program
                .resolved()
                .symbol(symbol_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("identifier '{name}' lost its resolved symbol"),
                    )
                })?;
            let result_type = reference_type_id(typed_package, reference.id).ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("identifier '{name}' does not retain a lowered reference type"),
                )
            })?;
            let result_type = checked_type_map.get(&result_type).copied().ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("identifier '{name}' does not retain a lowered reference type"),
                )
            })?;
            if let Some(constant) = typed_package.program.resolved().foreign_constant(symbol_id) {
                return cursor.lower_constant(
                    crate::control::LoweredOperand::Int(constant.value),
                    result_type,
                );
            }
            cursor.lower_identifier_reference(
                current_identity,
                decl_index,
                type_table,
                resolved_symbol,
                result_type,
            )
        }
        AstNode::QualifiedIdentifier { path } => {
            let syntax_id = path.syntax_id().ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified identifier '{}' does not retain a syntax id",
                        path.joined()
                    ),
                )
            })?;
            let Some(reference) =
                typed_package
                    .program
                    .resolved()
                    .reference_at(syntax_id, ReferenceKind::QualifiedIdentifier)
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified identifier '{}' is missing from resolver output",
                        path.joined()
                    ),
                ));
            };
            let Some(symbol_id) = reference.resolved else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified identifier '{}' does not resolve to a lowered symbol",
                        path.joined()
                    ),
                ));
            };
            let resolved_symbol = typed_package
                .program
                .resolved()
                .symbol(symbol_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "qualified identifier '{}' lost its resolved symbol",
                            path.joined()
                        ),
                    )
                })?;
            let last_segment = path.segments.last().map(String::as_str).unwrap_or("");
            if matches!(resolved_symbol.kind, SymbolKind::Type | SymbolKind::Alias)
                && fol_types::canonical_identifier_key(&resolved_symbol.name)
                    != fol_types::canonical_identifier_key(last_segment)
            {
                return lower_qualified_entry_unit_or_default(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    resolved_symbol,
                    path,
                    expected_type,
                );
            }
            let result_type = reference_type_id(typed_package, reference.id).ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified identifier '{}' does not retain a lowered reference type",
                        path.joined()
                    ),
                )
            })?;
            let result_type = checked_type_map.get(&result_type).copied().ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified identifier '{}' does not retain a lowered reference type",
                        path.joined()
                    ),
                )
            })?;
            // A C enumerator is its value, written where it is read.
            if let Some(constant) = typed_package.program.resolved().foreign_constant(symbol_id) {
                return cursor.lower_constant(
                    crate::control::LoweredOperand::Int(constant.value),
                    result_type,
                );
            }
            cursor.lower_identifier_reference(
                current_identity,
                decl_index,
                type_table,
                resolved_symbol,
                result_type,
            )
        }
        AstNode::Commented { node, .. } => lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type,
            node,
        ),
        AstNode::Invoke { callee, args } => lower_invoke_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            callee,
            args,
        ),
        AstNode::AnonymousFun {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            ..
        }
        | AstNode::AnonymousPro {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            ..
        } => lower_anonymous_routine(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            *syntax_id,
            node.promises(),
            captures,
            params,
            return_type.as_ref(),
            error_type.as_ref(),
            body,
            false,
        ),
        // Parsed surfaces that remain outside the shipped lowering contract.
        AstNode::TemplateCall { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "template call lowering is not yet implemented",
        )),
        AstNode::SliceAccess {
            container,
            start,
            end,
            ..
        } => {
            let lowered_container = direct_local_identifier_value(
                typed_package,
                cursor,
                container,
            )
            .map_or_else(
                || {
                    lower_expression(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        container,
                    )
                },
                Ok,
            )?;
            let lowered_start = if let Some(start) = start {
                lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    start,
                )?
            } else {
                let int_type =
                    literal_type_id(typed_package, checked_type_map, &Literal::Integer(0))
                        .ok_or_else(|| {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                "int type not found for slice default start bound",
                            )
                        })?;
                let zero_local = cursor.allocate_local(int_type, None);
                cursor.push_instr(
                    Some(zero_local),
                    LoweredInstrKind::Const(crate::control::LoweredOperand::Int(0)),
                )?;
                LoweredValue {
                    local_id: zero_local,
                    type_id: int_type,
                    recoverable_error_type: None,
                }
            };
            let lowered_end = if let Some(end) = end {
                lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    end,
                )?
            } else {
                let int_type =
                    literal_type_id(typed_package, checked_type_map, &Literal::Integer(0))
                        .ok_or_else(|| {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                "int type not found for slice default end bound",
                            )
                        })?;
                let len_local = cursor.allocate_local(int_type, None);
                cursor.push_instr(
                    Some(len_local),
                    LoweredInstrKind::LengthOf {
                        operand: lowered_container.local_id,
                    },
                )?;
                LoweredValue {
                    local_id: len_local,
                    type_id: int_type,
                    recoverable_error_type: None,
                }
            };
            let Some(result_type) = slice_access_type(type_table, lowered_container.type_id) else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "slice access does not map to a lowered container type",
                ));
            };
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::SliceAccess {
                    container: lowered_container.local_id,
                    start: lowered_start.local_id,
                    end: lowered_end.local_id,
                },
            )?;
            Ok(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: None,
            })
        }
        AstNode::Loop { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "loop lowering is not yet implemented",
        )),
        AstNode::Block { statements: _, .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "block expression lowering is not yet implemented",
        )),
        AstNode::ChannelAccess { channel, endpoint } => {
            lower_channel_access(
                typed_package,
                type_table,
                cursor,
                channel,
                endpoint.clone(),
                expected_type,
            )
        }
        AstNode::AsyncStage | AstNode::AwaitStage | AstNode::Spawn { .. } | AstNode::Select { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "a concurrency form reached expression lowering outside its supported pipe or statement position",
        )),
        AstNode::Rolling { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "rolling/comprehension expressions are not yet supported",
        )),
        AstNode::Range { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "range expressions are not yet supported",
        )),
        AstNode::Yield { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "yield expressions are not yet supported",
        )),
        AstNode::PatternAccess { container, .. } => {
            // `container[]` reads an inner place: a pointer pointee (deref) or an
            // `opt[T]`/`err[T]` payload (unwrap, panicking if absent).
            let container_is_pointer = container
                .syntax_id()
                .and_then(|id| typed_package.program.typed_node(id))
                .and_then(|node| node.inferred_type)
                .and_then(|checked| typed_package.program.type_table().get(checked))
                .is_some_and(|checked| {
                    matches!(checked, fol_typecheck::CheckedType::Pointer { .. })
                })
                || validate_lent_place_path(typed_package, type_table, decl_index, cursor, container)
                    .is_some_and(|(_, _, type_id)| {
                        let type_id = lent_type(type_table, type_id);
                        matches!(type_table.get(type_id), Some(LoweredType::Pointer { .. }))
                    });
            if container_is_pointer {
                lower_pointer_deref(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    container,
                )
            } else {
                lower_unwrap_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    container,
                )
            }
        }
        // Structural nodes consumed by parent lowering
        AstNode::NamedArgument { .. } | AstNode::Unpack { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "named arguments and unpacks should be consumed by call-site lowering",
        )),
        // Proof-only and logicals surface, rejected before lowering
        AstNode::Quantified { .. }
        | AstNode::Connective { .. }
        | AstNode::Pattern(_)
        | AstNode::Wildcard { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "propositions, constructor patterns, and '_' arguments are not lowered",
        )),
        // Statement nodes in expression position
        AstNode::Return { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "return statement should not appear in expression lowering",
        )),
        AstNode::Break => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "break statement should not appear in expression lowering",
        )),
        AstNode::Dfr { .. } | AstNode::Edf { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "dfr/edf statement should not appear in expression lowering",
        )),
        AstNode::Inquiry { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "inquiry clause should not appear in expression lowering",
        )),
        AstNode::FunDecl { name, .. } | AstNode::ProDecl { name, .. } => {
            Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                format!(
                    "the routine '{name}' is declared inside a routine body; declare it at the top level, or bind a routine without a name as in 'var {name} = fun[](...): ... = {{ ... }}'"
                ),
            ))
        }
        AstNode::TypeDecl { name, .. } | AstNode::AliasDecl { name, .. } => {
            Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                format!(
                    "the type '{name}' is declared inside a routine body; declare it at the top level"
                ),
            ))
        }
        // Declaration nodes should never appear in expression position
        AstNode::VarDecl { .. }
        | AstNode::DestructureDecl { .. }
        | AstNode::AsmDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::ThmDecl { .. }
        | AstNode::UseDecl { .. }
        | AstNode::DefDecl { .. }
        | AstNode::SegDecl { .. }
        | AstNode::StdDecl { .. }
        | AstNode::LabDecl { .. }
        | AstNode::Comment { .. }
        | AstNode::PipeOrHandler { .. }
        | AstNode::Program { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "declaration node should not appear in expression lowering",
        )),
    }?;
    apply_expected_shell_wrap(type_table, decl_index, cursor, expected_type, lowered)
}

pub(crate) fn borrow_operand(node: &AstNode) -> &AstNode {
    match node {
        AstNode::Commented { node, .. } => borrow_operand(node),
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&fol_parser::ast::OwnershipOption::Borrow) => borrow_operand(operand),
        other => other,
    }
}

fn is_literal_value(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => is_literal_value(node),
        AstNode::UnaryOp { operand, .. } => is_literal_value(operand),
        AstNode::BinaryOp { left, right, .. } => is_literal_value(left) && is_literal_value(right),
        AstNode::Literal(_) | AstNode::ContainerLiteral { .. } | AstNode::RecordInit { .. } => true,
        _ => false,
    }
}

/// The type behind a borrow, or the type itself.
pub(crate) fn lent_type(
    type_table: &crate::LoweredTypeTable,
    type_id: LoweredTypeId,
) -> LoweredTypeId {
    match type_table.get(type_id) {
        Some(LoweredType::Borrowed { inner, .. }) => *inner,
        _ => type_id,
    }
}

/// Lower `place[]` for a field read through it, which leaves the payload with
/// the shell or pointer that holds it.
#[allow(clippy::too_many_arguments)]
fn lower_observed_payload(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let AstNode::PatternAccess { container, .. } = borrow_operand(node) else {
        return Ok(None);
    };
    let borrow_of = |inner| {
        type_table.find(&LoweredType::Borrowed {
            inner,
            mutable: false,
        })
    };
    let Some((_, _, shell_type)) =
        validate_lent_place_path(typed_package, type_table, decl_index, cursor, container)
    else {
        return Ok(None);
    };
    let shell_type = lent_type(type_table, shell_type);
    let payload_type = match type_table.get(shell_type) {
        Some(
            LoweredType::Optional { inner }
            | LoweredType::Error { inner: Some(inner) }
            | LoweredType::Pointer { target: inner, .. },
        ) => *inner,
        _ => return Ok(None),
    };
    let through_pointer = matches!(
        type_table.get(shell_type),
        Some(LoweredType::Pointer { .. })
    );
    let observed_type = if through_pointer {
        Some(payload_type)
    } else {
        borrow_of(payload_type)
    };
    let (Some(shell_view), Some(type_id)) = (borrow_of(shell_type), observed_type) else {
        return Ok(None);
    };
    let Some((owner, path, _)) = lower_lent_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        container,
    )?
    else {
        return Ok(None);
    };
    let shell = cursor.allocate_local(shell_view, None);
    cursor.push_instr(
        Some(shell),
        LoweredInstrKind::ConstructBorrow {
            type_id: shell_view,
            owner,
            path,
            mutable: false,
        },
    )?;
    let kind = if through_pointer {
        LoweredInstrKind::DerefPointer {
            pointer: shell,
            consuming: false,
        }
    } else {
        LoweredInstrKind::UnwrapShell { operand: shell }
    };
    let payload = cursor.allocate_local(type_id, None);
    cursor.push_instr(Some(payload), kind)?;
    Ok(Some(LoweredValue {
        local_id: payload,
        type_id,
        recoverable_error_type: None,
    }))
}

enum RawPlaceStep<'a> {
    Field(String),
    Index(&'a AstNode),
    Key(&'a AstNode, LoweredTypeId),
    Payload,
}

/// Which steps a place path may take.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaceReach {
    /// Fields and the elements of arrays and vectors.
    Inline,
    /// Everything that a loan can point into.
    Lent,
}

type RawPlace<'a> = (LoweredValue, Vec<RawPlaceStep<'a>>, LoweredTypeId);

type LoweredPlace = (LoweredLocalId, Vec<crate::LoweredPlaceProj>, LoweredTypeId);

fn validate_local_place_path<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    node: &'a AstNode,
) -> Option<RawPlace<'a>> {
    let reach = PlaceReach::Inline;
    validate_place_path(typed_package, type_table, decl_index, cursor, reach, node)
}

fn validate_lent_place_path<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    node: &'a AstNode,
) -> Option<RawPlace<'a>> {
    let reach = PlaceReach::Lent;
    validate_place_path(typed_package, type_table, decl_index, cursor, reach, node)
}

/// Whether nothing on the way to a place forbids changes: a shared pointer, an
/// immutable loan or a sequence.
pub(crate) fn place_can_change(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    mut place: &AstNode,
) -> bool {
    while let AstNode::Commented { node: holder, .. }
    | AstNode::FieldAccess { object: holder, .. }
    | AstNode::IndexAccess {
        container: holder, ..
    }
    | AstNode::PatternAccess {
        container: holder, ..
    } = place
    {
        let mut shape =
            validate_lent_place_path(typed_package, type_table, decl_index, cursor, holder)
                .and_then(|(_, _, type_id)| type_table.get(type_id));
        while let Some(
            LoweredType::Owned { inner }
            | LoweredType::Borrowed {
                inner,
                mutable: true,
            },
        ) = shape
        {
            shape = type_table.get(*inner);
        }
        if matches!(
            shape,
            Some(
                LoweredType::Borrowed { .. }
                    | LoweredType::Pointer { shared: true, .. }
                    | LoweredType::Sequence { .. }
            )
        ) {
            return false;
        }
        place = holder;
    }
    true
}

fn validate_place_path<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &RoutineCursor<'_>,
    reach: PlaceReach,
    mut node: &'a AstNode,
) -> Option<RawPlace<'a>> {
    let mut raw_steps = Vec::new();
    loop {
        match node {
            AstNode::Commented { node: inner, .. } => node = inner,
            AstNode::FieldAccess { object, field } => {
                raw_steps.push(RawPlaceStep::Field(field.clone()));
                node = object;
            }
            AstNode::IndexAccess { container, index } => {
                raw_steps.push(RawPlaceStep::Index(index.as_ref()));
                node = container;
            }
            AstNode::PatternAccess { container, .. } if reach == PlaceReach::Lent => {
                raw_steps.push(RawPlaceStep::Payload);
                node = container;
            }
            _ => break,
        }
    }
    let owner = direct_local_identifier_value(typed_package, cursor, node)?;
    raw_steps.reverse();
    let mut shape = owner.type_id;
    for step in &mut raw_steps {
        while let Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) =
            type_table.get(shape)
        {
            shape = *inner;
        }
        shape = match step {
            RawPlaceStep::Field(field) => match type_table.get(shape)? {
                LoweredType::Named {
                    package, symbol, ..
                } => decl_index.record_field(package, *symbol, field)?,
                LoweredType::Record { .. } | LoweredType::ForeignRecord { .. } => {
                    field_access_type(type_table, decl_index, shape, field)?
                }
                _ => return None,
            },
            RawPlaceStep::Index(index) => match type_table.get(shape)? {
                LoweredType::Vector { element_type } | LoweredType::Array { element_type, .. } => {
                    *element_type
                }
                LoweredType::Sequence { element_type } if reach == PlaceReach::Lent => {
                    *element_type
                }
                LoweredType::Map {
                    key_type,
                    value_type,
                } if reach == PlaceReach::Lent => {
                    *step = RawPlaceStep::Key(index, *key_type);
                    *value_type
                }
                _ => return None,
            },
            RawPlaceStep::Payload => match type_table.get(shape)? {
                LoweredType::Pointer { target: inner, .. }
                | LoweredType::Optional { inner }
                | LoweredType::Error { inner: Some(inner) } => *inner,
                _ => return None,
            },
            RawPlaceStep::Key(..) => return None,
        };
    }
    Some((owner, raw_steps, shape))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_local_place_path(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<LoweredPlace>, LoweringError> {
    lower_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        PlaceReach::Inline,
        node,
    )
}

/// Lower a place for a loan or another look at it, which leaves it untouched.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_lent_place_path(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<LoweredPlace>, LoweringError> {
    lower_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        PlaceReach::Lent,
        node,
    )
}

#[allow(clippy::too_many_arguments)]
fn lower_place_path(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    reach: PlaceReach,
    node: &AstNode,
) -> Result<Option<LoweredPlace>, LoweringError> {
    let Some((owner, raw_steps, leaf_type)) =
        validate_place_path(typed_package, type_table, decl_index, cursor, reach, node)
    else {
        return Ok(None);
    };
    let int_type = checked_type_map
        .get(&typed_package.program.builtin_types().int)
        .copied();
    let mut path = Vec::with_capacity(raw_steps.len());
    for step in raw_steps {
        match step {
            RawPlaceStep::Field(field) => path.push(crate::LoweredPlaceProj::Field(field)),
            RawPlaceStep::Payload => path.push(crate::LoweredPlaceProj::Payload),
            RawPlaceStep::Index(index_node) => {
                let lowered_idx = lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    int_type,
                    index_node,
                )?;
                path.push(crate::LoweredPlaceProj::Index(lowered_idx.local_id));
            }
            RawPlaceStep::Key(key_node, key_type) => {
                let key = match direct_local_identifier_value(typed_package, cursor, key_node) {
                    Some(key) => key,
                    None => lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        Some(key_type),
                        key_node,
                    )?,
                };
                path.push(crate::LoweredPlaceProj::Key(key.local_id));
            }
        }
    }
    Ok(Some((owner.local_id, path, leaf_type)))
}

#[allow(clippy::too_many_arguments)]
fn lower_multi_hop_read_place(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<LoweredPlace>, LoweringError> {
    let Some((_, raw_steps, _)) =
        validate_local_place_path(typed_package, type_table, decl_index, cursor, node)
    else {
        return Ok(None);
    };
    if raw_steps.len() < 2 {
        return Ok(None);
    }
    lower_local_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        node,
    )
}

/// Moves the field that `node` names out of the payload which an arm of a
/// `when` looks at.
#[allow(clippy::too_many_arguments)]
fn lower_payload_part(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let mut root = node;
    while let AstNode::FieldAccess { object: inner, .. } | AstNode::Commented { node: inner, .. } =
        root
    {
        root = inner;
    }
    let symbol = root
        .syntax_id()
        .and_then(|id| {
            let resolved = typed_package.program.resolved();
            resolved.reference_at(id, ReferenceKind::Identifier)
        })
        .and_then(|reference| reference.resolved);
    let Some((symbol, view)) = symbol.and_then(|symbol| {
        let local = cursor.routine.local_symbols.get(&symbol)?;
        Some((symbol, *local))
    }) else {
        return Ok(None);
    };
    let Some(rest) = super::payloads::split_payload(typed_package, cursor, root.syntax_id(), view)?
    else {
        return Ok(None);
    };
    cursor.routine.local_symbols.insert(symbol, rest);
    let place = lower_local_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        node,
    );
    cursor.routine.local_symbols.insert(symbol, view);
    let Some((base, path, type_id)) = place? else {
        return Ok(None);
    };
    let local_id = cursor.allocate_local(type_id, None);
    cursor.push_instr(Some(local_id), LoweredInstrKind::ReadPlace { base, path })?;
    Ok(Some(LoweredValue {
        local_id,
        type_id,
        recoverable_error_type: None,
    }))
}

/// Reads the move-only entry that the binding or field `node` holds without
/// taking it, and names the type of the entry.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_entry_view(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<(LoweredValue, LoweredTypeId)>, LoweringError> {
    let Some((owner, steps, entry)) =
        validate_local_place_path(typed_package, type_table, decl_index, cursor, node)
    else {
        return Ok(None);
    };
    if !matches!(type_table.get(entry), Some(LoweredType::Entry { .. }))
        || !type_table.moves_on_transfer(entry)
        || cursor.routine.mutex_params.contains(&owner.local_id)
    {
        return Ok(None);
    }
    if steps.is_empty() {
        return Ok(Some((owner, entry)));
    }
    let Some(view_type) = type_table.find(&LoweredType::Borrowed {
        inner: entry,
        mutable: false,
    }) else {
        return Ok(None);
    };
    let Some((owner, path, _)) = lower_local_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        node,
    )?
    else {
        return Ok(None);
    };
    let view = cursor.allocate_local(view_type, None);
    cursor.push_instr(
        Some(view),
        LoweredInstrKind::ConstructBorrow {
            type_id: view_type,
            owner,
            path,
            mutable: false,
        },
    )?;
    let value = LoweredValue {
        local_id: view,
        type_id: view_type,
        recoverable_error_type: None,
    };
    Ok(Some((value, entry)))
}

/// Leaves the value of the place `object` where it is, for a callee without a
/// receiver, by dropping the read that began at `mark`.
pub(crate) fn leave_place(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    mark: (LoweredBlockId, usize),
    object: &AstNode,
) {
    let place = borrow_operand(object);
    if validate_lent_place_path(typed_package, type_table, decl_index, cursor, place).is_some() {
        cursor.discard_instructions_after(mark);
    }
}

type ReceiverArgument = (LoweredLocalId, Option<(LoweredLocalId, LoweredInstrKind)>);

/// Borrow a receiver place; delay mutable loans until after argument lowering.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_method_receiver(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    mark: (LoweredBlockId, usize),
    object: &AstNode,
    value: LoweredLocalId,
    parameter: Option<LoweredTypeId>,
) -> Result<ReceiverArgument, LoweringError> {
    let Some(type_id) = parameter else {
        return Ok((value, None));
    };
    let Some(LoweredType::Borrowed { mutable, .. }) = type_table.get(type_id) else {
        return Ok((value, None));
    };
    let type_id = lent_receiver_type(type_table, cursor, value, type_id, *mutable);
    let target = borrow_operand(object);
    let is_place =
        validate_lent_place_path(typed_package, type_table, decl_index, cursor, target).is_some();
    let (owner, path) = if is_place {
        cursor.discard_instructions_after(mark);
        let Some((owner, path, _)) = lower_lent_place_path(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            target,
        )?
        else {
            unreachable!("validated local place path disappeared")
        };
        (owner, path)
    } else {
        (value, Vec::new())
    };
    let local = cursor.allocate_local(type_id, None);
    let instruction = LoweredInstrKind::ConstructBorrow {
        type_id,
        owner,
        path,
        mutable: *mutable,
    };
    if *mutable {
        Ok((local, Some((local, instruction))))
    } else {
        cursor.push_instr(Some(local), instruction)?;
        Ok((local, None))
    }
}

/// The type of the loan of a receiver. A parameter that mentions a type
/// parameter of the callee is lent at the type of the receiver itself.
fn lent_receiver_type(
    type_table: &crate::LoweredTypeTable,
    cursor: &RoutineCursor<'_>,
    value: LoweredLocalId,
    parameter: LoweredTypeId,
    mutable: bool,
) -> LoweredTypeId {
    if !type_table.contains_generic_parameter(parameter) {
        return parameter;
    }
    let Some(object) = cursor
        .routine
        .locals
        .get(value)
        .and_then(|local| local.type_id)
    else {
        return parameter;
    };
    let inner = match type_table.get(object) {
        Some(LoweredType::Borrowed { inner, .. }) => *inner,
        _ => object,
    };
    type_table
        .find(&LoweredType::Borrowed { inner, mutable })
        .unwrap_or(parameter)
}

pub(crate) fn direct_local_identifier_value(
    typed_package: &fol_typecheck::TypedPackage,
    cursor: &RoutineCursor<'_>,
    node: &AstNode,
) -> Option<LoweredValue> {
    let mut node = node;
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner.as_ref();
    }
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = node
    else {
        return None;
    };
    let symbol = typed_package
        .program
        .resolved()
        .reference_at(*syntax_id, ReferenceKind::Identifier)?
        .resolved?;
    let local_id = cursor.routine.local_symbols.get(&symbol).copied()?;
    let type_id = cursor.routine.locals.get(local_id)?.type_id?;
    Some(LoweredValue {
        local_id,
        type_id,
        recoverable_error_type: None,
    })
}

/// Pre-intern the FULL internal signature (captures + params) of every
/// anonymous routine that declares captures. The expression's checked type is
/// the visible call signature only, so the internal leading-parameter
/// signature never reaches the lowered type table through checked-type
/// translation; `lower_anonymous_routine` then finds it here. Resolution
/// failures are skipped: only checker-approved programs reach lowering, and
/// the body-lowering pass reports its own precise errors.
pub(crate) fn pre_intern_anonymous_capture_signatures(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &mut crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
) {
    fn visit(
        typed_package: &fol_typecheck::TypedPackage,
        type_table: &mut crate::LoweredTypeTable,
        checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
        source_unit_id: SourceUnitId,
        node: &AstNode,
    ) {
        if let AstNode::AnonymousFun {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            ..
        }
        | AstNode::AnonymousPro {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            ..
        } = node
        {
            if !captures.is_empty() {
                let routine_scope_id = syntax_id
                    .and_then(|sid| typed_package.program.resolved().scope_for_syntax(sid));
                let mut lowered_params = Vec::with_capacity(captures.len() + params.len());
                let mut complete = true;
                for capture in captures {
                    let capture_type = routine_scope_id
                        .and_then(|scope_id| {
                            crate::decls::find_symbol_in_scope_or_descendants(
                                &typed_package.program,
                                source_unit_id,
                                scope_id,
                                SymbolKind::Capture,
                                &capture.name,
                            )
                        })
                        .and_then(|symbol| typed_package.program.typed_symbol(symbol))
                        .and_then(|symbol| symbol.declared_type)
                        .and_then(|checked| checked_type_map.get(&checked).copied());
                    match capture_type {
                        Some(type_id) => lowered_params.push(type_id),
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if complete {
                    for param in params {
                        match resolve_fol_type_to_lowered(
                            typed_package,
                            checked_type_map,
                            &param.param_type,
                        ) {
                            Ok(type_id) => lowered_params.push(type_id),
                            Err(_) => {
                                complete = false;
                                break;
                            }
                        }
                    }
                }
                let lowered_return_type = match return_type {
                    None | Some(FolType::None) => Ok(None),
                    Some(ty) => {
                        resolve_fol_type_to_lowered(typed_package, checked_type_map, ty).map(Some)
                    }
                };
                let lowered_error_type = match error_type {
                    None | Some(FolType::None) => Ok(None),
                    Some(ty) => {
                        resolve_fol_type_to_lowered(typed_package, checked_type_map, ty).map(Some)
                    }
                };
                if let (true, Ok(return_type), Ok(error_type)) =
                    (complete, lowered_return_type, lowered_error_type)
                {
                    type_table.intern(crate::LoweredType::Routine(crate::LoweredRoutineType {
                        params: lowered_params,
                        return_type,
                        error_type,
                    }));
                }
            }
        }
        for child in node.children() {
            visit(
                typed_package,
                type_table,
                checked_type_map,
                source_unit_id,
                child,
            );
        }
    }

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
        for item in source_unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
        {
            visit(
                typed_package,
                type_table,
                checked_type_map,
                SourceUnitId(source_unit_index),
                &item.node,
            );
        }
    }
}

fn resolve_fol_type_to_lowered(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    fol_type: &FolType,
) -> Result<LoweredTypeId, LoweringError> {
    let builtins = typed_package.program.builtin_types();
    let table = typed_package.program.type_table();
    // The declared width, not the default one. `find` rather than `intern`, because a width nothing was checked
    // against is not a type this program has.
    let checked_id = match fol_type {
        FolType::Int { size, signed } => {
            let width = fol_typecheck::int_width_of(size.as_ref(), *signed);
            table
                .find(&fol_typecheck::CheckedType::Builtin(
                    fol_typecheck::BuiltinType::Int(width),
                ))
                .unwrap_or(builtins.int)
        }
        FolType::Float { size } => {
            let width = fol_typecheck::float_width_of(size.as_ref());
            table
                .find(&fol_typecheck::CheckedType::Builtin(
                    fol_typecheck::BuiltinType::Float(width),
                ))
                .unwrap_or(builtins.float)
        }
        FolType::Bool => builtins.bool_,
        FolType::Char { encoding } => {
            let encoding = match encoding {
                fol_parser::ast::CharEncoding::Utf8 => fol_types::CharEncoding::Utf8,
                fol_parser::ast::CharEncoding::Utf16 => fol_types::CharEncoding::Utf16,
                fol_parser::ast::CharEncoding::Utf32 => fol_types::CharEncoding::Utf32,
            };
            table
                .find(&fol_typecheck::CheckedType::Builtin(
                    fol_typecheck::BuiltinType::Char(encoding),
                ))
                .unwrap_or(builtins.char_)
        }
        ty if ty.is_builtin_str() => builtins.str_,
        FolType::Never => builtins.never,
        FolType::Named { name, syntax_id } => {
            let syntax_id = syntax_id.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("type annotation '{name}' does not retain a syntax id"),
                )
            })?;
            let reference = typed_package
                .program
                .resolved()
                .references_at(syntax_id)
                // A qualified spelling inside a `Named` type -- what a
                // borrowed annotation carries -- is recorded under the
                // qualified kind by the resolver.
                .find(|r| {
                    matches!(
                        r.kind,
                        ReferenceKind::TypeName | ReferenceKind::QualifiedTypeName
                    )
                })
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("type annotation '{name}' is missing from resolver output"),
                    )
                })?;
            let symbol_id = reference.resolved.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("type annotation '{name}' does not resolve to a symbol"),
                )
            })?;
            let typed_symbol = typed_package
                .program
                .typed_symbol(symbol_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("type annotation '{name}' lost its typed symbol"),
                    )
                })?;
            // Through the `Declared` node, so a named record resolves to the
            // same lowered type here as everywhere else.
            return crate::types::declared_node_lowered_type(
                &typed_package.program,
                checked_type_map,
                symbol_id,
            )
            .or_else(|| {
                typed_symbol
                    .declared_type
                    .and_then(|id| checked_type_map.get(&id).copied())
            })
            .or_else(|| {
                crate::types::foreign_handle_lowered_type(
                    &typed_package.program,
                    checked_type_map,
                    symbol_id,
                )
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("type annotation '{name}' does not map to a lowered type"),
                )
            });
        }
        FolType::QualifiedNamed { path } => {
            let syntax_id = path.syntax_id().ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified type '{}' does not retain a syntax id",
                        path.joined()
                    ),
                )
            })?;
            let reference = typed_package
                .program
                .resolved()
                .reference_at(syntax_id, ReferenceKind::QualifiedTypeName)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!(
                            "qualified type '{}' is missing from resolver output",
                            path.joined()
                        ),
                    )
                })?;
            let symbol_id = reference.resolved.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified type '{}' does not resolve to a symbol",
                        path.joined()
                    ),
                )
            })?;
            let typed_symbol = typed_package
                .program
                .typed_symbol(symbol_id)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("qualified type '{}' lost its typed symbol", path.joined()),
                    )
                })?;
            // Through the `Declared` node, so a named record resolves to the
            // same lowered type here as everywhere else.
            return crate::types::declared_node_lowered_type(
                &typed_package.program,
                checked_type_map,
                symbol_id,
            )
            .or_else(|| {
                typed_symbol
                    .declared_type
                    .and_then(|id| checked_type_map.get(&id).copied())
            })
            .or_else(|| {
                crate::types::foreign_handle_lowered_type(
                    &typed_package.program,
                    checked_type_map,
                    symbol_id,
                )
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "qualified type '{}' does not map to a lowered type",
                        path.joined()
                    ),
                )
            });
        }
        // A loan: the checked table already holds the borrowed type the
        // signature was checked against, and it is found by what it lends.
        FolType::Borrowed { inner, mutable, .. } => {
            let inner = resolve_fol_type_to_lowered(typed_package, checked_type_map, inner)?;
            return checked_type_map
                .iter()
                .find(|(checked, _)| {
                    matches!(
                        table.get(**checked),
                        Some(fol_typecheck::CheckedType::Borrowed {
                            inner: lent,
                            mutable: lent_mutably,
                            ..
                        }) if checked_type_map.get(lent) == Some(&inner)
                            && *lent_mutably == *mutable
                    )
                })
                .map(|(_, lowered)| *lowered)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "a borrowed annotation in an anonymous routine does not map to a checked loan",
                    )
                });
        }
        // A vector, found the same way a loan is: by its element.
        FolType::Vector { element_type } => {
            let element =
                resolve_fol_type_to_lowered(typed_package, checked_type_map, element_type)?;
            return checked_type_map
                .iter()
                .find(|(checked, _)| {
                    matches!(
                        table.get(**checked),
                        Some(fol_typecheck::CheckedType::Vector { element_type: held })
                            if checked_type_map.get(held) == Some(&element)
                    )
                })
                .map(|(_, lowered)| *lowered)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "a vector annotation in an anonymous routine does not map to a checked vector",
                    )
                });
        }
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::Unsupported,
                "complex type annotation in anonymous routine is not yet supported",
            ));
        }
    };
    checked_type_map.get(&checked_id).copied().ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "type annotation does not map to a lowered type",
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_anonymous_routine(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    enclosing_scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    promises: BTreeSet<fol_parser::ast::Promise>,
    captures: &[fol_parser::ast::RoutineCapture],
    params: &[fol_parser::ast::Parameter],
    return_type: Option<&FolType>,
    error_type: Option<&FolType>,
    body: &[AstNode],
    spawn_position: bool,
) -> Result<LoweredValue, LoweringError> {
    // Resolve parameter types
    let routine_scope_id =
        syntax_id.and_then(|sid| typed_package.program.resolved().scope_for_syntax(sid));
    let mut capture_lowered_types = Vec::with_capacity(captures.len());
    for capture in captures {
        let scope_id = routine_scope_id.ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "anonymous routine capture does not retain a routine scope",
            )
        })?;
        let capture_symbol = crate::decls::find_symbol_in_scope_or_descendants(
            &typed_package.program,
            source_unit_id,
            scope_id,
            SymbolKind::Capture,
            &capture.name,
        )
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "capture '{}' does not retain a lowering symbol",
                    capture.name
                ),
            )
        })?;
        let capture_type = typed_package
            .program
            .typed_symbol(capture_symbol)
            .and_then(|symbol| symbol.declared_type)
            .and_then(|checked| checked_type_map.get(&checked).copied())
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("capture '{}' does not retain a lowered type", capture.name),
                )
            })?;
        capture_lowered_types.push((capture_symbol, capture_type, capture.name.clone()));
    }

    let mut param_lowered_types = Vec::with_capacity(captures.len() + params.len());
    param_lowered_types.extend(capture_lowered_types.iter().map(|(_, typ, _)| *typ));
    for param in params {
        param_lowered_types.push(resolve_fol_type_to_lowered(
            typed_package,
            checked_type_map,
            &param.param_type,
        )?);
    }

    // Resolve return and error types
    let lowered_return_type = match return_type {
        None | Some(FolType::None) => None,
        Some(ty) => Some(resolve_fol_type_to_lowered(
            typed_package,
            checked_type_map,
            ty,
        )?),
    };
    let lowered_error_type = match error_type {
        None | Some(FolType::None) => None,
        Some(ty) => Some(resolve_fol_type_to_lowered(
            typed_package,
            checked_type_map,
            ty,
        )?),
    };

    // Find the signature type in the lowered type table
    let signature_type = LoweredType::Routine(LoweredRoutineType {
        params: param_lowered_types.clone(),
        return_type: lowered_return_type,
        error_type: lowered_error_type,
    });
    let signature_type_id = type_table.find(&signature_type).ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "anonymous routine signature type is not present in the lowered type table",
        )
    })?;

    // Create anonymous routine
    let routine_id = crate::LoweredRoutineId(cursor.next_routine_index);
    cursor.next_routine_index += 1;
    let anon_name = format!("__anon_{}", routine_id.0);
    let mut anon_routine = LoweredRoutine::new(routine_id, &anon_name, crate::LoweredBlockId(0));
    anon_routine.source_unit_id = Some(source_unit_id);
    anon_routine.signature = Some(signature_type_id);
    anon_routine.promises = promises;
    anon_routine.declared_at = syntax_id
        .and_then(|id| typed_package.program.resolved().syntax_index().origin(id))
        .cloned();
    let entry_block = anon_routine.blocks.push(LoweredBlock {
        id: crate::LoweredBlockId(0),
        instructions: Vec::new(),
        terminator: None,
    });
    anon_routine.entry_block = entry_block;

    // Set up parameters
    let mut next_local_index = 0;
    for (capture_symbol, capture_type, capture_name) in &capture_lowered_types {
        let local_id = anon_routine.locals.push(LoweredLocal {
            id: crate::LoweredLocalId(next_local_index),
            type_id: Some(*capture_type),
            name: Some(capture_name.clone()),
        });
        anon_routine.local_symbols.insert(*capture_symbol, local_id);
        anon_routine.params.push(local_id);
        next_local_index += 1;
    }
    for (param, &param_type) in params
        .iter()
        .zip(param_lowered_types.iter().skip(captures.len()))
    {
        let local_id = anon_routine.locals.push(LoweredLocal {
            id: crate::LoweredLocalId(next_local_index),
            type_id: Some(param_type),
            name: Some(param.name.clone()),
        });
        if let Some(scope_id) = routine_scope_id {
            if let Some(param_symbol_id) = crate::decls::find_symbol_in_scope_or_descendants(
                &typed_package.program,
                source_unit_id,
                scope_id,
                SymbolKind::Parameter,
                &param.name,
            ) {
                anon_routine.local_symbols.insert(param_symbol_id, local_id);
            }
        }
        anon_routine.params.push(local_id);
        next_local_index += 1;
    }

    // Lower body into the anonymous routine
    let scope_id = routine_scope_id.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "anonymous routine does not retain a scope for body lowering",
        )
    })?;
    let mut anon_cursor = RoutineCursor::new(&mut anon_routine, entry_block);
    anon_cursor.next_routine_index = cursor.next_routine_index;
    anon_cursor.place = cursor.place.clone();
    anon_cursor.routine.body_result = super::body::lower_value_sequence(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        &mut anon_cursor,
        source_unit_id,
        scope_id,
        body,
    )?
    .map(|value| value.local_id);
    if !anon_cursor.current_block_terminated()? && lowered_return_type.is_none() {
        anon_cursor.terminate_current_block(crate::LoweredTerminator::Return { value: None })?;
    }
    cursor.next_routine_index = anon_cursor.next_routine_index;
    let nested_anon = std::mem::take(&mut anon_cursor.anonymous_routines);
    drop(anon_cursor);

    cursor.anonymous_routines.extend(nested_anon);
    cursor.anonymous_routines.push(anon_routine);

    if !spawn_position && !captures.is_empty() {
        // Value position: materialize the environment now and wrap the
        // internal routine into a closure value whose visible type excludes
        // the captures. Endpoint captures are typecheck-rejected here, so
        // every capture is a plain value materialization.
        let mut env_locals = Vec::with_capacity(captures.len());
        for (capture, (_, capture_type, capture_name)) in
            captures.iter().zip(capture_lowered_types.iter())
        {
            let outer_local = super::calls::resolve_capture_outer_local(
                typed_package,
                cursor,
                enclosing_scope_id,
                capture,
            )
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("closure capture '{capture_name}' does not retain an outer local"),
                )
            })?;
            let env_local = cursor.allocate_local(*capture_type, None);
            cursor.push_instr(
                Some(env_local),
                LoweredInstrKind::LoadLocal { local: outer_local },
            )?;
            env_locals.push(env_local);
        }
        // The visible call signature (captures excluded) is the checked type
        // of the anonymous expression, so its lowered translation is already
        // interned.
        let visible_type = type_table
            .find(&LoweredType::Routine(crate::LoweredRoutineType {
                params: param_lowered_types[captures.len()..].to_vec(),
                return_type: lowered_return_type,
                error_type: lowered_error_type,
            }))
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "anonymous closure did not retain its visible routine type",
                )
            })?;
        let result_local = cursor.allocate_local(visible_type, None);
        cursor.push_instr(
            Some(result_local),
            LoweredInstrKind::ClosureRef {
                routine: routine_id,
                env: env_locals,
            },
        )?;
        return Ok(LoweredValue {
            local_id: result_local,
            type_id: visible_type,
            recoverable_error_type: None,
        });
    }

    // Emit RoutineRef instruction in the current routine
    let result_local = cursor.allocate_local(signature_type_id, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::RoutineRef {
            routine: routine_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: signature_type_id,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_invoke_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    callee: &AstNode,
    args: &[AstNode],
) -> Result<LoweredValue, LoweringError> {
    lower_invoke(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        callee,
        args,
    )?
    .ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "invoke expression with void callee cannot be used as a value",
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_invoke(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    callee: &AstNode,
    args: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    let callee_value = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        callee,
    )?;

    // Extract the routine signature from the callee's type
    let callee_type = type_table.get(callee_value.type_id).ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "invoke callee does not retain a lowered type",
        )
    })?;
    let LoweredType::Routine(signature) = callee_type else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "invoke callee is not a routine type",
        ));
    };
    let signature = signature.clone();

    // Lower arguments with expected param types
    let mut lowered_args = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        let expected = signature.params.get(index).copied();
        let lowered = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected,
            arg,
        )?;
        lowered_args.push(lowered.local_id);
    }

    // Emit CallIndirect instruction
    let result_type = super::helpers::call_result_type(
        typed_package,
        checked_type_map,
        signature.return_type,
        signature.error_type,
    );
    match result_type {
        Some(result_type) => {
            let result_local = cursor.allocate_local(result_type, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::CallIndirect {
                    callee: callee_value.local_id,
                    args: lowered_args,
                    error_type: signature.error_type,
                },
            )?;
            Ok(Some(LoweredValue {
                local_id: result_local,
                type_id: result_type,
                recoverable_error_type: signature.error_type,
            }))
        }
        None => {
            cursor.push_instr(
                None,
                LoweredInstrKind::CallIndirect {
                    callee: callee_value.local_id,
                    args: lowered_args,
                    error_type: signature.error_type,
                },
            )?;
            Ok(None)
        }
    }
}

/// The type of the value that an operator reads, also through borrows.
pub(crate) fn read_type(
    type_table: &crate::LoweredTypeTable,
    mut type_id: LoweredTypeId,
) -> LoweredTypeId {
    while let Some(crate::LoweredType::Borrowed { inner, .. }) = type_table.get(type_id) {
        type_id = *inner;
    }
    type_id
}

fn binary_op_result_type(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    op: LoweredBinaryOp,
    left_type: LoweredTypeId,
    right_type: LoweredTypeId,
) -> Option<LoweredTypeId> {
    let left_type = read_type(type_table, left_type);
    let right_type = read_type(type_table, right_type);
    let is_str = |type_id: LoweredTypeId| {
        matches!(
            type_table.get(type_id),
            Some(crate::LoweredType::Builtin(crate::LoweredBuiltinType::Str))
        )
    };
    match op {
        // Concatenation absorbs single characters on either side, so the
        // result is a string whenever either operand is one.
        LoweredBinaryOp::Add if is_str(left_type) || is_str(right_type) => checked_type_map
            .get(&typed_package.program.builtin_types().str_)
            .copied(),
        LoweredBinaryOp::Add
        | LoweredBinaryOp::Sub
        | LoweredBinaryOp::Mul
        | LoweredBinaryOp::Div
        | LoweredBinaryOp::Mod
        | LoweredBinaryOp::Pow => Some(left_type),
        LoweredBinaryOp::Eq
        | LoweredBinaryOp::Ne
        | LoweredBinaryOp::Lt
        | LoweredBinaryOp::Le
        | LoweredBinaryOp::Gt
        | LoweredBinaryOp::Ge
        | LoweredBinaryOp::And
        | LoweredBinaryOp::Or
        | LoweredBinaryOp::Xor => checked_type_map
            .get(&typed_package.program.builtin_types().bool_)
            .copied(),
    }
}

#[allow(clippy::too_many_arguments)]
/// Lower `and`/`or` so the right operand only runs when it can still change the
/// answer: `false and f()` must not call `f`, and `true or g()` must not call
/// `g`. The result is a single local written on both paths.
#[allow(clippy::too_many_arguments)]
fn lower_short_circuit_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    is_and: bool,
    left: &AstNode,
    right: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let left_value = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        left,
    )?;

    let bool_type = checked_type_map
        .get(&typed_package.program.builtin_types().bool_)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "bol builtin type does not retain a lowering-owned type",
            )
        })?;
    let left_value =
        apply_expected_shell_wrap(type_table, decl_index, cursor, Some(bool_type), left_value)?;
    let result_local = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        None,
        LoweredInstrKind::StoreLocal {
            local: result_local,
            value: left_value.local_id,
        },
    )?;

    let right_block = cursor.create_block();
    let join_block = cursor.create_block();
    // `and` needs the right side only when the left was true; `or` only when it
    // was false. Everything else jumps straight to the join with the left value
    // already stored.
    let (then_block, else_block) = if is_and {
        (right_block, join_block)
    } else {
        (join_block, right_block)
    };
    cursor.terminate_current_block(crate::LoweredTerminator::Branch {
        condition: left_value.local_id,
        then_block,
        else_block,
    })?;

    cursor.switch_block(right_block)?;
    let right_value = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        right,
    )?;
    let right_value =
        apply_expected_shell_wrap(type_table, decl_index, cursor, Some(bool_type), right_value)?;
    if !cursor.current_block_terminated()? {
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: result_local,
                value: right_value.local_id,
            },
        )?;
        cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: join_block })?;
    }

    cursor.switch_block(join_block)?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: bool_type,
        recoverable_error_type: None,
    })
}

/// Whether `node` reads a variant off an entry type (`Status.OK`) rather than
/// naming a value that happens to be one. Pure resolution -- emits nothing.
pub(crate) fn is_entry_variant_access(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    node: &AstNode,
) -> bool {
    let AstNode::FieldAccess { object, field } = node else {
        return false;
    };
    crate::exprs::helpers::resolve_entry_variant_target(
        typed_package,
        type_table,
        current_identity,
        object,
        field,
        checked_type_map,
    )
    .ok()
    .flatten()
    .is_some()
}

/// The type of the value that a destination holds: what is inside an `opt`, an
/// `err` or an owned box, or else the destination itself.
pub(super) fn stored_value_type(
    type_table: &crate::LoweredTypeTable,
    expected: LoweredTypeId,
) -> LoweredTypeId {
    let inside_shell = match type_table.get(expected) {
        Some(
            crate::LoweredType::Optional { inner }
            | crate::LoweredType::Error { inner: Some(inner) },
        ) => *inner,
        _ => expected,
    };
    match type_table.get(inside_shell) {
        Some(crate::LoweredType::Owned { inner }) => *inner,
        _ => inside_shell,
    }
}

/// A literal operand, looking through comment wrappers.
fn is_literal_operand(node: &AstNode) -> bool {
    fol_typecheck::is_constant_operand(node)
}

#[allow(clippy::too_many_arguments)]
fn lower_binary_op(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    op: LoweredBinaryOp,
    left: &AstNode,
    right: &AstNode,
    expected_type: Option<LoweredTypeId>,
) -> Result<LoweredValue, LoweringError> {
    // A bare entry-variant read builds the entry, and only narrows to the value
    // it carries when something expects that value. Comparing against a plain
    // `int` is such an expectation, so the operand that is NOT a variant read
    // supplies it -- lowering the variant read second when it has to. A variant
    // read has no effects, so leading with the other operand reorders nothing
    // observable.
    let left_variant = is_entry_variant_access(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        left,
    );
    let right_variant = is_entry_variant_access(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        right,
    );
    // Typecheck shaped a literal operand from the other side, so lowering emits
    // it in that shape too.
    let literal_left = is_literal_operand(left);
    let is_comparison = matches!(
        op,
        LoweredBinaryOp::Eq
            | LoweredBinaryOp::Ne
            | LoweredBinaryOp::Lt
            | LoweredBinaryOp::Le
            | LoweredBinaryOp::Gt
            | LoweredBinaryOp::Ge
    );
    let mut view_entry = |node: &AstNode, is_variant: bool| {
        if !is_comparison || is_variant {
            return Ok(None);
        }
        lower_entry_view(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            node,
        )
    };
    let views = (
        view_entry(left, left_variant)?,
        view_entry(right, right_variant)?,
    );
    let direct_non_mutex = |node: &AstNode| -> Option<LoweredValue> {
        direct_local_identifier_value(typed_package, cursor, node)
            .filter(|val| !cursor.routine.mutex_params.contains(&val.local_id))
    };
    let is_str_type = |ty: LoweredTypeId| -> bool {
        match type_table.get(ty) {
            Some(crate::LoweredType::Builtin(crate::LoweredBuiltinType::Str)) => true,
            Some(crate::LoweredType::Borrowed { inner, .. }) => matches!(
                type_table.get(*inner),
                Some(crate::LoweredType::Builtin(crate::LoweredBuiltinType::Str))
            ),
            _ => false,
        }
    };
    let stored_type = expected_type.map(|expected| stored_value_type(type_table, expected));
    let destination = stored_type.filter(|expected| {
        use crate::LoweredBuiltinType as Builtin;
        matches!(
            op,
            LoweredBinaryOp::Add
                | LoweredBinaryOp::Sub
                | LoweredBinaryOp::Mul
                | LoweredBinaryOp::Div
                | LoweredBinaryOp::Mod
                | LoweredBinaryOp::Pow
        ) && matches!(
            type_table.get(*expected),
            Some(crate::LoweredType::Builtin(
                Builtin::Int(_) | Builtin::Float(_) | Builtin::Str
            ))
        )
    });
    // A lent number is read before the other operand can change it.
    let settle = |cursor: &mut RoutineCursor<'_>, value: LoweredValue| {
        if fol_typecheck::only_reads(right) {
            return Ok(value);
        }
        super::flow::read_lent_number(type_table, decl_index, cursor, value)
    };
    let (left_val, right_val) = if views.0.is_some() || views.1.is_some() {
        let expected = views.0.or(views.1).map(|(_, entry)| entry);
        let mut viewed = |view: Option<(LoweredValue, LoweredTypeId)>, node: &AstNode| match view {
            Some((value, _)) => Ok(value),
            None => lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                expected,
                node,
            ),
        };
        (viewed(views.0, left)?, viewed(views.1, right)?)
    } else if literal_left && is_literal_operand(right) {
        let mut lower_constant = |node: &AstNode| {
            lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                destination,
                node,
            )
        };
        (lower_constant(left)?, lower_constant(right)?)
    } else if is_comparison
        && !left_variant
        && !right_variant
        && !literal_left
        && !is_literal_operand(right)
    {
        if let (Some(l), Some(r)) = (direct_non_mutex(left), direct_non_mutex(right)) {
            (l, r)
        } else if let Some(r) = direct_non_mutex(right) {
            let left_val = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
            )?;
            (left_val, r)
        } else {
            let left_val = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
            )?;
            let left_val = settle(cursor, left_val)?;
            let right_val = lower_expression_expected(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                None,
                right,
            )?;
            (left_val, right_val)
        }
    } else if op == LoweredBinaryOp::Add
        && !left_variant
        && !right_variant
        && !literal_left
        && !is_literal_operand(right)
        && direct_non_mutex(right).is_some_and(|r| is_str_type(r.type_id))
    {
        let r = direct_non_mutex(right).expect("str rhs checked above");
        let left_val = lower_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            left,
        )?;
        (left_val, r)
    } else if (left_variant && !right_variant) || literal_left {
        let right_val = if is_comparison && !right_variant {
            if let Some(r) = direct_non_mutex(right) {
                r
            } else {
                lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    right,
                )?
            }
        } else {
            lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                right,
            )?
        };
        let left_val = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            Some(read_type(type_table, right_val.type_id)),
            left,
        )?;
        (left_val, right_val)
    } else {
        let left_val = if is_comparison && !left_variant && is_literal_operand(right) {
            if let Some(l) = direct_non_mutex(left) {
                l
            } else {
                lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    left,
                )?
            }
        } else {
            lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                left,
            )?
        };
        let left_val = settle(cursor, left_val)?;
        let expected = ((right_variant && !left_variant) || is_literal_operand(right))
            .then_some(read_type(type_table, left_val.type_id));
        let right_val = lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected,
            right,
        )?;
        (left_val, right_val)
    };
    let result_type = binary_op_result_type(
        typed_package,
        type_table,
        checked_type_map,
        op,
        left_val.type_id,
        right_val.type_id,
    )
    .ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "binary operator result type could not be resolved in the lowered type table",
        )
    })?;
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::BinaryOp {
            op,
            left: left_val.local_id,
            right: right_val.local_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_unary_op(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    op: LoweredUnaryOp,
    expected_type: Option<LoweredTypeId>,
    operand: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    // The width reaches the literal through here. `-1` is unary minus over a
    // bare `1`, which defaults to `int` on its own, so without this the
    // operand is lowered 64 bits wide and no negative sized-int literal
    // survives to the backend.
    let operand_val = lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        match op {
            LoweredUnaryOp::Neg => {
                expected_type.map(|expected| stored_value_type(type_table, expected))
            }
            LoweredUnaryOp::Not => None,
        },
        operand,
    )?;
    // A negated number literal is one constant, as typecheck read it: storing
    // the bare `128` of `-128` in an `i8` local first would not compile.
    let mut literal = operand;
    while let AstNode::Commented { node, .. } = literal {
        literal = node;
    }
    if matches!(op, LoweredUnaryOp::Neg)
        && matches!(
            literal,
            AstNode::Literal(Literal::Integer(_) | Literal::Float(_))
        )
        && cursor.negate_last_constant(operand_val.local_id)
    {
        return Ok(operand_val);
    }
    let result_type = match op {
        LoweredUnaryOp::Neg => read_type(type_table, operand_val.type_id),
        LoweredUnaryOp::Not => checked_type_map
            .get(&typed_package.program.builtin_types().bool_)
            .copied()
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "boolean result type could not be resolved in the lowered type table",
                )
            })?,
    };
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::UnaryOp {
            op,
            operand: operand_val.local_id,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_weak_op(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    operand: &AstNode,
    is_upgrade: bool,
) -> Result<LoweredValue, LoweringError> {
    let pointer = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        operand,
    )?;
    let result_type = expected_type.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "a managed pointer operation ('[weak]'/'[upg]') needs an expected type; annotate the binding, e.g. 'var w: ptr[weak, T] = [weak]s'",
        )
    })?;
    let result_local = cursor.allocate_local(result_type, None);
    let instruction = if is_upgrade {
        LoweredInstrKind::WeakUpgrade {
            type_id: result_type,
            pointer: pointer.local_id,
        }
    } else {
        LoweredInstrKind::WeakDowngrade {
            type_id: result_type,
            pointer: pointer.local_id,
        }
    };
    cursor.push_instr(Some(result_local), instruction)?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_clone_op(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    operand: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    // Resolve the operand's binding PLACE and its lowered type without emitting
    // instructions. A custom clone override only applies to a named place; for
    // temporaries (no place) the structural clone is used.
    let place =
        direct_local_identifier_value(typed_package, cursor, operand).map(|value| LoweredValue {
            type_id: lent_type(type_table, value.type_id),
            ..value
        });
    let custom_clone = place.as_ref().and_then(|value| {
        super::calls::try_resolve_receiver_method(
            typed_package,
            checked_type_map,
            type_table,
            current_identity,
            decl_index,
            "clone",
            value.type_id,
        )
    });

    let Some((callee_identity, callee)) = custom_clone else {
        if let Some(value) = place.filter(|value| type_table.moves_on_transfer(value.type_id)) {
            let result_local = cursor.allocate_local(value.type_id, None);
            cursor.push_instr(
                Some(result_local),
                LoweredInstrKind::CloneLocal {
                    local: value.local_id,
                },
            )?;
            return Ok(LoweredValue {
                local_id: result_local,
                ..value
            });
        }
        // No custom clone override — emit the structural clone the expected-type
        // coercion produces, identical to the generic ownership-op path. The
        // operand has not been lowered yet, so this lowers it exactly once.
        return lower_expression_observed_inner(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            expected_type,
            operand,
        );
    };
    let place = place.expect("custom clone requires a resolvable operand place");

    // Dispatch to `fun (T[bor])clone(): T`: shared-borrow the operand's place
    // (the source stays usable, matching `[cln]` semantics) and call the
    // override. Mirrors the auto-borrow receiver method-call path.
    let param_types = decl_index
        .routine_param_types(&callee_identity, callee)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "custom clone 'clone' does not retain lowered parameter types".to_string(),
            )
        })?
        .to_vec();
    let borrow_type = *param_types.first().ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "custom clone 'clone' does not declare a receiver parameter".to_string(),
        )
    })?;
    let borrow_local = cursor.allocate_local(borrow_type, None);
    cursor.push_instr(
        Some(borrow_local),
        LoweredInstrKind::ConstructBorrow {
            type_id: borrow_type,
            owner: place.local_id,
            path: Vec::new(),
            mutable: false,
        },
    )?;
    let result_type = expected_type.unwrap_or(place.type_id);
    let result_local = cursor.allocate_local(result_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::Call {
            callee,
            args: vec![borrow_local],
            error_type: None,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: result_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_finalize_op(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    operand: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let value = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        operand,
    )?;
    cursor.routine.released.insert(value.local_id);
    cursor.push_instr(
        None,
        LoweredInstrKind::DropLocal {
            local: value.local_id,
        },
    )?;
    // `[fin]value` yields nothing usable; the value is returned only so the
    // statement position has a well-formed (and immediately discarded) result.
    Ok(value)
}

#[allow(clippy::too_many_arguments)]
fn lower_pointer_address(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expected_type: Option<LoweredTypeId>,
    operand: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let value = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        operand,
    )?;
    let pointer_type = expected_type
        .map(|type_id| match type_table.get(type_id) {
            Some(LoweredType::Optional { inner } | LoweredType::Error { inner: Some(inner) }) => {
                *inner
            }
            _ => type_id,
        })
        .filter(|type_id| matches!(type_table.get(*type_id), Some(LoweredType::Pointer { .. })))
        .or_else(|| {
            type_table.find(&LoweredType::Pointer {
                target: value.type_id,
                shared: false,
                weak: false,
                sync: false,
                raw: false,
                mutable: false,
            })
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "address-of expression does not retain a lowered pointer type",
            )
        })?;
    let shared = matches!(
        type_table.get(pointer_type),
        Some(LoweredType::Pointer { shared: true, .. })
    );
    let result_local = cursor.allocate_local(pointer_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ConstructPointer {
            type_id: pointer_type,
            value: value.local_id,
            shared,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: pointer_type,
        recoverable_error_type: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_pointer_deref(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    operand: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    let place = direct_local_identifier_value(typed_package, cursor, operand);
    let taken = match place {
        Some(place) => super::payloads::taken_payload(
            typed_package,
            cursor,
            operand.syntax_id(),
            place.local_id,
        )?,
        None => None,
    };
    let viewed = match place {
        Some(_) => None,
        None => lower_pointer_view(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            operand,
        )?,
    };
    let pointer = taken.or(place).or(viewed).map_or_else(
        || {
            lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                operand,
            )
        },
        Ok,
    )?;
    let mut pointer_type = pointer.type_id;
    while let Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) =
        type_table.get(pointer_type)
    {
        pointer_type = *inner;
    }
    let target = match type_table.get(pointer_type) {
        Some(LoweredType::Pointer { target, .. }) => *target,
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "dereference lowering requires a pointer operand",
            ))
        }
    };
    let lent = matches!(
        type_table.get(pointer.type_id),
        Some(LoweredType::Borrowed { .. })
    );
    let consuming = !lent
        && pointee_moves(
            typed_package,
            type_table,
            checked_type_map,
            pointer_type,
            target,
        );
    let result_local = cursor.allocate_local(target, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::DerefPointer {
            pointer: pointer.local_id,
            consuming,
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: target,
        recoverable_error_type: None,
    })
}

/// Whether reading the `target` of a pointer takes it out of there.
fn pointee_moves(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    pointer_type: LoweredTypeId,
    target: LoweredTypeId,
) -> bool {
    // Nominal lowered types intentionally preserve their declaration identity
    // rather than expanding their fields, so LoweredTypeTable alone cannot
    // always tell whether a pointee contains unique ownership. Recover the
    // compiler-owned checked classification for this exact pointer type.
    checked_type_map
        .iter()
        .filter(|(_, lowered)| **lowered == pointer_type)
        .filter_map(
            |(checked, _)| match typed_package.program.type_table().get(*checked) {
                Some(fol_typecheck::CheckedType::Pointer {
                    target,
                    shared: false,
                    weak: false,
                    ..
                }) => Some(fol_typecheck::exprs::bindings::ownership_moves_on_transfer(
                    &typed_package.program,
                    *target,
                )),
                _ => None,
            },
        )
        .any(|moves| moves)
        || type_table.moves_on_transfer(target)
}

/// Lower a pointer inside another place as a loan, when what it points to is
/// copied out and the pointer stays.
#[allow(clippy::too_many_arguments)]
fn lower_pointer_view(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    operand: &AstNode,
) -> Result<Option<LoweredValue>, LoweringError> {
    let Some((_, _, pointer_type)) =
        validate_lent_place_path(typed_package, type_table, decl_index, cursor, operand)
    else {
        return Ok(None);
    };
    let Some(LoweredType::Pointer { target, .. }) = type_table.get(pointer_type) else {
        return Ok(None);
    };
    let view_type = type_table.find(&LoweredType::Borrowed {
        inner: pointer_type,
        mutable: false,
    });
    let (Some(type_id), false) = (
        view_type,
        pointee_moves(
            typed_package,
            type_table,
            checked_type_map,
            pointer_type,
            *target,
        ),
    ) else {
        return Ok(None);
    };
    let Some((owner, path, _)) = lower_lent_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        operand,
    )?
    else {
        return Ok(None);
    };
    let local_id = cursor.allocate_local(type_id, None);
    cursor.push_instr(
        Some(local_id),
        LoweredInstrKind::ConstructBorrow {
            type_id,
            owner,
            path,
            mutable: false,
        },
    )?;
    Ok(Some(LoweredValue {
        local_id,
        type_id,
        recoverable_error_type: None,
    }))
}

fn resolve_entry_variant_for_symbol<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &'a WorkspaceDeclIndex,
    resolved_symbol: &fol_resolver::ResolvedSymbol,
    variant_name: &str,
) -> Option<&'a super::cursor::EntryVariantLowering> {
    let resolved_symbol = super::helpers::aliased_type_symbol(typed_package, resolved_symbol.id)
        .unwrap_or(resolved_symbol);
    let (mut owning_identity, mut owning_symbol_id) = super::cursor::canonical_symbol_key(
        current_identity,
        resolved_symbol.mounted_from.as_ref(),
        resolved_symbol.id,
    );
    if let Some(found) = decl_index.entry_variant(&owning_identity, owning_symbol_id, variant_name)
    {
        return Some(found);
    }
    // Resolve type aliases to their underlying declared entry symbol.
    let declared = typed_package
        .program
        .typed_symbol(resolved_symbol.id)
        .and_then(|s| s.declared_type)?;
    let mut lowered = checked_type_map.get(&declared).copied()?;
    for _ in 0..8 {
        if let Some(LoweredType::Named {
            package, symbol, ..
        }) = type_table.get(lowered)
        {
            owning_identity = package.clone();
            owning_symbol_id = *symbol;
            if let Some(found) =
                decl_index.entry_variant(&owning_identity, owning_symbol_id, variant_name)
            {
                return Some(found);
            }
            if let Some(alias_target) = decl_index.alias_target(&owning_identity, owning_symbol_id)
            {
                lowered = alias_target;
                continue;
            }
        }
        break;
    }
    None
}

fn resolve_instantiated_entry_variant(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    syntax_id: fol_parser::ast::SyntaxNodeId,
    variant_name: &str,
    display_path: &str,
) -> Result<(LoweredTypeId, LoweredTypeId), LoweringError> {
    let missing = || {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("entry constructor '{display_path}' does not retain lowered variant metadata"),
        )
    };
    let entry_checked = typed_package
        .program
        .typed_node(syntax_id)
        .and_then(|node| node.inferred_type)
        .ok_or_else(missing)?;
    let entry_type_id = checked_type_map
        .get(&entry_checked)
        .copied()
        .ok_or_else(missing)?;
    let apparent_checked = typed_package
        .program
        .apparent_type_override(entry_checked)
        .unwrap_or(entry_checked);
    let Some(fol_typecheck::CheckedType::Entry { variants }) =
        typed_package.program.type_table().get(apparent_checked)
    else {
        return Err(missing());
    };
    let payload_opt = variants.get(variant_name).copied().ok_or_else(missing)?;
    let payload_checked = payload_opt.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("unit entry variant '{display_path}' cannot be constructed with arguments"),
        )
    })?;
    let payload_type = checked_type_map
        .get(&payload_checked)
        .copied()
        .ok_or_else(missing)?;
    Ok((entry_type_id, payload_type))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn try_lower_qualified_entry_constructor(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    path: &fol_parser::ast::QualifiedPath,
    args: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    let Some(syntax_id) = path.syntax_id() else {
        return Ok(None);
    };
    let Some(reference) = typed_package
        .program
        .resolved()
        .reference_at(syntax_id, ReferenceKind::QualifiedFunctionCall)
    else {
        return Ok(None);
    };
    let Some(symbol_id) = reference.resolved else {
        return Ok(None);
    };
    let Some(resolved_symbol) = typed_package.program.resolved().symbol(symbol_id) else {
        return Ok(None);
    };
    if !matches!(resolved_symbol.kind, SymbolKind::Type | SymbolKind::Alias) {
        return Ok(None);
    }
    let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
    let (entry_type_id, payload_type) = if let Some(entry_variant) =
        resolve_entry_variant_for_symbol(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            resolved_symbol,
            variant_name,
        ) {
        let payload_type = entry_variant.payload_type.ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!(
                    "unit entry variant '{}' cannot be constructed with arguments",
                    path.joined()
                ),
            )
        })?;
        (entry_variant.type_id, payload_type)
    } else {
        resolve_instantiated_entry_variant(
            typed_package,
            checked_type_map,
            syntax_id,
            variant_name,
            &path.joined(),
        )?
    };
    let [arg] = args else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "entry constructor '{}' expects 1 payload argument, got {}",
                path.joined(),
                args.len()
            ),
        ));
    };
    let lowered_payload = lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        Some(payload_type),
        arg,
    )?;
    let result_local = cursor.allocate_local(entry_type_id, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::ConstructEntry {
            type_id: entry_type_id,
            variant: variant_name.to_string(),
            payload: Some(lowered_payload.local_id),
        },
    )?;
    Ok(Some(LoweredValue {
        local_id: result_local,
        type_id: entry_type_id,
        recoverable_error_type: None,
    }))
}

/// The instance of a generic entry type that a variant without payload builds.
fn instantiated_unit_variant(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    path: &fol_parser::ast::QualifiedPath,
) -> Option<LoweredTypeId> {
    let program = &typed_package.program;
    let checked = program.typed_node(path.syntax_id()?)?.inferred_type?;
    let Some(fol_typecheck::CheckedType::Declared { args, .. }) = program.type_table().get(checked)
    else {
        return None;
    };
    if args.is_empty() {
        return None;
    }
    let apparent = program.apparent_type_override(checked)?;
    let Some(fol_typecheck::CheckedType::Entry { variants }) = program.type_table().get(apparent)
    else {
        return None;
    };
    match variants.get(path.segments.last()?) {
        Some(None) => checked_type_map.get(&checked).copied(),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_qualified_entry_unit_or_default(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    resolved_symbol: &fol_resolver::ResolvedSymbol,
    path: &fol_parser::ast::QualifiedPath,
    expected_type: Option<LoweredTypeId>,
) -> Result<LoweredValue, LoweringError> {
    let variant_name = path.segments.last().map(String::as_str).unwrap_or("");
    if let Some(type_id) = instantiated_unit_variant(typed_package, checked_type_map, path) {
        let local_id = cursor.allocate_local(type_id, None);
        cursor.push_instr(
            Some(local_id),
            LoweredInstrKind::ConstructEntry {
                type_id,
                variant: variant_name.to_string(),
                payload: None,
            },
        )?;
        return Ok(LoweredValue {
            local_id,
            type_id,
            recoverable_error_type: None,
        });
    }
    let entry_variant = resolve_entry_variant_for_symbol(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        resolved_symbol,
        variant_name,
    )
    .ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "entry variant '{}' does not retain lowered variant metadata",
                path.joined()
            ),
        )
    })?;
    let construct_entry = if entry_variant.payload_type.is_none() {
        true
    } else {
        let stored = expected_type.map(|expected| stored_value_type(type_table, expected));
        match stored {
            Some(expected)
                if decl_index.resolve_named(type_table, expected)
                    == decl_index.resolve_named(type_table, entry_variant.type_id) =>
            {
                true
            }
            None => true,
            Some(expected) => type_table.contains_generic_parameter(expected),
        }
    };
    if construct_entry {
        let payload = match (&entry_variant.payload_type, &entry_variant.default) {
            (Some(payload_type), Some(default)) => Some(
                lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    Some(*payload_type),
                    default,
                )?
                .local_id,
            ),
            (Some(_), None) => {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    format!(
                        "entry construction for variant '{}' requires a payload argument",
                        path.joined()
                    ),
                ))
            }
            (None, _) => None,
        };
        let result_local = cursor.allocate_local(entry_variant.type_id, None);
        cursor.push_instr(
            Some(result_local),
            LoweredInstrKind::ConstructEntry {
                type_id: entry_variant.type_id,
                variant: variant_name.to_string(),
                payload,
            },
        )?;
        return Ok(LoweredValue {
            local_id: result_local,
            type_id: entry_variant.type_id,
            recoverable_error_type: None,
        });
    }
    let Some(payload_type) = entry_variant.payload_type else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!(
                "entry variant '{}' has no payload to coerce to expected type",
                path.joined()
            ),
        ));
    };
    let Some(default) = entry_variant.default.as_ref() else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            format!(
                "entry variant '{}' has no default payload expression",
                path.joined()
            ),
        ));
    };
    lower_expression_expected(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        Some(payload_type),
        default,
    )
}

fn is_string_literal_concat_tree(root: &AstNode) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            AstNode::Commented { node, .. } => stack.push(node.as_ref()),
            AstNode::Literal(Literal::String(_)) => {}
            AstNode::BinaryOp {
                op: fol_parser::ast::BinaryOperator::Add,
                left,
                right,
            } => {
                stack.push(right.as_ref());
                stack.push(left.as_ref());
            }
            _ => return false,
        }
    }
    true
}

fn collect_string_literal_concat(root: &AstNode, out: &mut String) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node {
            AstNode::Commented { node, .. } => stack.push(node.as_ref()),
            AstNode::Literal(Literal::String(value)) => out.push_str(value),
            AstNode::BinaryOp {
                op: fol_parser::ast::BinaryOperator::Add,
                left,
                right,
            } => {
                stack.push(right.as_ref());
                stack.push(left.as_ref());
            }
            _ => unreachable!("verified string literal concat tree"),
        }
    }
}
