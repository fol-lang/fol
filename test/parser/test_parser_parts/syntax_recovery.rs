use super::*;
use fol_diagnostics::Diagnostic;

fn errors(text: &str) -> Vec<Diagnostic> {
    let mut stream = FileStream::from_preloaded(vec![fol_stream::Source {
        call: "broken.fol".into(),
        path: "broken.fol".into(),
        data: text.into(),
        namespace: String::new(),
        package: "broken".into(),
    }])
    .unwrap();
    let mut lexer = Elements::init(&mut stream);
    AstParser::new()
        .parse_package(&mut lexer)
        .err()
        .unwrap_or_default()
}

fn places(errors: &[Diagnostic]) -> Vec<(usize, usize)> {
    errors
        .iter()
        .map(|error| error.primary_location().unwrap())
        .map(|location| (location.line, location.column))
        .collect()
}

/// Checks that a text has one error with this place, message and help.
fn expect(text: &str, place: (usize, usize), message: &str, help: &str) {
    let found = errors(text);
    assert_eq!(places(&found), [place], "{text}\n{found:#?}");
    assert!(found[0].message.contains(message), "{text}\n{found:#?}");
    let helps = found[0].helps.join("\n");
    assert!(helps.contains(help), "{text}\n{found:#?}");
}

#[test]
fn independent_errors_are_all_reported() {
    let found = errors(
        "fun[] a(): int = {\n    var x: int = ;\n    var y: int = 1;\n    return y +;\n};\n\n\
         fun[] b(): int = {\n    return );\n};\n\ntyp Point: rec = {\n    x: int\n    y: int\n};\n",
    );
    assert_eq!(
        places(&found),
        [(2, 18), (4, 15), (8, 12), (13, 5)],
        "{found:#?}"
    );
}

#[test]
fn a_missing_semicolon_is_placed_behind_the_statement() {
    let body = |line: &str| format!("fun[] a(): int = {{\n    {line}\n    return 1;\n}};\n");
    expect(&body("var x: int = 1"), (2, 19), "Expected ';'", "");
    expect(
        &body("var x: int = b."),
        (2, 20),
        "found the keyword 'return'",
        "",
    );
}

#[test]
fn a_missing_sign_is_named() {
    let body = |line: &str| format!("fun[] a(): int = {{\n    {line}\n    return 1;\n}};\n");
    expect(&body("var x int = 1;"), (2, 11), "Expected ':'", "");
    expect(&body("var x: int 1;"), (2, 16), "Expected '='", "");
    expect(&body("b(1, 2;"), (2, 11), "Expected ')'", "");
    expect(&body("5 = 3;"), (2, 5), "not a place", "a variable");
    expect(&body("a + 1 += 3;"), (2, 5), "not a place", "a variable");
    expect(&body("/* open"), (2, 5), "no matching '*/'", "");
}

#[test]
fn a_refused_type_is_shown_as_written() {
    expect("def a: non = 1;\n", (1, 8), "found 'non'", "");
    expect("seg a: arr[int, 2] = {};\n", (1, 8), "found 'arr'", "");
}

#[test]
fn an_open_brace_is_shown_with_the_next_declaration() {
    let text = "fun[] a(): int = {\n    if (true) {\n        return 1;\n    return 2;\n};\n\n\
                fun[] b(): int = {\n    return 1;\n};\n";
    let found = errors(text);
    assert_eq!(places(&found), [(2, 15)], "{found:#?}");
    let second = &found[0].labels[1].location;
    assert_eq!((second.line, second.column), (7, 1));
}

#[test]
fn an_error_at_the_end_stays_inside_the_file() {
    for text in [
        "fun",
        "fun[] a(): int = {",
        "typ A: rec = {\n    x: int,",
        "var x: int = 1",
        "typ A: ent = {\n    con b(c ",
    ] {
        let found = errors(text);
        assert!(!found.is_empty(), "{text}");
        for (line, column) in places(&found) {
            let width = text.lines().nth(line - 1).unwrap().len();
            assert!(column <= width + 1, "{text}\n{found:#?}");
        }
    }
}

#[test]
fn words_of_other_languages_get_advice() {
    let body = |line: &str| format!("fun[] a(): int = {{\n    {line}\n    return 1;\n}};\n");
    expect("fn main() {\n}\n", (1, 1), "", "fun[]");
    expect(&body("let x = 1;"), (2, 9), "", "var");
    expect(&body("if (a && b) { return 2; };"), (2, 11), "", "'and'");
    expect(&body("if (a = b) { return 2; };"), (2, 11), "", "'=='");
    expect(&body("var x: vec<int> = {1};"), (2, 15), "", "vec[int]");
    expect("fun[] a() -> int = {\n};\n", (1, 11), "", "after ':'");
}

#[test]
fn repeated_names_and_options_show_the_first_one() {
    for (text, place, first) in [
        ("fun[exp, exp] a(): int = { return 1; };\n", (1, 10), (1, 5)),
        ("fun[exp, hid] a(): int = { return 1; };\n", (1, 10), (1, 5)),
        ("typ[exp, hid] A: int;\n", (1, 10), (1, 5)),
        (
            "fun[] a(b: int, b: int): int = { return 1; };\n",
            (1, 17),
            (1, 9),
        ),
        (
            "fun[] a(b, b: int): int = { return 1; };\n",
            (1, 12),
            (1, 9),
        ),
        ("typ A: rec = { b: int, b: int };\n", (1, 24), (1, 16)),
    ] {
        let found = errors(text);
        assert_eq!(places(&found), [place], "{text}\n{found:#?}");
        let label = &found[0].labels[1].location;
        assert_eq!((label.line, label.column), first, "{text}");
    }
}

#[test]
fn a_literal_case_may_stand_only_once() {
    let found = errors(
        "fun[] a(n: int): int = {\n    when(n) {\n        is(1) { return 1; }\n        \
         is(1) { return 2; }\n        * { return 3; }\n    }\n};\n",
    );
    assert_eq!(places(&found), [(4, 12)], "{found:#?}");
}

#[test]
fn limits_are_named() {
    let body = |text: String| format!("fun[] a(): int = {{\n{text}\n    return 1;\n}};\n");
    for (text, limit) in [
        (format!("var x: int = a{};", ".b".repeat(3000)), "256"),
        (format!("var x: int = 1{};", " + 1".repeat(3000)), "1024"),
        (format!("var x: int = {}1;", "(".repeat(3000)), "64"),
        (
            format!("if (true) {{}}{}", " else if (true) {}".repeat(3000)),
            "1024",
        ),
    ] {
        let found = errors(&body(text));
        assert!(found[0].message.contains(limit), "{}", found[0].message);
    }
    let found = errors(&body(format!("var x: int = {};", "9".repeat(100_000))));
    assert!(found[0].message.len() < 400, "{}", found[0].message);
}

#[test]
fn long_lists_have_no_silent_limit() {
    let cases: String = (0..600).map(|n| format!("is({n}) => {n};\n")).collect();
    let text =
        format!("fun[] a(n: int): int = {{\n    return when(n) {{\n{cases}* => 0;\n}};\n}};\n");
    assert_eq!(errors(&text), []);
    let lines = "    n = n + 1;\n".repeat(5000);
    let text = format!("pro[] a(): non = {{\n    var[mut] n: int = 0;\n{lines}}};\n");
    assert_eq!(errors(&text), []);
}
