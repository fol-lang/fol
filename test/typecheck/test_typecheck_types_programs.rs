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
    build_and_run_with(&[], declarations, body)
}

/// Like `build_and_run`, with more source files below `src`.
pub(super) fn build_and_run_with(
    files: &[(&str, &str)],
    declarations: &str,
    body: &str,
) -> Result<Vec<String>, String> {
    let root = unique_temp_dir("types_programs");
    let main = format!("{declarations}\npro[] main(): int = {{\n{body}\nreturn 0;\n}};\n");
    std::fs::create_dir_all(root.path().join("src")).expect("the package folder should be created");
    std::fs::write(root.path().join("build.fol"), BUILD).expect("build.fol should be written");
    for (path, source) in files.iter().copied().chain([("main.fol", main.as_str())]) {
        let path = root.path().join("src").join(path);
        std::fs::create_dir_all(path.parent().expect("a source file is in a folder"))
            .expect("the source folder should be created");
        std::fs::write(path, source).expect("the source file should be written");
    }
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

pub(super) fn assert_prints(declarations: &str, body: &str, expected: &[&str]) {
    match build_and_run(declarations, body) {
        Ok(lines) => assert_eq!(lines, expected, "{declarations}\n{body}"),
        Err(output) => panic!("{declarations}\n{body}\nwas refused: {output}"),
    }
}

/// Checks that the compiler refuses the program with a located `message`.
pub(super) fn assert_refused(declarations: &str, body: &str, message: &str) {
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
        &[
            "255",
            "-5",
            "8",
            "some(-128)",
            "some(a)",
            "ab",
            "vec[some(2), nil]",
        ],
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

#[test]
fn entries_of_one_shape_are_different_types() {
    assert_prints(
        "std seen: pro = { fun look(): int; };\n\
         typ A1()(seen): ent = { con V0; con V1; };\n\
         typ B1()(seen): ent = { con V0; con V1; };\n\
         typ Both: rec = { a: A1, b: B1 };\n\
         ali Same: A1;\n\
         fun (A1)look(): int = { return 6; };\n\
         fun (B1)look(): int = { return 205; };\n\
         fun[] ask(T: seen)(k: T): int = { return k.look(); };\n\
         fun[] name(T)(k: T): str = { return .type_name(k); };",
        "var a: A1 = A1.V0; var b: B1 = B1.V0;\n\
         .echo(ask(a)); .echo(ask(b)); .echo(ask(A1.V0)); .echo(ask(B1::V0));\n\
         .echo(A1.V0); .echo(b); .echo(name(a)); .echo(name(b));\n\
         var both: Both = { a = A1.V1, b = B1.V1 }; .echo(both);\n\
         var va: vec[A1] = { A1.V0 }; var vb: vec[B1] = { B1.V0 }; .echo(va); .echo(vb);\n\
         var ma: map[A1, int] = {{A1.V1, 1}}; var mb: map[B1, int] = {{B1.V1, 2}};\n\
         .echo(ma[A1.V1]); .echo(mb[B1.V1]); .echo(mb);\n\
         var sb: set[B1] = { B1.V0 }; .echo(sb);\n\
         var other: Same = A1.V0; .echo(other == a); .echo(other);",
        &[
            "6",
            "205",
            "6",
            "205",
            "A1.V0",
            "B1.V0",
            "A1",
            "B1",
            "Both { a: A1.V1, b: B1.V1 }",
            "vec[A1.V0]",
            "vec[B1.V0]",
            "1",
            "2",
            "map{B1.V1: 2}",
            "set{B1.V0}",
            "true",
            "A1.V0",
        ],
    );
}

#[test]
fn types_of_one_name_in_two_folders_are_different_types() {
    let part = |look: i32, first: &str, second: &str| {
        let source = format!(
            "typ[exp] Kind()(st::seen): ent = {{ con {first}: int = {look}; con {second}: int = 0; }};\n\
             typ[exp] Item()(st::seen): rec = {{ {first}: int = {look}, {second}: int }};\n\
             fun[exp] (Kind)look(): int = {{ return {look}; }};\n\
             fun[exp] (Item)look(): int = {{ return {look} + 1; }};\n"
        );
        "use st: loc = {\"../st\"};\n".to_string() + &source
    };
    let printed = build_and_run_with(
        &[
            ("st/lib.fol", "std[exp] seen: pro = { fun look(): int; };\n"),
            ("one/lib.fol", &part(10, "x", "y")),
            ("two/lib.fol", &part(20, "y", "x")),
        ],
        "use st: loc = {\"st\"};\nuse one: loc = {\"one\"};\nuse two: loc = {\"two\"};\n\
         fun[] ask(T: st::seen)(k: T): int = { return k.look(); };",
        ".echo(ask(one::Kind.x)); .echo(ask(two::Kind.x));\n\
         var a: one::Item = { 3, 4 }; var b: two::Item = { 3, 4 };\n\
         .echo(ask(a)); .echo(ask(b)); .echo(a.x); .echo(b.x);\n\
         var c: two::Item = { x = 1 }; .echo(c.y); .echo(two::Kind.y);",
    );
    let expected = [
        "10",
        "20",
        "11",
        "21",
        "3",
        "4",
        "20",
        "Kind.y { payload: 20 }",
    ];
    assert_eq!(printed, Ok(expected.map(str::to_string).to_vec()));
}

#[test]
fn records_of_one_shape_keep_their_own_order_and_defaults() {
    assert_prints(
        "typ I: rec = { v: int = 7 }; typ J: rec = { v: int = 9 };\n\
         typ P: rec = { x: int, y: int }; typ Q: rec = { y: int, x: int };\n\
         typ Box(T): rec = { v: T, n: int = 3 }; typ Cup(T): rec = { v: T, n: int = 4 };\n\
         var gi: I = {}; var gp: P = { 1, 2 }; var gq: Q = { 1, 2 };",
        "var i: I = {}; var j: J = {}; .echo(i); .echo(j); .echo(gi);\n\
         var p: P = { 1, 2 }; var q: Q = { 1, 2 };\n\
         .echo(p.x); .echo(q.x); .echo(gp.x); .echo(gq.x);\n\
         var b: Box[int] = { 1 }; var c: Cup[int] = { v = 1 }; .echo(b.n); .echo(c.n);",
        &[
            "I { v: 7 }",
            "J { v: 9 }",
            "I { v: 7 }",
            "1",
            "2",
            "1",
            "2",
            "3",
            "4",
        ],
    );
}

#[test]
fn values_of_generic_types_show_the_declared_name() {
    assert_prints(
        "typ Box(T): rec = { value: T }; typ Maybe(T): ent = { con Some: T; con None; };\n\
         typ Other(T): ent = { con Some: T; con None; };",
        "var a: Box[int] = { value = 3 }; var b: Box[Box[str]] = { value = { value = \"k\" } };\n\
         .echo(a); .echo(b);\n\
         var c: Maybe[int] = Maybe::Some(3); var d: Other[str] = Other::None;\n\
         .echo(c); .echo(d); .echo(.type_name(c)); .echo(.type_name(d));",
        &[
            "Box { value: 3 }",
            "Box { value: Box { value: k } }",
            "Maybe.Some { payload: 3 }",
            "Other.None",
            "Maybe[int]",
            "Other[str]",
        ],
    );
}

#[test]
fn a_when_over_a_bol_with_both_arms_needs_no_default() {
    assert_prints(
        "fun[] pick(b: bol): int = { when (b) { is (true) { return 1; } is (false) { return 2; } } };\n\
         fun[] give(b: bol): int = { return when (b) { is (false) -> 3; is (true) -> 4; }; };",
        ".echo(pick(true)); .echo(pick(false)); .echo(give(true)); .echo(give(false));\n\
         when (3 > 4) { is (true) { .echo(5); } is (false) { .echo(6); } };",
        &["1", "2", "4", "3", "6"],
    );
}

#[test]
fn a_record_without_an_initializer_has_its_field_defaults() {
    let types = "typ Kind: ent = { con A: int = 4; con B: int = 5; };\n\
         typ In: rec = { v: int = 7 };\n\
         typ Out: rec = { i: In, n: int, s: str = \"zed\", k: Kind = Kind.B };\n\
         typ Box(T): rec = { v: T, n: int = 3 };";
    assert_prints(
        &format!("{types} var gi: In; var go: Out; var gb: Box[int];"),
        ".echo(gi); .echo(go); .echo(gb);\n\
         var i: In; var o: Out; var b: Box[int]; .echo(i); .echo(o); .echo(b);\n\
         var[mut] turn: int = 0;\n\
         loop (turn < 2) { var[mut] j: In; j.v = j.v + 1; .echo(j.v); turn = turn + 1; };",
        &[
            "In { v: 7 }",
            "Out { i: In { v: 7 }, n: 0, s: zed, k: Kind.B { payload: 5 } }",
            "Box { v: 0, n: 3 }",
            "In { v: 7 }",
            "Out { i: In { v: 7 }, n: 0, s: zed, k: Kind.B { payload: 5 } }",
            "Box { v: 0, n: 3 }",
            "8",
            "8",
        ],
    );
}

#[test]
fn globals_hold_nested_records_and_entry_variants() {
    assert_prints(
        "typ Kind: ent = { con A: int = 4; con B: int = 5; };\n\
         typ In: rec = { v: int = 7 };\n\
         typ Out: rec = { i: In, n: int, k: Kind };\n\
         typ Shape: ent = { con Disc: flt; con None; con Held: In; con Named: str; };\n\
         var chosen: Kind = Kind.B; var plain: int = Kind.B;\n\
         var disc: Shape = Shape::Disc(1.5); var none: Shape = Shape::None;\n\
         var held: Shape = Shape::Held({ v = 9 }); var named: Shape = Shape::Named(\"text\");\n\
         var by_name: Out = { i = { v = 3 }, n = 1, k = Kind.A }; var by_place: Out = { {}, 2, Kind.B };\n\
         var maybe: opt[In] = { v = 2 }; var perhaps: opt[Kind] = Kind.A;",
        ".echo(chosen); .echo(plain); .echo(disc); .echo(none); .echo(held); .echo(named);\n\
         .echo(by_name); .echo(by_place); .echo(maybe); .echo(perhaps);\n\
         when (none) { is (Shape::None) { .echo(\"none\"); } * { .echo(\"other\"); } };",
        &[
            "Kind.B { payload: 5 }",
            "5",
            "Shape.Disc { payload: 1.5 }",
            "Shape.None",
            "Shape.Held { payload: In { v: 9 } }",
            "Shape.Named { payload: text }",
            "Out { i: In { v: 3 }, n: 1, k: Kind.A { payload: 4 } }",
            "Out { i: In { v: 7 }, n: 2, k: Kind.B { payload: 5 } }",
            "some(In { v: 2 })",
            "some(Kind.A { payload: 4 })",
            "none",
        ],
    );
}

#[test]
fn a_set_with_several_member_types_is_refused_with_its_place() {
    let refused = build_and_run("", "var parts: set[int, str] = { 1, \"a\" };")
        .expect_err("such a set cannot run");
    assert!(
        refused.contains("a set with several member types, 'set[int, str]', cannot run"),
        "{refused}"
    );
    assert!(refused.contains("use a record with one field"), "{refused}");
    assert!(refused.contains("main.fol:2"), "{refused}");
}

#[test]
fn a_generic_fin_type_has_a_finalizer_for_each_instance() {
    assert_prints(
        "typ Held(T)(fin): rec = { v: T, n: int };\n\
         typ Outer: rec = { held: Held[int] };\n\
         pro (Held[T])finalize(T)(): non = { .echo(self.n); };\n\
         pro[] make(T)(x: T): non = { var held: Held[T] = { v = x, n = 5 }; .echo(\"made\"); };",
        "var many: vec[Held[int]] = { { v = 1, n = 1 }, { v = 2, n = 2 } };\n\
         make(3); make(\"s\");\n\
         var maybe: opt[Held[bol]] = { v = true, n = 3 };\n\
         var outer: Outer = { held = { v = 9, n = 4 } };",
        &["made", "5", "made", "5", "4", "3", "1", "2"],
    );
    assert_refused(
        "typ Held(T)(fin): rec = { v: T }; pro (Held[T])finalize(): non = { return; };",
        "",
        "a type parameter of the receiver is declared after the routine name, as in 'finalize(T)()'",
    );
}

#[test]
fn a_literal_of_one_letter_is_text_where_text_is_wanted() {
    assert_prints(
        "fun[] first(T)(x: T, y: T): T = { return x; };",
        "var[mut] text: str = \"zz\"; text = \"1\"; .echo(text);\n\
         .echo(.len(\"a\")); .echo(.len(\"ab\"));\n\
         .echo(first(\"ab\", \"c\")); .echo(first(\"c\", \"ab\")); .echo(first(\"c\", text));",
        &["1", "1", "2", "ab", "c", "c"],
    );
}

#[test]
fn literals_take_the_width_of_the_value_beside_them() {
    assert_prints(
        "fun[] first(T)(x: T, y: T): T = { return x; };",
        "var q: i8 = 5; var f: f32 = 5.0;\n\
         .echo(q >= -10); .echo(-10 <= q); .echo(q == -5); .echo(q + -3); .echo(q - -3);\n\
         .echo(f >= -10.5); .echo(first(-4, q)); .echo(.type_name(first(7, q)));",
        &["true", "true", "false", "2", "8", "true", "-4", "i8"],
    );
    assert_refused(
        "",
        "var q: i8 = 5; .echo(q >= -200);",
        "the literal -200 does not fit 'i8'",
    );
}

#[test]
fn a_repeated_or_unknown_field_is_reported_at_its_name() {
    for (field, message) in [
        ("a", "record initializer repeats the field 'a'"),
        ("c", "does not define a field named 'c'"),
    ] {
        let output = build_and_run(
            "typ R: rec = { a: int, b: int };",
            &format!("var r: R = {{ a = 1, b = 2,\n  {field} = 3 }};"),
        )
        .expect_err("the initializer is wrong");
        assert!(output.contains(message), "{output}");
        assert!(output.contains("main.fol:4:3"), "{output}");
    }
}

#[test]
fn a_discarded_literal_is_named() {
    assert_refused(
        "",
        "7;",
        "this statement reads the literal 7 and discards it",
    );
}
