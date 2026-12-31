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
    let params = fol_json::to_value(LspProofGoalsParams {
        text_document,
        position,
    })
    .unwrap();
    fol_json::from_value(request(server, "fol/goals", params)).unwrap()
}

fn hover(server: &mut EditorLspServer, uri: &str, line: u32, character: u32) -> String {
    let (text_document, position) = at(uri, line, character);
    let params = fol_json::to_value(LspHoverParams {
        text_document,
        position,
    })
    .unwrap();
    let hover: Option<LspHover> =
        fol_json::from_value(request(server, "textDocument/hover", params)).unwrap();
    hover.expect("a hover").contents
}

fn definition(server: &mut EditorLspServer, uri: &str, line: u32, character: u32) -> LspLocation {
    let (text_document, position) = at(uri, line, character);
    let params = fol_json::to_value(LspDefinitionParams {
        text_document,
        position,
    })
    .unwrap();
    let location: Option<LspLocation> =
        fol_json::from_value(request(server, "textDocument/definition", params)).unwrap();
    location.expect("a definition")
}

fn completion_labels(
    server: &mut EditorLspServer,
    uri: &str,
    line: u32,
    character: u32,
) -> Vec<(String, Option<String>)> {
    let (text_document, position) = at(uri, line, character);
    let params = fol_json::to_value(LspCompletionParams {
        text_document,
        position,
        context: None,
    })
    .unwrap();
    let list: LspCompletionList =
        fol_json::from_value(request(server, "textDocument/completion", params)).unwrap();
    list.items
        .into_iter()
        .map(|item| (item.label, item.detail))
        .collect()
}

#[test]
fn initialize_advertises_the_goals_request() {
    let mut server = EditorLspServer::new(EditorConfig::default());
    let result: LspInitializeResult =
        fol_json::from_value(request(&mut server, "initialize", fol_json::json!({}))).unwrap();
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
        fol_json::json!({ "textDocument": { "uri": uri }, "position": { "line": 10, "character": 4 } }),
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
    let params = fol_json::to_value(LspRenameParams {
        text_document,
        position,
        new_name: "lemma_b".to_string(),
    })
    .unwrap();
    let edit: LspWorkspaceEdit =
        fol_json::from_value(request(&mut server, "textDocument/rename", params)).unwrap();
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

#[test]
fn goals_and_hover_support_receiver_theorems_and_clc_completion() {
    let source = concat!(
        "std sized: pro = {\n",
        "    fun size(): int;\n",
        "    thm floor: self.size() >= 0;\n",
        "};\n",
        "\n",
        "typ Box()(sized): rec = {\n",
        "    var count: int;\n",
        "};\n",
        "\n",
        "fun (Box)size(): int = {\n",
        "    if (self.count < 0) {\n",
        "        return 0;\n",
        "    } else {\n",
        "    };\n",
        "    return self.count;\n",
        "};\n",
        "\n",
        "thm (Box)sized::floor: self.size() >= 0 = prf {\n",
        "    unf size;\n",
        "    lia;\n",
        "};\n",
    );
    let (root, uri, mut server) = server_with("proof_receiver_law", source);

    let g = goals(&mut server, &uri, 19, 4).expect("goals inside receiver law proof");
    assert!(g.theorem.ends_with("floor"), "{g:?}");
    assert_eq!(g.goals.len(), 1, "{g:?}");

    let names = completion_labels(&mut server, &uri, 19, 4);
    assert!(
        names
            .iter()
            .any(|(label, detail)| label == "clc" && detail.as_deref() == Some("tactic")),
        "{names:?}"
    );

    let h = hover(&mut server, &uri, 17, 17);
    assert!(
        h.starts_with("theorem (Box)sized::floor: self.size() >= 0\n"),
        "{h}"
    );
    assert!(h.contains("proved; axioms:"), "{h}");

    fs::remove_dir_all(root).ok();
}

#[test]
fn formatting_v5_proof_programs_and_showcases_is_idempotent() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut programs: Vec<_> = fs::read_dir(repo.join("test/proof/accept"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fol"))
        .collect();
    programs.push(repo.join("test/apps/showcases/proven_logic/src/main.fol"));
    programs.push(repo.join("test/apps/showcases/proven_nums/src/main.fol"));
    programs.sort();
    assert!(programs.len() >= 8);
    for program in programs {
        let source = fs::read_to_string(&program).unwrap();
        let formatted = crate::format_document(&source);
        assert_eq!(
            crate::format_document(&formatted),
            formatted,
            "formatting {} should be idempotent",
            program.display()
        );
    }
}

#[test]
fn lsp_publishes_live_proof_diagnostics_goals_after_and_tactic_completions() {
    let (root, uri) = sample_package_root("proof_m5_lsp");
    fs::write(root.join("src/main.fol"), LEMMAS).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), LEMMAS);

    let diag_codes: Vec<String> = published
        .iter()
        .flat_map(|p| p.diagnostics.iter())
        .map(|d| d.code.clone())
        .collect();
    assert!(
        diag_codes.iter().any(|c| c.starts_with("V100")),
        "expected live V100x proof diagnostic for `thm bad`, got {diag_codes:?}"
    );

    // `fol/goals` reports goalsBefore, goalsAfter, and status on `lemma_a`.
    let g = goals(&mut server, &uri, 5, 4).expect("goals on `fix h;`");
    assert_eq!(g.status, "proved", "{g:?}");
    assert_eq!(g.goals_before.len(), 1, "{g:?}");
    assert_eq!(g.goals_after.len(), 1, "{g:?}");
    assert!(
        g.goals_after[0]
            .hypotheses
            .iter()
            .any(|h| h.names.split(", ").any(|n| n == "h")),
        "goalsAfter should include `h` introduced by `fix h;`: {g:?}"
    );

    // New M3 tactics (`admit`, `ring`, `bv`) appear in tactic-name completions,
    // and hypothesis `h` appears in tactic-argument completions on `qed h;`.
    let tactics = completion_labels(&mut server, &uri, 6, 4);
    for expected in ["admit", "ring", "bv"] {
        assert!(
            tactics.iter().any(|(l, _)| l == expected),
            "missing tactic `{expected}` in {tactics:?}"
        );
    }
    let arg_completions = completion_labels(&mut server, &uri, 6, 8);
    assert!(
        arg_completions.iter().any(|(l, _)| l == "h"),
        "expected hypothesis `h` in proof argument completions: {arg_completions:?}"
    );

    // Verdict cache lives outside the user workspace in temp/XDG cache.
    assert!(
        !root.join(".fol").exists(),
        "LSP proof check must not mutate workspace with .fol/"
    );
    let cache_file = super::super::proofs::lsp_proof_cache_path(&root);
    assert!(
        cache_file.exists(),
        "expected persistent LSP verdict cache at {}",
        cache_file.display()
    );
    let _ = fs::remove_file(&cache_file);

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_proof_code_actions_offer_admit_and_tactic_skeletons_for_v100x() {
    let (root, uri) = sample_package_root("proof_code_actions");
    let src = "thm need_case(b: bol): b == b -> b == b = prf {\n    rfl;\n};\n\nfun[] main(): int = { return 0; };\n";
    fs::write(root.join("src/main.fol"), src).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), src);
    let proof_diag = published
        .iter()
        .flat_map(|p| p.diagnostics.iter())
        .find(|d| matches!(d.code.as_str(), "V1002" | "V1004" | "V1005"))
        .expect("expected proof diagnostic on `rfl;`");

    let params = fol_json::json!({
        "textDocument": { "uri": uri.clone() },
        "range": {
            "start": { "line": proof_diag.range.start.line, "character": proof_diag.range.start.character },
            "end": { "line": proof_diag.range.end.line, "character": proof_diag.range.end.character }
        },
        "context": { "diagnostics": [] }
    });
    let actions: Vec<crate::LspCodeAction> =
        fol_json::from_value(request(&mut server, "textDocument/codeAction", params)).unwrap();
    assert!(
        actions.iter().any(|a| a.title.contains("admit;")),
        "expected admit quickfix, got: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| a.title.contains("fix h;")),
        "expected fix h quickfix for implication goal, got: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| a.title.contains("cas b")),
        "expected cas b quickfix for bool hypothesis, got: {actions:?}"
    );

    let cache_file = super::super::proofs::lsp_proof_cache_path(&root);
    let _ = fs::remove_file(&cache_file);
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_proof_tactic_hover_and_admit_warning_and_lens() {
    let (root, uri) = sample_package_root("proof_tactic_hover_admit");
    let src = concat!(
        "thm proved_ok(x: int): x == x = prf {\n",
        "    rfl;\n",
        "};\n",
        "thm hole_thm(x: int): x == x + 1 = prf {\n",
        "    admit;\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), src).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), src);
    let diags: Vec<_> = published
        .iter()
        .flat_map(|p| p.diagnostics.iter())
        .collect();
    assert!(
        diags
            .iter()
            .any(|d| d.code == "V1009" && d.severity == crate::LspDiagnosticSeverity::Warning),
        "expected V1009 warning diagnostic on admit;, got: {diags:?}"
    );

    let parsed_uri = crate::EditorDocumentUri::parse(&uri).unwrap();
    let lenses = server.code_lenses(&parsed_uri).unwrap();
    assert!(
        lenses.iter().any(|l| l
            .command
            .as_ref()
            .is_some_and(|c| c.title.contains("Admitted"))),
        "expected Admitted code lens on hole_thm, got: {lenses:?}"
    );

    let tactic_hover = server
        .hover(
            &parsed_uri,
            LspPosition {
                line: 1,
                character: 5,
            },
        )
        .unwrap()
        .expect("hover on `rfl;` tactic inside prf block");
    assert!(
        tactic_hover.contents.contains("Proof tactic") && tactic_hover.contents.contains("Before:"),
        "expected tactic goal hover, got: {}",
        tactic_hover.contents
    );

    let cache_file = super::super::proofs::lsp_proof_cache_path(&root);
    let _ = fs::remove_file(&cache_file);
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_signature_help_shows_param_names_and_logic_code_lens() {
    let (root, uri) = sample_package_root("sig_param_names_and_log_lens");
    let src = concat!(
        "fun[] add_pair(left: int, right: int): int = {\n",
        "    return left + right;\n",
        "};\n",
        "con parent: rel[str, str] = { { \"a\", \"b\" } };\n",
        "log ancestor(a, d: str) = {\n",
        "    direct => parent(a, d);\n",
        "    step => exi mid: str, parent(a, mid) and ancestor(mid, d);\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    return add_pair(1, 2);\n",
        "};\n",
    );
    fs::write(root.join("src/main.fol"), src).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), src);
    let parsed_uri = crate::EditorDocumentUri::parse(&uri).unwrap();

    let sig = server
        .signature_help(
            &parsed_uri,
            LspPosition {
                line: 9,
                character: 22,
            },
        )
        .unwrap()
        .expect("signature help for add_pair");
    assert!(
        sig.signatures[0].label.contains("left: int")
            && sig.signatures[0].label.contains("right: int"),
        "signature help should include param names, got: {}",
        sig.signatures[0].label
    );

    let lenses = server.code_lenses(&parsed_uri).unwrap();
    assert!(
        lenses.iter().any(|l| {
            l.command
                .as_ref()
                .is_some_and(|c| c.title.contains("log (stratum") && c.title.contains("recursive"))
        }),
        "expected log stratum code lens, got: {lenses:?}"
    );

    fs::remove_dir_all(root).ok();
}

/// The goal hints by line, for a theorem about a boolean split.
fn goal_hints(label: &str, text: &str) -> Vec<(u32, String)> {
    let (root, uri) = sample_package_root(label);
    fs::write(root.join("src/main.fol"), text).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), text);
    let uri = crate::EditorDocumentUri::parse(&uri).unwrap();
    let everything = crate::LspRange {
        start: LspPosition {
            line: 0,
            character: 0,
        },
        end: LspPosition {
            line: text.lines().count() as u32,
            character: 0,
        },
    };
    let hints = server.inlay_hints(&uri, everything).unwrap();
    fs::remove_dir_all(root).ok();
    hints
        .into_iter()
        .filter(|hint| hint.kind.is_none())
        .map(|hint| (hint.position.line, hint.label))
        .collect()
}

#[test]
fn goal_hints_never_show_one_cas_arm_on_the_line_of_another() {
    let text = concat!(
        "fun[] main(): int = { return 0; };\n",
        "thm split(b: bol): b == true or b == false = prf {\n",
        "    cas b {\n",
        "        is true -> { lft; rfl; };\n",
        "        is false -> {\n",
        "            rgt;\n",
        "            rfl;\n",
        "        };\n",
        "    };\n",
        "};\n",
    );
    let hints = goal_hints("goal_hints_cas", text);
    let at = |line: u32| {
        hints
            .iter()
            .find(|(hint, _)| *hint == line)
            .map(|(_, label)| label.as_str())
            .unwrap_or("")
    };
    assert!(at(2).starts_with("2 goals: "), "{hints:?}");
    assert_eq!(at(3), "✓", "{hints:?}");
    assert_eq!(at(5), "⊢ false == false", "{hints:?}");
    assert_eq!(at(6), "✓", "{hints:?}");
}

#[test]
fn an_admitted_arm_and_an_open_proof_keep_their_own_hints() {
    let text = concat!(
        "fun[] main(): int = { return 0; };\n",
        "thm split(b: bol): b == true or b == false = prf {\n",
        "    cas b {\n",
        "        is true -> { admit; };\n",
        "        is false -> { rgt; rfl; };\n",
        "    };\n",
        "};\n",
    );
    let hints = goal_hints("goal_hints_admit", text);
    assert!(hints.contains(&(3, "⚠ admitted".to_string())), "{hints:?}");
    assert!(hints.contains(&(4, "✓".to_string())), "{hints:?}");
}

#[test]
fn goals_after_a_tactic_stay_inside_its_cas_arm() {
    let text = concat!(
        "fun[] main(): int = { return 0; };\n",
        "thm split(b: bol): b == true or b == false = prf {\n",
        "    cas b {\n",
        "        is true -> { lft; rfl; };\n",
        "        is false -> {\n",
        "            rgt;\n",
        "            rfl;\n",
        "        };\n",
        "    };\n",
        "};\n",
    );
    let (root, uri) = sample_package_root("goals_after_cas");
    fs::write(root.join("src/main.fol"), text).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), text);
    let uri = crate::EditorDocumentUri::parse(&uri).unwrap();
    let at = |line, character| LspPosition { line, character };
    let mut after = |position| {
        let goals = server.proof_goals(&uri, position).unwrap().unwrap();
        let targets = goals.goals_after.into_iter().map(|goal| goal.target);
        targets.collect::<Vec<_>>()
    };
    assert_eq!(after(at(2, 4)).len(), 2);
    assert_eq!(after(at(3, 21)), ["true == true"]);
    assert_eq!(after(at(3, 26)), Vec::<String>::new());
    assert_eq!(after(at(5, 12)), ["false == false"]);
    assert_eq!(after(at(6, 12)), Vec::<String>::new());

    let hover = server.hover(&uri, at(3, 26)).unwrap().unwrap();
    assert!(hover.contents.contains("this case is closed"), "{hover:?}");
    fs::remove_dir_all(root).ok();
}
