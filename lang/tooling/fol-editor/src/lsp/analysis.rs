use crate::workspace::materialize_open_documents_overlay;
use crate::{
    diagnostic_to_lsp, EditorDocument, EditorError, EditorErrorKind, EditorResult,
    EditorWorkspaceMapping,
};
use fol_diagnostics::Diagnostic;
use fol_diagnostics::ToDiagnostic;
use fol_package::{
    canonical_directory_root, parse_directory_package_syntax, PackageIdentity, PackageSourceKind,
    PreparedPackage,
};
use fol_parser::ast::AstParser;
use fol_resolver::{Resolver, ResolverConfig};
use fol_stream::{FileStream, Source, SourceType};
use fol_typecheck::{TypecheckCapabilityModel, TypecheckConfig, Typechecker};
use std::path::Path;
use std::sync::Arc;

use super::semantic::SemanticSnapshot;

#[derive(Debug, Clone)]
pub(crate) struct CachedSemanticSnapshot {
    pub(crate) document_version: i32,
    pub(crate) snapshot: Arc<SemanticSnapshot>,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedDiagnosticSnapshot {
    pub(crate) document_version: i32,
    pub(crate) diagnostics: Vec<crate::LspDiagnostic>,
}

#[cfg(test)]
thread_local! {
    // Analysis is synchronous on the calling thread and every test drives its
    // own server, so thread-local counters keep parallel tests isolated.
    static ANALYZE_DOCUMENT_SEMANTICS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ANALYZE_DOCUMENT_DIAGNOSTICS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MATERIALIZE_ANALYSIS_OVERLAY_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PARSE_DIRECTORY_DIAGNOSTICS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LOAD_DIRECTORY_PACKAGE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESOLVE_WORKSPACE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TYPECHECK_WORKSPACE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_analyze_document_semantics_call_count() {
    ANALYZE_DOCUMENT_SEMANTICS_CALLS.with(|cell| cell.set(0));
}

#[cfg(test)]
pub(crate) fn analyze_document_semantics_call_count() -> usize {
    ANALYZE_DOCUMENT_SEMANTICS_CALLS.with(|cell| cell.get())
}

#[cfg(test)]
pub(crate) fn reset_analyze_document_diagnostics_call_count() {
    ANALYZE_DOCUMENT_DIAGNOSTICS_CALLS.with(|cell| cell.set(0));
}

#[cfg(test)]
pub(crate) fn analyze_document_diagnostics_call_count() -> usize {
    ANALYZE_DOCUMENT_DIAGNOSTICS_CALLS.with(|cell| cell.get())
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnalysisStageCounts {
    pub materialize_overlay: usize,
    pub parse_directory_diagnostics: usize,
    pub load_directory_package: usize,
    pub resolve_workspace: usize,
    pub typecheck_workspace: usize,
}

#[cfg(test)]
pub(crate) fn reset_analysis_stage_counts() {
    MATERIALIZE_ANALYSIS_OVERLAY_CALLS.with(|cell| cell.set(0));
    PARSE_DIRECTORY_DIAGNOSTICS_CALLS.with(|cell| cell.set(0));
    LOAD_DIRECTORY_PACKAGE_CALLS.with(|cell| cell.set(0));
    RESOLVE_WORKSPACE_CALLS.with(|cell| cell.set(0));
    TYPECHECK_WORKSPACE_CALLS.with(|cell| cell.set(0));
}

#[cfg(test)]
pub(crate) fn analysis_stage_counts() -> AnalysisStageCounts {
    AnalysisStageCounts {
        materialize_overlay: MATERIALIZE_ANALYSIS_OVERLAY_CALLS.with(|cell| cell.get()),
        parse_directory_diagnostics: PARSE_DIRECTORY_DIAGNOSTICS_CALLS.with(|cell| cell.get()),
        load_directory_package: LOAD_DIRECTORY_PACKAGE_CALLS.with(|cell| cell.get()),
        resolve_workspace: RESOLVE_WORKSPACE_CALLS.with(|cell| cell.get()),
        typecheck_workspace: TYPECHECK_WORKSPACE_CALLS.with(|cell| cell.get()),
    }
}

pub(super) fn analyze_document_semantics_with_options<'a>(
    document: &EditorDocument,
    mapping: &EditorWorkspaceMapping,
    open_documents: impl IntoIterator<Item = &'a EditorDocument>,
    defer_proofs: bool,
) -> EditorResult<SemanticSnapshot> {
    let mut snapshot = analyze_sources(document, mapping, open_documents, defer_proofs)?;
    let is_build_document = mapping
        .document_path
        .file_name()
        .is_some_and(|name| name == "build.fol");
    let has_build_errors = snapshot
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == crate::LspDiagnosticSeverity::Error);
    if let (true, false, Some(root)) = (is_build_document, has_build_errors, &mapping.package_root)
    {
        if let Err(error) = crate::workspace::evaluate_build_text(root, &document.text) {
            let diagnostic = error.to_diagnostic();
            snapshot.diagnostics.push(diagnostic_to_lsp(&diagnostic));
            snapshot.compiler_diagnostics.push(diagnostic);
        }
    }
    Ok(snapshot)
}

fn analyze_sources<'a>(
    document: &EditorDocument,
    mapping: &EditorWorkspaceMapping,
    open_documents: impl IntoIterator<Item = &'a EditorDocument>,
    defer_proofs: bool,
) -> EditorResult<SemanticSnapshot> {
    #[cfg(test)]
    ANALYZE_DOCUMENT_SEMANTICS_CALLS.with(|cell| cell.set(cell.get() + 1));

    if super::asm::is_asm_path(&mapping.document_path) {
        return Ok(super::asm::analyze_asm_document(document, mapping));
    }

    let is_build_document = mapping
        .document_path
        .file_name()
        .and_then(|name| name.to_str())
        == Some("build.fol");
    if mapping.fol_model_scope_unresolved && !is_build_document {
        // A source file outside every artifact in a mixed-model package (or
        // inside invalid/overlapping scopes) has no truthful typecheck model.
        // Analyze the open buffer alone instead of silently checking unrelated
        // sibling artifacts under the standalone Std default.
        let diagnostics = parse_single_file_diagnostics(&mapping.document_path, &document.text)?;
        return Ok(SemanticSnapshot {
            source_analysis_root: mapping.analysis_root.clone(),
            analyzed_analysis_root: mapping.analysis_root.clone(),
            analyzed_path: Some(mapping.document_path.clone()),
            analyzed_package_root: mapping.package_root.clone(),
            source_document_path: mapping.document_path.clone(),
            source_package_root: mapping.package_root.clone(),
            active_fol_model: None,
            active_internal_standard_aliases: mapping.active_internal_standard_aliases.clone(),
            fol_model_scope_unresolved: true,
            compiler_diagnostics: diagnostics.clone(),
            diagnostics: diagnostics.iter().map(diagnostic_to_lsp).collect(),
            resolved_workspace: None,
            typed_workspace: None,
            c_imports: Vec::new(),
            proof_input: None,
            proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
            span_index: std::sync::OnceLock::new(),
            asm_snapshot: None,
        });
    }

    if mapping.package_root.is_none() {
        let mut virtual_overlay = fol_stream::SourceOverlay::new();
        let shared: Arc<str> = Arc::from(document.text.as_str());
        virtual_overlay.insert(mapping.document_path.clone(), Arc::clone(&shared));
        if let Ok(canon) = std::fs::canonicalize(&mapping.document_path) {
            virtual_overlay.insert(canon, shared);
        }
        return fol_stream::with_source_overlay(&virtual_overlay, || {
            analyze_document_in_roots(
                document,
                mapping,
                &mapping.analysis_root,
                None,
                None,
                &mapping.document_path,
                defer_proofs,
            )
        });
    }

    #[cfg(test)]
    MATERIALIZE_ANALYSIS_OVERLAY_CALLS.with(|cell| cell.set(cell.get() + 1));

    let open_docs: Vec<&EditorDocument> = open_documents.into_iter().collect();
    let doc_parent_exists =
        |path: &Path| path.exists() || path.parent().is_some_and(|parent| parent.is_dir());
    let all_open_docs_overlayable = open_docs.iter().all(|doc| {
        crate::workspace::overlay_source_path(doc.path.as_path(), &mapping.analysis_root).is_none()
            || doc_parent_exists(doc.path.as_path())
    });
    let can_use_virtual_overlay = mapping
        .package_root
        .as_deref()
        .is_some_and(|_| doc_parent_exists(&mapping.document_path) && all_open_docs_overlayable);

    if can_use_virtual_overlay {
        let mut virtual_overlay = fol_stream::SourceOverlay::new();
        let insert_doc = |overlay: &mut fol_stream::SourceOverlay, path: &Path, text: &str| {
            let shared: Arc<str> = Arc::from(text);
            overlay.insert(path.to_path_buf(), Arc::clone(&shared));
            if let Ok(canon) = std::fs::canonicalize(path) {
                overlay.insert(canon, shared);
            } else if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                    overlay.insert(canon_parent.join(name), shared);
                }
            }
        };
        for opened in &open_docs {
            if opened.path != document.path {
                insert_doc(&mut virtual_overlay, opened.path.as_path(), &opened.text);
            }
        }
        insert_doc(&mut virtual_overlay, &mapping.document_path, &document.text);

        let analyzed_analysis_root = std::fs::canonicalize(&mapping.analysis_root)
            .unwrap_or_else(|_| mapping.analysis_root.clone());
        let analyzed_package_root = mapping
            .package_root
            .as_ref()
            .map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()));
        let analyzed_source_scope = mapping
            .artifact_source_scope
            .as_ref()
            .map(|scope| std::fs::canonicalize(scope).unwrap_or_else(|_| scope.clone()));
        let analyzed_document_path =
            std::fs::canonicalize(&mapping.document_path).unwrap_or_else(|_| {
                mapping
                    .document_path
                    .parent()
                    .and_then(|p| std::fs::canonicalize(p).ok())
                    .and_then(|cp| mapping.document_path.file_name().map(|n| cp.join(n)))
                    .unwrap_or_else(|| mapping.document_path.clone())
            });

        return fol_stream::with_source_overlay(&virtual_overlay, || {
            analyze_document_in_roots(
                document,
                mapping,
                &analyzed_analysis_root,
                analyzed_package_root.as_deref(),
                analyzed_source_scope.as_deref(),
                &analyzed_document_path,
                defer_proofs,
            )
        });
    }

    let overlay = materialize_open_documents_overlay(mapping, document, open_docs)?;
    analyze_document_in_roots(
        document,
        mapping,
        overlay.analysis_root(),
        overlay.package_root(),
        overlay.artifact_source_scope(),
        overlay.document_path(),
        defer_proofs,
    )
}

#[allow(clippy::too_many_arguments)]
fn analyze_document_in_roots(
    document: &EditorDocument,
    mapping: &EditorWorkspaceMapping,
    analyzed_analysis_root: &Path,
    analyzed_package_root: Option<&Path>,
    analyzed_source_scope: Option<&Path>,
    analyzed_document_path: &Path,
    defer_proofs: bool,
) -> EditorResult<SemanticSnapshot> {
    if let Some(package_root) = analyzed_package_root {
        let source_scope = analyzed_source_scope.unwrap_or(package_root);
        let formal_package_root = mapping.package_root.as_deref().unwrap_or(package_root);
        let (c_imports, stale_c_warnings) =
            checked_c_imports(formal_package_root, &mapping.c_import_aliases);
        let (parser_diags, pre_prepared) =
            parse_directory_with_prepared_entry(source_scope, formal_package_root)?;
        let parser_lsp_diags = parser_diags
            .iter()
            .filter(|diagnostic| diagnostic_targets_path(diagnostic, analyzed_document_path))
            .map(diagnostic_to_lsp)
            .collect::<Vec<_>>();
        if !parser_lsp_diags.is_empty() && pre_prepared.is_none() {
            return Ok(SemanticSnapshot {
                source_analysis_root: mapping.analysis_root.clone(),
                analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                analyzed_path: Some(analyzed_document_path.to_path_buf()),
                analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                source_document_path: mapping.document_path.clone(),
                source_package_root: mapping.package_root.clone(),
                active_fol_model: mapping.active_fol_model,
                active_internal_standard_aliases: mapping.active_internal_standard_aliases.clone(),
                fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                compiler_diagnostics: parser_diags,
                diagnostics: parser_lsp_diags,
                resolved_workspace: None,
                typed_workspace: None,
                c_imports,
                proof_input: None,
                proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                span_index: std::sync::OnceLock::new(),
                asm_snapshot: None,
            });
        }
        if !parser_diags.is_empty() && pre_prepared.is_none() {
            let current_parser_diags =
                parse_single_file_diagnostics(analyzed_document_path, &document.text)?;
            if !current_parser_diags.is_empty() {
                return Ok(SemanticSnapshot {
                    source_analysis_root: mapping.analysis_root.clone(),
                    analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                    analyzed_path: Some(analyzed_document_path.to_path_buf()),
                    analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                    source_document_path: mapping.document_path.clone(),
                    source_package_root: mapping.package_root.clone(),
                    active_fol_model: mapping.active_fol_model,
                    active_internal_standard_aliases: mapping
                        .active_internal_standard_aliases
                        .clone(),
                    fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                    diagnostics: current_parser_diags.iter().map(diagnostic_to_lsp).collect(),
                    compiler_diagnostics: current_parser_diags,
                    resolved_workspace: None,
                    typed_workspace: None,
                    c_imports,
                    proof_input: None,
                    proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                    span_index: std::sync::OnceLock::new(),
                    asm_snapshot: None,
                });
            }
        }

        let unfinished = match pre_prepared {
            Some(_) => parser_diags.clone(),
            None => Vec::new(),
        };

        #[cfg(test)]
        LOAD_DIRECTORY_PACKAGE_CALLS.with(|cell| cell.set(cell.get() + 1));
        let prepared = match pre_prepared {
            Some(prepared) => prepared,
            None => match prepare_analysis_entry_package(source_scope, formal_package_root) {
                Ok(prepared) => prepared,
                Err(error) => {
                    let diagnostic = error.to_diagnostic();
                    let lsp_diags = parser_diags
                        .iter()
                        .filter(|diagnostic| {
                            diagnostic_targets_path(diagnostic, analyzed_document_path)
                        })
                        .map(diagnostic_to_lsp)
                        .chain(
                            diagnostic_targets_path(&diagnostic, analyzed_document_path)
                                .then(|| diagnostic_to_lsp(&diagnostic)),
                        )
                        .collect();
                    return Ok(SemanticSnapshot {
                        source_analysis_root: mapping.analysis_root.clone(),
                        analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                        analyzed_path: Some(analyzed_document_path.to_path_buf()),
                        analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                        source_document_path: mapping.document_path.clone(),
                        source_package_root: mapping.package_root.clone(),
                        active_fol_model: mapping.active_fol_model,
                        active_internal_standard_aliases: mapping
                            .active_internal_standard_aliases
                            .clone(),
                        fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                        compiler_diagnostics: parser_diags
                            .into_iter()
                            .chain([diagnostic])
                            .collect(),
                        diagnostics: lsp_diags,
                        resolved_workspace: None,
                        typed_workspace: None,
                        c_imports,
                        proof_input: None,
                        proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                        span_index: std::sync::OnceLock::new(),
                        asm_snapshot: None,
                    });
                }
            },
        };

        let mut prepared = prepared;
        let build_path = package_root.join("build.fol");
        let mut has_non_internal_deps = false;
        if build_path.is_file() {
            if let Ok(mut meta) = fol_package::parse_package_metadata_from_build(&build_path) {
                has_non_internal_deps = meta.dependencies.iter().any(|dep| {
                    !(dep.source_kind == fol_package::PackageDependencySourceKind::Internal
                        && dep.target == "standard")
                });
                meta.dependencies.retain(|dep| {
                    if dep.source_kind == fol_package::PackageDependencySourceKind::Internal
                        && dep.target == "standard"
                    {
                        mapping
                            .active_internal_standard_aliases
                            .iter()
                            .any(|alias| alias == &dep.alias)
                    } else {
                        true
                    }
                });
                prepared.metadata = Some(meta);
            }
        }

        let (declared_std, declared_store) =
            read_workspace_root_overrides(mapping.workspace_root.as_deref());
        let project_root = mapping
            .workspace_root
            .as_deref()
            .unwrap_or(formal_package_root);
        let overlay_store = package_root.join(".fol/pkg");
        let package_store_root = if overlay_store.is_dir() && package_root != formal_package_root {
            Some(overlay_store)
        } else {
            let env_store = std::env::var_os("FOL_PACKAGE_STORE_ROOT")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from);
            let local_store = env_store
                .or_else(|| declared_store.clone())
                .or_else(|| {
                    let ws_store = project_root.join(".fol/pkg");
                    ws_store.is_dir().then_some(ws_store)
                })
                .or_else(|| {
                    let pkg_local = formal_package_root.join(".fol/pkg");
                    pkg_local.is_dir().then_some(pkg_local)
                });
            local_store.or_else(|| {
                has_non_internal_deps
                    .then(|| {
                        fol_package::effective_package_store_root(fol_package::StoreRootLayers {
                            explicit: None,
                            declared: declared_store.as_deref(),
                            project_root: Some(project_root),
                        })
                        .filter(|p| p.is_dir())
                    })
                    .flatten()
            })
        };
        let effective_std_root = fol_package::effective_std_root_path(fol_package::StdRootLayers {
            explicit: None,
            declared: declared_std.as_deref(),
        });
        let allow_std_resolution =
            !mapping.active_internal_standard_aliases.is_empty() || has_non_internal_deps;
        let std_root = allow_std_resolution
            .then(|| {
                effective_std_root
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
            })
            .flatten();
        let allowed_std_submodules = if std::env::var_os("FOL_FULL_STD").is_none() {
            effective_std_root.as_deref().and_then(|std_dir| {
                fol_package::compute_needed_std_submodules(package_root, &prepared, std_dir)
            })
        } else {
            None
        };
        let mut resolver = Resolver::new();
        #[cfg(test)]
        RESOLVE_WORKSPACE_CALLS.with(|cell| cell.set(cell.get() + 1));
        let resolved = match resolver.resolve_prepared_workspace_with_config(
            prepared,
            ResolverConfig {
                std_root,
                package_store_root: package_store_root.map(|p| p.to_string_lossy().to_string()),
                c_imports: c_imports.clone(),
                allowed_std_submodules,
            },
        ) {
            Ok(resolved) => resolved,
            Err(errors) => {
                let diagnostics = unfinished
                    .into_iter()
                    .chain(errors.iter().map(|error| error.to_diagnostic()))
                    .collect::<Vec<_>>();
                return Ok(SemanticSnapshot {
                    source_analysis_root: mapping.analysis_root.clone(),
                    analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                    analyzed_path: Some(analyzed_document_path.to_path_buf()),
                    analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                    source_document_path: mapping.document_path.clone(),
                    source_package_root: mapping.package_root.clone(),
                    active_fol_model: mapping.active_fol_model,
                    active_internal_standard_aliases: mapping
                        .active_internal_standard_aliases
                        .clone(),
                    fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                    compiler_diagnostics: diagnostics.clone(),
                    diagnostics: diagnostics
                        .iter()
                        .filter(|diagnostic| {
                            diagnostic_targets_path(diagnostic, analyzed_document_path)
                        })
                        .map(diagnostic_to_lsp)
                        .collect(),
                    resolved_workspace: None,
                    typed_workspace: None,
                    c_imports,
                    proof_input: None,
                    proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                    span_index: std::sync::OnceLock::new(),
                    asm_snapshot: None,
                });
            }
        };

        let mut typechecker = Typechecker::with_config(TypecheckConfig {
            capability_model: if mapping.fol_model_scope_unresolved {
                TypecheckCapabilityModel::Core
            } else {
                mapping.active_fol_model.unwrap_or_default()
            },
        })
        .with_c_imports(c_imports.clone());
        #[cfg(test)]
        TYPECHECK_WORKSPACE_CALLS.with(|cell| cell.set(cell.get() + 1));
        let proof_input = super::proofs::collect_proof_input(&resolved);
        match typechecker.check_resolved_workspace(resolved.clone()) {
            Ok(typed_workspace) => {
                let mut snapshot = SemanticSnapshot {
                    source_analysis_root: mapping.analysis_root.clone(),
                    analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                    analyzed_path: Some(analyzed_document_path.to_path_buf()),
                    analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                    source_document_path: mapping.document_path.clone(),
                    source_package_root: mapping.package_root.clone(),
                    active_fol_model: mapping.active_fol_model,
                    active_internal_standard_aliases: mapping
                        .active_internal_standard_aliases
                        .clone(),
                    fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                    compiler_diagnostics: unfinished
                        .iter()
                        .chain(&stale_c_warnings)
                        .cloned()
                        .collect(),
                    diagnostics: unfinished
                        .iter()
                        .filter(|diagnostic| {
                            diagnostic_targets_path(diagnostic, analyzed_document_path)
                        })
                        .chain(stale_c_warnings.iter().filter(|diagnostic| {
                            diagnostic_targets_path(diagnostic, &mapping.document_path)
                        }))
                        .map(diagnostic_to_lsp)
                        .collect(),
                    resolved_workspace: Some(resolved),
                    typed_workspace: Some(typed_workspace),
                    c_imports,
                    proof_input,
                    proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                    span_index: std::sync::OnceLock::new(),
                    asm_snapshot: None,
                };
                if !defer_proofs {
                    snapshot.collect_proof_diagnostics();
                }
                Ok(snapshot)
            }
            Err(errors) => {
                let diagnostics = unfinished
                    .into_iter()
                    .chain(errors.iter().map(|error| error.to_diagnostic()))
                    .collect::<Vec<_>>();
                Ok(SemanticSnapshot {
                    source_analysis_root: mapping.analysis_root.clone(),
                    analyzed_analysis_root: analyzed_analysis_root.to_path_buf(),
                    analyzed_path: Some(analyzed_document_path.to_path_buf()),
                    analyzed_package_root: analyzed_package_root.map(Path::to_path_buf),
                    source_document_path: mapping.document_path.clone(),
                    source_package_root: mapping.package_root.clone(),
                    active_fol_model: mapping.active_fol_model,
                    active_internal_standard_aliases: mapping
                        .active_internal_standard_aliases
                        .clone(),
                    fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
                    compiler_diagnostics: diagnostics.clone(),
                    diagnostics: diagnostics
                        .iter()
                        .filter(|diagnostic| {
                            diagnostic_targets_path(diagnostic, analyzed_document_path)
                        })
                        .map(diagnostic_to_lsp)
                        .collect(),
                    resolved_workspace: Some(resolved),
                    typed_workspace: None,
                    c_imports,
                    proof_input,
                    proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
                    span_index: std::sync::OnceLock::new(),
                    asm_snapshot: None,
                })
            }
        }
    } else {
        let (diagnostics, resolved_workspace) =
            match parse_single_file_package(&mapping.document_path, &document.text)? {
                Ok(syntax) => {
                    let canonical_root = mapping
                        .analysis_root
                        .canonicalize()
                        .unwrap_or_else(|_| mapping.analysis_root.clone());
                    let display_name = mapping
                        .document_path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(fol_stream::sanitize_package_name)
                        .unwrap_or_else(|| "main".to_string());
                    let prepared = PreparedPackage::new(
                        PackageIdentity {
                            source_kind: PackageSourceKind::Entry,
                            canonical_root: canonical_root.to_string_lossy().to_string(),
                            display_name,
                        },
                        syntax,
                    );
                    match Resolver::new().resolve_prepared_workspace(prepared) {
                        Ok(resolved) => (Vec::new(), Some(resolved)),
                        Err(errors) => (errors.iter().map(|e| e.to_diagnostic()).collect(), None),
                    }
                }
                Err(diagnostics) => (diagnostics, None),
            };
        let mut compiler_diagnostics = diagnostics;
        let (typed_workspace, proof_input) = if let Some(resolved) = resolved_workspace.as_ref() {
            let proof_input = super::proofs::collect_proof_input(resolved);
            let mut typechecker = Typechecker::with_config(TypecheckConfig {
                capability_model: mapping.active_fol_model.unwrap_or_default(),
            });
            match typechecker.check_resolved_workspace(resolved.clone()) {
                Ok(typed) => (Some(typed), proof_input),
                Err(errors) => {
                    compiler_diagnostics.extend(errors.iter().map(|e| e.to_diagnostic()));
                    (None, proof_input)
                }
            }
        } else {
            (None, None)
        };
        let lsp_diagnostics = compiler_diagnostics
            .iter()
            .filter(|diagnostic| diagnostic_targets_path(diagnostic, &mapping.document_path))
            .map(diagnostic_to_lsp)
            .collect();
        let mut snapshot = SemanticSnapshot {
            source_analysis_root: mapping.analysis_root.clone(),
            analyzed_analysis_root: mapping.analysis_root.clone(),
            analyzed_path: Some(mapping.document_path.clone()),
            analyzed_package_root: mapping.package_root.clone(),
            source_document_path: mapping.document_path.clone(),
            source_package_root: mapping.package_root.clone(),
            active_fol_model: mapping.active_fol_model,
            active_internal_standard_aliases: mapping.active_internal_standard_aliases.clone(),
            fol_model_scope_unresolved: mapping.fol_model_scope_unresolved,
            compiler_diagnostics,
            diagnostics: lsp_diagnostics,
            resolved_workspace,
            typed_workspace,
            c_imports: Vec::new(),
            proof_input,
            proof_outcome: Arc::new(super::proofs::ProofOutcomeCache::new()),
            span_index: std::sync::OnceLock::new(),
            asm_snapshot: None,
        };
        if snapshot.typed_workspace.is_some() && !defer_proofs {
            snapshot.collect_proof_diagnostics();
        }
        Ok(snapshot)
    }
}

/// Reads each C import's cached manifest from `.fol/abi/<alias>.folabi.json`.
/// Never spawns a C compiler during editing; emits a warning diagnostic if the
/// recorded header file on disk drifted from the manifest digest.
fn checked_c_imports(
    package_root: &Path,
    aliases: &[String],
) -> (Vec<fol_abi::ImportedInterface>, Vec<Diagnostic>) {
    let mut interfaces = Vec::new();
    let mut warnings = Vec::new();
    let build_fol = package_root.join("build.fol");
    for alias in aliases {
        let path = fol_abi::import_manifest_path(package_root, alias);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(manifest) = fol_abi::ImportManifest::parse(&text) else {
            continue;
        };
        if manifest.interface.alias != *alias {
            continue;
        }
        let header_path = {
            let candidate = Path::new(&manifest.provenance.header);
            if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                package_root.join(candidate)
            }
        };
        if manifest.provenance.header_digest.len() == 64 {
            if let Ok(bytes) = std::fs::read(&header_path) {
                let current_digest = fol_abi::sha256_hex(&bytes);
                if current_digest != manifest.provenance.header_digest {
                    warnings.push(
                        Diagnostic::warning(
                            "C1090",
                            format!(
                                "C import '{alias}' manifest is stale (header '{}' changed); run `fol tool bind c` to refresh",
                                manifest.provenance.header
                            ),
                        )
                        .with_primary_label(fol_diagnostics::DiagnosticLocation {
                            file: Some(build_fol.to_string_lossy().to_string()),
                            line: 1,
                            column: 1,
                            length: Some(1),
                        }),
                    );
                }
            }
        }
        interfaces.push(manifest.interface);
    }
    (interfaces, warnings)
}

fn read_workspace_root_overrides(
    workspace_root: Option<&Path>,
) -> (Option<std::path::PathBuf>, Option<std::path::PathBuf>) {
    let Some(root) = workspace_root else {
        return (None, None);
    };
    let config_path = root.join("fol.work.yaml");
    let Ok(text) = std::fs::read_to_string(&config_path) else {
        return (None, None);
    };
    let mut std_root = None;
    let mut store_root = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let val = raw_val
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if val.is_empty() {
            continue;
        }
        let resolved = {
            let p = Path::new(val);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root.join(p)
            }
        };
        match key.trim() {
            "std_root" => std_root = Some(resolved),
            "package_store_root" | "pkg_store_root" => store_root = Some(resolved),
            _ => {}
        }
    }
    (std_root, store_root)
}

fn prepare_analysis_entry_package(
    source_scope: &Path,
    formal_package_root: &Path,
) -> Result<PreparedPackage, fol_package::PackageError> {
    let canonical_root = canonical_directory_root(formal_package_root, PackageSourceKind::Entry)?;
    let display_name = canonical_root
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "root".to_string());
    let syntax =
        parse_directory_package_syntax(source_scope, &display_name, PackageSourceKind::Entry)?;
    Ok(PreparedPackage::new(
        PackageIdentity {
            source_kind: PackageSourceKind::Entry,
            canonical_root: canonical_root.to_string_lossy().to_string(),
            display_name,
        },
        syntax,
    ))
}

pub(super) fn note_diagnostic_snapshot_build() {
    #[cfg(test)]
    ANALYZE_DOCUMENT_DIAGNOSTICS_CALLS.with(|cell| cell.set(cell.get() + 1));
}

pub(super) fn diagnostic_targets_path(diagnostic: &Diagnostic, path: &Path) -> bool {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path_text = canonical.to_string_lossy();
    diagnostic
        .primary_location()
        .and_then(|location| location.file.as_ref())
        .map(|file| file == &path_text)
        .or_else(|| {
            diagnostic
                .labels
                .first()
                .and_then(|label| label.location.file.as_ref())
                .map(|file| file == &path_text)
        })
        .unwrap_or(false)
}

fn parse_single_file_package(
    path: &Path,
    text: &str,
) -> EditorResult<Result<fol_parser::ast::ParsedPackage, Vec<Diagnostic>>> {
    let path_str = path.to_string_lossy().to_string();
    let package_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "main".to_string());
    let source = Source {
        call: path_str.clone(),
        path: path_str,
        data: text.to_string(),
        namespace: package_name.clone(),
        package: package_name,
    };
    let mut stream = FileStream::from_preloaded(vec![source]).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!(
                "failed to create in-memory stream for '{}': {error}",
                path.display()
            ),
        )
    })?;
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();
    Ok(parser.parse_package(&mut lexer))
}

/// Parse a single file for diagnostics when no package root is available.
///
/// Uses an in-memory source/stream so no temp files are written to disk.
pub(super) fn parse_single_file_diagnostics(
    path: &Path,
    text: &str,
) -> EditorResult<Vec<Diagnostic>> {
    match parse_single_file_package(path, text)? {
        Ok(_) => Ok(Vec::new()),
        Err(diagnostics) => Ok(diagnostics),
    }
}

fn parse_directory_with_prepared_entry(
    source_scope: &Path,
    formal_package_root: &Path,
) -> EditorResult<(Vec<Diagnostic>, Option<PreparedPackage>)> {
    let Ok(canonical_root) =
        canonical_directory_root(formal_package_root, PackageSourceKind::Entry)
    else {
        return Ok((parse_directory_diagnostics(source_scope)?, None));
    };
    #[cfg(test)]
    PARSE_DIRECTORY_DIAGNOSTICS_CALLS.with(|cell| cell.set(cell.get() + 1));
    let root_str = source_scope.to_str().ok_or_else(|| {
        EditorError::new(
            EditorErrorKind::InvalidDocumentPath,
            format!(
                "analysis root '{}' is not valid UTF-8",
                source_scope.display()
            ),
        )
    })?;
    let display_name = canonical_root
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "root".to_string());
    let sources = Source::init_with_package(root_str, SourceType::Folder, &display_name).map_err(
        |error| {
            EditorError::new(
                EditorErrorKind::Internal,
                format!(
                    "failed to initialize analysis sources from '{}': {error}",
                    source_scope.display()
                ),
            )
        },
    )?;
    let mut stream = FileStream::from_sources(sources).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!(
                "failed to read analysis sources from '{}': {error}",
                source_scope.display()
            ),
        )
    })?;
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();

    let (syntax, diagnostics) = parser.parse_incomplete_package(&mut lexer);
    let identity = PackageIdentity {
        source_kind: PackageSourceKind::Entry,
        canonical_root: canonical_root.to_string_lossy().to_string(),
        display_name,
    };
    let prepared = syntax.map(|syntax| PreparedPackage::new(identity, syntax));
    Ok((diagnostics, prepared))
}

pub(super) fn parse_directory_diagnostics(root: &Path) -> EditorResult<Vec<Diagnostic>> {
    #[cfg(test)]
    PARSE_DIRECTORY_DIAGNOSTICS_CALLS.with(|cell| cell.set(cell.get() + 1));
    let root_str = root.to_str().ok_or_else(|| {
        EditorError::new(
            EditorErrorKind::InvalidDocumentPath,
            format!("analysis root '{}' is not valid UTF-8", root.display()),
        )
    })?;
    let display_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "root".to_string());
    let sources = Source::init_with_package(root_str, SourceType::Folder, &display_name).map_err(
        |error| {
            EditorError::new(
                EditorErrorKind::Internal,
                format!(
                    "failed to initialize analysis sources from '{}': {error}",
                    root.display()
                ),
            )
        },
    )?;
    let mut stream = FileStream::from_sources(sources).map_err(|error| {
        EditorError::new(
            EditorErrorKind::Internal,
            format!(
                "failed to read analysis sources from '{}': {error}",
                root.display()
            ),
        )
    })?;
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = AstParser::new();

    match parser.parse_package(&mut lexer) {
        Ok(_) => Ok(Vec::new()),
        Err(diagnostics) => Ok(diagnostics),
    }
}

#[derive(Debug, Clone, Copy)]
struct SpanEntry {
    line: u32,
    start_character: u32,
    end_character: u32,
    length: usize,
    syntax_id: fol_parser::ast::SyntaxNodeId,
}

#[derive(Debug, Clone, Copy)]
struct ScopeEntry {
    line: u32,
    col: u32,
    end_line: u32,
    end_col: u32,
    scope_id: fol_resolver::ScopeId,
}

/// Sorted per-file span and scope index for O(log N) LSP position queries.
#[derive(Debug, Default)]
pub(crate) struct SyntaxSpanIndex {
    spans_by_file: std::collections::HashMap<String, Vec<SpanEntry>>,
    scopes_by_file: std::collections::HashMap<String, Vec<ScopeEntry>>,
    refs_by_syntax:
        std::collections::HashMap<fol_parser::ast::SyntaxNodeId, fol_resolver::ReferenceId>,
}

impl SyntaxSpanIndex {
    pub(crate) fn build(program: &fol_resolver::ResolvedProgram) -> Self {
        let mut spans_by_file: std::collections::HashMap<String, Vec<SpanEntry>> =
            std::collections::HashMap::new();
        let mut scopes_by_file: std::collections::HashMap<String, Vec<ScopeEntry>> =
            std::collections::HashMap::new();
        let mut refs_by_syntax: std::collections::HashMap<
            fol_parser::ast::SyntaxNodeId,
            fol_resolver::ReferenceId,
        > = std::collections::HashMap::with_capacity(program.reference_count());
        for (ref_id, reference) in program.references_with_ids() {
            if let Some(syntax_id) = reference.syntax_id {
                refs_by_syntax.entry(syntax_id).or_insert(ref_id);
            }
        }
        let syntax_index = program.syntax_index();
        for (syntax_id, origin) in syntax_index.iter() {
            let Some(file) = origin.file.as_deref() else {
                continue;
            };
            let line = origin.line.saturating_sub(1) as u32;
            let start_character = origin.column.saturating_sub(1) as u32;
            let end_character = start_character + origin.length.max(1) as u32;
            spans_by_file
                .entry(file.to_string())
                .or_default()
                .push(SpanEntry {
                    line,
                    start_character,
                    end_character,
                    length: origin.length,
                    syntax_id,
                });
            if let Some(scope_id) = program.scope_for_syntax(syntax_id) {
                scopes_by_file
                    .entry(file.to_string())
                    .or_default()
                    .push(ScopeEntry {
                        line,
                        col: start_character,
                        end_line: u32::MAX,
                        end_col: u32::MAX,
                        scope_id,
                    });
            }
            if let Some(body_scopes) = program.body_scopes().get(&syntax_id) {
                for &scope_id in body_scopes {
                    scopes_by_file
                        .entry(file.to_string())
                        .or_default()
                        .push(ScopeEntry {
                            line,
                            col: start_character,
                            end_line: u32::MAX,
                            end_col: u32::MAX,
                            scope_id,
                        });
                }
            }
        }
        for spans in spans_by_file.values_mut() {
            spans.sort_by_key(|e| (e.line, e.start_character));
        }
        for (file, scopes) in scopes_by_file.iter_mut() {
            if let Ok(text) = fol_stream::read_source_text(Path::new(file)) {
                let mut pairs: Vec<((u32, u32), (u32, u32))> = Vec::new();
                let mut stack: Vec<(u32, u32)> = Vec::new();
                for event in crate::source_scan::brace_events(&text) {
                    let pos = (event.position.line, event.position.character);
                    match event.kind {
                        crate::source_scan::BraceKind::Open => stack.push(pos),
                        crate::source_scan::BraceKind::Close => {
                            if let Some(open) = stack.pop() {
                                pairs.push((open, pos));
                            }
                        }
                    }
                }
                for entry in scopes.iter_mut() {
                    let is_root = matches!(
                        program.scope(entry.scope_id).map(|s| &s.kind),
                        Some(
                            fol_resolver::ScopeKind::ProgramRoot { .. }
                                | fol_resolver::ScopeKind::NamespaceRoot { .. }
                                | fol_resolver::ScopeKind::SourceUnitRoot { .. }
                        )
                    );
                    if is_root {
                        continue;
                    }
                    let start = (entry.line, entry.col);
                    // Prefer the smallest enclosing brace block that contains `start`
                    // (for `if`/`else`/`when`/`loop` body scopes anchored on their first stmt),
                    // or if `start` is a routine header before its `{`, the first brace block
                    // opening after `start` (not nested inside an earlier sibling block).
                    let enclosing = pairs
                        .iter()
                        .filter(|&&(open, close)| open <= start && start <= close)
                        .min_by_key(|&&(open, close)| (close.0 - open.0, close.1));
                    let next_open = pairs
                        .iter()
                        .filter(|&&(open, _)| open >= start)
                        .min_by_key(|&&(open, _)| open);
                    let chosen = match program.scope(entry.scope_id).map(|s| &s.kind) {
                        Some(fol_resolver::ScopeKind::Routine) => next_open.or(enclosing),
                        _ => enclosing.or(next_open),
                    };
                    if let Some(&(_, close)) = chosen {
                        entry.end_line = close.0;
                        entry.end_col = close.1;
                    }
                }
            }
            scopes.sort_by_key(|e| (e.line, e.col));
        }
        Self {
            spans_by_file,
            scopes_by_file,
            refs_by_syntax,
        }
    }

    pub(crate) fn reference_for_syntax<'a>(
        &self,
        program: &'a fol_resolver::ResolvedProgram,
        syntax_id: fol_parser::ast::SyntaxNodeId,
    ) -> Option<&'a fol_resolver::ResolvedReference> {
        let ref_id = *self.refs_by_syntax.get(&syntax_id)?;
        program.reference(ref_id)
    }

    pub(crate) fn syntax_at_position(
        &self,
        path: &Path,
        position: crate::LspPosition,
    ) -> Option<fol_parser::ast::SyntaxNodeId> {
        let path_text = path.to_string_lossy();
        let spans = self.spans_by_file.get(path_text.as_ref())?;
        let start_idx = spans.partition_point(|e| e.line < position.line);
        let mut best: Option<(fol_parser::ast::SyntaxNodeId, usize)> = None;
        for entry in &spans[start_idx..] {
            if entry.line != position.line || entry.start_character > position.character {
                break;
            }
            if position.character <= entry.end_character {
                match best {
                    Some((_, current_len)) if current_len <= entry.length => {}
                    _ => best = Some((entry.syntax_id, entry.length)),
                }
            }
        }
        best.map(|(id, _)| id)
    }

    pub(crate) fn nearest_scope_before_position(
        &self,
        path: &Path,
        position: crate::LspPosition,
    ) -> Option<fol_resolver::ScopeId> {
        let path_text = path.to_string_lossy();
        let scopes = self.scopes_by_file.get(path_text.as_ref())?;
        let target = (position.line, position.character);
        let idx = scopes.partition_point(|e| (e.line, e.col) <= target);
        let mut best: Option<&ScopeEntry> = None;
        for entry in scopes[..idx].iter().rev() {
            if (entry.end_line, entry.end_col) >= target {
                match best {
                    None => best = Some(entry),
                    Some(prev) => {
                        let prev_span = (prev.end_line.saturating_sub(prev.line), prev.end_col);
                        let cur_span = (entry.end_line.saturating_sub(entry.line), entry.end_col);
                        if cur_span < prev_span {
                            best = Some(entry);
                        }
                    }
                }
            }
        }
        best.map(|e| e.scope_id)
    }
}

pub(super) fn syntax_at_position(
    program: &fol_resolver::ResolvedProgram,
    path: &Path,
    position: crate::LspPosition,
) -> Option<fol_parser::ast::SyntaxNodeId> {
    let path_text = path.to_string_lossy();
    let mut best: Option<(fol_parser::ast::SyntaxNodeId, usize)> = None;
    for (syntax_id, origin) in program.syntax_index().iter() {
        let Some(file) = origin.file.as_deref() else {
            continue;
        };
        if file != path_text.as_ref() {
            continue;
        }
        let start_line = origin.line.saturating_sub(1) as u32;
        let start_character = origin.column.saturating_sub(1) as u32;
        let end_character = start_character + origin.length.max(1) as u32;
        let contains = position.line == start_line
            && position.character >= start_character
            && position.character <= end_character;
        if contains {
            match best {
                Some((_, current_len)) if current_len <= origin.length => {}
                _ => best = Some((syntax_id, origin.length)),
            }
        }
    }
    best.map(|(syntax_id, _)| syntax_id)
}
