use super::super::{
    EditorCompletionItem, EditorLspServer, JsonRpcId, JsonRpcRequest, LspCallHierarchyIncomingCall,
    LspCallHierarchyIncomingCallsParams, LspCallHierarchyItem, LspCallHierarchyOutgoingCall,
    LspCallHierarchyOutgoingCallsParams, LspCodeAction, LspCodeActionContext, LspCodeActionParams,
    LspCodeLens, LspCodeLensParams, LspDefinitionParams, LspDocumentHighlight, LspDocumentLink,
    LspDocumentLinkParams, LspFoldingRange, LspFoldingRangeParams, LspInlayHint,
    LspInlayHintParams, LspLocation, LspPosition, LspPrepareRenameResult, LspRange,
    LspSelectionRange, LspSelectionRangeParams, LspTextDocumentIdentifier, LspTypeHierarchyItem,
    LspTypeHierarchyItemParams,
};
use super::helpers::{hosted_sample_package_root, open_document, sample_package_root};
use crate::EditorConfig;
use std::fs;

fn open(name: &str, source: &str) -> (fol_testkit::TempFixture, String, EditorLspServer) {
    let (root, uri) = sample_package_root(name);
    fs::write(root.join("src/main.fol"), source).unwrap();
    let text = fs::read_to_string(root.join("src/main.fol")).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), &text);
    (root, uri, server)
}

fn position_request(
    server: &mut EditorLspServer,
    uri: &str,
    method: &str,
    line: u32,
    character: u32,
) -> fol_json::Value {
    server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: method.to_string(),
            params: Some(
                fol_json::to_value(LspDefinitionParams {
                    text_document: LspTextDocumentIdentifier {
                        uri: uri.to_string(),
                    },
                    position: LspPosition { line, character },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap()
}

#[test]
fn lsp_server_resolves_type_definition_to_the_declaring_type() {
    let (root, uri, mut server) = open(
        "type_definition",
        "typ Point: rec = {\n    x: int\n};\n\nfun[] main(): int = {\n    var p: Point = { x = 1 };\n    return p.x;\n};\n",
    );
    // `p` usage on `return p.x;` (line 6).
    let value = position_request(&mut server, &uri, "textDocument/typeDefinition", 6, 11);
    let location: Option<LspLocation> = fol_json::from_value(value).unwrap();
    let location = location.expect("type definition should resolve to the type decl");
    assert_eq!(location.range.start.line, 0, "should jump to `typ Point`");
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_resolves_v3_wrapped_type_definitions() {
    let source = concat!(
        "typ Node: rec = {\n",
        "    value: int\n",
        "};\n",
        "\n",
        "fun[] inspect(borrowed[bor]: Node, pointer: ptr[Node], channel: chn[Node]): int = {\n",
        "    return borrowed.value;\n",
        "};\n",
        "\n",
        "fun[] main(): int = {\n",
        "    @var owned: Node = { value = 1 };\n",
        "    return owned.value;\n",
        "};\n",
    );
    let (root, uri) = hosted_sample_package_root("type_definition_v3_wrappers");
    fs::write(root.join("src/main.fol"), source).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = open_document(&mut server, uri.clone(), source);
    assert!(
        diagnostics[0].diagnostics.is_empty(),
        "V3 type-definition fixture should typecheck: {:?}",
        diagnostics[0].diagnostics
    );

    for (line, name) in [
        (5, "borrowed"),
        (4, "pointer"),
        (4, "channel"),
        (10, "owned"),
    ] {
        let character = source
            .lines()
            .nth(line)
            .and_then(|source_line| source_line.find(name))
            .expect("fixture symbol should exist") as u32;
        let value = position_request(
            &mut server,
            &uri,
            "textDocument/typeDefinition",
            line as u32,
            character,
        );
        let location: Option<LspLocation> = fol_json::from_value(value).unwrap();
        assert_eq!(
            location.map(|location| location.range.start.line),
            Some(0),
            "{name} should unwrap to the Node declaration"
        );
    }

    fs::remove_dir_all(root).ok();
}

/// `typ`, `ali` and `std` used to anchor their symbol at the leading KEYWORD, so
/// pointing at the declared name — where a reader actually points — resolved to
/// nothing, and `implementation` answered only at a *use* of a standard. Each
/// declaration now carries its name token.
#[test]
fn lsp_server_resolves_type_shaped_declarations_at_their_name() {
    let (root, uri, mut server) = open(
        "decl_name_anchor",
        "std geo: pro = {\n    fun area(): int;\n};\n\ntyp Rect()(geo): rec = {\n    value: int\n};\n\nali Count: int;\n\nfun (Rect)area(): int = {\n    return 1;\n};\n",
    );

    // Column 4 is the first character of the declared name on each line.
    for (line, label) in [(0, "std geo"), (4, "typ Rect"), (8, "ali Count")] {
        let value = position_request(&mut server, &uri, "textDocument/hover", line, 4);
        assert!(
            !value.is_null(),
            "hover should resolve at the name of `{label}`, got null"
        );
    }

    // The keyword itself is no longer the anchor.
    let on_keyword = position_request(&mut server, &uri, "textDocument/hover", 4, 0);
    assert!(
        on_keyword.is_null(),
        "hover on the `typ` keyword should not resolve: {on_keyword:?}"
    );

    // Go-to-implementation is invoked on the standard's declaration in every
    // editor, so it has to answer there and not only at a conformance header.
    let value = position_request(&mut server, &uri, "textDocument/implementation", 0, 4);
    let locations: Vec<LspLocation> = fol_json::from_value(value).unwrap();
    assert!(
        !locations.is_empty(),
        "implementation at the standard's declaration should list conformers"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_resolves_implementations_of_a_protocol_standard() {
    let (root, uri, mut server) = open(
        "implementation",
        "std geo: pro = {\n    fun area(): int;\n};\n\ntyp Rect()(geo): rec = {\n    value: int\n};\n\nfun (Rect)area(): int = {\n    return 1;\n};\n\nfun[] main(): int = {\n    var r: Rect = { value = 1 };\n    return r.area();\n};\n",
    );
    // `geo` reference inside the conformance header `typ Rect()(geo)` (line 4).
    let value = position_request(&mut server, &uri, "textDocument/implementation", 4, 11);
    let locations: Vec<LspLocation> = fol_json::from_value(value).unwrap();
    assert!(
        !locations.is_empty(),
        "standard should resolve to its conforming type(s): {locations:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_highlights_symbol_occurrences_in_the_current_file() {
    let (root, uri, mut server) = open(
        "document_highlight",
        "fun[] helper(): int = {\n    return 7;\n};\n\nfun[] main(): int = {\n    return helper();\n};\n",
    );
    // `helper` call on `return helper();` (line 5); declaration is line 0.
    let value = position_request(&mut server, &uri, "textDocument/documentHighlight", 5, 12);
    let highlights: Vec<LspDocumentHighlight> = fol_json::from_value(value).unwrap();
    assert_eq!(
        highlights.len(),
        2,
        "declaration + call should both highlight: {highlights:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_prepares_rename_with_range_and_placeholder() {
    let (root, uri, mut server) = open(
        "prepare_rename",
        "fun[] main(): int = {\n    var value: int = 7;\n    return value;\n};\n",
    );
    let value = position_request(&mut server, &uri, "textDocument/prepareRename", 2, 12);
    let result: Option<LspPrepareRenameResult> = fol_json::from_value(value).unwrap();
    let result = result.expect("prepareRename should offer a rename range");
    assert_eq!(result.placeholder, "value");
    assert_eq!(result.range.start.line, 2);
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_offers_type_inlay_hints_only_for_unannotated_bindings() {
    let (root, uri, mut server) = open(
        "inlay_hints",
        "fun[] main(): int = {\n    var typed: int = 1;\n    var inferred = 2;\n    return typed + inferred;\n};\n",
    );
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/inlayHint".to_string(),
            params: Some(
                fol_json::to_value(LspInlayHintParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    range: LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 10,
                            character: 0,
                        },
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let hints: Vec<LspInlayHint> = fol_json::from_value(value).unwrap();
    // Only `inferred` (line 2) gets a hint; the annotated `typed` does not.
    assert_eq!(hints.len(), 1, "exactly the unannotated binding: {hints:?}");
    assert_eq!(hints[0].position.line, 2);
    assert_eq!(hints[0].label, ": int");
    assert_eq!(hints[0].kind, Some(1));
    assert_eq!(hints[0].text_edits.len(), 1);
    assert_eq!(hints[0].text_edits[0].new_text, ": int");
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_offers_parameter_name_and_proof_goal_inlay_hints() {
    let source = concat!(
        "fun[] add(left: int, right: int): int = {\n",
        "    return left + right;\n",
        "};\n",
        "thm[] id_add(n: int): n + 0 == n = prf {\n",
        "    lia;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    var right: int = 2;\n",
        "    return add(1, right);\n",
        "};\n",
    );
    let (root, uri, mut server) = open("inlay_hints_param_and_proof", source);
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(2),
            method: "textDocument/inlayHint".to_string(),
            params: Some(
                fol_json::to_value(LspInlayHintParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    range: LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 20,
                            character: 0,
                        },
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let hints: Vec<LspInlayHint> = fol_json::from_value(value).unwrap();
    assert!(
        hints
            .iter()
            .any(|h| h.position.line == 8 && h.kind == Some(2) && h.label == "left:"),
        "literal argument should receive parameter hint `left:`, got {hints:?}"
    );
    assert!(
        !hints
            .iter()
            .any(|h| h.position.line == 8 && h.kind == Some(2) && h.label == "right:"),
        "identifier matching parameter name should be skipped, got {hints:?}"
    );
    assert!(
        hints
            .iter()
            .any(|h| h.position.line == 4 && h.label.contains("QED")),
        "tactic line inside prf should receive live QED goal inlay hint, got {hints:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_emits_code_lenses_for_theorems_asm_standards_and_main() {
    let source = concat!(
        "std Printable: pro = {\n",
        "    fun print(): int;\n",
        "};\n",
        "typ Item()(Printable): rec = { x: int };\n",
        "fun (Item)print(): int = {\n",
        "    return 1;\n",
        "};\n",
        "thm[] id_law(n: int): n + 0 == n = prf {\n",
        "    lia;\n",
        "};\n",
        "asm[] fast_id(x: int[64]): int[64] = {\n",
        "    x86_64 = {\n",
        "        mov $ret, $x\n",
        "        ret\n",
        "    };\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    return 0;\n",
        "};\n",
    );
    let (root, uri, mut server) = open("code_lenses", source);
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(3),
            method: "textDocument/codeLens".to_string(),
            params: Some(
                fol_json::to_value(LspCodeLensParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let lenses: Vec<LspCodeLens> = fol_json::from_value(value).unwrap();
    let titles: Vec<&str> = lenses
        .iter()
        .filter_map(|l| l.command.as_ref().map(|c| c.title.as_str()))
        .collect();
    assert!(
        titles.iter().any(|t| t.contains("Proved")),
        "expected proved theorem lens, got {titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|t| t.contains("x86_64") && t.contains("ABI OK")),
        "expected inline asm lens, got {titles:?}"
    );
    assert!(
        titles.iter().any(|t| t.contains("1 implementation")),
        "expected std implementation count lens, got {titles:?}"
    );
    assert!(
        !titles.contains(&"▶ Run"),
        "dead Run stub lens should be removed, got {titles:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_folds_multiline_brace_blocks() {
    let (root, uri, mut server) = open(
        "folding",
        "typ Point: rec = {\n    x: int\n};\n\nfun[] main(): int = {\n    return 0;\n};\n",
    );
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/foldingRange".to_string(),
            params: Some(
                fol_json::to_value(LspFoldingRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let ranges: Vec<LspFoldingRange> = fol_json::from_value(value).unwrap();
    // The `Point` record body (0..2) and the `main` body (4..6).
    assert!(ranges.iter().any(|r| r.start_line == 0 && r.end_line == 2));
    assert!(ranges.iter().any(|r| r.start_line == 4 && r.end_line == 6));
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_ignores_comment_braces_for_folding_and_selection() {
    let source = concat!(
        "` fake outer { `\n",
        "fun[] main(): int = {\n",
        "    // fake } { line pair\n",
        "    /* fake {\n",
        "       } block pair */\n",
        "    return 7;\n",
        "};\n",
        "` fake outer } `\n",
    );
    let (root, uri, mut server) = open("comment_braces", source);
    let folding_value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/foldingRange".to_string(),
            params: Some(
                fol_json::to_value(LspFoldingRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let folds: Vec<LspFoldingRange> = fol_json::from_value(folding_value).unwrap();
    let code_folds: Vec<_> = folds.iter().filter(|f| f.kind.is_none()).collect();
    assert_eq!(
        code_folds.len(),
        1,
        "only the routine body should produce a code fold: {folds:?}"
    );
    assert_eq!((code_folds[0].start_line, code_folds[0].end_line), (1, 6));

    let selection_value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(2),
            method: "textDocument/selectionRange".to_string(),
            params: Some(
                fol_json::to_value(LspSelectionRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    positions: vec![LspPosition {
                        line: 5,
                        character: 11,
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let ranges: Vec<LspSelectionRange> = fol_json::from_value(selection_value).unwrap();
    let mut chain = Vec::new();
    let mut current = ranges.first();
    while let Some(range) = current {
        chain.push(range.range);
        current = range.parent.as_deref();
    }
    assert_eq!(chain.len(), 3, "word -> routine block -> file: {chain:?}");
    assert_eq!(chain[1].start.line, 1);
    assert_eq!(chain[1].end.line, 6);
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_expands_selection_from_word_to_block_to_file() {
    let (root, uri, mut server) = open(
        "selection_range",
        "fun[] main(): int = {\n    return 7;\n};\n",
    );
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/selectionRange".to_string(),
            params: Some(
                fol_json::to_value(LspSelectionRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    positions: vec![LspPosition {
                        line: 1,
                        character: 11,
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let ranges: Vec<LspSelectionRange> = fol_json::from_value(value).unwrap();
    assert_eq!(ranges.len(), 1);
    let mut depth = 0;
    let mut current = Some(&ranges[0]);
    while let Some(node) = current {
        depth += 1;
        current = node.parent.as_deref();
    }
    assert!(
        depth >= 2,
        "selection should nest word -> block -> file: depth {depth}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_resolves_keyword_completion_items_with_a_category() {
    let mut server = {
        let (_root, _uri, server) = open("resolve", "fun[] main(): int = {\n    return 0;\n};\n");
        server
    };
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "completionItem/resolve".to_string(),
            params: Some(
                fol_json::to_value(EditorCompletionItem {
                    label: "fun".to_string(),
                    kind: 14,
                    detail: None,
                    insert_text: None,
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let item: EditorCompletionItem = fol_json::from_value(value).unwrap();
    assert_eq!(item.detail.as_deref(), Some("declaration keyword"));
}

#[test]
fn selection_ranges_orders_same_line_nested_blocks_and_preserves_trailing_newline() {
    let source = "fun[] main(): int = { { foo } };\n";
    let (root, uri, mut server) = open("selection_same_line", source);
    let value = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/selectionRange".to_string(),
            params: Some(
                fol_json::to_value(LspSelectionRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    positions: vec![LspPosition {
                        line: 0,
                        character: 25,
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let ranges: Vec<LspSelectionRange> = fol_json::from_value(value).unwrap();
    let mut chain = Vec::new();
    let mut current = ranges.first();
    while let Some(range) = current {
        chain.push(range.range);
        current = range.parent.as_deref();
    }
    assert_eq!(chain.len(), 4, "word -> inner -> outer -> file: {chain:?}");
    assert_eq!(chain[1].start.character, 22);
    assert_eq!(chain[1].end.character, 29);
    assert_eq!(chain[2].start.character, 20);
    assert_eq!(chain[2].end.character, 31);
    assert_eq!(chain[3].end.line, 1);
    assert_eq!(chain[3].end.character, 0);
    fs::remove_dir_all(root).ok();
}

#[test]
fn workspace_edit_to_utf16_converts_each_target_file_independently() {
    let (root, _main_uri) = super::helpers::sample_package_root("multi_file_utf16");
    let target_file = root.join("src/other.fol");
    fs::write(&target_file, "// 😀\n// line 2\n// line 3\n// 😀 foo\n").unwrap();
    let target_uri = format!("file://{}", target_file.display());

    let server = EditorLspServer::new(EditorConfig::default());
    let mut edit = crate::LspWorkspaceEdit {
        changes: std::collections::BTreeMap::from([(
            target_uri.clone(),
            vec![crate::LspTextEdit {
                range: LspRange {
                    start: LspPosition {
                        line: 3,
                        character: 5,
                    },
                    end: LspPosition {
                        line: 3,
                        character: 8,
                    },
                },
                new_text: "bar".to_string(),
            }],
        )]),
    };
    super::super::workspace_edit_to_utf16(&server.session, &mut edit);
    let converted = &edit.changes[&target_uri][0];
    assert_eq!(converted.range.start.line, 3);
    assert_eq!(converted.range.start.character, 6);
    assert_eq!(converted.range.end.character, 9);
    fs::remove_dir_all(root).ok();
}

#[test]
fn format_document_is_noop_for_asm_files() {
    let (root, _main_uri) = super::helpers::sample_package_root("asm_no_format");
    let asm_path = root.join("src/kernel.asm");
    let asm_source = "fn add [x86_64/sysv] (a: i64, b: i64) -> i64 {\n    mov $ret, $a\n    add $ret, $b\n    ret\n}\n";
    fs::write(&asm_path, asm_source).unwrap();
    let asm_uri = format!("file://{}", asm_path.display());

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, asm_uri.clone(), asm_source);
    let uri = crate::EditorDocumentUri::parse(&asm_uri).unwrap();
    let edits = server.format_document(&uri).unwrap();
    assert!(
        edits.is_empty(),
        "formatting .asm must be a no-op: {edits:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn build_fol_completions_handle_utf8_comments_and_canonical_handles() {
    let (root, _main_uri) = super::helpers::sample_package_root("build_utf8_handles");
    let build_path = root.join("build.fol");
    let build_source = concat!(
        "pro[] build(): non = {\n",
        "    var graph = .build().graph();\n",
        "    var dep = graph.dependency(\"core\", \"pkg\");\n",
        "    /* café résumé */ dep.\n",
        "    return;\n",
        "};\n",
    );
    fs::write(&build_path, build_source).unwrap();
    let build_uri = format!("file://{}", build_path.display());

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, build_uri.clone(), build_source);
    let uri = crate::EditorDocumentUri::parse(&build_uri).unwrap();
    let line = "    /* café résumé */ dep.";
    let col = line.encode_utf16().count() as u32;
    let list = server
        .completion(
            &uri,
            LspPosition {
                line: 3,
                character: col,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"module") && labels.contains(&"artifact"),
        "expected DependencyHandle completions after UTF-8 comment: {labels:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn fallback_completions_scan_pro_log_and_all_binding_forms() {
    let source = concat!(
        "pro[] compute(param_x: int): non = {\n",
        "    @var heap_v: int = 1;\n",
        "    var[bor] bor_v: int = param_x;\n",
        "    lab lbl_v: int = 2;\n",
        "    con cst_v: int = 3;\n",
        "    var broken = \n",
        "};\n",
    );
    let (root, uri, mut server) = open("fallback_pro_bindings", source);
    let doc_uri = crate::EditorDocumentUri::parse(&uri).unwrap();
    let list = server
        .completion(
            &doc_uri,
            LspPosition {
                line: 5,
                character: 17,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
    for expected in ["param_x", "heap_v", "bor_v", "lbl_v", "cst_v"] {
        assert!(
            labels.contains(&expected),
            "missing fallback completion '{expected}' in {labels:?}"
        );
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn fallback_imported_completions_prefer_open_session_buffers() {
    let (root, main_uri) = super::helpers::sample_package_root("fallback_open_import");
    fs::create_dir_all(root.join("shared")).unwrap();
    let shared_path = root.join("shared/lib.fol");
    fs::write(
        &shared_path,
        "fun[exp] disk_only(): int = {\n    return 1;\n};\n",
    )
    .unwrap();
    let shared_uri = format!("file://{}", shared_path.display());

    let main_broken = concat!(
        "use shared: loc = {\"../shared\"};\n",
        "fun[] main(): int = {\n",
        "    return shared::\n",
        "};\n",
    );
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(
        &mut server,
        shared_uri,
        "fun[exp] unsaved_buffer_fn(): int = {\n    return 2;\n};\n",
    );
    open_document(&mut server, main_uri.clone(), main_broken);

    let doc_uri = crate::EditorDocumentUri::parse(&main_uri).unwrap();
    let list = server
        .completion(
            &doc_uri,
            LspPosition {
                line: 2,
                character: 19,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"unsaved_buffer_fn"),
        "fallback imported completions should read open buffer: {labels:?}"
    );
    assert!(
        !labels.contains(&"disk_only"),
        "fallback imported completions should not read stale disk over open buffer: {labels:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_provides_document_links_call_hierarchy_type_hierarchy_and_explicit_type_action() {
    let source = concat!(
        "std Geo: pro = {\n",
        "    fun area(): int;\n",
        "};\n",
        "typ Box()(Geo): rec = { w: int };\n",
        "fun (Box)area(): int = { return self.w; };\n",
        "fun[] leaf(): int = { return 1; };\n",
        "fun[] mid(): int = { return leaf(); };\n",
        "fun[] main(): int = {\n",
        "    var inferred = mid();\n",
        "    return inferred;\n",
        "};\n",
    );
    let (root, uri, mut server) = open("hierarchies_and_actions", source);

    // 1. Document links on build.fol point to src/main.fol
    let build_uri = format!("file://{}", root.join("build.fol").display());
    let build_text = fs::read_to_string(root.join("build.fol")).unwrap();
    open_document(&mut server, build_uri.clone(), &build_text);
    let links_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(10),
            method: "textDocument/documentLink".to_string(),
            params: Some(
                fol_json::to_value(LspDocumentLinkParams {
                    text_document: LspTextDocumentIdentifier { uri: build_uri },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let links: Vec<LspDocumentLink> = fol_json::from_value(links_val).unwrap();
    assert!(
        links.iter().any(|l| l
            .target
            .as_deref()
            .is_some_and(|t| t.ends_with("src/main.fol"))),
        "build.fol should link to src/main.fol, got {links:?}"
    );

    // 2. Call hierarchy on `mid` (line 6, col 6): incoming from `main`, outgoing to `leaf`
    let prep_call = position_request(&mut server, &uri, "textDocument/prepareCallHierarchy", 6, 6);
    let items: Vec<LspCallHierarchyItem> = fol_json::from_value(prep_call).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "mid");

    let inc_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(11),
            method: "callHierarchy/incomingCalls".to_string(),
            params: Some(
                fol_json::to_value(LspCallHierarchyIncomingCallsParams {
                    item: items[0].clone(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let incoming: Vec<LspCallHierarchyIncomingCall> = fol_json::from_value(inc_val).unwrap();
    assert!(
        incoming.iter().any(|c| c.from.name == "main"),
        "expected incoming call from main, got {incoming:?}"
    );

    let out_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(12),
            method: "callHierarchy/outgoingCalls".to_string(),
            params: Some(
                fol_json::to_value(LspCallHierarchyOutgoingCallsParams {
                    item: items[0].clone(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let outgoing: Vec<LspCallHierarchyOutgoingCall> = fol_json::from_value(out_val).unwrap();
    assert!(
        outgoing.iter().any(|c| c.to.name == "leaf"),
        "expected outgoing call to leaf, got {outgoing:?}"
    );

    // 3. Type hierarchy: Box -> supertype Geo; Geo -> subtype Box
    let prep_box = position_request(&mut server, &uri, "textDocument/prepareTypeHierarchy", 3, 4);
    let box_items: Vec<LspTypeHierarchyItem> = fol_json::from_value(prep_box).unwrap();
    assert_eq!(box_items.len(), 1);
    let supers_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(13),
            method: "typeHierarchy/supertypes".to_string(),
            params: Some(
                fol_json::to_value(LspTypeHierarchyItemParams {
                    item: box_items[0].clone(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let supers: Vec<LspTypeHierarchyItem> = fol_json::from_value(supers_val).unwrap();
    assert!(
        supers.iter().any(|s| s.name == "Geo"),
        "expected Geo supertype, got {supers:?}"
    );

    let subs_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(14),
            method: "typeHierarchy/subtypes".to_string(),
            params: Some(
                fol_json::to_value(LspTypeHierarchyItemParams {
                    item: supers[0].clone(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let subs: Vec<LspTypeHierarchyItem> = fol_json::from_value(subs_val).unwrap();
    assert!(
        subs.iter().any(|s| s.name == "Box"),
        "expected Box subtype, got {subs:?}"
    );

    // 4. Explicit type annotation code action on `var inferred = mid();` (line 8)
    let act_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(15),
            method: "textDocument/codeAction".to_string(),
            params: Some(
                fol_json::to_value(LspCodeActionParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    range: LspRange {
                        start: LspPosition {
                            line: 8,
                            character: 4,
                        },
                        end: LspPosition {
                            line: 8,
                            character: 16,
                        },
                    },
                    context: LspCodeActionContext {
                        diagnostics: Vec::new(),
                        only: Vec::new(),
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let actions: Vec<LspCodeAction> = fol_json::from_value(act_val).unwrap();
    assert!(
        actions
            .iter()
            .any(|a| a.title.contains("Add explicit type `: int`")),
        "expected explicit type annotation code action, got {actions:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_supports_cross_file_same_package_rename_rw_highlights_and_comment_folds() {
    let (root, main_uri) = sample_package_root("cross_file_rename_and_rw");
    let helper_path = root.join("src/helper.fol");
    let helper_uri = format!("file://{}", helper_path.display());
    fs::write(
        &helper_path,
        "fun[] compute(v: int): int = {\n    return v + 1;\n};\n",
    )
    .unwrap();
    let main_text = concat!(
        "// header line 1\n",
        "// header line 2\n",
        "fun[] main(): int = {\n",
        "    var[mut] x: int = compute(1);\n",
        "    x = x + 2;\n",
        "    return x;\n",
        "};\n",
    );
    fs::write(root.join("src/main.fol"), main_text).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, main_uri.clone(), main_text);

    // 1. Cross-file same-package rename of `compute` from `src/main.fol` edits both files
    let rename_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(20),
            method: "textDocument/rename".to_string(),
            params: Some(
                fol_json::to_value(crate::LspRenameParams {
                    text_document: LspTextDocumentIdentifier {
                        uri: main_uri.clone(),
                    },
                    position: LspPosition {
                        line: 3,
                        character: 24,
                    },
                    new_name: "calc".to_string(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let edit: crate::LspWorkspaceEdit = fol_json::from_value(rename_val).unwrap();
    assert!(
        edit.changes.contains_key(&main_uri) && edit.changes.contains_key(&helper_uri),
        "cross-file same-package rename should edit both main.fol and helper.fol, got: {:?}",
        edit.changes.keys().collect::<Vec<_>>()
    );

    // 2. Read (2) vs Write (3) highlights on `x`
    let hl_val = position_request(
        &mut server,
        &main_uri,
        "textDocument/documentHighlight",
        5,
        11,
    );
    let highlights: Vec<LspDocumentHighlight> = fol_json::from_value(hl_val).unwrap();
    assert!(
        highlights.iter().any(|h| h.kind == Some(3)),
        "expected Write (3) highlight on x decl/assignment: {highlights:?}"
    );
    assert!(
        highlights.iter().any(|h| h.kind == Some(2)),
        "expected Read (2) highlight on x read: {highlights:?}"
    );

    // 3. Comment block fold on lines 0..=1
    let fold_val = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(21),
            method: "textDocument/foldingRange".to_string(),
            params: Some(
                fol_json::to_value(LspFoldingRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: main_uri },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    let folds: Vec<LspFoldingRange> = fol_json::from_value(fold_val).unwrap();
    assert!(
        folds
            .iter()
            .any(|f| f.start_line == 0 && f.end_line == 1 && f.kind.as_deref() == Some("comment")),
        "expected comment block folding range on lines 0..=1: {folds:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_typechecks_standalone_files_and_retains_last_good_inlays_mid_edit() {
    let temp = fol_testkit::TempFixture::new("standalone_and_resilient");
    fs::create_dir_all(temp.path()).unwrap();
    let file_path = temp.path().join("scratch.fol");
    let valid_source = concat!(
        "typ Pt: rec = { x: int; y: int };\n",
        "fun[] make_pt(): Pt = { return { x = 1, y = 2 }; };\n",
        "thm[] law(n: int): n + 0 == n = prf { lia; };\n",
        "fun[] main(): int = {\n",
        "    var p = make_pt();\n",
        "    return p.x;\n",
        "};\n",
    );
    fs::write(&file_path, valid_source).unwrap();
    let uri_str = format!("file://{}", file_path.display());
    let uri = crate::EditorDocumentUri::parse(&uri_str).unwrap();

    let mut server = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server, uri_str.clone(), valid_source);
    let diag_count: usize = pubs.iter().map(|p| p.diagnostics.len()).sum();
    assert_eq!(
        diag_count, 0,
        "standalone valid file should have 0 diags: {pubs:?}"
    );

    // Standalone file now has type inlay hints and theorem code lenses!
    let lenses = server.code_lenses(&uri).unwrap();
    assert!(
        lenses.iter().any(|l| l
            .command
            .as_ref()
            .is_some_and(|c| c.title.contains("Proved"))),
        "standalone file should emit proved theorem code lens: {lenses:?}"
    );

    // Simulate mid-keystroke syntax error (`return p.`)
    let mid_edit = concat!(
        "typ Pt: rec = { x: int; y: int };\n",
        "fun[] make_pt(): Pt = { return { x = 1, y = 2 }; };\n",
        "thm[] law(n: int): n + 0 == n = prf { lia; };\n",
        "fun[] main(): int = {\n",
        "    var p = make_pt();\n",
        "    return p.\n",
        "};\n",
    );
    let change_pubs = server
        .handle_notification(crate::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didChange".to_string(),
            params: Some(
                fol_json::to_value(crate::LspDidChangeTextDocumentParams {
                    text_document: crate::LspVersionedTextDocumentIdentifier {
                        uri: uri_str.clone(),
                        version: 2,
                    },
                    content_changes: vec![crate::LspTextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: mid_edit.to_string(),
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap();
    assert!(
        change_pubs.iter().any(|p| !p.diagnostics.is_empty()),
        "mid-edit broken buffer should still publish live diagnostics"
    );

    // Last-good snapshot preserves inferred dot-completion for `p.` AND inlay hints mid-edit!
    let comp = server
        .completion(
            &uri,
            LspPosition {
                line: 5,
                character: 13,
            },
            None,
        )
        .unwrap();
    let labels: Vec<&str> = comp.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"x") && labels.contains(&"y"),
        "last-good snapshot should power inferred `p.` completion mid-edit: {labels:?}"
    );
    let hints = server
        .inlay_hints(
            &uri,
            LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 10,
                    character: 0,
                },
            },
        )
        .unwrap();
    assert!(
        hints.iter().any(|h| h.label == ": Pt"),
        "last-good snapshot should preserve inlay hints mid-edit: {hints:?}"
    );
}

#[test]
fn lsp_stdio_async_proof_worker_emits_progress_and_deferred_diagnostics_and_handles_cancel() {
    let (root, uri) = sample_package_root("async_proof_worker");
    let source = concat!(
        "thm[] broken(n: int): n == n + 1 = prf {\n",
        "    rfl;\n",
        "};\n",
        "fun[] main(): int = { return 0; };\n",
    );
    fs::write(root.join("src/main.fol"), source).unwrap();

    let mut input = Vec::new();
    let push_msg = |buf: &mut Vec<u8>, value: fol_json::Value| {
        let body = fol_json::to_string(&value).unwrap();
        buf.extend_from_slice(format!("Content-Length: {}\r\n\r\n{}", body.len(), body).as_bytes());
    };
    push_msg(
        &mut input,
        fol_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "capabilities": {
                    "window": { "workDoneProgress": true }
                }
            }
        }),
    );
    push_msg(
        &mut input,
        fol_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": "fol",
                    "version": 1,
                    "text": source,
                }
            }
        }),
    );
    push_msg(
        &mut input,
        fol_json::json!({
            "jsonrpc": "2.0",
            "method": "$/cancelRequest",
            "params": { "id": 77 }
        }),
    );
    push_msg(
        &mut input,
        fol_json::json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": 3, "character": 6 }
            }
        }),
    );
    push_msg(
        &mut input,
        fol_json::json!({ "jsonrpc": "2.0", "id": 78, "method": "shutdown", "params": null }),
    );
    push_msg(
        &mut input,
        fol_json::json!({
            "jsonrpc": "2.0",
            "method": "exit",
            "params": {}
        }),
    );

    let mut output = Vec::new();
    let config = EditorConfig {
        async_proofs: true,
        ..EditorConfig::default()
    };
    super::super::run_lsp_stdio_with_io(std::io::Cursor::new(input), &mut output, config).unwrap();

    let rendered = String::from_utf8(output).unwrap();
    assert!(
        rendered.contains("\"$/progress\"") && rendered.contains("\"kind\":\"begin\""),
        "expected $/progress begin notification: {rendered}"
    );
    assert!(
        rendered.contains("\"kind\":\"end\""),
        "expected $/progress end notification: {rendered}"
    );
    assert!(
        rendered.contains("V100"),
        "expected deferred proof diagnostic V100x from background worker: {rendered}"
    );
    assert!(
        rendered.contains("-32800"),
        "expected -32800 RequestCancelled response for cancelled request 77: {rendered}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_server_executes_codelens_commands_and_rejects_post_shutdown_requests() {
    let source = concat!(
        "std Geo: pro = { fun area(): int; };\n",
        "typ Box()(Geo): rec = { w: int };\n",
        "fun (Box)area(): int = { return self.w; };\n",
        "thm[] ok_law(n: int): n + 0 == n = prf { lia; };\n",
        "fun[] main(): int = { return 0; };\n",
    );
    let (root, uri, mut server) = open("execute_cmd", source);

    let goals_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(30),
            method: "workspace/executeCommand".to_string(),
            params: Some(
                fol_json::to_value(crate::LspExecuteCommandParams {
                    command: "fol.proof.goals".to_string(),
                    arguments: vec![
                        fol_json::Value::String(uri.clone()),
                        fol_json::Value::String("ok_law".to_string()),
                    ],
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    assert!(goals_resp.error.is_none());
    assert!(fol_json::to_string(&goals_resp.result.unwrap())
        .unwrap()
        .contains("ok_law"));

    let std_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(31),
            method: "workspace/executeCommand".to_string(),
            params: Some(
                fol_json::to_value(crate::LspExecuteCommandParams {
                    command: "fol.std.implementations".to_string(),
                    arguments: vec![
                        fol_json::Value::String(uri.clone()),
                        fol_json::Value::String("Geo".to_string()),
                    ],
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let impls: Vec<LspLocation> = fol_json::from_value(std_resp.result.unwrap()).unwrap();
    assert_eq!(impls.len(), 1);

    // Shutdown followed by another request returns -32600 InvalidRequest
    server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(32),
            method: "shutdown".to_string(),
            params: None,
        })
        .unwrap();
    let after_shutdown = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(33),
            method: "workspace/executeCommand".to_string(),
            params: Some(fol_json::json!({ "command": "fol.code.run", "arguments": [uri] })),
        })
        .unwrap()
        .unwrap();
    assert_eq!(after_shutdown.error.unwrap().code, -32600);

    fs::remove_dir_all(root).ok();
}

#[test]
fn lsp_smart_code_actions_auto_import_when_arms_mutability_organize_and_only_filter() {
    let (root, uri) = sample_package_root("smart_code_actions_h1");
    let src = concat!(
        "use b: loc = {\"../b\"};\n",
        "use std: pkg = {\"std\"};\n",
        "use std: pkg = {\"std\"};\n",
        "\n",
        "typ Color: ent = {\n",
        "    var Red;\n",
        "    var Green;\n",
        "    var Blue;\n",
        "};\n",
        "fun[] main(c: Color): int = {\n",
        "    var count: int = 0;\n",
        "    when(c) {\n",
        "        is(Red) { }\n",
        "    };\n",
        "    return count;\n",
        "};\n",
    );
    fs::write(root.join("src/main.fol"), src).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.clone(), src);

    // 1. Organize imports via `context.only = ["source.organizeImports"]`
    let org_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(41),
            method: "textDocument/codeAction".to_string(),
            params: Some(
                fol_json::to_value(LspCodeActionParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    range: LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 0,
                            character: 0,
                        },
                    },
                    context: LspCodeActionContext {
                        diagnostics: Vec::new(),
                        only: vec!["source.organizeImports".to_string()],
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let org_actions: Vec<crate::LspCodeAction> =
        fol_json::from_value(org_resp.result.unwrap()).unwrap();
    assert_eq!(
        org_actions.len(),
        1,
        "expected only organizeImports action: {org_actions:?}"
    );
    assert_eq!(org_actions[0].kind, "source.organizeImports");
    let org_edit = &org_actions[0].edit.changes[&uri][0].new_text;
    assert_eq!(
        org_edit,
        "use std: pkg = {\"std\"};\nuse b: loc = {\"../b\"};"
    );

    // 2. `var` -> `var[mut]` toggle on line 10
    let mut_actions = server
        .code_actions(
            &crate::EditorDocumentUri::parse(&uri).unwrap(),
            LspRange {
                start: LspPosition {
                    line: 10,
                    character: 4,
                },
                end: LspPosition {
                    line: 10,
                    character: 10,
                },
            },
            &[],
        )
        .unwrap();
    assert!(
        mut_actions.iter().any(|a| a.title.contains("var[mut]")),
        "expected var -> var[mut] action, got: {mut_actions:?}"
    );

    // 3. Exhaustive `when(c)` arm filler on line 11
    let when_actions = server
        .code_actions(
            &crate::EditorDocumentUri::parse(&uri).unwrap(),
            LspRange {
                start: LspPosition {
                    line: 11,
                    character: 4,
                },
                end: LspPosition {
                    line: 11,
                    character: 11,
                },
            },
            &[],
        )
        .unwrap();
    let fill = when_actions
        .iter()
        .find(|a| a.title.contains("when"))
        .expect("expected Fill missing when arms action");
    let inserted = &fill.edit.changes[&uri][0].new_text;
    assert!(
        inserted.contains("is (Color::Green)")
            && inserted.contains("is (Color::Blue)")
            && !inserted.contains("Red"),
        "expected only missing Color::Green/Color::Blue arms, got: {inserted}"
    );

    // 4. Auto-import quickfix for missing `std::` import
    let (root2, uri2) = sample_package_root("smart_auto_import_std");
    let missing_std = "fun[] main(): int = {\n    return std::io::echo_int(1);\n};\n";
    fs::write(root2.join("src/main.fol"), missing_std).unwrap();
    let mut server2 = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server2, uri2.clone(), missing_std);
    let diag = pubs
        .iter()
        .flat_map(|p| p.diagnostics.iter())
        .next()
        .expect("expected unresolved diagnostic for std");
    let import_actions = server2
        .code_actions(
            &crate::EditorDocumentUri::parse(&uri2).unwrap(),
            diag.range,
            &[],
        )
        .unwrap();
    assert!(
        import_actions
            .iter()
            .any(|a| a.title.contains("use std: pkg = {\"std\"};") && a.is_preferred == Some(true)),
        "expected preferred Add use std quickfix, got: {import_actions:?}"
    );

    fs::remove_dir_all(root).ok();
    fs::remove_dir_all(root2).ok();
}

#[test]
fn lsp_3_17_range_tokens_on_type_formatting_linked_editing_and_pull_diagnostics() {
    let (root, uri) = sample_package_root("lsp_3_17_features");
    let src = concat!(
        "fun[] helper(val: int): int = {\n",
        "    var total: int = val + 1;\n",
        "    return total;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "return helper(1);\n",
        "};\n",
    );
    fs::write(root.join("src/main.fol"), src).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());

    // 1. Capabilities advertise range tokens, onTypeFormatting, linkedEditingRange, diagnosticProvider
    let init = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "initialize".to_string(),
            params: Some(fol_json::json!({})),
        })
        .unwrap()
        .unwrap();
    let init_res: crate::LspInitializeResult = fol_json::from_value(init.result.unwrap()).unwrap();
    assert_eq!(
        init_res
            .capabilities
            .semantic_tokens_provider
            .as_ref()
            .and_then(|s| s.range),
        Some(true)
    );
    assert!(init_res
        .capabilities
        .document_on_type_formatting_provider
        .is_some());
    assert_eq!(
        init_res.capabilities.linked_editing_range_provider,
        Some(true)
    );
    assert!(init_res.capabilities.diagnostic_provider.is_some());

    open_document(&mut server, uri.clone(), src);

    // 2. textDocument/semanticTokens/range filters tokens to lines 1..=2
    let range_tok_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(2),
            method: "textDocument/semanticTokens/range".to_string(),
            params: Some(
                fol_json::to_value(crate::LspSemanticTokensRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    range: LspRange {
                        start: LspPosition {
                            line: 1,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 2,
                            character: 20,
                        },
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let full_tokens = server
        .semantic_tokens(&crate::EditorDocumentUri::parse(&uri).unwrap())
        .unwrap();
    let range_tokens: crate::LspSemanticTokens =
        fol_json::from_value(range_tok_resp.result.unwrap()).unwrap();
    assert!(!range_tokens.data.is_empty());
    assert!(range_tokens.data.len() < full_tokens.data.len());

    // 3. textDocument/onTypeFormatting indents unindented `return helper(1);` on `;`
    let on_type_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(3),
            method: "textDocument/onTypeFormatting".to_string(),
            params: Some(
                fol_json::to_value(crate::LspDocumentOnTypeFormattingParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line: 5,
                        character: 17,
                    },
                    ch: ";".to_string(),
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let edits: Vec<crate::LspTextEdit> =
        fol_json::from_value(on_type_resp.result.unwrap()).unwrap();
    assert!(
        !edits.is_empty(),
        "expected onTypeFormatting edit on line 5"
    );
    assert!(edits[0].new_text.contains("    return helper(1);"));

    // 4. textDocument/linkedEditingRange on local `total` returns decl + use (2 ranges)
    let linked_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(4),
            method: "textDocument/linkedEditingRange".to_string(),
            params: Some(
                fol_json::to_value(crate::LspLinkedEditingRangeParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line: 2,
                        character: 13,
                    },
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let linked: Option<crate::LspLinkedEditingRanges> =
        fol_json::from_value(linked_resp.result.unwrap()).unwrap();
    let linked = linked.expect("linked editing ranges for local binding `total`");
    assert_eq!(
        linked.ranges.len(),
        2,
        "expected decl + use ranges: {linked:?}"
    );

    // 5. textDocument/diagnostic (LSP 3.17 pull diagnostics) returns full report
    let diag_resp = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(5),
            method: "textDocument/diagnostic".to_string(),
            params: Some(
                fol_json::to_value(crate::LspDocumentDiagnosticParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    previous_result_id: None,
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let report: crate::LspDocumentDiagnosticReport =
        fol_json::from_value(diag_resp.result.unwrap()).unwrap();
    assert_eq!(report.kind, "full");
    assert!(report.items.is_empty());

    fs::remove_dir_all(root).ok();
}

#[test]
fn phase1_corruption_stoppers_and_compiler_origins() {
    let (root, uri) = sample_package_root("phase1_stoppers");
    let source = "\
typ Point: rec = {
    x: int;
};

fun (Point) get(): int = {
    fun inner(): int = {
        return 1;
    };
    if (true) {
        var inside_if: int = 2;
        return inside_if + self.x + inner();
    } else {
        var inside_else: int = 3;
        return inside_else;
    }
};

fun[] main(): int = {
    var pt: Point = { x = 1 };
    return pt.get();
};
";
    fs::write(root.join("src/main.fol"), source).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let pubs = open_document(&mut server, uri.clone(), source);
    let errors: Vec<_> = pubs
        .iter()
        .flat_map(|p| p.diagnostics.iter())
        .filter(|d| d.severity == crate::LspDiagnosticSeverity::Error)
        .collect();
    assert!(errors.is_empty(), "expected clean compile: {errors:?}");

    let pos_of = |haystack: &str, needle: &str| -> LspPosition {
        let byte_idx = haystack.find(needle).expect("needle should exist");
        let prefix = &haystack[..byte_idx];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
        let col = prefix.rsplit('\n').next().unwrap_or("").chars().count() as u32;
        LspPosition {
            line,
            character: col,
        }
    };
    let update_doc = |srv: &mut EditorLspServer, version: i32, text: &str| {
        srv.handle_notification(crate::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didChange".to_string(),
            params: Some(
                fol_json::to_value(crate::LspDidChangeTextDocumentParams {
                    text_document: crate::LspVersionedTextDocumentIdentifier {
                        uri: uri.clone(),
                        version,
                    },
                    content_changes: vec![crate::LspTextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: text.to_string(),
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap();
    };

    // Nested fun must not abort typecheck of enclosing method: hover on self.x after inner() works
    let parsed_uri = crate::EditorDocumentUri::parse(&uri).unwrap();
    let sx_pos = pos_of(source, "self.x");
    let hover = server
        .hover(&parsed_uri, sx_pos)
        .unwrap()
        .expect("hover on self after nested fun should work");
    assert!(hover.contents.contains("Point"), "hover: {hover:?}");

    // linkedEditingRange must exclude synthetic `self`
    let self_linked = server.linked_editing_ranges(&parsed_uri, sx_pos).unwrap();
    assert!(
        self_linked.is_none(),
        "synthetic self must not get linkedEditingRange: {self_linked:?}"
    );

    // Local inside `if` block appears in completion inside that block
    let if_pos = pos_of(source, "return inside_if");
    let items = server.completion(&parsed_uri, if_pos, None).unwrap();
    assert!(
        items.items.iter().any(|i| i.label == "inside_if"),
        "expected inside_if in completion: {:?}",
        items.items.iter().map(|i| &i.label).collect::<Vec<_>>()
    );

    // onTypeFormatting on `\n` computes indent without deleting leading whitespace on a blank line
    let newline_src = "fun[] main(): int = {\n    \n};\n";
    update_doc(&mut server, 2, newline_src);
    let edits = server
        .on_type_formatting(
            &parsed_uri,
            LspPosition {
                line: 1,
                character: 4,
            },
            "\n",
            crate::FormatOptions {
                tab_size: 4,
                insert_spaces: true,
            },
        )
        .unwrap();
    assert!(
        edits.is_empty() || edits.iter().all(|e| e.new_text == "    "),
        "newline onTypeFormatting must not strip indent: {edits:?}"
    );

    // linkedEditingRange refuses exported symbols
    let exported_src =
        "var[exp] shared_val: int = 1;\nfun[] main(): int = { return shared_val; };\n";
    update_doc(&mut server, 3, exported_src);
    let shared_pos = pos_of(exported_src, "shared_val");
    let linked = server
        .linked_editing_ranges(&parsed_uri, shared_pos)
        .unwrap();
    assert!(
        linked.is_none(),
        "exported symbols must not get linkedEditingRange: {linked:?}"
    );

    // Stale inlay hints after syntax error drop text_edits so edits cannot corrupt shifted lines
    update_doc(&mut server, 4, source);
    let broken = format!("\n\n{source}fun broken(");
    update_doc(&mut server, 5, &broken);
    let hints = server
        .inlay_hints(
            &parsed_uri,
            LspRange {
                start: LspPosition {
                    line: 0,
                    character: 0,
                },
                end: LspPosition {
                    line: 30,
                    character: 0,
                },
            },
        )
        .unwrap();
    assert!(
        hints.iter().all(|h| h.text_edits.is_empty()),
        "stale last_good inlay hints must not carry text_edits: {hints:?}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn phase4_hover_nav_rename_symbols_acceptance() {
    // 1. documentHighlight & linkedEditingRange work in directories containing spaces
    let base = std::env::temp_dir().join(format!("fol phase4 spaces {}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(
        base.join("build.fol"),
        "pro[] build(): non = {\n    var b = .build();\n    b.meta({ name = \"demo\", version = \"0.1.0\" });\n    var g = b.graph();\n    g.add_exe({ name = \"demo\", root = \"src/main.fol\" });\n};\n",
    )
    .unwrap();
    let source = concat!(
        "`[doc] Computes doubled value.`\n",
        "typ Point: rec = { x: int; };\n",
        "fun (Point) get(): int = { return self.x; };\n",
        "fun[] main(): int = {\n",
        "    var total: int = 1;\n",
        "    var pt: Point = { x = total };\n",
        "    return pt.get() + total;\n",
        "};\n",
    );
    let main_path = base.join("src/main.fol");
    fs::write(&main_path, source).unwrap();
    let uri = crate::EditorDocumentUri::from_file_path(main_path).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, uri.as_str().to_string(), source);

    // documentHighlight in directory with spaces
    let highlights = server
        .document_highlights(
            &uri,
            LspPosition {
                line: 4,
                character: 8,
            },
        )
        .unwrap();
    assert_eq!(
        highlights.len(),
        3,
        "documentHighlight must work in paths with spaces: {highlights:?}"
    );
    assert_eq!(highlights[0].kind, Some(3));
    assert_eq!(highlights[1].kind, Some(2));
    assert_eq!(highlights[2].kind, Some(2));

    // linkedEditingRange in directory with spaces
    let linked = server
        .linked_editing_ranges(
            &uri,
            LspPosition {
                line: 4,
                character: 8,
            },
        )
        .unwrap()
        .expect("linkedEditingRange must work in paths with spaces");
    assert_eq!(linked.ranges.len(), 3);

    // Method call hover returns call-site range (line 6), NOT declaration range (line 2)
    let call_hover = server
        .hover(
            &uri,
            LspPosition {
                line: 6,
                character: 15,
            },
        )
        .unwrap()
        .expect("hover on pt.get()");
    assert_eq!(call_hover.range.unwrap().start.line, 6);

    // documentSymbol has zero leaked `self` entries
    let doc_syms = server.document_symbols(&uri).unwrap();
    fn has_self(syms: &[crate::LspDocumentSymbol]) -> bool {
        syms.iter()
            .any(|s| s.name == "self" || has_self(&s.children))
    }
    assert!(
        !has_self(&doc_syms),
        "documentSymbol must not leak self: {doc_syms:?}"
    );

    // selectionRange strict containment invariant across positions
    let sels = server
        .selection_ranges(
            &uri,
            &[
                LspPosition {
                    line: 2,
                    character: 35,
                },
                LspPosition {
                    line: 6,
                    character: 15,
                },
            ],
        )
        .unwrap();
    for sel in &sels {
        let mut cur = sel;
        while let Some(parent) = cur.parent.as_deref() {
            let p_start = (parent.range.start.line, parent.range.start.character);
            let p_end = (parent.range.end.line, parent.range.end.character);
            let c_start = (cur.range.start.line, cur.range.start.character);
            let c_end = (cur.range.end.line, cur.range.end.character);
            assert!(
                p_start <= c_start && c_end <= p_end,
                "selectionRange containment violated: child={:?} parent={:?}",
                cur.range,
                parent.range
            );
            cur = parent;
        }
    }

    fs::remove_dir_all(base).ok();
}
