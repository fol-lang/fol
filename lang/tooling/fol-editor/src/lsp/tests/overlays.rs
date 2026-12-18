use super::helpers::{open_document, sample_loc_workspace_root, sample_package_root};
use crate::lsp::{EditorLspServer, JsonRpcId, JsonRpcNotification, JsonRpcRequest};
use crate::{EditorConfig, LspPublishDiagnosticsParams};
use fol_json::{json, Value};
use std::fs;

fn notify(
    server: &mut EditorLspServer,
    method: &str,
    params: Value,
) -> Vec<LspPublishDiagnosticsParams> {
    server
        .handle_notification(JsonRpcNotification {
            jsonrpc: "2.0".into(),
            method: method.into(),
            params: Some(params),
        })
        .unwrap()
}

fn definition(server: &mut EditorLspServer, uri: &str) -> Value {
    let reply = server
        .handle_request(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: JsonRpcId::Number(1),
            method: "textDocument/definition".into(),
            params: Some(json!({
                "textDocument": {"uri": uri},
                "position": {"line": 3, "character": 20}
            })),
        })
        .unwrap()
        .unwrap();
    assert!(reply.error.is_none(), "{reply:?}");
    reply.result.unwrap()
}

fn diagnostics(publications: &[LspPublishDiagnosticsParams], uri: &str) -> Vec<String> {
    publications
        .iter()
        .find(|params| params.uri == uri)
        .unwrap_or_else(|| panic!("no publication for {uri}: {publications:?}"))
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.clone())
        .collect()
}

fn change(
    server: &mut EditorLspServer,
    uri: &str,
    version: i32,
    text: &str,
) -> Vec<LspPublishDiagnosticsParams> {
    notify(
        server,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}),
    )
}

#[test]
fn cross_package_overlay_uses_both_unsaved_buffers_and_refreshes_diagnostics() {
    let (root, consumer) = sample_loc_workspace_root("coherent_overlay");
    let provider_path = root.join("shared/lib.fol");
    let provider = format!("file://{}", provider_path.display());
    let disk_provider = fs::read_to_string(&provider_path).unwrap();
    let disk_consumer = fs::read_to_string(root.join("app/src/main.fol")).unwrap();
    let open_provider = disk_provider.replace("helper", "preview");
    let open_consumer = disk_consumer.replace("helper", "preview");
    let mut server = EditorLspServer::new(EditorConfig::default());

    open_document(&mut server, consumer.clone(), &disk_consumer);
    assert_eq!(definition(&mut server, &consumer)["uri"], provider);
    let opened = open_document(&mut server, provider.clone(), &open_provider);
    assert_eq!(diagnostics(&opened, &consumer), ["R1003"]);
    assert_eq!(definition(&mut server, &consumer), Value::Null);

    let matched = change(&mut server, &consumer, 2, &open_consumer);
    assert!(diagnostics(&matched, &consumer).is_empty());
    let preview = definition(&mut server, &consumer);
    assert_eq!(preview["uri"], provider);
    assert_eq!(preview["range"]["start"]["line"], 0);

    let missing = change(&mut server, &provider, 2, &disk_provider);
    assert_eq!(diagnostics(&missing, &consumer), ["R1003"]);
    assert_eq!(definition(&mut server, &consumer), Value::Null);
    let restored = change(&mut server, &provider, 3, &open_provider);
    assert!(diagnostics(&restored, &consumer).is_empty());
    assert_eq!(definition(&mut server, &consumer), preview);
    assert_eq!(fs::read_to_string(&provider_path).unwrap(), disk_provider);
    assert_eq!(
        fs::read_to_string(root.join("app/src/main.fol")).unwrap(),
        disk_consumer
    );

    let closed = notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":provider}}),
    );
    assert_eq!(diagnostics(&closed, &consumer), ["R1003"]);
    assert_eq!(definition(&mut server, &consumer), Value::Null);
}

#[test]
fn watched_or_saved_dependency_changes_do_not_replace_an_open_buffer() {
    let (root, consumer) = sample_loc_workspace_root("watched_dependency");
    let provider_path = root.join("shared/lib.fol");
    let provider = format!("file://{}", provider_path.display());
    let disk = fs::read_to_string(&provider_path).unwrap();
    let absent = disk.replace("helper", "other_fn");
    let consumer_text = fs::read_to_string(root.join("app/src/main.fol")).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, consumer.clone(), &consumer_text);
    let original = definition(&mut server, &consumer);
    assert_eq!(original["uri"], provider);

    fs::write(&provider_path, &absent).unwrap();
    let watched = |server: &mut EditorLspServer| {
        notify(
            server,
            "workspace/didChangeWatchedFiles",
            json!({"changes":[{"uri":provider,"type":2}]}),
        )
    };
    let vanished = watched(&mut server);
    assert_eq!(diagnostics(&vanished, &consumer), ["R1003"]);
    assert_eq!(definition(&mut server, &consumer), Value::Null);

    let reopened = open_document(&mut server, provider.clone(), &disk);
    assert!(diagnostics(&reopened, &consumer).is_empty());
    assert_eq!(definition(&mut server, &consumer), original);

    fs::write(
        &provider_path,
        format!("// different disk coordinates\n{absent}"),
    )
    .unwrap();
    assert!(diagnostics(&watched(&mut server), &consumer).is_empty());
    assert_eq!(definition(&mut server, &consumer), original);

    fs::write(&provider_path, &disk).unwrap();
    let saved = notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument":{"uri":provider}}),
    );
    assert!(diagnostics(&saved, &consumer).is_empty());
    assert_eq!(definition(&mut server, &consumer), original);
}

#[test]
fn closing_a_diagnostic_owner_keeps_live_diagnostics_for_a_neighbor() {
    let (root, main) = sample_package_root("diagnostic_owner_transfer");
    let extra_path = root.join("src/extra.fol");
    let extra = format!("file://{}", extra_path.display());
    let invalid = "fun[] extra(): int = {\n    return absent;\n};\n";
    fs::write(&extra_path, invalid).unwrap();
    let original = fs::read_to_string(root.join("src/main.fol")).unwrap();
    let edited = original.replace("return 0;", "return 6;");
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, main.clone(), &original);
    open_document(&mut server, extra.clone(), invalid);
    let changed = change(&mut server, &main, 2, &edited);
    assert_eq!(diagnostics(&changed, &extra), ["R1003"]);
    fs::write(root.join("src/main.fol"), edited).unwrap();
    let closed = notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":main}}),
    );
    assert_eq!(diagnostics(&closed, &extra), ["R1003"]);
}

#[test]
fn failed_incremental_notification_does_not_apply_earlier_changes() {
    let (root, consumer) = sample_loc_workspace_root("atomic_overlay_notification");
    let text = fs::read_to_string(root.join("app/src/main.fol")).unwrap();
    let mut server = EditorLspServer::new(EditorConfig::default());
    open_document(&mut server, consumer.clone(), &text);
    let original = definition(&mut server, &consumer);
    assert!(original.is_object());
    let error = server.handle_notification(JsonRpcNotification {
        jsonrpc: "2.0".into(),
        method: "textDocument/didChange".into(),
        params: Some(json!({
            "textDocument":{"uri":consumer,"version":2},
            "contentChanges":[
                {"text":text.replace("helper", "nonexistent")},
                {"text":"bad", "range":{"start":{"line":1000,"character":0},"end":{"line":1000,"character":0}}}
            ]
        })),
    }).unwrap_err();
    assert!(error.message.contains("invalid incremental change start"));
    let uri = crate::EditorDocumentUri::parse(&consumer).unwrap();
    let still_open = server.session.documents.get(&uri).unwrap();
    assert_eq!(still_open.version, 1);
    assert_eq!(still_open.text, text);
    assert_eq!(definition(&mut server, &consumer), original);
}

#[test]
fn unsaved_new_file_not_on_disk_publishes_diagnostics() {
    let (root, _main_uri) = sample_package_root("unsaved_new_file");
    let new_file = root.join("src/new_file.fol");
    assert!(!new_file.exists());
    let new_uri = format!("file://{}", new_file.display());
    let broken_new = "fun[] broken(): int = {\n    return \"not_an_int\";\n};\n";

    let mut server = EditorLspServer::new(EditorConfig::default());
    let published = open_document(&mut server, new_uri.clone(), broken_new);
    let codes = diagnostics(&published, &new_uri);
    assert!(
        !codes.is_empty(),
        "unsaved new file with type error should publish diagnostics: {published:?}"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn build_fol_did_change_remaps_model_without_save() {
    let (root, main_uri) = sample_package_root("build_did_change_remap");
    let core_build = concat!(
        "pro[] build(): non = {\n",
        "    var build = .build();\n",
        "    build.meta({ name = \"sample\", version = \"0.1.0\" });\n",
        "    var graph = build.graph();\n",
        "    graph.add_exe({ name = \"sample\", root = \"src/main.fol\", fol_model = \"core\" });\n",
        "    return;\n",
        "};\n",
    );
    let memo_build = core_build.replace("fol_model = \"core\"", "fol_model = \"memo\"");
    fs::write(root.join("build.fol"), core_build).unwrap();

    let main_source = concat!(
        "typ Node: rec = {\n",
        "    var value: int;\n",
        "};\n",
        "fun[] main(): int = {\n",
        "    @var owner: Node = { value = 1 };\n",
        "    return owner.value;\n",
        "};\n",
    );
    fs::write(root.join("src/main.fol"), main_source).unwrap();
    let build_uri = format!("file://{}", root.join("build.fol").display());

    let mut server = EditorLspServer::new(EditorConfig::default());
    let initial = open_document(&mut server, main_uri.clone(), main_source);
    assert!(
        !diagnostics(&initial, &main_uri).is_empty(),
        "core model should reject @var allocation: {initial:?}"
    );

    open_document(&mut server, build_uri.clone(), core_build);
    let after_change = change(&mut server, &build_uri, 2, &memo_build);
    assert!(
        diagnostics(&after_change, &main_uri).is_empty(),
        "switching build.fol to memo via didChange without save should clear core error: {after_change:?}"
    );
    fs::remove_dir_all(root).ok();
}
