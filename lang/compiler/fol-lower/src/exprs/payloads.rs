//! The payloads that the arms of a `when` look at, and taking them out.

use super::cursor::{LoweredValue, RoutineCursor, WorkspaceDeclIndex};
use crate::{
    LoweredInstrKind, LoweredLocalId, LoweredPlaceProj, LoweredTypeId, LoweringError,
    LoweringErrorKind, PayloadPlace,
};
use fol_parser::ast::SyntaxNodeId;
use fol_resolver::SymbolId;
use fol_typecheck::{PayloadHolder, TypedPackage};

/// Where the payload behind a view lies.
#[derive(Debug, Clone)]
pub(crate) enum PayloadSource {
    /// In a shell at `fields` inside `owner`.
    Shell {
        owner: LoweredLocalId,
        fields: Vec<String>,
        shell: LoweredTypeId,
    },
    /// In a local of its own.
    Local(LoweredLocalId),
    /// In a place that keeps it.
    Lent,
}

#[derive(Debug, Clone)]
pub(crate) struct PayloadView {
    pub payload: LoweredTypeId,
    pub source: PayloadSource,
    /// The local that takes over a payload which loses a part.
    pub split: Option<LoweredLocalId>,
}

fn view_type(
    type_table: &crate::LoweredTypeTable,
    payload: LoweredTypeId,
) -> Result<LoweredTypeId, LoweringError> {
    type_table
        .find(&crate::LoweredType::Borrowed {
            inner: payload,
            mutable: false,
        })
        .ok_or_else(|| {
            LoweringError::with_kind(
                LoweringErrorKind::InvalidInput,
                "the payload of a 'when' arm does not retain a borrowed type",
            )
        })
}

/// The local for the rest of the payload `symbol` when an arm moves a part of it.
fn split_local(
    typed_package: &TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    symbol: SymbolId,
    payload: LoweredTypeId,
) -> Option<LoweredLocalId> {
    if !typed_package.program.is_payload_split(symbol) {
        return None;
    }
    let rest = cursor.allocate_local(payload, None);
    cursor.register_next_scope_cleanup(type_table, decl_index, rest, payload);
    Some(rest)
}

/// Makes `symbol` a view of the payload that `local` holds.
pub(crate) fn view_local(
    typed_package: &TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    symbol: SymbolId,
    local: LoweredLocalId,
    payload: LoweredTypeId,
) -> Result<LoweredLocalId, LoweringError> {
    let type_id = view_type(type_table, payload)?;
    let view = cursor.allocate_local(type_id, None);
    cursor.push_instr(
        Some(view),
        LoweredInstrKind::ConstructBorrow {
            type_id,
            owner: local,
            path: Vec::new(),
            mutable: false,
        },
    )?;
    let split = split_local(
        typed_package,
        type_table,
        decl_index,
        cursor,
        symbol,
        payload,
    );
    cursor.payload_views.insert(
        view,
        PayloadView {
            payload,
            source: PayloadSource::Local(local),
            split,
        },
    );
    cursor.routine.local_symbols.insert(symbol, view);
    Ok(view)
}

/// Notes where the payload lies that `view`, the local of `symbol`, looks at.
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_view(
    typed_package: &TypedPackage,
    type_table: &crate::LoweredTypeTable,
    decl_index: &WorkspaceDeclIndex,
    cursor: &mut RoutineCursor<'_>,
    symbol: SymbolId,
    view: LoweredLocalId,
    shell: LoweredTypeId,
    payload: LoweredTypeId,
) {
    let program = &typed_package.program;
    let Some(known) = program.payload_view(symbol) else {
        return;
    };
    let source = match &known.holder {
        PayloadHolder::Place { owner, fields } => {
            cursor
                .routine
                .local_symbols
                .get(owner)
                .map(|owner| PayloadSource::Shell {
                    owner: *owner,
                    fields: fields.clone(),
                    shell,
                })
        }
        _ => None,
    };
    let split = split_local(
        typed_package,
        type_table,
        decl_index,
        cursor,
        symbol,
        payload,
    );
    cursor.payload_views.insert(
        view,
        PayloadView {
            payload,
            source: source.unwrap_or(PayloadSource::Lent),
            split,
        },
    );
}

/// The payload that the name at `syntax_id` takes through the view `local`.
pub(crate) fn taken_payload(
    typed_package: &TypedPackage,
    cursor: &mut RoutineCursor<'_>,
    syntax_id: Option<SyntaxNodeId>,
    local: LoweredLocalId,
) -> Result<Option<LoweredValue>, LoweringError> {
    let takes = syntax_id.is_some_and(|id| typed_package.program.takes_payload(id));
    if !takes || !cursor.payload_views.contains_key(&local) {
        return Ok(None);
    }
    take(cursor, local).map(Some)
}

/// The local that owns the payload of the view `local` once the name at
/// `syntax_id` moves a part of it.
pub(crate) fn split_payload(
    typed_package: &TypedPackage,
    cursor: &mut RoutineCursor<'_>,
    syntax_id: Option<SyntaxNodeId>,
    local: LoweredLocalId,
) -> Result<Option<LoweredLocalId>, LoweringError> {
    let Some(first) = syntax_id.and_then(|id| typed_package.program.splits_payload(id)) else {
        return Ok(None);
    };
    let Some(view) = cursor.payload_views.get(&local).cloned() else {
        return Ok(None);
    };
    let Some(rest) = view.split else {
        return Ok(None);
    };
    if first {
        let whole = take(cursor, local)?;
        cursor.push_instr(
            None,
            LoweredInstrKind::StoreLocal {
                local: rest,
                value: whole.local_id,
            },
        )?;
    }
    Ok(Some(rest))
}

/// Where the payload lies that the view `local` looks at, when an arm may take it.
pub(crate) fn payload_place(
    cursor: &RoutineCursor<'_>,
    local: LoweredLocalId,
) -> Option<PayloadPlace> {
    match &cursor.payload_views.get(&local)?.source {
        PayloadSource::Shell { owner, .. } if cursor.payload_views.contains_key(owner) => None,
        PayloadSource::Shell {
            owner,
            fields,
            shell,
        } => Some(PayloadPlace {
            owner: *owner,
            fields: fields.clone(),
            shell: Some(*shell),
        }),
        PayloadSource::Local(held) => Some(PayloadPlace {
            owner: *held,
            fields: Vec::new(),
            shell: None,
        }),
        PayloadSource::Lent => None,
    }
}

/// Moves the payload behind the view `local` out of what holds it.
fn take(
    cursor: &mut RoutineCursor<'_>,
    local: LoweredLocalId,
) -> Result<LoweredValue, LoweringError> {
    let lost = || {
        LoweringError::with_kind(
            LoweringErrorKind::InvalidInput,
            "a 'when' arm takes a payload whose owner is not known",
        )
    };
    let PayloadView {
        payload, source, ..
    } = cursor.payload_views.get(&local).cloned().ok_or_else(lost)?;
    let kind = match source {
        PayloadSource::Lent => return Err(lost()),
        PayloadSource::Local(held) => LoweredInstrKind::LoadLocal { local: held },
        PayloadSource::Shell {
            owner,
            fields,
            shell,
        } => LoweredInstrKind::UnwrapShell {
            operand: if !fields.is_empty() {
                let taken = cursor.allocate_local(shell, None);
                cursor.push_instr(
                    Some(taken),
                    LoweredInstrKind::ReadPlace {
                        base: owner,
                        path: fields.into_iter().map(LoweredPlaceProj::Field).collect(),
                    },
                )?;
                taken
            } else if cursor.payload_views.contains_key(&owner) {
                take(cursor, owner)?.local_id
            } else {
                owner
            },
        },
    };
    let taken = cursor.allocate_local(payload, None);
    cursor.push_instr(Some(taken), kind)?;
    Ok(LoweredValue {
        local_id: taken,
        type_id: payload,
        recoverable_error_type: None,
    })
}
