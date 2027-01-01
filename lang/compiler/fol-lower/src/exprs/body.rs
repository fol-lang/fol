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
use super::flow::{lower_loop_statement, lower_when_statement};
use crate::{ids::LoweredTypeId, LoweredPackage, LoweredRoutine, LoweringError, LoweringErrorKind};
use fol_intrinsics::{select_intrinsic, IntrinsicSurface};
use fol_parser::ast::{AstNode, BinaryOperator, ChannelEndpoint, SyntaxNodeId};
use fol_resolver::{PackageIdentity, ReferenceKind, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use std::collections::BTreeMap;

/// A routine whose body waits to be lowered.
struct PendingBody<'a> {
    package: &'a fol_typecheck::TypedPackage,
    routine: crate::LoweredRoutineId,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    nodes: &'a [AstNode],
}

/// Lowers the bodies of all routines, on several threads where it pays off.
///
/// The closures of a body are numbered after those of the bodies before it: a
/// body with closures is lowered once to count them and again with the numbers.
pub(crate) fn lower_routine_bodies<'a>(
    typed_packages: impl Iterator<Item = &'a fol_typecheck::TypedPackage>,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    packages: &mut BTreeMap<PackageIdentity, LoweredPackage>,
    next_routine_index: &mut usize,
) -> Result<(), Vec<LoweringError>> {
    const LEAST_NODES: usize = 64;
    let mut owners = Vec::new();
    let mut pending = Vec::new();
    for package in typed_packages {
        if let Some(lowered) = packages.get(&package.identity) {
            pending.extend(pending_bodies(package, decl_index, lowered));
            owners.resize(pending.len(), &package.identity);
        }
    }

    let lower = |body: &PendingBody, first: usize| {
        let package = &packages[&body.package.identity];
        let mut routine = package.routine_decls[&body.routine].clone();
        let types = &package.checked_type_map;
        let closures = lower_body_nodes(type_table, types, decl_index, body, &mut routine, first)?;
        Ok((routine, closures))
    };
    let first = *next_routine_index;
    let weight = |body: &&Result<PendingBody, _>| body.as_ref().map_or(1, |it| 1 + it.nodes.len());
    let bodies = pending.iter().collect();
    let lowered = fol_stack::map_weighed(bodies, LEAST_NODES, weight, |body| {
        body.as_ref()
            .map_err(LoweringError::clone)
            .and_then(|body| lower(body, first))
    });

    let mut numbered = Vec::new();
    for (body, lowered) in pending.iter().zip(lowered) {
        let start = *next_routine_index;
        *next_routine_index += lowered
            .as_ref()
            .map_or(0, |(_, closures): &(_, Vec<_>)| closures.len());
        let is_moved = start != first && start != *next_routine_index;
        let again = body.as_ref().ok().filter(|_| is_moved);
        numbered.push((lowered, again.map(|body| (body, start))));
    }
    let weight = |(_, again): &(_, Option<(&PendingBody, _)>)| {
        again.as_ref().map_or(0, |(body, _)| 1 + body.nodes.len())
    };
    let lowered = fol_stack::map_weighed(numbered, LEAST_NODES, weight, |(lowered, again)| {
        again.map_or(lowered, |(body, start)| lower(body, start))
    });

    let mut errors = Vec::new();
    let mut failed = None;
    for (owner, lowered) in owners.into_iter().zip(lowered) {
        match lowered {
            Ok((routine, closures)) => {
                let package = packages
                    .get_mut(owner)
                    .expect("the package was found before");
                let owner = routine.id;
                package.routine_decls.insert(routine.id, routine);
                for (number, mut closure) in closures.into_iter().enumerate() {
                    closure.key = Some(crate::RoutineKey::Inner(owner, number));
                    package.routines.push(closure.id);
                    package.routine_decls.insert(closure.id, closure);
                }
            }
            Err(error) if *failed.get_or_insert(owner) == owner => errors.push(error),
            Err(_) => {}
        }
    }
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors),
    }
}

/// Finds the bodies to lower in a package, or why one cannot be lowered.
fn pending_bodies<'a>(
    package: &'a fol_typecheck::TypedPackage,
    decl_index: &WorkspaceDeclIndex,
    lowered: &LoweredPackage,
) -> Vec<Result<PendingBody<'a>, LoweringError>> {
    let resolved = package.program.resolved();
    let mut found = Vec::new();
    for (index, source_unit) in resolved.syntax().source_units.iter().enumerate() {
        if source_unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(index);
        let items = source_unit.items.iter();
        for item in items.filter(|item| !item.node.is_erased_declaration()) {
            // The default bodies of a standard lie inside of its declaration.
            let members = match &item.node {
                AstNode::StdDecl { body, .. } => body.as_slice(),
                node => std::slice::from_ref(node),
            };
            for (name, syntax_id, nodes) in members.iter().filter_map(routine_body) {
                let invalid = |lacks: &str| {
                    let message = format!("routine '{name}' does not {lacks}");
                    LoweringError::with_kind(LoweringErrorKind::InvalidInput, message)
                };
                let find = || {
                    let symbol_id = crate::decls::find_routine_symbol_for_item(
                        &package.program,
                        source_unit_id,
                        name,
                        syntax_id,
                    )
                    .ok_or_else(|| invalid("retain a local lowering symbol"))?;
                    let scope_id = syntax_id
                        .and_then(|syntax_id| resolved.scope_for_syntax(syntax_id))
                        .ok_or_else(|| invalid("retain typed scope information"))?;
                    let routine = decl_index
                        .routine_id_for_symbol(&package.identity, symbol_id)
                        .ok_or_else(|| invalid("map to a lowered routine shell"))?;
                    Ok(PendingBody {
                        package,
                        routine,
                        source_unit_id,
                        scope_id,
                        nodes,
                    })
                };
                let body = find();
                let is_absent =
                    |body: &PendingBody| !lowered.routine_decls.contains_key(&body.routine);
                if !body.as_ref().is_ok_and(is_absent) {
                    found.push(body);
                }
            }
        }
    }
    found
}

/// The name, the syntax and the body of a routine that has one.
fn routine_body(node: &AstNode) -> Option<(&str, Option<SyntaxNodeId>, &[AstNode])> {
    let (name, syntax_id, body) = match node {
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
        }
        | AstNode::AsmDecl {
            name,
            syntax_id,
            fallback: Some(body),
            ..
        } => (name, syntax_id, body),
        AstNode::Commented { node, .. } => {
            return routine_body(node);
        }
        _ => return None,
    };
    (!body.is_empty()).then_some((name, *syntax_id, body))
}

fn lower_body_nodes(
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    decl_index: &WorkspaceDeclIndex,
    body: &PendingBody,
    routine: &mut LoweredRoutine,
    next_routine_index: usize,
) -> Result<Vec<LoweredRoutine>, LoweringError> {
    let entry_block = routine.entry_block;
    let returns_unit = matches!(
        routine.signature.and_then(|id| type_table.get(id)),
        Some(crate::LoweredType::Routine(signature)) if signature.return_type.is_none()
    );
    let mut cursor = RoutineCursor::new(routine, entry_block);
    cursor.next_routine_index = next_routine_index;
    cursor.routine.body_result = lower_sequence(
        body.package,
        type_table,
        checked_type_map,
        &body.package.identity,
        decl_index,
        &mut cursor,
        body.source_unit_id,
        body.scope_id,
        body.nodes,
        DeferScopeKind::Ordinary,
        !returns_unit,
    )?
    .map(|value| value.local_id);
    if returns_unit && !cursor.current_block_terminated()? {
        cursor.terminate_current_block(crate::LoweredTerminator::Return { value: None })?;
    }
    Ok(cursor.anonymous_routines)
}

/// Lowers a body whose last value nobody uses.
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
) -> Result<(), LoweringError> {
    lower_sequence(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        nodes,
        defer_scope_kind,
        false,
    )
    .map(|_| ())
}

/// Lowers a body and hands its last value to the caller.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_value_sequence(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    nodes: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    lower_sequence(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        nodes,
        DeferScopeKind::Ordinary,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn lower_sequence(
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
    keeps_value: bool,
) -> Result<Option<LoweredValue>, LoweringError> {
    let taken_value = cursor.taken_value.take();
    let entry_depth = cursor.defer_scope_depth();
    cursor.push_defer_scope(defer_scope_kind);
    if entry_depth == 0 {
        register_owned_params(type_table, decl_index, cursor)?;
    }
    let mut final_value = None;
    let last = nodes
        .iter()
        .rposition(|node| !matches!(node, AstNode::Comment { .. }));

    for (index, node) in nodes.iter().enumerate() {
        cursor.begin_statement();
        cursor.taken_value = taken_value.filter(|_| last == Some(index));
        let from = cursor.local_mark();
        let value = lower_body_node(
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
        })?;
        let diverges = fol_typecheck::never_returns(&typed_package.program, node);
        if diverges && !cursor.current_block_terminated()? {
            cursor.terminate_current_block(crate::LoweredTerminator::Unreachable)?;
        }
        if value.is_some() {
            final_value = value;
        }
        if cursor.current_block_terminated()? {
            break;
        }
        let kept = value.filter(|_| keeps_value && Some(index) == last);
        release_temporaries(
            type_table,
            decl_index,
            cursor,
            from,
            kept.map(|value| value.local_id),
        )?;
        cursor.begin_statement();
    }
    cursor.taken_value = None;
    if cursor.current_block_terminated()? {
        final_value = None;
    }
    if let (Some(value), Some(expected)) = (final_value, taken_value) {
        if value.recoverable_error_type.is_none() {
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
            final_value
                .filter(|_| keeps_value)
                .map(|value| value.local_id),
        )?;
    }

    Ok(final_value)
}

/// Ends the lifetime of the unnamed values made since `from`, except `kept`.
pub(crate) fn release_temporaries(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    from: usize,
    kept: Option<crate::LoweredLocalId>,
) -> Result<(), LoweringError> {
    for local in cursor.temporaries(type_table, decl_index, from) {
        if Some(local) != kept {
            cursor.push_instr(None, crate::LoweredInstrKind::DropLocal { local })?;
        }
    }
    Ok(())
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

/// Registers the parameters that this routine owns and has to finalize.
fn register_owned_params(
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
) -> Result<(), LoweringError> {
    for param in cursor.routine.params.clone() {
        let owned = cursor
            .routine
            .locals
            .get(param)
            .and_then(|local| local.type_id)
            .is_some_and(|type_id| decl_index.owns_release(type_table, type_id));
        if owned && !cursor.routine.mutex_params.contains(&param) {
            cursor.register_lexical_drop(param)?;
        }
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
    kept: Option<crate::LoweredLocalId>,
) -> Result<(), LoweringError> {
    while cursor.defer_scope_depth() > target_depth {
        if cursor.current_block_terminated()? {
            cursor.pop_defer_scope();
            continue;
        }
        while let Some(deferred) = cursor.pop_top_defer_entry() {
            if !error_exit && deferred.error_only {
                for (_, local) in deferred.captured.into_iter().rev() {
                    cursor.push_instr(None, crate::LoweredInstrKind::DropLocal { local })?;
                }
                continue;
            }
            let mut outer = Vec::with_capacity(deferred.captured.len());
            for (symbol, local) in deferred.captured {
                outer.push((symbol, cursor.routine.local_symbols.insert(symbol, local)));
                let held = cursor.routine.locals.get(local);
                if let Some(type_id) = held.and_then(|local| local.type_id) {
                    if typed_package.program.payload_view(symbol).is_some() {
                        super::payloads::view_local(
                            typed_package,
                            type_table,
                            decl_index,
                            cursor,
                            symbol,
                            local,
                            type_id,
                        )?;
                    }
                    cursor.register_next_scope_cleanup(type_table, decl_index, local, type_id);
                }
            }
            lower_body_sequence(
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
            for (symbol, local) in outer {
                match local {
                    Some(local) => cursor.routine.local_symbols.insert(symbol, local),
                    None => cursor.routine.local_symbols.remove(&symbol),
                };
            }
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
        release_temporaries(type_table, decl_index, cursor, scope.statement_from, kept)?;
        lower_lexical_drops(cursor, scope.lexical_drops)?;
    }
    Ok(())
}

/// Takes the value of a `[mov]`, `[cpy]` or `[cln]` capture into a local that
/// only the deferred block reads.
#[allow(clippy::too_many_arguments)]
fn lower_deferred_capture(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    capture: &fol_parser::ast::RoutineCapture,
) -> Result<Option<(SymbolId, crate::LoweredLocalId)>, LoweringError> {
    let Some(operation) = capture
        .operation
        .filter(|operation| *operation != fol_parser::ast::OwnershipOption::Borrow)
    else {
        return Ok(None);
    };
    let Some(symbol) = capture
        .syntax_id
        .and_then(|syntax_id| {
            typed_package
                .program
                .resolved()
                .reference_at(syntax_id, ReferenceKind::Identifier)
        })
        .and_then(|reference| reference.resolved)
        .filter(|symbol| {
            cursor
                .routine
                .local_symbols
                .get(symbol)
                .is_some_and(|local| !cursor.routine.mutex_params.contains(local))
        })
    else {
        return Ok(None);
    };
    let taken = lower_expression(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        &AstNode::OwnershipOp {
            syntax_id: None,
            options: vec![operation],
            operand: Box::new(AstNode::Identifier {
                syntax_id: capture.syntax_id,
                name: capture.name.clone(),
            }),
        },
    )?;
    let held = cursor.allocate_local(taken.type_id, Some(capture.name.clone()));
    cursor.push_instr(
        None,
        crate::LoweredInstrKind::StoreLocal {
            local: held,
            value: taken.local_id,
        },
    )?;
    Ok(Some((symbol, held)))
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

#[allow(clippy::too_many_arguments)]
fn lower_all_active_defers(
    typed_package: &fol_typecheck::TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<fol_typecheck::CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    error_exit: bool,
    kept: Option<crate::LoweredLocalId>,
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
        kept,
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
        None,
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
        lowered,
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
        lowered,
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
                cursor.register_cleanup(type_table, decl_index, element_local, binding_type)?;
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
                    Some(lowered.local_id),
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
                    None,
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
            || fol_typecheck::arms_always_leave(
                &typed_package.program,
                cases,
                default.as_deref(),
            ) =>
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
            captures,
        }
        | AstNode::Edf {
            syntax_id,
            body,
            captures,
        } => {
            let error_only = matches!(node, AstNode::Edf { .. });
            let construct = if error_only { "edf block" } else { "dfr block" };
            let deferred_scope_id =
                nested_scope_for_syntax(typed_package, *syntax_id, scope_id, construct)?;
            let mut captured = Vec::new();
            for capture in captures {
                captured.extend(lower_deferred_capture(
                    typed_package,
                    type_table,
                    checked_type_map,
                    current_identity,
                    decl_index,
                    cursor,
                    source_unit_id,
                    scope_id,
                    capture,
                )?);
            }
            cursor.register_defer(
                source_unit_id,
                deferred_scope_id,
                body,
                error_only,
                captured,
            )?;
            Ok(None)
        }
        AstNode::Block {
            syntax_id,
            statements,
        } => {
            let block_scope_id =
                nested_scope_for_syntax(typed_package, *syntax_id, scope_id, "block")?;
            lower_body_sequence(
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
                );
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
            let has_receiver = decl_index.routine_has_receiver(&callee_identity, callee);
            let skipped = usize::from(has_receiver);
            let (mut lowered_args, deferred_receiver_borrow) = if has_receiver {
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
                super::expressions::leave_place(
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
                param_names.get(skipped..).unwrap_or(&[]),
                param_defaults.defaults.get(skipped..).unwrap_or(&[]),
                param_defaults
                    .variadic_index
                    .map(|index| index.saturating_sub(skipped)),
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
                            param_types.get(index + skipped).copied(),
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
                                    param_index + skipped,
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
            let result_type = super::helpers::call_result_type(
                typed_package,
                checked_type_map,
                result_type,
                error_type,
            );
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
