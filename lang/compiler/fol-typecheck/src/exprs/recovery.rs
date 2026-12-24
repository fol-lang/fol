//! Goes on after the error of a statement, so that one run finds the
//! independent errors of a whole body.

use crate::{TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{AstNode, BindingPattern};
use fol_resolver::{ResolvedProgram, SymbolId, SymbolKind};
use std::collections::BTreeSet;

use super::helpers::{collect_syntax_ids, find_symbol_in_scope_chain, strip_comments};
use super::TypeContext;

/// Reports the error of a statement, unless it only follows from an earlier
/// one, and remembers which bindings the statement leaves in doubt.
pub(crate) fn report_statement_error(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    error: TypecheckError,
) {
    let named = named_symbols(resolved, node);
    let follows = named.iter().any(|symbol| {
        typed.is_failed_binding(*symbol)
            || (is_ownership_error(error.kind()) && typed.is_disturbed_binding(*symbol))
    });
    if !follows {
        typed.report_error(error);
    }
    for symbol in named {
        typed.mark_disturbed_binding(symbol);
    }
    for symbol in declared_symbols(resolved, context, node) {
        let untyped = typed
            .typed_symbol(symbol)
            .is_some_and(|entry| entry.declared_type.is_none());
        if untyped {
            typed.mark_failed_binding(symbol);
        }
        typed.mark_disturbed_binding(symbol);
    }
}

fn is_ownership_error(kind: TypecheckErrorKind) -> bool {
    matches!(
        kind,
        TypecheckErrorKind::Ownership
            | TypecheckErrorKind::OwnerBorrowed
            | TypecheckErrorKind::BorrowConflict
            | TypecheckErrorKind::BorrowMutability
            | TypecheckErrorKind::BorrowReturned
            | TypecheckErrorKind::Uninitialized
    )
}

fn named_symbols(resolved: &ResolvedProgram, node: &AstNode) -> BTreeSet<SymbolId> {
    let mut syntax_ids = BTreeSet::new();
    collect_syntax_ids(node, &mut syntax_ids);
    syntax_ids
        .into_iter()
        .flat_map(|syntax_id| resolved.references_at(syntax_id))
        .filter_map(|reference| reference.resolved)
        .collect()
}

fn declared_symbols(
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
) -> Vec<SymbolId> {
    let (names, kind) = match strip_comments(node) {
        AstNode::VarDecl { name, .. } => (vec![name.as_str()], SymbolKind::ValueBinding),
        AstNode::LabDecl { name, .. } => (vec![name.as_str()], SymbolKind::LabelBinding),
        AstNode::DestructureDecl { pattern, .. } => {
            let mut names = Vec::new();
            pattern_names(pattern, &mut names);
            (names, SymbolKind::DestructureBinding)
        }
        _ => return Vec::new(),
    };
    names
        .into_iter()
        .filter_map(|name| {
            find_symbol_in_scope_chain(
                resolved,
                context.source_unit_id,
                context.scope_id,
                name,
                kind,
            )
        })
        .collect()
}

fn pattern_names<'a>(pattern: &'a BindingPattern, names: &mut Vec<&'a str>) {
    match pattern {
        BindingPattern::Name(name, _) | BindingPattern::Rest(name) => names.push(name),
        BindingPattern::Sequence(parts) => {
            for part in parts {
                pattern_names(part, names);
            }
        }
    }
}
