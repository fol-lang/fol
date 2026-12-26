use super::super::{
    EditorLspServer, JsonRpcId, JsonRpcRequest, LspCompletionList, LspCompletionParams,
    LspDocumentSymbolParams, LspHover, LspHoverParams, LspPosition, LspTextDocumentIdentifier,
};
use super::helpers::{open_document, sample_package_root};
use crate::EditorConfig;
use std::fs;

const SOURCE: &str = "typ Tree: rec = { value: int, below: vec[Tree], owner: opt[vec[Json]] };
typ Json: ent = { con Null; con Items: vec[Json]; con Trees: map[int, Tree]; };
typ Link(T): rec = { held: T, next: vec[Link[T]] };
fun[] count(tree: Tree, link: Link[int]): int = {
    var first: Tree = tree;
    return first.value;
};
fun[] main(): int = {
    return 0;
};
";

#[test]
fn recursive_types_answer_every_request() {
    let (root, uri) = sample_package_root("recursive_types");
    fs::write(root.join("src/main.fol"), SOURCE).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let diagnostics = open_document(&mut server, uri.clone(), SOURCE);
    let messages: Vec<_> = diagnostics
        .iter()
        .flat_map(|published| &published.diagnostics)
        .map(|diagnostic| &diagnostic.message)
        .collect();
    assert!(messages.is_empty(), "{messages:?}");

    let document = LspTextDocumentIdentifier { uri };
    let mut ask = |method: &str, params: fol_json::Value| {
        server
            .handle_request(JsonRpcRequest {
                jsonrpc: "2.0".to_string(),
                id: JsonRpcId::Number(1),
                method: format!("textDocument/{method}"),
                params: Some(params),
            })
            .unwrap()
            .unwrap()
            .result
            .unwrap()
    };
    let symbols = ask(
        "documentSymbol",
        fol_json::to_value(LspDocumentSymbolParams {
            text_document: document.clone(),
        })
        .unwrap(),
    );
    let symbols: Vec<crate::LspDocumentSymbol> = fol_json::from_value(symbols).unwrap();
    for name in ["Tree", "Json", "Link"] {
        assert!(
            symbols.iter().any(|symbol| symbol.name == name),
            "{symbols:?}"
        );
    }
    let hover = ask(
        "hover",
        fol_json::to_value(LspHoverParams {
            text_document: document.clone(),
            position: LspPosition {
                line: 5,
                character: 12,
            },
        })
        .unwrap(),
    );
    let hover: Option<LspHover> = fol_json::from_value(hover).unwrap();
    let hover = format!("{:?}", hover.expect("the variable has a hover text"));
    assert!(hover.contains("Tree"), "{hover}");
    let completion = ask(
        "completion",
        fol_json::to_value(LspCompletionParams {
            text_document: document,
            position: LspPosition {
                line: 5,
                character: 17,
            },
            context: None,
        })
        .unwrap(),
    );
    let completion: LspCompletionList = fol_json::from_value(completion).unwrap();
    assert!(
        completion.items.iter().any(|item| item.label == "below"),
        "{:?}",
        completion.items
    );
}
