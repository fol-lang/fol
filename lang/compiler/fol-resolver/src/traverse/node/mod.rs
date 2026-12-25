mod inquiry;
mod proofs;
mod routines;
mod statements;
mod types;

use crate::{
    collect::{binding_names, insert_import_record, semantic_node},
    imports,
    model::{ResolvedProgram, ScopeKind, SymbolKind},
    ResolverError, ResolverErrorKind, ResolverSession, ScopeId, SourceUnitId,
};
use fol_parser::ast::{AstNode, CallSurface, ParsedTopLevel};

use super::references::{
    is_builtin_diagnostic_call, record_function_call_reference, record_identifier_reference,
    record_qualified_function_call_reference, record_qualified_identifier_reference,
};
use super::scope::{
    insert_generic_symbols, insert_local_named_symbol, insert_local_symbol,
    insert_local_symbol_with_origin,
};

#[derive(Debug, Clone, Copy)]
pub struct RoutineContext {
    pub this_available: bool,
}

pub fn traverse_top_level_item(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    _scope_id: ScopeId,
    item: &ParsedTopLevel,
) -> Result<(), ResolverError> {
    let Some(source_unit) = program.source_unit(source_unit_id) else {
        return Err(ResolverError::new(
            ResolverErrorKind::Internal,
            format!(
                "source unit {:?} not found during top-level traversal",
                source_unit_id
            ),
        ));
    };
    let traversal_scope = source_unit.scope_id;
    traverse_node(
        session,
        program,
        source_unit_id,
        traversal_scope,
        &item.node,
        true,
        None,
    )
}

pub fn traverse_node(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
    is_top_level_node: bool,
    routine_context: Option<RoutineContext>,
) -> Result<(), ResolverError> {
    // Traversal recurses with the AST; grow the stack in segments so deep
    // (but legal) nesting cannot overflow small worker-thread stacks.
    let found = fol_stack::maybe_grow(256 * 1024, 4 * 1024 * 1024, || {
        traverse_node_inner(
            session,
            program,
            source_unit_id,
            scope_id,
            node,
            is_top_level_node,
            routine_context,
        )
    });
    note_failure(session, found)
}

/// Collects a failure so that the traversal goes on behind it. Ghost and proof
/// code hands it to its caller.
fn note_failure(
    session: &mut ResolverSession,
    found: Result<(), ResolverError>,
) -> Result<(), ResolverError> {
    match found {
        Err(error) if session.ghost_depth == 0 => {
            session.failures.push(error);
            Ok(())
        }
        other => other,
    }
}

fn traverse_node_inner(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
    is_top_level_node: bool,
    routine_context: Option<RoutineContext>,
) -> Result<(), ResolverError> {
    match semantic_node(node) {
        AstNode::FunDecl {
            syntax_id,
            options,
            generics,
            receiver_type,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        }
        | AstNode::ProDecl {
            syntax_id,
            options,
            generics,
            receiver_type,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        } => {
            if !is_top_level_node {
                insert_local_named_symbol(
                    program,
                    source_unit_id,
                    scope_id,
                    node,
                    SymbolKind::Routine,
                )?;
            }
            let contracts: Vec<&AstNode> = options
                .iter()
                .filter_map(|opt| match opt {
                    fol_parser::ast::FunOption::Decreases(expr)
                    | fol_parser::ast::FunOption::Requires(expr)
                    | fol_parser::ast::FunOption::Ensures(expr) => Some(expr.as_ref()),
                    _ => None,
                })
                .collect();
            with_ghost_depth(session, node.is_erased_declaration(), |session| {
                routines::traverse_named_routine(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    syntax_id,
                    generics,
                    receiver_type,
                    captures,
                    params,
                    return_type,
                    error_type,
                    &contracts,
                    body,
                    inquiries,
                )
            })?;
        }
        AstNode::AsmDecl {
            syntax_id,
            options,
            params,
            return_type,
            fallback,
            ..
        } => {
            let contracts: Vec<&AstNode> = options
                .iter()
                .filter_map(|opt| match opt {
                    fol_parser::ast::AsmOption::Requires(expr)
                    | fol_parser::ast::AsmOption::Ensures(expr) => Some(expr.as_ref()),
                    _ => None,
                })
                .collect();
            let empty_generics: Vec<fol_parser::ast::Generic> = Vec::new();
            let empty_captures: Vec<fol_parser::ast::RoutineCapture> = Vec::new();
            let empty_inquiries: Vec<AstNode> = Vec::new();
            let empty_body: Vec<AstNode> = Vec::new();
            routines::traverse_named_routine(
                session,
                program,
                source_unit_id,
                scope_id,
                syntax_id,
                &empty_generics,
                &None,
                &empty_captures,
                params,
                return_type,
                &None,
                &contracts,
                fallback.as_deref().unwrap_or(&empty_body),
                &empty_inquiries,
            )?;
        }
        AstNode::LogDecl {
            syntax_id,
            generics,
            params,
            clauses,
            ..
        } => {
            with_ghost_depth(session, node.is_erased_declaration(), |session| {
                routines::traverse_log_decl(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    syntax_id,
                    generics,
                    params,
                    clauses,
                )
            })?;
        }
        AstNode::ThmDecl {
            syntax_id,
            receiver_type,
            generics,
            params,
            statement,
            proof,
            ..
        } => {
            with_ghost_depth(session, true, |session| {
                routines::traverse_theorem(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    syntax_id,
                    receiver_type.as_ref(),
                    generics,
                    params,
                    statement,
                )?;
                let theorem_scope = syntax_id
                    .and_then(|id| program.scope_for_syntax(id))
                    .unwrap_or(scope_id);
                if let Some(proof) = proof {
                    proofs::traverse_proof_block(
                        session,
                        program,
                        source_unit_id,
                        theorem_scope,
                        proof,
                    );
                }
                Ok::<(), ResolverError>(())
            })?;
        }
        AstNode::Quantified {
            syntax_id,
            binders,
            body,
            ..
        } => {
            let binder_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
            program.record_scope_for_syntax(*syntax_id, binder_scope);
            routines::declare_parameters(
                session,
                program,
                source_unit_id,
                binder_scope,
                binders,
                None,
            )?;
            traverse_node(
                session,
                program,
                source_unit_id,
                binder_scope,
                body,
                false,
                routine_context,
            )?;
        }
        AstNode::Connective { left, right, .. } => {
            for side in [left, right] {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    side,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::Wildcard { .. } | AstNode::Pattern(_) => {}
        AstNode::AnonymousFun {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        }
        | AstNode::AnonymousPro {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        } => {
            routines::traverse_anonymous_routine(
                session,
                program,
                source_unit_id,
                scope_id,
                syntax_id,
                captures,
                params,
                return_type,
                error_type,
                body,
                inquiries,
            )?;
        }
        AstNode::Comment { .. } | AstNode::Commented { .. } => {}
        AstNode::Identifier { name, syntax_id } => {
            let origin = syntax_id
                .filter(|_| session.ghost_depth == 0)
                .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                .cloned();
            let found = record_identifier_reference(
                program,
                source_unit_id,
                scope_id,
                name,
                *syntax_id,
                origin,
            );
            ghost_lenient(session, found);
        }
        AstNode::QualifiedIdentifier { path } => {
            let found = record_qualified_identifier_reference(
                program,
                source_unit_id,
                scope_id,
                path,
                session.ghost_depth == 0,
            );
            ghost_lenient(session, found);
        }
        AstNode::BinaryOp { left, right, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                left,
                false,
                routine_context,
            )?;
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                right,
                false,
                routine_context,
            )?;
        }
        AstNode::UnaryOp { operand, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                operand,
                false,
                routine_context,
            )?;
        }
        AstNode::OwnershipOp { operand, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                operand,
                false,
                routine_context,
            )?;
        }
        AstNode::FunctionCall {
            surface: CallSurface::DotIntrinsic,
            args,
            ..
        } => {
            for arg in args {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    arg,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::FunctionCall {
            name,
            type_args,
            args,
            syntax_id,
            ..
        } => {
            if !is_builtin_diagnostic_call(name) {
                let origin = syntax_id
                    .filter(|_| session.ghost_depth == 0)
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned();
                let found = record_function_call_reference(
                    program,
                    source_unit_id,
                    scope_id,
                    name,
                    *syntax_id,
                    origin,
                );
                ghost_lenient(session, found);
            }
            for type_arg in type_args {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_arg,
                )?;
            }
            for arg in args {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    arg,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::QualifiedFunctionCall {
            path,
            type_args,
            args,
        } => {
            let found = record_qualified_function_call_reference(
                program,
                source_unit_id,
                scope_id,
                path,
                session.ghost_depth == 0,
            );
            ghost_lenient(session, found);
            for type_arg in type_args {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_arg,
                )?;
            }
            for arg in args {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    arg,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::Invoke { callee, args } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                callee,
                false,
                routine_context,
            )?;
            for arg in args {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    arg,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::NamedArgument { value, .. }
        | AstNode::Unpack { value }
        | AstNode::Spawn { task: value, .. }
        | AstNode::Return {
            value: Some(value), ..
        } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                value,
                false,
                routine_context,
            )?;
        }
        AstNode::Assignment { target, value } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                target,
                false,
                routine_context,
            )?;
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                value,
                false,
                routine_context,
            )?;
        }
        AstNode::Return { value: None, .. }
        | AstNode::Break
        | AstNode::AsyncStage
        | AstNode::AwaitStage => {}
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
            // Link each capture-list entry to the binding it captures so
            // editor rename/references cover the capture site; dfr/edf
            // captures bind no new symbol (the block runs in-frame), so the
            // entry is purely a use of the outer binding.
            for capture in captures {
                super::references::record_deferred_capture_reference(
                    program,
                    source_unit_id,
                    scope_id,
                    capture,
                );
            }
            traverse_block_body(
                session,
                program,
                source_unit_id,
                scope_id,
                *syntax_id,
                body,
                routine_context,
            )?;
        }
        AstNode::MethodCall { object, args, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                object,
                false,
                routine_context,
            )?;
            for arg in args {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    arg,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::TemplateCall { object, .. } | AstNode::FieldAccess { object, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                object,
                false,
                routine_context,
            )?;
        }
        AstNode::IndexAccess { container, index } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                container,
                false,
                routine_context,
            )?;
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                index,
                false,
                routine_context,
            )?;
        }
        AstNode::ChannelAccess { channel, .. } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                channel,
                false,
                routine_context,
            )?;
        }
        AstNode::SliceAccess {
            container,
            start,
            end,
            ..
        } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                container,
                false,
                routine_context,
            )?;
            if let Some(start) = start {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    start,
                    false,
                    routine_context,
                )?;
            }
            if let Some(end) = end {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    end,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::PatternAccess {
            container,
            patterns,
        } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                container,
                false,
                routine_context,
            )?;
            for pattern in patterns {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    pattern,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::ContainerLiteral { elements, .. } => {
            for element in elements {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    element,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::RecordInit { fields, .. } => {
            for field in fields {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    &field.value,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::Rolling {
            expr,
            bindings,
            condition,
        } => {
            let rolling_scope =
                program.add_scope(ScopeKind::RollingBinder, scope_id, source_unit_id);
            for binding in bindings {
                if let Some(type_hint) = &binding.type_hint {
                    types::resolve_type_reference(
                        session,
                        program,
                        source_unit_id,
                        rolling_scope,
                        type_hint,
                    )?;
                }
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    rolling_scope,
                    &binding.iterable,
                    false,
                    routine_context,
                )?;
                insert_local_symbol(
                    program,
                    source_unit_id,
                    rolling_scope,
                    &binding.name,
                    SymbolKind::RollingBinder,
                    format!(
                        "symbol#{}",
                        fol_types::canonical_identifier_key(&binding.name)
                    ),
                )?;
            }
            traverse_node(
                session,
                program,
                source_unit_id,
                rolling_scope,
                expr,
                false,
                routine_context,
            )?;
            if let Some(condition) = condition {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    rolling_scope,
                    condition,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::Range { start, end, .. } => {
            if let Some(start) = start {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    start,
                    false,
                    routine_context,
                )?;
            }
            if let Some(end) = end {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    end,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::VarDecl { name, value, .. } => {
            if let AstNode::VarDecl {
                type_hint: Some(type_hint),
                ..
            } = semantic_node(node)
            {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_hint,
                )?;
            }
            if let Some(value) = value {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    value,
                    false,
                    routine_context,
                )?;
            }
            if !is_top_level_node {
                let binding_syntax_id = match semantic_node(node) {
                    AstNode::VarDecl { syntax_id, .. } => *syntax_id,
                    _ => None,
                };
                let binding_origin = binding_syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned();
                let symbol_id = insert_local_symbol_with_origin(
                    program,
                    source_unit_id,
                    scope_id,
                    name,
                    SymbolKind::ValueBinding,
                    format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                    binding_origin,
                )?;
                if let AstNode::VarDecl { options, .. } = semantic_node(node) {
                    if fol_parser::ast::binding_is_mutable(options) {
                        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
                            symbol.is_mutable = true;
                        }
                    }
                }
            }
        }
        AstNode::LabDecl { name, value, .. } => {
            if let AstNode::LabDecl {
                type_hint: Some(type_hint),
                ..
            } = semantic_node(node)
            {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_hint,
                )?;
            }
            if let Some(value) = value {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    value,
                    false,
                    routine_context,
                )?;
            }
            if !is_top_level_node {
                let binding_syntax_id = match semantic_node(node) {
                    AstNode::LabDecl { syntax_id, .. } => *syntax_id,
                    _ => None,
                };
                let binding_origin = binding_syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned();
                let symbol_id = insert_local_symbol_with_origin(
                    program,
                    source_unit_id,
                    scope_id,
                    name,
                    SymbolKind::LabelBinding,
                    format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                    binding_origin,
                )?;
                if let AstNode::LabDecl { options, .. } = semantic_node(node) {
                    if fol_parser::ast::binding_is_mutable(options) {
                        if let Some(symbol) = program.symbols.get_mut(symbol_id) {
                            symbol.is_mutable = true;
                        }
                    }
                }
            }
        }
        AstNode::DestructureDecl { pattern, value, .. } => {
            if let AstNode::DestructureDecl {
                type_hint: Some(type_hint),
                ..
            } = semantic_node(node)
            {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_hint,
                )?;
            }
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                value,
                false,
                routine_context,
            )?;
            if !is_top_level_node {
                for (name, name_syntax_id) in binding_names(pattern) {
                    let origin = name_syntax_id
                        .and_then(|id| program.syntax_index().origin(id))
                        .cloned();
                    insert_local_symbol_with_origin(
                        program,
                        source_unit_id,
                        scope_id,
                        &name,
                        SymbolKind::DestructureBinding,
                        format!("symbol#{}", fol_types::canonical_identifier_key(&name)),
                        origin,
                    )?;
                }
            }
        }
        AstNode::Yield { value } => {
            traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                value,
                false,
                routine_context,
            )?;
        }
        AstNode::PipeOrHandler {
            syntax_id,
            binding,
            body,
            ..
        } => {
            let handler_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
            program.record_scope_for_syntax(*syntax_id, handler_scope);
            insert_local_symbol(
                program,
                source_unit_id,
                handler_scope,
                binding,
                SymbolKind::ValueBinding,
                format!("symbol#{}", fol_types::canonical_identifier_key(binding)),
            )?;
            for statement in body {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    handler_scope,
                    statement,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::When {
            expr,
            cases,
            default,
        } => {
            statements::traverse_when_node(
                session,
                program,
                source_unit_id,
                scope_id,
                expr,
                cases,
                default,
                routine_context,
            )?;
        }
        AstNode::Loop {
            syntax_id,
            condition,
            body,
            decreases,
            invariants,
        } => {
            if let Some(measure) = decreases {
                with_ghost_depth(session, true, |session| {
                    proofs::best_effort(session, program, source_unit_id, scope_id, measure);
                    Ok::<(), ResolverError>(())
                })?;
            }
            for inv in invariants {
                with_ghost_depth(session, true, |session| {
                    proofs::best_effort(session, program, source_unit_id, scope_id, inv);
                    Ok::<(), ResolverError>(())
                })?;
            }
            statements::traverse_loop_node(
                session,
                program,
                source_unit_id,
                scope_id,
                *syntax_id,
                condition.as_ref(),
                body,
                routine_context,
            )?;
        }
        AstNode::Select {
            syntax_id,
            arms,
            default,
        } => {
            for arm in arms {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    &arm.channel,
                    false,
                    routine_context,
                )?;
                let select_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
                program.record_scope_for_syntax(arm.binding_syntax_id, select_scope);
                program.record_body_scope(&arm.body, select_scope);
                let binding_origin = arm
                    .binding_syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned();
                insert_local_symbol_with_origin(
                    program,
                    source_unit_id,
                    select_scope,
                    &arm.binding,
                    SymbolKind::ValueBinding,
                    format!(
                        "symbol#{}",
                        fol_types::canonical_identifier_key(&arm.binding)
                    ),
                    binding_origin,
                )?;
                for statement in &arm.body {
                    traverse_node(
                        session,
                        program,
                        source_unit_id,
                        select_scope,
                        statement,
                        false,
                        routine_context,
                    )?;
                }
            }
            if let Some(default) = default {
                let default_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
                program.record_scope_for_syntax(*syntax_id, default_scope);
                program.record_body_scope(default, default_scope);
                for statement in default {
                    traverse_node(
                        session,
                        program,
                        source_unit_id,
                        default_scope,
                        statement,
                        false,
                        routine_context,
                    )?;
                }
            }
        }
        AstNode::Block {
            syntax_id,
            statements,
        } => {
            traverse_block_body(
                session,
                program,
                source_unit_id,
                scope_id,
                *syntax_id,
                statements,
                routine_context,
            )?;
        }
        AstNode::Program {
            declarations: statements,
        } => {
            for statement in statements {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    statement,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::Inquiry { target, body } => {
            inquiry::resolve_inquiry_target(
                program,
                source_unit_id,
                scope_id,
                target,
                routine_context,
            )?;
            for statement in body {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    statement,
                    false,
                    routine_context,
                )?;
            }
        }
        AstNode::TypeDecl {
            options,
            generics,
            explicit_contracts,
            type_def,
            ..
        } => {
            let type_scope =
                program.add_scope(ScopeKind::TypeDeclaration, scope_id, source_unit_id);
            insert_generic_symbols(program, source_unit_id, type_scope, generics)?;
            for opt in options {
                if let fol_parser::ast::TypeOption::Invariant(expr) = opt {
                    with_ghost_depth(session, true, |session| {
                        proofs::best_effort(session, program, source_unit_id, type_scope, expr);
                        Ok::<(), ResolverError>(())
                    })?;
                }
            }
            with_ghost_depth(session, node.is_erased_declaration(), |session| {
                for generic in generics {
                    for constraint in &generic.constraints {
                        types::resolve_type_reference(
                            session,
                            program,
                            source_unit_id,
                            type_scope,
                            constraint,
                        )?;
                    }
                }
                for contract in explicit_contracts {
                    types::resolve_contract_reference(
                        session,
                        program,
                        source_unit_id,
                        type_scope,
                        contract,
                    )?;
                }
                types::resolve_type_definition(
                    session,
                    program,
                    source_unit_id,
                    type_scope,
                    type_def,
                )
            })?;
        }
        AstNode::StdDecl {
            syntax_id,
            generics,
            body,
            ..
        } => {
            let standard_scope =
                program.add_scope(ScopeKind::StandardDeclaration, scope_id, source_unit_id);
            program.record_scope_for_syntax(*syntax_id, standard_scope);
            insert_generic_symbols(program, source_unit_id, standard_scope, generics)?;
            for generic in generics {
                for constraint in &generic.constraints {
                    types::resolve_type_reference(
                        session,
                        program,
                        source_unit_id,
                        standard_scope,
                        constraint,
                    )?;
                }
            }
            for member in body {
                traverse_node(
                    session,
                    program,
                    source_unit_id,
                    standard_scope,
                    member,
                    false,
                    None,
                )?;
            }
        }
        AstNode::AliasDecl { target, .. } => {
            types::resolve_type_reference(session, program, source_unit_id, scope_id, target)?;
        }
        AstNode::DefDecl {
            params, def_type, ..
        } => {
            for param in params {
                types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    &param.param_type,
                )?;
            }
            types::resolve_type_reference(session, program, source_unit_id, scope_id, def_type)?;
        }
        AstNode::SegDecl { seg_type, .. } => {
            types::resolve_type_reference(session, program, source_unit_id, scope_id, seg_type)?;
        }
        AstNode::Literal(_) => {}
        AstNode::UseDecl {
            name,
            path_type,
            import_target,
            path_segments,
            syntax_id,
            ..
        } => {
            if !is_top_level_node {
                let origin = syntax_id
                    .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                    .cloned();
                let symbol_id = insert_local_symbol_with_origin(
                    program,
                    source_unit_id,
                    scope_id,
                    name,
                    SymbolKind::ImportAlias,
                    format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                    origin,
                )?;
                let import_id = insert_import_record(
                    program,
                    source_unit_id,
                    scope_id,
                    symbol_id,
                    name,
                    path_type.clone(),
                    import_target.clone(),
                    path_segments.clone(),
                );
                imports::resolve_import_target_with_session(session, program, import_id)?;
            }
        }
    }

    Ok(())
}

/// Keeps a reference failure, except inside ghost or proof code, where a name
/// that does not resolve (a prelude lemma, a constructor path) is left for the
/// elaborator, which reports it as V1007 when it is unknown there too.
fn ghost_lenient<T>(session: &mut ResolverSession, found: Result<T, ResolverError>) {
    if session.ghost_depth == 0 {
        session.failures.extend(found.err());
    }
}

/// Runs `traverse` with the session marked as inside a ghost or proof
/// declaration when `ghost` holds.
fn with_ghost_depth<T>(
    session: &mut ResolverSession,
    ghost: bool,
    traverse: impl FnOnce(&mut ResolverSession) -> T,
) -> T {
    if ghost {
        session.ghost_depth += 1;
    }
    let result = traverse(session);
    if ghost {
        session.ghost_depth -= 1;
    }
    result
}

pub fn traverse_block_body(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    parent_scope: ScopeId,
    syntax_id: Option<fol_parser::ast::syntax::SyntaxNodeId>,
    statements: &[AstNode],
    routine_context: Option<RoutineContext>,
) -> Result<(), ResolverError> {
    let block_scope = program.add_scope(ScopeKind::Block, parent_scope, source_unit_id);
    program.record_scope_for_syntax(syntax_id, block_scope);
    program.record_body_scope(statements, block_scope);
    for statement in statements {
        traverse_node(
            session,
            program,
            source_unit_id,
            block_scope,
            statement,
            false,
            routine_context,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{resolve_package, ReferenceKind, ResolverErrorKind};
    use fol_lexer::lexer::stage3::Elements;
    use fol_parser::ast::AstParser;
    use fol_stream::FileStream;

    fn parse_inline(name: &str, src: &str) -> fol_parser::ast::ParsedPackage {
        let mut stream = FileStream::from_preloaded(vec![fol_stream::Source {
            call: "main.fol".to_string(),
            path: "main.fol".to_string(),
            data: src.to_string(),
            namespace: name.to_string(),
            package: name.to_string(),
        }])
        .expect("stream");
        let mut lexer = Elements::init(&mut stream);
        AstParser::new()
            .parse_package(&mut lexer)
            .expect("parse inline")
    }

    #[test]
    fn qualified_generic_call_preserves_anchor_and_resolves_type_args() {
        let ok = parse_inline(
            "demo",
            "fun[exp] id(T)(x: T): T = { return x; };\nfun[] main(): int = { return demo::id::[int](1); };\n",
        );
        let resolved = resolve_package(ok).expect("qualified generic call should resolve");
        let call_ref = resolved
            .all_references()
            .find(|r| r.kind == ReferenceKind::QualifiedFunctionCall && r.name == "demo::id")
            .expect("qualified function call reference");
        assert!(call_ref.syntax_id.is_some());
        assert!(call_ref.anchor_syntax_id.is_some());
        assert_ne!(call_ref.syntax_id, call_ref.anchor_syntax_id);

        let missing = parse_inline(
            "demo",
            "fun[exp] id(T)(x: T): T = { return x; };\nfun[] main(): int = { return demo::id::[Missing](1); };\n",
        );
        let errors =
            resolve_package(missing).expect_err("unresolved qualified call type arg must fail");
        assert!(errors
            .iter()
            .any(|e| e.kind() == ResolverErrorKind::UnresolvedName));
    }

    #[test]
    fn quoted_callable_with_colons_resolves_as_plain_function_call() {
        let parsed = parse_inline(
            "demo",
            "fun[] \"a::b\"(x: int): int = { return x; };\nfun[] main(): int = { return \"a::b\"(1); };\n",
        );
        let resolved =
            resolve_package(parsed).expect("quoted callable containing :: should resolve");
        let call_ref = resolved
            .all_references()
            .find(|r| r.kind == ReferenceKind::FunctionCall && r.name == "a::b")
            .expect("plain function call reference for quoted name");
        assert!(call_ref.resolved.is_some());
    }
}
