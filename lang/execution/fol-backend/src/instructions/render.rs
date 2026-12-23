use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_intrinsics::intrinsic_by_id;
use fol_lower::{
    control::{LoweredBinaryOp, LoweredLinearKind, LoweredUnaryOp},
    LoweredInstr, LoweredInstrKind, LoweredLocalId, LoweredRoutine, LoweredType, LoweredTypeId,
    LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;
use fol_types::TargetExecution;

use super::helpers::{
    is_optional_borrow_slot, render_borrow_or_local_name, render_global_load, render_global_path,
    render_local_list, render_local_list_with_moves, render_local_name, render_mutex_guard_name,
    render_namespace_module_path, render_native_intrinsic_expression, render_operand,
    render_result_assignment, render_routine_path, render_transfer_expr_with_moves,
    render_type_path, rendered_result_local, resolve_global_decl, resolve_routine_decl,
    resolve_type_decl, validate_global_storage_type, LastUseMoveKind,
};
use super::portable_callback as portable;

pub fn render_core_instruction(
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> BackendResult<String> {
    render_core_instruction_in_workspace(None, package_identity, type_table, routine, instruction)
}

/// The `fol_runtime::logic::Walk` a read of a relation position goes through.
pub(crate) fn relation_walk_name(instruction: &LoweredInstr) -> String {
    format!("__fol_walk_{}", instruction.id.0)
}

/// The `rt::FolSetWalk` a loop read of a set position goes through.
pub(crate) fn set_walk_name(instruction: &LoweredInstr) -> String {
    format!("__fol_set_walk_{}", instruction.id.0)
}

fn block_is_in_loop(routine: &LoweredRoutine, start: usize) -> bool {
    let mut visited = std::collections::BTreeSet::new();
    let mut stack = Vec::new();
    let push_succs = |idx: usize, stack: &mut Vec<usize>| {
        if let Some(block) = routine.blocks.get(fol_lower::LoweredBlockId(idx)) {
            match block.terminator.as_ref() {
                Some(fol_lower::LoweredTerminator::Jump { target }) => stack.push(target.0),
                Some(fol_lower::LoweredTerminator::Branch {
                    then_block,
                    else_block,
                    ..
                }) => {
                    stack.push(then_block.0);
                    stack.push(else_block.0);
                }
                Some(fol_lower::LoweredTerminator::Switch { cases, default, .. }) => {
                    for (_, target) in cases {
                        stack.push(target.0);
                    }
                    if let Some(target) = default {
                        stack.push(target.0);
                    }
                }
                _ => {}
            }
        }
    };
    push_succs(start, &mut stack);
    while let Some(curr) = stack.pop() {
        if curr == start {
            return true;
        }
        if visited.insert(curr) {
            push_succs(curr, &mut stack);
        }
    }
    false
}

fn instruction_in_loop(routine: &LoweredRoutine, instr_id: fol_lower::LoweredInstrId) -> bool {
    let Some(block_idx) = routine
        .blocks
        .iter()
        .position(|block| block.instructions.contains(&instr_id))
    else {
        return false;
    };
    block_is_in_loop(routine, block_idx)
}

/// Whether `instruction` reads a position of a set inside a loop
/// (e.g. an `each` loop), where batched range walking avoids O(N^2) `.nth(i)`.
pub(crate) fn reads_set_position(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> bool {
    if !instruction_in_loop(routine, instruction.id) {
        return false;
    }
    let LoweredInstrKind::IndexAccess { container, .. } = &instruction.kind else {
        return false;
    };
    routine
        .locals
        .get(*container)
        .and_then(|local| local.type_id)
        .is_some_and(|type_id| {
            let (runtime_type, _) = observed_storage_reference(type_table, type_id, "");
            matches!(type_table.get(runtime_type), Some(LoweredType::Set { .. }))
        })
}

/// Whether `instruction` reads a position of a relation, the read an `each`
/// loop over a relation makes.
pub(crate) fn reads_relation_position(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> bool {
    let LoweredInstrKind::IndexAccess { container, .. } = &instruction.kind else {
        return false;
    };
    routine
        .locals
        .get(*container)
        .and_then(|local| local.type_id)
        .is_some_and(|type_id| {
            let (runtime_type, _) = observed_storage_reference(type_table, type_id, "");
            matches!(
                type_table.get(runtime_type),
                Some(LoweredType::Relation { .. })
            )
        })
}

fn observed_storage_reference(
    type_table: &LoweredTypeTable,
    mut type_id: LoweredTypeId,
    name: &str,
) -> (LoweredTypeId, String) {
    let mut dereferences = 0usize;
    while let Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) =
        type_table.get(type_id)
    {
        type_id = *inner;
        dereferences += 1;
    }
    let reference = if dereferences == 0 {
        format!("&{name}")
    } else {
        format!("&{}{name}", "*".repeat(dereferences))
    };
    (type_id, reference)
}

fn observed_local(
    type_table: &LoweredTypeTable,
    identity: &PackageIdentity,
    routine: &LoweredRoutine,
    id: LoweredLocalId,
) -> Result<String, BackendError> {
    let local = render_borrow_or_local_name(type_table, identity, routine, id)?;
    let ty = routine
        .locals
        .get(id)
        .and_then(|local| local.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "observed operand has no lowered type",
            )
        })?;
    Ok(observed_storage_reference(type_table, ty, &local).1)
}

/// The `&mut` a store site writes a local through. Mirrors
/// `observed_storage_reference`, but refuses a shared loan: writing through one
/// would emit `&mut` on a `&T` and fail in rustc rather than in FOL.
fn mutable_storage_reference(
    type_table: &LoweredTypeTable,
    mut type_id: LoweredTypeId,
    name: &str,
) -> BackendResult<(LoweredTypeId, String)> {
    let mut dereferences = 0usize;
    loop {
        match type_table.get(type_id) {
            Some(LoweredType::Borrowed { mutable: false, .. }) => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "indexed assignment cannot write through a shared borrow",
                ))
            }
            Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) => {
                type_id = *inner;
                dereferences += 1;
            }
            _ => break,
        }
    }
    let reference = if dereferences == 0 {
        format!("&mut {name}")
    } else {
        format!("&mut {}{name}", "*".repeat(dereferences))
    };
    Ok((type_id, reference))
}

/// The name an operator site reads a local through. Rust has no arithmetic,
/// comparison or cast on `&T`, so a borrowed slot is peeled down to the value
/// it points at.
fn render_comparison_operand(
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> BackendResult<String> {
    let name = render_borrow_or_local_name(type_table, package_identity, routine, local_id)?;
    let mut type_id = routine.locals.get(local_id).and_then(|local| local.type_id);
    let mut depth = 0usize;
    while let Some(LoweredType::Borrowed { inner, .. }) = type_id.and_then(|id| type_table.get(id))
    {
        depth += 1;
        type_id = Some(*inner);
    }
    if depth == 0 {
        Ok(name)
    } else {
        Ok(format!("({}{name})", "*".repeat(depth)))
    }
}

fn render_operator_operand(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> BackendResult<String> {
    let name = render_borrow_or_local_name(type_table, package_identity, routine, local_id)?;
    let mut type_id = routine.locals.get(local_id).and_then(|local| local.type_id);
    let mut depth = 0usize;
    while let Some(LoweredType::Borrowed { inner, .. }) = type_id.and_then(|id| type_table.get(id))
    {
        depth += 1;
        type_id = Some(*inner);
    }
    if depth == 0 {
        Ok(name)
    } else if type_id.is_some_and(|id| crate::types::type_is_copy(workspace, type_table, id)) {
        Ok(format!("({}{name})", "*".repeat(depth)))
    } else {
        Ok(format!("({}{name}).clone()", "*".repeat(depth)))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_call_arguments(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    caller: &LoweredRoutine,
    callee: &LoweredRoutine,
    args: &[fol_lower::LoweredLocalId],
    move_hints: Option<&std::collections::BTreeMap<LoweredLocalId, LastUseMoveKind>>,
    execution: TargetExecution,
) -> BackendResult<String> {
    args.iter()
        .enumerate()
        .map(|(index, local_id)| {
            let callee_param = callee.params.get(index).copied();
            if callee_param.is_some_and(|param| callee.mutex_params.contains(&param)) {
                let name = render_local_name(package_identity, caller, *local_id)?;
                if caller.mutex_params.contains(local_id) {
                    Ok(format!("{name}.clone()"))
                } else {
                    let value = render_transfer_expr_with_moves(
                        workspace,
                        type_table,
                        package_identity,
                        caller,
                        *local_id,
                        move_hints,
                        execution,
                    )?;
                    Ok(format!("rt::FolMutex::from_value({value})"))
                }
            } else {
                let value = render_transfer_expr_with_moves(
                    workspace,
                    type_table,
                    package_identity,
                    caller,
                    *local_id,
                    move_hints,
                    execution,
                )?;
                let callee_param_ty = callee.signature.and_then(|sig_id| match type_table.get(sig_id) {
                    Some(LoweredType::Routine(sig)) => sig.params.get(index).copied(),
                    _ => None,
                });
                if matches!(
                    callee_param_ty.and_then(|t| type_table.get(t)),
                    Some(LoweredType::Pointer { raw: true, .. })
                ) {
                    let actual_ty = caller
                        .locals
                        .get(*local_id)
                        .and_then(|l| l.type_id)
                        .and_then(|t| type_table.get(t));
                    return match actual_ty {
                        Some(LoweredType::Borrowed { inner, mutable }) => match type_table.get(*inner) {
                            Some(LoweredType::Vector { .. }) => Ok(if *mutable {
                                format!("({value}).as_mut_slice().as_mut_ptr() as *mut core::ffi::c_void")
                            } else {
                                format!("({value}).as_slice().as_ptr() as *mut core::ffi::c_void")
                            }),
                            Some(LoweredType::Array { .. }) => Ok(if *mutable {
                                format!("({value}).as_mut_ptr() as *mut core::ffi::c_void")
                            } else {
                                format!("({value}).as_ptr() as *mut core::ffi::c_void")
                            }),
                            _ => Ok(if *mutable {
                                format!("(({value}) as *mut _) as *mut core::ffi::c_void")
                            } else {
                                format!("(({value}) as *const _) as *mut core::ffi::c_void")
                            }),
                        },
                        Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Int(_))) => {
                            Ok(format!("({value} as usize) as *mut core::ffi::c_void"))
                        }
                        _ => Ok(value),
                    };
                }
                Ok(value)
            }
        })
        .collect::<BackendResult<Vec<_>>>()
        .map(|args| args.join(", "))
}

fn resolve_place_field_type(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    field: &str,
    what: &str,
) -> BackendResult<LoweredTypeId> {
    let mut cur = type_id;
    loop {
        match type_table.get(cur) {
            Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) => {
                cur = *inner;
            }
            Some(LoweredType::Record { fields, .. }) => {
                return fields.get(field).copied().ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("{what} names unknown field '{field}'"),
                    )
                });
            }
            Some(LoweredType::ForeignRecord { fields, .. }) => {
                return fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, ty)| *ty)
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("{what} names unknown foreign field '{field}'"),
                        )
                    });
            }
            Some(LoweredType::Named {
                package, symbol, ..
            }) => {
                let decl = workspace
                    .and_then(|ws| ws.package(package))
                    .and_then(|pkg| pkg.type_decls.get(symbol))
                    .ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("{what} lost named declaration for field '{field}'"),
                        )
                    })?;
                match &decl.kind {
                    fol_lower::LoweredTypeDeclKind::Record { fields } => {
                        return fields
                            .iter()
                            .find(|entry| entry.name == field)
                            .map(|entry| entry.type_id)
                            .ok_or_else(|| {
                                BackendError::new(
                                    BackendErrorKind::InvalidInput,
                                    format!("{what} names unknown field '{field}'"),
                                )
                            });
                    }
                    fol_lower::LoweredTypeDeclKind::Alias { target_type } => {
                        cur = *target_type;
                    }
                    _ => {
                        return Err(BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!("{what} through '.{field}' requires a record"),
                        ))
                    }
                }
            }
            _ => {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("{what} through '.{field}' requires a record"),
                ))
            }
        }
    }
}

/// Resolve an arbitrary field/index projection chain into a single Rust `&` or
/// `&mut` expression so all place operations stay single-statement.
#[allow(clippy::too_many_arguments)]
fn render_place_reference(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    package_identity: &PackageIdentity,
    routine: &LoweredRoutine,
    base_id: fol_lower::LoweredLocalId,
    path: &[fol_lower::LoweredPlaceProj],
    mutable: bool,
    proven_safe: bool,
    what: &str,
) -> BackendResult<(LoweredTypeId, String)> {
    let base_name = if routine.mutex_params.contains(&base_id) {
        let accessor = if mutable { "as_mut" } else { "as_ref" };
        format!(
            "(*{}.{accessor}().expect(\"mutex {what} requires .lock()\"))",
            render_mutex_guard_name(base_id)
        )
    } else {
        render_borrow_or_local_name(type_table, package_identity, routine, base_id)?
    };
    let base_type = routine
        .locals
        .get(base_id)
        .and_then(|local| local.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("{what} base does not retain a lowered type"),
            )
        })?;
    let (mut cur_type, mut cur_ref, remaining_path) = if let (
        Some((slice_var, slice_is_mut)),
        Some((fol_lower::LoweredPlaceProj::Index(first_idx), rest)),
    ) =
        (super::hoisted_slice_for(base_id), path.split_first())
    {
        if !mutable || slice_is_mut {
            let mut inner_ty = base_type;
            while let Some(LoweredType::Borrowed { inner, .. } | LoweredType::Owned { inner }) =
                type_table.get(inner_ty)
            {
                inner_ty = *inner;
            }
            if let Some(
                LoweredType::Vector { element_type } | LoweredType::Sequence { element_type },
            ) = type_table.get(inner_ty)
            {
                let idx_name = render_local_name(package_identity, routine, *first_idx)?;
                let indexed_ref = if proven_safe {
                    let helper = if mutable {
                        "rt::slice_get_mut_unchecked"
                    } else {
                        "rt::slice_get_ref_unchecked"
                    };
                    format!("unsafe {{ {helper}({slice_var}, {idx_name}) }}")
                } else {
                    let helper = if mutable {
                        "rt::slice_get_mut"
                    } else {
                        "rt::slice_get_ref"
                    };
                    format!("{helper}({slice_var}, {idx_name})")
                };
                let (next_type, next_ref) = if matches!(
                    type_table.get(*element_type),
                    Some(LoweredType::Owned { .. } | LoweredType::Borrowed { .. })
                ) {
                    let place = format!("(*({indexed_ref}))");
                    if mutable {
                        mutable_storage_reference(type_table, *element_type, &place)?
                    } else {
                        observed_storage_reference(type_table, *element_type, &place)
                    }
                } else {
                    (*element_type, indexed_ref)
                };
                (next_type, next_ref, rest)
            } else {
                let (ct, cr) = if mutable {
                    mutable_storage_reference(type_table, base_type, &base_name)?
                } else {
                    observed_storage_reference(type_table, base_type, &base_name)
                };
                (ct, cr, path)
            }
        } else {
            let (ct, cr) = if mutable {
                mutable_storage_reference(type_table, base_type, &base_name)?
            } else {
                observed_storage_reference(type_table, base_type, &base_name)
            };
            (ct, cr, path)
        }
    } else {
        let (ct, cr) = if mutable {
            mutable_storage_reference(type_table, base_type, &base_name)?
        } else {
            observed_storage_reference(type_table, base_type, &base_name)
        };
        (ct, cr, path)
    };
    for step in remaining_path {
        match step {
            fol_lower::LoweredPlaceProj::Field(field) => {
                let field_type =
                    resolve_place_field_type(workspace, type_table, cur_type, field, what)?;
                let place = format!("({cur_ref}).{}", crate::escape_rust_field_ident(field));
                let (next_type, next_ref) = if mutable {
                    mutable_storage_reference(type_table, field_type, &place)?
                } else {
                    observed_storage_reference(type_table, field_type, &place)
                };
                cur_type = next_type;
                cur_ref = next_ref;
            }
            fol_lower::LoweredPlaceProj::Index(index_local) => {
                let index_name = render_local_name(package_identity, routine, *index_local)?;
                let mut container_ty = cur_type;
                while let Some(LoweredType::Named {
                    package, symbol, ..
                }) = type_table.get(container_ty)
                {
                    if let Some(fol_lower::LoweredTypeDeclKind::Alias { target_type }) = workspace
                        .and_then(|ws| ws.package(package))
                        .and_then(|pkg| pkg.type_decls.get(symbol))
                        .map(|d| &d.kind)
                    {
                        container_ty = *target_type;
                    } else {
                        break;
                    }
                }
                let (elem_type, indexed_ref) = match type_table.get(container_ty) {
                    Some(LoweredType::Vector { element_type }) => {
                        let expr = if proven_safe {
                            let helper = if mutable {
                                "rt::vec_get_mut_unchecked"
                            } else {
                                "rt::vec_get_ref_unchecked"
                            };
                            format!("unsafe {{ {helper}({cur_ref}, {index_name}) }}")
                        } else {
                            let helper = if mutable {
                                "rt::vec_get_mut"
                            } else {
                                "rt::vec_get_ref"
                            };
                            format!("{helper}({cur_ref}, {index_name})")
                        };
                        (*element_type, expr)
                    }
                    Some(LoweredType::Array { element_type, .. }) => {
                        let expr = if proven_safe {
                            let helper = if mutable {
                                "rt::arr_get_mut_unchecked"
                            } else {
                                "rt::arr_get_ref_unchecked"
                            };
                            format!("unsafe {{ {helper}({cur_ref}, {index_name}) }}")
                        } else {
                            let helper = if mutable {
                                "rt::arr_get_mut"
                            } else {
                                "rt::arr_get_ref"
                            };
                            format!("{helper}({cur_ref}, {index_name})")
                        };
                        (*element_type, expr)
                    }
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!(
                                "{what} index projection expected vector or array, found {other:?}"
                            ),
                        ))
                    }
                };
                let (next_type, next_ref) = if matches!(
                    type_table.get(elem_type),
                    Some(LoweredType::Owned { .. } | LoweredType::Borrowed { .. })
                ) {
                    let place = format!("(*({indexed_ref}))");
                    if mutable {
                        mutable_storage_reference(type_table, elem_type, &place)?
                    } else {
                        observed_storage_reference(type_table, elem_type, &place)
                    }
                } else {
                    (elem_type, indexed_ref)
                };
                cur_type = next_type;
                cur_ref = next_ref;
            }
        }
    }
    Ok((cur_type, cur_ref))
}

pub fn render_core_instruction_in_workspace(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> BackendResult<String> {
    render_core_instruction_for_execution(
        workspace,
        package_identity,
        type_table,
        routine,
        instruction,
        TargetExecution::Hosted,
    )
}

pub(crate) fn render_core_instruction_for_execution(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
    execution: TargetExecution,
) -> BackendResult<String> {
    render_core_instruction_for_execution_with_cache(
        workspace,
        package_identity,
        type_table,
        routine,
        instruction,
        execution,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_core_instruction_for_execution_with_cache(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
    execution: TargetExecution,
    move_hints: Option<&std::collections::BTreeMap<LoweredLocalId, LastUseMoveKind>>,
    mut type_cache: Option<&mut crate::types::TypeRenderCache>,
) -> BackendResult<String> {
    let mem = match execution {
        TargetExecution::Hosted => "std::mem",
        TargetExecution::Freestanding | TargetExecution::BrowserWasm => "core::mem",
    };
    let transfer = |local_id: LoweredLocalId| {
        render_transfer_expr_with_moves(
            workspace,
            type_table,
            package_identity,
            routine,
            local_id,
            move_hints,
            execution,
        )
    };
    match &instruction.kind {
        LoweredInstrKind::ConstraintCall { method, .. } => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!(
                "constraint call '{method}' reached backend emission without being monomorphized"
            ),
        )),
        LoweredInstrKind::Const(operand) => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            Ok(format!("{result} = {};", render_operand(operand)?))
        }
        LoweredInstrKind::CloneLocal { local } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let source = render_local_name(package_identity, routine, *local)?;
            Ok(format!("{result} = {source}.clone();"))
        }
        LoweredInstrKind::LoadLocal { local } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let source_name = render_local_name(package_identity, routine, *local)?;
            let source_is_mutex = routine.mutex_params.contains(local);
            // A guard binding reads the protected value out of the held guard,
            // never out of the `FolMutex` handle. The result slot of a handle
            // forward carries the `mux[T]` marking; a guard read does not.
            if source_is_mutex
                && instruction
                    .result
                    .is_some_and(|result| !routine.mutex_params.contains(&result))
            {
                let guard = render_mutex_guard_name(*local);
                return Ok(format!(
                    "{result} = (**{guard}.as_ref().expect(\"mutex guard read requires .lock()\")).clone();"
                ));
            }
            let source_moves = !source_is_mutex
                && routine
                    .locals
                    .get(*local)
                    .and_then(|local| local.type_id)
                    .is_some_and(|type_id| type_table.moves_on_transfer(type_id));
            // Generated control flow is a Rust dispatch loop. Leaving a named
            // move-only slot uninitialized after a semantic move prevents
            // rustc from proving later FOL reinitialization across blocks.
            // Replace it with its backend-only default sentinel; typecheck is
            // still the authority that forbids reading a moved slot.
            let source = if source_moves {
                format!("{mem}::take(&mut {source_name})")
            } else {
                // A `[mux]` parameter's lowered type describes the protected
                // value, while the rendered local is an `Arc`-backed
                // `FolMutex<T>` handle. Even when `T` is move-only, forwarding
                // the handle must preserve the same mutex identity rather than
                // moving it out and replacing the caller's binding with a new
                // default mutex.
                if source_is_mutex {
                    format!("{source_name}.clone()")
                } else {
                    transfer(*local)?
                }
            };
            let result_id = instruction.result.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "load instruction missing result local",
                )
            })?;
            Ok(render_result_assignment(
                type_table, routine, result_id, &result, &source,
            ))
        }
        LoweredInstrKind::StoreLocal { local, value } => {
            let target = render_local_name(package_identity, routine, *local)?;
            let target_is_mut_borrow = routine
                .locals
                .get(*local)
                .and_then(|binding| binding.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { mutable: true, .. }));
            let value_is_borrow = routine
                .locals
                .get(*value)
                .and_then(|binding| binding.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }));
            let wrap_mutex =
                routine.mutex_params.contains(local) && !routine.mutex_params.contains(value);
            let value = if execution == TargetExecution::Freestanding
                && handle_passing(type_table, routine, *value) == Some(HandlePassing::Owned)
            {
                format!(
                    "core::mem::take(&mut {})",
                    render_local_name(package_identity, routine, *value)?
                )
            } else {
                transfer(*value)?
            };
            if target_is_mut_borrow && !value_is_borrow {
                let target_ref =
                    render_borrow_or_local_name(type_table, package_identity, routine, *local)?;
                Ok(format!("*{target_ref} = {value};"))
            } else if wrap_mutex {
                Ok(format!("{target}.replace_value({value});"))
            } else {
                Ok(render_result_assignment(
                    type_table, routine, *local, &target, &value,
                ))
            }
        }
        LoweredInstrKind::DropLocal { local } => {
            let name = render_local_name(package_identity, routine, *local)?;
            if is_optional_borrow_slot(type_table, routine, *local) {
                return Ok(format!("{name} = None;"));
            }
            let type_id = routine
                .locals
                .get(*local)
                .and_then(|binding| binding.type_id);
            let kind = type_id.and_then(|type_id| type_table.get(type_id));
            let moves = type_id.is_some_and(|type_id| type_table.moves_on_transfer(type_id));
            if moves
                || matches!(
                    kind,
                    Some(
                        fol_lower::LoweredType::Channel { .. }
                            | fol_lower::LoweredType::ChannelSender { .. }
                            | fol_lower::LoweredType::ChannelReceiver { .. }
                    )
                )
            {
                Ok(format!("drop({mem}::take(&mut {name}));"))
            } else {
                Ok(format!("drop({name});"))
            }
        }
        LoweredInstrKind::StoreField {
            base,
            path,
            field,
            value,
        } => {
            let base_id = *base;
            let value = transfer(*value)?;
            let field = crate::escape_rust_field_ident(field);
            if path.is_empty() {
                let base =
                    render_borrow_or_local_name(type_table, package_identity, routine, base_id)?;
                if routine.mutex_params.contains(&base_id) {
                    let guard = render_mutex_guard_name(base_id);
                    Ok(format!(
                        "{guard}.as_mut().expect(\"mutex field assignment requires .lock()\").{field} = {value};"
                    ))
                } else {
                    Ok(format!("{base}.{field} = {value};"))
                }
            } else {
                let (_, parent_ref) = render_place_reference(
                    workspace,
                    type_table,
                    package_identity,
                    routine,
                    base_id,
                    path,
                    true,
                    routine.proven_safe_instrs.contains(&instruction.id),
                    "field assignment",
                )?;
                Ok(format!("({parent_ref}).{field} = {value};"))
            }
        }
        LoweredInstrKind::LoadGlobal { global } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (global_identity, global_decl) = resolve_global_decl(workspace, *global)?;
            let expr = match execution {
                TargetExecution::Hosted => {
                    render_global_load(workspace, type_table, global_identity, global_decl)?
                }
                TargetExecution::Freestanding | TargetExecution::BrowserWasm => {
                    render_global_path(workspace, global_identity, global_decl)?
                }
            };
            Ok(format!("{result} = {expr};"))
        }
        LoweredInstrKind::StoreGlobal { global, value } => {
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "mutable globals are not supported on portable targets",
                ));
            }
            let (global_identity, global_decl) = resolve_global_decl(workspace, *global)?;
            validate_global_storage_type(type_table, global_decl.type_id)?;
            let value = transfer(*value)?;
            if !global_decl.mutable {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    format!(
                        "store emission is not implemented for immutable global '{}'",
                        global_decl.name
                    ),
                ));
            }
            let global_path = format!(
                "{}::{}",
                render_namespace_module_path(
                    workspace,
                    global_identity,
                    global_decl.source_unit_id
                )?,
                crate::mangle_global_name(global_identity, *global, &global_decl.name)
            );
            let init_expr =
                super::helpers::render_global_init_expr(workspace, type_table, global_decl)?;
            Ok(format!(
                "*{global_path}.get_or_init(|| std::sync::Mutex::new({init_expr})).lock().unwrap_or_else(|e| e.into_inner()) = {value};",
            ))
        }
        LoweredInstrKind::Call {
            callee,
            args,
            error_type: None,
        } => {
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let rendered_args = render_call_arguments(
                workspace,
                type_table,
                package_identity,
                routine,
                callee_decl,
                args,
                move_hints,
                execution,
            )?;
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            match instruction.result {
                Some(result_id) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    let call = format!("{callee_name}({rendered_args})");
                    Ok(render_result_assignment(
                        type_table, routine, result_id, &result, &call,
                    ))
                }
                None => Ok(format!("{callee_name}({rendered_args});")),
            }
        }
        LoweredInstrKind::Call {
            callee,
            args,
            error_type: Some(_),
        } => {
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let rendered_args = render_call_arguments(
                workspace,
                type_table,
                package_identity,
                routine,
                callee_decl,
                args,
                move_hints,
                execution,
            )?;
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            match instruction.result {
                Some(result_id) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    let call = format!("{callee_name}({rendered_args})");
                    Ok(render_result_assignment(
                        type_table, routine, result_id, &result, &call,
                    ))
                }
                None => Ok(format!("{callee_name}({rendered_args});")),
            }
        }
        LoweredInstrKind::ForeignCall(fc) => {
            let fol_lower::LoweredForeignCall {
                alias,
                adapter,
                symbol,
                args,
                error_type,
                callbacks,
                buffer_args,
                string_args,
            } = fc.as_ref();
            let fol_lower::ForeignCallbacks {
                callback_args,
                callback_context,
                callback_context_last,
                callback_keeper_record,
                callback_kept_by,
                callback_kept_by_return,
                callback_table_kept,
                releases_kept,
                written_arg,
                callback_keeper_context,
                callback_context_setter,
                raw_bytes_args,
                string_list_args,
            } = callbacks.as_ref();
            // The callee is a FOL-generated safe adapter, not the raw provider
            // symbol. Section 4.13 keeps validation, the error convention, and
            // the capability check inside that adapter, so the emitted call
            // looks exactly like an ordinary one from here.
            // A handle crosses into the adapter as a bare address. Which
            // conversion applies is read off the local's own lowered type:
            // an owned handle gives the address up (`into_raw` takes `self`,
            // so the FOL value cannot be used again), and a loan only lends it.
            let mut rendered_args = args
                .iter()
                .enumerate()
                .map(|(position, arg)| {
                    let rendered =
                        render_local_list(type_table, package_identity, routine, &[*arg])?;
                    // A callback argument is not passed as a value at all: C
                    // takes a bare function pointer, so the closure stays in
                    // this frame and the provider receives a trampoline plus
                    // the closure's address.
                    if let Some(index) = callback_args.iter().position(|arg| *arg == position) {
                        return Ok(format!("Some(__fol_trampoline_{index})"));
                    }
                    // Text a C routine reads as a NUL-terminated string.
                    // FOL's strings do not carry a NUL, so one is built here
                    // and named; the binding below keeps it alive for the
                    // whole call, and the provider gets an address into it.
                    if string_args.contains(&position) {
                        return Ok(format!("__fol_cstr_{position}.as_ptr()"));
                    }
                    if let Some((_, counted)) =
                        string_list_args.iter().find(|(pos, _)| *pos == position)
                    {
                        if *counted {
                            return Ok(format!(
                                "__fol_cstr_ptrs_{position}.as_ptr(), \
                                 rt::require_buffer_length(__fol_cstrs_{position}.len(), {symbol:?})"
                            ));
                        }
                        return Ok(format!("__fol_cstr_ptrs_{position}.as_ptr()"));
                    }
                    if raw_bytes_args.contains(&position) {
                        let base = rendered
                            .trim_end_matches(".clone()")
                            .trim_start_matches("&mut *")
                            .trim_start_matches("&*")
                            .to_string();
                        let mutable = buffer_is_mutable(type_table, routine, *arg);
                        let record_cast = buffer_record_element(type_table, routine, *arg).map(
                            |(rec_alias, rec_name)| {
                                let raw = format!(
                                    "{}::{}::{}",
                                    crate::mangle::FOREIGN_ADAPTER_CRATE,
                                    crate::mangle::foreign_adapter_module_name(&rec_alias),
                                    fol_abi::record_layout_alias(&rec_name),
                                );
                                if mutable {
                                    format!(" as *mut {raw}")
                                } else {
                                    format!(" as *const {raw}")
                                }
                            },
                        ).unwrap_or_default();
                        if mutable {
                            return Ok(format!(
                                "{{ let __s = {base}.as_mut_slice(); if __s.is_empty() {{ core::ptr::null_mut() }} else {{ __s.as_mut_ptr(){record_cast} }} }}"
                            ));
                        }
                        return Ok(format!(
                            "{{ let __s = {base}.as_slice(); if __s.is_empty() {{ core::ptr::null() }} else {{ __s.as_ptr(){record_cast} }} }}"
                        ));
                    }
                    // A paired buffer is one FOL value and two C arguments.
                    // The length is derived from the value rather than passed
                    // beside it, which is the point of the pairing: there is no
                    // second number a caller could get wrong. `as _` takes the
                    // provider's own width from the adapter's signature.
                    if buffer_args.contains(&position)
                        && buffer_holds_handles(type_table, routine, *arg)
                    {
                        return Ok(format!(
                            "__fol_handles_{position}.as_ptr(), \
                             rt::require_buffer_length(__fol_handles_{position}.len(), {symbol:?})"
                        ));
                    }
                    if buffer_args.contains(&position) {
                        // The loan's own rendering is peeled off first. A
                        // mutable loan arrives as `&mut *local`, and taking a
                        // slice of that would be dereferencing the length.
                        let base = rendered
                            .trim_end_matches(".clone()")
                            .trim_start_matches("&mut *")
                            .trim_start_matches("&*")
                            .to_string();
                        let mutable = buffer_is_mutable(type_table, routine, *arg);
                        let slice = match mutable {
                            true => format!("{base}.as_mut_slice()"),
                            false => format!("{base}.as_slice()"),
                        };
                        let record_cast = buffer_record_element(type_table, routine, *arg)
                            .map(|(rec_alias, rec_name)| {
                                let raw = format!(
                                    "{}::{}::{}",
                                    crate::mangle::FOREIGN_ADAPTER_CRATE,
                                    crate::mangle::foreign_adapter_module_name(&rec_alias),
                                    fol_abi::record_layout_alias(&rec_name),
                                );
                                if mutable {
                                    format!(" as *mut {raw}")
                                } else {
                                    format!(" as *const {raw}")
                                }
                            })
                            .unwrap_or_default();
                        let address = match mutable {
                            true => format!("{slice}.as_mut_ptr(){record_cast}"),
                            false => format!("{slice}.as_ptr(){record_cast}"),
                        };
                        // Checked, not cast. The provider's own width decides
                        // what fits, and `as _` on a length that does not
                        // wraps silently -- which for a signed `int` length is
                        // a negative count handed to C.
                        return Ok(format!(
                            "{address}, rt::require_buffer_length({slice}.len(), {symbol:?})"
                        ));
                    }
                    // A record is passed by address. FOL's struct for it is
                    // `repr(C)` in declaration order and pinned to GERC's
                    // offsets field by field, so the address of FOL's own
                    // value is an address of the provider's struct: nothing is
                    // copied, rebuilt, or flattened. A borrowed local already
                    // is that address; an owned one has it taken here.
                    let local_type = routine
                        .locals
                        .get(*arg)
                        .and_then(|local| local.type_id)
                        .and_then(|type_id| type_table.get(type_id));
                    // A mutable loan is an out-parameter the provider writes
                    // through, so its address is a `*mut`; a shared loan or an
                    // owned value is read-only to the provider and a `*const`.
                    let (record, borrowed, mutable) = match local_type {
                        Some(fol_lower::LoweredType::ForeignRecord { alias, name, .. }) => {
                            (Some((alias, name)), false, false)
                        }
                        Some(fol_lower::LoweredType::Borrowed { inner, mutable }) => {
                            match type_table.get(*inner) {
                                Some(fol_lower::LoweredType::ForeignRecord {
                                    alias, name, ..
                                }) => (Some((alias, name)), true, *mutable),
                                _ => (None, false, false),
                            }
                        }
                        _ => (None, false, false),
                    };
                    if let Some((alias, name)) = record {
                        let local = render_borrow_or_local_name(
                            type_table,
                            package_identity,
                            routine,
                            *arg,
                        )?;
                        let raw = format!(
                            "{}::{}::{}",
                            crate::mangle::FOREIGN_ADAPTER_CRATE,
                            crate::mangle::foreign_adapter_module_name(alias),
                            fol_abi::record_layout_alias(name),
                        );
                        if mutable {
                            let address = if borrowed {
                                local
                            } else {
                                format!("&mut {local}")
                            };
                            return Ok(format!("({address}) as *mut _ as *mut {raw}"));
                        }
                        let address = if borrowed { local } else { format!("&{local}") };
                        return Ok(format!("({address}) as *const _ as *const {raw}"));
                    }
                    Ok(match handle_passing(type_table, routine, *arg) {
                        Some(HandlePassing::Owned) => format!("{rendered}.into_raw()"),
                        Some(HandlePassing::Borrowed) => format!("{rendered}.as_raw()"),
                        None => rendered,
                    })
                })
                .collect::<BackendResult<Vec<_>>>()?;

            if execution == TargetExecution::Freestanding && !callback_args.is_empty() {
                let kept = portable::retained_context(callbacks);
                if (!kept && !portable::scoped_context(callbacks))
                    || !buffer_args.is_empty()
                    || !string_args.is_empty()
                    || !raw_bytes_args.is_empty()
                    || !string_list_args.is_empty()
                    || written_arg.is_some()
                    || (kept && error_type.is_some())
                {
                    return Err(portable::unsupported(
                        "requires one explicit context and an infallible registration when retained",
                    ));
                }
                let mut consumed = String::new();
                for (position, arg) in args.iter().enumerate() {
                    if callback_args.contains(&position)
                        || handle_passing(type_table, routine, *arg) != Some(HandlePassing::Owned)
                    {
                        continue;
                    }
                    let local_name = render_local_name(package_identity, routine, *arg)?;
                    consumed.push_str(&format!(
                        "let __fol_raw_{position} = core::mem::take(&mut {local_name}).into_raw();\n"
                    ));
                    rendered_args[position] = format!("__fol_raw_{position}");
                }
                let value = args
                    .get(callback_args[0])
                    .ok_or_else(|| portable::unsupported("argument is missing"))?;
                let Some(LoweredType::Routine(signature)) = routine
                    .locals
                    .get(*value)
                    .and_then(|local| local.type_id)
                    .and_then(|id| type_table.get(id))
                else {
                    return Err(portable::unsupported("argument has no routine signature"));
                };
                let carrier = portable::inline_type(workspace, type_table, signature)?;
                let cb_args = (0..signature.params.len())
                    .map(|index| format!("__a{index}"))
                    .collect::<Vec<_>>();
                let mut abi_args = cb_args
                    .iter()
                    .zip(&signature.params)
                    .map(|(name, id)| {
                        extern_signature_type(type_table, *id).map(|ty| format!("{name}: {ty}"))
                    })
                    .collect::<BackendResult<Vec<_>>>()?;
                let index = if *callback_context_last {
                    abi_args.len()
                } else {
                    0
                };
                abi_args.insert(index, "__context: *mut core::ffi::c_void".into());
                let out = signature
                    .return_type
                    .map(|id| extern_signature_type(type_table, id))
                    .transpose()?
                    .unwrap_or_else(|| "()".into());
                let value = render_local_name(package_identity, routine, *value)?;
                rendered_args.push("__lease.context()".into());
                let module = crate::mangle::foreign_adapter_module_name(alias);
                let adapter = crate::mangle::escape_rust_field_ident(adapter);
                let adopts_handle = instruction.result.is_some_and(|result_id| {
                    matches!(
                        handle_passing(type_table, routine, result_id),
                        Some(HandlePassing::Owned)
                    )
                });
                let adopts_optional_handle = instruction
                    .result
                    .and_then(|result_id| routine.locals.get(result_id))
                    .and_then(|local| local.type_id)
                    .and_then(|type_id| type_table.get(type_id))
                    .is_some_and(|ty| match ty {
                        fol_lower::LoweredType::Optional { inner } => matches!(
                            type_table.get(*inner),
                            Some(fol_lower::LoweredType::ForeignHandle { .. })
                        ),
                        _ => false,
                    });
                let adopt_portable = |inner: &str| {
                    format!(
                        "{{ let __fol_handle = rt::FolHandle::from_raw({inner}); \
                         if __fol_handle.is_null() {{ rt::handle_produced_null(\"{symbol}\"); }} \
                         __fol_handle }}"
                    )
                };
                let adopt_optional_portable = |inner: &str| {
                    format!(
                        "{{ let __fol_ptr = {inner}; \
                         if __fol_ptr.is_null() {{ rt::FolOption::nil() }} \
                         else {{ rt::FolOption::some(rt::FolHandle::from_raw(__fol_ptr)) }} }}"
                    )
                };
                let raw_call = format!(
                    "{}::{module}::{adapter}({})",
                    crate::mangle::FOREIGN_ADAPTER_CRATE,
                    rendered_args.join(", ")
                );
                let call = if error_type.is_some() {
                    let ok_val = if adopts_handle {
                        adopt_portable("value")
                    } else if adopts_optional_handle {
                        adopt_optional_portable("value")
                    } else {
                        "value".to_string()
                    };
                    format!("match {raw_call} {{ Ok(value) => rt::FolRecover::Ok({ok_val}), Err(error) => rt::FolRecover::Err(error) }}")
                } else if adopts_handle {
                    adopt_portable(&raw_call)
                } else if adopts_optional_handle {
                    adopt_optional_portable(&raw_call)
                } else {
                    raw_call
                };
                let assignment = if instruction.result.is_some() {
                    format!(
                        "{} = ",
                        rendered_result_local(package_identity, routine, instruction)?
                    )
                } else {
                    String::new()
                };
                let (preflight, release) = if kept {
                    let keeper = args
                        .get(callback_kept_by.expect("retained keeper"))
                        .copied()
                        .ok_or_else(|| portable::unsupported("keeper argument is missing"))?;
                    if handle_passing(type_table, routine, keeper) != Some(HandlePassing::Borrowed)
                    {
                        return Err(portable::unsupported(
                            "requires a borrowed opaque handle as keeper",
                        ));
                    }
                    let keeper =
                        render_borrow_or_local_name(type_table, package_identity, routine, keeper)?;
                    (
                        format!("{keeper}.assert_callback_slot();"),
                        format!("{keeper}.retain_callback(__lease);"),
                    )
                } else {
                    (
                        String::new(),
                        "__lease.try_revoke().expect(\"portable callback still active\");".into(),
                    )
                };
                return Ok(format!(
                    "{assignment}{{\n\
                         static __CALLBACKS: rt::CallbackRegistry<{carrier}, 4> = rt::CallbackRegistry::new();\n\
                         unsafe extern \"C\" fn __fol_trampoline_0({params}) -> {out} {{\n\
                             __CALLBACKS.try_dispatch(__context, |routine| routine.call({forwarded})).expect(\"invalid portable callback context\")\n\
                         }}\n\
                         {consumed}{preflight}\n\
                         let mut __lease = __CALLBACKS.try_register({value}).expect(\"portable callback registration failed\");\n\
                         let __value = {call};\n\
                         {release}\n\
                         __value\n\
                     }};",
                    params = abi_args.join(", "),
                    forwarded = portable::tuple(&cb_args),
                ));
            }
            if execution.is_portable()
                && (!callback_args.is_empty()
                    || !string_args.is_empty()
                    || !string_list_args.is_empty()
                    || !buffer_args.is_empty()
                    || !raw_bytes_args.is_empty()
                    || written_arg.is_some())
            {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "hosted foreign string/buffer/callback marshaling is not supported on portable targets",
                ));
            }

            // The context follows every declared argument, matching the adapter,
            // which appends it for the same reason: FOL owns that slot.
            let mut trampoline = String::new();
            let mut installed_closures = Vec::new();
            let mut kept_install = String::new();
            // Several callbacks share the one context: each gets its own
            // trampoline, slot, and site, and the context is pushed once.
            for (index, position) in callback_args.iter().enumerate() {
                let closure =
                    render_local_list(type_table, package_identity, routine, &[args[*position]])?;
                let closure_local = closure.trim_end_matches(".clone()").to_string();
                // A trampoline takes a context when the provider hands one back,
                // whether FOL passed it here or installed it through the keeper's
                // own setter.
                // A caller-owned record keeper arrives the same way: as the
                // callback's first argument, a pointer to the provider's own
                // record, which is also the key the closure was kept under.
                let has_context = *callback_context
                    || callback_context_setter.is_some()
                    || callback_keeper_record.is_some();
                let context_type = match callback_keeper_record {
                    Some(record) => format!(
                        "*mut {}::{}::{}",
                        crate::mangle::FOREIGN_ADAPTER_CRATE,
                        crate::mangle::foreign_adapter_module_name(alias),
                        fol_abi::record_layout_alias(record),
                    ),
                    None => "*mut core::ffi::c_void".to_string(),
                };
                let kept = callback_kept_by.is_some() || *callback_kept_by_return;
                trampoline.push_str(&render_callback_trampoline(
                    type_table,
                    routine,
                    args[*position],
                    symbol,
                    index,
                    has_context,
                    &context_type,
                    *callback_context_last,
                    kept,
                    // Through the setter the keeper reaches the trampoline as its
                    // context, not as a visible argument.
                    *callback_keeper_context
                        && callback_context_setter.is_none()
                        && callback_keeper_record.is_none(),
                )?);
                if *callback_kept_by_return {
                    if index == 0 {
                        kept_install
                            .push_str("    let __fol_ret_ctx = rt::callback_alloc_context();\n");
                    }
                    kept_install.push_str(&format!(
                        "    static __FOL_SITE_{index}: u8 = 0;\n\
                         \x20   rt::callback_keep_at(__fol_ret_ctx, (&__FOL_SITE_{index} as *const u8) as usize, \
                         {closure_local}.clone());\n"
                    ));
                } else if let Some(keeper) = *callback_kept_by {
                    // Moved into storage keyed by the keeper and this site,
                    // which is how the trampoline finds it from any later
                    // call on that handle. The keeper is already rendered as
                    // its raw address above, and that address is what the
                    // provider is handed as the context, when it takes one.
                    let keeper = rendered_args[keeper].clone();
                    kept_install.push_str(&format!(
                        "    static __FOL_SITE_{index}: u8 = 0;\n\
                         \x20   rt::callback_keep_at(({keeper}).cast(), (&__FOL_SITE_{index} as *const u8) as usize, \
                         {closure_local}.clone());\n"
                    ));
                } else {
                    installed_closures.push(closure_local);
                }
            }
            if *callback_kept_by_return {
                if *callback_context {
                    rendered_args.push("__fol_ret_ctx".to_string());
                }
            } else if let Some(keeper) = *callback_kept_by {
                let keeper = rendered_args[keeper].clone();
                if let Some(setter) = callback_context_setter {
                    // The keeper's user data is FOL's: the keeper's own
                    // address goes there, and every kept callback on that
                    // handle is found through it.
                    kept_install.push_str(&format!(
                        "    {}::{}::{setter}({keeper}, {keeper});\n",
                        crate::mangle::FOREIGN_ADAPTER_CRATE,
                        crate::mangle::foreign_adapter_module_name(alias),
                    ));
                } else if *callback_context {
                    rendered_args.push(keeper);
                }
            } else if let Some(first) = installed_closures.first() {
                if *callback_context {
                    // Still a closure's address, so a provider that logs or
                    // compares its context sees something meaningful. It is
                    // never dereferenced: the trampolines read their slots.
                    rendered_args.push(format!("(&{first}) as *const _ as *mut core::ffi::c_void"));
                }
            }
            if *callback_table_kept {
                kept_install.push_str(
                    "    let mut __fol_table_slot: (*mut core::ffi::c_void, unsafe fn(*mut core::ffi::c_void)) = (core::ptr::null_mut(), rt::callback_noop_drop);\n",
                );
                rendered_args.push("&mut __fol_table_slot".to_string());
            }
            // A consumed handle is the release of everything it kept. Its
            // address is taken before the call and the kept closures dropped
            // after, so a destroy that calls back one last time still finds
            // them.
            let mut released = String::new();
            let mut consumed = String::new();
            for (position, arg) in args.iter().enumerate() {
                if callback_args.contains(&position)
                    || handle_passing(type_table, routine, *arg) != Some(HandlePassing::Owned)
                {
                    continue;
                }
                let owner = if execution == TargetExecution::Freestanding {
                    format!(
                        "core::mem::take(&mut {})",
                        render_local_name(package_identity, routine, *arg)?
                    )
                } else {
                    render_local_list(type_table, package_identity, routine, &[*arg])?
                };
                consumed.push_str(&format!(
                    "    let __fol_raw_{position} = {owner}.into_raw();\n"
                ));
                rendered_args[position] = format!("__fol_raw_{position}");
                if execution == TargetExecution::Hosted {
                    released.push_str(&format!(
                        "    rt::callback_release_kept(__fol_raw_{position});\n"
                    ));
                }
            }
            if *callback_table_kept {
                if let Some(keeper) = *callback_kept_by {
                    let keeper_expr = rendered_args[keeper].clone();
                    released.push_str(&format!(
                        "    unsafe {{ rt::callback_keep_table(({keeper_expr}).cast(), __fol_table_slot.0, __fol_table_slot.1); }}\n"
                    ));
                }
            }
            // A record the caller owns has no destroy to release what it keeps;
            // the overlay names the routine after which the provider no longer
            // fires it, and the record's address is released the same way.
            if let Some(position) = *releases_kept {
                consumed.push_str(&format!(
                    "    let __fol_kept_{position} = ({}).cast::<core::ffi::c_void>();\n",
                    rendered_args[position]
                ));
                released.push_str(&format!(
                    "    rt::callback_release_kept(__fol_kept_{position});\n"
                ));
            }
            // A written buffer: the adapter reports how many elements the
            // provider wrote -- checked against the vector it was handed -- and
            // the vector is shortened to exactly those.
            if let Some(position) = *written_arg {
                let value =
                    render_local_list(type_table, package_identity, routine, &[args[position]])?;
                let base = value
                    .trim_end_matches(".clone()")
                    .trim_start_matches("&mut *")
                    .trim_start_matches("&*")
                    .to_string();
                consumed.push_str("    let mut __fol_written: usize = 0;\n");
                rendered_args.push("&mut __fol_written".to_string());
                released.push_str(&format!("    {base}.truncate(__fol_written);\n"));
            }
            // Built before the call and dropped after it. A `CString`
            // allocates, so this is the one place FOL's text is copied to
            // cross -- interior NUL bytes are a value C has no way to receive,
            // and the fault says so rather than truncating silently.
            let mut cstrings = String::new();
            for position in string_args {
                let value =
                    render_local_list(type_table, package_identity, routine, &[args[*position]])?;
                let base = value
                    .trim_end_matches(".clone()")
                    .trim_start_matches("&mut *")
                    .trim_start_matches("&*")
                    .to_string();
                cstrings.push_str(&format!(
                    "    let __fol_cstr_{position} = match std::ffi::CString::new({base}.as_str()) {{\n                     \x20       Ok(__fol_text) => __fol_text,\n                     \x20       Err(_) => rt::foreign_string_has_interior_nul({symbol:?}),\n                     \x20   }};\n"
                ));
            }
            for (position, counted) in string_list_args {
                let value =
                    render_local_list(type_table, package_identity, routine, &[args[*position]])?;
                let base = value
                    .trim_end_matches(".clone()")
                    .trim_start_matches("&mut *")
                    .trim_start_matches("&*")
                    .to_string();
                cstrings.push_str(&format!(
                    "    let __fol_cstrs_{position}: std::vec::Vec<std::ffi::CString> = {base}.as_slice().iter().map(|__s| match std::ffi::CString::new(__s.as_str()) {{ Ok(__t) => __t, Err(_) => rt::foreign_string_has_interior_nul({symbol:?}) }}).collect();\n"
                ));
                if *counted {
                    cstrings.push_str(&format!(
                        "    let __fol_cstr_ptrs_{position}: std::vec::Vec<*const core::ffi::c_char> = __fol_cstrs_{position}.iter().map(|__s| __s.as_ptr()).collect();\n"
                    ));
                } else {
                    cstrings.push_str(&format!(
                        "    let mut __fol_cstr_ptrs_{position}: std::vec::Vec<*const core::ffi::c_char> = __fol_cstrs_{position}.iter().map(|__s| __s.as_ptr()).collect();\n    __fol_cstr_ptrs_{position}.push(core::ptr::null());\n"
                    ));
                }
            }
            // A list of lent handles crosses as an array of their addresses,
            // built here and dropped after the call; the loans themselves stay
            // with the FOL vector for as long as the array is read.
            for position in buffer_args {
                if !buffer_holds_handles(type_table, routine, args[*position]) {
                    continue;
                }
                let value =
                    render_local_list(type_table, package_identity, routine, &[args[*position]])?;
                let base = value
                    .trim_end_matches(".clone()")
                    .trim_start_matches("&mut *")
                    .trim_start_matches("&*")
                    .to_string();
                cstrings.push_str(&format!(
                    "    let __fol_handles_{position}: std::vec::Vec<*mut core::ffi::c_void> = \
                     {base}.as_slice().iter().map(|__fol_handle| __fol_handle.as_raw()).collect();\n"
                ));
            }
            let rendered_args = rendered_args.join(", ");
            let module = crate::mangle::foreign_adapter_module_name(alias);
            let callee_name = format!(
                "{}::{module}::{}",
                crate::mangle::FOREIGN_ADAPTER_CRATE,
                crate::mangle::escape_rust_field_ident(adapter)
            );
            // A fallible adapter returns a plain `Result`, because the adapter
            // crate is linked without the runtime. The conversion into FOL's
            // carrier happens here, where `rt` is in scope.
            // A produced handle is adopted where the address is, which for a
            // fallible producer is inside the `Ok` arm rather than around the
            // whole carrier. `sqlite3_open` is the shape: a status result and
            // the handle written through an out-parameter, so the recoverable
            // value carries the handle and cannot be adopted from outside it.
            let adopts_handle = instruction.result.is_some_and(|result_id| {
                matches!(
                    handle_passing(type_table, routine, result_id),
                    Some(HandlePassing::Owned)
                )
            });
            let adopts_optional_handle = instruction
                .result
                .and_then(|result_id| routine.locals.get(result_id))
                .and_then(|local| local.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| match ty {
                    fol_lower::LoweredType::Optional { inner } => matches!(
                        type_table.get(*inner),
                        Some(fol_lower::LoweredType::ForeignHandle { .. })
                    ),
                    _ => false,
                });
            let result_is_str = instruction
                .result
                .and_then(|result_id| routine.locals.get(result_id))
                .and_then(|local| local.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| {
                    matches!(
                        ty,
                        fol_lower::LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str)
                    )
                });
            let keep_ret_table = if *callback_kept_by_return && *callback_table_kept {
                "unsafe { rt::callback_keep_table(__fol_ret_ctx, __fol_table_slot.0, __fol_table_slot.1); } "
            } else {
                ""
            };
            let adopt = |inner: &str| {
                if *callback_kept_by_return {
                    format!(
                        "{{ let __fol_ptr = {inner}; {keep_ret_table}\
                         if __fol_ptr.is_null() {{ rt::callback_release_kept(__fol_ret_ctx); rt::handle_produced_null(\"{symbol}\"); }} \
                         rt::callback_bind_alias(__fol_ptr, __fol_ret_ctx); \
                         rt::FolHandle::from_raw(__fol_ptr) }}"
                    )
                } else {
                    format!(
                        "{{ let __fol_handle = rt::FolHandle::from_raw({inner}); \
                         if __fol_handle.is_null() {{ rt::handle_produced_null(\"{symbol}\"); }} \
                         __fol_handle }}"
                    )
                }
            };
            let adopt_optional = |inner: &str| {
                if *callback_kept_by_return {
                    format!(
                        "{{ let __fol_ptr = {inner}; {keep_ret_table}\
                         if __fol_ptr.is_null() {{ rt::callback_release_kept(__fol_ret_ctx); rt::FolOption::nil() }} \
                         else {{ rt::callback_bind_alias(__fol_ptr, __fol_ret_ctx); rt::FolOption::some(rt::FolHandle::from_raw(__fol_ptr)) }} }}"
                    )
                } else {
                    format!(
                        "{{ let __fol_ptr = {inner}; \
                         if __fol_ptr.is_null() {{ rt::FolOption::nil() }} \
                         else {{ rt::FolOption::some(rt::FolHandle::from_raw(__fol_ptr)) }} }}"
                    )
                }
            };
            let record_vec_result = instruction
                .result
                .and_then(|result_id| routine.locals.get(result_id))
                .and_then(|local| local.type_id)
                .and_then(|type_id| match type_table.get(type_id) {
                    Some(fol_lower::LoweredType::Vector { element_type }) => {
                        match type_table.get(*element_type) {
                            Some(fol_lower::LoweredType::ForeignRecord { alias, name, .. }) => {
                                Some((*element_type, alias.clone(), name.clone()))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                });
            let record_vec_slot = match &record_vec_result {
                Some((elem_type_id, rec_alias, rec_name)) => {
                    if execution.is_portable() {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "record vector foreign returns are not supported on portable targets",
                        ));
                    }
                    let fol_elem = crate::types::render_rust_type_in_workspace(
                        workspace,
                        type_table,
                        *elem_type_id,
                    )?;
                    let raw = format!(
                        "{}::{}::{}",
                        crate::mangle::FOREIGN_ADAPTER_CRATE,
                        crate::mangle::foreign_adapter_module_name(rec_alias),
                        fol_abi::record_layout_alias(rec_name),
                    );
                    let sep = if rendered_args.is_empty() { "" } else { ", " };
                    Some((
                        format!(
                            "let mut __fol_vec: std::vec::Vec<{fol_elem}> = std::vec::Vec::new();"
                        ),
                        format!(
                            "{rendered_args}{sep}|__fol_n| {{ __fol_vec.resize_with(__fol_n, Default::default); __fol_vec.as_mut_ptr() as *mut {raw} }}"
                        ),
                    ))
                }
                None => None,
            };
            // A record result -- returned by value, or written through a
            // status out-parameter -- lands in storage this frame owns. The
            // adapter takes the address of a FOL local whose layout is pinned
            // to the provider's, writes through it, and the value is read
            // back from there. Nothing is rebuilt, and the adapter never
            // names FOL's type.
            let record_result = instruction
                .result
                .and_then(|result_id| routine.locals.get(result_id))
                .and_then(|local| local.type_id)
                .and_then(|type_id| match type_table.get(type_id) {
                    Some(fol_lower::LoweredType::ForeignRecord { alias, name, .. }) => {
                        Some((type_id, alias.clone(), name.clone()))
                    }
                    _ => None,
                });
            let record_slot = match &record_result {
                Some((type_id, alias, name)) => {
                    let fol_type = crate::types::render_rust_type_in_workspace(
                        workspace, type_table, *type_id,
                    )?;
                    let raw = format!(
                        "{}::{}::{}",
                        crate::mangle::FOREIGN_ADAPTER_CRATE,
                        crate::mangle::foreign_adapter_module_name(alias),
                        fol_abi::record_layout_alias(name),
                    );
                    let sep = if rendered_args.is_empty() { "" } else { ", " };
                    Some((
                        format!("let mut __fol_rec: {fol_type} = Default::default();"),
                        format!("{rendered_args}{sep}(&mut __fol_rec) as *mut _ as *mut {raw}"),
                    ))
                }
                None => None,
            };
            let expression = if error_type.is_some() {
                if let Some((declare, args)) = &record_slot {
                    // The provider wrote on every code; the value is taken
                    // only on one the overlay called success.
                    format!(
                        "{{ {declare} match {callee_name}({args}) {{ \
                         Ok(()) => rt::FolRecover::Ok(__fol_rec), \
                         Err(__fol_err) => rt::FolRecover::Err(__fol_err) }} }}"
                    )
                } else if let Some((declare, args)) = &record_vec_slot {
                    format!(
                        "{{ {declare} match {callee_name}({args}) {{ \
                         Ok(()) => rt::FolRecover::Ok(rt_model::FolVec::from_items(__fol_vec)), \
                         Err(__fol_err) => rt::FolRecover::Err(__fol_err) }} }}"
                    )
                } else {
                    let ok_value = if adopts_handle {
                        adopt("__fol_ok")
                    } else if adopts_optional_handle {
                        adopt_optional("__fol_ok")
                    } else if result_is_str {
                        "(__fol_ok).into()".to_string()
                    } else {
                        "__fol_ok".to_string()
                    };
                    format!(
                        "match {callee_name}({rendered_args}) {{ \
                         Ok(__fol_ok) => rt::FolRecover::Ok({ok_value}), \
                         Err(__fol_err) => rt::FolRecover::Err(__fol_err) }}"
                    )
                }
            } else if let Some((declare, args)) = &record_slot {
                format!("{{ {declare} {callee_name}({args}); __fol_rec }}")
            } else if let Some((declare, args)) = &record_vec_slot {
                format!(
                    "{{ {declare} {callee_name}({args}); rt_model::FolVec::from_items(__fol_vec) }}"
                )
            } else {
                format!("{callee_name}({rendered_args})")
            };
            // The symbol is not in the emitted expression -- the adapter owns
            // it -- so it is recorded as a comment, which is what makes a
            // generated file greppable back to the provider it calls.
            let call = match instruction.result {
                Some(result_id) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    // A producer hands back a bare address; adopting it is what
                    // makes the FOL value the thing that owes the release.
                    let expression = match handle_passing(type_table, routine, result_id) {
                        // Already adopted inside the `Ok` arm: the address a
                        // fallible producer hands back is in the carrier, not
                        // around it.
                        Some(HandlePassing::Owned) if error_type.is_some() => expression,
                        Some(HandlePassing::Owned) => {
                            // Checked rather than adopted: a producer that
                            // returns NULL owes no resource, and a handle that
                            // owes a release on nothing would call destroy on
                            // NULL later.
                            adopt(&expression)
                        }
                        _ if adopts_optional_handle && error_type.is_none() => {
                            adopt_optional(&expression)
                        }
                        _ if record_vec_slot.is_some() => expression,
                        // The adapter hands back a plain `Vec`, because it
                        // is linked without the runtime. A produced buffer is
                        // the only way a foreign call yields a FOL vector, so
                        // the conversion is unambiguous here.
                        _ if matches!(
                            routine
                                .locals
                                .get(result_id)
                                .and_then(|local| local.type_id)
                                .and_then(|type_id| type_table.get(type_id)),
                            Some(fol_lower::LoweredType::Vector { .. })
                        ) =>
                        {
                            format!("({expression}).into()")
                        }
                        // Same shape as the vector above: the adapter is
                        // linked without the runtime, so it hands back a plain
                        // `String`. A returned C string is the only way a
                        // foreign call yields FOL text, so this is unambiguous.
                        _ if result_is_str && error_type.is_none() => {
                            format!("({expression}).into()")
                        }
                        _ => expression,
                    };
                    format!("{result} = {expression};")
                }
                None => format!("{expression};"),
            };
            // The trampoline is a nested item, so it is scoped to this one
            // call: two call sites passing different closures cannot collide,
            // and the provider cannot reach one from anywhere else.
            if trampoline.is_empty() && consumed.is_empty() {
                if cstrings.is_empty() {
                    Ok(format!("{call} // c: {symbol}"))
                } else {
                    Ok(format!("{{\n{cstrings}    {call}\n    }} // c: {symbol}"))
                }
            } else if !installed_closures.is_empty() {
                // Each slot is live for exactly the duration of the call. The
                // previous value is restored rather than cleared so a nested
                // call through the same site leaves the outer one usable.
                let mut install = String::new();
                let mut restore = String::new();
                for (index, closure) in installed_closures.iter().enumerate() {
                    install.push_str(&format!(
                        "    let __fol_previous_{index} = __FOL_CALLBACK_{index}\n\
                         \x20       .with(|__fol_slot| __fol_slot.borrow_mut().replace({closure}.clone()));\n"
                    ));
                    restore.push_str(&format!(
                        "    __FOL_CALLBACK_{index}.with(|__fol_slot| {{\n\
                         \x20       *__fol_slot.borrow_mut() = __fol_previous_{index};\n\
                         \x20   }});\n"
                    ));
                }
                Ok(format!(
                    "{{\n{trampoline}{install}{cstrings}{consumed}    {call} // c: {symbol}\n{restore}{released}}}"
                ))
            } else {
                // A kept callback installs no slot: the closure left this
                // frame for the keeper's storage, before the call, so a
                // provider that invokes it during the installing call finds
                // it too. A consumed handle has no trampoline at all, only
                // its release.
                Ok(format!(
                    "{{\n{trampoline}{cstrings}{consumed}{kept_install}    {call} // c: {symbol}\n{released}    }}"
                ))
            }
        }
        LoweredInstrKind::SpawnCall {
            callee,
            args,
            detached,
        } => {
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let rendered_args = render_call_arguments(
                workspace,
                type_table,
                package_identity,
                routine,
                callee_decl,
                args,
                move_hints,
                execution,
            )?;
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            // A detached task is spawned without a join handle, so it is not
            // joined at scope or process exit (V3_PROC).
            let spawn_fn = if *detached {
                "spawn_detached"
            } else {
                "spawn_task"
            };
            Ok(format!(
                "rt::{spawn_fn}(move || {{ let _ = {callee_name}({rendered_args}); }});"
            ))
        }
        LoweredInstrKind::AsyncCall { callee, args, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let rendered_args = render_call_arguments(
                workspace,
                type_table,
                package_identity,
                routine,
                callee_decl,
                args,
                move_hints,
                execution,
            )?;
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            Ok(format!(
                "{result} = rt::spawn_eventual(move || {callee_name}({rendered_args}));"
            ))
        }
        LoweredInstrKind::AwaitEventual { eventual, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let eventual =
                render_borrow_or_local_name(type_table, package_identity, routine, *eventual)?;
            Ok(format!("{result} = {eventual}.await_value();"))
        }
        LoweredInstrKind::InitChannel { channel } => {
            let channel = render_local_name(package_identity, routine, *channel)?;
            Ok(format!("{channel} = rt::FolChannel::default();"))
        }
        LoweredInstrKind::ChannelSender { channel } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            Ok(format!(
                "{result} = {channel}.acquire_sender().expect(\"channel transmitter must be acquired before receiver use\");"
            ))
        }
        LoweredInstrKind::ChannelReceiver { channel } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            Ok(format!(
                "{result} = {channel}.acquire_receiver().expect(\"channel receiver must be transferred before it is received on again\");"
            ))
        }
        LoweredInstrKind::ChannelSend { channel, value } => {
            // A send yields a must-handle `err[T]`: `nil` on delivery, or the
            // unsent payload wrapped as an error when the receiver has closed.
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            let value = transfer(*value)?;
            Ok(format!(
                "{result} = match {channel}.send({value}) {{ Ok(()) => rt::FolError::nil(), Err(__fol_unsent) => rt::FolError::new(__fol_unsent) }};"
            ))
        }
        LoweredInstrKind::ChannelReceiveOptional { channel } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            Ok(format!("{result} = {channel}.receive_optional();"))
        }
        LoweredInstrKind::ChannelTryReceive { channel } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            Ok(format!("{result} = {channel}.try_receive();"))
        }
        LoweredInstrKind::ChannelIsClosed { channel } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let channel =
                render_borrow_or_local_name(type_table, package_identity, routine, *channel)?;
            Ok(format!("{result} = {channel}.is_closed();"))
        }
        LoweredInstrKind::ProcessorYield => Ok("rt::yield_processor();".to_string()),
        LoweredInstrKind::MutexLock { mutex } => {
            let mutex_id = *mutex;
            let mutex = render_local_name(package_identity, routine, mutex_id)?;
            let guard = render_mutex_guard_name(mutex_id);
            Ok(format!("{guard} = Some({mutex}.lock());"))
        }
        LoweredInstrKind::MutexUnlock { mutex } => {
            let guard = render_mutex_guard_name(*mutex);
            Ok(format!("drop({guard}.take());"))
        }
        LoweredInstrKind::StoreIndex {
            base,
            path,
            index,
            value,
        } => {
            let proven_safe = routine.proven_safe_instrs.contains(&instruction.id);
            let index_name = render_local_name(package_identity, routine, *index)?;
            let value = transfer(*value)?;
            if path.is_empty() {
                if let Some((slice_var, true)) = super::hoisted_slice_for(*base) {
                    return Ok(if proven_safe {
                        format!("unsafe {{ rt::slice_set_unchecked({slice_var}, {index_name}, {value}) }};")
                    } else {
                        format!("rt::slice_set({slice_var}, {index_name}, {value});")
                    });
                }
            }
            let (container_type, container_ref) = render_place_reference(
                workspace,
                type_table,
                package_identity,
                routine,
                *base,
                path,
                true,
                proven_safe,
                "indexed assignment",
            )?;
            let call = match type_table.get(container_type) {
                Some(LoweredType::Array { .. }) => {
                    if proven_safe {
                        format!("unsafe {{ rt::arr_set_unchecked({container_ref}, {index_name}, {value}) }};")
                    } else {
                        format!("rt::arr_set({container_ref}, {index_name}, {value});")
                    }
                }
                Some(LoweredType::Vector { .. }) => {
                    if proven_safe {
                        format!("unsafe {{ rt::vec_set_unchecked({container_ref}, {index_name}, {value}) }};")
                    } else {
                        format!("rt::vec_set({container_ref}, {index_name}, {value});")
                    }
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!(
                        "indexed assignment expected an array or vector local but found {other:?}"
                    ),
                    ))
                }
            };
            Ok(call)
        }
        LoweredInstrKind::ReadPlace { base, path } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (leaf_type, leaf_ref) = render_place_reference(
                workspace,
                type_table,
                package_identity,
                routine,
                *base,
                path,
                false,
                routine.proven_safe_instrs.contains(&instruction.id),
                "place read",
            )?;
            if crate::types::type_is_copy(workspace, type_table, leaf_type) {
                Ok(format!("{result} = *({leaf_ref});"))
            } else {
                Ok(format!("{result} = (*({leaf_ref})).clone();"))
            }
        }
        LoweredInstrKind::LengthOfPlace { base, path } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (_, target_ref) = render_place_reference(
                workspace,
                type_table,
                package_identity,
                routine,
                *base,
                path,
                false,
                routine.proven_safe_instrs.contains(&instruction.id),
                "place length",
            )?;
            Ok(format!("{result} = rt::len({target_ref});"))
        }
        LoweredInstrKind::ContainerMutate {
            base,
            path,
            op,
            args,
        } => {
            use fol_lower::ContainerMutateOp;
            let proven_safe = routine.proven_safe_instrs.contains(&instruction.id);
            let (_container_type, container_ref) = render_place_reference(
                workspace,
                type_table,
                package_identity,
                routine,
                *base,
                path,
                !op.is_read_only(),
                proven_safe,
                if op.is_read_only() {
                    "container read"
                } else {
                    "container mutation"
                },
            )?;
            if args.len() != op.arity() {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "'.{}' expects {} lowered argument(s), got {}",
                        op.method_name(),
                        op.arity(),
                        args.len()
                    ),
                ));
            }
            match op {
                ContainerMutateOp::MapGet => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    let key_ref = observed_local(type_table, package_identity, routine, args[0])?;
                    return Ok(format!(
                        "{result} = rt::get_map({container_ref}, {key_ref});"
                    ));
                }
                ContainerMutateOp::MapRemove => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    let key_ref = observed_local(type_table, package_identity, routine, args[0])?;
                    return Ok(format!(
                        "{result} = rt::remove_map({container_ref}, {key_ref});"
                    ));
                }
                ContainerMutateOp::MapContains => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    let key_ref = observed_local(type_table, package_identity, routine, args[0])?;
                    return Ok(format!(
                        "{result} = rt::contains_map({container_ref}, {key_ref});"
                    ));
                }
                _ => {}
            }
            let rendered = args
                .iter()
                .map(|arg| transfer(*arg))
                .collect::<BackendResult<Vec<_>>>()?;
            match op {
                ContainerMutateOp::VecPush => {
                    Ok(format!("rt::push_vec({container_ref}, {});", rendered[0]))
                }
                ContainerMutateOp::VecClear => Ok(format!("rt::clear_vec({container_ref});")),
                ContainerMutateOp::VecSort => Ok(format!("rt::sort_vec({container_ref});")),
                ContainerMutateOp::VecReserve => Ok(format!(
                    "rt::reserve_vec({container_ref}, {});",
                    rendered[0]
                )),
                ContainerMutateOp::VecSwap => Ok(format!(
                    "rt::require(rt::swap_vec({container_ref}, {}, {}));",
                    rendered[0], rendered[1]
                )),
                ContainerMutateOp::VecTruncate => Ok(format!(
                    "rt::require(rt::truncate_vec({container_ref}, {}));",
                    rendered[0]
                )),
                ContainerMutateOp::VecInsertAt => Ok(format!(
                    "rt::require(rt::insert_vec({container_ref}, {}, {}));",
                    rendered[0], rendered[1]
                )),
                ContainerMutateOp::VecPop => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = rt::pop_vec({container_ref});"))
                }
                ContainerMutateOp::VecRemoveAt => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    // `remove_at` faults on a bad index like a bad read does, then
                    // wraps the removed element so both value-yielding operations
                    // share one `opt[T]` surface.
                    Ok(format!(
                        "{result} = rt::FolOption::some(rt::require(rt::remove_vec({container_ref}, {})));",
                        rendered[0]
                    ))
                }
                ContainerMutateOp::MapClear => Ok(format!("rt::clear_map({container_ref});")),
                ContainerMutateOp::MapInsert => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!(
                        "{result} = rt::insert_map({container_ref}, {}, {});",
                        rendered[0], rendered[1]
                    ))
                }
                // The lookup family borrows its key, so a key that is itself a
                // move-only value stays usable after the call.
                ContainerMutateOp::MapGet => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!(
                        "{result} = rt::get_map({container_ref}, &{});",
                        rendered[0]
                    ))
                }
                ContainerMutateOp::MapRemove => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!(
                        "{result} = rt::remove_map({container_ref}, &{});",
                        rendered[0]
                    ))
                }
                ContainerMutateOp::MapContains => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!(
                        "{result} = rt::contains_map({container_ref}, &{});",
                        rendered[0]
                    ))
                }
                ContainerMutateOp::MapKeys => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = rt::keys_map({container_ref});"))
                }
                ContainerMutateOp::MapValues => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = rt::values_map({container_ref});"))
                }
            }
        }
        LoweredInstrKind::StoreMutexValue { mutex, value } => {
            let guard = render_mutex_guard_name(*mutex);
            let value = transfer(*value)?;
            Ok(format!(
                "**{guard}.as_mut().expect(\"mutex assignment requires .lock()\") = {value};"
            ))
        }
        LoweredInstrKind::OptionalHasValue { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            // This is the shell-present test behind `when ... on ... *`. An
            // `opt[T]` is present when it is `some`; an `err[T]` shell is present
            // when it holds a stored error (`nil` means no error).
            let shell_type = routine
                .locals
                .get(*operand)
                .and_then(|local| local.type_id)
                .and_then(|type_id| match type_table.get(type_id) {
                    Some(LoweredType::Borrowed { inner, .. }) => type_table.get(*inner),
                    other => other,
                });
            let is_error_shell = matches!(shell_type, Some(LoweredType::Error { .. }));
            let operand =
                render_borrow_or_local_name(type_table, package_identity, routine, *operand)?;
            let probe = if is_error_shell { "is_err" } else { "is_some" };
            Ok(format!("{result} = {operand}.{probe}();"))
        }
        LoweredInstrKind::FinalizeEach {
            container,
            callee,
            secondary_callee,
            form,
        } => {
            use fol_lower::FinalizeEachForm;
            let (_callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let callee_name = render_routine_path(workspace, _callee_identity, callee_decl)?;
            let source = render_local_name(package_identity, routine, *container)?;
            let each = match form {
                FinalizeEachForm::Linear => format!("{source}.into_vec()"),
                FinalizeEachForm::Array => format!("{source}.into_iter()"),
                FinalizeEachForm::Set => format!("{source}.into_set()"),
                FinalizeEachForm::MapKey
                | FinalizeEachForm::MapValue
                | FinalizeEachForm::MapKeyValue => {
                    format!("{source}.into_map()")
                }
                FinalizeEachForm::OptionalPayload | FinalizeEachForm::ErrorPayload => String::new(),
            };
            Ok(match form {
                FinalizeEachForm::MapKey => format!(
                    "for (__fol_fin, _) in {each} {{ {callee_name}(__fol_fin); }}"
                ),
                FinalizeEachForm::MapValue => format!(
                    "for (_, __fol_fin) in {each} {{ {callee_name}(__fol_fin); }}"
                ),
                FinalizeEachForm::MapKeyValue => {
                    let secondary = secondary_callee.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            "MapKeyValue FinalizeEach requires secondary_callee",
                        )
                    })?;
                    let (secondary_identity, secondary_decl) =
                        resolve_routine_decl(workspace, secondary)?;
                    let secondary_name =
                        render_routine_path(workspace, secondary_identity, secondary_decl)?;
                    format!(
                        "for (__fol_fin_key, __fol_fin_val) in {each} {{ {callee_name}(__fol_fin_key); {secondary_name}(__fol_fin_val); }}"
                    )
                }
                FinalizeEachForm::OptionalPayload => format!(
                    "if let rt::FolOption::Some(__fol_fin) = {source} {{ {callee_name}(__fol_fin); }}"
                ),
                FinalizeEachForm::ErrorPayload => format!(
                    "if let rt::FolError::Err(__fol_fin) = {source} {{ {callee_name}(__fol_fin); }}"
                ),
                _ => format!("for __fol_fin in {each} {{ {callee_name}(__fol_fin); }}"),
            })
        }
        LoweredInstrKind::FieldAccess { base, field } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let result_moves = instruction
                .result
                .and_then(|local_id| routine.locals.get(local_id))
                .and_then(|local| local.type_id)
                .is_some_and(|type_id| type_table.moves_on_transfer(type_id));
            let base_id = *base;
            let borrowed_base = routine
                .locals
                .get(base_id)
                .and_then(|local| local.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }));
            if result_moves && borrowed_base {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "move-only fields cannot be transferred out of a borrowed base",
                ));
            }
            let base = render_borrow_or_local_name(type_table, package_identity, routine, base_id)?;
            let field = crate::escape_rust_field_ident(field);
            if routine.mutex_params.contains(&base_id) {
                if result_moves {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "move-only fields cannot be transferred out of a mutex guard",
                    ));
                }
                let guard = render_mutex_guard_name(base_id);
                Ok(format!(
                    "{result} = {guard}.as_ref().expect(\"mutex field access requires .lock()\").{field}.clone();"
                ))
            } else if result_moves {
                Ok(format!("{result} = {mem}::take(&mut {base}.{field});"))
            } else {
                let result_id = instruction.result.ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "field load missing result local",
                    )
                })?;
                let result_is_copy = routine
                    .locals
                    .get(result_id)
                    .and_then(|local| local.type_id)
                    .is_some_and(|type_id| {
                        crate::types::type_is_copy(workspace, type_table, type_id)
                    });
                let expr = if result_is_copy {
                    format!("{base}.{field}")
                } else {
                    format!("{base}.{field}.clone()")
                };
                Ok(render_result_assignment(
                    type_table, routine, result_id, &result, &expr,
                ))
            }
        }
        LoweredInstrKind::IntrinsicCall { intrinsic, args } => {
            let entry = intrinsic_by_id(*intrinsic).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("intrinsic id {:?} is not registered", intrinsic),
                )
            })?;
            let rendered_args = args
                .iter()
                .map(|local_id| {
                    render_borrow_or_local_name(type_table, package_identity, routine, *local_id)
                })
                .collect::<BackendResult<Vec<_>>>()?;
            let expression = render_native_intrinsic_expression(entry.name, &rendered_args)?;
            match instruction.result {
                Some(_) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = {expression};"))
                }
                None => Ok(format!("{expression};")),
            }
        }
        // Both peel `@` and `bor` first, so `.type_name` of a loaned Point says
        // `Point` and `.size_of` measures the Point rather than the loan.
        // `ptr[...]` is deliberately not peeled: a pointer is a value you hold.
        LoweredInstrKind::TypeNameOf { operand } | LoweredInstrKind::SizeOfValue { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand_id = *operand;
            let operand_name =
                render_borrow_or_local_name(type_table, package_identity, routine, operand_id)?;
            let operand_type = routine
                .locals
                .get(operand_id)
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "introspection operand local does not retain a lowered type",
                    )
                })?;
            let (peeled, observed) =
                observed_storage_reference(type_table, operand_type, &operand_name);
            if matches!(instruction.kind, LoweredInstrKind::TypeNameOf { .. }) {
                // Resolved here, not at lowering time: monomorphization has
                // already replaced a templated copy's generic locals, so this
                // reads the concrete type.
                let spelling = type_table.render_type(peeled);
                Ok(format!(
                    "{result} = rt_model::FolStr::from_static({spelling:?});"
                ))
            } else {
                Ok(format!("{result} = {mem}::size_of_val({observed}) as i64;"))
            }
        }
        LoweredInstrKind::LengthOf { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand_id = *operand;
            if let Some((slice_var, _)) = super::hoisted_slice_for(operand_id) {
                return Ok(format!("{result} = {slice_var}.len() as rt::FolInt;"));
            }
            let operand =
                render_borrow_or_local_name(type_table, package_identity, routine, operand_id)?;
            let operand_type = routine
                .locals
                .get(operand_id)
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "length operand local does not retain a lowered type",
                    )
                })?;
            let (_, observed) = observed_storage_reference(type_table, operand_type, &operand);
            Ok(format!("{result} = rt::len({observed});"))
        }
        LoweredInstrKind::RuntimeHook {
            intrinsic, args, ..
        } => {
            let entry = intrinsic_by_id(*intrinsic).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("intrinsic id {:?} is not registered", intrinsic),
                )
            })?;
            let rendered = match (entry.name, args.as_slice()) {
                (name, args) if fol_intrinsics::is_browser_device(entry) => {
                    if execution != TargetExecution::BrowserWasm {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "browser operations require a browser Wasm module",
                        ));
                    }
                    let values = args
                        .iter()
                        .map(|value| transfer(*value))
                        .collect::<BackendResult<Vec<_>>>()?;
                    format!(
                        "crate::browser::{}({})",
                        name.trim_start_matches("browser_"),
                        values.join(", ")
                    )
                }
                ("board_ticks" | "board_idle" | "board_uart_try_read" | "board_stack_ok", []) => {
                    if execution != TargetExecution::Freestanding {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "board operations require a board image",
                        ));
                    }
                    format!(
                        "crate::board::{}()",
                        entry.name.trim_start_matches("board_")
                    )
                }
                ("board_uart_try_write", [value]) => {
                    if execution != TargetExecution::Freestanding {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "board operations require a board image",
                        ));
                    }
                    let value = transfer(*value)?;
                    format!("crate::board::uart_try_write({value})")
                }
                (name, args) if fol_intrinsics::is_rv64_user_device(entry) => {
                    if execution != TargetExecution::Freestanding {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            "RV64 user task operations require a board image",
                        ));
                    }
                    let values = args
                        .iter()
                        .map(|value| transfer(*value))
                        .collect::<BackendResult<Vec<_>>>()?;
                    format!(
                        "crate::board::user::fol_{}({})",
                        name.trim_start_matches("board_user_"),
                        values.join(", ")
                    )
                }
                // The only hook whose emission depends on its destination
                // rather than its name: the target width comes from the local
                // it writes into, so no runtime function could know it.
                ("widen", [value]) => {
                    let width = result_int_width(type_table, routine, instruction)?;
                    let value = transfer(*value)?;
                    format!("({value} as {})", width.rust_primitive())
                }
                ("narrow", [value]) => {
                    let width = result_int_width(type_table, routine, instruction)?;
                    let value = transfer(*value)?;
                    format!(
                        "{{ let __fol_narrowed = {value}; match <{target}>::try_from(__fol_narrowed) {{ Ok(fitted) => rt::FolRecover::Ok(fitted), Err(_) => rt::FolRecover::Err(__fol_narrowed) }} }}",
                        target = width.rust_primitive()
                    )
                }
                ("echo", [value]) | ("write", [value]) | ("write_err", [value])
                    if instruction.result.is_none() =>
                {
                    let name =
                        render_borrow_or_local_name(type_table, package_identity, routine, *value)?;
                    let is_borrowed = routine
                        .locals
                        .get(*value)
                        .and_then(|local| local.type_id)
                        .is_some_and(|type_id| {
                            matches!(type_table.get(type_id), Some(LoweredType::Borrowed { .. }))
                        });
                    if is_borrowed {
                        format!("rt::{}_ref({name})", entry.name)
                    } else {
                        format!("rt::{}_ref(&{name})", entry.name)
                    }
                }
                ("echo", [value])
                | ("write", [value])
                | ("int_to_str", [value])
                | ("int_to_flt", [value])
                | ("flt_to_int", [value])
                | ("flt_floor", [value])
                | ("flt_ceil", [value])
                | ("flt_round", [value])
                | ("flt_floor_f", [value])
                | ("flt_ceil_f", [value])
                | ("flt_trunc_f", [value])
                | ("chr_to_int", [value])
                | ("int_to_chr", [value])
                | ("chr_to_str", [value])
                | ("sqrt", [value])
                | ("flt_abs", [value])
                | ("sin", [value])
                | ("cos", [value])
                | ("tan", [value])
                | ("ln", [value])
                | ("log10", [value])
                | ("exp", [value])
                | ("is_nan", [value])
                | ("is_inf", [value])
                | ("pop_count", [value])
                | ("bit_not", [value])
                | ("clz", [value])
                | ("ctz", [value])
                | ("abs", [value])
                | ("asin", [value])
                | ("acos", [value])
                | ("atan", [value])
                | ("log2", [value])
                | ("file_exists", [value])
                | ("is_file", [value])
                | ("is_dir", [value])
                | ("file_mtime", [value])
                | ("file_size", [value])
                | ("make_dir", [value])
                | ("remove_file", [value])
                | ("exit_process", [value])
                | ("shell_out", [value])
                | ("tcp_listen", [value])
                | ("tcp_accept", [value])
                | ("tcp_connect", [value])
                | ("tcp_read", [value])
                | ("tcp_close", [value])
                | ("tcp_local_addr", [value])
                | ("str_from_chars", [value])
                | ("chr_upper", [value])
                | ("chr_lower", [value])
                | ("chr_is_alpha", [value])
                | ("chr_is_digit", [value])
                | ("chr_is_space", [value])
                | ("random_bytes", [value])
                | ("sleep_ns", [value])
                | ("time_parts", [value])
                | ("time_from_parts", [value])
                | ("read_bytes", [value])
                | ("dir_entries", [value])
                | ("remove_dir_all", [value])
                | ("file_is_link", [value])
                | ("read_link", [value])
                | ("permissions", [value])
                | ("flt_bits", [value])
                | ("flt_from_bits", [value])
                | ("flt_is_finite", [value])
                | ("tcp_try_read", [value])
                | ("tcp_peer_addr", [value])
                | ("udp_bind", [value])
                | ("udp_recv_from", [value])
                | ("dns_resolve", [value])
                | ("atomic_new", [value])
                | ("atomic_load", [value])
                | ("tz_offset_sec", [value])
                | ("realpath", [value])
                | ("temp_file", [value])
                | ("file_unlock", [value])
                | ("unset_env_var", [value])
                | ("child_pid", [value])
                | ("child_try_wait", [value])
                | ("child_wait", [value])
                | ("str_from_bytes", [value])
                | ("chr_width", [value])
                | ("file_flush", [value])
                | ("file_sync", [value])
                | ("file_close", [value])
                | ("signal_trap", [value])
                | ("flt_to_str_exact", [value])
                | ("set_current_dir", [value])
                | ("raw_mode", [value])
                | ("sleep_ms", [value])
                | ("byte_to_str", [value])
                | ("read_key_ms", [value])
                | ("env_var", [value])
                | ("shell", [value])
                | ("dir_list", [value])
                | ("read_file", [value])
                | ("arg_at", [value])
                | ("write_err", [value]) => {
                    let value = transfer(*value)?;
                    format!("rt::{}({value})", entry.name)
                }
                ("str_char_len", [value])
                | ("str_byte_len", [value])
                | ("str_valid_utf8", [value])
                | ("str_chars", [value])
                | ("str_upper", [value])
                | ("str_lower", [value])
                | ("str_trim", [value])
                | ("hash_bytes", [value])
                | ("str_bytes", [value])
                | ("bytes_valid_utf8", [value])
                | ("utf8_prefix_len", [value])
                | ("str_width", [value])
                | ("parse_flt_strict", [value]) => {
                    let value = observed_local(type_table, package_identity, routine, *value)?;
                    format!("rt::{}({value})", entry.name)
                }
                ("arg_count", []) => "rt::arg_count()".to_string(),
                ("read_line", []) => "rt::read_line()".to_string(),
                ("read_all", []) => "rt::read_all()".to_string(),
                ("current_dir", []) => "rt::current_dir()".to_string(),
                ("random_flt", []) => "rt::random_flt()".to_string(),
                ("now_ns", []) => "rt::now_ns()".to_string(),
                ("mono_ns", []) => "rt::mono_ns()".to_string(),
                ("clock_monotonic_ns", []) => "rt::clock_monotonic_ns()".to_string(),
                ("temp_dir", []) => "rt::temp_dir()".to_string(),
                ("home_dir", []) => "rt::home_dir()".to_string(),
                ("env_vars", []) => "rt::env_vars()".to_string(),
                ("process_id", []) => "rt::process_id()".to_string(),
                // Two runtime entry points rather than one optional message:
                // the message is a `str`, which does not exist below `memo`,
                // so the bare form has to stay callable at `core`.
                ("assert", [condition]) => {
                    let condition = transfer(*condition)?;
                    format!("rt::assert_that({condition})")
                }
                ("assert", [condition, message]) => {
                    let condition = transfer(*condition)?;
                    let message = transfer(*message)?;
                    format!("rt::assert_message({condition}, {message})")
                }
                ("backtrace", []) => "rt::backtrace()".to_string(),
                ("os_error", []) => "rt::os_error()".to_string(),
                ("os_error_kind", []) => "rt::os_error_kind()".to_string(),
                ("arg_program", []) => "rt::arg_program()".to_string(),
                ("signal_pending", []) => "rt::signal_pending()".to_string(),
                ("cpu_count", []) => "rt::cpu_count()".to_string(),
                ("thread_yield", []) => "rt::thread_yield()".to_string(),
                ("thread_id", []) => "rt::thread_id()".to_string(),
                ("pipe_open", []) => "rt::pipe_open()".to_string(),
                ("write_file", [path, contents])
                | ("create_file_new", [path, contents])
                | ("atan2", [path, contents])
                | ("hypot", [path, contents])
                | ("bit_and", [path, contents])
                | ("bit_or", [path, contents])
                | ("bit_xor", [path, contents])
                | ("shl", [path, contents])
                | ("shr", [path, contents])
                | ("ushr", [path, contents])
                | ("ult", [path, contents])
                | ("rotl", [path, contents])
                | ("rotr", [path, contents])
                | ("min", [path, contents])
                | ("max", [path, contents])
                | ("checked_add", [path, contents])
                | ("checked_sub", [path, contents])
                | ("wrapping_add", [path, contents])
                | ("wrapping_sub", [path, contents])
                | ("saturating_add", [path, contents])
                | ("saturating_sub", [path, contents])
                | ("rename_file", [path, contents])
                | ("copy_file", [path, contents])
                | ("append_file", [path, contents])
                | ("tcp_write", [path, contents])
                | ("tcp_read_bytes", [path, contents])
                | ("tcp_try_read_bytes", [path, contents])
                | ("tcp_write_bytes", [path, contents])
                | ("udp_recv_bytes", [path, contents])
                | ("random_int", [path, contents])
                | ("write_bytes", [path, contents])
                | ("set_permissions", [path, contents])
                | ("set_env_var", [path, contents])
                | ("run_capture", [path, contents])
                | ("run_status", [path, contents])
                | ("flt_copysign", [path, contents])
                | ("flt_rem", [path, contents])
                | ("flt_next_after", [path, contents])
                | ("checked_mul", [path, contents])
                | ("wrapping_mul", [path, contents])
                | ("saturating_mul", [path, contents])
                | ("checked_div", [path, contents])
                | ("tcp_set_timeout", [path, contents])
                | ("tcp_connect_timeout", [path, contents])
                | ("tcp_set_nodelay", [path, contents])
                | ("tcp_shutdown", [path, contents])
                | ("atomic_store", [path, contents])
                | ("atomic_add", [path, contents])
                | ("make_symlink", [path, contents])
                | ("child_kill", [path, contents])
                | ("child_spawn", [path, contents])
                | ("poll_read", [path, contents])
                | ("file_poll_read", [path, contents])
                | ("file_open", [path, contents])
                | ("file_read", [path, contents])
                | ("file_write", [path, contents])
                | ("float_to_str", [path, contents]) => {
                    let first = transfer(*path)?;
                    let second = transfer(*contents)?;
                    format!("rt::{}({first}, {second})", entry.name)
                }
                ("str_find", [left, right]) | ("bytes_equal_ct", [left, right]) => {
                    let first = observed_local(type_table, package_identity, routine, *left)?;
                    let second = observed_local(type_table, package_identity, routine, *right)?;
                    format!("rt::{}({first}, {second})", entry.name)
                }
                ("parse_int", [text, arg])
                | ("parse_flt", [text, arg])
                | ("str_char", [text, arg])
                | ("str_char_index", [text, arg])
                | ("str_normalize", [text, arg])
                | ("str_is_normalized", [text, arg]) => {
                    let first = observed_local(type_table, package_identity, routine, *text)?;
                    let second = transfer(*arg)?;
                    format!("rt::{}({first}, {second})", entry.name)
                }
                ("str_replace", [text, from, to]) => {
                    let text = observed_local(type_table, package_identity, routine, *text)?;
                    let from = observed_local(type_table, package_identity, routine, *from)?;
                    let to = observed_local(type_table, package_identity, routine, *to)?;
                    format!("rt::str_replace({text}, {from}, {to})")
                }
                ("flt_mul_add", [text, from, to])
                | ("udp_send_to", [text, from, to])
                | ("udp_send_bytes", [text, from, to])
                | ("tcp_try_write_bytes", [text, from, to])
                | ("atomic_cas", [text, from, to])
                | ("file_seek", [text, from, to])
                | ("file_lock", [text, from, to])
                | ("child_spawn_io", [text, from, to])
                | ("run_input", [text, from, to]) => {
                    let text = transfer(*text)?;
                    let from = transfer(*from)?;
                    let to = transfer(*to)?;
                    format!("rt::{}({text}, {from}, {to})", entry.name)
                }
                ("str_sub", [text, start, count]) => {
                    let text = observed_local(type_table, package_identity, routine, *text)?;
                    let start = transfer(*start)?;
                    let count = transfer(*count)?;
                    format!("rt::str_sub({text}, {start}, {count})")
                }
                ("str_find_from", [text, needle, start]) => {
                    let text = observed_local(type_table, package_identity, routine, *text)?;
                    let needle = observed_local(type_table, package_identity, routine, *needle)?;
                    let start = transfer(*start)?;
                    format!("rt::str_find_from({text}, {needle}, {start})")
                }
                ("str_byte", [text, index]) => {
                    let text = observed_local(type_table, package_identity, routine, *text)?;
                    let index = transfer(*index)?;
                    format!("rt::str_byte({text}, {index})")
                }
                ("read_key" | "now_ms" | "term_cols" | "term_rows", []) => {
                    format!("rt::{}()", entry.name)
                }
                (name, args) if matches!(entry.id.index(), 266..=352 | 361..=365) => {
                    let values = args
                        .iter()
                        .map(|value| transfer(*value))
                        .collect::<BackendResult<Vec<_>>>()?;
                    format!("rt::{name}({})", values.join(", "))
                }
                (other, _) => {
                    return Err(BackendError::new(
                        BackendErrorKind::Unsupported,
                        format!("runtime hook emission is not implemented yet for '.{other}(...)'"),
                    ))
                }
            };
            match instruction.result {
                Some(_) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = {rendered};"))
                }
                None => Ok(format!("{rendered};")),
            }
        }
        LoweredInstrKind::CheckRecoverable { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand = render_local_name(package_identity, routine, *operand)?;
            Ok(format!("{result} = rt::check_recoverable(&{operand});"))
        }
        LoweredInstrKind::UnwrapRecoverable { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand = render_local_name(package_identity, routine, *operand)?;
            Ok(format!(
                "{result} = {mem}::take(&mut {operand}).into_value().expect(\"unwrap of recoverable value failed: result contains an error\");"
            ))
        }
        LoweredInstrKind::ExtractRecoverableError { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand_name = render_local_name(package_identity, routine, *operand)?;
            let boxed = routine
                .recoverable_error_type(*operand)
                .or_else(|| {
                    instruction
                        .result
                        .and_then(|id| routine.locals.get(id))
                        .and_then(|local| local.type_id)
                })
                .is_some_and(|err_ty| {
                    crate::types::should_box_recover_error(workspace, type_table, err_ty, execution)
                });
            let deref = if boxed { "*" } else { "" };
            Ok(format!(
                "{result} = {deref}{mem}::take(&mut {operand_name}).into_error().expect(\"extract of recoverable error failed: result contains a value\");"
            ))
        }
        LoweredInstrKind::ConstructOptional { value, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let expression = match value {
                Some(value) => {
                    let value = transfer(*value)?;
                    format!("rt::FolOption::some({value})")
                }
                None => "rt::FolOption::nil()".to_string(),
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::ConstructOwned { value, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let value = render_local_name(package_identity, routine, *value)?;
            Ok(format!("{result} = Box::new({value});"))
        }
        LoweredInstrKind::ConsumeOwned { value } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let value = render_local_name(package_identity, routine, *value)?;
            Ok(format!("{result} = *{value};"))
        }
        LoweredInstrKind::ConstructBorrow {
            owner: owner_id,
            path,
            mutable,
            ..
        } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            if path
                .iter()
                .any(|step| matches!(step, fol_lower::LoweredPlaceProj::Index(_)))
            {
                let proven_safe = routine.proven_safe_instrs.contains(&instruction.id);
                let (_, place_ref) = render_place_reference(
                    workspace,
                    type_table,
                    package_identity,
                    routine,
                    *owner_id,
                    path,
                    *mutable,
                    proven_safe,
                    "borrow construction",
                )?;
                let result_id = instruction.result.ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "borrow construction missing result local",
                    )
                })?;
                return Ok(render_result_assignment(
                    type_table, routine, result_id, &result, &place_ref,
                ));
            }
            let fields = path
                .iter()
                .map(|step| match step {
                    fol_lower::LoweredPlaceProj::Field(field) => {
                        format!(".{}", crate::escape_rust_field_ident(field))
                    }
                    fol_lower::LoweredPlaceProj::Index(_) => unreachable!(),
                })
                .collect::<String>();
            if routine.mutex_params.contains(owner_id) {
                let guard = render_mutex_guard_name(*owner_id);
                let accessor = if *mutable {
                    "as_mut().expect(\"mutex receiver requires .lock()\")"
                } else {
                    "as_ref().expect(\"mutex receiver requires .lock()\")"
                };
                let place = if fields.is_empty() {
                    format!("*{guard}.{accessor}")
                } else {
                    format!("(*{guard}.{accessor}){fields}")
                };
                let result_id = instruction.result.ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "borrow construction missing result local",
                    )
                })?;
                let expr = format!("&{}{place}", if *mutable { "mut " } else { "" });
                return Ok(render_result_assignment(
                    type_table, routine, result_id, &result, &expr,
                ));
            }
            let owner =
                render_borrow_or_local_name(type_table, package_identity, routine, *owner_id)?;
            let owner_is_borrow = routine
                .locals
                .get(*owner_id)
                .and_then(|local| local.type_id)
                .and_then(|type_id| type_table.get(type_id))
                .is_some_and(|ty| matches!(ty, LoweredType::Borrowed { .. }));
            let place = match (owner_is_borrow, fields.is_empty()) {
                (true, true) => format!("*{owner}"),
                (true, false) => format!("(*{owner}){fields}"),
                (false, _) => format!("{owner}{fields}"),
            };
            let result_id = instruction.result.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "borrow construction missing result local",
                )
            })?;
            let expr = format!("&{}{place}", if *mutable { "mut " } else { "" });
            Ok(render_result_assignment(
                type_table, routine, result_id, &result, &expr,
            ))
        }
        LoweredInstrKind::ReadBorrow { borrow } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let borrow =
                render_borrow_or_local_name(type_table, package_identity, routine, *borrow)?;
            let result_is_copy = instruction
                .result
                .and_then(|id| routine.locals.get(id))
                .and_then(|local| local.type_id)
                .is_some_and(|ty| crate::types::type_is_copy(workspace, type_table, ty));
            if result_is_copy {
                Ok(format!("{result} = *{borrow};"))
            } else {
                Ok(format!("{result} = (*{borrow}).clone();"))
            }
        }
        LoweredInstrKind::ConstructPointer {
            value,
            shared,
            type_id,
        } => {
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "heap-backed pointers are not supported on portable targets",
                ));
            }
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let value = transfer(*value)?;
            let sync = matches!(
                type_table.get(*type_id),
                Some(LoweredType::Pointer { sync: true, .. })
            );
            let constructor = if *shared && sync {
                "std::sync::Arc"
            } else if *shared {
                "std::rc::Rc"
            } else {
                "Box"
            };
            Ok(format!("{result} = {constructor}::new({value});"))
        }
        LoweredInstrKind::WeakDowngrade { pointer, type_id } => {
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "weak pointers are not supported on portable targets",
                ));
            }
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let pointer =
                render_borrow_or_local_name(type_table, package_identity, routine, *pointer)?;
            let sync = matches!(
                type_table.get(*type_id),
                Some(LoweredType::Pointer { sync: true, .. })
            );
            let origin = if sync {
                "std::sync::Arc"
            } else {
                "std::rc::Rc"
            };
            Ok(format!("{result} = {origin}::downgrade(&{pointer});"))
        }
        LoweredInstrKind::WeakUpgrade { pointer, .. } => {
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "weak pointers are not supported on portable targets",
                ));
            }
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let pointer =
                render_borrow_or_local_name(type_table, package_identity, routine, *pointer)?;
            Ok(format!(
                "{result} = match {pointer}.upgrade() {{ core::option::Option::Some(v) => rt::FolOption::Some(v), core::option::Option::None => rt::FolOption::Nil }};"
            ))
        }
        LoweredInstrKind::DerefPointer { pointer, consuming } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let pointer_id = *pointer;
            let pointer =
                render_borrow_or_local_name(type_table, package_identity, routine, pointer_id)?;
            let mut pointer_type = routine
                .locals
                .get(pointer_id)
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "pointer dereference operand does not retain a lowered type",
                    )
                })?;
            let mut wrapper_dereferences = 0usize;
            while let Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) =
                type_table.get(pointer_type)
            {
                pointer_type = *inner;
                wrapper_dereferences += 1;
            }
            if !matches!(
                type_table.get(pointer_type),
                Some(LoweredType::Pointer { .. })
            ) {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "pointer dereference operand is not pointer-backed storage",
                ));
            }
            let dereferences = "*".repeat(wrapper_dereferences + 1);
            if *consuming {
                let outer_deref = "*".repeat(wrapper_dereferences);
                Ok(format!(
                    "{result} = *{mem}::take(&mut {outer_deref}{pointer});"
                ))
            } else {
                let result_is_copy = instruction
                    .result
                    .and_then(|id| routine.locals.get(id))
                    .and_then(|local| local.type_id)
                    .is_some_and(|ty| crate::types::type_is_copy(workspace, type_table, ty));
                if result_is_copy {
                    Ok(format!("{result} = {dereferences}{pointer};"))
                } else {
                    Ok(format!("{result} = ({dereferences}{pointer}).clone();"))
                }
            }
        }
        LoweredInstrKind::StoreDeref { pointer, value } => {
            let pointer_id = *pointer;
            let pointer =
                render_borrow_or_local_name(type_table, package_identity, routine, pointer_id)?;
            let mut wrapper_dereferences = 0usize;
            if let Some(mut ty_id) = routine.locals.get(pointer_id).and_then(|l| l.type_id) {
                while let Some(LoweredType::Owned { inner } | LoweredType::Borrowed { inner, .. }) =
                    type_table.get(ty_id)
                {
                    ty_id = *inner;
                    wrapper_dereferences += 1;
                }
                if !matches!(type_table.get(ty_id), Some(LoweredType::Pointer { .. })) {
                    wrapper_dereferences = 0;
                }
            }
            let dereferences = "*".repeat(wrapper_dereferences + 1);
            let value = transfer(*value)?;
            Ok(format!("{dereferences}{pointer} = {value};"))
        }
        LoweredInstrKind::GiveBackBorrow { borrow } => {
            let name = render_local_name(package_identity, routine, *borrow)?;
            if is_optional_borrow_slot(type_table, routine, *borrow) {
                Ok(format!("{name} = None;"))
            } else {
                Ok(format!("drop({name});"))
            }
        }
        LoweredInstrKind::ConstructError { value, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let expression = match value {
                Some(value) => {
                    let value = transfer(*value)?;
                    format!("rt::FolError::new({value})")
                }
                // `nil` error shell: no stored error (the success state).
                None => "rt::FolError::nil()".to_string(),
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::UnwrapShell { operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand_local = routine.locals.get(*operand).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("lowered local {:?} is missing", operand),
                )
            })?;
            let Some(type_id) = operand_local.type_id else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "shell operand local {:?} does not have a lowered type",
                        operand
                    ),
                ));
            };
            if let Some(LoweredType::Borrowed { inner, .. }) = type_table.get(type_id) {
                let result_id = instruction.result.ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "shell unwrap missing result local",
                    )
                })?;
                let operand_expr =
                    render_borrow_or_local_name(type_table, package_identity, routine, *operand)?;
                let expression = match type_table.get(*inner) {
                    Some(LoweredType::Optional { .. }) => {
                        format!("rt::unwrap_option({operand_expr}.as_ref())")
                    }
                    Some(LoweredType::Error { .. }) => format!(
                        "match {operand_expr} {{ rt::FolError::Err(ref __fol_err) => __fol_err, rt::FolError::Nil => rt::panic(\"unwrap on nil error shell\") }}"
                    ),
                    other => {
                        return Err(BackendError::new(
                            BackendErrorKind::InvalidInput,
                            format!(
                                "borrowed shell unwrap expected optional/error local but found {other:?}"
                            ),
                        ))
                    }
                };
                return Ok(render_result_assignment(
                    type_table,
                    routine,
                    result_id,
                    &result,
                    &expression,
                ));
            }
            let operand_name = render_local_name(package_identity, routine, *operand)?;
            let operand = if type_table.moves_on_transfer(type_id) {
                if routine.blocks.len() > 1 {
                    format!("{mem}::take(&mut {operand_name})")
                } else {
                    operand_name
                }
            } else if crate::types::type_is_copy(workspace, type_table, type_id) {
                operand_name
            } else {
                format!("{operand_name}.clone()")
            };
            let expression = match type_table.get(type_id) {
                Some(LoweredType::Optional { .. }) => {
                    format!("rt::unwrap_option({operand})")
                }
                Some(LoweredType::Error { .. }) => {
                    format!("rt::unwrap_error_shell({operand})")
                }
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!(
                        "shell unwrap emission expected optional/error local but found {other:?}"
                    ),
                    ))
                }
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::ConstructLinear { kind, elements, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let elements = render_local_list_with_moves(
                workspace,
                type_table,
                package_identity,
                routine,
                elements,
                move_hints,
                execution,
            )?;
            let expression = match kind {
                LoweredLinearKind::Array => format!("[{elements}]"),
                LoweredLinearKind::Vector => {
                    format!("rt_model::FolVec::from_items(vec![{elements}])")
                }
                LoweredLinearKind::Sequence => {
                    format!("rt_model::FolSeq::from_items(vec![{elements}])")
                }
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::ConstructSet { members, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let members = render_local_list_with_moves(
                workspace,
                type_table,
                package_identity,
                routine,
                members,
                move_hints,
                execution,
            )?;
            Ok(format!(
                "{result} = rt_model::FolSet::from_items(vec![{members}]);"
            ))
        }
        LoweredInstrKind::ConstructMap { entries, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let entries = entries
                .iter()
                .map(|(key, value)| Ok(format!("({}, {})", transfer(*key)?, transfer(*value)?)))
                .collect::<BackendResult<Vec<_>>>()?
                .join(", ");
            Ok(format!(
                "{result} = rt_model::FolMap::from_pairs(vec![{entries}]);"
            ))
        }
        LoweredInstrKind::ConstructRelation { tuples, .. } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let tuples = tuples
                .iter()
                .map(|tuple| {
                    let values = tuple
                        .iter()
                        .map(|value| transfer(*value))
                        .collect::<BackendResult<Vec<_>>>()?;
                    Ok(match values.as_slice() {
                        [single] => single.clone(),
                        _ => format!("({})", values.join(", ")),
                    })
                })
                .collect::<BackendResult<Vec<_>>>()?
                .join(", ");
            Ok(format!(
                "{result} = fol_runtime::logic::Relation::from_iter([{tuples}]);"
            ))
        }
        LoweredInstrKind::RelationOp {
            base,
            field,
            op,
            values,
        } => {
            use fol_lower::RelationOp;
            let read_only = matches!(op, RelationOp::Has | RelationOp::Len);
            let path: Vec<fol_lower::LoweredPlaceProj> = field
                .iter()
                .map(|name| fol_lower::LoweredPlaceProj::Field(name.clone()))
                .collect();
            let (_, place) = render_place_reference(
                workspace,
                type_table,
                package_identity,
                routine,
                *base,
                &path,
                !read_only,
                false,
                if read_only {
                    "relation read"
                } else {
                    "relation mutation"
                },
            )?;
            let values = values
                .iter()
                .map(|value| transfer(*value))
                .collect::<BackendResult<Vec<_>>>()?;
            let tuple = match values.as_slice() {
                [single] => single.clone(),
                _ => format!("({})", values.join(", ")),
            };
            match op {
                RelationOp::Add => Ok(format!("({place}).add({tuple});")),
                RelationOp::Remove => Ok(format!("({place}).remove(&{tuple});")),
                RelationOp::Has => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = ({place}).has(&{tuple});"))
                }
                RelationOp::Len => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = ({place}).len() as rt::FolInt;"))
                }
            }
        }
        LoweredInstrKind::Query(q) => {
            let fol_lower::LoweredQuery {
                relation,
                rel_args,
                args,
                free_mask,
            } = q.as_ref();
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let bound = args
                .iter()
                .map(|arg| transfer(*arg))
                .collect::<BackendResult<Vec<_>>>()?;
            let arity = bound.len() + free_mask.count_ones() as usize;
            let relation = match relation {
                fol_lower::LoweredQueryRelation::Value(local) => {
                    format!("&{}", render_local_name(package_identity, routine, *local)?)
                }
                fol_lower::LoweredQueryRelation::Rules { package, relation } => {
                    let workspace = workspace.ok_or_else(|| {
                        BackendError::new(
                            BackendErrorKind::InvalidInput,
                            "a rule-set query requires workspace context",
                        )
                    })?;
                    let logic = workspace
                        .package(package)
                        .and_then(|package| package.logic.as_ref())
                        .ok_or_else(|| {
                            BackendError::new(
                                BackendErrorKind::InvalidInput,
                                "a rule-set query names a package without a relation table",
                            )
                        })?;
                    let cached = crate::logic::stratum_of(logic, *relation)
                        .is_some_and(|stratum| stratum.cached);
                    let rel_args = rel_args
                        .iter()
                        .map(|arg| {
                            Ok(format!(
                                "&{}",
                                render_local_name(package_identity, routine, *arg)?
                            ))
                        })
                        .collect::<BackendResult<Vec<_>>>()?
                        .join(", ");
                    let call = format!(
                        "{}::relation_{}({rel_args})",
                        crate::logic::logic_module_path(package),
                        relation.0
                    );
                    if cached {
                        call
                    } else {
                        format!("&{call}")
                    }
                }
            };
            Ok(format!(
                "{result} = {};",
                crate::logic::render_query(&relation, arity, &bound, *free_mask)
            ))
        }
        LoweredInstrKind::IndexAccess { container, index } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let result_type = instruction
                .result
                .and_then(|result| routine.locals.get(result))
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "index result local does not retain a lowered type",
                    )
                })?;
            if type_table.moves_on_transfer(result_type) {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "move-only index results require an explicit removal operation; clone-based index reads are not supported",
                ));
            }
            let container_name =
                render_borrow_or_local_name(type_table, package_identity, routine, *container)?;
            let index_name = render_local_name(package_identity, routine, *index)?;
            let container_local = routine.locals.get(*container).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("lowered local {:?} is missing", container),
                )
            })?;
            let Some(type_id) = container_local.type_id else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "index container local {:?} does not have a lowered type",
                        container
                    ),
                ));
            };
            let (runtime_type, container_ref) =
                observed_storage_reference(type_table, type_id, &container_name);
            let proven_safe = routine.proven_safe_instrs.contains(&instruction.id);
            let elem_is_copy = crate::types::type_is_copy(workspace, type_table, result_type);
            if let Some((slice_var, _)) = super::hoisted_slice_for(*container) {
                let expression = match (proven_safe, elem_is_copy) {
                    (true, true) => {
                        format!(
                            "unsafe {{ *rt::slice_get_ref_unchecked({slice_var}, {index_name}) }}"
                        )
                    }
                    (true, false) => {
                        format!("unsafe {{ rt::slice_get_ref_unchecked({slice_var}, {index_name}) }}.clone()")
                    }
                    (false, true) => format!("*rt::slice_get_ref({slice_var}, {index_name})"),
                    (false, false) => {
                        format!("rt::slice_get_ref({slice_var}, {index_name}).clone()")
                    }
                };
                return Ok(format!("{result} = {expression};"));
            }
            let expression = match type_table.get(runtime_type) {
                Some(LoweredType::Array { .. }) => match (proven_safe, elem_is_copy) {
                    (true, true) => {
                        format!("unsafe {{ *rt::arr_get_ref_unchecked({container_ref}, {index_name}) }}")
                    }
                    (true, false) => {
                        format!("unsafe {{ rt::arr_get_ref_unchecked({container_ref}, {index_name}) }}.clone()")
                    }
                    (false, true) => format!("*rt::arr_get_ref({container_ref}, {index_name})"),
                    (false, false) => format!("rt::arr_get_ref({container_ref}, {index_name}).clone()"),
                },
                Some(LoweredType::Vector { .. }) => match (proven_safe, elem_is_copy) {
                    (true, true) => {
                        format!("unsafe {{ *rt::vec_get_ref_unchecked({container_ref}, {index_name}) }}")
                    }
                    (true, false) => {
                        format!("unsafe {{ rt::vec_get_ref_unchecked({container_ref}, {index_name}) }}.clone()")
                    }
                    (false, true) => format!("*rt::vec_get_ref({container_ref}, {index_name})"),
                    (false, false) => format!("rt::vec_get_ref({container_ref}, {index_name}).clone()"),
                },
                Some(LoweredType::Sequence { .. }) => match (proven_safe, elem_is_copy) {
                    (true, true) => {
                        format!("unsafe {{ *rt::seq_get_ref_unchecked({container_ref}, {index_name}) }}")
                    }
                    (true, false) => {
                        format!("unsafe {{ rt::seq_get_ref_unchecked({container_ref}, {index_name}) }}.clone()")
                    }
                    (false, true) => format!("*rt::seq_get_ref({container_ref}, {index_name})"),
                    (false, false) => format!("rt::seq_get_ref({container_ref}, {index_name}).clone()"),
                },
                Some(LoweredType::Set { .. }) if reads_set_position(type_table, routine, instruction) => {
                    format!(
                        "rt::require({}.at({container_ref}, {index_name}))",
                        set_walk_name(instruction)
                    )
                }
                Some(LoweredType::Set { .. }) => format!(
                    "rt::require(rt::index_set({container_ref}, {index_name}.clone())).clone()"
                ),
                // One column is the element itself; wider tuples become the
                // positional record `{ c0, c1, ... }` the loop binder holds.
                Some(LoweredType::Relation { columns }) if columns.len() == 1 => format!(
                    "rt::require({}.at({container_ref}, {index_name}.clone()))",
                    relation_walk_name(instruction)
                ),
                Some(LoweredType::Relation { columns }) => {
                    let record = crate::types::render_rust_type_in_workspace(
                        workspace,
                        type_table,
                        result_type,
                    )?;
                    let fields = (0..columns.len())
                        .map(|column| format!("c{column}: row.{column}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "{{ let row = rt::require({}.at({container_ref}, {index_name}.clone())); {record} {{ {fields} }} }}",
                        relation_walk_name(instruction)
                    )
                }
                Some(LoweredType::Map { .. }) => format!(
                    "rt::require(rt::lookup_map({container_ref}, &{index_name})).clone()"
                ),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("index emission expected array/vector/sequence/set/map local but found {other:?}"),
                    ))
                }
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::SliceAccess {
            container,
            start,
            end,
        } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let result_type = instruction
                .result
                .and_then(|result| routine.locals.get(result))
                .and_then(|local| local.type_id)
                .ok_or_else(|| {
                    BackendError::new(
                        BackendErrorKind::InvalidInput,
                        "slice result local does not retain a lowered type",
                    )
                })?;
            if type_table.moves_on_transfer(result_type) {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "move-only slice results are not supported; slice emission would clone unique ownership",
                ));
            }
            let container_name =
                render_borrow_or_local_name(type_table, package_identity, routine, *container)?;
            let start_name = render_local_name(package_identity, routine, *start)?;
            let end_name = render_local_name(package_identity, routine, *end)?;
            let container_local = routine.locals.get(*container).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!("lowered local {:?} is missing", container),
                )
            })?;
            let Some(type_id) = container_local.type_id else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "slice container local {:?} does not have a lowered type",
                        container
                    ),
                ));
            };
            let (runtime_type, container_ref) =
                observed_storage_reference(type_table, type_id, &container_name);
            let expression = match type_table.get(runtime_type) {
                Some(LoweredType::Vector { .. }) => format!(
                    "rt::require(rt::slice_vec({container_ref}, {start_name}.clone(), {end_name}.clone()))"
                ),
                Some(LoweredType::Sequence { .. }) => format!(
                    "rt::require(rt::slice_seq({container_ref}, {start_name}.clone(), {end_name}.clone()))"
                ),
                other => {
                    return Err(BackendError::new(
                        BackendErrorKind::InvalidInput,
                        format!("slice emission expected vector/sequence local but found {other:?}"),
                    ))
                }
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::ConstructRecord { type_id, fields } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (type_identity, type_decl) = resolve_type_decl(workspace, *type_id)?;
            let type_name = render_type_path(workspace, type_identity, type_decl)?;
            let rendered_fields = fields
                .iter()
                .map(|(field, local)| {
                    Ok(format!(
                        "{}: {}",
                        crate::escape_rust_field_ident(field),
                        transfer(*local)?
                    ))
                })
                .collect::<BackendResult<Vec<_>>>()?
                .join(", ");
            // An imported record may be built from only the fields FOL can
            // name: the rest have no FOL literal (an opaque pointer, a wide
            // char array), so a partial initializer defaults them. The struct
            // impls `Default`, so `..Default::default()` fills the gap -- and
            // it is emitted only when there is a gap, so a complete literal on
            // a record whose Default was pruned still compiles.
            let complete = matches!(
                type_table.get(*type_id),
                Some(LoweredType::ForeignRecord { fields: layout, .. })
                    if layout.len() == fields.len()
            );
            if matches!(
                type_table.get(*type_id),
                Some(LoweredType::ForeignRecord { .. })
            ) && !complete
            {
                let sep = if fields.is_empty() { "" } else { ", " };
                return Ok(format!(
                    "{result} = {type_name} {{ {rendered_fields}{sep}..Default::default() }};"
                ));
            }
            Ok(format!("{result} = {type_name} {{ {rendered_fields} }};"))
        }
        LoweredInstrKind::ConstructEntry {
            type_id,
            variant,
            payload,
        } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (type_identity, type_decl) = resolve_type_decl(workspace, *type_id)?;
            let type_name = render_type_path(workspace, type_identity, type_decl)?;
            let variant = crate::escape_rust_field_ident(variant);
            let expression = match payload {
                Some(payload) => format!("{type_name}::{variant}({})", transfer(*payload)?),
                None => format!("{type_name}::{variant}"),
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::BinaryOp { op, left, right } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let left_id = *left;
            let is_cmp = matches!(
                op,
                LoweredBinaryOp::Eq
                    | LoweredBinaryOp::Ne
                    | LoweredBinaryOp::Lt
                    | LoweredBinaryOp::Le
                    | LoweredBinaryOp::Gt
                    | LoweredBinaryOp::Ge
            );
            let rhs_is_str_concat = matches!(op, LoweredBinaryOp::Add)
                && routine
                    .locals
                    .get(*right)
                    .and_then(|local| local.type_id)
                    .is_some_and(|ty| match type_table.get(ty) {
                        Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str)) => true,
                        Some(LoweredType::Borrowed { inner, .. }) => matches!(
                            type_table.get(*inner),
                            Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str))
                        ),
                        _ => false,
                    });
            let (left, right) = if is_cmp {
                (
                    render_comparison_operand(type_table, package_identity, routine, left_id)?,
                    render_comparison_operand(type_table, package_identity, routine, *right)?,
                )
            } else if rhs_is_str_concat {
                let left_expr = render_operator_operand(
                    workspace,
                    type_table,
                    package_identity,
                    routine,
                    left_id,
                )?;
                let right_name =
                    render_borrow_or_local_name(type_table, package_identity, routine, *right)?;
                let right_is_borrowed = routine
                    .locals
                    .get(*right)
                    .and_then(|local| local.type_id)
                    .is_some_and(|ty| {
                        matches!(type_table.get(ty), Some(LoweredType::Borrowed { .. }))
                    });
                let right_expr = if right_is_borrowed {
                    right_name
                } else {
                    format!("&{right_name}")
                };
                (left_expr, right_expr)
            } else {
                (
                    render_operator_operand(
                        workspace,
                        type_table,
                        package_identity,
                        routine,
                        left_id,
                    )?,
                    render_operator_operand(
                        workspace,
                        type_table,
                        package_identity,
                        routine,
                        *right,
                    )?,
                )
            };
            let safe_int_arith = routine.proven_safe_instrs.contains(&instruction.id)
                && !rhs_is_str_concat
                && !operand_is_float(type_table, routine, left_id);
            let expression = match op {
                LoweredBinaryOp::Add if safe_int_arith => {
                    format!("({left}).wrapping_add({right})")
                }
                LoweredBinaryOp::Sub if safe_int_arith => {
                    format!("({left}).wrapping_sub({right})")
                }
                LoweredBinaryOp::Mul if safe_int_arith => {
                    format!("({left}).wrapping_mul({right})")
                }
                LoweredBinaryOp::Add => format!("{left} + {right}"),
                LoweredBinaryOp::Sub => format!("{left} - {right}"),
                LoweredBinaryOp::Mul => format!("{left} * {right}"),
                // Integer division/modulo fault on a zero divisor; the rt
                // helpers present that as a fol runtime fault instead of a
                // raw Rust panic pointing into generated code. Float forms
                // keep the plain operators (they yield inf/NaN, no fault).
                LoweredBinaryOp::Div => {
                    if operand_is_float(type_table, routine, left_id) {
                        format!("{left} / {right}")
                    } else if safe_int_arith {
                        format!("unsafe {{ rt::div_int_unchecked({left}, {right}) }}")
                    } else {
                        format!("rt::div_int({left}, {right})")
                    }
                }
                LoweredBinaryOp::Mod => {
                    if operand_is_float(type_table, routine, left_id) {
                        format!("{left} % {right}")
                    } else if safe_int_arith {
                        format!("unsafe {{ rt::mod_int_unchecked({left}, {right}) }}")
                    } else {
                        format!("rt::mod_int({left}, {right})")
                    }
                }
                LoweredBinaryOp::Pow => {
                    if operand_is_float(type_table, routine, left_id) {
                        format!("rt::pow_float({left}, {right})")
                    } else {
                        format!("rt::pow({left}, {right})")
                    }
                }
                LoweredBinaryOp::Eq => format!("{left} == {right}"),
                LoweredBinaryOp::Ne => format!("{left} != {right}"),
                LoweredBinaryOp::Lt => format!("{left} < {right}"),
                LoweredBinaryOp::Le => format!("{left} <= {right}"),
                LoweredBinaryOp::Gt => format!("{left} > {right}"),
                LoweredBinaryOp::Ge => format!("{left} >= {right}"),
                LoweredBinaryOp::And => format!("{left} && {right}"),
                LoweredBinaryOp::Or => format!("{left} || {right}"),
                LoweredBinaryOp::Xor => format!("{left} ^ {right}"),
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::UnaryOp { op, operand } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand = render_operator_operand(
                workspace,
                type_table,
                package_identity,
                routine,
                *operand,
            )?;
            let expression = match op {
                LoweredUnaryOp::Neg => format!("-{operand}"),
                LoweredUnaryOp::Not => format!("!{operand}"),
            };
            Ok(format!("{result} = {expression};"))
        }
        LoweredInstrKind::Cast {
            operand,
            target_type,
        } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let operand = render_operator_operand(
                workspace,
                type_table,
                package_identity,
                routine,
                *operand,
            )?;
            let target =
                crate::types::render_rust_type_in_workspace(workspace, type_table, *target_type)?;
            Ok(format!("{result} = {operand} as {target};"))
        }
        LoweredInstrKind::RoutineRef { routine: callee } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            if !callee_decl.mutex_params.is_empty() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "routines with mux[T] parameters cannot be emitted as first-class routine references",
                ));
            }
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            if execution == TargetExecution::Freestanding {
                let value = portable::inline_constructor(
                    type_table,
                    &[],
                    callee_decl.params.len(),
                    &callee_name,
                )?;
                return Ok(format!("{result} = {value};"));
            }
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "routine values are not supported on portable targets",
                ));
            }
            let callee_has_borrow = callee_decl
                .signature
                .and_then(|sig| type_table.get(sig))
                .and_then(|ty| match ty {
                    fol_lower::LoweredType::Routine(sig) => Some(sig),
                    _ => None,
                })
                .is_some_and(|sig| {
                    sig.params
                        .iter()
                        .any(|param| type_table.contains_borrowed(*param))
                });
            if callee_has_borrow {
                let arity = callee_decl.params.len();
                let args = (0..arity)
                    .map(|index| format!("__p{index}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Ok(format!(
                    "{result} = std::rc::Rc::new(move |{args}| {callee_name}({args}));"
                ));
            }
            Ok(format!("{result} = std::rc::Rc::new({callee_name});"))
        }
        LoweredInstrKind::ClosureRef {
            routine: callee,
            env,
        } => {
            let result = rendered_result_local(package_identity, routine, instruction)?;
            let (callee_identity, callee_decl) = resolve_routine_decl(workspace, *callee)?;
            let callee_name = render_routine_path(workspace, callee_identity, callee_decl)?;
            let signature_id = callee_decl.signature.ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "closure routine '{}' is missing a lowered signature",
                        callee_decl.name
                    ),
                )
            })?;
            let Some(fol_lower::LoweredType::Routine(signature)) = type_table.get(signature_id)
            else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "closure routine '{}' signature is not a routine type",
                        callee_decl.name
                    ),
                ));
            };
            let env_names = env
                .iter()
                .map(|local_id| {
                    render_borrow_or_local_name(type_table, package_identity, routine, *local_id)
                })
                .collect::<BackendResult<Vec<_>>>()?;
            let visible_params = signature.params.get(env.len()..).ok_or_else(|| {
                BackendError::new(
                    BackendErrorKind::InvalidInput,
                    format!(
                        "closure routine '{}' has fewer parameters than captured values",
                        callee_decl.name
                    ),
                )
            })?;
            if execution == TargetExecution::Freestanding {
                let captures = signature.params[..env.len()]
                    .iter()
                    .copied()
                    .zip(env_names)
                    .collect::<Vec<_>>();
                let value = portable::inline_constructor(
                    type_table,
                    &captures,
                    visible_params.len(),
                    &callee_name,
                )?;
                return Ok(format!("{result} = {value};"));
            }
            if execution.is_portable() {
                return Err(BackendError::new(
                    BackendErrorKind::Unsupported,
                    "closure values are not supported on portable targets",
                ));
            }
            let visible_has_borrow = visible_params
                .iter()
                .any(|type_id| type_table.contains_borrowed(*type_id));
            let closure_params = if visible_has_borrow {
                (0..visible_params.len())
                    .map(|index| format!("__p{index}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                visible_params
                    .iter()
                    .enumerate()
                    .map(|(index, type_id)| {
                        crate::types::render_rust_type_in_workspace(workspace, type_table, *type_id)
                            .map(|rendered| format!("__p{index}: {rendered}"))
                    })
                    .collect::<BackendResult<Vec<_>>>()?
                    .join(", ")
            };
            let env_types = &signature.params[..env.len()];
            let mut env_args = Vec::with_capacity(env_names.len());
            let mut fallback_cache = None;
            for (name, &type_id) in env_names.iter().zip(env_types.iter()) {
                if crate::types::type_is_copy(workspace, type_table, type_id) {
                    env_args.push(name.clone());
                } else {
                    let cache = match type_cache.as_deref_mut() {
                        Some(cache) => cache,
                        None => fallback_cache
                            .get_or_insert_with(crate::types::TypeRenderCache::for_trait_flags),
                    };
                    if capture_is_non_clone(workspace, type_table, type_id, cache) {
                        return Err(BackendError::new(
                            BackendErrorKind::Unsupported,
                            format!(
                                "closure '{}' cannot capture non-Clone value '{name}'",
                                callee_decl.name
                            ),
                        ));
                    }
                    env_args.push(format!("{name}.clone()"));
                }
            }
            let call_args = env_args
                .into_iter()
                .chain((0..visible_params.len()).map(|index| format!("__p{index}")))
                .collect::<Vec<_>>()
                .join(", ");
            Ok(format!(
                "{result} = std::rc::Rc::new(move |{closure_params}| {callee_name}({call_args}));"
            ))
        }
        LoweredInstrKind::CallIndirect {
            callee,
            args,
            error_type: _,
        } => {
            let callee_name =
                render_borrow_or_local_name(type_table, package_identity, routine, *callee)?;
            let args = args
                .iter()
                .map(|local_id| transfer(*local_id))
                .collect::<BackendResult<Vec<_>>>()?;
            let call = if execution == TargetExecution::Freestanding {
                format!("{callee_name}.call({})", portable::tuple(&args))
            } else {
                format!("({callee_name}.as_ref())({})", args.join(", "))
            };
            match instruction.result {
                Some(_) => {
                    let result = rendered_result_local(package_identity, routine, instruction)?;
                    Ok(format!("{result} = {call};"))
                }
                None => Ok(format!("{call};")),
            }
        }
    }
}

/// Whether a lowered local carries the builtin float type. Arithmetic render
/// arms use this to pick float operators over the faulting integer helpers;
/// an untyped local falls back to the integer form, matching the historical
/// `pow` dispatch.
fn capture_is_non_clone(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
    cache: &mut crate::types::TypeRenderCache,
) -> bool {
    if matches!(
        type_table.get(type_id),
        Some(LoweredType::Borrowed { mutable: true, .. })
    ) {
        return true;
    }
    if let Some(workspace) = workspace {
        return cache
            .flags_for(workspace, type_table, type_id)
            .has_non_clone;
    }
    matches!(
        type_table.get(type_id),
        Some(
            LoweredType::ForeignHandle { .. }
                | LoweredType::Channel { .. }
                | LoweredType::ChannelReceiver { .. }
                | LoweredType::Eventual { .. }
        )
    )
}

fn operand_is_float(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    local: fol_lower::LoweredLocalId,
) -> bool {
    routine
        .locals
        .get(local)
        .and_then(|local| local.type_id)
        .is_some_and(|type_id| {
            matches!(
                type_table.get(type_id),
                Some(LoweredType::Builtin(fol_lower::LoweredBuiltinType::Float(
                    _
                )))
            )
        })
}

/// The integer width an instruction writes into. `.widen(...)` emits a cast to
/// its destination type, which the intrinsic name alone does not carry.
fn result_int_width(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    instruction: &LoweredInstr,
) -> BackendResult<fol_types::IntWidth> {
    instruction
        .result
        .and_then(|local_id| routine.locals.get(local_id))
        .and_then(|local| local.type_id)
        .and_then(|type_id| type_table.get(type_id))
        .and_then(|lowered| match lowered {
            LoweredType::Builtin(fol_lower::LoweredBuiltinType::Int(width)) => Some(*width),
            _ => None,
        })
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                "a width conversion must write into an integer local",
            )
        })
}

/// How one local carries a foreign handle across the adapter boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HandlePassing {
    /// The FOL value owns the handle and gives the address up.
    Owned,
    /// The FOL value is a loan and only lends the address.
    Borrowed,
}

/// Whether a local is a foreign handle, and in which of the two forms.
///
/// Read off the lowered type rather than the routine's ABI record, so the
/// answer is the same one the emitted Rust type is built from and the two
/// cannot disagree.
fn handle_passing(
    type_table: &fol_lower::LoweredTypeTable,
    routine: &fol_lower::LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> Option<HandlePassing> {
    let type_id = routine.locals.get(local_id)?.type_id?;
    match type_table.get(type_id)? {
        fol_lower::LoweredType::ForeignHandle { .. } => Some(HandlePassing::Owned),
        fol_lower::LoweredType::Borrowed { inner, .. } => matches!(
            type_table.get(*inner),
            Some(fol_lower::LoweredType::ForeignHandle { .. })
        )
        .then_some(HandlePassing::Borrowed),
        _ => None,
    }
}

/// Whether a paired buffer is lent mutably.
///
/// A provider that writes through the address needs a mutable loan on FOL's
/// side too; the const-ness the header declared is what decided which.
fn buffer_is_mutable(
    type_table: &fol_lower::LoweredTypeTable,
    routine: &fol_lower::LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> bool {
    let Some(Some(type_id)) = routine.locals.get(local_id).map(|local| local.type_id) else {
        return false;
    };
    matches!(
        type_table.get(type_id),
        Some(fol_lower::LoweredType::Borrowed { mutable: true, .. })
    )
}

/// Whether a buffer argument is a list of lent handles rather than scalars.
fn buffer_record_element(
    type_table: &fol_lower::LoweredTypeTable,
    routine: &fol_lower::LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> Option<(String, String)> {
    let type_id = routine.locals.get(local_id)?.type_id?;
    let vector = match type_table.get(type_id) {
        Some(fol_lower::LoweredType::Borrowed { inner, .. }) => *inner,
        _ => type_id,
    };
    let fol_lower::LoweredType::Vector { element_type } = type_table.get(vector)? else {
        return None;
    };
    match type_table.get(*element_type) {
        Some(fol_lower::LoweredType::ForeignRecord { alias, name, .. }) => {
            Some((alias.clone(), name.clone()))
        }
        _ => None,
    }
}

fn buffer_holds_handles(
    type_table: &fol_lower::LoweredTypeTable,
    routine: &fol_lower::LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
) -> bool {
    let Some(Some(type_id)) = routine.locals.get(local_id).map(|local| local.type_id) else {
        return false;
    };
    let vector = match type_table.get(type_id) {
        Some(fol_lower::LoweredType::Borrowed { inner, .. }) => *inner,
        _ => type_id,
    };
    let Some(fol_lower::LoweredType::Vector { element_type }) = type_table.get(vector) else {
        return false;
    };
    let element = match type_table.get(*element_type) {
        Some(fol_lower::LoweredType::Borrowed { inner, .. }) => *inner,
        _ => *element_type,
    };
    matches!(
        type_table.get(element),
        Some(fol_lower::LoweredType::ForeignHandle { .. })
    )
}

/// One position in a trampoline's `extern "C"` signature.
///
/// Everywhere else a handle is `rt::FolHandle`, and values convert across the
/// adapter boundary with `as_raw`. Here there is no value to convert: this
/// signature and the adapter's parameter must be the *same* Rust type or
/// neither compiles, because Rust does not cast between function-pointer types
/// and this tree contains no `transmute`.
///
/// The adapter re-exports the provider's own pointee under a name derived from
/// the domain, and this spells that -- reached through the adapter crate, which
/// is the only one the generated crate depends on.
fn extern_signature_type(
    type_table: &fol_lower::LoweredTypeTable,
    type_id: fol_lower::LoweredTypeId,
) -> BackendResult<String> {
    match type_table.get(type_id) {
        Some(fol_lower::LoweredType::ForeignHandle { alias, domain }) => Ok(format!(
            "*mut {}::{}::{}",
            crate::mangle::FOREIGN_ADAPTER_CRATE,
            crate::mangle::foreign_adapter_module_name(alias),
            fol_abi::handle_pointee_alias(domain),
        )),
        // Text the provider hands back arrives as its own pointer; the copy
        // the closure receives is made inside the trampoline.
        Some(fol_lower::LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str)) => {
            Ok("*const core::ffi::c_char".to_string())
        }
        // A list of text likewise: the provider's array of pointers, walked
        // and copied inside the trampoline.
        Some(fol_lower::LoweredType::Vector { element_type })
            if matches!(
                type_table.get(*element_type),
                Some(fol_lower::LoweredType::Builtin(
                    fol_lower::LoweredBuiltinType::Str
                ))
            ) =>
        {
            Ok("*mut *const core::ffi::c_char".to_string())
        }
        // A lent handle is the same provider pointer; the loan is FOL's
        // view of it, built inside the trampoline.
        Some(fol_lower::LoweredType::Borrowed { inner, .. })
            if matches!(
                type_table.get(*inner),
                Some(fol_lower::LoweredType::ForeignHandle { .. })
            ) =>
        {
            extern_signature_type(type_table, *inner)
        }
        _ => crate::types::render_rust_type(type_table, type_id),
    }
}

/// The `extern "C"` shim a provider calls back through.
///
/// C takes a bare function pointer, and a Rust closure is not one: it carries
/// an environment. The shim is the bridge -- a monomorphic `extern "C" fn` that
/// recovers the closure from the context pointer FOL passed alongside it and
/// calls it.
///
/// Two rules the plan names are enforced here rather than documented:
///
/// - **The context is validated.** A null one means the provider called back
///   outside the call that lent the closure, and there is no value that would
///   be a true answer, so the process ends.
/// - **A panic is contained.** Unwinding out of `extern "C"` is undefined, and
///   a callback has no status channel to report through, so a panic also ends
///   the process rather than returning something nobody computed.
#[allow(clippy::too_many_arguments)]
fn render_callback_trampoline(
    type_table: &fol_lower::LoweredTypeTable,
    routine: &fol_lower::LoweredRoutine,
    local_id: fol_lower::LoweredLocalId,
    symbol: &str,
    index: usize,
    has_context: bool,
    context_type: &str,
    context_last: bool,
    kept: bool,
    keeper_context: bool,
) -> BackendResult<String> {
    let type_id = routine
        .locals
        .get(local_id)
        .and_then(|local| local.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("the callback passed to '{symbol}' lost its lowered type"),
            )
        })?;
    let Some(fol_lower::LoweredType::Routine(signature)) = type_table.get(type_id) else {
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("the callback passed to '{symbol}' is not a routine value"),
        ));
    };

    let closure_type = crate::types::render_rust_type(type_table, type_id)?;
    let mut params = Vec::new();
    let mut forwarded = Vec::new();
    for (index, param) in signature.params.iter().enumerate() {
        let rendered = extern_signature_type(type_table, *param)?;
        params.push(format!("__fol_a{index}: {rendered}"));
        // A handle arrives as the provider's own pointer and the closure takes
        // FOL's. Adopting rather than cloning would owe a release the provider
        // still owns, so it is rebuilt as the borrowed view the closure needs.
        forwarded.push(match type_table.get(*param) {
            Some(fol_lower::LoweredType::ForeignHandle { .. }) => {
                format!("rt::FolHandle::from_raw(__fol_a{index}.cast())")
            }
            Some(fol_lower::LoweredType::Builtin(fol_lower::LoweredBuiltinType::Str)) => {
                format!("unsafe {{ rt::callback_text(__fol_a{index}, {symbol:?}) }}.into()")
            }
            Some(fol_lower::LoweredType::Vector { element_type })
                if matches!(
                    type_table.get(*element_type),
                    Some(fol_lower::LoweredType::Builtin(
                        fol_lower::LoweredBuiltinType::Str
                    ))
                ) =>
            {
                format!(
                    "unsafe {{ rt::callback_text_list(__fol_a{index}.cast_const(), {symbol:?}) }}\
                     .into_iter().map(rt_model::FolStr::from).collect::<Vec<_>>().into()"
                )
            }
            Some(fol_lower::LoweredType::Borrowed { inner, .. })
                if matches!(
                    type_table.get(*inner),
                    Some(fol_lower::LoweredType::ForeignHandle { .. })
                ) =>
            {
                format!("&rt::FolHandle::from_raw(__fol_a{index}.cast())")
            }
            _ => format!("__fol_a{index}"),
        });
    }
    let params = params.join(", ");
    let forwarded = forwarded.join(", ");
    let result = match signature.return_type {
        Some(return_type) => format!(" -> {}", extern_signature_type(type_table, return_type)?),
        None => String::new(),
    };
    // The closure hands back FOL's handle; the provider is waiting for its own
    // pointer. Same address, and the cast is on a value, which is the whole
    // reason the signatures had to agree first.
    let result_cast = match signature.return_type {
        Some(return_type)
            if matches!(
                type_table.get(return_type),
                Some(fol_lower::LoweredType::ForeignHandle { .. })
            ) =>
        {
            ".as_raw().cast()"
        }
        _ => "",
    };

    // The symbol as a Rust string literal, so the runtime message names the
    // provider routine that called back.
    let named = format!("{symbol:?}");
    // A provider with no context -- `qsort`'s comparator, `lua_CFunction` --
    // still recovers its closure from the slot below. The context was never
    // how the closure was found; it was a signal that the call was live, and
    // the slot carries that on its own. It sits where the provider hands it
    // back: first, or last after every argument the closure receives.
    let context = format!("__fol_context: {context_type}");
    let (params, context_check) = if has_context {
        let params = match (context_last, params.is_empty()) {
            (_, true) => context.to_string(),
            (true, false) => format!("{params}, {context}"),
            (false, false) => format!("{context}, {params}"),
        };
        (
            params,
            format!(
                "\x20       if __fol_context.is_null() {{ rt::callback_context_invalid({named}); }}\n"
            ),
        )
    } else {
        (params, String::new())
    };
    // A kept closure is the one case the context *is* how the closure is
    // found: it points at the box `rt::callback_keep` owns under the keeper,
    // live until that handle is released. There is no call window to check,
    // so there is no slot; the null check above is the whole validation.
    if kept {
        // The keeper is the key: either the context the provider hands back,
        // which FOL filled with the keeper's address, or the callback's own
        // first argument when that is the keeper's handle. A lookup that
        // finds nothing is a keeper that was released, or an address that
        // never was one -- and both are the out-of-scope refusal.
        let keeper = if keeper_context {
            "__fol_a0.cast::<core::ffi::c_void>()"
        } else {
            "__fol_context.cast::<core::ffi::c_void>()"
        };
        return Ok(format!(
            "    unsafe extern \"C\" fn __fol_trampoline_{index}(\
             {params}){result} {{\n\
             {context_check}\
             \x20       let __fol_closure = rt::callback_kept_at::<{closure_type}>(\
             {keeper}, (&__FOL_SITE_{index} as *const u8) as usize);\n\
             \x20       let Some(__fol_closure) = __fol_closure else {{\n\
             \x20           rt::callback_invoked_out_of_scope({named});\n\
             \x20       }};\n\
             \x20       match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| \
             __fol_closure({forwarded}))) {{\n\
             \x20           Ok(__fol_value) => __fol_value{result_cast},\n\
             \x20           Err(_) => rt::callback_panicked({named}),\n\
             \x20       }}\n\
             \x20   }}\n"
        ));
    }
    // The closure reaches the trampoline through a thread-local slot rather
    // than through the context pointer, and that is the whole safety property
    // here. The context is a pointer to a stack local: dereferencing it works
    // while the call is on the stack and reads reused memory afterwards, so a
    // provider that stashed the callback and invoked it later would run a
    // closure that no longer exists, silently.
    //
    // The slot is filled for the duration of the call and restored after, so
    // an invocation from outside that window finds it empty and is refused.
    // Being thread-local covers the other half at no extra cost: another
    // thread's slot was never filled, so a cross-thread invocation is refused
    // by the same check.
    //
    // Saved and restored rather than cleared, because the FOL closure may
    // itself call back into the same foreign routine; clearing would leave the
    // outer call's slot empty while it is still running.
    Ok(format!(
        "    thread_local! {{\n\
         \x20       static __FOL_CALLBACK_{index}: std::cell::RefCell<Option<{closure_type}>> =\n\
         \x20           const {{ std::cell::RefCell::new(None) }};\n\
         \x20   }}\n\
         \x20   unsafe extern \"C\" fn __fol_trampoline_{index}(\
         {params}){result} {{\n\
         {context_check}\
         \x20       // Cloned out rather than borrowed across the call: the\n\
         \x20       // closure may re-enter, and a live borrow would panic.\n\
         \x20       let __fol_closure = __FOL_CALLBACK_{index}.with(|__fol_slot| {{\n\
         \x20           __fol_slot.borrow().clone()\n\
         \x20       }});\n\
         \x20       let Some(__fol_closure) = __fol_closure else {{\n\
         \x20           rt::callback_invoked_out_of_scope({named});\n\
         \x20       }};\n\
         \x20       match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| \
         __fol_closure({forwarded}))) {{\n\
         \x20           Ok(__fol_value) => __fol_value{result_cast},\n\
         \x20           Err(_) => rt::callback_panicked({named}),\n\
         \x20       }}\n\
         \x20   }}\n"
    ))
}

#[cfg(test)]
mod tests {
    use crate::emit::{
        build_generated_crate_with_rustc, emit_generated_crate_skeleton,
        prepare_backend_build_paths, write_generated_crate,
    };
    use crate::testing::lowered_workspace_from_entry_path;
    use crate::{BackendBuildProfile, BackendSession, ResolvedTarget};
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn narrow_u64_max_preserves_u64_error_value() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fol_narrow_u64_max_{unique}"));
        fs::create_dir_all(&root).expect("fixture dir");
        let entry = root.join("main.fol");
        let source = r#"
pro[] main(): int = {
    var big: u64 = 18446744073709551615;
    var[mut] caught_u64: u64 = 0;
    var _s: i64 = .narrow(big) || on(err) {
        caught_u64 = err;
        0
    };
    var wide: int = 500;
    var[mut] caught_int: int = 0;
    var zero: u8 = 0;
    var _b: u8 = .narrow(wide) || on(err) {
        caught_int = err;
        zero
    };
    if (caught_u64 == 18446744073709551615 and caught_int == 500) {
        .echo("ok");
        return 0;
    } else {
        .echo("fail");
        return 1;
    };
};
"#;
        fs::write(&entry, source).expect("write fixture");
        let lowered = lowered_workspace_from_entry_path(&entry);
        let session = BackendSession::new(lowered);
        let artifact = emit_generated_crate_skeleton(&session).expect("generated crate");
        let paths = prepare_backend_build_paths(&root).expect("build paths");
        let crate_root =
            write_generated_crate(Path::new(&paths.build_root), &artifact).expect("write crate");
        let binary = build_generated_crate_with_rustc(
            &crate_root,
            &paths,
            &ResolvedTarget::host().expect("host target"),
            BackendBuildProfile::Release,
            crate::model::BackendProductKind::Executable,
            &[],
        )
        .expect("rustc build");
        let output = Command::new(&binary).output().expect("run binary");
        let _ = fs::remove_dir_all(&root);
        assert!(
            output.status.success(),
            "binary failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
    }
}
