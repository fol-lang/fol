pub(crate) mod analysis;
mod arms;
mod asm;
mod asm_data;
mod clauses;
pub(crate) mod completion_helpers;
mod drift;
mod foreign;
mod library;
mod names;
mod outline;
mod proof_flow;
mod proofs;
mod rename;
mod scheduling;
pub(crate) mod semantic;
mod tokens;
mod transport;
mod types;

pub use transport::run_lsp_stdio;
#[cfg(test)]
pub(crate) use transport::run_lsp_stdio_with_io;
pub use types::{
    EditorCompletionItem, JsonRpcError, JsonRpcId, JsonRpcNotification, JsonRpcRequest,
    JsonRpcResponse, LspCallHierarchyIncomingCall, LspCallHierarchyIncomingCallsParams,
    LspCallHierarchyItem, LspCallHierarchyOutgoingCall, LspCallHierarchyOutgoingCallsParams,
    LspCodeAction, LspCodeActionContext, LspCodeActionParams, LspCodeLens, LspCodeLensOptions,
    LspCodeLensParams, LspCommand, LspCompletionContext, LspCompletionItem, LspCompletionList,
    LspCompletionOptions, LspCompletionParams, LspDefinitionParams, LspDiagnosticOptions,
    LspDidChangeTextDocumentParams, LspDidCloseTextDocumentParams, LspDidOpenTextDocumentParams,
    LspDocumentDiagnosticParams, LspDocumentDiagnosticReport, LspDocumentFormattingParams,
    LspDocumentHighlight, LspDocumentLink, LspDocumentLinkOptions, LspDocumentLinkParams,
    LspDocumentOnTypeFormattingOptions, LspDocumentOnTypeFormattingParams,
    LspDocumentRangeFormattingParams, LspDocumentSymbol, LspDocumentSymbolParams,
    LspExecuteCommandOptions, LspExecuteCommandParams, LspExperimentalCapabilities,
    LspFoldingRange, LspFoldingRangeParams, LspFormattingOptions, LspHover, LspHoverParams,
    LspInitializeParams, LspInitializeResult, LspInlayHint, LspInlayHintParams,
    LspLinkedEditingRangeParams, LspLinkedEditingRanges, LspParameterInformation,
    LspPrepareRenameResult, LspProofGoal, LspProofGoals, LspProofGoalsParams, LspProofHypothesis,
    LspPublishDiagnosticsParams, LspReferenceContext, LspReferenceParams, LspRenameOptions,
    LspRenameParams, LspSelectionRange, LspSelectionRangeParams, LspSemanticTokens,
    LspSemanticTokensLegend, LspSemanticTokensOptions, LspSemanticTokensParams,
    LspSemanticTokensRangeParams, LspServerCapabilities, LspServerInfo, LspSignatureHelp,
    LspSignatureHelpOptions, LspSignatureHelpParams, LspSignatureInformation,
    LspTextDocumentContentChangeEvent, LspTextDocumentIdentifier, LspTextDocumentItem,
    LspTextDocumentSyncOptions, LspTextEdit, LspTypeHierarchyItem, LspTypeHierarchyItemParams,
    LspVersionedTextDocumentIdentifier, LspWorkspaceEdit, LspWorkspaceSymbol,
    LspWorkspaceSymbolParams,
};

use crate::{
    dedup_lsp_diagnostics, formatting_edit_with_options, range_formatting_edits, EditorConfig,
    EditorDocument, EditorDocumentUri, EditorError, EditorErrorKind, EditorResult, EditorSession,
    EditorWorkspaceMapping, EditorWorkspaceRoots, FormatOptions, LspLocation, LspPosition,
    LspRange,
};

fn editor_completion_to_lsp(item: EditorCompletionItem) -> LspCompletionItem {
    let insert_text_format = (item.kind == 15 && item.insert_text.is_some()).then_some(2);
    let filter_text = (item.kind == 15 && item.label.contains(' ')).then(|| {
        item.label
            .split_whitespace()
            .next()
            .unwrap_or(&item.label)
            .to_string()
    });
    let bucket = match item.kind {
        6 => "0",
        5 | 2 | 20 => "1",
        3 | 12 | 22 | 8 | 21 => "2",
        9 => "3",
        14 | 15 => "4",
        _ => "3",
    };
    let sort_text = Some(format!("{bucket}_{}", item.label));
    LspCompletionItem {
        label: item.label,
        kind: item.kind,
        detail: item.detail,
        documentation: None,
        sort_text,
        filter_text,
        insert_text: item.insert_text,
        insert_text_format,
        additional_text_edits: Vec::new(),
    }
}

fn request_id_key(id: &JsonRpcId) -> String {
    match id {
        JsonRpcId::Number(n) => format!("n:{n}"),
        JsonRpcId::String(s) => format!("s:{s}"),
    }
}

fn serialize_result(value: &impl fol_json::ToJson) -> EditorResult<fol_json::Value> {
    fol_json::to_value(value).map_err(|e| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!("LSP response serialization failed: {e}"),
        )
    })
}

fn word_span_at_position(line: &str, character: u32) -> Option<(usize, usize, String)> {
    let chars = line.chars().collect::<Vec<_>>();
    let cursor = (character as usize).min(chars.len());
    let mut start = cursor;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    (start < end).then(|| (start, end, chars[start..end].iter().collect()))
}

fn identifier_positions_before(line: &str, before: usize) -> Vec<u32> {
    let chars = line.chars().collect::<Vec<_>>();
    let mut cursor = before.min(chars.len());
    let mut positions = Vec::new();
    while cursor > 0 {
        while cursor > 0 && !(chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_') {
            cursor -= 1;
        }
        let end = cursor;
        while cursor > 0 && (chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_') {
            cursor -= 1;
        }
        if cursor < end && (chars[cursor].is_alphabetic() || chars[cursor] == '_') {
            positions.push(cursor as u32);
        }
    }
    positions
}

/// For a `mux` keyword in a `name: mux[T]` parameter type (V3_MEM §8.3), find
/// the binding name that precedes the `:` and return its column + text so a
/// hover over `mux` can resolve the mutex-guarded binding.
fn mux_type_operand(line: &str, role_span: &(usize, usize, String)) -> Option<(u32, String)> {
    let chars = line.chars().collect::<Vec<_>>();
    let (role_start, role_end, role) = role_span;
    if role != "mux" {
        return None;
    }
    // `mux` must be immediately followed by `[`.
    let mut cursor = *role_end;
    while cursor < chars.len() && chars[cursor].is_whitespace() {
        cursor += 1;
    }
    if cursor >= chars.len() || chars[cursor] != '[' {
        return None;
    }
    // Walk back over `:` and whitespace to the binding name.
    cursor = *role_start;
    while cursor > 0 && chars[cursor - 1].is_whitespace() {
        cursor -= 1;
    }
    if cursor == 0 || chars[cursor - 1] != ':' {
        return None;
    }
    cursor -= 1;
    while cursor > 0 && chars[cursor - 1].is_whitespace() {
        cursor -= 1;
    }
    let operand_end = cursor;
    while cursor > 0 && (chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_') {
        cursor -= 1;
    }
    if cursor == operand_end {
        return None;
    }
    let operand = chars[cursor..operand_end].iter().collect::<String>();
    Some((cursor as u32, operand))
}

fn bracket_role_operand(
    line: &str,
    role_span: &(usize, usize, String),
    require_trailing_colon: bool,
) -> Option<(u32, String)> {
    let chars = line.chars().collect::<Vec<_>>();
    let (role_start, role_end, _) = role_span;

    let mut cursor = *role_start;
    while cursor > 0 && chars[cursor - 1].is_whitespace() {
        cursor -= 1;
    }
    if cursor == 0 || chars[cursor - 1] != '[' {
        return None;
    }
    let open_bracket = cursor - 1;

    cursor = *role_end;
    while cursor < chars.len() && chars[cursor].is_whitespace() {
        cursor += 1;
    }
    if cursor >= chars.len() || chars[cursor] != ']' {
        return None;
    }
    cursor += 1;
    if require_trailing_colon {
        while cursor < chars.len() && chars[cursor].is_whitespace() {
            cursor += 1;
        }
        if cursor >= chars.len() || chars[cursor] != ':' {
            return None;
        }
    }

    cursor = open_bracket;
    while cursor > 0 && chars[cursor - 1].is_whitespace() {
        cursor -= 1;
    }
    let operand_end = cursor;
    while cursor > 0 && (chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_') {
        cursor -= 1;
    }
    if cursor == operand_end || !(chars[cursor].is_alphabetic() || chars[cursor] == '_') {
        return None;
    }

    Some((
        cursor as u32,
        chars[cursor..operand_end].iter().collect::<String>(),
    ))
}

fn identifier_position_after(line: &str, after: usize) -> Option<u32> {
    let chars = line.chars().collect::<Vec<_>>();
    let mut cursor = after.min(chars.len());
    while cursor < chars.len() && !(chars[cursor].is_alphabetic() || chars[cursor] == '_') {
        cursor += 1;
    }
    (cursor < chars.len()).then_some(cursor as u32)
}

fn scalar_position_for_document(
    document: &EditorDocument,
    position: LspPosition,
) -> EditorResult<LspPosition> {
    crate::positions::utf16_position_to_scalar_tolerant(&document.text, position).ok_or_else(|| {
        EditorError::new(
            EditorErrorKind::InvalidInput,
            format!(
                "invalid UTF-16 position {}:{} for '{}'",
                position.line,
                position.character,
                document.uri.as_str()
            ),
        )
    })
}

/// The position to look up for a cursor: a cursor right behind a name, where
/// it stands after typing, means that name unless another one starts there.
fn name_position_for_document(
    document: &EditorDocument,
    position: LspPosition,
) -> EditorResult<LspPosition> {
    let mut position = scalar_position_for_document(document, position)?;
    if asm::is_asm_path(document.path.as_path()) {
        return Ok(position);
    }
    let is_name = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let line = document.line_slice(position.line).map(|(_, line)| line);
    let at = position.character as usize;
    let mut near = line.unwrap_or("").chars().skip(at.saturating_sub(1));
    let before = near.next().filter(|_| at > 0);
    let after = if at > 0 { near.next() } else { None };
    if is_name(before) && !is_name(after) {
        position.character -= 1;
    }
    Ok(position)
}

fn scalar_range_for_document(document: &EditorDocument, range: LspRange) -> EditorResult<LspRange> {
    crate::positions::utf16_range_to_scalar_tolerant(&document.text, range).ok_or_else(|| {
        EditorError::new(
            EditorErrorKind::InvalidInput,
            format!("invalid UTF-16 range for '{}'", document.uri.as_str()),
        )
    })
}

fn canonical_file_uri(uri: &str) -> Option<EditorDocumentUri> {
    EditorDocumentUri::parse(uri).ok().or_else(|| {
        uri.strip_prefix("file://")
            .map(std::path::PathBuf::from)
            .and_then(|path| EditorDocumentUri::from_file_path(path).ok())
    })
}

fn source_text_for_uri<'a>(
    session: &'a EditorSession,
    uri: &EditorDocumentUri,
) -> Option<std::borrow::Cow<'a, str>> {
    if let Some(document) = session.documents.get(uri) {
        return Some(std::borrow::Cow::Borrowed(&document.text));
    }
    std::fs::read_to_string(uri.to_file_path().ok()?)
        .ok()
        .map(std::borrow::Cow::Owned)
}

fn location_to_utf16(session: &EditorSession, location: &mut LspLocation) {
    let Some(uri) = canonical_file_uri(&location.uri) else {
        return;
    };
    if let Some(text) = source_text_for_uri(session, &uri) {
        if let Some(range) = crate::positions::scalar_range_to_utf16(&text, location.range) {
            location.range = range;
        }
    }
    location.uri = uri.as_str().to_string();
}

fn diagnostic_to_utf16(
    session: &EditorSession,
    current_document: &EditorDocument,
    diagnostic: &mut crate::LspDiagnostic,
) {
    if let Some(range) =
        crate::positions::scalar_range_to_utf16(&current_document.text, diagnostic.range)
    {
        diagnostic.range = range;
    }
    for related in &mut diagnostic.related_information {
        location_to_utf16(session, &mut related.location);
    }
}

fn diagnostic_to_utf16_for_uri(
    session: &EditorSession,
    uri: &str,
    diagnostic: &mut crate::LspDiagnostic,
) {
    if let Ok(uri) = EditorDocumentUri::parse(uri) {
        if let Some(text) = source_text_for_uri(session, &uri) {
            if let Some(range) = crate::positions::scalar_range_to_utf16(&text, diagnostic.range) {
                diagnostic.range = range;
            }
        }
    }
    for related in &mut diagnostic.related_information {
        location_to_utf16(session, &mut related.location);
    }
}

fn diagnostic_to_scalar(current_document: &EditorDocument, diagnostic: &mut crate::LspDiagnostic) {
    if let Some(range) =
        crate::positions::utf16_range_to_scalar_tolerant(&current_document.text, diagnostic.range)
    {
        diagnostic.range = range;
    }
}

fn workspace_edit_to_utf16(session: &EditorSession, edit: &mut LspWorkspaceEdit) {
    let changes = std::mem::take(&mut edit.changes);
    for (raw_uri, mut edits) in changes {
        let Some(uri) = canonical_file_uri(&raw_uri) else {
            edit.changes.insert(raw_uri, edits);
            continue;
        };
        if let Some(text) = source_text_for_uri(session, &uri) {
            for edit in &mut edits {
                if let Some(range) = crate::positions::scalar_range_to_utf16(&text, edit.range) {
                    edit.range = range;
                }
            }
        }
        edit.changes
            .entry(uri.as_str().to_string())
            .or_default()
            .append(&mut edits);
    }
}

fn document_symbol_to_utf16(text: &str, symbol: &mut LspDocumentSymbol) {
    if let Some(range) = crate::positions::scalar_range_to_utf16(text, symbol.range) {
        symbol.range = range;
    }
    if let Some(range) = crate::positions::scalar_range_to_utf16(text, symbol.selection_range) {
        symbol.selection_range = range;
    }
    for child in &mut symbol.children {
        document_symbol_to_utf16(text, child);
    }
}

fn selection_range_to_utf16(text: &str, selection: &mut LspSelectionRange) {
    if let Some(range) = crate::positions::scalar_range_to_utf16(text, selection.range) {
        selection.range = range;
    }
    if let Some(parent) = selection.parent.as_mut() {
        selection_range_to_utf16(text, parent);
    }
}

use crate::workspace::discover_workspace_roots;
use completion_helpers::{completion_context_with_lsp, completion_cursor_is_protected};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use transport::from_params;

pub(crate) fn semantic_token_type_names() -> &'static [&'static str] {
    tokens::semantic_token_types()
}

pub(crate) fn semantic_token_modifier_names() -> &'static [&'static str] {
    tokens::semantic_token_modifiers()
}

type DiagnosticGroups = std::collections::BTreeMap<String, Vec<crate::LspDiagnostic>>;

pub struct EditorLspServer {
    pub session: EditorSession,
    /// Last per-URI diagnostic groups contributed by each open document's
    /// compiler analysis. Keeping ownership lets a change/close publish empty
    /// groups for stale dependency diagnostics without clearing a URI that is
    /// still diagnosed by another open document.
    published_diagnostics_by_document: std::collections::BTreeMap<String, DiagnosticGroups>,
    workspace_roots: Vec<PathBuf>,
    cancelled_requests: std::collections::BTreeSet<String>,
    completed_requests: std::collections::BTreeSet<String>,
    client: scheduling::ClientSupport,
    proof_states: Vec<scheduling::ProofState>,
    /// Set while a file is written as the server already has it.
    keeps_proofs: bool,
    /// The last analysis of a buffer without the statement being typed. It
    /// serves completion while that statement grows.
    unfinished: Option<Arc<semantic::SemanticSnapshot>>,
    /// By document, the last analysis whose proofs were checked.
    last_proved: std::collections::BTreeMap<String, Arc<semantic::SemanticSnapshot>>,
    proof_tasks: Vec<scheduling::ProofTask>,
    waiting: Vec<scheduling::Waiting>,
    traces: Arc<proofs::TraceStore>,
    /// Responses to requests that waited, to be sent with the next ones.
    answers: Vec<JsonRpcResponse>,
    /// The diagnostics each document had when they were last sent or offered.
    last_diagnostics: DiagnosticGroups,
    /// The documents with diagnostics that were sent to a client that asks.
    pushed: BTreeSet<String>,
}

impl EditorLspServer {
    pub fn new(config: EditorConfig) -> Self {
        Self {
            session: EditorSession::new(config),
            published_diagnostics_by_document: std::collections::BTreeMap::new(),
            workspace_roots: Vec::new(),
            cancelled_requests: std::collections::BTreeSet::new(),
            completed_requests: std::collections::BTreeSet::new(),
            client: scheduling::ClientSupport::default(),
            proof_states: Vec::new(),
            keeps_proofs: false,
            unfinished: None,
            last_proved: std::collections::BTreeMap::new(),
            proof_tasks: Vec::new(),
            waiting: Vec::new(),
            traces: Arc::new(proofs::TraceStore::default()),
            answers: Vec::new(),
            last_diagnostics: DiagnosticGroups::new(),
            pushed: BTreeSet::new(),
        }
    }

    /// Answers `request`. There is no response yet when it waits for proofs
    /// that are still being checked.
    pub fn handle_request(
        &mut self,
        request: JsonRpcRequest,
    ) -> EditorResult<Option<JsonRpcResponse>> {
        let req_key = request_id_key(&request.id);
        if self.cancelled_requests.remove(&req_key) {
            return Ok(Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: request.id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32800,
                    message: "request cancelled".to_string(),
                }),
            }));
        }
        if self.session.shutdown_requested && request.method != "exit" {
            return Ok(Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: request.id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32600,
                    message: "server is shutting down".to_string(),
                }),
            }));
        }
        if self.completed_requests.len() > 512 {
            self.completed_requests.clear();
        }
        self.completed_requests.insert(req_key);
        self.answer_or_wait(request)
    }

    fn answer_request(&mut self, request: JsonRpcRequest) -> EditorResult<Option<JsonRpcResponse>> {
        match request.method.as_str() {
            "initialize" => {
                self.client = scheduling::ClientSupport::of(request.params.as_ref());
                if let Some(params) = request
                    .params
                    .and_then(|v| fol_json::from_value::<LspInitializeParams>(v).ok())
                {
                    self.workspace_roots.clear();
                    for folder in params.workspace_folders.unwrap_or_default() {
                        if let Ok(uri) = EditorDocumentUri::parse(&folder.uri) {
                            if let Ok(path) = uri.to_file_path() {
                                if !self.workspace_roots.contains(&path) {
                                    self.workspace_roots.push(path);
                                }
                            }
                        }
                    }
                    if let Some(root_uri) = params.root_uri {
                        if let Ok(uri) = EditorDocumentUri::parse(&root_uri) {
                            if let Ok(path) = uri.to_file_path() {
                                if !self.workspace_roots.contains(&path) {
                                    self.workspace_roots.push(path);
                                }
                            }
                        }
                    } else if let Some(root_path) = params.root_path {
                        let path = PathBuf::from(root_path);
                        if !self.workspace_roots.contains(&path) {
                            self.workspace_roots.push(path);
                        }
                    }
                }
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(
                        fol_json::to_value(LspInitializeResult {
                            capabilities: LspServerCapabilities {
                                position_encoding: "utf-16".to_string(),
                                text_document_sync: LspTextDocumentSyncOptions {
                                    open_close: true,
                                    save: Some(true),
                                    change: if self.session.config.full_document_sync {
                                        1
                                    } else {
                                        2
                                    },
                                },
                                hover_provider: true,
                                definition_provider: true,
                                document_symbol_provider: true,
                                workspace_symbol_provider: Some(true),
                                document_formatting_provider: Some(true),
                                document_range_formatting_provider: Some(true),
                                document_on_type_formatting_provider: Some(
                                    LspDocumentOnTypeFormattingOptions {
                                        first_trigger_character: "}".to_string(),
                                        more_trigger_character: vec![
                                            ";".to_string(),
                                            "\n".to_string(),
                                        ],
                                    },
                                ),
                                code_action_provider: Some(true),
                                signature_help_provider: Some(LspSignatureHelpOptions {
                                    trigger_characters: vec!["(".to_string(), ",".to_string()],
                                }),
                                references_provider: Some(true),
                                rename_provider: Some(LspRenameOptions {
                                    prepare_provider: true,
                                }),
                                semantic_tokens_provider: Some(LspSemanticTokensOptions {
                                    legend: LspSemanticTokensLegend {
                                        token_types: tokens::semantic_token_types()
                                            .iter()
                                            .map(|kind| kind.to_string())
                                            .collect(),
                                        token_modifiers: tokens::semantic_token_modifiers()
                                            .iter()
                                            .map(|kind| kind.to_string())
                                            .collect(),
                                    },
                                    full: true,
                                    range: Some(true),
                                }),
                                completion_provider: Some(LspCompletionOptions {
                                    trigger_characters: vec![
                                        ".".to_string(),
                                        ":".to_string(),
                                        "[".to_string(),
                                    ],
                                    resolve_provider: true,
                                }),
                                type_definition_provider: Some(true),
                                implementation_provider: Some(true),
                                document_highlight_provider: Some(true),
                                folding_range_provider: Some(true),
                                selection_range_provider: Some(true),
                                linked_editing_range_provider: Some(true),
                                inlay_hint_provider: Some(true),
                                code_lens_provider: Some(LspCodeLensOptions {
                                    resolve_provider: false,
                                }),
                                document_link_provider: Some(LspDocumentLinkOptions {
                                    resolve_provider: false,
                                }),
                                call_hierarchy_provider: Some(true),
                                type_hierarchy_provider: Some(true),
                                diagnostic_provider: self.client.pulls_diagnostics.then_some({
                                    LspDiagnosticOptions {
                                        inter_file_dependencies: true,
                                        workspace_diagnostics: false,
                                    }
                                }),
                                execute_command_provider: Some(LspExecuteCommandOptions {
                                    commands: vec![
                                        "fol.proof.goals".to_string(),
                                        "fol.contract.info".to_string(),
                                        "fol.std.implementations".to_string(),
                                        "fol.asm.inspect".to_string(),
                                    ],
                                }),
                                experimental: Some(LspExperimentalCapabilities { fol_goals: true }),
                            },
                            server_info: LspServerInfo {
                                name: "fol-editor".to_string(),
                                version: env!("CARGO_PKG_VERSION").to_string(),
                            },
                        })
                        .map_err(|e| {
                            EditorError::new(
                                EditorErrorKind::Internal,
                                format!("LSP serialize: {e}"),
                            )
                        })?,
                    ),
                    error: None,
                }))
            }
            "shutdown" => {
                self.answer_waiting();
                self.session.shutdown_requested = true;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(fol_json::Value::Null),
                    error: None,
                }))
            }
            "textDocument/hover" => {
                let params: LspHoverParams = from_params(request.params)?;
                let result = self.hover(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/definition" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.definition(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/codeAction" => {
                let params: LspCodeActionParams = from_params(request.params)?;
                let mut result = self.code_actions(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.range,
                    &params.context.diagnostics,
                )?;
                if !params.context.only.is_empty() {
                    result.retain(|action| {
                        params.context.only.iter().any(|want| {
                            action.kind == *want || action.kind.starts_with(&format!("{want}."))
                        })
                    });
                }
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/formatting" => {
                let format_options = request
                    .params
                    .as_ref()
                    .and_then(|v| v.get("options"))
                    .and_then(|o| fol_json::from_value::<LspFormattingOptions>(o.clone()).ok())
                    .map(|o| FormatOptions {
                        tab_size: if o.tab_size == 0 {
                            4
                        } else {
                            o.tab_size as usize
                        },
                        insert_spaces: o.insert_spaces,
                    })
                    .unwrap_or_default();
                let params: LspDocumentFormattingParams = from_params(request.params)?;
                let result = self.format_document_with_options(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    format_options,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/rangeFormatting" => {
                let params: LspDocumentRangeFormattingParams = from_params(request.params)?;
                let format_options = params
                    .options
                    .map(|o| FormatOptions {
                        tab_size: if o.tab_size == 0 {
                            4
                        } else {
                            o.tab_size as usize
                        },
                        insert_spaces: o.insert_spaces,
                    })
                    .unwrap_or_default();
                let result = self.format_document_range(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.range,
                    format_options,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/signatureHelp" => {
                let params: LspSignatureHelpParams = from_params(request.params)?;
                let result = self.signature_help(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/references" => {
                let params: LspReferenceParams = from_params(request.params)?;
                let result = self.references(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                    params.context.include_declaration,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/rename" => {
                let params: LspRenameParams = from_params(request.params)?;
                let result = self.rename(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                    &params.new_name,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/semanticTokens/full" => {
                let params: LspSemanticTokensParams = from_params(request.params)?;
                let result =
                    self.semantic_tokens(&EditorDocumentUri::parse(&params.text_document.uri)?)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/semanticTokens/range" => {
                let params: LspSemanticTokensRangeParams = from_params(request.params)?;
                let result = self.semantic_tokens_range(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.range,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/onTypeFormatting" => {
                let format_options = request
                    .params
                    .as_ref()
                    .and_then(|v| v.get("options"))
                    .and_then(|v| fol_json::from_value::<LspFormattingOptions>(v.clone()).ok())
                    .map(|opts| FormatOptions {
                        tab_size: opts.tab_size as usize,
                        insert_spaces: opts.insert_spaces,
                    })
                    .unwrap_or_default();
                let params: LspDocumentOnTypeFormattingParams = from_params(request.params)?;
                let result = self.on_type_formatting(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                    &params.ch,
                    format_options,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/linkedEditingRange" => {
                let params: LspLinkedEditingRangeParams = from_params(request.params)?;
                let result = self.linked_editing_ranges(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/diagnostic" => {
                let params: LspDocumentDiagnosticParams = from_params(request.params)?;
                let result = self.document_diagnostic_with_previous(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.previous_result_id.as_deref(),
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/documentSymbol" => {
                let params: LspDocumentSymbolParams = from_params(request.params)?;
                let result =
                    self.document_symbols(&EditorDocumentUri::parse(&params.text_document.uri)?)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "workspace/symbol" => {
                let params: LspWorkspaceSymbolParams = from_params(request.params)?;
                let result = self.workspace_symbols(&params.query)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/completion" => {
                let params: LspCompletionParams = from_params(request.params)?;
                let result = self.completion(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                    params.context.as_ref(),
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "completionItem/resolve" => {
                let item: LspCompletionItem = from_params(request.params)?;
                let result = self.resolve_completion_item(item);
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/typeDefinition" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.type_definition(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/implementation" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.implementation(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/documentHighlight" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.document_highlights(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/prepareRename" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.prepare_rename(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/foldingRange" => {
                let params: LspFoldingRangeParams = from_params(request.params)?;
                let result =
                    self.folding_ranges(&EditorDocumentUri::parse(&params.text_document.uri)?)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/selectionRange" => {
                let params: LspSelectionRangeParams = from_params(request.params)?;
                let result = self.selection_ranges(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    &params.positions,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "fol/goals" => {
                let params: LspProofGoalsParams = from_params(request.params)?;
                let result = self.proof_goals(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/inlayHint" => {
                let params: LspInlayHintParams = from_params(request.params)?;
                let result = self.inlay_hints(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.range,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/codeLens" => {
                let params: LspCodeLensParams = from_params(request.params)?;
                let result =
                    self.code_lenses(&EditorDocumentUri::parse(&params.text_document.uri)?)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/documentLink" => {
                let params: LspDocumentLinkParams = from_params(request.params)?;
                let result =
                    self.document_links(&EditorDocumentUri::parse(&params.text_document.uri)?)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/prepareCallHierarchy" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.prepare_call_hierarchy(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "callHierarchy/incomingCalls" => {
                let params: LspCallHierarchyIncomingCallsParams = from_params(request.params)?;
                let result = self.call_hierarchy_incoming(&params.item)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "callHierarchy/outgoingCalls" => {
                let params: LspCallHierarchyOutgoingCallsParams = from_params(request.params)?;
                let result = self.call_hierarchy_outgoing(&params.item)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "textDocument/prepareTypeHierarchy" => {
                let params: LspDefinitionParams = from_params(request.params)?;
                let result = self.prepare_type_hierarchy(
                    &EditorDocumentUri::parse(&params.text_document.uri)?,
                    params.position,
                )?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "typeHierarchy/supertypes" => {
                let params: LspTypeHierarchyItemParams = from_params(request.params)?;
                let result = self.type_hierarchy_supertypes(&params.item)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "typeHierarchy/subtypes" => {
                let params: LspTypeHierarchyItemParams = from_params(request.params)?;
                let result = self.type_hierarchy_subtypes(&params.item)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(serialize_result(&result)?),
                    error: None,
                }))
            }
            "workspace/executeCommand" => {
                let params: LspExecuteCommandParams = from_params(request.params)?;
                let result = self.execute_command(&params.command, &params.arguments)?;
                Ok(Some(JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(result),
                    error: None,
                }))
            }
            _ => Ok(Some(JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: request.id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("method '{}' not supported", request.method),
                }),
            })),
        }
    }

    pub fn handle_notification(
        &mut self,
        notification: JsonRpcNotification,
    ) -> EditorResult<Vec<LspPublishDiagnosticsParams>> {
        if self.session.shutdown_requested && notification.method != "exit" {
            return Ok(Vec::new());
        }
        match notification.method.as_str() {
            "initialized" => Ok(Vec::new()),
            "exit" => {
                self.session.shutdown_requested = true;
                Ok(Vec::new())
            }
            "textDocument/didOpen" => {
                let params: LspDidOpenTextDocumentParams = from_params(notification.params)?;
                let uri = EditorDocumentUri::parse(&params.text_document.uri)?;
                let document = EditorDocument::new(
                    uri.clone(),
                    params.text_document.version,
                    params.text_document.text,
                )?;
                let path = document.path.as_path().to_owned();
                let previous = self.session.documents.get(&uri);
                let same_text = match previous {
                    Some(previous) => previous.text == document.text,
                    None => matches!(fs::read_to_string(&path), Ok(disk) if disk == document.text),
                };
                let mapping = self.cached_document_mapping(document.path.as_path())?;
                self.session
                    .mappings
                    .insert(uri.as_str().to_string(), mapping);
                self.session.documents.open(document);
                let changed = (!same_text).then_some(path.clone());
                let remap = !same_text && is_workspace_configuration(&path);
                self.refresh_analysis(Some(&uri), true, changed.as_slice(), remap)
            }
            "textDocument/didChange" => {
                let params: LspDidChangeTextDocumentParams = from_params(notification.params)?;
                let uri = EditorDocumentUri::parse(&params.text_document.uri)?;
                if params.content_changes.is_empty() {
                    return Err(EditorError::new(
                        EditorErrorKind::InvalidInput,
                        "didChange requires at least one content change",
                    ));
                }
                let original = self.open_document(&uri)?;
                let mut staged = crate::EditorDocumentStore::default();
                staged.open(original.clone());
                for change in params.content_changes {
                    if let Some(range) = change.range {
                        staged.apply_incremental_change(
                            &uri,
                            params.text_document.version,
                            range,
                            change.text,
                        )?;
                    } else {
                        staged.apply_full_change(
                            &uri,
                            params.text_document.version,
                            change.text,
                        )?;
                    }
                }
                let document = staged
                    .close(&uri)
                    .expect("staged document should still exist");
                let changed =
                    (document.text != original.text).then(|| document.path.as_path().to_owned());
                let remap = is_workspace_configuration(document.path.as_path());
                self.session.documents.open(document);
                self.refresh_analysis(Some(&uri), true, changed.as_slice(), remap)
            }
            "textDocument/didClose" => {
                let params: LspDidCloseTextDocumentParams = from_params(notification.params)?;
                let uri = EditorDocumentUri::parse(&params.text_document.uri)?;
                self.session.last_good_snapshots.remove(uri.as_str());
                self.last_proved.remove(uri.as_str());
                let had_diagnostics = self
                    .published_diagnostics_by_document
                    .get(uri.as_str())
                    .is_some_and(|groups| {
                        groups.values().any(|diagnostics| !diagnostics.is_empty())
                    });
                let changed = self.session.documents.close(&uri).and_then(|document| {
                    let path = document.path.as_path();
                    (had_diagnostics
                        || !matches!(fs::read_to_string(path), Ok(disk) if disk == document.text))
                    .then(|| path.to_owned())
                });
                self.session.mappings.remove(uri.as_str());
                let remap = changed.as_deref().is_some_and(is_workspace_configuration);
                self.refresh_analysis(Some(&uri), false, changed.as_slice(), remap)
            }
            "textDocument/didSave" => {
                let params: LspDidCloseTextDocumentParams = from_params(notification.params)?;
                let uri = EditorDocumentUri::parse(&params.text_document.uri)?;
                let path = uri.to_file_path()?;
                let remap = is_workspace_configuration(&path);
                let opened = self.session.documents.get(&uri);
                let open = opened.is_some();
                let saves_buffer = opened.is_some_and(
                    |doc| matches!(fs::read_to_string(&path), Ok(disk) if disk == doc.text),
                );
                self.keeps_proofs = saves_buffer && !remap;
                let result = self.refresh_analysis(open.then_some(&uri), open, &[path], remap);
                self.keeps_proofs = false;
                result
            }
            "workspace/didChangeWatchedFiles" => {
                let params: types::LspWatchedFilesParams = from_params(notification.params)?;
                let paths: Vec<_> = params
                    .changes
                    .iter()
                    .filter_map(|change| {
                        EditorDocumentUri::parse(&change.uri)
                            .and_then(|uri| uri.to_file_path())
                            .ok()
                    })
                    .collect();
                let remap = paths.iter().any(|path| is_workspace_configuration(path));
                self.refresh_analysis(None, false, &paths, remap)
            }
            "$/cancelRequest" => {
                if let Some(id_val) = notification.params.as_ref().and_then(|p| p.get("id")) {
                    if let Ok(id) = fol_json::from_value::<JsonRpcId>(id_val.clone()) {
                        let key = request_id_key(&id);
                        if let Some(request) = self.cancel_waiting(&key) {
                            self.answers.push(scheduling::error_response(
                                request,
                                -32800,
                                "request cancelled",
                            ));
                        } else if !self.completed_requests.contains(&key) {
                            if self.cancelled_requests.len() > 256 {
                                self.cancelled_requests.clear();
                            }
                            self.cancelled_requests.insert(key);
                        }
                    }
                }
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    pub fn publish_diagnostics(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<LspPublishDiagnosticsParams> {
        let document = self.open_document(uri)?.clone();
        let diagnostics = dedup_lsp_diagnostics(self.diagnostic_snapshot(uri, &document)?);
        Ok(LspPublishDiagnosticsParams {
            uri: uri.as_str().to_string(),
            diagnostics,
        })
    }

    fn analysis_diagnostic_groups(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<(DiagnosticGroups, bool)> {
        let document = self.open_document(uri)?.clone();
        let current_diagnostics = dedup_lsp_diagnostics(self.diagnostic_snapshot(uri, &document)?);
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut by_uri = snapshot.diagnostics_by_source_uri();
        by_uri.insert(uri.as_str().to_string(), current_diagnostics);

        for (target_uri, diagnostics) in &mut by_uri {
            if target_uri != uri.as_str() {
                for diagnostic in diagnostics.iter_mut() {
                    diagnostic_to_utf16_for_uri(&self.session, target_uri, diagnostic);
                }
                *diagnostics = dedup_lsp_diagnostics(std::mem::take(diagnostics));
            }
        }

        let can_share = snapshot.compiler_diagnostics.iter().all(|diagnostic| {
            diagnostic
                .primary_location()
                .and_then(|location| location.file.as_ref())
                .is_some()
                || diagnostic
                    .labels
                    .first()
                    .and_then(|label| label.location.file.as_ref())
                    .is_some()
        });
        Ok((by_uri, can_share))
    }

    fn refresh_analysis(
        &mut self,
        primary: Option<&EditorDocumentUri>,
        analyze_primary: bool,
        changed: &[PathBuf],
        remap: bool,
    ) -> EditorResult<Vec<LspPublishDiagnosticsParams>> {
        let sees_change = |root: &Path| scheduling::sees_change(changed, root);
        let primary_key = primary.map(EditorDocumentUri::as_str).unwrap_or("");
        let is_closing = primary.is_some() && !analyze_primary;
        // Its own text is compared when it is used; other files are not.
        let is_other = |known: &Arc<semantic::SemanticSnapshot>| {
            remap
                || changed
                    .iter()
                    .any(|path| *path != known.source_document_path)
        };
        self.unfinished = self.unfinished.take().filter(|known| !is_other(known));
        self.session.semantic_snapshots.retain(|uri, cached| {
            uri != primary_key && !sees_change(&cached.snapshot.source_analysis_root)
        });
        if remap {
            self.session.last_good_snapshots.clear();
        } else if !changed.is_empty() {
            self.session.last_good_snapshots.retain(|uri, cached| {
                uri == primary_key || !sees_change(&cached.source_analysis_root)
            });
        }

        let mut owners: Vec<_> = self
            .session
            .mappings
            .iter()
            .filter(|(uri, mapping)| {
                uri.as_str() != primary_key && sees_change(&mapping.analysis_root)
            })
            .map(|(uri, _)| uri.clone())
            .collect();
        if primary.is_some() {
            owners.insert(0, primary_key.to_owned());
        }

        let keeps_proofs = self.keeps_proofs;
        let mut affected = self.drop_proofs(primary_key, is_closing, |root| {
            remap || (!keeps_proofs && sees_change(root))
        });
        if primary.is_some() {
            affected.insert(primary_key.to_owned());
        }
        for owner in &owners {
            self.session.diagnostic_snapshots.remove(owner);
            if let Some(groups) = self.published_diagnostics_by_document.remove(owner) {
                affected.extend(groups.into_keys());
            }
            if remap {
                self.session.mappings.remove(owner);
            }
        }
        if remap {
            self.session.workspace_roots.clear();
        }

        let mut analyzed = Vec::new();
        for owner in owners {
            if owner == primary_key && !analyze_primary {
                continue;
            }
            let uri = EditorDocumentUri::parse(&owner)?;
            let document = self.open_document(&uri)?.clone();
            let mapping = self.document_mapping(&document, &uri)?;
            if analyzed
                .iter()
                .any(|other| same_diagnostic_context(other, &mapping))
            {
                continue;
            }
            let (groups, can_share) = self.analysis_diagnostic_groups(&uri)?;
            affected.extend(groups.keys().cloned());
            self.published_diagnostics_by_document.insert(owner, groups);
            if can_share {
                analyzed.push(mapping);
            }
        }
        if !self.session.config.async_proofs {
            // The verdicts came with the analysis, for every file they are on.
            for state in &self.proof_states {
                affected.extend(state.diagnostics.keys().cloned());
            }
        }
        Ok(self.aggregate_diagnostic_publications(primary_key, affected))
    }

    fn aggregate_diagnostic_publications(
        &self,
        primary_uri: &str,
        affected: std::collections::BTreeSet<String>,
    ) -> Vec<LspPublishDiagnosticsParams> {
        let mut ordered = affected.into_iter().collect::<Vec<_>>();
        ordered.sort_by_key(|uri| (uri != primary_uri, uri.clone()));

        ordered
            .into_iter()
            .map(|target_uri| {
                let diagnostics = self
                    .published_diagnostics_by_document
                    .values()
                    .chain(self.proof_states.iter().map(|state| &state.diagnostics))
                    .filter_map(|groups| groups.get(&target_uri))
                    .flat_map(|diagnostics| diagnostics.iter().cloned())
                    .collect::<Vec<_>>();
                LspPublishDiagnosticsParams {
                    uri: target_uri,
                    diagnostics: dedup_lsp_diagnostics(diagnostics),
                }
            })
            .collect()
    }

    pub fn hover(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspHover>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        if asm::is_asm_path(document.path.as_path()) {
            let snapshot = self.semantic_snapshot(uri, &document)?;
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            let mut hit = asm::hover_asm_document(&document, cached, position);
            if let Some(range) = hit.as_mut().and_then(|hover| hover.range.as_mut()) {
                if let Some(converted) =
                    crate::positions::scalar_range_to_utf16(&document.text, *range)
                {
                    *range = converted;
                }
            }
            return Ok(hit);
        }
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut hit = snapshot
            .resolved_workspace
            .as_ref()
            .and_then(|_| hover_in(&snapshot, &document, position));
        let is_vague = |hit: &LspHover| hit.contents.contains(": unknown");
        let last_good = self.session.last_good_snapshots.get(uri.as_str());
        if let Some(last_good) = last_good.filter(|_| hit.as_ref().is_none_or(is_vague)) {
            let old = last_good.analyzed_document(&document)?;
            let drift = drift::Drift::between(&old.text, &document.text);
            let before = drift
                .to_old(position)
                .and_then(|position| hover_in(last_good, &old, position))
                .map(|found| LspHover {
                    range: found.range.and_then(|range| drift.range_to_new(range)),
                    ..found
                });
            hit = before.or(hit);
        }
        hit = hit.or_else(|| hover_in(&snapshot, &document, position));
        if let Some(range) = hit.as_mut().and_then(|hover| hover.range.as_mut()) {
            if let Some(converted) = crate::positions::scalar_range_to_utf16(&document.text, *range)
            {
                *range = converted;
            }
        }
        Ok(hit)
    }

    pub fn definition(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspLocation>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        if asm::is_asm_path(document.path.as_path()) {
            let snapshot = self.semantic_snapshot(uri, &document)?;
            let mut location =
                asm::definition_asm_document(&document, snapshot.asm_snapshot.as_ref(), position);
            if let Some(location) = location.as_mut() {
                location_to_utf16(&self.session, location);
            }
            return Ok(location);
        }
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut location = definition_in(&snapshot, &document, position);
        if let Some(last_good) = self
            .session
            .last_good_snapshots
            .get(uri.as_str())
            .filter(|_| location.is_none())
        {
            let old = last_good.analyzed_document(&document)?;
            let drift = drift::Drift::between(&old.text, &document.text);
            location = drift
                .to_old(position)
                .and_then(|position| definition_in(last_good, &old, position))
                .and_then(|found| match found.uri == uri.as_str() {
                    true => Some(LspLocation {
                        range: drift.range_to_new(found.range)?,
                        ..found
                    }),
                    false => Some(found),
                });
        }
        if let Some(location) = location.as_mut() {
            location_to_utf16(&self.session, location);
        }
        Ok(location)
    }

    /// `fol/goals`: the goals before the tactic at `position`, or `None`
    /// outside every theorem of the document.
    pub fn proof_goals(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspProofGoals>> {
        let document = self.open_document(uri)?.clone();
        let position = scalar_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        if snapshot.proof_input.is_some() && !snapshot.has_type_errors {
            return Ok(snapshot.proof_goals_at(position));
        }
        // What was proved before the code got its errors is the best answer.
        let proved = self.last_proved.get(uri.as_str());
        let known = proved.or_else(|| self.session.last_good_snapshots.get(uri.as_str()));
        Ok(known.and_then(|known| {
            let drift = drift::Drift::between(&known.document_text, &document.text);
            known.proof_goals_at(drift.near_old(position))
        }))
    }

    pub fn signature_help(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspSignatureHelp>> {
        let document = self.open_document(uri)?.clone();
        let position = scalar_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            return Ok(asm::signature_help_asm_document(
                &document, cached, position,
            ));
        }
        if let Some(found) = snapshot.signature_help(&document, position) {
            return Ok(Some(found));
        }
        let repaired = self.completion_snapshot(uri, &document, position, snapshot)?;
        if let Some(found) = repaired.signature_help(&document, position) {
            return Ok(Some(found));
        }
        let last_good = self.session.last_good_snapshots.get(uri.as_str());
        Ok(last_good.and_then(|last_good| {
            let drift = drift::Drift::between(&last_good.document_text, &document.text);
            last_good.signature_help_from(&document, position, drift.near_old(position))
        }))
    }

    pub fn code_actions(
        &mut self,
        uri: &EditorDocumentUri,
        range: LspRange,
        diagnostics: &[crate::LspDiagnostic],
    ) -> EditorResult<Vec<LspCodeAction>> {
        let document = self.open_document(uri)?.clone();
        let range = scalar_range_for_document(&document, range)?;
        let mut diagnostics = diagnostics.to_vec();
        for diagnostic in &mut diagnostics {
            diagnostic_to_scalar(&document, diagnostic);
        }
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut actions = if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            asm::code_actions_asm_document(&document, cached, uri.as_str(), range)
        } else {
            let mut found = snapshot.code_actions(&document, uri.as_str(), range, &diagnostics);
            found.extend(snapshot.inline_asm_code_actions(&document, uri.as_str(), range));
            found.extend(self.when_arms_code_action(&document, &snapshot, range)?);
            found
        };
        for action in &mut actions {
            for diagnostic in &mut action.diagnostics {
                diagnostic_to_utf16(&self.session, &document, diagnostic);
            }
            workspace_edit_to_utf16(&self.session, &mut action.edit);
        }
        Ok(actions)
    }

    pub fn format_document(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<Vec<crate::LspTextEdit>> {
        self.format_document_with_options(uri, FormatOptions::default())
    }

    pub fn format_document_with_options(
        &mut self,
        uri: &EditorDocumentUri,
        options: FormatOptions,
    ) -> EditorResult<Vec<crate::LspTextEdit>> {
        let document = self.open_document(uri)?.clone();
        if asm::is_asm_path(document.path.as_path()) {
            return Ok(Vec::new());
        }
        Ok(formatting_edit_with_options(&document.text, options)
            .into_iter()
            .collect())
    }

    pub fn format_document_range(
        &mut self,
        uri: &EditorDocumentUri,
        range: LspRange,
        options: FormatOptions,
    ) -> EditorResult<Vec<crate::LspTextEdit>> {
        let document = self.open_document(uri)?.clone();
        if asm::is_asm_path(document.path.as_path()) {
            return Ok(Vec::new());
        }
        let range = scalar_range_for_document(&document, range)?;
        Ok(range_formatting_edits(&document.text, range, options))
    }

    pub fn document_symbols(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<Vec<LspDocumentSymbol>> {
        let document = self.open_document(uri)?.clone();
        if asm::is_asm_path(document.path.as_path()) {
            let snapshot = self.semantic_snapshot(uri, &document)?;
            let mut symbols =
                asm::document_symbols_asm_document(&document, snapshot.asm_snapshot.as_ref());
            for symbol in &mut symbols {
                document_symbol_to_utf16(&document.text, symbol);
            }
            return Ok(symbols);
        }
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut symbols = snapshot.document_symbols_for_current_path();
        if symbols.is_empty() && snapshot.resolved_workspace.is_none() {
            if let Some(last_good) = self.session.last_good_snapshots.get(uri.as_str()) {
                symbols = last_good.document_symbols_for_current_path();
            }
        }
        for symbol in &mut symbols {
            document_symbol_to_utf16(&document.text, symbol);
        }
        Ok(symbols)
    }

    pub fn references(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
        include_declaration: bool,
    ) -> EditorResult<Vec<LspLocation>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        if asm::is_asm_path(document.path.as_path()) {
            let snapshot = self.semantic_snapshot(uri, &document)?;
            let mut locations = asm::references_asm_document(
                &document,
                snapshot.asm_snapshot.as_ref(),
                position,
                include_declaration,
            );
            for location in &mut locations {
                location_to_utf16(&self.session, location);
            }
            return Ok(locations);
        }
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let named = snapshot.name_at(position);
        let mut locations = match named.map(|name| snapshot.target_of(&name.meaning)) {
            Some(Ok(target)) => {
                let packages = self.packages_naming(&snapshot, &document, &target)?;
                packages
                    .found
                    .iter()
                    .flat_map(|package| &package.occurrences)
                    .filter(|(_, _, is_declaration)| include_declaration || !is_declaration)
                    .map(|(site, length, _)| LspLocation {
                        uri: names::uri_of(&site.file),
                        range: names::name_range(site, *length),
                    })
                    .collect()
            }
            Some(Err(_)) => Vec::new(),
            None => snapshot
                .current_program()
                .zip(snapshot.analyzed_path.as_deref())
                .and_then(|(program, path)| {
                    asm::references_inline_asm_in_fol(
                        &document,
                        program,
                        path,
                        position,
                        include_declaration,
                    )
                })
                .unwrap_or_default(),
        };
        locations.sort_by(|left, right| {
            let key = |at: &LspLocation| (at.range.start.line, at.range.start.character);
            left.uri.cmp(&right.uri).then(key(left).cmp(&key(right)))
        });
        locations.dedup();
        for location in &mut locations {
            location_to_utf16(&self.session, location);
        }
        Ok(locations)
    }

    pub fn rename(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
        new_name: &str,
    ) -> EditorResult<LspWorkspaceEdit> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            let mut edit = asm::rename_asm_document(&document, cached, position, new_name)?;
            workspace_edit_to_utf16(&self.session, &mut edit);
            return Ok(edit);
        }
        if fol_typecheck::editor_builtin_type_names().contains(&new_name)
            || matches!(
                new_name,
                "non"
                    | "arr"
                    | "vec"
                    | "seq"
                    | "set"
                    | "map"
                    | "rel"
                    | "opt"
                    | "err"
                    | "ptr"
                    | "chn"
                    | "evt"
                    | "mux"
            )
        {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                format!("cannot rename symbol to builtin type name '{new_name}'"),
            ));
        }
        semantic::ensure_renameable_identifier(new_name)?;
        let mut edit = rename::rename_at(self, &document, &snapshot, position, new_name)?;
        workspace_edit_to_utf16(&self.session, &mut edit);
        Ok(edit)
    }

    pub fn workspace_symbols(&mut self, query: &str) -> EditorResult<Vec<LspWorkspaceSymbol>> {
        let workspace_documents = self.workspace_symbol_documents()?;
        let discovered_files: Vec<PathBuf> = workspace_documents
            .iter()
            .filter(|(_, doc)| !is_workspace_configuration(doc.path.as_path()))
            .map(|(_, doc)| {
                doc.path
                    .as_path()
                    .canonicalize()
                    .unwrap_or_else(|_| doc.path.as_path().to_path_buf())
            })
            .collect();

        let mut representatives: Vec<(EditorDocumentUri, EditorDocument)> = Vec::new();
        let mut seen_roots: BTreeSet<(PathBuf, Option<PathBuf>)> = BTreeSet::new();

        for (uri, document) in workspace_documents {
            if is_workspace_configuration(document.path.as_path()) {
                continue;
            }
            let mapping = self.document_mapping(&document, &uri)?;
            let (canonical_root, canonical_scope) = match mapping.package_root {
                Some(package_root) => {
                    let canonical_pkg = package_root.canonicalize().unwrap_or(package_root);
                    let canonical_scope = mapping
                        .artifact_source_scope
                        .map(|scope| scope.canonicalize().unwrap_or(scope));
                    (canonical_pkg, canonical_scope)
                }
                None => {
                    let canonical_doc = document
                        .path
                        .as_path()
                        .canonicalize()
                        .unwrap_or_else(|_| document.path.as_path().to_path_buf());
                    (canonical_doc, None)
                }
            };
            if seen_roots.insert((canonical_root, canonical_scope)) {
                representatives.push((uri, document));
            }
        }

        let mut symbols = Vec::new();
        let mut seen = BTreeSet::new();

        for (uri, document) in representatives {
            let Ok(mut snapshot) = self.semantic_snapshot(&uri, &document) else {
                continue;
            };
            if snapshot_misses_workspace_files(&snapshot, &discovered_files) {
                self.session.semantic_snapshots.remove(uri.as_str());
                let Ok(refreshed) = self.semantic_snapshot(&uri, &document) else {
                    continue;
                };
                snapshot = refreshed;
            }
            for mut symbol in snapshot.workspace_symbols(query) {
                location_to_utf16(&self.session, &mut symbol.location);
                let key = (
                    symbol.kind,
                    symbol.location.uri.clone(),
                    symbol.location.range.start.line,
                    symbol.location.range.start.character,
                );
                if seen.insert(key) {
                    symbols.push(symbol);
                }
            }
        }

        let open_uris: BTreeSet<String> = self
            .session
            .documents
            .iter()
            .map(|(uri, _)| uri.to_string())
            .collect();
        self.session
            .semantic_snapshots
            .retain(|uri, _| open_uris.contains(uri));

        symbols.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then(left.container_name.cmp(&right.container_name))
                .then(left.location.uri.cmp(&right.location.uri))
                .then(
                    left.location
                        .range
                        .start
                        .line
                        .cmp(&right.location.range.start.line),
                )
                .then(
                    left.location
                        .range
                        .start
                        .character
                        .cmp(&right.location.range.start.character),
                )
        });
        Ok(symbols)
    }

    fn workspace_symbol_documents(
        &mut self,
    ) -> EditorResult<Vec<(EditorDocumentUri, EditorDocument)>> {
        let mut open_documents = Vec::new();
        for (uri, document) in self.session.documents.iter() {
            open_documents.push((EditorDocumentUri::parse(uri)?, document.clone()));
        }
        let mut documents = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        for (uri, document) in &open_documents {
            if seen.insert(uri.clone()) {
                documents.push((uri.clone(), document.clone()));
            }
        }

        for (_, document) in &open_documents {
            let mapping = self.cached_document_mapping(document.path.as_path())?;
            for path in collect_fol_files(&mapping.analysis_root) {
                let uri = EditorDocumentUri::from_file_path(path.clone())?;
                if seen.contains(&uri) {
                    continue;
                }
                let text = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(_) => continue,
                };
                let document = EditorDocument::new(uri.clone(), 0, text)?;
                seen.insert(uri.clone());
                documents.push((uri, document));
            }
        }

        if open_documents.is_empty() {
            for root in &self.workspace_roots {
                for path in collect_fol_files(root) {
                    let Ok(uri) = EditorDocumentUri::from_file_path(path.clone()) else {
                        continue;
                    };
                    if seen.contains(&uri) {
                        continue;
                    }
                    let Ok(text) = fs::read_to_string(&path) else {
                        continue;
                    };
                    let Ok(document) = EditorDocument::new(uri.clone(), 0, text) else {
                        continue;
                    };
                    seen.insert(uri.clone());
                    documents.push((uri, document));
                }
            }
        }

        Ok(documents)
    }

    /// The snapshot to complete from at `position`. A statement that is still
    /// being typed often hides every name of the package, so then the buffer
    /// is analyzed once more without it.
    fn completion_snapshot(
        &mut self,
        uri: &EditorDocumentUri,
        document: &EditorDocument,
        position: LspPosition,
        snapshot: Arc<semantic::SemanticSnapshot>,
    ) -> EditorResult<Arc<semantic::SemanticSnapshot>> {
        let has_errors = snapshot.compiler_diagnostics.iter();
        let has_errors = has_errors
            .filter(|found| found.severity == fol_diagnostics::Severity::Error)
            .count()
            > 0;
        let Some(without) = completion_helpers::without_statement_at(&document.text, position)
            .filter(|_| has_errors)
        else {
            return Ok(snapshot);
        };
        if let Some(known) = &self.unfinished {
            if known.document_text.as_ref() == without
                && known.source_document_path == document.path.as_path()
            {
                return Ok(Arc::clone(known));
            }
        }
        let mut repaired = document.clone();
        repaired.text = without;
        let mapping = self.document_mapping(document, uri)?;
        let opened = self.session.documents.iter().map(|(_, opened)| opened);
        let opened: Vec<_> = opened.filter(|other| other.path != document.path).collect();
        let found = analysis::analyze_document_semantics_with_options(
            &repaired,
            &mapping,
            opened.into_iter().chain([&repaired]),
            true,
        )?;
        if found.resolved_workspace.is_none() {
            return Ok(snapshot);
        }
        let found = Arc::new(found);
        self.unfinished = Some(Arc::clone(&found));
        Ok(found)
    }

    pub fn completion(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
        context: Option<&LspCompletionContext>,
    ) -> EditorResult<LspCompletionList> {
        let document = self.open_document(uri)?.clone();
        let position = scalar_position_for_document(&document, position)?;
        if asm::is_asm_path(document.path.as_path()) {
            let snapshot = self.semantic_snapshot(uri, &document)?;
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            return Ok(LspCompletionList {
                is_incomplete: false,
                items: asm::completion_asm_document(&document, cached, position)
                    .into_iter()
                    .map(editor_completion_to_lsp)
                    .collect(),
            });
        }
        if completion_cursor_is_protected(&document, position) {
            return Ok(LspCompletionList {
                is_incomplete: false,
                items: Vec::new(),
            });
        }
        let completion_context = completion_context_with_lsp(&document, position, context);
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let inline_asm_items = snapshot
            .current_program()
            .zip(snapshot.analyzed_path.as_deref())
            .and_then(|(program, path)| {
                asm::completion_inline_asm_in_fol(&document, program, path, position)
            })
            .or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|last| {
                        let program = last.current_program()?;
                        let path = last.analyzed_path.as_deref()?;
                        asm::completion_inline_asm_in_fol(&document, program, path, position)
                    })
            });
        if let Some(items) = inline_asm_items {
            return Ok(LspCompletionList {
                is_incomplete: false,
                items: items.into_iter().map(editor_completion_to_lsp).collect(),
            });
        }
        let snapshot = self.completion_snapshot(uri, &document, position, snapshot)?;
        let mut hypotheses = Vec::new();
        if matches!(
            completion_context,
            completion_helpers::CompletionContext::ProofTactic {
                name_position: false
            }
        ) {
            if let Some(proved) = self.last_proved.get(uri.as_str()) {
                let drift = drift::Drift::between(&proved.document_text, &document.text);
                hypotheses = proved.proof_hypothesis_completion_items(drift.near_old(position));
            }
        }
        let mut raw_items = snapshot.completion_items(
            &document,
            position,
            completion_context.clone(),
            Some(&self.session.documents),
        );
        if !hypotheses.is_empty() {
            raw_items.splice(0..0, hypotheses);
            raw_items = completion_helpers::dedupe_completion_items(raw_items);
        }
        if snapshot.resolved_workspace.is_none() {
            if let Some(last_good) = self.session.last_good_snapshots.get(uri.as_str()) {
                let old = last_good.analyzed_document(&document)?;
                let position = drift::Drift::between(&old.text, &document.text).near_old(position);
                let known = last_good.completion_items(
                    &old,
                    position,
                    completion_context,
                    Some(&self.session.documents),
                );
                raw_items = completion_helpers::dedupe_completion_items(
                    known.into_iter().chain(raw_items).collect(),
                );
            }
        }
        Ok(LspCompletionList {
            is_incomplete: false,
            items: raw_items
                .into_iter()
                .map(editor_completion_to_lsp)
                .collect(),
        })
    }

    pub fn resolve_completion_item(&mut self, item: LspCompletionItem) -> LspCompletionItem {
        semantic::resolve_completion_item_with_session(&self.session, item)
    }

    pub fn type_definition(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspLocation>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut location = snapshot.type_definition_at(position);
        if let Some(location) = location.as_mut() {
            location_to_utf16(&self.session, location);
        }
        Ok(location)
    }

    pub fn implementation(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Vec<LspLocation>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut locations = snapshot.implementations_at(position);
        for location in &mut locations {
            location_to_utf16(&self.session, location);
        }
        Ok(locations)
    }

    pub fn document_highlights(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Vec<LspDocumentHighlight>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut highlights = if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            asm::document_highlights_asm_document(&document, cached, position)
        } else {
            snapshot.document_highlights_at(&document, position)
        };
        for highlight in &mut highlights {
            if let Some(range) =
                crate::positions::scalar_range_to_utf16(&document.text, highlight.range)
            {
                highlight.range = range;
            }
        }
        Ok(highlights)
    }

    pub fn prepare_rename(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspPrepareRenameResult>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut result = if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            asm::prepare_rename_asm_document(&document, cached, position)
        } else {
            rename::prepare(self, &document, &snapshot, position)
        };
        if let Some(result) = result.as_mut() {
            if let Some(range) =
                crate::positions::scalar_range_to_utf16(&document.text, result.range)
            {
                result.range = range;
            }
        }
        Ok(result)
    }

    pub fn folding_ranges(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<Vec<LspFoldingRange>> {
        let document = self.open_document(uri)?.clone();
        let snapshot = self.semantic_snapshot(uri, &document)?;
        if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            return Ok(asm::folding_ranges_asm_document(&document, cached));
        }
        Ok(snapshot.folding_ranges(&document))
    }

    pub fn selection_ranges(
        &mut self,
        uri: &EditorDocumentUri,
        positions: &[LspPosition],
    ) -> EditorResult<Vec<LspSelectionRange>> {
        let document = self.open_document(uri)?.clone();
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut selections = Vec::with_capacity(positions.len());
        for &position in positions {
            let Ok(scalar_pos) = scalar_position_for_document(&document, position) else {
                let clamped = LspRange {
                    start: position,
                    end: position,
                };
                selections.push(LspSelectionRange {
                    range: clamped,
                    parent: None,
                });
                continue;
            };
            let mut single = snapshot.selection_ranges(&document, &[scalar_pos]);
            if let Some(mut selection) = single.pop() {
                selection_range_to_utf16(&document.text, &mut selection);
                selections.push(selection);
            }
        }
        Ok(selections)
    }

    pub fn inlay_hints(
        &mut self,
        uri: &EditorDocumentUri,
        range: LspRange,
    ) -> EditorResult<Vec<LspInlayHint>> {
        let document = self.open_document(uri)?.clone();
        let range = scalar_range_for_document(&document, range)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut hints = if asm::is_asm_path(document.path.as_path()) {
            asm::inlay_hints_asm_document(&document, snapshot.asm_snapshot.as_ref(), range)
        } else if snapshot.resolved_workspace.is_some() {
            let mut hints = snapshot.inlay_hints(&document, range);
            if snapshot.typed_workspace.is_none() {
                if let Some(last_good) = self.session.last_good_snapshots.get(uri.as_str()) {
                    let mut typed = last_good.typed_inlay_hints(&document, range);
                    typed.iter_mut().for_each(|hint| hint.text_edits.clear());
                    hints.extend(typed);
                }
            }
            hints
        } else if let Some(last_good) = self.session.last_good_snapshots.get(uri.as_str()) {
            let max_line = document.text.split('\n').count().saturating_sub(1) as u32;
            last_good
                .inlay_hints(&document, range)
                .into_iter()
                .filter(|h| h.position.line <= max_line)
                .map(|mut h| {
                    h.text_edits.clear();
                    h
                })
                .collect()
        } else {
            Vec::new()
        };
        for hint in &mut hints {
            if let Some(position) =
                crate::positions::scalar_position_to_utf16(&document.text, hint.position)
            {
                hint.position = position;
            }
            for edit in &mut hint.text_edits {
                if let Some(edit_range) =
                    crate::positions::scalar_range_to_utf16(&document.text, edit.range)
                {
                    edit.range = edit_range;
                }
            }
        }
        Ok(hints)
    }

    pub fn code_lenses(&mut self, uri: &EditorDocumentUri) -> EditorResult<Vec<LspCodeLens>> {
        let document = self.open_document(uri)?.clone();
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut lenses = if asm::is_asm_path(document.path.as_path()) {
            asm::code_lenses_asm_document(&document, snapshot.asm_snapshot.as_ref())
        } else if snapshot.resolved_workspace.is_some() {
            snapshot.code_lenses(uri.as_str())
        } else if let Some(last_good) = self.session.last_good_snapshots.get(uri.as_str()) {
            let max_line = document.text.split('\n').count().saturating_sub(1) as u32;
            last_good
                .code_lenses(uri.as_str())
                .into_iter()
                .filter(|l| l.range.start.line <= max_line)
                .collect()
        } else {
            Vec::new()
        };
        for lens in &mut lenses {
            if let Some(range) = crate::positions::scalar_range_to_utf16(&document.text, lens.range)
            {
                lens.range = range;
            }
        }
        Ok(lenses)
    }

    pub fn document_links(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<Vec<LspDocumentLink>> {
        let document = self.open_document(uri)?.clone();
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut links = snapshot.document_links(&document);
        for link in &mut links {
            if let Some(range) = crate::positions::scalar_range_to_utf16(&document.text, link.range)
            {
                link.range = range;
            }
        }
        Ok(links)
    }

    pub fn execute_command(
        &mut self,
        command: &str,
        arguments: &[fol_json::Value],
    ) -> EditorResult<fol_json::Value> {
        let uri_arg = arguments.first().and_then(|v| v.as_str());
        let name_arg = arguments.get(1).and_then(|v| v.as_str());
        match command {
            "fol.proof.goals" => {
                let Some(uri_str) = uri_arg else {
                    return Ok(fol_json::Value::Null);
                };
                let uri = EditorDocumentUri::parse(uri_str)?;
                let snapshot = self.snapshot_for_uri(&uri)?;
                let Some((_, program)) = snapshot.current_resolved_package() else {
                    return Ok(fol_json::Value::Null);
                };
                let target_file = snapshot
                    .analyzed_path
                    .as_deref()
                    .map(|p| p.to_string_lossy().to_string());
                let target_sym = program.all_symbols().find(|s| {
                    s.kind == fol_resolver::SymbolKind::Theorem
                        && name_arg.is_none_or(|n| s.name == n)
                        && target_file.as_deref().is_none_or(|f| {
                            s.origin.as_ref().and_then(|o| o.file.as_deref()) == Some(f)
                        })
                });
                let Some(origin) = target_sym.and_then(|s| s.origin.as_ref()) else {
                    return Ok(fol_json::Value::Null);
                };
                let pos = LspPosition {
                    line: origin.line.saturating_sub(1) as u32,
                    character: origin.column.saturating_sub(1) as u32,
                };
                serialize_result(&snapshot.proof_goals_at(pos))
            }
            "fol.std.implementations" => {
                let Some(uri_str) = uri_arg else {
                    return Ok(fol_json::json!([]));
                };
                let uri = EditorDocumentUri::parse(uri_str)?;
                let snapshot = self.snapshot_for_uri(&uri)?;
                let Some((_, program)) = snapshot.current_resolved_package() else {
                    return Ok(fol_json::json!([]));
                };
                let target_file = snapshot
                    .analyzed_path
                    .as_deref()
                    .map(|p| p.to_string_lossy().to_string());
                let target_sym = program.all_symbols().find(|s| {
                    s.kind == fol_resolver::SymbolKind::Standard
                        && name_arg.is_none_or(|n| s.name == n)
                        && target_file.as_deref().is_none_or(|f| {
                            s.origin.as_ref().and_then(|o| o.file.as_deref()) == Some(f)
                        })
                });
                let Some(origin) = target_sym.and_then(|s| s.origin.as_ref()) else {
                    return Ok(fol_json::json!([]));
                };
                let pos = LspPosition {
                    line: origin.line.saturating_sub(1) as u32,
                    character: origin.column.saturating_sub(1) as u32,
                };
                let mut locations = snapshot.implementations_at(pos);
                for loc in &mut locations {
                    location_to_utf16(&self.session, loc);
                }
                serialize_result(&locations)
            }
            "fol.contract.info" => {
                let Some(uri_str) = uri_arg else {
                    return Ok(fol_json::Value::Null);
                };
                let uri = EditorDocumentUri::parse(uri_str)?;
                let snapshot = self.snapshot_for_uri(&uri)?;
                let Some((package, program)) = snapshot.current_resolved_package() else {
                    return Ok(fol_json::Value::Null);
                };
                let target_file = snapshot
                    .analyzed_path
                    .as_deref()
                    .map(|p| p.to_string_lossy().to_string());
                let target_sym = program.all_symbols().find(|s| {
                    s.kind == fol_resolver::SymbolKind::Routine
                        && name_arg.is_none_or(|n| s.name == n)
                        && target_file.as_deref().is_none_or(|f| {
                            s.origin.as_ref().and_then(|o| o.file.as_deref()) == Some(f)
                        })
                });
                let status = target_sym
                    .and_then(|s| snapshot.routine_contract_code_lens_title(s))
                    .or_else(|| {
                        let sym = target_sym?;
                        let typed_pkg = snapshot
                            .typed_workspace
                            .as_ref()?
                            .package(&package.identity)?;
                        let log_sig = typed_pkg.program.log_signature(sym.id)?;
                        let (stratum, rec_label) = typed_pkg
                            .program
                            .logic()
                            .and_then(|logic| {
                                let rel = logic.relation_of(sym.id)?;
                                let checked = logic.checked();
                                let stratum = checked.stratum(rel);
                                let recursive = checked.component(rel).is_some_and(|c| c.recursive);
                                Some((
                                    stratum,
                                    if recursive {
                                        "recursive"
                                    } else {
                                        "non-recursive"
                                    },
                                ))
                            })
                            .unwrap_or((0, "non-recursive"));
                        Some(format!(
                            "⊢ log (stratum {stratum} · {rec_label} · arity {})",
                            log_sig.arity()
                        ))
                    });
                Ok(fol_json::json!({
                    "routine": name_arg.unwrap_or_default(),
                    "status": status.unwrap_or_default(),
                }))
            }
            "fol.asm.inspect" => {
                let Some(uri_str) = uri_arg else {
                    return Ok(fol_json::Value::Null);
                };
                let uri = EditorDocumentUri::parse(uri_str)?;
                let snapshot = self.snapshot_for_uri(&uri)?;
                if let Some(asm_snap) = snapshot.asm_snapshot.as_ref() {
                    let funcs: Vec<fol_json::Value> = asm_snap
                        .module
                        .functions()
                        .zip(asm_snap.report.functions.iter())
                        .filter(|(f, _)| name_arg.is_none_or(|n| n.is_empty() || f.name == n))
                        .map(|(f, a)| {
                            fol_json::json!({
                                "name": f.name,
                                "arch": f.arch.to_string(),
                                "bytes": asm_snap.assembled_sizes.get(&f.name).copied().unwrap_or(0),
                                "instructions": a.instruction_count,
                                "abi_compliant": a.abi_compliant,
                                "clobbered": a.callee_saved_clobbered,
                                "stack_delta": a.net_stack_delta,
                            })
                        })
                        .collect();
                    return Ok(fol_json::json!({ "functions": funcs }));
                }
                let lenses = snapshot.code_lenses(uri.as_str());
                let summaries: Vec<String> = lenses
                    .into_iter()
                    .filter_map(|l| l.command)
                    .filter(|c| {
                        c.command == "fol.asm.inspect"
                            && name_arg.is_none_or(|n| {
                                n.is_empty()
                                    || c.arguments
                                        .get(1)
                                        .and_then(|v| v.as_str())
                                        .is_some_and(|a| a == n)
                                    || c.title.contains(n)
                            })
                    })
                    .map(|c| c.title)
                    .collect();
                Ok(fol_json::json!({ "summaries": summaries }))
            }
            other => Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                format!("unknown executeCommand '{other}'"),
            )),
        }
    }

    fn snapshot_for_uri(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<Arc<semantic::SemanticSnapshot>> {
        if let Some(document) = self.session.documents.get(uri).cloned() {
            return self.semantic_snapshot(uri, &document);
        }
        let path = uri.to_file_path()?;
        let text = fs::read_to_string(&path).map_err(|error| {
            EditorError::new(
                EditorErrorKind::InvalidDocumentPath,
                format!("failed to read '{}': {error}", path.display()),
            )
        })?;
        let document = EditorDocument::new(uri.clone(), 0, text)?;
        self.semantic_snapshot(uri, &document)
    }

    fn convert_range_for_uri(&self, uri_str: &str, range: &mut LspRange) {
        if let Some(uri) = canonical_file_uri(uri_str) {
            if let Some(text) = source_text_for_uri(&self.session, &uri) {
                if let Some(converted) = crate::positions::scalar_range_to_utf16(&text, *range) {
                    *range = converted;
                }
            }
        }
    }

    fn convert_call_hierarchy_item(&self, item: &mut LspCallHierarchyItem) {
        self.convert_range_for_uri(&item.uri, &mut item.range);
        self.convert_range_for_uri(&item.uri, &mut item.selection_range);
    }

    fn convert_type_hierarchy_item(&self, item: &mut LspTypeHierarchyItem) {
        self.convert_range_for_uri(&item.uri, &mut item.range);
        self.convert_range_for_uri(&item.uri, &mut item.selection_range);
    }

    pub fn prepare_call_hierarchy(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<Vec<LspCallHierarchyItem>>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut items = snapshot.prepare_call_hierarchy(position);
        if let Some(list) = items.as_mut() {
            for item in list {
                self.convert_call_hierarchy_item(item);
            }
        }
        Ok(items)
    }

    pub fn call_hierarchy_incoming(
        &mut self,
        item: &LspCallHierarchyItem,
    ) -> EditorResult<Vec<LspCallHierarchyIncomingCall>> {
        let uri = EditorDocumentUri::parse(&item.uri)?;
        let snapshot = self.snapshot_for_uri(&uri)?;
        let mut calls = snapshot.call_hierarchy_incoming(item);
        for call in &mut calls {
            self.convert_call_hierarchy_item(&mut call.from);
            let from_uri = call.from.uri.clone();
            for range in &mut call.from_ranges {
                self.convert_range_for_uri(&from_uri, range);
            }
        }
        Ok(calls)
    }

    pub fn call_hierarchy_outgoing(
        &mut self,
        item: &LspCallHierarchyItem,
    ) -> EditorResult<Vec<LspCallHierarchyOutgoingCall>> {
        let uri = EditorDocumentUri::parse(&item.uri)?;
        let snapshot = self.snapshot_for_uri(&uri)?;
        let mut calls = snapshot.call_hierarchy_outgoing(item);
        for call in &mut calls {
            self.convert_call_hierarchy_item(&mut call.to);
            for range in &mut call.from_ranges {
                self.convert_range_for_uri(&item.uri, range);
            }
        }
        Ok(calls)
    }

    pub fn prepare_type_hierarchy(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<Vec<LspTypeHierarchyItem>>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        let mut items = snapshot.prepare_type_hierarchy(position);
        if let Some(list) = items.as_mut() {
            for item in list {
                self.convert_type_hierarchy_item(item);
            }
        }
        Ok(items)
    }

    pub fn type_hierarchy_supertypes(
        &mut self,
        item: &LspTypeHierarchyItem,
    ) -> EditorResult<Vec<LspTypeHierarchyItem>> {
        let uri = EditorDocumentUri::parse(&item.uri)?;
        let snapshot = self.snapshot_for_uri(&uri)?;
        let mut items = snapshot.type_hierarchy_supertypes(item);
        for entry in &mut items {
            self.convert_type_hierarchy_item(entry);
        }
        Ok(items)
    }

    pub fn type_hierarchy_subtypes(
        &mut self,
        item: &LspTypeHierarchyItem,
    ) -> EditorResult<Vec<LspTypeHierarchyItem>> {
        let uri = EditorDocumentUri::parse(&item.uri)?;
        let snapshot = self.snapshot_for_uri(&uri)?;
        let mut items = snapshot.type_hierarchy_subtypes(item);
        for entry in &mut items {
            self.convert_type_hierarchy_item(entry);
        }
        Ok(items)
    }

    fn encoded_tokens(
        &mut self,
        uri: &EditorDocumentUri,
        document: &EditorDocument,
    ) -> EditorResult<Vec<u32>> {
        let snapshot = self.semantic_snapshot(uri, document)?;
        let last_good = self.session.last_good_snapshots.get(uri.as_str());
        if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot
                .asm_snapshot
                .as_ref()
                .or_else(|| last_good.and_then(|last| last.asm_snapshot.as_ref()));
            return Ok(asm::semantic_tokens_asm_document(document, cached));
        }
        let source = match last_good {
            Some(last_good) if snapshot.resolved_workspace.is_none() => last_good,
            _ => &snapshot,
        };
        Ok(source.semantic_tokens(&document.text))
    }

    pub fn semantic_tokens(&mut self, uri: &EditorDocumentUri) -> EditorResult<LspSemanticTokens> {
        let document = self.open_document(uri)?.clone();
        let data = self.encoded_tokens(uri, &document)?;
        Ok(LspSemanticTokens {
            data: crate::positions::scalar_semantic_tokens_to_utf16(&document.text, &data)
                .unwrap_or(data),
        })
    }

    pub fn semantic_tokens_range(
        &mut self,
        uri: &EditorDocumentUri,
        range: LspRange,
    ) -> EditorResult<LspSemanticTokens> {
        let document = self.open_document(uri)?.clone();
        let range = scalar_range_for_document(&document, range)?;
        let full = self.encoded_tokens(uri, &document)?;
        let mut filtered = Vec::new();
        let mut line = 0u32;
        let mut col = 0u32;
        let mut prev_out_line = 0u32;
        let mut prev_out_col = 0u32;
        for chunk in full.chunks_exact(5) {
            let dl = chunk[0];
            let dc = chunk[1];
            let len = chunk[2];
            let tt = chunk[3];
            let mods = chunk[4];
            line += dl;
            col = if dl == 0 { col + dc } else { dc };
            if line < range.start.line || line > range.end.line {
                continue;
            }
            if line == range.start.line && col + len <= range.start.character {
                continue;
            }
            if line == range.end.line && col >= range.end.character {
                continue;
            }
            let out_dl = line - prev_out_line;
            let out_dc = if out_dl == 0 { col - prev_out_col } else { col };
            filtered.extend_from_slice(&[out_dl, out_dc, len, tt, mods]);
            prev_out_line = line;
            prev_out_col = col;
        }
        Ok(LspSemanticTokens {
            data: crate::positions::scalar_semantic_tokens_to_utf16(&document.text, &filtered)
                .unwrap_or(filtered),
        })
    }

    pub fn on_type_formatting(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
        ch: &str,
        options: FormatOptions,
    ) -> EditorResult<Vec<crate::LspTextEdit>> {
        let document = self.open_document(uri)?.clone();
        if asm::is_asm_path(document.path.as_path()) {
            return Ok(Vec::new());
        }
        let position = scalar_position_for_document(&document, position)?;
        if ch == "\n" {
            return Ok(crate::format::on_type_newline_edits(
                &document.text,
                position.line,
                options,
            ));
        }
        let start_line = if ch == "}" {
            let scan = crate::source_scan::scan_source(&document.text);
            let raw_lines: Vec<&str> = document.text.split('\n').collect();
            let masked_lines: Vec<&str> = scan.masked_code.split('\n').collect();
            let raw_cursor_line = raw_lines.get(position.line as usize).copied().unwrap_or("");
            let cursor_line = masked_lines
                .get(position.line as usize)
                .copied()
                .unwrap_or("");
            let cursor_bytes = cursor_line.as_bytes();
            let byte_col = raw_cursor_line
                .char_indices()
                .nth(position.character as usize)
                .map(|(b, _)| b)
                .unwrap_or(raw_cursor_line.len())
                .min(cursor_bytes.len());
            let close_byte = if byte_col > 0 && cursor_bytes[byte_col - 1] == b'}' {
                byte_col - 1
            } else if byte_col < cursor_bytes.len() && cursor_bytes[byte_col] == b'}' {
                byte_col
            } else {
                return Ok(Vec::new());
            };
            let mut depth = 0i32;
            let mut open_line = position.line;
            for l in (0..=position.line as usize).rev() {
                if let Some(masked) = masked_lines.get(l) {
                    let bytes = masked.as_bytes();
                    let limit = if l == position.line as usize {
                        (close_byte + 1).min(bytes.len())
                    } else {
                        bytes.len()
                    };
                    for &b in bytes[..limit].iter().rev() {
                        if b == b'}' {
                            depth += 1;
                        } else if b == b'{' {
                            depth -= 1;
                            if depth <= 0 {
                                open_line = l as u32;
                                break;
                            }
                        }
                    }
                    if depth <= 0 {
                        break;
                    }
                }
            }
            open_line
        } else {
            position.line
        };
        let range = LspRange {
            start: LspPosition {
                line: start_line,
                character: 0,
            },
            end: LspPosition {
                line: position.line,
                character: u32::MAX / 2,
            },
        };
        Ok(range_formatting_edits(&document.text, range, options))
    }

    pub fn linked_editing_ranges(
        &mut self,
        uri: &EditorDocumentUri,
        position: LspPosition,
    ) -> EditorResult<Option<LspLinkedEditingRanges>> {
        let document = self.open_document(uri)?.clone();
        let position = name_position_for_document(&document, position)?;
        let snapshot = self.semantic_snapshot(uri, &document)?;
        if asm::is_asm_path(document.path.as_path()) {
            let cached = snapshot.asm_snapshot.as_ref().or_else(|| {
                self.session
                    .last_good_snapshots
                    .get(uri.as_str())
                    .and_then(|s| s.asm_snapshot.as_ref())
            });
            if asm::prepare_rename_asm_document(&document, cached, position).is_none() {
                return Ok(None);
            }
            let locs = asm::references_asm_document(&document, cached, position, true);
            if locs.len() < 2 {
                return Ok(None);
            }
            let ranges = locs
                .into_iter()
                .map(|loc| {
                    crate::positions::scalar_range_to_utf16(&document.text, loc.range)
                        .unwrap_or(loc.range)
                })
                .collect();
            return Ok(Some(LspLinkedEditingRanges {
                ranges,
                word_pattern: Some("[A-Za-z0-9_.$]+".to_string()),
            }));
        }
        let Some(symbol_id) = snapshot.symbol_at_position(position) else {
            return Ok(None);
        };
        let Some((_, program)) = snapshot.current_resolved_package() else {
            return Ok(None);
        };
        let Some(symbol) = program.symbol(symbol_id) else {
            return Ok(None);
        };
        if symbol.name == "self" || symbol.origin.is_none() {
            return Ok(None);
        }
        if !matches!(
            symbol.kind,
            fol_resolver::SymbolKind::ValueBinding
                | fol_resolver::SymbolKind::LabelBinding
                | fol_resolver::SymbolKind::DestructureBinding
                | fol_resolver::SymbolKind::Parameter
                | fol_resolver::SymbolKind::Capture
                | fol_resolver::SymbolKind::LoopBinder
                | fol_resolver::SymbolKind::RollingBinder
        ) {
            return Ok(None);
        }
        if matches!(
            symbol.visibility,
            Some(fol_parser::ast::ParsedDeclVisibility::Exported)
        ) {
            return Ok(None);
        }
        let target_uri = uri.as_str();
        let Ok(target) = snapshot.target_of(&names::Meaning::Symbol(symbol_id)) else {
            return Ok(None);
        };
        let found = snapshot.occurrences(&target);
        let mut files = found.iter().map(|(site, _, _)| names::uri_of(&site.file));
        if files.any(|file| file != target_uri) {
            return Ok(None);
        }
        let ranges: Vec<LspRange> = found
            .into_iter()
            .map(|(site, length, _)| {
                let range = names::name_range(&site, length);
                crate::positions::scalar_range_to_utf16(&document.text, range).unwrap_or(range)
            })
            .collect();
        if ranges.len() < 2 {
            return Ok(None);
        }
        if ranges.iter().any(|r| r.start.line != r.end.line) {
            return Ok(None);
        }
        let first_len = ranges[0]
            .end
            .character
            .saturating_sub(ranges[0].start.character);
        if first_len == 0
            || ranges
                .iter()
                .any(|r| r.end.character.saturating_sub(r.start.character) != first_len)
        {
            return Ok(None);
        }
        let mut sorted = ranges.clone();
        sorted.sort_by_key(|r| (r.start.line, r.start.character));
        if sorted.windows(2).any(|w| {
            w[0].end.line > w[1].start.line
                || (w[0].end.line == w[1].start.line && w[0].end.character > w[1].start.character)
        }) {
            return Ok(None);
        }
        Ok(Some(LspLinkedEditingRanges {
            ranges,
            word_pattern: Some("[A-Za-z_][A-Za-z0-9_]*".to_string()),
        }))
    }

    pub fn document_diagnostic(
        &mut self,
        uri: &EditorDocumentUri,
    ) -> EditorResult<LspDocumentDiagnosticReport> {
        self.document_diagnostic_with_previous(uri, None)
    }

    pub fn document_diagnostic_with_previous(
        &mut self,
        uri: &EditorDocumentUri,
        previous_result_id: Option<&str>,
    ) -> EditorResult<LspDocumentDiagnosticReport> {
        let document = self.open_document(uri)?.clone();
        let mut items = self.diagnostic_snapshot(uri, &document)?;
        self.semantic_snapshot(uri, &document)?.await_verdicts();
        let known = self
            .published_diagnostics_by_document
            .iter()
            .filter(|(owner, _)| owner.as_str() != uri.as_str())
            .map(|(_, groups)| groups)
            .chain(self.proof_states.iter().map(|state| &state.diagnostics))
            .filter_map(|groups| groups.get(uri.as_str()));
        items.extend(known.flatten().cloned());
        let items = dedup_lsp_diagnostics(items);
        let result_id = compute_diagnostic_result_id(uri.as_str(), document.version, &items);
        if previous_result_id == Some(result_id.as_str()) {
            return Ok(LspDocumentDiagnosticReport {
                kind: "unchanged".to_string(),
                result_id: Some(result_id),
                items: None,
            });
        }
        Ok(LspDocumentDiagnosticReport {
            kind: "full".to_string(),
            result_id: Some(result_id),
            items: Some(items),
        })
    }

    fn open_document(&self, uri: &EditorDocumentUri) -> EditorResult<&EditorDocument> {
        self.session.documents.get(uri).ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::DocumentNotOpen,
                format!("document '{}' is not open", uri.as_str()),
            )
        })
    }

    fn document_mapping(
        &mut self,
        document: &EditorDocument,
        uri: &EditorDocumentUri,
    ) -> EditorResult<EditorWorkspaceMapping> {
        if let Some(mapping) = self.session.mappings.get(uri.as_str()) {
            return Ok(mapping.clone());
        }
        let mapping = self.cached_document_mapping(document.path.as_path())?;
        if self.session.documents.get(uri).is_some() {
            self.session
                .mappings
                .insert(uri.as_str().to_string(), mapping.clone());
        }
        Ok(mapping)
    }

    fn cached_document_mapping(
        &mut self,
        path: &std::path::Path,
    ) -> EditorResult<EditorWorkspaceMapping> {
        let absolute = crate::workspace::canonical_document_path(path)?;
        let directory = absolute.parent().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidDocumentPath,
                format!("document '{}' has no parent directory", absolute.display()),
            )
        })?;
        let roots = self.cached_workspace_roots(directory);
        let build_override = roots.package_root.as_deref().and_then(|package_root| {
            let build_path = package_root.join("build.fol");
            let canonical_build = build_path.canonicalize().ok();
            self.session.documents.iter().find_map(|(_, doc)| {
                let doc_path = doc.path.as_path();
                if doc_path == build_path
                    || canonical_build.as_deref().is_some_and(|canon| {
                        doc_path == canon || doc_path.canonicalize().ok().as_deref() == Some(canon)
                    })
                {
                    Some(doc.text.clone())
                } else {
                    None
                }
            })
        });
        crate::workspace::map_document_workspace_with_build_source(
            &absolute,
            &self.session.config,
            build_override.as_deref(),
        )
    }

    fn cached_workspace_roots(&mut self, directory: &std::path::Path) -> EditorWorkspaceRoots {
        if let Some(roots) = self.session.workspace_roots.get(directory) {
            return roots.clone();
        }
        let roots = discover_workspace_roots(directory, &self.session.config);
        self.session
            .workspace_roots
            .insert(directory.to_path_buf(), roots.clone());
        roots
    }

    fn semantic_snapshot(
        &mut self,
        uri: &EditorDocumentUri,
        document: &EditorDocument,
    ) -> EditorResult<Arc<semantic::SemanticSnapshot>> {
        if let Some(cached) = self.session.semantic_snapshots.get(uri.as_str()) {
            if cached.document_version == document.version {
                return Ok(Arc::clone(&cached.snapshot));
            }
        }

        let mapping = self.document_mapping(document, uri)?;
        let is_open = self.session.documents.get(uri).is_some();
        let mut snapshot = analysis::analyze_document_semantics_with_options(
            document,
            &mapping,
            self.session.documents.iter().map(|(_, opened)| opened),
            self.session.config.async_proofs,
        )?;
        if is_open {
            self.attach_proofs(uri, &mapping, &mut snapshot);
        }
        let snapshot = Arc::new(snapshot);
        if is_open {
            self.schedule_proofs(&snapshot);
            let is_typed = snapshot.typed_workspace.is_some() && !snapshot.has_type_errors;
            let has_typed = self
                .session
                .last_good_snapshots
                .get(uri.as_str())
                .is_some_and(|last_good| last_good.typed_workspace.is_some());
            let is_first = snapshot.resolved_workspace.is_some() && !has_typed;
            if is_typed || is_first || snapshot.asm_snapshot.is_some() {
                self.session
                    .last_good_snapshots
                    .insert(uri.as_str().to_string(), Arc::clone(&snapshot));
            }
            self.session.semantic_snapshots.insert(
                uri.as_str().to_string(),
                analysis::CachedSemanticSnapshot {
                    document_version: document.version,
                    snapshot: Arc::clone(&snapshot),
                },
            );
        }
        Ok(snapshot)
    }

    fn diagnostic_snapshot(
        &mut self,
        uri: &EditorDocumentUri,
        document: &EditorDocument,
    ) -> EditorResult<Vec<crate::LspDiagnostic>> {
        if let Some(cached) = self.session.diagnostic_snapshots.get(uri.as_str()) {
            if cached.document_version == document.version {
                return Ok(cached.diagnostics.clone());
            }
        }

        // Diagnostics come from the same compiler-backed analysis as every
        // semantic request, so build (and cache) the shared semantic snapshot
        // once and reuse it for both.
        analysis::note_diagnostic_snapshot_build();
        let snapshot = self.semantic_snapshot(uri, document)?;
        let mut diagnostics = snapshot.diagnostics.clone();
        for diagnostic in &mut diagnostics {
            for related in &mut diagnostic.related_information {
                related.location.uri = snapshot.map_analyzed_uri_to_source(&related.location.uri);
            }
            diagnostic_to_utf16(&self.session, document, diagnostic);
        }
        diagnostics = dedup_lsp_diagnostics(diagnostics);
        self.session.diagnostic_snapshots.insert(
            uri.as_str().to_string(),
            analysis::CachedDiagnosticSnapshot {
                document_version: document.version,
                diagnostics: diagnostics.clone(),
            },
        );
        Ok(diagnostics)
    }
}

/// The hover at `position` of `document`, which is the text that
/// `active_snapshot` was made from.
fn hover_in(
    active_snapshot: &semantic::SemanticSnapshot,
    document: &EditorDocument,
    position: LspPosition,
) -> Option<LspHover> {
    let current_line = document.line_slice(position.line).map(|(_, line)| line);
    let raw_fallback_allowed = !crate::source_scan::position_is_protected(&document.text, position);
    let word_span = current_line.and_then(|line| word_span_at_position(line, position.character));
    let word_at_position = word_span.as_ref().map(|(_, _, word)| word.clone());
    let named = active_snapshot.name_at(position).and_then(|name| {
        let hover = match &name.meaning {
            names::Meaning::Symbol(symbol_id) => {
                let scope = active_snapshot.scope_at_position(position);
                let scope = scope.map(|(_, scope)| scope);
                active_snapshot.hover_for_symbol(*symbol_id, position, scope)?
            }
            other => LspHover {
                contents: active_snapshot.hover_for_meaning(other)?,
                range: None,
            },
        };
        Some(LspHover {
            range: Some(name.range),
            ..hover
        })
    });
    let mut hit =
        named.or_else(|| active_snapshot.hover_member_or_intrinsic_at(document, position));
    let is_vague = |hit: &LspHover| hit.contents.contains(": unknown");
    if raw_fallback_allowed && hit.as_ref().is_none_or(is_vague) {
        hit = active_snapshot.build_hover_at(document, position).or(hit);
    }
    if hit.is_none() && raw_fallback_allowed && word_at_position.as_deref() == Some("edf") {
        hit = Some(LspHover {
            contents: "edf: error-only defer (runs on recoverable error exit only)".to_string(),
            range: None,
        });
    }
    if hit.is_none() && raw_fallback_allowed && word_at_position.as_deref() == Some("mux") {
        hit = current_line
            .zip(word_span.as_ref())
            .and_then(|(line, role_span)| {
                // `name: mux[T]` (the current spelling).
                let (character, operand) = mux_type_operand(line, role_span)?;
                active_snapshot.hover_for_mutex_binding(
                    LspPosition {
                        line: position.line,
                        character,
                    },
                    &operand,
                )
            });
    }
    if hit.is_none() && raw_fallback_allowed && word_at_position.as_deref() == Some("async") {
        hit = current_line
            .zip(word_span.as_ref())
            .and_then(|(line, (start, _, _))| {
                identifier_positions_before(line, *start)
                    .into_iter()
                    .find_map(|character| {
                        active_snapshot.hover_for_processor_pipe_stage(
                            LspPosition {
                                line: position.line,
                                character,
                            },
                            "async",
                        )
                    })
            })
            .or_else(|| {
                Some(LspHover {
                    contents: "| async: spawns an OS thread; yields an eventual (internal type)"
                        .to_string(),
                    range: None,
                })
            });
    }
    if hit.is_none() && raw_fallback_allowed && word_at_position.as_deref() == Some("await") {
        hit = current_line
            .zip(word_span.as_ref())
            .and_then(|(line, (start, _, _))| {
                identifier_positions_before(line, *start)
                    .into_iter()
                    .find_map(|character| {
                        active_snapshot.hover_for_processor_pipe_stage(
                            LspPosition {
                                line: position.line,
                                character,
                            },
                            "await",
                        )
                    })
            })
            .or_else(|| {
                Some(LspHover {
                    contents: "| await: blocks for the eventual value".to_string(),
                    range: None,
                })
            });
    }
    let spawn_marker_at_position = current_line.is_some_and(|line| {
        line.match_indices("[>]").any(|(byte_offset, marker)| {
            let start = line[..byte_offset].chars().count() as u32;
            let end = start + marker.chars().count() as u32;
            position.character >= start && position.character <= end
        })
    });
    if hit.is_none() && raw_fallback_allowed && spawn_marker_at_position {
        hit = Some(LspHover {
            contents: "[>]: spawns a task (joined at process exit)".to_string(),
            range: None,
        });
    }
    if hit.is_none()
        && raw_fallback_allowed
        && matches!(word_at_position.as_deref(), Some("tx" | "rx"))
    {
        let endpoint = word_at_position.as_deref().unwrap_or_default();
        hit = current_line
            .zip(word_span.as_ref())
            .and_then(|(line, role_span)| {
                let (character, _) = bracket_role_operand(line, role_span, false)?;
                active_snapshot.hover_for_channel_endpoint(
                    LspPosition {
                        line: position.line,
                        character,
                    },
                    endpoint,
                )
            });
    }
    // The deref op is the bracket form `[drf]operand`; a hover anywhere on
    // the `[drf]` marker resolves the dereference of the operand after `]`.
    let deref_operand_char = current_line.and_then(|line| {
        line.match_indices("[drf]")
            .find_map(|(byte_offset, marker)| {
                let start = line[..byte_offset].chars().count() as u32;
                let end = start + marker.chars().count() as u32;
                (position.character >= start && position.character <= end).then_some(end)
            })
    });
    if hit.is_none() && raw_fallback_allowed {
        if let Some(operand_char) = deref_operand_char {
            hit = current_line
                .and_then(|line| identifier_position_after(line, operand_char as usize))
                .and_then(|character| {
                    active_snapshot.hover_for_dereference(LspPosition {
                        line: position.line,
                        character,
                    })
                });
        }
    }
    if hit.is_none() {
        hit = active_snapshot.hover_inline_asm(document, position);
    }
    if hit.is_none() && raw_fallback_allowed {
        hit = active_snapshot.hover_proof_tactic_at(position);
    }
    if hit.is_none() && raw_fallback_allowed {
        hit = active_snapshot.hover_for_expression_at(position);
    }
    let owned_type_site = current_line
        .map(|line| {
            let prefix = line
                .chars()
                .take(position.character as usize)
                .collect::<String>();
            prefix
                .trim_end_matches(|character: char| character.is_alphanumeric() || character == '_')
                .ends_with('@')
        })
        .unwrap_or(false);
    if raw_fallback_allowed && owned_type_site {
        if let Some(hover) = hit.as_mut() {
            hover
                .contents
                .push_str(" (owned heap type; allocation requires memo+)");
        }
    }
    hit
}

fn definition_in(
    snapshot: &semantic::SemanticSnapshot,
    document: &EditorDocument,
    position: LspPosition,
) -> Option<LspLocation> {
    let declared = snapshot
        .name_at(position)
        .and_then(|name| snapshot.declaration_of(&name.meaning))
        .or_else(|| snapshot.clause_definition_at(&document.text, position));
    if declared.is_some() || snapshot.name_at(position).is_some() {
        return declared;
    }
    let program = snapshot.current_program()?;
    let analyzed_path = snapshot.analyzed_path.as_deref()?;
    asm::definition_inline_asm_in_fol(document, program, analyzed_path, position)
}

fn compute_diagnostic_result_id(uri: &str, version: i32, items: &[crate::LspDiagnostic]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    mix(uri.as_bytes());
    mix(&version.to_le_bytes());
    for item in items {
        mix(item.code.as_bytes());
        mix(item.message.as_bytes());
        mix(&item.range.start.line.to_le_bytes());
        mix(&item.range.start.character.to_le_bytes());
        mix(&item.range.end.line.to_le_bytes());
        mix(&item.range.end.character.to_le_bytes());
    }
    format!("v{version}-{hash:016x}")
}

fn snapshot_misses_workspace_files(
    snapshot: &semantic::SemanticSnapshot,
    discovered_files: &[PathBuf],
) -> bool {
    let Some(resolved) = snapshot.resolved_workspace.as_ref() else {
        return false;
    };
    let analyzed_root = snapshot
        .analyzed_analysis_root
        .canonicalize()
        .unwrap_or_else(|_| snapshot.analyzed_analysis_root.clone());
    let source_root = snapshot
        .source_analysis_root
        .canonicalize()
        .unwrap_or_else(|_| snapshot.source_analysis_root.clone());
    for package in resolved.packages() {
        if !matches!(
            package.identity.source_kind,
            fol_resolver::PackageSourceKind::Entry | fol_resolver::PackageSourceKind::Local
        ) {
            continue;
        }
        let pkg_analyzed_root = Path::new(&package.prepared.identity.canonical_root);
        let pkg_source_root = pkg_analyzed_root
            .strip_prefix(&analyzed_root)
            .ok()
            .map(|rel| source_root.join(rel))
            .unwrap_or_else(|| pkg_analyzed_root.to_path_buf());
        let known_files: BTreeSet<PathBuf> = package
            .program
            .source_units
            .iter()
            .map(|unit| {
                let p = Path::new(&unit.path);
                let canon = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                canon
                    .strip_prefix(&analyzed_root)
                    .ok()
                    .map(|rel| source_root.join(rel))
                    .unwrap_or(canon)
            })
            .collect();
        for file in discovered_files {
            if file.starts_with(&pkg_source_root) && !known_files.contains(file) {
                return true;
            }
        }
    }
    false
}

fn is_workspace_configuration(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "build.fol" | "fol.work.yaml" | ".git"))
}

fn same_diagnostic_context(a: &EditorWorkspaceMapping, b: &EditorWorkspaceMapping) -> bool {
    a.package_root.is_some()
        && a.package_root == b.package_root
        && a.analysis_root == b.analysis_root
        && a.artifact_source_scope == b.artifact_source_scope
        && a.active_fol_model == b.active_fol_model
        && a.active_internal_standard_aliases == b.active_internal_standard_aliases
        && a.c_import_aliases == b.c_import_aliases
        && a.c_surface == b.c_surface
        && !a.fol_model_scope_unresolved
        && !b.fol_model_scope_unresolved
        && !is_workspace_configuration(&a.document_path)
        && !is_workspace_configuration(&b.document_path)
}

fn collect_fol_files(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    fn visit(
        dir: &std::path::Path,
        visited: &mut std::collections::HashSet<std::path::PathBuf>,
        out: &mut Vec<std::path::PathBuf>,
    ) {
        let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if !visited.insert(canon) {
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.starts_with('.') || matches!(name, "target" | "result" | "node_modules")
                    {
                        continue;
                    }
                }
                visit(&path, visited, out);
            } else if path.extension().is_some_and(|ext| ext == "fol") {
                out.push(path);
            }
        }
    }

    let mut visited = std::collections::HashSet::new();
    let mut files = Vec::new();
    visit(root, &mut visited, &mut files);
    files.sort();
    files
}

#[cfg(test)]
mod tests;
