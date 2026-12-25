use super::*;

const PRELUDE: &str = "\
typ Doc: rec = { root: int, name: str, parts: vec[int] };
pro[] bump(doc: Doc[mut, bor], n: int): int = { doc.root = doc.root + n; return doc.root; };
pro[] raise(p: int[mut, bor]): int = { p = p + 1; return p; };
pro[] grow(p: str[mut, bor]): str = { p = p + p; return p; };
pro[] pair(doc: Doc[mut, bor], other: Doc): int = { return other.root; };
pro[] name(doc: Doc[mut, bor], other: str[bor]): int = { return doc.root; };
pro[] keep(doc: Doc[mut, bor], parts: vec[int]): int = { return doc.root; };
fun[] render(doc: Doc[bor], root: int): int = { return doc.root + root; };
fun[] take(doc: Doc): int = { return doc.root; };
";

/// Check `declarations` and a `main` that owns `doc`, `text` and `number`.
fn check(declarations: &str, body: &str) -> Vec<TypecheckError> {
    let source = format!(
        "{PRELUDE}{declarations}\n\
         pro[] main(): int = {{\n\
             var[mut] doc: Doc = {{ root = 1, name = \"a\", parts = {{1}} }};\n\
             var[mut] text: str = \"b\";\n\
             var[mut] number: int = 3;\n\
             {body}\n\
             return 0;\n\
         }};\n"
    );
    let root = unique_temp_dir("plain_reads");
    write_fixture_files(root.path(), &[("app/main.fol", source.as_str())]);
    typecheck_fixture_entry_with_config(root.path(), "app", ResolverConfig::default())
        .err()
        .unwrap_or_default()
}

fn assert_refused(cases: &[(&str, &str)], message: &str) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            matches!(errors.as_slice(), [error]
                if matches!(error.kind(),
                        TypecheckErrorKind::BorrowConflict | TypecheckErrorKind::OwnerBorrowed)
                    && error.message().contains(message)),
            "expected only '{message}' for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

fn assert_accepted(cases: &[(&str, &str)]) {
    for (declarations, body) in cases {
        let errors = check(declarations, body);
        assert!(
            errors.is_empty(),
            "expected no errors for:\n{declarations}\n{body}\ngot: {errors:#?}"
        );
    }
}

#[test]
fn an_argument_may_read_a_number_or_text_that_another_one_lends() {
    assert_accepted(&[
        ("", "var a: int = bump([mut, bor]doc, doc.root + 1);"),
        (
            "",
            "var a: int = bump([mut, bor]doc, doc.parts[0] * -doc.root);",
        ),
        ("", "var a: int = render([bor]doc, doc.root);"),
        (
            "pro[] twice(doc: Doc[mut, bor]): int = { return bump(doc, doc.root + 1); };",
            "",
        ),
        (
            "pro (Doc[mut, bor])add(n: int): int = { self.root = self.root + n; return n; };",
            "var a: int = doc.add(doc.root + 1);",
        ),
        (
            "pro[] both(a: str, b: str[mut, bor], c: str): str = { b = a + c; return c; };",
            "var a: str = both(text, [mut, bor]text, text + \"x\");",
        ),
    ]);
}

#[test]
fn an_argument_may_not_share_or_change_what_another_one_lends() {
    assert_refused(
        &[
            ("", "var a: int = pair([mut, bor]doc, doc);"),
            ("", "var a: int = pair([mut, bor]doc, [mov]doc);"),
            ("", "var a: int = keep([mut, bor]doc, doc.parts);"),
            ("", "var a: int = bump([mut, bor]doc, take(doc));"),
            (
                "",
                "var a: int = bump([mut, bor]doc, bump([mut, bor]doc, 1));",
            ),
            ("", "var a: int = render([bor]doc, bump([mut, bor]doc, 1));"),
            (
                "pro[] twice(doc: Doc[mut, bor]): int = { return bump(doc, bump(doc, 1)); };",
                "",
            ),
            ("", "var a: int = name([mut, bor]doc, [bor]doc.name);"),
        ],
        "call to '",
    );
}

#[test]
fn a_lent_number_is_an_operand_like_any_other() {
    assert_accepted(&[
        (
            "pro[] square(p: int[mut, bor]): int = { p = p * p - p; return p; };",
            "var a: int = square([mut, bor]number);",
        ),
        (
            "pro[] sum(p: int[mut, bor]): int = { return p + 1 + raise(p); };",
            "var a: int = sum([mut, bor]number);",
        ),
        (
            "pro[] twice(p: str[mut, bor]): bol = { p = p + p; return p == p; };",
            "var a: bol = twice([mut, bor]text);",
        ),
    ]);
    assert_refused(
        &[(
            "pro[] twice(p: str[mut, bor]): str = { return p + grow(p); };",
            "",
        )],
        "still holds a borrow",
    );
}

#[test]
fn a_default_body_is_checked_like_any_other() {
    let source =
        |body: &str| format!("std sized: pro = {{ fun size(x: int): int = {{ {body} }}; }};");
    assert_accepted(&[(source("var y: int = x; return y + 1;").as_str(), "")]);
    let errors = check(&source("return \"text\";"), "");
    assert!(
        matches!(errors.as_slice(), [error] if error.message().contains("return expects 'int'")),
        "{errors:#?}"
    );
}

#[test]
fn a_variant_with_a_finalizer_can_be_named_again() {
    let state = "typ State()(fin): ent = { var IDLE; var BUSY: int = 4; };\n\
                 pro (State)finalize(): non = { return; };";
    assert_accepted(&[(
        state,
        "var a: State = State.IDLE; var b: State = State.IDLE; loop (number > 3) { var c: State = State.BUSY; };",
    )]);
}
