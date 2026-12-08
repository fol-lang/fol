use crate::{render_rust_type_in_workspace, BackendError, BackendErrorKind, BackendResult};
use fol_lower::{
    ForeignCallbacks, LoweredBuiltinType, LoweredRoutineType, LoweredType, LoweredTypeId,
    LoweredTypeTable, LoweredWorkspace,
};

pub(crate) fn scoped_context(callbacks: &ForeignCallbacks) -> bool {
    explicit_context(callbacks) && callbacks.callback_kept_by.is_none()
}

pub(crate) fn retained_context(callbacks: &ForeignCallbacks) -> bool {
    explicit_context(callbacks) && callbacks.callback_kept_by.is_some()
}

fn explicit_context(callbacks: &ForeignCallbacks) -> bool {
    callbacks.callback_args.len() == 1
        && callbacks.callback_context
        && callbacks.callback_keeper_record.is_none()
        && callbacks.releases_kept.is_none()
        && callbacks.written_arg.is_none()
        && !callbacks.callback_keeper_context
        && callbacks.callback_context_setter.is_none()
        && !callbacks.callback_kept_by_return
        && !callbacks.callback_table_kept
}

pub(crate) fn scalar_signature(table: &LoweredTypeTable, signature: &LoweredRoutineType) -> bool {
    signature.error_type.is_none()
        && signature
            .params
            .iter()
            .copied()
            .chain(signature.return_type)
            .all(|id| {
                matches!(
                    table.get(id),
                    Some(LoweredType::Builtin(
                        LoweredBuiltinType::Int(_)
                            | LoweredBuiltinType::Float(_)
                            | LoweredBuiltinType::Bool
                            | LoweredBuiltinType::Char(_)
                    ))
                )
            })
}

pub(crate) fn tuple(parts: &[String]) -> String {
    if parts.is_empty() {
        "()".into()
    } else {
        format!("({},)", parts.join(", "))
    }
}

pub(crate) fn inline_type(
    workspace: Option<&LoweredWorkspace>,
    table: &LoweredTypeTable,
    signature: &LoweredRoutineType,
) -> BackendResult<String> {
    if !scalar_signature(table, signature) {
        return Err(unsupported(
            "requires a concrete, infallible scalar signature",
        ));
    }
    let render = |id| render_rust_type_in_workspace(workspace, table, id);
    let params = signature
        .params
        .iter()
        .map(|id| render(*id))
        .collect::<BackendResult<Vec<_>>>()?;
    let output = signature
        .return_type
        .map(render)
        .transpose()?
        .unwrap_or_else(|| "()".into());
    Ok(format!("rt::InlineRoutine<{}, {output}>", tuple(&params)))
}

pub(crate) fn inline_constructor(
    table: &LoweredTypeTable,
    captures: &[(LoweredTypeId, String)],
    param_count: usize,
    callee: &str,
) -> BackendResult<String> {
    let mut words = Vec::new();
    let mut args = Vec::new();
    for (id, local) in captures {
        let first = format!("__fol_capture[{}]", words.len());
        let value = match table.get(*id) {
            Some(LoweredType::Builtin(LoweredBuiltinType::Int(width))) => {
                let ty = width.rust_primitive();
                if width.bits() == Some(128) {
                    let second = format!("__fol_capture[{}]", words.len() + 1);
                    words.push(format!("({local} as u128) as u64"));
                    words.push(format!("(({local} as u128) >> 64) as u64"));
                    format!("(({first} as u128 | (({second} as u128) << 64)) as {ty})")
                } else {
                    words.push(format!("{local} as u64"));
                    format!("{first} as {ty}")
                }
            }
            Some(LoweredType::Builtin(LoweredBuiltinType::Float(width))) => {
                let ty = width.rust_primitive();
                let bits = if width.bits() == 32 { "u32" } else { "u64" };
                words.push(format!("{local}.to_bits() as u64"));
                format!("{ty}::from_bits({first} as {bits})")
            }
            Some(LoweredType::Builtin(LoweredBuiltinType::Bool)) => {
                words.push(format!("{local} as u64"));
                format!("{first} != 0")
            }
            Some(LoweredType::Builtin(LoweredBuiltinType::Char(_))) => {
                words.push(format!("{local} as u32 as u64"));
                format!(
                    "core::char::from_u32({first} as u32).expect(\"invalid captured character\")"
                )
            }
            _ => return Err(unsupported("requires captures by scalar value")),
        };
        args.push(value);
    }
    if words.len() > 4 {
        return Err(unsupported("capture exceeds four 64-bit words"));
    }
    words.resize(4, "0".into());
    let params = (0..param_count)
        .map(|index| format!("__p{index}"))
        .collect::<Vec<_>>();
    args.extend(params.iter().cloned());
    Ok(format!(
        "rt::InlineRoutine::new(|__fol_capture, {}| {callee}({}), [{}])",
        tuple(&params),
        args.join(", "),
        words.join(", "),
    ))
}

pub(crate) fn unsupported(detail: &str) -> BackendError {
    BackendError::new(
        BackendErrorKind::Unsupported,
        format!("portable callback {detail}"),
    )
}
