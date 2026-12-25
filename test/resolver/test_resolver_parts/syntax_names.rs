use super::{try_resolve_package_from_folder, unique_temp_root};
use fol_diagnostics::{Diagnostic, ToDiagnostic};
use std::fs;

fn errors(text: &str) -> Vec<Diagnostic> {
    let root = unique_temp_root("syntax_names");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("main.fol"), text).unwrap();
    let found = try_resolve_package_from_folder(root.to_str().unwrap()).err();
    fs::remove_dir_all(&root).unwrap();
    found
        .unwrap_or_default()
        .iter()
        .map(ToDiagnostic::to_diagnostic)
        .collect()
}

fn places(errors: &[Diagnostic]) -> Vec<(usize, usize)> {
    errors
        .iter()
        .map(|error| error.primary_location().expect("a location"))
        .map(|location| (location.line, location.column))
        .collect()
}

#[test]
fn every_unknown_name_of_a_routine_is_reported() {
    let found = errors(
        "fun[] a(x: Nope): int = {\n    var y: int = first;\n    second(third);\n    \
         return y;\n};\n",
    );
    assert_eq!(
        places(&found),
        [(1, 12), (2, 18), (3, 5), (3, 12)],
        "{found:#?}"
    );
}

#[test]
fn an_unknown_name_is_reported_once_for_a_declaration() {
    let found = errors("fun[] a(): int = {\n    var y: int = gone + gone;\n    return y;\n};\n");
    assert_eq!(places(&found), [(2, 18)], "{found:#?}");
}

#[test]
fn a_suggestion_for_a_path_replaces_its_last_name() {
    let root = unique_temp_root("syntax_path_names");
    fs::create_dir_all(root.join("tools")).unwrap();
    fs::write(
        root.join("main.fol"),
        "fun[] a(): int = {\n    return tools::ansver();\n};\n",
    )
    .unwrap();
    fs::write(
        root.join("tools/lib.fol"),
        "fun[exp] answer(): int = { return 1; };\n",
    )
    .unwrap();
    let found = try_resolve_package_from_folder(root.to_str().unwrap())
        .expect_err("an unknown name")
        .iter()
        .map(ToDiagnostic::to_diagnostic)
        .collect::<Vec<_>>();
    fs::remove_dir_all(&root).unwrap();
    let suggestion = &found[0].suggestions[0];
    assert_eq!(suggestion.replacement.as_deref(), Some("answer"));
    let place = suggestion.location.as_ref().unwrap();
    assert_eq!((place.line, place.column, place.length), (2, 19, Some(6)));
}

#[test]
fn a_call_of_a_value_shows_the_value_and_the_hidden_routine() {
    let root = unique_temp_root("syntax_hidden_routine");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("main.fol"),
        "pro[] show(a: str): non = {\n    return;\n};\npro[] main(): non = {\n    \
         var SHOW: str = \"n\";\n    show(\"sv\");\n};\n",
    )
    .unwrap();
    let resolved = try_resolve_package_from_folder(root.to_str().unwrap()).unwrap();
    let errors = fol_typecheck::Typechecker::new()
        .check_resolved_program(resolved)
        .expect_err("a value cannot be called");
    fs::remove_dir_all(&root).unwrap();
    let found = errors[0].to_diagnostic();
    assert!(found.message.contains("'SHOW'"), "{found:#?}");
    assert!(!found.message.contains("symbol"), "{found:#?}");
    let lines: Vec<_> = found
        .labels
        .iter()
        .map(|label| (label.location.line, label.location.column))
        .collect();
    assert_eq!(lines, [(6, 5), (5, 9), (1, 7)], "{found:#?}");
}

#[test]
fn import_and_inquiry_errors_have_a_place() {
    for text in [
        "fun[] a(): int = {\n    use m: mod = {\"x\"};\n    return 1;\n};\n",
        "fun[] a(): int = {\n    use m: pkg = {\"x\"};\n    return 1;\n};\n",
        "fun[] a(): int = {\n    return 1;\n    where(gone) {\n        true;\n    };\n};\n",
    ] {
        let found = errors(text);
        assert_eq!(places(&found).len(), 1, "{text}\n{found:#?}");
    }
}
