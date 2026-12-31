use super::lower_fixture_workspace;
use crate::{LoweredInstrKind, LoweredType};

const GENERIC_RECEIVER_FIXTURE: &str = "\
typ Box(T): rec = {
    value: T
};

fun (Box[T])unwrap(T)(fallback: T): T = {
    return self.value;
};

fun[] main(): int = {
    var numbers: Box[int] = { value = 7 };
    var flags: Box[bol] = { value = true };
    var picked: bol = flags.unwrap(false);
    return numbers.unwrap(3);
};
";

fn type_contains_generic(
    workspace: &crate::LoweredWorkspace,
    type_id: crate::LoweredTypeId,
) -> bool {
    match workspace.type_table().get(type_id) {
        Some(LoweredType::GenericParameter { .. }) => true,
        Some(LoweredType::Record { fields, .. }) => fields
            .values()
            .any(|field| type_contains_generic(workspace, *field)),
        Some(LoweredType::Routine(signature)) => {
            signature
                .params
                .iter()
                .any(|param| type_contains_generic(workspace, *param))
                || signature
                    .return_type
                    .is_some_and(|ret| type_contains_generic(workspace, ret))
        }
        _ => false,
    }
}

#[test]
fn generic_receiver_routines_monomorphize_into_concrete_clones() {
    let workspace = lower_fixture_workspace(GENERIC_RECEIVER_FIXTURE);
    let package = workspace.entry_package();

    // The generic template must be gone: no remaining routine keeps a
    // receiver type that still mentions a generic parameter.
    for routine in package.routine_decls.values() {
        if let Some(receiver_type) = routine.receiver_type {
            assert!(
                !type_contains_generic(&workspace, receiver_type),
                "routine '{}' kept a generic receiver after monomorphization",
                routine.name
            );
        }
        if let Some(signature) = routine.signature {
            assert!(
                !type_contains_generic(&workspace, signature),
                "routine '{}' kept a generic signature after monomorphization",
                routine.name
            );
        }
    }

    // Two distinct instantiations (Box[int] and Box[bol]) produce two
    // concrete clones of `unwrap`.
    let unwrap_clones = package
        .routine_decls
        .values()
        .filter(|routine| routine.name == "unwrap")
        .count();
    assert_eq!(
        unwrap_clones, 2,
        "each generic-receiver instantiation should synthesize one concrete clone"
    );

    // Every call in main resolves to a routine that still exists.
    let main = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main should lower");
    for instr in main.instructions.iter() {
        if let LoweredInstrKind::Call { callee, .. } = &instr.kind {
            assert!(
                package.routine_decls.contains_key(callee),
                "main calls routine {callee:?} that no longer exists"
            );
        }
    }
}

#[test]
fn same_named_receiver_routines_lower_with_their_own_selves() {
    // Regression: routine symbol/body pairing was name-based, so two
    // receiver routines sharing a name (method sugar on different types)
    // lowered against the first symbol and lost the second `self` mapping.
    let workspace = lower_fixture_workspace(
        "typ Left: rec = {\n\
             var value: int;\n\
         };\n\
         typ Right: rec = {\n\
             var item: int;\n\
         };\n\
         fun (Left)take(): int = {\n\
             return self.value;\n\
         };\n\
         fun (Right)take(): int = {\n\
             return self.item;\n\
         };\n\
         fun[] main(): int = {\n\
             var l: Left = { value = 1 };\n\
             var r: Right = { item = 2 };\n\
             return l.take() + r.take();\n\
         };\n",
    );
    let package = workspace.entry_package();
    let takes = package
        .routine_decls
        .values()
        .filter(|routine| routine.name == "take")
        .count();
    assert_eq!(takes, 2, "both same-named receiver routines should lower");
}

#[test]
fn same_named_generic_receiver_routines_monomorphize_independently() {
    let workspace = lower_fixture_workspace(
        "typ Left(T): rec = {\n\
             value: T\n\
         };\n\
         typ Right(U): rec = {\n\
             item: U\n\
         };\n\
         fun (Left[T])take(T)(): T = {\n\
             return self.value;\n\
         };\n\
         fun (Right[U])take(U)(): U = {\n\
             return self.item;\n\
         };\n\
         fun[] main(): int = {\n\
             var l: Left[int] = { value = 1 };\n\
             var r: Right[int] = { item = 2 };\n\
             return l.take() + r.take();\n\
         };\n",
    );
    let package = workspace.entry_package();
    // Each template monomorphizes into its own concrete clone.
    let takes = package
        .routine_decls
        .values()
        .filter(|routine| routine.name == "take")
        .count();
    assert_eq!(takes, 2);
}

#[test]
fn two_level_constrained_templates_propagate_bindings() {
    // Regression: a constrained generic routine (`outer`) that forwards its
    // generic argument to another constrained template (`inner`) must itself
    // be templated and monomorphized first. Otherwise mono tried to
    // instantiate `inner` while `outer`'s parameter was still the generic `T`,
    // yielding empty bindings and an L1002 "not determined by the call
    // arguments" failure even though the argument determines `T`.
    let workspace = lower_fixture_workspace(
        "std geo: pro = {\n\
             fun area(): int;\n\
         };\n\
         typ Rect()(geo): rec = {\n\
             var w: int;\n\
         };\n\
         fun (Rect)area(): int = {\n\
             return 5;\n\
         };\n\
         fun inner(T: geo)(v: T): int = {\n\
             return v.area();\n\
         };\n\
         fun outer(T: geo)(v: T): int = {\n\
             return inner(v);\n\
         };\n\
         fun[] main(): int = {\n\
             var r: Rect = { w = 1 };\n\
             return outer(r);\n\
         };\n",
    );
    let package = workspace.entry_package();

    // Both templates monomorphized: no surviving routine keeps a generic
    // parameter in its signature or locals.
    for routine in package.routine_decls.values() {
        if let Some(signature) = routine.signature {
            assert!(
                !type_contains_generic(&workspace, signature),
                "routine '{}' kept a generic signature after monomorphization",
                routine.name
            );
        }
        for local in routine.locals.iter() {
            if let Some(type_id) = local.type_id {
                assert!(
                    !type_contains_generic(&workspace, type_id),
                    "routine '{}' kept a generic local after monomorphization",
                    routine.name
                );
            }
        }
    }

    // Every call in every surviving routine targets a routine that still
    // exists (the nested `inner(v)` was rewritten to the concrete clone).
    for routine in package.routine_decls.values() {
        for instr in routine.instructions.iter() {
            if let LoweredInstrKind::Call { callee, .. } = &instr.kind {
                assert!(
                    package.routine_decls.contains_key(callee),
                    "routine '{}' calls {callee:?} that no longer exists",
                    routine.name
                );
            }
        }
    }

    // Concrete clones of both constrained templates were synthesized.
    let inner_clones = package
        .routine_decls
        .values()
        .filter(|routine| routine.name == "inner")
        .count();
    let outer_clones = package
        .routine_decls
        .values()
        .filter(|routine| routine.name == "outer")
        .count();
    assert_eq!(inner_clones, 1, "inner should monomorphize once for T=Rect");
    assert_eq!(outer_clones, 1, "outer should monomorphize once for T=Rect");
}

#[test]
fn processor_calls_to_generic_templates_are_rewritten() {
    let workspace = lower_fixture_workspace(
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun consume(T)(value: Box[T]): non = {\n\
             return;\n\
         };\n\
         fun reveal(T)(value: Box[T]): T = {\n\
             return value.value;\n\
         };\n\
         pro[] main(): int = {\n\
             var first: Box[int] = { value = 1 };\n\
             var second: Box[int] = { value = 2 };\n\
             [>]consume(first);\n\
             var pending = reveal(second) | async;\n\
             return pending | await;\n\
         };\n",
    );
    let package = workspace.entry_package();
    let main = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "main")
        .expect("main should lower");

    let processor_targets = main
        .instructions
        .iter()
        .filter_map(|instr| match instr.kind {
            LoweredInstrKind::SpawnCall { callee, .. }
            | LoweredInstrKind::AsyncCall { callee, .. } => Some(callee),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(processor_targets.len(), 2);
    for callee in processor_targets {
        let concrete = package
            .routine_decls
            .get(&callee)
            .expect("processor call should target a surviving concrete clone");
        assert!(
            concrete
                .signature
                .is_none_or(|signature| !type_contains_generic(&workspace, signature)),
            "processor call target '{}' kept a generic signature",
            concrete.name
        );
    }
}

#[test]
fn constraint_call_does_not_pick_unrelated_receiverless_function_as_default() {
    let root = fol_testkit::TempFixture::new("fol_lower_constraint_scope");
    let other_dir = root.path().join("other");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&other_dir).expect("create other package dir");
    std::fs::create_dir_all(&app_dir).expect("create app package dir");
    std::fs::write(
        other_dir.join("lib.fol"),
        "fun[exp] show(): int = { return 999; };\n",
    )
    .expect("write other/lib.fol");
    std::fs::write(
        app_dir.join("main.fol"),
        "use other: loc = {\"../other\"};\n\
         std Show: pro = {\n\
             fun show(): int = { return 42; };\n\
         };\n\
         typ Box()(Show): rec = { x: int };\n\
         fun render(T: Show)(item: T): int = {\n\
             return item.show();\n\
         };\n\
         fun[] main(): int = {\n\
             var b: Box = { x = 1 };\n\
             return render(b) + other::show();\n\
         };\n",
    )
    .expect("write app/main.fol");

    let mut stream = fol_stream::FileStream::from_folder(app_dir.to_str().expect("utf8 app dir"))
        .expect("open app folder");
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser.parse_package(&mut lexer).expect("parse app package");
    let resolved = fol_resolver::resolve_package_workspace(syntax).expect("resolve workspace");
    let typed = fol_typecheck::Typechecker::new()
        .check_resolved_workspace(resolved)
        .expect("typecheck workspace");
    let workspace = crate::LoweringSession::new(typed)
        .lower_workspace()
        .expect("lower workspace");

    let package = workspace.entry_package();
    let render = package
        .routine_decls
        .values()
        .find(|routine| routine.name == "render")
        .expect("monomorphized render should exist");
    let called_id = render
        .instructions
        .iter()
        .find_map(|instr| match instr.kind {
            LoweredInstrKind::Call { callee, .. } => Some(callee),
            _ => None,
        })
        .expect("render should call the Show default method");
    let called_routine = package
        .routine_decls
        .get(&called_id)
        .expect("called routine must be in the defining standard package");
    let returns_42 = called_routine.instructions.iter().any(|instr| {
        matches!(
            instr.kind,
            LoweredInstrKind::Const(crate::LoweredOperand::Int(42))
        )
    });
    assert!(
        returns_42,
        "constraint call must dispatch to the standard default body (42), not other::show()"
    );
}

fn assert_zero_generic_parameters_in_workspace(workspace: &crate::LoweredWorkspace) {
    let type_table = workspace.type_table();
    for package in workspace.packages() {
        for routine in package.routine_decls.values() {
            assert!(
                !crate::mono::routine_is_generic(type_table, routine),
                "routine '{}' still retains a generic parameter after monomorphize_all_generics",
                routine.name
            );
        }
    }
}

#[test]
fn monomorphize_all_generics_specializes_plain_turbofish_and_prunes_unused() {
    let workspace = lower_fixture_workspace(
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun choose(T, U)(left: T, right: U): U = {\n\
             return right;\n\
         };\n\
         fun unused(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             var ready: bol = choose(1, true);\n\
             when(ready) {\n\
                 case(true) { return pick::[int](42); }\n\
                 * { return pick(7); }\n\
             }\n\
         };\n",
    );
    assert!(
        workspace
            .entry_package()
            .routine_decls
            .values()
            .any(|routine| crate::mono::routine_is_generic(workspace.type_table(), routine)),
        "default lowering keeps non-receiver generic routines unchanged"
    );

    let mono = workspace
        .monomorphize_all_generics()
        .expect("full monomorphization should succeed");
    assert_zero_generic_parameters_in_workspace(&mono);

    let pkg = mono.entry_package();
    assert!(
        pkg.generic_routines.values().any(|r| r.name == "unused"),
        "unused generic template should be pruned into generic_routines"
    );
    assert!(
        !pkg.routine_decls.values().any(|r| r.name == "unused"),
        "unused generic template should not be instantiated"
    );
    assert_eq!(
        pkg.routine_decls
            .values()
            .filter(|r| r.name == "pick")
            .count(),
        1,
        "identical int instantiations of pick should deduplicate into one concrete routine"
    );
    assert_eq!(
        pkg.routine_decls
            .values()
            .filter(|r| r.name == "choose")
            .count(),
        1
    );
}

#[test]
fn monomorphize_all_generics_handles_generic_errors_blueprints_and_ord_bounds() {
    let workspace = lower_fixture_workspace(
        "std sized: blu = {\n\
             var size: int;\n\
         };\n\
         typ Rect()(sized): rec = {\n\
             var size: int;\n\
         };\n\
         fun measure(T: sized)(value: T): int = {\n\
             return 42;\n\
         };\n\
         fun echo_err(T)(value: T, fail: bol): T / T = {\n\
             when(fail) {\n\
                 case(true) { report value; }\n\
                 * { return value; }\n\
             }\n\
         };\n\
         fun holds(T: ord)(probe: T): int = {\n\
             var seen: set[T] = {};\n\
             return 0;\n\
         };\n\
         fun[] main(): int = {\n\
             var r: Rect = { size = 7 };\n\
             var m: int = measure(r);\n\
             var h: int = holds(7);\n\
             if(check(echo_err(42, false))) => return m + h + 1\n\
             else => return m + h\n\
         };\n",
    );

    let mono = workspace
        .monomorphize_all_generics()
        .expect("full monomorphization should handle errors, blueprints, and ord bounds");
    assert_zero_generic_parameters_in_workspace(&mono);

    let pkg = mono.entry_package();
    for expected in ["measure", "echo_err", "holds"] {
        assert_eq!(
            pkg.routine_decls
                .values()
                .filter(|r| r.name == expected)
                .count(),
            1,
            "expected one concrete clone for '{expected}'"
        );
    }
}

#[test]
fn monomorphize_all_generics_binds_return_only_error_only_and_routine_ref() {
    use crate::control::{
        FinalizeEachForm, LoweredBlock, LoweredInstr, LoweredLocal, LoweredOperand, LoweredRoutine,
        LoweredTerminator,
    };
    use crate::ids::{
        LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredPackageId, LoweredRoutineId,
    };
    use crate::types::{LoweredBuiltinType, LoweredRoutineType, LoweredTypeTable};
    use crate::{LoweredEntryCandidate, LoweredPackage, LoweredRecoverableAbi, LoweredSourceMap};
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use std::collections::BTreeMap;

    let entry_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/mono_test".to_string(),
        display_name: "mono_test".to_string(),
    };
    let mut type_table = LoweredTypeTable::new();
    let ty_int = type_table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::I64));
    let ty_bool = type_table.intern_builtin(LoweredBuiltinType::Bool);
    let ty_t = type_table.intern(LoweredType::GenericParameter {
        name: "T".to_string(),
    });
    let ty_e = type_table.intern(LoweredType::GenericParameter {
        name: "E".to_string(),
    });
    let ty_vec_int = type_table.intern(LoweredType::Vector {
        element_type: ty_int,
    });
    let ty_ret_only_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![],
        return_type: Some(ty_t),
        error_type: None,
    }));
    let ty_err_only_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![],
        return_type: Some(ty_int),
        error_type: Some(ty_e),
    }));
    let ty_id_gen_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_t],
        return_type: Some(ty_t),
        error_type: None,
    }));
    let ty_id_int_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_int],
        return_type: Some(ty_int),
        error_type: None,
    }));
    let ty_fin_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_t],
        return_type: None,
        error_type: None,
    }));
    let ty_main_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![],
        return_type: Some(ty_int),
        error_type: None,
    }));

    // Routine 0: return-only generic `fun ret_only(T)(): T`
    let mut ret_only = LoweredRoutine::new(LoweredRoutineId(0), "ret_only", LoweredBlockId(0));
    ret_only.signature = Some(ty_ret_only_sig);
    let r0_loc = ret_only.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: None,
    });
    ret_only.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![],
        terminator: Some(LoweredTerminator::Return {
            value: Some(r0_loc),
        }),
    });

    // Routine 1: error-only generic `fun err_only(E)(): int / E`
    let mut err_only = LoweredRoutine::new(LoweredRoutineId(1), "err_only", LoweredBlockId(0));
    err_only.signature = Some(ty_err_only_sig);
    let r1_loc = err_only.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_int),
        name: None,
    });
    let r1_err_loc = err_only.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_e),
        name: None,
    });
    let _ = r1_err_loc;
    let r1_i0 = err_only.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(r1_loc),
        kind: LoweredInstrKind::Const(LoweredOperand::Int(1)),
    });
    err_only.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![r1_i0],
        terminator: Some(LoweredTerminator::Return {
            value: Some(r1_loc),
        }),
    });

    // Routine 2: `fun id(T)(x: T): T` referenced via RoutineRef
    let mut id_fn = LoweredRoutine::new(LoweredRoutineId(2), "id", LoweredBlockId(0));
    id_fn.signature = Some(ty_id_gen_sig);
    let r2_p0 = id_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: Some("x".to_string()),
    });
    id_fn.params.push(r2_p0);
    id_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![],
        terminator: Some(LoweredTerminator::Return { value: Some(r2_p0) }),
    });

    // Routine 3: generic finalizer `fun fin_item(T)(x: T): non`
    let mut fin_fn = LoweredRoutine::new(LoweredRoutineId(3), "fin_item", LoweredBlockId(0));
    fin_fn.signature = Some(ty_fin_sig);
    let r3_p0 = fin_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: Some("x".to_string()),
    });
    fin_fn.params.push(r3_p0);
    fin_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![],
        terminator: Some(LoweredTerminator::Return { value: None }),
    });

    // Routine 4: concrete `main` calling all four patterns
    let mut main_fn = LoweredRoutine::new(LoweredRoutineId(4), "main", LoweredBlockId(0));
    main_fn.signature = Some(ty_main_sig);
    let m_ret_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_int),
        name: None,
    });
    let m_err_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_int),
        name: None,
    });
    let m_ref_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(ty_id_int_sig),
        name: None,
    });
    let m_vec = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(3),
        type_id: Some(ty_vec_int),
        name: None,
    });
    let i0 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(m_ret_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(0),
            args: vec![],
            error_type: None,
        },
    });
    let i1 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(m_err_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(1),
            args: vec![],
            error_type: Some(ty_bool),
        },
    });
    let i2 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(2),
        result: Some(m_ref_res),
        kind: LoweredInstrKind::RoutineRef {
            routine: LoweredRoutineId(2),
        },
    });
    let i3 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(3),
        result: Some(m_vec),
        kind: LoweredInstrKind::ConstructLinear {
            kind: crate::LoweredLinearKind::Vector,
            type_id: ty_vec_int,
            elements: vec![],
        },
    });
    let i4 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(4),
        result: None,
        kind: LoweredInstrKind::FinalizeEach {
            container: m_vec,
            start: None,
            callee: LoweredRoutineId(3),
            secondary_callee: None,
            form: FinalizeEachForm::Linear,
        },
    });
    main_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![i0, i1, i2, i3, i4],
        terminator: Some(LoweredTerminator::Return {
            value: Some(m_ret_res),
        }),
    });

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    for routine in [ret_only, err_only, id_fn, fin_fn, main_fn] {
        pkg.routines.push(routine.id);
        pkg.routine_decls.insert(routine.id, routine);
    }
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);

    let workspace = crate::LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(4),
            name: "main".to_string(),
        }],
        type_table,
        LoweredSourceMap::default(),
        LoweredRecoverableAbi::v1(ty_bool),
    );

    let mono = workspace.monomorphize_all_generics().expect(
        "return-only, error-only, routine-ref, and finalize-each generics should monomorphize",
    );
    assert_zero_generic_parameters_in_workspace(&mono);

    let pkg = mono.entry_package();
    assert_eq!(pkg.generic_routines.len(), 4);
    assert_eq!(pkg.routine_decls.len(), 5);
}

#[test]
fn monomorphize_all_generics_handles_recursive_and_closure_ref_templates() {
    use crate::control::{
        LoweredBlock, LoweredInstr, LoweredLocal, LoweredRoutine, LoweredTerminator,
    };
    use crate::ids::{
        LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredPackageId, LoweredRoutineId,
    };
    use crate::types::{LoweredBuiltinType, LoweredRoutineType, LoweredTypeTable};
    use crate::{LoweredEntryCandidate, LoweredPackage, LoweredRecoverableAbi, LoweredSourceMap};
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use std::collections::BTreeMap;

    let entry_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/mono_rec_test".to_string(),
        display_name: "mono_rec_test".to_string(),
    };
    let mut type_table = LoweredTypeTable::new();
    let ty_int = type_table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::I64));
    let ty_bool = type_table.intern_builtin(LoweredBuiltinType::Bool);
    let ty_t = type_table.intern(LoweredType::GenericParameter {
        name: "T".to_string(),
    });
    let ty_rec_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_t],
        return_type: Some(ty_t),
        error_type: None,
    }));
    let ty_closure_gen_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_t, ty_int],
        return_type: Some(ty_t),
        error_type: None,
    }));
    let ty_closure_res_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_int],
        return_type: Some(ty_int),
        error_type: None,
    }));
    let ty_main_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_int],
        return_type: Some(ty_int),
        error_type: None,
    }));

    // Routine 0: self-recursive generic `fun rec_id(T)(x: T): T`
    let mut rec_fn = LoweredRoutine::new(LoweredRoutineId(0), "rec_id", LoweredBlockId(0));
    rec_fn.signature = Some(ty_rec_sig);
    let r0_p0 = rec_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: Some("x".to_string()),
    });
    let r0_res = rec_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_t),
        name: None,
    });
    rec_fn.params.push(r0_p0);
    let r0_i0 = rec_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(r0_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(0),
            args: vec![r0_p0],
            error_type: None,
        },
    });
    rec_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![r0_i0],
        terminator: Some(LoweredTerminator::Return {
            value: Some(r0_res),
        }),
    });

    // Routine 1: generic closure body `fun clo(T)(cap: T, n: int): T`
    let mut clo_fn = LoweredRoutine::new(LoweredRoutineId(1), "clo", LoweredBlockId(0));
    clo_fn.signature = Some(ty_closure_gen_sig);
    let r1_cap = clo_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: Some("cap".to_string()),
    });
    let r1_n = clo_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_int),
        name: Some("n".to_string()),
    });
    clo_fn.params.extend([r1_cap, r1_n]);
    clo_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![],
        terminator: Some(LoweredTerminator::Return {
            value: Some(r1_cap),
        }),
    });

    // Routine 2: concrete main calling rec_id and forming ClosureRef to clo
    let mut main_fn = LoweredRoutine::new(LoweredRoutineId(2), "main", LoweredBlockId(0));
    main_fn.signature = Some(ty_main_sig);
    let m_p0 = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_int),
        name: Some("x".to_string()),
    });
    let m_rec_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_int),
        name: None,
    });
    let m_clo_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(ty_closure_res_sig),
        name: None,
    });
    main_fn.params.push(m_p0);
    let m_i0 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(m_rec_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(0),
            args: vec![m_p0],
            error_type: None,
        },
    });
    let m_i1 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(m_clo_res),
        kind: LoweredInstrKind::ClosureRef {
            routine: LoweredRoutineId(1),
            env: vec![m_p0],
        },
    });
    main_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![m_i0, m_i1],
        terminator: Some(LoweredTerminator::Return {
            value: Some(m_rec_res),
        }),
    });

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    for routine in [rec_fn, clo_fn, main_fn] {
        pkg.routines.push(routine.id);
        pkg.routine_decls.insert(routine.id, routine);
    }
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);

    let workspace = crate::LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(2),
            name: "main".to_string(),
        }],
        type_table,
        LoweredSourceMap::default(),
        LoweredRecoverableAbi::v1(ty_bool),
    );

    let mono = workspace
        .monomorphize_all_generics()
        .expect("recursive generic and generic closure should monomorphize");
    assert_zero_generic_parameters_in_workspace(&mono);

    let pkg = mono.entry_package();
    let rec_clone = pkg
        .routine_decls
        .values()
        .find(|r| r.name == "rec_id")
        .expect("monomorphized rec_id should exist");
    let self_callee = rec_clone
        .instructions
        .iter()
        .find_map(|instr| match instr.kind {
            LoweredInstrKind::Call { callee, .. } => Some(callee),
            _ => None,
        });
    assert_eq!(
        self_callee,
        Some(rec_clone.id),
        "recursive generic call must patch to its own concrete clone"
    );
}

#[test]
fn monomorphize_all_generics_rejects_polymorphic_recursion_depth_exceeded() {
    use crate::control::{
        LoweredBlock, LoweredInstr, LoweredLocal, LoweredRoutine, LoweredTerminator,
    };
    use crate::ids::{
        LoweredBlockId, LoweredInstrId, LoweredLocalId, LoweredPackageId, LoweredRoutineId,
    };
    use crate::types::{LoweredBuiltinType, LoweredRoutineType, LoweredTypeTable};
    use crate::{
        LoweredEntryCandidate, LoweredPackage, LoweredRecoverableAbi, LoweredSourceMap,
        LoweringErrorKind,
    };
    use fol_resolver::{PackageIdentity, PackageSourceKind};
    use std::collections::BTreeMap;

    let entry_id = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: "/mono_poly_rec".to_string(),
        display_name: "mono_poly_rec".to_string(),
    };
    let mut type_table = LoweredTypeTable::new();
    let ty_int = type_table.intern_builtin(LoweredBuiltinType::Int(fol_types::IntWidth::I64));
    let ty_bool = type_table.intern_builtin(LoweredBuiltinType::Bool);
    let ty_t = type_table.intern(LoweredType::GenericParameter {
        name: "T".to_string(),
    });
    let ty_vec_t = type_table.intern(LoweredType::Vector { element_type: ty_t });
    let ty_poly_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_t],
        return_type: Some(ty_int),
        error_type: None,
    }));
    let ty_main_sig = type_table.intern(LoweredType::Routine(LoweredRoutineType {
        params: vec![ty_int],
        return_type: Some(ty_int),
        error_type: None,
    }));

    // Routine 0: `fun poly(T)(x: T): int` calling `poly(vec[T])`
    let mut poly = LoweredRoutine::new(LoweredRoutineId(0), "poly", LoweredBlockId(0));
    poly.signature = Some(ty_poly_sig);
    let p0 = poly.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_t),
        name: Some("x".to_string()),
    });
    let p_vec = poly.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_vec_t),
        name: None,
    });
    let p_res = poly.locals.push(LoweredLocal {
        id: LoweredLocalId(2),
        type_id: Some(ty_int),
        name: None,
    });
    poly.params.push(p0);
    let i0 = poly.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(p_vec),
        kind: LoweredInstrKind::ConstructLinear {
            kind: crate::LoweredLinearKind::Vector,
            type_id: ty_vec_t,
            elements: vec![p0],
        },
    });
    let i1 = poly.instructions.push(LoweredInstr {
        id: LoweredInstrId(1),
        result: Some(p_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(0),
            args: vec![p_vec],
            error_type: None,
        },
    });
    poly.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![i0, i1],
        terminator: Some(LoweredTerminator::Return { value: Some(p_res) }),
    });

    // Routine 1: concrete `main(x: int): int` calling `poly(x)`
    let mut main_fn = LoweredRoutine::new(LoweredRoutineId(1), "main", LoweredBlockId(0));
    main_fn.signature = Some(ty_main_sig);
    let m0 = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(0),
        type_id: Some(ty_int),
        name: Some("x".to_string()),
    });
    let m_res = main_fn.locals.push(LoweredLocal {
        id: LoweredLocalId(1),
        type_id: Some(ty_int),
        name: None,
    });
    main_fn.params.push(m0);
    let m_i0 = main_fn.instructions.push(LoweredInstr {
        id: LoweredInstrId(0),
        result: Some(m_res),
        kind: LoweredInstrKind::Call {
            callee: LoweredRoutineId(0),
            args: vec![m0],
            error_type: None,
        },
    });
    main_fn.blocks.push(LoweredBlock {
        id: LoweredBlockId(0),
        instructions: vec![m_i0],
        terminator: Some(LoweredTerminator::Return { value: Some(m_res) }),
    });

    let mut pkg = LoweredPackage::new(LoweredPackageId(0), entry_id.clone());
    for routine in [poly, main_fn] {
        pkg.routines.push(routine.id);
        pkg.routine_decls.insert(routine.id, routine);
    }
    let mut packages = BTreeMap::new();
    packages.insert(entry_id.clone(), pkg);

    let workspace = crate::LoweredWorkspace::new(
        entry_id.clone(),
        packages,
        vec![LoweredEntryCandidate {
            package_identity: entry_id,
            routine_id: LoweredRoutineId(1),
            name: "main".to_string(),
        }],
        type_table,
        LoweredSourceMap::default(),
        LoweredRecoverableAbi::v1(ty_bool),
    );

    let errors = workspace
        .monomorphize_all_generics()
        .expect_err("polymorphic recursion must fail with depth error instead of hanging");
    assert!(
        errors
            .iter()
            .any(|err| err.kind() == LoweringErrorKind::Unsupported
                && err
                    .message()
                    .contains("the generic routine 'poly' needs itself for ever more types")),
        "expected an endless instance error, got: {errors:?}"
    );
}
