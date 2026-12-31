//! Which proofs the worker thread has to check, which requests wait for it,
//! and how diagnostics reach the client.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use super::proofs::{ProofResults, TraceStore};
use super::semantic::SemanticSnapshot;
use super::{
    diagnostic_to_utf16_for_uri, same_diagnostic_context, DiagnosticGroups, EditorLspServer,
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, LspPublishDiagnosticsParams,
};
use crate::workspace::overlay_source_path;
use crate::{EditorDocumentUri, EditorResult, EditorWorkspaceMapping};

const CONTENT_MODIFIED: i64 = -32801;

/// What the client said it can do.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ClientSupport {
    /// It asks for diagnostics and asks again when told to, so that it must
    /// not be sent them as well.
    pub(super) pulls_diagnostics: bool,
    pub(super) refreshes_inlay_hints: bool,
    pub(super) refreshes_code_lenses: bool,
}

impl ClientSupport {
    pub(super) fn of(params: Option<&fol_json::Value>) -> Self {
        let has = |path: &[&str]| {
            let start = params.and_then(|params| params.get("capabilities"));
            path.iter()
                .fold(start, |at, key| at.and_then(|at| at.get(key)))
        };
        let is_set = |path: &[&str]| has(path).and_then(|v| v.as_bool()) == Some(true);
        Self {
            pulls_diagnostics: has(&["textDocument", "diagnostic"]).is_some_and(|v| v.is_object())
                && is_set(&["workspace", "diagnostics", "refreshSupport"]),
            refreshes_inlay_hints: is_set(&["workspace", "inlayHint", "refreshSupport"]),
            refreshes_code_lenses: is_set(&["workspace", "codeLens", "refreshSupport"]),
        }
    }
}

/// The proofs of one state of a package, and what they add to the diagnostics.
pub(super) struct ProofState {
    /// The document whose analysis found the proofs.
    owner: String,
    mapping: EditorWorkspaceMapping,
    /// Whether other documents of the package may use the results.
    is_shared: bool,
    results: Arc<ProofResults>,
    pub(super) diagnostics: DiagnosticGroups,
}

/// A request that is answered, or a part of the client's view that is
/// renewed, once the proof worker has caught up with `snapshot`.
pub(super) struct Waiting {
    snapshot: Arc<SemanticSnapshot>,
    what: Awaited,
}

enum Awaited {
    Answer(Box<JsonRpcRequest>),
    Refresh(&'static str),
}

/// Work for the proof worker.
pub(super) struct ProofTask {
    pub(super) snapshot: Arc<SemanticSnapshot>,
    /// Whether the goals of the snapshot's document are wanted, beyond the
    /// verdicts of the package.
    pub(super) wants_goals: bool,
}

/// What to tell the client after the server learned something by itself.
#[derive(Default)]
pub(super) struct Outgoing {
    pub(super) answers: Vec<JsonRpcResponse>,
    pub(super) publications: Vec<LspPublishDiagnosticsParams>,
    /// Methods of requests without parameters, such as
    /// `workspace/diagnostic/refresh`.
    pub(super) requests: BTreeSet<&'static str>,
}

impl EditorLspServer {
    /// Attaches the proofs of the package to a new snapshot of an open
    /// document. The snapshots of one state share them.
    pub(super) fn attach_proofs(
        &mut self,
        uri: &EditorDocumentUri,
        mapping: &EditorWorkspaceMapping,
        snapshot: &mut SemanticSnapshot,
    ) {
        if snapshot.proof_input.is_none() || snapshot.has_type_errors {
            return;
        }
        let is_shared = snapshot.is_analyzed_in_place();
        let known = self.proof_states.iter().find(|state| {
            is_shared && state.is_shared && same_diagnostic_context(&state.mapping, mapping)
        });
        match known {
            Some(state) => snapshot.proofs = Arc::clone(&state.results),
            None => self.proof_states.push(ProofState {
                owner: uri.as_str().to_string(),
                mapping: mapping.clone(),
                is_shared: is_shared && same_diagnostic_context(mapping, mapping),
                results: Arc::clone(&snapshot.proofs),
                diagnostics: DiagnosticGroups::new(),
            }),
        }
        if !snapshot.proofs_are_deferred && snapshot.check_proofs(Some(&self.traces)) {
            self.note_verdicts(snapshot);
        }
    }

    /// Queues the proofs behind `snapshot` for the worker, once.
    pub(super) fn schedule_proofs(&mut self, snapshot: &Arc<SemanticSnapshot>) {
        let has_proofs = snapshot.proof_input.is_some() && !snapshot.has_type_errors;
        if has_proofs && snapshot.proofs_are_deferred && snapshot.proofs.schedule() {
            self.proof_tasks.push(ProofTask {
                snapshot: Arc::clone(snapshot),
                wants_goals: false,
            });
        }
    }

    /// Forgets the proofs of every package whose root `is_stale`, and of one
    /// that closing `primary` leaves without open documents. Ends their check
    /// and returns the documents that had diagnostics from them.
    pub(super) fn drop_proofs(
        &mut self,
        primary: &str,
        is_closing: bool,
        is_stale: impl Fn(&Path) -> bool,
    ) -> BTreeSet<String> {
        let mut affected = BTreeSet::new();
        let mappings = &self.session.mappings;
        self.proof_states.retain(|state| {
            let is_own = !state.is_shared && state.owner == primary;
            let mut others = mappings.iter().filter(|(uri, _)| uri.as_str() != primary);
            let is_deserted = is_closing
                && state.is_shared
                && !others.any(|(_, theirs)| same_diagnostic_context(theirs, &state.mapping));
            if !is_own && !is_deserted && !is_stale(&state.mapping.analysis_root) {
                return true;
            }
            state.results.cancel();
            affected.extend(state.diagnostics.keys().cloned());
            false
        });
        for waiting in std::mem::take(&mut self.waiting) {
            if !waiting.snapshot.proofs.is_cancelled() {
                self.waiting.push(waiting);
            } else if let Awaited::Answer(request) = waiting.what {
                self.answers.push(error_response(
                    *request,
                    CONTENT_MODIFIED,
                    "the document changed",
                ));
            }
        }
        affected
    }

    /// Records what the verdicts behind `snapshot` say, by document, and
    /// returns the documents whose diagnostics that changes.
    fn note_verdicts(&mut self, snapshot: &SemanticSnapshot) -> BTreeSet<String> {
        let mut groups = DiagnosticGroups::new();
        for (file, mut diagnostics) in snapshot.proof_diagnostics() {
            let Ok(uri) = EditorDocumentUri::from_file_path(Path::new(&file).to_path_buf()) else {
                continue;
            };
            for diagnostic in &mut diagnostics {
                diagnostic_to_utf16_for_uri(&self.session, uri.as_str(), diagnostic);
            }
            groups
                .entry(uri.as_str().to_string())
                .or_default()
                .append(&mut diagnostics);
        }
        let mut affected = BTreeSet::new();
        for state in &mut self.proof_states {
            if Arc::ptr_eq(&state.results, &snapshot.proofs) {
                affected.extend(state.diagnostics.keys().cloned());
                affected.extend(groups.keys().cloned());
                state.diagnostics = std::mem::take(&mut groups);
            }
        }
        affected
    }

    /// Answers `request`, unless that needs proofs which the worker still
    /// checks: then the request waits, and there is no response yet.
    pub(super) fn answer_or_wait(
        &mut self,
        request: JsonRpcRequest,
    ) -> EditorResult<Option<JsonRpcResponse>> {
        let refresh = match request.method.as_str() {
            "textDocument/inlayHint" if self.client.refreshes_inlay_hints => {
                Some("workspace/inlayHint/refresh")
            }
            "textDocument/codeLens" if self.client.refreshes_code_lenses => {
                Some("workspace/codeLens/refresh")
            }
            _ => None,
        };
        let can_wait = match request.method.as_str() {
            "fol/goals" | "textDocument/hover" | "workspace/executeCommand" => true,
            "textDocument/inlayHint" | "textDocument/codeLens" => true,
            "textDocument/diagnostic" => !self.client.pulls_diagnostics,
            _ => false,
        };
        if !can_wait || !self.session.config.async_proofs {
            return self.answer_request(request);
        }
        let uri = document_of(&request).map(|uri| uri.as_str().to_string());
        let snapshot_of = |server: &Self| {
            let cached = server.session.semantic_snapshots.get(uri.as_deref()?)?;
            Some(Arc::clone(&cached.snapshot))
        };
        if let Some(snapshot) = snapshot_of(self) {
            snapshot.proofs.take_awaited();
        }
        let response = self.answer_request(request.clone())?;
        let Some(snapshot) = snapshot_of(self).filter(|s| s.proofs.take_awaited()) else {
            return Ok(response);
        };
        self.proof_tasks.push(ProofTask {
            snapshot: Arc::clone(&snapshot),
            wants_goals: true,
        });
        let what = match refresh {
            Some(method) => Awaited::Refresh(method),
            None => Awaited::Answer(Box::new(request)),
        };
        self.waiting.push(Waiting { snapshot, what });
        Ok(response.filter(|_| refresh.is_some()))
    }

    /// Answers everything that still waits with what is known now.
    pub(super) fn answer_waiting(&mut self) {
        for waiting in std::mem::take(&mut self.waiting) {
            let Awaited::Answer(request) = waiting.what else {
                continue;
            };
            let failed = error_response((*request).clone(), CONTENT_MODIFIED, "no answer yet");
            let answer = self.answer_request(*request).ok().flatten();
            self.answers.push(answer.unwrap_or(failed));
        }
    }

    /// Drops a waiting request that the client no longer wants.
    pub(super) fn cancel_waiting(&mut self, id: &str) -> Option<JsonRpcRequest> {
        let is_it = |waiting: &Waiting| match &waiting.what {
            Awaited::Answer(request) => super::request_id_key(&request.id) == id,
            Awaited::Refresh(_) => false,
        };
        let at = self.waiting.iter().position(is_it)?;
        match self.waiting.remove(at).what {
            Awaited::Answer(request) => Some(*request),
            Awaited::Refresh(_) => None,
        }
    }

    pub(super) fn take_proof_tasks(&mut self) -> Vec<ProofTask> {
        std::mem::take(&mut self.proof_tasks)
    }

    /// Ends every proof check, because nobody waits for the results.
    pub(super) fn stop_proofs(&mut self) {
        for state in &self.proof_states {
            state.results.cancel();
        }
    }

    /// Brings the client up to date after the worker finished `task`.
    pub(super) fn proofs_advanced(&mut self, task: &ProofTask) -> Outgoing {
        let snapshot = &task.snapshot;
        let mut outgoing = Outgoing::default();
        if !snapshot.proofs.is_cancelled() && snapshot.proofs.are_checked() {
            let source = snapshot.source_document_path.clone();
            let uri = EditorDocumentUri::from_file_path(source);
            let uri = uri.map(|uri| uri.as_str().to_string());
            if let Some(uri) = uri
                .ok()
                .filter(|uri| self.session.mappings.contains_key(uri))
            {
                self.last_proved.insert(uri, Arc::clone(snapshot));
            }
            let affected = self.note_verdicts(snapshot);
            let found = self.aggregate_diagnostic_publications("", affected);
            outgoing = self.route_diagnostics(None, found);
        }
        for waiting in std::mem::take(&mut self.waiting) {
            let is_done = task.wants_goals && Arc::ptr_eq(&waiting.snapshot, snapshot);
            if !is_done && !waiting.snapshot.has_goals() {
                self.waiting.push(waiting);
                continue;
            }
            match waiting.what {
                Awaited::Refresh(method) => {
                    outgoing.requests.insert(method);
                }
                Awaited::Answer(request) => {
                    let failed = (*request).clone();
                    let answer = self.answer_request(*request).unwrap_or_else(|error| {
                        Some(error_response(failed, -32603, &error.message))
                    });
                    outgoing.answers.extend(answer);
                }
            }
        }
        outgoing.answers.append(&mut self.answers);
        outgoing
    }

    /// Decides how `publications` reach the client: as they are, or for one
    /// that asks for diagnostics, only those of documents it cannot ask about,
    /// with a hint to ask again when other open documents changed.
    pub(super) fn route_diagnostics(
        &mut self,
        primary: Option<&str>,
        publications: Vec<LspPublishDiagnosticsParams>,
    ) -> Outgoing {
        let mut outgoing = Outgoing::default();
        if !self.client.pulls_diagnostics {
            outgoing.publications = publications;
            return outgoing;
        }
        for publication in publications {
            let uri = publication.uri.clone();
            let is_open = EditorDocumentUri::parse(&uri)
                .is_ok_and(|uri| self.session.documents.get(&uri).is_some());
            let before = self
                .last_diagnostics
                .insert(uri.clone(), publication.diagnostics.clone());
            let changed = before.unwrap_or_default() != publication.diagnostics;
            if !is_open {
                if changed || self.pushed.contains(&uri) {
                    match publication.diagnostics.is_empty() {
                        true => self.pushed.remove(&uri),
                        false => self.pushed.insert(uri),
                    };
                    outgoing.publications.push(publication);
                }
                continue;
            }
            if self.pushed.remove(&uri) {
                outgoing.publications.push(LspPublishDiagnosticsParams {
                    uri: uri.clone(),
                    diagnostics: Vec::new(),
                });
            }
            if changed && primary != Some(uri.as_str()) {
                outgoing.requests.insert("workspace/diagnostic/refresh");
            }
        }
        outgoing
    }
}

pub(super) fn sees_change(changed: &[std::path::PathBuf], root: &Path) -> bool {
    changed
        .iter()
        .any(|path| overlay_source_path(path, root).is_some())
}

/// The document a request is about.
fn document_of(request: &JsonRpcRequest) -> Option<EditorDocumentUri> {
    let params = request.params.as_ref()?;
    let uri = params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .or_else(|| params.get("arguments")?.get(0))?;
    EditorDocumentUri::parse(uri.as_str()?).ok()
}

pub(super) fn error_response(request: JsonRpcRequest, code: i64, message: &str) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id: request.id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.to_string(),
        }),
    }
}

/// The worker's side: finds out what `task` asks for.
pub(super) fn run_proof_task(task: &ProofTask, traces: &TraceStore) {
    if task.snapshot.check_proofs(Some(traces)) && task.wants_goals {
        task.snapshot.trace_proofs(Some(traces));
    }
}
