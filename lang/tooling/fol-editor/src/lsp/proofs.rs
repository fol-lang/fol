//! Proof support for the language server: `fol/goals` and theorem hover.

use fol_diagnostics::ToDiagnostic;
use fol_parser::ast::AstNode;
use fol_proof::front::{ProofDecl, ProofInput, ProofOptions, ProofOutcome, SourceText};
use fol_proof::pre::DeclKind;

use super::semantic::SemanticSnapshot;
use super::types::{LspInlayHint, LspProofGoal, LspProofGoals, LspProofHypothesis};
use crate::{diagnostic_to_lsp, EditorCompletionItem, EditorDocument, LspPosition, LspRange};

#[derive(Default)]
pub(super) struct ProofOutcomeCache {
    cached: std::sync::OnceLock<ProofOutcome>,
    traced: std::sync::OnceLock<ProofOutcome>,
}

impl std::fmt::Debug for ProofOutcomeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProofOutcomeCache")
            .field(&self.cached.get().is_some())
            .finish()
    }
}

impl ProofOutcomeCache {
    pub(super) fn new() -> Self {
        Self {
            cached: std::sync::OnceLock::new(),
            traced: std::sync::OnceLock::new(),
        }
    }

    pub(super) fn get_or_init(&self, init: impl FnOnce() -> ProofOutcome) -> &ProofOutcome {
        self.cached.get_or_init(init)
    }

    fn get_or_init_traced(&self, init: impl FnOnce() -> ProofOutcome) -> &ProofOutcome {
        self.traced.get_or_init(init)
    }
}

fn node_has_loop_proof_clause(node: &AstNode) -> bool {
    match node {
        AstNode::Loop {
            decreases,
            invariants,
            body,
            ..
        } => {
            decreases.is_some()
                || !invariants.is_empty()
                || body.iter().any(node_has_loop_proof_clause)
        }
        _ => node.children().into_iter().any(node_has_loop_proof_clause),
    }
}

fn item_triggers_proof_collection(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => item_triggers_proof_collection(node),
        AstNode::StdDecl { body, .. } => body.iter().any(AstNode::is_erased_declaration),
        AstNode::TypeDecl {
            contracts, options, ..
        } => {
            !contracts.is_empty()
                || options
                    .iter()
                    .any(|o| matches!(o, fol_parser::ast::TypeOption::Invariant(_)))
        }
        AstNode::FunDecl { options, body, .. } | AstNode::ProDecl { options, body, .. } => {
            node.is_erased_declaration()
                || options.iter().any(|o| {
                    matches!(
                        o,
                        fol_parser::ast::FunOption::Requires(_)
                            | fol_parser::ast::FunOption::Ensures(_)
                    )
                })
                || body.iter().any(node_has_loop_proof_clause)
        }
        AstNode::AsmDecl { options, .. } => options.iter().any(|o| {
            matches!(
                o,
                fol_parser::ast::AsmOption::Requires(_) | fol_parser::ast::AsmOption::Ensures(_)
            )
        }),
        _ => node.is_erased_declaration(),
    }
}

/// Collects the proof input of `resolved` when its entry package declares any
/// erased item, lawful standard, or contract claim.
pub(super) fn collect_proof_input(
    resolved: &fol_resolver::ResolvedWorkspace,
) -> Option<ProofInput> {
    let declares = resolved
        .entry_program()
        .syntax()
        .source_units
        .iter()
        .any(|unit| {
            unit.items
                .iter()
                .any(|item| item_triggers_proof_collection(&item.node))
        });
    if !declares {
        return None;
    }
    let input = fol_proof::front::collect_with_reader(resolved, |path| {
        fol_stream::read_source_text(std::path::Path::new(path))
    });
    (!input.is_empty()).then_some(input)
}

fn convert_goals(goals: &[fol_proof::tactic::GoalView]) -> Vec<LspProofGoal> {
    goals
        .iter()
        .map(|goal| LspProofGoal {
            hypotheses: goal
                .hyps
                .iter()
                .map(|(names, ty)| LspProofHypothesis {
                    names: names.clone(),
                    ty: ty.clone(),
                })
                .collect(),
            target: goal.target.clone(),
        })
        .collect()
}

#[cfg(unix)]
fn current_effective_uid() -> u32 {
    extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() }
}

fn ensure_private_cache_dir(dir: &std::path::Path) {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let _ = builder.create(dir);
}

fn lsp_proof_cache_path_with_env(
    package_root: &std::path::Path,
    xdg_cache_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    temp_dir: &std::path::Path,
) -> std::path::PathBuf {
    let canonical = package_root
        .canonicalize()
        .unwrap_or_else(|_| package_root.to_path_buf());
    let mut hash = 0xcbf29ce484222325u64;
    for byte in canonical.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let base = xdg_cache_home
        .filter(|value| !value.is_empty())
        .map(|xdg| std::path::PathBuf::from(xdg).join("fol").join("proof"))
        .or_else(|| {
            home.filter(|value| !value.is_empty()).map(|home_dir| {
                std::path::PathBuf::from(home_dir)
                    .join(".cache")
                    .join("fol")
                    .join("proof")
            })
        })
        .unwrap_or_else(|| {
            #[cfg(unix)]
            let dir = temp_dir.join(format!(
                "fol-editor-proof-cache-{}",
                current_effective_uid()
            ));
            #[cfg(not(unix))]
            let dir = temp_dir.join("fol-editor-proof-cache");
            ensure_private_cache_dir(&dir);
            dir
        });
    base.join(format!("{hash:016x}")).join("lsp.verdicts")
}

pub(super) fn lsp_proof_cache_path(package_root: &std::path::Path) -> std::path::PathBuf {
    lsp_proof_cache_path_with_env(
        package_root,
        std::env::var_os("XDG_CACHE_HOME"),
        std::env::var_os("HOME"),
        &std::env::temp_dir(),
    )
}

impl SemanticSnapshot {
    fn proof_cache_path(&self) -> Option<std::path::PathBuf> {
        let root = self.source_package_root.as_ref()?;
        Some(lsp_proof_cache_path(root))
    }

    /// Checks every erased declaration once per snapshot, reusing the persistent
    /// workspace verdict cache so untouched sibling theorems replay directly.
    pub(super) fn proof_outcome(&self, input: &ProofInput) -> &ProofOutcome {
        self.proof_outcome.get_or_init(|| {
            let lowered = self
                .typed_workspace
                .clone()
                .and_then(|typed| fol_lower::Lowerer::new().lower_typed_workspace(typed).ok());
            let opts = ProofOptions {
                cache_path: self.proof_cache_path(),
                record_trace: true,
                ..ProofOptions::default()
            };
            fol_proof::front::check(input, lowered.as_ref(), &opts)
        })
    }

    /// Runs the cached proof pass and attaches `V100x` diagnostics for the
    /// analyzed document so `textDocument/publishDiagnostics` reports live proof errors.
    pub(super) fn collect_proof_diagnostics(&mut self) {
        let Some(input) = self.proof_input.clone() else {
            return;
        };
        let Some(analyzed_path) = self.analyzed_path.clone() else {
            return;
        };
        let target_path = analyzed_path.to_string_lossy().to_string();
        let source_path = self.source_document_path.to_string_lossy().to_string();
        let outcome = self.proof_outcome(&input);
        let mut new_diags = Vec::new();
        for pd in &outcome.diagnostics {
            if pd.file == target_path || pd.file == source_path {
                new_diags.push(pd.to_diagnostic());
            }
        }
        let admit_warnings = admit_warning_diagnostics(&input, outcome, &target_path, &source_path);
        for diag in new_diags {
            self.diagnostics.push(diagnostic_to_lsp(&diag));
        }
        self.diagnostics.extend(admit_warnings);
    }

    /// Hover on a tactic inside `prf { ... }` showing goal state before and after.
    pub(super) fn hover_proof_tactic_at(
        &self,
        position: LspPosition,
    ) -> Option<super::types::LspHover> {
        let goals = self.proof_goals_at(position)?;
        if goals.goals_before.is_empty() && goals.goals_after.is_empty() {
            return None;
        }
        let mut sections = Vec::new();
        sections.push(format!(
            "**Proof tactic** (`{}` · `{}`)",
            goals.theorem, goals.status
        ));
        if !goals.goals_before.is_empty() {
            let before = goals
                .goals_before
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let hyps = g
                        .hypotheses
                        .iter()
                        .map(|h| format!("  {}: {}", h.names, h.ty))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if hyps.is_empty() {
                        format!("Goal {}:\n  ⊢ {}", i + 1, g.target)
                    } else {
                        format!("Goal {}:\n{hyps}\n  ⊢ {}", i + 1, g.target)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("**Before:**\n```fol\n{before}\n```"));
        }
        if goals.goals_after.is_empty() && goals.status == "proved" {
            sections.push("**After:** `✓ QED` (all goals discharged)".to_string());
        } else if !goals.goals_after.is_empty() {
            let after = goals
                .goals_after
                .iter()
                .enumerate()
                .map(|(i, g)| format!("Goal {}:\n  ⊢ {}", i + 1, g.target))
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("**After:**\n```fol\n{after}\n```"));
        }
        Some(super::types::LspHover {
            contents: sections.join("\n\n"),
            range: None,
        })
    }

    /// The goals before and after the tactic at `position` (0-based line,
    /// character column), or `None` outside every theorem of the analyzed document.
    pub(super) fn proof_goals_at(&self, position: LspPosition) -> Option<LspProofGoals> {
        let input = self.proof_input.as_ref()?;
        let path = self.analyzed_path.as_ref()?.to_string_lossy().to_string();
        let source = input.sources.get(&path)?;
        let offset = source.offset(position.line as usize + 1, position.character as usize + 1);
        let decl =
            input.decls.iter().find(|decl| {
                decl.module.file == path
                    && decl.module.decls.first().is_some_and(|d| {
                        matches!(d.kind, DeclKind::Thm(_)) && d.span.contains(offset)
                    })
            })?;
        let outcome = self.proof_outcome(input);
        let active_outcome = self.traced_proof_outcome(input, outcome, &decl.path);
        let (before, after) = active_outcome
            .session
            .as_ref()?
            .goals_before_and_after(&decl.path, offset)
            .unwrap_or_default();
        let status = match outcome.theorems().find(|v| v.path == decl.path) {
            Some(v) if v.accepted => "proved",
            _ if first_error(outcome, decl).is_some() => "failed",
            _ => "open",
        }
        .to_string();
        let goals_before = convert_goals(&before);
        let goals_after = convert_goals(&after);
        Some(LspProofGoals {
            theorem: decl.path.clone(),
            rendered: fol_proof::tactic::render_goals(&before),
            goals: goals_before.clone(),
            goals_before,
            goals_after,
            status,
        })
    }

    fn traced_proof_outcome<'a>(
        &'a self,
        input: &ProofInput,
        outcome: &'a ProofOutcome,
        decl_path: &str,
    ) -> &'a ProofOutcome {
        let needs_trace = outcome
            .session
            .as_ref()
            .and_then(|s| s.record(decl_path))
            .is_some_and(|r| r.cached && r.trace.is_empty());
        if needs_trace {
            self.proof_outcome.get_or_init_traced(|| {
                let lowered = self
                    .typed_workspace
                    .clone()
                    .and_then(|typed| fol_lower::Lowerer::new().lower_typed_workspace(typed).ok());
                let opts = ProofOptions {
                    cache_path: None,
                    record_trace: true,
                    ..ProofOptions::default()
                };
                fol_proof::front::check(input, lowered.as_ref(), &opts)
            })
        } else {
            outcome
        }
    }

    /// Live end-of-line proof goal inlay hints on tactic lines inside `prf { ... }`.
    pub(super) fn proof_goal_inlay_hints(
        &self,
        document: &EditorDocument,
        range: LspRange,
    ) -> Vec<LspInlayHint> {
        let Some(input) = self.proof_input.as_ref() else {
            return Vec::new();
        };
        let Some(analyzed_path) = self.analyzed_path.as_ref() else {
            return Vec::new();
        };
        let path = analyzed_path.to_string_lossy().to_string();
        let Some(source) = input.sources.get(&path) else {
            return Vec::new();
        };
        let outcome = self.proof_outcome(input);
        let lines: Vec<&str> = document.text.split('\n').collect();
        let mut hints = Vec::new();

        for decl in &input.decls {
            if decl.module.file != path {
                continue;
            }
            let Some(first_decl) = decl.module.decls.first() else {
                continue;
            };
            if !matches!(first_decl.kind, DeclKind::Thm(_)) {
                continue;
            }
            let start_line = byte_offset_to_line(&source.text, first_decl.span.start as usize);
            let end_line = byte_offset_to_line(&source.text, first_decl.span.end as usize);
            if end_line < range.start.line || start_line > range.end.line {
                continue;
            }
            let active = self.traced_proof_outcome(input, outcome, &decl.path);
            let Some(record) = active.session.as_ref().and_then(|s| s.record(&decl.path)) else {
                continue;
            };
            if record.trace.is_empty() {
                continue;
            }
            let mut per_line: std::collections::BTreeMap<u32, usize> =
                std::collections::BTreeMap::new();
            for (idx, entry) in record.trace.iter().enumerate() {
                if entry.goals.is_empty() {
                    continue;
                }
                let line = byte_offset_to_line(&source.text, entry.span.start as usize);
                if line >= range.start.line && line <= range.end.line {
                    per_line.insert(line, idx);
                }
            }
            for (line, idx) in per_line {
                let line_len = lines
                    .get(line as usize)
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
                    .unwrap_or(0);
                let after = record
                    .trace
                    .get(idx + 1)
                    .map(|next| next.goals.as_slice())
                    .unwrap_or(&[]);
                let (label, tooltip) = if after.is_empty() && record.accepted {
                    (
                        "✓ QED".to_string(),
                        Some("All proof goals discharged".to_string()),
                    )
                } else if after.is_empty() {
                    let before = &record.trace[idx].goals;
                    if before.is_empty() {
                        continue;
                    }
                    let rendered = fol_proof::tactic::render_goals(before);
                    (format_goal_summary(before), Some(rendered))
                } else {
                    let rendered = fol_proof::tactic::render_goals(after);
                    (format_goal_summary(after), Some(rendered))
                };
                hints.push(LspInlayHint {
                    position: LspPosition {
                        line,
                        character: line_len,
                    },
                    label,
                    kind: None,
                    tooltip,
                    text_edits: Vec::new(),
                    padding_left: true,
                    padding_right: false,
                });
            }
        }
        hints
    }

    /// Quick-fix code actions for proof failures (`V1002`, `V1004`, `V1005`) at `range`.
    pub(super) fn proof_code_actions(
        &self,
        uri: &str,
        range: crate::LspRange,
        requested_diagnostics: &[crate::LspDiagnostic],
    ) -> Vec<super::types::LspCodeAction> {
        let mut proof_diags: Vec<crate::LspDiagnostic> = self
            .diagnostics
            .iter()
            .filter(|diag| matches!(diag.code.as_str(), "V1002" | "V1004" | "V1005"))
            .cloned()
            .collect();
        if proof_diags.is_empty() {
            if let (Some(input), Some(analyzed_path)) =
                (self.proof_input.as_ref(), self.analyzed_path.as_ref())
            {
                let target_path = analyzed_path.to_string_lossy();
                let source_path = self.source_document_path.to_string_lossy();
                let outcome = self.proof_outcome(input);
                for pd in &outcome.diagnostics {
                    if pd.file == target_path.as_ref() || pd.file == source_path.as_ref() {
                        let lsp_diag = diagnostic_to_lsp(&pd.to_diagnostic());
                        if matches!(lsp_diag.code.as_str(), "V1002" | "V1004" | "V1005") {
                            proof_diags.push(lsp_diag);
                        }
                    }
                }
            }
        }
        let mut actions = Vec::new();
        for diag in &proof_diags {
            let overlaps = !(diag.range.end.line < range.start.line
                || range.end.line < diag.range.start.line
                || (diag.range.end.line == range.start.line
                    && diag.range.end.character < range.start.character)
                || (range.end.line == diag.range.start.line
                    && range.end.character < diag.range.start.character));
            if !overlaps {
                continue;
            }
            if !requested_diagnostics.is_empty()
                && !requested_diagnostics
                    .iter()
                    .any(|req| req.code == diag.code && req.range == diag.range)
            {
                continue;
            }
            let insert_pos = diag.range.start;
            let insert_range = crate::LspRange {
                start: insert_pos,
                end: insert_pos,
            };
            let push_action =
                |out: &mut Vec<super::types::LspCodeAction>, title: String, new_text: String| {
                    let mut changes = std::collections::BTreeMap::new();
                    changes.insert(
                        uri.to_string(),
                        vec![crate::LspTextEdit {
                            range: insert_range,
                            new_text,
                        }],
                    );
                    out.push(super::types::LspCodeAction {
                        title,
                        kind: "quickfix".to_string(),
                        diagnostics: vec![diag.clone()],
                        is_preferred: None,
                        edit: super::types::LspWorkspaceEdit { changes },
                    });
                };
            push_action(
                &mut actions,
                "Insert `admit;` placeholder".to_string(),
                "admit;\n".to_string(),
            );
            if let Some(goals) = self.proof_goals_at(insert_pos) {
                if let Some(first) = goals.goals_before.first() {
                    if first.target.contains("==") {
                        push_action(
                            &mut actions,
                            "Try closing goal with `rfl;`".to_string(),
                            "rfl;\n".to_string(),
                        );
                    }
                    if first.target.contains('+')
                        || first.target.contains('-')
                        || first.target.contains("<=")
                        || first.target.contains(">=")
                        || first.target.contains('<')
                        || first.target.contains('>')
                    {
                        push_action(
                            &mut actions,
                            "Try linear arithmetic with `lia;`".to_string(),
                            "lia;\n".to_string(),
                        );
                    }
                    if first.target.contains("->") {
                        push_action(
                            &mut actions,
                            "Introduce hypothesis with `fix h;`".to_string(),
                            "fix h;\n".to_string(),
                        );
                    }
                    for hyp in &first.hypotheses {
                        let first_name = hyp
                            .names
                            .split(',')
                            .next()
                            .map(str::trim)
                            .unwrap_or_default();
                        if first_name.is_empty() || first_name == "_" {
                            continue;
                        }
                        if hyp.ty == "bol" {
                            push_action(
                                &mut actions,
                                format!("Split `{first_name}` with `cas {first_name}`"),
                                format!(
                                    "cas {first_name} {{\n    is true -> {{ admit; }};\n    is false -> {{ admit; }};\n}};\n"
                                ),
                            );
                            break;
                        } else if hyp.ty.starts_with("lst[") {
                            push_action(
                                &mut actions,
                                format!("Induct on `{first_name}` with `ind {first_name}`"),
                                format!(
                                    "ind {first_name} {{\n    is nil -> {{ admit; }};\n    is cons(h, t, ih) -> {{ admit; }};\n}};\n"
                                ),
                            );
                            break;
                        } else if hyp.ty.starts_with("opt[") {
                            push_action(
                                &mut actions,
                                format!("Split `{first_name}` with `cas {first_name}`"),
                                format!(
                                    "cas {first_name} {{\n    is non -> {{ admit; }};\n    is som(v) -> {{ admit; }};\n}};\n"
                                ),
                            );
                            break;
                        } else if let Some(arms) = self.entry_cas_arms_for_type_name(&hyp.ty) {
                            push_action(
                                &mut actions,
                                format!("Split `{first_name}` with exhaustive `cas`"),
                                format!("cas {first_name} {{\n{arms}}};\n"),
                            );
                            break;
                        }
                    }
                }
            }
        }
        actions
    }

    fn entry_cas_arms_for_type_name(&self, type_name: &str) -> Option<String> {
        let (package, program) = self.current_resolved_package()?;
        let typed_program = &self
            .typed_workspace
            .as_ref()?
            .package(&package.identity)?
            .program;
        let base_name = type_name.split('[').next().unwrap_or(type_name).trim();
        let sym = program
            .all_symbols()
            .find(|s| matches!(s.kind, fol_resolver::SymbolKind::Type) && s.name == base_name)?;
        let type_id = typed_program.typed_symbol(sym.id)?.declared_type?;
        if let Some(layout) = typed_program.entry_layout(type_id) {
            if !layout.is_empty() {
                let mut arms = String::new();
                for variant in layout {
                    if variant.payload.is_some() {
                        arms.push_str(&format!("    is {}(v) -> {{ admit; }};\n", variant.name));
                    } else {
                        arms.push_str(&format!("    is {} -> {{ admit; }};\n", variant.name));
                    }
                }
                return Some(arms);
            }
        }
        if let Some(fol_typecheck::CheckedType::Entry { variants }) =
            typed_program.type_table().get(type_id)
        {
            if !variants.is_empty() {
                let mut arms = String::new();
                for (name, payload) in variants {
                    if payload.is_some() {
                        arms.push_str(&format!("    is {name}(v) -> {{ admit; }};\n"));
                    } else {
                        arms.push_str(&format!("    is {name} -> {{ admit; }};\n"));
                    }
                }
                return Some(arms);
            }
        }
        None
    }

    /// In-scope proof hypotheses from the goal at `position`, for completions inside `prf { ... }`.
    pub(super) fn proof_hypothesis_completion_items(
        &self,
        position: LspPosition,
    ) -> Vec<EditorCompletionItem> {
        let Some(goals) = self.proof_goals_at(position) else {
            return Vec::new();
        };
        let Some(goal) = goals.goals_before.first() else {
            return Vec::new();
        };
        let mut items = Vec::new();
        for hyp in &goal.hypotheses {
            for name in hyp.names.split(", ") {
                let name = name.trim();
                if !name.is_empty() && name != "_" {
                    items.push(EditorCompletionItem {
                        label: name.to_string(),
                        kind: 6,
                        detail: Some(format!("hypothesis: {}", hyp.ty)),
                        insert_text: None,
                    });
                }
            }
        }
        items
    }

    /// Contract and proof-optimization status suffix for an exec routine hover.
    pub(super) fn routine_proof_hover_suffix(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<String> {
        let input = self.proof_input.as_ref()?;
        let outcome = self.proof_outcome(input);
        let name = symbol.name.as_str();
        let matches_path = |path: &str| path == name || path.rsplit("::").next() == Some(name);
        if outcome
            .verified_total_routines
            .iter()
            .any(|p| matches_path(p))
        {
            return Some(" — verified total (proof-opt eligible)".to_string());
        }
        if outcome
            .verified_guarded_routines
            .iter()
            .any(|p| matches_path(p))
        {
            return Some(" — verified guarded contract".to_string());
        }
        if input
            .trusted_asm_contracts
            .iter()
            .any(|c| matches_path(&c.routine))
        {
            return Some(" — trusted asm contract".to_string());
        }
        None
    }

    pub(super) fn routine_contract_code_lens_title(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<String> {
        let input = self.proof_input.as_ref()?;
        let outcome = self.proof_outcome(input);
        let name = symbol.name.as_str();
        let matches_path = |path: &str| path == name || path.rsplit("::").next() == Some(name);
        if outcome
            .verified_total_routines
            .iter()
            .any(|p| matches_path(p))
        {
            return Some("⚡ Verified Total (proof-opt)".to_string());
        }
        if outcome
            .verified_guarded_routines
            .iter()
            .any(|p| matches_path(p))
        {
            return Some("🔒 Guarded Contract".to_string());
        }
        if input
            .trusted_asm_contracts
            .iter()
            .any(|c| matches_path(&c.routine))
        {
            return Some("🛡 Trusted Asm Contract".to_string());
        }
        None
    }

    pub(super) fn theorem_code_lens_title(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<String> {
        let input = self.proof_input.as_ref()?;
        let origin = symbol.origin.as_ref()?;
        let file = origin.file.as_deref()?;
        let source = input.sources.get(file)?;
        let offset = source.offset(origin.line, origin.column);
        let decl = input
            .decls
            .iter()
            .find(|decl| {
                decl.module.file == file
                    && decl.module.decls.first().is_some_and(|d| {
                        matches!(d.kind, DeclKind::Thm(_)) && d.span.contains(offset)
                    })
            })
            .or_else(|| {
                input.decls.iter().find(|decl| {
                    decl.module.file == file
                        && decl.module.decls.first().is_some_and(|d| {
                            matches!(d.kind, DeclKind::Thm(_)) && d.name().text == symbol.name
                        })
                })
            })?;
        let outcome = self.proof_outcome(input);
        let verdict = outcome.theorems().find(|v| v.path == decl.path);
        let title = match verdict {
            Some(v) if v.accepted && v.assumed => "⚠ Assumed (thm[axm])".to_string(),
            Some(v) if v.accepted && v.axioms.iter().any(|a| a.contains("admit")) => {
                "⚠ Admitted (incomplete proof)".to_string()
            }
            Some(v) if v.accepted && v.axioms.is_empty() => "✓ Proved (0 axioms)".to_string(),
            Some(v) if v.accepted => format!("✓ Proved (axioms: {})", v.axioms.join(", ")),
            _ => "✗ Proof failed".to_string(),
        };
        Some(title)
    }

    /// The hover of a theorem: its header and statement as written, then
    /// whether it is proved and which axioms it rests on.
    pub(super) fn hover_for_theorem(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<String> {
        let input = self.proof_input.as_ref()?;
        let origin = symbol.origin.as_ref()?;
        let file = origin.file.as_deref()?;
        let source = input.sources.get(file)?;
        let offset = source.offset(origin.line, origin.column);
        let decl = input
            .decls
            .iter()
            .find(|decl| {
                decl.module.file == file
                    && decl.module.decls.first().is_some_and(|d| {
                        matches!(d.kind, DeclKind::Thm(_)) && d.span.contains(offset)
                    })
            })
            .or_else(|| {
                input.decls.iter().find(|decl| {
                    decl.module.file == file
                        && decl.module.decls.first().is_some_and(|d| {
                            matches!(d.kind, DeclKind::Thm(_)) && d.name().text == symbol.name
                        })
                })
            })?;
        let header = theorem_header(source, decl)?;
        let outcome = self.proof_outcome(input);
        let verdict = outcome.theorems().find(|v| v.path == decl.path);
        let status = match verdict {
            Some(v) if v.accepted && v.assumed => "assumed (`thm[axm]`)".to_string(),
            Some(v) if v.accepted && v.axioms.iter().any(|a| a.contains("admit")) => {
                "admitted (incomplete proof via `admit;`)".to_string()
            }
            Some(v) if v.accepted && v.axioms.is_empty() => "proved; axioms: none".to_string(),
            Some(v) if v.accepted => format!("proved; axioms: {}", v.axioms.join(", ")),
            _ => match first_error(outcome, decl) {
                Some(message) => format!("not proved: {message}"),
                None => "not proved".to_string(),
            },
        };
        Some(format!("theorem {header}\n{status}"))
    }
}

/// The first proof error reported inside `decl`'s source span.
fn first_error(outcome: &ProofOutcome, decl: &ProofDecl) -> Option<String> {
    let span = decl.module.decls.first()?.span;
    outcome
        .diagnostics
        .iter()
        .find(|d| d.file == decl.module.file && span.contains(d.error.span.start))
        .map(|d| d.error.to_string())
}

/// Header and statement of a theorem from its source text, collapsed to single spaces.
fn theorem_header(source: &SourceText, decl: &ProofDecl) -> Option<String> {
    let d = decl.module.decls.first()?;
    let start = (d.span.start as usize).min(source.text.len());
    let end = (d.span.end as usize).min(source.text.len());
    let raw = source.text.get(start..end)?;
    let text = strip_thm_head_prefix(raw);
    let colon = top_level_colon(text)?;
    let statement = &text[colon + 1..statement_end(text, colon + 1)];
    Some(format!(
        "{}: {}",
        collapse_layout(&text[..colon]),
        collapse_layout(statement)
    ))
}

fn strip_thm_head_prefix(raw: &str) -> &str {
    let rest = raw.trim_start();
    let rest = rest.strip_prefix("thm").unwrap_or(rest).trim_start();
    if let Some(after_open) = rest.strip_prefix('[') {
        let mut depth = 1usize;
        for (idx, ch) in after_open.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return after_open[idx + 1..].trim_start();
                    }
                }
                _ => {}
            }
        }
    }
    rest
}

/// The byte index of the first `:` outside brackets that is not part of `::`.
fn top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => {
                let paired = bytes.get(i + 1) == Some(&b':') || (i > 0 && bytes[i - 1] == b':');
                if !paired {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Where the statement that starts at `from` ends: before `= prf` or the
/// closing `;` outside brackets, or at the end of `text`.
fn statement_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return i,
            b'=' if depth == 0 => {
                let operator = (i > 0 && matches!(bytes[i - 1], b'=' | b'<' | b'>' | b'!'))
                    || matches!(bytes.get(i + 1), Some(b'=' | b'>'));
                if !operator && text[i + 1..].trim_start().starts_with("prf") {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn collapse_layout(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn byte_offset_to_line(text: &str, offset: usize) -> u32 {
    let clamped = offset.min(text.len());
    text.as_bytes()[..clamped]
        .iter()
        .filter(|&&b| b == b'\n')
        .count() as u32
}

fn byte_offset_to_position(text: &str, offset: usize) -> LspPosition {
    let clamped = offset.min(text.len());
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let character = prefix
        .rsplit('\n')
        .next()
        .map(|s| s.chars().count() as u32)
        .unwrap_or(0);
    LspPosition { line, character }
}

/// Emits Warning diagnostics (`V1009`) for every `admit;` placeholder inside admitted theorems.
pub(super) fn admit_warning_diagnostics(
    input: &ProofInput,
    outcome: &ProofOutcome,
    target_path: &str,
    source_path: &str,
) -> Vec<crate::LspDiagnostic> {
    let mut warnings = Vec::new();
    for decl in &input.decls {
        if decl.module.file != target_path && decl.module.file != source_path {
            continue;
        }
        let Some(verdict) = outcome.theorems().find(|v| v.path == decl.path) else {
            continue;
        };
        if !verdict.axioms.iter().any(|a| a.contains("admit")) {
            continue;
        }
        let Some(first_decl) = decl.module.decls.first() else {
            continue;
        };
        if !matches!(first_decl.kind, DeclKind::Thm(_)) {
            continue;
        }
        let Some(source) = input.sources.get(&decl.module.file) else {
            continue;
        };
        let start = (first_decl.span.start as usize).min(source.text.len());
        let end = (first_decl.span.end as usize).min(source.text.len());
        if start >= end {
            continue;
        }
        let slice = &source.text[start..end];
        let masked = crate::source_scan::mask_non_code(slice);
        for (rel, _) in masked.match_indices("admit") {
            let before_ok = rel == 0
                || !masked[..rel]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
            let after_ok = !masked[rel + 5..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if !before_ok || !after_ok {
                continue;
            }
            let abs_start = start + rel;
            let abs_end = abs_start + 5;
            warnings.push(crate::LspDiagnostic {
                code: "V1009".to_string(),
                severity: crate::LspDiagnosticSeverity::Warning,
                message: format!(
                    "theorem `{}` uses `admit;` (unverified proof hole)",
                    decl.path
                ),
                range: LspRange {
                    start: byte_offset_to_position(&source.text, abs_start),
                    end: byte_offset_to_position(&source.text, abs_end),
                },
                source: "fol".to_string(),
                related_information: Vec::new(),
            });
        }
    }
    warnings
}

fn truncate_goal_text(text: &str, max_chars: usize) -> String {
    let collapsed = collapse_layout(text);
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let prefix: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    format!("{prefix}…")
}

fn format_goal_summary(goals: &[fol_proof::tactic::GoalView]) -> String {
    let Some(first) = goals.first() else {
        return "✓ QED".to_string();
    };
    let target = truncate_goal_text(&first.target, 64);
    if goals.len() == 1 {
        format!("⊢ {target}")
    } else {
        format!("{} goals: ⊢ {target}", goals.len())
    }
}

#[cfg(test)]
mod tests {
    use super::{statement_end, top_level_colon};

    #[test]
    fn statement_bounds_skip_parameter_colons_and_comparison_operators() {
        let text = "le(a, b: int): a <= b and a == a -> a >= 0 = prf { lia; };";
        let colon = top_level_colon(text).unwrap();
        assert_eq!(&text[..colon], "le(a, b: int)");
        let end = statement_end(text, colon + 1);
        assert_eq!(text[colon + 1..end].trim(), "a <= b and a == a -> a >= 0");
    }

    #[test]
    fn statement_bounds_stop_at_an_axiom_terminator() {
        let text = "em: all p: prp, p or not p;";
        let colon = top_level_colon(text).unwrap();
        let end = statement_end(text, colon + 1);
        assert_eq!(text[colon + 1..end].trim(), "all p: prp, p or not p");
    }

    #[test]
    fn statement_bounds_skip_qualified_paths() {
        let text = "t(v: int): std::nums::sign_int(v) == 1 = prf { evl; };";
        let colon = top_level_colon(text).unwrap();
        let end = statement_end(text, colon + 1);
        assert_eq!(text[colon + 1..end].trim(), "std::nums::sign_int(v) == 1");
    }

    #[test]
    fn proof_cache_path_prefers_xdg_then_home_then_private_temp() {
        let pkg = std::path::Path::new("/tmp/sample-pkg");
        let temp = fol_testkit::TempFixture::new("proof_cache_fallback");
        std::fs::create_dir_all(temp.path()).unwrap();

        let xdg_path = super::lsp_proof_cache_path_with_env(
            pkg,
            Some(std::ffi::OsString::from("/custom/xdg")),
            Some(std::ffi::OsString::from("/custom/home")),
            temp.path(),
        );
        assert!(xdg_path.starts_with("/custom/xdg/fol/proof"));

        let home_path = super::lsp_proof_cache_path_with_env(
            pkg,
            None,
            Some(std::ffi::OsString::from("/custom/home")),
            temp.path(),
        );
        assert!(home_path.starts_with("/custom/home/.cache/fol/proof"));

        let temp_path = super::lsp_proof_cache_path_with_env(pkg, None, None, temp.path());
        assert!(temp_path.starts_with(temp.path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let cache_dir = temp_path.parent().unwrap().parent().unwrap();
            let uid_suffix = format!("fol-editor-proof-cache-{}", super::current_effective_uid());
            assert_eq!(
                cache_dir.file_name().and_then(|n| n.to_str()),
                Some(uid_suffix.as_str())
            );
            let mode = std::fs::metadata(cache_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }
}
