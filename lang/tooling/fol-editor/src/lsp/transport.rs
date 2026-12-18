use super::{EditorLspServer, JsonRpcError, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
use crate::{EditorConfig, EditorError, EditorErrorKind, EditorResult};
use fol_json::ToJson;
use std::io::{BufRead, Read, Write};

const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_CONTENT_LENGTH: usize = 16 * 1024 * 1024;

pub fn run_lsp_stdio(config: EditorConfig) -> EditorResult<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    run_lsp_stdio_with_io(stdin.lock(), stdout.lock(), config)
}

pub(crate) fn run_lsp_stdio_with_io<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    config: EditorConfig,
) -> EditorResult<()> {
    let mut server = EditorLspServer::new(config);

    while let Some(payload) = read_jsonrpc_payload(&mut reader)? {
        let value: fol_json::Value = match fol_json::from_slice(&payload) {
            Ok(value) => value,
            Err(error) => {
                write_jsonrpc_error(
                    &mut writer,
                    fol_json::Value::Null,
                    -32700,
                    format!("failed to decode JSON-RPC payload: {error}"),
                )?;
                continue;
            }
        };

        if !value.is_object() {
            write_jsonrpc_error(
                &mut writer,
                fol_json::Value::Null,
                -32600,
                "invalid JSON-RPC message: expected JSON object".to_string(),
            )?;
            continue;
        }

        let raw_id = value.get("id").cloned();
        let has_request_id = matches!(raw_id.as_ref(), Some(id) if !id.is_null());

        if has_request_id {
            let request: JsonRpcRequest = match fol_json::from_value(value) {
                Ok(request) => request,
                Err(error) => {
                    let error_id = match raw_id {
                        Some(id @ (fol_json::Value::Number(_) | fol_json::Value::String(_))) => id,
                        _ => fol_json::Value::Null,
                    };
                    write_jsonrpc_error(
                        &mut writer,
                        error_id,
                        -32600,
                        format!("failed to decode JSON-RPC request: {error}"),
                    )?;
                    continue;
                }
            };
            let id = request.id.clone();
            match server.handle_request(request) {
                Ok(Some(response)) => {
                    write_jsonrpc_message(&mut writer, &response)?;
                }
                Ok(None) => {}
                Err(error) => {
                    let code = match error.kind {
                        EditorErrorKind::InvalidInput
                        | EditorErrorKind::InvalidDocumentUri
                        | EditorErrorKind::InvalidDocumentPath => -32602,
                        EditorErrorKind::DocumentNotOpen | EditorErrorKind::Internal => -32603,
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
                    write_jsonrpc_message(&mut writer, &response)?;
                }
            }
        } else {
            let notification: JsonRpcNotification = match fol_json::from_value(value) {
                Ok(notification) => notification,
                Err(_) => continue,
            };
            let should_exit = notification.method == "exit";
            let Ok(diagnostics) = server.handle_notification(notification) else {
                if should_exit {
                    break;
                }
                continue;
            };
            for diagnostics in diagnostics {
                write_jsonrpc_message(
                    &mut writer,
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
            if should_exit {
                break;
            }
        }
    }
    Ok(())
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
            "{}{}{}{}{}{}{}{}",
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
