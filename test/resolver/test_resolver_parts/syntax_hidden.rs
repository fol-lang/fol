use super::{try_resolve_package_from_folder, unique_temp_root};
use fol_diagnostics::{Diagnostic, ToDiagnostic};
use std::fs;

fn errors(main: &str, other: &str) -> Vec<Diagnostic> {
    let root = unique_temp_root("syntax_hidden");
    fs::create_dir_all(root.join("tools")).unwrap();
    fs::write(root.join("main.fol"), main).unwrap();
    fs::write(root.join("side.fol"), "typ[hid] Side: rec = { a: int; };\n").unwrap();
    fs::write(root.join("tools/lib.fol"), other).unwrap();
    let found = try_resolve_package_from_folder(root.to_str().unwrap()).err();
    found
        .unwrap_or_default()
        .iter()
        .map(ToDiagnostic::to_diagnostic)
        .collect()
}

#[test]
fn a_use_of_a_hidden_name_shows_its_declaration() {
    let tools = "fun[] two(): int = { return 2; };\nfun[hid] three(): int = { return two(); };\n";
    let cases = [
        (
            "fun[] a(): int = { return tools::three(); };\n",
            "tools::three",
            "lib.fol",
            2,
        ),
        (
            "use t: loc = {\"tools\"};\nfun[] a(): int = { return t::three(); };\n",
            "t::three",
            "lib.fol",
            2,
        ),
        (
            "fun[] a(x: Side): int = { return 1; };\n",
            "Side",
            "side.fol",
            1,
        ),
    ];
    for (main, name, file, line) in cases {
        let found = errors(main, tools);
        assert_eq!(found.len(), 1, "{found:#?}");
        let expected = format!("'{name}' is declared 'hid'");
        assert!(found[0].message.starts_with(&expected), "{found:#?}");
        let declared = &found[0].labels[1];
        assert_eq!(declared.message.as_deref(), Some("declared here"));
        assert_eq!(declared.location.line, line, "{found:#?}");
        assert!(declared.location.file.as_deref().unwrap().ends_with(file));
    }
}

#[test]
fn a_name_that_is_nowhere_stays_unresolved() {
    let found = errors(
        "fun[] a(): int = { return tools::four(); };\n",
        "fun[hid] three(): int = { return 3; };\n",
    );
    assert!(
        found[0].message.starts_with("could not resolve"),
        "{found:#?}"
    );
}

#[test]
fn a_default_of_a_parameter_uses_no_name() {
    for (default, name) in [("b", "b"), ("-two()", "two"), ("1 + tools::K", "tools::K")] {
        let found = errors(
            &format!("fun[] a(b: int, c: int = {default}): int = {{ return c; }};\n"),
            "fun[] two(): int = { return 2; };\n",
        );
        let expected = format!("the default of the parameter 'c' uses '{name}'");
        assert!(found[0].message.starts_with(&expected), "{found:#?}");
    }
    assert!(errors(
        "fun[] a(b: int, c: int = -1 + 2, d: str = \"x\"): int = { return c; };\n",
        "fun[] two(): int = { return 2; };\n",
    )
    .is_empty());
}
