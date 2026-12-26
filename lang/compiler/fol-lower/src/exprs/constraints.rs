//! Calls of the routines that a constraint requires of a type parameter.

use super::cursor::{LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use super::expressions::{lent_type, lower_expression, lower_lent_place_path, place_can_change};
use crate::{
    ConstraintReceiver, LoweredInstrKind, LoweredLocalId, LoweredType, LoweredTypeId,
    LoweringError, LoweringErrorKind,
};
use fol_parser::ast::{AstNode, OwnershipOption, SyntaxNodeId};
use fol_resolver::{PackageIdentity, ReferenceKind, ScopeId, SourceUnitId};
use fol_typecheck::{CheckedTypeId, TypedPackage};
use std::collections::BTreeMap;

/// The place that `object` names or lends.
fn receiver_place(object: &AstNode) -> &AstNode {
    match object {
        AstNode::Commented { node, .. } => receiver_place(node),
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&OwnershipOption::Borrow) => receiver_place(operand),
        other => other,
    }
}

/// The text of a place made of a name and its fields.
fn named_place(place: &AstNode) -> Option<String> {
    match place {
        AstNode::Commented { node, .. } => named_place(node),
        AstNode::FieldAccess { object, field } => Some(format!("{}.{field}", named_place(object)?)),
        AstNode::Identifier { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// The name that a place starts at.
fn place_root(place: &AstNode) -> &AstNode {
    match place {
        AstNode::Commented { node: inner, .. }
        | AstNode::FieldAccess { object: inner, .. }
        | AstNode::IndexAccess {
            container: inner, ..
        }
        | AstNode::PatternAccess {
            container: inner, ..
        } => place_root(inner),
        other => other,
    }
}

/// Whether the owned binding at the root of a place is mutable.
fn owner_is_mutable(typed_package: &TypedPackage, root: &AstNode) -> bool {
    let program = &typed_package.program;
    root.syntax_id()
        .and_then(|id| {
            program
                .resolved()
                .reference_at(id, ReferenceKind::Identifier)
        })
        .and_then(|reference| reference.resolved)
        .and_then(|symbol| program.typed_symbol(symbol))
        .is_some_and(|symbol| symbol.is_mutable)
}

/// Lowers the call of `method` on a value of a constrained type parameter.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lower_constraint_call(
    typed_package: &TypedPackage,
    type_table: &crate::LoweredTypeTable,
    checked_type_map: &BTreeMap<CheckedTypeId, LoweredTypeId>,
    current_identity: &PackageIdentity,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    syntax_id: Option<SyntaxNodeId>,
    object: &AstNode,
    method: &str,
    args: &[AstNode],
) -> Result<Option<LoweredValue>, LoweringError> {
    let place = receiver_place(object);
    let found = lower_lent_place_path(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        place,
    )?;
    let is_place = found.is_some();
    let (root, path, type_id) = match found {
        Some(found) => found,
        None => {
            let value = lower_expression(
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
            (value.local_id, Vec::new(), value.type_id)
        }
    };
    let type_id = lent_type(type_table, type_id);
    let root_type = cursor
        .routine
        .locals
        .get(root)
        .and_then(|local| local.type_id)
        .and_then(|type_id| type_table.get(type_id));
    let receiver = ConstraintReceiver {
        method: method.to_string(),
        mutable: match root_type {
            _ if !is_place => true,
            Some(LoweredType::Borrowed { mutable: false, .. }) => false,
            Some(LoweredType::Borrowed { .. }) => {
                place_can_change(typed_package, type_table, decl_index, cursor, place)
            }
            _ => {
                owner_is_mutable(typed_package, place_root(place))
                    && place_can_change(typed_package, type_table, decl_index, cursor, place)
            }
        },
        payload: super::payloads::payload_place(cursor, root).filter(|_| path.is_empty()),
        name: named_place(place).filter(|_| is_place),
        parameter: type_table.render_type(type_id),
        origin: syntax_id.or_else(|| place.syntax_id()).and_then(|id| {
            typed_package
                .program
                .resolved()
                .syntax_index()
                .origin(id)
                .cloned()
        }),
        path,
        type_id,
    };

    let mut lowered_args: Vec<LoweredLocalId> = vec![root];
    lowered_args.extend(super::calls::lower_constraint_arguments(
        typed_package,
        type_table,
        checked_type_map,
        current_identity,
        decl_index,
        cursor,
        source_unit_id,
        scope_id,
        syntax_id,
        method,
        args,
    )?);
    let default_callee = super::calls::resolve_constraint_default_callee(
        typed_package,
        type_table,
        current_identity,
        decl_index,
        cursor,
        method,
        type_id,
        syntax_id,
    );
    let typed_node = syntax_id.and_then(|id| typed_package.program.typed_node(id));
    let error_type = typed_node
        .and_then(|node| node.recoverable_effect)
        .and_then(|effect| checked_type_map.get(&effect.error_type).copied());
    let result_type = super::helpers::call_result_type(
        typed_package,
        checked_type_map,
        typed_node
            .and_then(|node| node.inferred_type)
            .and_then(|checked| checked_type_map.get(&checked).copied()),
        error_type,
    );
    let result = result_type.map(|type_id| (cursor.allocate_local(type_id, None), type_id));
    cursor.push_instr(
        result.map(|(local, _)| local),
        LoweredInstrKind::ConstraintCall {
            receiver: Box::new(receiver),
            args: lowered_args,
            error_type,
            default_callee,
        },
    )?;
    Ok(result.map(|(local_id, type_id)| LoweredValue {
        local_id,
        type_id,
        recoverable_error_type: error_type,
    }))
}

/// The error for a constraint call without a result where a value is needed.
pub(crate) fn no_value_error(method: &str) -> LoweringError {
    LoweringError::with_kind(
        LoweringErrorKind::Unsupported,
        format!("constraint call '{method}' cannot be used as an expression without a result type"),
    )
}
