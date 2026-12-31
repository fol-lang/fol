//! Best-effort references inside proofs: theorem statements, tactic arguments,
//! and `loop[dec = m]` measures. A name that resolves (a lemma, a parameter, a
//! routine) is recorded for navigation and rename; one that does not (a
//! hypothesis a tactic introduced, a prelude lemma like `nat::add_succ`, a
//! constructor path like `even::step`, a loop like `f::loop_i`) is left for the
//! elaborator, which reports it as V1007 when it is unknown there too.

use crate::{
    model::{ReferenceKind, ResolvedProgram, ResolvedReference, ScopeKind},
    ReferenceId, ResolverSession, ScopeId, SourceUnitId,
};
use fol_parser::ast::{AstNode, CallSurface, Pattern, ProofBlock, Tactic, TacticArg};
use std::collections::BTreeSet;

use super::super::references::{
    record_identifier_reference, record_qualified_identifier_reference,
};
use super::super::resolve::resolve_visible_symbol;

/// Tactics whose arguments name new hypotheses rather than existing ones.
const BINDING_TACTICS: &[&str] = &["fix"];

pub fn traverse_proof_block(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    proof: &ProofBlock,
) {
    let bound = BTreeSet::new();
    traverse_tactics(
        session,
        program,
        source_unit_id,
        scope_id,
        &proof.tactics,
        &bound,
    );
}

fn collect_pattern_names(pattern: &Pattern, out: &mut BTreeSet<String>) {
    match pattern {
        Pattern::Name { name, .. } => {
            if name != "_" {
                out.insert(fol_types::canonical_identifier_key(name));
            }
        }
        Pattern::Constructor { fields, .. } => {
            for field in fields {
                collect_pattern_names(field, out);
            }
        }
        Pattern::Wildcard | Pattern::Number { .. } => {}
    }
}

fn traverse_tactics(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    tactics: &[Tactic],
    outer_bound: &BTreeSet<String>,
) {
    let mut bound = outer_bound.clone();
    for tactic in tactics {
        let mut new_bindings = Vec::new();
        if BINDING_TACTICS.contains(&tactic.name.as_str()) {
            for arg in &tactic.args {
                match arg {
                    TacticArg::Term(AstNode::Identifier { name, .. }) => {
                        if name != "_" {
                            new_bindings.push(fol_types::canonical_identifier_key(name));
                        }
                    }
                    TacticArg::Binding {
                        name,
                        statement,
                        value,
                        ..
                    } => {
                        for node in statement.iter().chain(value.iter()) {
                            best_effort_with_bound(
                                session,
                                program,
                                source_unit_id,
                                scope_id,
                                node,
                                &bound,
                            );
                        }
                        if name != "_" {
                            new_bindings.push(fol_types::canonical_identifier_key(name));
                        }
                    }
                    _ => {}
                }
            }
        } else {
            for arg in &tactic.args {
                match arg {
                    TacticArg::Term(node) => {
                        best_effort_with_bound(
                            session,
                            program,
                            source_unit_id,
                            scope_id,
                            node,
                            &bound,
                        );
                    }
                    TacticArg::Binding {
                        name,
                        statement,
                        value,
                        ..
                    } => {
                        for node in statement.iter().chain(value.iter()) {
                            best_effort_with_bound(
                                session,
                                program,
                                source_unit_id,
                                scope_id,
                                node,
                                &bound,
                            );
                        }
                        if name != "_" {
                            new_bindings.push(fol_types::canonical_identifier_key(name));
                        }
                    }
                }
            }
        }
        for option in &tactic.options {
            if let Some(value) = &option.value {
                best_effort_with_bound(session, program, source_unit_id, scope_id, value, &bound);
            }
        }
        for arm in &tactic.arms {
            let mut arm_bound = bound.clone();
            collect_pattern_names(&arm.pattern, &mut arm_bound);
            traverse_tactics(
                session,
                program,
                source_unit_id,
                scope_id,
                &arm.body,
                &arm_bound,
            );
        }
        bound.extend(new_bindings);
    }
}

/// Records every reference in `node` that resolves, and nothing else.
pub fn best_effort(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
) {
    let empty = BTreeSet::new();
    best_effort_with_bound(session, program, source_unit_id, scope_id, node, &empty);
}

fn best_effort_with_bound(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    node: &AstNode,
    bound: &BTreeSet<String>,
) {
    match node {
        AstNode::Identifier { name, syntax_id } => {
            if bound.contains(&fol_types::canonical_identifier_key(name)) {
                return;
            }
            let _ = record_identifier_reference(
                program,
                source_unit_id,
                scope_id,
                name,
                *syntax_id,
                None,
            );
        }
        AstNode::QualifiedIdentifier { path } => {
            let _ = record_qualified_identifier_reference(
                program,
                source_unit_id,
                scope_id,
                path,
                false,
            );
        }
        AstNode::FunctionCall {
            surface,
            name,
            syntax_id,
            args,
            ..
        } => {
            if *surface == CallSurface::Plain
                && !bound.contains(&fol_types::canonical_identifier_key(name))
            {
                record_call(program, source_unit_id, scope_id, name, *syntax_id);
            }
            for arg in args {
                best_effort_with_bound(session, program, source_unit_id, scope_id, arg, bound);
            }
        }
        AstNode::QualifiedFunctionCall { path, args, .. } => {
            let _ = record_qualified_identifier_reference(
                program,
                source_unit_id,
                scope_id,
                path,
                false,
            );
            for arg in args {
                best_effort_with_bound(session, program, source_unit_id, scope_id, arg, bound);
            }
        }
        AstNode::Quantified {
            syntax_id,
            binders,
            body,
            ..
        } => {
            let binder_scope = program.add_scope(ScopeKind::Block, scope_id, source_unit_id);
            program.record_scope_for_syntax(*syntax_id, binder_scope);
            if super::routines::declare_parameters(
                session,
                program,
                source_unit_id,
                binder_scope,
                binders,
                None,
            )
            .is_ok()
            {
                best_effort_with_bound(session, program, source_unit_id, binder_scope, body, bound);
            }
        }
        other => {
            for child in other.children() {
                best_effort_with_bound(session, program, source_unit_id, scope_id, child, bound);
            }
        }
    }
}

fn record_call(
    program: &mut ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
    syntax_id: Option<fol_parser::ast::SyntaxNodeId>,
) -> Option<ReferenceId> {
    let symbol_id = resolve_visible_symbol(program, scope_id, name, None).ok()?;
    Some(program.push_reference(ResolvedReference {
        id: ReferenceId(0),
        kind: ReferenceKind::FunctionCall,
        syntax_id,
        anchor_syntax_id: None,
        name: name.to_string(),
        scope: scope_id,
        source_unit: source_unit_id,
        resolved: Some(symbol_id),
    }))
}
