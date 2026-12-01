use super::*;

#[test]
fn generic_routine_signatures_keep_generic_parameter_facts() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n",
    )]);

    let (_generic_id, generic_symbol) =
        find_typed_symbol(&typed, "T", SymbolKind::GenericParameter);
    let (_pick_id, pick_symbol) = find_typed_symbol(&typed, "pick", SymbolKind::Routine);
    let signature = match typed.type_table().get(
        pick_symbol
            .declared_type
            .expect("generic routine should keep a signature"),
    ) {
        Some(CheckedType::Routine(signature)) => signature,
        other => panic!("expected routine signature, got {other:?}"),
    };

    assert_eq!(signature.generic_params.len(), 1);
    assert_eq!(signature.generic_params[0], generic_symbol.symbol_id);
    assert_eq!(
        typed.type_table().get(signature.params[0]),
        Some(&CheckedType::Declared {
            symbol: generic_symbol.symbol_id,
            name: "T".to_string(),
            kind: DeclaredTypeKind::GenericParameter,
            args: Vec::new(),
        })
    );
    assert_eq!(
        signature
            .return_type
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Declared {
            symbol: generic_symbol.symbol_id,
            name: "T".to_string(),
            kind: DeclaredTypeKind::GenericParameter,
            args: Vec::new(),
        })
    );
}

#[test]
fn generic_routine_calls_infer_identity_return_types() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return pick(1);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_calls_consume_owned_and_unique_pointer_arguments() {
    for (surface, body, moved_name) in [
        (
            "owned value",
            "typ Item: rec = { value: int };\n\
             fun[] main(): int = {\n\
                 @var owned: Item = { value = 7 };\n\
                 @var forwarded: Item = identity([mov]owned);\n\
                 return owned.value;\n\
             };",
            "owned",
        ),
        (
            "unique pointer",
            "fun[] main(): int = {\n\
                 var seed: int = 7;\n\
                 var pointer: ptr[int] = [ref]seed;\n\
                 var forwarded: ptr[int] = identity([mov]pointer);\n\
                 return [drf]pointer;\n\
             };",
            "pointer",
        ),
    ] {
        let source = format!("fun identity(T)(value: T): T = {{ return value; }};\n{body}\n");
        let errors = typecheck_fixture_folder_errors(&[("main.fol", source.as_str())]);

        assert!(
            errors.iter().any(|error| {
                error.kind() == TypecheckErrorKind::Ownership
                    && error.message().contains("use of moved")
                    && error.message().contains(moved_name)
            }),
            "generic forwarding must consume its {surface} argument: {errors:#?}"
        );
    }
}

#[test]
fn generic_calls_leave_copy_safe_arguments_available() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun identity(T)(value: T): T = { return value; };\n\
         fun[] main(): int = {\n\
             var original: int = 7;\n\
             var forwarded: int = identity(original);\n\
             return original + forwarded;\n\
         };\n",
    )]);

    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}

#[test]
fn bare_generic_locals_transfer_conservatively() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun duplicate(T)(value: T): T = {\n\
             var forwarded: T = value;\n\
             return value;\n\
         };\n\
         fun[] main(): int = { return duplicate(7); };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error.message().contains("use of moved")
                && error.message().contains("value")
        }),
        "an unconstrained generic local must not be duplicated before its concrete type is known: {errors:#?}"
    );
}

#[test]
fn generic_routine_calls_infer_repeated_type_params_for_same_scalar_family() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pair(T)(left: T, right: T): T = {\n\
             return right;\n\
         };\n\
         fun[] main(): int = {\n\
             return pair(1, 2);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_infer_across_multiple_scalar_families() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun choose(T, U)(left: T, right: U): U = {\n\
             return right;\n\
         };\n\
         fun[] main(): int = {\n\
             var flag: bol = choose(1, true);\n\
             when(flag) {\n\
                 case(true) { return 1; }\n\
                 * { return 0; }\n\
             }\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_typecheck_when_nested_inside_expressions() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun id(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun twice(value: int): int = {\n\
             return value + value;\n\
         };\n\
         fun[] main(): int = {\n\
             return twice(id(3)) + id(4);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_receiver_routine_calls_typecheck_with_direct_method_sugar() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box: rec = {\n\
             value: int\n\
         };\n\
         var current: Box = { value = 1 };\n\
         fun (Box)pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return current.pick(7);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn explicit_generic_call_turbofish_substitutes_type_argument() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return pick::[int](7);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn explicit_generic_call_turbofish_reports_arity_mismatch() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return pick::[int, str](7);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| error
            .message()
            .contains("explicit generic call to 'pick' expects 1 type argument(s) but got 2")),
        "turbofish arity mismatch should produce a clean error: {errors:?}"
    );
}

#[test]
fn explicit_generic_call_turbofish_rejects_non_conforming_constraint() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "std geo: pro = {\n\
             fun area(): int;\n\
         };\n\
         typ Plain(): rec = { var width: int; };\n\
         fun measure(T: geo)(value: T): int = {\n\
             return 0;\n\
         };\n\
         fun[] main(): int = {\n\
             var plain: Plain = { width = 1 };\n\
             return measure::[Plain](plain);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| error
            .message()
            .contains("requires type 'Plain' to satisfy standard 'geo'")),
        "turbofish constraint failure should surface the generic-constraint error: {errors:?}"
    );
}

#[test]
fn generic_receiver_types_lower_cleanly() {
    // H1: the "generic receiver types are not yet supported" rejection at
    // routine signature lowering is gone. The routine signature lowers
    // cleanly; method resolution unifies the generic receiver against the
    // call-site object type in H2.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun (Box[T])unwrap(T)(fallback: T): T = {\n\
             return fallback;\n\
         };\n",
    )]);

    let (_unwrap_id, unwrap_symbol) = find_typed_symbol(&typed, "unwrap", SymbolKind::Routine);
    assert!(
        unwrap_symbol.declared_type.is_some(),
        "generic receiver routines must lower to a typed signature"
    );
}

#[test]
fn generic_receiver_routine_call_binds_routine_generic_through_receiver() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun (Box[T])unwrap(T)(fallback: T): T = {\n\
             return fallback;\n\
         };\n\
         fun[] main(): int = {\n\
             var box: Box[int] = { value = 7 };\n\
             return box.unwrap(3);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn instantiated_generic_receiver_routines_typecheck_with_direct_method_sugar() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun (Box[int])area(): int = {\n\
             return 1;\n\
         };\n\
         fun[] main(): int = {\n\
             var box: Box[int] = { value = 7 };\n\
             return box.area();\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_typecheck_with_matching_default_arguments() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pick(T)(value: T, fallback: int = 1): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return pick(7);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_typecheck_with_concrete_recoverable_error_types() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun bounce(T)(value: T, fail: bol): T / str = {\n\
             when(fail) {\n\
                 case(true) { report(\"bad\"); }\n\
                 * { return pick(value); }\n\
             }\n\
         };\n\
         fun[] main(): int = {\n\
             when(check(bounce(7, false))) {\n\
                 case(true) { return 0; }\n\
                 * { return 1; }\n\
             }\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_typecheck_across_optional_and_vec_signature_shapes() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "ali MaybeInt: opt[int];\n\
         fun keep_opt(T)(value: opt[T]): opt[T] = {\n\
             return value;\n\
         };\n\
         fun keep_vec(T)(items: vec[T]): vec[T] = {\n\
             return items;\n\
         };\n\
         fun[] main(value: MaybeInt): int = {\n\
             var values: vec[int] = {1, 2, 3};\n\
             var kept_opt: MaybeInt = keep_opt(value);\n\
             var kept_values: vec[int] = keep_vec(values);\n\
             return .len(kept_values);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routine_calls_keep_seq_signature_shapes_on_the_current_boundary() {
    // A `seq[T]` parameter is an ordinary sequence parameter: passing a real
    // sequence value unifies `T` directly (variadic collection is only the
    // explicit `... T` marker).
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun keep_seq(T)(items: seq[T]): seq[T] = {\n\
             return items;\n\
         };\n\
         fun[] main(): int = {\n\
             var numbers: seq[int] = {4, 5};\n\
             var kept_numbers: seq[int] = keep_seq(numbers);\n\
             return .len(kept_numbers);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        ))),
        "Generic seq[T] parameters should accept real sequence arguments"
    );
}

#[test]
fn generic_routine_calls_reject_mismatched_repeated_type_params() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pair(T)(left: T, right: T): T = {\n\
             return left;\n\
         };\n\
         fun[] main(): int = {\n\
             return pair(1, \"x\");\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("call to 'pair' expects")
        }),
        "Expected mismatched repeated generic parameter use to fail locally, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_array_vs_scalar_mismatches() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pair(T)(left: T, right: T): T = {\n\
             return left;\n\
         };\n\
         fun[] main(): arr[int, 3] = {\n\
             var values: arr[int, 3] = {1, 2, 3};\n\
             return pair(values, 1);\n\
         };\n",
    )]);

    assert!(errors.iter().any(|error| {
        error.kind() == TypecheckErrorKind::IncompatibleType
    }), "Expected array-vs-scalar mismatch to fail with an incompatible-type error, got: {errors:?}");
}

#[test]
fn generic_routine_calls_reject_memo_container_vs_scalar_mismatches() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pair(T)(left: T, right: T): T = {\n\
             return left;\n\
         };\n\
         fun[] main(): int = {\n\
             var values: vec[int] = {1, 2, 3};\n\
             return pair(values, 1);\n\
         };\n",
    )]);

    assert!(errors.iter().any(|error| {
        error.kind() == TypecheckErrorKind::IncompatibleType
    }), "Expected memo-container-vs-scalar mismatch to fail with an incompatible-type error, got: {errors:?}");
}

#[test]
fn generic_routine_calls_reject_alias_backed_mismatches() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "ali Count: int;\n\
         ali Label: str;\n\
         fun pair(T)(left: T, right: T): T = {\n\
             return left;\n\
         };\n\
         fun[] main(): int = {\n\
             var count: Count = 1;\n\
             var label: Label = \"x\";\n\
             return pair(count, label);\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::IncompatibleType }),
        "Expected alias-backed mismatch to fail with an incompatible-type error, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_default_arguments_that_conflict_with_inferred_types() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pair(T)(left: T, right: T = 1): T = {\n\
             return left;\n\
         };\n\
         fun[] main(): chr = {\n\
             return pair(\"x\");\n\
         };\n",
    )]);

    assert!(errors.iter().any(|error| {
        error.kind() == TypecheckErrorKind::IncompatibleType
            && error
                .message()
                .contains("default value for parameter 'right' expects")
    }), "Expected defaulted generic parameters to keep an explicit generic/default mismatch error, got: {errors:?}");
}

#[test]
fn generic_routine_calls_reject_variadic_arguments_that_break_inferred_types() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun gather(T)(head: T, tail: ... T): T = {\n\
             return head;\n\
         };\n\
         fun[] main(): int = {\n\
             return gather(1, 2, \"x\");\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("call to 'gather' expects")
        }),
        "Expected variadic generic mismatches to fail locally, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_underconstrained_return_only_generics() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun make(T)(): T = {\n\
             panic(\"boom\");\n\
         };\n\
         fun[] main(): int = {\n\
             return make();\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("leaves generic parameter 'T' underconstrained")
                && error
                    .message()
                    .contains("inference only uses call arguments")
        }),
        "Expected underconstrained generic returns to fail explicitly, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_partially_inferred_generics() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun carry(T, U)(value: T): U = {\n\
             panic(\"boom\");\n\
         };\n\
         fun[] main(): int = {\n\
             return carry(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("leaves generic parameter 'U' underconstrained")
                && error
                    .message()
                    .contains("add an argument whose type mentions 'U'")
        }),
        "Expected partially inferred generic calls to fail explicitly, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_arguments_omitted_from_inference_even_with_nested_calls() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun choose(T, U)(left: T): U = {\n\
             panic(\"boom\");\n\
         };\n\
         fun id(V)(value: V): V = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return choose(id(1));\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("leaves generic parameter 'U' underconstrained")
                && error
                    .message()
                    .contains("inference only uses call arguments")
        }),
        "Expected omitted generic arguments to stay underconstrained in M1, got: {errors:?}"
    );
}

#[test]
fn generic_routine_calls_reject_context_only_inference() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun make(T)(): T = {\n\
             panic(\"boom\");\n\
         };\n\
         fun[] main(): int = {\n\
             var value: int = make();\n\
             return value;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("leaves generic parameter 'T' underconstrained")
                && error
                    .message()
                    .contains("make the routine stop depending on 'T' outside the argument list")
        }),
        "Expected contextual return typing to stay outside M1 inference, got: {errors:?}"
    );
}

#[test]
fn generic_routine_values_reject_returning_generic_routines() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun choose(): {fun (value: int): int} = {\n\
             return pick;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("cannot be used as a plain routine value")
        }),
        "Expected returning generic routines as values to stay unsupported in M1, got: {errors:?}"
    );
}

#[test]
fn generic_routine_values_reject_plain_callable_bindings() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             var chosen: {fun (value: int): int} = pick;\n\
             return chosen(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("cannot be used as a plain routine value")
        }),
        "Expected generic routine value binding to stay unsupported in M1, got: {errors:?}"
    );
}

#[test]
fn generic_routine_values_reject_storing_generic_routines_in_records() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         typ Holder: rec = {\n\
             var action: {fun (value: int): int};\n\
         };\n\
         fun[] main(): int = {\n\
             var holder: Holder = { action = pick };\n\
             return holder.action(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("cannot be used as a plain routine value")
        }),
        "Expected storing generic routines in aggregates to stay unsupported in M1, got: {errors:?}"
    );
}

#[test]
fn generic_routine_values_reject_plain_callable_arguments() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun call_once(action: {fun (value: int): int}): int = {\n\
             return action(1);\n\
         };\n\
         fun[] main(): int = {\n\
             return call_once(pick);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("cannot be used as a plain routine value")
        }),
        "Expected generic routine arguments to stay unsupported in M1, got: {errors:?}"
    );
}

#[test]
fn generic_routines_reject_constraints_exhaustively() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T: int)(value: T): T = {\n\
             return value;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains("must resolve to a standard declaration")
        }),
        "Expected non-standard generic constraints to be rejected, got: {errors:?}"
    );
}

#[test]
fn generic_routines_accept_standard_constraints_with_conforming_calls() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std geo: pro = {\n\
             fun area(): int;\n\
         };\n\
         typ Rect()(geo): rec = {\n\
             var width: int;\n\
         };\n\
         fun (Rect)area(): int = {\n\
             return 1;\n\
         };\n\
         fun pick(T: geo)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             var rect: Rect = { width = 1 };\n\
             pick(rect);\n\
             return 0;\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_routines_accept_generic_error_shells() {
    // The routine declares its error type as the same generic T as the
    // return value, exercising the full substitution path through
    // error shells.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun echo(T)(value: T, fail: bol): T / T = {\n\
             when(fail) {\n\
                 case(true) { report(value); }\n\
                 * { return value; }\n\
             }\n\
         };\n",
    )]);

    let (_echo_id, echo_symbol) = find_typed_symbol(&typed, "echo", SymbolKind::Routine);
    assert!(
        echo_symbol.declared_type.is_some(),
        "generic recoverable routine should lower to a typed signature"
    );
}

#[test]
fn template_style_generic_calls_remain_explicitly_rejected() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun pick(T)(value: T): T = {\n\
             return value;\n\
         };\n\
         fun[] main(): int = {\n\
             return pick$(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Unsupported
                && error
                    .message()
                    .contains("template instantiation is not yet supported")
        }),
        "Expected template-call syntax to remain outside generic-call M1 support, got: {errors:?}"
    );
}

#[test]
fn imported_generic_routine_calls_keep_the_current_workspace_boundary_explicit() {
    let root = unique_temp_dir("generic_workspace_imports_ok");
    create_dir_all(root.join("shared")).expect("shared fixture directory should exist");
    create_dir_all(root.join("app")).expect("app fixture directory should exist");
    write_fixture_files(
        &root,
        &[
            (
                "shared/lib.fol",
                "fun[exp] pick(T)(value: T): T = {\n\
                     return value;\n\
                 };\n\
                 fun[exp] choose(T, U)(left: T, right: U): U = {\n\
                     return right;\n\
                 };\n",
            ),
            (
                "app/main.fol",
                "use shared: loc = {\"../shared\"};\n\
                 fun[] main(): int = {\n\
                     var ready: bol = choose(1, true);\n\
                     when(ready) {\n\
                         case(true) { return pick(1); }\n\
                         * { return 0; }\n\
                     }\n\
                 };\n",
            ),
        ],
    );

    let errors = typecheck_fixture_entry_with_config(&root, "app", ResolverConfig::default())
        .expect_err("imported generic calls should keep the current workspace-aware boundary");
    assert!(errors.iter().any(|error| {
        error.kind() == TypecheckErrorKind::Unsupported
            && error
                .message()
                .contains("requires workspace-aware typechecking")
    }));
}

#[test]
fn imported_generic_routine_calls_keep_underconstrained_cases_behind_the_same_workspace_boundary() {
    let root = unique_temp_dir("generic_workspace_imports_underconstrained");
    create_dir_all(root.join("shared")).expect("shared fixture directory should exist");
    create_dir_all(root.join("app")).expect("app fixture directory should exist");
    write_fixture_files(
        &root,
        &[
            (
                "shared/lib.fol",
                "fun[exp] make(T)(): T = {\n\
                     panic(\"boom\");\n\
                 };\n",
            ),
            (
                "app/main.fol",
                "use shared: loc = {\"../shared\"};\n\
                 fun[] main(): int = {\n\
                     return make();\n\
                 };\n",
            ),
        ],
    );

    let errors = typecheck_fixture_entry_with_config(&root, "app", ResolverConfig::default())
        .expect_err(
            "imported underconstrained generic calls should fail at the same workspace boundary",
        );

    assert!(errors.iter().any(|error| {
        error.kind() == TypecheckErrorKind::Unsupported
            && error
                .message()
                .contains("requires workspace-aware typechecking")
    }));
}

#[test]
fn receiver_routines_bind_self_to_the_receiver_type() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Counter: rec = {\n\
             var total: int;\n\
         };\n\
         fun (Counter)read(): int = {\n\
             return self.total;\n\
         };\n\
         fun[] main(): int = {\n\
             var counter: Counter = { total = 3 };\n\
             return counter.read();\n\
         };\n",
    )]);

    let (_self_id, self_symbol) = find_typed_symbol(&typed, "self", SymbolKind::Parameter);
    let (_counter_id, counter_symbol) = find_typed_symbol(&typed, "Counter", SymbolKind::Type);
    let self_type = self_symbol
        .declared_type
        .expect("self should be typed as the receiver");
    match typed.type_table().get(self_type) {
        Some(CheckedType::Declared { symbol, .. }) => {
            assert_eq!(*symbol, counter_symbol.symbol_id)
        }
        other => panic!("self should keep the declared receiver type, got {other:?}"),
    }
}

#[test]
fn generic_receiver_routines_type_self_field_access_through_the_generic() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun (Box[T])get(T)(): T = {\n\
             return self.value;\n\
         };\n\
         fun[] main(): int = {\n\
             var box: Box[int] = { value = 7 };\n\
             return box.get();\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_type_templates_lower_before_later_source_units_instantiate_them() {
    // Regression: the template for `Box(T)` lives in a source unit that sorts
    // AFTER the unit that instantiates `Box[int]`. Type declarations must be
    // recorded for every source unit before any routine signature or eager
    // binding hint is lowered.
    let typed = typecheck_fixture_folder(&[
        (
            "main.fol",
            "fun[] main(): int = {\n\
                 var boxed: Box[int] = { value = 7 };\n\
                 return boxed.get();\n\
             };\n",
        ),
        (
            "shared.fol",
            "typ Box(T): rec = {\n\
                 value: T\n\
             };\n\
             fun (Box[T])get(T)(): T = {\n\
                 return self.value;\n\
             };\n",
        ),
    ]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_receiver_calls_reject_underconstrained_routine_generics() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Box(T): rec = {\n\
             value: T\n\
         };\n\
         fun (Box[T])stash(T, U)(extra: T): U = {\n\
             return extra;\n\
         };\n\
         fun[] main(): int = {\n\
             var boxed: Box[int] = { value = 5 };\n\
             return boxed.stash(1);\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| error.message().contains("underconstrained")),
        "underconstrained generic receiver call should be rejected: {errors:#?}"
    );
}

#[test]
fn constraint_required_routines_are_callable_on_constrained_generic_params() {
    // Standards-as-constraints: a constrained generic routine may call any
    // routine its constraint standard requires; the callee is resolved per
    // instantiation during monomorphization.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std sized: pro = {\n\
             fun size(): int;\n\
         };\n\
         typ Item()(sized): rec = {\n\
             var weight: int;\n\
         };\n\
         fun (Item)size(): int = {\n\
             return self.weight;\n\
         };\n\
         fun measure(T: sized)(thing: T): int = {\n\
             return thing.size();\n\
         };\n\
         fun[] main(): int = {\n\
             var it: Item = { weight = 3 };\n\
             return measure(it);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn constraint_calls_reject_routines_the_standard_does_not_require() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "std sized: pro = {\n\
             fun size(): int;\n\
         };\n\
         typ Item()(sized): rec = {\n\
             var weight: int;\n\
         };\n\
         fun (Item)size(): int = {\n\
             return self.weight;\n\
         };\n\
         fun measure(T: sized)(thing: T): int = {\n\
             return thing.volume();\n\
         };\n\
         fun[] main(): int = {\n\
             var it: Item = { weight = 3 };\n\
             return measure(it);\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| error.message().contains("not available")),
        "calling a routine the constraint does not require should fail: {errors:#?}"
    );
}

// ---------------------------------------------------------------------------
// Hardening round 5 regressions: generic composition bugs in typecheck.
// ---------------------------------------------------------------------------

#[test]
fn generic_routine_calls_substitute_instantiated_named_return_types() {
    // P3 regression: `wrap(T)(v: T): Box[T]` returns Box[int] at `wrap(7)`.
    // Before the fix the return type kept the raw `T` inside `Box`, so the
    // initializer `var r: Box[int] = wrap(7)` failed with a T1003 mismatch.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = { value: T };\n\
         fun wrap(T)(v: T): Box[T] = {\n\
             var b: Box[T] = { value = v };\n\
             return b;\n\
         };\n\
         fun[] main(): int = {\n\
             var r: Box[int] = wrap(7);\n\
             return r.value;\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_type_instantiation_accepts_constrained_generic_parameter() {
    // P4 regression: `Box(T: geo)` instantiated as `Box[T]` inside a routine
    // whose own `T` is also bound by `geo` must satisfy the bound without a
    // fresh conformance header on `T`.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std geo: pro = { fun area(): int; };\n\
         typ Rect()(geo): rec = { w: int };\n\
         fun (Rect)area(): int = { return 5; };\n\
         typ Box(T: geo): rec = { item: T };\n\
         fun measure(T: geo)(b: Box[T]): int = { return b.item.area(); };\n\
         fun[] main(): int = { return 0; };\n",
    )]);

    // The routine survives signature typechecking (no T1003 constraint error).
    let _ = find_named_routine_syntax_id(&typed, "measure");
}

#[test]
fn generic_routine_calls_infer_bindings_through_instantiated_record_arguments() {
    // P4 end-to-end: `measure(b)` where `b: Box[Rect]` must bind `T = Rect`
    // by recursing into the structural record parameter `Box[T]`.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std geo: pro = { fun area(): int; };\n\
         typ Rect()(geo): rec = { w: int };\n\
         fun (Rect)area(): int = { return 5; };\n\
         typ Box(T: geo): rec = { item: T };\n\
         fun measure(T: geo)(b: Box[T]): int = { return b.item.area(); };\n\
         fun[] main(): int = {\n\
             var r: Rect = { w = 1 };\n\
             var b: Box[Rect] = { item = r };\n\
             return measure(b);\n\
         };\n",
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn same_shaped_generic_receivers_dispatch_by_nominal_identity() {
    // With nominal identity for generic instantiations, `Box[int]` and
    // `Cup[int]` are distinct types even with identical structure, so a
    // method shared by name resolves to each type's own receiver routine
    // rather than gating as ambiguous.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Box(T): rec = { value: T };\n\
         typ Cup(T): rec = { value: T };\n\
         fun (Box[T])get(T)(): T = { return self.value; };\n\
         fun (Cup[T])get(T)(): T = { return self.value; };\n\
         fun[] main(): int = {\n\
             var b: Box[int] = { value = 3 };\n\
             var c: Cup[int] = { value = 4 };\n\
             return b.get() + c.get();\n\
         };\n",
    )]);
    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn generic_standard_used_as_generic_parameter_constraint_substitutes_its_args() {
    // A generic standard used as a generic-*parameter* constraint
    // (`drive(T: Iterator[int])`) binds the standard's own generic parameters
    // to the constraint arguments, so a constraint call `it.next()` types as
    // the instantiation argument (`int`) rather than the raw standard
    // parameter `T`. The constraint records the standard AND its args, and the
    // `drive` body typechecks with `main` inferring `int`.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std Iterator(T): pro = { fun next(): T; };\n\
         typ IntIter()(Iterator[int]): rec = { seed: int };\n\
         fun (IntIter)next(): int = { return 42; };\n\
         fun drive(T: Iterator[int])(it: T): int = { return it.next(); };\n\
         fun[] main(): int = {\n\
             var iter: IntIter = { seed = 1 };\n\
             return drive(iter);\n\
         };\n",
    )]);
    let drive = find_named_routine_syntax_id(&typed, "drive");
    assert_eq!(
        typed
            .typed_node(drive)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        ))),
        "constraint call `it.next()` should substitute Iterator[int] and type as int"
    );
}

#[test]
fn generic_standard_constraint_rejects_wrong_argument_conformers() {
    // A conformer that claims `Iterator[str]` does not satisfy an
    // `Iterator[int]` constraint: the args must match, not just the standard.
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "std Iterator(T): pro = { fun next(): T; };\n\
         typ StrIter()(Iterator[str]): rec = { seed: str };\n\
         fun (StrIter)next(): str = { return self.seed; };\n\
         fun drive(T: Iterator[int])(it: T): int = { return it.next(); };\n\
         fun[] main(): int = {\n\
             var iter: StrIter = { seed = \"x\" };\n\
             return drive(iter);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            let message = error.message();
            message.contains("satisfy standard") && message.contains("Iterator")
        }),
        "expected a conformance rejection for the wrong standard argument, got: {errors:#?}"
    );
}

#[test]
fn record_type_mismatch_messages_render_without_debug_formatting() {
    // P7 regression: named/structural types must render through the shared
    // renderer instead of leaking Rust `Debug` shapes such as
    // `Record { fields: {..} }`. Passing `Box[bol]` where `Box[int]` is expected
    // produces a mismatch between the named instantiations.
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Box(T): rec = { value: T };\n\
         fun take(v: Box[int]): int = { return v.value; };\n\
         fun[] main(): int = {\n\
             var b: Box[bol] = { value = true };\n\
             return take(b);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            let message = error.message();
            message.contains("expects")
                && message.contains("Box[int]")
                && message.contains("Box[bol]")
                && !message.contains("Record {")
                && !message.contains("Declared {")
        }),
        "record type mismatch message leaked Debug formatting: {errors:#?}"
    );
}

#[test]
fn two_level_constrained_generic_forwarding_typechecks() {
    // A constrained generic routine that forwards its generic argument to
    // another constrained template must typecheck: `outer`'s `v: T` satisfies
    // `inner`'s `T: geo` constraint by carrying the same constraint. The
    // monomorphization-stage propagation of these bindings is pinned in the
    // fol-lower mono tests (`two_level_constrained_templates_propagate_bindings`).
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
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
    )]);

    let main = find_named_routine_syntax_id(&typed, "main");
    assert_eq!(
        typed
            .typed_node(main)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

// A bound joins with `+`, and the parts need not be the same kind: the declared
// standard is resolved by symbol while the capability parts are compiler-owned.
#[test]
fn joined_bounds_mix_a_declared_standard_with_a_capability() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "std Shape: pro = {\n\
             fun area(): flt;\n\
         };\n\
         typ Square()(Shape, copy): rec = { side: flt };\n\
         fun (Square)area(): flt = {\n\
             return self.side * self.side;\n\
         };\n\
         fun[] wide(T: Shape + copy)(item: T): bol = {\n\
             return [cpy]item.area() > 1.0;\n\
         };\n\
         fun[] main(): int = {\n\
             var unit: Square = { side = 2.0 };\n\
             when(wide(unit)) {\n\
                 case(true) { }\n\
                 * { }\n\
             };\n\
             return 0;\n\
         };\n",
    )]);

    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}

#[test]
fn joined_bounds_still_require_the_declared_standard() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "std Shape: pro = {\n\
             fun area(): flt;\n\
         };\n\
         typ Square()(copy): rec = { side: flt };\n\
         fun[] wide(T: Shape + copy)(item: T): bol = {\n\
             return true;\n\
         };\n\
         fun[] main(): int = {\n\
             var unit: Square = { side = 2.0 };\n\
             when(wide(unit)) {\n\
                 case(true) { }\n\
                 * { }\n\
             };\n\
             return 0;\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| error.message().contains("satisfy standard 'Shape'")),
        "Expected the standard half of the bound to be checked, got: {errors:?}"
    );
}

// `copy` has no structural default: a `T: copy` bound must not launder the
// declaration that `[cpy]` demands directly.
#[test]
fn copy_bounds_require_the_declared_claim_at_call_sites() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Tally(): rec = { hits: int };\n\
         fun[] keep(T: copy)(item: T): int = {\n\
             var spare: T = [cpy]item;\n\
             return 0;\n\
         };\n\
         fun[] main(): int = {\n\
             var counted: Tally = { hits = 2 };\n\
             return keep(counted);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.message().contains("satisfy the 'copy' capability")
                && error.message().contains("'(copy)' conformance header")
        }),
        "Expected a copy-claim diagnostic naming the fix, got: {errors:?}"
    );
}

// The claim requirement must not reach past nominal aggregates: builtins carry
// `copy` without declaring it, a declared record satisfies it, and a bound
// generic forwards it to another bound generic.
#[test]
fn copy_bounds_still_admit_builtins_claims_and_forwarded_generics() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Tally()(copy): rec = { hits: int };\n\
         fun[] inner(T: copy)(item: T): int = {\n\
             var spare: T = [cpy]item;\n\
             return 0;\n\
         };\n\
         fun[] outer(T: copy)(item: T): int = {\n\
             return inner([cpy]item);\n\
         };\n\
         fun[] main(): int = {\n\
             var counted: Tally = { hits = 2 };\n\
             return outer(7) + inner(counted);\n\
         };\n",
    )]);

    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}
