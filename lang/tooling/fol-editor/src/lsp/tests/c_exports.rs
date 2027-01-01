use super::super::EditorLspServer;
use super::helpers::{copied_example_package_root, open_document};
use crate::{EditorConfig, LspDiagnosticSeverity};

/// A routine that C cannot have is marked where it is written, before a build.
#[test]
fn an_exported_module_marks_what_c_cannot_have() {
    let (root, _) = copied_example_package_root("examples/v4_c_export_module");
    let path = root.join("abi/lib.fol");
    let uri = format!("file://{}", path.display());
    let text = std::fs::read_to_string(&path).unwrap();
    let problems = |text: &str| {
        let mut server = EditorLspServer::new(EditorConfig::default());
        let published = open_document(&mut server, uri.clone(), text);
        let found = published.into_iter().filter(|params| params.uri == uri);
        found
            .flat_map(|params| params.diagnostics)
            .collect::<Vec<_>>()
    };
    assert_eq!(problems(&text), Vec::new());

    let broken = format!("{text}\nfun[exp] table(): map[int, int] = {{\n    return {{}};\n}};\n");
    let found = problems(&broken);
    let [problem] = &found[..] else {
        panic!("one problem expected: {found:?}");
    };
    assert_eq!(problem.severity, LspDiagnosticSeverity::Error);
    assert_eq!(problem.code, "A1001");
    let line = broken
        .lines()
        .nth(problem.range.start.line as usize)
        .unwrap();
    assert!(line.starts_with("fun[exp] table"), "{line}");
}

/// JavaScript can call routines of a program that C could not.
#[test]
fn exports_of_a_program_need_no_form_in_c() {
    let (root, _) = copied_example_package_root("examples/v4_c_export_module");
    let build = root.join("build.fol");
    let source = std::fs::read_to_string(&build).unwrap();
    let source = source.replace("add_shared_lib", "add_exe");
    std::fs::write(&build, source.replace("add_static_lib", "add_exe")).unwrap();
    let path = root.join("abi/lib.fol");
    let uri = format!("file://{}", path.display());
    let text = std::fs::read_to_string(&path).unwrap();
    let text = format!("{text}\nfun[exp] table(): map[int, int] = {{\n    return {{}};\n}};\n");
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri, &text);
    let found = published.into_iter().flat_map(|params| params.diagnostics);
    assert!(found.into_iter().all(|one| one.code != "A1001"));
}
