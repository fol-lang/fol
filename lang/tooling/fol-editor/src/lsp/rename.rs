use std::collections::BTreeMap;

use fol_parser::ast::{SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ResolvedProgram, SymbolId};

use super::{analysis::analyze_document_semantics, semantic::SemanticSnapshot, EditorLspServer};
use crate::{
    EditorDocument, EditorDocumentUri, EditorError, EditorErrorKind, EditorResult, LspWorkspaceEdit,
};

#[derive(Debug)]
struct ColumnShift {
    start: usize,
    end: usize,
    delta_after: i64,
}

struct Rewrite {
    path: String,
    text: String,
    shifts: BTreeMap<usize, Vec<ColumnShift>>,
}

fn refused(reason: impl std::fmt::Display) -> EditorError {
    EditorError::new(
        EditorErrorKind::InvalidInput,
        format!("rename refused: {reason}"),
    )
}

impl Rewrite {
    fn new(
        snapshot: &SemanticSnapshot,
        text: &str,
        edit: &LspWorkspaceEdit,
        old_key: &str,
    ) -> EditorResult<Self> {
        let uri = EditorDocumentUri::from_file_path(snapshot.source_document_path.clone())?;
        let edits = edit
            .changes
            .get(uri.as_str())
            .filter(|edits| !edits.is_empty());
        let Some(edits) = edits.filter(|_| edit.changes.len() == 1) else {
            return Err(refused("only edits to the current file are supported"));
        };

        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect::<Vec<_>>();
        let mut rewrite = Self {
            path: snapshot.source_document_path.to_string_lossy().into_owned(),
            text: String::with_capacity(text.len()),
            shifts: BTreeMap::new(),
        };
        let mut cursor = 0;
        let mut last_line = None;
        let mut columns = Vec::new();
        for edit in edits {
            let line = edit.range.start.line as usize;
            let start = edit.range.start.character as usize;
            let end = edit.range.end.character as usize;
            if edit.range.start.line != edit.range.end.line
                || start >= end
                || edit.new_text.contains('\n')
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
            if from < cursor || fol_types::canonical_identifier_key(&text[from..until]) != old_key {
                return Err(refused(
                    "identifier spans overlap or do not match the original name",
                ));
            }
            rewrite.text.push_str(&text[cursor..from]);
            rewrite.text.push_str(&edit.new_text);
            cursor = until;

            let shifts = rewrite.shifts.entry(line).or_default();
            let delta = edit.new_text.chars().count() as i64 - (end - start) as i64;
            let delta_after = shifts.last().map_or(0, |previous| previous.delta_after) + delta;
            shifts.push(ColumnShift {
                start,
                end,
                delta_after,
            });
        }
        rewrite.text.push_str(&text[cursor..]);
        Ok(rewrite)
    }

    fn column(&self, file: &str, line: usize, column: usize) -> EditorResult<usize> {
        let Some(shifts) = (file == self.path)
            .then(|| self.shifts.get(&line))
            .flatten()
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
    let mut rewrite = Rewrite::new(snapshot, &document.text, edit, old_key)?;
    if rewrite.text == document.text {
        return Ok(());
    }
    let mut candidate = document.clone();
    candidate.text = std::mem::take(&mut rewrite.text);
    let mapping = server.document_mapping(document, &document.uri)?;
    let checked = analyze_document_semantics(
        &candidate,
        &mapping,
        server.session.documents.iter().map(|(_, opened)| opened),
    )?;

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
