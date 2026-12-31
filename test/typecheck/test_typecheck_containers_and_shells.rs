use super::*;
use fol_typecheck::TypecheckCapabilityModel;

#[test]
fn workspace_entry_value_typing_accepts_imported_named_entry_contexts() {
    let root = unique_temp_dir("workspace_imported_entry_values");
    create_dir_all(&root).expect("Fixture root should be creatable");
    write_fixture_files(
        &root,
        &[
            (
                "shared/lib.fol",
                concat!(
                    "typ[exp] Status: ent = {\n",
                    "    var OK: int = 1;\n",
                    "    var FAIL: int = 2;\n",
                    "};\n",
                    "fun[exp] echo(status: Status): Status = {\n",
                    "    return status;\n",
                    "};\n",
                ),
            ),
            (
                "app/main.fol",
                concat!(
                    "use shared: loc = {\"../shared\"};\n",
                    "var imported_status: Status = Status.OK;\n",
                    "fun[] main(): Status = {\n",
                    "    return echo(Status.FAIL);\n",
                    "};\n",
                ),
            ),
        ],
    );

    let typed = typecheck_fixture_workspace_entry_with_config(&root, "app", ResolverConfig::default())
        .expect("Workspace entry typing should accept imported named entry values in bindings, returns, and call arguments");
    let (_status_id, status) = find_typed_symbol(&typed, "Status", SymbolKind::Type);
    let syntax_id = find_named_routine_syntax_id(&typed, "main");

    assert_eq!(
        typed.type_table().get(
            status
                .declared_type
                .expect("imported entry type should retain a declared shell")
        ),
        Some(&CheckedType::Entry {
            variants: BTreeMap::from([
                ("FAIL".to_string(), Some(typed.builtin_types().int)),
                ("OK".to_string(), Some(typed.builtin_types().int)),
            ]),
        })
    );
    assert!(matches!(
        typed
            .typed_node(syntax_id)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(CheckedType::Declared {
            name,
            kind: DeclaredTypeKind::Type,
            ..
        }) if name == "Status"
    ));
}

#[test]
fn workspace_aggregate_typing_keeps_qualified_imported_record_and_entry_surfaces() {
    let root = unique_temp_dir("workspace_qualified_imported_aggregates");
    create_dir_all(&root).expect("Fixture root should be creatable");
    write_fixture_files(
        &root,
        &[
            (
                "shared/lib.fol",
                concat!(
                    "typ[exp] User: rec = {\n",
                    "    count: int;\n",
                    "};\n",
                    "var[exp] current: User = { count = 1 };\n",
                    "typ[exp] Status: ent = {\n",
                    "    var OK: int = 1;\n",
                    "    var FAIL: int = 2;\n",
                    "};\n",
                    "fun[exp] echo(status: Status): Status = {\n",
                    "    return status;\n",
                    "};\n",
                ),
            ),
            (
                "app/main.fol",
                concat!(
                    "use shared: loc = {\"../shared\"};\n",
                    "fun[] main(): Status = {\n",
                    "    var total: int = shared::current.count;\n",
                    "    return shared::echo(shared::Status.OK);\n",
                    "};\n",
                ),
            ),
        ],
    );

    let typed = typecheck_fixture_workspace_entry_with_config(
        &root,
        "app",
        ResolverConfig::default(),
    )
    .expect(
        "Workspace entry typing should keep qualified imported record and entry aggregate surfaces",
    );
    let syntax_id = find_named_routine_syntax_id(&typed, "main");

    assert!(matches!(
        typed
            .typed_node(syntax_id)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(CheckedType::Declared {
            name,
            kind: DeclaredTypeKind::Type,
            ..
        }) if name == "Status"
    ));
}

#[test]
fn shell_typing_accepts_optional_and_error_payload_lifting() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "ali MaybeText: opt[str];\n\
         ali Failure: err[str];\n\
         var label: MaybeText = \"ok\";\n\
         var issue: Failure = \"bad\";\n\
         fun[] maybe(): MaybeText = {\n\
             return \"ready\";\n\
         };\n\
         fun[] fail(): int / Failure = {\n\
             report \"broken\";\n\
             return 0;\n\
         };\n",
    )]);

    let (maybe_id, _maybe_alias) = find_typed_symbol(&typed, "MaybeText", SymbolKind::Alias);
    let (failure_id, _failure_alias) = find_typed_symbol(&typed, "Failure", SymbolKind::Alias);
    let (_label_id, label) = find_typed_symbol(&typed, "label", SymbolKind::ValueBinding);
    let (_issue_id, issue) = find_typed_symbol(&typed, "issue", SymbolKind::ValueBinding);
    let maybe_syntax = find_named_routine_syntax_id(&typed, "maybe");
    let fail_syntax = find_named_routine_syntax_id(&typed, "fail");

    assert_eq!(
        typed
            .type_table()
            .get(label.declared_type.expect("optional binding should lower")),
        Some(&CheckedType::Declared {
            symbol: maybe_id,
            name: "MaybeText".to_string(),
            kind: DeclaredTypeKind::Alias,
            args: Vec::new(),
        })
    );
    assert_eq!(
        typed
            .type_table()
            .get(issue.declared_type.expect("error binding should lower")),
        Some(&CheckedType::Declared {
            symbol: failure_id,
            name: "Failure".to_string(),
            kind: DeclaredTypeKind::Alias,
            args: Vec::new(),
        })
    );
    assert_eq!(
        typed
            .typed_node(maybe_syntax)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Declared {
            symbol: maybe_id,
            name: "MaybeText".to_string(),
            kind: DeclaredTypeKind::Alias,
            args: Vec::new(),
        })
    );
    assert_eq!(
        typed
            .typed_node(fail_syntax)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        )))
    );
}

#[test]
fn shell_typing_rejects_mismatched_optional_payloads() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "ali MaybeText: opt[str];\n\
         fun[] bad(): int = {\n\
             var label: MaybeText = 1;\n\
             return 0;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("initializer for 'label' expects")
        }),
        "Expected an optional-shell mismatch diagnostic, got: {errors:?}"
    );
}

#[test]
fn shell_typing_accepts_shipped_v3_pointer_types() {
    let _typed = typecheck_fixture_folder(&[("main.fol", "ali CounterPtr: ptr[int];\n")]);
}

#[test]
fn core_model_rejects_heap_backed_type_surfaces() {
    let errors = typecheck_fixture_folder_errors_with_config(
        &[(
            "main.fol",
            concat!(
                "ali Label: str;\n",
                "ali Numbers: vec[int];\n",
                "ali Steps: seq[int];\n",
                "ali Names: set[str];\n",
                "ali Scores: map[str, int];\n",
            ),
        )],
        TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Core,
        },
    );

    let messages = errors
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>();
    assert!(messages
        .iter()
        .any(|message| message.contains("str requires heap support")));
    assert!(messages
        .iter()
        .any(|message| message.contains("vec[...] requires heap support")));
    assert!(messages
        .iter()
        .any(|message| message.contains("seq[...] requires heap support")));
    assert!(messages
        .iter()
        .any(|message| message.contains("set[...] requires heap support")));
    assert!(messages
        .iter()
        .any(|message| message.contains("map[...] requires heap support")));
}

#[test]
fn core_model_rejects_inferred_string_literals() {
    let errors = typecheck_fixture_folder_errors_with_config(
        &[(
            "main.fol",
            concat!(
                "fun[] text(): int = {\n",
                "    var label = \"ok\";\n",
                "    return 0;\n",
                "};\n",
            ),
        )],
        TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Core,
        },
    );

    let messages = errors
        .iter()
        .map(|error| error.message())
        .collect::<Vec<_>>();
    assert!(messages
        .iter()
        .any(|message| message.contains("string literals require heap support")));
}

#[test]
fn operator_typing_accepts_v1_scalar_operator_families() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] math(): int = {\n\
             return 1 + 2 * 3 - 4 % 2;\n\
         };\n\
         fun[] text(): str = {\n\
             return \"ab\" + \"cd\";\n\
         };\n\
         fun[] compare(): bol = {\n\
             return 1 < 2 and 3 != 4;\n\
         };\n\
         fun[] invert(flag: bol): bol = {\n\
             return not flag xor false;\n\
         };\n",
    )]);

    for (name, expected) in [
        (
            "math",
            CheckedType::Builtin(BuiltinType::Int(fol_types::IntWidth::DEFAULT)),
        ),
        ("text", CheckedType::Builtin(BuiltinType::Str)),
        ("compare", CheckedType::Builtin(BuiltinType::Bool)),
        ("invert", CheckedType::Builtin(BuiltinType::Bool)),
    ] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&expected),
            "Expected {name} to typecheck as {expected:?}"
        );
    }
}

#[test]
fn operator_typing_rejects_invalid_scalar_pairs_and_pointer_operators() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_math(): int = {\n\
             return true + 1;\n\
         };\n\
         fun[] bad_logic(): bol = {\n\
             return 1 and 2;\n\
         };\n\
         fun[] bad_ref(value: int): int = {\n\
             return [ref]value;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains("operator '+' does not work on 'bol' and 'int'")
        }),
        "Expected an invalid arithmetic-operator diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains("operator 'and' does not work on 'int' and 'int'")
        }),
        "Expected an invalid logical-operator diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("got 'ptr[int]'")
        }),
        "Expected the typed pointer result to mismatch the int return, got: {errors:?}"
    );
}

#[test]
fn intrinsic_comparison_typing_accepts_v1_equality_pairs() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] same_number(): bol = {\n\
             return .eq(1, 1);\n\
         };\n\
         fun[] different_flag(flag: bol): bol = {\n\
             return .nq(flag, false);\n\
         };\n\
         fun[] same_text(): bol = {\n\
             return .eq(\"Ada\", \"Ada\");\n\
         };\n",
    )]);

    for name in ["same_number", "different_flag", "same_text"] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Bool)),
            "Expected {name} to lower to bool"
        );
    }
}

#[test]
fn intrinsic_comparison_typing_rejects_wrong_arity_and_mixed_scalar_pairs() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_arity(): bol = {\n\
             return .eq(1);\n\
         };\n\
         fun[] bad_pair(): bol = {\n\
             return .eq(1, \"Ada\");\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".eq(...) expects exactly 2 argument(s) but got 1")
        }),
        "Expected wrong-arity intrinsic diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".eq(...) expects two comparable scalar operands")
        }),
        "Expected wrong-type-family intrinsic diagnostic, got: {errors:?}"
    );
}

#[test]
fn intrinsic_ordered_comparison_typing_accepts_v1_ordered_pairs() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] ints(): bol = {\n\
             return .lt(1, 2);\n\
         };\n\
         fun[] text(): bol = {\n\
             return .ge(\"Ada\", \"Ada\");\n\
         };\n\
         fun[] chars(): bol = {\n\
             return .le('a', 'z');\n\
         };\n\
         fun[] floats(): bol = {\n\
             return .gt(3.5, 1.0);\n\
         };\n",
    )]);

    for name in ["ints", "text", "chars", "floats"] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Bool)),
            "Expected {name} to lower to bool"
        );
    }
}

#[test]
fn intrinsic_ordered_comparison_typing_rejects_non_ordered_pairs() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_bool(): bol = {\n\
             return .lt(true, false);\n\
         };\n\
         fun[] bad_mixed(): bol = {\n\
             return .gt(1, 1.0);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".lt(...) expects two ordered scalar operands")
        }),
        "Expected ordered-family intrinsic diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".gt(...) expects two ordered scalar operands")
        }),
        "Expected mixed ordered-family intrinsic diagnostic, got: {errors:?}"
    );
}

#[test]
fn intrinsic_boolean_typing_accepts_not_for_bool_values() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] flip(flag: bol): bol = {\n\
             return .not(flag);\n\
         };\n\
         fun[] literal(): bol = {\n\
             return .not(false);\n\
         };\n",
    )]);

    for name in ["flip", "literal"] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Bool)),
            "Expected {name} to lower to bol through .not(...)",
        );
    }
}

#[test]
fn intrinsic_boolean_typing_rejects_wrong_arity_and_non_boolean_operands() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_arity(): bol = {\n\
             return .not();\n\
         };\n\
         fun[] bad_type(): bol = {\n\
             return .not(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".not(...) expects exactly 1 argument(s) but got 0")
        }),
        "Expected wrong-arity .not diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".not(...) expects one boolean operand but got 'int'")
        }),
        "Expected non-boolean .not diagnostic, got: {errors:?}"
    );
}

#[test]
fn intrinsic_query_typing_accepts_len_for_v1_length_queries() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] text_len(): int = {\n\
             return .len(\"Ada\");\n\
         };\n\
         fun[] seq_len(items: seq[int]): int = {\n\
             return .len(items);\n\
         };\n",
    )]);

    for name in ["text_len", "seq_len"] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Int(
                fol_types::IntWidth::DEFAULT
            ))),
            "Expected {name} to lower to int through .len(...)",
        );
    }
}

#[test]
fn intrinsic_query_typing_rejects_wrong_arity_and_non_length_operands() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_arity(items: seq[int]): int = {\n\
             return .len(items, items);\n\
         };\n\
         fun[] bad_type(): int = {\n\
             return .len(1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".len(...) expects exactly 1 argument(s) but got 2")
        }),
        "Expected wrong-arity .len diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error.message().contains(
                    ".len(...) expects one string, array, vector, sequence, set, or map operand",
                )
                && error.message().contains("'int'")
        }),
        "Expected non-length .len diagnostic, got: {errors:?}"
    );
}

#[test]
fn intrinsic_query_typing_covers_full_v1_length_family_matrix() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Flagged: rec = {\n\
             name: str;\n\
         };\n\
         fun[] text_len(): int = {\n\
             return .len(\"Ada\");\n\
         };\n\
         fun[] arr_len(items: arr[int, 3]): int = {\n\
             return .len(items);\n\
         };\n\
         fun[] vec_len(items: vec[int]): int = {\n\
             return .len(items);\n\
         };\n\
         fun[] seq_len(items: seq[int]): int = {\n\
             return .len(items);\n\
         };\n\
         fun[] set_len(items: set[int, str]): int = {\n\
             return .len(items);\n\
         };\n\
         fun[] map_len(items: map[str, int]): int = {\n\
             return .len(items);\n\
         };\n",
    )]);

    for name in [
        "text_len", "arr_len", "vec_len", "seq_len", "set_len", "map_len",
    ] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Int(
                fol_types::IntWidth::DEFAULT
            ))),
            "Expected {name} to lower to int through .len(...)",
        );
    }
}

#[test]
fn core_model_keeps_array_length_queries_available() {
    let typed = typecheck_fixture_folder_with_config(
        &[(
            "main.fol",
            concat!(
                "fun[] arr_len(items: arr[int, 3]): int = {\n",
                "    return .len(items);\n",
                "};\n",
            ),
        )],
        TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Core,
        },
    );

    let syntax_id = find_named_routine_syntax_id(&typed, "arr_len");
    assert_eq!(
        typed
            .typed_node(syntax_id)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        ))),
        "Expected array .len(...) to remain available in 'fol_model = core'",
    );
}

#[test]
fn mem_model_accepts_dynamic_length_queries() {
    let typed = typecheck_fixture_folder_with_config(
        &[(
            "main.fol",
            concat!(
                "fun[] text_len(): int = {\n",
                "    return .len(\"Ada\");\n",
                "};\n",
                "fun[] seq_len(items: seq[int]): int = {\n",
                "    return .len(items);\n",
                "};\n",
            ),
        )],
        TypecheckConfig {
            capability_model: TypecheckCapabilityModel::Memo,
        },
    );

    for name in ["text_len", "seq_len"] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Int(
                fol_types::IntWidth::DEFAULT
            ))),
            "Expected {name} to retain dynamic .len(...) support in 'fol_model = memo'",
        );
    }
}

#[test]
fn intrinsic_query_typing_rejects_non_query_receiver_families() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Flagged: rec = {\n\
             name: str;\n\
         };\n\
         fun[] bad_record(value: Flagged): int = {\n\
             return .len(value);\n\
         };\n\
         fun[] bad_optional(value: opt[str]): int = {\n\
             return .len(value);\n\
         };\n",
    )]);

    assert_eq!(
        errors
            .iter()
            .filter(|error| {
                error.kind() == TypecheckErrorKind::InvalidInput
                    && error.message().contains(
                        ".len(...) expects one string, array, vector, sequence, set, or map operand",
                    )
            })
            .count(),
        2,
        "Expected rejected .len diagnostics for record and optional receivers, got: {errors:?}"
    );
}

#[test]
fn intrinsic_query_typing_accepts_len_and_refuses_unknown_queries() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] count(items: seq[int]): int = {\n\
             return .len(items);\n\
         };\n",
    )]);
    let count_syntax_id = find_named_routine_syntax_id(&typed, "count");
    assert_eq!(
        typed
            .typed_node(count_syntax_id)
            .and_then(|node| node.inferred_type)
            .and_then(|type_id| typed.type_table().get(type_id)),
        Some(&CheckedType::Builtin(BuiltinType::Int(
            fol_types::IntWidth::DEFAULT
        ))),
        "Expected .len(...) to type as the query intrinsic",
    );

    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] capacity(items: seq[int]): int = {\n\
             return .cap(items);\n\
         };\n\
         fun[] low_bound(items: seq[int]): int = {\n\
             return .low(items);\n\
         };\n\
         fun[] limited(value: int, low: int, high: int): int = {\n\
             return .clamp(value, low, high);\n\
         };\n",
    )]);

    for expected in [
        "unknown dot-root intrinsic '.cap(...)'",
        "unknown dot-root intrinsic '.low(...)'",
        "unknown dot-root intrinsic '.clamp(...)'",
    ] {
        assert!(
            errors.iter().any(|error| {
                error.kind() == TypecheckErrorKind::InvalidInput
                    && error.message().contains(expected)
            }),
            "Expected unknown intrinsic diagnostic containing '{expected}', got: {errors:?}"
        );
    }
}

#[test]
fn intrinsic_diagnostic_typing_accepts_echo_as_a_value_preserving_tap() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "pro[] log_flag(flag: bol): bol = {\n\
             return .echo(flag);\n\
         };\n\
         pro[] log_count(items: seq[int]): int = {\n\
             return .echo(.len(items));\n\
         };\n",
    )]);

    for (name, expected) in [
        ("log_flag", CheckedType::Builtin(BuiltinType::Bool)),
        (
            "log_count",
            CheckedType::Builtin(BuiltinType::Int(fol_types::IntWidth::DEFAULT)),
        ),
    ] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&expected),
            "Expected {name} to preserve its operand type through .echo(...)",
        );
    }
}

#[test]
fn intrinsic_diagnostic_typing_rejects_wrong_arity_for_echo() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_arity(): int = {\n\
             return .echo();\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".echo(...) expects exactly 1 argument(s) but got 0")
        }),
        "Expected wrong-arity .echo diagnostic, got: {errors:?}"
    );
}

#[test]
fn retired_memory_intrinsics_are_unknown_including_deallocation() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] free_value(value: int): int = {\n\
             return .de_alloc(value);\n\
         };\n\
         fun[] hand_back(value: int): int = {\n\
             return .give_back(value);\n\
         };\n\
         fun[] take_address(value: int): int = {\n\
             return .address_of(value);\n\
         };\n\
         fun[] read_pointer(value: int): int = {\n\
             return .pointer_value(value);\n\
         };\n\
         fun[] borrow_value(value: int): int = {\n\
             return .borrow_from(value);\n\
         };\n",
    )]);

    for intrinsic in [
        // `de_alloc` is now retired like the rest rather than deferred to V4.
        "unknown dot-root intrinsic '.de_alloc(...)'",
        "unknown dot-root intrinsic '.give_back(...)'",
        "unknown dot-root intrinsic '.address_of(...)'",
        "unknown dot-root intrinsic '.pointer_value(...)'",
        "unknown dot-root intrinsic '.borrow_from(...)'",
    ] {
        assert!(
            errors.iter().any(|error| {
                error.message().contains(intrinsic)
            }),
            "Expected retired/boundary intrinsic diagnostic containing '{intrinsic}', got: {errors:?}"
        );
    }
}

#[test]
fn intrinsic_comparison_typing_covers_full_v1_scalar_matrix() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] eq_ints(): bol = {\n\
             return .eq(1, 1);\n\
         };\n\
         fun[] eq_floats(): bol = {\n\
             return .eq(1.0, 1.0);\n\
         };\n\
         fun[] eq_bools(): bol = {\n\
             return .eq(true, false);\n\
         };\n\
         fun[] eq_chars(): bol = {\n\
             return .eq('a', 'z');\n\
         };\n\
         fun[] eq_text(): bol = {\n\
             return .eq(\"Ada\", \"Lin\");\n\
         };\n\
         fun[] lt_ints(): bol = {\n\
             return .lt(1, 2);\n\
         };\n\
         fun[] lt_floats(): bol = {\n\
             return .lt(1.0, 2.0);\n\
         };\n\
         fun[] lt_chars(): bol = {\n\
             return .lt('a', 'z');\n\
         };\n\
         fun[] lt_text(): bol = {\n\
             return .lt(\"Ada\", \"Lin\");\n\
         };\n",
    )]);

    for name in [
        "eq_ints",
        "eq_floats",
        "eq_bools",
        "eq_chars",
        "eq_text",
        "lt_ints",
        "lt_floats",
        "lt_chars",
        "lt_text",
    ] {
        let syntax_id = find_named_routine_syntax_id(&typed, name);
        assert_eq!(
            typed
                .typed_node(syntax_id)
                .and_then(|node| node.inferred_type)
                .and_then(|type_id| typed.type_table().get(type_id)),
            Some(&CheckedType::Builtin(BuiltinType::Bool)),
            "Expected {name} to resolve to bol across the supported V1 scalar matrix",
        );
    }
}

#[test]
fn intrinsic_comparison_typing_rejects_non_scalar_and_cross_family_pairs() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad_container(): bol = {\n\
             return .eq({1, 2}, {1, 2});\n\
         };\n\
         fun[] bad_ordered_bool(): bol = {\n\
             return .lt(true, false);\n\
         };\n\
         fun[] bad_mixed_eq(): bol = {\n\
             return .eq(1, 1.0);\n\
         };\n\
         fun[] bad_mixed_lt(): bol = {\n\
             return .lt('a', 1);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".eq(...) expects two comparable scalar operands")
        }),
        "Expected non-scalar equality-family intrinsic diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::InvalidInput
                && error
                    .message()
                    .contains(".lt(...) expects two ordered scalar operands")
        }),
        "Expected ordered-family intrinsic diagnostic, got: {errors:?}"
    );
}

#[test]
fn coercion_policy_rejects_implicit_int_float_cross_family_conversions() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] take_float(value: flt): flt = {\n\
             return value;\n\
         };\n\
         fun[] bad_binding(): int = {\n\
             var count: int = 1.5;\n\
             return count;\n\
         };\n\
         fun[] bad_call(): flt = {\n\
             return take_float(1);\n\
         };\n\
         fun[] bad_return(): int = {\n\
             return 1.5;\n\
         };\n\
         fun[] bad_report(): int / int = {\n\
             report 1.5;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("initializer for 'count' expects")
        }),
        "Expected an initializer coercion diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("call to 'take_float' expects")
        }),
        "Expected a call coercion diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("return expects")
        }),
        "Expected a return coercion diagnostic, got: {errors:?}"
    );
    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::IncompatibleType
                && error.message().contains("report expects")
        }),
        "Expected a report coercion diagnostic, got: {errors:?}"
    );
}

#[test]
fn indexed_element_assignment_is_accepted_for_positional_containers() {
    for (shape, source) in [
        (
            "array local",
            "pro[] main(): int = {\n\
                 var[mut] cells: arr[int, 4] = { 0, 0, 0, 0 };\n\
                 cells[2] = 7;\n\
                 return cells[2];\n\
             };\n",
        ),
        (
            "vector local",
            "pro[] main(): str = {\n\
                 var[mut] names: vec[str] = { \"a\", \"b\" };\n\
                 names[1] = \"beta\";\n\
                 return names[1];\n\
             };\n",
        ),
        (
            "container in a field, through a mutable receiver",
            "typ Machine: rec = { ram: arr[int, 4] };\n\
             pro[exp] (Machine[mut, bor]) poke(slot: int, value: int): non = {\n\
                 self.ram[slot] = value;\n\
                 return;\n\
             };\n\
             pro[] main(): int = {\n\
                 var[mut] m: Machine = { ram = { 0, 0, 0, 0 } };\n\
                 m.poke(1, 9);\n\
                 return m.ram[1];\n\
             };\n",
        ),
    ] {
        // Panics with the diagnostics if the shape does not typecheck.
        let typed = typecheck_fixture_folder(&[("main.fol", source)]);
        assert!(
            typed
                .typed_node(find_named_routine_syntax_id(&typed, "main"))
                .is_some(),
            "{shape} must typecheck"
        );
    }
}

#[test]
fn indexed_element_assignment_rejects_the_shapes_it_cannot_honour() {
    // Each rejection exists for its own reason, so each carries its own text —
    // a shared message would hide which rule was hit.
    for (shape, needle, source) in [
        (
            "immutable binding",
            "immutable binding",
            "fun[] main(): int = {\n\
                 var[imu] cells: arr[int, 4] = { 0, 0, 0, 0 };\n\
                 cells[0] = 1;\n\
                 return 0;\n\
             };\n",
        ),
        (
            "map takes its keys through insert",
            "'.insert(key, value)'",
            "fun[] main(): int = {\n\
                 var[mut] ages: map[str, int] = { {\"ada\", 1} };\n\
                 ages[\"ada\"] = 2;\n\
                 return 0;\n\
             };\n",
        ),
        (
            "seq is a persistent list",
            "persistent linked-list",
            "fun[] main(): int = {\n\
                 var[mut] items: seq[int] = { 1, 2 };\n\
                 items[0] = 9;\n\
                 return 0;\n\
             };\n",
        ),
        (
            "set is the tuple-member form",
            "tuple-member form",
            "fun[] main(): int = {\n\
                 var[mut] members: set[int] = { 1 };\n\
                 members[0] = 9;\n\
                 return 0;\n\
             };\n",
        ),
        (
            "a linear element would be lost",
            "move-only element",
            "typ Handle()(lin, fin): rec = { id: int };\n\
             pro (Handle)finalize(): non = { return; };\n\
             fun[] main(): int = {\n\
                 var[mut] slots: arr[Handle, 2] = { { id = 1 }, { id = 2 } };\n\
                 slots[0] = { id = 3 };\n\
                 return 0;\n\
             };\n",
        ),
        (
            "a map lookup would copy a fin value",
            "with 'fin' values, which would hand out copies",
            "typ Handle()(fin): rec = { id: int };\n\
             pro (Handle)finalize(): non = { return; };\n\
             fun[] main(): int = {\n\
                 var[mut] slots: map[int, Handle] = {};\n\
                 var found: opt[Handle] = slots.get(1);\n\
                 return 0;\n\
             };\n",
        ),
        (
            "all values of a map would be copies",
            "with 'fin' values, which would hand out copies",
            "typ Handle()(fin): rec = { id: int };\n\
             pro (Handle)finalize(): non = { return; };\n\
             fun[] main(): int = {\n\
                 var[mut] slots: map[int, Handle] = {};\n\
                 return .len(slots.values());\n\
             };\n",
        ),
        (
            "a move-only element would be dropped",
            "move-only element",
            "fun[] main(): int = {\n\
                 var seed: int = 1;\n\
                 var[mut] links: arr[ptr[int], 2] = { [ref]seed, [ref]seed };\n\
                 links[0] = [ref]seed;\n\
                 return 0;\n\
             };\n",
        ),
        (
            "map in a place path is not addressable",
            "mutable place targets",
            "typ Slot: rec = { val: int };\n\
             typ Holder: rec = { slots: map[str, Slot] };\n\
             fun[] main(): int = {\n\
                 var[mut] h: Holder = { slots = {} };\n\
                 h.slots[\"a\"].val = 1;\n\
                 return 0;\n\
             };\n",
        ),
    ] {
        let errors = typecheck_fixture_folder_errors(&[("main.fol", source)]);
        assert!(
            errors.iter().any(|error| error.message().contains(needle)),
            "{shape} should be rejected with '{needle}': {errors:#?}"
        );
    }
}

#[test]
fn a_value_binding_does_not_hide_an_entry_type_it_case_folds_with() {
    // Name lookup folds case and underscores, so `var node` and `typ Node`
    // share one key and the binding wins. An instance field read must stay on
    // the instance; a variant read must still find the type.
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ Node: ent = { var LEAF: int = 3; };\n\
         typ Point: rec = { node: int };\n\
         fun[] main(): int = {\n\
             var node: int = 5;\n\
             var point: Point = { node = 9 };\n\
             return Node.LEAF + node + point.node;\n\
         };\n",
    )]);
    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());

    // The fallback is narrow: a same-named type without that member must not
    // capture a genuine field read.
    let unrelated = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Node: ent = { var LEAF: int = 3; };\n\
         fun[] main(): int = {\n\
             var node: int = 5;\n\
             return node.missing;\n\
         };\n",
    )]);
    assert!(
        !unrelated.is_empty(),
        "a field the entry does not declare must still be rejected"
    );
}

#[test]
fn type_declarations_accept_the_hidden_option() {
    // `fun[hid]` was accepted while `typ[hid]` was an "Unknown type option".
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "typ[hid] Secret: rec = { n: int };\n\
         typ[exp] Open: rec = { n: int };\n\
         fun[] main(): int = {\n\
             var s: Secret = { n = 7 };\n\
             var o: Open = { n = 1 };\n\
             return s.n + o.n;\n\
         };\n",
    )]);
    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}

// A container method reaches a place, so its receiver carries the same
// ownership obligations as any other read: `.push` must not be a way around
// them.
#[test]
fn container_methods_reject_a_moved_receiver() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] take(v: vec[int]): int = {\n\
             return .len(v);\n\
         };\n\
         fun[] bad(): int = {\n\
             var[mut] cells: vec[int] = {1, 2};\n\
             var seen: int = take([mov]cells);\n\
             cells.push(3);\n\
             return seen;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error.message()
                    == "use of moved binding 'cells'; to keep it, pass '[cln]cells' instead of '[mov]cells'"
        }),
        "Expected a moved-receiver diagnostic, got: {errors:?}"
    );
}

#[test]
fn container_methods_reject_a_moved_receiver_field() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Holder(): rec = { cells: vec[int] };\n\
         fun[] take(v: vec[int]): int = {\n\
             return .len(v);\n\
         };\n\
         fun[] bad(): int = {\n\
             var[mut] holder: Holder = { cells = {1, 2} };\n\
             var seen: int = take([mov]holder.cells);\n\
             holder.cells.push(3);\n\
             return seen;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error.message() == "use of moved field 'holder.cells'"
        }),
        "Expected a moved-field diagnostic, got: {errors:?}"
    );
}

#[test]
fn container_methods_reject_a_borrowed_receiver() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad(): int = {\n\
             var[mut] cells: vec[int] = {1, 2};\n\
             var[bor] view: vec[int] = cells;\n\
             cells.push(3);\n\
             return .len(view);\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::OwnerBorrowed
                && error.message() == "owner 'cells' is inaccessible while borrowed"
        }),
        "Expected an owner-borrowed diagnostic, got: {errors:?}"
    );
}

// The rejections above must not cost the ordinary shapes: a live container, a
// receiver moved only after its last method call, and a borrow whose last use
// precedes the mutation.
#[test]
fn container_methods_accept_receivers_that_are_still_owned() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] take(v: vec[int]): int = {\n\
             return .len(v);\n\
         };\n\
         fun[] main(): int = {\n\
             var[mut] cells: vec[int] = {1};\n\
             cells.push(2);\n\
             var[bor] view: vec[int] = cells;\n\
             var seen: int = .len(view);\n\
             cells.push(3);\n\
             return seen + take([mov]cells);\n\
         };\n",
    )]);

    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}

// A `[bor]` capture is a read-only loan, and a container method is the other
// way to write through one: `.push` must be refused where assignment is.
#[test]
fn deferred_borrow_captures_reject_container_mutation() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad(): int = {\n\
             var[mut] cells: vec[int] = {1};\n\
             dfr[cells[bor]] { cells.push(2); };\n\
             return 0;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error.message().contains("read-only loan")
                && error.message().contains("cells[mut, bor]")
        }),
        "Expected a read-only capture diagnostic, got: {errors:?}"
    );
}

// A routine value may not take the composite mutable loan at all, so it is told
// what it cannot do rather than pointed at a capture form it may not use.
#[test]
fn routine_value_borrow_captures_reject_writes_without_offering_a_mutable_loan() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] bad(): int = {\n\
             var[mut] total: int = 0;\n\
             var bump: {fun (): int} = fun()[total[bor]]: int = {\n\
                 total = total + 1;\n\
                 return total;\n\
             };\n\
             return bump();\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error.message().contains("a routine value cannot assign")
                && !error.message().contains("[mut, bor]")
        }),
        "Expected a routine-value capture diagnostic, got: {errors:?}"
    );
}

// Observing through the loan stays legal, and a value capture owns its copy, so
// neither may be caught by the rejection above.
#[test]
fn borrow_captures_still_admit_reads_and_value_captures() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             var[mut] cells: vec[int] = {1};\n\
             var owned: vec[int] = {1};\n\
             var seen: {fun (): int} = fun()[cells[bor]]: int = {\n\
                 return .len(cells);\n\
             };\n\
             var grown: {fun (): int} = fun()[owned[mov]]: int = {\n\
                 owned.push(2);\n\
                 return .len(owned);\n\
             };\n\
             dfr[cells[mut, bor]] { cells.push(3); };\n\
             return seen() + grown();\n\
         };\n",
    )]);

    assert!(typed
        .typed_node(find_named_routine_syntax_id(&typed, "main"))
        .is_some());
}
