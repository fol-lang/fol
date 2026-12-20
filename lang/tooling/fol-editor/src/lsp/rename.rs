use std::collections::BTreeMap;

use fol_parser::ast::{SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ResolvedProgram, SymbolId};

use super::{
    analysis::analyze_document_semantics_with_options, semantic::SemanticSnapshot, EditorLspServer,
};
use crate::{
    EditorDocument, EditorDocumentUri, EditorError, EditorErrorKind, EditorResult, LspWorkspaceEdit,
};

#[derive(Debug)]
struct ColumnShift {
    start: usize,
    end: usize,
    delta_after: i64,
}

struct FileRewrite {
    shifts: BTreeMap<usize, Vec<ColumnShift>>,
}

struct Rewrite {
    files: BTreeMap<String, FileRewrite>,
    candidates: BTreeMap<EditorDocumentUri, EditorDocument>,
}

fn refused(reason: impl std::fmt::Display) -> EditorError {
    EditorError::new(
        EditorErrorKind::InvalidInput,
        format!("rename refused: {reason}"),
    )
}

impl Rewrite {
    fn new(server: &EditorLspServer, edit: &LspWorkspaceEdit, old_key: &str) -> EditorResult<Self> {
        if edit.changes.is_empty() {
            return Err(refused("no edits to validate"));
        }

        let mut files = BTreeMap::new();
        let mut candidates = BTreeMap::new();

        for (uri_str, edits) in &edit.changes {
            if edits.is_empty() {
                continue;
            }
            let uri = EditorDocumentUri::parse(uri_str)?;
            let path = uri.to_file_path()?;
            let path_key = path.to_string_lossy().into_owned();
            let base_doc = if let Some(opened) = server.session.documents.get(&uri) {
                opened.clone()
            } else {
                let disk_text = std::fs::read_to_string(&path)
                    .map_err(|e| refused(format!("could not read '{}': {e}", path.display())))?;
                EditorDocument::new(uri.clone(), 0, disk_text)?
            };
            let text = base_doc.text.as_str();
            let line_starts = std::iter::once(0)
                .chain(text.match_indices('\n').map(|(index, _)| index + 1))
                .collect::<Vec<_>>();
            let mut rewritten = String::with_capacity(text.len());
            let mut shifts: BTreeMap<usize, Vec<ColumnShift>> = BTreeMap::new();
            let mut cursor = 0;
            let mut last_line = None;
            let mut columns = Vec::new();
            for item in edits {
                let line = item.range.start.line as usize;
                let start = item.range.start.character as usize;
                let end = item.range.end.character as usize;
                if item.range.start.line != item.range.end.line
                    || start >= end
                    || item.new_text.contains('\n')
                {
                    return Err(refused("the server produced an invalid identifier span"));
                }
                if last_line != Some(line) {
                    let base = *line_starts
                        .get(line)
                        .ok_or_else(|| refused("edit line is outside the document"))?;
                    let limit = line_starts
                        .get(line + 1)
                        .map_or(text.len(), |next| next - 1);
                    columns.clear();
                    columns.extend(
                        text[base..limit]
                            .char_indices()
                            .map(|(index, _)| base + index),
                    );
                    columns.push(limit);
                    last_line = Some(line);
                }
                let (Some(&from), Some(&until)) = (columns.get(start), columns.get(end)) else {
                    return Err(refused("edit column is outside the document"));
                };
                if from < cursor
                    || fol_types::canonical_identifier_key(&text[from..until]) != old_key
                {
                    return Err(refused(
                        "identifier spans overlap or do not match the original name",
                    ));
                }
                rewritten.push_str(&text[cursor..from]);
                rewritten.push_str(&item.new_text);
                cursor = until;

                let line_shifts = shifts.entry(line).or_default();
                let delta = item.new_text.chars().count() as i64 - (end - start) as i64;
                let delta_after = line_shifts
                    .last()
                    .map_or(0, |previous| previous.delta_after)
                    + delta;
                line_shifts.push(ColumnShift {
                    start,
                    end,
                    delta_after,
                });
            }
            rewritten.push_str(&text[cursor..]);
            let mut candidate = base_doc;
            candidate.text = rewritten;
            candidates.insert(uri, candidate);
            files.insert(path_key, FileRewrite { shifts });
        }

        if files.is_empty() {
            return Err(refused("no edits to validate"));
        }

        Ok(Self { files, candidates })
    }

    fn column(&self, file: &str, line: usize, column: usize) -> EditorResult<usize> {
        let Some(shifts) = self
            .files
            .get(file)
            .and_then(|entry| entry.shifts.get(&line))
        else {
            return Ok(column);
        };
        let consumed = shifts.partition_point(|shift| shift.end <= column);
        if shifts
            .get(consumed)
            .is_some_and(|shift| shift.start < column)
        {
            return Err(refused(
                "a semantic anchor lies inside an edited identifier",
            ));
        }
        let delta = consumed
            .checked_sub(1)
            .map_or(0, |index| shifts[index].delta_after);
        usize::try_from(column as i64 + delta).map_err(|_| refused("invalid transformed column"))
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    file: Option<String>,
    line: usize,
    column: usize,
}

struct View<'a> {
    snapshot: &'a SemanticSnapshot,
    rewrite: Option<&'a Rewrite>,
}

#[derive(Debug, PartialEq, Eq)]
enum Declaration {
    Source(u8, Site),
    Synthetic(u8, Option<String>, usize, String),
}

type Use = (Option<Site>, u8, Option<Declaration>);
type DiagnosticSite = (u8, String, Option<Site>, String);

impl View<'_> {
    fn site(&self, file: Option<&str>, line: usize, column: usize) -> EditorResult<Site> {
        let file = file.map(|file| self.snapshot.map_analyzed_file_to_source(file));
        let (line, mut column) = (line.saturating_sub(1), column.saturating_sub(1));
        if let (Some(file), Some(rewrite)) = (&file, self.rewrite) {
            column = rewrite.column(file, line, column)?;
        }
        Ok(Site { file, line, column })
    }

    fn origin(&self, origin: &SyntaxOrigin) -> EditorResult<Site> {
        self.site(origin.file.as_deref(), origin.line, origin.column)
    }

    fn syntax(
        &self,
        program: &ResolvedProgram,
        anchor: Option<SyntaxNodeId>,
    ) -> EditorResult<Option<Site>> {
        anchor
            .and_then(|id| program.syntax_index().origin(id))
            .map(|origin| self.origin(origin))
            .transpose()
    }

    fn declaration(
        &self,
        program: &ResolvedProgram,
        target: SymbolId,
    ) -> EditorResult<Declaration> {
        let symbol = program
            .symbol(target)
            .ok_or_else(|| refused("missing resolved declaration"))?;
        let kind = symbol.kind as u8;
        if let Some(origin) = symbol
            .origin
            .as_ref()
            .filter(|origin| origin.file.is_some())
        {
            return Ok(Declaration::Source(kind, self.origin(origin)?));
        }
        let unit = program
            .source_unit(symbol.source_unit)
            .map(|unit| self.snapshot.map_analyzed_file_to_source(&unit.path));
        Ok(Declaration::Synthetic(
            kind,
            unit,
            symbol.scope.0,
            symbol.duplicate_key.clone(),
        ))
    }

    fn bindings(&self, program: &ResolvedProgram) -> EditorResult<Vec<Use>> {
        let mut bindings = program
            .all_references()
            .map(|hit| {
                let site = self.syntax(program, hit.anchor())?;
                let declaration = hit
                    .resolved
                    .map(|id| self.declaration(program, id))
                    .transpose()?;
                Ok((site, hit.kind as u8, declaration))
            })
            .collect::<EditorResult<Vec<_>>>()?;
        bindings.sort_by(|left, right| (&left.0, left.1).cmp(&(&right.0, right.1)));
        Ok(bindings)
    }

    fn method_calls(
        &self,
        typed: &fol_typecheck::TypedProgram,
    ) -> EditorResult<Vec<(Option<Site>, Declaration)>> {
        let mut calls = typed
            .method_call_targets()
            .map(|(anchor, id)| {
                Ok((
                    self.syntax(typed.resolved(), Some(anchor))?,
                    self.declaration(typed.resolved(), id)?,
                ))
            })
            .collect::<EditorResult<Vec<_>>>()?;
        calls.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(calls)
    }

    fn diagnostics(&self) -> EditorResult<BTreeMap<DiagnosticSite, usize>> {
        let mut keys = BTreeMap::new();
        for diagnostic in &self.snapshot.compiler_diagnostics {
            let site = diagnostic
                .primary_location()
                .map(|loc| self.site(loc.file.as_deref(), loc.line, loc.column))
                .transpose()?;
            let message = diagnostic.message.replace(
                self.snapshot
                    .analyzed_analysis_root
                    .to_string_lossy()
                    .as_ref(),
                self.snapshot
                    .source_analysis_root
                    .to_string_lossy()
                    .as_ref(),
            );
            *keys
                .entry((
                    diagnostic.severity.clone() as u8,
                    diagnostic.code.to_string(),
                    site,
                    message,
                ))
                .or_insert(0) += 1;
        }
        Ok(keys)
    }
}

pub(super) fn validate(
    server: &mut EditorLspServer,
    document: &EditorDocument,
    snapshot: &SemanticSnapshot,
    edit: &LspWorkspaceEdit,
    old_key: &str,
) -> EditorResult<()> {
    let rewrite = Rewrite::new(server, edit, old_key)?;
    let any_changed = rewrite.candidates.iter().any(|(uri, cand)| {
        server
            .session
            .documents
            .get(uri)
            .map(|orig| orig.text != cand.text)
            .unwrap_or(true)
    });
    if !any_changed {
        return Ok(());
    }
    let candidate = rewrite
        .candidates
        .get(&document.uri)
        .cloned()
        .unwrap_or_else(|| document.clone());
    let mut overlay_docs: Vec<EditorDocument> = server
        .session
        .documents
        .iter()
        .filter(|(_, opened)| !rewrite.candidates.contains_key(&opened.uri))
        .map(|(_, opened)| opened.clone())
        .collect();
    overlay_docs.extend(rewrite.candidates.values().cloned());

    let mapping = server.document_mapping(document, &document.uri)?;
    let checked =
        analyze_document_semantics_with_options(&candidate, &mapping, overlay_docs.iter(), true)?;

    let before = View {
        snapshot,
        rewrite: Some(&rewrite),
    };
    let after = View {
        snapshot: &checked,
        rewrite: None,
    };
    let existing = before.diagnostics()?;
    for (diagnostic, count) in after.diagnostics()? {
        if existing.get(&diagnostic).copied().unwrap_or(0) < count {
            return Err(refused(format_args!("{}: {}", diagnostic.1, diagnostic.3)));
        }
    }

    let (old_package, old) = snapshot
        .current_resolved_package()
        .ok_or_else(|| refused("original package is unresolved"))?;
    let (new_package, new) = checked
        .current_resolved_package()
        .ok_or_else(|| refused("edited package is unresolved"))?;
    if before.bindings(old)? != after.bindings(new)? {
        return Err(refused("the edit would change a reference binding"));
    }
    let old_typed = snapshot
        .typed_workspace
        .as_ref()
        .and_then(|workspace| workspace.package(&old_package.identity));
    let new_typed = checked
        .typed_workspace
        .as_ref()
        .and_then(|workspace| workspace.package(&new_package.identity));
    match (old_typed, new_typed) {
        (Some(old), Some(new))
            if before.method_calls(&old.program)? == after.method_calls(&new.program)? => {}
        (None, None) => {}
        _ => return Err(refused("the edit would change typed call targets")),
    }
    Ok(())
}
