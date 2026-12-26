//! Growable-container methods (`values.push(x)`).
//!
//! These are receiver methods on a builtin container type rather than on a user
//! record, so they resolve here instead of through `routine_signature_for_method`.
//! The receiver is a mutable PLACE, not a transferred value, which is why this
//! runs before the receiver is typed as a value.

use fol_parser::ast::AstNode;
use fol_resolver::ResolvedProgram;

use super::helpers::{
    apparent_type_id, node_origin, resolve_container_method_receiver, ContainerFamily,
};
use super::{plain_value_expr, type_node_with_expectation, TypeContext, TypedExpr};
use crate::errors::{TypecheckError, TypecheckErrorKind};
use crate::types::CheckedType;
use crate::TypedProgram;
use fol_resolver::SymbolKind;

/// What a container method takes. `Element`, `Key` and `Value` resolve against
/// the receiver's own type arguments at each call site.
#[derive(Clone, Copy)]
enum ArgShape {
    Element,
    Index,
    Key,
    Value,
}

/// What a container method gives back.
#[derive(Clone, Copy)]
enum ResultShape {
    /// A statement — no value.
    None,
    /// The displaced element or value, as `opt[T]`.
    OptionalElement,
    OptionalValue,
    Bool,
    /// Every key, as `vec[K]`; or every value, as `vec[V]`.
    KeyVector,
    ValueVector,
    /// The number of distinct tuples, as `int`.
    Length,
}

/// Methods this module owns, per container family. On a container receiver they
/// always win; on any other receiver the call falls through to ordinary method
/// resolution, so a user routine named `push` on a record still works.
fn vector_method(method: &str) -> Option<(&'static [ArgShape], ResultShape)> {
    match method {
        "push" => Some((&[ArgShape::Element], ResultShape::None)),
        "pop" => Some((&[], ResultShape::OptionalElement)),
        "insert_at" => Some((&[ArgShape::Index, ArgShape::Element], ResultShape::None)),
        "remove_at" => Some((&[ArgShape::Index], ResultShape::OptionalElement)),
        "clear" => Some((&[], ResultShape::None)),
        "truncate" => Some((&[ArgShape::Index], ResultShape::None)),
        "sort" => Some((&[], ResultShape::None)),
        "swap" => Some((&[ArgShape::Index, ArgShape::Index], ResultShape::None)),
        "reserve" => Some((&[ArgShape::Index], ResultShape::None)),
        _ => None,
    }
}

// Methods that only read. They still route through the container path because
// they address the binding.s own local, but they must not demand a mutable one.
fn reads_only(method: &str) -> bool {
    matches!(
        method,
        "get" | "contains" | "keys" | "values" | "has" | "len"
    )
}

/// `rel[...]` methods. Each column-taking method takes one value per column.
fn relation_method(method: &str) -> Option<ResultShape> {
    match method {
        "add" | "remove" => Some(ResultShape::None),
        "has" => Some(ResultShape::Bool),
        "len" => Some(ResultShape::Length),
        _ => None,
    }
}

fn map_method(method: &str) -> Option<(&'static [ArgShape], ResultShape)> {
    match method {
        "insert" => Some((
            &[ArgShape::Key, ArgShape::Value],
            ResultShape::OptionalValue,
        )),
        "get" => Some((&[ArgShape::Key], ResultShape::OptionalValue)),
        "remove" => Some((&[ArgShape::Key], ResultShape::OptionalValue)),
        "contains" => Some((&[ArgShape::Key], ResultShape::Bool)),
        "clear" => Some((&[], ResultShape::None)),
        "keys" => Some((&[], ResultShape::KeyVector)),
        "values" => Some((&[], ResultShape::ValueVector)),
        _ => None,
    }
}

/// Every name either family owns, used to decide whether to engage at all.
fn is_container_method(method: &str) -> bool {
    vector_method(method).is_some() || map_method(method).is_some()
}

/// True when the receiver names a binding whose type is a container family, so
/// the container diagnostics are the right ones to produce. Anything else is
/// left to ordinary method resolution.
fn receiver_names_container(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    receiver: &AstNode,
) -> bool {
    receiver_container_type(typed, resolved, context, receiver).is_some_and(|container_type| {
        matches!(
            typed.type_table().get(container_type),
            Some(
                CheckedType::Vector { .. }
                    | CheckedType::Array { .. }
                    | CheckedType::Sequence { .. }
                    | CheckedType::Map { .. }
                    | CheckedType::Set { .. }
            )
        )
    })
}

fn receiver_names_relation(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    receiver: &AstNode,
) -> bool {
    receiver_container_type(typed, resolved, context, receiver).is_some_and(|container_type| {
        matches!(
            typed.type_table().get(container_type),
            Some(CheckedType::Relation { .. })
        )
    })
}

/// The apparent type of the binding, or binding field, a method receiver
/// names.
fn receiver_container_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    receiver: &AstNode,
) -> Option<crate::CheckedTypeId> {
    let (binding_name, steps) = super::helpers::unwind_place_path(receiver)?;
    let declared = super::helpers::find_symbol_in_nearest_scope(
        resolved,
        context.source_unit_id,
        context.scope_id,
        &binding_name,
        &[
            SymbolKind::Capture,
            SymbolKind::DestructureBinding,
            SymbolKind::ValueBinding,
            SymbolKind::LoopBinder,
            SymbolKind::RollingBinder,
            SymbolKind::Parameter,
        ],
    )
    .and_then(|symbol| typed.typed_symbol(symbol))
    .and_then(|symbol| symbol.declared_type)?;
    super::helpers::walk_place_path_type(typed, &binding_name, declared, &steps, "container method")
        .ok()
}

/// Whether a method receiver names a binding declared at file scope.
fn receiver_is_file_scope(
    resolved: &ResolvedProgram,
    context: TypeContext,
    receiver: &AstNode,
) -> bool {
    let Some((name, _)) = super::helpers::unwind_place_path(receiver) else {
        return false;
    };
    super::helpers::find_symbol_in_nearest_scope(
        resolved,
        context.source_unit_id,
        context.scope_id,
        &name,
        &[
            SymbolKind::Capture,
            SymbolKind::ValueBinding,
            SymbolKind::Parameter,
        ],
    )
    .and_then(|symbol| resolved.symbol(symbol))
    .and_then(|symbol| resolved.scope(symbol.scope))
    .is_some_and(|scope| {
        matches!(
            scope.kind,
            fol_resolver::ScopeKind::ProgramRoot { .. }
                | fol_resolver::ScopeKind::NamespaceRoot { .. }
                | fol_resolver::ScopeKind::SourceUnitRoot { .. }
        )
    })
}

/// `edges.add(1, 2)`, `.remove(..)`, `.has(..)`, and `.len()` on a `rel[...]`.
#[allow(clippy::too_many_arguments)]
fn type_relation_method_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    object: &AstNode,
    method: &str,
    args: &[AstNode],
    result: ResultShape,
) -> Result<TypedExpr, TypecheckError> {
    let receiver = resolve_container_method_receiver(
        typed,
        resolved,
        context.source_unit_id,
        context.scope_id,
        object,
        method,
        reads_only(method),
    )?;
    if let Some((_, steps)) = super::helpers::unwind_place_path(object) {
        let int_type = typed.builtin_types().int;
        for step in steps {
            if let super::helpers::PlaceStep::Index(index_node) = step {
                let idx_raw = type_node_with_expectation(
                    typed,
                    resolved,
                    context,
                    index_node,
                    Some(int_type),
                )?;
                let idx_expr = plain_value_expr(
                    typed,
                    context,
                    idx_raw,
                    node_origin(resolved, index_node),
                    format!("'.{method}' receiver index"),
                )?;
                let idx_actual =
                    idx_expr.required_value("container path index does not have a type")?;
                super::helpers::ensure_assignable(
                    typed,
                    int_type,
                    apparent_type_id(typed, idx_actual)?,
                    format!("'.{method}' receiver index"),
                    node_origin(resolved, index_node),
                )?;
            }
        }
    }
    let ContainerFamily::Relation { columns } = receiver.family else {
        return Err(TypecheckError::new(
            TypecheckErrorKind::Internal,
            "relation method receiver lost its relation type",
        ));
    };
    if reads_only(method) {
        // A read may load the receiver as a value, so it is typed as one.
        super::type_node(typed, resolved, context, object)?;
    } else if receiver_is_file_scope(resolved, context, object) {
        let message = format!(
            "'.{method}' changes a relation in place, and '{}' is declared at file scope; build the relation in a routine and pass it where it is read",
            receiver.binding_name
        );
        return Err(match node_origin(resolved, node) {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        });
    }
    let expected: &[crate::CheckedTypeId] = if method == "len" { &[] } else { &columns };
    if args.len() != expected.len() {
        let message = format!(
            "'.{method}' on '{}' takes {} argument(s), one per column, and got {}",
            receiver.binding_name,
            expected.len(),
            args.len()
        );
        return Err(match node_origin(resolved, node) {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::LogicArity, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::LogicArity, message),
        });
    }
    for (column, arg) in expected.iter().zip(args) {
        let origin = node_origin(resolved, arg).or_else(|| node_origin(resolved, node));
        let actual = type_node_with_expectation(typed, resolved, context, arg, Some(*column))?;
        let actual = plain_value_expr(
            typed,
            context,
            actual,
            origin.clone(),
            format!("'.{method}' on '{}'", receiver.binding_name),
        )?
        .required_value(format!("'.{method}' argument does not have a type"))?;
        super::helpers::ensure_assignable(
            typed,
            *column,
            apparent_type_id(typed, actual)?,
            format!("'.{method}' on '{}'", receiver.binding_name),
            origin,
        )?;
    }
    let result_type = match result {
        ResultShape::Bool => typed.builtin_types().bool_,
        ResultShape::Length => typed.builtin_types().int,
        _ => return Ok(TypedExpr::none()),
    };
    if let Some(syntax_id) = node.syntax_id() {
        typed.record_node_type(syntax_id, context.source_unit_id, result_type)?;
    }
    Ok(TypedExpr::value(result_type))
}

/// Type `receiver.<method>(args)` when the receiver is a growable container.
/// `Ok(None)` means this is not a container method call and ordinary method
/// resolution should proceed.
pub(crate) fn type_container_method_call(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    object: &AstNode,
    method: &str,
    args: &[AstNode],
) -> Result<Option<TypedExpr>, TypecheckError> {
    if let Some(result) = relation_method(method) {
        if receiver_names_relation(typed, resolved, context, object) {
            return type_relation_method_call(
                typed, resolved, context, node, object, method, args, result,
            )
            .map(Some);
        }
    }
    if !is_container_method(method) || !receiver_names_container(typed, resolved, context, object) {
        return Ok(None);
    }
    if !reads_only(method) && !typed.capability_model().supports_container_growth() {
        return Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            format!(
                "'.{method}' resizes a container, which allocates; it requires the 'memo' \
                 capability model or higher, and this artifact declares 'core'"
            ),
        ));
    }
    let receiver = resolve_container_method_receiver(
        typed,
        resolved,
        context.source_unit_id,
        context.scope_id,
        object,
        method,
        reads_only(method),
    )?;
    if let Some((_, steps)) = super::helpers::unwind_place_path(object) {
        let int_type = typed.builtin_types().int;
        for step in steps {
            if let super::helpers::PlaceStep::Index(index_node) = step {
                let idx_raw = type_node_with_expectation(
                    typed,
                    resolved,
                    context,
                    index_node,
                    Some(int_type),
                )?;
                let idx_expr = plain_value_expr(
                    typed,
                    context,
                    idx_raw,
                    node_origin(resolved, index_node),
                    format!("'.{method}' receiver index"),
                )?;
                let idx_actual =
                    idx_expr.required_value("container path index does not have a type")?;
                super::helpers::ensure_assignable(
                    typed,
                    int_type,
                    apparent_type_id(typed, idx_actual)?,
                    format!("'.{method}' receiver index"),
                    node_origin(resolved, index_node),
                )?;
            }
        }
    }
    // The receiver's family decides which method table applies, so `.push` on a
    // map and `.insert` on a vector are both named as wrong-family mistakes
    // rather than unknown methods.
    let (shapes, result) = match &receiver.family {
        ContainerFamily::Relation { .. } => {
            return Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("'rel[...]' has no '.{method}'; its methods are add, remove, has, and len"),
            ))
        }
        ContainerFamily::Vector { .. } => vector_method(method).ok_or_else(|| {
            TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("'vec[T]' has no '.{method}'; it is a 'map[K,V]' method"),
            )
        })?,
        ContainerFamily::Map { .. } => map_method(method).ok_or_else(|| {
            TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("'map[K,V]' has no '.{method}'; it is a 'vec[T]' method"),
            )
        })?,
    };
    if args.len() != shapes.len() {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "'.{method}' expects exactly {} argument(s), got {}",
                shapes.len(),
                args.len()
            ),
        ));
    }
    if method == "sort" {
        if let ContainerFamily::Vector { element } = receiver.family {
            let apparent = apparent_type_id(typed, element)?;
            let is_float = matches!(
                typed.type_table().get(apparent),
                Some(CheckedType::Builtin(crate::BuiltinType::Float(_)))
            );
            if !is_float && !crate::decls::type_satisfies_capability(typed, element, "ord")? {
                let message = format!(
                    "'.sort()' requires an orderable element type ('ord'), but '{}' is not orderable",
                    super::helpers::describe_type(typed, element)
                );
                return Err(match node_origin(resolved, node) {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::IncompatibleType,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
                });
            }
        }
    }
    let int_type = typed.builtin_types().int;
    let (element_type, key_type, value_type) = match receiver.family {
        ContainerFamily::Vector { element } => (element, int_type, element),
        ContainerFamily::Map { key, value } => (value, key, value),
        ContainerFamily::Relation { .. } => (int_type, int_type, int_type),
    };
    for (shape, arg) in shapes.iter().zip(args) {
        let expected = match shape {
            ArgShape::Element => element_type,
            ArgShape::Index => int_type,
            ArgShape::Key => key_type,
            ArgShape::Value => value_type,
        };
        let origin = node_origin(resolved, arg).or_else(|| node_origin(resolved, node));
        let actual_expr =
            type_node_with_expectation(typed, resolved, context, arg, Some(expected))?;
        let actual_expr = plain_value_expr(
            typed,
            context,
            actual_expr,
            origin.clone(),
            format!("'.{method}' on '{}'", receiver.binding_name),
        )?;
        let actual =
            actual_expr.required_value(format!("'.{method}' argument does not have a type"))?;
        super::helpers::ensure_assignable(
            typed,
            expected,
            apparent_type_id(typed, actual)?,
            format!("'.{method}' on '{}'", receiver.binding_name),
            origin,
        )?;
    }
    // A displaced or looked-up value comes back as `opt[T]`: absence is an
    // ordinary state to test for, not a fault.
    let result_type = match result {
        ResultShape::None => return Ok(Some(TypedExpr::none())),
        ResultShape::OptionalElement => typed.type_table_mut().intern(CheckedType::Optional {
            inner: element_type,
        }),
        ResultShape::OptionalValue => typed
            .type_table_mut()
            .intern(CheckedType::Optional { inner: value_type }),
        ResultShape::Bool => typed.builtin_types().bool_,
        ResultShape::KeyVector => typed.type_table_mut().intern(CheckedType::Vector {
            element_type: key_type,
        }),
        ResultShape::ValueVector => typed.type_table_mut().intern(CheckedType::Vector {
            element_type: value_type,
        }),
        ResultShape::Length => typed.builtin_types().int,
    };
    if let Some(syntax_id) = node.syntax_id() {
        typed.record_node_type(syntax_id, context.source_unit_id, result_type)?;
    }
    Ok(Some(TypedExpr::value(result_type)))
}

/// The type each argument of a container method fills, for one container type.
pub(crate) fn container_method_params(
    container: &CheckedType,
    method: &str,
) -> Vec<Option<crate::CheckedTypeId>> {
    let (shapes, key, element) = match container {
        CheckedType::Vector { element_type } => (vector_method(method), None, *element_type),
        CheckedType::Map {
            key_type,
            value_type,
        } => (map_method(method), Some(*key_type), *value_type),
        _ => return Vec::new(),
    };
    let Some((shapes, _)) = shapes else {
        return Vec::new();
    };
    shapes
        .iter()
        .map(|shape| match shape {
            ArgShape::Element | ArgShape::Value => Some(element),
            ArgShape::Key => key,
            ArgShape::Index => None,
        })
        .collect()
}

/// Whether a container method mutates its receiver, so a read-only loan rules
/// it out. `get`/`contains`/`keys`/`values` only observe.
pub(crate) fn mutating_container_method(method: &str) -> bool {
    (is_container_method(method) || relation_method(method).is_some()) && !reads_only(method)
}
