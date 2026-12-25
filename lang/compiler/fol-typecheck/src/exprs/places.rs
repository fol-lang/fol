//! What lies on the way to a place such as `owner.part[i][]`.

use super::bindings::ownership_moves_on_transfer;
use super::helpers::{apparent_type_id, describe_type, strip_comments, with_node_origin};
use crate::{CheckedType, CheckedTypeId, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{AstNode, OwnershipOption, SyntaxOrigin};
use fol_resolver::{ResolvedProgram, SymbolId, SymbolKind};

/// One step to a place.
struct Hop<'a> {
    node: &'a AstNode,
    /// The place that the step starts at.
    from: &'a AstNode,
    from_type: CheckedTypeId,
    to_type: CheckedTypeId,
}

/// The place itself, or the one that a `[bor]` operation lends.
fn lent_operand(node: &AstNode) -> &AstNode {
    match strip_comments(node) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&OwnershipOption::Borrow) => lent_operand(operand),
        other => other,
    }
}

/// The steps from a binding to a place, the last one first.
fn hops<'a>(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    place: &'a AstNode,
) -> Option<(CheckedTypeId, Vec<Hop<'a>>)> {
    let node = strip_comments(place);
    let from = match node {
        AstNode::FieldAccess { object, .. } => object.as_ref(),
        AstNode::IndexAccess { container, .. } | AstNode::PatternAccess { container, .. } => {
            container.as_ref()
        }
        AstNode::Identifier { .. } => {
            let symbol = super::bindings::borrow_source_symbol(resolved, node)?;
            let root = super::payloads::symbol_payload_type(typed, symbol)
                .or_else(|| typed.typed_symbol(symbol)?.declared_type)?;
            return Some((root, Vec::new()));
        }
        _ => return None,
    };
    let (from_type, mut before) = hops(typed, resolved, from)?;
    let holder = apparent_type_id(typed, from_type).ok()?;
    let to_type = match (node, typed.type_table().get(holder)?) {
        (AstNode::FieldAccess { field, .. }, CheckedType::Record { fields }) => {
            fields.get(field.as_str()).copied()?
        }
        (
            AstNode::IndexAccess { .. },
            CheckedType::Array {
                element_type: inner,
                ..
            }
            | CheckedType::Vector {
                element_type: inner,
            }
            | CheckedType::Sequence {
                element_type: inner,
            }
            | CheckedType::Map {
                value_type: inner, ..
            },
        )
        | (
            AstNode::PatternAccess { .. },
            CheckedType::Pointer { target: inner, .. }
            | CheckedType::Optional { inner }
            | CheckedType::Error { inner: Some(inner) },
        ) => *inner,
        (AstNode::IndexAccess { .. }, CheckedType::Set { member_types }) => {
            member_types.first().copied()?
        }
        _ => return None,
    };
    before.insert(
        0,
        Hop {
            node,
            from,
            from_type,
            to_type,
        },
    );
    Some((to_type, before))
}

/// The type that a place inside a binding is declared with.
pub(crate) fn type_inside(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    place: &AstNode,
) -> Option<CheckedTypeId> {
    let (type_id, hops) = hops(typed, resolved, place)?;
    (!hops.is_empty()).then_some(type_id)
}

/// Whether `symbol` is a value of a module, not of a routine.
pub(crate) fn is_module_level(resolved: &ResolvedProgram, symbol: SymbolId) -> bool {
    resolved.symbol(symbol).is_some_and(|symbol| {
        matches!(
            symbol.kind,
            SymbolKind::ValueBinding | SymbolKind::LabelBinding
        ) && super::nearest_routine_scope(resolved, symbol.scope).is_none()
    })
}

pub(crate) fn immutable_module_binding(resolved: &ResolvedProgram, symbol: SymbolId) -> String {
    format!(
        "module-level binding '{}' is immutable; use mux[T] for shared mutable state",
        super::bindings::owner_name(resolved, symbol)
    )
}

/// Refuses a mutable loan of a place that lies behind something read-only.
pub(crate) fn reject_change_through(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    place: &AstNode,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let place = lent_operand(place);
    let refuse = |message: String| {
        Err(match origin.clone() {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::BorrowMutability, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::BorrowMutability, message),
        })
    };
    let fixed = super::bindings::borrow_source_symbol(resolved, place)
        .filter(|symbol| is_module_level(resolved, *symbol));
    if let Some(symbol) = fixed {
        return refuse(immutable_module_binding(resolved, symbol));
    }
    let Some((_, hops)) = hops(typed, resolved, place) else {
        return Ok(());
    };
    let passed = hops.iter().map(|hop| (hop.from, hop.from_type));
    let reached = hops.first().map(|hop| (hop.node, hop.to_type));
    for (holder, holder_type) in reached.into_iter().chain(passed) {
        let mut layer = holder_type;
        while let Some(CheckedType::Owned { inner } | CheckedType::Borrowed { inner, .. }) =
            typed.type_table().get(layer)
        {
            let read_only = matches!(
                typed.type_table().get(layer),
                Some(CheckedType::Borrowed { mutable: false, .. })
            );
            if read_only {
                return refuse(format!(
                    "'{}' is a read-only '[bor]' loan, so nothing behind it can be lent as '[mut, bor]'; lend it as '[bor]'",
                    super::payloads::place_text(holder)
                ));
            }
            layer = *inner;
        }
    }
    for hop in &hops {
        let holder = apparent_type_id(typed, hop.from_type)?;
        let text = super::payloads::place_text(hop.from);
        match typed.type_table().get(holder) {
            Some(CheckedType::Pointer { shared: true, .. }) => {
                return refuse(format!(
                    "'{text}' is a shared pointer, whose value is read-only, so it cannot be lent as '[mut, bor]'; lend it as '[bor]', or own the value through 'ptr[T]'"
                ));
            }
            Some(CheckedType::Sequence { .. } | CheckedType::Set { .. }) => {
                return refuse(format!(
                    "an element of '{text}', a '{}', cannot be changed in place, so it cannot be lent as '[mut, bor]'; use 'vec[T]'",
                    describe_type(typed, holder)
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Refuses to take a value out of a place that can only be lent.
pub(crate) fn reject_taken_part(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    place: &AstNode,
) -> Result<(), TypecheckError> {
    let Some((_, hops)) = hops(typed, resolved, place) else {
        return Ok(());
    };
    for hop in hops.iter().rev() {
        match hop.node {
            AstNode::IndexAccess { .. } if ownership_moves_on_transfer(typed, hop.to_type) => {
                return Err(unread_element(resolved, hop.from));
            }
            AstNode::FieldAccess { field, .. }
                if matches!(strip_comments(hop.from), AstNode::FieldAccess { .. })
                    && ownership_moves_on_transfer(typed, hop.from_type) =>
            {
                return Err(unread_part(resolved, hop.from, field));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The refusal to read a move-only element of `container`.
pub(crate) fn unread_element(resolved: &ResolvedProgram, container: &AstNode) -> TypecheckError {
    let text = match super::bindings::borrow_source_symbol(resolved, container) {
        Some(_) => super::payloads::place_text(container),
        None => "owner".to_string(),
    };
    with_node_origin(
        resolved,
        container,
        TypecheckErrorKind::Ownership,
        format!(
            "move-only indexed projection cannot be read; partial moves are not supported, so lend the element, as in 'var[bor] part: T = {text}[i];', or take it out with '.pop()'"
        ),
    )
}

/// The refusal to read `field` of a move-only `part` of a record.
pub(crate) fn unread_part(
    resolved: &ResolvedProgram,
    part: &AstNode,
    field: &str,
) -> TypecheckError {
    with_node_origin(
        resolved,
        part,
        TypecheckErrorKind::Ownership,
        format!(
            "nested field access through a move-only intermediate is not supported; partial moves are not supported, so bind the part first, as in 'var[bor] part: T = owner.inner;', and read 'part.{field}'"
        ),
    )
}
