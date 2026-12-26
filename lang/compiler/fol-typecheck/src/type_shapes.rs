//! Checks of the shape of every type once all type declarations are known:
//! that it has a finite size, that a value of it can be made, and that its
//! sets and maps can order what they hold.

use crate::{
    decls::{
        checked_type_blocks_ordering, find_symbol_id, instantiate_declared_generic_type,
        locate_at_item, unorderable_container_member_error,
    },
    CheckedType, CheckedTypeId, DeclaredTypeKind, TypecheckError, TypecheckErrorKind, TypedProgram,
};
use fol_parser::ast::{AstNode, ParsedTopLevel, TypeDefinition};
use fol_resolver::{ResolvedProgram, SourceUnitId, SymbolId, SymbolKind};
use std::collections::BTreeSet;

/// Checks the shapes of the types that `items` declare.
pub(crate) fn check_type_shapes(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    items: &[(SourceUnitId, &ParsedTopLevel)],
) -> Vec<TypecheckError> {
    let declared: Vec<_> = items
        .iter()
        .filter_map(|(source_unit_id, item)| {
            let (symbol, wraps) = declared_type(typed, resolved, *source_unit_id, &item.node)?;
            Some((*item, symbol, wraps))
        })
        .collect();

    let mut errors = Vec::new();
    for (item, symbol, _) in &declared {
        if let Err(error) = complete_instances(typed, *symbol) {
            errors.push(locate_at_item(resolved, item, error));
        }
    }
    if !errors.is_empty() {
        return errors;
    }

    let mut reported = BTreeSet::new();
    for (item, symbol, wraps) in declared {
        if let Err(error) = check_shape(typed, symbol, wraps, &mut reported) {
            errors.push(locate_at_item(resolved, item, error));
        }
    }
    errors
}

/// The symbol of a type declaration that was lowered, and whether the type is
/// another name for its definition.
fn declared_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    source_unit_id: SourceUnitId,
    node: &AstNode,
) -> Option<(SymbolId, bool)> {
    match node {
        AstNode::Commented { node, .. } => declared_type(typed, resolved, source_unit_id, node),
        AstNode::TypeDecl { name, type_def, .. } => {
            let symbol =
                find_symbol_id(resolved, source_unit_id, &[SymbolKind::Type], name).ok()?;
            typed.typed_symbol(symbol)?.declared_type?;
            Some((symbol, matches!(type_def, TypeDefinition::Alias { .. })))
        }
        _ => None,
    }
}

/// Gives every generic instance that the declaration of `symbol` names its
/// fields or variants.
fn complete_instances(typed: &mut TypedProgram, symbol: SymbolId) -> Result<(), TypecheckError> {
    let Some(body) = typed.typed_symbol(symbol).and_then(|s| s.declared_type) else {
        return Ok(());
    };
    let resolved = typed.shared_resolved();
    let mut open = vec![body];
    let mut seen = BTreeSet::new();
    while let Some(type_id) = open.pop() {
        if !seen.insert(type_id) {
            continue;
        }
        if let Some(CheckedType::Declared { symbol, args, .. }) = typed.type_table().get(type_id) {
            let (symbol, args) = (*symbol, args.clone());
            if !args.is_empty() {
                instantiate_declared_generic_type(typed, &resolved, symbol, &args, None)?;
            }
        }
        if let Some(checked) = typed.type_table().get(type_id) {
            open.extend(parts(checked));
        }
    }
    Ok(())
}

/// The types that a type is written with.
fn parts(checked: &CheckedType) -> Vec<CheckedTypeId> {
    match checked {
        CheckedType::Declared { args, .. } => args.clone(),
        CheckedType::Record { fields } => fields.values().copied().collect(),
        CheckedType::Entry { variants } => variants.values().flatten().copied().collect(),
        CheckedType::Set { member_types } => member_types.clone(),
        CheckedType::Relation { columns } => columns.clone(),
        CheckedType::Map {
            key_type,
            value_type,
        } => vec![*key_type, *value_type],
        CheckedType::Array { element_type, .. }
        | CheckedType::Vector { element_type }
        | CheckedType::Sequence { element_type }
        | CheckedType::Channel { element_type }
        | CheckedType::ChannelSender { element_type }
        | CheckedType::ChannelReceiver { element_type } => vec![*element_type],
        CheckedType::Optional { inner }
        | CheckedType::Owned { inner }
        | CheckedType::Borrowed { inner, .. }
        | CheckedType::Pointer { target: inner, .. } => vec![*inner],
        CheckedType::Error { inner } => inner.iter().copied().collect(),
        CheckedType::Eventual {
            value_type,
            error_type,
        } => std::iter::once(*value_type).chain(*error_type).collect(),
        CheckedType::Routine(signature) => signature
            .params
            .iter()
            .chain(&signature.return_type)
            .chain(&signature.error_type)
            .copied()
            .collect(),
        CheckedType::ForeignHandle { .. } | CheckedType::Builtin(_) => Vec::new(),
    }
}

/// The name of a generic parameter that `type_id` is written with and that
/// promises no order.
pub(crate) fn unordered_parameter(typed: &TypedProgram, type_id: CheckedTypeId) -> Option<String> {
    let mut open = vec![type_id];
    let mut seen = BTreeSet::new();
    while let Some(type_id) = open.pop() {
        if !seen.insert(type_id) {
            continue;
        }
        let checked = typed.type_table().get(type_id)?;
        if let CheckedType::Declared {
            name,
            kind: DeclaredTypeKind::GenericParameter,
            ..
        } = checked
        {
            if checked_type_blocks_ordering(typed, type_id, &mut BTreeSet::new()) {
                return Some(name.clone());
            }
        }
        open.extend(parts(checked));
    }
    None
}

/// The definition of a declared type, with its type arguments filled in.
fn body_of(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    symbol: SymbolId,
) -> Option<CheckedTypeId> {
    typed
        .apparent_type_override(type_id)
        .or_else(|| typed.typed_symbol(symbol)?.declared_type)
}

fn check_shape(
    typed: &TypedProgram,
    symbol: SymbolId,
    wraps: bool,
    reported: &mut BTreeSet<SymbolId>,
) -> Result<(), TypecheckError> {
    let (Some(body), Some(name)) = (
        typed.typed_symbol(symbol).and_then(|s| s.declared_type),
        typed.resolved().symbol(symbol).map(|s| s.name.clone()),
    ) else {
        return Ok(());
    };
    if wraps && names_itself(typed, body, symbol, &mut BTreeSet::new()) {
        return Err(TypecheckError::new(
            TypecheckErrorKind::InvalidInput,
            format!(
                "the type '{name}' is defined in terms of itself; only a record or an entry can hold more of itself, as in 'typ {name}: rec = {{ below: vec[{name}] }}'"
            ),
        ));
    }
    if !reported.contains(&symbol) {
        let mut walk = SizeWalk {
            typed,
            target: symbol,
            seen: BTreeSet::new(),
            path: Vec::new(),
        };
        if walk.reaches_target(body, &name, &name) {
            reported.extend(walk.path.iter().map(|(symbol, _, _)| *symbol));
            let next = walk
                .path
                .last()
                .map_or(name.clone(), |(_, held, _)| held.clone());
            let cycle: Vec<_> = walk.path.into_iter().map(|(_, _, step)| step).collect();
            return Err(TypecheckError::new(
                TypecheckErrorKind::Unsupported,
                format!(
                    "recursive value type '{name}' has no finite runtime shape, because {}; hold the next '{name}' in a container such as 'vec[{next}]', or guard the recursive edge with owned heap indirection such as 'opt @{next}'",
                    cycle.join(" and ")
                ),
            ));
        }
    }
    if let Some(CheckedType::Entry { variants }) = typed.type_table().get(body) {
        let never = !variants.is_empty()
            && variants.values().all(|payload| {
                payload.is_some_and(|payload| {
                    default_needs(typed, payload, symbol, &mut BTreeSet::new())
                })
            });
        if never {
            return Err(TypecheckError::new(
                TypecheckErrorKind::InvalidInput,
                format!("entry type '{name}' has no non-recursive base variant and cannot be constructed or default-initialized"),
            ));
        }
    }
    check_ordered_parts(typed, body)
}

/// Finds a way by which a value holds a value of the target type inside itself.
struct SizeWalk<'a> {
    typed: &'a TypedProgram,
    target: SymbolId,
    seen: BTreeSet<CheckedTypeId>,
    /// The declared types on the way, each with its spelling and a phrase that
    /// names the place that holds it.
    path: Vec<(SymbolId, String, String)>,
}

impl SizeWalk<'_> {
    /// Whether `type_id` at `place`, in the declared type `owner`, holds the
    /// target by value.
    fn reaches_target(&mut self, type_id: CheckedTypeId, owner: &str, place: &str) -> bool {
        let typed = self.typed;
        let Some(checked) = typed.type_table().get(type_id) else {
            return false;
        };
        if let CheckedType::Declared {
            symbol, name, kind, ..
        } = checked
        {
            if *kind == DeclaredTypeKind::GenericParameter {
                return false;
            }
            let shown = typed.type_table().render_type(type_id);
            let step = format!("'{place}' holds '{shown}'");
            self.path.push((*symbol, shown, step));
            let found = *symbol == self.target
                || (self.seen.insert(type_id)
                    && body_of(typed, type_id, *symbol)
                        .is_some_and(|body| self.reaches_target(body, name, name)));
            if !found {
                self.path.pop();
            }
            return found;
        }
        match checked {
            CheckedType::Record { fields } => fields.iter().any(|(field, held)| {
                self.reaches_target(*held, owner, &format!("{owner}.{field}"))
            }),
            CheckedType::Entry { variants } => variants.iter().any(|(variant, held)| {
                held.is_some_and(|held| {
                    self.reaches_target(held, owner, &format!("{owner}.{variant}"))
                })
            }),
            // These hold what they are made of outside the value.
            CheckedType::Vector { .. }
            | CheckedType::Sequence { .. }
            | CheckedType::Set { .. }
            | CheckedType::Map { .. }
            | CheckedType::Owned { .. }
            | CheckedType::Pointer { .. }
            | CheckedType::Borrowed { .. } => false,
            other => parts(other)
                .into_iter()
                .any(|part| self.reaches_target(part, owner, place)),
        }
    }
}

/// Whether `type_id` leads back to the name `target` without a record or an
/// entry in between.
pub(crate) fn names_itself(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    target: SymbolId,
    seen: &mut BTreeSet<CheckedTypeId>,
) -> bool {
    if !seen.insert(type_id) {
        return false;
    }
    match typed.type_table().get(type_id) {
        Some(CheckedType::Declared { symbol, .. }) => {
            *symbol == target
                || body_of(typed, type_id, *symbol)
                    .is_some_and(|body| names_itself(typed, body, target, seen))
        }
        None
        | Some(
            CheckedType::Record { .. }
            | CheckedType::Entry { .. }
            | CheckedType::Owned { .. }
            | CheckedType::Pointer { .. },
        ) => false,
        Some(other) => parts(other)
            .into_iter()
            .any(|part| names_itself(typed, part, target, seen)),
    }
}

/// Whether the default value of `type_id` contains one of `target`.
fn default_needs(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
    target: SymbolId,
    seen: &mut BTreeSet<CheckedTypeId>,
) -> bool {
    if !seen.insert(type_id) {
        return false;
    }
    let mut needs = |inner: CheckedTypeId| default_needs(typed, inner, target, seen);
    match typed.type_table().get(type_id) {
        Some(CheckedType::Declared { symbol, kind, .. }) => {
            *kind != DeclaredTypeKind::GenericParameter
                && (*symbol == target || body_of(typed, type_id, *symbol).is_some_and(needs))
        }
        Some(CheckedType::Owned { inner }) => needs(*inner),
        Some(CheckedType::Record { fields }) => fields.values().any(|field| needs(*field)),
        Some(CheckedType::Entry { variants }) => {
            !variants.is_empty()
                && variants
                    .values()
                    .all(|payload| payload.is_some_and(&mut needs))
        }
        Some(CheckedType::Array {
            element_type,
            size: Some(size),
        }) if *size > 0 => needs(*element_type),
        _ => false,
    }
}

/// Refuses sets and maps in a definition whose members or keys have no order.
fn check_ordered_parts(typed: &TypedProgram, body: CheckedTypeId) -> Result<(), TypecheckError> {
    let mut open = vec![body];
    let mut seen = BTreeSet::new();
    while let Some(type_id) = open.pop() {
        if !seen.insert(type_id) {
            continue;
        }
        let Some(checked) = typed.type_table().get(type_id) else {
            continue;
        };
        let (ordered, role) = match checked {
            CheckedType::Set { member_types } => (member_types.clone(), "a set member"),
            CheckedType::Map { key_type, .. } => (vec![*key_type], "a map key"),
            _ => (Vec::new(), ""),
        };
        for part in ordered {
            if checked_type_blocks_ordering(typed, part, &mut BTreeSet::new()) {
                return Err(unorderable_container_member_error(typed, part, role, None));
            }
        }
        open.extend(parts(checked));
    }
    Ok(())
}
