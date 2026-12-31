use super::scheduling::{run_proof_task, Outgoing, ProofTask};
use super::{
    EditorLspServer, JsonRpcError, JsonRpcId, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    LspPublishDiagnosticsParams,
};
use crate::{EditorConfig, EditorError, EditorErrorKind, EditorResult};
use fol_json::ToJson;
use std::io::{BufRead, Read, Write};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};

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

/// The way to the client. Requests of the server get their ids here.
struct Wire<W> {
    writer: W,
    last_request: u64,
}

impl<W: Write> Wire<W> {
    fn send(&mut self, message: &impl ToJson) -> EditorResult<()> {
        write_jsonrpc_message(&mut self.writer, message)
    }

    fn send_error(&mut self, id: fol_json::Value, code: i64, message: String) -> EditorResult<()> {
        write_jsonrpc_error(&mut self.writer, id, code, message)
    }

    fn notify(&mut self, method: &str, params: fol_json::Value) -> EditorResult<()> {
        self.send(&JsonRpcNotification {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params: Some(params),
        })
    }

    fn publish(&mut self, diagnostics: LspPublishDiagnosticsParams) -> EditorResult<()> {
        let params = fol_json::to_value(diagnostics).expect("publish diagnostics should serialize");
        self.notify("textDocument/publishDiagnostics", params)
    }

    fn request(&mut self, method: &str, params: Option<fol_json::Value>) -> EditorResult<()> {
        self.last_request += 1;
        self.send(&JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: JsonRpcId::String(format!("fol-{}", self.last_request)),
            method: method.to_string(),
            params,
        })
    }

    fn progress(&mut self, token: &str, value: fol_json::Value) -> EditorResult<()> {
        let params = fol_json::json!({ "token": token, "value": value });
        self.notify("$/progress", params)
    }

    fn send_all(&mut self, outgoing: Outgoing) -> EditorResult<()> {
        for publication in outgoing.publications {
            self.publish(publication)?;
        }
        for answer in &outgoing.answers {
            self.send(answer)?;
        }
        for method in outgoing.requests {
            self.request(method, None)?;
        }
        Ok(())
    }
}

/// What the main loop and the proof worker share. Whoever holds the server
/// also sends what it learned from it before letting go, so that the client
/// never sees an older state after a newer one.
struct Shared<W> {
    server: Mutex<EditorLspServer>,
    wire: Mutex<Wire<W>>,
}

impl<W> Shared<W> {
    fn server(&self) -> MutexGuard<'_, EditorLspServer> {
        self.server
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wire(&self) -> MutexGuard<'_, Wire<W>> {
        self.wire
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

type QueuedProof = (ProofTask, Option<String>);

pub(crate) fn run_lsp_stdio_with_io<R: BufRead, W: Write + Send>(
    mut reader: R,
    writer: W,
    config: EditorConfig,
) -> EditorResult<()> {
    let shared = Shared {
        server: Mutex::new(EditorLspServer::new(config)),
        wire: Mutex::new(Wire {
            writer,
            last_request: 0,
        }),
    };
    std::thread::scope(|scope| {
        let (queue, tasks) = mpsc::channel::<QueuedProof>();
        let shared = &shared;
        let worker = scope.spawn(move || check_queued_proofs(shared, tasks));
        let result = serve(&mut reader, shared, &queue);
        drop(queue);
        shared.server().stop_proofs();
        let _ = worker.join();
        result
    })
}

/// The proof worker: takes the proofs off the main loop, one task at a time,
/// and tells the client what came out.
fn check_queued_proofs<W: Write>(shared: &Shared<W>, tasks: mpsc::Receiver<QueuedProof>) {
    let traces = Arc::clone(&shared.server().traces);
    for (task, token) in tasks {
        let run = std::panic::AssertUnwindSafe(|| run_proof_task(&task, &traces));
        let outcome = std::panic::catch_unwind(run);
        let mut server = shared.server();
        let outgoing = server.proofs_advanced(&task);
        let mut wire = shared.wire();
        // The main loop notices a client that is gone.
        let _ = wire.send_all(outgoing);
        if let Some(token) = token {
            let message = match (outcome.is_err(), task.snapshot.verified_theorems()) {
                (true, _) => "Proof verification aborted".to_string(),
                (false, Some(count)) => format!("Verified {count} theorem(s)"),
                (false, None) => "Superseded".to_string(),
            };
            let end = fol_json::json!({ "kind": "end", "message": message });
            let _ = wire.progress(&token, end);
        }
    }
}

/// The main loop: answers the client until it says `exit` or hangs up.
fn serve<R: BufRead, W: Write>(
    reader: &mut R,
    shared: &Shared<W>,
    queue: &mpsc::Sender<QueuedProof>,
) -> EditorResult<()> {
    let mut is_initialized = false;
    let mut reports_progress = false;
    let mut progress_tokens = 0u64;
    while let Some(payload) = read_jsonrpc_payload(reader)? {
        let mut server = shared.server();
        let refuse = |id: fol_json::Value, code: i64, message: String| {
            shared.wire().send_error(id, code, message)
        };
        let value: fol_json::Value = match fol_json::from_slice(&payload) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("failed to decode JSON-RPC payload: {error}");
                refuse(fol_json::Value::Null, -32700, message)?;
                continue;
            }
        };
        if !value.is_object() {
            let message = "invalid JSON-RPC message: expected JSON object".to_string();
            refuse(fol_json::Value::Null, -32600, message)?;
            continue;
        }

        let raw_id = value.get("id").cloned();
        let is_response = value.get("result").is_some() || value.get("error").is_some();
        if raw_id.is_some() && value.get("method").is_none() && is_response {
            continue;
        }
        if matches!(raw_id, Some(fol_json::Value::Null)) {
            let message = "invalid JSON-RPC request: id must not be null".to_string();
            refuse(fol_json::Value::Null, -32600, message)?;
            continue;
        }

        let mut should_exit = false;
        if let Some(raw_id) = raw_id {
            let request: JsonRpcRequest = match fol_json::from_value(value) {
                Ok(request) => request,
                Err(error) => {
                    let id = match raw_id {
                        id @ (fol_json::Value::Number(_) | fol_json::Value::String(_)) => id,
                        _ => fol_json::Value::Null,
                    };
                    let message = format!("failed to decode JSON-RPC request: {error}");
                    refuse(id, -32600, message)?;
                    continue;
                }
            };
            let is_initialize = request.method == "initialize";
            if !is_initialized && !is_initialize && request.method != "exit" {
                let message = "server not initialized";
                let response = super::scheduling::error_response(request, -32002, message);
                shared.wire().send(&response)?;
                continue;
            }
            if is_initialize {
                is_initialized = true;
                reports_progress = request
                    .params
                    .as_ref()
                    .and_then(|p| {
                        p.get("capabilities")?
                            .get("window")?
                            .get("workDoneProgress")
                    })
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            }
            let id = request.id.clone();
            let response = server.handle_request(request).unwrap_or_else(|error| {
                Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id,
                    result: None,
                    error: Some(JsonRpcError {
                        code: error_code(error.kind),
                        message: error.message,
                    }),
                })
            });
            if let Some(response) = response {
                shared.wire().send(&response)?;
            }
        } else {
            let Ok(notification) = fol_json::from_value::<JsonRpcNotification>(value) else {
                continue;
            };
            let method = notification.method.clone();
            should_exit = method == "exit";
            if !is_initialized && !should_exit {
                continue;
            }
            if should_exit && !server.session.shutdown_requested {
                let message = "the client sent `exit` without a `shutdown` request";
                return Err(EditorError::new(EditorErrorKind::InvalidInput, message));
            }
            let uri = notified_document(&notification);
            match server.handle_notification(notification) {
                Ok(publications) => {
                    let outgoing = server.route_diagnostics(uri.as_deref(), publications);
                    shared.wire().send_all(outgoing)?;
                }
                Err(error) => {
                    eprintln!(
                        "[fol-lsp] notification '{method}' failed: {}",
                        error.message
                    );
                }
            }
        }

        let answers = std::mem::take(&mut server.answers);
        let mut wire = shared.wire();
        for answer in &answers {
            wire.send(answer)?;
        }
        for task in server.take_proof_tasks() {
            let token = (reports_progress && !task.wants_goals).then(|| {
                progress_tokens += 1;
                format!("fol-proof-{progress_tokens}")
            });
            if let Some(token) = &token {
                let create = fol_json::json!({ "token": token });
                wire.request("window/workDoneProgress/create", Some(create))?;
                let title = "Verifying FOL proofs...";
                wire.progress(token, fol_json::json!({ "kind": "begin", "title": title }))?;
            }
            // The worker outlives this loop.
            let _ = queue.send((task, token));
        }
        if should_exit {
            break;
        }
    }
    Ok(())
}

fn error_code(kind: EditorErrorKind) -> i64 {
    match kind {
        EditorErrorKind::InvalidInput
        | EditorErrorKind::InvalidDocumentUri
        | EditorErrorKind::InvalidDocumentPath => -32602,
        EditorErrorKind::DocumentNotOpen | EditorErrorKind::Internal => -32603,
    }
}

fn notified_document(notification: &JsonRpcNotification) -> Option<String> {
    let document = notification.params.as_ref()?.get("textDocument")?;
    let raw = document.get("uri")?.as_str()?;
    let parsed = crate::EditorDocumentUri::parse(raw).ok()?;
    Some(parsed.as_str().to_string())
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
