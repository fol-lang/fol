//! Checks that the initializer of a global is a value the program can start with.

use crate::{
    CheckedType, CheckedTypeId, DeclaredTypeKind, RecordFieldLayout, TypecheckError,
    TypecheckErrorKind, TypedProgram,
};
use fol_parser::ast::{AstNode, Literal, ParsedSourceUnitKind, SyntaxNodeId, UnaryOperator};
use fol_resolver::{ResolvedProgram, SourceUnitId, SymbolId, SymbolKind};
use std::collections::BTreeMap;

use super::helpers::{apparent_type_id, find_symbol_in_scope_chain, node_origin, strip_comments};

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
            } else if constant_value(typed, type_id, value).is_none() {
                let message = format!(
                    "the initializer of the global '{name}' has to be a literal, a record or entry of literals, or the name of another global; compute other values inside a routine"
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

/// The value of a constant expression, by the shape it is stored in.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstantValue {
    /// A literal or negated number stored in a slot of this type.
    Scalar(CheckedTypeId, Box<AstNode>),
    /// The fields that have a value; the others start out as zero.
    Record(Vec<(String, ConstantValue)>),
    Entry {
        variant: String,
        payload: Option<Box<ConstantValue>>,
    },
    /// The value inside an `opt` or `err`.
    Shell(Box<ConstantValue>),
    Relation(Vec<Vec<ConstantValue>>),
}

/// The constant that `value` gives a slot of `type_id`, or `None` where it has
/// to be computed at run time.
pub fn constant_value(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    value: &AstNode,
) -> Option<ConstantValue> {
    let value = strip_comments(value);
    if is_scalar_literal(value) {
        return Some(ConstantValue::Scalar(type_id, Box::new(value.clone())));
    }
    if is_boxed(typed, type_id) {
        return None;
    }
    if let Some(CheckedType::Optional { inner } | CheckedType::Error { inner: Some(inner) }) = typed
        .type_table()
        .get(apparent_type_id(typed, type_id).ok()?)
    {
        let inside = constant_value(typed, *inner, value)?;
        return Some(ConstantValue::Shell(Box::new(inside)));
    }
    match value {
        AstNode::RecordInit { fields, .. } => {
            let layout = typed.record_layout(type_id)?;
            let written = |name: &str| {
                fields
                    .iter()
                    .find(|field| field.name == name)
                    .map(|field| &field.value)
            };
            record_constant(typed, &layout, |_, field| written(&field.name))
        }
        AstNode::ContainerLiteral { elements, .. } => {
            let elements = written_elements(elements);
            if let Some(CheckedType::Relation { columns }) = typed.type_table().get(type_id) {
                return relation_constant(columns, &elements);
            }
            let layout = typed.record_layout(type_id)?;
            record_constant(typed, &layout, |index, _| elements.get(index).copied())
        }
        AstNode::FieldAccess { object, field } => {
            let syntax_id = match strip_comments(object) {
                AstNode::Identifier { syntax_id, .. } => *syntax_id,
                AstNode::QualifiedIdentifier { path } => path.syntax_id(),
                _ => None,
            }?;
            entry_constant(typed, type_id, syntax_id, field, None)
        }
        AstNode::QualifiedIdentifier { path } => entry_constant(
            typed,
            type_id,
            path.syntax_id()?,
            path.segments.last()?,
            None,
        ),
        AstNode::QualifiedFunctionCall { path, args, .. } => {
            let [payload] = args.as_slice() else {
                return None;
            };
            let variant = path.segments.last()?;
            entry_constant(typed, type_id, path.syntax_id()?, variant, Some(payload))
        }
        _ => None,
    }
}

/// The value that a slot of the record type `type_id` starts with, where the
/// declaration of a field in it gives a default.
pub fn declared_defaults(typed: &TypedProgram, type_id: CheckedTypeId) -> Option<ConstantValue> {
    if is_boxed(typed, type_id) {
        return None;
    }
    let layout = typed.record_layout(type_id)?;
    match record_constant(typed, &layout, |_, _| None)? {
        ConstantValue::Record(fields) if fields.is_empty() => None,
        value => Some(value),
    }
}

/// The record whose fields are `written` or else have their defaults.
fn record_constant<'a>(
    typed: &TypedProgram,
    layout: &'a [RecordFieldLayout],
    written: impl Fn(usize, &RecordFieldLayout) -> Option<&'a AstNode>,
) -> Option<ConstantValue> {
    let mut fields = Vec::with_capacity(layout.len());
    for (index, field) in layout.iter().enumerate() {
        let value = match written(index, field).or(field.default.as_ref()) {
            Some(value) => Some(constant_value(typed, field.type_id, value)?),
            None => declared_defaults(typed, field.type_id),
        };
        fields.extend(value.map(|value| (field.name.clone(), value)));
    }
    Some(ConstantValue::Record(fields))
}

fn relation_constant(columns: &[CheckedTypeId], elements: &[&AstNode]) -> Option<ConstantValue> {
    let tuples = elements.iter().map(|element| {
        let values = match element {
            AstNode::ContainerLiteral { elements, .. } if columns.len() != 1 => {
                written_elements(elements)
            }
            element if columns.len() == 1 => vec![*element],
            _ => return None,
        };
        values
            .into_iter()
            .zip(columns)
            .map(|(value, column)| {
                is_scalar_literal(value)
                    .then(|| ConstantValue::Scalar(*column, Box::new(value.clone())))
            })
            .collect()
    });
    Some(ConstantValue::Relation(tuples.collect::<Option<_>>()?))
}

/// The entry constant `variant` of the type named at `syntax_id`, or the value
/// that the variant stands for where the slot holds no entry.
fn entry_constant(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    syntax_id: SyntaxNodeId,
    variant: &str,
    payload: Option<&AstNode>,
) -> Option<ConstantValue> {
    let resolved = typed.resolved();
    let symbol = resolved.references_at(syntax_id).next()?.resolved?;
    let named = match resolved.symbol(symbol)?.kind {
        SymbolKind::Type => typed.declared_entry_layout(symbol),
        SymbolKind::Alias => typed.entry_layout(typed.typed_symbol(symbol)?.declared_type?),
        _ => None,
    }?;
    let (holds_entry, layout) = match typed
        .type_table()
        .get(apparent_type_id(typed, type_id).ok()?)
    {
        Some(CheckedType::Entry { .. }) => (true, typed.entry_layout(type_id)?),
        Some(CheckedType::Builtin(_)) => (false, named),
        _ => return None,
    };
    let variant = layout.into_iter().find(|entry| entry.name == variant)?;
    let payload = match (variant.payload, payload.or(variant.default.as_ref())) {
        (Some(payload_type), Some(payload)) if holds_entry => {
            Some(constant_value(typed, payload_type, payload)?)
        }
        (Some(_), Some(payload)) => return constant_value(typed, type_id, payload),
        (None, None) if holds_entry => None,
        _ => return None,
    };
    Some(ConstantValue::Entry {
        variant: variant.name,
        payload: payload.map(Box::new),
    })
}

/// Whether a slot of `type_id` holds a pointer to the value.
fn is_boxed(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    match typed.type_table().get(type_id) {
        Some(CheckedType::Owned { .. } | CheckedType::Borrowed { .. }) => true,
        Some(CheckedType::Declared { symbol, kind, .. }) if *kind == DeclaredTypeKind::Alias => {
            typed
                .typed_symbol(*symbol)
                .and_then(|symbol| symbol.declared_type)
                .is_some_and(|target| target != type_id && is_boxed(typed, target))
        }
        _ => false,
    }
}

fn written_elements(elements: &[AstNode]) -> Vec<&AstNode> {
    elements
        .iter()
        .map(strip_comments)
        .filter(|element| !matches!(element, AstNode::Comment { .. }))
        .collect()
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
