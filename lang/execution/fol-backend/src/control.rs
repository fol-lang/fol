use crate::{mangle_local_name, BackendError, BackendErrorKind, BackendResult};
use fol_lower::{
    LoweredRoutine, LoweredSwitchCase, LoweredTerminator, LoweredType, LoweredTypeDeclKind,
    LoweredTypeId, LoweredTypeTable, LoweredVariantLayout, LoweredWorkspace,
};
use fol_resolver::PackageIdentity;

pub fn render_terminator(
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    terminator: &LoweredTerminator,
) -> BackendResult<String> {
    render_terminator_in_workspace(None, package_identity, type_table, routine, terminator)
}

pub fn render_terminator_in_workspace(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    terminator: &LoweredTerminator,
) -> BackendResult<String> {
    render_terminator_for_execution(
        workspace,
        package_identity,
        type_table,
        routine,
        terminator,
        fol_types::TargetExecution::Hosted,
    )
}

pub(crate) fn render_terminator_for_execution(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    terminator: &LoweredTerminator,
    execution: fol_types::TargetExecution,
) -> BackendResult<String> {
    match terminator {
        LoweredTerminator::Jump { target } => {
            Ok(format!("__fol_next_block = {}; continue;", target.0))
        }
        LoweredTerminator::Branch {
            condition,
            then_block,
            else_block,
        } => {
            let condition = render_local_name(package_identity, routine, *condition)?;
            Ok(format!(
                "if {condition} {{ __fol_next_block = {}; }} else {{ __fol_next_block = {}; }} continue;",
                then_block.0, else_block.0
            ))
        }
        LoweredTerminator::Switch {
            scrutinee,
            cases,
            default,
        } => render_switch_terminator(
            workspace,
            package_identity,
            type_table,
            routine,
            *scrutinee,
            cases,
            *default,
        ),
        LoweredTerminator::Return { value } => match value {
            Some(value) => {
                let value = crate::instructions::render_borrow_or_local_name(
                    type_table,
                    package_identity,
                    routine,
                    *value,
                )?;
                if routine_returns_recoverable(type_table, routine)? {
                    Ok(format!("return rt::FolRecover::ok({value});"))
                } else {
                    Ok(format!("return {value};"))
                }
            }
            None => {
                if routine_returns_recoverable(type_table, routine)? {
                    Ok("return rt::FolRecover::ok(());".to_string())
                } else {
                    Ok("return;".to_string())
                }
            }
        },
        LoweredTerminator::Report { value } => match value {
            Some(value) => {
                let name = crate::instructions::render_borrow_or_local_name(
                    type_table,
                    package_identity,
                    routine,
                    *value,
                )?;
                let boxed = routine_error_type(type_table, routine)?.is_some_and(|err_ty| {
                    crate::types::should_box_recover_error(workspace, type_table, err_ty, execution)
                });
                if boxed {
                    Ok(format!("return rt::FolRecover::err(Box::new({name}));"))
                } else {
                    Ok(format!("return rt::FolRecover::err({name});"))
                }
            }
            None => Ok("return rt::FolRecover::err(());".to_string()),
        },
        LoweredTerminator::Panic { value } => match value {
            Some(value) => {
                let name = crate::instructions::render_borrow_or_local_name(
                    type_table,
                    package_identity,
                    routine,
                    *value,
                )?;
                Ok(format!("panic!(\"{{}}\", rt::render_echo(&{name}));"))
            }
            None => Ok("panic!(\"panic\");".to_string()),
        },
        LoweredTerminator::Unreachable => Ok("unreachable!();".to_string()),
    }
}

pub(crate) fn is_copy_payload_type(
    workspace: Option<&LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    type_id: LoweredTypeId,
) -> bool {
    crate::types::type_is_copy(workspace, type_table, type_id)
}

pub(crate) fn resolve_entry_switch_info<'a>(
    workspace: Option<&'a LoweredWorkspace>,
    type_table: &LoweredTypeTable,
    mut type_id: LoweredTypeId,
) -> BackendResult<(String, Option<&'a [LoweredVariantLayout]>)> {
    let mut deref_limit = 8;
    while deref_limit > 0 {
        deref_limit -= 1;
        match type_table.get(type_id) {
            Some(LoweredType::Borrowed { inner, .. } | LoweredType::Owned { inner }) => {
                type_id = *inner;
            }
            Some(LoweredType::Named {
                package, symbol, ..
            }) => {
                if let Some(decl) = workspace
                    .and_then(|ws| ws.package(package))
                    .and_then(|pkg| pkg.type_decls.get(symbol))
                {
                    if let LoweredTypeDeclKind::Alias { target_type } = &decl.kind {
                        type_id = *target_type;
                        continue;
                    }
                    if let LoweredTypeDeclKind::Entry { variants } = &decl.kind {
                        let rendered = crate::types::render_rust_type_in_workspace(
                            workspace, type_table, type_id,
                        )?;
                        return Ok((rendered, Some(variants.as_slice())));
                    }
                }
                break;
            }
            Some(LoweredType::Entry { .. }) => {
                let rendered =
                    crate::types::render_rust_type_in_workspace(workspace, type_table, type_id)?;
                let variants = workspace.and_then(|ws| {
                    ws.packages().find_map(|pkg| {
                        pkg.type_decls.values().find_map(|decl| {
                            if decl.runtime_type == type_id {
                                if let LoweredTypeDeclKind::Entry { variants } = &decl.kind {
                                    return Some(variants.as_slice());
                                }
                            }
                            None
                        })
                    })
                });
                return Ok((rendered, variants));
            }
            _ => break,
        }
    }
    Err(BackendError::new(
        BackendErrorKind::InvalidInput,
        format!(
            "entry switch scrutinee type {:?} did not resolve to an entry",
            type_id
        ),
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_switch_terminator(
    workspace: Option<&LoweredWorkspace>,
    package_identity: &PackageIdentity,
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
    scrutinee: fol_lower::LoweredLocalId,
    cases: &[(LoweredSwitchCase, fol_lower::LoweredBlockId)],
    default: Option<fol_lower::LoweredBlockId>,
) -> BackendResult<String> {
    let scrutinee_name = crate::instructions::render_borrow_or_local_name(
        type_table,
        package_identity,
        routine,
        scrutinee,
    )?;
    let scrutinee_type = routine
        .locals
        .get(scrutinee)
        .and_then(|local| local.type_id)
        .ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!("switch scrutinee {:?} has no lowered type", scrutinee),
            )
        })?;
    let is_entry = cases
        .first()
        .is_some_and(|(case, _)| matches!(case, LoweredSwitchCase::EntryVariant { .. }));

    if !is_entry {
        let scrut_expr = match type_table.get(scrutinee_type) {
            Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
                format!("(*{scrutinee_name})")
            }
            _ => scrutinee_name,
        };
        let mut arms = Vec::with_capacity(cases.len() + 1);
        for (case, target) in cases {
            let LoweredSwitchCase::Int(val) = case else {
                return Err(BackendError::new(
                    BackendErrorKind::InvalidInput,
                    "mixed integer and entry cases in one switch terminator",
                ));
            };
            arms.push(format!("{val} => {{ __fol_next_block = {}; }}", target.0));
        }
        match default {
            Some(default_block) => {
                arms.push(format!(
                    "_ => {{ __fol_next_block = {}; }}",
                    default_block.0
                ));
            }
            None => arms.push("_ => { unreachable!(); }".to_string()),
        }
        return Ok(format!(
            "match {scrut_expr} {{ {} }} continue;",
            arms.join(" ")
        ));
    }

    let (entry_type_path, variant_layouts) =
        resolve_entry_switch_info(workspace, type_table, scrutinee_type)?;
    let has_payload_binding = cases.iter().any(|(case, _)| {
        matches!(
            case,
            LoweredSwitchCase::EntryVariant {
                payload_binding: Some(_),
                ..
            }
        )
    });
    let move_scrutinee = has_payload_binding
        && !routine.params.contains(&scrutinee)
        && !routine.mutex_params.contains(&scrutinee)
        && !matches!(
            type_table.get(scrutinee_type),
            Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. })
        )
        && crate::structurer::local_is_single_block(routine, scrutinee);
    let scrut_expr = if move_scrutinee {
        scrutinee_name.clone()
    } else {
        match type_table.get(scrutinee_type) {
            Some(LoweredType::Borrowed { .. } | LoweredType::Owned { .. }) => {
                format!("&*{scrutinee_name}")
            }
            _ => format!("&{scrutinee_name}"),
        }
    };
    let mut arms = Vec::with_capacity(cases.len() + 1);
    for (case, target) in cases {
        let LoweredSwitchCase::EntryVariant {
            variant,
            payload_binding,
        } = case
        else {
            return Err(BackendError::new(
                BackendErrorKind::InvalidInput,
                "mixed entry and integer cases in one switch terminator",
            ));
        };
        let rust_variant = crate::escape_rust_field_ident(variant);
        let variant_payload = variant_layouts.and_then(|layouts| {
            layouts
                .iter()
                .find(|layout| layout.name == *variant)
                .and_then(|layout| layout.payload_type)
        });
        let arm = match (variant_payload, payload_binding) {
            (Some(payload_ty), Some(binding_local)) => {
                let binding_name = render_local_name(package_identity, routine, *binding_local)?;
                let transfer = if move_scrutinee {
                    "__fol_payload"
                } else if is_copy_payload_type(workspace, type_table, payload_ty) {
                    "*__fol_payload"
                } else {
                    "__fol_payload.clone()"
                };
                format!(
                    "{entry_type_path}::{rust_variant}(__fol_payload) => {{ {binding_name} = {transfer}; __fol_next_block = {}; }}",
                    target.0
                )
            }
            (Some(_), None) => format!(
                "{entry_type_path}::{rust_variant}(_) => {{ __fol_next_block = {}; }}",
                target.0
            ),
            (None, Some(binding_local)) => {
                let binding_name = render_local_name(package_identity, routine, *binding_local)?;
                let transfer = if move_scrutinee {
                    "__fol_payload"
                } else {
                    "__fol_payload.clone()"
                };
                format!(
                    "{entry_type_path}::{rust_variant}(__fol_payload) => {{ {binding_name} = {transfer}; __fol_next_block = {}; }}",
                    target.0
                )
            }
            (None, None) => format!(
                "{entry_type_path}::{rust_variant} => {{ __fol_next_block = {}; }}",
                target.0
            ),
        };
        arms.push(arm);
    }
    let covers_all = variant_layouts.is_some_and(|layouts| cases.len() >= layouts.len());
    match default {
        Some(default_block) if !covers_all => {
            arms.push(format!(
                "_ => {{ __fol_next_block = {}; }}",
                default_block.0
            ));
        }
        Some(default_block) => {
            arms.push(format!(
                "#[allow(unreachable_patterns)] _ => {{ __fol_next_block = {}; }}",
                default_block.0
            ));
        }
        None if !covers_all => {
            arms.push("_ => { unreachable!(); }".to_string());
        }
        None => {}
    }
    Ok(format!(
        "match {scrut_expr} {{ {} }} continue;",
        arms.join(" ")
    ))
}

pub(crate) fn routine_error_type(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
) -> BackendResult<Option<LoweredTypeId>> {
    let Some(signature_id) = routine.signature else {
        return Ok(None);
    };
    match type_table.get(signature_id) {
        Some(LoweredType::Routine(signature)) => Ok(signature.error_type),
        Some(other) => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine signature id did not point to a routine type: {other:?}"),
        )),
        None => Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("routine signature type {:?} is missing", signature_id),
        )),
    }
}

fn routine_returns_recoverable(
    type_table: &LoweredTypeTable,
    routine: &LoweredRoutine,
) -> BackendResult<bool> {
    Ok(routine_error_type(type_table, routine)?.is_some())
}

fn render_local_name(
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

#[cfg(test)]
mod tests {
    use super::render_terminator;
    use crate::testing::package_identity;
    use fol_lower::{
        LoweredBlockId, LoweredBuiltinType, LoweredLocal, LoweredLocalId, LoweredRoutine,
        LoweredRoutineId, LoweredTerminator, LoweredType, LoweredTypeTable,
    };
    use fol_resolver::PackageSourceKind;

    #[test]
    fn terminator_rendering_emits_jump_shells() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let table = LoweredTypeTable::new();
        let routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));

        let rendered = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Jump {
                target: LoweredBlockId(7),
            },
        )
        .expect("jump");

        assert_eq!(rendered, "__fol_next_block = 7; continue;");
    }

    #[test]
    fn terminator_rendering_emits_branch_shells() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(1), "main", LoweredBlockId(0));
        let condition = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });

        let rendered = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Branch {
                condition,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            },
        )
        .expect("branch");

        assert_eq!(
            rendered,
            "if l__pkg__entry__app__r1__l0__flag { __fol_next_block = 1; } else { __fol_next_block = 2; } continue;"
        );
    }

    #[test]
    fn terminator_rendering_emits_return_shells() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let mut routine = LoweredRoutine::new(LoweredRoutineId(2), "main", LoweredBlockId(0));
        let value = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_id),
            name: Some("value".to_string()),
        });

        let with_value = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Return { value: Some(value) },
        )
        .expect("return value");
        let empty = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Return { value: None },
        )
        .expect("return empty");

        assert_eq!(with_value, "return l__pkg__entry__app__r2__l0__value;");
        assert_eq!(empty, "return;");
    }

    #[test]
    fn terminator_rendering_emits_report_and_panic_shells() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(3), "main", LoweredBlockId(0));
        let value = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(str_id),
            name: Some("message".to_string()),
        });

        let report = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Report { value: Some(value) },
        )
        .expect("report");
        let panic = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Panic { value: Some(value) },
        )
        .expect("panic");

        assert_eq!(
            report,
            "return rt::FolRecover::err(l__pkg__entry__app__r3__l0__message);"
        );
        assert_eq!(
            panic,
            "panic!(\"{}\", rt::render_echo(&l__pkg__entry__app__r3__l0__message));"
        );
    }

    #[test]
    fn terminator_rendering_emits_unreachable_shells() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let table = LoweredTypeTable::new();
        let routine = LoweredRoutine::new(LoweredRoutineId(4), "main", LoweredBlockId(0));

        let rendered = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Unreachable,
        )
        .expect("unreachable");

        assert_eq!(rendered, "unreachable!();");
    }

    #[test]
    fn control_flow_snapshot_stays_stable() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let mut routine = LoweredRoutine::new(LoweredRoutineId(5), "main", LoweredBlockId(0));
        routine.signature = Some(table.intern(LoweredType::Routine(
            fol_lower::LoweredRoutineType {
                params: vec![bool_id],
                return_type: Some(int_id),
                error_type: Some(str_id),
            },
        )));
        let flag = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bool_id),
            name: Some("flag".to_string()),
        });
        let value = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(1),
            type_id: Some(int_id),
            name: Some("value".to_string()),
        });
        let message = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(2),
            type_id: Some(str_id),
            name: Some("message".to_string()),
        });

        let rendered = [
            LoweredTerminator::Jump {
                target: LoweredBlockId(3),
            },
            LoweredTerminator::Branch {
                condition: flag,
                then_block: LoweredBlockId(1),
                else_block: LoweredBlockId(2),
            },
            LoweredTerminator::Return { value: Some(value) },
            LoweredTerminator::Report {
                value: Some(message),
            },
            LoweredTerminator::Panic {
                value: Some(message),
            },
            LoweredTerminator::Unreachable,
        ]
        .iter()
        .map(|terminator| render_terminator(&package_identity, &table, &routine, terminator))
        .collect::<Result<Vec<_>, _>>()
        .expect("control snapshot renders")
        .join("\n");

        assert_eq!(
            rendered,
            concat!(
                "__fol_next_block = 3; continue;\n",
                "if l__pkg__entry__app__r5__l0__flag { __fol_next_block = 1; } else { __fol_next_block = 2; } continue;\n",
                "return rt::FolRecover::ok(l__pkg__entry__app__r5__l1__value);\n",
                "return rt::FolRecover::err(l__pkg__entry__app__r5__l2__message);\n",
                "panic!(\"{}\", rt::render_echo(&l__pkg__entry__app__r5__l2__message));\n",
                "unreachable!();"
            )
        );
    }

    #[test]
    fn recoverable_return_rendering_wraps_success_values_in_runtime_abi() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let str_id = table.intern_builtin(LoweredBuiltinType::Str);
        let signature_id = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
            params: vec![],
            return_type: Some(int_id),
            error_type: Some(str_id),
        }));
        let mut routine = LoweredRoutine::new(LoweredRoutineId(6), "main", LoweredBlockId(0));
        routine.signature = Some(signature_id);
        let value = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_id),
            name: Some("value".to_string()),
        });

        let rendered = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Return { value: Some(value) },
        )
        .expect("recoverable return");

        assert_eq!(
            rendered,
            "return rt::FolRecover::ok(l__pkg__entry__app__r6__l0__value);"
        );
    }

    #[test]
    fn switch_terminator_renders_single_rust_match_for_multi_arm_int_dispatch() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let mut routine = LoweredRoutine::new(LoweredRoutineId(7), "dispatch", LoweredBlockId(0));
        let op = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(int_id),
            name: Some("op".to_string()),
        });
        let cases: Vec<_> = (0..12)
            .map(|i| {
                (
                    fol_lower::LoweredSwitchCase::Int(i),
                    LoweredBlockId((i + 1) as usize),
                )
            })
            .collect();
        let rendered = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Switch {
                scrutinee: op,
                cases,
                default: Some(LoweredBlockId(13)),
            },
        )
        .expect("switch renders");

        assert!(
            rendered.starts_with("match l__pkg__entry__app__r7__l0__op {"),
            "expected single Rust match, got: {rendered}"
        );
        assert!(rendered.contains("0 => { __fol_next_block = 1; }"));
        assert!(rendered.contains("11 => { __fol_next_block = 12; }"));
        assert!(rendered.contains("_ => { __fol_next_block = 13; }"));
        assert!(rendered.ends_with("} continue;"));
    }

    #[test]
    fn multi_block_terminators_unwrap_optional_borrow_slots() {
        let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
        let mut table = LoweredTypeTable::new();
        let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
        let bor_int = table.intern(LoweredType::Borrowed {
            inner: int_id,
            mutable: false,
        });
        let sig_id = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
            params: vec![],
            return_type: Some(bor_int),
            error_type: Some(bor_int),
        }));
        let mut routine =
            LoweredRoutine::new(LoweredRoutineId(8), "borrow_term", LoweredBlockId(0));
        routine.signature = Some(sig_id);
        routine.blocks.push(fol_lower::LoweredBlock {
            id: LoweredBlockId(0),
            instructions: Vec::new(),
            terminator: None,
        });
        routine.blocks.push(fol_lower::LoweredBlock {
            id: LoweredBlockId(1),
            instructions: Vec::new(),
            terminator: None,
        });
        let slot = routine.locals.push(LoweredLocal {
            id: LoweredLocalId(0),
            type_id: Some(bor_int),
            name: Some("slot".to_string()),
        });

        let ret = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Return { value: Some(slot) },
        )
        .expect("return terminator");
        let rep = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Report { value: Some(slot) },
        )
        .expect("report terminator");
        let pan = render_terminator(
            &package_identity,
            &table,
            &routine,
            &LoweredTerminator::Panic { value: Some(slot) },
        )
        .expect("panic terminator");

        assert!(
            ret.contains(".expect(\"borrowed slot initialized\")"),
            "{ret}"
        );
        assert!(
            rep.contains(".expect(\"borrowed slot initialized\")"),
            "{rep}"
        );
        assert!(
            pan.contains(".expect(\"borrowed slot initialized\")"),
            "{pan}"
        );
    }
}
