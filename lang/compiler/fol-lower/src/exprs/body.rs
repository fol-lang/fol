use super::bindings::lower_local_binding;
use super::calls::{
    lower_keyword_intrinsic_statement, lower_spawn_call, lower_statement_free_call,
    resolve_method_target,
};
use super::cursor::{DeferScopeKind, LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use super::expressions::{
    direct_local_identifier_value, lower_channel_send, lower_expression, lower_expression_expected,
    lower_invoke, lower_method_receiver,
};
use super::flow::{lower_loop_statement, lower_when_statement, when_always_terminates};
use crate::{ids::LoweredTypeId, LoweredPackage, LoweredRoutine, LoweringError, LoweringErrorKind};
use fol_intrinsics::{select_intrinsic, IntrinsicSurface};
use fol_parser::ast::{AstNode, BinaryOperator, ChannelEndpoint};
use fol_resolver::{PackageIdentity, ReferenceKind, ScopeId, SourceUnitId, SymbolKind};
use std::collections::BTreeMap;

pub(crate) fn lower_routine_bodies(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    lowered_package: &mut LoweredPackage,
    next_routine_index: &mut usize,
) -> Result<(), Vec<LoweringError>> {
    let mut errors = Vec::new();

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
            // Collect routine bodies to lower. Most come from top-level
            // routine decls, but standard default bodies are nested inside
            // `std` decls and need the same treatment so method resolution
            // can reach their bodies at call sites.
            let member_iter: Vec<&AstNode> = if let AstNode::StdDecl { body, .. } = &item.node {
                body.iter().collect()
            } else {
                vec![&item.node]
            };
            for member in member_iter {
                let (name, syntax_id, body) = match member {
                    AstNode::FunDecl {
                        name,
                        syntax_id,
                        body,
                        ..
                    }
                    | AstNode::ProDecl {
                        name,
                        syntax_id,
                        body,
                        ..
                    } => (name.as_str(), *syntax_id, body.as_slice()),
                    AstNode::AsmDecl {
                        name,
                        syntax_id,
                        fallback: Some(body),
                        ..
                    } => (name.as_str(), *syntax_id, body.as_slice()),
                    AstNode::AsmDecl { fallback: None, .. } => continue,
                    AstNode::Commented { node, .. } => match node.as_ref() {
                        AstNode::FunDecl {
                            name,
                            syntax_id,
                            body,
                            ..
                        }
                        | AstNode::ProDecl {
                            name,
                            syntax_id,
                            body,
                            ..
                        } => (name.as_str(), *syntax_id, body.as_slice()),
                        _ => continue,
                    },
                    _ => continue,
                };
                if body.is_empty() {
                    // Signature-only members (e.g., bare protocol standard
                    // requirements with no default body) have nothing to
                    // lower into a routine body.
                    continue;
                }
                let Some(symbol_id) = crate::decls::find_routine_symbol_for_item(
                    &typed_package.program,
                    source_unit_id,
                    name,
                    syntax_id,
                ) else {
                    errors.push(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("routine '{name}' does not retain a local lowering symbol"),
                    ));
                    continue;
                };
                let Some(scope_id) = syntax_id.and_then(|syntax_id| {
                    typed_package.program.resolved().scope_for_syntax(syntax_id)
                }) else {
                    errors.push(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("routine '{name}' does not retain typed scope information"),
                    ));
                    continue;
                };
                let Some(routine_id) =
                    decl_index.routine_id_for_symbol(&lowered_package.identity, symbol_id)
                else {
                    errors.push(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("routine '{name}' does not map to a lowered routine shell"),
                    ));
                    continue;
                };
                let Some(routine) = lowered_package.routine_decls.get_mut(&routine_id) else {
                    continue;
                };
                match lower_body_nodes(
                    typed_package,
                    type_table,
                    &lowered_package.checked_type_map,
                    lowered_package.identity.clone(),
                    decl_index,
                    routine,
                    source_unit_id,
                    scope_id,
                    body,
                    next_routine_index,
                ) {
                    Ok(anonymous_routines) => {
                        for anon in anonymous_routines {
                            lowered_package.routines.push(anon.id);
                            lowered_package.routine_decls.insert(anon.id, anon);
                        }
                    }
                    Err(error) => errors.push(error),
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_body_nodes(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    routine: &mut LoweredRoutine,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    nodes: &[AstNode],
    next_routine_index: &mut usize,
) -> Result<Vec<LoweredRoutine>, LoweringError> {
    let entry_block = routine.entry_block;
    let mut cursor = RoutineCursor::new(routine, entry_block);
    cursor.next_routine_index = *next_routine_index;
    cursor.routine.body_result = lower_body_sequence(
        typed_package,
        type_table,
        checked_type_map,
        &current_identity,
        decl_index,
        &mut cursor,
        source_unit_id,
        scope_id,
        nodes,
        DeferScopeKind::Ordinary,
    )?
    .map(|value| value.local_id);
    let returns_unit = matches!(
        cursor.routine.signature.and_then(|id| type_table.get(id)),
        Some(crate::LoweredType::Routine(signature)) if signature.return_type.is_none()
    );
    if returns_unit && !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Return { value: None })?;
    }

    *next_routine_index = cursor.next_routine_index;
    Ok(cursor.anonymous_routines)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_body_sequence(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    nodes: &[AstNode],
    defer_scope_kind: DeferScopeKind,
) -> Result<Option<super::cursor::LoweredValue>, LoweringError> {
    let taken_value = cursor.taken_value.take();
    let last_node = nodes
        .iter()
        .rposition(|node| !matches!(node, AstNode::Comment { .. }));
    let entry_depth = cursor.defer_scope_depth();
    cursor.push_defer_scope(defer_scope_kind);
    // At the routine's outermost scope, a `fin` value received by value is owned
    // by this routine, so this routine finalizes it when the scope exits (unless
    // it is moved onward). Register each fin parameter for finalization here
    // (V3_MEM §6.1 move-with-finalization).
    if entry_depth == 0 {
        register_fin_params(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
        )?;
    }
    let mut final_value = None;

    for (index, node) in nodes.iter().enumerate() {
        cursor.taken_value = taken_value.filter(|_| last_node == Some(index));
        if let Some(value) = lower_body_node(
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
        .map_err(|error| {
            let resolved = typed_package.program.resolved();
            let origin = node
                .min_syntax_id()
                .and_then(|syntax_id| resolved.syntax_index().origin(syntax_id).cloned());
            error.with_fallback_origin(origin)
        })? {
            final_value = Some(value);
        }
        if cursor.current_block_terminated()? {
            break;
        }
    }
    cursor.taken_value = None;
    if let (Some(value), Some(expected)) = (final_value, taken_value) {
        if value.recoverable_error_type.is_none() && !cursor.current_block_terminated()? {
            final_value = Some(super::containers::apply_expected_shell_wrap(
                type_table, decl_index, cursor, expected, value,
            )?);
        }
    }

    if cursor.defer_scope_depth() > entry_depth {
        unwind_defer_scopes_to_depth(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            entry_depth,
            false,
        )?;
    }

    Ok(final_value)
}

fn lower_lexical_drops(
    cursor: &mut RoutineCursor<'_>,
    locals: Vec<crate::LoweredLocalId>,
) -> Result<(), LoweringError> {
    if cursor.current_block_terminated()? {
        return Ok(());
    }
    for local in locals.into_iter().rev() {
        cursor.push_instr(None, crate::LoweredInstrKind::DropLocal { local })?;
    }
    Ok(())
}

fn lower_mutex_unlocks(
    cursor: &mut RoutineCursor<'_>,
    mutexes: Vec<crate::LoweredLocalId>,
) -> Result<(), LoweringError> {
    if cursor.current_block_terminated()? {
        return Ok(());
    }
    for mutex in mutexes.into_iter().rev() {
        cursor.push_instr(None, crate::LoweredInstrKind::MutexUnlock { mutex })?;
    }
    Ok(())
}

/// Register every `fin`-typed parameter of the current routine for finalization
/// at its outermost scope exit. A fin value received by value is owned by the
/// callee, which must finalize it (V3_MEM §6.1). Moved-onward params are skipped
/// at emission via the same move-state check as locals.
fn register_fin_params(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
) -> Result<(), LoweringError> {
    // The receiver of a method (param 0 when the routine has a receiver) is not
    // auto-finalized: it is owned by the caller, and for the `finalize` method
    // itself finalizing the receiver would recurse infinitely.
    let param_start = if cursor.routine.receiver_type.is_some() {
        1
    } else {
        0
    };
    let fin_params: Vec<(
        crate::ids::LoweredLocalId,
        LoweredTypeId,
        fol_resolver::SymbolId,
    )> = cursor
        .routine
        .params
        .iter()
        .skip(param_start)
        .filter_map(|param| {
            let type_id = cursor.routine.locals.get(*param)?.type_id?;
            if !matches!(
                type_table.get(type_id),
                Some(crate::LoweredType::Record {
                    finalized: true,
                    ..
                })
            ) {
                return None;
            }
            let symbol = cursor
                .routine
                .local_symbols
                .iter()
                .find_map(|(symbol, local)| (*local == *param).then_some(*symbol))?;
            Some((*param, type_id, symbol))
        })
        .collect();
    for (param, type_id, symbol) in fin_params {
        let (_callee_identity, callee) = super::calls::resolve_method_target(
            typed_package,
            checked_type_map,
            current_identity,
            decl_index,
            "finalize",
            type_id,
            None,
        )?;
        cursor.register_finalization(
            type_table,
            super::cursor::FinalizeEntry {
                local: param,
                symbol,
                callee,
                secondary_callee: None,
                path: Vec::new(),
                form: None,
                messages: false,
            },
        )?;
    }

    // A parameter that merely *holds* `fin` values finalizes them through their
    // field paths, exactly as a local does. Ownership moved with the value, so
    // the callee is the one that must release them.
    let holder_params: Vec<(crate::ids::LoweredLocalId, fol_resolver::SymbolId)> = cursor
        .routine
        .params
        .iter()
        .skip(param_start)
        .filter_map(|param| {
            let symbol = cursor
                .routine
                .local_symbols
                .iter()
                .find_map(|(symbol, local)| (*local == *param).then_some(*symbol))?;
            Some((*param, symbol))
        })
        .collect();
    for (param, symbol) in holder_params {
        let Some(checked) = typed_package
            .program
            .typed_symbol(symbol)
            .and_then(|symbol| symbol.declared_type)
        else {
            continue;
        };
        if typed_package.program.type_resolves_to_fin(checked) {
            continue;
        }
        for fin_path in super::fin_paths::fin_field_paths(typed_package, checked)? {
            let Some(lowered_field) = checked_type_map.get(&fin_path.type_id) else {
                continue;
            };
            let (_callee_identity, callee) = super::calls::resolve_method_target(
                typed_package,
                checked_type_map,
                current_identity,
                decl_index,
                "finalize",
                *lowered_field,
                None,
            )?;
            let secondary_callee = match fin_path.secondary_type_id {
                Some(secondary_type) => {
                    let Some(lowered_secondary) = checked_type_map.get(&secondary_type) else {
                        continue;
                    };
                    let (_secondary_identity, secondary) = super::calls::resolve_method_target(
                        typed_package,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        "finalize",
                        *lowered_secondary,
                        None,
                    )?;
                    Some(secondary)
                }
                None => None,
            };
            cursor.register_finalization(
                type_table,
                super::cursor::FinalizeEntry {
                    local: param,
                    symbol,
                    callee,
                    secondary_callee,
                    path: fin_path.path,
                    form: fin_path.form,
                    messages: fin_path.messages,
                },
            )?;
        }
    }
    Ok(())
}

/// Receive every message still queued in `channel` and finalize it.
fn finalize_queued_messages(
    type_table: &crate::LoweredTypeTable,
    cursor: &mut RoutineCursor<'_>,
    channel: crate::LoweredLocalId,
    callee: crate::LoweredRoutineId,
) -> Result<(), LoweringError> {
    let missing = |what: &str| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("a channel of 'fin' messages has no lowered {what} type"),
        )
    };
    let element_type = cursor
        .routine
        .locals
        .get(channel)
        .and_then(|local| local.type_id)
        .and_then(|type_id| super::expressions::receivable_element_type(type_table, type_id))
        .ok_or_else(|| missing("message"))?;
    let optional_type = type_table
        .find(&crate::LoweredType::Optional {
            inner: element_type,
        })
        .ok_or_else(|| missing("receive"))?;
    let bool_type = type_table
        .find(&crate::LoweredType::Builtin(
            crate::LoweredBuiltinType::Bool,
        ))
        .ok_or_else(|| missing("condition"))?;

    let take_block = cursor.create_block();
    let finalize_block = cursor.create_block();
    let done_block = cursor.create_block();
    cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: take_block })?;

    cursor.switch_block(take_block)?;
    let received = cursor.allocate_local(optional_type, None);
    cursor.push_instr(
        Some(received),
        crate::LoweredInstrKind::ChannelTryReceive { channel },
    )?;
    let has_value = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        Some(has_value),
        crate::LoweredInstrKind::OptionalHasValue { operand: received },
    )?;
    cursor.terminate_current_block(crate::LoweredTerminator::Branch {
        condition: has_value,
        then_block: finalize_block,
        else_block: done_block,
    })?;

    cursor.switch_block(finalize_block)?;
    let message = cursor.allocate_local(element_type, None);
    cursor.push_instr(
        Some(message),
        crate::LoweredInstrKind::UnwrapShell { operand: received },
    )?;
    cursor.push_instr(
        None,
        crate::LoweredInstrKind::Call {
            callee,
            args: vec![message],
            error_type: None,
        },
    )?;
    cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: take_block })?;
    cursor.switch_block(done_block)
}

fn emit_single_finalization(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    entry: &super::cursor::FinalizeEntry,
) -> Result<(), LoweringError> {
    let mut target = entry.local;
    for field in &entry.path {
        let base_type = cursor
            .routine
            .locals
            .get(target)
            .and_then(|local| local.type_id);
        let field_type = base_type
            .and_then(|base_type| {
                super::containers::field_access_type(type_table, decl_index, base_type, field)
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!(
                        "finalizer path field '.{field}' does not map to a lowered record field"
                    ),
                )
            })?;
        let step = cursor.allocate_local(field_type, None);
        cursor.push_instr(
            Some(step),
            crate::LoweredInstrKind::FieldAccess {
                base: target,
                field: field.clone(),
            },
        )?;
        target = step;
    }
    if entry.messages {
        return finalize_queued_messages(type_table, cursor, target, entry.callee);
    }
    match entry.form {
        Some(form) => drop(cursor.push_instr(
            None,
            crate::LoweredInstrKind::FinalizeEach {
                container: target,
                callee: entry.callee,
                secondary_callee: entry.secondary_callee,
                form,
            },
        )?),
        None => drop(cursor.push_instr(
            None,
            crate::LoweredInstrKind::Call {
                callee: entry.callee,
                args: vec![target],
                error_type: None,
            },
        )?),
    }
    Ok(())
}

/// Emit each `fin` local's custom finalizer at scope exit in reverse
/// initialization order, skipping bindings already finalized or moved on this path.
fn lower_finalizations(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    finalizations: Vec<super::cursor::FinalizeEntry>,
) -> Result<(), LoweringError> {
    for entry in finalizations.into_iter().rev() {
        if cursor.current_block_terminated()? {
            break;
        }
        if cursor.is_definitely_consumed(&entry.symbol) {
            continue;
        }
        if cursor.maybe_consumed.contains(&entry.symbol) {
            if let Some(flag_local) = cursor.fin_drop_flags.get(&entry.symbol).copied() {
                let bool_type = cursor
                    .routine
                    .locals
                    .get(flag_local)
                    .and_then(|local| local.type_id)
                    .ok_or_else(|| {
                        LoweringError::with_kind(
                            LoweringErrorKind::Internal,
                            "fin drop-flag local lost its bool type",
                        )
                    })?;
                let cond_local = cursor.allocate_local(bool_type, None);
                cursor.push_instr(
                    Some(cond_local),
                    crate::LoweredInstrKind::LoadLocal { local: flag_local },
                )?;
                let fin_block = cursor.create_block();
                let cont_block = cursor.create_block();
                cursor.terminate_current_block(crate::LoweredTerminator::Branch {
                    condition: cond_local,
                    then_block: fin_block,
                    else_block: cont_block,
                })?;
                cursor.switch_block(fin_block)?;
                emit_single_finalization(type_table, decl_index, cursor, &entry)?;
                if !cursor.current_block_terminated()? {
                    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                        target: cont_block,
                    })?;
                }
                cursor.switch_block(cont_block)?;
                continue;
            }
        }
        emit_single_finalization(type_table, decl_index, cursor, &entry)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn unwind_defer_scopes_to_depth(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    target_depth: usize,
    error_exit: bool,
) -> Result<(), LoweringError> {
    while cursor.defer_scope_depth() > target_depth {
        if cursor.current_block_terminated()? {
            cursor.pop_defer_scope();
            continue;
        }
        while let Some(deferred) = cursor.pop_top_defer_entry() {
            if !error_exit && deferred.error_only {
                continue;
            }
            let _ = lower_body_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                deferred.source_unit_id,
                deferred.scope_id,
                &deferred.body,
                DeferScopeKind::Ordinary,
            )?;
            if cursor.current_block_terminated()? {
                break;
            }
        }
        let Some(scope) = cursor.pop_defer_scope() else {
            break;
        };
        if cursor.current_block_terminated()? {
            break;
        }
        lower_mutex_unlocks(cursor, scope.mutex_guards)?;
        lower_finalizations(type_table, decl_index, cursor, scope.finalizations)?;
        lower_lexical_drops(cursor, scope.lexical_drops)?;
    }
    Ok(())
}

fn nested_scope_for_syntax(
    typed_package: &fol_typecheck::TypedPackage,
    syntax_id: Option<fol_parser::ast::syntax::SyntaxNodeId>,
    parent_scope_id: ScopeId,
    construct_name: &str,
) -> Result<ScopeId, LoweringError> {
    let Some(syntax_id) = syntax_id else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("{construct_name} is missing syntax identity for lowering"),
        ));
    };
    let Some(scope_id) = typed_package.program.resolved().scope_for_syntax(syntax_id) else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("{construct_name} is missing a resolved block scope for lowering"),
        ));
    };
    let Some(scope) = typed_package.program.resolved().scope(scope_id) else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("{construct_name} resolved to unknown scope {}", scope_id.0),
        ));
    };
    if scope.parent != Some(parent_scope_id) {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "{construct_name} resolved scope {} does not belong to parent scope {}",
                scope_id.0, parent_scope_id.0
            ),
        ));
    }
    Ok(scope_id)
}

fn lower_all_active_defers(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    error_exit: bool,
) -> Result<(), LoweringError> {
    let saved_scopes = cursor.defer_scopes_snapshot();
    let result = unwind_defer_scopes_to_depth(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        0,
        error_exit,
    );
    cursor.restore_defer_scopes(saved_scopes);
    result
}

fn lower_defers_until_loop_exit(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
) -> Result<(), LoweringError> {
    let Some(loop_depth) = cursor.nearest_loop_defer_depth() else {
        return Ok(());
    };
    let saved_scopes = cursor.defer_scopes_snapshot();
    let result = unwind_defer_scopes_to_depth(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        loop_depth,
        false,
    );
    cursor.restore_defer_scopes(saved_scopes);
    result
}

pub(crate) fn lower_report_terminator(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    lowered: Option<crate::ids::LoweredLocalId>,
) -> Result<(), LoweringError> {
    lower_all_active_defers(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        true,
    )?;
    if !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Report { value: lowered })?;
    }
    Ok(())
}

pub(crate) fn lower_panic_terminator(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    lowered: Option<crate::ids::LoweredLocalId>,
) -> Result<(), LoweringError> {
    lower_all_active_defers(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        false,
    )?;
    if !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Panic {
            value: lowered,
            place: cursor.place.clone(),
        })?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_body_node(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<super::cursor::LoweredValue>, LoweringError> {
    let outer = cursor.enter_node(typed_package, node);
    let lowered = lower_body_node_inner(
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
    cursor.place = outer;
    lowered
}

#[allow(clippy::too_many_arguments)]
fn lower_body_node_inner(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) -> Result<Option<super::cursor::LoweredValue>, LoweringError> {
    let taken_value = cursor.taken_value.take();
    match node {
        AstNode::Comment { .. } => Ok(None),
        AstNode::Commented { node, .. } => {
            cursor.taken_value = taken_value;
            lower_body_node(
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
        AstNode::VarDecl {
            syntax_id,
            name,
            value,
            ..
        } => {
            let _ = lower_local_binding(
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
                SymbolKind::ValueBinding,
                value.as_deref(),
            )?;
            Ok(None)
        }
        AstNode::DestructureDecl { pattern, value, .. } => {
            // Fixed-name destructuring: lower the initializer once, then bind
            // each name to a positional index read (rest patterns are staged
            // and rejected at typecheck).
            let container = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                value,
            )?;
            let parts: Vec<&fol_parser::ast::BindingPattern> = match pattern {
                fol_parser::ast::BindingPattern::Sequence(parts) => parts.iter().collect(),
                single => vec![single],
            };
            let int_type = type_table
                .find(&crate::LoweredType::Builtin(
                    crate::LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT),
                ))
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "destructuring lost the lowered int index type",
                    )
                })?;
            for (position, part) in parts.iter().enumerate() {
                let fol_parser::ast::BindingPattern::Name(name, _) = part else {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "rest patterns in destructuring are not yet supported",
                    ));
                };
                let symbol = crate::decls::find_symbol_in_scope_or_descendants(
                    &typed_package.program,
                    source_unit_id,
                    scope_id,
                    SymbolKind::DestructureBinding,
                    name,
                )
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("destructured binding '{name}' lost its lowering symbol"),
                    )
                })?;
                let binding_type = typed_package
                    .program
                    .typed_symbol(symbol)
                    .and_then(|symbol| symbol.declared_type)
                    .and_then(|checked| checked_type_map.get(&checked).copied())
                    .ok_or_else(|| {
                        LoweringError::with_kind(
                            LoweringErrorKind::InvalidInput,
                            format!("destructured binding '{name}' lost its lowered type"),
                        )
                    })?;
                let index_local = cursor.allocate_local(int_type, None);
                cursor.push_instr(
                    Some(index_local),
                    crate::LoweredInstrKind::Const(crate::LoweredOperand::Int(position as i128)),
                )?;
                let element_local = cursor.allocate_local(binding_type, Some(name.clone()));
                cursor.push_instr(
                    Some(element_local),
                    crate::LoweredInstrKind::IndexAccess {
                        container: container.local_id,
                        index: index_local,
                    },
                )?;
                cursor.routine.local_symbols.insert(symbol, element_local);
                super::bindings::register_binding_cleanup(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    symbol,
                    element_local,
                    binding_type,
                )?;
            }
            Ok(None)
        }
        AstNode::LabDecl {
            syntax_id,
            name,
            value,
            ..
        } => {
            let _ = lower_local_binding(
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
                SymbolKind::LabelBinding,
                value.as_deref(),
            )?;
            Ok(None)
        }
        AstNode::Assignment { .. } => {
            // Assignments are statement-only. `lower_expression` performs the
            // store, but its internal value temporary must not escape as the
            // value of an enclosing block or `when` arm.
            let _ = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                node,
            )?;
            Ok(None)
        }
        AstNode::Invoke { callee, args } => lower_invoke(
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
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::GiveBack,
            operand,
        } => {
            let AstNode::Identifier {
                syntax_id: Some(syntax_id),
                name,
            } = operand.as_ref()
            else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "give-back requires a borrow binding identifier",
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
                        format!("give-back target '{name}' does not resolve"),
                    )
                })?;
            let borrow = cursor
                .routine
                .local_symbols
                .get(&symbol)
                .copied()
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("give-back target '{name}' is not a lowered local"),
                    )
                })?;
            // A guard-VALUE binding aliases its mutex local (see
            // `exprs/bindings.rs`). Ending it early drops the Rust guard now via
            // an explicit unlock, releasing the lock before scope exit (V3_MEM
            // §8.3: "'[end]guard' or NLL unlocks it"). Releasing it here also
            // removes it from the scope's unlock set so it is not dropped twice.
            if cursor.release_mutex_guard(borrow) {
                cursor.push_instr(None, crate::LoweredInstrKind::MutexUnlock { mutex: borrow })?;
            } else {
                cursor.push_instr(None, crate::LoweredInstrKind::GiveBackBorrow { borrow })?;
            }
            Ok(None)
        }
        AstNode::Return { value, .. } => match value.as_deref() {
            Some(value) => {
                let lowered = lower_expression_expected(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    routine_return_type(cursor, type_table),
                    value,
                )?;
                lower_all_active_defers(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    false,
                )?;
                if !cursor.current_block_terminated()? {
                    cursor.terminate_current_block(crate::LoweredTerminator::Return {
                        value: Some(lowered.local_id),
                    })?;
                }
                Ok(None)
            }
            None => {
                lower_all_active_defers(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    false,
                )?;
                if !cursor.current_block_terminated()? {
                    cursor.terminate_current_block(crate::LoweredTerminator::Return {
                        value: None,
                    })?;
                }
                Ok(None)
            }
        },
        AstNode::FunctionCall { name, args, .. } if name == "report" => {
            let lowered = match args.as_slice() {
                [value] => Some(
                    lower_expression_expected(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        routine_error_type(cursor, type_table),
                        value,
                    )?
                    .local_id,
                ),
                [] => None,
                _ => {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("report expects exactly 1 value, got {}", args.len()),
                    ))
                }
            };
            lower_report_terminator(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                lowered,
            )?;
            Ok(None)
        }
        AstNode::FunctionCall {
            surface: fol_parser::ast::CallSurface::DotIntrinsic,
            ..
        } => {
            // Dot intrinsics (`.echo(x);` in statement position or `.len(s)` as
            // a tail value in a `when` arm) lower through the expression path.
            let lowered = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                node,
            )?;
            Ok(Some(lowered))
        }
        AstNode::Spawn { task, detached } => {
            lower_spawn_call(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                task,
                *detached,
            )?;
            Ok(None)
        }
        AstNode::Select {
            syntax_id,
            arms,
            default,
        } => {
            super::flow::lower_select_statement(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                *syntax_id,
                arms,
                default.as_deref(),
            )?;
            Ok(None)
        }
        AstNode::BinaryOp {
            op: BinaryOperator::Pipe,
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
            )?;
            Ok(None)
        }
        AstNode::FunctionCall {
            syntax_id,
            name,
            args,
            ..
        } => {
            if let Ok(entry) = select_intrinsic(IntrinsicSurface::KeywordCall, name) {
                lower_keyword_intrinsic_statement(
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
                lower_statement_free_call(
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
            if let Some(constructed) = super::expressions::try_lower_qualified_entry_constructor(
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
                Ok(Some(constructed))
            } else {
                lower_statement_free_call(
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
        AstNode::When {
            expr,
            cases,
            default,
        } if taken_value.is_none()
            || cases.is_empty()
            || when_always_terminates(cases, default.as_deref()) =>
        {
            lower_when_statement(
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
            )?;
            Ok(None)
        }
        AstNode::Loop {
            syntax_id,
            condition,
            body,
            // The measure is proof-only and erased here.
            decreases: _,
            invariants: _,
        } => {
            lower_loop_statement(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                *syntax_id,
                condition,
                body,
            )?;
            Ok(None)
        }
        AstNode::Break => {
            let Some(exit_block) = cursor.current_loop_exit() else {
                return Err(LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "break lowering requires an active loop exit block",
                ));
            };
            lower_defers_until_loop_exit(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
            )?;
            if !cursor.current_block_terminated()? {
                cursor.record_loop_break_fin();
                cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                    target: exit_block,
                })?;
            }
            Ok(None)
        }
        // Routine-local imports bind an alias during resolution; they have
        // no runtime effect, so lowering skips them.
        AstNode::UseDecl { .. } => Ok(None),
        AstNode::Dfr {
            syntax_id,
            body,
            captures: _,
        }
        | AstNode::Edf {
            syntax_id,
            body,
            captures: _,
        } => {
            let error_only = matches!(node, AstNode::Edf { .. });
            let construct = if error_only { "edf block" } else { "dfr block" };
            let deferred_scope_id =
                nested_scope_for_syntax(typed_package, *syntax_id, scope_id, construct)?;
            cursor.register_defer(source_unit_id, deferred_scope_id, body, error_only)?;
            Ok(None)
        }
        AstNode::Block {
            syntax_id,
            statements,
        } => {
            let block_scope_id =
                nested_scope_for_syntax(typed_package, *syntax_id, scope_id, "block")?;
            let _ = lower_body_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                block_scope_id,
                statements,
                DeferScopeKind::Ordinary,
            )?;
            Ok(None)
        }
        AstNode::MethodCall {
            syntax_id,
            object,
            method,
            args,
        } => {
            let mutex = (method == "lock" || method == "unlock")
                .then(|| direct_local_identifier_value(typed_package, cursor, object))
                .flatten()
                .filter(|value| cursor.routine.mutex_params.contains(&value.local_id));
            if let Some(mutex) = mutex {
                if !args.is_empty() {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("mutex .{method}() does not accept arguments"),
                    ));
                }
                if method == "lock" {
                    cursor.register_mutex_guard(mutex.local_id)?;
                } else if !cursor.release_mutex_guard(mutex.local_id) {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "mutex .unlock() requires a guard acquired in the current lexical scope",
                    ));
                }
                cursor.push_instr(
                    None,
                    if method == "lock" {
                        crate::control::LoweredInstrKind::MutexLock {
                            mutex: mutex.local_id,
                        }
                    } else {
                        crate::control::LoweredInstrKind::MutexUnlock {
                            mutex: mutex.local_id,
                        }
                    },
                )?;
                return Ok(None);
            }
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
                // A value-yielding container call in statement position is a
                // discarded read; typecheck already rejects that, so either arm
                // simply ends the statement.
                super::helpers::ContainerCallOutcome::Statement
                | super::helpers::ContainerCallOutcome::Value(_) => return Ok(None),
                super::helpers::ContainerCallOutcome::NotContainer => {}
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
            // Constraint calls on generic parameters defer callee resolution
            // to monomorphization; emit the placeholder instruction instead
            // of resolving a concrete routine here.
            if syntax_id
                .is_some_and(|syntax_id| typed_package.program.is_constraint_call_site(syntax_id))
            {
                let typed_node =
                    syntax_id.and_then(|syntax_id| typed_package.program.typed_node(syntax_id));
                let result_type = typed_node
                    .and_then(|node| node.inferred_type)
                    .and_then(|checked_type| checked_type_map.get(&checked_type).copied());
                let error_type = typed_node
                    .and_then(|node| node.recoverable_effect)
                    .and_then(|effect| checked_type_map.get(&effect.error_type).copied());
                let mut lowered_args = vec![receiver.local_id];
                for arg in args {
                    let value = lower_expression(
                        typed_package,
                        type_table,
                        checked_type_map,
                        current_identity,
                        decl_index,
                        cursor,
                        source_unit_id,
                        scope_id,
                        arg,
                    )?;
                    lowered_args.push(value.local_id);
                }
                let default_callee = super::calls::resolve_constraint_default_callee(
                    typed_package,
                    type_table,
                    current_identity,
                    decl_index,
                    cursor,
                    method,
                    receiver.type_id,
                    *syntax_id,
                );
                let result_local =
                    result_type.map(|result_type| cursor.allocate_local(result_type, None));
                cursor.push_instr(
                    result_local,
                    crate::control::LoweredInstrKind::ConstraintCall {
                        method: method.clone(),
                        args: lowered_args,
                        error_type,
                        default_callee,
                    },
                )?;
                return Ok(result_local
                    .zip(result_type)
                    .map(|(local_id, type_id)| LoweredValue {
                        local_id,
                        type_id,
                        recoverable_error_type: error_type,
                    }));
            }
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
            let result_type = typed_node
                .and_then(|node| node.inferred_type)
                .and_then(|checked_type| checked_type_map.get(&checked_type).copied());
            let error_type = typed_node
                .and_then(|node| node.recoverable_effect)
                .and_then(|effect| checked_type_map.get(&effect.error_type).copied());
            let param_types = decl_index
                .routine_param_types(&callee_identity, callee)
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("method '{method}' does not retain lowered parameter types"),
                    )
                })?
                .to_vec();
            let (receiver_arg, deferred_receiver_borrow) = lower_method_receiver(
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
            let mut lowered_args = vec![receiver_arg];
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
                param_names.get(1..).unwrap_or(&[]),
                param_defaults.defaults.get(1..).unwrap_or(&[]),
                param_defaults
                    .variadic_index
                    .map(|index| index.saturating_sub(1)),
                method,
            )?;
            lowered_args.extend(
                ordered_args
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let expected = param_types.get(index + 1).copied();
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
                                    param_index + 1,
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
            match result_type {
                Some(result_type) => {
                    let result_local = cursor.allocate_local(result_type, None);
                    cursor.push_instr(
                        Some(result_local),
                        crate::control::LoweredInstrKind::Call {
                            callee,
                            args: lowered_args,
                            error_type,
                        },
                    )?;
                    Ok(Some(LoweredValue {
                        local_id: result_local,
                        type_id: result_type,
                        recoverable_error_type: error_type,
                    }))
                }
                None => {
                    cursor.push_instr(
                        None,
                        crate::control::LoweredInstrKind::Call {
                            callee,
                            args: lowered_args,
                            error_type,
                        },
                    )?;
                    Ok(None)
                }
            }
        }
        AstNode::Yield { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "yield lowering is not yet supported",
        )),
        _ => lower_expression_expected(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            taken_value.flatten(),
            node,
        )
        .map(Some),
    }
}

pub(crate) fn routine_return_type(
    cursor: &RoutineCursor<'_>,
    type_table: &crate::LoweredTypeTable,
) -> Option<LoweredTypeId> {
    let signature_id = cursor.routine.signature?;
    match type_table.get(signature_id) {
        Some(crate::LoweredType::Routine(signature)) => signature.return_type,
        _ => None,
    }
}

pub(crate) fn routine_error_type(
    cursor: &RoutineCursor<'_>,
    type_table: &crate::LoweredTypeTable,
) -> Option<LoweredTypeId> {
    let signature_id = cursor.routine.signature?;
    match type_table.get(signature_id) {
        Some(crate::LoweredType::Routine(signature)) => signature.error_type,
        _ => None,
    }
}
