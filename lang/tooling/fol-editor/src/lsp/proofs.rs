//! Proof support for the language server: `fol/goals` and theorem hover.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use fol_diagnostics::ToDiagnostic;
use fol_parser::ast::AstNode;
use fol_proof::error::ProofErrorKind;
use fol_proof::front::{ProofDecl, ProofInput, ProofOptions, ProofOutcome, SourceText};
use fol_proof::pre::{DeclKind, Span, TacArgKind, Tactic};
use fol_proof::session::DeclRecord;
use fol_proof::tactic::GoalView;

use super::proof_flow::{After, Blocks};
use super::semantic::SemanticSnapshot;
use super::types::{LspInlayHint, LspProofGoal, LspProofGoals, LspProofHypothesis};
use crate::{diagnostic_to_lsp, EditorCompletionItem, EditorDocument, LspPosition, LspRange};

fn locked<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What is known of the proofs of one state of a package. The snapshots of
/// that state share it. While the server runs, only the proof worker adds to
/// it and everyone else reads what is there.
#[derive(Default)]
pub(super) struct ProofResults {
    outcome: OnceLock<ProofOutcome>,
    /// Traces of theorems that `outcome` accepted from the verdict cache.
    traced: Mutex<BTreeMap<String, Arc<DeclRecord>>>,
    cancel: Arc<AtomicBool>,
    is_scheduled: AtomicBool,
    is_awaited: AtomicBool,
}

impl std::fmt::Debug for ProofResults {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProofResults")
            .field(&self.outcome.get().is_some())
            .finish()
    }
}

impl ProofResults {
    /// Whether the verdicts are in.
    pub(super) fn are_checked(&self) -> bool {
        self.outcome.get().is_some()
    }

    /// Ends the pass that fills this in, because the package changed.
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Claims the task of having this filled in; true for the first caller.
    pub(super) fn schedule(&self) -> bool {
        !self.is_scheduled.swap(true, Ordering::Relaxed)
    }

    /// Whether an answer since the last call lacked something that the proof
    /// worker will add.
    pub(super) fn take_awaited(&self) -> bool {
        self.is_awaited.swap(false, Ordering::Relaxed)
    }
}

/// The traces of accepted theorems, kept from one state of a package to the
/// next so that an edit costs only the theorems it touches.
#[derive(Default)]
pub(crate) struct TraceStore(Mutex<BTreeMap<(String, String), KeptTrace>>);

struct KeptTrace {
    text: String,
    record: DeclRecord,
}

impl TraceStore {
    fn keep(&self, input: &ProofInput, decl: &ProofDecl, record: &DeclRecord) {
        let Some(text) = source_of(input, decl).filter(|_| record.accepted) else {
            return;
        };
        locked(&self.0).insert(
            (decl.module.file.clone(), decl.path.clone()),
            KeptTrace {
                text: text.to_string(),
                record: record.clone(),
            },
        );
    }

    /// The trace of `decl` from before, when neither its text nor anything it
    /// names has changed.
    fn find(&self, input: &ProofInput, decl: &ProofDecl, now: &DeclRecord) -> Option<DeclRecord> {
        let kept = locked(&self.0);
        let found = kept.get(&(decl.module.file.clone(), decl.path.clone()))?;
        if found.record.fingerprint != now.fingerprint || source_of(input, decl)? != found.text {
            return None;
        }
        let shift = i64::from(now.span.start) - i64::from(found.record.span.start);
        Some(found.record.clone().moved(shift))
    }
}

fn source_of<'a>(input: &'a ProofInput, decl: &ProofDecl) -> Option<&'a str> {
    let span = decl.module.decls.first()?.span;
    let source = input.sources.get(&decl.module.file)?;
    source.text.get(span.start as usize..span.end as usize)
}

/// The record of a theorem, from the pass that checked it or a later trace.
enum TracedRecord<'a> {
    Checked(&'a DeclRecord),
    Traced(Arc<DeclRecord>),
}

impl std::ops::Deref for TracedRecord<'_> {
    type Target = DeclRecord;

    fn deref(&self) -> &DeclRecord {
        match self {
            Self::Checked(record) => record,
            Self::Traced(record) => record,
        }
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
    fn run_proofs(&self, input: &ProofInput, trace: BTreeSet<String>) -> Option<ProofOutcome> {
        let typed = self.typed_workspace.clone();
        let lowered =
            typed.and_then(|typed| fol_lower::Lowerer::new().lower_typed_workspace(typed).ok());
        let opts = ProofOptions {
            cache_path: self
                .source_package_root
                .as_deref()
                .map(lsp_proof_cache_path),
            record_trace: true,
            trace,
            cancel: Some(Arc::clone(&self.proofs.cancel)),
            ..ProofOptions::default()
        };
        if self.proofs.is_cancelled() {
            return None;
        }
        let outcome = fol_proof::front::check(input, lowered.as_ref(), &opts);
        (!self.proofs.is_cancelled()).then_some(outcome)
    }

    /// Checks every erased declaration of the package, once for all snapshots
    /// of its state. The persistent verdict cache lets untouched theorems
    /// replay. Returns whether the verdicts are in.
    pub(super) fn check_proofs(&self, store: Option<&TraceStore>) -> bool {
        if self.proofs.are_checked() {
            return true;
        }
        let Some(input) = self.proof_input.as_ref().filter(|_| !self.has_type_errors) else {
            return false;
        };
        let Some(outcome) = self.run_proofs(input, BTreeSet::new()) else {
            return false;
        };
        if let (Some(store), Some(session)) = (store, outcome.session.as_ref()) {
            for decl in input.decls.iter().filter(|decl| is_theorem(decl)) {
                let Some(record) = session.record(&decl.path) else {
                    continue;
                };
                if !record.lacks_trace() {
                    store.keep(input, decl, record);
                } else if let Some(trace) = store.find(input, decl, record) {
                    locked(&self.proofs.traced).insert(decl.path.clone(), Arc::new(trace));
                }
            }
        }
        let _ = self.proofs.outcome.set(outcome);
        true
    }

    /// Runs the theorems of this document that were accepted from the verdict
    /// cache, all in one pass, to learn their goals.
    pub(super) fn trace_proofs(&self, store: Option<&TraceStore>) {
        let Some(input) = self
            .proof_input
            .as_ref()
            .filter(|_| self.proofs.are_checked())
        else {
            return;
        };
        let missing: BTreeSet<String> = self
            .own_theorems(input)
            .filter(|decl| self.lacks_goals(decl))
            .map(|decl| decl.path.clone())
            .collect();
        if missing.is_empty() {
            return;
        }
        let Some(traced) = self.run_proofs(input, missing.clone()) else {
            return;
        };
        for decl in self.own_theorems(input) {
            let session = traced
                .session
                .as_ref()
                .filter(|_| missing.contains(&decl.path));
            let Some(record) = session.and_then(|session| session.record(&decl.path)) else {
                continue;
            };
            if let Some(store) = store {
                store.keep(input, decl, record);
            }
            locked(&self.proofs.traced).insert(decl.path.clone(), Arc::new(record.clone()));
        }
    }

    fn own_theorems<'a>(&self, input: &'a ProofInput) -> impl Iterator<Item = &'a ProofDecl> {
        let path = self
            .analyzed_path
            .as_ref()
            .map(|path| path.to_string_lossy().to_string());
        input
            .decls
            .iter()
            .filter(move |decl| Some(&decl.module.file) == path.as_ref() && is_theorem(decl))
    }

    /// The verdicts, or `None` while the proof worker still looks for them.
    pub(super) fn proof_outcome(&self) -> Option<&ProofOutcome> {
        if !self.proofs_are_deferred {
            self.check_proofs(None);
        }
        self.proofs.outcome.get()
    }

    /// Notes that an answer waits for the verdicts, if they are still due.
    pub(super) fn await_verdicts(&self) {
        if self.proof_input.is_some() {
            self.awaited_proof_outcome();
        }
    }

    fn await_proofs(&self) {
        self.proofs.is_awaited.store(true, Ordering::Relaxed);
    }

    fn awaited_proof_outcome(&self) -> Option<&ProofOutcome> {
        let found = self.proof_outcome();
        if found.is_none() && !self.has_type_errors {
            self.await_proofs();
        }
        found
    }

    /// The record of `decl` with its goals, or `None` while the proof worker
    /// still looks for them.
    fn proof_record(&self, decl: &ProofDecl) -> Option<TracedRecord<'_>> {
        self.proof_outcome();
        if self.lacks_goals(decl) && !self.has_type_errors {
            if self.proofs_are_deferred {
                self.await_proofs();
            } else {
                self.trace_proofs(None);
            }
        }
        let outcome = self.proofs.outcome.get()?;
        let record = outcome.session.as_ref()?.record(&decl.path)?;
        if !record.lacks_trace() {
            return Some(TracedRecord::Checked(record));
        }
        let traced = locked(&self.proofs.traced).get(&decl.path).cloned()?;
        Some(TracedRecord::Traced(traced))
    }

    /// Whether checking or tracing `decl` would tell more about its goals.
    fn lacks_goals(&self, decl: &ProofDecl) -> bool {
        let Some(outcome) = self.proofs.outcome.get() else {
            return true;
        };
        let session = outcome.session.as_ref();
        let record = session.and_then(|session| session.record(&decl.path));
        record.is_some_and(DeclRecord::lacks_trace)
            && !locked(&self.proofs.traced).contains_key(&decl.path)
    }

    /// Whether the goals of every theorem of this document are known.
    pub(super) fn has_goals(&self) -> bool {
        self.proof_input.as_ref().is_none_or(|input| {
            self.proofs.are_checked()
                && !self.own_theorems(input).any(|decl| self.lacks_goals(decl))
        })
    }

    /// How many theorems the package has verdicts for.
    pub(super) fn verified_theorems(&self) -> Option<usize> {
        let outcome = self.proofs.outcome.get()?;
        Some(outcome.theorems().count())
    }

    /// What the proof pass has to say, by source file: `V100x` errors and a
    /// warning at every `admit;`.
    pub(super) fn proof_diagnostics(&self) -> BTreeMap<String, Vec<crate::LspDiagnostic>> {
        let mut found: BTreeMap<String, Vec<crate::LspDiagnostic>> = BTreeMap::new();
        let (Some(input), Some(outcome)) = (self.proof_input.as_ref(), self.proof_outcome()) else {
            return found;
        };
        for diagnostic in &outcome.diagnostics {
            let file = self.map_analyzed_file_to_source(&diagnostic.file);
            let converted = diagnostic_to_lsp(&diagnostic.to_diagnostic());
            found.entry(file).or_default().push(converted);
        }
        for (file, warning) in admit_warning_diagnostics(input, outcome) {
            let file = self.map_analyzed_file_to_source(&file);
            found.entry(file).or_default().push(warning);
        }
        found
    }

    /// Hover on a tactic inside `prf { ... }` showing goal state before and after.
    pub(super) fn hover_proof_tactic_at(
        &self,
        position: LspPosition,
    ) -> Option<super::types::LspHover> {
        let input = self.proof_input.as_ref()?;
        let path = self.analyzed_path.as_ref()?.to_string_lossy();
        let source = input.sources.get(path.as_ref())?;
        let offset = source.offset(position.line as usize + 1, position.character as usize + 1);
        self.own_theorems(input)
            .find_map(|decl| match &decl.module.decls.first()?.kind {
                DeclKind::Thm(thm) => tactic_at(&thm.proof.as_ref()?.tactics, offset),
                _ => None,
            })?;
        let (goals, closes_arm) = self.proof_step_at(position)?;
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
        if closes_arm {
            sections.push("**After:** `✓` (this case is closed)".to_string());
        } else if goals.goals_after.is_empty() && goals.status == "proved" {
            sections.push("**After:** `✓ QED` (all goals discharged)".to_string());
        } else if !goals.goals_after.is_empty() {
            let after = goals
                .goals_after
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
            sections.push(format!("**After:**\n```fol\n{after}\n```"));
        }
        Some(super::types::LspHover {
            contents: sections.join("\n\n"),
            range: None,
        })
    }

    /// The goals before and after the tactic at `position` (0-based line,
    /// character column), or `None` outside every theorem of the analyzed
    /// document and while the proof worker still looks for them.
    pub(super) fn proof_goals_at(&self, position: LspPosition) -> Option<LspProofGoals> {
        self.proof_step_at(position).map(|(goals, _)| goals)
    }

    /// The goals around the tactic at `position`, and whether it closes the
    /// `cas` arm that it stands in.
    fn proof_step_at(&self, position: LspPosition) -> Option<(LspProofGoals, bool)> {
        let input = self.proof_input.as_ref()?;
        let path = self.analyzed_path.as_ref()?.to_string_lossy().to_string();
        let source = input.sources.get(&path)?;
        let offset = source.offset(position.line as usize + 1, position.character as usize + 1);
        let decl = self.own_theorems(input).find(|decl| {
            let first = decl.module.decls.first();
            first.is_some_and(|d| d.span.contains(offset))
        })?;
        let record = self.proof_record(decl);
        let outcome = self.proof_outcome()?;
        if record.is_none() && self.proofs_are_deferred {
            return None;
        }
        let (mut before, mut after, mut closes_arm) = (Vec::new(), Vec::new(), false);
        if let Some((record, step)) = record
            .as_ref()
            .and_then(|record| Some((record, record.step_at(offset)?)))
        {
            before = record.trace[step].goals.clone();
            if !record.trace[step].tactic.is_empty() {
                let blocks = Blocks::of(&source.text);
                match super::proof_flow::after(&record.trace, step, &blocks) {
                    After::Goals(goals) => after = goals.into_iter().cloned().collect(),
                    After::ArmClosed => closes_arm = true,
                    // A refused proof can stop in the middle of an arm.
                    After::End { in_arm } => closes_arm = in_arm && record.accepted,
                }
            }
        }
        let status = match outcome.theorems().find(|v| v.path == decl.path) {
            Some(v) if v.accepted && v.assumed => "assumed",
            Some(v) if v.accepted && v.axioms.iter().any(|a| a.contains("admit")) => "admitted",
            Some(v) if v.accepted => "proved",
            _ if first_error(outcome, decl).is_some() => "failed",
            _ => "open",
        }
        .to_string();
        let goals_before = convert_goals(&before);
        let goals_after = convert_goals(&after);
        let goals = LspProofGoals {
            theorem: decl.path.clone(),
            rendered: fol_proof::tactic::render_goals(&before),
            goals: goals_before.clone(),
            goals_before,
            goals_after,
            status,
        };
        Some((goals, closes_arm))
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
        let lines: Vec<&str> = document.text.split('\n').collect();
        let mut blocks_of = BTreeMap::new();
        let mut hints = Vec::new();

        for decl in self.own_theorems(input) {
            let (Some(source), Some(first_decl)) = (
                input.sources.get(&decl.module.file),
                decl.module.decls.first(),
            ) else {
                continue;
            };
            let line_of = |offset: u32| source.position(offset).0.saturating_sub(1) as u32;
            let blocks = blocks_of
                .entry(&decl.module.file)
                .or_insert_with(|| Blocks::of(&source.text));
            if line_of(first_decl.span.end) < range.start.line
                || line_of(first_decl.span.start) > range.end.line
            {
                continue;
            }
            let Some(record) = self.proof_record(decl) else {
                continue;
            };
            let is_admitted = self.proof_outcome().is_some_and(|outcome| {
                outcome
                    .theorems()
                    .find(|v| v.path == decl.path)
                    .is_some_and(|v| v.axioms.iter().any(|a| a.contains("admit")))
            });
            let mut per_line: BTreeMap<u32, usize> = BTreeMap::new();
            for (idx, entry) in record.trace.iter().enumerate() {
                if entry.goals.is_empty() {
                    continue;
                }
                let line = line_of(entry.span.start);
                if line >= range.start.line && line <= range.end.line {
                    let last = per_line.entry(line).or_insert(idx);
                    if record.trace[*last].span.start < entry.span.start {
                        *last = idx;
                    }
                }
            }
            for (line, idx) in per_line {
                let line_len = lines
                    .get(line as usize)
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).chars().count() as u32)
                    .unwrap_or(0);
                let before = &record.trace[idx].goals;
                let admits = source.text[record.trace[idx].span.start as usize..]
                    .trim_start()
                    .starts_with("admit");
                let summary = |goals: &[fol_proof::tactic::GoalView]| {
                    (
                        format_goal_summary(goals),
                        Some(fol_proof::tactic::render_goals(goals)),
                    )
                };
                let (label, tooltip) = match super::proof_flow::after(&record.trace, idx, blocks) {
                    After::Goals(goals) => {
                        let goals: Vec<_> = goals.into_iter().cloned().collect();
                        summary(&goals)
                    }
                    After::End { .. } if !record.accepted => summary(before),
                    After::End { in_arm: false } if is_admitted => (
                        "⚠ admitted".to_string(),
                        Some("Proof relies on `admit`".to_string()),
                    ),
                    After::End { in_arm: false } => (
                        "✓ QED".to_string(),
                        Some("All proof goals discharged".to_string()),
                    ),
                    After::ArmClosed | After::End { in_arm: true } if admits => (
                        "⚠ admitted".to_string(),
                        Some("This case relies on `admit`".to_string()),
                    ),
                    After::ArmClosed | After::End { in_arm: true } => {
                        ("✓".to_string(), Some("This case is proved".to_string()))
                    }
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
        document: &EditorDocument,
        uri: &str,
        range: crate::LspRange,
        requested_diagnostics: &[crate::LspDiagnostic],
    ) -> Vec<super::types::LspCodeAction> {
        let (Some(input), Some(outcome), Some(path)) = (
            self.proof_input.as_ref(),
            self.proof_outcome(),
            self.analyzed_path.as_ref(),
        ) else {
            return Vec::new();
        };
        let path = path.to_string_lossy();
        let Some(source) = input.sources.get(path.as_ref()) else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        for found in outcome.diagnostics.iter().filter(|d| d.file == path) {
            let diag = diagnostic_to_lsp(&found.to_diagnostic());
            let is_wanted = requested_diagnostics.is_empty()
                || requested_diagnostics
                    .iter()
                    .any(|req| req.code == diag.code && req.range == diag.range);
            if !ranges_touch(diag.range, range) || !is_wanted {
                continue;
            }
            let mut offer = |title: String, edit: (LspRange, String), preferred: Option<bool>| {
                let edits = vec![crate::LspTextEdit {
                    range: edit.0,
                    new_text: edit.1,
                }];
                actions.push(super::types::LspCodeAction {
                    title,
                    kind: "quickfix".to_string(),
                    diagnostics: vec![diag.clone()],
                    is_preferred: preferred,
                    edit: super::types::LspWorkspaceEdit {
                        changes: BTreeMap::from([(uri.to_string(), edits)]),
                    },
                });
            };
            let start = found.error.span.start;
            let block = self.own_theorems(input).find_map(|decl| {
                let first = decl.module.decls.first()?;
                match &first.kind {
                    DeclKind::Thm(thm) if first.span.contains(start) => thm.proof.as_ref(),
                    _ => None,
                }
            });
            match &found.error.kind {
                ProofErrorKind::FuelExhausted { .. } => {
                    let lines: Vec<&str> = document
                        .text
                        .split('\n')
                        .map(|l| l.strip_suffix('\r').unwrap_or(l))
                        .collect();
                    let line = diag.range.start.line as usize;
                    if let Some((at, text, limit)) = find_v1005_limit_edit(&lines, line) {
                        let title = format!("Raise proof step limit to `lim = {limit}`");
                        offer(title, (at, text), Some(true));
                    }
                }
                ProofErrorKind::TacticFailed { goals, .. } => {
                    let Some(tactic) = block.and_then(|b| tactic_at(&b.tactics, start)) else {
                        continue;
                    };
                    let place = Replacement::of(source, tactic);
                    if goals.is_empty() {
                        let title = format!("Remove `{};`, no goals are left", tactic.name.text);
                        offer(title, (place.removal(source), String::new()), None);
                        continue;
                    }
                    for (title, tactics) in self.tactic_proposals(goals) {
                        if collapse_layout(&tactics) != collapse_layout(place.text) {
                            offer(title, (place.range, place.indented(&tactics)), None);
                        }
                    }
                }
                ProofErrorKind::UnsolvedGoals { goals } => {
                    let span = found.error.span;
                    let is_block =
                        block.is_some_and(|b| b.span == span || has_arm(&b.tactics, span));
                    let place = BlockEnd::find(source, span).filter(|_| is_block);
                    let Some(place) = place else {
                        continue;
                    };
                    for (title, tactics) in self.tactic_proposals(goals) {
                        offer(title, place.insertion(&tactics), None);
                    }
                }
                _ => {}
            }
        }
        actions
    }

    /// Titles and tactics that might make progress on the first of `goals`.
    fn tactic_proposals(&self, goals: &[GoalView]) -> Vec<(String, String)> {
        let mut found = vec![(
            "Insert `admit;` placeholder".to_string(),
            "admit;".to_string(),
        )];
        let Some(first) = goals.first() else {
            return found;
        };
        let conclusion = first.target.rsplit("->").next().unwrap_or(&first.target);
        if conclusion.contains("==") {
            let title = "Try closing goal with `rfl;`".to_string();
            found.push((title, "rfl;".to_string()));
        }
        let without_arrows = first.target.replace("->", "");
        if without_arrows.contains(['+', '-', '<', '>']) {
            let title = "Try linear arithmetic with `lia;`".to_string();
            found.push((title, "lia;".to_string()));
        }
        if first.target.contains("->") {
            let title = "Introduce hypothesis with `fix h;`".to_string();
            found.push((title, "fix h;".to_string()));
        }
        for (names, ty) in &first.hyps {
            let name = names.split(',').next().map(str::trim).unwrap_or_default();
            if name.is_empty() || name == "_" {
                continue;
            }
            let (title, tactic, arms) = if ty == "bol" {
                let arms = "    is true -> { admit; };\n    is false -> { admit; };\n".to_string();
                (format!("Split `{name}` with `cas {name}`"), "cas", arms)
            } else if ty.starts_with("lst[") {
                let arms = "    is nil -> { admit; };\n    is cons(h, t, ih) -> { admit; };\n";
                let title = format!("Induct on `{name}` with `ind {name}`");
                (title, "ind", arms.to_string())
            } else if ty.starts_with("opt[") {
                let arms = "    is non -> { admit; };\n    is som(v) -> { admit; };\n".to_string();
                (format!("Split `{name}` with `cas {name}`"), "cas", arms)
            } else if let Some(arms) = self.entry_cas_arms_for_type_name(ty) {
                (format!("Split `{name}` with exhaustive `cas`"), "cas", arms)
            } else {
                continue;
            };
            found.push((title, format!("{tactic} {name} {{\n{arms}}};")));
            break;
        }
        found
    }

    fn entry_cas_arms_for_type_name(&self, type_name: &str) -> Option<String> {
        let (package, program) = self.current_resolved_package()?;
        let typed_program = &self
            .typed_workspace
            .as_ref()?
            .package(&package.identity)?
            .program;
        let without_args = type_name.split('[').next().unwrap_or(type_name).trim();
        let base_name = without_args
            .rsplit("::")
            .next()
            .unwrap_or(without_args)
            .trim();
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
        let outcome = self.proof_outcome()?;
        let name = symbol.name.as_str();
        let matches_path = |path: &str| path == name || path.rsplit("::").next() == Some(name);
        if outcome
            .verified_total_routines
            .keys()
            .any(|p| matches_path(p))
        {
            return Some(" — verified total (proof-opt eligible)".to_string());
        }
        if outcome
            .verified_guarded_routines
            .keys()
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
        let outcome = self.awaited_proof_outcome()?;
        let name = symbol.name.as_str();
        let matches_path = |path: &str| path == name || path.rsplit("::").next() == Some(name);
        if outcome
            .verified_total_routines
            .keys()
            .any(|p| matches_path(p))
        {
            return Some("⚡ Verified Total (proof-opt)".to_string());
        }
        if outcome
            .verified_guarded_routines
            .keys()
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
        let outcome = self.awaited_proof_outcome()?;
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
        let Some(outcome) = self.proof_outcome() else {
            let status = match self.has_type_errors {
                true => "not checked: the package has errors",
                false => "being checked",
            };
            return Some(format!("theorem {header}\n{status}"));
        };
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

fn is_theorem(decl: &ProofDecl) -> bool {
    let first = decl.module.decls.first();
    first.is_some_and(|d| matches!(d.kind, DeclKind::Thm(_)))
}

fn ranges_touch(left: LspRange, right: LspRange) -> bool {
    let key = |at: LspPosition| (at.line, at.character);
    key(left.start) <= key(right.end) && key(right.start) <= key(left.end)
}

/// The innermost tactic around the byte `offset`.
fn tactic_at(tactics: &[Tactic], offset: u32) -> Option<&Tactic> {
    let around = tactics.iter().find(|t| t.span.contains(offset))?;
    let in_arms = around.arms.iter().find_map(|a| tactic_at(&a.body, offset));
    let in_steps = || {
        around.args.iter().find_map(|arg| match &arg.kind {
            TacArgKind::Step { proof, .. } => tactic_at(proof, offset),
            _ => None,
        })
    };
    in_arms.or_else(in_steps).or(Some(around))
}

/// Whether `span` is that of an arm somewhere in `tactics`.
fn has_arm(tactics: &[Tactic], span: Span) -> bool {
    tactics.iter().any(|tactic| {
        let in_steps = tactic.args.iter().any(|arg| match &arg.kind {
            TacArgKind::Step { proof, .. } => has_arm(proof, span),
            _ => false,
        });
        let mut arms = tactic.arms.iter();
        in_steps || arms.any(|arm| arm.span == span || has_arm(&arm.body, span))
    })
}

/// The indentation of the line around the byte `offset`.
fn indent_at(text: &str, offset: usize) -> &str {
    let line = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let rest = &text[line..];
    &rest[..rest.len() - rest.trim_start_matches([' ', '\t']).len()]
}

fn indented(tactics: &str, indent: &str) -> String {
    tactics.replace('\n', &format!("\n{indent}"))
}

/// A tactic in the source, from its name to its `;`, that a fix replaces.
struct Replacement<'a> {
    text: &'a str,
    range: LspRange,
    indent: &'a str,
}

impl<'a> Replacement<'a> {
    fn of(source: &'a SourceText, tactic: &Tactic) -> Self {
        let (start, end) = (tactic.span.start as usize, tactic.span.end as usize);
        let end = end.min(source.text.len());
        Self {
            text: &source.text[start..end],
            range: byte_range(&source.text, start, end),
            indent: indent_at(&source.text, start),
        }
    }

    fn indented(&self, tactics: &str) -> String {
        indented(tactics, self.indent)
    }

    /// The tactic with the line it stands on, when it has the line to itself.
    fn removal(&self, source: &SourceText) -> LspRange {
        let line = |at: LspPosition| source.text.split('\n').nth(at.line as usize).unwrap_or("");
        let before = line(self.range.start).trim_start().starts_with(self.text);
        let is_alone = self.range.start.line == self.range.end.line
            && before
            && line(self.range.start).trim() == self.text.trim();
        if !is_alone {
            return self.range;
        }
        let at = |line| LspPosition { line, character: 0 };
        LspRange {
            start: at(self.range.start.line),
            end: at(self.range.start.line + 1),
        }
    }
}

/// The place in a proof block with goals left where a tactic can go on.
struct BlockEnd<'a> {
    at: LspRange,
    shape: BlockShape<'a>,
}

enum BlockShape<'a> {
    /// `{ ...` with the `}` after a line's indentation.
    Lines { outer: &'a str },
    /// `{ ... }` on one line.
    Inline,
    /// `is p -> tactic;` without braces, with the text of the tactic.
    Bare { body: &'a str },
}

impl<'a> BlockEnd<'a> {
    /// The end of the block at `span`: a proof up to its `}`, or an arm from
    /// its pattern to its last tactic.
    fn find(source: &'a SourceText, span: Span) -> Option<Self> {
        let text = source.text.as_str();
        let masked = crate::source_scan::mask_non_code(text);
        let end = (span.end as usize).min(text.len());
        let start = (span.start as usize).min(end);
        let skip = |at: usize| at + masked[at..].len() - masked[at..].trim_start().len();
        let close = if masked[start..end].ends_with('}') {
            end - 1
        } else {
            let arrow = start + masked[start..].find("->")?;
            let body = skip(arrow + 2);
            if !masked[body..].starts_with('{') {
                let at = byte_range(text, body, end);
                let body = text.get(body..end)?;
                let shape = BlockShape::Bare { body };
                return Some(Self { at, shape });
            }
            let close = skip(end.max(body + 1));
            if !masked[close..].starts_with('}') {
                return None;
            }
            close
        };
        let outer = indent_at(text, close);
        let line = text[..close].rfind('\n').map_or(0, |at| at + 1);
        let (from, shape) = if line + outer.len() == close {
            (line, BlockShape::Lines { outer })
        } else {
            (text[..close].trim_end().len(), BlockShape::Inline)
        };
        Some(Self {
            at: byte_range(text, from, close),
            shape,
        })
    }

    fn insertion(&self, tactics: &str) -> (LspRange, String) {
        let text = match self.shape {
            BlockShape::Lines { outer } => {
                let inner = format!("{outer}    ");
                format!("{inner}{}\n{outer}", indented(tactics, &inner))
            }
            BlockShape::Inline => format!(" {tactics} "),
            BlockShape::Bare { body } => format!("{{ {body} {tactics} }};"),
        };
        (self.at, text)
    }
}

fn byte_range(text: &str, start: usize, end: usize) -> LspRange {
    LspRange {
        start: byte_offset_to_position(text, start),
        end: byte_offset_to_position(text, end),
    }
}

/// A warning (`V1009`) with its file for every `admit;` placeholder inside
/// admitted theorems.
fn admit_warning_diagnostics(
    input: &ProofInput,
    outcome: &ProofOutcome,
) -> Vec<(String, crate::LspDiagnostic)> {
    let mut warnings = Vec::new();
    for decl in input.decls.iter().filter(|decl| is_theorem(decl)) {
        let Some(verdict) = outcome.theorems().find(|v| v.path == decl.path) else {
            continue;
        };
        if !verdict.axioms.iter().any(|a| a.contains("admit")) {
            continue;
        }
        let (Some(first_decl), Some(source)) = (
            decl.module.decls.first(),
            input.sources.get(&decl.module.file),
        ) else {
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
            let warning = crate::LspDiagnostic {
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
            };
            warnings.push((decl.module.file.clone(), warning));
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

fn find_keyword_byte(masked_line: &str, keyword: &str) -> Option<usize> {
    let bytes = masked_line.as_bytes();
    let klen = keyword.len();
    for (idx, _) in masked_line.match_indices(keyword) {
        let before_ok =
            idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let after_idx = idx + klen;
        let after_ok = after_idx >= bytes.len()
            || !(bytes[after_idx].is_ascii_alphanumeric() || bytes[after_idx] == b'_');
        if before_ok && after_ok {
            return Some(idx);
        }
    }
    None
}

fn find_v1005_limit_edit(
    lines: &[&str],
    diag_line: usize,
) -> Option<(crate::LspRange, String, u64)> {
    let start = diag_line.min(lines.len().saturating_sub(1));
    let lo = start.saturating_sub(6);
    for idx in (lo..=start).rev() {
        let line = lines[idx];
        let masked = crate::source_scan::mask_non_code(line);
        let Some(thm_byte) = find_keyword_byte(&masked, "thm") else {
            continue;
        };
        let rest = &masked[thm_byte + 3..];
        let trimmed_rest = rest.trim_start();
        if trimmed_rest.starts_with('[') {
            let open_rel = rest.len() - trimmed_rest.len();
            if let Some(close_rel) = rest[open_rel..].find(']') {
                let opts = &rest[open_rel + 1..open_rel + close_rel];
                if let Some(lim_rel) = find_keyword_byte(opts, "lim") {
                    let after_lim = &opts[lim_rel + 3..];
                    if let Some(eq_rel) = after_lim.find('=') {
                        let num_slice = after_lim[eq_rel + 1..].trim_start();
                        let digits: String = num_slice
                            .chars()
                            .take_while(|c| c.is_ascii_digit())
                            .collect();
                        if !digits.is_empty() {
                            let cur: u64 = digits.parse().unwrap_or(1000);
                            let next = cur.saturating_mul(10).max(10_000);
                            let num_offset = thm_byte
                                + 3
                                + open_rel
                                + 1
                                + lim_rel
                                + 3
                                + eq_rel
                                + 1
                                + (after_lim[eq_rel + 1..].len() - num_slice.len());
                            let start_col = line[..num_offset].chars().count() as u32;
                            let end_col = start_col + digits.chars().count() as u32;
                            return Some((
                                crate::LspRange {
                                    start: LspPosition {
                                        line: idx as u32,
                                        character: start_col,
                                    },
                                    end: LspPosition {
                                        line: idx as u32,
                                        character: end_col,
                                    },
                                },
                                next.to_string(),
                                next,
                            ));
                        }
                    }
                }
                let insert_byte = thm_byte + 3 + open_rel + close_rel;
                let col = line[..insert_byte].chars().count() as u32;
                let prefix = if opts.trim().is_empty() { "" } else { ", " };
                return Some((
                    crate::LspRange {
                        start: LspPosition {
                            line: idx as u32,
                            character: col,
                        },
                        end: LspPosition {
                            line: idx as u32,
                            character: col,
                        },
                    },
                    format!("{prefix}lim = 10000"),
                    10_000,
                ));
            }
        }
        let insert_byte = thm_byte + 3;
        let col = line[..insert_byte].chars().count() as u32;
        return Some((
            crate::LspRange {
                start: LspPosition {
                    line: idx as u32,
                    character: col,
                },
                end: LspPosition {
                    line: idx as u32,
                    character: col,
                },
            },
            "[lim = 10000]".to_string(),
            10_000,
        ));
    }
    None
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
        let text = "t(v: int): std::math::sign_int(v) == 1 = prf { evl; };";
        let colon = top_level_colon(text).unwrap();
        let end = statement_end(text, colon + 1);
        assert_eq!(text[colon + 1..end].trim(), "std::math::sign_int(v) == 1");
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
