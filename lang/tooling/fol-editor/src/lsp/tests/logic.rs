//! Editor support for logicals: hover on rule sets and relations, and
//! definition and rename for clause labels and `exi` binders.

use super::super::{
    EditorLspServer, JsonRpcId, JsonRpcRequest, LspDefinitionParams, LspHover, LspHoverParams,
    LspLocation, LspPosition, LspRenameParams, LspTextDocumentIdentifier,
};
use super::helpers::{open_document, sample_package_root};
use crate::EditorConfig;
use std::fs;

const PROGRAM: &str = concat!(
    "con parent: rel[str, str] = { { \"ab\", \"bc\" }, { \"bc\", \"cd\" } };\n",
    "log ancestor(a, d: str) = {\n",
    "    direct => parent(a, d);\n",
    "    step => exi mid: str, parent(a, mid) and ancestor(mid, d);\n",
    "};\n",
    "log orphan(a: str) = {\n",
    "    exi p: str, parent(p, _) and parent(a, _) and not ancestor(p, a);\n",
    "};\n",
    "fun[] main(): int = {\n",
    "    var known: bol = ancestor(\"ab\", \"cd\");\n",
    "    return 0;\n",
    "};\n",
);

fn position_of(needle: &str, line: u32, nth: usize) -> LspPosition {
    let text = PROGRAM.lines().nth(line as usize).expect("line exists");
    let column = text
        .match_indices(needle)
        .nth(nth)
        .map(|(index, _)| index)
        .unwrap_or_else(|| panic!("'{needle}' #{nth} on line {line}"));
    LspPosition {
        line,
        character: column as u32 + 1,
    }
}

fn request(server: &mut EditorLspServer, method: &str, params: fol_json::Value) -> fol_json::Value {
    server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(7100),
            method: method.to_string(),
            params: Some(params),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap()
}

fn opened(label: &str) -> (fol_testkit::TempFixture, String, EditorLspServer) {
    let (root, uri) = sample_package_root(label);
    fs::write(root.join("src/main.fol"), PROGRAM).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = open_document(&mut server, uri.clone(), PROGRAM);
    assert!(
        diagnostics[0].diagnostics.is_empty(),
        "the logic program should check clean: {:?}",
        diagnostics[0].diagnostics
    );
    (root, uri, server)
}

fn hover(server: &mut EditorLspServer, uri: &str, position: LspPosition) -> String {
    let result = request(
        server,
        "textDocument/hover",
        fol_json::to_value(LspHoverParams {
            text_document: LspTextDocumentIdentifier {
                uri: uri.to_string(),
            },
            position,
        })
        .unwrap(),
    );
    let hover: Option<LspHover> = fol_json::from_value(result).unwrap();
    hover.expect("hover should answer").contents
}

fn definition(server: &mut EditorLspServer, uri: &str, position: LspPosition) -> LspLocation {
    let result = request(
        server,
        "textDocument/definition",
        fol_json::to_value(LspDefinitionParams {
            text_document: LspTextDocumentIdentifier {
                uri: uri.to_string(),
            },
            position,
        })
        .unwrap(),
    );
    let location: Option<LspLocation> = fol_json::from_value(result).unwrap();
    location.expect("definition should resolve")
}

fn rename(
    server: &mut EditorLspServer,
    uri: &str,
    position: LspPosition,
    new_name: &str,
) -> Vec<crate::LspTextEdit> {
    let result = request(
        server,
        "textDocument/rename",
        fol_json::to_value(LspRenameParams {
            text_document: LspTextDocumentIdentifier {
                uri: uri.to_string(),
            },
            position,
            new_name: new_name.to_string(),
        })
        .unwrap(),
    );
    let edit: crate::LspWorkspaceEdit = fol_json::from_value(result).unwrap();
    edit.changes.get(uri).cloned().unwrap_or_default()
}

#[test]
fn hover_on_a_rule_set_shows_arity_columns_and_stratum() {
    let (_root, uri, mut server) = opened("logic_hover_rules");
    let at_query = hover(&mut server, &uri, position_of("ancestor", 9, 0));
    assert!(
        at_query.starts_with("log ancestor: rel[str, str]"),
        "{at_query}"
    );
    assert!(
        at_query.contains("relation of arity 2, columns (str, str), stratum 0"),
        "{at_query}"
    );
    let negating = hover(&mut server, &uri, position_of("orphan", 5, 0));
    assert!(
        negating.contains("arity 1, columns (str), stratum 1"),
        "{negating}"
    );
    let facts = hover(&mut server, &uri, position_of("parent", 2, 0));
    assert!(facts.contains("rel[str, str]"), "{facts}");
    assert!(facts.contains("relation of arity 2"), "{facts}");
}

#[test]
fn exi_binders_resolve_and_rename_across_their_clause() {
    let (_root, uri, mut server) = opened("logic_exi_binders");
    let declared = position_of("mid", 3, 0);
    let target = definition(&mut server, &uri, position_of("mid", 3, 2));
    assert_eq!(target.range.start.line, 3);
    assert_eq!(target.range.start.character, declared.character - 1);
    let edits = rename(&mut server, &uri, position_of("mid", 3, 1), "between");
    assert_eq!(edits.len(), 3, "{edits:?}");
    assert!(edits
        .iter()
        .all(|edit| edit.new_text == "between" && edit.range.start.line == 3));
}

#[test]
fn clause_labels_are_symbols_definition_and_rename_find() {
    let (_root, uri, mut server) = opened("logic_clause_labels");
    let label = position_of("step", 3, 0);
    let target = definition(&mut server, &uri, label);
    assert_eq!(target.range.start.line, 3);
    assert_eq!(target.range.start.character, label.character - 1);
    let edits = rename(&mut server, &uri, label, "through");
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(edits[0].new_text, "through");
    assert_eq!(edits[0].range.start.line, 3);
}

#[test]
fn an_or_split_clause_keeps_one_label_symbol() {
    let program = concat!(
        "con edge: rel[int, int] = { { 1, 2 } };\n",
        "log hop(a, b: int) = {\n",
        "    near => edge(a, b) or edge(b, a);\n",
        "};\n",
    );
    let (root, uri) = sample_package_root("logic_split_label");
    fs::write(root.join("src/main.fol"), program).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = open_document(&mut server, uri.clone(), program);
    assert!(
        diagnostics[0].diagnostics.is_empty(),
        "{:?}",
        diagnostics[0].diagnostics
    );
    let label = LspPosition {
        line: 2,
        character: 5,
    };
    let target = definition(&mut server, &uri, label);
    assert_eq!(target.range.start.line, 2);
    assert_eq!(target.range.start.character, 4);
    let edits = rename(&mut server, &uri, label, "close");
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(edits[0].new_text, "close");
}

#[test]
fn formatting_the_logic_programs_is_idempotent_and_keeps_them_checking() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut programs: Vec<_> = fs::read_dir(repo.join("test/logic/accept"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fol"))
        .collect();
    programs.push(repo.join("test/parser/simple_rel_methods.fol"));
    programs.sort();
    assert!(programs.len() >= 4);
    for program in programs {
        let source = fs::read_to_string(&program).unwrap();
        let formatted = crate::format_document(&source);
        assert_eq!(
            crate::format_document(&formatted),
            formatted,
            "formatting {} should be idempotent",
            program.display()
        );
        let (root, uri) = sample_package_root("logic_format");
        fs::write(root.join("src/main.fol"), &formatted).unwrap();
        let mut server = EditorLspServer::new(EditorConfig::default());
        let diagnostics = open_document(&mut server, uri, &formatted);
        assert!(
            diagnostics[0].diagnostics.is_empty(),
            "formatted {} should still check: {:?}",
            program.display(),
            diagnostics[0].diagnostics
        );
    }
}

#[test]
fn a_clause_label_behind_its_relation_has_a_definition() {
    let text = concat!(
        "log[gho] odd(n: nat) = {\n",
        "    zero => n == 1;\n",
        "};\n",
        "log[gho] even(n: nat) = {\n",
        "    zero => n == 0;\n",
        "    step => exi k: nat, n == k + 2 and even(k);\n",
        "};\n",
        "thm two_is_even: even(2) = prf {\n",
        "    app even::step;\n",
        "    app even::zero;\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    let (root, uri) = sample_package_root("logic_clause_paths");
    fs::write(root.join("src/main.fol"), text).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), text);
    assert!(published[0].diagnostics.is_empty(), "{published:?}");
    for (line, column, target) in [(9, 14, (4, 4)), (8, 15, (5, 4))] {
        let position = LspPosition {
            line,
            character: column,
        };
        let found = definition(&mut server, &uri, position).range.start;
        assert_eq!((found.line, found.character), target);
    }
    fs::remove_dir_all(root).ok();
}
