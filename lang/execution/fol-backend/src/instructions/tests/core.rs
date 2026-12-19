use super::super::render_core_instruction;
use super::super::render_core_instruction_in_workspace;
use crate::testing::package_identity;
use crate::BackendErrorKind;
use fol_intrinsics::intrinsic_by_canonical_name;
use fol_lower::{
    LoweredBlockId, LoweredBuiltinType, LoweredInstr, LoweredInstrId, LoweredInstrKind,
    LoweredLocal, LoweredLocalId, LoweredOperand, LoweredPackage, LoweredRecoverableAbi,
    LoweredRoutine, LoweredRoutineId, LoweredSourceMap, LoweredSourceUnit, LoweredType,
    LoweredTypeTable, LoweredWorkspace,
};
use fol_resolver::{PackageSourceKind, SourceUnitId, SymbolId};
use std::collections::BTreeMap;

#[test]
fn core_instruction_rendering_covers_constants_and_local_global_storage_shapes() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("value".to_string()),
    });
    let other_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("other".to_string()),
    });

    let const_instr = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(result_local),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(7)),
    };
    let load_local = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(other_local),
        kind: LoweredInstrKind::LoadLocal {
            local: result_local,
        },
    };
    let store_local = LoweredInstr {
        id: LoweredInstrId(2),
        result: None,
        kind: LoweredInstrKind::StoreLocal {
            local: result_local,
            value: other_local,
        },
    };

    let const_rendered =
        render_core_instruction(&package_identity, &table, &routine, &const_instr).expect("const");
    let load_local_rendered =
        render_core_instruction(&package_identity, &table, &routine, &load_local).expect("load");
    let store_local_rendered =
        render_core_instruction(&package_identity, &table, &routine, &store_local).expect("store");

    // The constant carries no suffix: its destination local is declared at
    // the operand.s own width, so rustc infers it (V4_SCALAR_WIDTHS).
    assert!(const_rendered.contains("l__pkg__entry__app__r0__l0__value = 7;"));
    assert!(load_local_rendered
        .contains("l__pkg__entry__app__r0__l1__other = l__pkg__entry__app__r0__l0__value;"));
    assert!(store_local_rendered
        .contains("l__pkg__entry__app__r0__l0__value = l__pkg__entry__app__r0__l1__other;"));

    let _ = SourceUnitId(0);
    let _ = SymbolId(0);
}

#[test]
fn core_loads_take_move_only_slots_for_later_reinitialization() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    let source = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(pointer_id),
        name: None,
    });
    let instruction = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(result),
        kind: LoweredInstrKind::LoadLocal { local: source },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &instruction)
        .expect("move-only load");
    assert_eq!(
        rendered,
        "l__pkg__entry__app__r0__l1__tmp = std::mem::take(&mut l__pkg__entry__app__r0__l0__pointer);"
    );
}

#[test]
fn owned_foreign_handle_transfer_uses_portable_memory_primitive() {
    let package = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let handle = table.intern(LoweredType::ForeignHandle {
        alias: "native".to_string(),
        domain: "subscription".to_string(),
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    let owner = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(handle),
        name: Some("owner".to_string()),
    });

    let transfer = super::super::helpers::render_transfer_expr(&table, &package, &routine, owner)
        .expect("foreign handle transfer");
    assert_eq!(
        transfer,
        "core::mem::take(&mut l__pkg__entry__app__r0__l0__owner)"
    );
}

#[test]
fn consuming_pointer_deref_moves_pointee_and_replaces_owner() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let inner_pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let outer_pointer_id = table.intern(LoweredType::Pointer {
        target: inner_pointer_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "main", LoweredBlockId(0));
    let outer = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(outer_pointer_id),
        name: Some("outer".to_string()),
    });
    let extracted = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(inner_pointer_id),
        name: Some("extracted".to_string()),
    });
    let instruction = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(extracted),
        kind: LoweredInstrKind::DerefPointer {
            pointer: outer,
            consuming: true,
        },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &instruction)
        .expect("consuming pointer dereference");
    assert_eq!(
        rendered,
        "l__pkg__entry__app__r0__l1__extracted = *std::mem::take(&mut l__pkg__entry__app__r0__l0__outer);"
    );
}

#[test]
fn borrowed_pointer_deref_reads_through_both_indirections() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let borrowed_pointer_id = table.intern(LoweredType::Borrowed {
        inner: pointer_id,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "read", LoweredBlockId(0));
    let pointer = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(borrowed_pointer_id),
        name: Some("pointer".to_string()),
    });
    let result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: None,
    });
    let instruction = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(result),
        kind: LoweredInstrKind::DerefPointer {
            pointer,
            consuming: false,
        },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &instruction)
        .expect("borrowed pointer dereference");
    assert_eq!(
        rendered,
        "l__pkg__entry__app__r0__l1__tmp = **l__pkg__entry__app__r0__l0__pointer;"
    );
}

#[test]
fn core_loads_clone_mutex_handles_with_move_only_inner_values() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "forward", LoweredBlockId(0));
    let source = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(pointer_id),
        name: None,
    });
    routine.mutex_params.extend([source, result]);
    let instruction = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(result),
        kind: LoweredInstrKind::LoadLocal { local: source },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &instruction)
        .expect("mutex handle load");
    assert_eq!(
        rendered,
        "l__pkg__entry__app__r0__l1__tmp = l__pkg__entry__app__r0__l0__pointer.clone();"
    );
    assert!(!rendered.contains("std::mem::take"));
}

#[test]
fn core_loads_read_guard_bindings_through_the_held_lock() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(0), "peek", LoweredBlockId(0));
    let source = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("state".to_string()),
    });
    let result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: None,
    });
    routine.mutex_params.insert(source);
    let instruction = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(result),
        kind: LoweredInstrKind::LoadLocal { local: source },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &instruction)
        .expect("guard binding load");
    // Only a handle forward carries the mux marking onto its result; a guard
    // read snapshots the protected value out of the held lock instead.
    assert_eq!(
        rendered,
        "l__pkg__entry__app__r0__l1__tmp = (**__fol_mutex_guard_l0.as_ref().expect(\"mutex guard read requires .lock()\")).clone();"
    );
    assert!(!rendered.contains("l__pkg__entry__app__r0__l0__state.clone()"));
}

#[test]
fn core_instruction_rendering_emits_plain_routine_calls_for_non_recoverable_sites() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let mut routine = LoweredRoutine::new(LoweredRoutineId(3), "main", LoweredBlockId(0));
    let arg_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("value".to_string()),
    });
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("result".to_string()),
    });
    let call = LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(result_local),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(9),
            args: vec![arg_local],
            error_type: None,
        },
    };

    let mut callee_routine = LoweredRoutine::new(LoweredRoutineId(9), "callee", LoweredBlockId(0));
    callee_routine.source_unit_id = Some(SourceUnitId(0));
    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package
        .routine_decls
        .insert(LoweredRoutineId(9), callee_routine);
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(bool_id),
    );

    let rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &call,
    )
    .expect("call");

    assert!(rendered.contains(
        "l__pkg__entry__app__r3__l1__result = crate::packages::pkg__entry__app::root::r__pkg__entry__app__r9__callee("
    ));
    assert!(rendered.contains("l__pkg__entry__app__r3__l0__value"));
}

#[test]
fn mutex_wrapping_preserves_move_only_argument_transfer() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut caller = LoweredRoutine::new(LoweredRoutineId(30), "main", LoweredBlockId(0));
    let pointer_arg = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let int_arg = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("count".to_string()),
    });
    let result = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(int_id),
        name: Some("result".to_string()),
    });

    let mut callee = LoweredRoutine::new(LoweredRoutineId(31), "guard", LoweredBlockId(0));
    callee.source_unit_id = Some(SourceUnitId(0));
    let pointer_param = callee.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let int_param = callee.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("count".to_string()),
    });
    callee.params.extend([pointer_param, int_param]);
    callee.mutex_params.extend([pointer_param, int_param]);

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.routine_decls.insert(LoweredRoutineId(31), callee);
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(bool_id),
    );
    let call = LoweredInstr {
        id: LoweredInstrId(30),
        result: Some(result),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(31),
            args: vec![pointer_arg, int_arg],
            error_type: None,
        },
    };

    let rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &caller,
        &call,
    )
    .expect("mutex call");

    assert!(rendered.contains(
        "rt::FolMutex::from_value(std::mem::take(&mut l__pkg__entry__app__r30__l0__pointer))"
    ));
    assert!(!rendered.contains("l__pkg__entry__app__r30__l0__pointer.clone()"));
    assert!(rendered.contains("rt::FolMutex::from_value(l__pkg__entry__app__r30__l1__count)"));
}

#[test]
fn core_instruction_rendering_emits_record_field_accesses_as_native_member_reads() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(4), "main", LoweredBlockId(0));
    let base_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("user".to_string()),
    });
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("age".to_string()),
    });
    let access = LoweredInstr {
        id: LoweredInstrId(4),
        result: Some(result_local),
        kind: LoweredInstrKind::FieldAccess {
            base: base_local,
            field: "age".to_string(),
        },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &access)
        .expect("field access");

    assert_eq!(
        rendered,
        "l__pkg__entry__app__r4__l1__age = l__pkg__entry__app__r4__l0__user.age;"
    );
}

#[test]
fn core_instruction_rendering_takes_unique_record_fields() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(41), "main", LoweredBlockId(0));
    let base = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: None,
        name: Some("holder".to_string()),
    });
    let pointer = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let access = LoweredInstr {
        id: LoweredInstrId(41),
        result: Some(pointer),
        kind: LoweredInstrKind::FieldAccess {
            base,
            field: "pointer".to_string(),
        },
    };

    let rendered = render_core_instruction(&package_identity, &table, &routine, &access)
        .expect("unique field access");

    assert_eq!(
        rendered,
        "l__pkg__entry__app__r41__l1__pointer = std::mem::take(&mut l__pkg__entry__app__r41__l0__holder.pointer);"
    );
}

#[test]
fn core_instruction_rendering_rejects_unique_fields_from_borrowed_bases() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let borrowed_id = table.intern(LoweredType::Borrowed {
        inner: int_id,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(42), "main", LoweredBlockId(0));
    let base = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(borrowed_id),
        name: Some("holder".to_string()),
    });
    let pointer = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(pointer_id),
        name: Some("pointer".to_string()),
    });
    let access = LoweredInstr {
        id: LoweredInstrId(42),
        result: Some(pointer),
        kind: LoweredInstrKind::FieldAccess {
            base,
            field: "pointer".to_string(),
        },
    };

    let error = render_core_instruction(&package_identity, &table, &routine, &access)
        .expect_err("borrowed bases must not surrender unique fields");
    assert!(error
        .message()
        .contains("move-only fields cannot be transferred out of a borrowed base"));
}

#[test]
fn core_instruction_rendering_emits_scalar_intrinsics_as_native_rust_ops() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let mut routine = LoweredRoutine::new(LoweredRoutineId(5), "main", LoweredBlockId(0));
    let lhs = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("lhs".to_string()),
    });
    let rhs = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("rhs".to_string()),
    });
    let bool_value = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(bool_id),
        name: Some("flag".to_string()),
    });
    let eq_result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(bool_id),
        name: Some("same".to_string()),
    });
    let not_result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(bool_id),
        name: Some("flipped".to_string()),
    });
    let eq_instr = LoweredInstr {
        id: LoweredInstrId(5),
        result: Some(eq_result),
        kind: LoweredInstrKind::IntrinsicCall {
            intrinsic: intrinsic_by_canonical_name("eq").expect("eq").id,
            args: vec![lhs, rhs],
        },
    };
    let not_instr = LoweredInstr {
        id: LoweredInstrId(6),
        result: Some(not_result),
        kind: LoweredInstrKind::IntrinsicCall {
            intrinsic: intrinsic_by_canonical_name("not").expect("not").id,
            args: vec![bool_value],
        },
    };

    let eq_rendered =
        render_core_instruction(&package_identity, &table, &routine, &eq_instr).expect("eq");
    let not_rendered =
        render_core_instruction(&package_identity, &table, &routine, &not_instr).expect("not");

    assert_eq!(
        eq_rendered,
        "l__pkg__entry__app__r5__l3__same = l__pkg__entry__app__r5__l0__lhs == l__pkg__entry__app__r5__l1__rhs;"
    );
    assert_eq!(
        not_rendered,
        "l__pkg__entry__app__r5__l4__flipped = !l__pkg__entry__app__r5__l2__flag;"
    );
}

#[test]
fn workspace_global_rendering_uses_fol_default_initializers_for_mutable_globals() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(15), "main", LoweredBlockId(0));
    let value_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("value".to_string()),
    });
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("loaded".to_string()),
    });

    let load = LoweredInstr {
        id: LoweredInstrId(20),
        result: Some(result_local),
        kind: LoweredInstrKind::LoadGlobal {
            global: fol_lower::LoweredGlobalId(0),
        },
    };
    let store = LoweredInstr {
        id: LoweredInstrId(21),
        result: None,
        kind: LoweredInstrKind::StoreGlobal {
            global: fol_lower::LoweredGlobalId(0),
            value: value_local,
        },
    };

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.global_decls.insert(
        fol_lower::LoweredGlobalId(0),
        fol_lower::LoweredGlobal {
            id: fol_lower::LoweredGlobalId(0),
            symbol_id: SymbolId(20),
            source_unit_id: SourceUnitId(0),
            name: "counter".to_string(),
            type_id: int_id,
            mutable: true,
            initializer: None,
        },
    );
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let load_rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &load,
    )
    .expect("load global");
    let store_rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &store,
    )
    .expect("store global");

    assert!(load_rendered.contains("get_or_init(|| std::sync::Mutex::new(0_i64))"));
    assert!(load_rendered.contains(".lock().unwrap_or_else(|e| e.into_inner()).clone()"));
    assert!(store_rendered.contains(
        "*crate::packages::pkg__entry__app::root::g__pkg__entry__app__g0__counter.get_or_init(|| std::sync::Mutex::new(0_i64)).lock().unwrap_or_else(|e| e.into_inner()) = l__pkg__entry__app__r15__l0__value;"
    ));
}

#[test]
fn field_stores_move_unique_values_and_global_storage_rejects_them() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let owned_id = table.intern(LoweredType::Owned { inner: int_id });
    let unique_pointer_id = table.intern(LoweredType::Pointer {
        target: int_id,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
        mutable: false,
    });
    let mut routine = LoweredRoutine::new(LoweredRoutineId(16), "main", LoweredBlockId(0));
    let base = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("record".to_string()),
    });
    let owned = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(owned_id),
        name: Some("child".to_string()),
    });
    let unique_pointer = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(unique_pointer_id),
        name: Some("pointer".to_string()),
    });

    let field_store = LoweredInstr {
        id: LoweredInstrId(22),
        result: None,
        kind: LoweredInstrKind::StoreField {
            base,
            path: Vec::new(),
            field: "child".to_string(),
            value: owned,
        },
    };
    let global_store = LoweredInstr {
        id: LoweredInstrId(23),
        result: None,
        kind: LoweredInstrKind::StoreGlobal {
            global: fol_lower::LoweredGlobalId(0),
            value: unique_pointer,
        },
    };
    let global_load = LoweredInstr {
        id: LoweredInstrId(24),
        result: Some(unique_pointer),
        kind: LoweredInstrKind::LoadGlobal {
            global: fol_lower::LoweredGlobalId(0),
        },
    };

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.global_decls.insert(
        fol_lower::LoweredGlobalId(0),
        fol_lower::LoweredGlobal {
            id: fol_lower::LoweredGlobalId(0),
            symbol_id: SymbolId(21),
            source_unit_id: SourceUnitId(0),
            name: "pointer".to_string(),
            type_id: unique_pointer_id,
            mutable: true,
            initializer: None,
        },
    );
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let field_rendered = render_core_instruction(&package_identity, &table, &routine, &field_store)
        .expect("field store");
    let global_error = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &global_store,
    )
    .expect_err("move-only globals must stop before store emission");
    let load_error = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &global_load,
    )
    .expect_err("move-only globals must stop before clone-based load emission");

    assert_eq!(
        field_rendered,
        "l__pkg__entry__app__r16__l0__record.child = std::mem::take(&mut l__pkg__entry__app__r16__l1__child);"
    );
    assert!(!field_rendered.contains(".clone()"));
    assert_eq!(global_error.kind(), BackendErrorKind::InvalidInput);
    assert!(global_error.message().contains("move-only values"));
    assert_eq!(load_error.kind(), BackendErrorKind::InvalidInput);
    assert!(load_error.message().contains("move-only values"));
}

#[test]
fn combined_core_instruction_snapshot_stays_stable() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let mut routine = LoweredRoutine::new(LoweredRoutineId(6), "main", LoweredBlockId(0));
    let lhs = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("lhs".to_string()),
    });
    let rhs = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("rhs".to_string()),
    });
    let flag = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(bool_id),
        name: Some("flag".to_string()),
    });
    let tmp = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(int_id),
        name: Some("tmp".to_string()),
    });
    let bool_result = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(bool_id),
        name: Some("same".to_string()),
    });

    let mut callee_routine = LoweredRoutine::new(LoweredRoutineId(8), "callee", LoweredBlockId(0));
    callee_routine.source_unit_id = Some(SourceUnitId(0));
    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package
        .routine_decls
        .insert(LoweredRoutineId(8), callee_routine);
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(bool_id),
    );

    let rendered = [
        LoweredInstr {
            id: LoweredInstrId(10),
            result: Some(tmp),
            kind: LoweredInstrKind::Const(LoweredOperand::Int(7)),
        },
        LoweredInstr {
            id: LoweredInstrId(11),
            result: Some(lhs),
            kind: LoweredInstrKind::LoadLocal { local: tmp },
        },
        LoweredInstr {
            id: LoweredInstrId(12),
            result: None,
            kind: LoweredInstrKind::StoreLocal {
                local: rhs,
                value: lhs,
            },
        },
        LoweredInstr {
            id: LoweredInstrId(13),
            result: Some(tmp),
            kind: LoweredInstrKind::Call {
                callee: LoweredRoutineId(8),
                args: vec![lhs, rhs],
                error_type: None,
            },
        },
        LoweredInstr {
            id: LoweredInstrId(14),
            result: Some(bool_result),
            kind: LoweredInstrKind::IntrinsicCall {
                intrinsic: intrinsic_by_canonical_name("eq").expect("eq").id,
                args: vec![lhs, rhs],
            },
        },
        LoweredInstr {
            id: LoweredInstrId(15),
            result: Some(bool_result),
            kind: LoweredInstrKind::IntrinsicCall {
                intrinsic: intrinsic_by_canonical_name("not").expect("not").id,
                args: vec![flag],
            },
        },
        LoweredInstr {
            id: LoweredInstrId(16),
            result: Some(tmp),
            kind: LoweredInstrKind::FieldAccess {
                base: rhs,
                field: "count".to_string(),
            },
        },
    ]
    .iter()
    .map(|instruction| {
        render_core_instruction_in_workspace(
            Some(&workspace),
            &package_identity,
            &table,
            &routine,
            instruction,
        )
    })
    .collect::<Result<Vec<_>, _>>()
    .expect("snapshot should render")
    .join("\n");

    assert_eq!(
        rendered,
        concat!(
            "l__pkg__entry__app__r6__l3__tmp = 7;\n",
            "l__pkg__entry__app__r6__l0__lhs = l__pkg__entry__app__r6__l3__tmp;\n",
            "l__pkg__entry__app__r6__l1__rhs = l__pkg__entry__app__r6__l0__lhs;\n",
            "l__pkg__entry__app__r6__l3__tmp = crate::packages::pkg__entry__app::root::r__pkg__entry__app__r8__callee(l__pkg__entry__app__r6__l0__lhs, l__pkg__entry__app__r6__l1__rhs);\n",
            "l__pkg__entry__app__r6__l4__same = l__pkg__entry__app__r6__l0__lhs == l__pkg__entry__app__r6__l1__rhs;\n",
            "l__pkg__entry__app__r6__l4__same = !l__pkg__entry__app__r6__l2__flag;\n",
            "l__pkg__entry__app__r6__l3__tmp = l__pkg__entry__app__r6__l1__rhs.count;"
        )
    );
}

#[test]
fn core_instruction_rendering_emits_routine_ref_as_fn_pointer_cast() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let fn_sig = table.intern(fol_lower::LoweredType::Routine(
        fol_lower::LoweredRoutineType {
            params: vec![int_id],
            return_type: Some(int_id),
            error_type: None,
        },
    ));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(10), "caller", LoweredBlockId(0));
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(fn_sig),
        name: Some("fptr".to_string()),
    });

    let mut callee_routine = LoweredRoutine::new(LoweredRoutineId(11), "target", LoweredBlockId(0));
    callee_routine.source_unit_id = Some(SourceUnitId(0));
    callee_routine.signature = Some(fn_sig);
    let mut mutex_routine =
        LoweredRoutine::new(LoweredRoutineId(12), "mutex_target", LoweredBlockId(0));
    mutex_routine.source_unit_id = Some(SourceUnitId(0));
    mutex_routine.signature = Some(fn_sig);
    mutex_routine.mutex_params.insert(LoweredLocalId(0));
    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package
        .routine_decls
        .insert(LoweredRoutineId(11), callee_routine);
    package
        .routine_decls
        .insert(LoweredRoutineId(12), mutex_routine);
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(bool_id),
    );

    let routine_ref = LoweredInstr {
        id: LoweredInstrId(20),
        result: Some(result_local),
        kind: LoweredInstrKind::RoutineRef {
            routine: LoweredRoutineId(11),
        },
    };
    let rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &routine_ref,
    )
    .expect("routine ref");

    assert!(rendered.contains("l__pkg__entry__app__r10__l0__fptr"));
    assert!(rendered.contains("r__pkg__entry__app__r11__target"));
    assert!(rendered.contains("std::rc::Rc::new("));

    let mutex_ref = LoweredInstr {
        id: LoweredInstrId(21),
        result: Some(result_local),
        kind: LoweredInstrKind::RoutineRef {
            routine: LoweredRoutineId(12),
        },
    };
    let error = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &mutex_ref,
    )
    .expect_err("mux[T] routine references must stop before fn-pointer casting");
    assert_eq!(error.kind(), BackendErrorKind::Unsupported);
    assert!(error.message().contains("mux[T] parameters"));
}

#[test]
fn core_instruction_rendering_emits_call_indirect_with_callee_local() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let fn_sig = table.intern(fol_lower::LoweredType::Routine(
        fol_lower::LoweredRoutineType {
            params: vec![int_id],
            return_type: Some(int_id),
            error_type: None,
        },
    ));
    let mut routine = LoweredRoutine::new(LoweredRoutineId(12), "main", LoweredBlockId(0));
    let callee_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(fn_sig),
        name: Some("callback".to_string()),
    });
    let arg_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("arg".to_string()),
    });
    let result_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(int_id),
        name: Some("out".to_string()),
    });

    let call_indirect = LoweredInstr {
        id: LoweredInstrId(21),
        result: Some(result_local),
        kind: LoweredInstrKind::CallIndirect {
            callee: callee_local,
            args: vec![arg_local],
            error_type: None,
        },
    };
    let rendered = render_core_instruction(&package_identity, &table, &routine, &call_indirect)
        .expect("call indirect");

    assert_eq!(
        rendered,
        "l__pkg__entry__app__r12__l2__out = (l__pkg__entry__app__r12__l0__callback.as_ref())(l__pkg__entry__app__r12__l1__arg);"
    );

    let void_indirect = LoweredInstr {
        id: LoweredInstrId(22),
        result: None,
        kind: LoweredInstrKind::CallIndirect {
            callee: callee_local,
            args: vec![arg_local],
            error_type: None,
        },
    };
    let void_rendered =
        render_core_instruction(&package_identity, &table, &routine, &void_indirect)
            .expect("void indirect");

    assert_eq!(
        void_rendered,
        "(l__pkg__entry__app__r12__l0__callback.as_ref())(l__pkg__entry__app__r12__l1__arg);"
    );
}

#[test]
fn const_global_loads_emit_direct_path_without_once_lock() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let str_id = table.intern_builtin(LoweredBuiltinType::Str);
    let mut routine = LoweredRoutine::new(LoweredRoutineId(17), "main", LoweredBlockId(0));
    let int_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("n".to_string()),
    });
    let str_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(str_id),
        name: Some("s".to_string()),
    });

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.global_decls.insert(
        fol_lower::LoweredGlobalId(0),
        fol_lower::LoweredGlobal {
            id: fol_lower::LoweredGlobalId(0),
            symbol_id: SymbolId(30),
            source_unit_id: SourceUnitId(0),
            name: "op_add".to_string(),
            type_id: int_id,
            mutable: false,
            initializer: Some(fol_lower::LoweredGlobalInit::Operand(LoweredOperand::Int(
                7,
            ))),
        },
    );
    package.global_decls.insert(
        fol_lower::LoweredGlobalId(1),
        fol_lower::LoweredGlobal {
            id: fol_lower::LoweredGlobalId(1),
            symbol_id: SymbolId(31),
            source_unit_id: SourceUnitId(0),
            name: "tag".to_string(),
            type_id: str_id,
            mutable: false,
            initializer: Some(fol_lower::LoweredGlobalInit::Operand(LoweredOperand::Str(
                "add".to_string(),
            ))),
        },
    );
    package.global_decls.insert(
        fol_lower::LoweredGlobalId(2),
        fol_lower::LoweredGlobal {
            id: fol_lower::LoweredGlobalId(2),
            symbol_id: SymbolId(32),
            source_unit_id: SourceUnitId(0),
            name: "op_add_alias".to_string(),
            type_id: int_id,
            mutable: false,
            initializer: Some(fol_lower::LoweredGlobalInit::GlobalRef {
                package: package_identity.clone(),
                symbol: SymbolId(30),
            }),
        },
    );
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let load_int = LoweredInstr {
        id: LoweredInstrId(30),
        result: Some(int_local),
        kind: LoweredInstrKind::LoadGlobal {
            global: fol_lower::LoweredGlobalId(2),
        },
    };
    let load_str = LoweredInstr {
        id: LoweredInstrId(31),
        result: Some(str_local),
        kind: LoweredInstrKind::LoadGlobal {
            global: fol_lower::LoweredGlobalId(1),
        },
    };
    let rendered_int = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &load_int,
    )
    .expect("const int alias load");
    let rendered_str = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &load_str,
    )
    .expect("const str load");

    assert_eq!(
        rendered_int,
        "l__pkg__entry__app__r17__l0__n = crate::packages::pkg__entry__app::root::g__pkg__entry__app__g2__op_add_alias;"
    );
    assert_eq!(
        rendered_str,
        "l__pkg__entry__app__r17__l1__s = crate::packages::pkg__entry__app::root::g__pkg__entry__app__g1__tag;"
    );
}

#[test]
fn multi_block_borrowed_locals_unwrap_in_echo_index_slice_concat_store_deref_and_channel() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let str_id = table.intern_builtin(LoweredBuiltinType::Str);
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let vec_int = table.intern(LoweredType::Vector {
        element_type: int_id,
    });
    let bor_vec = table.intern(LoweredType::Borrowed {
        inner: vec_int,
        mutable: false,
    });
    let bor_str = table.intern(LoweredType::Borrowed {
        inner: str_id,
        mutable: false,
    });
    let bor_mut_int = table.intern(LoweredType::Borrowed {
        inner: int_id,
        mutable: true,
    });
    let ch_int = table.intern(LoweredType::Channel {
        element_type: int_id,
    });
    let bor_ch = table.intern(LoweredType::Borrowed {
        inner: ch_int,
        mutable: false,
    });

    let mut routine = LoweredRoutine::new(LoweredRoutineId(40), "multi_bor", LoweredBlockId(0));
    // Two blocks make non-param borrowed locals optional borrow slots.
    routine.blocks.push(fol_lower::LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![],
        terminator: None,
    });
    routine.blocks.push(fol_lower::LoweredBlock {
        id: LoweredBlockId(1),
        instructions: vec![],
        terminator: None,
    });

    let bvec = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(bor_vec),
        name: Some("bvec".to_string()),
    });
    let bstr = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(bor_str),
        name: Some("bstr".to_string()),
    });
    let bmut = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(bor_mut_int),
        name: Some("bmut".to_string()),
    });
    let bch = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(bor_ch),
        name: Some("bch".to_string()),
    });
    let idx = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(int_id),
        name: Some("idx".to_string()),
    });
    let out_int = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(5),
        type_id: Some(int_id),
        name: Some("out_int".to_string()),
    });
    let out_vec = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(6),
        type_id: Some(vec_int),
        name: Some("out_vec".to_string()),
    });
    let out_str = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(7),
        type_id: Some(str_id),
        name: Some("out_str".to_string()),
    });
    let lhs_str = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(8),
        type_id: Some(str_id),
        name: Some("lhs_str".to_string()),
    });
    let out_bool = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(9),
        type_id: Some(bool_id),
        name: Some("out_bool".to_string()),
    });

    let echo_id = fol_intrinsics::intrinsic_by_canonical_name("echo")
        .expect("echo")
        .id;
    let echo_instr = LoweredInstr {
        id: LoweredInstrId(0),
        result: None,
        kind: LoweredInstrKind::RuntimeHook {
            intrinsic: echo_id,
            args: vec![bstr],
            error_type: None,
        },
    };
    let idx_instr = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(out_int),
        kind: LoweredInstrKind::IndexAccess {
            container: bvec,
            index: idx,
        },
    };
    let slice_instr = LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(out_vec),
        kind: LoweredInstrKind::SliceAccess {
            container: bvec,
            start: idx,
            end: idx,
        },
    };
    let concat_instr = LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(out_str),
        kind: LoweredInstrKind::BinaryOp {
            op: fol_lower::control::LoweredBinaryOp::Add,
            left: lhs_str,
            right: bstr,
        },
    };
    let store_deref_instr = LoweredInstr {
        id: LoweredInstrId(4),
        result: None,
        kind: LoweredInstrKind::StoreDeref {
            pointer: bmut,
            value: idx,
        },
    };
    let ch_closed_instr = LoweredInstr {
        id: LoweredInstrId(5),
        result: Some(out_bool),
        kind: LoweredInstrKind::ChannelIsClosed { channel: bch },
    };

    for (label, instr) in [
        ("echo", &echo_instr),
        ("index", &idx_instr),
        ("slice", &slice_instr),
        ("concat", &concat_instr),
        ("store_deref", &store_deref_instr),
        ("ch_closed", &ch_closed_instr),
    ] {
        let rendered = render_core_instruction(&package_identity, &table, &routine, instr)
            .unwrap_or_else(|err| panic!("{label} failed: {err}"));
        assert!(
            rendered.contains("borrowed slot initialized"),
            "{label} must unwrap optional borrow slot:\n{rendered}"
        );
    }
}

#[test]
fn consuming_deref_of_borrowed_unique_pointer_takes_inner_box_and_uses_core_mem_in_freestanding() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let unique_ptr = table.intern(LoweredType::Pointer {
        target: int_id,
        raw: false,
        shared: false,
        weak: false,
        sync: false,
        mutable: false,
    });
    let bor_mut_ptr = table.intern(LoweredType::Borrowed {
        inner: unique_ptr,
        mutable: true,
    });
    let mut routine =
        LoweredRoutine::new(LoweredRoutineId(41), "consume_bor_ptr", LoweredBlockId(0));
    let ptr_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(bor_mut_ptr),
        name: Some("p".to_string()),
    });
    let out_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(int_id),
        name: Some("out".to_string()),
    });
    routine.params.push(ptr_local);
    let instr = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(out_local),
        kind: LoweredInstrKind::DerefPointer {
            pointer: ptr_local,
            consuming: true,
        },
    };

    let hosted = render_core_instruction(&package_identity, &table, &routine, &instr)
        .expect("hosted consuming deref");
    assert_eq!(
        hosted,
        "l__pkg__entry__app__r41__l1__out = *std::mem::take(&mut *l__pkg__entry__app__r41__l0__p);"
    );

    let freestanding = crate::instructions::render_core_instruction_for_execution(
        None,
        &package_identity,
        &table,
        &routine,
        &instr,
        fol_types::TargetExecution::Freestanding,
    )
    .expect("freestanding consuming deref");
    assert_eq!(
        freestanding,
        "l__pkg__entry__app__r41__l1__out = *core::mem::take(&mut *l__pkg__entry__app__r41__l0__p);"
    );
}

#[test]
fn closure_ref_omits_borrow_param_types_and_rejects_non_clone_captures() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bor_int = table.intern(LoweredType::Borrowed {
        inner: int_id,
        mutable: false,
    });
    let handle_id = table.intern(LoweredType::ForeignHandle {
        alias: "c".to_string(),
        domain: "Ctx".to_string(),
    });
    let copy_closure_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![int_id, bor_int],
        return_type: Some(int_id),
        error_type: None,
    }));
    let handle_closure_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![handle_id, int_id],
        return_type: Some(int_id),
        error_type: None,
    }));
    let visible_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![bor_int],
        return_type: Some(int_id),
        error_type: None,
    }));

    let mut copy_callee = LoweredRoutine::new(LoweredRoutineId(50), "cb_copy", LoweredBlockId(0));
    copy_callee.source_unit_id = Some(SourceUnitId(0));
    copy_callee.signature = Some(copy_closure_sig);
    let mut handle_callee =
        LoweredRoutine::new(LoweredRoutineId(51), "cb_handle", LoweredBlockId(0));
    handle_callee.source_unit_id = Some(SourceUnitId(0));
    handle_callee.signature = Some(handle_closure_sig);

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.routine_decls.insert(copy_callee.id, copy_callee);
    package
        .routine_decls
        .insert(handle_callee.id, handle_callee);

    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let mut caller = LoweredRoutine::new(LoweredRoutineId(52), "caller", LoweredBlockId(0));
    let env_int = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(int_id),
        name: Some("k".to_string()),
    });
    let env_handle = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(handle_id),
        name: Some("h".to_string()),
    });
    let out_cb = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(visible_sig),
        name: Some("f".to_string()),
    });

    let ok_instr = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(out_cb),
        kind: LoweredInstrKind::ClosureRef {
            routine: LoweredRoutineId(50),
            env: vec![env_int],
        },
    };
    let rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &caller,
        &ok_instr,
    )
    .expect("closure with borrow param");
    assert!(
        rendered.contains("move |__p0|"),
        "borrow param closure must omit explicit lifetime type:\n{rendered}"
    );
    assert!(
        !rendered.contains(".clone()"),
        "copy capture must not emit .clone():\n{rendered}"
    );

    let err_instr = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(out_cb),
        kind: LoweredInstrKind::ClosureRef {
            routine: LoweredRoutineId(51),
            env: vec![env_handle],
        },
    };
    let err = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &caller,
        &err_instr,
    )
    .expect_err("non-Clone FolHandle capture must be rejected");
    assert_eq!(err.kind(), BackendErrorKind::Unsupported);
}

#[test]
fn fallible_record_vec_and_freestanding_callback_handle_foreign_calls_render_cleanly() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let frec_id = table.intern(LoweredType::ForeignRecord {
        alias: "c".to_string(),
        name: "Item".to_string(),
        fields: vec![("x".to_string(), int_id)],
        align: None,
    });
    let vec_frec = table.intern(LoweredType::Vector {
        element_type: frec_id,
    });
    let handle_id = table.intern(LoweredType::ForeignHandle {
        alias: "c".to_string(),
        domain: "Ctx".to_string(),
    });
    let cb_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![int_id],
        return_type: Some(int_id),
        error_type: None,
    }));

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    package.type_decls.insert(
        SymbolId(90),
        fol_lower::LoweredTypeDecl {
            symbol_id: SymbolId(90),
            source_unit_id: SourceUnitId(0),
            name: "Item".to_string(),
            runtime_type: frec_id,
            kind: fol_lower::LoweredTypeDeclKind::Record {
                fields: vec![fol_lower::LoweredFieldLayout {
                    name: "x".to_string(),
                    type_id: int_id,
                }],
            },
        },
    );
    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let mut routine = LoweredRoutine::new(LoweredRoutineId(60), "ffi_checks", LoweredBlockId(0));
    let out_vec = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(vec_frec),
        name: Some("items".to_string()),
    });
    let cb_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(cb_sig),
        name: Some("cb".to_string()),
    });
    let in_handle = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(handle_id),
        name: Some("in_h".to_string()),
    });
    let out_handle = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(handle_id),
        name: Some("out_h".to_string()),
    });

    let rec_vec_call = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(out_vec),
        kind: LoweredInstrKind::ForeignCall(Box::new(fol_lower::LoweredForeignCall {
            alias: "c".to_string(),
            adapter: "get_items".to_string(),
            symbol: "c_get_items".to_string(),
            args: vec![],
            error_type: Some(int_id),
            callbacks: Box::default(),
            buffer_args: vec![],
            string_args: vec![],
        })),
    };
    let rec_vec_rs = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &rec_vec_call,
    )
    .expect("fallible record vec call");
    assert!(
        rec_vec_rs.contains("rt_model::FolVec::from_items(__fol_vec)"),
        "fallible record vec call must allocate and wrap __fol_vec:\n{rec_vec_rs}"
    );
    assert!(rec_vec_rs.contains("rt::FolRecover::Ok(rt_model::FolVec::from_items(__fol_vec))"));

    let cbs = fol_lower::ForeignCallbacks {
        callback_args: vec![0],
        callback_context: true,
        ..Default::default()
    };
    let freestanding_call = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(out_handle),
        kind: LoweredInstrKind::ForeignCall(Box::new(fol_lower::LoweredForeignCall {
            alias: "c".to_string(),
            adapter: "transform".to_string(),
            symbol: "c_transform".to_string(),
            args: vec![cb_local, in_handle],
            error_type: None,
            callbacks: Box::new(cbs),
            buffer_args: vec![],
            string_args: vec![],
        })),
    };
    let freestanding_rs = crate::instructions::render_core_instruction_for_execution(
        Some(&workspace),
        &package_identity,
        &table,
        &routine,
        &freestanding_call,
        fol_types::TargetExecution::Freestanding,
    )
    .expect("freestanding callback call with handles");
    assert!(
        freestanding_rs
            .contains("core::mem::take(&mut l__pkg__entry__app__r60__l2__in_h).into_raw()"),
        "freestanding callback call must consume owned handle arg:\n{freestanding_rs}"
    );
    assert!(
        freestanding_rs.contains("rt::FolHandle::from_raw("),
        "freestanding callback call must adopt returned handle:\n{freestanding_rs}"
    );
}

#[test]
fn multi_block_borrow_slots_unwrap_in_keeper_intrinsic_and_call_indirect() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let bool_id = table.intern_builtin(LoweredBuiltinType::Bool);
    let handle_id = table.intern(LoweredType::ForeignHandle {
        alias: "c".to_string(),
        domain: "Ctx".to_string(),
    });
    let bor_handle = table.intern(LoweredType::Borrowed {
        inner: handle_id,
        mutable: false,
    });
    let bor_int = table.intern(LoweredType::Borrowed {
        inner: int_id,
        mutable: false,
    });
    let cb_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![int_id],
        return_type: Some(int_id),
        error_type: None,
    }));
    let bor_cb = table.intern(LoweredType::Borrowed {
        inner: cb_sig,
        mutable: false,
    });

    let mut routine =
        LoweredRoutine::new(LoweredRoutineId(61), "multi_block_bor", LoweredBlockId(0));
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
    let keeper_bor = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(bor_handle),
        name: Some("keeper".to_string()),
    });
    let cb_local = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(cb_sig),
        name: Some("cb".to_string()),
    });
    let lhs_bor = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(bor_int),
        name: Some("lhs".to_string()),
    });
    let rhs_bor = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(bor_int),
        name: Some("rhs".to_string()),
    });
    let eq_out = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(4),
        type_id: Some(bool_id),
        name: Some("eq_out".to_string()),
    });
    let callee_bor = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(5),
        type_id: Some(bor_cb),
        name: Some("fn_bor".to_string()),
    });
    let arg_int = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(6),
        type_id: Some(int_id),
        name: Some("arg".to_string()),
    });
    let call_out = routine.locals.push(LoweredLocal {
        id: LoweredLocalId(7),
        type_id: Some(int_id),
        name: Some("out".to_string()),
    });

    let cbs = fol_lower::ForeignCallbacks {
        callback_args: vec![1],
        callback_context: true,
        callback_kept_by: Some(0),
        ..Default::default()
    };
    let keeper_call = LoweredInstr {
        id: LoweredInstrId(0),
        result: None,
        kind: LoweredInstrKind::ForeignCall(Box::new(fol_lower::LoweredForeignCall {
            alias: "c".to_string(),
            adapter: "install".to_string(),
            symbol: "c_install".to_string(),
            args: vec![keeper_bor, cb_local],
            error_type: None,
            callbacks: Box::new(cbs),
            buffer_args: vec![],
            string_args: vec![],
        })),
    };
    let keeper_rs = crate::instructions::render_core_instruction_for_execution(
        None,
        &package_identity,
        &table,
        &routine,
        &keeper_call,
        fol_types::TargetExecution::Freestanding,
    )
    .expect("freestanding retained callback with borrowed keeper");
    assert!(
        keeper_rs.contains(".expect(\"borrowed slot initialized\")).assert_callback_slot();")
            && keeper_rs
                .contains(".expect(\"borrowed slot initialized\")).retain_callback(__lease);"),
        "borrowed keeper must unwrap optional borrow slot:\n{keeper_rs}"
    );

    let eq_id = fol_intrinsics::intrinsic_by_canonical_name("eq")
        .expect("eq intrinsic")
        .id;
    let eq_instr = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(eq_out),
        kind: LoweredInstrKind::IntrinsicCall {
            intrinsic: eq_id,
            args: vec![lhs_bor, rhs_bor],
        },
    };
    let eq_rs = render_core_instruction(&package_identity, &table, &routine, &eq_instr)
        .expect("intrinsic eq on borrowed slots");
    assert!(
        eq_rs
            .matches(".expect(\"borrowed slot initialized\")")
            .count()
            == 2,
        "intrinsic args must unwrap optional borrow slots:\n{eq_rs}"
    );

    let indirect_instr = LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(call_out),
        kind: LoweredInstrKind::CallIndirect {
            callee: callee_bor,
            args: vec![arg_int],
            error_type: None,
        },
    };
    let indirect_rs = render_core_instruction(&package_identity, &table, &routine, &indirect_instr)
        .expect("call indirect on borrowed callee slot");
    assert!(
        indirect_rs.contains(".expect(\"borrowed slot initialized\")).as_ref())("),
        "indirect callee must unwrap optional borrow slot:\n{indirect_rs}"
    );
}

#[test]
fn closure_capture_allows_shared_and_weak_pointers_to_channels_and_handles() {
    let package_identity = package_identity("app", PackageSourceKind::Entry, "/workspace/app");
    let mut table = LoweredTypeTable::new();
    let int_id = table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::DEFAULT));
    let ch_id = table.intern(LoweredType::Channel {
        element_type: int_id,
    });
    let handle_id = table.intern(LoweredType::ForeignHandle {
        alias: "c".to_string(),
        domain: "Ctx".to_string(),
    });
    let arc_ch = table.intern(LoweredType::Pointer {
        target: ch_id,
        mutable: false,
        shared: true,
        weak: false,
        sync: true,
        raw: false,
    });
    let weak_handle = table.intern(LoweredType::Pointer {
        target: handle_id,
        mutable: false,
        shared: false,
        weak: true,
        sync: false,
        raw: false,
    });
    let box_ch = table.intern(LoweredType::Pointer {
        target: ch_id,
        mutable: false,
        shared: false,
        weak: false,
        sync: false,
        raw: false,
    });
    let ok_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![arc_ch, weak_handle, int_id],
        return_type: Some(int_id),
        error_type: None,
    }));
    let bad_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![box_ch, int_id],
        return_type: Some(int_id),
        error_type: None,
    }));
    let visible_sig = table.intern(LoweredType::Routine(fol_lower::LoweredRoutineType {
        params: vec![int_id],
        return_type: Some(int_id),
        error_type: None,
    }));

    let mut package = LoweredPackage::new(fol_lower::LoweredPackageId(0), package_identity.clone());
    package.source_units.push(LoweredSourceUnit {
        source_unit_id: SourceUnitId(0),
        path: "app/main.fol".to_string(),
        package: "app".to_string(),
        namespace: "app".to_string(),
    });
    let mut ok_callee = LoweredRoutine::new(LoweredRoutineId(70), "ok_clo", LoweredBlockId(0));
    ok_callee.source_unit_id = Some(SourceUnitId(0));
    ok_callee.signature = Some(ok_sig);
    package.routine_decls.insert(ok_callee.id, ok_callee);

    let mut bad_callee = LoweredRoutine::new(LoweredRoutineId(71), "bad_clo", LoweredBlockId(0));
    bad_callee.source_unit_id = Some(SourceUnitId(0));
    bad_callee.signature = Some(bad_sig);
    package.routine_decls.insert(bad_callee.id, bad_callee);

    let workspace = LoweredWorkspace::new(
        package_identity.clone(),
        BTreeMap::from([(package_identity.clone(), package)]),
        Vec::new(),
        table.clone(),
        LoweredSourceMap::new(),
        LoweredRecoverableAbi::v1(int_id),
    );

    let mut caller = LoweredRoutine::new(LoweredRoutineId(72), "caller", LoweredBlockId(0));
    let l_arc = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(arc_ch),
        name: Some("arc_ch".to_string()),
    });
    let l_weak = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(weak_handle),
        name: Some("weak_h".to_string()),
    });
    let l_box = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(box_ch),
        name: Some("box_ch".to_string()),
    });
    let out_cb = caller.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(visible_sig),
        name: Some("f".to_string()),
    });

    let ok_instr = LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(out_cb),
        kind: LoweredInstrKind::ClosureRef {
            routine: LoweredRoutineId(70),
            env: vec![l_arc, l_weak],
        },
    };
    let rendered = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &caller,
        &ok_instr,
    )
    .expect("Arc<Channel> and Weak<FolHandle> captures must succeed");
    assert!(
        rendered.contains("l__pkg__entry__app__r72__l0__arc_ch.clone()")
            && rendered.contains("l__pkg__entry__app__r72__l1__weak_h.clone()"),
        "expected .clone() for shared/weak captures:\n{rendered}"
    );

    let bad_instr = LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(out_cb),
        kind: LoweredInstrKind::ClosureRef {
            routine: LoweredRoutineId(71),
            env: vec![l_box],
        },
    };
    let err = render_core_instruction_in_workspace(
        Some(&workspace),
        &package_identity,
        &table,
        &caller,
        &bad_instr,
    )
    .expect_err("Box<Channel> capture must remain rejected as non-Clone");
    assert_eq!(err.kind(), BackendErrorKind::Unsupported);
}
