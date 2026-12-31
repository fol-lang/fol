use crate::{
    CheckedType, CheckedTypeId, RecoverableCallEffect, TypecheckError, TypecheckErrorKind,
    TypedProgram,
};
use fol_parser::ast::{AstNode, SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ReferenceKind, ResolvedProgram, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use fol_types::{FloatWidth, IntWidth};
use std::collections::{BTreeMap, BTreeSet};

use super::{ErrorCallMode, TypeContext, TypedExpr};

pub(crate) fn require_direct_channel_binding(
    resolved: &ResolvedProgram,
    reference_scope: ScopeId,
    channel: &AstNode,
) -> Result<(), TypecheckError> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = strip_comments(channel)
    else {
        return Err(with_node_origin(
            resolved,
            channel,
            TypecheckErrorKind::Unsupported,
            "channel endpoint access requires a direct local, parameter, or capture binding; projected fields and container elements are not supported",
        ));
    };
    let Some(symbol) = resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .and_then(|symbol| resolved.symbol(symbol))
    else {
        return Err(with_node_origin(
            resolved,
            channel,
            TypecheckErrorKind::Unsupported,
            "channel endpoint access requires a resolved routine-local binding",
        ));
    };
    let local_kind = matches!(
        symbol.kind,
        SymbolKind::ValueBinding
            | SymbolKind::LabelBinding
            | SymbolKind::DestructureBinding
            | SymbolKind::Parameter
            | SymbolKind::Capture
            | SymbolKind::LoopBinder
            | SymbolKind::RollingBinder
    );
    let nearest_routine = |mut scope: Option<ScopeId>| {
        while let Some(scope_id) = scope {
            let resolved_scope = resolved.scope(scope_id)?;
            if matches!(resolved_scope.kind, fol_resolver::ScopeKind::Routine) {
                return Some(scope_id);
            }
            scope = resolved_scope.parent;
        }
        None
    };
    let symbol_routine = nearest_routine(Some(symbol.scope));
    let reference_routine = nearest_routine(Some(reference_scope));
    if local_kind && symbol_routine.is_some() && symbol_routine == reference_routine {
        return Ok(());
    }
    Err(with_node_origin(
        resolved,
        channel,
        TypecheckErrorKind::Unsupported,
        "channel endpoint access requires a direct binding owned by the current routine; outer-routine and global channel values are not supported",
    ))
}

pub(crate) fn type_embeds_full_channel(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    if !typed.type_table().has_channel_or_eventual() {
        return false;
    }
    fn contains_channel(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visited: &mut std::collections::HashSet<CheckedTypeId>,
        hit_cycle: &mut bool,
    ) -> bool {
        if let Some(cached) = typed.contains_full_channel_cache().get(type_id) {
            return cached;
        }
        if !visited.insert(type_id) {
            *hit_cycle = true;
            return false;
        }
        let mut child_cycle = false;
        let result = if let Some(apparent) = typed.apparent_type_override(type_id) {
            contains_channel(typed, apparent, visited, &mut child_cycle)
        } else {
            match typed.type_table().get(type_id) {
                Some(CheckedType::Channel { .. }) | Some(CheckedType::Eventual { .. }) => true,
                Some(CheckedType::ChannelSender { element_type })
                | Some(CheckedType::ChannelReceiver { element_type }) => {
                    contains_channel(typed, *element_type, visited, &mut child_cycle)
                }
                Some(CheckedType::Declared { symbol, args, .. }) => {
                    args.iter()
                        .any(|arg| contains_channel(typed, *arg, visited, &mut child_cycle))
                        || typed
                            .typed_symbol(*symbol)
                            .and_then(|symbol| symbol.declared_type)
                            .is_some_and(|declared| {
                                contains_channel(typed, declared, visited, &mut child_cycle)
                            })
                }
                Some(CheckedType::Record { fields }) => fields
                    .values()
                    .any(|field| contains_channel(typed, *field, visited, &mut child_cycle)),
                Some(CheckedType::Entry { variants }) => variants
                    .values()
                    .flatten()
                    .any(|variant| contains_channel(typed, *variant, visited, &mut child_cycle)),
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type })
                | Some(CheckedType::Sequence { element_type }) => {
                    contains_channel(typed, *element_type, visited, &mut child_cycle)
                }
                Some(CheckedType::Set { member_types })
                | Some(CheckedType::Relation {
                    columns: member_types,
                }) => member_types
                    .iter()
                    .any(|member| contains_channel(typed, *member, visited, &mut child_cycle)),
                Some(CheckedType::Map {
                    key_type,
                    value_type,
                }) => {
                    contains_channel(typed, *key_type, visited, &mut child_cycle)
                        || contains_channel(typed, *value_type, visited, &mut child_cycle)
                }
                Some(CheckedType::Optional { inner })
                | Some(CheckedType::Owned { inner })
                | Some(CheckedType::Borrowed { inner, .. })
                | Some(CheckedType::Pointer { target: inner, .. }) => {
                    contains_channel(typed, *inner, visited, &mut child_cycle)
                }
                Some(CheckedType::Error { inner }) => inner
                    .is_some_and(|inner| contains_channel(typed, inner, visited, &mut child_cycle)),
                Some(CheckedType::Routine(signature)) => signature
                    .params
                    .iter()
                    .copied()
                    .chain(signature.return_type)
                    .chain(signature.error_type)
                    .any(|part| contains_channel(typed, part, visited, &mut child_cycle)),
                Some(CheckedType::ForeignHandle { .. }) | Some(CheckedType::Builtin(_)) | None => {
                    false
                }
            }
        };
        if result || !child_cycle {
            typed.contains_full_channel_cache().insert(type_id, result);
        } else {
            *hit_cycle = true;
        }
        result
    }

    fn embeds_root(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        root_visited: &mut std::collections::HashSet<CheckedTypeId>,
    ) -> bool {
        if !root_visited.insert(type_id) {
            return false;
        }
        if let Some(apparent) = typed.apparent_type_override(type_id) {
            return embeds_root(typed, apparent, root_visited);
        }
        let mut visited = std::collections::HashSet::new();
        let mut hit_cycle = false;
        match typed.type_table().get(type_id) {
            Some(CheckedType::Channel { element_type }) => {
                contains_channel(typed, *element_type, &mut visited, &mut hit_cycle)
            }
            Some(CheckedType::Eventual {
                value_type,
                error_type,
            }) => {
                contains_channel(typed, *value_type, &mut visited, &mut hit_cycle)
                    || error_type.is_some_and(|error| {
                        contains_channel(typed, error, &mut visited, &mut hit_cycle)
                    })
            }
            Some(CheckedType::Declared { symbol, args, .. }) => {
                args.iter()
                    .any(|arg| contains_channel(typed, *arg, &mut visited, &mut hit_cycle))
                    || typed
                        .typed_symbol(*symbol)
                        .and_then(|symbol| symbol.declared_type)
                        .is_some_and(|declared| embeds_root(typed, declared, root_visited))
            }
            _ => contains_channel(typed, type_id, &mut visited, &mut hit_cycle),
        }
    }

    if let Some(false) = typed.contains_full_channel_cache().get(type_id) {
        return false;
    }
    embeds_root(typed, type_id, &mut std::collections::HashSet::new())
}

pub(crate) fn reject_embedded_full_channel(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    if !type_embeds_full_channel(typed, type_id) {
        return Ok(());
    }
    let message = "full chn[T] and evt[T] values cannot be embedded in aggregate or wrapper types; keep them as direct routine-local bindings or named-routine parameters";
    Err(origin.map_or_else(
        || TypecheckError::new(TypecheckErrorKind::Unsupported, message),
        |origin| TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin),
    ))
}

pub(crate) fn reject_embedded_full_channel_for_node(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    type_id: CheckedTypeId,
    node: &AstNode,
) -> Result<(), TypecheckError> {
    if !type_embeds_full_channel(typed, type_id) {
        return Ok(());
    }
    reject_embedded_full_channel(typed, type_id, node_origin(resolved, node))
}

pub(crate) fn type_contains_shared_pointer(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    fn contains(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visiting: &mut BTreeSet<CheckedTypeId>,
    ) -> bool {
        if !visiting.insert(type_id) {
            return false;
        }
        let result = if let Some(apparent) = typed.apparent_type_override(type_id) {
            contains(typed, apparent, visiting)
        } else {
            match typed.type_table().get(type_id) {
                // `Rc`-backed (non-sync) shared pointers AND their weak
                // observers (`std::rc::Weak`) block a boundary crossing; the
                // `Arc`-backed sync forms are thread-safe and may cross (their
                // target is still checked recursively, so a sync pointer
                // wrapping an `Rc`-family value stays blocked).
                Some(CheckedType::Pointer {
                    sync: false,
                    shared,
                    weak,
                    ..
                }) if *shared || *weak => true,
                Some(CheckedType::Pointer { target, .. }) => contains(typed, *target, visiting),
                Some(CheckedType::Declared { symbol, args, .. }) => {
                    args.iter().any(|arg| contains(typed, *arg, visiting))
                        || typed
                            .typed_symbol(*symbol)
                            .and_then(|symbol| symbol.declared_type)
                            .is_some_and(|declared| contains(typed, declared, visiting))
                }
                Some(CheckedType::Record { fields }) => fields
                    .values()
                    .any(|field| contains(typed, *field, visiting)),
                Some(CheckedType::Entry { variants }) => variants
                    .values()
                    .flatten()
                    .any(|variant| contains(typed, *variant, visiting)),
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type })
                | Some(CheckedType::Sequence { element_type })
                | Some(CheckedType::Channel { element_type })
                | Some(CheckedType::ChannelSender { element_type })
                | Some(CheckedType::ChannelReceiver { element_type }) => {
                    contains(typed, *element_type, visiting)
                }
                Some(CheckedType::Set { member_types })
                | Some(CheckedType::Relation {
                    columns: member_types,
                }) => member_types
                    .iter()
                    .any(|member| contains(typed, *member, visiting)),
                Some(CheckedType::Map {
                    key_type,
                    value_type,
                }) => {
                    contains(typed, *key_type, visiting) || contains(typed, *value_type, visiting)
                }
                Some(CheckedType::Optional { inner })
                | Some(CheckedType::Owned { inner })
                | Some(CheckedType::Borrowed { inner, .. }) => contains(typed, *inner, visiting),
                Some(CheckedType::Error { inner }) => {
                    inner.is_some_and(|inner| contains(typed, inner, visiting))
                }
                Some(CheckedType::Eventual {
                    value_type,
                    error_type,
                }) => {
                    contains(typed, *value_type, visiting)
                        || error_type.is_some_and(|error| contains(typed, error, visiting))
                }
                // An opaque handle is one address: nothing is nested inside it.
                Some(CheckedType::ForeignHandle { .. })
                | Some(CheckedType::Builtin(_))
                | Some(CheckedType::Routine(_))
                | None => false,
            }
        };
        result
    }

    contains(typed, type_id, &mut BTreeSet::new())
}

pub(crate) fn type_contains_borrowed(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    fn contains(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visiting: &mut BTreeSet<CheckedTypeId>,
    ) -> bool {
        if !visiting.insert(type_id) {
            return false;
        }
        let result = if let Some(apparent) = typed.apparent_type_override(type_id) {
            contains(typed, apparent, visiting)
        } else {
            match typed.type_table().get(type_id) {
                Some(CheckedType::Borrowed { .. }) => true,
                Some(CheckedType::Declared { symbol, args, .. }) => {
                    args.iter().any(|arg| contains(typed, *arg, visiting))
                        || typed
                            .typed_symbol(*symbol)
                            .and_then(|symbol| symbol.declared_type)
                            .is_some_and(|declared| contains(typed, declared, visiting))
                }
                Some(CheckedType::Record { fields }) => fields
                    .values()
                    .any(|field| contains(typed, *field, visiting)),
                Some(CheckedType::Entry { variants }) => variants
                    .values()
                    .flatten()
                    .any(|variant| contains(typed, *variant, visiting)),
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type })
                | Some(CheckedType::Sequence { element_type })
                | Some(CheckedType::Channel { element_type })
                | Some(CheckedType::ChannelSender { element_type })
                | Some(CheckedType::ChannelReceiver { element_type }) => {
                    contains(typed, *element_type, visiting)
                }
                Some(CheckedType::Set { member_types })
                | Some(CheckedType::Relation {
                    columns: member_types,
                }) => member_types
                    .iter()
                    .any(|member| contains(typed, *member, visiting)),
                Some(CheckedType::Map {
                    key_type,
                    value_type,
                }) => {
                    contains(typed, *key_type, visiting) || contains(typed, *value_type, visiting)
                }
                Some(CheckedType::Optional { inner })
                | Some(CheckedType::Owned { inner })
                | Some(CheckedType::Pointer { target: inner, .. }) => {
                    contains(typed, *inner, visiting)
                }
                Some(CheckedType::Error { inner }) => {
                    inner.is_some_and(|inner| contains(typed, inner, visiting))
                }
                Some(CheckedType::Eventual {
                    value_type,
                    error_type,
                }) => {
                    contains(typed, *value_type, visiting)
                        || error_type.is_some_and(|error| contains(typed, error, visiting))
                }
                // An opaque handle is one address: nothing is nested inside it.
                Some(CheckedType::ForeignHandle { .. })
                | Some(CheckedType::Builtin(_))
                | Some(CheckedType::Routine(_))
                | None => false,
            }
        };
        result
    }

    contains(typed, type_id, &mut BTreeSet::new())
}

/// Whether `type_id` is (after peeling apparent-type overrides) an eventual
/// handle. Used to forbid eventuals from entering detached tasks (V3_MEM §8.1).
pub(crate) fn type_is_eventual(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    let resolved = typed.apparent_type_override(type_id).unwrap_or(type_id);
    matches!(
        typed.type_table().get(resolved),
        Some(CheckedType::Eventual { .. })
    )
}

/// Whether `type_id` is, or transitively contains a field/element of, a type
/// that claims custom finalization (`fin`). Used to forbid `fin` values in
/// positions that never run finalization, such as top-level/global storage.
pub(crate) fn type_contains_fin(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    if !typed.has_fin_types() {
        return false;
    }
    fn contains(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visiting: &mut BTreeSet<CheckedTypeId>,
    ) -> bool {
        if !visiting.insert(type_id) {
            return false;
        }
        let result = if typed.type_claims_fin(type_id) {
            true
        } else if let Some(apparent) = typed.apparent_type_override(type_id) {
            contains(typed, apparent, visiting)
        } else {
            match typed.type_table().get(type_id) {
                Some(CheckedType::Declared { symbol, args, .. }) => {
                    args.iter().any(|arg| contains(typed, *arg, visiting))
                        || typed
                            .typed_symbol(*symbol)
                            .and_then(|symbol| symbol.declared_type)
                            .is_some_and(|declared| contains(typed, declared, visiting))
                }
                Some(CheckedType::Record { fields }) => fields
                    .values()
                    .any(|field| contains(typed, *field, visiting)),
                Some(CheckedType::Entry { variants }) => variants
                    .values()
                    .flatten()
                    .any(|variant| contains(typed, *variant, visiting)),
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type })
                | Some(CheckedType::Sequence { element_type })
                | Some(CheckedType::Channel { element_type })
                | Some(CheckedType::ChannelReceiver { element_type }) => {
                    contains(typed, *element_type, visiting)
                }
                Some(CheckedType::Set { member_types })
                | Some(CheckedType::Relation {
                    columns: member_types,
                }) => member_types
                    .iter()
                    .any(|member| contains(typed, *member, visiting)),
                Some(CheckedType::Map {
                    key_type,
                    value_type,
                }) => {
                    contains(typed, *key_type, visiting) || contains(typed, *value_type, visiting)
                }
                Some(
                    CheckedType::Optional { inner }
                    | CheckedType::Owned { inner }
                    | CheckedType::Error { inner: Some(inner) },
                ) => contains(typed, *inner, visiting),
                _ => false,
            }
        };
        result
    }

    contains(typed, type_id, &mut BTreeSet::new())
}

/// The types whose values are stored directly inside a value of `type_id`.
fn nested_types(typed: &TypedProgram, type_id: CheckedTypeId) -> Vec<CheckedTypeId> {
    match typed.type_table().get(type_id) {
        Some(CheckedType::Declared { symbol, args, .. }) => args
            .iter()
            .copied()
            .chain(
                typed
                    .typed_symbol(*symbol)
                    .and_then(|symbol| symbol.declared_type),
            )
            .collect(),
        Some(CheckedType::Record { fields }) => fields.values().copied().collect(),
        Some(CheckedType::Entry { variants }) => variants.values().flatten().copied().collect(),
        Some(
            CheckedType::Set { member_types }
            | CheckedType::Relation {
                columns: member_types,
            },
        ) => member_types.clone(),
        Some(CheckedType::Map {
            key_type,
            value_type,
        }) => vec![*key_type, *value_type],
        Some(CheckedType::Eventual {
            value_type,
            error_type,
        }) => std::iter::once(*value_type).chain(*error_type).collect(),
        Some(CheckedType::Error { inner }) => inner.iter().copied().collect(),
        Some(
            CheckedType::Array { element_type, .. }
            | CheckedType::Vector { element_type }
            | CheckedType::Sequence { element_type }
            | CheckedType::Channel { element_type }
            | CheckedType::ChannelSender { element_type }
            | CheckedType::ChannelReceiver { element_type },
        ) => vec![*element_type],
        Some(
            CheckedType::Optional { inner }
            | CheckedType::Owned { inner }
            | CheckedType::Borrowed { inner, .. }
            | CheckedType::Pointer { target: inner, .. },
        ) => vec![*inner],
        Some(
            CheckedType::ForeignHandle { .. } | CheckedType::Builtin(_) | CheckedType::Routine(_),
        )
        | None => Vec::new(),
    }
}

/// The kinds of value that may not be handed to another thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrossingBlocker {
    Fin,
    Generic,
    Borrowed,
    SharedPointer,
    Routine,
}

impl CrossingBlocker {
    /// The refused values as they are named inside another sentence.
    pub(crate) fn contents(self) -> &'static str {
        match self {
            Self::Fin => "a 'fin' value",
            Self::Generic => "a generic value",
            Self::Borrowed => "borrowed values",
            Self::SharedPointer => "shared Rc pointers",
            Self::Routine => "a routine value",
        }
    }

    /// The whole refusal: what cannot cross, why, and what to write instead.
    pub(crate) fn refusal(self) -> &'static str {
        match self {
            Self::Fin => "a 'fin' value cannot cross a spawn or async task boundary because it is not 'send': its finalizer belongs to the thread that owns the value; keep it here and pass the plain data the task needs",
            Self::Generic => "a generic value crosses a spawn or async thread boundary only with a thread-safety promise; declare the parameter as '(T: send)' so every call site is checked, or use a concrete thread-safe value",
            Self::Borrowed => "borrowed values cannot cross a spawn or async thread boundary because the owner may be gone while the task still runs; pass an owned value with '[cpy]', '[cln]' or '[mov]'",
            Self::SharedPointer => "values containing shared Rc pointers cannot cross a spawn or async thread boundary because their reference count is not synchronized; use 'ptr[shared, sync, T]', or pass the plain data",
            Self::Routine => "a routine value cannot cross a spawn or async thread boundary because what it captured belongs to this thread; spawn a named routine directly and pass it the data",
        }
    }
}

/// The first part of `type_id` that keeps its values on their own thread,
/// looking through every type a value can be stored in.
pub(crate) fn crossing_blocker(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
) -> Option<CrossingBlocker> {
    fn find(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visited: &mut BTreeSet<CheckedTypeId>,
    ) -> Option<CrossingBlocker> {
        if !visited.insert(type_id) {
            return None;
        }
        if typed.type_claims_fin(type_id) {
            return Some(CrossingBlocker::Fin);
        }
        if let Some(apparent) = typed.apparent_type_override(type_id) {
            return find(typed, apparent, visited);
        }
        match typed.type_table().get(type_id)? {
            CheckedType::Borrowed { .. } => return Some(CrossingBlocker::Borrowed),
            CheckedType::Routine(_) => return Some(CrossingBlocker::Routine),
            CheckedType::Pointer {
                sync: false,
                shared,
                weak,
                ..
            } if *shared || *weak => return Some(CrossingBlocker::SharedPointer),
            _ => {}
        }
        nested_types(typed, type_id)
            .into_iter()
            .find_map(|nested| find(typed, nested, visited))
    }

    if crate::decls::checked_type_contains_unsendable_generic_param(typed, type_id) {
        return Some(CrossingBlocker::Generic);
    }
    find(typed, type_id, &mut BTreeSet::new())
}

/// The operator that makes a second value of `type_id`, if the type allows one.
fn duplicate_operator(typed: &TypedProgram, type_id: CheckedTypeId) -> Option<&'static str> {
    use super::operators::generic_parameter_missing_capability as missing;
    if typed.type_resolves_to_lin(type_id) {
        return None;
    }
    let copies = missing(typed, type_id, "copy").is_none()
        && crate::decls::type_lacks_copy(typed, type_id) == Ok(false)
        && crate::decls::type_is_nominal_aggregate_lacking_copy(typed, type_id) == Ok(false);
    let clones = missing(typed, type_id, "clone").is_none()
        && crate::decls::type_lacks_clone(typed, type_id) == Ok(false);
    copies.then_some("[cpy]").or(clones.then_some("[cln]"))
}

/// What to write at the move at `origin` so that `symbol` keeps its value.
pub(crate) fn way_to_keep(
    typed: &TypedProgram,
    symbol: SymbolId,
    origin: &SyntaxOrigin,
) -> Option<String> {
    let name = super::bindings::owner_name(typed.resolved(), symbol);
    match typed.move_way(origin)? {
        crate::model::MoveWay::Taken(payload) => {
            let taken = super::bindings::owner_name(typed.resolved(), payload);
            let type_id = typed.payload_view(payload)?.payload;
            match duplicate_operator(typed, type_id) {
                Some(operator) => Some(format!("pass '{operator}{taken}' on in the arm")),
                None if payload == symbol => None,
                None => Some(format!("only look at '{taken}' in the arm")),
            }
        }
        crate::model::MoveWay::Stated => {
            let declared = typed.typed_symbol(symbol)?.declared_type?;
            let operator = duplicate_operator(typed, declared)?;
            Some(format!("pass '{operator}{name}' instead of '[mov]{name}'"))
        }
    }
}

/// What to write at the move at `origin` so that a field of `symbol` keeps its
/// value.
pub(crate) fn way_to_keep_field(
    typed: &TypedProgram,
    symbol: SymbolId,
    origin: &SyntaxOrigin,
) -> Option<String> {
    let crate::model::MoveWay::Taken(payload) = typed.move_way(origin)? else {
        return None;
    };
    way_to_keep(typed, symbol, origin).filter(|_| payload != symbol)
}

/// The message for a use of the field `place` of `symbol` after the move at `origin`.
pub(crate) fn moved_field_message(
    typed: &TypedProgram,
    symbol: SymbolId,
    place: &str,
    origin: &SyntaxOrigin,
) -> String {
    match way_to_keep_field(typed, symbol, origin) {
        Some(keep) => format!("use of moved field '{place}'; to keep it, {keep}"),
        None => format!("use of moved field '{place}'"),
    }
}

/// The message for a use of `symbol` after the move at `origin`.
pub(crate) fn moved_binding_message(
    typed: &TypedProgram,
    symbol: SymbolId,
    name: &str,
    origin: &SyntaxOrigin,
) -> String {
    let on_heap = typed
        .typed_symbol(symbol)
        .and_then(|symbol| symbol.declared_type)
        .and_then(|type_id| typed.type_table().get(type_id))
        .is_some_and(|found| {
            matches!(
                found,
                CheckedType::Owned { .. }
                    | CheckedType::Pointer {
                        shared: false,
                        weak: false,
                        raw: false,
                        ..
                    }
            )
        });
    let kind = if on_heap { "heap-owned " } else { "" };
    match way_to_keep(typed, symbol, origin) {
        Some(keep) => format!("use of moved {kind}binding '{name}'; to keep it, {keep}"),
        None => format!("use of moved {kind}binding '{name}'"),
    }
}

/// Whether `type_id` stores a `fin` value *inside* another value — a record
/// field, container element, shell payload or type argument — as opposed to
/// being the finalized value itself. Finalization is registered per directly
/// owned binding or parameter, so a contained `fin` value has no owner that
/// would ever call its finalizer.
pub(crate) fn type_has_nested_fin(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    if !typed.has_fin_types() {
        return false;
    }
    fn walk(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visited: &mut BTreeSet<CheckedTypeId>,
    ) -> bool {
        let mut current = type_id;
        loop {
            if !visited.insert(current) {
                return false;
            }
            if let Some(apparent) = typed.apparent_type_override(current) {
                current = apparent;
                continue;
            }
            match typed.type_table().get(current) {
                Some(CheckedType::Declared { symbol, args, .. }) => {
                    if args.iter().any(|arg| type_contains_fin(typed, *arg)) {
                        return true;
                    }
                    match typed
                        .typed_symbol(*symbol)
                        .and_then(|symbol| symbol.declared_type)
                    {
                        Some(declared) => current = declared,
                        None => return false,
                    }
                }
                Some(CheckedType::Record { fields }) => {
                    return fields.values().any(|field| {
                        !typed.type_resolves_to_fin(*field) && walk(typed, *field, visited)
                    });
                }
                Some(CheckedType::Entry { variants }) => {
                    return variants
                        .values()
                        .flatten()
                        .any(|variant| type_contains_fin(typed, *variant));
                }
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type })
                | Some(CheckedType::Sequence { element_type })
                | Some(CheckedType::Channel { element_type })
                | Some(CheckedType::ChannelReceiver { element_type }) => {
                    let element_type = *element_type;
                    return !typed.type_resolves_to_fin(element_type)
                        && type_contains_fin(typed, element_type);
                }
                Some(CheckedType::Set { member_types })
                | Some(CheckedType::Relation {
                    columns: member_types,
                }) => {
                    return member_types.iter().any(|member| {
                        !typed.type_resolves_to_fin(*member) && type_contains_fin(typed, *member)
                    });
                }
                Some(CheckedType::Map {
                    key_type,
                    value_type,
                }) => {
                    let (key_type, value_type) = (*key_type, *value_type);
                    return [key_type, value_type].iter().any(|part| {
                        !typed.type_resolves_to_fin(*part) && type_contains_fin(typed, *part)
                    });
                }
                Some(
                    CheckedType::Optional { inner }
                    | CheckedType::Owned { inner }
                    | CheckedType::Error { inner: Some(inner) },
                ) => {
                    let inner = *inner;
                    return !typed.type_resolves_to_fin(inner) && type_contains_fin(typed, inner);
                }
                _ => return false,
            }
        }
    }

    walk(typed, type_id, &mut BTreeSet::new())
}

/// Whether a value of `type_id` holds a `fin` value behind a shared or weak
/// pointer.
fn type_shares_fin(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    fn shares(
        typed: &TypedProgram,
        type_id: CheckedTypeId,
        visited: &mut BTreeSet<CheckedTypeId>,
    ) -> bool {
        if !visited.insert(type_id) {
            return false;
        }
        if let Some(apparent) = typed.apparent_type_override(type_id) {
            return shares(typed, apparent, visited);
        }
        let parts: Vec<CheckedTypeId> = match typed.type_table().get(type_id) {
            Some(CheckedType::Pointer { raw: true, .. }) => return false,
            Some(CheckedType::Pointer {
                target,
                shared,
                weak,
                ..
            }) => {
                if (*shared || *weak) && type_contains_fin(typed, *target) {
                    return true;
                }
                vec![*target]
            }
            Some(CheckedType::Declared { symbol, args, .. }) => typed
                .typed_symbol(*symbol)
                .and_then(|symbol| symbol.declared_type)
                .into_iter()
                .chain(args.iter().copied())
                .collect(),
            Some(CheckedType::Record { fields }) => fields.values().copied().collect(),
            Some(CheckedType::Entry { variants }) => variants.values().flatten().copied().collect(),
            Some(CheckedType::Set { member_types }) => member_types.clone(),
            Some(CheckedType::Map {
                key_type,
                value_type,
            }) => vec![*key_type, *value_type],
            Some(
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
                | CheckedType::Optional { inner }
                | CheckedType::Owned { inner }
                | CheckedType::Error { inner: Some(inner) },
            ) => vec![*inner],
            _ => Vec::new(),
        };
        parts.into_iter().any(|part| shares(typed, part, visited))
    }

    typed.has_fin_types() && shares(typed, type_id, &mut BTreeSet::new())
}

/// Reject a storage position that would swallow a nested `fin` value. Silently
/// skipping a finalizer is worse than refusing the program: the source reads as
/// if the resource is released (V3_MEM §6).
pub(crate) fn reject_nested_fin_storage(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    origin: Option<SyntaxOrigin>,
    subject: &str,
) -> Result<(), TypecheckError> {
    let message = if type_shares_fin(typed, type_id) {
        format!(
            "{subject} holds a 'fin' value behind a shared pointer in '{}'; its finalizer would never run, because no single scope owns a shared value — own it through 'ptr[T]' or a plain binding, and lend it with '[bor]'",
            describe_type(typed, type_id)
        )
    } else if type_has_nested_fin(typed, type_id) {
        format!(
            "{subject} holds a 'fin' value buried inside '{}'; a 'fin' binding, record field, or container *element* is finalized at scope exit, but reaching one nested deeper than that — inside a container's element, an entry variant, or a generic argument — would need a per-element walk the compiler cannot emit, so the finalizer would never run — hold the 'fin' value directly, or give it its own binding and transfer it with '[mov]'",
            describe_type(typed, type_id)
        )
    } else {
        return Ok(());
    };
    Err(match origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
    })
}

/// Refuse a mutex around a value that owns a finalizer.
pub(crate) fn reject_fin_in_mutex(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    origin: Option<SyntaxOrigin>,
    name: &str,
) -> Result<(), TypecheckError> {
    if !type_contains_fin(typed, type_id) {
        return Ok(());
    }
    let message = format!(
        "mutex '{name}' cannot guard '{}', because a 'fin' value is finalized by the one binding that owns it, while a mutex is shared by all its handles; keep the 'fin' value in a binding of its own and guard the plain data",
        describe_type(typed, type_id)
    );
    Err(match origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
    })
}

pub(crate) fn observe_context(context: TypeContext) -> TypeContext {
    TypeContext {
        error_call_mode: ErrorCallMode::Observe,
        ..context
    }
}

pub(crate) fn reject_recoverable_plain_use(
    origin: Option<SyntaxOrigin>,
    usage: impl Into<String>,
) -> Result<(), TypecheckError> {
    let usage = usage.into();
    let message = format!(
        "{usage} cannot use '/ ErrorType' routine results as plain values; handle them immediately with '||' or check(...)"
    );
    Err(match origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
    })
}

pub(crate) fn is_recoverable_eventual_type(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    matches!(
        typed.type_table().get(type_id),
        Some(CheckedType::Eventual {
            error_type: Some(_),
            ..
        })
    )
}

pub(crate) fn reject_discarded_recoverable_eventual(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    if !is_recoverable_eventual_type(typed, type_id) {
        return Ok(());
    }
    let message = "discarding a recoverable eventual loses its error; bind it, await it, and handle the result with '||' or check(...)";
    Err(origin.map_or_else(
        || TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
        |origin| TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin),
    ))
}

fn recoverable_eventual_exit_error(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    predicate: impl Fn(&crate::model::RecoverableEventualObligation) -> bool,
    exit_origin: Option<SyntaxOrigin>,
    boundary: &str,
) -> Result<(), TypecheckError> {
    let outstanding = typed
        .recoverable_eventual_obligations()
        .find(|(_, obligation)| predicate(obligation))
        .map(|(symbol, obligation)| (symbol, obligation.clone()));
    let Some((symbol, obligation)) = outstanding else {
        return Ok(());
    };
    let name = resolved
        .symbol(symbol)
        .map(|symbol| symbol.name.as_str())
        .unwrap_or("<unknown>");
    let message = format!(
        "recoverable eventual binding '{name}' must be awaited and handled with '||' or check(...) before {boundary}"
    );
    let primary = exit_origin.clone().or_else(|| obligation.origin.clone());
    let mut error = primary.map_or_else(
        || TypecheckError::new(TypecheckErrorKind::InvalidInput, message.clone()),
        |origin| {
            TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message.clone(), origin)
        },
    );
    if let (Some(exit_origin), Some(origin)) = (exit_origin.as_ref(), obligation.origin) {
        if exit_origin != &origin {
            error = error.with_related_origin(origin, "recoverable eventual created here");
        }
    }
    Err(error)
}

/// Reject crossing a processor boundary while a lifetime-scoped mutex guard
/// value is live (V3_MEM §8.3: "the guard cannot ... cross spawn, await,
/// blocking receive, or blocking select"). Only the guard-VALUE form
/// (`var[mut, bor] guard = ([bor]mux).lock()`) is bound; the handle-lock form
/// may cross for concurrent access.
pub(crate) fn reject_bound_guard_boundary(
    typed: &TypedProgram,
    boundary: &str,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let Some(guard) = typed.active_bound_guard() else {
        return Ok(());
    };
    let message = format!(
        "a mutex guard cannot cross {boundary}; end it ('[end]guard' or scope exit) before {boundary}"
    );
    let error = match origin {
        Some(origin) => TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin),
        None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
    };
    Err(error.with_related_origin(guard.origin.clone(), "mutex guard acquired here"))
}

pub(crate) fn reject_recoverable_eventuals_in_scope(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    scope: ScopeId,
) -> Result<(), TypecheckError> {
    recoverable_eventual_exit_error(
        typed,
        resolved,
        |obligation| obligation.owner_scope == scope,
        None,
        "leaving its lexical scope",
    )
}

pub(crate) fn nearest_routine_scope(
    resolved: &ResolvedProgram,
    mut scope: ScopeId,
) -> Option<ScopeId> {
    loop {
        let resolved_scope = resolved.scope(scope)?;
        if resolved_scope.kind == fol_resolver::ScopeKind::Routine {
            return Some(scope);
        }
        scope = resolved_scope.parent?;
    }
}

pub(crate) fn reject_all_recoverable_eventuals(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    current_scope: ScopeId,
    exit_origin: Option<SyntaxOrigin>,
    boundary: &str,
) -> Result<(), TypecheckError> {
    let current_routine = nearest_routine_scope(resolved, current_scope);
    recoverable_eventual_exit_error(
        typed,
        resolved,
        |obligation| nearest_routine_scope(resolved, obligation.owner_scope) == current_routine,
        exit_origin,
        boundary,
    )
}

pub(crate) fn reject_recoverable_eventuals_leaving_scope(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    ancestor: ScopeId,
    exit_origin: Option<SyntaxOrigin>,
    boundary: &str,
) -> Result<(), TypecheckError> {
    recoverable_eventual_exit_error(
        typed,
        resolved,
        |obligation| {
            let mut obligation_scope = obligation.activation_scope;
            loop {
                if obligation_scope == ancestor {
                    break true;
                }
                let Some(parent) = resolved
                    .scope(obligation_scope)
                    .and_then(|scope| scope.parent)
                else {
                    break false;
                };
                obligation_scope = parent;
            }
        },
        exit_origin,
        boundary,
    )
}

pub(crate) fn merge_recoverable_effects(
    typed: &TypedProgram,
    origin: Option<SyntaxOrigin>,
    usage: &str,
    effects: impl IntoIterator<Item = Option<RecoverableCallEffect>>,
) -> Result<Option<RecoverableCallEffect>, TypecheckError> {
    let mut merged: Option<RecoverableCallEffect> = None;
    for effect in effects.into_iter().flatten() {
        match merged {
            None => merged = Some(effect),
            Some(existing) if existing.error_type == effect.error_type => {}
            Some(existing) => {
                let message = format!(
                    "{usage} mixes incompatible recoverable error types '{}' and '{}'",
                    describe_type(typed, existing.error_type),
                    describe_type(typed, effect.error_type),
                );
                let mut error = match origin.clone() {
                    Some(origin) => TypecheckError::with_origin(
                        TypecheckErrorKind::IncompatibleType,
                        message,
                        origin,
                    ),
                    None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
                };
                if let Some((note, related)) =
                    diamond_version_split_note(typed, existing.error_type, effect.error_type)
                {
                    error = error.with_note(&note);
                    for (rel_origin, label) in related {
                        error = error.with_related_origin(rel_origin, label);
                    }
                }
                return Err(error);
            }
        }
    }
    Ok(merged)
}

pub(crate) trait IntoLazyOrigin {
    fn into_origin(self) -> Option<SyntaxOrigin>;
}

impl IntoLazyOrigin for Option<SyntaxOrigin> {
    fn into_origin(self) -> Option<SyntaxOrigin> {
        self
    }
}

impl IntoLazyOrigin for (&ResolvedProgram, &AstNode) {
    fn into_origin(self) -> Option<SyntaxOrigin> {
        node_origin(self.0, self.1)
    }
}

impl IntoLazyOrigin for (&ResolvedProgram, Option<&AstNode>) {
    fn into_origin(self) -> Option<SyntaxOrigin> {
        self.1.and_then(|node| node_origin(self.0, node))
    }
}

pub(crate) fn plain_value_expr(
    typed: &TypedProgram,
    context: TypeContext,
    expr: TypedExpr,
    origin: impl IntoLazyOrigin,
    usage: impl Into<String>,
) -> Result<TypedExpr, TypecheckError> {
    if expr.recoverable_effect.is_some() {
        match context.error_call_mode {
            ErrorCallMode::Propagate => {
                let _ = typed;
                reject_recoverable_plain_use(origin.into_origin(), usage)?;
            }
            ErrorCallMode::Observe => {}
        }
    }
    Ok(expr)
}

pub(crate) fn apparent_type_id(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
) -> Result<CheckedTypeId, TypecheckError> {
    let mut current = type_id;
    let mut seen = BTreeSet::new();

    loop {
        if let Some(next) = typed.apparent_type_override(current) {
            if next == current {
                return Ok(current);
            }
            current = next;
            continue;
        }
        match typed.type_table().get(current) {
            Some(CheckedType::Owned { inner }) | Some(CheckedType::Borrowed { inner, .. }) => {
                current = *inner;
            }
            // A generic parameter is an opaque placeholder with no underlying
            // type, so there is nothing to expand to — the same reason the type
            // importer refuses to expand one. Expanding it is also unsound
            // across a package boundary: an imported parameter keeps its
            // DEFINING package's symbol id, which can collide with an unrelated
            // local symbol, and the expansion then yields that symbol's type.
            // That surfaced as `expects 'fun(): int'` on a call to an imported
            // `wrap(T)(value: T): T`, where the id happened to match local
            // `main`.
            Some(CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            }) => {
                return Ok(current);
            }
            Some(CheckedType::Declared { symbol, .. }) => {
                if !seen.insert(*symbol) {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        "declared type expansion encountered a cycle",
                    ));
                }
                let Some(next) = typed
                    .typed_symbol(*symbol)
                    .and_then(|symbol| symbol.declared_type)
                else {
                    return Ok(current);
                };
                if next == current {
                    return Ok(current);
                }
                current = next;
            }
            _ => return Ok(current),
        }
    }
}

pub(crate) fn channel_element_type(
    typed: &TypedProgram,
    channel_type: CheckedTypeId,
) -> Result<CheckedTypeId, TypecheckError> {
    let apparent = apparent_type_id(typed, channel_type)?;
    match typed.type_table().get(apparent) {
        Some(CheckedType::Channel { element_type })
        | Some(CheckedType::ChannelSender { element_type }) => Ok(*element_type),
        _ => Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "channel endpoint access requires chn[T], got '{}'",
                describe_type(typed, channel_type)
            ),
        )),
    }
}

pub(crate) fn expected_nil_shell_type(
    typed: &TypedProgram,
    expected_type: Option<CheckedTypeId>,
) -> Result<Option<CheckedTypeId>, TypecheckError> {
    let Some(expected_type) = expected_type else {
        return Ok(None);
    };
    let expected_apparent = apparent_type_id(typed, expected_type)?;
    Ok(match typed.type_table().get(expected_apparent) {
        Some(CheckedType::Optional { .. }) | Some(CheckedType::Error { .. }) => Some(expected_type),
        _ => None,
    })
}

pub(crate) fn channel_receiver_element_type(
    typed: &TypedProgram,
    channel_type: CheckedTypeId,
) -> Result<CheckedTypeId, TypecheckError> {
    let apparent = apparent_type_id(typed, channel_type)?;
    match typed.type_table().get(apparent) {
        // A full channel receives on its own embedded receiver; a first-class
        // `chn[rx, T]` receiver value receives through the moved unique handle.
        Some(CheckedType::Channel { element_type })
        | Some(CheckedType::ChannelReceiver { element_type }) => Ok(*element_type),
        Some(CheckedType::ChannelSender { .. }) => Err(TypecheckError::new(
            TypecheckErrorKind::Ownership,
            "sender-only channel endpoints cannot receive; keep the single receiver in the owning routine",
        )),
        _ => Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "channel receive requires chn[T], got '{}'",
                describe_type(typed, channel_type)
            ),
        )),
    }
}

pub(crate) fn is_error_shell_type(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
) -> Result<bool, TypecheckError> {
    let apparent = apparent_type_id(typed, type_id)?;
    Ok(matches!(
        typed.type_table().get(apparent),
        Some(CheckedType::Error { .. })
    ))
}

pub(crate) fn reject_recoverable_error_shell_conversion(
    typed: &TypedProgram,
    expected_type: CheckedTypeId,
    actual_expr: &TypedExpr,
    origin: Option<SyntaxOrigin>,
    surface: impl Into<String>,
) -> Result<(), TypecheckError> {
    if actual_expr.recoverable_effect.is_none() || !is_error_shell_type(typed, expected_type)? {
        return Ok(());
    }

    let message = format!(
        "{} cannot turn a '/ ErrorType' routine result into err[...]; err[...] is the storable error form, so handle the call with '||' or check(...)",
        surface.into()
    );
    Err(match origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
    })
}

pub(crate) fn unwrap_shell_result_type(
    typed: &TypedProgram,
    operand_type: CheckedTypeId,
) -> Result<Option<CheckedTypeId>, TypecheckError> {
    let apparent = apparent_type_id(typed, operand_type)?;
    Ok(match typed.type_table().get(apparent) {
        Some(CheckedType::Optional { inner }) => Some(*inner),
        Some(CheckedType::Error { inner: Some(inner) }) => Some(*inner),
        Some(CheckedType::Error { inner: None }) => None,
        _ => None,
    })
}

pub(crate) fn origin_for(
    resolved: &ResolvedProgram,
    syntax_id: SyntaxNodeId,
) -> Option<SyntaxOrigin> {
    resolved.syntax_index().origin(syntax_id).cloned()
}

pub(crate) fn loop_body_scope(
    resolved: &ResolvedProgram,
    syntax_id: Option<SyntaxNodeId>,
) -> Result<ScopeId, TypecheckError> {
    let syntax_id = syntax_id.ok_or_else(|| {
        internal_error("loop syntax anchor disappeared before typechecking", None)
    })?;
    let scope_id = resolved.scope_for_syntax(syntax_id).ok_or_else(|| {
        internal_error(
            "resolved loop body scope disappeared before typechecking",
            None,
        )
    })?;
    let valid = resolved.scope(scope_id).is_some_and(|scope| {
        matches!(
            scope.kind,
            fol_resolver::ScopeKind::Block | fol_resolver::ScopeKind::LoopBinder
        )
    });
    if !valid {
        return Err(internal_error(
            "resolved loop syntax anchor does not point at a loop body scope",
            None,
        ));
    }
    Ok(scope_id)
}

pub(crate) fn collect_syntax_ids(node: &AstNode, syntax_ids: &mut BTreeSet<SyntaxNodeId>) {
    if let Some(syntax_id) = node.syntax_id() {
        syntax_ids.insert(syntax_id);
    }
    node.for_each_child(&mut |child| collect_syntax_ids(child, syntax_ids));
}

pub(crate) fn node_origin(resolved: &ResolvedProgram, node: &AstNode) -> Option<SyntaxOrigin> {
    node.min_syntax_id()
        .and_then(|syntax_id| origin_for(resolved, syntax_id))
}

pub(crate) fn with_node_origin(
    resolved: &ResolvedProgram,
    node: &AstNode,
    kind: TypecheckErrorKind,
    message: impl Into<String>,
) -> TypecheckError {
    if let Some(origin) = node_origin(resolved, node) {
        TypecheckError::with_origin(kind, message, origin)
    } else {
        TypecheckError::new(kind, message)
    }
}

pub(crate) fn find_symbol_in_scope(
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
    kind: SymbolKind,
) -> Option<SymbolId> {
    let canonical = fol_types::canonical_identifier_key(name);
    resolved
        .symbols_named_in_scope(scope_id, &canonical)
        .into_iter()
        .find(|symbol| {
            symbol.source_unit == source_unit_id && symbol.name == name && symbol.kind == kind
        })
        .map(|symbol| symbol.id)
}

pub(crate) fn find_symbol_in_scope_chain(
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
    kind: SymbolKind,
) -> Option<SymbolId> {
    find_symbol_in_nearest_scope(resolved, source_unit_id, scope_id, name, &[kind])
}

/// Walk scopes from innermost to outermost, matching any of `kinds` at each scope before ascending.
pub(crate) fn find_symbol_in_nearest_scope(
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
    kinds: &[SymbolKind],
) -> Option<SymbolId> {
    let mut current_scope = Some(scope_id);
    while let Some(scope_id) = current_scope {
        for &kind in kinds {
            if let Some(symbol_id) =
                find_symbol_in_scope(resolved, source_unit_id, scope_id, name, kind)
            {
                return Some(symbol_id);
            }
        }
        current_scope = resolved.scope(scope_id).and_then(|scope| scope.parent);
    }
    None
}

pub(crate) fn record_symbol_type(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
    kind: SymbolKind,
    type_id: CheckedTypeId,
) -> Result<(), TypecheckError> {
    let Some(symbol_id) =
        find_symbol_in_scope_chain(resolved, source_unit_id, scope_id, name, kind)
    else {
        return Err(internal_error(
            format!("typed symbol facts lost local symbol '{name}'"),
            None,
        ));
    };
    let Some(symbol) = typed.typed_symbol_mut(symbol_id) else {
        return Err(internal_error(
            format!("typed symbol facts lost local symbol '{name}'"),
            None,
        ));
    };
    symbol.declared_type = Some(type_id);
    Ok(())
}

pub(crate) fn binding_kind_for(node: &AstNode) -> SymbolKind {
    match node {
        AstNode::LabDecl { .. } => SymbolKind::LabelBinding,
        _ => SymbolKind::ValueBinding,
    }
}

pub(crate) fn ensure_assignable(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
    surface: String,
    origin: impl IntoLazyOrigin,
) -> Result<(), TypecheckError> {
    if is_v1_assignable(typed, expected, actual)? {
        return Ok(());
    }

    let message = format!(
        "{surface} expects '{}' but got '{}'",
        describe_type(typed, expected),
        describe_type(typed, actual)
    );
    let mut error = match origin.into_origin() {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::IncompatibleType, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::IncompatibleType, message),
    };
    if let Some((note, related)) = diamond_version_split_note(typed, expected, actual) {
        error = error.with_note(&note);
        for (rel_origin, label) in related {
            error = error.with_related_origin(rel_origin, label);
        }
    }
    Err(error)
}

fn peel_declared_alias(typed: &TypedProgram, mut id: CheckedTypeId) -> CheckedTypeId {
    let mut seen = BTreeSet::new();
    while seen.insert(id) {
        if let Some(CheckedType::Declared {
            symbol,
            kind: crate::DeclaredTypeKind::Alias,
            ..
        }) = typed.type_table().get(id)
        {
            if let Some(underlying) = typed
                .apparent_type_override(id)
                .or_else(|| typed.typed_symbol(*symbol).and_then(|s| s.declared_type))
            {
                id = underlying;
                continue;
            }
        }
        break;
    }
    id
}

fn find_diamond_split_symbols(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
    visited: &mut BTreeSet<(CheckedTypeId, CheckedTypeId)>,
) -> Option<(SymbolId, SymbolId, String)> {
    let expected = peel_declared_alias(typed, expected);
    let actual = peel_declared_alias(typed, actual);
    if expected == actual || !visited.insert((expected, actual)) {
        return None;
    }
    let left = typed.type_table().get(expected)?;
    let right = typed.type_table().get(actual)?;
    match (left, right) {
        (
            CheckedType::Declared {
                symbol: sym_a,
                name: name_a,
                args: args_a,
                ..
            },
            CheckedType::Declared {
                symbol: sym_b,
                name: name_b,
                args: args_b,
                ..
            },
        ) => {
            if sym_a != sym_b && name_a == name_b {
                return Some((*sym_a, *sym_b, name_a.clone()));
            }
            if sym_a == sym_b && args_a.len() == args_b.len() {
                for (&a, &b) in args_a.iter().zip(args_b.iter()) {
                    if let Some(found) = find_diamond_split_symbols(typed, a, b, visited) {
                        return Some(found);
                    }
                }
            }
            None
        }
        (CheckedType::Owned { inner: a }, CheckedType::Owned { inner: b })
        | (CheckedType::Borrowed { inner: a, .. }, CheckedType::Borrowed { inner: b, .. })
        | (CheckedType::Optional { inner: a }, CheckedType::Optional { inner: b })
        | (CheckedType::Pointer { target: a, .. }, CheckedType::Pointer { target: b, .. })
        | (
            CheckedType::Array {
                element_type: a, ..
            },
            CheckedType::Array {
                element_type: b, ..
            },
        )
        | (CheckedType::Vector { element_type: a }, CheckedType::Vector { element_type: b })
        | (CheckedType::Sequence { element_type: a }, CheckedType::Sequence { element_type: b })
        | (CheckedType::Channel { element_type: a }, CheckedType::Channel { element_type: b })
        | (
            CheckedType::ChannelSender { element_type: a },
            CheckedType::ChannelSender { element_type: b },
        )
        | (
            CheckedType::ChannelReceiver { element_type: a },
            CheckedType::ChannelReceiver { element_type: b },
        )
        | (CheckedType::Error { inner: Some(a) }, CheckedType::Error { inner: Some(b) }) => {
            find_diamond_split_symbols(typed, *a, *b, visited)
        }
        (CheckedType::Set { member_types: a }, CheckedType::Set { member_types: b })
        | (CheckedType::Relation { columns: a }, CheckedType::Relation { columns: b }) => a
            .iter()
            .zip(b.iter())
            .find_map(|(&la, &rb)| find_diamond_split_symbols(typed, la, rb, visited)),
        (
            CheckedType::Eventual {
                value_type: va,
                error_type: ea,
            },
            CheckedType::Eventual {
                value_type: vb,
                error_type: eb,
            },
        ) => find_diamond_split_symbols(typed, *va, *vb, visited).or_else(|| match (ea, eb) {
            (Some(la), Some(rb)) => find_diamond_split_symbols(typed, *la, *rb, visited),
            _ => None,
        }),
        (CheckedType::Routine(ra), CheckedType::Routine(rb)) => ra
            .params
            .iter()
            .zip(rb.params.iter())
            .find_map(|(&pa, &pb)| find_diamond_split_symbols(typed, pa, pb, visited))
            .or_else(|| match (ra.return_type, rb.return_type) {
                (Some(a), Some(b)) => find_diamond_split_symbols(typed, a, b, visited),
                _ => None,
            })
            .or_else(|| match (ra.error_type, rb.error_type) {
                (Some(a), Some(b)) => find_diamond_split_symbols(typed, a, b, visited),
                _ => None,
            }),
        (
            CheckedType::Map {
                key_type: ka,
                value_type: va,
            },
            CheckedType::Map {
                key_type: kb,
                value_type: vb,
            },
        ) => find_diamond_split_symbols(typed, *ka, *kb, visited)
            .or_else(|| find_diamond_split_symbols(typed, *va, *vb, visited)),
        (CheckedType::Owned { inner: a }, _)
        | (CheckedType::Borrowed { inner: a, .. }, _)
        | (CheckedType::Optional { inner: a }, _)
        | (CheckedType::Error { inner: Some(a) }, _) => {
            find_diamond_split_symbols(typed, *a, actual, visited)
        }
        (_, CheckedType::Owned { inner: b }) | (_, CheckedType::Borrowed { inner: b, .. }) => {
            find_diamond_split_symbols(typed, expected, *b, visited)
        }
        _ => None,
    }
}

fn diamond_version_split_note(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
) -> Option<(String, Vec<(SyntaxOrigin, String)>)> {
    let (sym_a, sym_b, type_name) =
        find_diamond_split_symbols(typed, expected, actual, &mut BTreeSet::new())?;
    let pkg_a = &typed.declaration_origin(sym_a)?.package_identity;
    let pkg_b = &typed.declaration_origin(sym_b)?.package_identity;
    if pkg_a.display_name != pkg_b.display_name || pkg_a.canonical_root == pkg_b.canonical_root {
        return None;
    }
    let display = &pkg_a.display_name;
    let note = format!(
        "; note: both types are '{display}::{type_name}' from two different package roots ('{}' vs '{}'); align their dependency versions or unify them with 'follows' or 'override_dep' in root build.fol",
        pkg_a.canonical_root, pkg_b.canonical_root
    );
    let mut related = Vec::new();
    if let Some(origin) = typed
        .resolved()
        .symbol(sym_a)
        .and_then(|symbol| symbol.origin.clone())
    {
        related.push((
            origin,
            format!(
                "expected '{display}::{type_name}' from '{}'",
                pkg_a.canonical_root
            ),
        ));
    }
    if let Some(origin) = typed
        .resolved()
        .symbol(sym_b)
        .and_then(|symbol| symbol.origin.clone())
    {
        related.push((
            origin,
            format!(
                "found '{display}::{type_name}' from '{}'",
                pkg_b.canonical_root
            ),
        ));
    }
    Some((note, related))
}

pub(crate) fn is_v1_assignable(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
) -> Result<bool, TypecheckError> {
    if expected == actual || actual == typed.builtin_types().never {
        return Ok(true);
    }

    let expected_apparent = apparent_type_id(typed, expected)?;
    let actual_apparent = apparent_type_id(typed, actual)?;
    if actual_apparent == typed.builtin_types().never
        || same_assignment_type(typed, expected, actual)?
    {
        return Ok(true);
    }

    Ok(match typed.type_table().get(expected_apparent) {
        Some(CheckedType::ChannelSender {
            element_type: expected_element,
        }) => matches!(
            typed.type_table().get(actual_apparent),
            Some(CheckedType::Channel {
                element_type: actual_element,
            }) if actual_element == expected_element
        ),
        Some(CheckedType::Owned { inner }) if *inner == actual_apparent => true,
        Some(CheckedType::Pointer {
            target: expected_target,
            raw: true,
            ..
        }) if matches!(
            typed.type_table().get(*expected_target),
            Some(CheckedType::Builtin(crate::BuiltinType::Never))
        ) =>
        {
            match typed.type_table().get(actual) {
                Some(CheckedType::Borrowed { inner, .. }) => {
                    crate::asm_check::checked_borrowed_pointee_is_abi_safe(typed, *inner)
                }
                _ => matches!(
                    typed.type_table().get(actual_apparent),
                    Some(
                        CheckedType::Pointer { .. }
                            | CheckedType::Builtin(crate::BuiltinType::Int(
                                fol_types::IntWidth::U64
                                    | fol_types::IntWidth::I64
                                    | fol_types::IntWidth::UArch
                                    | fol_types::IntWidth::Arch,
                            ))
                    )
                ),
            }
        }
        Some(CheckedType::Borrowed {
            inner: expected_inner,
            mutable: expected_mut,
            lifetime: expected_lt,
        }) => matches!(
            typed.type_table().get(actual_apparent),
            Some(CheckedType::Borrowed {
                inner: actual_inner,
                mutable: actual_mut,
                lifetime: actual_lt,
            }) if actual_inner == expected_inner
                && (!expected_mut || *actual_mut)
                && (expected_lt == actual_lt || expected_lt.is_none() || actual_lt.is_none())
        ),
        Some(CheckedType::Optional { inner }) => same_assignment_type(typed, *inner, actual)?,
        Some(CheckedType::Error { inner: Some(inner) }) => {
            same_assignment_type(typed, *inner, actual)?
        }
        // Routine values are compatible on their callable SHAPE. Parameter
        // names and defaultedness are per-declaration metadata (they are
        // part of the interned identity so named-argument binding stays
        // correct), but they must not block passing one routine where a
        // same-shaped routine type is expected. A `fun` value fits a `pro`
        // slot; a `pro` value never fits a `fun` slot.
        Some(CheckedType::Routine(expected_routine)) => {
            match typed.type_table().get(actual_apparent) {
                Some(CheckedType::Routine(actual_routine)) => {
                    (expected_routine.procedure || !actual_routine.procedure)
                        && (expected_routine.env_lifetime || !actual_routine.env_lifetime)
                        && expected_routine.params == actual_routine.params
                        && expected_routine.return_type == actual_routine.return_type
                        && expected_routine.error_type == actual_routine.error_type
                        && expected_routine.variadic_index == actual_routine.variadic_index
                        && expected_routine.mutex_params == actual_routine.mutex_params
                        && expected_routine.generic_params == actual_routine.generic_params
                        && expected_routine.generic_constraints
                            == actual_routine.generic_constraints
                }
                _ => false,
            }
        }
        _ => false,
    })
}

pub(crate) fn nominal_aggregate(
    typed: &TypedProgram,
    mut type_id: CheckedTypeId,
) -> Option<(SymbolId, &[CheckedTypeId])> {
    let mut seen = BTreeSet::new();
    loop {
        match typed.type_table().get(type_id)? {
            CheckedType::Owned { inner } | CheckedType::Borrowed { inner, .. } => type_id = *inner,
            CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            } => return None,
            CheckedType::Declared {
                symbol, kind, args, ..
            } => {
                let underlying = typed.apparent_type_override(type_id).or_else(|| {
                    typed
                        .typed_symbol(*symbol)
                        .and_then(|entry| entry.declared_type)
                })?;
                if *kind == crate::DeclaredTypeKind::Type
                    && matches!(
                        typed.type_table().get(underlying),
                        Some(CheckedType::Record { .. } | CheckedType::Entry { .. })
                    )
                {
                    return Some((*symbol, args));
                }
                if !seen.insert(type_id) {
                    return None;
                }
                type_id = underlying;
            }
            _ => return None,
        }
    }
}

/// The declared type that a type name or an alias of it stands for. A generic
/// type has none, its arguments are not part of the name.
pub(crate) fn declared_type_of_name(
    typed: &mut TypedProgram,
    symbol_id: SymbolId,
) -> Option<CheckedTypeId> {
    let symbol = typed.typed_symbol(symbol_id)?;
    match symbol.kind {
        SymbolKind::Type if symbol.generic_params.is_empty() => {
            let name = typed.resolved().symbol(symbol_id)?.name.clone();
            Some(typed.type_table_mut().intern(CheckedType::Declared {
                symbol: symbol_id,
                name,
                kind: crate::DeclaredTypeKind::Type,
                args: Vec::new(),
            }))
        }
        SymbolKind::Alias => symbol.declared_type.filter(|target| {
            matches!(
                typed.type_table().get(*target),
                Some(CheckedType::Declared { .. })
            )
        }),
        _ => None,
    }
}

pub(crate) fn same_assignment_type(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    actual: CheckedTypeId,
) -> Result<bool, TypecheckError> {
    fn compare(
        typed: &TypedProgram,
        expected: CheckedTypeId,
        actual: CheckedTypeId,
        active: &mut BTreeSet<(CheckedTypeId, CheckedTypeId)>,
    ) -> Result<bool, TypecheckError> {
        if expected == actual {
            return Ok(true);
        }
        if let (Some((left, left_args)), Some((right, right_args))) = (
            nominal_aggregate(typed, expected),
            nominal_aggregate(typed, actual),
        ) {
            if left != right
                || left_args.len() != right_args.len()
                || !active.insert((expected, actual))
            {
                return Ok(false);
            }
            for (&a, &b) in left_args.iter().zip(right_args) {
                if !compare(typed, a, b, active)? {
                    return Ok(false);
                }
            }
            active.remove(&(expected, actual));
            return Ok(true);
        }
        Ok(apparent_type_id(typed, expected)? == apparent_type_id(typed, actual)?)
    }
    compare(typed, expected, actual, &mut BTreeSet::new())
}

pub(crate) fn describe_type(typed: &TypedProgram, type_id: CheckedTypeId) -> String {
    // Render every type through the shared renderer so diagnostics read as
    // FOL surface syntax (`int`, `bol`, `vec[int]`, `Point`) rather than the
    // internal Rust `Debug` form (`Builtin(Int)`, `Vector { element_type: .. }`).
    let shape = typed.type_table().get(type_id);
    if matches!(
        shape,
        Some(CheckedType::Entry { .. } | CheckedType::Record { .. })
    ) {
        if let Some(name) = declared_name_of_shape(typed, type_id) {
            return name;
        }
    }
    typed.type_table().render_type(type_id)
}

/// The name of the one type declaration that has this record or entry shape.
fn declared_name_of_shape(typed: &TypedProgram, shape: CheckedTypeId) -> Option<String> {
    let resolved = typed.resolved();
    let mut names = typed
        .all_typed_symbols()
        .filter(|symbol| symbol.declared_type == Some(shape))
        .filter_map(|symbol| resolved.symbol(symbol.symbol_id))
        .filter(|symbol| symbol.kind == SymbolKind::Type)
        .map(|symbol| symbol.name.clone());
    names.next().filter(|_| names.next().is_none())
}

/// Whether two operands with the shapes `left_shape` and `right_shape` have the
/// same type; entries of one shape differ when their declarations do.
pub(crate) fn same_operand_type(
    typed: &TypedProgram,
    (left, left_shape): (CheckedTypeId, CheckedTypeId),
    (right, right_shape): (CheckedTypeId, CheckedTypeId),
) -> Result<bool, TypecheckError> {
    if left_shape != right_shape {
        return Ok(false);
    }
    if matches!(
        typed.type_table().get(left_shape),
        Some(CheckedType::Entry { .. })
    ) {
        return same_assignment_type(typed, left, right);
    }
    Ok(true)
}

pub(crate) fn is_equality_type(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    // A generic parameter bound by `ord` is equatable, for the same reason it
    // is orderable: the bound promises a total order, and a total order decides
    // equality. Without this, `>` compiled on a `T: ord` while `==` did not,
    // which is an asymmetry with no meaning behind it — and it blocked every
    // generic container routine that has to compare elements.
    if let Some(CheckedType::Declared {
        kind: crate::DeclaredTypeKind::GenericParameter,
        symbol,
        ..
    }) = typed.type_table().get(type_id)
    {
        return typed
            .generic_capability_constraints(*symbol)
            .is_some_and(|bounds| bounds.contains("ord"));
    }
    matches!(
        typed.type_table().get(type_id),
        Some(CheckedType::Builtin(crate::BuiltinType::Int(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Float(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Bool))
            | Some(CheckedType::Builtin(crate::BuiltinType::Char(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Str))
            | Some(CheckedType::Entry { .. })
    )
}

pub(crate) fn is_ordered_type(typed: &TypedProgram, type_id: CheckedTypeId) -> bool {
    // A generic parameter is orderable exactly when it declares the `ord`
    // capability bound; the call site re-checks the actual, so the body may
    // rely on the promise.
    if let Some(CheckedType::Declared {
        kind: crate::DeclaredTypeKind::GenericParameter,
        symbol,
        ..
    }) = typed.type_table().get(type_id)
    {
        return typed
            .generic_capability_constraints(*symbol)
            .is_some_and(|bounds| bounds.contains("ord"));
    }
    matches!(
        typed.type_table().get(type_id),
        Some(CheckedType::Builtin(crate::BuiltinType::Int(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Float(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Char(_)))
            | Some(CheckedType::Builtin(crate::BuiltinType::Str))
    )
}

pub(crate) fn internal_error(
    message: impl Into<String>,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    if let Some(origin) = origin {
        TypecheckError::with_origin(TypecheckErrorKind::Internal, message, origin)
    } else {
        TypecheckError::new(TypecheckErrorKind::Internal, message)
    }
}

pub(crate) enum PlaceStep<'a> {
    Field(&'a str),
    Index(&'a AstNode),
}

pub(crate) fn unwind_place_path<'a>(node: &'a AstNode) -> Option<(String, Vec<PlaceStep<'a>>)> {
    let mut steps = Vec::new();
    let mut cur = strip_comments(node);
    loop {
        match cur {
            AstNode::Identifier { name, .. } => {
                steps.reverse();
                return Some((name.clone(), steps));
            }
            AstNode::QualifiedIdentifier { path } => {
                steps.reverse();
                return Some((path.joined(), steps));
            }
            AstNode::FieldAccess { object, field } => {
                steps.push(PlaceStep::Field(field.as_str()));
                cur = strip_comments(object);
            }
            AstNode::IndexAccess { container, index } => {
                steps.push(PlaceStep::Index(index.as_ref()));
                cur = strip_comments(container);
            }
            _ => return None,
        }
    }
}

pub(crate) fn walk_place_path_type(
    typed: &TypedProgram,
    root_name: &str,
    root: CheckedTypeId,
    steps: &[PlaceStep<'_>],
    context_label: &str,
) -> Result<CheckedTypeId, TypecheckError> {
    let place = declared_place_type(typed, root_name, root, steps, context_label)?;
    apparent_type_id(typed, place)
}

/// The type of a place as its holder declares it.
pub(crate) fn declared_place_type(
    typed: &TypedProgram,
    root_name: &str,
    mut current: CheckedTypeId,
    steps: &[PlaceStep<'_>],
    context_label: &str,
) -> Result<CheckedTypeId, TypecheckError> {
    for step in steps {
        current = apparent_type_id(typed, current)?;
        match step {
            PlaceStep::Field(field) => {
                let Some(CheckedType::Record { fields }) = typed.type_table().get(current) else {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!("{context_label} through '.{field}' requires a record"),
                    ));
                };
                let Some(field_type) = fields.get(*field).copied() else {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "'{root_name}' does not expose a field named '{field}'{}",
                            known_names_hint(field, "fields", fields.keys().cloned().collect())
                        ),
                    ));
                };
                current = field_type;
            }
            PlaceStep::Index(_) => match typed.type_table().get(current) {
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type }) => {
                    current = *element_type;
                }
                Some(CheckedType::Sequence { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "'seq[T]' is the persistent linked-list family; positional in-place \
                         writes are not part of its contract — use 'vec[T]'",
                    ))
                }
                Some(CheckedType::Map { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "map elements cannot be projected as mutable place targets",
                    ))
                }
                Some(CheckedType::Set { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "'set[...]' is the tuple-member form, where each position has its own \
                         type; positional assignment into a set is not defined",
                    ))
                }
                _ => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "{context_label} requires an array or vector, got '{}'",
                            describe_type(typed, current)
                        ),
                    ))
                }
            },
        }
    }
    Ok(current)
}

pub(crate) fn ensure_assignable_target(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    target: &AstNode,
) -> Result<(), TypecheckError> {
    match strip_comments(target) {
        AstNode::Identifier { name, .. } => {
            ensure_binding_reassignable(typed, resolved, source_unit_id, scope_id, name)
        }
        AstNode::QualifiedIdentifier { path } => {
            ensure_binding_reassignable(typed, resolved, source_unit_id, scope_id, &path.joined())
        }
        AstNode::FieldAccess { field, .. } => {
            let Some((binding_name, steps)) = unwind_place_path(target) else {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    format!(
                        "nested field assignment targets like '.{field}' require a binding-rooted place path"
                    ),
                ));
            };
            let symbol = find_symbol_in_nearest_scope(
                resolved,
                source_unit_id,
                scope_id,
                &binding_name,
                &[
                    SymbolKind::Capture,
                    SymbolKind::DestructureBinding,
                    SymbolKind::ValueBinding,
                    SymbolKind::LoopBinder,
                    SymbolKind::RollingBinder,
                    SymbolKind::Parameter,
                ],
            );
            let declared = symbol
                .and_then(|symbol| typed.typed_symbol(symbol))
                .and_then(|symbol| symbol.declared_type);
            if let Some(CheckedType::Borrowed { mutable: false, .. }) =
                declared.and_then(|type_id| typed.type_table().get(type_id))
            {
                return Err(with_node_origin(
                    resolved,
                    target,
                    TypecheckErrorKind::BorrowMutability,
                    format!(
                        "cannot assign into field '{field}' through the shared loan '{binding_name}'; \
                         a '[bor]' view is read-only"
                    ),
                ));
            }
            if !binding_is_mutable_by_name(typed, resolved, source_unit_id, scope_id, &binding_name)
            {
                let action = format!("assign into field '{field}'");
                reject_change_of_loop_copy(resolved, symbol, &binding_name, &action)?;
                if binding_name == "self" {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        format!(
                            "cannot assign into field '{field}' of the method receiver; \
                             receiver mutation is not part of the current V1 surface"
                        ),
                    ));
                }
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "cannot assign into field '{field}' of immutable binding '{binding_name}'; \
                         declare the instance with 'var[mut]' to allow field assignment"
                    ),
                ));
            }
            if let Some(root_type) = declared {
                let _ = walk_place_path_type(
                    typed,
                    &binding_name,
                    root_type,
                    &steps[..steps.len().saturating_sub(1)],
                    "field assignment",
                )?;
            }
            Ok(())
        }
        AstNode::IndexAccess {
            container,
            index: _,
        } => {
            let Some((binding_name, prefix_steps)) = unwind_place_path(container) else {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    "indexed assignment targets require a binding-rooted place path",
                ));
            };
            let symbol = find_symbol_in_nearest_scope(
                resolved,
                source_unit_id,
                scope_id,
                &binding_name,
                &[
                    SymbolKind::Capture,
                    SymbolKind::DestructureBinding,
                    SymbolKind::ValueBinding,
                    SymbolKind::LoopBinder,
                    SymbolKind::RollingBinder,
                    SymbolKind::Parameter,
                ],
            );
            if symbol
                .and_then(|symbol| typed.typed_symbol(symbol))
                .is_some_and(|symbol| symbol.is_mutex)
            {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    format!(
                        "cannot assign into an element of 'mux[T]' binding '{binding_name}'; \
                         lock it first and assign through the guard"
                    ),
                ));
            }
            let declared = symbol
                .and_then(|symbol| typed.typed_symbol(symbol))
                .and_then(|symbol| symbol.declared_type);
            if let Some(CheckedType::Borrowed { mutable: false, .. }) =
                declared.and_then(|type_id| typed.type_table().get(type_id))
            {
                return Err(with_node_origin(
                    resolved,
                    target,
                    TypecheckErrorKind::BorrowMutability,
                    format!(
                        "cannot assign into an element through the shared loan '{binding_name}'; \
                         a '[bor]' view is read-only"
                    ),
                ));
            }
            if !binding_is_mutable_by_name(typed, resolved, source_unit_id, scope_id, &binding_name)
            {
                let action = "assign into an element";
                reject_change_of_loop_copy(resolved, symbol, &binding_name, action)?;
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!(
                        "cannot assign into an element of immutable binding '{binding_name}'; \
                         declare it with 'var[mut]' to allow element assignment"
                    ),
                ));
            }
            let Some(root_type) = declared else {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!("indexed assignment target '{binding_name}' does not retain a type"),
                ));
            };
            let container_type = walk_place_path_type(
                typed,
                &binding_name,
                root_type,
                &prefix_steps,
                "indexed assignment",
            )?;
            let element_type = match typed.type_table().get(container_type) {
                Some(CheckedType::Array { element_type, .. })
                | Some(CheckedType::Vector { element_type }) => *element_type,
                Some(CheckedType::Sequence { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "'seq[T]' is the persistent linked-list family; positional in-place \
                         writes are not part of its contract — use 'vec[T]'",
                    ))
                }
                Some(CheckedType::Map { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "map elements cannot be assigned; '.insert(key, value)' adds a key or \
                         replaces its value",
                    ))
                }
                Some(CheckedType::Set { .. }) => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "'set[...]' is the tuple-member form, where each position has its own \
                         type; positional assignment into a set is not defined",
                    ))
                }
                _ => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "indexed assignment requires an 'arr[T,N]' or 'vec[T]' binding, \
                             but '{binding_name}' is not one"
                        ),
                    ))
                }
            };
            // A container's `fin` elements are finalized by a scope-exit walk,
            // so an element replaced in place would never have its finalizer
            // run -- the source would read as if the resource was released.
            if typed.type_resolves_to_fin(element_type) {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    "cannot replace a 'fin' element in place; a container's 'fin' elements are \
                     finalized by a scope-exit walk, and an overwritten element's finalizer would \
                     never run — move the value out and rebuild the container",
                ));
            }
            if super::bindings::ownership_moves_on_transfer(typed, element_type) {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::Ownership,
                    "cannot replace a move-only element in place; the displaced value would be \
                     dropped without a transfer",
                ));
            }
            Ok(())
        }
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Deref,
            operand,
        } => {
            let name = match strip_comments(operand) {
                AstNode::Identifier { name, .. } => name.as_str(),
                _ => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        "dereference assignment requires a pointer binding identifier",
                    ))
                }
            };
            ensure_binding_reassignable(typed, resolved, source_unit_id, scope_id, name)?;
            let pointer_type = find_symbol_in_scope_chain(
                resolved,
                source_unit_id,
                scope_id,
                name,
                SymbolKind::ValueBinding,
            )
            .and_then(|symbol| typed.typed_symbol(symbol))
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| typed.type_table().get(type_id));
            match pointer_type {
                Some(CheckedType::Pointer { shared: false, .. }) => Ok(()),
                Some(CheckedType::Pointer { shared: true, .. }) => Err(with_node_origin(
                    resolved,
                    target,
                    TypecheckErrorKind::InvalidInput,
                    "cannot write through ptr[shared, T]; shared pointers are read-only",
                )),
                _ => Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "dereference assignment requires a pointer binding",
                )),
            }
        }
        _ => Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            "assignment targets must currently be plain identifiers, qualified identifiers, \
             a field of a mutable record binding, or a unique-pointer dereference",
        )),
    }
}

/// Reject whole-binding reassignment of immutable value/label bindings
/// (`con`/`var[imu]`/`lab`). Targets that do not resolve to a value/label binding
/// in the scope chain keep the previous permissive behavior.
fn ensure_binding_reassignable(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
) -> Result<(), TypecheckError> {
    let known_immutable = find_symbol_in_nearest_scope(
        resolved,
        source_unit_id,
        scope_id,
        name,
        &[
            SymbolKind::Capture,
            SymbolKind::DestructureBinding,
            SymbolKind::ValueBinding,
            SymbolKind::LabelBinding,
            SymbolKind::LoopBinder,
            SymbolKind::RollingBinder,
            SymbolKind::Parameter,
        ],
    )
    .and_then(|symbol_id| typed.typed_symbol(symbol_id))
    .is_some_and(|symbol| {
        matches!(
            symbol.kind,
            SymbolKind::ValueBinding
                | SymbolKind::LabelBinding
                | SymbolKind::Capture
                | SymbolKind::DestructureBinding
        ) && !symbol.is_mutable
    });
    if known_immutable {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("cannot reassign immutable binding '{name}'"),
        ));
    }
    Ok(())
}

/// Whether a mutable borrow may be taken from this symbol.
///
/// A `var[mut]` owner qualifies, and so does a binding that IS already a mutable
/// loan — `self` inside a `pro (T[mut, bor])` method, which reborrows. Without
/// the second case the author is told to declare the owner `var[mut]`, which is
/// advice a receiver can never follow.
pub(crate) fn symbol_allows_mutable_borrow(typed: &TypedProgram, symbol: SymbolId) -> bool {
    typed.typed_symbol(symbol).is_some_and(|symbol| {
        symbol.is_mutable
            || symbol.is_mutex
            || matches!(
                symbol
                    .declared_type
                    .and_then(|type_id| typed.type_table().get(type_id)),
                Some(CheckedType::Borrowed { mutable: true, .. })
            )
    })
}

/// Whether the value/label binding reachable under `name` in the scope chain was
/// declared mutable. Bindings are immutable by default (variables chapter).
/// A growable container reached by method syntax (`values.push(x)`), resolved to
/// the binding that owns it. Mirrors the checks the indexed-assignment path runs
/// — same rules, own wording, because "indexed assignment" reads wrong on a
/// `.push`.
#[derive(Clone)]
pub(crate) enum ContainerFamily {
    Vector {
        element: CheckedTypeId,
    },
    Map {
        key: CheckedTypeId,
        value: CheckedTypeId,
    },
    Relation {
        columns: Vec<CheckedTypeId>,
    },
}

pub(crate) struct ContainerMethodReceiver {
    pub binding_name: String,
    pub family: ContainerFamily,
}

/// Resolve the receiver of a growable-container method to its owning binding and
/// element type, rejecting every receiver that cannot legally be mutated.
///
/// One field hop only, for the same reason the indexed path allows one: a free
/// routine cannot take a `[mut, bor]` parameter, so real state lives in a record
/// reached through its receiver.
pub(crate) fn resolve_container_method_receiver(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    receiver: &AstNode,
    method: &str,
    reads_only: bool,
) -> Result<ContainerMethodReceiver, TypecheckError> {
    let Some((binding_name, steps)) = unwind_place_path(receiver) else {
        return Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            format!("'.{method}' requires a container binding or place path"),
        ));
    };
    let through_field = match steps.first() {
        Some(PlaceStep::Field(field)) => Some((*field).to_string()),
        _ => None,
    };
    let symbol = find_symbol_in_nearest_scope(
        resolved,
        source_unit_id,
        scope_id,
        &binding_name,
        &[
            SymbolKind::Capture,
            SymbolKind::DestructureBinding,
            SymbolKind::ValueBinding,
            SymbolKind::LoopBinder,
            SymbolKind::RollingBinder,
            SymbolKind::Parameter,
        ],
    );
    // A container method reaches a place, so the receiver carries the same
    // ownership obligations the identifier path enforces: a moved binding, a
    // moved field, and a live borrow of the owner all rule it out. Without
    // these, `.push` was the one way to reach a container the model had
    // already invalidated.
    if let Some(symbol) = symbol {
        if let Some(move_origin) = typed.moved_binding_origin(symbol).cloned() {
            if let Some(error) = typed.repeated_move_error(symbol, None, &move_origin, None) {
                return Err(error);
            }
            let message = moved_binding_message(typed, symbol, &binding_name, &move_origin);
            return Err(TypecheckError::new(TypecheckErrorKind::Ownership, message)
                .with_related_origin(move_origin, "ownership moved here"));
        }
        if let Some(field) = &through_field {
            if let Some(field_origin) = typed.moved_field_origin(symbol, field).cloned() {
                let used = None;
                if let Some(error) =
                    typed.repeated_move_error(symbol, Some(field), &field_origin, used)
                {
                    return Err(error);
                }
                let place = format!("{binding_name}.{field}");
                let message = moved_field_message(typed, symbol, &place, &field_origin);
                return Err(TypecheckError::new(TypecheckErrorKind::Ownership, message)
                    .with_related_origin(field_origin, "field moved here"));
            }
        }
        if let Some(borrow) = typed.active_borrow_for_owner(symbol).cloned() {
            return Err(TypecheckError::new(
                TypecheckErrorKind::OwnerBorrowed,
                format!("owner '{binding_name}' is inaccessible while borrowed"),
            )
            .with_related_origin(borrow.origin, "borrow created here"));
        }
    }
    // A read-only method (`get`, `contains`, `keys`, `values`) needs no mutable
    // place: requiring one would force every caller to declare `var[mut]` just
    // to look inside a container.
    if !reads_only {
        // The loan is checked before plain mutability so a `[bor]` parameter is
        // told its view is read-only, rather than to "declare it 'var[mut]'" —
        // advice a parameter cannot take.
        if let Some(CheckedType::Borrowed { mutable: false, .. }) = symbol
            .and_then(|symbol| typed.typed_symbol(symbol))
            .and_then(|symbol| symbol.declared_type)
            .and_then(|type_id| typed.type_table().get(type_id))
        {
            return Err(TypecheckError::new(
                TypecheckErrorKind::BorrowMutability,
                format!(
                    "cannot '.{method}' through the shared loan '{binding_name}'; \
                     a '[bor]' view is read-only"
                ),
            ));
        }
        reject_change_of_loop_copy(resolved, symbol, &binding_name, &format!("'.{method}'"))?;
        if !binding_is_mutable_by_name(typed, resolved, source_unit_id, scope_id, &binding_name) {
            return Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "cannot '.{method}' through immutable binding '{binding_name}'; \
                     declare it with 'var[mut]' to allow container mutation"
                ),
            ));
        }
    }
    // A `mux[T]` binding is a managed mutex, not the container itself; its
    // contents are reached through a guard, not through the handle.
    if symbol
        .and_then(|symbol| typed.typed_symbol(symbol))
        .is_some_and(|symbol| symbol.is_mutex)
    {
        return Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            format!(
                "cannot '.{method}' on 'mux[T]' binding '{binding_name}'; \
                 lock it first and mutate through the guard"
            ),
        ));
    }
    let declared = symbol
        .and_then(|symbol| typed.typed_symbol(symbol))
        .and_then(|symbol| symbol.declared_type);
    let Some(root_type) = declared else {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!("'.{method}' receiver '{binding_name}' does not retain a type"),
        ));
    };
    let container_type = walk_place_path_type(
        typed,
        &binding_name,
        root_type,
        &steps,
        &format!("'.{method}'"),
    )?;
    let family = match typed.type_table().get(container_type) {
        Some(CheckedType::Vector { element_type }) => ContainerFamily::Vector {
            element: *element_type,
        },
        Some(CheckedType::Map {
            key_type,
            value_type,
        }) => ContainerFamily::Map {
            key: *key_type,
            value: *value_type,
        },
        Some(CheckedType::Relation { columns }) => ContainerFamily::Relation {
            columns: columns.clone(),
        },
        Some(CheckedType::Array { .. }) => {
            return Err(TypecheckError::new(
                TypecheckErrorKind::Unsupported,
                format!(
                    "'arr[T,N]' is fixed-size, so '.{method}' cannot resize it; use 'vec[T]', \
                     or assign an element with 'values[i] = ...'"
                ),
            ))
        }
        Some(CheckedType::Sequence { .. }) => {
            return Err(TypecheckError::new(
                TypecheckErrorKind::Unsupported,
                format!(
                    "'seq[T]' is the persistent linked-list family; '.{method}' mutates in place, \
                     which is not part of its contract — use 'vec[T]'"
                ),
            ))
        }
        Some(CheckedType::Set { .. }) => {
            return Err(TypecheckError::new(
                TypecheckErrorKind::Unsupported,
                format!(
                    "'set[...]' is the tuple-member form, where each position has its own type; \
                     '.{method}' needs a growable container — use 'vec[T]' or 'map[K,V]'"
                ),
            ))
        }
        _ => {
            return Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "'.{method}' requires a 'vec[T]' or 'map[K,V]' binding, but '{binding_name}' \
                     is not one"
                ),
            ))
        }
    };
    // A container's `fin` elements are finalized by a scope-exit walk, which does
    // not model a set that changes size. Keeping the gate aligned with the
    // indexed path means one rule to reason about for `fin` containers.
    let finalized = match &family {
        ContainerFamily::Vector { element } => typed.type_resolves_to_fin(*element),
        ContainerFamily::Map { key, value } => {
            typed.type_resolves_to_fin(*key) || typed.type_resolves_to_fin(*value)
        }
        ContainerFamily::Relation { .. } => false,
    };
    if finalized {
        return Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            format!(
                "cannot '.{method}' on a container of 'fin' elements; its elements are finalized \
                 by a scope-exit walk, which does not model resizing"
            ),
        ));
    }
    Ok(ContainerMethodReceiver {
        binding_name,
        family,
    })
}

/// Refuses to change what a loop variable holds.
fn reject_change_of_loop_copy(
    resolved: &ResolvedProgram,
    symbol: Option<SymbolId>,
    name: &str,
    action: &str,
) -> Result<(), TypecheckError> {
    let is_loop_variable = symbol
        .and_then(|symbol| resolved.symbol(symbol))
        .is_some_and(|symbol| symbol.kind == SymbolKind::LoopBinder);
    if !is_loop_variable {
        return Ok(());
    }
    Err(TypecheckError::new(
        TypecheckErrorKind::InvalidInput,
        format!(
            "cannot {action} through '{name}', which holds a copy of each element; change the \
             container by index, or a 'var[mut]' copy"
        ),
    ))
}

fn binding_is_mutable_by_name(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    scope_id: ScopeId,
    name: &str,
) -> bool {
    find_symbol_in_nearest_scope(
        resolved,
        source_unit_id,
        scope_id,
        name,
        &[
            SymbolKind::Capture,
            SymbolKind::DestructureBinding,
            SymbolKind::ValueBinding,
            SymbolKind::LabelBinding,
            SymbolKind::LoopBinder,
            SymbolKind::RollingBinder,
            SymbolKind::Parameter,
        ],
    )
    .and_then(|symbol_id| typed.typed_symbol(symbol_id))
    .map(|symbol| {
        // `var[mut]`/`lab[mut]`, a `mux[T]` owner, OR a mutable borrow — the
        // last covers a `[mut, bor]` method receiver (`self`) and any
        // `var[mut, bor]` binding, whose fields are assignable through the loan
        // (V3_MEM §4.2/§8.3).
        symbol.is_mutable
            || symbol.is_mutex
            || matches!(
                symbol
                    .declared_type
                    .and_then(|type_id| typed.type_table().get(type_id)),
                Some(CheckedType::Borrowed { mutable: true, .. })
            )
    })
    .unwrap_or(false)
}

pub(crate) fn strip_comments(node: &AstNode) -> &AstNode {
    match node {
        AstNode::Commented { node, .. } => strip_comments(node),
        _ => node,
    }
}

pub(crate) fn invalid_binary_operator_error(
    typed: &TypedProgram,
    op: &fol_parser::ast::BinaryOperator,
    left: CheckedTypeId,
    right: CheckedTypeId,
) -> TypecheckError {
    let mut message = format!(
        "operator '{}' does not work on '{}' and '{}'",
        binary_operator_text(op),
        describe_type(typed, left),
        describe_type(typed, right)
    );
    if let Some(advice) = binary_operator_advice(typed, op, left, right) {
        message.push_str("; ");
        message.push_str(&advice);
    }
    TypecheckError::new(TypecheckErrorKind::InvalidInput, message)
}

/// The ending of a message about the unknown `name`: the closest known name,
/// or else all of a few known names.
pub(crate) fn known_names_hint(name: &str, plural: &str, known: Vec<String>) -> String {
    if let Some(closest) = fol_resolver::closest_name(name, known.iter().cloned()) {
        return format!("; did you mean '{closest}'?");
    }
    if known.is_empty() || known.len() > 8 {
        return String::new();
    }
    format!("; its {plural} are '{}'", known.join("', '"))
}

/// The message for a field that a record type does not have.
pub(crate) fn unknown_field_message(
    typed: &TypedProgram,
    record: CheckedTypeId,
    field: &str,
    fields: &BTreeMap<String, CheckedTypeId>,
) -> String {
    format!(
        "'{}' does not expose a field named '{field}'{}",
        describe_type(typed, record),
        known_names_hint(field, "fields", fields.keys().cloned().collect())
    )
}

/// The type inside an expected `opt` or `err` when it is the type `entry`.
pub(crate) fn shell_payload_of_shape(
    typed: &TypedProgram,
    expected: CheckedTypeId,
    entry: CheckedTypeId,
) -> Result<Option<CheckedTypeId>, TypecheckError> {
    let Some(inner) = super::literals::expected_shell_payload(typed, Some(expected)) else {
        return Ok(None);
    };
    Ok(same_assignment_type(typed, inner, entry)?.then_some(inner))
}

/// The instance of the generic type `symbol_id` that a destination asks for.
pub(crate) fn expected_instance(
    typed: &TypedProgram,
    symbol_id: fol_resolver::SymbolId,
    expected: Option<CheckedTypeId>,
) -> Option<CheckedTypeId> {
    let expected = super::literals::expected_shell_payload(typed, expected)?;
    match typed.type_table().get(expected) {
        Some(CheckedType::Declared { symbol, args, .. })
            if *symbol == symbol_id && !args.is_empty() =>
        {
            Some(expected)
        }
        _ => None,
    }
}

/// The message for a variant that an entry type does not have.
pub(crate) fn unknown_variant_message(
    typed: &TypedProgram,
    entry: CheckedTypeId,
    variant: &str,
    variants: &BTreeMap<String, Option<CheckedTypeId>>,
) -> String {
    format!(
        "entry type '{}' does not expose a variant named '{variant}'{}",
        describe_type(typed, entry),
        known_names_hint(variant, "variants", variants.keys().cloned().collect())
    )
}

/// Whether an argument for a slot of type `slot` is a number, truth, character
/// or text that is only read out of places, so that it is done with them
/// before the call starts.
pub(crate) fn is_plain_read(typed: &TypedProgram, slot: CheckedTypeId, arg: &AstNode) -> bool {
    use crate::BuiltinType as Builtin;
    let is_lent = matches!(
        typed.type_table().get(slot),
        Some(CheckedType::Borrowed { .. })
    );
    let value = apparent_type_id(typed, slot)
        .ok()
        .and_then(|slot| typed.type_table().get(slot));
    let is_plain = matches!(
        value,
        Some(CheckedType::Builtin(
            Builtin::Int(_) | Builtin::Float(_) | Builtin::Bool | Builtin::Char(_) | Builtin::Str
        ))
    );
    !is_lent && is_plain && only_reads(arg)
}

/// Whether an expression reads places and calls no routine.
pub fn only_reads(node: &AstNode) -> bool {
    use fol_parser::ast::{BinaryOperator, UnaryOperator};
    match strip_comments(node) {
        AstNode::Literal(_) | AstNode::Identifier { .. } => true,
        AstNode::NamedArgument { value, .. } => only_reads(value),
        AstNode::FieldAccess { object, .. } => only_reads(object),
        AstNode::IndexAccess { container, index } => only_reads(container) && only_reads(index),
        AstNode::UnaryOp { op, operand } => {
            matches!(op, UnaryOperator::Neg | UnaryOperator::Not) && only_reads(operand)
        }
        AstNode::BinaryOp { op, left, right } => {
            !matches!(op, BinaryOperator::Pipe | BinaryOperator::PipeOr)
                && only_reads(left)
                && only_reads(right)
        }
        AstNode::FunctionCall {
            surface: fol_parser::ast::CallSurface::DotIntrinsic,
            args,
            ..
        } => args.iter().all(only_reads),
        _ => false,
    }
}

/// Whether an operand is a literal, a negated number, or arithmetic on number
/// literals. Such an operand takes its type from the place it is used in.
pub fn is_constant_operand(node: &AstNode) -> bool {
    matches!(strip_comments(node), AstNode::Literal(_)) || is_number_constant(node)
}

fn is_number_constant(node: &AstNode) -> bool {
    use fol_parser::ast::{Literal, UnaryOperator};
    match strip_comments(node) {
        AstNode::Literal(Literal::Integer(_) | Literal::Float(_)) => true,
        AstNode::UnaryOp {
            op: UnaryOperator::Neg,
            operand,
        } => is_number_constant(operand),
        AstNode::BinaryOp { op, left, right } => {
            is_arithmetic(op) && is_number_constant(left) && is_number_constant(right)
        }
        _ => false,
    }
}

pub(crate) fn is_arithmetic(op: &fol_parser::ast::BinaryOperator) -> bool {
    use fol_parser::ast::BinaryOperator as Op;
    matches!(
        op,
        Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod | Op::Pow
    )
}

/// The spelling of a binary operator in source.
pub(crate) fn binary_operator_text(op: &fol_parser::ast::BinaryOperator) -> &'static str {
    use fol_parser::ast::BinaryOperator as Op;
    match op {
        Op::Add => "+",
        Op::Sub => "-",
        Op::Mul => "*",
        Op::Div => "/",
        Op::Mod => "%",
        Op::Pow => "^",
        Op::Eq => "==",
        Op::Ne => "!=",
        Op::Lt => "<",
        Op::Le => "<=",
        Op::Gt => ">",
        Op::Ge => ">=",
        Op::And => "and",
        Op::Or => "or",
        Op::Xor => "xor",
        Op::In => "in",
        Op::Has => "has",
        Op::Is => "is",
        Op::Pipe => "|",
        Op::PipeOr => "||",
    }
}

/// What to write instead of an operator that does not take its operands.
fn binary_operator_advice(
    typed: &TypedProgram,
    op: &fol_parser::ast::BinaryOperator,
    left: CheckedTypeId,
    right: CheckedTypeId,
) -> Option<String> {
    use crate::BuiltinType;
    use fol_parser::ast::BinaryOperator as Op;
    let apparent = |type_id| {
        let inner = super::bindings::owned_or_borrowed_inner(typed, type_id);
        apparent_type_id(typed, inner)
            .ok()
            .and_then(|type_id| typed.type_table().get(type_id))
    };
    let (left_shape, right_shape) = (apparent(left)?, apparent(right)?);
    let either = |test: &dyn Fn(&CheckedType) -> bool| test(left_shape) || test(right_shape);
    let is_generic = |shape: &CheckedType| {
        matches!(
            shape,
            CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            }
        )
    };
    let equality = matches!(op, Op::Eq | Op::Ne);
    let comparison = equality || matches!(op, Op::Lt | Op::Le | Op::Gt | Op::Ge);
    if matches!(op, Op::And | Op::Or | Op::Xor) {
        return Some("it takes two 'bol' values".to_string());
    }
    if either(&|shape| {
        matches!(
            shape,
            CheckedType::Optional { .. } | CheckedType::Error { .. }
        )
    }) {
        return Some(
            "take the value out first with 'when (shell) { on (value) { ... } * { ... } }'"
                .to_string(),
        );
    }
    if either(&is_generic) {
        return Some(if comparison {
            "a generic type can be compared when its parameter is declared as '(T: ord)'"
                .to_string()
        } else {
            "a generic type has no arithmetic; take the operation as a routine parameter"
                .to_string()
        });
    }
    match (left_shape, right_shape) {
        (CheckedType::Builtin(BuiltinType::Int(_)), CheckedType::Builtin(BuiltinType::Int(_)))
            if left_shape != right_shape =>
        {
            Some(
                "integer widths never mix; convert one side with '.widen(...)' or '.narrow(...)'"
                    .to_string(),
            )
        }
        (
            CheckedType::Builtin(BuiltinType::Int(_)),
            CheckedType::Builtin(BuiltinType::Float(_)),
        )
        | (
            CheckedType::Builtin(BuiltinType::Float(_)),
            CheckedType::Builtin(BuiltinType::Int(_)),
        ) => Some("convert the integer with '.int_to_flt(...)'".to_string()),
        (
            CheckedType::Builtin(BuiltinType::Char(_)),
            CheckedType::Builtin(BuiltinType::Char(_)),
        ) if *op == Op::Add => Some("turn one side into text with '.chr_to_str(...)'".to_string()),
        (CheckedType::Builtin(BuiltinType::Bool), CheckedType::Builtin(BuiltinType::Bool))
            if comparison =>
        {
            Some("'bol' values have no order".to_string())
        }
        (CheckedType::Entry { .. }, CheckedType::Entry { .. })
            if comparison && !same_assignment_type(typed, left, right).unwrap_or(true) =>
        {
            Some("an entry compares only with values of its own type".to_string())
        }
        (CheckedType::Entry { .. }, CheckedType::Entry { .. }) if comparison && !equality => {
            Some("the variants of an entry have no order".to_string())
        }
        (CheckedType::Record { .. }, CheckedType::Record { .. }) if comparison => {
            Some("compare the fields of the records".to_string())
        }
        (
            CheckedType::Array { .. }
            | CheckedType::Vector { .. }
            | CheckedType::Sequence { .. }
            | CheckedType::Set { .. }
            | CheckedType::Map { .. },
            CheckedType::Array { .. }
            | CheckedType::Vector { .. }
            | CheckedType::Sequence { .. }
            | CheckedType::Set { .. }
            | CheckedType::Map { .. },
        ) if comparison => Some("compare the elements of the containers".to_string()),
        (CheckedType::Routine(_), CheckedType::Routine(_)) if comparison => {
            Some("routines cannot be compared".to_string())
        }
        _ => None,
    }
}

pub(crate) fn invalid_unary_operator_error(
    typed: &TypedProgram,
    op: &fol_parser::ast::UnaryOperator,
    operand: CheckedTypeId,
) -> TypecheckError {
    let mut message = format!(
        "operator '{}' does not work on '{}'",
        unary_operator_text(op),
        describe_type(typed, operand)
    );
    let unsigned = apparent_type_id(typed, operand).is_ok_and(|apparent| {
        matches!(
            typed.type_table().get(apparent),
            Some(CheckedType::Builtin(crate::BuiltinType::Int(width))) if !width.is_signed()
        )
    });
    if unsigned && *op == fol_parser::ast::UnaryOperator::Neg {
        message.push_str("; an unsigned type has no negative values");
    }
    TypecheckError::new(TypecheckErrorKind::InvalidInput, message)
}

/// The spelling of a unary operator in source.
pub(crate) fn unary_operator_text(op: &fol_parser::ast::UnaryOperator) -> &'static str {
    use fol_parser::ast::UnaryOperator as Op;
    match op {
        Op::Neg => "-",
        Op::Not => "not",
        Op::Ref => "[ref]",
        Op::Deref => "[drf]",
        Op::GiveBack => "[end]",
        Op::Unwrap => "[]",
    }
}

pub(crate) fn unsupported_binary_surface(
    resolved: &ResolvedProgram,
    left: &AstNode,
    right: &AstNode,
    message: impl Into<String>,
) -> TypecheckError {
    if let Some(origin) = node_origin(resolved, left).or_else(|| node_origin(resolved, right)) {
        TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
    } else {
        TypecheckError::new(TypecheckErrorKind::Unsupported, message)
    }
}

/// Inquiry clauses parse but nothing lowers them, so accepting one would let a
/// check that never runs pass silently.
pub(crate) const INQUIRY_BOUNDARY: &str =
    "inquiry clauses ('where(...)') are not part of the current compiler: nothing would run them";

pub(crate) fn unsupported_node_surface(
    resolved: &ResolvedProgram,
    node: &AstNode,
    message: impl Into<String>,
) -> TypecheckError {
    if let Some(origin) = node_origin(resolved, node) {
        TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
    } else {
        TypecheckError::new(TypecheckErrorKind::Unsupported, message)
    }
}

/// The canonical width for a parsed integer type. An unsized `int` is the
/// default width, which is `i64`; every other spelling keeps exactly what it
/// was written as.
pub fn int_width_of(size: Option<&fol_parser::ast::IntSize>, signed: bool) -> IntWidth {
    use fol_parser::ast::IntSize;
    match (size, signed) {
        (None, _) => IntWidth::DEFAULT,
        (Some(IntSize::I8), true) => IntWidth::I8,
        (Some(IntSize::I16), true) => IntWidth::I16,
        (Some(IntSize::I32), true) => IntWidth::I32,
        (Some(IntSize::I64), true) => IntWidth::I64,
        (Some(IntSize::I128), true) => IntWidth::I128,
        (Some(IntSize::Arch), true) => IntWidth::Arch,
        (Some(IntSize::I8), false) => IntWidth::U8,
        (Some(IntSize::I16), false) => IntWidth::U16,
        (Some(IntSize::I32), false) => IntWidth::U32,
        (Some(IntSize::I64), false) => IntWidth::U64,
        (Some(IntSize::I128), false) => IntWidth::U128,
        (Some(IntSize::Arch), false) => IntWidth::UArch,
    }
}

/// The canonical width for a parsed float type; an unsized `flt` is `f64`.
pub fn float_width_of(size: Option<&fol_parser::ast::FloatSize>) -> FloatWidth {
    use fol_parser::ast::FloatSize;
    match size {
        None => FloatWidth::DEFAULT,
        Some(FloatSize::F32) => FloatWidth::F32,
        Some(FloatSize::F64) => FloatWidth::F64,
        Some(FloatSize::Arch) => FloatWidth::Arch,
    }
}
