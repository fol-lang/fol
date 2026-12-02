use super::super::{
    EditorLspServer, JsonRpcId, JsonRpcRequest, LspCompletionList, LspCompletionParams,
    LspDefinitionParams, LspHover, LspHoverParams, LspInitializeResult, LspLocation, LspPosition,
    LspProofGoals, LspProofGoalsParams, LspRenameParams, LspTextDocumentIdentifier,
    LspWorkspaceEdit,
};
use super::helpers::{open_document, sample_package_root};
use crate::EditorConfig;
use std::fs;

const LEMMAS: &str = concat!(
    "fun[] main(): int = {\n",
    "    return 0;\n",
    "};\n",
    "\n",
    "thm lemma_a(p: prp): p -> p = prf {\n",
    "    fix h;\n",
    "    qed h;\n",
    "};\n",
    "\n",
    "thm use_qed(p: prp): p -> p = prf {\n",
    "    qed lemma_a;\n",
    "};\n",
    "\n",
    "thm use_hav(p: prp): p -> p = prf {\n",
    "    hav l = lemma_a(p);\n",
    "    qed l;\n",
    "};\n",
    "\n",
    "thm[axm] em: all p: prp, p or not p;\n",
    "\n",
    "thm bad(p, q: prp): p -> q = prf {\n",
    "    fix h;\n",
    "    qed h;\n",
    "};\n",
);

const HALF_SUM: &str = concat!(
    "fun[] main(): int = {\n",
    "    return 0;\n",
    "};\n",
    "\n",
    "fun[exp] half_sum(a, b: int): int = {\n",
    "    return (a + b) / 2;\n",
    "};\n",
    "\n",
    "thm half_sum_le(a, b: int): 0 <= a and a <= b and b <= 1000000 -> half_sum(a, b) <= b = prf {\n",
    "    fix h;\n",
    "    unf half_sum;\n",
    "    lia;\n",
    "};\n",
);

fn server_with(label: &str, text: &str) -> (fol_testkit::TempFixture, String, EditorLspServer) {
    let (root, uri) = sample_package_root(label);
    fs::write(root.join("src/main.fol"), text).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), text);
    (root, uri, server)
}

fn request(
    server: &mut EditorLspServer,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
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

fn at(uri: &str, line: u32, character: u32) -> (LspTextDocumentIdentifier, LspPosition) {
    (
        LspTextDocumentIdentifier {
            uri: uri.to_string(),
        },
        LspPosition { line, character },
    )
}

fn goals(
    server: &mut EditorLspServer,
    uri: &str,
    line: u32,
    character: u32,
) -> Option<LspProofGoals> {
    let (text_document, position) = at(uri, line, character);
    let params = serde_json::to_value(LspProofGoalsParams {
        text_document,
        position,
    })
    .unwrap();
    serde_json::from_value(request(server, "fol/goals", params)).unwrap()
}

fn hover(server: &mut EditorLspServer, uri: &str, line: u32, character: u32) -> String {
    let (text_document, position) = at(uri, line, character);
    let params = serde_json::to_value(LspHoverParams {
        text_document,
        position,
    })
    .unwrap();
    let hover: Option<LspHover> =
        serde_json::from_value(request(server, "textDocument/hover", params)).unwrap();
    hover.expect("a hover").contents
}

fn definition(server: &mut EditorLspServer, uri: &str, line: u32, character: u32) -> LspLocation {
    let (text_document, position) = at(uri, line, character);
    let params = serde_json::to_value(LspDefinitionParams {
        text_document,
        position,
    })
    .unwrap();
    let location: Option<LspLocation> =
        serde_json::from_value(request(server, "textDocument/definition", params)).unwrap();
    location.expect("a definition")
}

fn completion_labels(
    server: &mut EditorLspServer,
    uri: &str,
    line: u32,
    character: u32,
) -> Vec<(String, Option<String>)> {
    let (text_document, position) = at(uri, line, character);
    let params = serde_json::to_value(LspCompletionParams {
        text_document,
        position,
        context: None,
    })
    .unwrap();
    let list: LspCompletionList =
        serde_json::from_value(request(server, "textDocument/completion", params)).unwrap();
    list.items
        .into_iter()
        .map(|item| (item.label, item.detail))
        .collect()
}

#[test]
fn initialize_advertises_the_goals_request() {
    let mut server = EditorLspServer::new(EditorConfig::default());
    let result: LspInitializeResult =
        serde_json::from_value(request(&mut server, "initialize", serde_json::json!({}))).unwrap();
    assert!(
        result
            .capabilities
            .experimental
            .expect("experimental")
            .fol_goals
    );
}

#[test]
fn goals_request_reports_the_hypotheses_and_target_before_a_tactic() {
    let (root, uri, mut server) = server_with("proof_goals", HALF_SUM);

    let result = goals(&mut server, &uri, 10, 4).expect("goals inside the proof");
    assert!(result.theorem.ends_with("half_sum_le"), "{result:?}");
    assert_eq!(result.goals.len(), 1, "{result:?}");
    let goal = &result.goals[0];
    assert!(
        goal.hypotheses
            .iter()
            .any(|hyp| hyp.names.split(", ").any(|name| name == "h")),
        "{result:?}"
    );
    assert!(goal.target.contains("half_sum"), "{result:?}");
    assert!(result.rendered.contains("half_sum"), "{result:?}");

    let raw = request(
        &mut server,
        "fol/goals",
        serde_json::json!({ "textDocument": { "uri": uri }, "position": { "line": 10, "character": 4 } }),
    );
    assert!(
        raw["goals"][0]["hypotheses"][0]["type"].is_string(),
        "{raw}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn goals_request_is_null_outside_every_theorem() {
    let (root, uri, mut server) = server_with("proof_goals_outside", HALF_SUM);

    assert!(goals(&mut server, &uri, 1, 6).is_none());
    assert!(goals(&mut server, &uri, 5, 8).is_none());

    fs::remove_dir_all(root).ok();
}

#[test]
fn hover_on_a_theorem_shows_its_statement_and_axioms() {
    let (root, uri, mut server) = server_with("proof_hover", LEMMAS);

    let declared = hover(&mut server, &uri, 4, 6);
    let mut lines = declared.lines();
    assert_eq!(
        lines.next(),
        Some("theorem lemma_a(p: prp): p -> p"),
        "{declared}"
    );
    assert!(
        lines
            .next()
            .is_some_and(|l| l.starts_with("proved; axioms:")),
        "{declared}"
    );

    let used = hover(&mut server, &uri, 10, 10);
    assert!(
        used.starts_with("theorem lemma_a(p: prp): p -> p\n"),
        "{used}"
    );

    let assumed = hover(&mut server, &uri, 18, 10);
    assert!(
        assumed.starts_with("theorem em: all p: prp, p or not p\n"),
        "{assumed}"
    );
    assert!(assumed.ends_with("assumed (`thm[axm]`)"), "{assumed}");

    let failing = hover(&mut server, &uri, 20, 5);
    assert!(failing.contains("\nnot proved"), "{failing}");

    fs::remove_dir_all(root).ok();
}

#[test]
fn definition_from_a_tactic_lands_on_the_lemma() {
    let (root, uri, mut server) = server_with("proof_definition", LEMMAS);

    for (line, character) in [(10, 10), (14, 14)] {
        let location = definition(&mut server, &uri, line, character);
        assert!(location.uri.ends_with("src/main.fol"), "{location:?}");
        assert_eq!(location.range.start.line, 4, "{location:?}");
        assert_eq!(location.range.start.character, 4, "{location:?}");
    }

    fs::remove_dir_all(root).ok();
}

#[test]
fn rename_of_a_lemma_edits_its_declaration_and_tactic_uses() {
    let (root, uri, mut server) = server_with("proof_rename", LEMMAS);

    let (text_document, position) = at(&uri, 4, 6);
    let params = serde_json::to_value(LspRenameParams {
        text_document,
        position,
        new_name: "lemma_b".to_string(),
    })
    .unwrap();
    let edit: LspWorkspaceEdit =
        serde_json::from_value(request(&mut server, "textDocument/rename", params)).unwrap();
    let edits = edit.changes.get(&uri).expect("same-file edits");
    let mut lines: Vec<(u32, u32)> = edits
        .iter()
        .map(|edit| (edit.range.start.line, edit.range.start.character))
        .collect();
    lines.sort();
    assert_eq!(lines, vec![(4, 4), (10, 8), (14, 12)], "{edits:?}");
    assert!(edits.iter().all(|edit| edit.new_text == "lemma_b"));

    fs::remove_dir_all(root).ok();
}

#[test]
fn completion_in_a_tactic_argument_offers_theorems() {
    let (root, uri, mut server) = server_with("proof_completion", LEMMAS);

    let items = completion_labels(&mut server, &uri, 10, 15);
    assert!(
        items
            .iter()
            .any(|(label, detail)| label == "lemma_a" && detail.as_deref() == Some("theorem")),
        "{items:?}"
    );
    assert!(items.iter().any(|(label, _)| label == "p"), "{items:?}");

    let names = completion_labels(&mut server, &uri, 10, 4);
    assert!(
        names
            .iter()
            .any(|(label, detail)| label == "qed" && detail.as_deref() == Some("tactic")),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|(label, _)| label == "lemma_a"),
        "{names:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn completion_in_an_unfinished_tactic_falls_back_to_declared_theorems() {
    let text = LEMMAS.replace("    qed lemma_a;\n", "    qed lem\n");
    let (root, uri, mut server) = server_with("proof_completion_fallback", &text);

    let items = completion_labels(&mut server, &uri, 10, 11);
    assert!(
        items
            .iter()
            .any(|(label, detail)| label == "lemma_a" && detail.as_deref() == Some("theorem")),
        "{items:?}"
    );

    fs::remove_dir_all(root).ok();
}
