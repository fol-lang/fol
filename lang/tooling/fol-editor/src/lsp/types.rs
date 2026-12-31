use crate::{LspDiagnostic, LspPosition, LspRange};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonRpcId {
    Number(i64),
    String(String),
}
fol_json::json_enum! {
    #[untagged]
    JsonRpcId {
        Number: "Number" (_),
        String: "String" (_),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    pub method: String,
    pub params: Option<fol_json::Value>,
}
fol_json::json_struct! {
    JsonRpcRequest {
        jsonrpc: "jsonrpc",
        id: "id",
        method: "method",
        params: "params" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcNotification {
    pub jsonrpc: String,
    pub method: String,
    pub params: Option<fol_json::Value>,
}
fol_json::json_struct! {
    JsonRpcNotification {
        jsonrpc: "jsonrpc",
        method: "method",
        params: "params" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: JsonRpcId,
    pub result: Option<fol_json::Value>,
    pub error: Option<JsonRpcError>,
}
fol_json::json_struct! {
    JsonRpcResponse {
        jsonrpc: "jsonrpc",
        id: "id",
        result: "result" [default, skip_if = Option::is_none],
        error: "error" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
}
fol_json::json_struct! {
    JsonRpcError {
        code: "code",
        message: "message",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerInfo {
    pub name: String,
    pub version: String,
}
fol_json::json_struct! {
    LspServerInfo {
        name: "name",
        version: "version",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextDocumentSyncOptions {
    pub open_close: bool,
    pub change: u8,
    pub save: Option<bool>,
}
fol_json::json_struct! {
    LspTextDocumentSyncOptions {
        open_close: "openClose",
        change: "change",
        save: "save" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerCapabilities {
    pub position_encoding: String,
    pub text_document_sync: LspTextDocumentSyncOptions,
    pub hover_provider: bool,
    pub definition_provider: bool,
    pub document_symbol_provider: bool,
    pub workspace_symbol_provider: Option<bool>,
    pub document_formatting_provider: Option<bool>,
    pub document_range_formatting_provider: Option<bool>,
    pub document_on_type_formatting_provider: Option<LspDocumentOnTypeFormattingOptions>,
    pub code_action_provider: Option<bool>,
    pub signature_help_provider: Option<LspSignatureHelpOptions>,
    pub references_provider: Option<bool>,
    pub rename_provider: Option<LspRenameOptions>,
    pub semantic_tokens_provider: Option<LspSemanticTokensOptions>,
    pub completion_provider: Option<LspCompletionOptions>,
    pub type_definition_provider: Option<bool>,
    pub implementation_provider: Option<bool>,
    pub document_highlight_provider: Option<bool>,
    pub folding_range_provider: Option<bool>,
    pub selection_range_provider: Option<bool>,
    pub linked_editing_range_provider: Option<bool>,
    pub inlay_hint_provider: Option<bool>,
    pub code_lens_provider: Option<LspCodeLensOptions>,
    pub document_link_provider: Option<LspDocumentLinkOptions>,
    pub call_hierarchy_provider: Option<bool>,
    pub type_hierarchy_provider: Option<bool>,
    pub diagnostic_provider: Option<LspDiagnosticOptions>,
    pub execute_command_provider: Option<LspExecuteCommandOptions>,
    pub experimental: Option<LspExperimentalCapabilities>,
}
fol_json::json_struct! {
    LspServerCapabilities {
        position_encoding: "positionEncoding",
        text_document_sync: "textDocumentSync",
        hover_provider: "hoverProvider",
        definition_provider: "definitionProvider",
        document_symbol_provider: "documentSymbolProvider",
        workspace_symbol_provider: "workspaceSymbolProvider" [default, skip_if = Option::is_none],
        document_formatting_provider: "documentFormattingProvider" [default, skip_if = Option::is_none],
        document_range_formatting_provider: "documentRangeFormattingProvider" [default, skip_if = Option::is_none],
        document_on_type_formatting_provider: "documentOnTypeFormattingProvider" [default, skip_if = Option::is_none],
        code_action_provider: "codeActionProvider" [default, skip_if = Option::is_none],
        signature_help_provider: "signatureHelpProvider" [default, skip_if = Option::is_none],
        references_provider: "referencesProvider" [default, skip_if = Option::is_none],
        rename_provider: "renameProvider" [default, skip_if = Option::is_none],
        semantic_tokens_provider: "semanticTokensProvider" [default, skip_if = Option::is_none],
        completion_provider: "completionProvider" [default, skip_if = Option::is_none],
        type_definition_provider: "typeDefinitionProvider" [default, skip_if = Option::is_none],
        implementation_provider: "implementationProvider" [default, skip_if = Option::is_none],
        document_highlight_provider: "documentHighlightProvider" [default, skip_if = Option::is_none],
        folding_range_provider: "foldingRangeProvider" [default, skip_if = Option::is_none],
        selection_range_provider: "selectionRangeProvider" [default, skip_if = Option::is_none],
        linked_editing_range_provider: "linkedEditingRangeProvider" [default, skip_if = Option::is_none],
        inlay_hint_provider: "inlayHintProvider" [default, skip_if = Option::is_none],
        code_lens_provider: "codeLensProvider" [default, skip_if = Option::is_none],
        document_link_provider: "documentLinkProvider" [default, skip_if = Option::is_none],
        call_hierarchy_provider: "callHierarchyProvider" [default, skip_if = Option::is_none],
        type_hierarchy_provider: "typeHierarchyProvider" [default, skip_if = Option::is_none],
        diagnostic_provider: "diagnosticProvider" [default, skip_if = Option::is_none],
        execute_command_provider: "executeCommandProvider" [default, skip_if = Option::is_none],
        experimental: "experimental" [default, skip_if = Option::is_none],
    }
}

/// Server requests outside the LSP specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspExperimentalCapabilities {
    /// `fol/goals`: the proof goals at a position inside a theorem.
    pub fol_goals: bool,
}
fol_json::json_struct! {
    LspExperimentalCapabilities {
        fol_goals: "folGoals" [default],
    }
}

/// `fol/goals` parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspProofGoalsParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
}
fol_json::json_struct! {
    LspProofGoalsParams {
        text_document: "textDocument",
        position: "position",
    }
}

/// One hypothesis line of a proof goal: names that share a type, and the type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspProofHypothesis {
    pub names: String,
    pub ty: String,
}
fol_json::json_struct! {
    LspProofHypothesis {
        names: "names",
        ty: "type",
    }
}

/// One open proof goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspProofGoal {
    pub hypotheses: Vec<LspProofHypothesis>,
    pub target: String,
}
fol_json::json_struct! {
    LspProofGoal {
        hypotheses: "hypotheses",
        target: "target",
    }
}

/// The `fol/goals` result: the goals before and after the tactic at the position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspProofGoals {
    /// The theorem's full FOL path.
    pub theorem: String,
    pub goals: Vec<LspProofGoal>,
    pub goals_before: Vec<LspProofGoal>,
    pub goals_after: Vec<LspProofGoal>,
    pub status: String,
    /// The goals as `fol tool proof goals` prints them.
    pub rendered: String,
}
fol_json::json_struct! {
    LspProofGoals {
        theorem: "theorem",
        goals: "goals",
        goals_before: "goalsBefore" [default],
        goals_after: "goalsAfter" [default],
        status: "status" [default],
        rendered: "rendered",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionOptions {
    pub trigger_characters: Vec<String>,
    pub resolve_provider: bool,
}
fol_json::json_struct! {
    LspCompletionOptions {
        trigger_characters: "triggerCharacters" [default, skip_if = Vec::is_empty],
        resolve_provider: "resolveProvider" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureHelpOptions {
    pub trigger_characters: Vec<String>,
}
fol_json::json_struct! {
    LspSignatureHelpOptions {
        trigger_characters: "triggerCharacters" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSemanticTokensLegend {
    pub token_types: Vec<String>,
    pub token_modifiers: Vec<String>,
}
fol_json::json_struct! {
    LspSemanticTokensLegend {
        token_types: "tokenTypes",
        token_modifiers: "tokenModifiers" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSemanticTokensOptions {
    pub legend: LspSemanticTokensLegend,
    pub full: bool,
    pub range: Option<bool>,
}
fol_json::json_struct! {
    LspSemanticTokensOptions {
        legend: "legend",
        full: "full",
        range: "range" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSemanticTokensRangeParams {
    pub text_document: LspTextDocumentIdentifier,
    pub range: LspRange,
}
fol_json::json_struct! {
    LspSemanticTokensRangeParams {
        text_document: "textDocument",
        range: "range",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentOnTypeFormattingOptions {
    pub first_trigger_character: String,
    pub more_trigger_character: Vec<String>,
}
fol_json::json_struct! {
    LspDocumentOnTypeFormattingOptions {
        first_trigger_character: "firstTriggerCharacter",
        more_trigger_character: "moreTriggerCharacter" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentOnTypeFormattingParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
    pub ch: String,
}
fol_json::json_struct! {
    LspDocumentOnTypeFormattingParams {
        text_document: "textDocument",
        position: "position",
        ch: "ch",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspLinkedEditingRangeParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
}
fol_json::json_struct! {
    LspLinkedEditingRangeParams {
        text_document: "textDocument",
        position: "position",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspLinkedEditingRanges {
    pub ranges: Vec<LspRange>,
    pub word_pattern: Option<String>,
}
fol_json::json_struct! {
    LspLinkedEditingRanges {
        ranges: "ranges",
        word_pattern: "wordPattern" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDiagnosticOptions {
    pub inter_file_dependencies: bool,
    pub workspace_diagnostics: bool,
}
fol_json::json_struct! {
    LspDiagnosticOptions {
        inter_file_dependencies: "interFileDependencies",
        workspace_diagnostics: "workspaceDiagnostics",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentDiagnosticParams {
    pub text_document: LspTextDocumentIdentifier,
    pub previous_result_id: Option<String>,
}
fol_json::json_struct! {
    LspDocumentDiagnosticParams {
        text_document: "textDocument",
        previous_result_id: "previousResultId" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentDiagnosticReport {
    pub kind: String,
    pub result_id: Option<String>,
    pub items: Vec<LspDiagnostic>,
    pub related_documents: std::collections::BTreeMap<String, LspDocumentDiagnosticReport>,
}
fol_json::json_struct! {
    LspDocumentDiagnosticReport {
        kind: "kind",
        result_id: "resultId" [default, skip_if = Option::is_none],
        items: "items" [default, skip_if = Vec::is_empty],
        related_documents: "relatedDocuments" [default, skip_if = std::collections::BTreeMap::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspWorkspaceFolder {
    pub uri: String,
    pub name: String,
}
fol_json::json_struct! {
    LspWorkspaceFolder {
        uri: "uri",
        name: "name" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInitializeParams {
    pub root_uri: Option<String>,
    pub root_path: Option<String>,
    pub workspace_folders: Option<Vec<LspWorkspaceFolder>>,
}
fol_json::json_struct! {
    LspInitializeParams {
        root_uri: "rootUri" [default, skip_if = Option::is_none],
        root_path: "rootPath" [default, skip_if = Option::is_none],
        workspace_folders: "workspaceFolders" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInitializeResult {
    pub capabilities: LspServerCapabilities,
    pub server_info: LspServerInfo,
}
fol_json::json_struct! {
    LspInitializeResult {
        capabilities: "capabilities",
        server_info: "serverInfo",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextDocumentItem {
    pub uri: String,
    pub language_id: String,
    pub version: i32,
    pub text: String,
}
fol_json::json_struct! {
    LspTextDocumentItem {
        uri: "uri",
        language_id: "languageId",
        version: "version",
        text: "text",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspVersionedTextDocumentIdentifier {
    pub uri: String,
    pub version: i32,
}
fol_json::json_struct! {
    LspVersionedTextDocumentIdentifier {
        uri: "uri",
        version: "version",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextDocumentContentChangeEvent {
    pub range: Option<LspRange>,
    pub range_length: Option<u32>,
    pub text: String,
}
fol_json::json_struct! {
    LspTextDocumentContentChangeEvent {
        range: "range" [default, skip_if = Option::is_none],
        range_length: "rangeLength" [default, skip_if = Option::is_none],
        text: "text",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDidOpenTextDocumentParams {
    pub text_document: LspTextDocumentItem,
}
fol_json::json_struct! {
    LspDidOpenTextDocumentParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDidChangeTextDocumentParams {
    pub text_document: LspVersionedTextDocumentIdentifier,
    pub content_changes: Vec<LspTextDocumentContentChangeEvent>,
}
fol_json::json_struct! {
    LspDidChangeTextDocumentParams {
        text_document: "textDocument",
        content_changes: "contentChanges",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDidCloseTextDocumentParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspDidCloseTextDocumentParams {
        text_document: "textDocument",
    }
}

#[derive(Debug)]
pub(super) struct LspWatchedFilesParams {
    pub(super) changes: Vec<LspWatchedFile>,
}
fol_json::json_struct! {
    #[de_only]
    LspWatchedFilesParams {
        changes: "changes",
    }
}

#[derive(Debug)]
pub(super) struct LspWatchedFile {
    pub(super) uri: String,
}
fol_json::json_struct! {
    #[de_only]
    LspWatchedFile {
        uri: "uri",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspPublishDiagnosticsParams {
    pub uri: String,
    pub diagnostics: Vec<LspDiagnostic>,
}
fol_json::json_struct! {
    LspPublishDiagnosticsParams {
        uri: "uri",
        diagnostics: "diagnostics",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextDocumentIdentifier {
    pub uri: String,
}
fol_json::json_struct! {
    LspTextDocumentIdentifier {
        uri: "uri",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspHoverParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
}
fol_json::json_struct! {
    LspHoverParams {
        text_document: "textDocument",
        position: "position",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDefinitionParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
}
fol_json::json_struct! {
    LspDefinitionParams {
        text_document: "textDocument",
        position: "position",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureHelpParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
}
fol_json::json_struct! {
    LspSignatureHelpParams {
        text_document: "textDocument",
        position: "position",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspReferenceContext {
    pub include_declaration: bool,
}
fol_json::json_struct! {
    LspReferenceContext {
        include_declaration: "includeDeclaration",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspReferenceParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
    pub context: LspReferenceContext,
}
fol_json::json_struct! {
    LspReferenceParams {
        text_document: "textDocument",
        position: "position",
        context: "context",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspRenameParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
    pub new_name: String,
}
fol_json::json_struct! {
    LspRenameParams {
        text_document: "textDocument",
        position: "position",
        new_name: "newName",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSemanticTokensParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspSemanticTokensParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentSymbolParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspDocumentSymbolParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspWorkspaceSymbolParams {
    pub query: String,
}
fol_json::json_struct! {
    LspWorkspaceSymbolParams {
        query: "query",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentFormattingParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspDocumentFormattingParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LspCodeActionContext {
    pub diagnostics: Vec<LspDiagnostic>,
    pub only: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct LspCodeActionContextWire {
    diagnostics: Option<Vec<LspDiagnostic>>,
    only: Option<Vec<String>>,
}
fol_json::json_struct! {
    LspCodeActionContextWire {
        diagnostics: "diagnostics" [default, skip_if = Option::is_none],
        only: "only" [default, skip_if = Option::is_none],
    }
}

impl fol_json::ToJson for LspCodeActionContext {
    fn to_json(&self, out: &mut fol_json::Writer) {
        let wire = LspCodeActionContextWire {
            diagnostics: (!self.diagnostics.is_empty()).then(|| self.diagnostics.clone()),
            only: (!self.only.is_empty()).then(|| self.only.clone()),
        };
        wire.to_json(out);
    }
}

impl fol_json::FromJson for LspCodeActionContext {
    fn from_json(input: &mut fol_json::Reader<'_>) -> fol_json::Result<Self> {
        let wire = LspCodeActionContextWire::from_json(input)?;
        Ok(Self {
            diagnostics: wire.diagnostics.unwrap_or_default(),
            only: wire.only.unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeActionParams {
    pub text_document: LspTextDocumentIdentifier,
    pub range: LspRange,
    pub context: LspCodeActionContext,
}
fol_json::json_struct! {
    LspCodeActionParams {
        text_document: "textDocument",
        range: "range",
        context: "context",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionContext {
    pub trigger_kind: Option<u8>,
    pub trigger_character: Option<String>,
}
fol_json::json_struct! {
    LspCompletionContext {
        trigger_kind: "triggerKind" [default, skip_if = Option::is_none],
        trigger_character: "triggerCharacter" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionParams {
    pub text_document: LspTextDocumentIdentifier,
    pub position: LspPosition,
    pub context: Option<LspCompletionContext>,
}
fol_json::json_struct! {
    LspCompletionParams {
        text_document: "textDocument",
        position: "position",
        context: "context" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionList {
    pub is_incomplete: bool,
    pub items: Vec<LspCompletionItem>,
}
fol_json::json_struct! {
    LspCompletionList {
        is_incomplete: "isIncomplete",
        items: "items",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCompletionItem {
    pub label: String,
    pub kind: u8,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    pub insert_text: Option<String>,
    pub insert_text_format: Option<u8>,
    pub additional_text_edits: Vec<LspTextEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LspCompletionItemWire {
    label: String,
    kind: u8,
    detail: Option<String>,
    documentation: Option<LspMarkupContent>,
    sort_text: Option<String>,
    filter_text: Option<String>,
    insert_text: Option<String>,
    insert_text_format: Option<u8>,
    additional_text_edits: Vec<LspTextEdit>,
}
fol_json::json_struct! {
    LspCompletionItemWire {
        label: "label",
        kind: "kind",
        detail: "detail" [default, skip_if = Option::is_none],
        documentation: "documentation" [default, skip_if = Option::is_none],
        sort_text: "sortText" [default, skip_if = Option::is_none],
        filter_text: "filterText" [default, skip_if = Option::is_none],
        insert_text: "insertText" [default, skip_if = Option::is_none],
        insert_text_format: "insertTextFormat" [default, skip_if = Option::is_none],
        additional_text_edits: "additionalTextEdits" [default, skip_if = Vec::is_empty],
    }
}

impl fol_json::ToJson for LspCompletionItem {
    fn to_json(&self, out: &mut fol_json::Writer) {
        let wire = LspCompletionItemWire {
            label: self.label.clone(),
            kind: self.kind,
            detail: self.detail.clone(),
            documentation: self.documentation.as_ref().map(|value| LspMarkupContent {
                kind: "markdown".to_string(),
                value: value.clone(),
            }),
            sort_text: self.sort_text.clone(),
            filter_text: self.filter_text.clone(),
            insert_text: self.insert_text.clone(),
            insert_text_format: self.insert_text_format,
            additional_text_edits: self.additional_text_edits.clone(),
        };
        wire.to_json(out);
    }
}

impl fol_json::FromJson for LspCompletionItem {
    fn from_json(input: &mut fol_json::Reader<'_>) -> fol_json::Result<Self> {
        let value = fol_json::Value::from_json(input)?;
        let Some(map) = value.as_object() else {
            return Err(fol_json::Error::custom("expected completion item object"));
        };
        let label = map
            .get("label")
            .and_then(fol_json::Value::as_str)
            .ok_or_else(|| fol_json::Error::missing_field("label"))?
            .to_string();
        let kind = map
            .get("kind")
            .and_then(|v| fol_json::from_value::<u8>(v.clone()).ok())
            .unwrap_or(1);
        let detail = map
            .get("detail")
            .and_then(fol_json::Value::as_str)
            .map(str::to_string);
        let documentation = match map.get("documentation") {
            Some(fol_json::Value::String(text)) => Some(text.clone()),
            Some(fol_json::Value::Object(markup)) => markup
                .get("value")
                .and_then(fol_json::Value::as_str)
                .map(str::to_string),
            _ => None,
        };
        let sort_text = map
            .get("sortText")
            .and_then(fol_json::Value::as_str)
            .map(str::to_string);
        let filter_text = map
            .get("filterText")
            .and_then(fol_json::Value::as_str)
            .map(str::to_string);
        let insert_text = map
            .get("insertText")
            .and_then(fol_json::Value::as_str)
            .map(str::to_string);
        let insert_text_format = map
            .get("insertTextFormat")
            .and_then(|v| fol_json::from_value::<u8>(v.clone()).ok());
        let additional_text_edits = map
            .get("additionalTextEdits")
            .and_then(|v| fol_json::from_value::<Vec<LspTextEdit>>(v.clone()).ok())
            .unwrap_or_default();
        Ok(Self {
            label,
            kind,
            detail,
            documentation,
            sort_text,
            filter_text,
            insert_text,
            insert_text_format,
            additional_text_edits,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EditorCompletionItem {
    pub label: String,
    pub kind: u8,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
}
fol_json::json_struct! {
    EditorCompletionItem {
        label: "label",
        kind: "kind",
        detail: "detail" [default, skip_if = Option::is_none],
        insert_text: "insertText" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureHelp {
    pub signatures: Vec<LspSignatureInformation>,
    pub active_signature: Option<u32>,
    pub active_parameter: Option<u32>,
}
fol_json::json_struct! {
    LspSignatureHelp {
        signatures: "signatures",
        active_signature: "activeSignature" [default, skip_if = Option::is_none],
        active_parameter: "activeParameter" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSignatureInformation {
    pub label: String,
    pub parameters: Vec<LspParameterInformation>,
}
fol_json::json_struct! {
    LspSignatureInformation {
        label: "label",
        parameters: "parameters" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspParameterInformation {
    pub label: String,
}
fol_json::json_struct! {
    LspParameterInformation {
        label: "label",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspMarkupContent {
    pub kind: String,
    pub value: String,
}
fol_json::json_struct! {
    LspMarkupContent {
        kind: "kind",
        value: "value",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspHover {
    pub contents: String,
    pub range: Option<LspRange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LspHoverWire {
    contents: LspMarkupContent,
    range: Option<LspRange>,
}
fol_json::json_struct! {
    LspHoverWire {
        contents: "contents",
        range: "range" [default, skip_if = Option::is_none],
    }
}

impl fol_json::ToJson for LspHover {
    fn to_json(&self, out: &mut fol_json::Writer) {
        let wire = LspHoverWire {
            contents: LspMarkupContent {
                kind: "markdown".to_string(),
                value: self.contents.clone(),
            },
            range: self.range,
        };
        wire.to_json(out);
    }
}

impl fol_json::FromJson for LspHover {
    fn from_json(input: &mut fol_json::Reader<'_>) -> fol_json::Result<Self> {
        let value = fol_json::Value::from_json(input)?;
        let Some(map) = value.as_object() else {
            return Err(fol_json::Error::custom("expected hover object"));
        };
        let contents = match map.get("contents") {
            Some(fol_json::Value::String(text)) => text.clone(),
            Some(fol_json::Value::Object(markup)) => markup
                .get("value")
                .and_then(fol_json::Value::as_str)
                .ok_or_else(|| fol_json::Error::missing_field("value"))?
                .to_string(),
            _ => return Err(fol_json::Error::missing_field("contents")),
        };
        let range = match map.get("range") {
            Some(fol_json::Value::Null) | None => None,
            Some(other) => Some(fol_json::from_value(other.clone())?),
        };
        Ok(Self { contents, range })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentSymbol {
    pub name: String,
    pub kind: u8,
    pub range: LspRange,
    pub selection_range: LspRange,
    pub children: Vec<LspDocumentSymbol>,
}
fol_json::json_struct! {
    LspDocumentSymbol {
        name: "name",
        kind: "kind",
        range: "range",
        selection_range: "selectionRange",
        children: "children" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspWorkspaceSymbol {
    pub name: String,
    pub kind: u8,
    pub location: crate::LspLocation,
    pub container_name: Option<String>,
}
fol_json::json_struct! {
    LspWorkspaceSymbol {
        name: "name",
        kind: "kind",
        location: "location",
        container_name: "containerName" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextEdit {
    pub range: LspRange,
    pub new_text: String,
}
fol_json::json_struct! {
    LspTextEdit {
        range: "range",
        new_text: "newText",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspWorkspaceEdit {
    pub changes: std::collections::BTreeMap<String, Vec<LspTextEdit>>,
}
fol_json::json_struct! {
    LspWorkspaceEdit {
        changes: "changes",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeAction {
    pub title: String,
    pub kind: String,
    pub diagnostics: Vec<LspDiagnostic>,
    pub is_preferred: Option<bool>,
    pub edit: LspWorkspaceEdit,
}
fol_json::json_struct! {
    LspCodeAction {
        title: "title",
        kind: "kind",
        diagnostics: "diagnostics" [default, skip_if = Vec::is_empty],
        is_preferred: "isPreferred" [default, skip_if = Option::is_none],
        edit: "edit",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSemanticTokens {
    pub data: Vec<u32>,
}
fol_json::json_struct! {
    LspSemanticTokens {
        data: "data",
    }
}

// ---- Tier 1/2 navigation, annotation, and structural features ----

/// `textDocument/documentHighlight` result item. `kind`: 1=Text, 2=Read, 3=Write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentHighlight {
    pub range: LspRange,
    pub kind: Option<u8>,
}
fol_json::json_struct! {
    LspDocumentHighlight {
        range: "range",
        kind: "kind" [default, skip_if = Option::is_none],
    }
}

/// `textDocument/prepareRename` result (range + placeholder form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspPrepareRenameResult {
    pub range: LspRange,
    pub placeholder: String,
}
fol_json::json_struct! {
    LspPrepareRenameResult {
        range: "range",
        placeholder: "placeholder",
    }
}

/// `textDocument/foldingRange` result item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspFoldingRange {
    pub start_line: u32,
    pub start_character: Option<u32>,
    pub end_line: u32,
    pub end_character: Option<u32>,
    pub kind: Option<String>,
}
fol_json::json_struct! {
    LspFoldingRange {
        start_line: "startLine",
        start_character: "startCharacter" [default, skip_if = Option::is_none],
        end_line: "endLine",
        end_character: "endCharacter" [default, skip_if = Option::is_none],
        kind: "kind" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspFoldingRangeParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspFoldingRangeParams {
        text_document: "textDocument",
    }
}

/// `textDocument/selectionRange` result — a range plus its enclosing parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSelectionRange {
    pub range: LspRange,
    pub parent: Option<Box<LspSelectionRange>>,
}
fol_json::json_struct! {
    LspSelectionRange {
        range: "range",
        parent: "parent" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSelectionRangeParams {
    pub text_document: LspTextDocumentIdentifier,
    pub positions: Vec<LspPosition>,
}
fol_json::json_struct! {
    LspSelectionRangeParams {
        text_document: "textDocument",
        positions: "positions",
    }
}

/// `textDocument/inlayHint` result item. `kind`: 1=Type, 2=Parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInlayHint {
    pub position: LspPosition,
    pub label: String,
    pub kind: Option<u8>,
    pub tooltip: Option<String>,
    pub text_edits: Vec<LspTextEdit>,
    pub padding_left: bool,
    pub padding_right: bool,
}
fol_json::json_struct! {
    LspInlayHint {
        position: "position",
        label: "label",
        kind: "kind" [default, skip_if = Option::is_none],
        tooltip: "tooltip" [default, skip_if = Option::is_none],
        text_edits: "textEdits" [default, skip_if = Vec::is_empty],
        padding_left: "paddingLeft" [default, skip_if = std::ops::Not::not],
        padding_right: "paddingRight" [default, skip_if = std::ops::Not::not],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspInlayHintParams {
    pub text_document: LspTextDocumentIdentifier,
    pub range: LspRange,
}
fol_json::json_struct! {
    LspInlayHintParams {
        text_document: "textDocument",
        range: "range",
    }
}

/// Advertised as `renameProvider: { prepareProvider: true }` so clients issue
/// `textDocument/prepareRename` before renaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspRenameOptions {
    pub prepare_provider: bool,
}
fol_json::json_struct! {
    LspRenameOptions {
        prepare_provider: "prepareProvider",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeLensOptions {
    pub resolve_provider: bool,
}
fol_json::json_struct! {
    LspCodeLensOptions {
        resolve_provider: "resolveProvider" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeLensParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspCodeLensParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCommand {
    pub title: String,
    pub command: String,
    pub arguments: Vec<fol_json::Value>,
}
fol_json::json_struct! {
    LspCommand {
        title: "title",
        command: "command",
        arguments: "arguments" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCodeLens {
    pub range: LspRange,
    pub command: Option<LspCommand>,
}
fol_json::json_struct! {
    LspCodeLens {
        range: "range",
        command: "command" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentLinkOptions {
    pub resolve_provider: bool,
}
fol_json::json_struct! {
    LspDocumentLinkOptions {
        resolve_provider: "resolveProvider" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentLinkParams {
    pub text_document: LspTextDocumentIdentifier,
}
fol_json::json_struct! {
    LspDocumentLinkParams {
        text_document: "textDocument",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentLink {
    pub range: LspRange,
    pub target: Option<String>,
    pub tooltip: Option<String>,
}
fol_json::json_struct! {
    LspDocumentLink {
        range: "range",
        target: "target" [default, skip_if = Option::is_none],
        tooltip: "tooltip" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCallHierarchyItem {
    pub name: String,
    pub kind: u8,
    pub detail: Option<String>,
    pub uri: String,
    pub range: LspRange,
    pub selection_range: LspRange,
}
fol_json::json_struct! {
    LspCallHierarchyItem {
        name: "name",
        kind: "kind",
        detail: "detail" [default, skip_if = Option::is_none],
        uri: "uri",
        range: "range",
        selection_range: "selectionRange",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCallHierarchyIncomingCallsParams {
    pub item: LspCallHierarchyItem,
}
fol_json::json_struct! {
    LspCallHierarchyIncomingCallsParams {
        item: "item",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCallHierarchyIncomingCall {
    pub from: LspCallHierarchyItem,
    pub from_ranges: Vec<LspRange>,
}
fol_json::json_struct! {
    LspCallHierarchyIncomingCall {
        from: "from",
        from_ranges: "fromRanges",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCallHierarchyOutgoingCallsParams {
    pub item: LspCallHierarchyItem,
}
fol_json::json_struct! {
    LspCallHierarchyOutgoingCallsParams {
        item: "item",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspCallHierarchyOutgoingCall {
    pub to: LspCallHierarchyItem,
    pub from_ranges: Vec<LspRange>,
}
fol_json::json_struct! {
    LspCallHierarchyOutgoingCall {
        to: "to",
        from_ranges: "fromRanges",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTypeHierarchyItem {
    pub name: String,
    pub kind: u8,
    pub detail: Option<String>,
    pub uri: String,
    pub range: LspRange,
    pub selection_range: LspRange,
}
fol_json::json_struct! {
    LspTypeHierarchyItem {
        name: "name",
        kind: "kind",
        detail: "detail" [default, skip_if = Option::is_none],
        uri: "uri",
        range: "range",
        selection_range: "selectionRange",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspFormattingOptions {
    pub tab_size: u32,
    pub insert_spaces: bool,
}

#[derive(Debug, Clone, Default)]
struct LspFormattingOptionsWire {
    tab_size: Option<u32>,
    insert_spaces: Option<bool>,
}
fol_json::json_struct! {
    LspFormattingOptionsWire {
        tab_size: "tabSize" [default, skip_if = Option::is_none],
        insert_spaces: "insertSpaces" [default, skip_if = Option::is_none],
    }
}

impl fol_json::ToJson for LspFormattingOptions {
    fn to_json(&self, out: &mut fol_json::Writer) {
        let wire = LspFormattingOptionsWire {
            tab_size: Some(self.tab_size),
            insert_spaces: Some(self.insert_spaces),
        };
        wire.to_json(out);
    }
}

impl fol_json::FromJson for LspFormattingOptions {
    fn from_json(input: &mut fol_json::Reader<'_>) -> fol_json::Result<Self> {
        let wire = LspFormattingOptionsWire::from_json(input)?;
        let tab_size = match wire.tab_size {
            Some(0) | None => 4,
            Some(n) => n,
        };
        Ok(Self {
            tab_size,
            insert_spaces: wire.insert_spaces.unwrap_or(true),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDocumentRangeFormattingParams {
    pub text_document: LspTextDocumentIdentifier,
    pub range: LspRange,
    pub options: Option<LspFormattingOptions>,
}
fol_json::json_struct! {
    LspDocumentRangeFormattingParams {
        text_document: "textDocument",
        range: "range",
        options: "options" [default, skip_if = Option::is_none],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspExecuteCommandOptions {
    pub commands: Vec<String>,
}
fol_json::json_struct! {
    LspExecuteCommandOptions {
        commands: "commands" [default],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspExecuteCommandParams {
    pub command: String,
    pub arguments: Vec<fol_json::Value>,
}
fol_json::json_struct! {
    LspExecuteCommandParams {
        command: "command",
        arguments: "arguments" [default, skip_if = Vec::is_empty],
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTypeHierarchyItemParams {
    pub item: LspTypeHierarchyItem,
}
fol_json::json_struct! {
    LspTypeHierarchyItemParams {
        item: "item",
    }
}
