//! Finding the `fin` values a record owns through its fields.
//!
//! FOL finalizes a value its owner can name. A `fin` value bound directly is
//! named by its local; one held in a record field is named by a field path from
//! that local, which is what lets a holder finalize what it contains at scope
//! exit. A container element has no such name -- there is no scope-exit
//! iteration in the IR -- so typecheck still refuses to store a `fin` value in
//! one rather than skip its finalizer silently.

use crate::{FinalizeEachForm, LoweringError, LoweringErrorKind};
use fol_typecheck::{CheckedType, CheckedTypeId, TypedPackage};

/// Peel apparent-type overrides and declared aliases down to the structural
/// type, so a named record reads as the record it is.
fn structural_type(typed_package: &TypedPackage, type_id: CheckedTypeId) -> Option<CheckedType> {
    let program = &typed_package.program;
    let mut current = type_id;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        if !seen.insert(current) {
            return None;
        }
        if let Some(apparent) = program.apparent_type_override(current) {
            current = apparent;
            continue;
        }
        match program.type_table().get(current) {
            Some(CheckedType::Declared { symbol, .. }) => {
                match program
                    .typed_symbol(*symbol)
                    .and_then(|symbol| symbol.declared_type)
                {
                    Some(declared) => current = declared,
                    None => return None,
                }
            }
            other => return other.cloned(),
        }
    }
}

/// Every `fin` value reachable from `type_id` through record fields, as the
/// field path to it and its own type.
///
/// Descent stops at a `fin` field: that value's finalizer consumes it whole, so
/// anything inside is its own business, and finalizing an inner field first
/// would hand the outer finalizer a partially moved value.
pub(crate) fn fin_field_paths(
    typed_package: &TypedPackage,
    type_id: CheckedTypeId,
) -> Result<Vec<FinPath>, LoweringError> {
    let mut found = Vec::new();
    let mut visiting = std::collections::BTreeSet::new();
    collect(
        typed_package,
        type_id,
        &mut Vec::new(),
        &mut visiting,
        &mut found,
    )?;
    Ok(found)
}

/// A reachable `fin` value: the field path to it, its type, and -- when the
/// value at the path is a container -- how to iterate what it holds.
pub(crate) struct FinPath {
    pub path: Vec<String>,
    pub type_id: CheckedTypeId,
    pub secondary_type_id: Option<CheckedTypeId>,
    pub form: Option<FinalizeEachForm>,
    /// Whether the values are the messages still queued in a channel.
    pub messages: bool,
}

/// The element type of a channel handle that owns queued `fin` messages.
fn queued_fin_type(typed_package: &TypedPackage, type_id: CheckedTypeId) -> Option<CheckedTypeId> {
    match structural_type(typed_package, type_id)? {
        CheckedType::Channel { element_type } | CheckedType::ChannelReceiver { element_type } => {
            typed_package
                .program
                .type_resolves_to_fin(element_type)
                .then_some(element_type)
        }
        _ => None,
    }
}

/// The single-pass container finalization plan for a type whose elements are `fin`.
fn container_form(
    typed_package: &TypedPackage,
    type_id: CheckedTypeId,
) -> Result<Option<(FinalizeEachForm, CheckedTypeId, Option<CheckedTypeId>)>, LoweringError> {
    let resolves_to_fin = |candidate| typed_package.program.type_resolves_to_fin(candidate);
    let Some(structural) = structural_type(typed_package, type_id) else {
        return Ok(None);
    };
    match structural {
        CheckedType::Vector { element_type } | CheckedType::Sequence { element_type } => Ok(
            resolves_to_fin(element_type).then_some((FinalizeEachForm::Linear, element_type, None)),
        ),
        CheckedType::Array { element_type, .. } => Ok(resolves_to_fin(element_type).then_some((
            FinalizeEachForm::Array,
            element_type,
            None,
        ))),
        CheckedType::Set { member_types } => {
            let has_fin = member_types.iter().any(|member| resolves_to_fin(*member));
            if !has_fin {
                Ok(None)
            } else if member_types.len() == 1 {
                Ok(Some((FinalizeEachForm::Set, member_types[0], None)))
            } else {
                Err(LoweringError::with_kind(
                    LoweringErrorKind::Unsupported,
                    "heterogeneous sets with 'fin' members are not supported; sets must have a single member type",
                ))
            }
        }
        CheckedType::Map {
            key_type,
            value_type,
        } => match (resolves_to_fin(key_type), resolves_to_fin(value_type)) {
            (true, true) => Ok(Some((
                FinalizeEachForm::MapKeyValue,
                key_type,
                Some(value_type),
            ))),
            (true, false) => Ok(Some((FinalizeEachForm::MapKey, key_type, None))),
            (false, true) => Ok(Some((FinalizeEachForm::MapValue, value_type, None))),
            (false, false) => Ok(None),
        },
        CheckedType::Optional { inner } => {
            Ok(resolves_to_fin(inner).then_some((FinalizeEachForm::OptionalPayload, inner, None)))
        }
        CheckedType::Error { inner } => Ok(inner
            .filter(|inner| resolves_to_fin(*inner))
            .map(|inner| (FinalizeEachForm::ErrorPayload, inner, None))),
        _ => Ok(None),
    }
}

fn collect(
    typed_package: &TypedPackage,
    type_id: CheckedTypeId,
    path: &mut Vec<String>,
    visiting: &mut std::collections::BTreeSet<CheckedTypeId>,
    found: &mut Vec<FinPath>,
) -> Result<(), LoweringError> {
    if !visiting.insert(type_id) {
        return Ok(());
    }
    if let Some(element_type) = queued_fin_type(typed_package, type_id) {
        found.push(FinPath {
            path: path.clone(),
            type_id: element_type,
            secondary_type_id: None,
            form: None,
            messages: true,
        });
    } else if let Some((form, element_type, secondary_type_id)) =
        container_form(typed_package, type_id)?
    {
        found.push(FinPath {
            path: path.clone(),
            type_id: element_type,
            secondary_type_id,
            form: Some(form),
            messages: false,
        });
    } else if let Some(CheckedType::Record { fields }) = structural_type(typed_package, type_id) {
        for (name, field_type) in fields {
            path.push(name);
            if typed_package.program.type_resolves_to_fin(field_type) {
                found.push(FinPath {
                    path: path.clone(),
                    type_id: field_type,
                    secondary_type_id: None,
                    form: None,
                    messages: false,
                });
            } else {
                collect(typed_package, field_type, path, visiting, found)?;
            }
            path.pop();
        }
    }
    visiting.remove(&type_id);
    Ok(())
}
