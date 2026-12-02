use super::super::{
    EditorLspServer, JsonRpcId, JsonRpcRequest, LspHover, LspHoverParams, LspPosition,
    LspTextDocumentIdentifier,
};
use super::helpers::{copied_example_package_root, open_document};
use crate::EditorConfig;
use std::fs;

/// V4 C-import examples whose checked manifest is in the tree and whose
/// program the compiler accepts.
const CLEAN_IMPORT_EXAMPLES: &[&str] = &[
    "examples/v4_c_aligned_state",
    "examples/v4_c_callback",
    "examples/v4_c_callback_kept",
    "examples/v4_c_callback_no_context",
    "examples/v4_c_callback_table",
    "examples/v4_c_callback_text",
    "examples/v4_c_callback_user_data",
    "examples/v4_c_handle_array",
    "examples/v4_c_handle_fields",
    "examples/v4_c_handle_lifecycle",
    "examples/v4_c_import_scalar",
    "examples/v4_c_opaque_handle",
    "examples/v4_c_out_record",
    "examples/v4_c_record_upcast",
    "examples/v4_c_string_arg",
    "examples/v4_c_written_buffer",
];

/// V4 handle misuse examples and the diagnostic the compiler gives each.
const HANDLE_MISUSE_EXAMPLES: &[(&str, &str)] = &[
    (
        "examples/fail_v4_c_handle_leak",
        "abandon the linear resource 'w'",
    ),
    ("examples/fail_v4_c_handle_double_free", "use of moved"),
    (
        "examples/fail_v4_c_handle_use_after_free",
        "cannot borrow from an owner whose value was already moved",
    ),
    (
        "examples/fail_v4_c_handle_duplicate",
        "is a linear resource and cannot be duplicated",
    ),
];

fn position_of(text: &str, needle: &str, ordinal: usize) -> LspPosition {
    let (byte_index, _) = text
        .match_indices(needle)
        .nth(ordinal - 1)
        .unwrap_or_else(|| panic!("'{needle}' #{ordinal} should occur in the example"));
    let prefix = &text[..byte_index];
    LspPosition {
        line: prefix.matches('\n').count() as u32,
        character: prefix.rsplit('\n').next().unwrap_or("").chars().count() as u32,
    }
}

fn hover(server: &mut EditorLspServer, uri: &str, position: LspPosition) -> String {
    let response = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/hover".to_string(),
            params: Some(
                serde_json::to_value(LspHoverParams {
                    text_document: LspTextDocumentIdentifier {
                        uri: uri.to_string(),
                    },
                    position,
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let hover: Option<LspHover> = serde_json::from_value(response.result.unwrap()).unwrap();
    hover
        .unwrap_or_else(|| panic!("hover at {position:?} should answer"))
        .contents
}

fn open_example(example: &str) -> (fol_testkit::TempFixture, EditorLspServer, String, String) {
    let (root, uri) = copied_example_package_root(example);
    let text = fs::read_to_string(root.join("src/main.fol")).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, uri.clone(), &text);
    let diagnostics = published
        .iter()
        .flat_map(|params| params.diagnostics.iter())
        .collect::<Vec<_>>();
    assert!(
        diagnostics.is_empty(),
        "'{example}' should open without editor diagnostics: {diagnostics:#?}"
    );
    (root, server, uri, text)
}

#[test]
fn lsp_resolves_c_imports_from_their_checked_manifests() {
    for example in CLEAN_IMPORT_EXAMPLES {
        let (root, ..) = open_example(example);
        fs::remove_dir_all(root).ok();
    }
}

#[test]
fn lsp_reports_handle_misuse_the_way_the_compiler_does() {
    for (example, expected) in HANDLE_MISUSE_EXAMPLES {
        let (root, uri) = copied_example_package_root(example);
        let text = fs::read_to_string(root.join("src/main.fol")).unwrap();
        let mut server = EditorLspServer::new(EditorConfig::default());
        let published = open_document(&mut server, uri, &text);
        let diagnostics = published
            .iter()
            .flat_map(|params| params.diagnostics.iter())
            .collect::<Vec<_>>();
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains(expected)),
            "'{example}' should publish '{expected}': {diagnostics:#?}"
        );
        fs::remove_dir_all(root).ok();
    }
}

#[test]
fn hover_on_a_foreign_handle_names_its_domain_and_destroy() {
    let (root, mut server, uri, text) = open_example("examples/v4_c_handle_lifecycle");

    let on_type = hover(
        &mut server,
        &uri,
        position_of(&text, "Widget = wid::widget_new", 1),
    );
    assert!(
        on_type.contains("foreign handle widget::Widget")
            && on_type.contains("from C import 'widget'")
            && on_type.contains("released by widget::widget_free"),
        "hover on the handle type: {on_type}"
    );

    let on_value = hover(&mut server, &uri, position_of(&text, "w);", 1));
    assert!(
        on_value.starts_with("binding w: widget::Widget")
            && on_value.contains("foreign handle widget::Widget")
            && on_value.contains("released by widget::widget_free"),
        "hover on a handle value: {on_value}"
    );

    fs::remove_dir_all(root).ok();

    let (root, mut server, uri, text) = open_example("examples/v4_c_handle_fields");
    let borrowed = hover(
        &mut server,
        &uri,
        position_of(&text, "widget_part = wg::", 1),
    );
    assert!(
        borrowed.contains("foreign handle widget::widget_part")
            && borrowed.contains("borrow-only, nothing releases it"),
        "hover on a borrow-only handle type: {borrowed}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn hover_on_a_handle_routine_names_the_pair_it_belongs_to() {
    let (root, mut server, uri, text) = open_example("examples/v4_c_handle_lifecycle");

    let destroy = hover(
        &mut server,
        &uri,
        position_of(&text, "widget_free([mov]w)", 1),
    );
    assert!(
        destroy.contains("C routine widget_free from import 'widget'")
            && destroy.contains("destroy of widget::Widget: releases the handle it consumes"),
        "hover on the destroy routine: {destroy}"
    );

    let produce = hover(&mut server, &uri, position_of(&text, "widget_new(seed)", 1));
    assert!(
        produce.contains("produces a widget::Widget")
            && produce.contains("released by widget::widget_free"),
        "hover on the producing routine: {produce}"
    );

    let borrow = hover(
        &mut server,
        &uri,
        position_of(&text, "widget_size([bor]w)", 1),
    );
    assert!(
        borrow.contains("borrows a widget::Widget"),
        "hover on the borrowing routine: {borrow}"
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn hover_on_an_imported_c_record_lists_its_fields_in_c_order() {
    let (root, mut server, uri, text) = open_example("examples/v4_c_out_record");

    let on_type = hover(&mut server, &uri, position_of(&text, "Point = { x = 0", 1));
    assert!(
        on_type.contains("C record geom::Point from import 'geom'")
            && on_type.contains("repr(C), size 16, align 8")
            && on_type.contains("x: i32 @0, y: i32 @4, tag: ptr[never] @8"),
        "hover on the record type: {on_type}"
    );

    let on_typedef = hover(&mut server, &uri, position_of(&text, "geom_point = {", 1));
    assert!(
        on_typedef.contains("C record geom::Point from import 'geom'"),
        "a typedef names the same record: {on_typedef}"
    );

    let on_value = hover(&mut server, &uri, position_of(&text, "p.x", 1));
    assert!(
        on_value.contains("C record geom::Point"),
        "hover on a record value: {on_value}"
    );

    fs::remove_dir_all(root).ok();
}
