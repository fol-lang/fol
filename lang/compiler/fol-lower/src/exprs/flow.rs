use super::body::{
    lower_body_sequence, lower_value_sequence, release_temporaries, unwind_defer_scopes_to_depth,
};
use super::cursor::{DeferScopeKind, LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use super::expressions::lower_expression_observed;
use crate::{
    control::{LoweredBinaryOp, LoweredInstrKind, LoweredOperand},
    ids::{LoweredBlockId, LoweredTypeId},
    LoweringError, LoweringErrorKind,
};
use fol_parser::ast::{AstNode, ChannelEndpoint, Literal, LoopCondition, SelectArm, SyntaxNodeId};
use fol_resolver::{PackageIdentity, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use std::collections::BTreeMap;

/// The block scope the resolver created for an inline body such as a `when`
/// arm.
pub(super) fn inline_body_scope(
    typed_package: &fol_typecheck::TypedPackage,
    parent_scope: ScopeId,
    body: &[AstNode],
) -> Option<ScopeId> {
    typed_package
        .program
        .resolved()
        .body_scope(parent_scope, body)
}

/// The arms of a `when` with its last arm as the default one where the arms
/// `is (true)` and `is (false)` take every value.
fn settle_bool_arms<'a>(
    cases: &'a [fol_parser::ast::WhenCase],
    default: Option<&'a [AstNode]>,
) -> (&'a [fol_parser::ast::WhenCase], Option<&'a [AstNode]>) {
    match cases.split_last() {
        Some((last, rest)) if default.is_none() && fol_typecheck::bool_arms_cover(cases) => {
            (rest, Some(last.body()))
        }
        _ => (cases, default),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_when_statement(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expr: &AstNode,
    cases: &[fol_parser::ast::WhenCase],
    default: Option<&[AstNode]>,
) -> Result<(), LoweringError> {
    let (cases, default) = settle_bool_arms(cases, default);
    let subject = lower_switch_scrutinee(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        expr,
    )?;
    let subject = read_lent_number(type_table, decl_index, cursor, subject)?;

    if !cases.is_empty()
        && try_lower_when_statement_switch(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            &subject,
            cases,
            default,
        )?
    {
        return Ok(());
    }

    if cases.is_empty() {
        let body_block = cursor.create_block();
        let after_block = cursor.create_block();
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: subject.local_id,
            then_block: body_block,
            else_block: after_block,
        })?;
        cursor.switch_block(body_block)?;
        if let Some(default) = default {
            let default_scope =
                inline_body_scope(typed_package, scope_id, default).unwrap_or(scope_id);
            lower_body_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                default_scope,
                default,
                DeferScopeKind::Ordinary,
            )?;
        }
        if !cursor.current_block_terminated()? {
            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: after_block,
            })?;
        }
        cursor.switch_block(after_block)?;
        return Ok(());
    }

    let mut after_block = None;

    for (index, case) in cases.iter().enumerate() {
        // An `on(v)` branch (V3_MEM §3.3 shell choice) tests whether the shell
        // subject is present and binds its payload in the body block; every other
        // branch tests value equality against the subject.
        let (condition_local, body, on_payload) = if let fol_parser::ast::WhenCase::On {
            channel,
            body,
        } = case
        {
            let bool_type = checked_type_map
                .get(&typed_package.program.builtin_types().bool_)
                .copied()
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "lowered workspace lost builtin bool while lowering an 'on' branch",
                    )
                })?;
            let present = cursor.allocate_local(bool_type, None);
            cursor.push_instr(
                Some(present),
                crate::LoweredInstrKind::OptionalHasValue {
                    operand: subject.local_id,
                },
            )?;
            let payload =
                lower_on_branch_payload(typed_package, checked_type_map, source_unit_id, channel)?;
            (present, body.as_slice(), Some(payload))
        } else {
            let (condition, body) = when_case_condition_and_body(case)?;
            let lowered_condition = lower_when_case_condition(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                &subject,
                condition,
            )?;
            (lowered_condition.local_id, body, None)
        };
        let body_block = cursor.create_block();
        let else_block = if index + 1 < cases.len() || default.is_some() {
            cursor.create_block()
        } else {
            ensure_after_block(cursor, &mut after_block)
        };
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: condition_local,
            then_block: body_block,
            else_block,
        })?;

        cursor.switch_block(body_block)?;
        if let Some((symbol, payload_type)) = on_payload {
            bind_on_payload(
                typed_package,
                type_table,
                decl_index,
                cursor,
                &subject,
                symbol,
                payload_type,
            )?;
        }
        let body_scope = inline_body_scope(typed_package, scope_id, body).unwrap_or(scope_id);
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            body_scope,
            body,
            DeferScopeKind::Ordinary,
        )?;
        if !cursor.current_block_terminated()? {
            let after_block = ensure_after_block(cursor, &mut after_block);
            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: after_block,
            })?;
        }

        if Some(else_block) != after_block {
            cursor.switch_block(else_block)?;
        }
    }

    if let Some(default) = default {
        lower_default_when_body(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            default,
            &mut after_block,
        )?;
    }

    if let Some(after_block) = after_block {
        cursor.switch_block(after_block)?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_loop_statement(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    condition: &LoopCondition,
    body: &[AstNode],
) -> Result<(), LoweringError> {
    use super::expressions::lower_expression;
    let body_scope_id = syntax_id
        .and_then(|syntax_id| typed_package.program.resolved().scope_for_syntax(syntax_id))
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "loop body does not retain its exact resolved scope",
            )
        })?;
    let never_ends = condition.never_ends(body);
    match condition {
        LoopCondition::Condition(_) if never_ends => {
            let header_block = cursor.create_block();
            if let Some(syntax_id) = syntax_id {
                cursor.routine.loop_headers.push((syntax_id, header_block));
            }
            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: header_block,
            })?;
            cursor.switch_block(header_block)?;
            lower_body_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                body_scope_id,
                body,
                DeferScopeKind::Loop,
            )?;
            if !cursor.current_block_terminated()? {
                cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                    target: header_block,
                })?;
            }
            Ok(())
        }
        LoopCondition::Condition(condition) => {
            let header_block = cursor.create_block();
            if let Some(syntax_id) = syntax_id {
                cursor.routine.loop_headers.push((syntax_id, header_block));
            }
            let body_block = cursor.create_block();
            let exit_block = cursor.create_block();

            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: header_block,
            })?;

            cursor.switch_block(header_block)?;
            let mark = cursor.local_mark();
            let lowered_condition = lower_expression(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                condition,
            )?;
            release_temporaries(type_table, decl_index, cursor, mark, None)?;
            cursor.terminate_current_block(crate::LoweredTerminator::Branch {
                condition: lowered_condition.local_id,
                then_block: body_block,
                else_block: exit_block,
            })?;

            cursor.switch_block(body_block)?;
            cursor.push_loop_exit(exit_block);
            lower_body_sequence(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                body_scope_id,
                body,
                DeferScopeKind::Loop,
            )?;
            cursor.pop_loop_exit();
            if !cursor.current_block_terminated()? {
                cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                    target: header_block,
                })?;
            }

            cursor.switch_block(exit_block)?;
            Ok(())
        }
        LoopCondition::Iteration {
            var,
            iterable,
            condition,
            ..
        } => {
            if let AstNode::ChannelAccess {
                channel,
                endpoint: ChannelEndpoint::Rx,
            } = iterable.as_ref()
            {
                return lower_channel_iteration(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    body_scope_id,
                    var,
                    channel,
                    condition.as_deref(),
                    body,
                );
            }

            let direct_read_only_iterable =
                super::expressions::direct_local_identifier_value(typed_package, cursor, iterable)
                    .filter(|value| {
                        if cursor.routine.mutex_params.contains(&value.local_id) {
                            return false;
                        }
                        if cursor.routine.params.contains(&value.local_id)
                            && matches!(
                                type_table.get(value.type_id),
                                Some(crate::LoweredType::Borrowed { mutable: false, .. })
                            )
                        {
                            return true;
                        }
                        let Some(iter_name) = direct_identifier_name(iterable) else {
                            return false;
                        };
                        !ast_may_mutate_name(body, condition.as_deref(), iter_name)
                    });
            // A loan that the routine got shows the same value until the body
            // names it, and one to read only until the body assigns to it.
            let keeps_iterable = direct_read_only_iterable.as_ref().is_some_and(|value| {
                let reads = matches!(
                    type_table.get(value.type_id),
                    Some(crate::LoweredType::Borrowed { mutable: false, .. })
                );
                let name = direct_identifier_name(iterable).unwrap_or_default();
                let is_changed = match reads {
                    true => body.iter().any(|node| ast_assigns_name(node, name)),
                    false => ast_may_mutate_name(body, condition.as_deref(), name),
                };
                cursor.routine.params.contains(&value.local_id) && !is_changed
            });
            let lowered_iterable = if let Some(direct) = direct_read_only_iterable {
                direct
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
                    iterable,
                )?
            };

            // Get length of iterable
            let int_type = super::helpers::literal_type_id(
                typed_package,
                checked_type_map,
                &Literal::Integer(0),
            )
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "int type not found for iteration loop index",
                )
            })?;
            let len_local = cursor.allocate_local(int_type, None);
            cursor.push_instr(
                Some(len_local),
                LoweredInstrKind::LengthOf {
                    operand: lowered_iterable.local_id,
                },
            )?;

            // Create index counter initialized to 0
            let index_local = cursor.allocate_local(int_type, None);
            cursor.push_instr(
                Some(index_local),
                LoweredInstrKind::Const(LoweredOperand::Int(0)),
            )?;

            // Find the loop binder symbol and create its local
            let binder_scope_id = body_scope_id;
            let binder_symbol_id = crate::decls::find_symbol_in_scope_or_descendants(
                &typed_package.program,
                source_unit_id,
                binder_scope_id,
                SymbolKind::LoopBinder,
                var,
            )
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("loop binder '{var}' does not retain a lowering symbol"),
                )
            })?;
            let binder_type_id = typed_package
                .program
                .typed_symbol(binder_symbol_id)
                .and_then(|sym| sym.declared_type)
                .and_then(|checked| checked_type_map.get(&checked).copied())
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        format!("loop binder '{var}' does not retain a lowered type"),
                    )
                })?;
            let binder_local = cursor.allocate_local(binder_type_id, Some(var.clone()));
            cursor
                .routine
                .local_symbols
                .insert(binder_symbol_id, binder_local);

            let header_block = cursor.create_block();
            if let Some(syntax_id) = syntax_id {
                cursor.routine.loop_headers.push((syntax_id, header_block));
            }
            let body_block = cursor.create_block();
            let exit_block = cursor.create_block();

            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: header_block,
            })?;

            // Header: check index < len
            cursor.switch_block(header_block)?;
            let cmp_local = cursor.allocate_local(
                super::helpers::literal_type_id(
                    typed_package,
                    checked_type_map,
                    &Literal::Boolean(true),
                )
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "bool type not found for iteration loop comparison",
                    )
                })?,
                None,
            );
            cursor.push_instr(
                Some(cmp_local),
                LoweredInstrKind::BinaryOp {
                    op: LoweredBinaryOp::Lt,
                    left: index_local,
                    right: len_local,
                },
            )?;
            cursor.terminate_current_block(crate::LoweredTerminator::Branch {
                condition: cmp_local,
                then_block: body_block,
                else_block: exit_block,
            })?;

            // Body: extract element, bind loop variable, run body
            cursor.switch_block(body_block)?;
            cursor.push_loop_exit(exit_block);
            let iter_defer_depth = cursor.defer_scope_depth();
            cursor.push_defer_scope(DeferScopeKind::Loop);

            // element = container[index]
            let element_local = cursor.allocate_local(binder_type_id, None);
            let elem_instr_id = cursor.push_instr(
                Some(element_local),
                LoweredInstrKind::IndexAccess {
                    container: lowered_iterable.local_id,
                    index: index_local,
                },
            )?;
            let unwrapped_iterable_ty =
                strip_borrow_and_owned_type(type_table, decl_index, lowered_iterable.type_id);
            let is_loan = matches!(
                type_table.get(lowered_iterable.type_id),
                Some(crate::LoweredType::Borrowed { .. })
            );
            let is_kept = keeps_iterable || !is_loan;
            if is_kept
                && matches!(
                    type_table.get(unwrapped_iterable_ty),
                    Some(
                        crate::LoweredType::Array { .. }
                            | crate::LoweredType::Vector { .. }
                            | crate::LoweredType::Sequence { .. }
                    )
                )
            {
                cursor
                    .routine
                    .proven_safe_instrs
                    .insert(elem_instr_id, crate::Witness::Loop);
            }
            // binder = element
            cursor.push_instr(
                None,
                LoweredInstrKind::StoreLocal {
                    local: binder_local,
                    value: element_local,
                },
            )?;
            cursor.register_cleanup(type_table, decl_index, binder_local, binder_type_id)?;

            // Optional guard condition
            if let Some(guard) = condition.as_deref() {
                let guard_block = cursor.create_block();
                let guard_false_block = cursor.create_block();
                let mark = cursor.local_mark();
                let lowered_guard = lower_expression(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    binder_scope_id,
                    guard,
                )?;
                release_temporaries(type_table, decl_index, cursor, mark, None)?;
                let increment_block = cursor.create_block();
                cursor.terminate_current_block(crate::LoweredTerminator::Branch {
                    condition: lowered_guard.local_id,
                    then_block: guard_block,
                    else_block: guard_false_block,
                })?;

                // Guard failed: clean up iteration binder before incrementing
                cursor.switch_block(guard_false_block)?;
                let saved_iter_scopes = cursor.defer_scopes_snapshot();
                unwind_defer_scopes_to_depth(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    iter_defer_depth,
                    false,
                    None,
                )?;
                cursor.restore_defer_scopes(saved_iter_scopes);
                if !cursor.current_block_terminated()? {
                    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                        target: increment_block,
                    })?;
                }

                // Guard passed: run body
                cursor.switch_block(guard_block)?;
                lower_body_sequence(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    binder_scope_id,
                    body,
                    DeferScopeKind::Ordinary,
                )?;
                unwind_defer_scopes_to_depth(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    iter_defer_depth,
                    false,
                    None,
                )?;
                if !cursor.current_block_terminated()? {
                    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                        target: increment_block,
                    })?;
                }

                // Increment index
                cursor.switch_block(increment_block)?;
                let one_local = cursor.allocate_local(int_type, None);
                cursor.push_instr(
                    Some(one_local),
                    LoweredInstrKind::Const(LoweredOperand::Int(1)),
                )?;
                let next_index = cursor.allocate_local(int_type, None);
                let inc_instr_id = cursor.push_instr(
                    Some(next_index),
                    LoweredInstrKind::BinaryOp {
                        op: LoweredBinaryOp::Add,
                        left: index_local,
                        right: one_local,
                    },
                )?;
                cursor
                    .routine
                    .proven_safe_instrs
                    .insert(inc_instr_id, crate::Witness::Loop);
                cursor.push_instr(
                    None,
                    LoweredInstrKind::StoreLocal {
                        local: index_local,
                        value: next_index,
                    },
                )?;
                cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                    target: header_block,
                })?;
            } else {
                // No guard: run body directly
                lower_body_sequence(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    binder_scope_id,
                    body,
                    DeferScopeKind::Ordinary,
                )?;
                unwind_defer_scopes_to_depth(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    iter_defer_depth,
                    false,
                    None,
                )?;

                // Increment index
                if !cursor.current_block_terminated()? {
                    let one_local = cursor.allocate_local(int_type, None);
                    cursor.push_instr(
                        Some(one_local),
                        LoweredInstrKind::Const(LoweredOperand::Int(1)),
                    )?;
                    let next_index = cursor.allocate_local(int_type, None);
                    let inc_instr_id = cursor.push_instr(
                        Some(next_index),
                        LoweredInstrKind::BinaryOp {
                            op: LoweredBinaryOp::Add,
                            left: index_local,
                            right: one_local,
                        },
                    )?;
                    cursor
                        .routine
                        .proven_safe_instrs
                        .insert(inc_instr_id, crate::Witness::Loop);
                    cursor.push_instr(
                        None,
                        LoweredInstrKind::StoreLocal {
                            local: index_local,
                            value: next_index,
                        },
                    )?;
                    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                        target: header_block,
                    })?;
                }
            }
            cursor.pop_loop_exit();

            cursor.switch_block(exit_block)?;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_channel_iteration(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    binder_scope_id: ScopeId,
    var: &str,
    channel: &AstNode,
    condition: Option<&AstNode>,
    body: &[AstNode],
) -> Result<(), LoweringError> {
    let (channel_local, channel_type) =
        super::expressions::channel_binding_local(typed_package, type_table, cursor, channel)?;
    let binder_type_id = super::expressions::receivable_element_type(type_table, channel_type)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "channel iteration needs a chn[T] channel or a chn[rx, T] receiver to receive from",
            )
        })?;
    let optional_type = type_table
        .find(&crate::LoweredType::Optional {
            inner: binder_type_id,
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "channel iteration optional type was not translated into lowered IR",
            )
        })?;
    let bool_type =
        super::helpers::literal_type_id(typed_package, checked_type_map, &Literal::Boolean(true))
            .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "bool type not found for channel iteration",
            )
        })?;

    let binder_symbol_id = crate::decls::find_symbol_in_scope_or_descendants(
        &typed_package.program,
        source_unit_id,
        binder_scope_id,
        SymbolKind::LoopBinder,
        var,
    )
    .ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("loop binder '{var}' does not retain a lowering symbol"),
        )
    })?;
    let binder_local = cursor.allocate_local(binder_type_id, Some(var.to_string()));
    cursor
        .routine
        .local_symbols
        .insert(binder_symbol_id, binder_local);

    let header_block = cursor.create_block();
    let body_block = cursor.create_block();
    let exit_block = cursor.create_block();
    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
        target: header_block,
    })?;

    cursor.switch_block(header_block)?;
    let optional_local = cursor.allocate_local(optional_type, None);
    cursor.push_instr(
        Some(optional_local),
        LoweredInstrKind::ChannelReceiveOptional {
            channel: channel_local,
        },
    )?;
    let has_value_local = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        Some(has_value_local),
        LoweredInstrKind::OptionalHasValue {
            operand: optional_local,
        },
    )?;
    cursor.terminate_current_block(crate::LoweredTerminator::Branch {
        condition: has_value_local,
        then_block: body_block,
        else_block: exit_block,
    })?;

    cursor.switch_block(body_block)?;
    cursor.push_loop_exit(exit_block);
    let iter_defer_depth = cursor.defer_scope_depth();
    cursor.push_defer_scope(DeferScopeKind::Loop);
    let element_local = cursor.allocate_local(binder_type_id, None);
    cursor.push_instr(
        Some(element_local),
        LoweredInstrKind::UnwrapShell {
            operand: optional_local,
        },
    )?;
    cursor.push_instr(
        None,
        LoweredInstrKind::StoreLocal {
            local: binder_local,
            value: element_local,
        },
    )?;
    cursor.register_cleanup(type_table, decl_index, binder_local, binder_type_id)?;

    if let Some(guard) = condition {
        let guard_body_block = cursor.create_block();
        let guard_false_block = cursor.create_block();
        let continue_block = cursor.create_block();
        let mark = cursor.local_mark();
        let lowered_guard = super::expressions::lower_expression(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            binder_scope_id,
            guard,
        )?;
        release_temporaries(type_table, decl_index, cursor, mark, None)?;
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: lowered_guard.local_id,
            then_block: guard_body_block,
            else_block: guard_false_block,
        })?;
        cursor.switch_block(guard_false_block)?;
        let saved_iter_scopes = cursor.defer_scopes_snapshot();
        unwind_defer_scopes_to_depth(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            iter_defer_depth,
            false,
            None,
        )?;
        cursor.restore_defer_scopes(saved_iter_scopes);
        if !cursor.current_block_terminated()? {
            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: continue_block,
            })?;
        }
        cursor.switch_block(guard_body_block)?;
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            binder_scope_id,
            body,
            DeferScopeKind::Ordinary,
        )?;
        unwind_defer_scopes_to_depth(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            iter_defer_depth,
            false,
            None,
        )?;
        if !cursor.current_block_terminated()? {
            cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                target: continue_block,
            })?;
        }
        cursor.switch_block(continue_block)?;
    } else {
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            binder_scope_id,
            body,
            DeferScopeKind::Ordinary,
        )?;
        unwind_defer_scopes_to_depth(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            iter_defer_depth,
            false,
            None,
        )?;
    }
    if !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Jump {
            target: header_block,
        })?;
    }
    cursor.pop_loop_exit();
    cursor.switch_block(exit_block)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_select_statement(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<SyntaxNodeId>,
    arms: &[SelectArm],
    default: Option<&[AstNode]>,
) -> Result<(), LoweringError> {
    let bool_type =
        super::helpers::literal_type_id(typed_package, checked_type_map, &Literal::Boolean(true))
            .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "bool type not found for select",
            )
        })?;
    let header_block = cursor.create_block();
    let mut after_block = None;
    cursor.terminate_current_block(crate::LoweredTerminator::Jump {
        target: header_block,
    })?;
    cursor.switch_block(header_block)?;

    let mut used_scopes = std::collections::BTreeSet::new();
    let mut channels = Vec::with_capacity(arms.len());
    for arm in arms {
        let channel_node = match &arm.channel {
            AstNode::ChannelAccess {
                channel,
                endpoint: ChannelEndpoint::Rx,
            } => channel.as_ref(),
            other => other,
        };
        let (channel_local, channel_type) = super::expressions::channel_binding_local(
            typed_package,
            type_table,
            cursor,
            channel_node,
        )?;
        let element_type = super::expressions::receivable_element_type(type_table, channel_type)
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "a select arm needs a chn[T] channel or a chn[rx, T] receiver to receive from",
                )
            })?;
        channels.push(channel_local);
        let optional_type = type_table
            .find(&crate::LoweredType::Optional {
                inner: element_type,
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "select optional type was not translated into lowered IR",
                )
            })?;
        let resolved = typed_package.program.resolved();
        let arm_scope = arm
            .binding_syntax_id
            .and_then(|id| resolved.scope_for_syntax(id))
            .or_else(|| {
                resolved
                    .scopes
                    .iter_with_ids()
                    .find_map(|(candidate, scope)| {
                        (scope.parent == Some(scope_id)
                            && scope.source_unit == Some(source_unit_id)
                            && !used_scopes.contains(&candidate)
                            && scope.symbols.iter().any(|symbol_id| {
                                resolved.symbol(*symbol_id).is_some_and(|symbol| {
                                    symbol.kind == SymbolKind::ValueBinding
                                        && symbol.name == arm.binding
                                })
                            }))
                        .then_some(candidate)
                    })
            })
            .ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    format!("select binding '{}' lost its lowering scope", arm.binding),
                )
            })?;
        used_scopes.insert(arm_scope);
        let binder_symbol = crate::decls::find_symbol_in_scope_or_descendants(
            &typed_package.program,
            source_unit_id,
            arm_scope,
            SymbolKind::ValueBinding,
            &arm.binding,
        )
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("select binding '{}' lost its lowering symbol", arm.binding),
            )
        })?;
        let binder_local = cursor.allocate_local(element_type, Some(arm.binding.clone()));
        cursor
            .routine
            .local_symbols
            .insert(binder_symbol, binder_local);

        let optional_local = cursor.allocate_local(optional_type, None);
        cursor.push_instr(
            Some(optional_local),
            LoweredInstrKind::ChannelTryReceive {
                channel: channel_local,
            },
        )?;
        let has_value = cursor.allocate_local(bool_type, None);
        cursor.push_instr(
            Some(has_value),
            LoweredInstrKind::OptionalHasValue {
                operand: optional_local,
            },
        )?;
        let arm_block = cursor.create_block();
        let next_arm_block = cursor.create_block();
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: has_value,
            then_block: arm_block,
            else_block: next_arm_block,
        })?;

        cursor.switch_block(arm_block)?;
        let value_local = cursor.allocate_local(element_type, None);
        cursor.push_instr(
            Some(value_local),
            LoweredInstrKind::UnwrapShell {
                operand: optional_local,
            },
        )?;
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: binder_local,
                value: value_local,
            },
        )?;
        cursor.register_next_scope_cleanup(type_table, decl_index, binder_local, element_type);
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            arm_scope,
            &arm.body,
            DeferScopeKind::Ordinary,
        )?;
        if !cursor.current_block_terminated()? {
            let target = ensure_after_block(cursor, &mut after_block);
            cursor.terminate_current_block(crate::LoweredTerminator::Jump { target })?;
        }
        cursor.switch_block(next_arm_block)?;
    }

    if let Some(default) = default {
        let resolved = typed_package.program.resolved();
        let default_scope = syntax_id
            .and_then(|id| resolved.scope_for_syntax(id))
            .or_else(|| {
                resolved
                    .scopes
                    .iter_with_ids()
                    .find_map(|(candidate, scope)| {
                        (scope.parent == Some(scope_id)
                            && scope.source_unit == Some(source_unit_id)
                            && !used_scopes.contains(&candidate))
                        .then_some(candidate)
                    })
            })
            .unwrap_or(scope_id);
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            default_scope,
            default,
            DeferScopeKind::Ordinary,
        )?;
        if !cursor.current_block_terminated()? {
            let target = ensure_after_block(cursor, &mut after_block);
            cursor.terminate_current_block(crate::LoweredTerminator::Jump { target })?;
        }
    } else {
        let mut all_closed = None;
        for channel in channels {
            let closed = cursor.allocate_local(bool_type, None);
            cursor.push_instr(Some(closed), LoweredInstrKind::ChannelIsClosed { channel })?;
            all_closed = Some(if let Some(previous) = all_closed {
                let combined = cursor.allocate_local(bool_type, None);
                cursor.push_instr(
                    Some(combined),
                    LoweredInstrKind::BinaryOp {
                        op: LoweredBinaryOp::And,
                        left: previous,
                        right: closed,
                    },
                )?;
                combined
            } else {
                closed
            });
        }
        let exit_block = ensure_after_block(cursor, &mut after_block);
        let wait_block = cursor.create_block();
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: all_closed.ok_or_else(|| {
                LoweringError::with_kind(
                    LoweringErrorKind::InvalidInput,
                    "blocking select requires at least one channel arm",
                )
            })?,
            then_block: exit_block,
            else_block: wait_block,
        })?;
        cursor.switch_block(wait_block)?;
        cursor.push_instr(None, LoweredInstrKind::ProcessorYield)?;
        cursor.terminate_current_block(crate::LoweredTerminator::Jump {
            target: header_block,
        })?;
    }
    if let Some(after_block) = after_block {
        cursor.switch_block(after_block)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn lower_default_when_body(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    default: &[AstNode],
    after_block: &mut Option<LoweredBlockId>,
) -> Result<(), LoweringError> {
    let default_scope = inline_body_scope(typed_package, scope_id, default).unwrap_or(scope_id);
    lower_body_sequence(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        default_scope,
        default,
        DeferScopeKind::Ordinary,
    )?;
    if !cursor.current_block_terminated()? {
        let after_block = ensure_after_block(cursor, after_block);
        cursor.terminate_current_block(crate::LoweredTerminator::Jump {
            target: after_block,
        })?;
    }
    Ok(())
}

fn ensure_after_block(
    cursor: &mut RoutineCursor<'_>,
    after_block: &mut Option<LoweredBlockId>,
) -> LoweredBlockId {
    *after_block.get_or_insert_with(|| cursor.create_block())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_when_expression(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expr: &AstNode,
    cases: &[fol_parser::ast::WhenCase],
    default: Option<&[AstNode]>,
    expected_type: Option<LoweredTypeId>,
) -> Result<LoweredValue, LoweringError> {
    let (cases, default) = settle_bool_arms(cases, default);
    let subject = lower_switch_scrutinee(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        expr,
    )?;
    let subject = read_lent_number(type_table, decl_index, cursor, subject)?;

    if !cases.is_empty() {
        if let Some(value) = try_lower_when_expression_switch(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            &subject,
            cases,
            default,
            expected_type,
        )? {
            return Ok(value);
        }
    }
    let Some(default) = default else {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "when expressions require a default branch",
        ));
    };

    let join_block = cursor.create_block();
    let mut join_local = None;

    for (index, case) in cases.iter().enumerate() {
        // See `lower_when_statement`: `on(v)` tests shell presence and binds the
        // payload in the body block; other branches test value equality.
        let (condition_local, body, on_payload) = if let fol_parser::ast::WhenCase::On {
            channel,
            body,
        } = case
        {
            let bool_type = checked_type_map
                .get(&typed_package.program.builtin_types().bool_)
                .copied()
                .ok_or_else(|| {
                    LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "lowered workspace lost builtin bool while lowering an 'on' branch",
                    )
                })?;
            let present = cursor.allocate_local(bool_type, None);
            cursor.push_instr(
                Some(present),
                crate::LoweredInstrKind::OptionalHasValue {
                    operand: subject.local_id,
                },
            )?;
            let payload =
                lower_on_branch_payload(typed_package, checked_type_map, source_unit_id, channel)?;
            (present, body.as_slice(), Some(payload))
        } else {
            let (condition, body) = when_case_condition_and_body(case)?;
            let lowered_condition = lower_when_case_condition(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                &subject,
                condition,
            )?;
            (lowered_condition.local_id, body, None)
        };
        let body_block = cursor.create_block();
        let else_block = if index + 1 < cases.len() || !default.is_empty() {
            cursor.create_block()
        } else {
            join_block
        };
        cursor.terminate_current_block(crate::LoweredTerminator::Branch {
            condition: condition_local,
            then_block: body_block,
            else_block,
        })?;

        cursor.switch_block(body_block)?;
        if let Some((symbol, payload_type)) = on_payload {
            bind_on_payload(
                typed_package,
                type_table,
                decl_index,
                cursor,
                &subject,
                symbol,
                payload_type,
            )?;
        }
        let body_scope = inline_body_scope(typed_package, scope_id, body).unwrap_or(scope_id);
        cursor.taken_value = Some(expected_type);
        let branch_value = lower_value_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            body_scope,
            body,
        )?;
        lower_when_branch_value(cursor, &mut join_local, branch_value, join_block)?;

        if else_block != join_block {
            cursor.switch_block(else_block)?;
        }
    }

    let default_scope = inline_body_scope(typed_package, scope_id, default).unwrap_or(scope_id);
    cursor.taken_value = Some(expected_type);
    let default_value = lower_value_sequence(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        default_scope,
        default,
    )?;
    lower_when_branch_value(cursor, &mut join_local, default_value, join_block)?;

    cursor.switch_block(join_block)?;
    join_local.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "value-producing when did not retain a lowered join value",
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_when_case_condition(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    subject: &LoweredValue,
    condition: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    if matches!(
        type_table.get(subject.type_id),
        Some(crate::LoweredType::Builtin(crate::LoweredBuiltinType::Bool))
    ) && matches!(
        strip_comments_ast(condition),
        AstNode::Literal(Literal::Boolean(true))
    ) {
        return Ok(*subject);
    }
    let lowered_condition = lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        Some(subject.type_id),
        condition,
    )?;
    if subject.type_id != lowered_condition.type_id {
        return Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!(
                "when case condition type {} does not match subject type {}",
                lowered_condition.type_id.0, subject.type_id.0
            ),
        ));
    }
    let bool_type = checked_type_map
        .get(&typed_package.program.builtin_types().bool_)
        .copied()
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "lowered workspace lost builtin bool while lowering when conditions",
            )
        })?;
    let eq_intrinsic = fol_intrinsics::intrinsic_by_canonical_name("eq")
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "intrinsic registry lost '.eq(...)' while lowering when conditions",
            )
        })?
        .id;
    let result_local = cursor.allocate_local(bool_type, None);
    cursor.push_instr(
        Some(result_local),
        LoweredInstrKind::IntrinsicCall {
            intrinsic: eq_intrinsic,
            args: vec![subject.local_id, lowered_condition.local_id],
        },
    )?;
    Ok(LoweredValue {
        local_id: result_local,
        type_id: bool_type,
        recoverable_error_type: None,
    })
}

fn lower_when_branch_value(
    cursor: &mut RoutineCursor<'_>,
    join_local: &mut Option<LoweredValue>,
    branch_value: Option<LoweredValue>,
    join_block: LoweredBlockId,
) -> Result<(), LoweringError> {
    match branch_value {
        Some(branch_value) => {
            let destination = if let Some(existing) = join_local {
                if existing.type_id != branch_value.type_id {
                    return Err(LoweringError::with_kind(
                        LoweringErrorKind::InvalidInput,
                        "value-producing when branches do not agree on one lowered join type",
                    ));
                }
                *existing
            } else {
                let local_id = cursor.allocate_local(branch_value.type_id, None);
                let value = LoweredValue {
                    local_id,
                    type_id: branch_value.type_id,
                    recoverable_error_type: None,
                };
                *join_local = Some(value);
                value
            };
            cursor.push_instr(
                None,
                crate::control::LoweredInstrKind::StoreLocal {
                    local: destination.local_id,
                    value: branch_value.local_id,
                },
            )?;
            if !cursor.current_block_terminated()? {
                cursor.terminate_current_block(crate::LoweredTerminator::Jump {
                    target: join_block,
                })?;
            }
            Ok(())
        }
        None if cursor.current_block_terminated()? => Ok(()),
        None => Err(LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "value-producing when branches must yield a value or terminate early",
        )),
    }
}

/// Resolve the payload binding of an `on(v)` shell-choice branch: the value
/// binding declared in the on-branch scope and its lowered payload type.
fn lower_on_branch_payload(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    source_unit_id: SourceUnitId,
    channel: &AstNode,
) -> Result<(fol_resolver::SymbolId, LoweredTypeId), LoweringError> {
    let (name, syntax_id) = match channel {
        AstNode::Identifier {
            name,
            syntax_id: Some(syntax_id),
        } => (name, *syntax_id),
        _ => {
            return Err(LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "an 'on' branch requires a payload binding name, e.g. 'on(value)'",
            ))
        }
    };
    let on_scope = typed_package
        .program
        .resolved()
        .scope_for_syntax(syntax_id)
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "'on' branch lost its resolver scope during lowering",
            )
        })?;
    let symbol = crate::decls::find_symbol_in_scope_or_descendants(
        &typed_package.program,
        source_unit_id,
        on_scope,
        SymbolKind::ValueBinding,
        name,
    )
    .ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            format!("'on' binding '{name}' does not retain a lowering symbol"),
        )
    })?;
    let payload_type = typed_package
        .program
        .typed_symbol(symbol)
        .and_then(|sym| sym.declared_type)
        .and_then(|checked| checked_type_map.get(&checked).copied())
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                format!("'on' binding '{name}' does not retain a lowered type"),
            )
        })?;
    Ok((symbol, payload_type))
}

pub(crate) fn when_case_condition_and_body(
    case: &fol_parser::ast::WhenCase,
) -> Result<(&AstNode, &[AstNode]), LoweringError> {
    match case {
        fol_parser::ast::WhenCase::Case { condition, body }
        | fol_parser::ast::WhenCase::Is {
            value: condition,
            body,
        } => Ok((condition, body.as_slice())),
        fol_parser::ast::WhenCase::In { .. }
        | fol_parser::ast::WhenCase::Has { .. }
        | fol_parser::ast::WhenCase::On { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "membership when/in/has branches and channel when/on branches are outside the shipped contract; typecheck should reject them (use select for channels)",
        )),
        fol_parser::ast::WhenCase::Of { .. } => Err(LoweringError::with_kind(
            LoweringErrorKind::Unsupported,
            "type-matching when/of branches are not lowered in this slice yet",
        )),
    }
}

fn strip_comments_ast(mut node: &AstNode) -> &AstNode {
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner;
    }
    node
}

fn strip_borrow_and_owned_type(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    mut ty: LoweredTypeId,
) -> LoweredTypeId {
    for _ in 0..8 {
        match type_table.get(ty) {
            Some(
                crate::LoweredType::Borrowed { inner, .. } | crate::LoweredType::Owned { inner },
            ) => {
                ty = *inner;
            }
            Some(crate::LoweredType::Named {
                package, symbol, ..
            }) => {
                if let Some(target) = decl_index.alias_target(package, *symbol) {
                    ty = target;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    ty
}

fn is_lowered_entry_type(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    ty: LoweredTypeId,
) -> bool {
    let stripped = strip_borrow_and_owned_type(type_table, decl_index, ty);
    match type_table.get(stripped) {
        Some(crate::LoweredType::Entry { .. }) => true,
        Some(crate::LoweredType::Named {
            package, symbol, ..
        }) => decl_index.is_entry_type(package, *symbol),
        _ => false,
    }
}

fn is_lowered_int_type(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    ty: LoweredTypeId,
) -> bool {
    let stripped = strip_borrow_and_owned_type(type_table, decl_index, ty);
    matches!(
        type_table.get(stripped),
        Some(crate::LoweredType::Builtin(crate::LoweredBuiltinType::Int(
            _
        )))
    )
}

/// Bind the name of an `on(v)` arm to the payload of the shell in `subject`,
/// taking the payload out or viewing it as the type of the name says.
#[allow(clippy::too_many_arguments)]
fn bind_on_payload(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    subject: &LoweredValue,
    symbol: SymbolId,
    payload_type: LoweredTypeId,
) -> Result<(), LoweringError> {
    let is_view = |type_id| {
        matches!(
            type_table.get(type_id),
            Some(crate::LoweredType::Borrowed { .. })
        )
    };
    let view_of = |inner| {
        type_table.find(&crate::LoweredType::Borrowed {
            inner,
            mutable: false,
        })
    };
    let shell_type = match type_table.get(subject.type_id) {
        Some(crate::LoweredType::Borrowed { inner, .. }) => *inner,
        _ => subject.type_id,
    };
    let holds_payload = matches!(
        type_table.get(shell_type),
        Some(
            crate::LoweredType::Optional { inner } | crate::LoweredType::Error { inner: Some(inner) }
        ) if *inner == payload_type
    );
    let mut shell = subject.local_id;
    let mut payload = payload_type;
    if is_view(subject.type_id) && holds_payload {
        payload = view_of(payload_type).unwrap_or(payload_type);
    } else if !holds_payload && !is_view(subject.type_id) {
        let type_id = view_of(subject.type_id).ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "the scrutinee of an 'on' branch does not retain a borrowed shell type",
            )
        })?;
        shell = cursor.allocate_local(type_id, None);
        cursor.push_instr(
            Some(shell),
            LoweredInstrKind::ConstructBorrow {
                type_id,
                owner: subject.local_id,
                path: Vec::new(),
                mutable: false,
            },
        )?;
    }
    let local = cursor.allocate_local(payload, None);
    cursor.push_instr(
        Some(local),
        LoweredInstrKind::UnwrapShell { operand: shell },
    )?;
    cursor.routine.local_symbols.insert(symbol, local);
    if let Some(crate::LoweredType::Borrowed { inner, .. }) = type_table.get(payload) {
        super::payloads::note_view(
            typed_package,
            type_table,
            decl_index,
            cursor,
            symbol,
            local,
            shell_type,
            *inner,
        );
    }
    Ok(())
}

/// Makes the name of an entry arm look at the payload that the switch bound.
fn view_entry_payload(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    binding: Option<(SymbolId, LoweredTypeId, ScopeId)>,
) -> Result<(), LoweringError> {
    let Some((symbol, payload, _)) =
        binding.filter(|(symbol, ..)| typed_package.program.payload_view(*symbol).is_some())
    else {
        return Ok(());
    };
    if let Some(local) = cursor.routine.local_symbols.get(&symbol).copied() {
        super::payloads::view_local(
            typed_package,
            type_table,
            decl_index,
            cursor,
            symbol,
            local,
            payload,
        )?;
    }
    Ok(())
}

/// Reads a value that is a borrow of a number, truth or character.
pub(crate) fn read_lent_number(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    subject: LoweredValue,
) -> Result<LoweredValue, LoweringError> {
    let Some(crate::LoweredType::Borrowed { inner, .. }) = type_table.get(subject.type_id) else {
        return Ok(subject);
    };
    match type_table.get(strip_borrow_and_owned_type(type_table, decl_index, *inner)) {
        Some(crate::LoweredType::Builtin(builtin))
            if !matches!(builtin, crate::LoweredBuiltinType::Str) =>
        {
            super::containers::apply_expected_shell_wrap(
                type_table,
                decl_index,
                cursor,
                Some(*inner),
                subject,
            )
        }
        _ => Ok(subject),
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_switch_scrutinee(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expr: &AstNode,
) -> Result<LoweredValue, LoweringError> {
    if let AstNode::OwnershipOp {
        options, operand, ..
    } = strip_comments_ast(expr)
    {
        if options.contains(&fol_parser::ast::OwnershipOption::Borrow) {
            if let Some((owner, path, target_ty)) = super::expressions::lower_lent_place_path(
                typed_package,
                type_table,
                checked_type_map,
                current_identity,
                decl_index,
                cursor,
                source_unit_id,
                scope_id,
                operand,
            )? {
                if path.is_empty() {
                    let owner_ty = cursor
                        .routine
                        .locals
                        .get(owner)
                        .and_then(|local| local.type_id)
                        .unwrap_or(target_ty);
                    return Ok(LoweredValue {
                        local_id: owner,
                        type_id: owner_ty,
                        recoverable_error_type: None,
                    });
                }
                if let Some(borrow_ty) = type_table.find(&crate::LoweredType::Borrowed {
                    inner: target_ty,
                    mutable: false,
                }) {
                    let borrow_local = cursor.allocate_local(borrow_ty, None);
                    cursor.push_instr(
                        Some(borrow_local),
                        LoweredInstrKind::ConstructBorrow {
                            type_id: borrow_ty,
                            owner,
                            path,
                            mutable: false,
                        },
                    )?;
                    return Ok(LoweredValue {
                        local_id: borrow_local,
                        type_id: borrow_ty,
                        recoverable_error_type: None,
                    });
                }
            }
        }
    }
    let stripped = strip_comments_ast(expr);
    if let Some((view, _)) = super::expressions::lower_entry_view(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        stripped,
    )? {
        return Ok(view);
    }
    if matches!(
        stripped,
        AstNode::Identifier { .. } | AstNode::FieldAccess { .. } | AstNode::IndexAccess { .. }
    ) {
        let mark = cursor.instruction_mark();
        if let Some((owner, path, target_ty)) = super::expressions::lower_local_place_path(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            stripped,
        )? {
            let target_is_move_shell = !cursor.routine.mutex_params.contains(&owner)
                && type_table.moves_on_transfer(target_ty)
                && matches!(
                    type_table.get(target_ty),
                    Some(crate::LoweredType::Optional { .. } | crate::LoweredType::Error { .. })
                );
            if target_is_move_shell && path.is_empty() {
                return Ok(LoweredValue {
                    local_id: owner,
                    type_id: target_ty,
                    recoverable_error_type: None,
                });
            }
            if target_is_move_shell {
                if let Some(borrow_ty) = type_table.find(&crate::LoweredType::Borrowed {
                    inner: target_ty,
                    mutable: false,
                }) {
                    let borrow_local = cursor.allocate_local(borrow_ty, None);
                    cursor.push_instr(
                        Some(borrow_local),
                        LoweredInstrKind::ConstructBorrow {
                            type_id: borrow_ty,
                            owner,
                            path,
                            mutable: false,
                        },
                    )?;
                    return Ok(LoweredValue {
                        local_id: borrow_local,
                        type_id: borrow_ty,
                        recoverable_error_type: None,
                    });
                }
            }
        }
        cursor.discard_instructions_after(mark);
    }
    lower_expression_observed(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        None,
        expr,
    )
}

enum PlannedSwitchArm<'a> {
    Int {
        value: i64,
        body: &'a [AstNode],
    },
    Entry {
        variant: String,
        binding: Option<(fol_resolver::SymbolId, LoweredTypeId, ScopeId)>,
        arm_scope: Option<ScopeId>,
        body: &'a [AstNode],
    },
}

fn extract_const_int(
    typed_package: &fol_typecheck::TypedPackage,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    node: &AstNode,
) -> Option<i64> {
    match strip_comments_ast(node) {
        AstNode::Literal(Literal::Integer(value)) => i64::try_from(*value).ok(),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Neg,
            operand,
        } => {
            if let AstNode::Literal(Literal::Integer(value)) = strip_comments_ast(operand) {
                if *value == (i64::MAX as u128) + 1 {
                    return Some(i64::MIN);
                }
            }
            extract_const_int(typed_package, current_identity, decl_index, operand)
                .and_then(i64::checked_neg)
        }
        AstNode::Identifier {
            name,
            syntax_id: Some(syntax_id),
        } => {
            let resolved = typed_package.program.resolved();
            let symbol_id = resolved
                .reference_at(*syntax_id, fol_resolver::ReferenceKind::Identifier)?
                .resolved?;
            if let Some(constant) = resolved.foreign_constant(symbol_id) {
                return i64::try_from(constant.value).ok();
            }
            let symbol = resolved.symbol(symbol_id)?;
            if !matches!(
                symbol.kind,
                SymbolKind::ValueBinding | SymbolKind::LabelBinding
            ) {
                return None;
            }
            let (target_identity, target_symbol) = symbol
                .mounted_from
                .as_ref()
                .map(|provenance| (&provenance.package_identity, provenance.foreign_symbol))
                .unwrap_or((current_identity, symbol_id));
            if let Some(value) = decl_index.global_const_int(target_identity, target_symbol) {
                return Some(value);
            }
            let unit = resolved.syntax().source_units.get(symbol.source_unit.0)?;
            for item in &unit.items {
                match &item.node {
                    AstNode::VarDecl {
                        name: decl_name,
                        value: Some(init),
                        options,
                        ..
                    } if decl_name == name
                        && options.contains(&fol_parser::ast::VarOption::Immutable) =>
                    {
                        return extract_const_int(
                            typed_package,
                            current_identity,
                            decl_index,
                            init,
                        );
                    }
                    AstNode::LabDecl {
                        name: decl_name,
                        value: Some(init),
                        ..
                    } if decl_name == name => {
                        return extract_const_int(
                            typed_package,
                            current_identity,
                            decl_index,
                            init,
                        );
                    }
                    _ => {}
                }
            }
            None
        }
        AstNode::QualifiedIdentifier { path } => {
            let syntax_id = path.syntax_id()?;
            let resolved = typed_package.program.resolved();
            let symbol_id = resolved
                .reference_at(syntax_id, fol_resolver::ReferenceKind::QualifiedIdentifier)?
                .resolved?;
            if let Some(constant) = resolved.foreign_constant(symbol_id) {
                return i64::try_from(constant.value).ok();
            }
            let symbol = resolved.symbol(symbol_id)?;
            if !matches!(
                symbol.kind,
                SymbolKind::ValueBinding | SymbolKind::LabelBinding
            ) {
                return None;
            }
            let (target_identity, target_symbol) = symbol
                .mounted_from
                .as_ref()
                .map(|provenance| (&provenance.package_identity, provenance.foreign_symbol))
                .unwrap_or((current_identity, symbol_id));
            decl_index.global_const_int(target_identity, target_symbol)
        }
        _ => None,
    }
}

fn plan_entry_switch_arms<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    source_unit_id: SourceUnitId,
    cases: &'a [fol_parser::ast::WhenCase],
) -> Result<Option<Vec<PlannedSwitchArm<'a>>>, LoweringError> {
    let resolved = typed_package.program.resolved();
    let mut planned = Vec::with_capacity(cases.len());
    let mut seen_variants = std::collections::BTreeSet::new();
    for case in cases {
        let (cond, body) = match case {
            fol_parser::ast::WhenCase::Is { value, body } => (value, body.as_slice()),
            fol_parser::ast::WhenCase::Case { condition, body } => (condition, body.as_slice()),
            _ => return Ok(None),
        };
        match strip_comments_ast(cond) {
            AstNode::QualifiedFunctionCall { path, args, .. } => {
                let Some(syntax_id) = path.syntax_id() else {
                    return Ok(None);
                };
                let Some(symbol_id) = resolved
                    .reference_at(
                        syntax_id,
                        fol_resolver::ReferenceKind::QualifiedFunctionCall,
                    )
                    .and_then(|r| r.resolved)
                else {
                    return Ok(None);
                };
                if !resolved
                    .symbol(symbol_id)
                    .is_some_and(|s| matches!(s.kind, SymbolKind::Type | SymbolKind::Alias))
                {
                    return Ok(None);
                }
                let Some(variant) = path.segments.last().cloned() else {
                    return Ok(None);
                };
                if !seen_variants.insert(variant.clone()) {
                    return Ok(None);
                }
                let arm_scope = resolved.scope_for_syntax(syntax_id);
                let binding = match args.as_slice() {
                    [AstNode::Identifier {
                        name,
                        syntax_id: Some(binding_syntax_id),
                    }] if name != "_" => {
                        let scope =
                            resolved
                                .scope_for_syntax(*binding_syntax_id)
                                .ok_or_else(|| {
                                    LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                format!("entry pattern binding '{name}' lost its resolver scope"),
                            )
                                })?;
                        let binding_symbol = crate::decls::find_symbol_in_scope_or_descendants(
                            &typed_package.program,
                            source_unit_id,
                            scope,
                            SymbolKind::ValueBinding,
                            name,
                        )
                        .ok_or_else(|| {
                            LoweringError::with_kind(
                                LoweringErrorKind::InvalidInput,
                                format!("entry pattern binding '{name}' lost its lowering symbol"),
                            )
                        })?;
                        let program = &typed_package.program;
                        let payload_type = program
                            .payload_view(binding_symbol)
                            .map(|view| view.payload)
                            .or_else(|| program.typed_symbol(binding_symbol)?.declared_type)
                            .and_then(|checked| checked_type_map.get(&checked).copied())
                            .ok_or_else(|| {
                                LoweringError::with_kind(
                                    LoweringErrorKind::InvalidInput,
                                    format!(
                                        "entry pattern binding '{name}' lost its lowered payload type"
                                    ),
                                )
                            })?;
                        Some((binding_symbol, payload_type, scope))
                    }
                    _ => None,
                };
                planned.push(PlannedSwitchArm::Entry {
                    variant,
                    binding,
                    arm_scope,
                    body,
                });
            }
            AstNode::QualifiedIdentifier { path } => {
                let Some(syntax_id) = path.syntax_id() else {
                    return Ok(None);
                };
                let Some(symbol_id) = resolved
                    .reference_at(syntax_id, fol_resolver::ReferenceKind::QualifiedIdentifier)
                    .and_then(|r| r.resolved)
                else {
                    return Ok(None);
                };
                if !resolved
                    .symbol(symbol_id)
                    .is_some_and(|s| matches!(s.kind, SymbolKind::Type | SymbolKind::Alias))
                {
                    return Ok(None);
                }
                let Some(variant) = path.segments.last().cloned() else {
                    return Ok(None);
                };
                if !seen_variants.insert(variant.clone()) {
                    return Ok(None);
                }
                planned.push(PlannedSwitchArm::Entry {
                    variant,
                    binding: None,
                    arm_scope: None,
                    body,
                });
            }
            AstNode::FieldAccess { field, .. } => {
                if !seen_variants.insert(field.clone()) {
                    return Ok(None);
                }
                planned.push(PlannedSwitchArm::Entry {
                    variant: field.clone(),
                    binding: None,
                    arm_scope: None,
                    body,
                });
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(planned))
}

fn plan_int_switch_arms<'a>(
    typed_package: &fol_typecheck::TypedPackage,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cases: &'a [fol_parser::ast::WhenCase],
) -> Option<Vec<PlannedSwitchArm<'a>>> {
    if cases.len() < 2 {
        return None;
    }
    let mut planned = Vec::with_capacity(cases.len());
    let mut seen = std::collections::BTreeSet::new();
    for case in cases {
        let (cond, body) = match case {
            fol_parser::ast::WhenCase::Case { condition, body } => (condition, body.as_slice()),
            fol_parser::ast::WhenCase::Is { value, body } => (value, body.as_slice()),
            _ => return None,
        };
        let value = extract_const_int(typed_package, current_identity, decl_index, cond)?;
        if !seen.insert(value) {
            return None;
        }
        planned.push(PlannedSwitchArm::Int { value, body });
    }
    Some(planned)
}

#[allow(clippy::too_many_arguments)]
fn try_lower_when_statement_switch(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    subject: &LoweredValue,
    cases: &[fol_parser::ast::WhenCase],
    default: Option<&[AstNode]>,
) -> Result<bool, LoweringError> {
    let mut is_int_switch = false;
    let planned = if is_lowered_entry_type(type_table, decl_index, subject.type_id) {
        plan_entry_switch_arms(typed_package, checked_type_map, source_unit_id, cases)?
    } else if is_lowered_int_type(type_table, decl_index, subject.type_id) {
        is_int_switch = true;
        plan_int_switch_arms(typed_package, current_identity, decl_index, cases)
    } else {
        None
    };
    let Some(planned) = planned else {
        return Ok(false);
    };

    let mut switch_cases = Vec::with_capacity(planned.len());
    let mut arm_blocks = Vec::with_capacity(planned.len());
    for arm in &planned {
        let block = cursor.create_block();
        let switch_case = match arm {
            PlannedSwitchArm::Int { value, .. } => crate::LoweredSwitchCase::Int(*value),
            PlannedSwitchArm::Entry {
                variant, binding, ..
            } => {
                let payload_binding = binding.map(|(sym, payload_ty, _)| {
                    let local = cursor.allocate_local(payload_ty, None);
                    cursor.routine.local_symbols.insert(sym, local);
                    local
                });
                crate::LoweredSwitchCase::EntryVariant {
                    variant: variant.clone(),
                    payload_binding,
                }
            }
        };
        switch_cases.push((switch_case, block));
        arm_blocks.push(block);
    }
    let mut after_block = None;
    let default_block = match default {
        Some(_) => Some(cursor.create_block()),
        None if is_int_switch => {
            let after = ensure_after_block(cursor, &mut after_block);
            Some(after)
        }
        None => None,
    };
    cursor.terminate_current_block(crate::LoweredTerminator::Switch {
        scrutinee: subject.local_id,
        cases: switch_cases,
        default: default_block,
    })?;
    for (arm, block) in planned.iter().zip(arm_blocks.into_iter()) {
        cursor.switch_block(block)?;
        let (body, body_scope) = match arm {
            PlannedSwitchArm::Int { body, .. } => (
                *body,
                inline_body_scope(typed_package, scope_id, body).unwrap_or(scope_id),
            ),
            PlannedSwitchArm::Entry {
                binding,
                arm_scope,
                body,
                ..
            } => {
                view_entry_payload(typed_package, type_table, decl_index, cursor, *binding)?;
                let scope = binding
                    .map(|(_, _, scope)| scope)
                    .or(*arm_scope)
                    .or_else(|| inline_body_scope(typed_package, scope_id, body))
                    .unwrap_or(scope_id);
                (*body, scope)
            }
        };
        lower_body_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            body_scope,
            body,
            DeferScopeKind::Ordinary,
        )?;
        if !cursor.current_block_terminated()? {
            let after = ensure_after_block(cursor, &mut after_block);
            cursor.terminate_current_block(crate::LoweredTerminator::Jump { target: after })?;
        }
    }

    if let (Some(default_body), Some(default_block)) = (default, default_block) {
        cursor.switch_block(default_block)?;
        lower_default_when_body(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            scope_id,
            default_body,
            &mut after_block,
        )?;
    }

    if let Some(after) = after_block {
        cursor.switch_block(after)?;
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn try_lower_when_expression_switch(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    subject: &LoweredValue,
    cases: &[fol_parser::ast::WhenCase],
    default: Option<&[AstNode]>,
    expected_type: Option<LoweredTypeId>,
) -> Result<Option<LoweredValue>, LoweringError> {
    let planned = if is_lowered_entry_type(type_table, decl_index, subject.type_id) {
        plan_entry_switch_arms(typed_package, checked_type_map, source_unit_id, cases)?
    } else if is_lowered_int_type(type_table, decl_index, subject.type_id) && default.is_some() {
        plan_int_switch_arms(typed_package, current_identity, decl_index, cases)
    } else {
        None
    };
    let Some(planned) = planned else {
        return Ok(None);
    };

    let join_block = cursor.create_block();
    let mut join_local = None;
    let mut switch_cases = Vec::with_capacity(planned.len());
    let mut arm_blocks = Vec::with_capacity(planned.len());
    for arm in &planned {
        let block = cursor.create_block();
        let switch_case = match arm {
            PlannedSwitchArm::Int { value, .. } => crate::LoweredSwitchCase::Int(*value),
            PlannedSwitchArm::Entry {
                variant, binding, ..
            } => {
                let payload_binding = binding.map(|(sym, payload_ty, _)| {
                    let local = cursor.allocate_local(payload_ty, None);
                    cursor.routine.local_symbols.insert(sym, local);
                    local
                });
                crate::LoweredSwitchCase::EntryVariant {
                    variant: variant.clone(),
                    payload_binding,
                }
            }
        };
        switch_cases.push((switch_case, block));
        arm_blocks.push(block);
    }
    let default_block = default.map(|_| cursor.create_block());
    cursor.terminate_current_block(crate::LoweredTerminator::Switch {
        scrutinee: subject.local_id,
        cases: switch_cases,
        default: default_block,
    })?;

    for (arm, block) in planned.iter().zip(arm_blocks.into_iter()) {
        cursor.switch_block(block)?;
        let (body, body_scope) = match arm {
            PlannedSwitchArm::Int { body, .. } => (
                *body,
                inline_body_scope(typed_package, scope_id, body).unwrap_or(scope_id),
            ),
            PlannedSwitchArm::Entry {
                binding,
                arm_scope,
                body,
                ..
            } => {
                view_entry_payload(typed_package, type_table, decl_index, cursor, *binding)?;
                let scope = binding
                    .map(|(_, _, scope)| scope)
                    .or(*arm_scope)
                    .or_else(|| inline_body_scope(typed_package, scope_id, body))
                    .unwrap_or(scope_id);
                (*body, scope)
            }
        };
        cursor.taken_value = Some(expected_type);
        let branch_value = lower_value_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            body_scope,
            body,
        )?;
        lower_when_branch_value(cursor, &mut join_local, branch_value, join_block)?;
    }

    if let (Some(default_body), Some(default_block)) = (default, default_block) {
        cursor.switch_block(default_block)?;
        let default_scope =
            inline_body_scope(typed_package, scope_id, default_body).unwrap_or(scope_id);
        cursor.taken_value = Some(expected_type);
        let default_value = lower_value_sequence(
            typed_package,
            type_table,
            checked_type_map,
            current_identity,
            decl_index,
            cursor,
            source_unit_id,
            default_scope,
            default_body,
        )?;
        lower_when_branch_value(cursor, &mut join_local, default_value, join_block)?;
    }

    cursor.switch_block(join_block)?;
    let value = join_local.ok_or_else(|| {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "value-producing when did not retain a lowered join value",
        )
    })?;
    Ok(Some(value))
}

fn direct_identifier_name(node: &AstNode) -> Option<&str> {
    match node {
        AstNode::Identifier { name, .. } => Some(name.as_str()),
        AstNode::Commented { node, .. } => direct_identifier_name(node),
        _ => None,
    }
}

/// Whether `name` is a spelling of the canonical name `target`.
fn is_named(name: &str, target: &str) -> bool {
    fol_types::canonical_identifier_key(name) == target
}

/// Whether an assignment in `node` gives the whole variable `name` a value.
fn ast_assigns_name(node: &AstNode, name: &str) -> bool {
    let mut found = matches!(node, AstNode::Assignment { target, .. }
        if direct_identifier_name(target)
            .is_some_and(|one| is_named(one, &fol_types::canonical_identifier_key(name))));
    node.for_each_child(&mut |child| found = found || ast_assigns_name(child, name));
    found
}

fn ast_may_mutate_name(body: &[AstNode], condition: Option<&AstNode>, target: &str) -> bool {
    fn mentions_name(node: &AstNode, target: &str) -> bool {
        match node {
            AstNode::Identifier { name, .. } => return is_named(name, target),
            AstNode::QualifiedIdentifier { path } => {
                if path
                    .segments
                    .first()
                    .is_some_and(|seg| is_named(seg, target))
                {
                    return true;
                }
            }
            AstNode::AnonymousFun { captures, .. }
            | AstNode::AnonymousPro { captures, .. }
            | AstNode::Dfr { captures, .. }
            | AstNode::Edf { captures, .. } => {
                if captures.iter().any(|cap| is_named(&cap.name, target)) {
                    return true;
                }
            }
            _ => {}
        }
        let mut found = false;
        node.for_each_child(&mut |child| {
            if !found && mentions_name(child, target) {
                found = true;
            }
        });
        found
    }

    let target = &fol_types::canonical_identifier_key(target);
    condition.is_some_and(|cond| mentions_name(cond, target))
        || body.iter().any(|stmt| mentions_name(stmt, target))
}
