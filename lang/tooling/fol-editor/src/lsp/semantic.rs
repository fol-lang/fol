use crate::{
    diagnostic_to_lsp, location_to_range, EditorDocument, EditorDocumentUri, EditorError,
    EditorErrorKind, EditorResult, LspDiagnostic, LspLocation, LspPosition, LspRange, LspTextEdit,
    LspWorkspaceEdit,
};
use fol_intrinsics::IntrinsicSurface;
use fol_parser::ast::{AstNode, ParsedSourceUnitKind, SyntaxNodeId};
use fol_typecheck::{
    editor_builtin_type_names, editor_container_builtin_methods, editor_container_type_names,
    editor_implemented_intrinsics, editor_intrinsic_available_for_board, editor_model_capability,
    editor_processor_keyword_available_in_model, editor_processor_keyword_infos,
    editor_shell_type_names, editor_structured_type_infos, editor_type_family_available_in_model,
    EditorProcessorKeywordContext, EditorTypeFamily, TypecheckCapabilityModel,
};
use std::path::Path;
use std::path::PathBuf;

use super::completion_helpers::{
    completion_builtin_type_item, completion_intrinsic_item, completion_item_from_symbol,
    completion_namespace_item, completion_symbol_is_plain_top_level_candidate,
    completion_symbol_is_root_visible, current_routine_name, dedupe_completion_items,
    fallback_decl_name, fallback_items_from_package_dir, fallback_theorem_items,
    last_routine_header, mark_fallback_completion_items, position_to_offset, render_checked_type,
    render_symbol_kind, strip_routine_head_prefix, symbol_kind_code,
    symbol_visibility_matches_namespace_root, tactic_name_completion_items, CompletionContext,
    FALLBACK_ALIAS_PREFIXES, FALLBACK_ROUTINE_PREFIXES, FALLBACK_TYPE_PREFIXES,
};
use super::types::{
    EditorCompletionItem, LspCallHierarchyIncomingCall, LspCallHierarchyItem,
    LspCallHierarchyOutgoingCall, LspCodeLens, LspCommand, LspDocumentHighlight, LspDocumentLink,
    LspDocumentSymbol, LspFoldingRange, LspHover, LspInlayHint, LspParameterInformation,
    LspPrepareRenameResult, LspSelectionRange, LspSignatureHelp, LspSignatureInformation,
    LspTypeHierarchyItem, LspWorkspaceSymbol,
};

const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "function",
    "parameter",
    "variable",
    "method",
    "interface",
    "typeParameter",
    "label",
    "property",
    "enumMember",
    "macro",
];
const SEMANTIC_TOKEN_MODIFIERS: &[&str] =
    &["mutable", "async", "moved", "borrowed", "foreign", "erased"];

const MOD_MUTABLE: u32 = 1 << 0;
const MOD_MOVED: u32 = 1 << 2;
const MOD_BORROWED: u32 = 1 << 3;
const MOD_FOREIGN: u32 = 1 << 4;
const MOD_ERASED: u32 = 1 << 5;

pub(super) fn semantic_token_types() -> &'static [&'static str] {
    SEMANTIC_TOKEN_TYPES
}

pub(super) fn semantic_token_modifiers() -> &'static [&'static str] {
    SEMANTIC_TOKEN_MODIFIERS
}

#[derive(Debug)]
pub(crate) struct SemanticSnapshot {
    pub(super) source_analysis_root: PathBuf,
    pub(super) analyzed_analysis_root: PathBuf,
    pub(super) analyzed_path: Option<PathBuf>,
    pub(super) analyzed_package_root: Option<PathBuf>,
    pub(super) source_document_path: PathBuf,
    pub(super) source_package_root: Option<PathBuf>,
    pub(super) active_fol_model: Option<TypecheckCapabilityModel>,
    pub(super) active_internal_standard_aliases: Vec<String>,
    pub(super) fol_model_scope_unresolved: bool,
    pub(super) compiler_diagnostics: Vec<fol_diagnostics::Diagnostic>,
    pub(super) diagnostics: Vec<LspDiagnostic>,
    pub(super) resolved_workspace: Option<fol_resolver::ResolvedWorkspace>,
    pub(super) typed_workspace: Option<fol_typecheck::TypedWorkspace>,
    /// The checked C-import interfaces the workspace was resolved against.
    pub(super) c_imports: Vec<fol_abi::ImportedInterface>,
    /// The proof input of the analyzed package, when it declares erased
    /// declarations; collected during analysis.
    pub(super) proof_input: Option<fol_proof::front::ProofInput>,
    pub(super) proof_outcome: std::sync::Arc<super::proofs::ProofOutcomeCache>,
    pub(super) span_index: std::sync::OnceLock<super::analysis::SyntaxSpanIndex>,
    pub(super) asm_snapshot: Option<super::asm::AsmSnapshot>,
}

impl SemanticSnapshot {
    pub(super) fn map_analyzed_file_to_source(&self, file: &str) -> String {
        let analyzed = Path::new(file);
        if let Some(analyzed_pkg) = self.analyzed_package_root.as_deref() {
            if let Ok(rel_in_pkg) = analyzed.strip_prefix(analyzed_pkg.join(".fol/pkg")) {
                if let Some(first_comp) = rel_in_pkg.components().next() {
                    let alias = first_comp.as_os_str().to_string_lossy();
                    let alias_is_bundled_std = self
                        .active_internal_standard_aliases
                        .iter()
                        .any(|a| a == alias.as_ref());
                    let source_alias_exists = self
                        .source_package_root
                        .as_deref()
                        .is_some_and(|root| root.join(".fol/pkg").join(alias.as_ref()).exists());
                    if alias_is_bundled_std && !source_alias_exists {
                        if let Some(std_root) = fol_package::available_bundled_std_root() {
                            if let Ok(rest) = rel_in_pkg.strip_prefix(alias.as_ref()) {
                                return std_root.join(rest).to_string_lossy().to_string();
                            }
                        }
                    }
                }
            }
        }
        analyzed
            .strip_prefix(&self.analyzed_analysis_root)
            .ok()
            .map(|relative| self.source_analysis_root.join(relative))
            .unwrap_or_else(|| analyzed.to_path_buf())
            .to_string_lossy()
            .to_string()
    }

    pub(super) fn map_analyzed_uri_to_source(&self, uri: &str) -> String {
        EditorDocumentUri::parse(uri)
            .and_then(|uri| uri.to_file_path())
            .map(|path| self.map_analyzed_file_to_source(&path.to_string_lossy()))
            .map(PathBuf::from)
            .and_then(EditorDocumentUri::from_file_path)
            .map(|uri| uri.as_str().to_string())
            .unwrap_or_else(|_| uri.to_string())
    }

    /// Group every compiler diagnostic by its real source URI.
    ///
    /// Compiler analysis runs in a disposable overlay, while LSP clients must
    /// receive diagnostics for the original workspace files. Keep the current
    /// document and imported dependency diagnostics in one compiler-backed
    /// result, remap the retained overlay paths back to source paths, and let
    /// the server publish one notification per URI.
    pub(super) fn diagnostics_by_source_uri(
        &self,
    ) -> std::collections::BTreeMap<String, Vec<LspDiagnostic>> {
        let mut grouped = std::collections::BTreeMap::<String, Vec<LspDiagnostic>>::new();

        for diagnostic in &self.compiler_diagnostics {
            let Some(file) = diagnostic
                .primary_location()
                .and_then(|location| location.file.as_deref())
                .or_else(|| {
                    diagnostic
                        .labels
                        .first()
                        .and_then(|label| label.location.file.as_deref())
                })
            else {
                continue;
            };
            let source_path = PathBuf::from(self.map_analyzed_file_to_source(file));
            let Ok(source_uri) = EditorDocumentUri::from_file_path(source_path) else {
                continue;
            };
            let mut converted = diagnostic_to_lsp(diagnostic);
            for related in &mut converted.related_information {
                related.location.uri = self.map_analyzed_uri_to_source(&related.location.uri);
            }
            grouped
                .entry(source_uri.as_str().to_string())
                .or_default()
                .push(converted);
        }

        // Diagnostics without a file are deliberately attributed to the open
        // document by the existing analysis path. Merge that current-document
        // view as a fallback, then exact-wire deduplication removes any normal
        // file-backed duplicates already inserted above.
        if let Ok(current_uri) =
            EditorDocumentUri::from_file_path(self.source_document_path.clone())
        {
            let current = grouped.entry(current_uri.as_str().to_string()).or_default();
            current.extend(self.diagnostics.iter().cloned().map(|mut diagnostic| {
                for related in &mut diagnostic.related_information {
                    related.location.uri = self.map_analyzed_uri_to_source(&related.location.uri);
                }
                diagnostic
            }));
        }

        for diagnostics in grouped.values_mut() {
            *diagnostics = crate::dedup_lsp_diagnostics(std::mem::take(diagnostics));
        }
        grouped
    }

    pub(super) fn signature_help(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Option<LspSignatureHelp> {
        let cursor_offset = offset_for_position(&document.text, position)?;
        if let Some(typed) = self.typed_workspace.as_ref() {
            if let Some((package, program)) = self.current_resolved_package() {
                if let Some(typed_package) = typed.package(&package.identity) {
                    if let Some(call_site) =
                        self.call_site_at_position(program, document, cursor_offset)
                    {
                        if let Some(symbol_id) = self
                            .span_index(program)
                            .reference_for_syntax(program, call_site.callee_syntax_id)
                            .and_then(|reference| reference.resolved)
                            .or_else(|| {
                                typed_package
                                    .program
                                    .method_call_target(call_site.callee_syntax_id)
                            })
                        {
                            if let Some(sig) = self.signature_help_for_symbol(
                                program,
                                &typed_package.program,
                                symbol_id,
                                &call_site.display_name,
                                call_site.active_parameter,
                            ) {
                                return Some(sig);
                            }
                        }
                    }
                }
            }
        }
        self.lexical_signature_help(document, position, cursor_offset)
    }

    fn signature_help_for_symbol(
        &self,
        program: &fol_resolver::ResolvedProgram,
        typed_program: &fol_typecheck::TypedProgram,
        symbol_id: fol_resolver::SymbolId,
        fallback_name: &str,
        active_parameter: usize,
    ) -> Option<LspSignatureHelp> {
        let callee_name = program
            .symbol(symbol_id)
            .map(|symbol| symbol.name.as_str())
            .unwrap_or(fallback_name);
        let table = typed_program.type_table();
        let (parameters, return_type, error_type) = if let Some(log_sig) =
            typed_program.log_signature(symbol_id)
        {
            let params = log_sig
                .params
                .iter()
                .map(|p| format!("{}: {}", p.name(), render_checked_type(table, p.type_id())))
                .collect::<Vec<_>>();
            (
                params,
                Some(render_checked_type(table, log_sig.relation_type)),
                None,
            )
        } else {
            let declared_type = typed_program.typed_symbol(symbol_id)?.declared_type?;
            match table.get(declared_type) {
                Some(fol_typecheck::CheckedType::Routine(signature)) => {
                    let params = signature
                        .params
                        .iter()
                        .enumerate()
                        .map(|(idx, type_id)| {
                            let ty = render_checked_type(table, *type_id);
                            match signature.param_names.get(idx).map(String::as_str) {
                                Some(name) if !name.is_empty() && name != "_" => {
                                    format!("{name}: {ty}")
                                }
                                _ => ty,
                            }
                        })
                        .collect::<Vec<_>>();
                    (
                        params,
                        signature
                            .return_type
                            .map(|type_id| render_checked_type(table, type_id)),
                        signature
                            .error_type
                            .map(|type_id| render_checked_type(table, type_id)),
                    )
                }
                Some(fol_typecheck::CheckedType::Relation { columns }) => {
                    let params = columns
                        .iter()
                        .enumerate()
                        .map(|(idx, col)| format!("col{idx}: {}", render_checked_type(table, *col)))
                        .collect::<Vec<_>>();
                    (params, Some("bol | set | rel".to_string()), None)
                }
                _ => return None,
            }
        };
        let label = render_signature_label(callee_name, &parameters, return_type, error_type);
        let active_parameter = if parameters.is_empty() {
            None
        } else {
            Some(active_parameter.min(parameters.len().saturating_sub(1)) as u32)
        };
        Some(LspSignatureHelp {
            signatures: vec![LspSignatureInformation {
                label,
                parameters: parameters
                    .into_iter()
                    .map(|label| LspParameterInformation { label })
                    .collect(),
            }],
            active_signature: Some(0),
            active_parameter,
        })
    }

    fn lexical_signature_help(
        &self,
        document: &EditorDocument,
        position: LspPosition,
        cursor_offset: usize,
    ) -> Option<LspSignatureHelp> {
        let masked = crate::source_scan::mask_non_code(&document.text);
        let (callee_expr, open_paren) = find_enclosing_call_lexically(&masked, cursor_offset)?;
        let active_param = active_parameter_index(&masked, open_paren, cursor_offset);
        let trimmed = callee_expr.trim();
        if let Some(intrinsic_name) = trimmed.strip_prefix('.') {
            let intrinsic_name = intrinsic_name.trim();
            if !intrinsic_name.is_empty()
                && intrinsic_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return dot_intrinsic_signature_help(intrinsic_name, active_param);
            }
        }
        let without_turbofish = trimmed.split("::[").next().unwrap_or(trimmed).trim();
        let (package, program) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let typed_program = &typed_package.program;

        if let Some((receiver_raw, method_raw)) = without_turbofish.rsplit_once('.') {
            let method_name = method_raw.trim();
            let receiver = receiver_raw.trim();
            if !method_name.is_empty() && !receiver.is_empty() {
                if let Some(items) = self.dot_member_completion_items(document, receiver, position)
                {
                    if let Some(item) = items
                        .into_iter()
                        .find(|i| i.label == method_name && i.kind == 2)
                    {
                        if let Some(sig_detail) = item.detail {
                            return signature_help_from_detail(
                                method_name,
                                &sig_detail,
                                active_param,
                            );
                        }
                    }
                }
                let method_key = fol_types::canonical_identifier_key(method_name);
                if let Some(tsym) = typed_program.all_typed_symbols().find(|ts| {
                    ts.receiver_type.is_some()
                        && program
                            .symbol(ts.symbol_id)
                            .is_some_and(|s| s.canonical_name == method_key)
                }) {
                    return self.signature_help_for_symbol(
                        program,
                        typed_program,
                        tsym.symbol_id,
                        method_name,
                        active_param,
                    );
                }
            }
        }

        if let Some((qualifier, fn_name)) = without_turbofish.rsplit_once("::") {
            let qualifier = qualifier.trim();
            let fn_name = fn_name.trim();
            let fn_key = fol_types::canonical_identifier_key(fn_name);
            let full_ns = format!("{}::{qualifier}", program.package_name());
            let scope_opt = program
                .namespace_scope(qualifier)
                .or_else(|| program.namespace_scope(&full_ns));
            if let Some(scope_id) = scope_opt {
                if let Some(sym) = program.symbols_in_scope(scope_id).into_iter().find(|s| {
                    s.canonical_name == fn_key
                        && matches!(s.kind, fol_resolver::SymbolKind::Routine)
                }) {
                    return self.signature_help_for_symbol(
                        program,
                        typed_program,
                        sym.id,
                        without_turbofish,
                        active_param,
                    );
                }
            }
            for unit in program.source_units.iter() {
                if unit.namespace == qualifier || unit.namespace == full_ns {
                    if let Some(sym) =
                        program
                            .symbols_in_scope(unit.scope_id)
                            .into_iter()
                            .find(|s| {
                                s.canonical_name == fn_key
                                    && matches!(s.kind, fol_resolver::SymbolKind::Routine)
                            })
                    {
                        return self.signature_help_for_symbol(
                            program,
                            typed_program,
                            sym.id,
                            without_turbofish,
                            active_param,
                        );
                    }
                }
            }
        }

        let fn_key = fol_types::canonical_identifier_key(without_turbofish);
        if let Some((_, mut scope_id)) = self.scope_at_position(position) {
            loop {
                if let Some(sym) = program
                    .symbols_named_in_scope(scope_id, &fn_key)
                    .into_iter()
                    .find(|s| matches!(s.kind, fol_resolver::SymbolKind::Routine))
                {
                    return self.signature_help_for_symbol(
                        program,
                        typed_program,
                        sym.id,
                        without_turbofish,
                        active_param,
                    );
                }
                let Some(parent) = program.scope(scope_id).and_then(|s| s.parent) else {
                    break;
                };
                scope_id = parent;
            }
        }
        if let Some(sym) = program.all_symbols().find(|s| {
            s.canonical_name == fn_key
                && matches!(s.kind, fol_resolver::SymbolKind::Routine)
                && completion_symbol_is_root_visible(program, s)
        }) {
            return self.signature_help_for_symbol(
                program,
                typed_program,
                sym.id,
                without_turbofish,
                active_param,
            );
        }
        None
    }

    pub(super) fn code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
        requested_diagnostics: &[LspDiagnostic],
    ) -> Vec<super::types::LspCodeAction> {
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let mut actions = self
            .compiler_diagnostics
            .iter()
            .flat_map(|diagnostic| {
                let mut out = Vec::new();
                let Some(location) = diagnostic.primary_location() else {
                    return out;
                };
                if location.file.as_deref() != Some(path_text.as_ref()) {
                    return out;
                }
                let diagnostic_range = location_to_range(location);
                if !ranges_overlap(diagnostic_range, range) {
                    return out;
                }
                let lsp_diagnostic = diagnostic_to_lsp(diagnostic);
                if !requested_diagnostics.is_empty()
                    && !requested_diagnostics.iter().any(|requested| {
                        requested.code == lsp_diagnostic.code
                            && requested.range == lsp_diagnostic.range
                    })
                {
                    return out;
                }
                for suggestion in &diagnostic.suggestions {
                    let (Some(replacement), Some(suggestion_location)) = (
                        suggestion.replacement.as_ref(),
                        suggestion.location.as_ref(),
                    ) else {
                        continue;
                    };
                    if suggestion_location.file.as_deref() != Some(path_text.as_ref()) {
                        continue;
                    }
                    let mut changes = std::collections::BTreeMap::new();
                    changes.insert(
                        uri.to_string(),
                        vec![LspTextEdit {
                            range: location_to_range(suggestion_location),
                            new_text: replacement.clone(),
                        }],
                    );
                    out.push(super::types::LspCodeAction {
                        title: suggestion.message.clone(),
                        kind: "quickfix".to_string(),
                        diagnostics: vec![lsp_diagnostic.clone()],
                        is_preferred: (diagnostic.suggestions.len() == 1).then_some(true),
                        edit: LspWorkspaceEdit { changes },
                    });
                }
                out
            })
            .collect::<Vec<_>>();
        actions.extend(self.proof_code_actions(document, uri, range, requested_diagnostics));
        actions.extend(self.auto_import_code_actions(document, uri, range, requested_diagnostics));
        actions.extend(self.explicit_type_code_actions(document, uri, range));
        actions.extend(self.missing_standard_stub_code_actions(document, uri, range));
        actions.extend(self.when_arms_code_actions(document, uri, range));
        actions.extend(self.mutability_toggle_code_actions(document, uri, range));
        if let Some(organize) = self.organize_imports_code_action(document, uri) {
            actions.push(organize);
        }
        actions.sort_by(|left, right| left.title.cmp(&right.title));
        actions.dedup_by(|left, right| left.title == right.title && left.edit == right.edit);
        actions
    }

    fn explicit_type_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
    ) -> Vec<super::types::LspCodeAction> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        for symbol in program.all_symbols() {
            if !matches!(
                symbol.kind,
                fol_resolver::SymbolKind::ValueBinding | fol_resolver::SymbolKind::LabelBinding
            ) {
                continue;
            }
            let Some(origin) = symbol.origin.as_ref() else {
                continue;
            };
            if origin.file.as_deref() != Some(path_text.as_ref()) {
                continue;
            }
            let line = origin.line.saturating_sub(1) as u32;
            if line < range.start.line || line > range.end.line {
                continue;
            }
            if binding_has_explicit_annotation(&document.text, origin) {
                continue;
            }
            let Some(type_id) = typed_package
                .program
                .typed_symbol(symbol.id)
                .and_then(|ts| ts.declared_type)
            else {
                continue;
            };
            let type_text = render_checked_type(typed_package.program.type_table(), type_id);
            if type_text == "unknown" {
                continue;
            }
            let insert_pos = LspPosition {
                line,
                character: (origin.column.saturating_sub(1) + origin.length) as u32,
            };
            let mut changes = std::collections::BTreeMap::new();
            changes.insert(
                uri.to_string(),
                vec![LspTextEdit {
                    range: LspRange {
                        start: insert_pos,
                        end: insert_pos,
                    },
                    new_text: format!(": {type_text}"),
                }],
            );
            actions.push(super::types::LspCodeAction {
                title: format!("Add explicit type `: {type_text}` to `{}`", symbol.name),
                kind: "refactor.rewrite".to_string(),
                diagnostics: Vec::new(),
                is_preferred: None,
                edit: LspWorkspaceEdit { changes },
            });
        }
        actions
    }

    fn missing_standard_stub_from_resolved(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
        program: &fol_resolver::ResolvedProgram,
        _path_text: &str,
    ) -> Vec<super::types::LspCodeAction> {
        let mut actions = Vec::new();
        for diag in &self.diagnostics {
            if diag.code != "T1003" || !ranges_overlap(diag.range, range) {
                continue;
            }
            // Match T1003: "type `Rect` is missing required routine `area` from standard `Geo`"
            let Some(type_name) = extract_backtick_arg(&diag.message, "type ") else {
                continue;
            };
            let Some(std_name) = extract_backtick_arg(&diag.message, "standard ") else {
                continue;
            };
            let missing_methods =
                collect_missing_std_methods_from_ast(program, &std_name, &type_name);
            if missing_methods.is_empty() {
                continue;
            }
            let mut stub_text = String::new();
            for (kw, name, params, ret) in &missing_methods {
                stub_text.push_str(&format!(
                    "\n{kw} ({type_name}){name}({params}){ret} = {{\n    \n}};\n"
                ));
            }
            let lines: Vec<&str> = document.text.split('\n').collect();
            let last_line = lines.len().saturating_sub(1) as u32;
            let last_col = lines
                .last()
                .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
                .unwrap_or(0);
            let insert_pos = LspPosition {
                line: last_line,
                character: last_col,
            };
            let mut changes = std::collections::BTreeMap::new();
            changes.insert(
                uri.to_string(),
                vec![LspTextEdit {
                    range: LspRange {
                        start: insert_pos,
                        end: insert_pos,
                    },
                    new_text: stub_text,
                }],
            );
            actions.push(super::types::LspCodeAction {
                title: format!(
                    "Implement {} missing method(s) of `{std_name}` for `{type_name}`",
                    missing_methods.len()
                ),
                kind: "quickfix".to_string(),
                diagnostics: vec![diag.clone()],
                is_preferred: Some(true),
                edit: LspWorkspaceEdit { changes },
            });
        }
        actions
    }

    fn missing_standard_stub_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
    ) -> Vec<super::types::LspCodeAction> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let typed_package = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity));
        if typed_package.is_none() {
            return self
                .missing_standard_stub_from_resolved(document, uri, range, program, &path_text);
        }
        let typed_package = typed_package.unwrap();
        let typed_program = &typed_package.program;
        let table = typed_program.type_table();
        let mut actions = Vec::new();

        for conformance in typed_program.all_typed_conformances() {
            let Some(type_sym) = program.symbol(conformance.type_symbol_id) else {
                continue;
            };
            let Some(origin) = type_sym.origin.as_ref() else {
                continue;
            };
            if origin.file.as_deref() != Some(path_text.as_ref()) {
                continue;
            }
            let line = origin.line.saturating_sub(1) as u32;
            if line < range.start.line || line > range.end.line {
                continue;
            }
            let implemented: std::collections::HashSet<String> = typed_program
                .all_typed_symbols()
                .filter(|ts| {
                    ts.receiver_type.is_some_and(|rt| {
                        declared_symbol_of_type(typed_program, rt) == Some(type_sym.id)
                    })
                })
                .filter_map(|ts| program.symbol(ts.symbol_id).map(|s| s.name.clone()))
                .collect();

            for &std_id in &conformance.standard_symbol_ids {
                let Some(std_sym) = program.symbol(std_id) else {
                    continue;
                };
                let Some(typed_std) = typed_program.typed_standard(std_id) else {
                    continue;
                };
                let missing: Vec<_> = typed_std
                    .required_routines
                    .iter()
                    .filter(|r| !r.has_default_body && !implemented.contains(&r.name))
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                let mut stub_text = String::new();
                for routine in &missing {
                    let kw = if routine.procedure { "pro" } else { "fun" };
                    let params = routine
                        .params
                        .iter()
                        .enumerate()
                        .map(|(i, ty)| format!("arg{i}: {}", render_checked_type(table, *ty)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let ret = routine
                        .return_type
                        .map(|ty| format!(": {}", render_checked_type(table, ty)))
                        .unwrap_or_default();
                    stub_text.push_str(&format!(
                        "\n{kw} ({}){}({params}){ret} = {{\n    \n}};\n",
                        type_sym.name, routine.name
                    ));
                }
                let lines: Vec<&str> = document.text.split('\n').collect();
                let last_line = lines.len().saturating_sub(1) as u32;
                let last_col = lines
                    .last()
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
                    .unwrap_or(0);
                let insert_pos = LspPosition {
                    line: last_line,
                    character: last_col,
                };
                let mut changes = std::collections::BTreeMap::new();
                changes.insert(
                    uri.to_string(),
                    vec![LspTextEdit {
                        range: LspRange {
                            start: insert_pos,
                            end: insert_pos,
                        },
                        new_text: stub_text,
                    }],
                );
                actions.push(super::types::LspCodeAction {
                    title: format!(
                        "Implement {} missing method(s) of `{}` for `{}`",
                        missing.len(),
                        std_sym.name,
                        type_sym.name
                    ),
                    kind: "quickfix".to_string(),
                    diagnostics: Vec::new(),
                    is_preferred: None,
                    edit: LspWorkspaceEdit { changes },
                });
            }
        }
        actions
    }

    fn auto_import_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
        requested_diagnostics: &[LspDiagnostic],
    ) -> Vec<super::types::LspCodeAction> {
        let mut actions = Vec::new();
        let insert_line = import_insert_line(&document.text);
        let existing_uses: std::collections::BTreeSet<&str> = document
            .text
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("use "))
            .collect();

        for diag in &self.diagnostics {
            if !ranges_overlap(diag.range, range) {
                continue;
            }
            if !requested_diagnostics.is_empty()
                && !requested_diagnostics
                    .iter()
                    .any(|req| req.code == diag.code && req.range == diag.range)
            {
                continue;
            }
            let msg_lower = diag.message.to_ascii_lowercase();
            let is_unresolved = diag.code == "R1003"
                || msg_lower.contains("unresolved")
                || msg_lower.contains("could not resolve")
                || msg_lower.contains("unknown name")
                || msg_lower.contains("unknown namespace");
            if !is_unresolved {
                continue;
            }

            let line_text = document
                .text
                .split('\n')
                .nth(diag.range.start.line as usize)
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .unwrap_or("");
            let start_col = diag.range.start.character as usize;
            let end_col = if diag.range.end.line == diag.range.start.line {
                diag.range.end.character as usize
            } else {
                line_text.chars().count()
            };
            let span_text: String = line_text
                .chars()
                .skip(start_col)
                .take(end_col.saturating_sub(start_col))
                .collect();
            let root_ident = span_text
                .split("::")
                .next()
                .unwrap_or("")
                .trim()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<String>();
            if root_ident.is_empty() {
                continue;
            }

            let mut candidate_use: Option<String> = None;
            if root_ident == "std" {
                if self.active_model() != TypecheckCapabilityModel::Core {
                    candidate_use = Some("use std: pkg = {\"std\"};".to_string());
                }
            } else if self.c_imports.iter().any(|c| c.alias == root_ident) {
                candidate_use = Some(format!("use {root_ident}: pkg = {{\"{root_ident}\"}};"));
            } else if let Some(pkg_root) = &self.source_package_root {
                let sibling = pkg_root.parent().map(|p| p.join(&root_ident));
                if sibling.as_ref().is_some_and(|p| {
                    p.is_dir()
                        && (p.join("build.fol").is_file()
                            || std::fs::read_dir(p).ok().is_some_and(|mut rd| {
                                rd.any(|e| {
                                    e.ok().is_some_and(|e| {
                                        e.path().extension().and_then(|ext| ext.to_str())
                                            == Some("fol")
                                    })
                                })
                            }))
                }) {
                    candidate_use =
                        Some(format!("use {root_ident}: loc = {{\"../{root_ident}\"}};"));
                } else if pkg_root.join(".fol/pkg").join(&root_ident).is_dir() {
                    candidate_use = Some(format!("use {root_ident}: pkg = {{\"{root_ident}\"}};"));
                }
            }

            if let Some(use_stmt) = candidate_use {
                if existing_uses.contains(use_stmt.as_str()) {
                    continue;
                }
                let mut changes = std::collections::BTreeMap::new();
                changes.insert(
                    uri.to_string(),
                    vec![LspTextEdit {
                        range: LspRange {
                            start: LspPosition {
                                line: insert_line,
                                character: 0,
                            },
                            end: LspPosition {
                                line: insert_line,
                                character: 0,
                            },
                        },
                        new_text: format!("{use_stmt}\n"),
                    }],
                );
                actions.push(super::types::LspCodeAction {
                    title: format!("Add `{use_stmt}`"),
                    kind: "quickfix".to_string(),
                    diagnostics: vec![diag.clone()],
                    is_preferred: Some(true),
                    edit: LspWorkspaceEdit { changes },
                });
            }
        }
        actions
    }

    fn when_arms_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
    ) -> Vec<super::types::LspCodeAction> {
        let lines: Vec<&str> = document
            .text
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        let target_line = range.start.line as usize;
        let Some(when_line_idx) = (0..=target_line.min(lines.len().saturating_sub(1)))
            .rev()
            .take(4)
            .find(|&i| {
                let t = lines[i].trim_start();
                t.starts_with("when(") || t.starts_with("when (")
            })
        else {
            return Vec::new();
        };
        let header = lines[when_line_idx];
        let Some(when_pos) = header.find("when") else {
            return Vec::new();
        };
        let after_when = &header[when_pos + 4..];
        let Some(open_p) = after_when.find('(') else {
            return Vec::new();
        };
        let rest_after_when = &after_when[open_p + 1..];
        let Some(close_p) = rest_after_when.find(')') else {
            return Vec::new();
        };
        let scrutinee = rest_after_when[..close_p].trim();
        if scrutinee.is_empty() {
            return Vec::new();
        }

        // Locate closing `}` of this `when(...) { ... }` block using comment/string masking.
        let normalized = document.text.replace("\r\n", "\n").replace('\r', "\n");
        let scan = crate::source_scan::scan_source(&normalized);
        let raw_lines: Vec<&str> = normalized.split('\n').collect();
        let masked_lines: Vec<&str> = scan.masked_code.split('\n').collect();
        let mut depth = 0i32;
        let mut seen_open = false;
        let mut close_line: Option<usize> = None;
        let mut close_byte_on_line: Option<usize> = None;
        let mut body_text = String::new();
        for (idx, line) in masked_lines.iter().enumerate().skip(when_line_idx) {
            for (byte_idx, ch) in line.char_indices() {
                if ch == '{' {
                    depth += 1;
                    seen_open = true;
                } else if ch == '}' {
                    depth -= 1;
                    if seen_open && depth == 0 {
                        close_line = Some(idx);
                        close_byte_on_line = Some(byte_idx);
                        break;
                    }
                }
            }
            if close_line.is_some() {
                if idx == when_line_idx {
                    if let (Some(open_b), Some(close_b)) = (line.find('{'), close_byte_on_line) {
                        if open_b + 1 <= close_b {
                            body_text.push_str(&line[open_b + 1..close_b]);
                        }
                    }
                }
                break;
            }
            if idx > when_line_idx {
                body_text.push_str(line);
                body_text.push('\n');
            }
        }
        let Some(close_line) = close_line else {
            return Vec::new();
        };

        let expected_arms =
            self.when_expected_arms_for_scrutinee(document, scrutinee, when_line_idx);
        if expected_arms.is_empty() {
            return Vec::new();
        }
        let compact_body: String = body_text.chars().filter(|c| !c.is_whitespace()).collect();
        let missing: Vec<String> = expected_arms
            .into_iter()
            .filter(|(needles, _)| {
                !needles
                    .iter()
                    .any(|needle| compact_body.contains(needle.as_str()))
            })
            .map(|(_, arm)| arm)
            .collect();
        if missing.is_empty() {
            return Vec::new();
        }

        let base_indent: String = header.chars().take_while(|c| c.is_whitespace()).collect();
        let arm_indent = format!("{base_indent}    ");
        let arms_block = missing
            .into_iter()
            .map(|arm| format!("{arm_indent}{arm}\n"))
            .collect::<String>();
        let (insert_pos, new_text) = if close_line == when_line_idx {
            let close_b = close_byte_on_line.unwrap_or(0);
            let raw_close = raw_lines.get(close_line).copied().unwrap_or("");
            let close_col = raw_close[..close_b.min(raw_close.len())].chars().count() as u32;
            (
                LspPosition {
                    line: close_line as u32,
                    character: close_col,
                },
                format!("\n{arms_block}{base_indent}"),
            )
        } else {
            (
                LspPosition {
                    line: close_line as u32,
                    character: 0,
                },
                arms_block,
            )
        };
        let mut changes = std::collections::BTreeMap::new();
        changes.insert(
            uri.to_string(),
            vec![LspTextEdit {
                range: LspRange {
                    start: insert_pos,
                    end: insert_pos,
                },
                new_text,
            }],
        );
        vec![super::types::LspCodeAction {
            title: "Fill missing `when` arms".to_string(),
            kind: "refactor.rewrite".to_string(),
            diagnostics: Vec::new(),
            is_preferred: None,
            edit: LspWorkspaceEdit { changes },
        }]
    }

    fn when_expected_arms_for_scrutinee(
        &self,
        document: &EditorDocument,
        scrutinee: &str,
        when_line_idx: usize,
    ) -> Vec<(Vec<String>, String)> {
        let mut arms = Vec::new();
        if let Some((package, program)) = self.current_resolved_package() {
            if let Some(typed_pkg) = self
                .typed_workspace
                .as_ref()
                .and_then(|w| w.package(&package.identity))
            {
                let tprog = &typed_pkg.program;
                let table = tprog.type_table();
                let pos = LspPosition {
                    line: when_line_idx as u32,
                    character: 0,
                };
                if let Some((_, mut scope_id)) = self.scope_at_position(pos) {
                    let key = fol_types::canonical_identifier_key(scrutinee);
                    let mut found_ty = None;
                    loop {
                        if let Some(sym) = program
                            .symbols_named_in_scope(scope_id, &key)
                            .into_iter()
                            .find(|s| {
                                matches!(
                                    s.kind,
                                    fol_resolver::SymbolKind::ValueBinding
                                        | fol_resolver::SymbolKind::LabelBinding
                                        | fol_resolver::SymbolKind::Parameter
                                        | fol_resolver::SymbolKind::Capture
                                )
                            })
                        {
                            found_ty = tprog.typed_symbol(sym.id).and_then(|ts| ts.declared_type);
                            break;
                        }
                        let Some(parent) = program.scope(scope_id).and_then(|s| s.parent) else {
                            break;
                        };
                        scope_id = parent;
                    }
                    if let Some(ty_id) = found_ty {
                        let declared_name = declared_type_name(tprog, ty_id);
                        let inner = peel_ownership_type(tprog, ty_id);
                        match table.get(inner) {
                            Some(fol_typecheck::CheckedType::Entry { variants }) => {
                                let qual = |vname: &str| match &declared_name {
                                    Some(tn) => format!("{tn}::{vname}"),
                                    None => vname.to_string(),
                                };
                                if let Some(layout) = tprog.entry_layout(inner) {
                                    for v in layout {
                                        let q = qual(&v.name);
                                        if v.payload.is_some() {
                                            arms.push((
                                                vec![format!("is({q}("), format!("is({}(", v.name)],
                                                format!("is ({q}(v)) {{ }}"),
                                            ));
                                        } else {
                                            arms.push((
                                                vec![format!("is({q})"), format!("is({})", v.name)],
                                                format!("is ({q}) {{ }}"),
                                            ));
                                        }
                                    }
                                } else {
                                    for (name, payload) in variants {
                                        let q = qual(name);
                                        if payload.is_some() {
                                            arms.push((
                                                vec![format!("is({q}("), format!("is({name}(")],
                                                format!("is ({q}(v)) {{ }}"),
                                            ));
                                        } else {
                                            arms.push((
                                                vec![format!("is({q})"), format!("is({name})")],
                                                format!("is ({q}) {{ }}"),
                                            ));
                                        }
                                    }
                                }
                                return arms;
                            }
                            Some(fol_typecheck::CheckedType::Optional { .. }) => {
                                return vec![
                                    (vec!["on(".to_string()], "on (v) { }".to_string()),
                                    (
                                        vec!["*{".to_string(), "*->".to_string()],
                                        "* { }".to_string(),
                                    ),
                                ];
                            }
                            Some(fol_typecheck::CheckedType::Error { .. }) => {
                                return vec![
                                    (vec!["on(".to_string()], "on (e) { }".to_string()),
                                    (
                                        vec!["*{".to_string(), "*->".to_string()],
                                        "* { }".to_string(),
                                    ),
                                ];
                            }
                            Some(fol_typecheck::CheckedType::Builtin(
                                fol_typecheck::BuiltinType::Bool,
                            )) => {
                                return vec![
                                    (
                                        vec!["is(true)".to_string(), "case(true)".to_string()],
                                        "is (true) { }".to_string(),
                                    ),
                                    (
                                        vec!["is(false)".to_string(), "case(false)".to_string()],
                                        "is (false) { }".to_string(),
                                    ),
                                ];
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // Fallback text scan when unresolved
        let prefix = document
            .text
            .split('\n')
            .take(when_line_idx + 1)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(ty_expr) = fallback_binding_type_expr(&prefix, scrutinee) {
            let trimmed = ty_expr.trim();
            if trimmed == "bol" {
                return vec![
                    (
                        vec!["is(true)".to_string(), "case(true)".to_string()],
                        "is (true) { }".to_string(),
                    ),
                    (
                        vec!["is(false)".to_string(), "case(false)".to_string()],
                        "is (false) { }".to_string(),
                    ),
                ];
            } else if trimmed.starts_with("opt[") {
                return vec![
                    (vec!["on(".to_string()], "on (v) { }".to_string()),
                    (
                        vec!["*{".to_string(), "*->".to_string()],
                        "* { }".to_string(),
                    ),
                ];
            } else if trimmed.starts_with("err[") {
                return vec![
                    (vec!["on(".to_string()], "on (e) { }".to_string()),
                    (
                        vec!["*{".to_string(), "*->".to_string()],
                        "* { }".to_string(),
                    ),
                ];
            } else {
                let clean = strip_fallback_type_wrappers(trimmed);
                for (name, detail) in fallback_entry_variants_for_type(&document.text, &clean) {
                    let q = format!("{clean}::{name}");
                    if detail == "variant" {
                        arms.push((
                            vec![format!("is({q})"), format!("is({name})")],
                            format!("is ({q}) {{ }}"),
                        ));
                    } else {
                        arms.push((
                            vec![format!("is({q}("), format!("is({name}(")],
                            format!("is ({q}(v)) {{ }}"),
                        ));
                    }
                }
            }
        }
        arms
    }

    fn mutability_toggle_code_actions(
        &self,
        document: &EditorDocument,
        uri: &str,
        range: LspRange,
    ) -> Vec<super::types::LspCodeAction> {
        let masked = crate::source_scan::mask_non_code(&document.text);
        let raw_lines: Vec<&str> = document.text.split('\n').collect();
        let masked_lines: Vec<&str> = masked.split('\n').collect();
        let has_mut_diag = self.diagnostics.iter().any(|d| {
            ranges_overlap(d.range, range) && {
                let m = d.message.to_ascii_lowercase();
                m.contains("immutable") || m.contains("not mutable") || m.contains("cannot mutate")
            }
        });
        let mut actions = Vec::new();
        for line_num in range.start.line..=range.end.line {
            let Some(&raw_masked) = masked_lines.get(line_num as usize) else {
                continue;
            };
            let raw_orig = raw_lines
                .get(line_num as usize)
                .copied()
                .unwrap_or("")
                .strip_suffix('\r')
                .unwrap_or_else(|| raw_lines.get(line_num as usize).copied().unwrap_or(""));
            let line = raw_masked.strip_suffix('\r').unwrap_or(raw_masked);
            let trimmed = line.trim_start();
            let start_byte = line.len() - trimmed.len();
            let indent_chars = raw_orig[..start_byte.min(raw_orig.len())].chars().count();
            if let Some(after) = trimmed.strip_prefix("var[mut]") {
                if after.is_empty() || after.starts_with(char::is_whitespace) {
                    let mut changes = std::collections::BTreeMap::new();
                    changes.insert(
                        uri.to_string(),
                        vec![LspTextEdit {
                            range: LspRange {
                                start: LspPosition {
                                    line: line_num,
                                    character: indent_chars as u32,
                                },
                                end: LspPosition {
                                    line: line_num,
                                    character: (indent_chars + 8) as u32,
                                },
                            },
                            new_text: "var".to_string(),
                        }],
                    );
                    actions.push(super::types::LspCodeAction {
                        title: "Make binding immutable (`var`)".to_string(),
                        kind: "refactor.rewrite".to_string(),
                        diagnostics: Vec::new(),
                        is_preferred: None,
                        edit: LspWorkspaceEdit { changes },
                    });
                }
            } else if let Some(after) = trimmed.strip_prefix("var ") {
                if !after.trim_start().is_empty() {
                    let mut changes = std::collections::BTreeMap::new();
                    changes.insert(
                        uri.to_string(),
                        vec![LspTextEdit {
                            range: LspRange {
                                start: LspPosition {
                                    line: line_num,
                                    character: indent_chars as u32,
                                },
                                end: LspPosition {
                                    line: line_num,
                                    character: (indent_chars + 3) as u32,
                                },
                            },
                            new_text: "var[mut]".to_string(),
                        }],
                    );
                    actions.push(super::types::LspCodeAction {
                        title: "Make binding mutable (`var[mut]`)".to_string(),
                        kind: if has_mut_diag {
                            "quickfix".to_string()
                        } else {
                            "refactor.rewrite".to_string()
                        },
                        diagnostics: Vec::new(),
                        is_preferred: has_mut_diag.then_some(true),
                        edit: LspWorkspaceEdit { changes },
                    });
                }
            }
        }
        actions
    }

    fn organize_imports_code_action(
        &self,
        document: &EditorDocument,
        uri: &str,
    ) -> Option<super::types::LspCodeAction> {
        let masked = crate::source_scan::mask_non_code(&document.text);
        let lines: Vec<&str> = document
            .text
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        let masked_lines: Vec<&str> = masked
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .collect();
        let mut first_use: Option<usize> = None;
        let mut last_use: Option<usize> = None;
        let mut use_lines: Vec<String> = Vec::new();

        for (idx, line) in lines.iter().enumerate() {
            let masked_trimmed = masked_lines.get(idx).copied().unwrap_or("").trim();
            let trimmed = line.trim();
            if masked_trimmed.starts_with("use ") && masked_trimmed.ends_with(';') {
                if first_use.is_none() {
                    first_use = Some(idx);
                }
                last_use = Some(idx);
                use_lines.push(trimmed.to_string());
            } else if first_use.is_some() && !masked_trimmed.is_empty() {
                break;
            }
        }
        let (first, last) = (first_use?, last_use?);
        if use_lines.len() < 2 {
            return None;
        }
        let original_block = lines[first..=last].join("\n");
        let mut organized = use_lines;
        organized.sort_by(|a, b| {
            let rank = |s: &str| -> u8 {
                if s.contains("\"std\"") {
                    0
                } else if s.contains(": pkg") {
                    1
                } else if s.contains(": loc") {
                    2
                } else {
                    3
                }
            };
            rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
        });
        organized.dedup();
        let new_block = organized.join("\n");
        if new_block == original_block {
            return None;
        }
        let last_len = lines[last].chars().count() as u32;
        let mut changes = std::collections::BTreeMap::new();
        changes.insert(
            uri.to_string(),
            vec![LspTextEdit {
                range: LspRange {
                    start: LspPosition {
                        line: first as u32,
                        character: 0,
                    },
                    end: LspPosition {
                        line: last as u32,
                        character: last_len,
                    },
                },
                new_text: new_block,
            }],
        );
        Some(super::types::LspCodeAction {
            title: "Organize imports".to_string(),
            kind: "source.organizeImports".to_string(),
            diagnostics: Vec::new(),
            is_preferred: None,
            edit: LspWorkspaceEdit { changes },
        })
    }

    pub(super) fn semantic_tokens_for_current_path(&self) -> Vec<u32> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let typed_program = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
            .map(|pkg| &pkg.program);
        let path_text = analyzed_path.to_string_lossy();
        let mut entries: std::collections::BTreeMap<(u32, u32), (u32, u32, u32)> =
            std::collections::BTreeMap::new();

        for symbol in program.all_symbols() {
            let Some(origin) = symbol.origin.as_ref() else {
                continue;
            };
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            if file != path_text.as_ref() {
                continue;
            }
            if matches!(symbol.kind, fol_resolver::SymbolKind::Parameter) && symbol.name == "self" {
                continue;
            }
            let Some(token_type) = semantic_token_type_for_symbol_kind(symbol.kind) else {
                continue;
            };
            let line = origin.line.saturating_sub(1) as u32;
            let start = origin.column.saturating_sub(1) as u32;
            let length = origin.length as u32;
            if length == 0 {
                continue;
            }
            let mut modifiers = semantic_token_modifiers_for_symbol(program, typed_program, symbol);
            if let Some(tp) = typed_program {
                if tp
                    .moved_binding_origin_at(
                        symbol.id,
                        path_text.as_ref(),
                        origin.line,
                        origin.column,
                    )
                    .is_some_and(|mo| (mo.line, mo.column) < (origin.line, origin.column))
                {
                    modifiers |= MOD_MOVED;
                }
            }
            entries
                .entry((line, start))
                .or_insert((length, token_type, modifiers));
        }

        for reference in program.all_references() {
            let Some(symbol_id) = reference.resolved else {
                continue;
            };
            let Some(symbol) = program.symbol(symbol_id) else {
                continue;
            };
            let Some(token_type) = semantic_token_type_for_symbol_kind(symbol.kind) else {
                continue;
            };
            let Some(syntax_id) = reference.anchor() else {
                continue;
            };
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            if file != path_text.as_ref() {
                continue;
            }
            let line = origin.line.saturating_sub(1) as u32;
            let start = origin.column.saturating_sub(1) as u32;
            let length = origin.length as u32;
            if length == 0 {
                continue;
            }
            let mut modifiers = semantic_token_modifiers_for_symbol(program, typed_program, symbol);
            if let Some(tp) = typed_program {
                if tp
                    .moved_binding_origin_at(
                        symbol.id,
                        path_text.as_ref(),
                        origin.line,
                        origin.column,
                    )
                    .is_some_and(|mo| (mo.line, mo.column) < (origin.line, origin.column))
                {
                    modifiers |= MOD_MOVED;
                }
            }
            entries
                .entry((line, start))
                .or_insert((length, token_type, modifiers));
        }

        if let Some(typed_program) = typed_program {
            for (syntax_id, symbol_id) in typed_program.method_call_targets() {
                let Some(origin) = program.syntax_index().origin(syntax_id) else {
                    continue;
                };
                let Some(file) = origin.file.as_deref() else {
                    continue;
                };
                if file != path_text.as_ref() {
                    continue;
                }
                let line = origin.line.saturating_sub(1) as u32;
                let start = origin.column.saturating_sub(1) as u32;
                let length = origin.length as u32;
                if length == 0 {
                    continue;
                }
                let modifiers = program
                    .symbol(symbol_id)
                    .map(|sym| {
                        semantic_token_modifiers_for_symbol(program, Some(typed_program), sym)
                    })
                    .unwrap_or(0);
                entries
                    .entry((line, start))
                    .or_insert((length, 5_u32, modifiers));
            }
        }

        let mut data = Vec::with_capacity(entries.len() * 5);
        let mut previous_line = 0_u32;
        let mut previous_start = 0_u32;
        for (index, ((line, start), (length, token_type, modifiers))) in
            entries.into_iter().enumerate()
        {
            let delta_line = if index == 0 {
                line
            } else {
                line - previous_line
            };
            let delta_start = if index == 0 || delta_line != 0 {
                start
            } else {
                start - previous_start
            };
            data.extend([delta_line, delta_start, length, token_type, modifiers]);
            previous_line = line;
            previous_start = start;
        }
        data
    }

    pub(super) fn workspace_symbols(&self, query: &str) -> Vec<LspWorkspaceSymbol> {
        let Some(resolved) = self.resolved_workspace.as_ref() else {
            return Vec::new();
        };
        let query = query.trim().to_ascii_lowercase();
        let mut symbols = Vec::new();
        let bundled_standard_roots = self.bundled_standard_analysis_roots();

        for package in resolved.packages() {
            let package_root = Path::new(&package.prepared.identity.canonical_root);
            let is_workspace_package = matches!(
                package.identity.source_kind,
                fol_resolver::PackageSourceKind::Entry | fol_resolver::PackageSourceKind::Local
            );
            let is_declared_bundled_standard = bundled_standard_roots
                .iter()
                .any(|root| package_root == root);
            if !is_workspace_package && !is_declared_bundled_standard {
                continue;
            }

            for symbol in package.program.all_symbols() {
                if !completion_symbol_is_root_visible(&package.program, symbol) {
                    continue;
                }
                if !matches!(
                    symbol.kind,
                    fol_resolver::SymbolKind::Routine
                        | fol_resolver::SymbolKind::Type
                        | fol_resolver::SymbolKind::Alias
                        | fol_resolver::SymbolKind::Definition
                        | fol_resolver::SymbolKind::ValueBinding
                        | fol_resolver::SymbolKind::LabelBinding
                        | fol_resolver::SymbolKind::Standard
                        | fol_resolver::SymbolKind::Theorem
                        | fol_resolver::SymbolKind::Segment
                ) {
                    continue;
                }
                let Some(origin) = symbol.origin.as_ref() else {
                    continue;
                };
                let Some(file) = origin.file.as_ref() else {
                    continue;
                };
                let Some(source_unit) = package.program.source_units.get(symbol.source_unit) else {
                    continue;
                };
                if source_unit.kind != ParsedSourceUnitKind::Ordinary {
                    continue;
                }

                let package_root_namespace = source_unit.namespace == package.identity.display_name
                    || source_unit.namespace == format!("{}::src", package.identity.display_name);
                let qualified_name = if package_root_namespace {
                    symbol.name.clone()
                } else {
                    format!("{}::{}", source_unit.namespace, symbol.name)
                };
                let container_namespace = if package_root_namespace {
                    package.identity.display_name.as_str()
                } else {
                    source_unit.namespace.as_str()
                };
                let container_name = Some(format!(
                    "{container_namespace} ({})",
                    package.identity.display_name
                ));
                if !query.is_empty() {
                    let package_name = package.identity.display_name.to_ascii_lowercase();
                    let namespace = source_unit.namespace.to_ascii_lowercase();
                    let qualified_name_lower = qualified_name.to_ascii_lowercase();
                    let symbol_name = symbol.name.to_ascii_lowercase();
                    if !symbol_name.contains(&query)
                        && !qualified_name_lower.contains(&query)
                        && !package_name.contains(&query)
                        && !namespace.contains(&query)
                    {
                        continue;
                    }
                }

                symbols.push(LspWorkspaceSymbol {
                    name: qualified_name,
                    kind: symbol_kind_code(symbol.kind),
                    location: LspLocation {
                        uri: format!("file://{}", self.map_analyzed_file_to_source(file)),
                        range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                            file: Some(self.map_analyzed_file_to_source(file)),
                            line: origin.line,
                            column: origin.column,
                            length: Some(origin.length),
                        }),
                    },
                    container_name,
                });
            }
        }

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
        symbols.dedup_by(|left, right| left == right);
        symbols
    }

    fn bundled_standard_analysis_roots(&self) -> Vec<PathBuf> {
        let Some(analyzed_package_root) = self.analyzed_package_root.as_ref() else {
            return Vec::new();
        };

        self.active_internal_standard_aliases
            .iter()
            .map(|alias| analyzed_package_root.join(".fol/pkg").join(alias))
            .map(|root| root.canonicalize().unwrap_or(root))
            .collect()
    }

    pub(super) fn completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
        context: CompletionContext,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        if let Some(items) = self.build_document_completion_items(document, position) {
            return items;
        }
        if self.current_program().is_none() {
            return self.fallback_completion_items(document, position, context, open_documents);
        }
        let pipe_stage = context == CompletionContext::PipeStage;
        match context {
            CompletionContext::Plain | CompletionContext::PipeStage => {}
            CompletionContext::TypePosition => {
                let mut items = self.type_surface_completion_items();
                items.extend(self.visible_named_type_completion_items());
                return dedupe_completion_items(items);
            }
            CompletionContext::ParameterOption {
                allow_borrow,
                allow_mut,
            } => {
                return self.parameter_option_completion_items(allow_borrow, allow_mut);
            }
            CompletionContext::PointerTypePosition { allow_shared } => {
                let mut items = self.type_surface_completion_items_for_target(true);
                items.extend(self.visible_named_type_completion_items());
                if allow_shared {
                    items.push(completion_keyword_item("shared"));
                }
                return dedupe_completion_items(items);
            }
            CompletionContext::ChannelElementTypePosition => {
                if !self.active_model().supports_processor() {
                    return Vec::new();
                }
                let mut items = self.type_surface_completion_items_for_target(true);
                items.extend(self.visible_named_type_completion_items());
                return dedupe_completion_items(items);
            }
            CompletionContext::NestedTypePosition { forbid_channel } => {
                let mut items = self.type_surface_completion_items_for_target(forbid_channel);
                items.extend(self.visible_named_type_completion_items());
                return dedupe_completion_items(items);
            }
            CompletionContext::OwnedTypePosition { forbid_channel } => {
                if !editor_model_capability(self.active_model()).heap {
                    return Vec::new();
                }
                let mut items = self.type_surface_completion_items_for_target(forbid_channel);
                items.extend(self.visible_named_type_completion_items());
                return dedupe_completion_items(items);
            }
            CompletionContext::BracketAccess { receiver } => {
                if position_is_inside_deferred_block(&document.text, position)
                    && fallback_visible_binding_kind(&document.text, position, &receiver)
                        == Some(FallbackBindingKind::Channel)
                {
                    return Vec::new();
                }
                if let Some(items) =
                    self.channel_endpoint_completion_items(document, &receiver, position)
                {
                    return items;
                }
            }
            CompletionContext::HeapBinding => return self.heap_binding_completion_items(),
            CompletionContext::QualifiedPath { qualifier } => {
                let items = self.qualified_completion_items(&qualifier);
                if items.is_empty() {
                    return self.fallback_qualified_completion_items(
                        &qualifier,
                        Some(document),
                        open_documents,
                    );
                }
                return items;
            }
            CompletionContext::DotTrigger { receiver } => {
                if let Some(receiver) = receiver.as_deref() {
                    if position_is_inside_deferred_block(&document.text, position)
                        && fallback_visible_binding_kind(&document.text, position, receiver)
                            == Some(FallbackBindingKind::Mutex)
                    {
                        return Vec::new();
                    }
                    if let Some(items) = self.mutex_completion_items(document, receiver, position) {
                        return items;
                    }
                    if let Some(items) =
                        self.dot_member_completion_items(document, receiver, position)
                    {
                        return items;
                    }
                    if let Some(items) =
                        self.fallback_dot_member_completion_items(document, receiver, position)
                    {
                        return items;
                    }
                    return Vec::new();
                }
                return self.dot_intrinsic_fallback_completion_items();
            }
            CompletionContext::ProofTactic {
                name_position: true,
            } => return tactic_name_completion_items(),
            CompletionContext::ProofTactic {
                name_position: false,
            } => {
                let mut items = self.proof_hypothesis_completion_items(position);
                items.extend(self.local_completion_items(position));
                items.extend(self.current_package_top_level_completion_items());
                items.extend(self.current_package_theorem_completion_items());
                items.extend(self.import_alias_completion_items(position));
                return dedupe_completion_items(items);
            }
        }
        let mut items = Vec::new();
        if !pipe_stage {
            if let Some(rec_fields) = self.record_literal_field_completion_items(document, position)
            {
                items.extend(rec_fields);
            }
        }
        items.extend(self.local_completion_items(position));
        items.extend(self.current_package_top_level_completion_items());
        items.extend(self.import_alias_completion_items(position));
        if pipe_stage {
            items.extend(self.processor_pipe_stage_completion_items());
        } else {
            items.extend(self.keyword_completion_items());
            items.extend(fol_snippet_completion_items());
        }
        dedupe_completion_items(items)
    }

    /// Build-file (`build.fol`) completions come straight from the
    /// compiler-owned build semantic registry instead of an editor-owned
    /// copy of the surface.
    fn build_document_completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        use fol_package::BuildSemanticTypeFamily;

        if self
            .source_document_path
            .file_name()
            .and_then(|name| name.to_str())
            != Some("build.fol")
        {
            return None;
        }
        let line = document
            .text
            .split('\n')
            .nth(position.line as usize)
            .map(|line| line.strip_suffix('\r').unwrap_or(line))?;
        let cursor = line
            .char_indices()
            .nth(position.character as usize)
            .map(|(offset, _)| offset)
            .unwrap_or(line.len());
        let prefix = &line[..cursor];

        let doc_prefix = position_to_offset(&document.text, position)
            .map(|offset| &document.text[..offset])
            .unwrap_or(prefix);

        // Field completions inside a `method({ ... })` config record (single or multi-line).
        if let Some(items) = config_field_completions(doc_prefix) {
            return Some(items);
        }

        let trimmed = prefix.trim_end();
        if let Some(dot_pos) = trimmed.rfind('.') {
            let after_dot = &trimmed[dot_pos + 1..];
            let before = trimmed[..dot_pos].trim_end();
            if "build".starts_with(after_dot)
                && (before.is_empty()
                    || before
                        .chars()
                        .next_back()
                        .is_some_and(|ch| matches!(ch, ';' | '{' | '(' | '=')))
            {
                return Some(vec![EditorCompletionItem {
                    label: "build".to_string(),
                    kind: 2,
                    detail: Some("build surface".to_string()),
                    insert_text: Some("build()".to_string()),
                }]);
            }
        }

        // Method completions after `<receiver>.` or `<receiver>.<partial>`.
        let before_dot = if let Some(stripped) = trimmed.strip_suffix('.') {
            stripped
        } else {
            let partial_start = trimmed
                .char_indices()
                .rev()
                .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
                .map_or(0, |(idx, ch)| idx + ch.len_utf8());
            trimmed[..partial_start].strip_suffix('.')?
        };
        let family = if before_dot.trim_end().ends_with(".graph()") {
            BuildSemanticTypeFamily::Graph
        } else {
            let receiver = before_dot
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .filter(|name| !name.is_empty())?;
            classify_build_receiver(&document.text, receiver)?
        };

        let mut items = Vec::new();
        let push_family = |target: BuildSemanticTypeFamily,
                           items: &mut Vec<EditorCompletionItem>| {
            for signature in fol_package::canonical_build_context_method_signatures()
                .into_iter()
                .chain(fol_package::canonical_graph_method_signatures())
                .chain(fol_package::canonical_handle_method_signatures())
            {
                if signature.receiver == target {
                    items.push(EditorCompletionItem {
                        label: signature.name,
                        kind: 2,
                        detail: Some("build surface".to_string()),
                        insert_text: None,
                    });
                }
            }
        };
        push_family(family, &mut items);
        Some(dedupe_completion_items(items))
    }

    fn fallback_completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
        context: CompletionContext,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        let pipe_stage = context == CompletionContext::PipeStage;
        let bracket_receiver = match &context {
            CompletionContext::BracketAccess { receiver } => Some(receiver.clone()),
            _ => None,
        };
        match context {
            CompletionContext::DotTrigger { receiver } => {
                if let Some(receiver) = receiver.as_deref() {
                    self.fallback_mutex_completion_items(document, position, receiver)
                        .or_else(|| {
                            self.fallback_dot_member_completion_items(document, receiver, position)
                        })
                        .unwrap_or_default()
                } else {
                    self.dot_intrinsic_fallback_completion_items()
                }
            }
            CompletionContext::QualifiedPath { qualifier } => {
                self.fallback_qualified_completion_items(&qualifier, Some(document), open_documents)
            }
            CompletionContext::TypePosition => {
                let mut items = self.type_surface_completion_items();
                items.extend(self.fallback_local_named_type_items(document));
                items.extend(self.fallback_imported_named_type_items(document, open_documents));
                dedupe_completion_items(items)
            }
            CompletionContext::ParameterOption {
                allow_borrow,
                allow_mut,
            } => self.parameter_option_completion_items(allow_borrow, allow_mut),
            CompletionContext::PointerTypePosition { allow_shared } => {
                let mut items = self.type_surface_completion_items_for_target(true);
                items.extend(self.fallback_local_named_type_items(document));
                items.extend(self.fallback_imported_named_type_items(document, open_documents));
                if allow_shared {
                    items.push(completion_keyword_item("shared"));
                }
                dedupe_completion_items(items)
            }
            CompletionContext::ChannelElementTypePosition => {
                if !self.active_model().supports_processor() {
                    return Vec::new();
                }
                let mut items = self.type_surface_completion_items_for_target(true);
                items.extend(self.fallback_local_named_type_items(document));
                items.extend(self.fallback_imported_named_type_items(document, open_documents));
                dedupe_completion_items(items)
            }
            CompletionContext::NestedTypePosition { forbid_channel } => {
                let mut items = self.type_surface_completion_items_for_target(forbid_channel);
                items.extend(self.fallback_local_named_type_items(document));
                items.extend(self.fallback_imported_named_type_items(document, open_documents));
                dedupe_completion_items(items)
            }
            CompletionContext::OwnedTypePosition { forbid_channel } => {
                if !editor_model_capability(self.active_model()).heap {
                    return Vec::new();
                }
                let mut items = self.type_surface_completion_items_for_target(forbid_channel);
                items.extend(self.fallback_local_named_type_items(document));
                items.extend(self.fallback_imported_named_type_items(document, open_documents));
                dedupe_completion_items(items)
            }
            CompletionContext::HeapBinding => self.heap_binding_completion_items(),
            CompletionContext::ProofTactic {
                name_position: true,
            } => tactic_name_completion_items(),
            CompletionContext::ProofTactic {
                name_position: false,
            } => {
                let mut items = self.fallback_local_scope_items(document, position);
                items.extend(self.fallback_current_package_top_level_items(document, position));
                items.extend(fallback_theorem_items(&document.text));
                items.extend(self.fallback_import_alias_items(document));
                dedupe_completion_items(items)
            }
            CompletionContext::Plain
            | CompletionContext::PipeStage
            | CompletionContext::BracketAccess { .. } => {
                if let Some(receiver) = bracket_receiver.as_deref() {
                    if let Some(items) = self
                        .fallback_channel_endpoint_completion_items(document, position, receiver)
                    {
                        return items;
                    }
                }
                if !pipe_stage {
                    if let Some(rec_fields) =
                        self.record_literal_field_completion_items(document, position)
                    {
                        let mut combined = rec_fields;
                        combined.extend(self.fallback_local_scope_items(document, position));
                        return dedupe_completion_items(combined);
                    }
                }
                if position_to_offset(&document.text, position).is_none() {
                    if let Some(line) = document
                        .text
                        .split('\n')
                        .nth(position.line as usize)
                        .map(|line| line.strip_suffix('\r').unwrap_or(line))
                    {
                        if line.contains("::") {
                            let aliases = self.fallback_import_alias_items(document);
                            if aliases.len() == 1 {
                                let items = self.fallback_imported_package_items(
                                    &aliases[0].label,
                                    Some(document),
                                    open_documents,
                                );
                                if !items.is_empty() {
                                    return dedupe_completion_items(items);
                                }
                            }
                        }
                    }
                }
                let mut items = self.fallback_local_scope_items(document, position);
                items.extend(self.fallback_current_package_top_level_items(document, position));
                items.extend(self.fallback_import_alias_items(document));
                if pipe_stage {
                    items.extend(self.processor_pipe_stage_completion_items());
                } else {
                    items.extend(self.keyword_completion_items());
                    items.extend(fol_snippet_completion_items());
                }
                dedupe_completion_items(items)
            }
        }
    }

    fn active_model(&self) -> TypecheckCapabilityModel {
        if self.fol_model_scope_unresolved {
            // Mixed packages without one honest artifact scope must not gain
            // the standalone editor's default hosted capabilities.
            TypecheckCapabilityModel::Core
        } else {
            self.active_fol_model.unwrap_or_default()
        }
    }

    fn parameter_option_completion_items(
        &self,
        allow_borrow: bool,
        allow_mut: bool,
    ) -> Vec<EditorCompletionItem> {
        let mut items = Vec::new();
        if allow_borrow {
            items.push(completion_keyword_item("bor"));
        }
        if allow_mut {
            items.push(completion_keyword_item("mut"));
        }
        items
    }

    fn heap_binding_completion_items(&self) -> Vec<EditorCompletionItem> {
        editor_model_capability(self.active_model())
            .heap
            .then(|| completion_keyword_item("var"))
            .into_iter()
            .collect()
    }

    fn channel_endpoint_completion_items(
        &self,
        document: &EditorDocument,
        receiver: &str,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        if !self.active_model().supports_processor() {
            return None;
        }
        let (package, _) = self.current_resolved_package()?;
        let (program, mut scope_id) = self.scope_at_position(position)?;
        let receiver_key = fol_types::canonical_identifier_key(receiver);
        let symbol_id = loop {
            let named = program.symbols_named_in_scope(scope_id, &receiver_key);
            if !named.is_empty() {
                break named
                    .into_iter()
                    .find(|symbol| {
                        matches!(
                            symbol.kind,
                            fol_resolver::SymbolKind::ValueBinding
                                | fol_resolver::SymbolKind::Parameter
                                | fol_resolver::SymbolKind::Capture
                        )
                    })?
                    .id;
            }
            scope_id = program.scope(scope_id)?.parent?;
        };
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let type_id = typed_package
            .program
            .typed_symbol(symbol_id)?
            .declared_type?;
        let endpoints: &[&str] = match typed_package.program.type_table().get(type_id)? {
            fol_typecheck::CheckedType::Channel { .. } => {
                if position_is_inside_deferred_block(&document.text, position) {
                    return Some(Vec::new());
                }
                if self.analyzed_path.as_deref().is_some_and(|path| {
                    resolved_channel_receive_precedes(
                        program,
                        symbol_id,
                        path,
                        &document.text,
                        position,
                    )
                }) {
                    &["rx"]
                } else {
                    &["tx", "rx"]
                }
            }
            fol_typecheck::CheckedType::ChannelSender { .. } => &["tx"],
            _ => return None,
        };
        Some(
            endpoints
                .iter()
                .map(|endpoint| completion_keyword_item(endpoint))
                .collect(),
        )
    }

    pub(super) fn dot_member_completion_items(
        &self,
        _document: &EditorDocument,
        receiver: &str,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        let (package, _) = self.current_resolved_package()?;
        let (program, mut scope_id) = self.scope_at_position(position)?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let typed_program = &typed_package.program;
        let table = typed_program.type_table();

        let cleaned_receiver = strip_deref_receiver(receiver);
        let segments = parse_receiver_segments(cleaned_receiver);
        let root_seg = segments.first()?;
        let root_symbol_id = if let Some((qual, fname)) = root_seg.name.rsplit_once("::") {
            let fn_key = fol_types::canonical_identifier_key(fname);
            let full_ns = format!("{}::{qual}", program.package_name());
            program
                .namespace_scope(qual)
                .or_else(|| program.namespace_scope(&full_ns))
                .and_then(|ns_scope| {
                    program
                        .symbols_in_scope(ns_scope)
                        .into_iter()
                        .find(|s| s.canonical_name == fn_key)
                        .map(|s| s.id)
                })
                .or_else(|| {
                    program.source_units.iter().find_map(|u| {
                        if u.namespace == qual || u.namespace == full_ns {
                            program
                                .symbols_in_scope(u.scope_id)
                                .into_iter()
                                .find(|s| s.canonical_name == fn_key)
                                .map(|s| s.id)
                        } else {
                            None
                        }
                    })
                })?
        } else {
            let root_key = fol_types::canonical_identifier_key(&root_seg.name);
            loop {
                let named = program.symbols_named_in_scope(scope_id, &root_key);
                let matched = if root_seg.is_call {
                    named
                        .into_iter()
                        .find(|s| s.kind == fol_resolver::SymbolKind::Routine)
                } else {
                    named.into_iter().find(|symbol| {
                        matches!(
                            symbol.kind,
                            fol_resolver::SymbolKind::ValueBinding
                                | fol_resolver::SymbolKind::LabelBinding
                                | fol_resolver::SymbolKind::DestructureBinding
                                | fol_resolver::SymbolKind::Parameter
                                | fol_resolver::SymbolKind::Capture
                                | fol_resolver::SymbolKind::LoopBinder
                                | fol_resolver::SymbolKind::RollingBinder
                                | fol_resolver::SymbolKind::Type
                                | fol_resolver::SymbolKind::Alias
                        )
                    })
                };
                if let Some(symbol) = matched {
                    break symbol.id;
                }
                scope_id = program.scope(scope_id)?.parent?;
            }
        };

        let mut current_type = typed_program.typed_symbol(root_symbol_id)?.declared_type?;
        if root_seg.is_call {
            let fol_typecheck::CheckedType::Routine(sig) = table.get(current_type)? else {
                return None;
            };
            current_type = sig.return_type?;
        }
        for _ in 0..root_seg.index_count {
            current_type = unwrap_indexed_element_type(typed_program, current_type)?;
        }

        for seg in &segments[1..] {
            let seg_key = fol_types::canonical_identifier_key(&seg.name);
            if seg.is_call {
                let target_sym = declared_symbol_of_type(typed_program, current_type);
                let unwrapped =
                    unwrap_record_type(typed_program, current_type).unwrap_or(current_type);
                let method_ret = typed_program.all_typed_symbols().find_map(|tsym| {
                    let recv = tsym.receiver_type?;
                    let matches = recv == current_type
                        || recv == unwrapped
                        || target_sym.is_some_and(|t| {
                            declared_symbol_of_type(typed_program, recv) == Some(t)
                        });
                    if !matches {
                        return None;
                    }
                    let sym = program.symbol(tsym.symbol_id)?;
                    if fol_types::canonical_identifier_key(&sym.name) != seg_key {
                        return None;
                    }
                    match table.get(tsym.declared_type?)? {
                        fol_typecheck::CheckedType::Routine(sig) => sig.return_type,
                        _ => None,
                    }
                })?;
                current_type = method_ret;
            } else {
                let resolved_ty = unwrap_record_type(typed_program, current_type)?;
                let fol_typecheck::CheckedType::Record { fields } = table.get(resolved_ty)? else {
                    return None;
                };
                let (_, &next_ty) = fields
                    .iter()
                    .find(|(k, _)| fol_types::canonical_identifier_key(k) == seg_key)?;
                current_type = next_ty;
            }
            for _ in 0..seg.index_count {
                current_type = unwrap_indexed_element_type(typed_program, current_type)?;
            }
        }

        let mut items = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut push_item = |label: String, kind: u8, detail: String| {
            if seen.insert(label.clone()) {
                items.push(EditorCompletionItem {
                    label,
                    kind,
                    detail: Some(detail),
                    insert_text: None,
                });
            }
        };

        let target_symbol = declared_symbol_of_type(typed_program, current_type);
        let unwrapped_ty = unwrap_record_type(typed_program, current_type).unwrap_or(current_type);

        // 0. Entry (`ent`) variants (`Color.`)
        let entry_ty = unwrap_entry_type(typed_program, current_type);
        if let Some(ety) = entry_ty {
            if let Some(layout) = typed_program.entry_layout(ety) {
                for variant in layout {
                    let detail = variant
                        .payload
                        .map(|ty| format!("({})", render_checked_type(table, ty)))
                        .unwrap_or_else(|| "variant".to_string());
                    push_item(variant.name.clone(), 20, detail);
                }
            } else if let Some(fol_typecheck::CheckedType::Entry { variants }) = table.get(ety) {
                for (name, payload) in variants {
                    let detail = payload
                        .map(|ty| format!("({})", render_checked_type(table, ty)))
                        .unwrap_or_else(|| "variant".to_string());
                    push_item(name.clone(), 20, detail);
                }
            }
        }

        // 1. Record fields
        if let Some(fol_typecheck::CheckedType::Record { fields }) = table.get(unwrapped_ty) {
            for (field_name, &field_ty) in fields {
                push_item(field_name.clone(), 5, render_checked_type(table, field_ty));
            }
        }

        // 2. Receiver methods declared for this type
        let matches_receiver = |recv_ty: fol_typecheck::CheckedTypeId| {
            if recv_ty == current_type || recv_ty == unwrapped_ty {
                return true;
            }
            if let Some(target_sym) = target_symbol {
                if declared_symbol_of_type(typed_program, recv_ty) == Some(target_sym) {
                    return true;
                }
            }
            false
        };

        for typed_sym in typed_program.all_typed_symbols() {
            let Some(recv_ty) = typed_sym.receiver_type else {
                continue;
            };
            if !matches_receiver(recv_ty) {
                continue;
            }
            let Some(sym) = program.symbol(typed_sym.symbol_id) else {
                continue;
            };
            let detail = typed_sym
                .declared_type
                .map(|ty| render_checked_type(table, ty))
                .unwrap_or_else(|| "method".to_string());
            push_item(sym.name.clone(), 2, detail);
        }

        // 3. Conforming standard methods
        if let Some(type_sym_id) = target_symbol {
            for conformance in typed_program.all_typed_conformances() {
                if conformance.type_symbol_id != type_sym_id {
                    continue;
                }
                for &std_id in &conformance.standard_symbol_ids {
                    let Some(standard) = typed_program.typed_standard(std_id) else {
                        continue;
                    };
                    for req in &standard.required_routines {
                        let params = req
                            .params
                            .iter()
                            .map(|t| render_checked_type(table, *t))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let ret = req
                            .return_type
                            .map(|t| format!(": {}", render_checked_type(table, t)))
                            .unwrap_or_default();
                        push_item(req.name.clone(), 2, format!("({params}){ret}"));
                    }
                }
            }

            if let Some(mounted_from) = program
                .symbol(type_sym_id)
                .and_then(|sym| sym.mounted_from.as_ref())
            {
                if let Some((mounted_pkg, mounted_typed)) = self
                    .resolved_workspace
                    .as_ref()
                    .and_then(|ws| ws.package(&mounted_from.package_identity))
                    .zip(
                        self.typed_workspace
                            .as_ref()
                            .and_then(|ws| ws.package(&mounted_from.package_identity)),
                    )
                {
                    let mounted_prog = &mounted_pkg.program;
                    let mounted_tprog = &mounted_typed.program;
                    let mounted_table = mounted_tprog.type_table();
                    let remote_sym_id = mounted_from.foreign_symbol;
                    for typed_sym in mounted_tprog.all_typed_symbols() {
                        let Some(recv_ty) = typed_sym.receiver_type else {
                            continue;
                        };
                        if declared_symbol_of_type(mounted_tprog, recv_ty) != Some(remote_sym_id) {
                            continue;
                        }
                        let Some(sym) = mounted_prog.symbol(typed_sym.symbol_id) else {
                            continue;
                        };
                        let detail = typed_sym
                            .declared_type
                            .map(|ty| render_checked_type(mounted_table, ty))
                            .unwrap_or_else(|| "method".to_string());
                        push_item(sym.name.clone(), 2, detail);
                    }
                    for conformance in mounted_tprog.all_typed_conformances() {
                        if conformance.type_symbol_id != remote_sym_id {
                            continue;
                        }
                        for &std_id in &conformance.standard_symbol_ids {
                            let Some(standard) = mounted_tprog.typed_standard(std_id) else {
                                continue;
                            };
                            for req in &standard.required_routines {
                                let params = req
                                    .params
                                    .iter()
                                    .map(|t| render_checked_type(mounted_table, *t))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                let ret = req
                                    .return_type
                                    .map(|t| format!(": {}", render_checked_type(mounted_table, t)))
                                    .unwrap_or_default();
                                push_item(req.name.clone(), 2, format!("({params}){ret}"));
                            }
                        }
                    }
                }
            }
        }

        // 4. Built-in container helpers (derived from fol-typecheck's compiler registry)
        let value_ty = peel_ownership_type(typed_program, current_type);
        match table.get(value_ty) {
            Some(fol_typecheck::CheckedType::Vector { element_type }) => {
                let elem = render_checked_type(table, *element_type);
                for spec in editor_container_builtin_methods(EditorTypeFamily::Vector) {
                    push_item(spec.name.to_string(), 2, spec.signature.replace('T', &elem));
                }
            }
            Some(fol_typecheck::CheckedType::Map {
                key_type,
                value_type,
            }) => {
                let k = render_checked_type(table, *key_type);
                let v = render_checked_type(table, *value_type);
                for spec in editor_container_builtin_methods(EditorTypeFamily::Map) {
                    push_item(
                        spec.name.to_string(),
                        2,
                        spec.signature.replace('K', &k).replace('V', &v),
                    );
                }
            }
            Some(fol_typecheck::CheckedType::Relation { .. }) => {
                for spec in editor_container_builtin_methods(EditorTypeFamily::Relation) {
                    push_item(spec.name.to_string(), 2, spec.signature.to_string());
                }
            }
            _ => {}
        }

        (!items.is_empty()).then_some(items)
    }

    fn record_literal_field_completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        let offset = position_to_offset(&document.text, position)?;
        let prefix = &document.text[..offset];
        let masked = crate::source_scan::mask_non_code(prefix);
        let (open_brace, inside) = find_enclosing_record_literal_brace(&masked)?;
        if inside.contains(';') {
            return None;
        }
        let before_brace = masked[..open_brace].trim_end();
        let before_eq = before_brace.strip_suffix('=').map(str::trim_end)?;
        let type_name = extract_record_literal_type_name(before_eq)?;

        let mut already_set = std::collections::BTreeSet::new();
        for part in inside.split(',') {
            if let Some((lhs, _)) = part.split_once('=') {
                let name = lhs.trim();
                if !name.is_empty() {
                    already_set.insert(name.to_string());
                }
            }
        }

        let mut fields: Vec<(String, String)> = Vec::new();
        if let Some((package, program)) = self.current_resolved_package() {
            if let Some(typed_pkg) = self
                .typed_workspace
                .as_ref()
                .and_then(|w| w.package(&package.identity))
            {
                let tprog = &typed_pkg.program;
                let table = tprog.type_table();
                let key = fol_types::canonical_identifier_key(&type_name);
                if let Some(sym) = program.all_symbols().find(|s| {
                    matches!(
                        s.kind,
                        fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias
                    ) && s.canonical_name == key
                }) {
                    if let Some(decl_ty) = tprog.typed_symbol(sym.id).and_then(|s| s.declared_type)
                    {
                        if let Some(rec_ty) = unwrap_record_type(tprog, decl_ty) {
                            if let Some(fol_typecheck::CheckedType::Record { fields: map }) =
                                table.get(rec_ty)
                            {
                                for (fname, fty) in map {
                                    fields.push((fname.clone(), render_checked_type(table, *fty)));
                                }
                            }
                        }
                    }
                }
            }
        }
        if fields.is_empty() {
            fields = fallback_record_fields_for_type(&document.text, &type_name);
        }
        if fields.is_empty() {
            return None;
        }

        let items: Vec<EditorCompletionItem> = fields
            .into_iter()
            .filter(|(name, _)| !already_set.contains(name))
            .map(|(name, ty)| EditorCompletionItem {
                label: name.clone(),
                kind: 5,
                detail: Some(format!("{ty} (record field)")),
                insert_text: Some(format!("{name} = ")),
            })
            .collect();
        (!items.is_empty()).then_some(items)
    }

    fn fallback_dot_member_completion_items(
        &self,
        document: &EditorDocument,
        receiver: &str,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        let offset = position_to_offset(&document.text, position)?;
        let prefix = &document.text[..offset];
        let segments = parse_receiver_segments(receiver);
        let root_seg = segments.first()?;
        let mut items = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        if segments.len() == 1 && !root_seg.is_call && root_seg.index_count == 0 {
            for (variant_name, variant_detail) in
                fallback_entry_variants_for_type(&document.text, &root_seg.name)
            {
                if seen.insert(variant_name.clone()) {
                    items.push(EditorCompletionItem {
                        label: variant_name,
                        kind: 20,
                        detail: Some(variant_detail),
                        insert_text: None,
                    });
                }
            }
            if !items.is_empty() {
                return Some(items);
            }
        }

        let mut type_name = if root_seg.is_call {
            fallback_routine_return_type_name(&document.text, &root_seg.name)?
        } else {
            fallback_binding_type_expr(prefix, &root_seg.name)?
        };
        for _ in 0..root_seg.index_count {
            type_name = peel_fallback_indexed_type(&type_name)?;
        }
        let base_type = strip_fallback_type_wrappers(&type_name);
        for seg in &segments[1..] {
            let fields = fallback_record_fields_for_type(&document.text, &base_type);
            let (_, next_ty) = fields.into_iter().find(|(name, _)| name == &seg.name)?;
            type_name = next_ty;
            for _ in 0..seg.index_count {
                type_name = peel_fallback_indexed_type(&type_name)?;
            }
        }
        let clean_type = strip_fallback_type_wrappers(&type_name);
        for (field_name, field_ty) in fallback_record_fields_for_type(&document.text, &clean_type) {
            if seen.insert(field_name.clone()) {
                items.push(EditorCompletionItem {
                    label: field_name,
                    kind: 5,
                    detail: Some(field_ty),
                    insert_text: None,
                });
            }
        }
        for method_name in fallback_receiver_methods_for_type(&document.text, &clean_type) {
            if seen.insert(method_name.clone()) {
                items.push(EditorCompletionItem {
                    label: method_name,
                    kind: 2,
                    detail: Some(format!("({clean_type}) method")),
                    insert_text: None,
                });
            }
        }
        let trimmed_ty = type_name
            .trim()
            .strip_prefix('@')
            .unwrap_or(type_name.trim());
        let family = if trimmed_ty.starts_with("vec[") {
            Some(EditorTypeFamily::Vector)
        } else if trimmed_ty.starts_with("map[") {
            Some(EditorTypeFamily::Map)
        } else if trimmed_ty.starts_with("rel[") {
            Some(EditorTypeFamily::Relation)
        } else {
            None
        };
        if let Some(family) = family {
            for spec in editor_container_builtin_methods(family) {
                if seen.insert(spec.name.to_string()) {
                    items.push(EditorCompletionItem {
                        label: spec.name.to_string(),
                        kind: 2,
                        detail: Some(spec.signature.to_string()),
                        insert_text: None,
                    });
                }
            }
        }
        (!items.is_empty()).then_some(items)
    }

    fn fallback_channel_endpoint_completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
        receiver: &str,
    ) -> Option<Vec<EditorCompletionItem>> {
        if !self.active_model().supports_processor() {
            return None;
        }
        if fallback_visible_binding_kind(&document.text, position, receiver)
            != Some(FallbackBindingKind::Channel)
        {
            return None;
        }
        if position_is_inside_deferred_block(&document.text, position) {
            return Some(Vec::new());
        }
        let endpoints: &[&str] =
            if direct_channel_receiver_precedes(&document.text, position, receiver) {
                &["rx"]
            } else {
                &["tx", "rx"]
            };
        Some(
            endpoints
                .iter()
                .copied()
                .map(completion_keyword_item)
                .collect(),
        )
    }

    fn mutex_completion_items(
        &self,
        document: &EditorDocument,
        receiver: &str,
        position: LspPosition,
    ) -> Option<Vec<EditorCompletionItem>> {
        if !self.active_model().supports_processor() {
            return None;
        }
        let (package, _) = self.current_resolved_package()?;
        let (program, mut scope_id) = self.scope_at_position(position)?;
        let receiver_key = fol_types::canonical_identifier_key(receiver);
        let symbol_id = loop {
            let named = program.symbols_named_in_scope(scope_id, &receiver_key);
            if !named.is_empty() {
                break named
                    .into_iter()
                    .find(|symbol| {
                        matches!(
                            symbol.kind,
                            fol_resolver::SymbolKind::ValueBinding
                                | fol_resolver::SymbolKind::Parameter
                                | fol_resolver::SymbolKind::Capture
                        )
                    })?
                    .id;
            }
            scope_id = program.scope(scope_id)?.parent?;
        };
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let symbol = typed_package.program.typed_symbol(symbol_id)?;
        if !symbol.is_mutex {
            return None;
        }
        if position_is_inside_deferred_block(&document.text, position) {
            return Some(Vec::new());
        }
        let mut items = mutex_method_completion_items();
        let locked_before = position_to_offset(&document.text, position).is_some_and(|offset| {
            let masked = crate::source_scan::mask_non_code(&document.text[..offset]);
            let lock_call = format!("{receiver}.lock(");
            let unlock_call = format!("{receiver}.unlock(");
            match (masked.rfind(&lock_call), masked.rfind(&unlock_call)) {
                (Some(l), Some(u)) => l > u,
                (Some(_), None) => true,
                _ => false,
            }
        });
        if locked_before {
            if let Some(member_items) =
                self.dot_member_completion_items(document, receiver, position)
            {
                items.extend(member_items);
            }
        }
        Some(dedupe_completion_items(items))
    }

    fn fallback_mutex_completion_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
        receiver: &str,
    ) -> Option<Vec<EditorCompletionItem>> {
        if !self.active_model().supports_processor() {
            return None;
        }
        if fallback_visible_binding_kind(&document.text, position, receiver)
            != Some(FallbackBindingKind::Mutex)
        {
            return None;
        }
        if position_is_inside_deferred_block(&document.text, position) {
            return Some(Vec::new());
        }
        let mut items = mutex_method_completion_items();
        let locked_before = position_to_offset(&document.text, position).is_some_and(|offset| {
            let masked = crate::source_scan::mask_non_code(&document.text[..offset]);
            let lock_call = format!("{receiver}.lock(");
            let unlock_call = format!("{receiver}.unlock(");
            match (masked.rfind(&lock_call), masked.rfind(&unlock_call)) {
                (Some(l), Some(u)) => l > u,
                (Some(_), None) => true,
                _ => false,
            }
        });
        if locked_before {
            if let Some(member_items) =
                self.dot_member_completion_items(document, receiver, position)
            {
                items.extend(member_items);
            }
        }
        Some(dedupe_completion_items(items))
    }

    fn type_surface_completion_items(&self) -> Vec<EditorCompletionItem> {
        let model = self.active_model();
        let mut items = editor_builtin_type_names()
            .iter()
            .filter(|name| editor_type_family_available_in_model(model, builtin_type_family(name)))
            .map(|name| completion_builtin_type_item(name))
            .collect::<Vec<_>>();
        items.extend(
            editor_container_type_names()
                .iter()
                .filter(|name| {
                    editor_type_family_available_in_model(model, container_type_family(name))
                })
                .map(|name| completion_builtin_type_item(name)),
        );
        items.extend(
            editor_shell_type_names()
                .iter()
                .filter(|name| {
                    editor_type_family_available_in_model(model, shell_type_family(name))
                })
                .map(|name| completion_builtin_type_item(name)),
        );
        items.extend(
            editor_structured_type_infos()
                .iter()
                .filter(|info| editor_type_family_available_in_model(model, info.family))
                .map(|info| completion_builtin_type_item(info.name)),
        );
        items.push(completion_builtin_type_item("non"));
        if model.supports_processor() {
            items.push(completion_builtin_type_item("mux"));
        }
        items
    }

    fn type_surface_completion_items_for_target(
        &self,
        forbid_channel: bool,
    ) -> Vec<EditorCompletionItem> {
        let mut items = self.type_surface_completion_items();
        if forbid_channel {
            items.retain(|item| item.label != "chn");
        }
        items
    }

    // COMPILER-BACKED: reads from resolved all_symbols
    fn visible_named_type_completion_items(&self) -> Vec<EditorCompletionItem> {
        let Some(program) = self.current_program() else {
            return Vec::new();
        };
        program
            .all_symbols()
            .filter(|symbol| {
                matches!(
                    symbol.kind,
                    fol_resolver::SymbolKind::Type
                        | fol_resolver::SymbolKind::Alias
                        | fol_resolver::SymbolKind::Standard
                )
            })
            .filter(|symbol| completion_symbol_is_root_visible(program, symbol))
            .map(completion_item_from_symbol)
            .collect()
    }

    // COMPILER-BACKED: reads from resolver namespace/scope + child namespaces + C imports + ent variants
    pub(super) fn qualified_completion_items(&self, qualifier: &str) -> Vec<EditorCompletionItem> {
        let mut items = self.c_import_completion_items(qualifier, None);
        let Some((package, program)) = self.current_resolved_package() else {
            return dedupe_completion_items(items);
        };
        let qualifier_root = qualifier.split("::").next().unwrap_or(qualifier);
        let is_c_import_scope = program.c_import_scope(qualifier).is_some()
            || self.c_imports.iter().any(|c| c.alias == qualifier);
        let imported_root = !is_c_import_scope
            && program.all_symbols().any(|symbol| {
                symbol.kind == fol_resolver::SymbolKind::ImportAlias
                    && symbol.name == qualifier_root
            });

        // Entry (`ent`) variants via `Color::`
        if let Some(typed_pkg) = self
            .typed_workspace
            .as_ref()
            .and_then(|ws| ws.package(&package.identity))
        {
            let tprog = &typed_pkg.program;
            let table = tprog.type_table();
            let qual_key = fol_types::canonical_identifier_key(
                qualifier.rsplit("::").next().unwrap_or(qualifier),
            );
            if let Some(sym) = program.all_symbols().find(|s| {
                matches!(
                    s.kind,
                    fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias
                ) && s.canonical_name == qual_key
            }) {
                if let Some(decl_ty) = tprog.typed_symbol(sym.id).and_then(|s| s.declared_type) {
                    if let Some(ety) = unwrap_entry_type(tprog, decl_ty) {
                        if let Some(layout) = tprog.entry_layout(ety) {
                            for variant in layout {
                                let detail = variant
                                    .payload
                                    .map(|ty| format!("({})", render_checked_type(table, ty)))
                                    .unwrap_or_else(|| "variant".to_string());
                                items.push(EditorCompletionItem {
                                    label: variant.name.clone(),
                                    kind: 20,
                                    detail: Some(detail),
                                    insert_text: None,
                                });
                            }
                        } else if let Some(fol_typecheck::CheckedType::Entry { variants }) =
                            table.get(ety)
                        {
                            for (name, payload) in variants {
                                let detail = payload
                                    .map(|ty| format!("({})", render_checked_type(table, ty)))
                                    .unwrap_or_else(|| "variant".to_string());
                                items.push(EditorCompletionItem {
                                    label: name.clone(),
                                    kind: 20,
                                    detail: Some(detail),
                                    insert_text: None,
                                });
                            }
                        }
                    }
                }
            }
        }

        let full_local_ns = format!("{}::{qualifier}", program.package_name());
        let resolved_qualifier = if program.namespace_scope(qualifier).is_some() {
            qualifier
        } else if !imported_root && program.namespace_scope(&full_local_ns).is_some() {
            full_local_ns.as_str()
        } else {
            qualifier
        };

        if let Some(scope_id) = program.namespace_scope(resolved_qualifier) {
            items.extend(
                program
                    .symbols_in_scope(scope_id)
                    .into_iter()
                    .filter(|symbol| symbol.kind != fol_resolver::SymbolKind::Theorem)
                    .filter(|symbol| {
                        is_c_import_scope
                            || symbol_visibility_matches_namespace_root(symbol, imported_root)
                    })
                    .map(completion_item_from_symbol),
            );
        }

        for source_unit in program.source_units.iter() {
            if source_unit.namespace != resolved_qualifier {
                continue;
            }
            items.extend(
                program
                    .symbols_in_scope(source_unit.scope_id)
                    .into_iter()
                    .filter(|symbol| symbol.kind != fol_resolver::SymbolKind::Theorem)
                    .filter(|symbol| {
                        is_c_import_scope
                            || symbol_visibility_matches_namespace_root(symbol, imported_root)
                    })
                    .map(completion_item_from_symbol),
            );
        }

        let prefix = format!("{resolved_qualifier}::");
        let mut child_namespaces = std::collections::BTreeSet::new();
        for (_, scope) in program.scopes.iter_with_ids() {
            let fol_resolver::ScopeKind::NamespaceRoot { namespace } = &scope.kind else {
                continue;
            };
            let Some(remainder) = namespace.strip_prefix(&prefix) else {
                continue;
            };
            let child = remainder.split("::").next().unwrap_or("");
            if !child.is_empty() {
                child_namespaces.insert(child.to_string());
            }
        }
        // When pruned std loading omitted unused submodules, surface direct bundled std submodules.
        if self.active_model() != TypecheckCapabilityModel::Core
            && self
                .active_internal_standard_aliases
                .iter()
                .any(|alias| alias == qualifier)
        {
            if let Some(std_root) = fol_package::available_bundled_std_root() {
                if let Ok(entries) = std::fs::read_dir(&std_root) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_dir() {
                            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                                if !name.starts_with('.') && path.join("lib.fol").is_file() {
                                    child_namespaces.insert(name.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        items.extend(child_namespaces.into_iter().map(completion_namespace_item));

        dedupe_completion_items(items)
    }

    // COMPILER-BACKED: intrinsic registry is the canonical source
    fn dot_intrinsic_fallback_completion_items(&self) -> Vec<EditorCompletionItem> {
        let model = self.active_model();
        editor_implemented_intrinsics()
            .iter()
            .filter(|entry| entry.surface == IntrinsicSurface::DotRootCall)
            .filter(|entry| editor_intrinsic_available_for_board(model, None, **entry))
            .map(|entry| completion_intrinsic_item(entry.name))
            .collect()
    }

    // COMPILER-BACKED: the keyword set comes from the lexer's own keyword
    // tables, so completion stays in sync with what the language actually lexes.
    fn keyword_completion_items(&self) -> Vec<EditorCompletionItem> {
        use fol_lexer::token::buildin::{
            CONTROL_KEYWORDS, DECLARATION_KEYWORDS, DIAGNOSTIC_KEYWORDS, LITERAL_KEYWORDS,
        };
        const EXTRA_KEYWORDS: &[&str] = &["prf", "all", "exi", "not", "where", "as", "asm"];
        let model = self.active_model();
        DECLARATION_KEYWORDS
            .iter()
            .chain(CONTROL_KEYWORDS.iter())
            .chain(LITERAL_KEYWORDS.iter())
            .chain(DIAGNOSTIC_KEYWORDS.iter())
            .chain(EXTRA_KEYWORDS.iter())
            .filter(|keyword| !matches!(**keyword, "seg" | "def"))
            .filter(|keyword| {
                editor_processor_keyword_infos()
                    .iter()
                    .find(|info| info.name == **keyword)
                    .is_none_or(|info| {
                        info.context == EditorProcessorKeywordContext::Plain
                            && editor_processor_keyword_available_in_model(model, *info)
                    })
            })
            .map(|keyword| completion_keyword_item(keyword))
            .collect()
    }

    fn processor_pipe_stage_completion_items(&self) -> Vec<EditorCompletionItem> {
        let model = self.active_model();
        editor_processor_keyword_infos()
            .iter()
            .filter(|info| info.context == EditorProcessorKeywordContext::PipeStage)
            .filter(|info| editor_processor_keyword_available_in_model(model, **info))
            .map(|info| completion_keyword_item(info.name))
            .collect()
    }

    // COMPILER-BACKED: reads from resolver scope chain
    fn local_completion_items(&self, position: LspPosition) -> Vec<EditorCompletionItem> {
        let Some((program, scope_id)) = self.scope_at_position(position) else {
            return Vec::new();
        };
        let current_file = self
            .analyzed_path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string());
        let mut items = Vec::new();
        let mut cursor = Some(scope_id);
        while let Some(current_scope_id) = cursor {
            for symbol in program.symbols_in_scope(current_scope_id) {
                if !matches!(
                    symbol.kind,
                    fol_resolver::SymbolKind::ValueBinding
                        | fol_resolver::SymbolKind::LabelBinding
                        | fol_resolver::SymbolKind::DestructureBinding
                        | fol_resolver::SymbolKind::Parameter
                        | fol_resolver::SymbolKind::GenericParameter
                        | fol_resolver::SymbolKind::LoopBinder
                        | fol_resolver::SymbolKind::RollingBinder
                        | fol_resolver::SymbolKind::Capture
                ) {
                    continue;
                }
                if matches!(
                    symbol.kind,
                    fol_resolver::SymbolKind::ValueBinding
                        | fol_resolver::SymbolKind::LabelBinding
                        | fol_resolver::SymbolKind::DestructureBinding
                ) {
                    if let (Some(origin), Some(cur_file)) =
                        (symbol.origin.as_ref(), current_file.as_deref())
                    {
                        if origin.file.as_deref() == Some(cur_file) {
                            let sym_line = origin.line.saturating_sub(1) as u32;
                            if sym_line > position.line {
                                continue;
                            }
                        }
                    }
                }
                items.push(completion_item_from_symbol(symbol));
            }
            cursor = program
                .scope(current_scope_id)
                .and_then(|scope| scope.parent);
        }
        items
    }

    // COMPILER-BACKED: reads from resolved program namespace/source-unit scopes
    fn current_package_top_level_completion_items(&self) -> Vec<EditorCompletionItem> {
        self.current_namespace_completion_items(completion_symbol_is_plain_top_level_candidate)
    }

    /// The theorems of the current namespace, which only proofs may name.
    fn current_package_theorem_completion_items(&self) -> Vec<EditorCompletionItem> {
        self.current_namespace_completion_items(|program, symbol| {
            symbol.kind == fol_resolver::SymbolKind::Theorem
                && completion_symbol_is_root_visible(program, symbol)
        })
    }

    fn current_namespace_completion_items(
        &self,
        keep: impl Fn(&fol_resolver::ResolvedProgram, &fol_resolver::ResolvedSymbol) -> bool,
    ) -> Vec<EditorCompletionItem> {
        let Some(program) = self.current_program() else {
            return Vec::new();
        };
        let Some(namespace) = self.current_namespace() else {
            return Vec::new();
        };
        let mut scopes = Vec::new();
        scopes.extend(program.namespace_scope(namespace.as_str()));
        scopes.extend(
            program
                .source_units
                .iter()
                .filter(|unit| unit.namespace == namespace)
                .map(|unit| unit.scope_id),
        );
        scopes
            .into_iter()
            .flat_map(|scope_id| program.symbols_in_scope(scope_id))
            .filter(|symbol| symbol.mounted_from.is_none())
            .filter(|symbol| keep(program, symbol))
            .map(completion_item_from_symbol)
            .collect()
    }

    // COMPILER-BACKED: reads from resolver scope chain
    fn import_alias_completion_items(&self, position: LspPosition) -> Vec<EditorCompletionItem> {
        let Some((program, scope_id)) = self.scope_at_position(position) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        let mut cursor = Some(scope_id);
        while let Some(current_scope_id) = cursor {
            for symbol in program.symbols_in_scope(current_scope_id) {
                if symbol.kind != fol_resolver::SymbolKind::ImportAlias {
                    continue;
                }
                items.push(completion_item_from_symbol(symbol));
            }
            cursor = program
                .scope(current_scope_id)
                .and_then(|scope| scope.parent);
        }
        items
    }

    // FALLBACK: text-scans for `var ` bindings and `fun` parameters when
    // resolver data is absent or incomplete. Required for broken documents.
    fn fallback_local_scope_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Vec<EditorCompletionItem> {
        let offset = position_to_offset(&document.text, position).unwrap_or(document.text.len());
        let masked_before_cursor = crate::source_scan::mask_non_code(&document.text[..offset]);
        let before_cursor = masked_before_cursor.as_str();
        let mut items = self.fallback_import_alias_items(document);
        items.extend(self.fallback_current_package_top_level_items(document, position));

        if let Some((keyword, header)) = last_routine_header(before_cursor) {
            let after_head = strip_routine_head_prefix(header, keyword);
            if let Some(open) = after_head.find('(') {
                if let Some(close) = after_head[open + 1..].find(')') {
                    for param in after_head[open + 1..open + 1 + close].split(',') {
                        let mut lhs = param.split(':').next().unwrap_or("").trim();
                        if let Some(after_opt) = lhs.strip_prefix('[') {
                            if let Some(end_opt) = after_opt.find(']') {
                                lhs = after_opt[end_opt + 1..].trim();
                            }
                        }
                        if !lhs.is_empty()
                            && lhs.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
                        {
                            items.push(EditorCompletionItem {
                                label: lhs.to_string(),
                                kind: 6,
                                detail: Some("parameter".to_string()),
                                insert_text: None,
                            });
                        }
                    }
                }
            }
        }

        for line in before_cursor.lines() {
            if let Some(name) = extract_fallback_binding_name(line.trim()) {
                items.push(EditorCompletionItem {
                    label: name.to_string(),
                    kind: 6,
                    detail: Some("binding".to_string()),
                    insert_text: None,
                });
            }
        }

        items
    }

    // FALLBACK: text-matches current V1 declaration heads when resolver data is absent.
    // when resolver data is absent. Required for broken documents.
    fn fallback_current_package_top_level_items(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Vec<EditorCompletionItem> {
        let mut items = Vec::new();
        let current_routine = current_routine_name(&document.text, position);
        let masked = crate::source_scan::mask_non_code(&document.text);
        for line in masked.lines() {
            let trimmed = line.trim();
            if let Some(name) = fallback_decl_name(trimmed, FALLBACK_ROUTINE_PREFIXES) {
                if current_routine.as_deref() == Some(name.as_str()) {
                    continue;
                }
                items.push(EditorCompletionItem {
                    label: name,
                    kind: 3,
                    detail: Some("routine".to_string()),
                    insert_text: None,
                });
            } else if let Some(name) = fallback_decl_name(trimmed, FALLBACK_TYPE_PREFIXES) {
                items.push(EditorCompletionItem {
                    label: name,
                    kind: 22,
                    detail: Some("type".to_string()),
                    insert_text: None,
                });
            } else if let Some(name) = fallback_decl_name(trimmed, FALLBACK_ALIAS_PREFIXES) {
                items.push(EditorCompletionItem {
                    label: name,
                    kind: 22,
                    detail: Some("type alias".to_string()),
                    insert_text: None,
                });
            }
        }
        items
    }

    // FALLBACK: filters top-level text fallback for type/alias items only
    fn fallback_local_named_type_items(
        &self,
        document: &EditorDocument,
    ) -> Vec<EditorCompletionItem> {
        mark_fallback_completion_items(
            self.fallback_current_package_top_level_items(
                document,
                LspPosition {
                    line: u32::MAX,
                    character: u32::MAX,
                },
            )
            .into_iter()
            .filter(|item| {
                item.detail.as_deref() == Some("type")
                    || item.detail.as_deref() == Some("type alias")
            })
            .collect(),
        )
    }

    // FALLBACK: text-matches `use ` prefix to find import aliases
    fn fallback_import_alias_items(&self, document: &EditorDocument) -> Vec<EditorCompletionItem> {
        crate::source_scan::mask_non_code(&document.text)
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                let rest = trimmed.strip_prefix("use ")?;
                let alias = rest.split(':').next()?.trim();
                (!alias.is_empty()).then(|| EditorCompletionItem {
                    label: alias.to_string(),
                    kind: 9,
                    detail: Some("namespace".to_string()),
                    insert_text: None,
                })
            })
            .collect()
    }

    // FALLBACK: reads imported package files from open buffers or disk + text-scans
    fn fallback_imported_named_type_items(
        &self,
        document: &EditorDocument,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        let aliases = self.fallback_import_alias_items(document);
        let mut items = Vec::new();
        for alias in aliases {
            items.extend(
                self.fallback_imported_package_items(&alias.label, Some(document), open_documents)
                    .into_iter()
                    .filter(|item| {
                        item.detail.as_deref() == Some("type")
                            || item.detail.as_deref() == Some("type alias")
                    }),
            );
        }
        mark_fallback_completion_items(items)
    }

    // FALLBACK: combines entry variants + local namespace + imported package fallbacks
    fn fallback_qualified_completion_items(
        &self,
        qualifier: &str,
        document: Option<&EditorDocument>,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        let c_items = self.c_import_completion_items(qualifier, document);
        if !c_items.is_empty() {
            return dedupe_completion_items(c_items);
        }
        if let Some(doc) = document {
            let type_name = qualifier.rsplit("::").next().unwrap_or(qualifier);
            let variants = fallback_entry_variants_for_type(&doc.text, type_name);
            if !variants.is_empty() {
                return variants
                    .into_iter()
                    .map(|(name, detail)| EditorCompletionItem {
                        label: name,
                        kind: 20,
                        detail: Some(detail),
                        insert_text: None,
                    })
                    .collect();
            }
        }
        let mut items = self.fallback_local_namespace_items(qualifier, open_documents);
        items.extend(self.fallback_imported_package_items(qualifier, document, open_documents));
        mark_fallback_completion_items(dedupe_completion_items(items))
    }

    // FALLBACK: reads imported package files from open buffers or disk + text-scans declarations
    fn fallback_imported_package_items(
        &self,
        qualifier: &str,
        document: Option<&EditorDocument>,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        let Some(package_root) = &self.source_package_root else {
            return Vec::new();
        };
        let text = document
            .map(|doc| doc.text.clone())
            .or_else(|| {
                let target_canon = self.source_document_path.canonicalize().ok();
                open_documents.and_then(|store| {
                    store.iter().find_map(|(_, doc)| {
                        let path = doc.path.as_path();
                        if path == self.source_document_path
                            || target_canon.as_deref().is_some_and(|canon| {
                                path == canon || path.canonicalize().ok().as_deref() == Some(canon)
                            })
                        {
                            Some(doc.text.clone())
                        } else {
                            None
                        }
                    })
                })
            })
            .unwrap_or_else(|| {
                std::fs::read_to_string(&self.source_document_path).unwrap_or_default()
            });
        let mut parts = qualifier.split("::");
        let root_alias = parts.next().unwrap_or(qualifier);
        let namespace_suffix = parts.collect::<Vec<_>>().join("/");
        let masked = crate::source_scan::mask_non_code(&text);
        let rel_path = text
            .lines()
            .zip(masked.lines())
            .find_map(|(source_line, code_line)| {
                let code_rest = code_line.trim().strip_prefix("use ")?;
                let (code_alias, _) = code_rest.split_once(':')?;
                if code_alias.trim() != root_alias {
                    return None;
                }
                let source_rest = source_line.trim().strip_prefix("use ")?;
                let (_, source_rhs) = source_rest.split_once(':')?;
                Some(source_rhs.trim().to_string())
            });
        let Some(rhs) = rel_path else {
            return Vec::new();
        };
        let Some(start) = rhs.find('"') else {
            return Vec::new();
        };
        let tail = &rhs[start + 1..];
        let Some(end) = tail.find('"') else {
            return Vec::new();
        };
        let import_target = &tail[..end];
        let mut target = if rhs.starts_with("pkg") {
            let is_active_std = self
                .active_internal_standard_aliases
                .iter()
                .any(|alias| alias == import_target);
            if is_active_std && self.active_model() == TypecheckCapabilityModel::Core {
                return Vec::new();
            }
            let materialized = package_root.join(".fol/pkg").join(import_target);
            if materialized.is_dir() {
                materialized
            } else if is_active_std {
                fol_package::available_bundled_std_root().unwrap_or(materialized)
            } else {
                return Vec::new();
            }
        } else {
            self.source_document_path
                .parent()
                .unwrap_or(package_root)
                .join(import_target)
        };
        if !namespace_suffix.is_empty() {
            target = target.join(namespace_suffix);
        }
        let mut items = fallback_items_from_package_dir(&target, open_documents);
        if let Ok(entries) = std::fs::read_dir(&target) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        items.push(EditorCompletionItem {
                            label: name.to_string(),
                            kind: 9,
                            detail: Some("namespace".to_string()),
                            insert_text: None,
                        });
                    }
                }
            }
        }
        items
    }

    // FALLBACK: reads filesystem directories and open buffers for namespace items
    fn fallback_local_namespace_items(
        &self,
        qualifier: &str,
        open_documents: Option<&crate::EditorDocumentStore>,
    ) -> Vec<EditorCompletionItem> {
        let Some(package_root) = &self.source_package_root else {
            return Vec::new();
        };
        let namespace_dir = package_root.join("src").join(qualifier.replace("::", "/"));
        let mut items = fallback_items_from_package_dir(&namespace_dir, open_documents);
        if let Ok(entries) = std::fs::read_dir(&namespace_dir) {
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        items.push(EditorCompletionItem {
                            label: name.to_string(),
                            kind: 9,
                            detail: Some("namespace".to_string()),
                            insert_text: None,
                        });
                    }
                }
            }
        }
        items
    }

    pub(super) fn current_program(&self) -> Option<&fol_resolver::ResolvedProgram> {
        let resolved = self.resolved_workspace.as_ref()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        let path_text = analyzed_path.to_string_lossy();
        resolved.packages().find_map(|package| {
            let program = &*package.program;
            program
                .source_units
                .iter()
                .any(|unit| unit.path == path_text)
                .then_some(program)
        })
    }

    fn span_index(
        &self,
        program: &fol_resolver::ResolvedProgram,
    ) -> &super::analysis::SyntaxSpanIndex {
        self.span_index
            .get_or_init(|| super::analysis::SyntaxSpanIndex::build(program))
    }

    fn scope_at_position(
        &self,
        position: LspPosition,
    ) -> Option<(&fol_resolver::ResolvedProgram, fol_resolver::ScopeId)> {
        let program = self.current_program()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        let index = self.span_index(program);
        if let Some(syntax_id) = index.syntax_at_position(analyzed_path.as_path(), position) {
            if let Some(scope_id) = program.scope_for_syntax(syntax_id) {
                return Some((program, scope_id));
            }
        }
        if let Some(scope_id) =
            index.nearest_scope_before_position(analyzed_path.as_path(), position)
        {
            return Some((program, scope_id));
        }
        self.current_source_unit(program)
            .map(|unit| (program, unit.scope_id))
    }

    fn current_namespace(&self) -> Option<String> {
        let program = self.current_program()?;
        self.current_source_unit(program)
            .map(|unit| unit.namespace.clone())
    }

    pub(super) fn current_resolved_package(
        &self,
    ) -> Option<(
        &fol_resolver::ResolvedPackage,
        &fol_resolver::ResolvedProgram,
    )> {
        let resolved = self.resolved_workspace.as_ref()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        let path_text = analyzed_path.to_string_lossy();
        resolved.packages().find_map(|package| {
            package
                .program
                .source_units
                .iter()
                .any(|unit| unit.path == path_text)
                .then_some((package, &*package.program))
        })
    }

    fn call_site_at_position(
        &self,
        program: &fol_resolver::ResolvedProgram,
        document: &EditorDocument,
        cursor_offset: usize,
    ) -> Option<SignatureCallSite> {
        let source_unit = self.current_source_unit(program)?;
        let path = self.analyzed_path.as_ref()?;
        let text = document.text.as_str();
        let masked = crate::source_scan::mask_non_code(text);
        let mut best: Option<SignatureCallSite> = None;
        for item in &program.syntax().source_units {
            if item.path != source_unit.path {
                continue;
            }
            for top_level in &item.items {
                visit_call_sites(
                    &top_level.node,
                    program,
                    path.as_path(),
                    text,
                    &masked,
                    cursor_offset,
                    &mut best,
                );
            }
            break;
        }
        best
    }

    // COMPILER-BACKED: resolver reference lookup (no text fallback)
    pub(super) fn reference_at(
        &self,
        position: LspPosition,
    ) -> Option<fol_resolver::ResolvedReference> {
        let program = self.current_program()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        reference_at_position_in_program(
            program,
            analyzed_path.as_path(),
            position,
            Some(self.span_index(program)),
        )
    }

    // COMPILER-BACKED: typecheck-recorded method-call target (no text fallback)
    pub(super) fn method_target_symbol_at(
        &self,
        position: LspPosition,
    ) -> Option<fol_resolver::SymbolId> {
        let (package, program) = self.current_resolved_package()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        let typed_package = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))?;
        let path_text = analyzed_path.to_string_lossy();
        let line = position.line as usize + 1;
        let column = position.character as usize + 1;

        let mut best: Option<(fol_resolver::SymbolId, usize)> = None;
        for (syntax_id, symbol_id) in typed_package.program.method_call_targets() {
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            if file != path_text.as_ref() {
                continue;
            }
            if !origin_contains(origin, line, column) {
                continue;
            }
            match best {
                Some((_, best_len)) if best_len <= origin.length => {}
                _ => best = Some((symbol_id, origin.length.max(1))),
            }
        }
        best.map(|(symbol_id, _)| symbol_id)
    }

    fn borrow_is_active_at_position(
        &self,
        program: &fol_resolver::ResolvedProgram,
        typed: &fol_typecheck::TypedProgram,
        borrow: &fol_typecheck::model::ActiveBorrow,
        position: LspPosition,
        position_scope: Option<fol_resolver::ScopeId>,
    ) -> bool {
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return false;
        };
        let origin_is_at_or_before = |origin: &fol_parser::ast::SyntaxOrigin| {
            origin.file.as_deref() == analyzed_path.to_str()
                && (
                    origin.line.saturating_sub(1) as u32,
                    origin.column.saturating_sub(1) as u32,
                ) <= (position.line, position.character)
        };
        if !origin_is_at_or_before(&borrow.origin) {
            return false;
        }
        if typed
            .returned_borrow_origin(borrow.binding)
            .is_some_and(origin_is_at_or_before)
        {
            return false;
        }

        let Some(mut scope) = position_scope else {
            return false;
        };
        loop {
            if scope == borrow.scope {
                return true;
            }
            let Some(parent) = program.scope(scope).and_then(|scope| scope.parent) else {
                return false;
            };
            scope = parent;
        }
    }

    // COMPILER-BACKED: resolved symbol + typed type (no text fallback)
    pub(super) fn hover_for_symbol(
        &self,
        symbol_id: fol_resolver::SymbolId,
        position: LspPosition,
        position_scope: Option<fol_resolver::ScopeId>,
    ) -> Option<LspHover> {
        let (package, program) = self.current_resolved_package()?;
        let symbol = program.symbol(symbol_id)?;
        // Local bindings may not carry a declaration origin yet; hover still
        // has useful kind/name/type content without a highlight range.
        let origin = symbol.origin.as_ref();
        let typed_package = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity));
        let type_summary = typed_package
            .and_then(|typed_package| typed_package.program.typed_symbol(symbol_id))
            .and_then(|typed_symbol| typed_symbol.declared_type)
            .map(|type_id| {
                let typed_package = typed_package
                    .expect("typed package should exist when declared type is available");
                render_checked_type(typed_package.program.type_table(), type_id)
            })
            .or_else(|| self.foreign_type_name(program, symbol_id))
            .unwrap_or_else(|| "unknown".to_string());
        let foreign_summary = self
            .foreign_hover_summary(
                program,
                typed_package.map(|typed_package| &typed_package.program),
                symbol_id,
            )
            .unwrap_or_default();
        let ownership_summary = typed_package
            .and_then(|typed_package| {
                let file = self.analyzed_path.as_ref()?.to_str()?;
                typed_package.program.moved_binding_origin_at(
                    symbol_id,
                    file,
                    position.line as usize + 1,
                    position.character as usize + 1,
                )
            })
            .map(|origin| {
                format!(
                    " (moved; ownership transferred at {}:{})",
                    origin.line, origin.column
                )
            })
            .unwrap_or_default();
        let borrow_summary = typed_package
            .and_then(|typed_package| {
                typed_package
                    .program
                    .borrow_for_binding(symbol_id)
                    .map(|borrow| {
                        let owner = program
                            .symbol(borrow.owner)
                            .map(|symbol| symbol.name.as_str())
                            .unwrap_or("owner");
                        format!(
                            " ({} borrow of {owner})",
                            if borrow.mutable { "mutable" } else { "shared" }
                        )
                    })
                    .or_else(|| {
                        typed_package
                            .program
                            .borrows_for_owner(symbol_id)
                            .find(|borrow| {
                                self.borrow_is_active_at_position(
                                    program,
                                    &typed_package.program,
                                    borrow,
                                    position,
                                    position_scope,
                                )
                            })
                            .map(|borrow| {
                                let binding = program
                                    .symbol(borrow.binding)
                                    .map(|symbol| symbol.name.as_str())
                                    .unwrap_or("borrow");
                                if borrow.mutable {
                                    format!(
                                        " (inaccessible while mutable borrow {binding} is active in its lexical scope)"
                                    )
                                } else {
                                    format!(
                                        " (read-only while shared borrow {binding} is active in its lexical scope)"
                                    )
                                }
                            })
                    })
            })
            .unwrap_or_default();
        let pointer_summary = typed_package
            .and_then(|typed_package| {
                let type_id = typed_package.program.typed_symbol(symbol_id)?.declared_type?;
                let (target, shared, weak, borrowed) =
                    pointer_type_info(&typed_package.program, type_id)?;
                let target_name =
                    render_checked_type(typed_package.program.type_table(), target);
                let target_moves = fol_typecheck::exprs::bindings::ownership_moves_on_transfer(
                    &typed_package.program,
                    target,
                );
                Some(if borrowed {
                    if target_moves {
                        format!(
                            " (borrowed pointer; read-only dereference cannot transfer move-only {target_name})"
                        )
                    } else {
                        format!(
                            " (borrowed pointer; read-only dereference clones {target_name})"
                        )
                    }
                } else if weak {
                    format!(
                        " (weak pointer to {target_name}; does not extend lifetime; upgrade to shared pointer before dereferencing)"
                    )
                } else if shared {
                    if target_moves {
                        format!(
                            " (shared refcount pointer; read-only dereference cannot transfer move-only {target_name}; cycles leak, use ptr[weak, {target_name}] to break cycles)"
                        )
                    } else {
                        format!(
                            " (shared refcount pointer; read-only dereference clones {target_name}; cycles leak, use ptr[weak, {target_name}] to break cycles)"
                        )
                    }
                } else if target_moves {
                    format!(
                        " (unique pointer; dereference transfers move-only {target_name} and consumes the pointer; construction requires memo+)"
                    )
                } else {
                    format!(
                        " (unique pointer; dereference reads clone-safe {target_name} without consuming the pointer; construction requires memo+)"
                    )
                })
            })
            .unwrap_or_default();
        let logic_summary = typed_package
            .and_then(|typed_package| {
                relation_hover_summary(&typed_package.program, symbol_id).or_else(|| {
                    (symbol.kind == fol_resolver::SymbolKind::ClauseLabel).then(|| {
                        clause_label_hover_summary(program, &typed_package.program, symbol)
                    })?
                })
            })
            .unwrap_or_default();
        let kind_label = if typed_package
            .is_some_and(|typed_package| typed_package.program.log_signature(symbol_id).is_some())
        {
            "log"
        } else {
            render_symbol_kind(symbol.kind)
        };
        let theorem = (symbol.kind == fol_resolver::SymbolKind::Theorem)
            .then(|| self.hover_for_theorem(symbol))
            .flatten();
        let proof_suffix = (symbol.kind == fol_resolver::SymbolKind::Routine)
            .then(|| self.routine_proof_hover_suffix(symbol))
            .flatten()
            .unwrap_or_default();
        let doc_suffix = extract_symbol_doc_comment(self, symbol)
            .map(|doc| format!("\n\n{doc}"))
            .unwrap_or_default();
        let header = if matches!(
            symbol.kind,
            fol_resolver::SymbolKind::Standard | fol_resolver::SymbolKind::ClauseLabel
        ) && type_summary == "unknown"
        {
            format!("{kind_label} {}", symbol.name)
        } else {
            format!("{kind_label} {}: {type_summary}", symbol.name)
        };
        Some(LspHover {
            contents: theorem.unwrap_or_else(|| {
                format!(
                    "{header}{ownership_summary}{borrow_summary}{pointer_summary}{foreign_summary}{logic_summary}{proof_suffix}{doc_suffix}"
                )
            }),
            range: origin.map(|origin| {
                location_to_range(&fol_diagnostics::DiagnosticLocation {
                    file: origin
                        .file
                        .as_deref()
                        .map(|file| self.map_analyzed_file_to_source(file)),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                })
            }),
        })
    }

    pub(super) fn hover_for_reference(
        &self,
        reference: &fol_resolver::ResolvedReference,
        position: LspPosition,
    ) -> Option<LspHover> {
        let mut hover =
            self.hover_for_symbol(reference.resolved?, position, Some(reference.scope))?;
        if let (Some((_, program)), Some(syntax_id)) =
            (self.current_resolved_package(), reference.anchor())
        {
            if let Some(origin) = program.syntax_index().origin(syntax_id) {
                hover.range = Some(location_to_range(&fol_diagnostics::DiagnosticLocation {
                    file: origin
                        .file
                        .as_deref()
                        .map(|file| self.map_analyzed_file_to_source(file)),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                }));
            }
        }
        Some(hover)
    }

    // COMPILER-BACKED: the textual layer only locates the operand adjacent to
    // the pipe keyword; value and error types come from the typed symbol.
    pub(super) fn hover_for_processor_pipe_stage(
        &self,
        operand_position: LspPosition,
        stage: &str,
    ) -> Option<LspHover> {
        let reference = self.reference_at(operand_position)?;
        let symbol_id = reference.resolved?;
        let (package, _) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let type_id = typed_package
            .program
            .typed_symbol(symbol_id)?
            .declared_type?;
        let table = typed_package.program.type_table();

        let contents = match (stage, table.get(type_id)?) {
            (
                "await",
                fol_typecheck::CheckedType::Eventual {
                    value_type,
                    error_type,
                },
            ) => {
                let value = render_checked_type(table, *value_type);
                match error_type {
                    Some(error) => format!(
                        "| await: blocks for `{value}` and preserves recoverable error `{}`; handle it immediately with `||` or `check(...)`",
                        render_checked_type(table, *error)
                    ),
                    None => format!("| await: blocks for `{value}`"),
                }
            }
            ("async", fol_typecheck::CheckedType::Routine(signature)) => {
                let value = signature
                    .return_type
                    .map(|type_id| render_checked_type(table, type_id))
                    .unwrap_or_else(|| "non".to_string());
                match signature.error_type {
                    Some(error) => format!(
                        "| async: spawns an OS thread; yields an internal eventual of `{value}` with recoverable error `{}`; it must be awaited and handled before lexical fallthrough, break, return, or report, and every continuing branch must preserve or discharge the obligation",
                        render_checked_type(table, error)
                    ),
                    None => format!(
                        "| async: spawns an OS thread; yields an internal eventual of `{value}`"
                    ),
                }
            }
            _ => return None,
        };
        Some(LspHover {
            contents,
            range: None,
        })
    }

    // COMPILER-BACKED: endpoint element types come from the resolved channel
    // binding rather than reparsing its declaration text.
    pub(super) fn hover_for_channel_endpoint(
        &self,
        channel_position: LspPosition,
        endpoint: &str,
    ) -> Option<LspHover> {
        let reference = self.reference_at(channel_position)?;
        let symbol_id = reference.resolved?;
        let (package, _) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let type_id = typed_package
            .program
            .typed_symbol(symbol_id)?
            .declared_type?;
        let table = typed_package.program.type_table();
        let element = match table.get(type_id)? {
            fol_typecheck::CheckedType::Channel { element_type }
            | fol_typecheck::CheckedType::ChannelSender { element_type } => {
                render_checked_type(table, *element_type)
            }
            _ => return None,
        };
        Some(LspHover {
            contents: if endpoint == "tx" {
                format!("c[tx]: non-blocking send of `{element}`")
            } else {
                format!("c[rx]: blocking receive of `{element}`; iteration continues until closed")
            },
            range: None,
        })
    }

    // COMPILER-BACKED: parameter declaration sites are not references, so use
    // the resolver scope chain to find the named symbol and its typed mutex bit.
    pub(super) fn hover_for_mutex_binding(
        &self,
        position: LspPosition,
        name: &str,
    ) -> Option<LspHover> {
        let (program, mut scope_id) = self.scope_at_position(position)?;
        let key = fol_types::canonical_identifier_key(name);
        let symbol_id = loop {
            if let Some(symbol) = program
                .symbols_named_in_scope(scope_id, &key)
                .into_iter()
                .find(|symbol| symbol.kind == fol_resolver::SymbolKind::Parameter)
            {
                break symbol.id;
            }
            scope_id = program.scope(scope_id)?.parent?;
        };
        let (package, _) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let symbol = typed_package.program.typed_symbol(symbol_id)?;
        if !symbol.is_mutex {
            return None;
        }
        let guarded =
            render_checked_type(typed_package.program.type_table(), symbol.declared_type?);
        Some(LspHover {
            contents: format!(
                "mux[T]: mutex-guarded shared `{guarded}` (auto-unlock at scope end)"
            ),
            range: None,
        })
    }

    // COMPILER-BACKED: dereference hover is derived from the operand's checked
    // pointer type; the source scan only identifies the adjacent operand.
    pub(super) fn hover_for_dereference(&self, operand_position: LspPosition) -> Option<LspHover> {
        let reference = self.reference_at(operand_position)?;
        let symbol_id = reference.resolved?;
        let (package, _) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let type_id = typed_package
            .program
            .typed_symbol(symbol_id)?
            .declared_type?;
        let table = typed_package.program.type_table();
        let (target, shared, _weak, borrowed) = pointer_type_info(&typed_package.program, type_id)?;
        let target_name = render_checked_type(table, target);
        let target_moves = fol_typecheck::exprs::bindings::ownership_moves_on_transfer(
            &typed_package.program,
            target,
        );
        let contents = if borrowed {
            if target_moves {
                format!(
                    "[drf]: read-only borrowed pointer cannot transfer move-only `{target_name}`"
                )
            } else {
                format!(
                    "[drf]: read-only borrowed pointer clones `{target_name}` without consuming the pointer"
                )
            }
        } else if shared {
            if target_moves {
                format!("[drf]: shared pointer cannot transfer move-only `{target_name}`")
            } else {
                format!(
                    "[drf]: read-only shared pointer clones `{target_name}` without consuming the pointer"
                )
            }
        } else if target_moves {
            format!("[drf]: transfers move-only `{target_name}` and consumes the unique pointer")
        } else {
            format!("[drf]: reads clone-safe `{target_name}` without consuming the unique pointer")
        };
        Some(LspHover {
            contents,
            range: None,
        })
    }

    pub(super) fn hover_inline_asm(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Option<LspHover> {
        let (_, program) = self.current_resolved_package()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        super::asm::hover_inline_asm_in_fol(document, program, analyzed_path.as_path(), position)
    }

    // COMPILER-BACKED: expression-level hover fallback via TypedNode when no
    // symbol/reference sits directly under the cursor.
    pub(super) fn hover_for_expression_at(&self, position: LspPosition) -> Option<LspHover> {
        let (package, program) = self.current_resolved_package()?;
        let analyzed_path = self.analyzed_path.as_ref()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let syntax_id = self
            .span_index(program)
            .syntax_at_position(analyzed_path.as_path(), position)?;
        let node = typed_package.program.typed_node(syntax_id)?;
        let type_id = node.inferred_type?;
        let table = typed_package.program.type_table();
        let rendered = render_checked_type(table, type_id);
        let contents = if let Some(query) = typed_package.program.logic_query(syntax_id) {
            let arg_modes = query
                .args
                .iter()
                .map(|arg| match arg {
                    fol_typecheck::logic::QueryArg::Relation => "rel",
                    fol_typecheck::logic::QueryArg::Bound => "bound",
                    fol_typecheck::logic::QueryArg::Free => "free(_)",
                })
                .collect::<Vec<_>>()
                .join(", ");
            let res = render_checked_type(table, query.result_type);
            format!("```fol\nquery({arg_modes}) -> {res}\n```")
        } else {
            match node.recoverable_effect {
                Some(effect) => {
                    let err = render_checked_type(table, effect.error_type);
                    format!("```fol\n{rendered} / {err}\n```")
                }
                None => format!("```fol\n{rendered}\n```"),
            }
        };
        let range = program.syntax_index().origin(syntax_id).map(|origin| {
            location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: origin
                    .file
                    .as_deref()
                    .map(|file| self.map_analyzed_file_to_source(file)),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            })
        });
        Some(LspHover { contents, range })
    }

    // COMPILER-BACKED: resolved symbol origin (or C header origin for foreign routines)
    pub(super) fn definition_for_symbol(
        &self,
        symbol_id: fol_resolver::SymbolId,
    ) -> Option<LspLocation> {
        let (package, program) = self.current_resolved_package()?;
        let symbol = program.symbol(symbol_id)?;
        if let Some(origin) = symbol.origin.as_ref() {
            let file = self.map_analyzed_file_to_source(origin.file.as_ref()?);
            let uri = EditorDocumentUri::from_file_path(PathBuf::from(&file))
                .map(|u| u.as_str().to_string())
                .unwrap_or_else(|_| format!("file://{file}"));
            return Some(LspLocation {
                uri,
                range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                    file: Some(file),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                }),
            });
        }
        if symbol.name == "self" {
            if let Some(typed_pkg) = self
                .typed_workspace
                .as_ref()
                .and_then(|ws| ws.package(&package.identity))
            {
                if let Some(ty_id) = typed_pkg
                    .program
                    .typed_symbol(symbol_id)
                    .and_then(|s| s.declared_type)
                {
                    if let Some(type_sym) =
                        declared_type_symbol(typed_pkg.program.type_table(), ty_id)
                    {
                        return self.definition_for_symbol(type_sym);
                    }
                }
            }
        }
        self.foreign_definition(program, symbol_id)
    }

    pub(super) fn hover_member_or_intrinsic_at(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Option<LspHover> {
        let line = document
            .text
            .split('\n')
            .nth(position.line as usize)
            .map(|l| l.strip_suffix('\r').unwrap_or(l))?;
        let chars: Vec<char> = line.chars().collect();
        let cursor = (position.character as usize).min(chars.len());
        let mut start = cursor;
        while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
            start -= 1;
        }
        let mut end = cursor;
        while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
            end += 1;
        }
        if start == end {
            return None;
        }
        let word: String = chars[start..end].iter().collect();
        let word_range = LspRange {
            start: LspPosition {
                line: position.line,
                character: start as u32,
            },
            end: LspPosition {
                line: position.line,
                character: end as u32,
            },
        };
        if start > 0 && chars[start - 1] == '.' {
            let before_dot: String = chars[..start - 1].iter().collect();
            let before_trimmed = before_dot.trim_end();
            if before_trimmed.is_empty()
                || before_trimmed.chars().next_back().is_some_and(|ch| {
                    matches!(
                        ch,
                        '(' | '['
                            | '{'
                            | ','
                            | ';'
                            | '='
                            | ':'
                            | '+'
                            | '-'
                            | '*'
                            | '/'
                            | '!'
                            | '?'
                            | '|'
                            | '&'
                    ) || ch.is_whitespace()
                })
            {
                if word == "build"
                    && self
                        .source_document_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        == Some("build.fol")
                {
                    return Some(LspHover {
                        contents: "intrinsic .build(): BuildContext".to_string(),
                        range: Some(word_range),
                    });
                }
                if let Ok(entry) =
                    fol_intrinsics::select_intrinsic(IntrinsicSurface::DotRootCall, &word)
                {
                    return Some(LspHover {
                        contents: format!("intrinsic .{} ({:?})", entry.name, entry.category),
                        range: Some(word_range),
                    });
                }
            } else {
                let recv: String = before_trimmed
                    .chars()
                    .rev()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                if !recv.is_empty() {
                    if let Some(items) = self.dot_member_completion_items(document, &recv, position)
                    {
                        if let Some(item) = items.into_iter().find(|i| i.label == word) {
                            let kind = match item.kind {
                                5 => "field",
                                20 => "variant",
                                _ => "member",
                            };
                            let detail = item.detail.unwrap_or_else(|| "unknown".to_string());
                            return Some(LspHover {
                                contents: format!("{kind} {word}: {detail}"),
                                range: Some(word_range),
                            });
                        }
                    }
                }
            }
        }
        None
    }

    pub(super) fn definition_for_reference(
        &self,
        reference: &fol_resolver::ResolvedReference,
    ) -> Option<LspLocation> {
        self.definition_for_symbol(reference.resolved?)
    }

    pub(super) fn references_for_reference(
        &self,
        reference: &fol_resolver::ResolvedReference,
        include_declaration: bool,
    ) -> Vec<LspLocation> {
        let Some(symbol_id) = reference.resolved else {
            return Vec::new();
        };
        self.references_for_symbol(symbol_id, include_declaration)
    }

    pub(super) fn references_for_symbol(
        &self,
        symbol_id: fol_resolver::SymbolId,
        include_declaration: bool,
    ) -> Vec<LspLocation> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let symbol_ids = capture_linked_symbol_ids(program, symbol_id);
        let mut locations = Vec::new();

        if include_declaration {
            for symbol_id in &symbol_ids {
                let Some(symbol) = program.symbol(*symbol_id) else {
                    continue;
                };
                let Some(origin) = symbol.origin.as_ref() else {
                    continue;
                };
                let Some(file) = origin.file.as_ref() else {
                    continue;
                };
                let source_file = self.map_analyzed_file_to_source(file);
                let loc_uri = EditorDocumentUri::from_file_path(PathBuf::from(&source_file))
                    .map(|u| u.as_str().to_string())
                    .unwrap_or_else(|_| format!("file://{source_file}"));
                locations.push(LspLocation {
                    uri: loc_uri,
                    range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                        file: Some(source_file),
                        line: origin.line,
                        column: origin.column,
                        length: Some(origin.length),
                    }),
                });
            }
        }

        for hit in program
            .all_references()
            .filter(|hit| hit.resolved.is_some_and(|id| symbol_ids.contains(&id)))
        {
            let Some(syntax_id) = hit.anchor() else {
                continue;
            };
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            let Some(file) = origin.file.as_ref() else {
                continue;
            };
            let source_file = self.map_analyzed_file_to_source(file);
            let loc_uri = EditorDocumentUri::from_file_path(PathBuf::from(&source_file))
                .map(|u| u.as_str().to_string())
                .unwrap_or_else(|_| format!("file://{source_file}"));
            locations.push(LspLocation {
                uri: loc_uri,
                range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                    file: Some(source_file),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                }),
            });
        }

        if let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        {
            for (syntax_id, target_id) in typed_package.program.method_call_targets() {
                if !symbol_ids.contains(&target_id) {
                    continue;
                }
                let Some(origin) = program.syntax_index().origin(syntax_id) else {
                    continue;
                };
                let Some(file) = origin.file.as_ref() else {
                    continue;
                };
                let source_file = self.map_analyzed_file_to_source(file);
                let loc_uri = EditorDocumentUri::from_file_path(PathBuf::from(&source_file))
                    .map(|u| u.as_str().to_string())
                    .unwrap_or_else(|_| format!("file://{source_file}"));
                locations.push(LspLocation {
                    uri: loc_uri,
                    range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                        file: Some(source_file),
                        line: origin.line,
                        column: origin.column,
                        length: Some(origin.length),
                    }),
                });
            }
        }

        locations.sort_by(|left, right| {
            left.uri
                .cmp(&right.uri)
                .then(left.range.start.line.cmp(&right.range.start.line))
                .then(left.range.start.character.cmp(&right.range.start.character))
        });
        locations.dedup_by(|left, right| left == right);
        locations
    }

    pub(super) fn rename_for_reference(
        &self,
        reference: &fol_resolver::ResolvedReference,
        new_name: &str,
    ) -> EditorResult<(LspWorkspaceEdit, String)> {
        let symbol_id = reference.resolved.ok_or_else(|| {
            EditorError::new(EditorErrorKind::InvalidInput, "rename target is unresolved")
        })?;
        self.rename_for_symbol_id(symbol_id, new_name)
    }

    pub(super) fn rename_for_symbol_id(
        &self,
        symbol_id: fol_resolver::SymbolId,
        new_name: &str,
    ) -> EditorResult<(LspWorkspaceEdit, String)> {
        ensure_renameable_identifier(new_name)?;
        let (program, symbol) = self.validated_rename_symbol(symbol_id)?;
        let symbol_ids = capture_linked_symbol_ids(program, symbol.id);

        let mut edits = Vec::new();
        for symbol_id in &symbol_ids {
            let Some(symbol) = program.symbol(*symbol_id) else {
                continue;
            };
            let declaration = symbol.origin.as_ref().ok_or_else(|| {
                EditorError::new(
                    EditorErrorKind::InvalidInput,
                    "rename target is missing a declaration location",
                )
            })?;
            let declaration_file = declaration.file.as_ref().ok_or_else(|| {
                EditorError::new(
                    EditorErrorKind::InvalidInput,
                    "rename target is missing a declaration file",
                )
            })?;
            edits.push((
                self.map_analyzed_file_to_source(declaration_file),
                LspTextEdit {
                    range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                        file: Some(self.map_analyzed_file_to_source(declaration_file)),
                        line: declaration.line,
                        column: declaration.column,
                        length: Some(declaration.length),
                    }),
                    new_text: new_name.to_string(),
                },
            ));
        }

        for hit in program
            .all_references()
            .filter(|hit| hit.resolved.is_some_and(|id| symbol_ids.contains(&id)))
        {
            let Some(syntax_id) = hit.anchor() else {
                continue;
            };
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            let Some(file) = origin.file.as_ref() else {
                continue;
            };
            edits.push((
                self.map_analyzed_file_to_source(file),
                LspTextEdit {
                    range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                        file: Some(self.map_analyzed_file_to_source(file)),
                        line: origin.line,
                        column: origin.column,
                        length: Some(origin.length),
                    }),
                    new_text: new_name.to_string(),
                },
            ));
        }

        if let Some((package, _)) = self.current_resolved_package() {
            if let Some(typed_package) = self
                .typed_workspace
                .as_ref()
                .and_then(|typed| typed.package(&package.identity))
            {
                for (syntax_id, target_id) in typed_package.program.method_call_targets() {
                    if !symbol_ids.contains(&target_id) {
                        continue;
                    }
                    let Some(origin) = program.syntax_index().origin(syntax_id) else {
                        continue;
                    };
                    let Some(file) = origin.file.as_ref() else {
                        continue;
                    };
                    edits.push((
                        self.map_analyzed_file_to_source(file),
                        LspTextEdit {
                            range: location_to_range(&fol_diagnostics::DiagnosticLocation {
                                file: Some(self.map_analyzed_file_to_source(file)),
                                line: origin.line,
                                column: origin.column,
                                length: Some(origin.length),
                            }),
                            new_text: new_name.to_string(),
                        },
                    ));
                }
            }
        }

        edits.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then(left.1.range.start.line.cmp(&right.1.range.start.line))
                .then(
                    left.1
                        .range
                        .start
                        .character
                        .cmp(&right.1.range.start.character),
                )
        });
        edits.dedup_by(|left, right| left == right);
        let mut changes = std::collections::BTreeMap::new();
        for (file, edit) in edits {
            let uri = EditorDocumentUri::from_file_path(PathBuf::from(file))?;
            changes
                .entry(uri.as_str().to_string())
                .or_insert_with(Vec::new)
                .push(edit);
        }
        for edits in changes.values_mut() {
            edits.sort_by(|left, right| {
                left.range
                    .start
                    .line
                    .cmp(&right.range.start.line)
                    .then(left.range.start.character.cmp(&right.range.start.character))
            });
        }
        Ok((LspWorkspaceEdit { changes }, symbol.canonical_name.clone()))
    }

    fn validated_rename_target<'a>(
        &'a self,
        reference: &fol_resolver::ResolvedReference,
    ) -> EditorResult<(
        &'a fol_resolver::ResolvedProgram,
        &'a fol_resolver::ResolvedSymbol,
    )> {
        let symbol_id = reference.resolved.ok_or_else(|| {
            EditorError::new(EditorErrorKind::InvalidInput, "rename target is unresolved")
        })?;
        self.validated_rename_symbol(symbol_id)
    }

    fn validated_rename_symbol(
        &self,
        symbol_id: fol_resolver::SymbolId,
    ) -> EditorResult<(
        &fol_resolver::ResolvedProgram,
        &fol_resolver::ResolvedSymbol,
    )> {
        self.resolved_workspace.as_ref().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename requires a resolved workspace",
            )
        })?;
        let analyzed_path = self.analyzed_path.as_ref().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename target has no analyzed document path",
            )
        })?;
        let analyzed_path_text = analyzed_path.to_string_lossy().to_string();

        let (_, program) = self.current_resolved_package().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename target symbol was not found in the resolved workspace",
            )
        })?;
        let Some(symbol) = program.symbol(symbol_id) else {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename target symbol was not found in the resolved workspace",
            ));
        };

        if !matches!(
            symbol.kind,
            fol_resolver::SymbolKind::ValueBinding
                | fol_resolver::SymbolKind::LabelBinding
                | fol_resolver::SymbolKind::DestructureBinding
                | fol_resolver::SymbolKind::Parameter
                | fol_resolver::SymbolKind::GenericParameter
                | fol_resolver::SymbolKind::Routine
                | fol_resolver::SymbolKind::Theorem
                | fol_resolver::SymbolKind::Type
                | fol_resolver::SymbolKind::Alias
                | fol_resolver::SymbolKind::Standard
                | fol_resolver::SymbolKind::ImportAlias
                | fol_resolver::SymbolKind::Definition
                | fol_resolver::SymbolKind::Capture
                | fol_resolver::SymbolKind::LoopBinder
                | fol_resolver::SymbolKind::RollingBinder
                | fol_resolver::SymbolKind::ClauseLabel
        ) {
            return Err(EditorError::new(
                    EditorErrorKind::InvalidInput,
                    format!(
                        "rename currently supports same-file local and current-package top-level symbols only, not {}",
                        render_symbol_kind(symbol.kind)
                    ),
                ));
        }

        let declaration = symbol.origin.as_ref().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename target is missing a declaration location",
            )
        })?;
        let declaration_file = declaration.file.as_ref().ok_or_else(|| {
            EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename target is missing a declaration file",
            )
        })?;
        // Build manifests (`build.fol`) declare the build entry graph, not
        // ordinary renameable source. The build entry routine name is a
        // fixed contract with the build system, so rename stays outside the
        // safe boundary for symbols declared in a build file.
        if Path::new(declaration_file.as_ref())
            .file_name()
            .and_then(|name| name.to_str())
            == Some("build.fol")
        {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename does not support build entry symbols",
            ));
        }
        let _ = analyzed_path_text;
        let in_current_package =
            |file: &str| program.source_units.iter().any(|unit| unit.path == file);
        if !in_current_package(declaration_file.as_ref()) {
            return Err(EditorError::new(
                EditorErrorKind::InvalidInput,
                "rename currently supports same-file symbols only",
            ));
        }

        for hit in program
            .all_references()
            .filter(|hit| hit.resolved == Some(symbol_id))
        {
            let Some(syntax_id) = hit.anchor() else {
                continue;
            };
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            if !in_current_package(file) {
                return Err(EditorError::new(
                    EditorErrorKind::InvalidInput,
                    "rename currently supports same-file symbols only",
                ));
            }
        }
        Ok((program, symbol))
    }

    // COMPILER-BACKED: resolved symbols by path (no text fallback)
    pub(super) fn document_symbols_for_current_path(&self) -> Vec<LspDocumentSymbol> {
        let resolved = match &self.resolved_workspace {
            Some(resolved) => resolved,
            None => return Vec::new(),
        };
        let Some(analyzed_path) = &self.analyzed_path else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let mut symbols = Vec::new();
        for package in resolved.packages() {
            let program = &*package.program;
            for symbol in program.all_symbols() {
                let Some(origin) = &symbol.origin else {
                    continue;
                };
                let Some(file) = origin.file.as_deref() else {
                    continue;
                };
                if file != path_text.as_ref() {
                    continue;
                }
                let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
                    file: Some(file.to_string()),
                    line: origin.line,
                    column: origin.column,
                    length: Some(origin.length),
                });
                symbols.push(LspDocumentSymbol {
                    name: symbol.name.clone(),
                    kind: symbol_kind_code(symbol.kind),
                    range,
                    selection_range: range,
                    children: Vec::new(),
                });
            }
        }
        if let Some((program, source_unit)) = self.current_syntax_source_unit() {
            let syntax_symbols = syntax_document_symbols(program, source_unit);
            let expanded_ranges = syntax_symbols
                .iter()
                .map(|symbol| (document_symbol_key(symbol), symbol.range))
                .collect::<std::collections::BTreeMap<_, _>>();
            for symbol in &mut symbols {
                if let Some(expanded) = expanded_ranges.get(&document_symbol_key(symbol)) {
                    symbol.range = *expanded;
                }
            }
            let mut seen = symbols
                .iter()
                .map(document_symbol_key)
                .collect::<std::collections::BTreeSet<_>>();
            for symbol in syntax_symbols {
                if seen.insert(document_symbol_key(&symbol)) {
                    symbols.push(symbol);
                }
            }
        }
        symbols.sort_by(|left, right| {
            left.range
                .start
                .line
                .cmp(&right.range.start.line)
                .then(left.range.start.character.cmp(&right.range.start.character))
                .then(right.range.end.line.cmp(&left.range.end.line))
                .then(right.range.end.character.cmp(&left.range.end.character))
                .then(left.name.cmp(&right.name))
        });
        nest_document_symbols(symbols)
    }

    fn symbol_at_position(&self, position: LspPosition) -> Option<fol_resolver::SymbolId> {
        self.reference_at(position)
            .and_then(|reference| reference.resolved)
            .or_else(|| self.method_target_symbol_at(position))
    }

    fn current_document_uri(&self) -> Option<String> {
        let path = self.analyzed_path.as_ref()?;
        let source = self.map_analyzed_file_to_source(&path.to_string_lossy());
        Some(
            EditorDocumentUri::from_file_path(PathBuf::from(&source))
                .map(|uri| uri.as_str().to_string())
                .unwrap_or_else(|_| format!("file://{source}")),
        )
    }

    // COMPILER-BACKED: symbol or expression under cursor -> its type -> that type's decl
    pub(super) fn type_definition_at(&self, position: LspPosition) -> Option<LspLocation> {
        let (package, program) = self.current_resolved_package()?;
        let typed_package = self.typed_workspace.as_ref()?.package(&package.identity)?;
        let type_id = self
            .symbol_at_position(position)
            .and_then(|symbol_id| typed_package.program.typed_symbol(symbol_id)?.declared_type)
            .or_else(|| {
                let syntax_id = self
                    .span_index(program)
                    .syntax_at_position(self.analyzed_path.as_deref()?, position)?;
                typed_package
                    .program
                    .typed_node(syntax_id)
                    .and_then(|node| node.inferred_type)
            })?;
        let type_symbol = declared_type_symbol(typed_package.program.type_table(), type_id)?;
        self.definition_for_symbol(type_symbol)
    }

    // COMPILER-BACKED: protocol standard or required method -> its conforming types
    pub(super) fn implementations_at(&self, position: LspPosition) -> Vec<LspLocation> {
        let Some(symbol_id) = self.symbol_at_position(position) else {
            return Vec::new();
        };
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(symbol) = program.symbol(symbol_id) else {
            return Vec::new();
        };
        let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        else {
            return Vec::new();
        };
        let target_standard_id = if symbol.kind == fol_resolver::SymbolKind::Standard {
            Some(symbol_id)
        } else if symbol.kind == fol_resolver::SymbolKind::Routine {
            typed_package
                .program
                .all_typed_standards()
                .find(|s| {
                    s.required_routines
                        .iter()
                        .any(|req| req.name == symbol.name)
                })
                .map(|s| s.symbol_id)
        } else {
            None
        };
        let Some(standard_id) = target_standard_id else {
            return Vec::new();
        };
        let mut locations = Vec::new();
        for conformance in typed_package.program.all_typed_conformances() {
            if conformance.standard_symbol_ids.contains(&standard_id) {
                if let Some(location) = self.definition_for_symbol(conformance.type_symbol_id) {
                    locations.push(location);
                }
            }
        }
        locations.sort_by(|left, right| {
            left.uri
                .cmp(&right.uri)
                .then(left.range.start.line.cmp(&right.range.start.line))
        });
        locations.dedup();
        locations
    }

    // COMPILER-BACKED: occurrences of the symbol under the cursor, current file only
    pub(super) fn document_highlights_at(
        &self,
        document: &EditorDocument,
        position: LspPosition,
    ) -> Vec<LspDocumentHighlight> {
        let Some(current_uri) = self.current_document_uri() else {
            return Vec::new();
        };
        let target_symbol_id = self
            .reference_at(position)
            .and_then(|r| r.resolved)
            .or_else(|| self.method_target_symbol_at(position));
        let Some(symbol_id) = target_symbol_id else {
            return Vec::new();
        };
        let decl_ranges: Vec<LspRange> = self
            .current_resolved_package()
            .map(|(_, program)| {
                capture_linked_symbol_ids(program, symbol_id)
                    .into_iter()
                    .filter_map(|id| program.symbol(id)?.origin.as_ref())
                    .filter_map(|origin| {
                        let file = self.map_analyzed_file_to_source(origin.file.as_deref()?);
                        let uri = EditorDocumentUri::from_file_path(PathBuf::from(&file)).ok()?;
                        (uri.as_str() == current_uri).then(|| {
                            location_to_range(&fol_diagnostics::DiagnosticLocation {
                                file: Some(file),
                                line: origin.line,
                                column: origin.column,
                                length: Some(origin.length),
                            })
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let locations = self.references_for_symbol(symbol_id, true);
        let mut highlights = locations
            .into_iter()
            .filter(|location| location.uri == current_uri)
            .map(|location| {
                let is_write = decl_ranges.contains(&location.range)
                    || highlight_range_is_assignment_target(&document.text, location.range);
                LspDocumentHighlight {
                    range: location.range,
                    kind: Some(if is_write { 3 } else { 2 }),
                }
            })
            .collect::<Vec<_>>();
        highlights.sort_by(|left, right| {
            left.range
                .start
                .line
                .cmp(&right.range.start.line)
                .then(left.range.start.character.cmp(&right.range.start.character))
        });
        highlights.dedup();
        highlights
    }

    // COMPILER-BACKED: the renameable identifier range under the cursor
    pub(super) fn prepare_rename_at(
        &self,
        position: LspPosition,
    ) -> Option<LspPrepareRenameResult> {
        if let Some(reference) = self.reference_at(position) {
            let (program, symbol) = self.validated_rename_target(&reference).ok()?;
            let origin = reference
                .anchor()
                .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
                .or(symbol.origin.as_ref())?;
            let file = origin.file.as_ref()?;
            let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: Some(self.map_analyzed_file_to_source(file)),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            });
            return Some(LspPrepareRenameResult {
                range,
                placeholder: symbol.name.clone(),
            });
        }
        let symbol_id = self.method_target_symbol_at(position)?;
        let (program, symbol) = self.validated_rename_symbol(symbol_id).ok()?;
        let syntax_id = self
            .analyzed_path
            .as_deref()
            .and_then(|path| self.span_index(program).syntax_at_position(path, position));
        let origin = syntax_id
            .and_then(|id| program.syntax_index().origin(id))
            .or(symbol.origin.as_ref())?;
        let file = origin.file.as_ref()?;
        let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
            file: Some(self.map_analyzed_file_to_source(file)),
            line: origin.line,
            column: origin.column,
            length: Some(origin.length),
        });
        Some(LspPrepareRenameResult {
            range,
            placeholder: symbol.name.clone(),
        })
    }

    // Structural folding of multi-line delimiters, block comments, contiguous import
    // groups, and contiguous line comments. Masks strings/comments first.
    pub(super) fn folding_ranges(&self, document: &EditorDocument) -> Vec<LspFoldingRange> {
        let mut ranges: Vec<LspFoldingRange> = scan_brace_blocks(&document.text)
            .into_iter()
            .filter(|(start, end)| end.line > start.line)
            .map(|(start, end)| LspFoldingRange {
                start_line: start.line,
                start_character: None,
                end_line: end.line,
                end_character: None,
                kind: None,
            })
            .collect();
        ranges.extend(scan_delimited_folds(&document.text, '(', ')'));
        ranges.extend(scan_delimited_folds(&document.text, '[', ']'));
        ranges.extend(scan_block_comment_folds(&document.text));
        let masked = crate::source_scan::mask_non_code(&document.text);
        ranges.extend(scan_line_group_folds(&masked, "imports", |line| {
            line.starts_with("use ") || line.starts_with("use[")
        }));
        ranges.extend(scan_masked_comment_line_folds(&document.text, &masked));
        ranges.sort_by(|a, b| {
            a.start_line
                .cmp(&b.start_line)
                .then(a.end_line.cmp(&b.end_line))
        });
        ranges.dedup();
        ranges
    }

    // Syntax-aware expand/shrink selection: word -> AST spans -> enclosing brace blocks -> file.
    pub(super) fn selection_ranges(
        &self,
        document: &EditorDocument,
        positions: &[LspPosition],
    ) -> Vec<LspSelectionRange> {
        let blocks = scan_brace_blocks(&document.text);
        let doc_range = document_full_range(&document.text);
        let ast_spans: Vec<LspRange> = self
            .current_resolved_package()
            .zip(self.analyzed_path.as_ref())
            .map(|((_, program), path)| {
                let path_str = path.to_string_lossy();
                let index = program.syntax_index();
                index
                    .iter()
                    .map(|(_, origin)| origin)
                    .filter(|origin| origin.file.as_deref() == Some(path_str.as_ref()))
                    .map(|origin| {
                        location_to_range(&fol_diagnostics::DiagnosticLocation {
                            file: Some(self.map_analyzed_file_to_source(path_str.as_ref())),
                            line: origin.line,
                            column: origin.column,
                            length: Some(origin.length),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        positions
            .iter()
            .map(|position| {
                let mut ranges: Vec<LspRange> = Vec::new();
                if let Some(word) = word_range_at(&document.text, *position) {
                    ranges.push(word);
                }
                let mut enclosing: Vec<LspRange> = ast_spans
                    .iter()
                    .copied()
                    .chain(blocks.iter().map(|(start, end)| LspRange {
                        start: *start,
                        end: LspPosition {
                            line: end.line,
                            character: end.character + 1,
                        },
                    }))
                    .filter(|range| range_contains_position(range, *position))
                    .collect();
                enclosing.sort_by_key(|range| {
                    (
                        range.end.line.saturating_sub(range.start.line),
                        range.end.character as i64 - range.start.character as i64,
                    )
                });
                ranges.extend(enclosing);
                ranges.push(doc_range);
                ranges.dedup();
                build_selection_chain(&ranges)
            })
            .collect()
    }

    // COMPILER-BACKED: inferred-type hints for `var`/`lab`/`con` bindings that
    // lack an explicit `: type` annotation (rust-analyzer/gopls style). The
    // resolver now records the binding-name declaration origin, so both the
    // type (the binding symbol's recorded/inferred type) and the position (the
    // symbol origin) come straight from compiler data — precise even for
    // multi-name and shadowed bindings.
    pub(super) fn inlay_hints(
        &self,
        document: &EditorDocument,
        range: LspRange,
    ) -> Vec<LspInlayHint> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        else {
            return Vec::new();
        };
        let mut hints = Vec::new();
        for symbol in program.all_symbols() {
            if !matches!(
                symbol.kind,
                fol_resolver::SymbolKind::ValueBinding | fol_resolver::SymbolKind::LabelBinding
            ) {
                continue;
            }
            let Some(origin) = &symbol.origin else {
                continue;
            };
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            if file != path_text.as_ref() {
                continue;
            }
            let line = origin.line.saturating_sub(1) as u32;
            if line < range.start.line || line > range.end.line {
                continue;
            }
            if !binding_origin_matches_document(&document.text, origin, &symbol.name) {
                continue;
            }
            // Skip bindings that already carry an explicit `: type` annotation.
            if binding_has_explicit_annotation(&document.text, origin) {
                continue;
            }
            let Some(type_id) = typed_package
                .program
                .typed_symbol(symbol.id)
                .and_then(|typed_symbol| typed_symbol.declared_type)
            else {
                continue;
            };
            let type_text = render_checked_type(typed_package.program.type_table(), type_id);
            if type_text == "unknown" {
                continue;
            }
            let character = (origin.column.saturating_sub(1) + origin.length) as u32;
            let pos = LspPosition { line, character };
            let label = format!(": {type_text}");
            hints.push(LspInlayHint {
                position: pos,
                label: label.clone(),
                kind: Some(1),
                tooltip: Some(format!("Inferred type `{type_text}`")),
                text_edits: vec![LspTextEdit {
                    range: LspRange {
                        start: pos,
                        end: pos,
                    },
                    new_text: label,
                }],
                padding_left: false,
                padding_right: false,
            });
        }

        if let Some(source_unit) = self.current_source_unit(program) {
            if let Some(syntax_unit) = program.syntax().source_units.get(source_unit.id.0) {
                let masked = crate::source_scan::mask_non_code(&document.text);
                let span_index = self.span_index(program);
                for item in &syntax_unit.items {
                    collect_parameter_inlay_hints(
                        &item.node,
                        program,
                        &typed_package.program,
                        span_index,
                        &document.text,
                        &masked,
                        range,
                        &mut hints,
                    );
                }
            }
        }

        hints.extend(self.proof_goal_inlay_hints(document, range));
        hints.extend(super::asm::inlay_hints_inline_asm_in_fol(
            document,
            program,
            analyzed_path.as_path(),
            range,
        ));

        hints.sort_by(|left, right| {
            left.position
                .line
                .cmp(&right.position.line)
                .then(left.position.character.cmp(&right.position.character))
        });
        hints
    }

    pub(super) fn code_lenses(&self, uri: &str) -> Vec<LspCodeLens> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path_text = analyzed_path.to_string_lossy();
        let typed_package = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity));

        let mut lenses = Vec::new();

        for symbol in program.all_symbols() {
            let Some(origin) = symbol.origin.as_ref() else {
                continue;
            };
            if origin.file.as_deref() != Some(path_text.as_ref()) {
                continue;
            }
            let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: Some(self.map_analyzed_file_to_source(path_text.as_ref())),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            });

            match symbol.kind {
                fol_resolver::SymbolKind::Theorem => {
                    if let Some(title) = self.theorem_code_lens_title(symbol) {
                        lenses.push(LspCodeLens {
                            range,
                            command: Some(LspCommand {
                                title,
                                command: "fol.proof.goals".to_string(),
                                arguments: vec![
                                    fol_json::Value::String(uri.to_string()),
                                    fol_json::Value::String(symbol.name.clone()),
                                ],
                            }),
                        });
                    }
                }
                fol_resolver::SymbolKind::Routine => {
                    if let Some(typed_pkg) = typed_package {
                        if let Some(log_sig) = typed_pkg.program.log_signature(symbol.id) {
                            let (stratum, rec_label) = typed_pkg
                                .program
                                .logic()
                                .and_then(|logic| {
                                    let rel = logic.relation_of(symbol.id)?;
                                    let checked = logic.checked();
                                    let stratum = checked.stratum(rel);
                                    let recursive =
                                        checked.component(rel).is_some_and(|c| c.recursive);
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
                            lenses.push(LspCodeLens {
                                range,
                                command: Some(LspCommand {
                                    title: format!(
                                        "⊢ log (stratum {stratum} · {rec_label} · arity {})",
                                        log_sig.arity()
                                    ),
                                    command: "fol.contract.info".to_string(),
                                    arguments: vec![
                                        fol_json::Value::String(uri.to_string()),
                                        fol_json::Value::String(symbol.name.clone()),
                                    ],
                                }),
                            });
                        }
                    }
                    if let Some(title) = self.routine_contract_code_lens_title(symbol) {
                        lenses.push(LspCodeLens {
                            range,
                            command: Some(LspCommand {
                                title,
                                command: "fol.contract.info".to_string(),
                                arguments: vec![
                                    fol_json::Value::String(uri.to_string()),
                                    fol_json::Value::String(symbol.name.clone()),
                                ],
                            }),
                        });
                    }
                }
                fol_resolver::SymbolKind::Standard => {
                    if let Some(typed_pkg) = typed_package {
                        let count = typed_pkg
                            .program
                            .all_typed_conformances()
                            .filter(|c| c.standard_symbol_ids.contains(&symbol.id))
                            .count();
                        let noun = if count == 1 {
                            "implementation"
                        } else {
                            "implementations"
                        };
                        lenses.push(LspCodeLens {
                            range,
                            command: Some(LspCommand {
                                title: format!("{count} {noun}"),
                                command: "fol.std.implementations".to_string(),
                                arguments: vec![
                                    fol_json::Value::String(uri.to_string()),
                                    fol_json::Value::String(symbol.name.clone()),
                                ],
                            }),
                        });
                    }
                }
                _ => {}
            }
        }

        if let Some(source_unit) = self.current_source_unit(program) {
            if let Some(syntax_unit) = program.syntax().source_units.get(source_unit.id.0) {
                for item in &syntax_unit.items {
                    if let Some(title) = super::asm::asm_decl_summary_for_lens(&item.node) {
                        if let Some(origin) = item
                            .node
                            .syntax_id()
                            .and_then(|id| program.syntax_index().origin(id))
                        {
                            let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
                                file: Some(self.map_analyzed_file_to_source(path_text.as_ref())),
                                line: origin.line,
                                column: origin.column,
                                length: Some(origin.length),
                            });
                            let asm_name = match &item.node {
                                AstNode::AsmDecl { name, .. } => name.clone(),
                                AstNode::Commented { node, .. } => match node.as_ref() {
                                    AstNode::AsmDecl { name, .. } => name.clone(),
                                    _ => String::new(),
                                },
                                _ => String::new(),
                            };
                            lenses.push(LspCodeLens {
                                range,
                                command: Some(LspCommand {
                                    title,
                                    command: "fol.asm.inspect".to_string(),
                                    arguments: vec![
                                        fol_json::Value::String(uri.to_string()),
                                        fol_json::Value::String(asm_name),
                                    ],
                                }),
                            });
                        }
                    }
                }
            }
        }

        lenses.sort_by(|left, right| {
            left.range
                .start
                .line
                .cmp(&right.range.start.line)
                .then(left.range.start.character.cmp(&right.range.start.character))
        });
        lenses
    }

    pub(super) fn document_links(&self, document: &EditorDocument) -> Vec<LspDocumentLink> {
        let base_dir = self
            .source_package_root
            .as_deref()
            .or_else(|| self.source_document_path.parent())
            .unwrap_or_else(|| Path::new("."));
        let doc_dir = self.source_document_path.parent().unwrap_or(base_dir);
        let is_build_file = self
            .source_document_path
            .file_name()
            .and_then(|n| n.to_str())
            == Some("build.fol");
        let masked = crate::source_scan::mask_comments(&document.text);
        let mut links = Vec::new();
        for (line_idx, (raw_line, masked_line)) in document
            .text
            .split('\n')
            .zip(masked.split('\n'))
            .enumerate()
        {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let code_line = masked_line.strip_suffix('\r').unwrap_or(masked_line);
            let trimmed_code = code_line.trim_start();
            let is_use_line = trimmed_code.starts_with("use ") || trimmed_code.starts_with("use[");
            let is_build_link_line = is_build_file
                && (trimmed_code.contains("root")
                    || trimmed_code.contains("header")
                    || trimmed_code.contains("target")
                    || trimmed_code.contains("path")
                    || trimmed_code.contains("provider"));
            if !is_use_line && !is_build_link_line {
                continue;
            }
            let bytes = code_line.as_bytes();
            let mut offset = 0usize;
            while offset < bytes.len() {
                let Some(open_rel) = code_line[offset..].find('"') else {
                    break;
                };
                let open = offset + open_rel;
                let mut close = open + 1;
                while close < bytes.len() {
                    if bytes[close] == b'\\' {
                        close += 2;
                        continue;
                    }
                    if bytes[close] == b'"' {
                        break;
                    }
                    close += 1;
                }
                if close >= bytes.len() {
                    break;
                }
                let literal = &line[open + 1..close];
                offset = close + 1;
                if literal.is_empty()
                    || literal.contains('\n')
                    || literal.starts_with("http://")
                    || literal.starts_with("https://")
                {
                    continue;
                }
                let is_pkg_import = trimmed_code.starts_with("use") && trimmed_code.contains("pkg");
                let mut candidates: Vec<PathBuf> = Vec::new();
                if is_pkg_import {
                    if let Some(pkg_root) = self.source_package_root.as_deref() {
                        candidates.push(pkg_root.join(".fol/pkg").join(literal).join("lib.fol"));
                        candidates.push(pkg_root.join(".fol/pkg").join(literal).join("build.fol"));
                    }
                    if let Some(std_root) = fol_package::available_bundled_std_root() {
                        let first = literal.split('/').next().unwrap_or("");
                        if self
                            .active_internal_standard_aliases
                            .iter()
                            .any(|a| a == first)
                        {
                            let rest = literal
                                .strip_prefix(first)
                                .unwrap_or("")
                                .trim_start_matches('/');
                            if rest.is_empty() {
                                candidates.push(std_root.join("lib.fol"));
                            } else {
                                candidates.push(std_root.join(rest).join("lib.fol"));
                                candidates.push(std_root.join(format!("{rest}.fol")));
                            }
                        }
                    }
                }
                candidates.extend([
                    doc_dir.join(literal),
                    base_dir.join(literal),
                    doc_dir.join(format!("{literal}.fol")),
                    base_dir.join(format!("{literal}.fol")),
                    doc_dir.join(literal).join("lib.fol"),
                    base_dir.join(literal).join("lib.fol"),
                ]);
                let resolved = candidates
                    .into_iter()
                    .find(|p| p.is_file())
                    .map(|p| p.canonicalize().unwrap_or(p));
                let Some(target_path) = resolved else {
                    continue;
                };
                let Ok(target_uri) = EditorDocumentUri::from_file_path(target_path.clone()) else {
                    continue;
                };
                let start_char = line[..open + 1].chars().count() as u32;
                let end_char = line[..close].chars().count() as u32;
                links.push(LspDocumentLink {
                    range: LspRange {
                        start: LspPosition {
                            line: line_idx as u32,
                            character: start_char,
                        },
                        end: LspPosition {
                            line: line_idx as u32,
                            character: end_char,
                        },
                    },
                    target: Some(target_uri.as_str().to_string()),
                    tooltip: Some(format!("Open {}", target_path.display())),
                });
            }
        }
        links
    }

    pub(super) fn prepare_call_hierarchy(
        &self,
        position: LspPosition,
    ) -> Option<Vec<LspCallHierarchyItem>> {
        let (_, program) = self.current_resolved_package()?;
        let symbol_id = self
            .reference_at(position)
            .and_then(|r| r.resolved)
            .or_else(|| self.method_target_symbol_at(position))?;
        let symbol = program.symbol(symbol_id)?;
        if symbol.kind != fol_resolver::SymbolKind::Routine {
            return None;
        }
        let item = self.call_hierarchy_item_for_symbol(program, symbol)?;
        Some(vec![item])
    }

    pub(super) fn call_hierarchy_incoming(
        &self,
        item: &LspCallHierarchyItem,
    ) -> Vec<LspCallHierarchyIncomingCall> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(target_symbol) = self.find_symbol_matching_hierarchy(
            program,
            fol_resolver::SymbolKind::Routine,
            &item.name,
            &item.uri,
            item.selection_range.start.line,
        ) else {
            return Vec::new();
        };
        let typed_program = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
            .map(|p| &p.program);

        let mut grouped: std::collections::BTreeMap<
            fol_resolver::SymbolId,
            (LspCallHierarchyItem, Vec<LspRange>),
        > = std::collections::BTreeMap::new();

        for unit in &program.syntax().source_units {
            for top in &unit.items {
                let Some((caller_sym, body_nodes)) = routine_symbol_and_body(program, &top.node)
                else {
                    continue;
                };
                let mut call_ranges = Vec::new();
                for stmt in body_nodes {
                    collect_calls_to_target(
                        stmt,
                        program,
                        typed_program,
                        target_symbol.id,
                        &mut call_ranges,
                    );
                }
                if !call_ranges.is_empty() {
                    if let Some(caller_item) =
                        self.call_hierarchy_item_for_symbol(program, caller_sym)
                    {
                        grouped
                            .entry(caller_sym.id)
                            .or_insert_with(|| (caller_item, Vec::new()))
                            .1
                            .extend(call_ranges);
                    }
                }
            }
        }

        grouped
            .into_values()
            .map(|(from, from_ranges)| LspCallHierarchyIncomingCall { from, from_ranges })
            .collect()
    }

    pub(super) fn call_hierarchy_outgoing(
        &self,
        item: &LspCallHierarchyItem,
    ) -> Vec<LspCallHierarchyOutgoingCall> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let typed_program = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
            .map(|p| &p.program);

        let mut grouped: std::collections::BTreeMap<
            fol_resolver::SymbolId,
            (LspCallHierarchyItem, Vec<LspRange>),
        > = std::collections::BTreeMap::new();

        let target_sym_id = self
            .find_symbol_matching_hierarchy(
                program,
                fol_resolver::SymbolKind::Routine,
                &item.name,
                &item.uri,
                item.selection_range.start.line,
            )
            .map(|s| s.id);
        for unit in &program.syntax().source_units {
            for top in &unit.items {
                let Some((caller_sym, body_nodes)) = routine_symbol_and_body(program, &top.node)
                else {
                    continue;
                };
                if let Some(target_id) = target_sym_id {
                    if caller_sym.id != target_id {
                        continue;
                    }
                } else if caller_sym.name != item.name {
                    continue;
                }
                let mut hits = Vec::new();
                for stmt in body_nodes {
                    collect_outgoing_calls(stmt, program, typed_program, &mut hits);
                }
                for (callee_id, call_range) in hits {
                    let Some(callee_sym) = program.symbol(callee_id) else {
                        continue;
                    };
                    if let Some(callee_item) =
                        self.call_hierarchy_item_for_symbol(program, callee_sym)
                    {
                        grouped
                            .entry(callee_id)
                            .or_insert_with(|| (callee_item, Vec::new()))
                            .1
                            .push(call_range);
                    }
                }
            }
        }

        grouped
            .into_values()
            .map(|(to, from_ranges)| LspCallHierarchyOutgoingCall { to, from_ranges })
            .collect()
    }

    pub(super) fn prepare_type_hierarchy(
        &self,
        position: LspPosition,
    ) -> Option<Vec<LspTypeHierarchyItem>> {
        let (_, program) = self.current_resolved_package()?;
        let symbol_id = self.reference_at(position)?.resolved?;
        let symbol = program.symbol(symbol_id)?;
        if !matches!(
            symbol.kind,
            fol_resolver::SymbolKind::Type
                | fol_resolver::SymbolKind::Alias
                | fol_resolver::SymbolKind::Standard
        ) {
            return None;
        }
        let item = self.type_hierarchy_item_for_symbol(symbol)?;
        Some(vec![item])
    }

    pub(super) fn type_hierarchy_supertypes(
        &self,
        item: &LspTypeHierarchyItem,
    ) -> Vec<LspTypeHierarchyItem> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        else {
            return Vec::new();
        };
        let Some(type_sym) = self.find_symbol_matching_hierarchy(
            program,
            fol_resolver::SymbolKind::Type,
            &item.name,
            &item.uri,
            item.selection_range.start.line,
        ) else {
            return Vec::new();
        };
        let mut results = Vec::new();
        for conformance in typed_package.program.all_typed_conformances() {
            if conformance.type_symbol_id != type_sym.id {
                continue;
            }
            for &std_id in &conformance.standard_symbol_ids {
                if let Some(std_sym) = program.symbol(std_id) {
                    if let Some(entry) = self.type_hierarchy_item_for_symbol(std_sym) {
                        results.push(entry);
                    }
                }
            }
        }
        results
    }

    pub(super) fn type_hierarchy_subtypes(
        &self,
        item: &LspTypeHierarchyItem,
    ) -> Vec<LspTypeHierarchyItem> {
        let Some((package, program)) = self.current_resolved_package() else {
            return Vec::new();
        };
        let Some(typed_package) = self
            .typed_workspace
            .as_ref()
            .and_then(|typed| typed.package(&package.identity))
        else {
            return Vec::new();
        };
        let Some(std_sym) = self.find_symbol_matching_hierarchy(
            program,
            fol_resolver::SymbolKind::Standard,
            &item.name,
            &item.uri,
            item.selection_range.start.line,
        ) else {
            return Vec::new();
        };
        let mut results = Vec::new();
        for conformance in typed_package.program.all_typed_conformances() {
            if !conformance.standard_symbol_ids.contains(&std_sym.id) {
                continue;
            }
            if let Some(type_sym) = program.symbol(conformance.type_symbol_id) {
                if let Some(entry) = self.type_hierarchy_item_for_symbol(type_sym) {
                    results.push(entry);
                }
            }
        }
        results
    }

    fn find_symbol_matching_hierarchy<'a>(
        &self,
        program: &'a fol_resolver::ResolvedProgram,
        kind: fol_resolver::SymbolKind,
        name: &str,
        uri: &str,
        selection_line: u32,
    ) -> Option<&'a fol_resolver::ResolvedSymbol> {
        let mut fallback = None;
        for sym in program.all_symbols() {
            if sym.kind != kind || sym.name != name {
                continue;
            }
            if fallback.is_none() {
                fallback = Some(sym);
            }
            if let Some(origin) = sym.origin.as_ref() {
                if let Some(file) = origin.file.as_deref() {
                    let source_file = self.map_analyzed_file_to_source(file);
                    let sym_uri = EditorDocumentUri::from_file_path(PathBuf::from(&source_file))
                        .map(|u| u.as_str().to_string())
                        .unwrap_or_else(|_| format!("file://{source_file}"));
                    if sym_uri == uri && origin.line.saturating_sub(1) as u32 == selection_line {
                        return Some(sym);
                    }
                }
            }
        }
        fallback
    }

    fn call_hierarchy_item_for_symbol(
        &self,
        _program: &fol_resolver::ResolvedProgram,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<LspCallHierarchyItem> {
        let origin = symbol.origin.as_ref()?;
        let file = self.map_analyzed_file_to_source(origin.file.as_ref()?);
        let uri = EditorDocumentUri::from_file_path(PathBuf::from(&file))
            .ok()?
            .as_str()
            .to_string();
        let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
            file: Some(file),
            line: origin.line,
            column: origin.column,
            length: Some(origin.length),
        });
        Some(LspCallHierarchyItem {
            name: symbol.name.clone(),
            kind: 12,
            detail: None,
            uri,
            range,
            selection_range: range,
        })
    }

    fn type_hierarchy_item_for_symbol(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<LspTypeHierarchyItem> {
        let origin = symbol.origin.as_ref()?;
        let file = self.map_analyzed_file_to_source(origin.file.as_ref()?);
        let uri = EditorDocumentUri::from_file_path(PathBuf::from(&file))
            .ok()?
            .as_str()
            .to_string();
        let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
            file: Some(file),
            line: origin.line,
            column: origin.column,
            length: Some(origin.length),
        });
        let kind = if symbol.kind == fol_resolver::SymbolKind::Standard {
            11
        } else {
            23
        };
        Some(LspTypeHierarchyItem {
            name: symbol.name.clone(),
            kind,
            detail: None,
            uri,
            range,
            selection_range: range,
        })
    }

    fn current_source_unit<'a>(
        &self,
        program: &'a fol_resolver::ResolvedProgram,
    ) -> Option<&'a fol_resolver::ResolvedSourceUnit> {
        let analyzed_path = self.analyzed_path.as_ref()?;
        let path_text = analyzed_path.to_string_lossy();
        program
            .source_units
            .iter()
            .find(move |unit| unit.path == path_text)
    }

    fn current_syntax_source_unit(
        &self,
    ) -> Option<(
        &fol_resolver::ResolvedProgram,
        &fol_parser::ast::ParsedSourceUnit,
    )> {
        let (_, program) = self.current_resolved_package()?;
        let resolved_unit = self.current_source_unit(program)?;
        let syntax_unit = program.syntax().source_units.get(resolved_unit.id.0)?;
        Some((program, syntax_unit))
    }
}

/// Which config record a `method({` prefix is inside, if any.
///
/// One table, matching the executor's own method-to-shape mapping. A method
/// missing here completes nothing rather than completing the wrong record.
const CONFIG_METHOD_SHAPES: &[(&str, &str)] = &[
    ("add_dep", "BuildDependencyConfig"),
    ("meta", "BuildMetaConfig"),
    ("add_exe", "ExeConfig"),
    ("add_static_lib", "StaticLibConfig"),
    ("add_shared_lib", "SharedLibConfig"),
    ("add_test", "TestConfig"),
    ("set_abi_version", "AbiVersionConfig"),
    ("add_abi_export", "AbiExportConfig"),
    ("add_c_import", "CImportConfig"),
];

/// Complete the fields of the config record the cursor is inside.
fn config_field_completions(prefix: &str) -> Option<Vec<EditorCompletionItem>> {
    // The innermost unclosed `method({` before the cursor. Scanning from the
    // right means a nested record completes for itself, not for its parent.
    let (method, shape_name) = CONFIG_METHOD_SHAPES
        .iter()
        .filter_map(|(method, shape)| {
            let open = format!("{method}(");
            prefix.rfind(&open).map(|at| (at, *method, *shape))
        })
        .max_by_key(|(at, _, _)| *at)
        // Still inside the call: nothing has closed it since.
        .filter(|(at, _, _)| !prefix[*at..].contains(')'))
        .map(|(_, method, shape)| (method, shape))?;

    let shape = fol_package::canonical_build_context_config_shapes()
        .into_iter()
        .chain(fol_package::canonical_artifact_config_shapes())
        .find(|shape| shape.name == shape_name)?;

    Some(
        shape
            .fields
            .into_iter()
            .map(|field| EditorCompletionItem {
                label: field.name,
                kind: 5,
                detail: Some(format!(
                    "{} {method} field",
                    if field.required {
                        "required"
                    } else {
                        "optional"
                    }
                )),
                insert_text: None,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::config_field_completions;
    use super::{
        direct_channel_receiver_precedes, direct_endpoint_occurs, fallback_visible_binding_kind,
        position_is_inside_deferred_block, FallbackBindingKind, SemanticSnapshot,
    };
    use crate::{EditorDocument, EditorDocumentUri, LspPosition};

    /// Every config record completes from the registry the executor validates
    /// against, not from a hardcoded list that can drift from it.
    #[test]
    fn config_records_complete_from_the_shared_registry() {
        // `add_c_import` completed nothing at all before: only git
        // dependencies had a completion path, behind a string test.
        let items = config_field_completions("    app.add_c_import({ ")
            .expect("add_c_import should complete");
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        for required in ["alias", "header", "provider", "provider_kind"] {
            assert!(
                labels.contains(&required),
                "missing {required} in {labels:?}"
            );
        }

        // The registry is the authority on which fields exist, so a field the
        // executor would reject must not be offered.
        assert!(!labels.contains(&"headers"), "{labels:?}");

        // And required-ness comes from the registry too.
        let alias = items
            .iter()
            .find(|item| item.label == "alias")
            .expect("alias");
        assert_eq!(alias.detail.as_deref(), Some("required add_c_import field"));
    }

    /// The innermost open call wins, so a nested record completes for itself.
    #[test]
    fn the_innermost_open_config_call_decides_the_shape() {
        let items = config_field_completions("var lib = graph.add_static_lib({ ")
            .expect("add_static_lib should complete");
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        assert!(
            labels.contains(&"name") && labels.contains(&"root"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"alias"), "{labels:?}");
    }

    /// A call that has already closed is not completed into.
    #[test]
    fn a_closed_config_call_does_not_complete() {
        assert!(config_field_completions("graph.add_exe({ name = \"a\" });  ").is_none());
    }

    /// A method with no config record completes nothing here.
    #[test]
    fn a_method_without_a_config_record_completes_nothing() {
        assert!(config_field_completions("    graph.install(app").is_none());
    }

    use std::fs;
    use std::path::PathBuf;

    fn fallback_snapshot(root: PathBuf, source_path: PathBuf) -> SemanticSnapshot {
        SemanticSnapshot {
            source_analysis_root: root.clone(),
            analyzed_analysis_root: root.clone(),
            analyzed_path: Some(source_path.clone()),
            analyzed_package_root: Some(root.clone()),
            source_document_path: source_path,
            source_package_root: Some(root),
            active_fol_model: None,
            active_internal_standard_aliases: Vec::new(),
            fol_model_scope_unresolved: false,
            compiler_diagnostics: Vec::new(),
            diagnostics: Vec::new(),
            resolved_workspace: None,
            typed_workspace: None,
            c_imports: Vec::new(),
            proof_input: None,
            proof_outcome: std::sync::Arc::new(super::super::proofs::ProofOutcomeCache::new()),
            span_index: std::sync::OnceLock::new(),
            asm_snapshot: None,
        }
    }

    #[test]
    fn fallback_local_named_type_items_are_marked_as_uncertain() {
        let root = fol_testkit::TempFixture::new("fol_semantic_types");
        fs::create_dir_all(root.join("src")).unwrap();
        let source_path = root.join("src/main.fol");
        let text = concat!(
            "typ[exp] LocalRec: rec = {\n",
            "    var value: int;\n",
            "};\n",
            "ali[exp] LocalAlias: int;\n",
            "fun[] main(): int = {\n",
            "    var value: ;\n",
            "    return 0;\n",
            "};\n",
        );
        fs::write(&source_path, text).unwrap();
        let document = EditorDocument::new(
            EditorDocumentUri::from_file_path(source_path.clone()).unwrap(),
            1,
            text.to_string(),
        )
        .unwrap();
        let snapshot = fallback_snapshot(root.to_path_buf(), source_path);

        let items = snapshot.fallback_local_named_type_items(&document);
        assert_eq!(
            items
                .iter()
                .find(|item| item.label == "LocalRec")
                .and_then(|item| item.detail.as_deref()),
            Some("type (fallback)")
        );
        assert_eq!(
            items
                .iter()
                .find(|item| item.label == "LocalAlias")
                .and_then(|item| item.detail.as_deref()),
            Some("type alias (fallback)")
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fallback_qualified_completion_items_are_marked_as_uncertain() {
        let root = fol_testkit::TempFixture::new("fol_semantic_qualified");
        fs::create_dir_all(root.join("shared")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("shared/lib.fol"),
            "fun[exp] helper(): int = {\n    return 9;\n};\n",
        )
        .unwrap();
        let source_path = root.join("src/main.fol");
        let text = concat!(
            "use shared: loc = {\"../shared\"};\n\n",
            "fun[] main(): int = {\n",
            "    return shared::;\n",
            "};\n",
        );
        fs::write(&source_path, text).unwrap();
        let snapshot = fallback_snapshot(root.to_path_buf(), source_path);

        let items = snapshot.fallback_qualified_completion_items("shared", None, None);
        assert_eq!(
            items
                .iter()
                .find(|item| item.label == "helper")
                .and_then(|item| item.detail.as_deref()),
            Some("routine (fallback)")
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fallback_local_scope_items_remain_unmarked() {
        let root = fol_testkit::TempFixture::new("fol_semantic_plain");
        fs::create_dir_all(root.join("src")).unwrap();
        let source_path = root.join("src/main.fol");
        let text = concat!(
            "fun[] helper(): int = {\n",
            "    return 7;\n",
            "};\n\n",
            "fun[] main(): int = {\n",
            "    var value: int = helper();\n",
            "    return value;\n",
            "};\n",
        );
        fs::write(&source_path, text).unwrap();
        let document = EditorDocument::new(
            EditorDocumentUri::from_file_path(source_path.clone()).unwrap(),
            1,
            text.to_string(),
        )
        .unwrap();
        let snapshot = fallback_snapshot(root.to_path_buf(), source_path);

        let items = snapshot.fallback_local_scope_items(
            &document,
            LspPosition {
                line: 6,
                character: 12,
            },
        );
        assert_eq!(
            items
                .iter()
                .find(|item| item.label == "value")
                .and_then(|item| item.detail.as_deref()),
            Some("binding")
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn channel_lifecycle_scanning_ignores_quoted_endpoint_text() {
        assert!(direct_endpoint_occurs(
            "var value: int = channel[rx];",
            "channel",
            "rx"
        ));
        assert!(!direct_endpoint_occurs(
            "var text: str = \"channel[rx]\";",
            "channel",
            "rx"
        ));
        assert!(!direct_endpoint_occurs(
            "var text: str = 'channel[rx]';",
            "channel",
            "rx"
        ));
        assert!(!direct_endpoint_occurs(
            "var value: int = other_channel[rx];",
            "channel",
            "rx"
        ));
        assert!(!direct_endpoint_occurs(
            "` channel[rx] in a comment `",
            "channel",
            "rx"
        ));
        assert!(!direct_endpoint_occurs(
            "/* channel[rx] in a comment */",
            "channel",
            "rx"
        ));
    }

    #[test]
    fn channel_lifecycle_scanning_ignores_multiline_comment_endpoints() {
        let text = concat!(
            "fun[] main(): int = {\n",
            "    ` channel[rx]\n",
            "       still a comment `\n",
            "    channel[\n",
        );

        assert!(!direct_channel_receiver_precedes(
            text,
            LspPosition {
                line: 3,
                character: 12,
            },
            "channel"
        ));
    }

    #[test]
    fn fallback_v3_binding_scan_ignores_comment_declarations() {
        let fake = concat!(
            "fun[] main(): int = {\n",
            "    /* var channel: chn[int];\n",
            "       still a comment */\n",
            "    channel[\n",
        );
        assert_eq!(
            fallback_visible_binding_kind(
                fake,
                LspPosition {
                    line: 3,
                    character: 12,
                },
                "channel",
            ),
            None
        );

        let real = concat!(
            "fun[] main(): int = {\n",
            "    var channel: chn[int];\n",
            "    channel[\n",
        );
        assert_eq!(
            fallback_visible_binding_kind(
                real,
                LspPosition {
                    line: 2,
                    character: 12,
                },
                "channel",
            ),
            Some(FallbackBindingKind::Channel)
        );
    }

    #[test]
    fn deferred_completion_scan_ignores_comment_and_quote_braces() {
        let fake = concat!(
            "` dfr {\n",
            "  still comment } `\n",
            "fun[] main(): int = {\n",
            "    var value: str = \"edf { }\";\n",
            "    value.\n",
        );
        assert!(!position_is_inside_deferred_block(
            fake,
            LspPosition {
                line: 4,
                character: 10,
            }
        ));

        let real = concat!("fun[] main(): int = {\n", "    dfr {\n", "        value.\n",);
        assert!(position_is_inside_deferred_block(
            real,
            LspPosition {
                line: 2,
                character: 14,
            }
        ));
    }
}

fn builtin_type_family(name: &str) -> EditorTypeFamily {
    match name {
        "str" => EditorTypeFamily::String,
        _ => EditorTypeFamily::Scalar,
    }
}

fn container_type_family(name: &str) -> EditorTypeFamily {
    match name {
        "arr" => EditorTypeFamily::Array,
        "vec" => EditorTypeFamily::Vector,
        "seq" => EditorTypeFamily::Sequence,
        "set" => EditorTypeFamily::Set,
        "map" => EditorTypeFamily::Map,
        "rel" => EditorTypeFamily::Relation,
        _ => EditorTypeFamily::RecordLike,
    }
}

fn shell_type_family(name: &str) -> EditorTypeFamily {
    match name {
        "opt" => EditorTypeFamily::OptionalShell,
        "err" => EditorTypeFamily::ErrorShell,
        _ => EditorTypeFamily::RecordLike,
    }
}

fn completion_keyword_item(keyword: &str) -> EditorCompletionItem {
    // LSP CompletionItemKind::Keyword == 14.
    EditorCompletionItem {
        label: keyword.to_string(),
        kind: 14,
        detail: Some("keyword".to_string()),
        insert_text: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackBindingKind {
    Channel,
    Mutex,
    Other,
}

fn fallback_visible_binding_kind(
    text: &str,
    position: LspPosition,
    receiver: &str,
) -> Option<FallbackBindingKind> {
    let offset = position_to_offset(text, position)?;
    let masked = crate::source_scan::mask_non_code(&text[..offset]);
    let prefix = current_routine_prefix(&masked);
    let is_identifier_char = |ch: char| ch.is_alphanumeric() || ch == '_';

    for line in prefix.lines().rev() {
        for (start, _) in line.rmatch_indices(receiver) {
            if line[..start]
                .chars()
                .next_back()
                .is_some_and(is_identifier_char)
            {
                continue;
            }
            let tail = &line[start + receiver.len()..];
            if tail.chars().next().is_some_and(is_identifier_char) {
                continue;
            }
            let before = &line[..start];
            let after = tail.trim_start();
            if let Some(type_text) = after.strip_prefix(':').map(str::trim_start) {
                // `name: mux[T]` marks a mutex-guarded parameter (V3_MEM §8.3),
                // replacing the removed `name[mux]:` option.
                if type_text
                    .strip_prefix("mux")
                    .is_some_and(|tail| tail.trim_start().starts_with('['))
                {
                    return Some(FallbackBindingKind::Mutex);
                }
                if type_text
                    .strip_prefix("chn")
                    .is_some_and(|tail| tail.trim_start().starts_with('['))
                {
                    return Some(FallbackBindingKind::Channel);
                }
                return Some(FallbackBindingKind::Other);
            }
            let binding_head = before
                .rsplit([';', '{', '}'])
                .next()
                .unwrap_or(before)
                .trim();
            if matches!(binding_head, "var" | "lab" | "@var" | "@lab")
                || binding_head.starts_with("var[") && binding_head.ends_with(']')
                || binding_head.starts_with("lab[") && binding_head.ends_with(']')
            {
                return Some(FallbackBindingKind::Other);
            }
        }
    }
    None
}

fn current_routine_prefix(prefix: &str) -> &str {
    let start = ["fun[", "pro[", "log[", "fun [", "pro [", "log ["]
        .into_iter()
        .filter_map(|needle| prefix.rfind(needle))
        .max()
        .unwrap_or(0);
    &prefix[start..]
}

fn direct_channel_receiver_precedes(text: &str, position: LspPosition, receiver: &str) -> bool {
    let Some(offset) = position_to_offset(text, position) else {
        return false;
    };
    let masked = crate::source_scan::mask_non_code(&text[..offset]);
    current_routine_prefix(&masked)
        .lines()
        .any(|line| direct_endpoint_occurs_in_code(line, receiver, "rx"))
}

/// Return whether the exact resolved channel binding has already been used as
/// a direct receiver before the completion cursor. Matching by `SymbolId`
/// keeps a receive on an outer same-name binding from consuming the lifecycle
/// of a shadowing inner channel.
fn resolved_channel_receive_precedes(
    program: &fol_resolver::ResolvedProgram,
    symbol_id: fol_resolver::SymbolId,
    path: &Path,
    text: &str,
    position: LspPosition,
) -> bool {
    let path_text = path.to_string_lossy();
    program
        .syntax()
        .source_units
        .iter()
        .filter(|unit| unit.path == path_text)
        .flat_map(|unit| unit.items.iter().map(|item| &item.node))
        .any(|node| {
            resolved_channel_receive_in_node_precedes(
                program, symbol_id, &path_text, text, position, node,
            )
        })
}

fn resolved_channel_receive_in_node_precedes(
    program: &fol_resolver::ResolvedProgram,
    symbol_id: fol_resolver::SymbolId,
    path: &str,
    text: &str,
    position: LspPosition,
    node: &AstNode,
) -> bool {
    if let AstNode::ChannelAccess {
        channel,
        endpoint: fol_parser::ast::ChannelEndpoint::Rx,
    } = node
    {
        if let Some(syntax_id) = channel.syntax_id() {
            let resolves_exact_binding = program.all_references().any(|reference| {
                reference.anchor() == Some(syntax_id) && reference.resolved == Some(symbol_id)
            });
            let occurs_before_cursor =
                program
                    .syntax_index()
                    .origin(syntax_id)
                    .is_some_and(|origin| {
                        if origin.file.as_deref() != Some(path) {
                            return false;
                        }
                        let line_index = origin.line.saturating_sub(1);
                        if line_index as u32 > position.line {
                            return false;
                        }
                        let Some(line) = text.lines().nth(line_index) else {
                            return false;
                        };
                        let visible_characters = if line_index as u32 == position.line {
                            position.character as usize
                        } else {
                            line.chars().count()
                        };
                        let visible = line.chars().take(visible_characters).collect::<String>();
                        let masked = crate::source_scan::mask_non_code(&visible);
                        let start = origin.column.saturating_sub(1);
                        let tail = masked
                            .chars()
                            .skip(start + origin.length)
                            .collect::<String>();
                        tail.trim_start()
                            .strip_prefix('[')
                            .map(str::trim_start)
                            .and_then(|tail| tail.strip_prefix("rx"))
                            .map(str::trim_start)
                            .is_some_and(|tail| tail.starts_with(']'))
                    });
            if resolves_exact_binding && occurs_before_cursor {
                return true;
            }
        }
    }

    node.children().into_iter().any(|child| {
        resolved_channel_receive_in_node_precedes(program, symbol_id, path, text, position, child)
    })
}

#[cfg(test)]
fn direct_endpoint_occurs(line: &str, receiver: &str, endpoint: &str) -> bool {
    let line = crate::source_scan::mask_non_code(line);
    direct_endpoint_occurs_in_code(&line, receiver, endpoint)
}

fn direct_endpoint_occurs_in_code(line: &str, receiver: &str, endpoint: &str) -> bool {
    let is_identifier_char = |ch: char| ch.is_alphanumeric() || ch == '_';
    line.match_indices(receiver).any(|(start, _)| {
        if line[..start]
            .chars()
            .next_back()
            .is_some_and(is_identifier_char)
        {
            return false;
        }
        let tail = &line[start + receiver.len()..];
        if tail.chars().next().is_some_and(is_identifier_char) {
            return false;
        }
        tail.trim_start()
            .strip_prefix('[')
            .map(str::trim_start)
            .and_then(|tail| tail.strip_prefix(endpoint))
            .map(str::trim_start)
            .is_some_and(|tail| tail.starts_with(']'))
    })
}

fn position_is_inside_deferred_block(text: &str, position: LspPosition) -> bool {
    let Some(offset) = position_to_offset(text, position) else {
        return false;
    };
    let mut deferred_stack = Vec::new();
    let mut last_identifier = String::new();
    let mut identifier = String::new();
    let masked = crate::source_scan::mask_non_code(&text[..offset]);

    for ch in masked.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            identifier.push(ch);
            continue;
        }
        if !identifier.is_empty() {
            last_identifier = std::mem::take(&mut identifier);
        }
        match ch {
            '{' => {
                let inherited = deferred_stack.last().copied().unwrap_or(false);
                deferred_stack.push(inherited || matches!(last_identifier.as_str(), "dfr" | "edf"));
                last_identifier.clear();
            }
            '}' => {
                let _ = deferred_stack.pop();
                last_identifier.clear();
            }
            ';' => last_identifier.clear(),
            _ => {}
        }
    }

    deferred_stack.last().copied().unwrap_or(false)
}

fn mutex_method_completion_items() -> Vec<EditorCompletionItem> {
    ["lock", "unlock"]
        .into_iter()
        .map(|method| EditorCompletionItem {
            label: method.to_string(),
            kind: 2,
            detail: Some("mutex method".to_string()),
            insert_text: Some(method.to_string()),
        })
        .collect()
}

#[derive(Debug, Clone)]
struct SignatureCallSite {
    callee_syntax_id: SyntaxNodeId,
    display_name: String,
    active_parameter: usize,
    span_len: usize,
}

fn visit_call_sites(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    path: &std::path::Path,
    text: &str,
    masked: &str,
    cursor_offset: usize,
    best: &mut Option<SignatureCallSite>,
) {
    match node {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            name,
            ..
        } => {
            if let Some(candidate) =
                signature_call_site(program, path, text, masked, cursor_offset, *syntax_id, name)
            {
                choose_better_call_site(best, candidate);
            }
        }
        AstNode::QualifiedFunctionCall {
            path: qualified, ..
        } => {
            if let Some(syntax_id) = qualified.syntax_id() {
                if let Some(candidate) = signature_call_site(
                    program,
                    path,
                    text,
                    masked,
                    cursor_offset,
                    syntax_id,
                    &qualified.joined(),
                ) {
                    choose_better_call_site(best, candidate);
                }
            }
        }
        AstNode::MethodCall {
            syntax_id: Some(syntax_id),
            method,
            ..
        } => {
            if let Some(candidate) = signature_call_site(
                program,
                path,
                text,
                masked,
                cursor_offset,
                *syntax_id,
                method,
            ) {
                choose_better_call_site(best, candidate);
            }
        }
        _ => {}
    }
    for child in node.children() {
        visit_call_sites(child, program, path, text, masked, cursor_offset, best);
    }
}

fn choose_better_call_site(best: &mut Option<SignatureCallSite>, candidate: SignatureCallSite) {
    match best {
        Some(current) if current.span_len <= candidate.span_len => {}
        _ => *best = Some(candidate),
    }
}

fn signature_call_site(
    program: &fol_resolver::ResolvedProgram,
    path: &std::path::Path,
    text: &str,
    masked: &str,
    cursor_offset: usize,
    callee_syntax_id: SyntaxNodeId,
    display_name: &str,
) -> Option<SignatureCallSite> {
    let origin = program.syntax_index().origin(callee_syntax_id)?;
    if origin.file.as_deref()? != path.to_str()? {
        return None;
    }
    let callee_start = offset_for_origin(text, origin)?;
    let callee_end = text[callee_start..]
        .char_indices()
        .nth(origin.length)
        .map(|(offset, _)| callee_start + offset)
        .unwrap_or(text.len());
    let open_paren = find_call_open_paren(masked, callee_end)?;
    let close_paren = find_matching_paren(masked, open_paren).unwrap_or(masked.len());
    if cursor_offset <= open_paren || cursor_offset > close_paren {
        return None;
    }
    Some(SignatureCallSite {
        callee_syntax_id,
        display_name: display_name.to_string(),
        active_parameter: active_parameter_index(masked, open_paren, cursor_offset),
        span_len: close_paren.saturating_sub(callee_start),
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_parameter_inlay_hints(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    typed_program: &fol_typecheck::TypedProgram,
    span_index: &super::analysis::SyntaxSpanIndex,
    text: &str,
    masked: &str,
    range: LspRange,
    out: &mut Vec<LspInlayHint>,
) {
    let call_info: Option<(SyntaxNodeId, &[AstNode], bool)> = match node {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            args,
            ..
        } => Some((*syntax_id, args.as_slice(), false)),
        AstNode::QualifiedFunctionCall { path, args, .. } => {
            path.syntax_id().map(|id| (id, args.as_slice(), false))
        }
        AstNode::MethodCall {
            syntax_id: Some(syntax_id),
            args,
            ..
        } => Some((*syntax_id, args.as_slice(), true)),
        _ => None,
    };

    if let Some((callee_id, args, is_method)) = call_info {
        if !args.is_empty() {
            if let Some(origin) = program.syntax_index().origin(callee_id) {
                let start_line = origin.line.saturating_sub(1) as u32;
                let end_line = offset_for_origin(text, origin)
                    .and_then(|start| {
                        let callee_end = text[start..]
                            .char_indices()
                            .nth(origin.length)
                            .map(|(off, _)| start + off)
                            .unwrap_or(text.len());
                        let open = find_call_open_paren(masked, callee_end)?;
                        let close = find_matching_paren(masked, open)?;
                        Some(text[..close].bytes().filter(|&b| b == b'\n').count() as u32)
                    })
                    .unwrap_or(start_line);
                if end_line >= range.start.line && start_line <= range.end.line {
                    let target_id = if is_method {
                        typed_program.method_call_target(callee_id)
                    } else {
                        span_index
                            .reference_for_syntax(program, callee_id)
                            .and_then(|r| r.resolved)
                    };
                    if let Some(symbol_id) = target_id {
                        let mut param_names = routine_param_names_for_symbol(program, symbol_id);
                        if param_names.is_empty() {
                            if let Some(log_sig) = typed_program.log_signature(symbol_id) {
                                param_names = log_sig
                                    .params
                                    .iter()
                                    .map(|p| p.name().to_string())
                                    .collect();
                            } else if let Some(ty_id) = typed_program
                                .typed_symbol(symbol_id)
                                .and_then(|s| s.declared_type)
                            {
                                if let Some(fol_typecheck::CheckedType::Routine(sig)) =
                                    typed_program.type_table().get(ty_id)
                                {
                                    param_names = sig.param_names.clone();
                                }
                            }
                        }
                        if !param_names.is_empty() {
                            if let Some(arg_positions) =
                                call_argument_start_positions(text, masked, origin)
                            {
                                for (idx, (arg, param_name)) in
                                    args.iter().zip(param_names.iter()).enumerate()
                                {
                                    if param_name == "self"
                                        || param_name == "_"
                                        || matches!(arg, AstNode::NamedArgument { .. })
                                    {
                                        continue;
                                    }
                                    if let AstNode::Identifier { name, .. } = arg {
                                        if name == param_name {
                                            continue;
                                        }
                                    }
                                    let Some(&pos) = arg_positions.get(idx) else {
                                        continue;
                                    };
                                    if pos.line < range.start.line || pos.line > range.end.line {
                                        continue;
                                    }
                                    out.push(LspInlayHint {
                                        position: pos,
                                        label: format!("{param_name}:"),
                                        kind: Some(2),
                                        tooltip: None,
                                        text_edits: Vec::new(),
                                        padding_left: false,
                                        padding_right: true,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    for child in node.children() {
        collect_parameter_inlay_hints(
            child,
            program,
            typed_program,
            span_index,
            text,
            masked,
            range,
            out,
        );
    }
}

fn routine_param_names_for_symbol(
    program: &fol_resolver::ResolvedProgram,
    symbol_id: fol_resolver::SymbolId,
) -> Vec<String> {
    let Some(symbol) = program.symbol(symbol_id) else {
        return Vec::new();
    };
    let target_origin = symbol.origin.as_ref();
    for unit in &program.syntax().source_units {
        for item in &unit.items {
            if let Some(names) =
                find_routine_params_in_node(&item.node, program, &symbol.name, target_origin)
            {
                return names;
            }
        }
    }
    Vec::new()
}

fn find_routine_params_in_node(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    target_name: &str,
    target_origin: Option<&fol_parser::ast::SyntaxOrigin>,
) -> Option<Vec<String>> {
    match node {
        AstNode::Commented { node, .. } => {
            find_routine_params_in_node(node, program, target_name, target_origin)
        }
        AstNode::FunDecl {
            syntax_id,
            name,
            params,
            ..
        }
        | AstNode::ProDecl {
            syntax_id,
            name,
            params,
            ..
        }
        | AstNode::AsmDecl {
            syntax_id,
            name,
            params,
            ..
        } => {
            let origin_matches = match (syntax_id, target_origin) {
                (Some(id), Some(expected)) => program
                    .syntax_index()
                    .origin(*id)
                    .is_some_and(|o| o.file == expected.file && o.line == expected.line),
                _ => name == target_name,
            };
            if origin_matches && name == target_name {
                return Some(params.iter().map(|p| p.name.clone()).collect());
            }
            None
        }
        _ => None,
    }
}

fn call_argument_start_positions(
    text: &str,
    masked: &str,
    callee_origin: &fol_parser::ast::SyntaxOrigin,
) -> Option<Vec<LspPosition>> {
    let callee_start = offset_for_origin(text, callee_origin)?;
    let callee_end = text[callee_start..]
        .char_indices()
        .nth(callee_origin.length)
        .map(|(offset, _)| callee_start + offset)
        .unwrap_or(text.len());
    let open_paren = find_call_open_paren(masked, callee_end)?;
    let close_paren = find_matching_paren(masked, open_paren)?;
    let bytes = masked.as_bytes();
    let mut positions = Vec::new();
    let mut depth = 0usize;
    let mut seg_start = open_paren + 1;

    let push_trimmed = |start: usize, end: usize, out: &mut Vec<LspPosition>| {
        if start >= end {
            return;
        }
        let slice = &text[start..end];
        let trimmed_offset = slice.len() - slice.trim_start().len();
        if start + trimmed_offset < end {
            out.push(byte_offset_to_position(text, start + trimmed_offset));
        }
    };

    for (idx, &byte) in bytes
        .iter()
        .enumerate()
        .take(close_paren)
        .skip(open_paren + 1)
    {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                push_trimmed(seg_start, idx, &mut positions);
                seg_start = idx + 1;
            }
            _ => {}
        }
    }
    push_trimmed(seg_start, close_paren, &mut positions);
    Some(positions)
}

fn byte_offset_to_position(text: &str, offset: usize) -> LspPosition {
    let clamped = offset.min(text.len());
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let character = text[line_start..clamped].chars().count() as u32;
    LspPosition { line, character }
}

/// Expand a rename/references target across closure-capture links. A
/// `SymbolKind::Capture` binding shares its declaration span with the
/// resolver's navigational reference to the outer binding it captures; the
/// capture list has no aliasing, so the outer binding, every capture of it,
/// and their body uses must all carry the same name. Renaming any cluster
/// alone would leave the program unresolvable.
fn capture_linked_symbol_ids(
    program: &fol_resolver::ResolvedProgram,
    start: fol_resolver::SymbolId,
) -> std::collections::BTreeSet<fol_resolver::SymbolId> {
    let captures: Vec<(fol_resolver::SymbolId, &fol_parser::ast::SyntaxOrigin)> = program
        .all_symbols()
        .filter(|symbol| symbol.kind == fol_resolver::SymbolKind::Capture)
        .filter_map(|symbol| symbol.origin.as_ref().map(|origin| (symbol.id, origin)))
        .collect();
    let mut pairs: Vec<(fol_resolver::SymbolId, fol_resolver::SymbolId)> = Vec::new();
    if !captures.is_empty() {
        for reference in program.all_references() {
            let Some(target) = reference.resolved else {
                continue;
            };
            let Some(syntax_id) = reference.anchor() else {
                continue;
            };
            let Some(origin) = program.syntax_index().origin(syntax_id) else {
                continue;
            };
            for (capture_id, capture_origin) in &captures {
                if *capture_id != target && *capture_origin == origin {
                    pairs.push((*capture_id, target));
                }
            }
        }
    }
    let mut linked = std::collections::BTreeSet::from([start]);
    loop {
        let before = linked.len();
        for (capture_id, outer_id) in &pairs {
            if linked.contains(capture_id) {
                linked.insert(*outer_id);
            }
            if linked.contains(outer_id) {
                linked.insert(*capture_id);
            }
        }
        if linked.len() == before {
            break;
        }
    }
    linked
}

fn reference_for_syntax_id(
    program: &fol_resolver::ResolvedProgram,
    syntax_id: SyntaxNodeId,
) -> Option<fol_resolver::ResolvedReference> {
    if let Some(reference) = program.all_references().find(|reference| {
        reference.syntax_id == Some(syntax_id) || reference.anchor_syntax_id == Some(syntax_id)
    }) {
        return Some(reference.clone());
    }
    let origin = program.syntax_index().origin(syntax_id)?;
    let file = origin.file.as_deref()?;
    let line = origin.line;
    let column = origin.column;
    let mut best_reference: Option<(&fol_resolver::ResolvedReference, usize)> = None;
    for reference in program.all_references() {
        let Some(reference_syntax_id) = reference.anchor() else {
            continue;
        };
        let Some(reference_origin) = program.syntax_index().origin(reference_syntax_id) else {
            continue;
        };
        if reference_origin.file.as_deref()? != file {
            continue;
        }
        if !origin_contains(reference_origin, line, column) {
            continue;
        }
        match best_reference {
            Some((_, best_len)) if best_len <= reference_origin.length => {}
            _ => best_reference = Some((reference, reference_origin.length.max(1))),
        }
    }
    if let Some((reference, _)) = best_reference {
        return Some(reference.clone());
    }

    let mut best_symbol: Option<(&fol_resolver::ResolvedSymbol, usize)> = None;
    for symbol in program.all_symbols() {
        let Some(symbol_origin) = symbol.origin.as_ref() else {
            continue;
        };
        if symbol_origin.file.as_deref()? != file {
            continue;
        }
        if !origin_contains(symbol_origin, line, column) {
            continue;
        }
        match best_symbol {
            Some((_, best_len)) if best_len <= symbol_origin.length => {}
            _ => best_symbol = Some((symbol, symbol_origin.length.max(1))),
        }
    }
    best_symbol.map(|(symbol, _)| fol_resolver::ResolvedReference {
        id: fol_resolver::ReferenceId(usize::MAX),
        kind: fol_resolver::ReferenceKind::Identifier,
        syntax_id: Some(syntax_id),
        anchor_syntax_id: None,
        name: symbol.name.clone(),
        scope: symbol.scope,
        source_unit: symbol.source_unit,
        resolved: Some(symbol.id),
    })
}

fn reference_at_position_in_program(
    program: &fol_resolver::ResolvedProgram,
    path: &Path,
    position: LspPosition,
    span_index: Option<&super::analysis::SyntaxSpanIndex>,
) -> Option<fol_resolver::ResolvedReference> {
    use super::analysis::syntax_at_position;

    let hit = match span_index {
        Some(index) => index.syntax_at_position(path, position),
        None => syntax_at_position(program, path, position),
    };
    if let Some(syntax_id) = hit {
        if let Some(reference) = reference_for_syntax_id(program, syntax_id) {
            return Some(reference);
        }
    }

    let path_text = path.to_string_lossy();
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    let mut best_reference: Option<(&fol_resolver::ResolvedReference, usize)> = None;
    for reference in program.all_references() {
        let Some(syntax_id) = reference.anchor() else {
            continue;
        };
        let Some(origin) = program.syntax_index().origin(syntax_id) else {
            continue;
        };
        let Some(file) = origin.file.as_deref() else {
            continue;
        };
        if file != path_text.as_ref() {
            continue;
        }
        // A qualified type's origin is its first segment; the reference spans
        // the whole path as written.
        let length = match reference.kind {
            fol_resolver::ReferenceKind::QualifiedTypeName => {
                origin.length.max(reference.name.chars().count())
            }
            _ => origin.length,
        };
        if !span_contains(origin, length, line, column) {
            continue;
        }
        match best_reference {
            Some((_, best_len)) if best_len <= length => {}
            _ => best_reference = Some((reference, length.max(1))),
        }
    }
    if let Some((reference, _)) = best_reference {
        return Some(reference.clone());
    }

    let mut best_symbol: Option<(&fol_resolver::ResolvedSymbol, usize)> = None;
    for symbol in program.all_symbols() {
        let Some(origin) = symbol.origin.as_ref() else {
            continue;
        };
        let Some(file) = origin.file.as_deref() else {
            continue;
        };
        if file != path_text.as_ref() {
            continue;
        }
        if !origin_contains(origin, line, column) {
            continue;
        }
        match best_symbol {
            Some((_, best_len)) if best_len <= origin.length => {}
            _ => best_symbol = Some((symbol, origin.length.max(1))),
        }
    }
    best_symbol.map(|(symbol, _)| fol_resolver::ResolvedReference {
        id: fol_resolver::ReferenceId(usize::MAX),
        kind: fol_resolver::ReferenceKind::Identifier,
        syntax_id: None,
        anchor_syntax_id: None,
        name: symbol.name.clone(),
        scope: symbol.scope,
        source_unit: symbol.source_unit,
        resolved: Some(symbol.id),
    })
}

/// Applying a rename with an illegal identifier would write syntactically
/// broken source; validate the new name before producing any edit.
fn ensure_renameable_identifier(new_name: &str) -> EditorResult<()> {
    let valid_shape = !new_name.is_empty()
        && new_name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && new_name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if !valid_shape {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            format!(
                "rename target '{}' is not a legal FOL identifier",
                new_name.escape_debug()
            ),
        ));
    }
    let is_keyword = fol_lexer::token::buildin::DECLARATION_KEYWORDS
        .iter()
        .chain(fol_lexer::token::buildin::CONTROL_KEYWORDS)
        .chain(fol_lexer::token::buildin::OPERATOR_KEYWORDS)
        .chain(fol_lexer::token::buildin::LITERAL_KEYWORDS)
        .chain(fol_lexer::token::buildin::DIAGNOSTIC_KEYWORDS)
        .chain(fol_lexer::token::buildin::OTHER_KEYWORDS)
        .any(|keyword| *keyword == new_name);
    if is_keyword {
        return Err(EditorError::new(
            EditorErrorKind::InvalidInput,
            format!("rename target '{new_name}' is a reserved FOL keyword"),
        ));
    }
    Ok(())
}

fn extract_fallback_binding_name(trimmed: &str) -> Option<&str> {
    let rest = strip_fallback_binding_prefix(trimmed)?;
    let name = rest
        .split(|ch: char| ch == ':' || ch == '=' || ch == ',' || ch.is_whitespace())
        .next()
        .unwrap_or("")
        .trim();
    (!name.is_empty() && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_')).then_some(name)
}

fn strip_fallback_binding_prefix(trimmed: &str) -> Option<&str> {
    for prefix in ["@var", "~var", "var", "lab", "con"] {
        let Some(after) = trimmed.strip_prefix(prefix) else {
            continue;
        };
        if let Some(after_bracket) = after.strip_prefix('[') {
            let close = after_bracket.find(']')?;
            return Some(after_bracket[close + 1..].trim_start());
        }
        if after.starts_with(char::is_whitespace) {
            return Some(after.trim_start());
        }
    }
    None
}

fn extract_top_level_call_methods(expr: &str) -> Vec<&str> {
    let mut methods = Vec::new();
    let bytes = expr.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth = depth.saturating_sub(1),
            b'.' if depth == 0 => {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end > start && bytes.get(end) == Some(&b'(') {
                    methods.push(&expr[start..end]);
                    i = end;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    methods
}

fn classify_build_receiver(
    text: &str,
    receiver: &str,
) -> Option<fol_package::BuildSemanticTypeFamily> {
    classify_build_receiver_depth(text, receiver, 0)
}

fn classify_build_receiver_depth(
    text: &str,
    receiver: &str,
    depth: usize,
) -> Option<fol_package::BuildSemanticTypeFamily> {
    use fol_package::BuildSemanticTypeFamily as Family;

    if depth > 4 {
        return None;
    }
    let signatures: Vec<_> = fol_package::canonical_build_context_method_signatures()
        .into_iter()
        .chain(fol_package::canonical_graph_method_signatures())
        .chain(fol_package::canonical_handle_method_signatures())
        .collect();

    for line in text.split('\n') {
        let trimmed = line.strip_suffix('\r').unwrap_or(line).trim();
        let Some(rest) = strip_fallback_binding_prefix(trimmed) else {
            continue;
        };
        let Some((name, value)) = rest.split_once('=') else {
            continue;
        };
        let name = name.split(':').next().unwrap_or("").trim();
        if name != receiver {
            continue;
        }
        let value = value.trim();
        let methods = extract_top_level_call_methods(value);
        let mut current = if value.starts_with(".build()") {
            Some(Family::BuildContext)
        } else {
            let base = value
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .next()
                .unwrap_or("");
            if !base.is_empty() && base != receiver {
                classify_build_receiver_depth(text, base, depth + 1)
            } else {
                None
            }
        };

        let mut iter = methods.into_iter();
        if value.starts_with(".build()") {
            let _ = iter.next();
        }
        for method in iter {
            let next_family = current
                .and_then(|recv| {
                    signatures
                        .iter()
                        .find(|sig| sig.receiver == recv && sig.name == method)
                        .and_then(|sig| sig.returns)
                })
                .or_else(|| {
                    signatures
                        .iter()
                        .find(|sig| sig.name == method && sig.returns.is_some())
                        .and_then(|sig| sig.returns)
                });
            current = next_family;
        }
        if current.is_some() {
            return current;
        }
    }
    None
}

fn origin_contains(origin: &fol_parser::ast::SyntaxOrigin, line: usize, column: usize) -> bool {
    span_contains(origin, origin.length, line, column)
}

/// Whether `length` characters from `origin`'s start contain the position.
fn span_contains(
    origin: &fol_parser::ast::SyntaxOrigin,
    length: usize,
    line: usize,
    column: usize,
) -> bool {
    let end_column = origin.column + length.max(1);
    line == origin.line && column >= origin.column && column < end_column
}

fn binding_origin_matches_document(
    text: &str,
    origin: &fol_parser::ast::SyntaxOrigin,
    symbol_name: &str,
) -> bool {
    let Some(line) = text
        .split('\n')
        .nth(origin.line.saturating_sub(1))
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
    else {
        return false;
    };
    let start = origin.column.saturating_sub(1);
    let end = start + origin.length;
    let chars: Vec<char> = line.chars().collect();
    if end > chars.len() {
        return false;
    }
    let slice: String = chars[start..end].iter().collect();
    slice == symbol_name
}

/// Heuristic: does the binding whose name ends at `origin` carry an explicit
/// `: type` annotation? Used to suppress redundant inlay type hints.
fn binding_has_explicit_annotation(text: &str, origin: &fol_parser::ast::SyntaxOrigin) -> bool {
    let Some(line) = text
        .split('\n')
        .nth(origin.line.saturating_sub(1))
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
    else {
        return false;
    };
    let after = origin.column.saturating_sub(1) + origin.length;
    let Some(byte_after) = line
        .char_indices()
        .nth(after)
        .map(|(b, _)| b)
        .or_else(|| (line.chars().count() == after).then_some(line.len()))
    else {
        return false;
    };
    let masked = crate::source_scan::mask_comments(line);
    if byte_after > masked.len() {
        return false;
    }
    masked[byte_after..]
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c == ':')
        .unwrap_or(false)
}

fn routine_symbol_and_body<'a>(
    program: &'a fol_resolver::ResolvedProgram,
    node: &'a AstNode,
) -> Option<(&'a fol_resolver::ResolvedSymbol, Vec<&'a AstNode>)> {
    match node {
        AstNode::Commented { node, .. } => routine_symbol_and_body(program, node),
        AstNode::FunDecl {
            syntax_id,
            name,
            body,
            ..
        }
        | AstNode::ProDecl {
            syntax_id,
            name,
            body,
            ..
        } => {
            let origin = (*syntax_id).and_then(|id| program.syntax_index().origin(id));
            let symbol = program.all_symbols().find(|s| {
                s.kind == fol_resolver::SymbolKind::Routine
                    && s.name == *name
                    && match (s.origin.as_ref(), origin) {
                        (Some(so), Some(no)) => so.file == no.file && so.line == no.line,
                        _ => true,
                    }
            })?;
            Some((symbol, body.iter().collect()))
        }
        AstNode::LogDecl {
            syntax_id,
            name,
            clauses,
            ..
        } => {
            let origin = (*syntax_id).and_then(|id| program.syntax_index().origin(id));
            let symbol = program.all_symbols().find(|s| {
                s.kind == fol_resolver::SymbolKind::Routine
                    && s.name == *name
                    && match (s.origin.as_ref(), origin) {
                        (Some(so), Some(no)) => so.file == no.file && so.line == no.line,
                        _ => true,
                    }
            })?;
            Some((symbol, clauses.iter().map(|c| &c.body).collect()))
        }
        _ => None,
    }
}

fn call_site_target_and_range(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    typed_program: Option<&fol_typecheck::TypedProgram>,
) -> Option<(fol_resolver::SymbolId, LspRange)> {
    let (callee_id, range_id, is_method) = match node {
        AstNode::FunctionCall {
            syntax_id: Some(id),
            ..
        } => (*id, *id, false),
        AstNode::QualifiedFunctionCall { path, .. } => {
            let ref_id = path.syntax_id()?;
            let final_id = path.final_syntax_id().unwrap_or(ref_id);
            (ref_id, final_id, false)
        }
        AstNode::MethodCall {
            syntax_id: Some(id),
            ..
        } => (*id, *id, true),
        _ => return None,
    };
    let target_id = if is_method {
        typed_program?.method_call_target(callee_id)?
    } else {
        reference_for_syntax_id(program, callee_id)?.resolved?
    };
    let origin = program.syntax_index().origin(range_id)?;
    let range = location_to_range(&fol_diagnostics::DiagnosticLocation {
        file: origin.file.as_deref().map(str::to_string),
        line: origin.line,
        column: origin.column,
        length: Some(origin.length),
    });
    Some((target_id, range))
}

fn collect_calls_to_target(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    typed_program: Option<&fol_typecheck::TypedProgram>,
    target_id: fol_resolver::SymbolId,
    out: &mut Vec<LspRange>,
) {
    if let Some((callee_id, range)) = call_site_target_and_range(node, program, typed_program) {
        if callee_id == target_id {
            out.push(range);
        }
    }
    for child in node.children() {
        if matches!(
            child,
            AstNode::FunDecl { .. } | AstNode::ProDecl { .. } | AstNode::LogDecl { .. }
        ) {
            continue;
        }
        collect_calls_to_target(child, program, typed_program, target_id, out);
    }
}

fn collect_outgoing_calls(
    node: &AstNode,
    program: &fol_resolver::ResolvedProgram,
    typed_program: Option<&fol_typecheck::TypedProgram>,
    out: &mut Vec<(fol_resolver::SymbolId, LspRange)>,
) {
    if let Some(hit) = call_site_target_and_range(node, program, typed_program) {
        out.push(hit);
    }
    for child in node.children() {
        if matches!(
            child,
            AstNode::FunDecl { .. } | AstNode::ProDecl { .. } | AstNode::LogDecl { .. }
        ) {
            continue;
        }
        collect_outgoing_calls(child, program, typed_program, out);
    }
}

fn extract_backtick_arg(message: &str, prefix: &str) -> Option<String> {
    let pos = message.find(prefix)?;
    let rest = &message[pos + prefix.len()..];
    let after_open = rest.strip_prefix('`').or_else(|| rest.strip_prefix('\''))?;
    let end = after_open.find(['`', '\''])?;
    let ident = after_open[..end].trim();
    (!ident.is_empty()).then(|| ident.to_string())
}

fn collect_missing_std_methods_from_ast(
    program: &fol_resolver::ResolvedProgram,
    std_name: &str,
    type_name: &str,
) -> Vec<(&'static str, String, String, String)> {
    let mut implemented = std::collections::HashSet::new();
    for unit in &program.syntax().source_units {
        for item in &unit.items {
            let mut node = &item.node;
            while let AstNode::Commented { node: inner, .. } = node {
                node = inner;
            }
            match node {
                AstNode::FunDecl {
                    receiver_type: Some(recv),
                    name,
                    ..
                }
                | AstNode::ProDecl {
                    receiver_type: Some(recv),
                    name,
                    ..
                } => {
                    if format!("{recv:?}").contains(type_name) {
                        implemented.insert(name.clone());
                    }
                }
                _ => {}
            }
        }
    }
    let mut missing = Vec::new();
    for unit in &program.syntax().source_units {
        for item in &unit.items {
            let mut node = &item.node;
            while let AstNode::Commented { node: inner, .. } = node {
                node = inner;
            }
            if let AstNode::StdDecl { name, body, .. } = node {
                if name != std_name {
                    continue;
                }
                for member in body {
                    let mut inner = member;
                    while let AstNode::Commented { node: m, .. } = inner {
                        inner = m;
                    }
                    match inner {
                        AstNode::FunDecl {
                            name: mname,
                            params,
                            return_type,
                            body: mbody,
                            ..
                        } if mbody.is_empty() && !implemented.contains(mname) => {
                            let param_list = params
                                .iter()
                                .map(|p| {
                                    format!("{}: {}", p.name, render_ast_fol_type(&p.param_type))
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            let ret = return_type
                                .as_ref()
                                .map(|r| format!(": {}", render_ast_fol_type(r)))
                                .unwrap_or_default();
                            missing.push(("fun", mname.clone(), param_list, ret));
                        }
                        AstNode::ProDecl {
                            name: mname,
                            params,
                            return_type,
                            body: mbody,
                            ..
                        } if mbody.is_empty() && !implemented.contains(mname) => {
                            let param_list = params
                                .iter()
                                .map(|p| {
                                    format!("{}: {}", p.name, render_ast_fol_type(&p.param_type))
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            let ret = return_type
                                .as_ref()
                                .map(|r| format!(": {}", render_ast_fol_type(r)))
                                .unwrap_or_default();
                            missing.push(("pro", mname.clone(), param_list, ret));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    missing
}

fn render_ast_fol_type(ty: &fol_parser::ast::FolType) -> String {
    use fol_parser::ast::FolType;
    match ty {
        FolType::Int { .. } => "int".to_string(),
        FolType::Float { .. } => "flt".to_string(),
        FolType::Bool => "bol".to_string(),
        FolType::Char { .. } => "chr".to_string(),
        FolType::None => "non".to_string(),
        FolType::Never => "never".to_string(),
        FolType::Named { name, .. } => name.clone(),
        FolType::QualifiedNamed { path } => path.joined(),
        FolType::Optional { inner } => format!("opt[{}]", render_ast_fol_type(inner)),
        FolType::Error { inner } => inner
            .as_deref()
            .map(|i| format!("err[{}]", render_ast_fol_type(i)))
            .unwrap_or_else(|| "err[]".to_string()),
        FolType::Vector { element_type } => format!("vec[{}]", render_ast_fol_type(element_type)),
        FolType::Sequence { element_type } => format!("seq[{}]", render_ast_fol_type(element_type)),
        FolType::Array { element_type, size } => match size {
            Some(n) => format!("arr[{}, {n}]", render_ast_fol_type(element_type)),
            None => format!("arr[{}]", render_ast_fol_type(element_type)),
        },
        FolType::Map {
            key_type,
            value_type,
        } => format!(
            "map[{}, {}]",
            render_ast_fol_type(key_type),
            render_ast_fol_type(value_type)
        ),
        _ => "any".to_string(),
    }
}

fn highlight_range_is_assignment_target(text: &str, range: LspRange) -> bool {
    if range.start.line != range.end.line {
        return false;
    }
    let Some(line) = text
        .split('\n')
        .nth(range.end.line as usize)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
    else {
        return false;
    };
    let start_byte = line
        .char_indices()
        .nth(range.start.character as usize)
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    let before = line[..start_byte].trim_end();
    if before.ends_with(':') || before.ends_with(')') || before.ends_with("->") {
        return false;
    }
    let end_byte = line
        .char_indices()
        .nth(range.end.character as usize)
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    let rest = line[end_byte..].trim_start();
    (rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>"))
        || rest.starts_with("+=")
        || rest.starts_with("-=")
        || rest.starts_with("*=")
        || rest.starts_with("/=")
        || rest.starts_with("%=")
}

fn scan_delimited_folds(text: &str, open_ch: char, close_ch: char) -> Vec<LspFoldingRange> {
    let masked = crate::source_scan::mask_non_code(text);
    let mut stack: Vec<u32> = Vec::new();
    let mut folds = Vec::new();
    let mut line = 0u32;
    for ch in masked.chars() {
        if ch == '\n' {
            line += 1;
        } else if ch == open_ch {
            stack.push(line);
        } else if ch == close_ch {
            if let Some(start_line) = stack.pop() {
                if line > start_line {
                    folds.push(LspFoldingRange {
                        start_line,
                        start_character: None,
                        end_line: line,
                        end_character: None,
                        kind: None,
                    });
                }
            }
        }
    }
    folds
}

fn scan_block_comment_folds(text: &str) -> Vec<LspFoldingRange> {
    let mut folds = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut line = 0u32;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            line += 1;
            i += 1;
        } else if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if bytes[i] == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start_line = line;
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            if line > start_line {
                folds.push(LspFoldingRange {
                    start_line,
                    start_character: None,
                    end_line: line,
                    end_character: None,
                    kind: Some("comment".to_string()),
                });
            }
        } else if bytes[i] == b'`' {
            let start_line = line;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                } else if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            if line > start_line {
                folds.push(LspFoldingRange {
                    start_line,
                    start_character: None,
                    end_line: line,
                    end_character: None,
                    kind: Some("comment".to_string()),
                });
            }
        } else {
            i += 1;
        }
    }
    folds
}

fn scan_masked_comment_line_folds(raw: &str, masked: &str) -> Vec<LspFoldingRange> {
    let mut folds = Vec::new();
    let mut run_start: Option<u32> = None;
    let mut run_end: u32 = 0;
    for (idx, (r, m)) in raw.split('\n').zip(masked.split('\n')).enumerate() {
        let rt = r.trim();
        let mt = m.trim();
        let is_comment = mt.is_empty() && (rt.starts_with("//") || rt.starts_with('`'));
        if is_comment {
            let line = idx as u32;
            run_start.get_or_insert(line);
            run_end = line;
        } else if let Some(s) = run_start.take() {
            if run_end > s {
                folds.push(LspFoldingRange {
                    start_line: s,
                    start_character: None,
                    end_line: run_end,
                    end_character: None,
                    kind: Some("comment".to_string()),
                });
            }
        }
    }
    if let Some(s) = run_start {
        if run_end > s {
            folds.push(LspFoldingRange {
                start_line: s,
                start_character: None,
                end_line: run_end,
                end_character: None,
                kind: Some("comment".to_string()),
            });
        }
    }
    folds
}

fn scan_line_group_folds(
    text: &str,
    kind: &str,
    predicate: impl Fn(&str) -> bool,
) -> Vec<LspFoldingRange> {
    let mut folds = Vec::new();
    let mut run_start: Option<u32> = None;
    let mut run_end: u32 = 0;

    let flush = |start: &mut Option<u32>, end: u32, out: &mut Vec<LspFoldingRange>| {
        if let Some(s) = start.take() {
            if end > s {
                out.push(LspFoldingRange {
                    start_line: s,
                    start_character: None,
                    end_line: end,
                    end_character: None,
                    kind: Some(kind.to_string()),
                });
            }
        }
    };

    for (idx, raw) in text.split('\n').enumerate() {
        let trimmed = raw.trim();
        if predicate(trimmed) {
            if run_start.is_none() {
                run_start = Some(idx as u32);
            }
            run_end = idx as u32;
        } else {
            flush(&mut run_start, run_end, &mut folds);
        }
    }
    flush(&mut run_start, run_end, &mut folds);
    folds
}

fn unwrap_record_type(
    typed_program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> Option<fol_typecheck::CheckedTypeId> {
    let table = typed_program.type_table();
    let mut visited = std::collections::HashSet::new();
    while visited.insert(type_id) {
        if let Some(overridden) = typed_program.apparent_type_override(type_id) {
            if overridden != type_id {
                type_id = overridden;
                continue;
            }
        }
        match table.get(type_id)? {
            fol_typecheck::CheckedType::Record { .. } => return Some(type_id),
            fol_typecheck::CheckedType::Pointer { target, .. } => type_id = *target,
            fol_typecheck::CheckedType::Owned { inner }
            | fol_typecheck::CheckedType::Borrowed { inner, .. } => type_id = *inner,
            fol_typecheck::CheckedType::Declared { symbol, .. } => {
                type_id = typed_program.typed_symbol(*symbol)?.declared_type?;
            }
            _ => return None,
        }
    }
    None
}

fn declared_symbol_of_type(
    typed_program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> Option<fol_resolver::SymbolId> {
    let table = typed_program.type_table();
    let mut visited = std::collections::HashSet::new();
    while visited.insert(type_id) {
        match table.get(type_id)? {
            fol_typecheck::CheckedType::Declared { symbol, .. } => return Some(*symbol),
            fol_typecheck::CheckedType::Pointer { target, .. } => type_id = *target,
            fol_typecheck::CheckedType::Owned { inner }
            | fol_typecheck::CheckedType::Borrowed { inner, .. } => type_id = *inner,
            _ => return None,
        }
    }
    None
}

struct ReceiverSegment {
    name: String,
    is_call: bool,
    index_count: usize,
}

fn parse_receiver_segments(receiver: &str) -> Vec<ReceiverSegment> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut raw_parts = Vec::new();
    for ch in receiver.chars() {
        match ch {
            '(' => {
                paren_depth += 1;
                current.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                current.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                current.push(ch);
            }
            '.' if paren_depth == 0 && bracket_depth == 0 => {
                if !current.is_empty() {
                    raw_parts.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        raw_parts.push(current);
    }

    for part in raw_parts {
        let name: String = part
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
            .collect();
        if name.is_empty() {
            continue;
        }
        let suffix = &part[name.len()..];
        let is_call = suffix.starts_with('(');
        let mut index_count = 0usize;
        let mut depth = 0usize;
        for ch in suffix.chars() {
            match ch {
                '[' => {
                    if depth == 0 {
                        index_count += 1;
                    }
                    depth += 1;
                }
                ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        segments.push(ReceiverSegment {
            name,
            is_call,
            index_count,
        });
    }
    segments
}

fn declared_type_name(
    typed_program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> Option<String> {
    let table = typed_program.type_table();
    let mut visited = std::collections::HashSet::new();
    while visited.insert(type_id) {
        match table.get(type_id) {
            Some(
                fol_typecheck::CheckedType::Owned { inner }
                | fol_typecheck::CheckedType::Borrowed { inner, .. },
            ) => type_id = *inner,
            Some(fol_typecheck::CheckedType::Pointer { target, .. }) => type_id = *target,
            Some(fol_typecheck::CheckedType::Declared { name, .. }) => return Some(name.clone()),
            _ => return None,
        }
    }
    None
}

fn peel_ownership_type(
    typed_program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> fol_typecheck::CheckedTypeId {
    let table = typed_program.type_table();
    let mut visited = std::collections::HashSet::new();
    while visited.insert(type_id) {
        if let Some(overridden) = typed_program.apparent_type_override(type_id) {
            if overridden != type_id {
                type_id = overridden;
                continue;
            }
        }
        match table.get(type_id) {
            Some(
                fol_typecheck::CheckedType::Owned { inner }
                | fol_typecheck::CheckedType::Borrowed { inner, .. },
            ) => type_id = *inner,
            Some(fol_typecheck::CheckedType::Pointer { target, .. }) => type_id = *target,
            Some(fol_typecheck::CheckedType::Declared { symbol, .. }) => {
                if let Some(next) = typed_program
                    .typed_symbol(*symbol)
                    .and_then(|s| s.declared_type)
                {
                    type_id = next;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    type_id
}

fn unwrap_indexed_element_type(
    typed_program: &fol_typecheck::TypedProgram,
    type_id: fol_typecheck::CheckedTypeId,
) -> Option<fol_typecheck::CheckedTypeId> {
    let inner = peel_ownership_type(typed_program, type_id);
    match typed_program.type_table().get(inner)? {
        fol_typecheck::CheckedType::Vector { element_type }
        | fol_typecheck::CheckedType::Sequence { element_type }
        | fol_typecheck::CheckedType::Array { element_type, .. } => Some(*element_type),
        fol_typecheck::CheckedType::Map { value_type, .. } => Some(*value_type),
        _ => None,
    }
}

fn unwrap_entry_type(
    typed_program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> Option<fol_typecheck::CheckedTypeId> {
    let table = typed_program.type_table();
    let mut visited = std::collections::HashSet::new();
    while visited.insert(type_id) {
        if let Some(overridden) = typed_program.apparent_type_override(type_id) {
            if overridden != type_id {
                type_id = overridden;
                continue;
            }
        }
        match table.get(type_id)? {
            fol_typecheck::CheckedType::Entry { .. } => return Some(type_id),
            fol_typecheck::CheckedType::Owned { inner }
            | fol_typecheck::CheckedType::Borrowed { inner, .. } => type_id = *inner,
            fol_typecheck::CheckedType::Pointer { target, .. } => type_id = *target,
            fol_typecheck::CheckedType::Declared { symbol, .. } => {
                type_id = typed_program.typed_symbol(*symbol)?.declared_type?;
            }
            _ => return None,
        }
    }
    None
}

fn find_enclosing_record_literal_brace(masked: &str) -> Option<(usize, &str)> {
    let mut depth = 0usize;
    for (idx, ch) in masked.char_indices().rev() {
        match ch {
            '}' => depth += 1,
            '{' => {
                if depth == 0 {
                    return Some((idx, &masked[idx + 1..]));
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn extract_record_literal_type_name(before_eq: &str) -> Option<String> {
    let line = before_eq.rsplit('\n').next().unwrap_or(before_eq).trim();
    if line.starts_with("fun")
        || line.starts_with("pro")
        || line.starts_with("typ")
        || line.starts_with("log")
        || line.starts_with("std")
        || line.starts_with("asm")
        || line.starts_with("thm")
    {
        return None;
    }
    let after_colon = line.rsplit(':').next()?.trim();
    let clean = after_colon
        .strip_prefix('@')
        .unwrap_or(after_colon)
        .split('[')
        .next()
        .unwrap_or(after_colon)
        .trim();
    let ident: String = clean
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() || !ident.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return None;
    }
    Some(ident)
}

fn fallback_entry_variants_for_type(source: &str, type_name: &str) -> Vec<(String, String)> {
    let mut variants = Vec::new();
    let masked = crate::source_scan::mask_non_code(source);
    let mut search_from = 0usize;
    while let Some(rel) = masked[search_from..].find("typ") {
        let pos = search_from + rel;
        search_from = pos + 3;
        let before_ok = pos == 0
            || !masked[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !before_ok {
            continue;
        }
        let rest = &masked[pos + 3..];
        let after_opts = if let Some(stripped) = rest.trim_start().strip_prefix('[') {
            let Some(close) = stripped.find(']') else {
                continue;
            };
            stripped[close + 1..].trim_start()
        } else {
            rest.trim_start()
        };
        let decl_name: String = after_opts
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if decl_name != type_name {
            continue;
        }
        let after_name = &after_opts[decl_name.len()..];
        let Some(open_brace) = after_name.find('{') else {
            continue;
        };
        let header = &after_name[..open_brace];
        if !header.contains("ent") {
            continue;
        }
        let body_start = open_brace + 1;
        let mut depth = 1usize;
        let mut body_end = None;
        for (i, ch) in after_name[body_start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(body_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(body_end) = body_end else {
            continue;
        };
        for entry in after_name[body_start..body_end].split([';', ',', '\n']) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let entry = strip_entry_variant_prefix(entry);
            let (vname, detail) = if let Some((lhs, rhs)) = entry.split_once(':') {
                (lhs.trim(), format!("({})", rhs.trim()))
            } else {
                (
                    entry.split('=').next().unwrap_or(entry).trim(),
                    "variant".to_string(),
                )
            };
            if !vname.is_empty() && vname.chars().all(|c| c.is_alphanumeric() || c == '_') {
                variants.push((vname.to_string(), detail));
            }
        }
        break;
    }
    variants
}

fn fallback_binding_type_expr(prefix: &str, name: &str) -> Option<String> {
    if name == "self" {
        return fallback_binding_type_name(prefix, name);
    }
    let masked = crate::source_scan::mask_non_code(prefix);
    let mut best: Option<String> = None;
    for (idx, _) in masked.match_indices(name) {
        let before_ok = idx == 0
            || !masked[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after = &masked[idx + name.len()..];
        let after_ok = !after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !before_ok || !after_ok {
            continue;
        }
        let mut rest = after.trim_start();
        if let Some(after_opt) = rest.strip_prefix('[') {
            if let Some(close) = after_opt.find(']') {
                rest = after_opt[close + 1..].trim_start();
            }
        }
        let Some(after_colon) = rest.strip_prefix(':') else {
            continue;
        };
        if after_colon.starts_with(':') {
            continue;
        }
        let ty_raw = after_colon.trim_start();
        let mut depth = 0usize;
        let mut end = 0usize;
        for (i, ch) in ty_raw.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                ',' | ')' | ';' | '=' | '{' | '\n' if depth == 0 => break,
                _ => {}
            }
            end = i + ch.len_utf8();
        }
        let expr = ty_raw[..end].trim();
        if !expr.is_empty() {
            best = Some(expr.to_string());
        }
    }
    best
}

fn fallback_routine_return_type_name(source: &str, routine_name: &str) -> Option<String> {
    let masked = crate::source_scan::mask_non_code(source);
    for line in masked.lines() {
        let trimmed = line.trim();
        if !(trimmed.starts_with("fun") || trimmed.starts_with("pro")) {
            continue;
        }
        let Some(name_pos) = trimmed.find(routine_name) else {
            continue;
        };
        let after_name = &trimmed[name_pos + routine_name.len()..];
        if !after_name.trim_start().starts_with('(') {
            continue;
        }
        let Some(close_paren) = after_name.find(')') else {
            continue;
        };
        let after_params = after_name[close_paren + 1..].trim_start();
        let Some(after_colon) = after_params.strip_prefix(':') else {
            continue;
        };
        let ret = after_colon
            .split(['=', '{', '/', ';'])
            .next()
            .unwrap_or("")
            .trim();
        if !ret.is_empty() {
            return Some(ret.to_string());
        }
    }
    None
}

fn peel_fallback_indexed_type(ty: &str) -> Option<String> {
    let trimmed = ty.trim().strip_prefix('@').unwrap_or(ty.trim());
    let open = trimmed.find('[')?;
    let close = trimmed.rfind(']')?;
    let head = trimmed[..open].trim();
    let inner = trimmed[open + 1..close].trim();
    match head {
        "vec" | "seq" => Some(inner.to_string()),
        "arr" => Some(inner.split(',').next()?.trim().to_string()),
        "map" => Some(inner.rsplit(',').next()?.trim().to_string()),
        _ => None,
    }
}

fn strip_fallback_type_wrappers(ty: &str) -> String {
    let trimmed = ty.trim().strip_prefix('@').unwrap_or(ty.trim()).trim();
    let trimmed = if let Some(inner) = trimmed.strip_prefix("ptr[") {
        let inner = inner.split(']').next().unwrap_or(inner);
        inner.rsplit(',').next().unwrap_or(inner).trim()
    } else {
        trimmed
    };
    trimmed
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

fn import_insert_line(text: &str) -> u32 {
    let mut last_use: Option<u32> = None;
    for (idx, line) in text.split('\n').enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("use ") && trimmed.ends_with(';') {
            last_use = Some(idx as u32);
        } else if last_use.is_some() && !trimmed.is_empty() {
            break;
        }
    }
    last_use.map(|l| l + 1).unwrap_or(0)
}

fn fallback_binding_type_name(prefix: &str, name: &str) -> Option<String> {
    if name == "self" {
        for line in prefix.lines().rev() {
            let trimmed = line.trim();
            if let Some(after) = trimmed
                .strip_prefix("fun")
                .or_else(|| trimmed.strip_prefix("pro"))
            {
                if let Some(open) = after.find('(') {
                    if let Some(close) = after[open + 1..].find(')') {
                        let recv = after[open + 1..open + 1 + close].trim();
                        if !recv.is_empty() && !recv.contains(':') && !recv.contains(',') {
                            let clean = recv
                                .strip_prefix('@')
                                .unwrap_or(recv)
                                .split('[')
                                .next()
                                .unwrap_or(recv)
                                .trim();
                            if !clean.is_empty() {
                                return Some(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
        return None;
    }
    let masked = crate::source_scan::mask_non_code(prefix);
    let mut best: Option<String> = None;
    for (idx, _) in masked.match_indices(name) {
        let before_ok = idx == 0
            || !masked[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let after = &masked[idx + name.len()..];
        let after_ok = !after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !before_ok || !after_ok {
            continue;
        }
        let mut rest = after.trim_start();
        if let Some(after_opt) = rest.strip_prefix('[') {
            if let Some(close) = after_opt.find(']') {
                rest = after_opt[close + 1..].trim_start();
            }
        }
        let Some(after_colon) = rest.strip_prefix(':') else {
            continue;
        };
        if after_colon.starts_with(':') {
            continue;
        }
        let ty_raw = after_colon.trim_start();
        let ty_raw = ty_raw.strip_prefix('@').unwrap_or(ty_raw).trim_start();
        let ty_raw = if let Some(inner) = ty_raw.strip_prefix("ptr[") {
            let inner = inner.split(']').next().unwrap_or(inner);
            inner.rsplit(',').next().unwrap_or(inner).trim()
        } else {
            ty_raw
        };
        let ty_name: String = ty_raw
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !ty_name.is_empty() {
            best = Some(ty_name);
        }
    }
    best
}

fn fallback_record_fields_for_type(source: &str, type_name: &str) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let masked = crate::source_scan::mask_non_code(source);
    let mut search_from = 0usize;
    while let Some(rel) = masked[search_from..].find("typ") {
        let pos = search_from + rel;
        search_from = pos + 3;
        let before_ok = pos == 0
            || !masked[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        if !before_ok {
            continue;
        }
        let rest = &masked[pos + 3..];
        let after_opts = if let Some(stripped) = rest.trim_start().strip_prefix('[') {
            let Some(close) = stripped.find(']') else {
                continue;
            };
            stripped[close + 1..].trim_start()
        } else {
            rest.trim_start()
        };
        let decl_name: String = after_opts
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if decl_name != type_name {
            continue;
        }
        let after_name = &after_opts[decl_name.len()..];
        let Some(open_brace) = after_name.find('{') else {
            continue;
        };
        let header = &after_name[..open_brace];
        if !header.contains("rec") {
            continue;
        }
        let body_start = open_brace + 1;
        let mut depth = 1usize;
        let mut body_end = None;
        for (i, ch) in after_name[body_start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(body_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(body_end) = body_end else {
            continue;
        };
        for entry in after_name[body_start..body_end].split([';', ',', '\n']) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if let Some((fname, fty)) = entry.split_once(':') {
                let fname = fname.trim();
                let fty = fty.split('=').next().unwrap_or(fty).trim();
                if !fname.is_empty()
                    && fname.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !fty.is_empty()
                {
                    fields.push((fname.to_string(), fty.to_string()));
                }
            }
        }
        break;
    }
    fields
}

fn fallback_receiver_methods_for_type(source: &str, type_name: &str) -> Vec<String> {
    let mut methods = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(after_kw) = trimmed
            .strip_prefix("fun")
            .or_else(|| trimmed.strip_prefix("pro"))
        else {
            continue;
        };
        let Some(open) = after_kw.find('(') else {
            continue;
        };
        let Some(close_rel) = after_kw[open + 1..].find(')') else {
            continue;
        };
        let recv = after_kw[open + 1..open + 1 + close_rel].trim();
        let recv_clean = recv
            .strip_prefix('@')
            .unwrap_or(recv)
            .split('[')
            .next()
            .unwrap_or(recv)
            .trim();
        if recv_clean != type_name {
            continue;
        }
        let after = after_kw[open + 1 + close_rel + 1..].trim_start();
        let method_name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !method_name.is_empty() {
            methods.push(method_name);
        }
    }
    methods
}

fn fol_snippet_completion_items() -> Vec<EditorCompletionItem> {
    vec![
        EditorCompletionItem {
            label: "fun (snippet)".to_string(),
            kind: 15,
            detail: Some("function declaration snippet".to_string()),
            insert_text: Some(
                "fun[] ${1:name}(${2:params}): ${3:int} = {\n    $0\n};".to_string(),
            ),
        },
        EditorCompletionItem {
            label: "typ (rec)".to_string(),
            kind: 15,
            detail: Some("record type declaration snippet".to_string()),
            insert_text: Some(
                "typ ${1:Name}: rec = {\n    ${2:field}: ${3:int}\n};".to_string(),
            ),
        },
        EditorCompletionItem {
            label: "when (match)".to_string(),
            kind: 15,
            detail: Some("when match expression snippet".to_string()),
            insert_text: Some(
                "when(${1:value}) {\n    is(${2:pat}) { $0 };\n    * { };\n};".to_string(),
            ),
        },
        EditorCompletionItem {
            label: "thm (proof)".to_string(),
            kind: 15,
            detail: Some("theorem proof snippet".to_string()),
            insert_text: Some(
                "thm[] ${1:name}(${2:n: int}): ${3:n == n} = prf {\n    ${0:rfl;}\n};".to_string(),
            ),
        },
        EditorCompletionItem {
            label: "asm (block)".to_string(),
            kind: 15,
            detail: Some("inline assembly routine snippet".to_string()),
            insert_text: Some(
                "asm[] ${1:name}(${2:x: int[64]}): ${3:int[64]} = {\n    x86_64 = {\n        ${0:mov \\$ret, \\$x\n        ret}\n    };\n};".to_string(),
            ),
        },
    ]
}

/// Completion-item resolution: enrich keyword, snippet, and user symbol items with
/// typed signatures and `[doc]` documentation from open workspace snapshots.
pub(super) fn resolve_completion_item_with_session(
    session: &crate::EditorSession,
    mut item: super::types::LspCompletionItem,
) -> super::types::LspCompletionItem {
    if item.kind == 14 {
        if let Some(category) = keyword_category(&item.label) {
            item.detail = Some(format!("{category} keyword"));
        }
        return item;
    }
    if item.kind == 15 && item.documentation.is_none() {
        if let Some(snippet) = item.insert_text.as_deref() {
            item.documentation = Some(format!("```fol\n{snippet}\n```"));
        }
        return item;
    }
    let key = fol_types::canonical_identifier_key(&item.label);
    let snapshots = session
        .semantic_snapshots
        .values()
        .map(|c| &c.snapshot)
        .chain(session.last_good_snapshots.values());
    for snapshot in snapshots {
        let Some((package, program)) = snapshot.current_resolved_package() else {
            continue;
        };
        let typed_program = snapshot
            .typed_workspace
            .as_ref()
            .and_then(|ws| ws.package(&package.identity))
            .map(|pkg| &pkg.program);
        let Some(sym) = program
            .all_symbols()
            .find(|s| s.canonical_name == key && s.name == item.label)
        else {
            continue;
        };
        if let Some(tprog) = typed_program {
            if let Some(tsym) = tprog.typed_symbol(sym.id) {
                if let Some(ty_id) = tsym.declared_type {
                    let rendered = render_checked_type(tprog.type_table(), ty_id);
                    item.detail = Some(format!("{}: {rendered}", sym.name));
                }
            }
        }
        if item.documentation.is_none() {
            let mut docs = Vec::new();
            if let Some(detail) = item.detail.as_deref() {
                docs.push(format!("```fol\n{detail}\n```"));
            }
            if let Some(doc_comment) = extract_symbol_doc_comment(snapshot, sym) {
                docs.push(doc_comment);
            }
            if !docs.is_empty() {
                item.documentation = Some(docs.join("\n\n"));
            }
        }
        break;
    }
    item
}

fn extract_symbol_doc_comment(
    snapshot: &SemanticSnapshot,
    symbol: &fol_resolver::ResolvedSymbol,
) -> Option<String> {
    let origin = symbol.origin.as_ref()?;
    let file = origin.file.as_deref()?;
    let mapped = snapshot.map_analyzed_file_to_source(file);
    let text = fol_stream::read_source_text(Path::new(&mapped))
        .or_else(|_| std::fs::read_to_string(file))
        .ok()?;
    let target_line = origin.line.saturating_sub(1);
    let lines: Vec<&str> = text.lines().collect();
    if target_line == 0 || target_line > lines.len() {
        return None;
    }
    let mut doc_lines = Vec::new();
    let mut i = target_line;
    while i > 0 {
        i -= 1;
        let trimmed = lines[i].trim();
        if trimmed.is_empty() && doc_lines.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("`[doc]") {
            let cleaned = rest.trim_end_matches('`').trim();
            doc_lines.push(cleaned.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("///") {
            doc_lines.push(rest.trim().to_string());
        } else {
            break;
        }
    }
    if doc_lines.is_empty() {
        return None;
    }
    doc_lines.reverse();
    Some(doc_lines.join("\n"))
}

fn strip_entry_variant_prefix(entry: &str) -> &str {
    for kw in ["con", "var"] {
        if let Some(rest) = entry.strip_prefix(kw) {
            if rest.starts_with('[') {
                if let Some(close) = rest.find(']') {
                    return rest[close + 1..].trim();
                }
            } else if rest.starts_with(char::is_whitespace) {
                return rest.trim();
            }
        }
    }
    entry
}

fn strip_deref_receiver(receiver: &str) -> &str {
    let mut cur = receiver.trim();
    loop {
        if let Some(inner) = cur.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            cur = inner.trim();
            continue;
        }
        if let Some(after) = cur.strip_prefix("[drf]") {
            cur = after.trim();
            continue;
        }
        break;
    }
    cur
}

fn find_enclosing_call_lexically(masked: &str, cursor_offset: usize) -> Option<(String, usize)> {
    let bytes = masked.as_bytes();
    let mut i = cursor_offset.min(bytes.len());
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut open_paren = None;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => paren_depth += 1,
            b'(' => {
                if paren_depth == 0 {
                    open_paren = Some(i);
                    break;
                }
                paren_depth -= 1;
            }
            b']' => bracket_depth += 1,
            b'[' => bracket_depth = bracket_depth.saturating_sub(1),
            b';' | b'{' | b'}' if paren_depth == 0 && bracket_depth == 0 => return None,
            _ => {}
        }
    }
    let open = open_paren?;
    let before = masked[..open].trim_end();
    if before.is_empty() {
        return None;
    }
    let mut start = before.len();
    let mut b_depth = 0usize;
    let mut p_depth = 0usize;
    while start > 0 {
        let ch = before[..start].chars().next_back()?;
        let len = ch.len_utf8();
        match ch {
            ']' => {
                b_depth += 1;
                start -= len;
            }
            '[' if b_depth > 0 => {
                b_depth -= 1;
                start -= len;
            }
            ')' => {
                p_depth += 1;
                start -= len;
            }
            '(' if p_depth > 0 => {
                p_depth -= 1;
                start -= len;
            }
            _ if b_depth > 0 || p_depth > 0 => start -= len,
            _ if ch.is_alphanumeric() || matches!(ch, '_' | ':' | '.') => start -= len,
            _ => break,
        }
    }
    let callee = before[start..].trim();
    if callee.is_empty()
        || matches!(
            callee,
            "if" | "when"
                | "loop"
                | "while"
                | "for"
                | "fun"
                | "pro"
                | "log"
                | "thm"
                | "is"
                | "on"
                | "case"
        )
    {
        return None;
    }
    let stmt_start = before[..start]
        .rfind([';', '{', '}', '\n'])
        .map_or(0, |pos| pos + 1);
    let head_word = before[stmt_start..start]
        .trim_start()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    if matches!(
        head_word,
        "fun" | "pro" | "log" | "thm" | "typ" | "std" | "asm" | "ali"
    ) {
        return None;
    }
    Some((callee.to_string(), open))
}

fn dot_intrinsic_signature_help(name: &str, active_parameter: usize) -> Option<LspSignatureHelp> {
    let entry = fol_intrinsics::select_intrinsic(IntrinsicSurface::DotRootCall, name).ok()?;
    let (params, ret): (Vec<String>, &str) = match entry.name {
        "len" => (vec!["value".to_string()], "int"),
        "echo" => (vec!["value".to_string()], "non"),
        "eq" | "nq" | "lt" | "gt" | "le" | "ge" => {
            (vec!["left".to_string(), "right".to_string()], "bol")
        }
        "not" => (vec!["value".to_string()], "bol"),
        _ => (vec!["args...".to_string()], "any"),
    };
    let label = format!(".{}({}): {ret}", entry.name, params.join(", "));
    let active = if params.is_empty() {
        None
    } else {
        Some(active_parameter.min(params.len().saturating_sub(1)) as u32)
    };
    Some(LspSignatureHelp {
        signatures: vec![LspSignatureInformation {
            label,
            parameters: params
                .into_iter()
                .map(|label| LspParameterInformation { label })
                .collect(),
        }],
        active_signature: Some(0),
        active_parameter: active,
    })
}

fn signature_help_from_detail(
    name: &str,
    detail: &str,
    active_parameter: usize,
) -> Option<LspSignatureHelp> {
    let open = detail.find('(')?;
    let close = detail[open + 1..].find(')')? + open + 1;
    let params: Vec<String> = detail[open + 1..close]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let label = if detail.starts_with(name) {
        detail.to_string()
    } else {
        format!("{name}{}", &detail[open..])
    };
    let active = if params.is_empty() {
        None
    } else {
        Some(active_parameter.min(params.len().saturating_sub(1)) as u32)
    };
    Some(LspSignatureHelp {
        signatures: vec![LspSignatureInformation {
            label,
            parameters: params
                .into_iter()
                .map(|label| LspParameterInformation { label })
                .collect(),
        }],
        active_signature: Some(0),
        active_parameter: active,
    })
}

fn keyword_category(keyword: &str) -> Option<&'static str> {
    use fol_lexer::token::buildin::{
        CONTROL_KEYWORDS, DECLARATION_KEYWORDS, DIAGNOSTIC_KEYWORDS, LITERAL_KEYWORDS,
    };
    if DECLARATION_KEYWORDS.contains(&keyword) {
        Some("declaration")
    } else if CONTROL_KEYWORDS.contains(&keyword) {
        Some("control-flow")
    } else if LITERAL_KEYWORDS.contains(&keyword) {
        Some("literal")
    } else if DIAGNOSTIC_KEYWORDS.contains(&keyword) {
        Some("diagnostic")
    } else {
        None
    }
}

/// Arity, column types, relation parameters, and stratum of a `log` or of a
/// `rel[...]` binding, for hover.
fn relation_hover_summary(
    program: &fol_typecheck::TypedProgram,
    symbol_id: fol_resolver::SymbolId,
) -> Option<String> {
    let table = program.type_table();
    let declared = program.typed_symbol(symbol_id)?.declared_type?;
    let fol_typecheck::CheckedType::Relation { columns } = table.get(declared)? else {
        return None;
    };
    let rendered = columns
        .iter()
        .map(|column| render_checked_type(table, *column))
        .collect::<Vec<_>>()
        .join(", ");
    let mut summary = format!(
        " (relation of arity {}, columns ({rendered})",
        columns.len()
    );
    if let Some(signature) = program.log_signature(symbol_id) {
        let params = signature
            .relation_params()
            .map(|param| param.name().to_string())
            .collect::<Vec<_>>();
        if !params.is_empty() {
            summary.push_str(&format!(", relation parameters {}", params.join(", ")));
        }
    }
    if let Some(logic) = program.logic() {
        if let Some(relation) = logic.relation_of(symbol_id) {
            let checked = logic.checked();
            let stratum = checked.stratum(relation);
            summary.push_str(&format!(", stratum {stratum}"));
            if let Some(component) = checked.component(relation) {
                if component.recursive {
                    if component.relations.len() > 1 {
                        summary.push_str(&format!(
                            ", mutually recursive ({} relations)",
                            component.relations.len()
                        ));
                    } else {
                        summary.push_str(", recursive");
                    }
                }
            }
            if let Some(rules) = checked.program().relation(relation).rules() {
                summary.push_str(&format!(", {} clause(s)", rules.clauses.len()));
            }
        }
    }
    summary.push(')');
    Some(summary)
}

fn clause_label_hover_summary(
    resolved: &fol_resolver::ResolvedProgram,
    typed: &fol_typecheck::TypedProgram,
    symbol: &fol_resolver::ResolvedSymbol,
) -> Option<String> {
    let origin = symbol.origin.as_ref()?;
    let mut best: Option<(usize, fol_resolver::SymbolId, &str)> = None;
    for (log_sym_id, log_sig) in typed.log_signatures() {
        let Some(log_sym) = resolved.symbol(log_sym_id) else {
            continue;
        };
        let Some(log_origin) = log_sym.origin.as_ref() else {
            continue;
        };
        if log_origin.file == origin.file && log_origin.line <= origin.line {
            let replace = best.is_none_or(|(best_line, _, _)| log_origin.line >= best_line);
            if replace {
                best = Some((log_origin.line, log_sym_id, log_sig.name.as_str()));
            }
        }
    }
    let (_, log_sym_id, head_name) = best?;
    let stratum = typed
        .logic()
        .and_then(|logic| {
            let rel = logic.relation_of(log_sym_id)?;
            Some(logic.checked().stratum(rel))
        })
        .unwrap_or(0);
    Some(format!(" (clause of log `{head_name}`, stratum {stratum})"))
}

fn pointer_type_info(
    program: &fol_typecheck::TypedProgram,
    mut type_id: fol_typecheck::CheckedTypeId,
) -> Option<(fol_typecheck::CheckedTypeId, bool, bool, bool)> {
    let mut borrowed = false;
    loop {
        match program.type_table().get(type_id)? {
            fol_typecheck::CheckedType::Owned { inner } => type_id = *inner,
            fol_typecheck::CheckedType::Borrowed { inner, .. } => {
                borrowed = true;
                type_id = *inner;
            }
            fol_typecheck::CheckedType::Pointer {
                target,
                shared,
                weak,
                ..
            } => {
                return Some((*target, *shared, *weak, borrowed));
            }
            _ => return None,
        }
    }
}

/// Resolve a checked type id to the declaring symbol of the named type it
/// denotes, unwrapping optional/error/container shells (`opt Foo`, `vec[Foo]`, `map[K, Foo]`).
fn declared_type_symbol(
    table: &fol_typecheck::TypeTable,
    type_id: fol_typecheck::CheckedTypeId,
) -> Option<fol_resolver::SymbolId> {
    use fol_typecheck::{CheckedType, DeclaredTypeKind};
    match table.get(type_id)? {
        CheckedType::Declared {
            symbol,
            kind: DeclaredTypeKind::Type | DeclaredTypeKind::Alias,
            ..
        } => Some(*symbol),
        CheckedType::Optional { inner } => declared_type_symbol(table, *inner),
        CheckedType::Owned { inner } | CheckedType::Borrowed { inner, .. } => {
            declared_type_symbol(table, *inner)
        }
        CheckedType::Pointer { target, .. } => declared_type_symbol(table, *target),
        CheckedType::Error { inner } => inner.and_then(|inner| declared_type_symbol(table, inner)),
        CheckedType::Vector { element_type }
        | CheckedType::Sequence { element_type }
        | CheckedType::Array { element_type, .. }
        | CheckedType::Channel { element_type }
        | CheckedType::ChannelSender { element_type } => declared_type_symbol(table, *element_type),
        CheckedType::Map {
            key_type,
            value_type,
        } => declared_type_symbol(table, *value_type)
            .or_else(|| declared_type_symbol(table, *key_type)),
        CheckedType::Set { member_types } => member_types
            .iter()
            .find_map(|member| declared_type_symbol(table, *member)),
        CheckedType::Eventual { value_type, .. } => declared_type_symbol(table, *value_type),
        _ => None,
    }
}

/// Scan matched `{ .. }` brace pairs, returning each pair's open and close
/// positions. Compiler-recognized comments and quoted forms are excluded by
/// the shared source scanner. Used for folding and syntax-aware selection.
fn scan_brace_blocks(text: &str) -> Vec<(LspPosition, LspPosition)> {
    let mut blocks = Vec::new();
    let mut stack: Vec<LspPosition> = Vec::new();
    for event in crate::source_scan::brace_events(text) {
        match event.kind {
            crate::source_scan::BraceKind::Open => stack.push(event.position),
            crate::source_scan::BraceKind::Close => {
                if let Some(open) = stack.pop() {
                    blocks.push((open, event.position));
                }
            }
        }
    }
    blocks
}

fn document_full_range(text: &str) -> LspRange {
    let mut line_count = 0u32;
    let mut last_line = "";
    for line in text.split('\n') {
        line_count += 1;
        last_line = line.strip_suffix('\r').unwrap_or(line);
    }
    LspRange {
        start: LspPosition {
            line: 0,
            character: 0,
        },
        end: LspPosition {
            line: line_count.saturating_sub(1),
            character: last_line.chars().count() as u32,
        },
    }
}

fn range_contains_position(range: &LspRange, position: LspPosition) -> bool {
    let after_start =
        (position.line, position.character) >= (range.start.line, range.start.character);
    let before_end = (position.line, position.character) <= (range.end.line, range.end.character);
    after_start && before_end
}

/// The identifier word range surrounding `position`, if the cursor is on one.
fn word_range_at(text: &str, position: LspPosition) -> Option<LspRange> {
    let line = text
        .split('\n')
        .nth(position.line as usize)
        .map(|line| line.strip_suffix('\r').unwrap_or(line))?;
    let chars: Vec<char> = line.chars().collect();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let cursor = (position.character as usize).min(chars.len());
    let mut start = cursor;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && is_word(chars[end]) {
        end += 1;
    }
    if start == end {
        return None;
    }
    Some(LspRange {
        start: LspPosition {
            line: position.line,
            character: start as u32,
        },
        end: LspPosition {
            line: position.line,
            character: end as u32,
        },
    })
}

/// Build a selection-range chain from ranges ordered innermost -> outermost,
/// enforcing strict containment (`parent.start <= child.start && child.end <= parent.end`).
fn build_selection_chain(ranges: &[LspRange]) -> LspSelectionRange {
    let mut nested: Vec<LspRange> = Vec::new();
    for &candidate in ranges {
        if let Some(&prev) = nested.last() {
            if prev == candidate {
                continue;
            }
            if !range_contains(&candidate, &prev) {
                continue;
            }
        }
        nested.push(candidate);
    }
    let mut chain: Option<LspSelectionRange> = None;
    for range in nested.into_iter().rev() {
        chain = Some(LspSelectionRange {
            range,
            parent: chain.map(Box::new),
        });
    }
    chain.unwrap_or(LspSelectionRange {
        range: ranges.first().copied().unwrap_or(LspRange {
            start: LspPosition {
                line: 0,
                character: 0,
            },
            end: LspPosition {
                line: 0,
                character: 0,
            },
        }),
        parent: None,
    })
}

fn offset_for_origin(text: &str, origin: &fol_parser::ast::SyntaxOrigin) -> Option<usize> {
    offset_for_position(
        text,
        LspPosition {
            line: origin.line.saturating_sub(1) as u32,
            character: origin.column.saturating_sub(1) as u32,
        },
    )
}

fn offset_for_position(text: &str, position: LspPosition) -> Option<usize> {
    crate::positions::scalar_position_to_offset(text, position)
}

fn find_call_open_paren(text: &str, callee_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut cursor = callee_end;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'(' => return Some(cursor),
            b' ' | b'\t' | b'\r' | b'\n' => cursor += 1,
            b':' if bytes.get(cursor + 1) == Some(&b':') => {
                cursor += 2;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if bytes.get(cursor) == Some(&b'[') {
                    let mut depth = 0usize;
                    while cursor < bytes.len() {
                        match bytes[cursor] {
                            b'[' => depth += 1,
                            b']' => {
                                depth = depth.saturating_sub(1);
                                cursor += 1;
                                if depth == 0 {
                                    break;
                                }
                                continue;
                            }
                            _ => {}
                        }
                        cursor += 1;
                    }
                } else {
                    while cursor < bytes.len()
                        && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
                    {
                        cursor += 1;
                    }
                }
            }
            _ => return None,
        }
    }
    None
}

fn find_matching_paren(text: &str, open_paren: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = open_paren;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            b'"' => {
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' => index += 2,
                        b'"' => break,
                        _ => index += 1,
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn active_parameter_index(text: &str, open_paren: usize, cursor_offset: usize) -> usize {
    if cursor_offset <= open_paren + 1 {
        return 0;
    }
    let bytes = text.as_bytes();
    let limit = cursor_offset.min(bytes.len());
    let mut depth = 0usize;
    let mut index = open_paren + 1;
    let mut parameter = 0usize;
    while index < limit {
        match bytes[index] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
            }
            b',' if depth == 0 => parameter += 1,
            b'"' => {
                index += 1;
                while index < limit {
                    match bytes[index] {
                        b'\\' => index += 2,
                        b'"' => break,
                        _ => index += 1,
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    parameter
}

fn render_signature_label(
    name: &str,
    parameters: &[String],
    return_type: Option<String>,
    error_type: Option<String>,
) -> String {
    let params = parameters.join(", ");
    match (return_type, error_type) {
        (Some(returns), Some(errors)) => format!("{name}({params}): {returns} / {errors}"),
        (Some(returns), None) => format!("{name}({params}): {returns}"),
        (None, Some(errors)) => format!("{name}({params}) / {errors}"),
        (None, None) => format!("{name}({params})"),
    }
}

fn ranges_overlap(left: LspRange, right: LspRange) -> bool {
    range_start(left) <= range_end(right) && range_start(right) <= range_end(left)
}

fn range_start(range: LspRange) -> (u32, u32) {
    (range.start.line, range.start.character)
}

fn range_end(range: LspRange) -> (u32, u32) {
    (range.end.line, range.end.character)
}

fn semantic_token_type_for_symbol_kind(kind: fol_resolver::SymbolKind) -> Option<u32> {
    match kind {
        fol_resolver::SymbolKind::ImportAlias => Some(0),
        fol_resolver::SymbolKind::Type | fol_resolver::SymbolKind::Alias => Some(1),
        fol_resolver::SymbolKind::Routine | fol_resolver::SymbolKind::Theorem => Some(2),
        fol_resolver::SymbolKind::Parameter => Some(3),
        fol_resolver::SymbolKind::GenericParameter => Some(7),
        fol_resolver::SymbolKind::ValueBinding
        | fol_resolver::SymbolKind::LabelBinding
        | fol_resolver::SymbolKind::DestructureBinding
        | fol_resolver::SymbolKind::Capture
        | fol_resolver::SymbolKind::LoopBinder
        | fol_resolver::SymbolKind::RollingBinder
        | fol_resolver::SymbolKind::Definition => Some(4),
        fol_resolver::SymbolKind::Standard => Some(6),
        fol_resolver::SymbolKind::ClauseLabel => Some(8),
        fol_resolver::SymbolKind::Segment => None,
    }
}

fn semantic_token_modifiers_for_symbol(
    program: &fol_resolver::ResolvedProgram,
    typed: Option<&fol_typecheck::TypedProgram>,
    symbol: &fol_resolver::ResolvedSymbol,
) -> u32 {
    let mut bits = 0_u32;
    if symbol.kind == fol_resolver::SymbolKind::Theorem {
        bits |= MOD_ERASED;
    }
    if program.foreign_routine(symbol.id).is_some()
        || program.foreign_handle(symbol.id).is_some()
        || program.foreign_record(symbol.id).is_some()
        || program.foreign_constant(symbol.id).is_some()
    {
        bits |= MOD_FOREIGN;
    }
    if let Some(typed) = typed {
        if let Some(tsym) = typed.typed_symbol(symbol.id) {
            if tsym.is_mutable {
                bits |= MOD_MUTABLE;
            }
            if let Some(ty_id) = tsym.declared_type {
                if matches!(
                    typed.type_table().get(ty_id),
                    Some(fol_typecheck::CheckedType::Borrowed { .. })
                ) {
                    bits |= MOD_BORROWED;
                }
            }
        }
    } else if symbol.is_mutable {
        bits |= MOD_MUTABLE;
    }
    bits
}

fn document_symbol_key(symbol: &LspDocumentSymbol) -> (String, u8, u32, u32) {
    (
        symbol.name.clone(),
        symbol.kind,
        symbol.selection_range.start.line,
        symbol.selection_range.start.character,
    )
}

fn syntax_document_symbols(
    program: &fol_resolver::ResolvedProgram,
    source_unit: &fol_parser::ast::ParsedSourceUnit,
) -> Vec<LspDocumentSymbol> {
    let mut symbols = Vec::new();
    for item in &source_unit.items {
        collect_syntax_document_symbols(program, &item.node, &mut symbols);
    }
    symbols
}

fn collect_syntax_document_symbols(
    program: &fol_resolver::ResolvedProgram,
    node: &AstNode,
    symbols: &mut Vec<LspDocumentSymbol>,
) {
    if let Some(symbol) = syntax_document_symbol_for_node(program, node) {
        symbols.push(symbol);
    }

    for child in node.children() {
        collect_syntax_document_symbols(program, child, symbols);
    }
}

fn syntax_document_symbol_for_node(
    program: &fol_resolver::ResolvedProgram,
    node: &AstNode,
) -> Option<LspDocumentSymbol> {
    let (name, kind, syntax_id) = match node {
        AstNode::FunDecl {
            name, syntax_id, ..
        }
        | AstNode::ProDecl {
            name, syntax_id, ..
        }
        | AstNode::AsmDecl {
            name, syntax_id, ..
        }
        | AstNode::LogDecl {
            name, syntax_id, ..
        }
        | AstNode::ThmDecl {
            name, syntax_id, ..
        } => (name.clone(), 12, (*syntax_id)?),
        _ => return None,
    };
    let selection_origin = program.syntax_index().origin(syntax_id)?.clone();
    let selection_range = location_to_range(&fol_diagnostics::DiagnosticLocation {
        file: selection_origin.file.as_deref().map(str::to_string),
        line: selection_origin.line,
        column: selection_origin.column,
        length: Some(selection_origin.length),
    });
    Some(LspDocumentSymbol {
        name,
        kind,
        range: expanded_node_range(program, node, &selection_origin),
        selection_range,
        children: Vec::new(),
    })
}

fn expanded_node_range(
    program: &fol_resolver::ResolvedProgram,
    node: &AstNode,
    origin: &fol_parser::ast::SyntaxOrigin,
) -> LspRange {
    let mut range = location_to_range(&fol_diagnostics::DiagnosticLocation {
        file: origin.file.as_deref().map(str::to_string),
        line: origin.line,
        column: origin.column,
        length: Some(origin.length),
    });
    for child in node.children() {
        let child_range = max_range_for_node(program, child);
        if range_end(child_range) > range_end(range) {
            range.end = child_range.end;
        }
    }
    range
}

fn max_range_for_node(program: &fol_resolver::ResolvedProgram, node: &AstNode) -> LspRange {
    let mut best = node
        .syntax_id()
        .and_then(|syntax_id| program.syntax_index().origin(syntax_id))
        .map(|origin| {
            location_to_range(&fol_diagnostics::DiagnosticLocation {
                file: origin.file.as_deref().map(str::to_string),
                line: origin.line,
                column: origin.column,
                length: Some(origin.length),
            })
        })
        .unwrap_or(LspRange {
            start: LspPosition {
                line: 0,
                character: 0,
            },
            end: LspPosition {
                line: 0,
                character: 0,
            },
        });
    for child in node.children() {
        let child_range = max_range_for_node(program, child);
        if range_end(child_range) > range_end(best) {
            best.end = child_range.end;
        }
    }
    best
}

fn nest_document_symbols(symbols: Vec<LspDocumentSymbol>) -> Vec<LspDocumentSymbol> {
    fn insert(into: &mut Vec<LspDocumentSymbol>, symbol: LspDocumentSymbol) {
        if let Some(parent) = into
            .iter_mut()
            .rev()
            .find(|candidate| range_contains(&candidate.range, &symbol.range))
        {
            insert(&mut parent.children, symbol);
        } else {
            into.push(symbol);
        }
    }

    let mut nested = Vec::new();
    for symbol in symbols {
        insert(&mut nested, symbol);
    }
    nested
}

fn range_contains(parent: &LspRange, child: &LspRange) -> bool {
    let parent_start = (parent.start.line, parent.start.character);
    let parent_end = (parent.end.line, parent.end.character);
    let child_start = (child.start.line, child.start.character);
    let child_end = (child.end.line, child.end.character);

    parent_start <= child_start
        && child_end <= parent_end
        && (parent_start != child_start || parent_end != child_end)
}
