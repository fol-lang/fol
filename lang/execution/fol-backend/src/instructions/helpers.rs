use crate::{
    mangle_global_name, mangle_local_name, mangle_routine_name, mangle_type_name, BackendError,
    BackendErrorKind, BackendResult,
};
use fol_lower::{
    LoweredBuiltinType, LoweredGlobal, LoweredInstr, LoweredOperand, LoweredRoutine, LoweredType,
    LoweredTypeDecl, LoweredTypeId, LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;

pub fn resolve_global_decl(
    workspace: Option<&LoweredWorkspace>,
    global_id: fol_lower::LoweredGlobalId,
) -> BackendResult<(&PackageIdentity, &LoweredGlobal)> {
    let Some(workspace) = workspace else {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "workspace-aware global emission is required for global {:?}",
                global_id
            ),
        ));
    };
    workspace
        .packages()
        .find_map(|package| {
            package
                .global_decls
                .get(&global_id)
                .map(|global| (&package.identity, global))
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "lowered global {:?} is missing from the workspace",
                    global_id
                ),
            )
        })
}

pub fn resolve_routine_decl(
    workspace: Option<&LoweredWorkspace>,
    routine_id: fol_lower::LoweredRoutineId,
) -> BackendResult<(&PackageIdentity, &LoweredRoutine)> {
    let Some(workspace) = workspace else {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "workspace-aware routine emission is required for routine {:?}",
                routine_id
            ),
        ));
    };
    workspace
        .packages()
        .find_map(|package| {
            package
                .routine_decls
                .get(&routine_id)
                .map(|routine| (&package.identity, routine))
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "lowered routine {:?} is missing from the workspace",
                    routine_id
                ),
            )
        })
}

pub fn resolve_type_decl(
    workspace: Option<&LoweredWorkspace>,
    runtime_type: fol_lower::LoweredTypeId,
) -> BackendResult<(&PackageIdentity, &LoweredTypeDecl)> {
    let Some(workspace) = workspace else {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!(
                "workspace-aware aggregate emission is required for type {:?}",
                runtime_type
            ),
        ));
    };
    workspace
        .packages()
        .find_map(|package| {
            package
                .type_decls
                .values()
                .find(|type_decl| type_decl.runtime_type == runtime_type)
                .map(|type_decl| (&package.identity, type_decl))
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "lowered type {:?} does not have a rendered declaration owner",
                    runtime_type
                ),
            )
        })
}

/// The Rust expression that materializes a global's declared initializer: a
/// scalar literal, a record literal of scalars (missing fields defaulted), or
/// the type default when the declaration carries no initializer.
pub fn render_global_init_expr(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    global: &fol_lower::LoweredGlobal,
) -> BackendResult<String> {
    match &global.initializer {
        Some(fol_lower::LoweredGlobalInit::Operand(operand)) => render_operand(operand),
        Some(fol_lower::LoweredGlobalInit::Relation { tuples }) => {
            let tuples = tuples
                .iter()
                .map(|tuple| {
                    let values = tuple
                        .iter()
                        .map(render_operand)
                        .collect::<BackendResult<Vec<_>>>()?;
                    Ok(match values.as_slice() {
                        [single] => single.clone(),
                        _ => format!("({})", values.join(", ")),
                    })
                })
                .collect::<BackendResult<Vec<_>>>()?;
            Ok(format!(
                "fol_runtime::logic::Relation::from_iter([{}])",
                tuples.join(", ")
            ))
        }
        Some(fol_lower::LoweredGlobalInit::GlobalRef { package, symbol }) => {
            let Some(workspace_ref) = workspace else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "global-reference initializer requires workspace context",
                ));
            };
            let referenced = workspace_ref
                .package(package)
                .and_then(|lowered| {
                    lowered
                        .global_decls
                        .values()
                        .find(|candidate| candidate.symbol_id == *symbol)
                })
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!(
                            "global '{}' is initialized from a symbol that is not a global constant",
                            global.name
                        ),
                    )
                })?;
            render_global_load(workspace, type_table, package, referenced)
        }
        Some(fol_lower::LoweredGlobalInit::Record { fields }) => {
            let type_path =
                crate::types::render_rust_type_in_workspace(workspace, type_table, global.type_id)?;
            let rendered_fields = fields
                .iter()
                .map(|(name, operand)| {
                    Ok(format!(
                        "{}: {}",
                        crate::escape_rust_field_ident(name),
                        render_operand(operand)?
                    ))
                })
                .collect::<BackendResult<Vec<_>>>()?
                .join(", ");
            Ok(format!(
                "{type_path} {{ {rendered_fields}, ..Default::default() }}"
            ))
        }
        None => render_type_default_expr_in_workspace(workspace, type_table, global.type_id),
    }
}

pub fn is_const_global(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    global_identity: &PackageIdentity,
    global: &LoweredGlobal,
) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    seen.insert((global_identity.clone(), global.symbol_id));
    is_const_global_inner(workspace, type_table, global_identity, global, &mut seen)
}

fn is_const_global_inner(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    global_identity: &PackageIdentity,
    global: &LoweredGlobal,
    seen: &mut std::collections::BTreeSet<(PackageIdentity, fol_resolver::SymbolId)>,
) -> bool {
    if global.mutable {
        return false;
    }
    if workspace
        .and_then(|ws| crate::logic::global_facts(ws, global_identity, global))
        .is_some()
    {
        return false;
    }
    let Some(LoweredType::Builtin(builtin)) = type_table.get(global.type_id) else {
        return false;
    };
    if !matches!(
        builtin,
        LoweredBuiltinType::Int(_)
            | LoweredBuiltinType::Float(_)
            | LoweredBuiltinType::Bool
            | LoweredBuiltinType::Char(_)
            | LoweredBuiltinType::Str
    ) {
        return false;
    }
    match &global.initializer {
        None => true,
        Some(fol_lower::LoweredGlobalInit::Operand(operand)) => matches!(
            (builtin, operand),
            (
                LoweredBuiltinType::Int(_),
                LoweredOperand::Int(_) | LoweredOperand::UInt(_)
            ) | (LoweredBuiltinType::Float(_), LoweredOperand::Float(_))
                | (LoweredBuiltinType::Bool, LoweredOperand::Bool(_))
                | (LoweredBuiltinType::Char(_), LoweredOperand::Char(_))
                | (LoweredBuiltinType::Str, LoweredOperand::Str(_))
        ),
        Some(fol_lower::LoweredGlobalInit::GlobalRef { package, symbol }) => {
            if !seen.insert((package.clone(), *symbol)) {
                return false;
            }
            let Some(referenced) =
                workspace
                    .and_then(|ws| ws.package(package))
                    .and_then(|lowered| {
                        lowered
                            .global_decls
                            .values()
                            .find(|candidate| candidate.symbol_id == *symbol)
                    })
            else {
                return false;
            };
            is_const_global_inner(workspace, type_table, package, referenced, seen)
        }
        _ => false,
    }
}

pub fn render_global_load(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    global_identity: &PackageIdentity,
    global: &LoweredGlobal,
) -> BackendResult<String> {
    validate_global_storage_type(type_table, global.type_id)?;
    if let Some(relation) = workspace
        .and_then(|workspace| crate::logic::global_facts(workspace, global_identity, global))
    {
        return Ok(format!(
            "{}::facts_{}().clone()",
            crate::logic::logic_module_path(global_identity),
            relation.0
        ));
    }
    let global_name = render_global_path(workspace, global_identity, global)?;
    if is_const_global(workspace, type_table, global_identity, global) {
        return Ok(global_name);
    }
    let init_expr = render_global_init_expr(workspace, type_table, global)?;
    if global.mutable {
        Ok(format!(
            "{}.get_or_init(|| std::sync::Mutex::new({init_expr})).lock().unwrap_or_else(|e| e.into_inner()).clone()",
            global_name,
        ))
    } else {
        Ok(format!("{global_name}.get_or_init(|| {init_expr}).clone()"))
    }
}

/// The path of a global's `static` cell.
pub fn render_global_path(
    workspace: Option<&LoweredWorkspace>,
    global_identity: &PackageIdentity,
    global: &LoweredGlobal,
) -> BackendResult<String> {
    Ok(format!(
        "{}::{}",
        render_namespace_module_path(workspace, global_identity, global.source_unit_id)?,
        mangle_global_name(global_identity, global.id, &global.name)
    ))
}

pub(crate) fn validate_global_storage_type(
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> BackendResult<()> {
    let message = if type_table.moves_on_transfer(type_id) {
        Some("move-only values cannot use clone-based global storage")
    } else if type_table.contains_borrowed(type_id) {
        Some("borrowed values cannot use static global storage")
    } else if type_table.contains_shared_pointer(type_id) {
        Some("Rc-backed shared pointers cannot use thread-safe global storage")
    } else {
        None
    };
    let Some(message) = message else {
        return Ok(());
    };
    Err(BackendError::new(BackendErrorKind::InvalidInput, message))
}

pub fn render_routine_path(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
) -> BackendResult<String> {
    Ok(format!(
        "{}::{}",
        render_namespace_module_path(
            workspace,
            package_identity,
            routine.source_unit_id.ok_or_else(|| BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("routine '{}' is missing a source unit", routine.name),
            ))?,
        )?,
        mangle_routine_name(package_identity, routine.id, &routine.name)
    ))
}

pub fn render_type_path(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_decl: &LoweredTypeDecl,
) -> BackendResult<String> {
    Ok(format!(
        "{}::{}",
        render_namespace_module_path(workspace, package_identity, type_decl.source_unit_id)?,
        mangle_type_name(package_identity, type_decl.runtime_type, &type_decl.name)
    ))
}

pub fn render_namespace_module_path(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    source_unit_id: fol_resolver::SourceUnitId,
) -> BackendResult<String> {
    let Some(workspace) = workspace else {
        return Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "workspace-aware namespace emission is required",
        ));
    };
    let package = workspace.package(package_identity).ok_or_else(|| {
        BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "package '{}' is missing from workspace",
                package_identity.display_name
            ),
        )
    })?;
    let source_unit = package
        .source_units
        .iter()
        .find(|source_unit| source_unit.source_unit_id == source_unit_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "source unit {:?} is missing from package '{}'",
                    source_unit_id, package_identity.display_name
                ),
            )
        })?;
    let mut segments = source_unit
        .namespace
        .split("::")
        .filter(|segment| !segment.is_empty())
        .map(crate::sanitize_backend_ident)
        .collect::<Vec<_>>();
    if segments.first().is_some_and(|segment| {
        segment == &crate::sanitize_backend_ident(&package_identity.display_name)
    }) {
        segments.remove(0);
    }
    let namespace_segment = match segments.as_slice() {
        [] => "root".to_string(),
        parts => parts.join("::"),
    };
    Ok(format!(
        "crate::packages::{}::{}",
        crate::mangle_package_module_name(package_identity),
        namespace_segment
    ))
}

pub fn render_native_intrinsic_expression(name: &str, args: &[String]) -> BackendResult<String> {
    match (name, args) {
        ("eq", [lhs, rhs]) => Ok(format!("{lhs} == {rhs}")),
        ("nq", [lhs, rhs]) => Ok(format!("{lhs} != {rhs}")),
        ("lt", [lhs, rhs]) => Ok(format!("{lhs} < {rhs}")),
        ("gt", [lhs, rhs]) => Ok(format!("{lhs} > {rhs}")),
        ("ge", [lhs, rhs]) => Ok(format!("{lhs} >= {rhs}")),
        ("le", [lhs, rhs]) => Ok(format!("{lhs} <= {rhs}")),
        ("not", [value]) => Ok(format!("!{value}")),
        (other, _) => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("native Rust intrinsic emission is not implemented yet for '.{other}(...)'"),
        )),
    }
}

pub fn render_type_default_expr_in_workspace(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> BackendResult<String> {
    let Some(ty) = type_table.get(type_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("lowered type {:?} is missing from the type table", type_id),
        ));
    };

    match ty {
        // An imported record derives `Default` like any FOL record, because the
        // struct emitted for it is FOL's own.
        LoweredType::ForeignRecord { .. } => Ok("Default::default()".to_string()),
        // An address FOL holds without reading starts as no address.
        LoweredType::Pointer { raw: true, .. } => Ok("core::ptr::null_mut()".to_string()),
        // A null placeholder for a slot FOL has already proven is written
        // before it is read. It is spelled null rather than left uninitialized
        // so that if the proof were ever wrong, the result is a handle that
        // reports `is_null` rather than one carrying an arbitrary address.
        LoweredType::ForeignHandle { .. } => {
            Ok("rt::FolHandle::from_raw(core::ptr::null_mut())".to_string())
        }
        // The zero has to be spelled at the operand's own width, or rustc
        // infers a different one and the assignment stops compiling.
        LoweredType::Builtin(LoweredBuiltinType::Int(width)) => {
            Ok(format!("0_{}", width.rust_primitive()))
        }
        LoweredType::Builtin(LoweredBuiltinType::Float(width)) => {
            Ok(format!("0.0_{}", width.rust_primitive()))
        }
        LoweredType::Builtin(LoweredBuiltinType::Bool) => Ok("false".to_string()),
        LoweredType::Builtin(LoweredBuiltinType::Char(_)) => Ok("'\\0'".to_string()),
        LoweredType::Builtin(LoweredBuiltinType::Str) => {
            Ok("rt_model::FolStr::from_static(\"\")".to_string())
        }
        LoweredType::Builtin(LoweredBuiltinType::Never) => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "never-typed globals cannot be default-initialized",
        )),
        LoweredType::GenericParameter { name } => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            format!("backend execution for generic parameter type '{name}' is not implemented yet"),
        )),
        LoweredType::Named { .. } => Ok(format!(
            "{}::default()",
            crate::render_rust_type_in_workspace(workspace, type_table, type_id)?
        )),
        LoweredType::Owned { inner } => Ok(format!(
            "Box::new({})",
            render_type_default_expr_in_workspace(workspace, type_table, *inner)?
        )),
        LoweredType::Borrowed { .. } => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "borrowed references cannot be default-initialized",
        )),
        LoweredType::Pointer {
            target,
            shared,
            weak,
            sync,
            ..
        } => {
            if *weak {
                // An empty weak handle; upgrading it yields `None`.
                Ok(if *sync {
                    "std::sync::Weak::new()".to_string()
                } else {
                    "std::rc::Weak::new()".to_string()
                })
            } else {
                Ok(format!(
                    "{}::new({})",
                    if *shared && *sync {
                        "std::sync::Arc"
                    } else if *shared {
                        "std::rc::Rc"
                    } else {
                        "Box"
                    },
                    render_type_default_expr_in_workspace(workspace, type_table, *target)?
                ))
            }
        }
        LoweredType::Array {
            element_type,
            size: Some(_size),
        } => {
            let element_default =
                render_type_default_expr_in_workspace(workspace, type_table, *element_type)?;
            Ok(format!(
                "core::array::from_fn(|_| ({element_default}).clone())"
            ))
        }
        LoweredType::Array { size: None, .. } => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "unsized arrays are not supported; use vec[] for dynamic collections",
        )),
        LoweredType::Vector { .. } => Ok("rt_model::FolVec::new(vec![])".to_string()),
        LoweredType::Sequence { .. } => Ok("rt_model::FolSeq::new(vec![])".to_string()),
        LoweredType::Channel { .. } => Ok("rt::FolChannel::default()".to_string()),
        LoweredType::ChannelSender { .. } => Ok("rt::FolSender::default()".to_string()),
        LoweredType::ChannelReceiver { .. } => Ok("rt::FolReceiver::default()".to_string()),
        LoweredType::Eventual { .. } => Ok("rt::FolEventual::default()".to_string()),
        LoweredType::Set { .. } => Ok("rt_model::FolSet::from_items(vec![])".to_string()),
        LoweredType::Relation { .. } => Ok("fol_runtime::logic::Relation::new()".to_string()),
        LoweredType::Map { .. } => Ok("rt_model::FolMap::from_pairs(vec![])".to_string()),
        LoweredType::Optional { .. } => Ok("rt::FolOption::nil()".to_string()),
        // A nil-able `err[T]` defaults to `nil` (no stored error).
        LoweredType::Error { .. } => Ok("rt::FolError::nil()".to_string()),
        LoweredType::Record { .. } | LoweredType::Entry { .. } => Ok(format!(
            "{}::default()",
            crate::types::render_rust_type_in_workspace(workspace, type_table, type_id)?
        )),
        LoweredType::Routine(routine_type) => {
            let rendered_type =
                crate::types::render_rust_type_in_workspace(workspace, type_table, type_id)?;
            render_uninit_routine_expr(workspace, type_table, routine_type, &rendered_type)
        }
    }
}

/// The placeholder a routine-typed slot holds before its real closure lands: a
/// shared handle to a body that can never run. Routine values are
/// `Rc<dyn Fn(..)>`, so there is no `Default` to fall back on, and the handle
/// is bound to its named type so the unsizing coercion happens even where no
/// surrounding annotation drives it (an array element, say).
fn render_uninit_routine_expr(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    routine_type: &fol_lower::LoweredRoutineType,
    rendered_type: &str,
) -> BackendResult<String> {
    let dummy_params = routine_type
        .params
        .iter()
        .enumerate()
        .map(|(i, param_id)| {
            crate::types::render_rust_type_in_workspace(workspace, type_table, *param_id)
                .map(|ty| format!("_p{i}: {ty}"))
        })
        .collect::<BackendResult<Vec<_>>>()?;
    let return_clause = match (routine_type.return_type, routine_type.error_type) {
        (Some(ret), Some(err)) => format!(
            " -> rt::FolRecover<{}, {}>",
            crate::types::render_rust_type_in_workspace(workspace, type_table, ret)?,
            crate::types::render_recover_error_type(
                workspace,
                type_table,
                err,
                fol_types::TargetExecution::Hosted,
            )?
        ),
        (Some(ret), None) => format!(
            " -> {}",
            crate::types::render_rust_type_in_workspace(workspace, type_table, ret)?
        ),
        _ => String::new(),
    };
    // A closure rather than a nested `fn`: an inner item cannot name the
    // enclosing routine's generic parameters, so the `fn` form failed to
    // compile (E0401) for every routine-typed local inside a generic routine.
    // A closure inherits them.
    Ok(format!(
        "{{ let __fol_uninit_value: {rendered_type} = std::rc::Rc::new(|{}|{return_clause} {{ unreachable!(\"uninitialized routine value\") }}); __fol_uninit_value }}",
        dummy_params.join(", ")
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LastUseMoveKind {
    DirectMove,
    MemTake,
}

pub fn render_local_list(
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    locals: &[fol_lower::LoweredLocalId],
) -> BackendResult<String> {
    render_local_list_with_moves(
        None,
        type_table,
        package_identity,
        routine,
        locals,
        None,
        fol_types::TargetExecution::Hosted,
    )
}

pub(crate) fn render_local_list_with_moves(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    locals: &[fol_lower::LoweredLocalId],
    move_hints: Option<&std::collections::BTreeMap<fol_lower::LoweredLocalId, LastUseMoveKind>>,
    execution: fol_types::TargetExecution,
) -> BackendResult<String> {
    locals
        .iter()
        .map(|local| {
            render_transfer_expr_with_moves(
                workspace,
                type_table,
                package_identity,
                routine,
                *local,
                move_hints,
                execution,
            )
        })
        .collect::<BackendResult<Vec<_>>>()
        .map(|items| items.join(", "))
}

std::thread_local! {
    static DIRECT_BORROWS: std::cell::RefCell<std::collections::BTreeSet<fol_lower::LoweredLocalId>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

pub(crate) struct DirectBorrowsGuard {
    previous: std::collections::BTreeSet<fol_lower::LoweredLocalId>,
}

impl Drop for DirectBorrowsGuard {
    fn drop(&mut self) {
        DIRECT_BORROWS.with(|slot| {
            *slot.borrow_mut() = std::mem::take(&mut self.previous);
        });
    }
}

pub(crate) fn with_direct_borrows(
    locals: &std::collections::BTreeSet<fol_lower::LoweredLocalId>,
) -> DirectBorrowsGuard {
    let previous =
        DIRECT_BORROWS.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), locals.clone()));
    DirectBorrowsGuard { previous }
}

type HoistedSliceMap = std::collections::BTreeMap<fol_lower::LoweredLocalId, (String, bool)>;

thread_local! {
    static HOISTED_SLICES: std::cell::RefCell<HoistedSliceMap> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

pub(crate) struct HoistedSlicesGuard {
    previous: HoistedSliceMap,
}

impl Drop for HoistedSlicesGuard {
    fn drop(&mut self) {
        HOISTED_SLICES.with(|slot| {
            *slot.borrow_mut() = std::mem::take(&mut self.previous);
        });
    }
}

pub(crate) fn with_hoisted_slices(map: HoistedSliceMap) -> HoistedSlicesGuard {
    let previous = HOISTED_SLICES.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), map));
    HoistedSlicesGuard { previous }
}

pub(crate) fn current_hoisted_slices() -> HoistedSliceMap {
    HOISTED_SLICES.with(|slot| slot.borrow().clone())
}

pub(crate) fn hoisted_slice_for(local_id: fol_lower::LoweredLocalId) -> Option<(String, bool)> {
    HOISTED_SLICES.with(|slot| slot.borrow().get(&local_id).cloned())
}

pub(crate) fn is_optional_borrow_slot(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> bool {
    if DIRECT_BORROWS.with(|slot| slot.borrow().contains(&local_id)) {
        return false;
    }
    routine.blocks.len() > 1
        && !routine.params.contains(&local_id)
        && routine
            .locals
            .get(local_id)
            .and_then(|local| local.type_id)
            .and_then(|type_id| type_table.get(type_id))
            .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }))
}

pub(crate) fn render_borrow_or_local_name(
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> BackendResult<String> {
    let name = render_local_name(package_identity, routine, local_id)?;
    if !is_optional_borrow_slot(type_table, routine, local_id) {
        return Ok(name);
    }
    let mutable = matches!(
        routine
            .locals
            .get(local_id)
            .and_then(|local| local.type_id)
            .and_then(|type_id| type_table.get(type_id)),
        Some(LoweredType::Borrowed { mutable: true, .. })
    );
    if mutable {
        Ok(format!(
            "(&mut **{name}.as_mut().expect(\"mutable borrowed slot initialized\"))"
        ))
    } else {
        Ok(format!("({name}.expect(\"borrowed slot initialized\"))"))
    }
}

pub(crate) fn render_result_assignment(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    result_id: fol_lower::LoweredLocalId,
    result_name: &str,
    expr: &str,
) -> String {
    if is_optional_borrow_slot(type_table, routine, result_id) {
        format!("{result_name} = Some({expr});")
    } else {
        format!("{result_name} = {expr};")
    }
}

#[cfg(test)]
pub(crate) fn render_transfer_expr(
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> BackendResult<String> {
    render_transfer_expr_with_moves(
        None,
        type_table,
        package_identity,
        routine,
        local_id,
        None,
        fol_types::TargetExecution::Hosted,
    )
}

pub(crate) fn render_transfer_expr_with_moves(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
    move_hints: Option<&std::collections::BTreeMap<fol_lower::LoweredLocalId, LastUseMoveKind>>,
    execution: fol_types::TargetExecution,
) -> BackendResult<String> {
    let name = render_local_name(package_identity, routine, local_id)?;
    let type_id = routine.locals.get(local_id).and_then(|local| local.type_id);
    let local_type = type_id.and_then(|type_id| type_table.get(type_id));
    if let Some(LoweredType::Borrowed { mutable, .. }) = local_type {
        if is_optional_borrow_slot(type_table, routine, local_id) {
            return render_borrow_or_local_name(type_table, package_identity, routine, local_id);
        }
        return Ok(if *mutable {
            format!("&mut *{name}")
        } else {
            name
        });
    }
    let moves = type_id.is_some_and(|type_id| type_table.moves_on_transfer(type_id));
    let is_copy =
        type_id.is_some_and(|type_id| crate::types::type_is_copy(workspace, type_table, type_id));
    let mem = match execution {
        fol_types::TargetExecution::Hosted => "std::mem",
        fol_types::TargetExecution::Freestanding | fol_types::TargetExecution::BrowserWasm => {
            "core::mem"
        }
    };
    Ok(
        if matches!(local_type, Some(LoweredType::ForeignHandle { .. })) {
            format!("core::mem::take(&mut {name})")
        } else if moves {
            format!("{mem}::take(&mut {name})")
        } else if is_copy {
            name
        } else if let Some(kind) = move_hints.and_then(|hints| hints.get(&local_id).copied()) {
            match kind {
                LastUseMoveKind::DirectMove => name,
                LastUseMoveKind::MemTake => format!("{mem}::take(&mut {name})"),
            }
        } else {
            format!("{name}.clone()")
        },
    )
}

pub fn rendered_result_local(
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> BackendResult<String> {
    let Some(local_id) = instruction.result else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "instruction {:?} does not have a result local",
                instruction.id
            ),
        ));
    };
    render_local_name(package_identity, routine, local_id)
}

pub fn render_local_name(
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> BackendResult<String> {
    let Some(local) = routine.locals.get(local_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("lowered local {:?} is missing", local_id),
        ));
    };
    Ok(mangle_local_name(
        package_identity,
        routine.id,
        local_id,
        local.name.as_deref(),
    ))
}

pub fn render_mutex_guard_name(local_id: fol_lower::LoweredLocalId) -> String {
    format!("__fol_mutex_guard_l{}", local_id.0)
}

pub fn render_operand(operand: &LoweredOperand) -> BackendResult<String> {
    match operand {
        LoweredOperand::Local(_) => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "unimplemented operand: Local",
        )),
        LoweredOperand::Global(_) => Err(BackendError::new(
            BackendErrorKind::Unsupported,
            "unimplemented operand: Global",
        )),
        // No suffix: the destination local is declared at the operand's own
        // width, so rustc infers it. A fixed `_i64` here would contradict every
        // width other than the default.
        LoweredOperand::Int(value) => Ok(format!("{value}")),
        LoweredOperand::UInt(value) => Ok(format!("{value}")),
        // `as _` for the same reason the integer above carries no suffix: the
        // destination local is declared at the operand's own width, and a bare
        // `f64::from_bits` contradicted every `flt[32]`, which made a 32-bit
        // float literal impossible to write.
        LoweredOperand::Float(bits) => Ok(format!("f64::from_bits({bits}) as _")),
        LoweredOperand::Bool(value) => Ok(value.to_string()),
        LoweredOperand::Char(value) => Ok(format!("{value:?}")),
        LoweredOperand::Str(value) => Ok(format!("rt_model::FolStr::from_static({value:?})")),
        LoweredOperand::Nil => Ok("rt::FolOption::nil()".to_string()),
    }
}
