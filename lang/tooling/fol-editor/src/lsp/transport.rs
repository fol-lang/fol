use super::{
    BackgroundProofJob, EditorLspServer, JsonRpcError, JsonRpcNotification, JsonRpcRequest,
    JsonRpcResponse, LspPublishDiagnosticsParams,
};
use crate::{
    dedup_lsp_diagnostics, diagnostic_to_lsp, EditorConfig, EditorError, EditorErrorKind,
    EditorResult,
};
use fol_diagnostics::ToDiagnostic;
use fol_json::ToJson;
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};

const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_CONTENT_LENGTH: usize = 16 * 1024 * 1024;

pub fn run_lsp_stdio(mut config: EditorConfig) -> EditorResult<()> {
    if std::env::var_os("FOL_SYNC_PROOFS").is_none() {
        config.async_proofs = true;
    }
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    run_lsp_stdio_with_io(stdin.lock(), stdout, config)
}

fn write_locked_message<W: Write>(writer: &Mutex<W>, message: &impl ToJson) -> EditorResult<()> {
    let mut guard = writer.lock().map_err(|_| {
        EditorError::new(
            EditorErrorKind::Internal,
            "LSP output lock poisoned".to_string(),
        )
    })?;
    write_jsonrpc_message(&mut *guard, message)
}

fn write_locked_error<W: Write>(
    writer: &Mutex<W>,
    id: fol_json::Value,
    code: i64,
    message: String,
) -> EditorResult<()> {
    let mut guard = writer.lock().map_err(|_| {
        EditorError::new(
            EditorErrorKind::Internal,
            "LSP output lock poisoned".to_string(),
        )
    })?;
    write_jsonrpc_error(&mut *guard, id, code, message)
}

fn emit_progress<W: Write>(
    writer: &Mutex<W>,
    token: &str,
    value: fol_json::Value,
) -> EditorResult<()> {
    write_locked_message(
        writer,
        &JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: "$/progress".to_string(),
            params: Some(fol_json::json!({
                "token": token,
                "value": value,
            })),
        },
    )
}

pub(crate) fn run_lsp_stdio_with_io<R: BufRead, W: Write + Send>(
    mut reader: R,
    writer: W,
    config: EditorConfig,
) -> EditorResult<()> {
    let async_proofs = config.async_proofs;
    let mut server = EditorLspServer::new(config);
    let shared_writer = Mutex::new(writer);
    let uri_gens: Mutex<std::collections::BTreeMap<String, u64>> =
        Mutex::new(std::collections::BTreeMap::new());
    let completed_proof_diags: Mutex<
        std::collections::BTreeMap<String, (i32, Vec<crate::LspDiagnostic>)>,
    > = Mutex::new(std::collections::BTreeMap::new());
    let next_token_id = AtomicU64::new(0);
    let next_server_req_id = AtomicU64::new(1);
    let mut client_supports_progress = false;
    let mut server_initialized = false;

    let bump_uri_gen = |gens: &Mutex<std::collections::BTreeMap<String, u64>>, uri: &str| -> u64 {
        let mut map = gens.lock().expect("uri gen lock");
        let entry = map.entry(uri.to_string()).or_insert(0);
        *entry += 1;
        *entry
    };
    let bump_all_gens = |gens: &Mutex<std::collections::BTreeMap<String, u64>>| {
        let mut map = gens.lock().expect("uri gen lock");
        for value in map.values_mut() {
            *value += 1;
        }
    };
    let is_current_gen =
        |gens: &Mutex<std::collections::BTreeMap<String, u64>>, uri: &str, gen: u64| -> bool {
            gens.lock()
                .ok()
                .and_then(|map| map.get(uri).copied())
                .is_some_and(|current| current == gen)
        };

    std::thread::scope(|scope| {
        let (proof_tx, worker_handle) = if async_proofs {
            let (tx, rx) = mpsc::channel::<(u64, Option<String>, BackgroundProofJob)>();
            let writer_ref = &shared_writer;
            let gens_ref = &uri_gens;
            let completed_ref = &completed_proof_diags;
            let handle = scope.spawn(move || {
                while let Ok((gen, progress_token, job)) = rx.recv() {
                    if !is_current_gen(gens_ref, &job.uri, gen) {
                        if let Some(token) = progress_token.as_deref() {
                            let _ = emit_progress(
                                writer_ref,
                                token,
                                fol_json::json!({
                                    "kind": "end",
                                    "message": "Superseded",
                                }),
                            );
                        }
                        continue;
                    }
                    let proof_input = job.proof_input;
                    let typed_workspace = job.typed_workspace;
                    let cache_path = job.cache_path;
                    let proof_result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            job.proof_outcome.get_or_init(|| {
                                let lowered = typed_workspace.and_then(|typed| {
                                    fol_lower::Lowerer::new().lower_typed_workspace(typed).ok()
                                });
                                let opts = fol_proof::front::ProofOptions {
                                    cache_path,
                                    record_trace: true,
                                    ..fol_proof::front::ProofOptions::default()
                                };
                                fol_proof::front::check(&proof_input, lowered.as_ref(), &opts)
                            })
                        }));
                    let outcome = match proof_result {
                        Ok(outcome) => outcome,
                        Err(_) => {
                            if let Some(token) = progress_token.as_deref() {
                                let _ = emit_progress(
                                    writer_ref,
                                    token,
                                    fol_json::json!({
                                        "kind": "end",
                                        "message": "Proof verification aborted",
                                    }),
                                );
                            }
                            continue;
                        }
                    };
                    let theorem_count = outcome.theorems().count();
                    let mut merged = job.base_diagnostics;
                    for pd in &outcome.diagnostics {
                        if pd.file == job.analyzed_path || pd.file == job.source_path {
                            let mut lsp_diag = diagnostic_to_lsp(&pd.to_diagnostic());
                            if let Some(range) = crate::positions::scalar_range_to_utf16(
                                &job.document_text,
                                lsp_diag.range,
                            ) {
                                lsp_diag.range = range;
                            }
                            for rel in &mut lsp_diag.related_information {
                                if rel.location.uri == job.uri {
                                    if let Some(range) = crate::positions::scalar_range_to_utf16(
                                        &job.document_text,
                                        rel.location.range,
                                    ) {
                                        rel.location.range = range;
                                    }
                                }
                            }
                            merged.push(lsp_diag);
                        }
                    }
                    for mut warn in super::proofs::admit_warning_diagnostics(
                        &proof_input,
                        outcome,
                        &job.analyzed_path,
                        &job.source_path,
                    ) {
                        if let Some(range) =
                            crate::positions::scalar_range_to_utf16(&job.document_text, warn.range)
                        {
                            warn.range = range;
                        }
                        merged.push(warn);
                    }
                    let deduped = dedup_lsp_diagnostics(merged);
                    if let Ok(mut guard) = writer_ref.lock() {
                        if is_current_gen(gens_ref, &job.uri, gen) {
                            if let Ok(mut slot) = completed_ref.lock() {
                                slot.insert(
                                    job.uri.clone(),
                                    (job.document_version, deduped.clone()),
                                );
                            }
                            let params = LspPublishDiagnosticsParams {
                                uri: job.uri,
                                diagnostics: deduped,
                            };
                            if let Ok(val) = fol_json::to_value(params) {
                                let _ = write_jsonrpc_message(
                                    &mut *guard,
                                    &JsonRpcNotification {
                                        jsonrpc: "2.0".to_string(),
                                        method: "textDocument/publishDiagnostics".to_string(),
                                        params: Some(val),
                                    },
                                );
                            }
                        }
                    }
                    if let Some(token) = progress_token.as_deref() {
                        let _ = emit_progress(
                            writer_ref,
                            token,
                            fol_json::json!({
                                "kind": "end",
                                "message": format!("Verified {theorem_count} theorem(s)"),
                            }),
                        );
                    }
                }
            });
            (Some(tx), Some(handle))
        } else {
            (None, None)
        };

        let loop_result = (|| -> EditorResult<()> {
            while let Some(payload) = read_jsonrpc_payload(&mut reader)? {
                if let Ok(mut pending) = completed_proof_diags.lock() {
                    for (uri, (version, diags)) in std::mem::take(&mut *pending) {
                        server.apply_async_proof_diagnostics(&uri, version, diags);
                    }
                }

                let value: fol_json::Value = match fol_json::from_slice(&payload) {
                    Ok(value) => value,
                    Err(error) => {
                        write_locked_error(
                            &shared_writer,
                            fol_json::Value::Null,
                            -32700,
                            format!("failed to decode JSON-RPC payload: {error}"),
                        )?;
                        continue;
                    }
                };

                if !value.is_object() {
                    write_locked_error(
                        &shared_writer,
                        fol_json::Value::Null,
                        -32600,
                        "invalid JSON-RPC message: expected JSON object".to_string(),
                    )?;
                    continue;
                }

                let raw_id = value.get("id").cloned();
                let has_method = value.get("method").is_some();
                let is_response = value.get("result").is_some() || value.get("error").is_some();

                if raw_id.is_some() && !has_method && is_response {
                    continue;
                }

                if matches!(raw_id.as_ref(), Some(fol_json::Value::Null)) {
                    write_locked_error(
                        &shared_writer,
                        fol_json::Value::Null,
                        -32600,
                        "invalid JSON-RPC request: id must not be null".to_string(),
                    )?;
                    continue;
                }

                let has_request_id = matches!(raw_id.as_ref(), Some(id) if !id.is_null());

                if has_request_id {
                    let request: JsonRpcRequest = match fol_json::from_value(value) {
                        Ok(request) => request,
                        Err(error) => {
                            let error_id = match raw_id {
                                Some(
                                    id @ (fol_json::Value::Number(_) | fol_json::Value::String(_)),
                                ) => id,
                                _ => fol_json::Value::Null,
                            };
                            write_locked_error(
                                &shared_writer,
                                error_id,
                                -32600,
                                format!("failed to decode JSON-RPC request: {error}"),
                            )?;
                            continue;
                        }
                    };
                    if !server_initialized
                        && request.method != "initialize"
                        && request.method != "exit"
                    {
                        write_locked_message(
                            &shared_writer,
                            &JsonRpcResponse {
                                jsonrpc: "2.0".to_string(),
                                id: request.id,
                                result: None,
                                error: Some(JsonRpcError {
                                    code: -32002,
                                    message: "server not initialized".to_string(),
                                }),
                            },
                        )?;
                        continue;
                    }
                    if request.method == "initialize" {
                        server_initialized = true;
                        client_supports_progress = request
                            .params
                            .as_ref()
                            .and_then(|p| p.get("capabilities"))
                            .and_then(|c| c.get("window"))
                            .and_then(|w| w.get("workDoneProgress"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                    }
                    let id = request.id.clone();
                    match server.handle_request(request) {
                        Ok(Some(response)) => {
                            write_locked_message(&shared_writer, &response)?;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let code = match error.kind {
                                EditorErrorKind::InvalidInput
                                | EditorErrorKind::InvalidDocumentUri
                                | EditorErrorKind::InvalidDocumentPath => -32602,
                                EditorErrorKind::DocumentNotOpen | EditorErrorKind::Internal => {
                                    -32603
                                }
                            };
                            let response = JsonRpcResponse {
                                jsonrpc: "2.0".to_string(),
                                id,
                                result: None,
                                error: Some(JsonRpcError {
                                    code,
                                    message: error.message,
                                }),
                            };
                            write_locked_message(&shared_writer, &response)?;
                        }
                    }
                } else {
                    let notification: JsonRpcNotification = match fol_json::from_value(value) {
                        Ok(notification) => notification,
                        Err(_) => continue,
                    };
                    let method = notification.method.clone();
                    let should_exit = method == "exit";
                    if !server_initialized && !should_exit {
                        continue;
                    }
                    let shut_down = server.session.shutdown_requested;
                    let notif_uri = notification
                        .params
                        .as_ref()
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|td| td.get("uri"))
                        .and_then(|u| u.as_str())
                        .map(|raw| {
                            crate::EditorDocumentUri::parse(raw)
                                .map(|parsed| parsed.as_str().to_string())
                                .unwrap_or_else(|_| raw.to_string())
                        });

                    if matches!(
                        method.as_str(),
                        "textDocument/didChange"
                            | "textDocument/didClose"
                            | "workspace/didChangeWatchedFiles"
                    ) {
                        bump_all_gens(&uri_gens);
                    }

                    let diagnostics = match server.handle_notification(notification) {
                        Ok(diagnostics) => diagnostics,
                        Err(error) => {
                            eprintln!(
                                "[fol-lsp] notification '{method}' failed: {}",
                                error.message
                            );
                            if should_exit {
                                break;
                            }
                            continue;
                        }
                    };
                    for diagnostics in diagnostics {
                        write_locked_message(
                            &shared_writer,
                            &JsonRpcNotification {
                                jsonrpc: "2.0".to_string(),
                                method: "textDocument/publishDiagnostics".to_string(),
                                params: Some(
                                    fol_json::to_value(diagnostics)
                                        .expect("publish diagnostics should serialize"),
                                ),
                            },
                        )?;
                    }
                    if matches!(
                        method.as_str(),
                        "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didSave"
                    ) {
                        if let (Some(tx), Some(uri)) = (proof_tx.as_ref(), notif_uri.as_deref()) {
                            let gen = bump_uri_gen(&uri_gens, uri);
                            if let Some(job) = server.pending_proof_job(uri) {
                                let token = if client_supports_progress {
                                    let tok_id = next_token_id.fetch_add(1, Ordering::Relaxed) + 1;
                                    let tok = format!("fol-proof-{tok_id}");
                                    let req_id = next_server_req_id.fetch_add(1, Ordering::Relaxed);
                                    let _ = write_locked_message(
                                        &shared_writer,
                                        &JsonRpcRequest {
                                            jsonrpc: "2.0".to_string(),
                                            id: super::JsonRpcId::String(format!(
                                                "fol-progress-create-{req_id}"
                                            )),
                                            method: "window/workDoneProgress/create".to_string(),
                                            params: Some(fol_json::json!({
                                                "token": tok,
                                            })),
                                        },
                                    );
                                    let _ = emit_progress(
                                        &shared_writer,
                                        &tok,
                                        fol_json::json!({
                                            "kind": "begin",
                                            "title": "Verifying FOL proofs...",
                                        }),
                                    );
                                    Some(tok)
                                } else {
                                    None
                                };
                                if let Err(mpsc::SendError((_, failed_token, _))) =
                                    tx.send((gen, token, job))
                                {
                                    if let Some(tok) = failed_token.as_deref() {
                                        let _ = emit_progress(
                                            &shared_writer,
                                            tok,
                                            fol_json::json!({
                                                "kind": "end",
                                                "message": "Proof worker unavailable",
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if should_exit {
                        if !shut_down {
                            return Err(EditorError::new(
                                EditorErrorKind::InvalidInput,
                                "the client sent `exit` without a `shutdown` request",
                            ));
                        }
                        break;
                    }
                }
            }
            Ok(())
        })();

        drop(proof_tx);
        if let Some(handle) = worker_handle {
            let _ = handle.join();
        }
        loop_result
    })
}

pub(crate) fn read_jsonrpc_payload(reader: &mut impl BufRead) -> EditorResult<Option<Vec<u8>>> {
    let mut content_length = None;
    let mut raw_line = Vec::new();

    loop {
        raw_line.clear();
        let read = reader
            .by_ref()
            .take((MAX_HEADER_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut raw_line)
            .map_err(|error| {
                EditorError::new(
                    EditorErrorKind::Internal,
                    format!("failed to read LSP header line: {error}"),
                )
            })?;
        if read == 0 {
            return Ok(None);
        }
        if raw_line.len() > MAX_HEADER_LINE_BYTES {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                format!("LSP header line exceeds maximum {MAX_HEADER_LINE_BYTES} bytes"),
            ));
        }
        let line = std::str::from_utf8(&raw_line).map_err(|error| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                format!("invalid UTF-8 in LSP header line: {error}"),
            )
        })?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let length = value.trim().parse::<usize>().map_err(|error| {
                    EditorError::new(
                        EditorErrorKind::InvalidInput,
                        format!("invalid Content-Length header: {error}"),
                    )
                })?;
                if length > MAX_CONTENT_LENGTH {
                    return Err(EditorError::new(
                        EditorErrorKind::InvalidInput,
                        format!(
                            "Content-Length {length} exceeds maximum {MAX_CONTENT_LENGTH} bytes"
                        ),
                    ));
                }
                content_length = Some(length);
            }
        }
    }

    let content_length = content_length.ok_or_else(|| {
        EditorError::new(
            EditorErrorKind::InvalidInput,
            "missing Content-Length header in LSP message",
        )
    })?;
    if content_length > MAX_CONTENT_LENGTH {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            format!("Content-Length {content_length} exceeds maximum {MAX_CONTENT_LENGTH} bytes"),
        ));
    }

    let mut payload = vec![0; content_length];
    reader.read_exact(&mut payload).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("failed to read LSP payload: {error}"),
        )
    })?;
    Ok(Some(payload))
}

fn write_jsonrpc_error(
    writer: &mut impl Write,
    id: fol_json::Value,
    code: i64,
    message: String,
) -> EditorResult<()> {
    let response = fol_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        },
    });
    write_jsonrpc_message(writer, &response)
}

pub(crate) fn write_jsonrpc_message(
    writer: &mut impl Write,
    value: &impl ToJson,
) -> EditorResult<()> {
    let body = fol_json::to_vec(value).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("failed to encode JSON-RPC payload: {error}"),
        )
    })?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len()).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("failed to write LSP header: {error}"),
        )
    })?;
    writer.write_all(&body).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("failed to write LSP payload: {error}"),
        )
    })?;
    writer.flush().map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("failed to flush LSP payload: {error}"),
        )
    })?;
    Ok(())
}

pub(crate) fn from_params<T: fol_json::FromJson>(
    params: Option<fol_json::Value>,
) -> EditorResult<T> {
    fol_json::from_value(params.unwrap_or(fol_json::Value::Null)).map_err(|error| {
        EditorError::new(
            EditorErrorKind::InvalidInput,
            format!("invalid LSP params: {error}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{
        read_jsonrpc_payload, run_lsp_stdio_with_io, MAX_CONTENT_LENGTH, MAX_HEADER_LINE_BYTES,
    };
    use crate::{EditorConfig, EditorErrorKind};
    use std::io::Cursor;

    fn frame(body: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
    }

    #[test]
    fn read_jsonrpc_payload_rejects_oversized_content_length_and_header_line() {
        let huge_length = format!("Content-Length: {}\r\n\r\n", MAX_CONTENT_LENGTH + 1);
        let err = read_jsonrpc_payload(&mut Cursor::new(huge_length.into_bytes())).unwrap_err();
        assert_eq!(err.kind, EditorErrorKind::InvalidInput);
        assert!(err.message.contains("exceeds maximum"));

        let long_header = format!("X-Pad: {}\r\n\r\n", "a".repeat(MAX_HEADER_LINE_BYTES + 16));
        let err = read_jsonrpc_payload(&mut Cursor::new(long_header.into_bytes())).unwrap_err();
        assert_eq!(err.kind, EditorErrorKind::InvalidInput);
        assert!(err.message.contains("header line exceeds maximum"));
    }

    #[test]
    fn read_jsonrpc_payload_accepts_case_insensitive_content_length() {
        let body = "{\"jsonrpc\":\"2.0\",\"method\":\"exit\"}";
        let raw = format!("content-length: {}\r\n\r\n{}", body.len(), body);
        let payload = read_jsonrpc_payload(&mut Cursor::new(raw.into_bytes()))
            .unwrap()
            .expect("payload should decode");
        assert_eq!(payload, body.as_bytes());
    }

    #[test]
    fn lsp_stdio_loop_recovers_from_errors_and_waits_for_exit_after_shutdown() {
        let initialize = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}";
        let bad_json = "{not valid json";
        let bad_request = "{\"jsonrpc\":\"2.0\",\"id\":10}";
        let null_id_notification = "{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"$/unknown\"}";
        let invalid_params =
            "{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"textDocument/hover\",\"params\":{}}";
        let unknown_notification = "{\"jsonrpc\":\"2.0\",\"method\":\"custom/ping\",\"params\":{}}";
        let shutdown = "{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"shutdown\",\"params\":null}";
        let post_shutdown_req =
            "{\"jsonrpc\":\"2.0\",\"id\":13,\"method\":\"initialize\",\"params\":{}}";
        let exit = "{\"jsonrpc\":\"2.0\",\"method\":\"exit\",\"params\":null}";

        let input = format!(
            "{}{}{}{}{}{}{}{}{}",
            frame(initialize),
            frame(bad_json),
            frame(bad_request),
            frame(null_id_notification),
            frame(invalid_params),
            frame(unknown_notification),
            frame(shutdown),
            frame(post_shutdown_req),
            frame(exit),
        );

        let mut output = Vec::new();
        run_lsp_stdio_with_io(
            Cursor::new(input.into_bytes()),
            &mut output,
            EditorConfig::default(),
        )
        .unwrap();

        let rendered = String::from_utf8(output).unwrap();
        assert!(rendered.contains("-32700"));
        assert!(rendered.contains("-32600"));
        assert!(rendered.contains("-32602"));
        assert!(rendered.contains("\"id\":12"));
        assert!(rendered.contains("\"id\":13"));
    }
}
