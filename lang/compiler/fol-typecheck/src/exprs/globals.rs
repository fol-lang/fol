//! Checks that the initializer of a global is a value the program can start with.

use crate::{
    CheckedType, CheckedTypeId, RecordFieldLayout, TypecheckError, TypecheckErrorKind, TypedProgram,
};
use fol_parser::ast::{AstNode, Literal, ParsedSourceUnitKind, UnaryOperator};
use fol_resolver::{ResolvedProgram, SourceUnitId, SymbolId, SymbolKind};
use std::collections::BTreeMap;

use super::helpers::{find_symbol_in_scope_chain, node_origin, strip_comments};

/// Errors for the globals whose initializer has to be computed at run time or
/// leads back to the global itself.
pub fn check_global_initializers(typed: &TypedProgram) -> Vec<TypecheckError> {
    let resolved = typed.resolved();
    let mut errors = Vec::new();
    let mut references = BTreeMap::new();
    let mut origins = BTreeMap::new();
    for (index, unit) in resolved.syntax().source_units.iter().enumerate() {
        let source_unit_id = SourceUnitId(index);
        let Some(scope_id) = resolved
            .source_unit(source_unit_id)
            .map(|unit| unit.scope_id)
        else {
            continue;
        };
        if unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        for item in &unit.items {
            let (name, kind, value) = match &item.node {
                AstNode::VarDecl {
                    name,
                    value: Some(value),
                    ..
                } => (name, SymbolKind::ValueBinding, strip_comments(value)),
                AstNode::LabDecl {
                    name,
                    value: Some(value),
                    ..
                } => (name, SymbolKind::LabelBinding, strip_comments(value)),
                _ => continue,
            };
            let symbol = find_symbol_in_scope_chain(resolved, source_unit_id, scope_id, name, kind);
            let Some((symbol, type_id)) = symbol
                .and_then(|symbol| Some((symbol, typed.typed_symbol(symbol)?.declared_type?)))
            else {
                continue;
            };
            if item.node.is_erased_declaration() {
                continue;
            }
            let origin = node_origin(resolved, value)
                .or_else(|| resolved.syntax_index().origin(item.node_id).cloned());
            if let Some(target) = referenced_global(resolved, value) {
                references.insert(symbol, target);
                origins.insert(symbol, (name.clone(), origin));
            } else if !is_constant(typed, type_id, value) {
                let message = format!(
                    "the initializer of the global '{name}' has to be a literal, a record of literals, or the name of another global; compute other values inside a routine"
                );
                errors.push(match origin {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::Unsupported,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
                });
            }
        }
    }
    for (symbol, (name, origin)) in origins {
        if leads_back(&references, symbol) {
            let error = TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("the initializer of the global '{name}' leads back to '{name}' itself"),
            );
            errors.push(match origin {
                Some(origin) => error.with_fallback_origin(origin),
                None => error,
            });
        }
    }
    errors
}

/// The global or C constant that an initializer names.
fn referenced_global(resolved: &ResolvedProgram, value: &AstNode) -> Option<SymbolId> {
    let syntax_id = match value {
        AstNode::Identifier { syntax_id, .. } => (*syntax_id)?,
        AstNode::QualifiedIdentifier { path } => path.syntax_id()?,
        _ => return None,
    };
    let symbol = resolved.references_at(syntax_id).next()?.resolved?;
    matches!(
        resolved.symbol(symbol)?.kind,
        SymbolKind::ValueBinding | SymbolKind::LabelBinding
    )
    .then_some(symbol)
}

fn leads_back(references: &BTreeMap<SymbolId, SymbolId>, start: SymbolId) -> bool {
    let mut current = start;
    for _ in 0..references.len() {
        let Some(next) = references.get(&current) else {
            return false;
        };
        if *next == start {
            return true;
        }
        current = *next;
    }
    false
}

fn is_constant(typed: &TypedProgram, type_id: CheckedTypeId, value: &AstNode) -> bool {
    match value {
        AstNode::RecordInit { fields, .. } => {
            let written = |name: &str| fields.iter().any(|field| field.name == name);
            fields
                .iter()
                .all(|field| is_scalar_literal(strip_comments(&field.value)))
                && typed.named_record_layout(type_id).is_some_and(|layout| {
                    layout
                        .iter()
                        .all(|field| written(&field.name) || has_scalar_default(field))
                })
        }
        AstNode::ContainerLiteral { elements, .. } => {
            let mut elements = elements
                .iter()
                .map(strip_comments)
                .filter(|element| !matches!(element, AstNode::Comment { .. }));
            match typed.type_table().get(type_id) {
                Some(CheckedType::Relation { .. }) => elements.all(|element| match element {
                    AstNode::ContainerLiteral { elements, .. } => {
                        elements.iter().map(strip_comments).all(|value| {
                            is_scalar_literal(value) || matches!(value, AstNode::Comment { .. })
                        })
                    }
                    element => is_scalar_literal(element),
                }),
                _ => typed.named_record_layout(type_id).is_some_and(|layout| {
                    layout.iter().all(|field| match elements.next() {
                        Some(value) => is_scalar_literal(value),
                        None => has_scalar_default(field),
                    })
                }),
            }
        }
        value => is_scalar_literal(value),
    }
}

fn has_scalar_default(field: &RecordFieldLayout) -> bool {
    let default = field.default.as_ref().map(strip_comments);
    default.is_none_or(is_scalar_literal)
}

fn is_scalar_literal(value: &AstNode) -> bool {
    match value {
        AstNode::Literal(_) => true,
        AstNode::UnaryOp {
            op: UnaryOperator::Neg,
            operand,
        } => matches!(
            strip_comments(operand),
            AstNode::Literal(Literal::Integer(_) | Literal::Float(_))
        ),
        _ => false,
    }
}
