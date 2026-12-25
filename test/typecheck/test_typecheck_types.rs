use super::*;

const PRELUDE: &str = "\
typ Node: rec = { value: int, name: str };
typ Color: ent = { con Red: int = 1; con Green: int = 2; con Blue: int = 3; };
typ Box(T): rec = { value: T };
std sized: pro = { fun size(): int; };
fun (Node)total(): int = { return self.value; };
fun[] pair(count: int, name: str): int = { return count; };
fun[] same(T)(x: T): T = { return x; };
fun[] make(T)(): vec[T] = { var made: vec[T] = {}; return made; };
fun[] first(T)(x: vec[T]): int = { return 1; };
pro[] quiet(): non = { return; };
";

/// The errors of a `main` that runs `body` after `declarations`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("types");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

/// Checks that `body` gives exactly `expected`, in any order, each entry being
/// a part of one message.
fn assert_errors(declarations: &str, body: &str, expected: &[&str]) {
    let errors = check(declarations, body);
    assert!(
        errors.len() == expected.len()
            && expected.iter().all(|part| {
                errors
                    .iter()
                    .any(|error| error.message().contains(part) && error.origin().is_some())
            }),
        "expected {expected:#?} for:\n{declarations}\n{body}\ngot: {errors:#?}"
    );
}

fn assert_accepted(cases: &[(&str, &str)]) {
    for (declarations, body) in cases {
        assert_errors(declarations, body, &[]);
    }
}

#[test]
fn every_statement_of_a_body_is_checked() {
    assert_errors(
        "",
        "var a: int = \"aa\"; var b: str = 5; var c: int = 1 + 1.5;",
        &[
            "initializer for 'a' expects 'int' but got 'str'",
            "initializer for 'b' expects 'str' but got 'int'",
            "operator '+' does not work on 'int' and 'flt'",
        ],
    );
}

#[test]
fn every_arm_and_nested_body_is_checked() {
    assert_errors(
        "",
        "if (true) { var a: int = \"aa\"; } else { var b: int = \"bb\"; };\n\
         loop (true) { var c: int = \"cc\"; break; };\n\
         when (3) { is (3) { var d: int = \"dd\"; } * { var e: int = \"ee\"; } };",
        &[
            "initializer for 'a'",
            "initializer for 'b'",
            "initializer for 'c'",
            "initializer for 'd'",
            "initializer for 'e'",
        ],
    );
}

#[test]
fn an_error_does_not_cause_follow_up_errors() {
    assert_errors(
        "",
        "var a = quiet(); var b = a + 1; b = 3; .echo(b);",
        &["initializer for 'a' does not have a type"],
    );
    let errors = check(
        "fun[] part(x: int): int = { if (x > 1) { return \"no\"; } else { return 2; }; };",
        "",
    );
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn operator_errors_use_source_spelling_and_say_what_to_do() {
    for (body, expected) in [
        (
            "var x: opt[int] = 3; .echo(x == nil);",
            "operator '==' does not work on 'opt[int]' and 'opt[int]'; take the value out first",
        ),
        (
            "var n: Node = { value = 1, name = \"aa\" }; .echo(n != n);",
            "operator '!=' does not work on 'Node' and 'Node'; compare the fields",
        ),
        (
            "var v: vec[int] = {1}; .echo(v == v);",
            "compare the elements",
        ),
        (
            "var a: u8 = 1; var b: int = 2; .echo(a + b);",
            "operator '+' does not work on 'u8' and 'int'; integer widths never mix",
        ),
        (
            "var a: int = 1; .echo(a * 1.5);",
            "convert the integer with '.int_to_flt(...)'",
        ),
        (
            "var c: Color = Color.Red; .echo(c < Color.Blue);",
            "operator '<' does not work on 'Color' and 'Color'",
        ),
        (
            "var a: u8 = 1; .echo(-a);",
            "an unsigned type has no negative values",
        ),
        (
            "var a: int = 1; .echo(a and true);",
            "it takes two 'bol' values",
        ),
        (
            "var a: int = 1; .echo(not a);",
            "operator 'not' does not work on 'int'",
        ),
    ] {
        assert_errors("", body, &[expected]);
    }
    assert_errors(
        "fun[] equal(T)(a, b: T): bol = { return a == b; };",
        "",
        &["declared as '(T: ord)'"],
    );
}

#[test]
fn a_condition_has_to_be_a_bol() {
    assert_errors(
        "",
        "if (1) { .echo(1); }; var x: opt[int] = 3; if (x) { .echo(2); };",
        &[
            "the condition has to be a 'bol' but it is 'int'",
            "the condition has to be a 'bol' but it is 'opt[int]'; test the shell with",
        ],
    );
}

#[test]
fn misspelled_names_get_the_closest_name() {
    for (body, expected) in [
        (
            "var n: Node = { value = 1, name = \"aa\" }; .echo(n.valeu);",
            "'Node' does not expose a field named 'valeu'; did you mean 'value'?",
        ),
        (
            "var n: Node = { valu = 1, name = \"aa\" };",
            "does not define a field named 'valu'; did you mean 'value'?",
        ),
        (
            "var c: Color = Color.Gren;",
            "'Color' does not expose a variant named 'Gren'; did you mean 'Green'?",
        ),
        (
            "var n: Node = { value = 1, name = \"aa\" }; .echo(n.totl());",
            "for the receiver type 'Node'; did you mean 'total'?",
        ),
        (
            ".echo(pair(coun = 1, name = \"aa\"));",
            "a parameter named 'coun'; did you mean 'count'?",
        ),
        (
            ".ecko(1);",
            "unknown dot-root intrinsic '.ecko(...)'; did you mean '.echo(...)'?",
        ),
        (
            "var c: Color = Color.Red(1);",
            "a variant with a payload is written with '::', as in 'Color::Red(...)'",
        ),
        (
            "var c: Color = Color.Black;",
            "its variants are 'Blue', 'Green', 'Red'",
        ),
    ] {
        assert_errors("", body, &[expected]);
    }
}

#[test]
fn a_field_called_like_a_method_is_explained() {
    assert_errors(
        "typ Hook: rec = { run: {fun (x: int): int} };",
        "var n: Node = { value = 1, name = \"aa\" }; .echo(n.value());\n\
         var hook: Hook = { run = fun[](x: int): int = { return x; } }; .echo(hook.run(1));",
        &[
            "'value' is a field, so read it without '(...)'",
            "'run' is a field that holds a routine",
        ],
    );
}

#[test]
fn calls_name_the_argument_that_does_not_fit() {
    assert_errors(
        "",
        ".echo(pair(\"aa\", \"bb\")); var x: int = 3; .echo(x(4));",
        &[
            "call to 'pair' expects 'int' but got 'str' (parameter 'count')",
            "'x' has the type 'int' and cannot be called",
        ],
    );
    assert_errors(
        "",
        "var v: vec[int] = make();",
        &["name the type as in 'make::[int](...)'"],
    );
    assert_errors(
        "",
        ".echo(first({1, 2}));",
        &["name the element type as in 'first::[int](...)'"],
    );
}

#[test]
fn type_names_have_to_stand_for_a_value_type() {
    let errors = check("", "var b: Box = { value = 3 }; var s: sized = 3;");
    let lines = PRELUDE.lines().count() + 2;
    for expected in [
        "the generic type 'Box' needs 1 type argument(s), as in 'Box[int]'",
        "standard 'sized' is a static contract, not a value type",
    ] {
        assert!(
            errors.iter().any(|error| error.message().contains(expected)
                && error.origin().is_some_and(|origin| origin.line > lines)),
            "expected '{expected}' at its use, got: {errors:#?}"
        );
    }
}

#[test]
fn a_type_name_is_not_a_value() {
    assert_errors(
        "",
        "var a = Node; var b = Color; var c = sized; .echo(Box);",
        &[
            "'Node' is a type, not a value",
            "'Color' is a type, not a value",
            "'sized' is a standard, not a value",
            "'Box' is a type, not a value",
        ],
    );
    assert_errors(
        "fun[] odd(T)(x: T): int = { var y = T; return 1; };",
        "",
        &["'T' is a type parameter, not a value"],
    );
}

#[test]
fn nested_declarations_report_every_error() {
    assert_errors(
        "",
        "var a: Box = { value = 3 }; var b: sized = 3; var c: int = \"cc\";",
        &[
            "the generic type 'Box' needs 1 type argument(s)",
            "standard 'sized' is a static contract",
        ],
    );
}

#[test]
fn argument_counts_respect_defaults() {
    let declarations = "fun[] part(x: int, y: int = 7): int = { return y; };";
    assert_errors(
        declarations,
        ".echo(part()); .echo(part(1, 2, 3));",
        &[
            "expects 1 to 2 args but got 0",
            "expects 1 to 2 args but got 3",
        ],
    );
    assert_errors("", ".echo(pair(1));", &["expects 2 args but got 1"]);
}

#[test]
fn a_called_routine_value_is_named() {
    assert_errors(
        "",
        "var list: vec[{fun (x: int): int}] = { fun[](x: int): int = { return x; } };\n\
         .echo(list[0](\"aa\")); .echo(3(4));",
        &[
            "call to 'list[...]' expects 'int' but got 'str'",
            "a value of the type 'int' cannot be called",
        ],
    );
}

#[test]
fn a_shell_takes_the_literal_of_its_payload() {
    assert_accepted(&[
        ("", "var a: opt[Node] = { value = 1, name = \"aa\" }; var b: err[Node] = { 2, \"bb\" };"),
        ("", "var a: opt[vec[u8]] = { 1, 2 }; var b: opt[Color] = Color.Red; var c: opt[Color] = Color::Red;"),
        ("typ List: rec = { value: int, next: opt[@List] };", "var a: List = { 1, { 2, nil } };"),
    ]);
}

#[test]
fn a_generic_entry_takes_its_type_arguments_from_the_destination() {
    let maybe = "typ Maybe(T): ent = { con Some: T; con None; };";
    assert_accepted(&[(
        maybe,
        "var a: Maybe[int] = Maybe::Some(3); var b: Maybe[str] = Maybe::None;",
    )]);
    assert_errors(
        maybe,
        "var a = Maybe::Some(3); var b = Maybe::None; var c: Maybe[int] = Maybe.None;\n\
         var d: Maybe[int] = Maybe::Some(\"aa\");",
        &[
            "name them as in 'Maybe::Some::[int](...)'",
            "store 'Maybe::None' at a declared type such as 'Maybe[int]' first",
            "a variant of the generic type 'Maybe' is written 'Maybe::None'",
            "entry constructor 'Maybe::Some' expects 'int' but got 'str'",
        ],
    );
}

#[test]
fn types_defined_in_terms_of_themselves_are_refused() {
    for (declarations, expected) in [
        ("ali A: B; ali B: A;", "is defined in terms of itself"),
        (
            "ali Deep: vec[Deep];",
            "the alias 'Deep' is defined in terms of itself",
        ),
        (
            "typ Hook: rec = { run: {fun (x: Hook): int} };",
            "recursive value type 'Hook'",
        ),
        (
            "typ Link: rec = { back: chn[tx, Link], value: int };",
            "recursive value type 'Link'",
        ),
    ] {
        assert_errors(declarations, "", &[expected]);
    }
    assert_accepted(&[
        ("ali Chain: opt[@Chain];", ""),
        (
            "typ Tree: rec = { left: opt[@Tree], up: ptr[Tree], run: {fun (x: @Tree): int} };",
            "",
        ),
    ]);
}

#[test]
fn a_literal_index_has_to_be_inside_the_array() {
    assert_errors(
        "",
        "var a: arr[int, 3] = {1, 2, 3}; .echo(a[3]);",
        &["index 3 is outside an array of 3 elements, whose last index is 2"],
    );
    assert_accepted(&[("", "var a: arr[int, 3] = {1, 2, 3}; .echo(a[2]);")]);
}

#[test]
fn constants_take_the_type_they_are_stored_at() {
    assert_accepted(&[
        ("", "var a: u8 = 250 + 5; var b: i8 = 5; .echo(b * -1); .echo(b + (1 + 2)); .echo(1 + 2 == 3);"),
        ("", "var a: opt[u8] = 3; var b: opt[str] = \"a\"; var c: opt[flt[32]] = 1.5; var d: err[str] = \"b\";"),
        ("", "var a: str = \"a\" + \"b\"; var b: @str = \"c\"; var c: opt[i8] = -128;"),
    ]);
    assert_errors(
        "",
        "var a: opt[u8] = 300;",
        &["the literal 300 does not fit 'u8'"],
    );
    assert_errors(
        "",
        "var a: int = 3; var b: u8 = a + 1;",
        &["expects 'u8' but got 'int'"],
    );
}

#[test]
fn a_when_used_as_a_statement_may_have_arms_of_any_type() {
    assert_accepted(&[
        ("", "if (true) { .echo(1); } else { .echo(\"ab\"); };"),
        ("", "if (true) { same(1); } else { same(\"ab\"); };"),
        ("", "when (3) { is (3) { when (4) { is (4) { same(1); } * { same(\"ab\"); } }; } * { quiet(); } };"),
    ]);
    assert_errors(
        "",
        "var x = when (3) { is (3) -> 1; * -> \"bb\"; };",
        &["every branch has to give the same type"],
    );
}

#[test]
fn the_arms_of_a_when_take_the_expected_type() {
    assert_accepted(&[
        ("", "var x: opt[int] = when (3) { is (3) -> 1; * -> nil; };"),
        ("", "var x: u8 = when (3) { is (3) -> 200; * -> 1; };"),
        (
            "fun[] pick(x: int): opt[str] = { return when (x) { is (3) -> \"a\"; * -> nil; }; };",
            "",
        ),
    ]);
}

#[test]
fn entries_of_one_shape_do_not_mix() {
    let declarations =
        "typ A1: ent = { con R; con G: int; }; typ B1: ent = { con R; con G: int; };\n\
                        pro[] take(b: B1): non = { return; };";
    assert_errors(
        declarations,
        "var a: B1 = A1.R; var b: B1 = A1::G(3); var c: vec[A1] = {B1.R}; take(A1.R);\n\
         var d: A1 = A1.R; var e: bol = d == B1.R; var f: bol = .eq(d, B1.R);\n\
         when (d) { is (B1.R) {} * {} };",
        &[
            "initializer for 'a' expects 'B1' but got 'A1'",
            "initializer for 'b' expects 'B1' but got 'A1'",
            "container element expects 'A1' but got 'B1'",
            "call to 'take' expects 'B1' but got 'A1'",
            "operator '==' does not work on 'A1' and 'B1'; an entry compares only with values of its own type",
            ".eq(...) expects two comparable scalar operands but got 'A1' and 'B1'",
            "when condition expects 'A1' but got 'B1'",
        ],
    );
    assert_errors(
        declarations,
        "var a: A1 = A1.R; when (a) { is (B1::G(v)) {} * {} };",
        &["entry pattern 'B1::G' matches 'B1', not scrutinee type 'A1'"],
    );
    assert_errors(
        "typ A1: ent = { con R: int = 1; }; typ B1: ent = { con R: int; };",
        "var a: A1 = A1.R; var b: B1 = B1.R;",
        &["entry variant 'R' requires a payload"],
    );
}

#[test]
fn a_when_over_a_bol_needs_both_arms_or_a_default() {
    assert_accepted(&[(
        "",
        "when (true) { is (true) {} is (false) {} };\n\
         var a: int = when (true) { is (false) -> 1; is (true) -> 2; };",
    )]);
    assert_errors(
        "",
        "when (true) { is (true) {} };",
        &["when expressions require a default branch"],
    );
}
