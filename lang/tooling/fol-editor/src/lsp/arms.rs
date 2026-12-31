//! "Fill missing `when` arms": what a `when` lacks according to the type of
//! what it tests. An edit is only offered after the compiler accepted it.

use std::collections::BTreeMap;

use fol_types::canonical_identifier_key as key_of;

use super::analysis::analyze_document_semantics_with_options;
use super::semantic::{declared_symbol_of_type, peel_ownership_type, SemanticSnapshot};
use super::types::{LspCodeAction, LspWorkspaceEdit};
use super::EditorLspServer;
use crate::{EditorDocument, EditorResult, LspPosition, LspRange, LspTextEdit};

/// A `when (value) { arms }` in the text, as byte offsets.
struct When<'a> {
    keyword: usize,
    value: &'a str,
    open: usize,
    close: usize,
    arms: Vec<Arm<'a>>,
}

/// One arm: `is` and `Color::Red` of `is (Color::Red) { ... }`, or `*`.
struct Arm<'a> {
    keyword: &'a str,
    pattern: &'a str,
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The offset of the bracket that closes the one at `open`.
fn closing(masked: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in masked[open..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open + at);
                }
            }
            _ => {}
        }
    }
    None
}

fn skip_spaces(masked: &str, at: usize) -> usize {
    at + masked[at..].len() - masked[at..].trim_start().len()
}

/// The innermost `when` whose head is on the line of `at`, or that has `at`
/// between its arms.
fn when_around<'a>(text: &'a str, masked: &'a str, at: usize) -> Option<When<'a>> {
    let line_of = |offset: usize| text[..offset].matches('\n').count();
    let mut best: Option<When<'a>> = None;
    for (keyword, _) in masked.match_indices("when") {
        let is_word = !masked[..keyword].ends_with(is_name_char)
            && !masked[keyword + 4..].starts_with(is_name_char);
        let left = skip_spaces(masked, keyword + 4);
        if !is_word || !masked[left..].starts_with('(') {
            continue;
        }
        let Some(right) = closing(masked, left) else {
            continue;
        };
        let open = skip_spaces(masked, right + 1);
        if !masked[open..].starts_with('{') {
            continue;
        }
        let Some(close) = closing(masked, open) else {
            continue;
        };
        let (arms, is_between) = arms_of(text, masked, open, close, at);
        let is_here = line_of(keyword) == line_of(at) || is_between;
        if is_here && best.as_ref().is_none_or(|best| best.open < open) {
            best = Some(When {
                keyword,
                value: text[left + 1..right].trim(),
                open,
                close,
                arms,
            });
        }
    }
    best
}

/// The arms between the braces, and whether `at` is outside their bodies.
fn arms_of<'a>(
    text: &'a str,
    masked: &str,
    open: usize,
    close: usize,
    at: usize,
) -> (Vec<Arm<'a>>, bool) {
    let mut arms = Vec::new();
    let mut is_between = open < at && at <= close;
    let mut next = skip_spaces(masked, open + 1);
    while next < close {
        let rest = &masked[next..close];
        let length = rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
        let mut after = next + length.max(1);
        let mut pattern = "";
        if masked[skip_spaces(masked, after)..].starts_with('(') {
            let left = skip_spaces(masked, after);
            let Some(right) = closing(masked, left) else {
                break;
            };
            pattern = text[left + 1..right].trim();
            after = right + 1;
        }
        if length > 0 || rest.starts_with('*') {
            let keyword = &text[next..next + length.max(1)];
            arms.push(Arm { keyword, pattern });
        }
        let body = skip_spaces(masked, after);
        if masked[body..].starts_with('{') {
            let Some(end) = closing(masked, body) else {
                break;
            };
            is_between &= !(body < at && at <= end);
            after = end + 1;
        }
        next = skip_spaces(masked, after);
    }
    (arms, is_between)
}

impl When<'_> {
    fn has(&self, keyword: &str) -> bool {
        self.arms.iter().any(|arm| arm.keyword == keyword)
    }

    /// The heads of the arms that `snapshot` finds missing. There can be
    /// several spellings, the likeliest first.
    fn missing(
        &self,
        snapshot: &SemanticSnapshot,
        scope: fol_resolver::ScopeId,
    ) -> Vec<Vec<String>> {
        let rest = || vec![vec!["*".to_string()]];
        if self.has("*") {
            return Vec::new();
        }
        let Some((typed, ty)) = snapshot.receiver_type(self.value, scope) else {
            return Vec::new();
        };
        match typed.type_table().get(peel_ownership_type(typed, ty)) {
            Some(fol_typecheck::CheckedType::Entry { .. }) => {
                self.missing_variants(snapshot, typed, ty)
            }
            Some(
                fol_typecheck::CheckedType::Optional { .. }
                | fol_typecheck::CheckedType::Error { inner: Some(_) },
            ) => {
                let mut heads = Vec::new();
                if !self.has("on") {
                    heads.push("on (value)".to_string());
                }
                heads.push("*".to_string());
                vec![heads]
            }
            Some(fol_typecheck::CheckedType::Builtin(fol_typecheck::BuiltinType::Bool)) => {
                let is_literal = |arm: &Arm| matches!(arm.pattern, "true" | "false");
                let all_literal = self.arms.iter().all(|a| a.keyword == "is" && is_literal(a));
                if !all_literal {
                    return rest();
                }
                let values = ["true", "false"].into_iter();
                let missing = values.filter(|v| !self.arms.iter().any(|a| a.pattern == *v));
                let heads: Vec<String> = missing.map(|v| format!("is ({v})")).collect();
                match heads.is_empty() {
                    true => Vec::new(),
                    false => vec![heads],
                }
            }
            Some(_) => rest(),
            None => Vec::new(),
        }
    }

    fn missing_variants(
        &self,
        snapshot: &SemanticSnapshot,
        typed: &fol_typecheck::TypedProgram,
        ty: fol_typecheck::CheckedTypeId,
    ) -> Vec<Vec<String>> {
        let layout = typed
            .entry_layout(ty)
            .or_else(|| typed.declared_entry_layout(declared_symbol_of_type(typed, ty)?));
        let Some(layout) = layout else {
            return Vec::new();
        };
        let covered = |name: &str| {
            self.arms.iter().any(|arm| {
                let path = arm.pattern.split('(').next().unwrap_or("").trim();
                let last = path.rsplit("::").next().unwrap_or("").trim();
                path.contains("::") && key_of(last) == key_of(name)
            })
        };
        let missing: Vec<_> = layout.iter().filter(|v| !covered(&v.name)).collect();
        if missing.is_empty() {
            return Vec::new();
        }
        // Another arm shows how the type is called here.
        let used = self.arms.iter().find_map(|arm| {
            let path = arm.pattern.split('(').next()?.trim();
            Some(path.rsplit_once("::")?.0.trim().to_string())
        });
        let names = match used {
            Some(name) => vec![name],
            None => snapshot.names_of_type(typed, ty),
        };
        let heads = |name: &String| {
            let head = |variant: &&fol_typecheck::EntryVariantLayout| {
                let takes = variant.payload.is_some() && variant.default.is_none();
                let binding = if takes { "(value)" } else { "" };
                format!("is ({name}::{}{binding})", variant.name)
            };
            missing.iter().map(head).collect()
        };
        names.iter().map(heads).collect()
    }

    /// The edit that adds `heads`, each with `body`, before the closing brace.
    fn edit(&self, text: &str, heads: &[String], body: &str) -> (usize, usize, String) {
        let line = text[..self.keyword].rfind('\n').map_or(0, |at| at + 1);
        let indent = &text[line..self.keyword];
        let indent = &indent[..indent.len() - indent.trim_start().len()];
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let inner = &text[self.open + 1..self.close];
        let start = self.open + 1 + inner.trim_end().len();
        // A comment that runs to the end of its line keeps that line.
        let mut added = String::new();
        for head in heads {
            added.push_str(&format!("{newline}{indent}    {head} {body}"));
        }
        added.push_str(newline);
        added.push_str(indent);
        (start, self.close, added)
    }
}

impl EditorLspServer {
    /// The action that completes the `when` at the start of `range`, checked
    /// by the compiler. A `when` that lacks an arm is always an error.
    pub(super) fn when_arms_code_action(
        &mut self,
        document: &EditorDocument,
        snapshot: &SemanticSnapshot,
        range: LspRange,
    ) -> EditorResult<Option<LspCodeAction>> {
        if !snapshot.has_type_errors {
            return Ok(None);
        }
        let text = document.text.as_str();
        let masked = crate::source_scan::mask_non_code(text);
        let at = super::completion_helpers::position_to_offset(text, range.start);
        let when = at.and_then(|at| when_around(text, &masked, at));
        let Some(when) = when else {
            return Ok(None);
        };
        let place = position_at(text, when.keyword);
        let Some((_, scope)) = snapshot.scope_at_position(place) else {
            return Ok(None);
        };
        for heads in when.missing(snapshot, scope) {
            for body in ["{ }", "{ panic \"todo\"; }"] {
                let (start, end, added) = when.edit(text, &heads, body);
                let candidate = format!("{}{added}{}", &text[..start], &text[end..]);
                if !self.compiles_better(document, snapshot, candidate)? {
                    continue;
                }
                let edit = LspTextEdit {
                    range: LspRange {
                        start: position_at(text, start),
                        end: position_at(text, end),
                    },
                    new_text: added,
                };
                let uri = document.uri.as_str().to_string();
                return Ok(Some(LspCodeAction {
                    title: "Fill missing `when` arms".to_string(),
                    kind: "refactor.rewrite".to_string(),
                    diagnostics: Vec::new(),
                    is_preferred: None,
                    edit: LspWorkspaceEdit {
                        changes: BTreeMap::from([(uri, vec![edit])]),
                    },
                }));
            }
        }
        Ok(None)
    }

    /// Whether `candidate` in place of the document has fewer errors than
    /// `snapshot` found, and can be compiled to the end once it has none.
    fn compiles_better(
        &mut self,
        document: &EditorDocument,
        snapshot: &SemanticSnapshot,
        candidate: String,
    ) -> EditorResult<bool> {
        let candidate = EditorDocument::new(document.uri.clone(), 0, candidate)?;
        let mapping = self.document_mapping(document, &document.uri)?;
        let opened = self.session.documents.iter().map(|(_, opened)| opened);
        let opened: Vec<_> = opened.filter(|o| o.path != document.path).collect();
        let documents = opened.into_iter().chain([&candidate]);
        let found = analyze_document_semantics_with_options(&candidate, &mapping, documents, true)?;
        let (before, after) = (error_count(snapshot), error_count(&found));
        if after >= before || found.typed_workspace.is_none() {
            return Ok(false);
        }
        let typed = found.typed_workspace.filter(|_| after == 0);
        Ok(typed.is_none_or(|typed| {
            fol_lower::Lowerer::new()
                .lower_typed_workspace(typed)
                .is_ok()
        }))
    }
}

fn error_count(snapshot: &SemanticSnapshot) -> usize {
    let found = snapshot.compiler_diagnostics.iter();
    found
        .filter(|found| found.severity == fol_diagnostics::Severity::Error)
        .count()
}

fn position_at(text: &str, offset: usize) -> LspPosition {
    let line = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    LspPosition {
        line: text[..line].matches('\n').count() as u32,
        character: text[line..offset].chars().count() as u32,
    }
}
