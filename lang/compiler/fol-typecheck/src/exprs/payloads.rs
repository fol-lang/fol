//! The payload that an arm of a `when` looks at, and taking it out of its owner.

use super::bindings::{names_type, ownership_moves_on_transfer};
use super::helpers::{apparent_type_id, node_origin, strip_comments, with_node_origin};
use crate::model::{MoveWay, PayloadHolder, PayloadView};
use crate::{CheckedType, CheckedTypeId, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{AstNode, OwnershipOption, SyntaxNodeId};
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId};

/// What holds the payload of `scrutinee`, or `None` for a value that belongs to
/// the arm.
pub(crate) fn payload_holder(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    scrutinee: &AstNode,
    selector_type: CheckedTypeId,
) -> Option<PayloadHolder> {
    let place = strip_comments(scrutinee);
    if let AstNode::OwnershipOp {
        options, operand, ..
    } = place
    {
        return options
            .contains(&OwnershipOption::Borrow)
            .then(|| PayloadHolder::Lent(place_text(operand)));
    }
    if is_borrow(typed, selector_type) && viewed_symbol(typed, resolved, place).is_none() {
        return Some(PayloadHolder::Lent(place_text(place)));
    }
    let mut fields = Vec::new();
    let mut root = place;
    loop {
        match root {
            AstNode::FieldAccess { object, field } => {
                fields.push(field.clone());
                root = strip_comments(object);
            }
            AstNode::IndexAccess { container, .. } => {
                return Some(PayloadHolder::Element(place_text(container)));
            }
            AstNode::PatternAccess { .. } if !fields.is_empty() => {
                return Some(PayloadHolder::Lent(place_text(root)));
            }
            _ => break,
        }
    }
    fields.reverse();
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        name,
    } = root
    else {
        return None;
    };
    let owner = resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .filter(|owner| !names_type(resolved, *owner))?;
    let declared = typed.typed_symbol(owner)?;
    let lent = declared
        .declared_type
        .is_some_and(|type_id| is_borrow(typed, type_id));
    let nested = fields.is_empty() && typed.payload_view(owner).is_some();
    if declared.is_mutex || lent && !nested {
        return Some(PayloadHolder::Lent(name.clone()));
    }
    Some(PayloadHolder::Place { owner, fields })
}

fn is_borrow(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    matches!(
        typed.type_table().get(type_id),
        Some(CheckedType::Borrowed { .. })
    )
}

pub(crate) fn place_text(node: &AstNode) -> String {
    match strip_comments(node) {
        AstNode::Identifier { name, .. } => name.clone(),
        AstNode::FieldAccess { object, field } => format!("{}.{field}", place_text(object)),
        AstNode::IndexAccess { container, .. } => format!("{}[..]", place_text(container)),
        AstNode::PatternAccess { container, .. } => format!("{}[]", place_text(container)),
        _ => "the value".to_string(),
    }
}

/// The binding that `node` names, when it looks at a payload.
fn viewed_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Option<SymbolId> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = strip_comments(node)
    else {
        return None;
    };
    resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)?
        .resolved
        .filter(|symbol| typed.payload_view(*symbol).is_some())
}

/// The type of the payload that `node` names through a borrow.
pub(crate) fn viewed_payload_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Option<CheckedTypeId> {
    let symbol = viewed_symbol(typed, resolved, node)?;
    symbol_payload_type(typed, symbol)
}

/// The type of the payload that `symbol` looks at through a borrow.
pub(crate) fn symbol_payload_type(typed: &TypedProgram, symbol: SymbolId) -> Option<CheckedTypeId> {
    typed.payload_view(symbol).map(|view| view.payload)
}

/// Takes the payload that `symbol` looks at out of its owner, and tells whether
/// `symbol` looks at one. `value` is where that happens.
pub(crate) fn take_payload(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
    syntax_id: Option<SyntaxNodeId>,
    symbol: SymbolId,
) -> Result<bool, TypecheckError> {
    let Some(view) = typed.payload_view(symbol).cloned() else {
        return Ok(false);
    };
    empty_holder(typed, resolved, value, symbol, symbol, &view)?;
    if let Some(syntax_id) = syntax_id {
        typed.record_payload_take(syntax_id);
    }
    if let Some(origin) = node_origin(resolved, value) {
        typed.mark_binding_moved(symbol, origin);
    }
    Ok(true)
}

/// Takes the payload that `symbol` looks at out of its owner because a part of
/// it moves, and tells whether `symbol` looks at one.
pub(crate) fn take_payload_part(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
    syntax_id: SyntaxNodeId,
    symbol: SymbolId,
) -> Result<bool, TypecheckError> {
    let Some(view) = typed.payload_view(symbol).cloned() else {
        return Ok(false);
    };
    let split = typed.payload_split(symbol);
    if split == Some(false) {
        let name = super::bindings::owner_name(resolved, symbol);
        return Err(with_node_origin(
            resolved,
            value,
            TypecheckErrorKind::Ownership,
            format!(
                "'{name}' has lost a part on only some of the ways that lead here; move its parts on the same way, or take all of it with '[mov]{name}' first"
            ),
        ));
    }
    if split.is_none() {
        empty_holder(typed, resolved, value, symbol, symbol, &view)?;
    }
    typed.record_payload_split(syntax_id, symbol, split.is_none());
    Ok(true)
}

/// Marks the owner behind `view` as moved, or refuses where it is not owned.
fn empty_holder(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    value: &AstNode,
    taken: SymbolId,
    symbol: SymbolId,
    view: &PayloadView,
) -> Result<(), TypecheckError> {
    let name = super::bindings::owner_name(resolved, symbol);
    let refuse = |message: String| {
        Err(with_node_origin(
            resolved,
            value,
            TypecheckErrorKind::Ownership,
            message,
        ))
    };
    let (owner, fields) = match &view.holder {
        PayloadHolder::Place { owner, fields } => (*owner, fields),
        PayloadHolder::Lent(place) => {
            return refuse(format!(
                "cannot move '{name}' out of '{place}', which is only borrowed here; use it through '{name}', or take it where its owner is at hand"
            ));
        }
        PayloadHolder::Element(place) => {
            return refuse(format!(
                "cannot move '{name}' out of an element of '{place}'; use it through '{name}', or take the element out of the container first"
            ));
        }
    };
    if let Some(borrow) = typed.first_task_borrow(owner).cloned() {
        let owner = super::bindings::owner_name(resolved, owner);
        let error = with_node_origin(
            resolved,
            value,
            TypecheckErrorKind::Ownership,
            format!(
                "cannot move '{name}' out of '{owner}' while {} borrows it; the loan ends when the scope exits",
                borrow.kind.describe()
            ),
        );
        return Err(error.with_related_origin(borrow.origin, "task borrow created here"));
    }
    if let Some(field) = finalized_part(typed, owner, fields) {
        let owner = super::bindings::owner_name(resolved, owner);
        return refuse(format!(
            "cannot partially move field '.{field}' out of the 'fin' value '{owner}'; a finalized value must be moved whole so its finalizer sees the complete value"
        ));
    }
    if let Some(outer) = typed.payload_view(owner).cloned() {
        empty_holder(typed, resolved, value, taken, owner, &outer)?;
    }
    if let Some(origin) = node_origin(resolved, value) {
        typed.note_move_way(origin.clone(), MoveWay::Taken(taken));
        match fields.as_slice() {
            [field] => typed.mark_field_moved(owner, field, origin),
            _ => typed.mark_binding_moved(owner, origin),
        }
    }
    Ok(())
}

/// The first of `fields` that a value with a finalizer holds.
fn finalized_part<'f>(
    typed: &TypedProgram,
    owner: SymbolId,
    fields: &'f [String],
) -> Option<&'f str> {
    let mut holder = typed.typed_symbol(owner)?.declared_type?;
    for field in fields {
        if typed.type_resolves_to_fin(holder) {
            return Some(field);
        }
        let apparent = apparent_type_id(typed, holder).ok()?;
        let shape = match typed.type_table().get(apparent)? {
            CheckedType::Owned { inner } => apparent_type_id(typed, *inner).ok()?,
            _ => apparent,
        };
        let CheckedType::Record { fields } = typed.type_table().get(shape)? else {
            return None;
        };
        holder = *fields.get(field)?;
    }
    None
}

/// Notes that `symbol` looks at the payload of `scrutinee` and returns the type
/// of that view, or `None` for a payload that belongs to the arm.
pub(crate) fn bind_payload(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    scrutinee: &AstNode,
    selector_type: CheckedTypeId,
    symbol: SymbolId,
    payload: CheckedTypeId,
) -> Option<CheckedTypeId> {
    if !ownership_moves_on_transfer(typed, payload) {
        return None;
    }
    let holder = payload_holder(typed, resolved, scrutinee, selector_type)?;
    typed.record_payload_view(symbol, PayloadView { holder, payload });
    Some(super::bindings::intern_views(typed, selector_type, payload))
}
