use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fol_parser::ast::{SyntaxNodeId, SyntaxOrigin};
use fol_resolver::{ResolvedProgram, SymbolId, SymbolKind};

use super::{
    analysis::analyze_document_semantics_with_options,
    collect_fol_files,
    names::{name_range, uri_of, Meaning, Site, Target},
    semantic::SemanticSnapshot,
    EditorLspServer, LspPrepareRenameResult,
};
use crate::workspace::overlay_source_path;
use crate::{
    EditorDocument, EditorDocumentUri, EditorError, EditorErrorKind, EditorResult,
    EditorWorkspaceMapping, LspPosition, LspRange, LspTextEdit, LspWorkspaceEdit,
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
struct Place {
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
    Source(u8, Place),
    Synthetic(u8, Option<String>, usize, String),
}

type Use = (Option<Place>, u8, Option<Declaration>);
type DiagnosticSite = (u8, String, Option<Place>);

impl View<'_> {
    fn site(&self, file: Option<&str>, line: usize, column: usize) -> EditorResult<Place> {
        let file = file.map(|file| self.snapshot.map_analyzed_file_to_source(file));
        let (line, mut column) = (line.saturating_sub(1), column.saturating_sub(1));
        if let (Some(file), Some(rewrite)) = (&file, self.rewrite) {
            column = rewrite.column(file, line, column)?;
        }
        Ok(Place { file, line, column })
    }

    fn origin(&self, origin: &SyntaxOrigin) -> EditorResult<Place> {
        self.site(origin.file.as_deref(), origin.line, origin.column)
    }

    fn syntax(
        &self,
        program: &ResolvedProgram,
        anchor: Option<SyntaxNodeId>,
    ) -> EditorResult<Option<Place>> {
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
    ) -> EditorResult<Vec<(Option<Place>, Declaration)>> {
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
            *keys
                .entry((
                    diagnostic.severity.clone() as u8,
                    diagnostic.code.to_string(),
                    site,
                ))
                .or_insert(0) += 1;
        }
        Ok(keys)
    }

    /// What the compiler says at a site, with its place counted from one.
    fn complaint(&self, wanted: &DiagnosticSite) -> String {
        let (_, code, site) = wanted;
        let message = self.snapshot.compiler_diagnostics.iter().find_map(|found| {
            let here = found
                .primary_location()
                .map(|loc| self.site(loc.file.as_deref(), loc.line, loc.column))
                .transpose();
            let is_wanted = found.code.as_str() == code && here.is_ok_and(|here| here == *site);
            is_wanted.then_some(found.message.as_str())
        });
        let place = site.as_ref().map_or(String::new(), |place| {
            let file = place.file.as_deref().unwrap_or("this file");
            format!(" at {file}:{}:{}", place.line + 1, place.column + 1)
        });
        let message = message.unwrap_or("the program would no longer compile");
        format!("{message} [{code}]{place}")
    }
}

/// The part of the workspace that names a target.
pub(super) struct PackagesNaming {
    pub(super) found: Vec<PackageUses>,
    /// Packages that seem to use the target but could not be analyzed.
    unreadable: Vec<String>,
}

/// One package that names a target, seen from one of its documents.
pub(super) struct PackageUses {
    document: EditorDocument,
    snapshot: Arc<SemanticSnapshot>,
    pub(super) occurrences: Vec<(Site, u32, bool)>,
}

impl EditorLspServer {
    /// Finds every package of the workspace that names `target`, starting
    /// with the one that `document` belongs to.
    pub(super) fn packages_naming(
        &mut self,
        snapshot: &Arc<SemanticSnapshot>,
        document: &EditorDocument,
        target: &Target,
    ) -> EditorResult<PackagesNaming> {
        let mapping = self.document_mapping(document, &document.uri)?;
        let mut packages = PackagesNaming {
            found: vec![PackageUses {
                document: document.clone(),
                snapshot: Arc::clone(snapshot),
                occurrences: snapshot.occurrences(target),
            }],
            unreadable: Vec::new(),
        };
        if target.is_local {
            return Ok(packages);
        }
        let mut seen = vec![mapping.clone()];
        for (uri, path) in self.dependents(&mapping, target)? {
            let candidate = match self.session.documents.get(&uri) {
                Some(opened) => opened.clone(),
                None => match std::fs::read_to_string(&path) {
                    Ok(text) => EditorDocument::new(uri.clone(), 0, text)?,
                    Err(_) => continue,
                },
            };
            let theirs = self.document_mapping(&candidate, &uri)?;
            if seen.iter().any(|known| is_same_package(known, &theirs)) {
                continue;
            }
            let snapshot = self.semantic_snapshot(&uri, &candidate)?;
            seen.push(theirs.clone());
            if snapshot.resolved_workspace.is_none() {
                let root = theirs.package_root.unwrap_or(path);
                packages.unreadable.push(root.display().to_string());
                continue;
            }
            let occurrences = snapshot.occurrences(target);
            // One without occurrences can still depend on the name.
            packages.found.push(PackageUses {
                document: candidate,
                snapshot,
                occurrences,
            });
        }
        Ok(packages)
    }

    /// The files of the workspace that have the name of `target` and belong
    /// to its package or to one that depends on it, directly or not.
    fn dependents(
        &self,
        mapping: &EditorWorkspaceMapping,
        target: &Target,
    ) -> EditorResult<Vec<(EditorDocumentUri, PathBuf)>> {
        #[derive(Default)]
        struct Package {
            imports: String,
            naming: Vec<(EditorDocumentUri, PathBuf)>,
        }
        let mut packages: BTreeMap<PathBuf, Package> = BTreeMap::new();
        for path in self.workspace_files(mapping) {
            let uri = EditorDocumentUri::from_file_path(path.clone())?;
            let text = match self.session.documents.get(&uri) {
                Some(opened) => opened.text.clone(),
                None => std::fs::read_to_string(&path).unwrap_or_default(),
            };
            let Some(root) = find_package(&path) else {
                continue;
            };
            let package = packages.entry(root.to_path_buf()).or_default();
            for line in text.lines() {
                if line.trim_start().starts_with("use") || line.contains("add_dep") {
                    package.imports.push_str(line);
                }
            }
            if names(&text, &target.name) && !path.ends_with("build.fol") {
                package.naming.push((uri, path));
            }
        }
        let mut reached: BTreeSet<PathBuf> = target
            .files()
            .filter_map(|file| Some(find_package(Path::new(file))?.to_path_buf()))
            .collect();
        loop {
            let folders: Vec<String> = reached
                .iter()
                .filter_map(|root| Some(root.file_name()?.to_str()?.to_string()))
                .collect();
            let before = reached.len();
            for (root, package) in &packages {
                if folders.iter().any(|name| package.imports.contains(name)) {
                    reached.insert(root.clone());
                }
            }
            if reached.len() == before {
                break;
            }
        }
        packages.retain(|root, _| reached.contains(root));
        Ok(packages.into_values().flat_map(|p| p.naming).collect())
    }

    /// The source files of the workspace around `mapping`.
    fn workspace_files(&self, mapping: &EditorWorkspaceMapping) -> BTreeSet<PathBuf> {
        let is_around = |root: &&PathBuf| {
            mapping.analysis_root.starts_with(root) || root.starts_with(&mapping.analysis_root)
        };
        let opened = self.session.documents.iter();
        let opened = opened.map(|(_, document)| document.path.as_path().to_path_buf());
        self.workspace_roots
            .iter()
            .filter(is_around)
            .chain([&mapping.analysis_root])
            .flat_map(|root| collect_fol_files(root))
            .chain(opened.filter(|path| path.extension().is_some_and(|ext| ext == "fol")))
            .collect()
    }
}

fn is_same_package(a: &EditorWorkspaceMapping, b: &EditorWorkspaceMapping) -> bool {
    a.package_root.is_some()
        && a.package_root == b.package_root
        && a.artifact_source_scope == b.artifact_source_scope
}

/// The nearest folder around `file` with a build file, or its own folder.
fn find_package(file: &Path) -> Option<&Path> {
    let folder = file.parent()?;
    let with_build = folder.ancestors().find(|at| at.join("build.fol").is_file());
    Some(with_build.unwrap_or(folder))
}

/// Whether `text` has the canonical name `name` as a word.
fn names(text: &str, name: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| fol_types::canonical_identifier_key(word) == name)
}

/// The name at `position` and what it stands for, when it can be renamed.
fn renameable(
    server: &mut EditorLspServer,
    document: &EditorDocument,
    snapshot: &SemanticSnapshot,
    position: LspPosition,
) -> EditorResult<(LspRange, Target)> {
    let invalid = |message: String| EditorError::new(EditorErrorKind::InvalidInput, message);
    let (line, character) = (position.line, position.character);
    let name = snapshot
        .name_at(position)
        .ok_or_else(|| invalid(format!("no rename target at {line}:{character}")))?;
    let target = snapshot
        .target_of(&name.meaning)
        .map_err(|reason| invalid(format!("rename refused: {reason}")))?;
    if let Meaning::Symbol(symbol_id) = name.meaning {
        let program = snapshot
            .current_resolved_package()
            .map(|(_, program)| program);
        let kind = program.and_then(|p| p.symbol(symbol_id)).map(|s| s.kind);
        if matches!(kind, Some(SymbolKind::Segment) | None) {
            return Err(refused("this kind of name cannot be renamed"));
        }
    }
    let mapping = server.document_mapping(document, &document.uri)?;
    for file in target.files() {
        let path = Path::new(file);
        if path.ends_with("build.fol") {
            return Err(invalid(
                "rename does not support build entry symbols".to_string(),
            ));
        }
        let is_opened = |root: &PathBuf| overlay_source_path(path, root).is_some();
        let is_ours = is_opened(&mapping.analysis_root)
            || server.workspace_roots.iter().any(is_opened)
            || mapping.package_root.is_none();
        let is_fetched = path.components().any(|part| part.as_os_str() == ".fol");
        if !is_ours || is_fetched {
            let (start, end) = (name.range.start, name.range.end);
            let line = document.line_slice(start.line).map(|(_, line)| line);
            let written: String = line
                .unwrap_or_default()
                .chars()
                .skip(start.character as usize)
                .take(end.character.saturating_sub(start.character) as usize)
                .collect();
            return Err(refused(format_args!(
                "`{written}` is declared outside the workspace, in {file}"
            )));
        }
    }
    Ok((name.range, target))
}

pub(super) fn prepare(
    server: &mut EditorLspServer,
    document: &EditorDocument,
    snapshot: &SemanticSnapshot,
    position: LspPosition,
) -> Option<LspPrepareRenameResult> {
    let (range, _) = renameable(server, document, snapshot, position).ok()?;
    let (_, line) = document.line_slice(range.start.line)?;
    let length = range.end.character.saturating_sub(range.start.character);
    let name = line.chars().skip(range.start.character as usize);
    Some(LspPrepareRenameResult {
        range,
        placeholder: name.take(length as usize).collect(),
    })
}

/// Renames what stands at `position` in every package of the workspace, or
/// says why that would break one.
pub(super) fn rename_at(
    server: &mut EditorLspServer,
    document: &EditorDocument,
    snapshot: &Arc<SemanticSnapshot>,
    position: LspPosition,
    new_name: &str,
) -> EditorResult<LspWorkspaceEdit> {
    let (_, target) = renameable(server, document, snapshot, position)?;
    let packages = server.packages_naming(snapshot, document, &target)?;
    if let Some(package) = packages.unreadable.first() {
        return Err(refused(format_args!(
            "{package} may use `{}`, but it has errors that hide its names",
            target.name
        )));
    }
    let mut places: BTreeSet<(Site, u32)> = BTreeSet::new();
    for package in &packages.found {
        let found = package.occurrences.iter();
        places.extend(found.map(|(site, length, _)| (site.clone(), *length)));
    }
    let mut changes: BTreeMap<String, Vec<LspTextEdit>> = BTreeMap::new();
    for (site, length) in places {
        changes
            .entry(uri_of(&site.file))
            .or_default()
            .push(LspTextEdit {
                range: name_range(&site, length),
                new_text: new_name.to_string(),
            });
    }
    let edit = LspWorkspaceEdit { changes };
    for package in &packages.found {
        validate(
            server,
            &package.document,
            &package.snapshot,
            &edit,
            &target.name,
        )?;
    }
    Ok(edit)
}

fn validate(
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
            return Err(refused(after.complaint(&diagnostic)));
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
