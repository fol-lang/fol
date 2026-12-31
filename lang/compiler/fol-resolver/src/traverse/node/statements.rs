use crate::{
    model::{ResolvedProgram, ScopeKind, SymbolKind},
    ResolverError, ResolverSession, ScopeId, SourceUnitId,
};
use fol_parser::ast::{AstNode, LoopCondition, WhenCase};

use super::super::scope::{insert_local_symbol, insert_local_symbol_with_origin};
use super::RoutineContext;

// These parameters mirror the statement AST fields plus resolver context.
#[allow(clippy::too_many_arguments)]
pub fn traverse_when_node(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    expr: &AstNode,
    cases: &[WhenCase],
    default: &Option<Vec<AstNode>>,
    routine_context: Option<RoutineContext>,
) -> Result<(), ResolverError> {
    super::traverse_node(
        session,
        program,
        source_unit_id,
        scope_id,
        expr,
        false,
        routine_context,
    )?;
    for case in cases {
        match case {
            WhenCase::Case { condition, body } => {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    condition,
                    false,
                    routine_context,
                )?;
                super::traverse_block_body(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    None,
                    body,
                    routine_context,
                )?;
            }
            WhenCase::Is {
                value: AstNode::Pattern(pattern),
                body,
            } => {
                // Every bare name in a ghost constructor pattern is bound for
                // the arm body; constructor names resolve in the elaborator.
                let arm_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
                program.record_body_scope(body, arm_scope);
                for (name, syntax_id) in pattern.names() {
                    let origin = syntax_id
                        .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                        .cloned();
                    insert_local_symbol_with_origin(
                        program,
                        source_unit_id,
                        arm_scope,
                        name,
                        SymbolKind::Parameter,
                        format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                        origin,
                    )?;
                }
                for statement in body {
                    super::traverse_node(
                        session,
                        program,
                        source_unit_id,
                        arm_scope,
                        statement,
                        false,
                        routine_context,
                    )?;
                }
            }
            WhenCase::Is {
                value:
                    AstNode::QualifiedFunctionCall {
                        path,
                        type_args,
                        args,
                    },
                body,
            } => {
                for type_arg in type_args {
                    super::types::resolve_type_reference(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        type_arg,
                    )?;
                }
                let reference_id =
                    super::super::references::record_qualified_function_call_reference(
                        program,
                        source_unit_id,
                        scope_id,
                        path,
                        session.ghost_depth == 0,
                    );
                let is_entry_pattern = match reference_id {
                    Ok(reference_id) => program
                        .reference(reference_id)
                        .and_then(|reference| reference.resolved)
                        .and_then(|symbol_id| program.symbol(symbol_id))
                        .is_some_and(|symbol| {
                            matches!(symbol.kind, SymbolKind::Type | SymbolKind::Alias)
                        }),
                    Err(_error) if session.ghost_depth > 0 => false,
                    Err(error) => return Err(error),
                };
                if is_entry_pattern {
                    let arm_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
                    program.record_scope_for_syntax(path.syntax_id(), arm_scope);
                    program.record_body_scope(body, arm_scope);
                    if let [arg] = args.as_slice() {
                        match arg {
                            AstNode::Identifier {
                                name,
                                syntax_id: Some(binding_syntax_id),
                            } if name != "_" => {
                                program
                                    .record_scope_for_syntax(Some(*binding_syntax_id), arm_scope);
                                let origin =
                                    program.syntax_index().origin(*binding_syntax_id).cloned();
                                insert_local_symbol_with_origin(
                                    program,
                                    source_unit_id,
                                    arm_scope,
                                    name,
                                    SymbolKind::ValueBinding,
                                    format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                                    origin,
                                )?;
                            }
                            AstNode::Wildcard { syntax_id } => {
                                program.record_scope_for_syntax(*syntax_id, arm_scope);
                            }
                            _ => {
                                super::traverse_node(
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
                    } else {
                        for arg in args {
                            super::traverse_node(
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
                    for statement in body {
                        super::traverse_node(
                            session,
                            program,
                            source_unit_id,
                            arm_scope,
                            statement,
                            false,
                            routine_context,
                        )?;
                    }
                } else {
                    for arg in args {
                        super::traverse_node(
                            session,
                            program,
                            source_unit_id,
                            scope_id,
                            arg,
                            false,
                            routine_context,
                        )?;
                    }
                    super::traverse_block_body(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        None,
                        body,
                        routine_context,
                    )?;
                }
            }
            WhenCase::Is { value, body }
            | WhenCase::In { range: value, body }
            | WhenCase::Has {
                member: value,
                body,
            } => {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    value,
                    false,
                    routine_context,
                )?;
                super::traverse_block_body(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    None,
                    body,
                    routine_context,
                )?;
            }
            WhenCase::On { channel, body } => {
                // `on(v)` binds the present payload of an `opt[T]`/`err[T]`
                // scrutinee (V3_MEM §3.3 safe inner access). The binding lives in
                // a dedicated on-branch scope; `on` is never a resolvable
                // reference (channel `on` is rejected at typecheck).
                let binder = match channel {
                    AstNode::Identifier {
                        name,
                        syntax_id: Some(syntax_id),
                    } => Some((name, *syntax_id)),
                    _ => None,
                };
                if let Some((name, syntax_id)) = binder {
                    // The payload binding shares the arm body's own block scope
                    // rather than opening one above it. Nesting a second scope
                    // made this arm the only one where a body statement lived
                    // two levels below the enclosing scope, and every lookup
                    // downstream that walks to the body's scope landed on the
                    // wrapper instead -- so a local declared in an `on` arm
                    // could not be found at all.
                    let on_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
                    program.record_scope_for_syntax(Some(syntax_id), on_scope);
                    program.record_body_scope(body, on_scope);
                    insert_local_symbol(
                        program,
                        source_unit_id,
                        on_scope,
                        name,
                        SymbolKind::ValueBinding,
                        format!("symbol#{}", fol_types::canonical_identifier_key(name)),
                    )?;
                    for statement in body {
                        super::traverse_node(
                            session,
                            program,
                            source_unit_id,
                            on_scope,
                            statement,
                            false,
                            routine_context,
                        )?;
                    }
                } else {
                    super::traverse_node(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        channel,
                        false,
                        routine_context,
                    )?;
                    super::traverse_block_body(
                        session,
                        program,
                        source_unit_id,
                        scope_id,
                        None,
                        body,
                        routine_context,
                    )?;
                }
            }
            WhenCase::Of { type_match, body } => {
                super::types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_match,
                )?;
                super::traverse_block_body(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    None,
                    body,
                    routine_context,
                )?;
            }
        }
    }
    if let Some(default_body) = default {
        super::traverse_block_body(
            session,
            program,
            source_unit_id,
            scope_id,
            None,
            default_body,
            routine_context,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn traverse_loop_node(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
    condition: &LoopCondition,
    body: &[AstNode],
    routine_context: Option<RoutineContext>,
) -> Result<(), ResolverError> {
    match condition {
        LoopCondition::Condition(cond) => {
            super::traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                cond,
                false,
                routine_context,
            )?;
            let body_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
            program.record_scope_for_syntax(syntax_id, body_scope);
            for statement in body {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    body_scope,
                    statement,
                    false,
                    routine_context,
                )?;
            }
        }
        LoopCondition::Iteration {
            var,
            syntax_id: binder_syntax_id,
            type_hint,
            iterable,
            condition,
        } => {
            if let Some(type_hint) = type_hint {
                super::types::resolve_type_reference(
                    session,
                    program,
                    source_unit_id,
                    scope_id,
                    type_hint,
                )?;
            }
            super::traverse_node(
                session,
                program,
                source_unit_id,
                scope_id,
                iterable,
                false,
                routine_context,
            )?;
            let binder_scope = program.add_scope(ScopeKind::LoopBinder, scope_id, source_unit_id);
            program.record_scope_for_syntax(syntax_id, binder_scope);
            let origin = binder_syntax_id.and_then(|id| program.syntax_index().origin(id).cloned());
            insert_local_symbol_with_origin(
                program,
                source_unit_id,
                binder_scope,
                var,
                SymbolKind::LoopBinder,
                format!("symbol#{}", fol_types::canonical_identifier_key(var)),
                origin,
            )?;
            if let Some(condition) = condition {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    binder_scope,
                    condition,
                    false,
                    routine_context,
                )?;
            }
            for statement in body {
                super::traverse_node(
                    session,
                    program,
                    source_unit_id,
                    binder_scope,
                    statement,
                    false,
                    routine_context,
                )?;
            }
        }
    }
    Ok(())
}
