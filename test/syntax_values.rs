//! Values that a built program computes from its expressions.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use fol_testkit::TempFixture;
use std::path::Path;
use std::process::{Command, Output};

const BUILD: &str = r#"pro[] build(): non = {
    var build = .build();
    build.meta({ name = "values", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var app = graph.add_exe({ name = "values", root = "src/main.fol" });
    graph.install(app);
    return;
};
"#;

const HELPERS: &str = r#"use std: pkg = {"std"};
typ R: rec = { x: int; };
typ Qint: rec = { x: int; y: int; };
typ Qbol: rec = { x: bol; y: bol; };
fun[] (R[bor])up(n: int): int = { return self.x + n; };
fun[] f(x: int): int = { return x * 2; };
fun[] bad(x: int): int / int = { if (x == 1) { report 4; }; return x; };
fun[] badint(x: int): int / int = { if (x == 1) { report 4; }; return x; };
fun[] badbol(x: int): bol / int = { if (x == 1) { report 4; }; return false; };
fun[] idint(p: int): int = { return p; };
fun[] idbol(p: bol): bol = { return p; };
fun[] secint(p, q: int): int = { return q; };
fun[] secbol(p, q: bol): bol = { return q; };
fun[] num(x: bol): int = { if (x) { return 1; }; return 0; };
pro[] seen(x: int): int = { std::io::echo_int(70 + x); return x; };
"#;

/// Expressions over `a = 7`, `b = 3`, `r.x = 5` and `v = { 10, 20, 30 }`.
const NUMBERS: &[(&str, i64)] = &[
    ("-99", -99),
    ("-a", -7),
    ("+a", 7),
    ("a - b", 4),
    ("a -1", 6),
    ("a - -b", 10),
    ("-a + b", -4),
    ("a * b - 2", 19),
    ("2 - a * b", -19),
    ("a % b", 1),
    ("a / b", 2),
    ("(a + b) * 2", 20),
    ("(a) - 1", 6),
    ("f(a)", 14),
    ("f(a) - 1", 13),
    ("-f(a)", -14),
    ("f(a) - f(b)", 8),
    ("r.x", 5),
    ("r.x - 1", 4),
    ("-r.x", -5),
    ("v[1]", 20),
    ("v[1] - v[0]", 10),
    ("-v[2]", -30),
    ("r.up(1)", 6),
    ("r.up(1) - 9", -3),
    ("-r.up(1)", -6),
    ("bad(1) || 5", 5),
    ("bad(1) || -5", -5),
    ("bad(1) || a + 1", 8),
    ("bad(1) || f(a) - 1", 13),
    ("bad(2) || 5", 2),
    ("bad(1) || bad(1) || 3", 3),
    ("bad(1) || r.up(1) * 2", 12),
    ("bad(1) || on(e) { e - 100 }", -96),
    ("[cpy]a + 1", 8),
    ("[cpy]a - b", 4),
    ("a\n    - 1", 6),
    ("a /* c */ - 1", 6),
    ("a - /* c */ 1", 6),
    ("-(a - b)", -4),
    ("- -a", 7),
];

const TRUTHS: &[(&str, i64)] = &[
    ("a == b", 0),
    ("a != -b", 1),
    ("not (a == b)", 1),
    ("a > b and b < 2 or true", 1),
    ("a - 4 == b", 1),
    ("f(a) == 14", 1),
    ("f(a) - 1 < 5", 0),
    ("r.x - 5 == 0", 1),
    ("v[0] >= 10 and v[1] <= 10", 0),
    ("r.up(1) == 6", 1),
    ("true and not false", 1),
    ("a > b xor a > 1", 0),
    ("a > b nand a > 1", 0),
    ("a < b nor a < 1", 1),
    ("not true or true", 1),
    ("-a < b", 1),
];

/// Bodies that return the value of `E`, where `T` is its type and `D` another
/// value.
const POSITIONS: &[&str] = &[
    "return E;",
    "return E /* c */;",
    "return\n        // c\n        E;",
    "var q: T = E; return q;",
    "var[mut] q: T = D; q = E; return q;",
    "return idT(E);",
    "return idT(/* c */ E /* c */);",
    "return secT(q = E, p = D);",
    "var q: QT = { /* c */ x = E, y = D }; return q.x;",
    "var q: QT = { y = D, x = E }; return q.x;",
    "var q: arr[T, 2] = { E, D }; return q[0];",
    "var q: arr[T, 2] = { D, E /* c */ }; return q[1];",
    "if (a == 0) { return D; }; return E;",
    "if (a == 7) { return E } else { return D };",
    "when (a) { case (7) => return E * { return D; } };",
    "var q: T = when (a) { is 7 -> E; * -> D; }; return q;",
    "return when (a) { is 7 -> E * -> D; };",
    "var q: T = if (a) { is 7 { E } * { D } }; return q;",
    "var q: T = if (a) { is 1 { D } * { E; } }; return q;",
    "var q: T = if (a) { is 7 { var z: int = 1; E /* c */ } * { D } }; return q;",
    "return badT(1) || on(e) { E };",
    "return badT(1) || on(e) { E // c\n };",
    "return badT(1) || on(e) { if (e == 0) { return D; } E };",
    "return badT(1) || (E);",
    "return secT(badT(1) || E, badT(1) || E);",
    "badT(1) || return E; return D;",
];

fn build(name: &str, source: &str) -> (TempFixture, Output) {
    let fixture = TempFixture::new(&format!("syntax_values_{name}"));
    let package = fixture.path().join("values");
    std::fs::create_dir_all(package.join("src")).expect("package");
    std::fs::write(package.join("build.fol"), BUILD).expect("build file");
    std::fs::write(package.join("src/main.fol"), source).expect("program");
    let output = Command::new(env!("CARGO_BIN_EXE_folc"))
        .args(["--output", "plain", "code", "build", "--std-root"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("lang/library"))
        .current_dir(&package)
        .env("NO_COLOR", "1")
        .env("FOL_CACHE_DIR", fixture.path().join("cache"))
        .output()
        .expect("run folc");
    (fixture, output)
}

/// The numbers that a program prints.
fn numbers(name: &str, source: &str) -> Vec<i64> {
    let (fixture, built) = build(name, source);
    let messages = String::from_utf8_lossy(&built.stdout).into_owned()
        + &String::from_utf8_lossy(&built.stderr);
    assert!(built.status.success(), "{name}: {messages}\n{source}");
    let output = Command::new(fixture.path().join("values/.fol/install/bin/values"))
        .output()
        .expect("run the program");
    assert_eq!(output.status.code(), Some(0), "{name}: {output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.parse().expect("a number"))
        .collect()
}

fn main_with(declarations: &str, body: &str) -> String {
    format!("{HELPERS}{declarations}\npro[] main(): int = {{\n{body}\n    return 0;\n}};\n")
}

fn echo(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| format!("    std::io::echo_int({value});\n"))
        .collect()
}

/// A position with its names filled in for the type `kind`.
fn fill(position: &str, expression: &str, kind: &str, other: &str) -> String {
    let mut filled = String::new();
    let mut word = String::new();
    for letter in position.chars().chain([' ']) {
        if letter.is_alphanumeric() {
            word.push(letter);
            continue;
        }
        match word.as_str() {
            "E" => filled.push_str(expression),
            "T" => filled.push_str(kind),
            "D" => filled.push_str(other),
            "QT" | "idT" | "secT" | "badT" => {
                filled.push_str(&word[..word.len() - 1]);
                filled.push_str(kind);
            }
            _ => filled.push_str(&word),
        }
        word.clear();
        filled.push(letter);
    }
    filled
}

#[test]
fn an_expression_has_the_same_value_in_every_position() {
    let cases: Vec<_> = NUMBERS
        .iter()
        .map(|(text, value)| (*text, *value, "int", "77"))
        .chain(
            TRUTHS
                .iter()
                .map(|(text, value)| (*text, *value, "bol", "false")),
        )
        .collect();
    let mut wrong = Vec::new();
    for (index, position) in POSITIONS.iter().enumerate() {
        let mut routines = String::new();
        let mut calls = "    var r: R = { x = 5 };\n".to_string();
        calls.push_str("    var v: arr[int, 3] = { 10, 20, 30 };\n");
        for (number, (expression, _, kind, other)) in cases.iter().enumerate() {
            let body = fill(position, expression, kind, other);
            routines.push_str(&format!(
                "fun[] t{number}(a, b: int, r: R, v: arr[int, 3]): {kind} = {{ {body} }};\n"
            ));
            let call = format!("t{number}(7, 3, r, v)");
            calls.push_str(&match *kind {
                "bol" => echo(&[&format!("num({call})")]),
                _ => echo(&[&call]),
            });
        }
        let printed = numbers(&format!("position_{index}"), &main_with(&routines, &calls));
        assert_eq!(printed.len(), cases.len(), "{position}");
        for ((expression, value, ..), found) in cases.iter().zip(printed) {
            if found != *value {
                wrong.push(format!(
                    "{position} with {expression}: {found}, not {value}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_compound_assignment_computes_its_place_once() {
    let declarations = "typ P: rec = { x: int; w: arr[int, 2]; };";
    let body = "    var[mut] v: arr[int, 3] = { 1, 2, 3 };
    v[seen(1)] += 10;
    v[seen(0) + 2] *= seen(4);
    v[seen(0)] = v[seen(1)] + 1;
    var[mut] p: arr[P, 2] = { { x = 1, w = { 1, 2 } }, { x = 2, w = { 3, 4 } } };
    p[seen(1)].x += 5;
    p[seen(1)].w[seen(0) + 1] -= 9;
    v[bad(1) || seen(2)] -= bad(1) || 2;
"
    .to_string()
        + &echo(&["v[0]", "v[1]", "v[2]", "p[1].x", "p[1].w[1]"]);
    assert_eq!(
        numbers("compound", &main_with(declarations, &body)),
        [71, 70, 74, 70, 71, 71, 71, 70, 72, 13, 12, 10, 7, -5]
    );
}

#[test]
fn a_fallback_takes_one_value_and_ends_where_the_list_goes_on() {
    let declarations = "typ P: rec = { x: int; y: int; };
fun[] first(a: int): int / int = { var p: P = { x = bad(a) || report 5, y = 2 }; return p.x; };
fun[] second(a: int): int / int = { return secint(bad(a) || report 5, 2); };
fun[] after(a: int): int / int = { if (a == 7) { report 9; }; return bad(a) || f(3); };";
    let body = "    bad(1) || 5;\n    bad(1) || seen(3);\n".to_string()
        + &echo(&[
            "first(1) || 99",
            "first(2) || 99",
            "second(1) || 98",
            "second(2) || 98",
            "after(1) || 3",
            "after(5) || 3",
            "after(7) || 3",
        ]);
    assert_eq!(
        numbers("fallback", &main_with(declarations, &body)),
        [73, 99, 2, 98, 2, 6, 5, 3]
    );
}

#[test]
fn a_sign_behind_a_choice_does_not_drop_its_value() {
    let program = |body: &str| {
        let routine = format!("fun[] g(a: int): int = {{ return bad(1) || on(e) {{ {body} }}; }};");
        main_with(&routine, &echo(&["g(7)"]))
    };
    for body in [
        "if (a == 7) { 5 } else { 6 } - 1",
        "if (a == 7) { f(1) } else { 6 }\n + 1",
        "when (a) { case (7) { a } * { 6 } } - 1",
        "{ 5 } - 1",
    ] {
        let (_fixture, built) = build("dropped", &program(body));
        let messages = String::from_utf8_lossy(&built.stdout).into_owned()
            + &String::from_utf8_lossy(&built.stderr);
        assert!(!built.status.success(), "{body}");
        assert!(
            messages.contains("starts a new statement, so the value"),
            "{body}: {messages}"
        );
    }
    for (body, value) in [
        ("(if (a) { is 7 -> 5; * -> 6; }) - 1", 4),
        ("if (a == 7) { 5 } else { 6 }; - 1", -1),
        ("if (a == 8) { return 5; } - 1", -1),
        ("if (a) { is 7 -> 5; * -> 6; } - 1", 4),
    ] {
        assert_eq!(numbers("bracketed", &program(body)), [value], "{body}");
    }
}
