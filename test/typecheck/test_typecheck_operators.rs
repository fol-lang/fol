use super::*;

#[test]
fn binary_add_rejects_mismatched_types() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             return 1 + true;\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Adding int and bol should be rejected, got: {errors:?}"
    );
}

#[test]
fn binary_add_accepts_matching_int_operands() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             return 1 + 2;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn binary_add_accepts_matching_float_operands() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): flt = {\n\
             return 1.0 + 2.0;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn binary_add_accepts_matching_string_operands() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): str = {\n\
             return \"hello\" + \"world\";\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn binary_sub_rejects_string_operands() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): str = {\n\
             return \"a\" - \"b\";\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Subtracting strings should be rejected, got: {errors:?}"
    );
}

#[test]
fn logical_and_rejects_int_operands() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): bol = {\n\
             return 1 and 2;\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Logical 'and' on integers should be rejected, got: {errors:?}"
    );
}

#[test]
fn comparison_lt_rejects_bool_operands() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): bol = {\n\
             return true < false;\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Ordering comparison on booleans should be rejected, got: {errors:?}"
    );
}

#[test]
fn equality_accepts_matching_int_operands() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): bol = {\n\
             return 1 == 2;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn negation_rejects_bool_operand() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             return -true;\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Negating a boolean should be rejected, got: {errors:?}"
    );
}

#[test]
fn not_rejects_int_operand() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): bol = {\n\
             return .not(1);\n\
         };\n",
    )]);

    assert!(
        errors
            .iter()
            .any(|error| { error.kind() == TypecheckErrorKind::InvalidInput }),
        "Boolean not on integer should be rejected, got: {errors:?}"
    );
}

#[test]
fn return_type_mismatch_is_rejected() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): str = {\n\
             return 42;\n\
         };\n",
    )]);

    assert!(
        !errors.is_empty(),
        "Returning int from str function should be rejected"
    );
}

#[test]
fn argument_type_mismatch_is_rejected() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] add(a: int, b: int): int = {\n\
             return a + b;\n\
         };\n\
         fun[] main(): int = {\n\
             return add(1, true);\n\
         };\n",
    )]);

    assert!(
        !errors.is_empty(),
        "Passing bool where int is expected should be rejected"
    );
}

#[test]
fn assignment_type_mismatch_is_rejected() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             var x: int = true;\n\
             return x;\n\
         };\n",
    )]);

    assert!(
        !errors.is_empty(),
        "Assigning bool to int variable should be rejected"
    );
}

#[test]
fn division_by_zero_type_still_valid() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): int = {\n\
             return 10 / 0;\n\
         };\n",
    )]);
    assert!(
        !typed.type_table().is_empty(),
        "Division by zero is a runtime concern, not a type error"
    );
}

#[test]
fn ne_operator_accepts_matching_types() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(a: int, b: int): bol = {\n\
             return a != b;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn ge_le_operators_accept_ordered_types() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(a: int, b: int): bol = {\n\
             var ge: bol = a >= b;\n\
             var le: bol = a <= b;\n\
             return ge and le;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn vec_literal_accepts_homogeneous_int_elements() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): vec[int] = {\n\
             return {1, 2, 3};\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn vec_literal_rejects_heterogeneous_elements() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): vec[int] = {\n\
             return {1, true, 3};\n\
         };\n",
    )]);

    assert!(
        !errors.is_empty(),
        "Mixing int and bool in vec[int] should be rejected"
    );
}

#[test]
fn map_literal_accepts_matching_key_value_types() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): map[str, int] = {\n\
             return {{\"hello\", 1}, {\"world\", 2}};\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn opt_wrap_and_nil_typecheck_correctly() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): opt[int] = {\n\
             return nil;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn chained_boolean_logic_typechecks() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(a: bol, b: bol, c: bol): bol = {\n\
             return (a and b) or (b xor c);\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

#[test]
fn nested_arithmetic_typechecks() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(x: int, y: int): int = {\n\
             return (x + y) * (x - y);\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

/// A negative literal takes the width the context asked for.
///
/// `-1` is unary minus over a bare `1`, and a bare int literal is `int` on its
/// own -- so without threading the expectation to the operand, no sized-int
/// literal below zero could be written at all.
#[test]
fn a_negative_literal_takes_the_expected_width() {
    let typed = typecheck_fixture_folder(&[(
        "main.fol",
        "fun[] main(): int = {\n\
        \x20    var a: int[32] = -1;\n\
        \x20    var b: int[16] = -300;\n\
        \x20    var c: int[64] = -2;\n\
        \x20    return 0;\n\
         };\n",
    )]);
    assert!(!typed.type_table().is_empty());
}

/// An unsigned width has no negative values, and says so at the literal.
#[test]
fn a_negative_literal_is_refused_at_an_unsigned_width() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "fun[] main(): int = {\n\
        \x20    var a: int[u32] = -1;\n\
        \x20    return 0;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| error.to_string().contains("u32")),
        "the refusal should name the unsigned width, got: {errors:?}"
    );
}

/// §5.3: a closure holding loans is nonescaping, and `[mov]` is an escape.
///
/// The bare-identifier egress checks never saw a move-tagged operand, so a
/// loan-holding closure could be moved into a record, returned past the owner
/// it borrowed from, and called. The operation itself is where it is refused.
#[test]
fn moving_a_loan_holding_closure_is_refused() {
    let errors = typecheck_fixture_folder_errors(&[(
        "main.fol",
        "typ Holder: rec = {\n\
             f: {fun (): int},\n\
         };\n\
         fun keep(f: {fun (): int}): Holder = {\n\
             var h: Holder = { f = [mov]f };\n\
             return h;\n\
         };\n\
         fun make(): Holder = {\n\
             var base: int = 41;\n\
             var step: {fun (): int} = fun()[base[bor]]: int = { return base + 1; };\n\
             var held: Holder = keep([mov]step);\n\
             return held;\n\
         };\n\
         fun[] main(): int = {\n\
             var held: Holder = make();\n\
             return 0;\n\
         };\n",
    )]);

    assert!(
        errors.iter().any(|error| {
            error.kind() == TypecheckErrorKind::Ownership
                && error
                    .to_string()
                    .contains("closure 'step' holds borrowed captures and cannot escape its scope")
        }),
        "moving a loan-holding closure must be refused, got: {errors:?}"
    );
}
