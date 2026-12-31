use super::super::{
    EditorLspServer, JsonRpcId, JsonRpcRequest, LspHover, LspHoverParams, LspPosition,
    LspRenameParams, LspTextDocumentIdentifier,
};
use super::helpers::{copied_example_package_root, open_document};
use crate::EditorConfig;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// V4 C-import examples whose inline `build.fol` contracts bind cleanly and
/// whose program the compiler accepts.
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
        "whose value was already moved",
    ),
    (
        "examples/fail_v4_c_handle_duplicate",
        "is a linear resource and cannot be duplicated",
    ),
];

fn find_c_compiler() -> PathBuf {
    if let Ok(explicit) = std::env::var("FOL_INTEROP_GCC") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return fs::canonicalize(&path).unwrap_or(path);
        }
    }
    let path_var = std::env::var_os("PATH").expect("PATH should be set");
    for candidate in ["gcc", "clang"] {
        for dir in std::env::split_paths(&path_var) {
            let full = dir.join(candidate);
            if full.is_file() {
                return fs::canonicalize(&full).unwrap_or(full);
            }
        }
    }
    panic!("no gcc or clang found on PATH for LSP C-import test");
}

fn prepare_example_abi(root: &Path) {
    let build_path = root.join("build.fol");
    let build_source = fs::read_to_string(&build_path).expect("build.fol should be readable");
    let root_text = root.to_string_lossy().to_string();
    let evaluated = fol_package::evaluate_build_source(
        &fol_package::BuildEvaluationRequest {
            package_root: root_text.clone(),
            inputs: fol_package::BuildEvaluationInputs {
                working_directory: root_text,
                ..fol_package::BuildEvaluationInputs::default()
            },
            operations: Vec::new(),
        },
        &build_path,
        &build_source,
    )
    .expect("build.fol should evaluate")
    .expect("build.fol should produce a graph");

    let compiler = find_c_compiler();
    let temp_parent = root.join(".fol/tmp");
    fs::create_dir_all(&temp_parent).expect(".fol/tmp should be creatable");

    for c_import in evaluated.result.graph.c_imports() {
        let header = root.join(&c_import.header);
        let provider = root.join(&c_import.provider);
        if !provider.exists() {
            let source = header.with_extension("c");
            let object = temp_parent.join(format!("{}.o", c_import.alias));
            let cc = Command::new(&compiler)
                .args(["-c", "-std=c17"])
                .arg(&source)
                .arg("-o")
                .arg(&object)
                .status()
                .expect("C compiler should run");
            assert!(cc.success(), "compiling {} failed", source.display());
            let ar = Command::new("ar")
                .args(["rcs"])
                .arg(&provider)
                .arg(&object)
                .status()
                .expect("ar should run");
            assert!(ar.success(), "archiving {} failed", provider.display());
        }
        let manifest = fol_interop::bind_c(fol_interop::BindCRequest {
            alias: &c_import.alias,
            target: fol_types::ResolvedTarget::host().expect("host target should resolve"),
            package_root: root,
            header: &header,
            provider: &provider,
            provider_kind: c_import.provider_kind,
            overlay: c_import.overlay.as_ref(),
            compiler: &compiler,
            temporary_parent: &temp_parent,
            model: fol_abi::CapabilityModel::Memo,
            search: fol_interop::HeaderSearch::default(),
            dialect: c_import.dialect.as_deref(),
            library_paths: &[],
            provider_dependencies: &[],
        })
        .unwrap_or_else(|error| panic!("bind_c failed for '{}': {error}", c_import.alias));
        let manifest_path = fol_abi::import_manifest_path(root, &c_import.alias);
        fol_interop::write_import_manifest_atomic(&manifest_path, &manifest)
            .expect("manifest should write");
    }
}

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
                fol_json::to_value(LspHoverParams {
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
    let hover: Option<LspHover> = fol_json::from_value(response.result.unwrap()).unwrap();
    hover
        .unwrap_or_else(|| panic!("hover at {position:?} should answer"))
        .contents
}

fn open_example(example: &str) -> (fol_testkit::TempFixture, EditorLspServer, String, String) {
    let (root, uri) = copied_example_package_root(example);
    prepare_example_abi(&root);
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
        prepare_example_abi(&root);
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

#[test]
fn completion_after_c_import_qualifier_lists_routines_records_and_typedefs() {
    let (root, mut server, uri, text) = open_example("examples/v4_c_out_record");
    let edited = text.replacen("var p: gm::Point", "var p: gm::", 1);
    let offset = edited.find("var p: gm::").expect("var p: gm:: marker") + "var p: gm::".len();
    let line = edited[..offset].bytes().filter(|&b| b == b'\n').count() as u32;
    let col = edited[..offset]
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count() as u32)
        .unwrap_or(0);

    let _ = server
        .handle_notification(super::super::JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "textDocument/didChange".to_string(),
            params: Some(
                fol_json::to_value(super::super::LspDidChangeTextDocumentParams {
                    text_document: super::super::LspVersionedTextDocumentIdentifier {
                        uri: uri.clone(),
                        version: 2,
                    },
                    content_changes: vec![super::super::LspTextDocumentContentChangeEvent {
                        range: None,
                        range_length: None,
                        text: edited,
                    }],
                })
                .unwrap(),
            ),
        })
        .unwrap();

    let response = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(77),
            method: "textDocument/completion".to_string(),
            params: Some(
                fol_json::to_value(super::super::LspCompletionParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: LspPosition {
                        line,
                        character: col,
                    },
                    context: None,
                })
                .unwrap(),
            ),
        })
        .unwrap()
        .unwrap();
    let list: super::super::LspCompletionList =
        fol_json::from_value(response.result.unwrap()).unwrap();
    let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
    assert!(
        labels.contains(&"Point") && labels.contains(&"geom_point"),
        "geom:: completion should include C record & typedef, got: {labels:?}"
    );
    assert!(
        list.items.iter().any(|i| i.kind == 3),
        "geom:: completion should include C routines, got: {:?}",
        list.items
    );

    fs::remove_dir_all(root).ok();
}

#[test]
fn a_refused_rename_says_where_the_name_is_declared() {
    let (root, mut server, uri, text) = open_example("examples/v4_c_opaque_handle");
    let mut rename = |needle: &str| {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::Number(1),
            method: "textDocument/rename".to_string(),
            params: Some(
                fol_json::to_value(LspRenameParams {
                    text_document: LspTextDocumentIdentifier { uri: uri.clone() },
                    position: position_of(&text, needle, 1),
                    new_name: "renamed".to_string(),
                })
                .unwrap(),
            ),
        };
        server.handle_request(request).map(|_| ())
    };
    for (needle, name) in [
        ("widget_new(21)", "`widget_new` is declared in C, in "),
        ("Widget = wid", "`Widget` is declared in C, in "),
    ] {
        let refusal = rename(needle).unwrap_err().to_string();
        assert!(
            refusal.contains(name) && refusal.ends_with("native/widget.h"),
            "{refusal}"
        );
    }
    let refusal = rename("echo_int(marker)").unwrap_err().to_string();
    assert!(
        refusal.contains("`echo_int` is declared outside the workspace, in ")
            && refusal.ends_with("std/io/lib.fol"),
        "{refusal}"
    );
    rename("wid::widget_new(21)").expect("the alias of a C import is a name of this file");
    fs::remove_dir_all(root).ok();
}
