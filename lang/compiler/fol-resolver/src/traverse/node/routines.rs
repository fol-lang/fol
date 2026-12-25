use crate::{
    model::{ResolvedProgram, ScopeKind, SymbolKind},
    ResolverError, ResolverSession, ScopeId, SourceUnitId,
};
use fol_parser::ast::{
    AstNode, FolType, Generic, LogClause, Parameter, RoutineCapture, SyntaxNodeId,
};

use super::super::references::{
    record_function_call_reference, record_qualified_function_call_reference,
};
use super::super::scope::{insert_generic_symbols, insert_local_symbol_with_origin};
use super::types::resolve_type_reference;
use super::RoutineContext;

/// Resolves each parameter type, then binds each name in `scope` as a
/// parameter. A parameter without its own name token takes `fallback_origin`.
pub fn declare_parameters(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope: ScopeId,
    params: &[Parameter],
    fallback_origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<(), ResolverError> {
    for param in params {
        resolve_type_reference(session, program, source_unit_id, scope, &param.param_type)?;
        reject_names_in_default(program, param, param.default.as_ref())?;
    }
    for param in params {
        let origin = param
            .syntax_id
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned()
            .or_else(|| fallback_origin.clone());
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            scope,
            &param.name,
            SymbolKind::Parameter,
            format!(
                "symbol#{}",
                fol_types::canonical_identifier_key(&param.name)
            ),
            origin,
        )?;
    }
    Ok(())
}

/// The default of a parameter is a value that needs no name or call.
fn reject_names_in_default(
    program: &ResolvedProgram,
    param: &Parameter,
    default: Option<&AstNode>,
) -> Result<(), ResolverError> {
    use fol_parser::ast::CallSurface;
    let Some(default) = default else {
        return Ok(());
    };
    let used = match default {
        AstNode::Identifier { name, .. } => Some(name.clone()),
        AstNode::FunctionCall { name, surface, .. } if *surface != CallSurface::DotIntrinsic => {
            Some(name.clone())
        }
        AstNode::QualifiedIdentifier { path } | AstNode::QualifiedFunctionCall { path, .. } => {
            Some(path.joined())
        }
        _ => None,
    };
    if let Some(used) = used {
        let origin = default
            .syntax_id()
            .or(param.syntax_id)
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned();
        return Err(crate::traverse::resolve::error_with_optional_origin(
            crate::ResolverErrorKind::Unsupported,
            format!(
                "the default of the parameter '{}' uses '{used}'; a default can only be made of literals",
                param.name
            ),
            origin,
        ));
    }
    default
        .children()
        .into_iter()
        .try_for_each(|child| reject_names_in_default(program, param, Some(child)))
}

fn declare_generics(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope: ScopeId,
    generics: &[Generic],
) -> Result<(), ResolverError> {
    insert_generic_symbols(program, source_unit_id, scope, generics)?;
    for generic in generics {
        for constraint in &generic.constraints {
            if super::types::constraint_is_capability_standard(constraint) {
                continue;
            }
            let constraint = fol_parser::ast::declared_standard_of_constraint(constraint)
                .unwrap_or_else(|| constraint.clone());
            resolve_type_reference(session, program, source_unit_id, scope, &constraint)?;
        }
    }
    Ok(())
}

/// A `log` declaration: generics and parameters scope over every clause.
#[allow(clippy::too_many_arguments)]
pub fn traverse_log_decl(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: &Option<SyntaxNodeId>,
    generics: &[Generic],
    params: &[Parameter],
    clauses: &[LogClause],
) -> Result<(), ResolverError> {
    let routine_scope = program.add_scope(ScopeKind::Routine, scope_id, source_unit_id);
    program.record_scope_for_syntax(*syntax_id, routine_scope);
    let header_origin = syntax_id
        .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
        .cloned();
    declare_generics(session, program, source_unit_id, routine_scope, generics)?;
    declare_parameters(
        session,
        program,
        source_unit_id,
        routine_scope,
        params,
        header_origin,
    )?;
    // Labels live in a scope of their own, so no clause expression sees them.
    let label_scope = program.add_scope(ScopeKind::Block, routine_scope, source_unit_id);
    for clause in clauses {
        if let Some(label) = &clause.label {
            let origin = clause
                .syntax_id
                .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                .cloned();
            insert_local_symbol_with_origin(
                program,
                source_unit_id,
                label_scope,
                label,
                SymbolKind::ClauseLabel,
                format!("clause#{}", fol_types::canonical_identifier_key(label)),
                origin,
            )?;
        }
        super::traverse_node(
            session,
            program,
            source_unit_id,
            routine_scope,
            &clause.body,
            false,
            None,
        )?;
    }
    Ok(())
}

/// A `thm` declaration: generics and parameters scope over the statement.
/// Tactic arguments are not resolved here: the names they use (hypotheses a
/// tactic introduces) exist only while the elaborator runs the proof. A
/// receiver theorem and a law in a `std` body also bind `self`.
#[allow(clippy::too_many_arguments)]
pub fn traverse_theorem(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: &Option<SyntaxNodeId>,
    receiver_type: Option<&FolType>,
    generics: &[Generic],
    params: &[Parameter],
    statement: &AstNode,
) -> Result<(), ResolverError> {
    let law = program
        .scope(scope_id)
        .is_some_and(|scope| scope.kind == ScopeKind::StandardDeclaration);
    let theorem_scope = program.add_scope(ScopeKind::Routine, scope_id, source_unit_id);
    program.record_scope_for_syntax(*syntax_id, theorem_scope);
    let header_origin = syntax_id
        .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
        .cloned();
    if let Some(receiver) = receiver_type {
        if let Err(type_err) =
            resolve_type_reference(session, program, source_unit_id, theorem_scope, receiver)
        {
            if resolve_theorem_routine_receiver(program, source_unit_id, theorem_scope, receiver)
                .is_err()
            {
                return Err(type_err);
            }
        }
    }
    if law || receiver_type.is_some() {
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            theorem_scope,
            "self",
            SymbolKind::Parameter,
            format!("symbol#{}", fol_types::canonical_identifier_key("self")),
            header_origin.clone(),
        )?;
    }
    declare_generics(session, program, source_unit_id, theorem_scope, generics)?;
    declare_parameters(
        session,
        program,
        source_unit_id,
        theorem_scope,
        params,
        header_origin,
    )?;
    super::proofs::best_effort(session, program, source_unit_id, theorem_scope, statement);
    Ok(())
}

fn is_loop_segment(seg: &str) -> bool {
    seg.starts_with("loop") && seg.len() > 4 && seg[4..].bytes().all(|b| b.is_ascii_digit())
}

fn resolve_theorem_routine_receiver(
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    receiver: &FolType,
) -> Result<(), ResolverError> {
    match receiver {
        FolType::Named { name, syntax_id } => {
            let origin = syntax_id
                .and_then(|id| program.syntax_index().origin(id))
                .cloned();
            record_function_call_reference(
                program,
                source_unit_id,
                scope_id,
                name,
                *syntax_id,
                origin,
            )?;
            Ok(())
        }
        FolType::QualifiedNamed { path } => {
            let origin = path
                .final_syntax_id
                .and_then(|id| program.syntax_index().origin(id))
                .cloned();
            if path.segments.len() >= 2 && path.segments.last().is_some_and(|s| is_loop_segment(s))
            {
                let prefix = &path.segments[..path.segments.len() - 1];
                if prefix.len() == 1 {
                    record_function_call_reference(
                        program,
                        source_unit_id,
                        scope_id,
                        &prefix[0],
                        None,
                        origin,
                    )?;
                } else {
                    let mut q = path.clone();
                    q.segments = prefix.to_vec();
                    q.final_syntax_id = None;
                    record_qualified_function_call_reference(
                        program,
                        source_unit_id,
                        scope_id,
                        &q,
                        true,
                    )?;
                }
                return Ok(());
            }
            record_qualified_function_call_reference(
                program,
                source_unit_id,
                scope_id,
                path,
                true,
            )?;
            Ok(())
        }
        _ => Err(ResolverError::new(
            crate::ResolverErrorKind::InvalidInput,
            "theorem receiver is neither a type nor a routine",
        )),
    }
}

// Traversal parameters mirror the routine AST fields plus resolver context;
// grouping them would add a second, duplicative routine representation.
#[allow(clippy::too_many_arguments)]
pub fn traverse_named_routine(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: &Option<SyntaxNodeId>,
    generics: &[Generic],
    receiver_type: &Option<FolType>,
    captures: &[RoutineCapture],
    params: &[Parameter],
    return_type: &Option<FolType>,
    error_type: &Option<FolType>,
    contracts: &[&AstNode],
    body: &[AstNode],
    inquiries: &[AstNode],
) -> Result<(), ResolverError> {
    let routine_scope = program.add_scope(ScopeKind::Routine, scope_id, source_unit_id);
    let nested_routine_context = Some(RoutineContext {
        this_available: return_type.is_some(),
    });
    program.record_scope_for_syntax(*syntax_id, routine_scope);
    // Parameters and the receiver binding are declared by the routine header,
    // so they borrow its origin for editor navigation.
    let header_origin = syntax_id
        .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
        .cloned();

    insert_generic_symbols(program, source_unit_id, routine_scope, generics)?;
    for generic in generics {
        for constraint in &generic.constraints {
            if super::types::constraint_is_capability_standard(constraint) {
                continue;
            }
            let constraint = fol_parser::ast::declared_standard_of_constraint(constraint)
                .unwrap_or_else(|| constraint.clone());
            resolve_type_reference(session, program, source_unit_id, routine_scope, &constraint)?;
        }
    }
    if let Some(receiver_type) = receiver_type {
        resolve_type_reference(
            session,
            program,
            source_unit_id,
            routine_scope,
            receiver_type,
        )?;
    }
    for param in params {
        resolve_type_reference(
            session,
            program,
            source_unit_id,
            routine_scope,
            &param.param_type,
        )?;
        reject_names_in_default(program, param, param.default.as_ref())?;
    }
    if let Some(return_type) = return_type {
        resolve_type_reference(session, program, source_unit_id, routine_scope, return_type)?;
    }
    if let Some(error_type) = error_type {
        resolve_type_reference(session, program, source_unit_id, routine_scope, error_type)?;
    }

    for capture in captures {
        let capture_origin = capture
            .syntax_id
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned();
        record_capture_source_reference(program, source_unit_id, scope_id, capture);
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            routine_scope,
            &capture.name,
            SymbolKind::Capture,
            format!(
                "symbol#{}",
                fol_types::canonical_identifier_key(&capture.name)
            ),
            capture_origin,
        )?;
    }
    if receiver_type.is_some() {
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            routine_scope,
            "self",
            SymbolKind::Parameter,
            format!("symbol#{}", fol_types::canonical_identifier_key("self")),
            header_origin.clone(),
        )?;
    }
    for param in params {
        // A parameter now carries its own NAME syntax id, so its symbol origin
        // points at the parameter declaration span (not the routine header).
        // The synthesized `self` receiver above keeps the header origin because
        // it has no source token of its own.
        let param_origin = param
            .syntax_id
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned()
            .or_else(|| header_origin.clone());
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            routine_scope,
            &param.name,
            SymbolKind::Parameter,
            format!(
                "symbol#{}",
                fol_types::canonical_identifier_key(&param.name)
            ),
            param_origin,
        )?;
    }

    for expr in contracts {
        super::with_ghost_depth(session, true, |session| {
            super::proofs::best_effort(session, program, source_unit_id, routine_scope, expr);
            Ok::<(), ResolverError>(())
        })?;
    }

    for statement in body {
        super::traverse_node(
            session,
            program,
            source_unit_id,
            routine_scope,
            statement,
            false,
            nested_routine_context,
        )?;
    }
    for inquiry in inquiries {
        super::traverse_node(
            session,
            program,
            source_unit_id,
            routine_scope,
            inquiry,
            false,
            nested_routine_context,
        )?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn traverse_anonymous_routine(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: &Option<SyntaxNodeId>,
    captures: &[RoutineCapture],
    params: &[Parameter],
    return_type: &Option<FolType>,
    error_type: &Option<FolType>,
    body: &[AstNode],
    inquiries: &[AstNode],
) -> Result<(), ResolverError> {
    let routine_scope = program.add_scope(ScopeKind::Routine, scope_id, source_unit_id);
    let nested_routine_context = Some(RoutineContext {
        this_available: return_type.is_some(),
    });
    program.record_scope_for_syntax(*syntax_id, routine_scope);

    for param in params {
        resolve_type_reference(
            session,
            program,
            source_unit_id,
            routine_scope,
            &param.param_type,
        )?;
        reject_names_in_default(program, param, param.default.as_ref())?;
    }
    if let Some(return_type) = return_type {
        resolve_type_reference(session, program, source_unit_id, routine_scope, return_type)?;
    }
    if let Some(error_type) = error_type {
        resolve_type_reference(session, program, source_unit_id, routine_scope, error_type)?;
    }

    for capture in captures {
        let capture_origin = capture
            .syntax_id
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned();
        record_capture_source_reference(program, source_unit_id, scope_id, capture);
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            routine_scope,
            &capture.name,
            SymbolKind::Capture,
            format!(
                "symbol#{}",
                fol_types::canonical_identifier_key(&capture.name)
            ),
            capture_origin,
        )?;
    }

    for param in params {
        // Anonymous routine parameters carry their own NAME syntax id too, so
        // give the parameter symbol its true declaration origin.
        let param_origin = param
            .syntax_id
            .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
            .cloned();
        insert_local_symbol_with_origin(
            program,
            source_unit_id,
            routine_scope,
            &param.name,
            SymbolKind::Parameter,
            format!(
                "symbol#{}",
                fol_types::canonical_identifier_key(&param.name)
            ),
            param_origin,
        )?;
    }

    for statement in body {
        super::traverse_node(
            session,
            program,
            source_unit_id,
            routine_scope,
            statement,
            false,
            nested_routine_context,
        )?;
    }
    for inquiry in inquiries {
        super::traverse_node(
            session,
            program,
            source_unit_id,
            routine_scope,
            inquiry,
            false,
            nested_routine_context,
        )?;
    }

    Ok(())
}

/// Link a capture-list entry back to the binding it captures: record an
/// identifier reference at the capture site resolved against the ENCLOSING
/// scope. The capture's own `SymbolKind::Capture` binding (inserted right
/// after) shadows the outer name inside the routine body, so without this
/// reference the outer binding and its captures form disconnected symbol
/// clusters and editor rename/references miss the capture site entirely.
/// Resolution failures are left for typecheck to report.
fn record_capture_source_reference(
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    enclosing_scope: ScopeId,
    capture: &RoutineCapture,
) {
    let Some(syntax_id) = capture.syntax_id else {
        return;
    };
    let origin = program.syntax_index().origin(syntax_id).cloned();
    let Ok(outer_symbol) = super::super::resolve::resolve_visible_symbol_of_kinds(
        program,
        enclosing_scope,
        &capture.name,
        &[
            SymbolKind::ValueBinding,
            SymbolKind::DestructureBinding,
            SymbolKind::LoopBinder,
            SymbolKind::Parameter,
            SymbolKind::Capture,
        ],
        Some("captured binding"),
        origin,
    ) else {
        return;
    };
    program.push_reference(crate::model::ResolvedReference {
        id: crate::ReferenceId(0),
        kind: crate::model::ReferenceKind::Identifier,
        syntax_id: Some(syntax_id),
        anchor_syntax_id: None,
        name: capture.name.clone(),
        scope: enclosing_scope,
        source_unit: source_unit_id,
        resolved: Some(outer_symbol),
    });
}
