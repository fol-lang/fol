use super::unique_temp_dir;
use std::process::Command;

const BUILD: &str = r#"
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "types", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "types", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

/// Builds `declarations` with a `main` that runs `body`. Gives the printed
/// lines, or the output of the compiler when it refuses the program.
fn build_and_run(declarations: &str, body: &str) -> Result<Vec<String>, String> {
    let root = unique_temp_dir("types_programs");
    std::fs::create_dir_all(root.path().join("src")).expect("the package folder should be created");
    std::fs::write(root.path().join("build.fol"), BUILD).expect("build.fol should be written");
    let source =
        format!("{declarations}\npro[] main(): int = {{\n{body}\nreturn 0;\n}};\n");
    std::fs::write(root.path().join("src/main.fol"), source).expect("main.fol should be written");
    let build = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["code", "build", "--output", "plain", "--std-root"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/lang/library"))
        .env("NO_COLOR", "1")
        .current_dir(root.path())
        .output()
        .expect("folc should start");
    if !build.status.success() {
        return Err(format!(
            "{}{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        ));
    }
    let run = Command::new(root.path().join(".fol/install/bin/types"))
        .output()
        .expect("the program should start");
    assert!(run.status.success(), "{run:?}");
    Ok(String::from_utf8_lossy(&run.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

fn assert_prints(declarations: &str, body: &str, expected: &[&str]) {
    match build_and_run(declarations, body) {
        Ok(lines) => assert_eq!(lines, expected, "{declarations}\n{body}"),
        Err(output) => panic!("{declarations}\n{body}\nwas refused: {output}"),
    }
}

/// Checks that the compiler refuses the program with a located `message`.
fn assert_refused(declarations: &str, body: &str, message: &str) {
    match build_and_run(declarations, body) {
        Ok(lines) => panic!("{declarations}\n{body}\nwas accepted and printed {lines:?}"),
        Err(output) => assert!(
            output.contains(message) && output.contains("--> "),
            "expected a located '{message}', got: {output}"
        ),
    }
}

#[test]
fn global_records_keep_their_values_and_defaults() {
    assert_prints(
        "typ Item: rec = { a: int = 9, b: str, c: int, d: opt[str] };\n\
         var named: Item = { b = \"q\", c = -4, d = \"z\" };\n\
         var placed: Item = { -3, \"w\", 5, nil };",
        ".echo(named.a); .echo(named.b); .echo(named.c); .echo(named.d);\n\
         .echo(placed.a); .echo(placed.b); .echo(placed.c); .echo(placed.d);",
        &["9", "q", "-4", "some(z)", "-3", "w", "5", "nil"],
    );
}

#[test]
fn globals_that_need_a_computation_are_refused_where_they_stand() {
    for value in ["3 * 4", "same(3)", "other + 1"] {
        assert_refused(
            &format!(
                "var other: int = 1; var made: int = {value};\n\
                 fun[] same(x: int): int = {{ return x; }};"
            ),
            ".echo(made);",
            "the initializer of the global 'made' has to be a literal",
        );
    }
    assert_refused(
        "var a: int = b; var b: int = a;",
        ".echo(a);",
        "the initializer of the global 'a' leads back to 'a' itself",
    );
}

#[test]
fn arms_of_a_when_are_stored_at_the_expected_type() {
    assert_prints(
        "fun[] pick(x: int): opt[str] = { return when (x) { is (3) -> \"a\"; * -> nil; }; };\n\
         fun[] small(x: int): u8 = { return when (x) { is (1) -> 1; * { var q: u8 = 9; q + 1 } }; };",
        ".echo(pick(3)); .echo(pick(4)); .echo(small(1)); .echo(small(2));\n\
         var x: opt[int] = when (3) { is (3) -> 1; * -> nil; }; .echo(x);",
        &["some(a)", "nil", "1", "10", "some(1)"],
    );
}

#[test]
fn statement_arms_of_different_types_run() {
    assert_prints(
        "pro[] number(x: int): int = { .echo(x); return x; };\n\
         pro[] text(x: int): str = { .echo(x + 10); return \"ab\"; };",
        "var list: vec[int] = {1, 2, 3};\n\
         loop (n in list) { if (n == 2) { number(n); } else { text(n); }; };",
        &["11", "2", "13"],
    );
}

#[test]
fn constants_are_computed_at_the_type_they_are_stored_at() {
    assert_prints(
        "",
        "var a: u8 = 250 + 5; .echo(a); var b: i8 = 5; .echo(b * -1); .echo(b + (1 + 2));\n\
         var c: opt[i8] = -128; .echo(c); var d: opt[str] = \"a\"; .echo(d);\n\
         var e: str = \"a\" + \"b\"; .echo(e); var f: vec[opt[u8]] = {1 + 1, nil}; .echo(f);",
        &["255", "-5", "8", "some(-128)", "some(a)", "ab", "vec[some(2), nil]"],
    );
}

#[test]
fn explicit_type_arguments_shape_the_arguments() {
    assert_prints(
        "fun[] same(T)(x: T): T = { return x; };\n\
         fun[] size(T)(x: vec[T]): int = { return .len(x); };\n\
         fun[] count(T)(x: ... T): int = { return .len(x); };\n\
         fun[] second(T, U)(x: T, y: U): U = { return y; };",
        "var a: u8 = same::[u8](3) + 4; .echo(a); .echo(size::[int]({1, 2, 3}));\n\
         .echo(second::[int, str](3, \"a\") + \"bc\"); .echo(count::[u8](1, 2));",
        &["7", "3", "abc", "2"],
    );
}

#[test]
fn entry_values_are_stored_whole_in_boxes_and_shells() {
    assert_prints(
        "typ Color: ent = { con Red: int = 1; con Blue: int = 3; };\n\
         ali Tint: Color;",
        "var a: @Color = Color.Blue; .echo(a); var b: @Color = Color::Red; .echo(b);\n\
         var c: opt[Color] = Color.Blue; .echo(c); var d: Tint = Tint.Blue; .echo(d);\n\
         var e: opt[Tint] = Tint::Red; .echo(e); var f: int = Color.Blue; .echo(f);",
        &[
            "Color.Blue { payload: 3 }",
            "Color.Red { payload: 1 }",
            "some(Color.Blue { payload: 3 })",
            "Color.Blue { payload: 3 }",
            "some(Color.Red { payload: 1 })",
            "3",
        ],
    );
}

#[test]
fn record_literals_fill_boxes_and_shells() {
    assert_prints(
        "typ Node: rec = { value: int, name: str };\n\
         typ List: rec = { value: int, next: opt[@List] };",
        "var a: @Node = { 1, \"a\" }; .echo(a); var b: opt[@Node] = { 2, \"b\" }; .echo(b);\n\
         var c: opt[Node] = { value = 3, name = \"c\" }; .echo(c);\n\
         var list: List = { value = 4, next = { value = 5, next = nil } };\n\
         when (list.next) { on (rest) { .echo(rest.value); } * { .echo(0); } };",
        &[
            "Node { value: 1, name: a }",
            "some(Node { value: 2, name: b })",
            "some(Node { value: 3, name: c })",
            "5",
        ],
    );
}

#[test]
fn generic_entries_are_built_and_matched() {
    assert_prints(
        "typ Maybe(T): ent = { con Some: T; con None; };\n\
         fun[] make(x: int): Maybe[int] = { if (x > 1) { return Maybe::Some(x); }; return Maybe::None; };\n\
         fun[] either(T)(from: Maybe[T], other: T): T = {\n\
             when (from) { is (Maybe::Some(value)) { return value; } * { return other; } };\n\
         };",
        ".echo(either(make(3), 9)); .echo(either(make(0), 9));",
        &["3", "9"],
    );
}

#[test]
fn declarations_inside_a_body_are_refused_where_they_stand() {
    assert_refused(
        "",
        "fun[] inner(x: int): int = { return x; }; .echo(inner(3));",
        "the routine 'inner' is declared inside a routine body",
    );
    assert_refused(
        "",
        "typ Inner: rec = { value: int }; .echo(3);",
        "the type 'Inner' is declared inside a routine body",
    );
}

#[test]
fn a_block_can_stand_in_for_a_failed_call() {
    assert_prints(
        "fun[] risky(x: int): int / str = { if (x < 0) { report \"bad\"; }; return x; };",
        "var a: int = risky(-1) || { var k: int = 4; k + 1 }; .echo(a);\n\
         var b: int = risky(2) || { panic \"no\"; }; .echo(b);",
        &["5", "2"],
    );
}

#[test]
fn a_generic_routine_that_grows_its_own_type_is_refused() {
    assert_refused(
        "typ Box(T): rec = { value: T };\n\
         fun[] grow(T)(x: T): int = { var b: Box[T] = { value = x }; return grow(b); };",
        ".echo(grow(0));",
        "the generic routine 'grow' needs itself for ever more types",
    );
}
