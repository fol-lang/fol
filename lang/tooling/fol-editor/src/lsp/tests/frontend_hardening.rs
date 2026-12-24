use super::super::EditorLspServer;
use super::helpers::{open_document, sample_package_root};
use crate::{EditorConfig, EditorDocumentUri};

/// The codes shown for `text` as the file `name` of a package.
fn codes_of(name: &str, text: &str) -> Vec<(String, u32)> {
    let (root, _) = sample_package_root("frontend-hardening");
    let path = root.join(name);
    std::fs::write(&path, text).unwrap();
    let uri = EditorDocumentUri::from_file_path(path).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.as_str().to_string(), text);
    std::fs::remove_dir_all(root).ok();
    published
        .iter()
        .flat_map(|published| published.diagnostics.iter())
        .map(|diagnostic| (diagnostic.code.clone(), diagnostic.range.start.line))
        .collect()
}

#[test]
fn the_editor_shows_the_code_of_every_asm_explanation() {
    for (code, file) in [
        ("M1001", "src/main.fol"),
        ("M1002", "src/main.fol"),
        ("M1003", "src/main.fol"),
        ("M1004", "src/part.asm"),
        ("M1005", "src/main.fol"),
        ("M1006", "src/main.fol"),
        ("M1007", "src/main.fol"),
        ("M1008", "src/main.fol"),
        ("M1009", "src/main.fol"),
        ("M1010", "src/main.fol"),
        ("M1011", "src/main.fol"),
        ("M1012", "src/main.fol"),
        ("M1013", "src/main.fol"),
        ("M1014", "src/main.fol"),
        ("M1015", "src/main.fol"),
        ("M2001", "src/main.fol"),
        ("M2002", "src/part.asm"),
        ("M2003", "src/main.fol"),
        ("M2004", "src/main.fol"),
        ("M2005", "src/main.fol"),
        ("M2006", "src/main.fol"),
        ("M2007", "src/main.fol"),
        ("M2008", "src/main.fol"),
        ("M2010", "src/main.fol"),
        ("M2011", "src/part.asm"),
    ] {
        let body = fol_diagnostics::explanation(code).unwrap().body;
        let (_, rest) = body.split_once("Failing:").unwrap();
        let (failing, rest) = rest.split_once("Fixed:").unwrap();
        let (fixed, _) = rest.split_once("How to fix:").unwrap();
        let shows = |text: &str| {
            codes_of(file, &format!("{}\n", text.trim()))
                .iter()
                .any(|(shown, _)| shown == code)
        };
        assert!(shows(failing), "{code} is not shown for: {failing}");
        assert!(!shows(fixed), "{code} is shown for: {fixed}");
    }
}

#[test]
fn the_editor_shows_an_error_of_the_build_file_at_its_line() {
    let build = |line: &str| {
        format!(
            "pro[] build(): non = {{\n    var build = .build();\n    build.meta({{ name = \"demo\", version = \"0.1.0\" }});\n    var graph = build.graph();\n    {line}\n}};\n"
        )
    };
    assert_eq!(
        codes_of("build.fol", &build("graph.instal(graph);")),
        [("K1102".to_string(), 4)]
    );
    let good = "graph.add_exe({ name = \"demo\", root = \"src/main.fol\" });";
    assert_eq!(codes_of("build.fol", &build(good)), []);
}
