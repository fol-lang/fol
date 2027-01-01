//! The proof pass of `fol code check` and `fol code build`: mount the exec
//! logicals and reflect the exec routines theorems name, check every erased
//! declaration in dependency order, and report verdicts, axioms, and V-family
//! errors with positions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use fol_lower::{LoweredInstrId, LoweredWorkspace, ProvenRoutines};

use super::collect::{ProofDecl, ProofInput};
use crate::cache::VerdictCache;
use crate::error::{ProofError, ProofErrorKind};
use crate::pre::{DeclKind, Span};
use crate::reflect::{ReflectOptions, Reflector};
use crate::session::Session;

/// How one proof pass runs.
#[derive(Clone, Default)]
pub struct ProofOptions {
    /// The verdict cache file; `None` keeps verdicts in memory only.
    pub cache_path: Option<PathBuf>,
    /// Ignore cached verdicts (`--recheck`); fresh verdicts are still stored.
    pub recheck: bool,
    /// Target pointer width in bits; falls back to `lowered` or 64 when `None`.
    pub pointer_width: Option<u16>,
    /// Reject any theorem depending on `Proof.admit` (`--deny-admit`).
    pub deny_admit: bool,
    /// Record per-tactic goal views for interactive `goals_at` queries.
    pub record_trace: bool,
    /// The paths of theorems to run even though the cache accepts them. When
    /// there are any, the pass ends with the last of them and leaves out the
    /// checks after it.
    pub trace: BTreeSet<String>,
    /// Set by another thread to end the pass early. What an ended pass
    /// returns is incomplete and must not be used.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl ProofOptions {
    fn is_cancelled(&self) -> bool {
        let cancel = self.cancel.as_deref();
        cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed))
    }
}

/// A V-family error with the file position it points at.
#[derive(Clone, Debug)]
pub struct ProofDiagnostic {
    pub error: ProofError,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub length: usize,
    pub counterexample: Option<String>,
}

/// The verdict of one declaration.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub path: String,
    pub package: String,
    pub theorem: bool,
    pub accepted: bool,
    pub cached: bool,
    /// `thm[axm]`: assumed, never proved.
    pub assumed: bool,
    /// Every axiom the theorem depends on (prelude axioms and `thm[axm]`s).
    pub axioms: Vec<String>,
}

/// What a proof pass produced.
pub struct ProofOutcome {
    pub session: Option<Session>,
    pub verdicts: Vec<Verdict>,
    pub diagnostics: Vec<ProofDiagnostic>,
    /// Routines reflected for theorems, by FOL path.
    pub reflected: Vec<String>,
    /// Reflected routines proved unconditionally total (no `out.brk` on any input),
    /// each with an accepted, axiom-free, admit-free theorem that proves it
    /// (eligible for `--proof-opt`).
    pub verified_total_routines: BTreeMap<String, String>,
    /// Reflected routines proved total under their `req` preconditions (axiom-free,
    /// admit-free), each with its theorem — eligible for unchecked
    /// `__fol_verified` dispatch from verified call sites.
    pub verified_guarded_routines: BTreeMap<String, String>,
    /// Kernel-verified call sites (`caller_path -> call instr ids`) whose arguments
    /// satisfy the callee's `req` precondition under the caller's path condition.
    pub verified_call_sites: BTreeMap<String, BTreeSet<LoweredInstrId>>,
    /// Those of them that are shown only if no sum, difference or product wraps.
    pub call_sites_with_sums: BTreeMap<String, BTreeSet<LoweredInstrId>>,
    /// Explicitly trusted `asm[req = ..., ens = ...]` contracts surfaced during proof audit.
    pub trusted_asm_contracts: Vec<super::TrustedAsmContract>,
}

impl ProofOutcome {
    pub fn is_ok(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn theorems(&self) -> impl Iterator<Item = &Verdict> {
        self.verdicts.iter().filter(|v| v.theorem)
    }

    /// What the proofs without an axiom show about the faults of routines. A
    /// `req` counts when the contract with it is proved.
    pub fn proven_routines(&self, input: &ProofInput) -> ProvenRoutines {
        let is_kept = |routine: &str| {
            let spec = format!("{routine}::spec");
            let mut specs = self.theorems().filter(|v| v.path == spec);
            specs.any(|v| v.accepted && !v.assumed && v.axioms.is_empty())
        };
        let guarded = input.contracts.iter().filter(|c| !c.requires.is_empty());
        // The calls of a routine with a premise are proved only under it.
        let calls = self.verified_call_sites.iter();
        let calls = calls.filter(|(path, _)| !self.verified_guarded_routines.contains_key(*path));
        ProvenRoutines {
            total: self.verified_total_routines.keys().cloned().collect(),
            guarded: guarded
                .map(|contract| contract.routine.clone())
                .filter(|routine| is_kept(routine))
                .collect(),
            calls: calls
                .map(|(path, ids)| (path.clone(), ids.clone()))
                .collect(),
        }
    }

    /// Takes the checks out of a program that proofs make needless. Every one of
    /// these instructions names its theorem, and each theorem is looked up among
    /// those that the kernel accepted without an axiom. Where sums wrap,
    /// calls that are shown with the help of one keep their checks.
    pub fn remove_checks(
        &mut self,
        lowered: &mut LoweredWorkspace,
        sums_wrap: bool,
    ) -> Result<(), String> {
        let mut calls = self.verified_call_sites.clone();
        for (caller, with_sums) in self.call_sites_with_sums.iter().filter(|_| sums_wrap) {
            if let Some(calls) = calls.get_mut(caller) {
                calls.retain(|call| !with_sums.contains(call));
            }
        }
        lowered.mark_proven_safe_workspace(
            &self.verified_total_routines,
            &self.verified_guarded_routines,
            &calls,
        );
        for (theorem, routine) in lowered.theorems_relied_on() {
            let is_accepted = self
                .theorems()
                .any(|v| v.path == theorem && v.accepted && !v.assumed);
            let session = self.session.as_mut();
            let axioms = session.and_then(|session| session.axioms_of(theorem));
            if !is_accepted || axioms.is_none_or(|axioms| !axioms.is_empty()) {
                return Err(format!(
                    "`{routine}` runs without checks because of `{theorem}`, which is not proved"
                ));
            }
        }
        Ok(())
    }

    /// One line per theorem that rests on an axiom, for the command summary.
    pub fn axiom_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for v in self.theorems().filter(|v| v.accepted) {
            if v.assumed {
                out.push(format!("{}: assumed by `thm[axm]`", v.path));
            } else if !v.axioms.is_empty() {
                out.push(format!("{}: uses {}", v.path, v.axioms.join(", ")));
            }
        }
        for c in &self.trusted_asm_contracts {
            out.push(format!(
                "{}: trusted asm contract ({} req, {} ens)",
                c.routine,
                c.requires.len(),
                c.ensures.len()
            ));
        }
        out
    }
}

/// Worker thread count for parallel proof waves (`FOL_PROOF_JOBS` overrides).
pub(super) fn proof_jobs() -> usize {
    if let Ok(raw) = std::env::var("FOL_PROOF_JOBS") {
        if let Ok(n) = raw.trim().parse::<usize>() {
            return n.max(1);
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

pub(super) fn wave_worker_count(jobs: usize, pending: usize) -> usize {
    if pending <= 1 || jobs <= 1 {
        return 1;
    }
    if std::env::var_os("FOL_PROOF_JOBS").is_some() {
        return jobs.min(pending).max(1);
    }
    (pending / 4).max(2).min(jobs).min(12)
}

/// Partitions declarations into dependency-safe waves preserving source order.
/// Independent non-axiom, non-`[smp]` theorems share a wave; definitions,
/// `[smp]` lemmas, contract specs, and dependent theorems act as wave barriers.
/// The declarations in `done` are left out.
fn partition_decl_waves(
    decls: &[ProofDecl],
    conformances: &[super::laws::Conformance],
    done: &BTreeSet<String>,
) -> Vec<Vec<usize>> {
    let mut waves: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut wave_names: BTreeSet<String> = BTreeSet::new();
    let conformance_prefixes: Vec<String> = conformances
        .iter()
        .map(|c| format!("{}::", crate::session::qualified(&c.namespace, &c.ty)))
        .collect();

    for (idx, d) in decls.iter().enumerate() {
        if done.contains(&d.path) {
            continue;
        }
        let decl = &d.module.decls[0];
        let is_conformance_law = conformance_prefixes
            .iter()
            .any(|prefix| d.path.starts_with(prefix));
        let parallel_ok = matches!(
            &decl.kind,
            DeclKind::Thm(t)
                if !t.opts.axm
                    && !t.opts.smp
                    && !is_conformance_law
                    && !d.path.ends_with("::spec")
                    && !d.path.ends_with("::inv")
        );
        if !parallel_ok {
            if !current.is_empty() {
                waves.push(std::mem::take(&mut current));
                wave_names.clear();
            }
            waves.push(vec![idx]);
            continue;
        }
        let mentions_wave = crate::cache::mentioned_paths(decl).iter().any(|p| {
            wave_names.contains(p)
                || candidates(&d.module.namespace, p)
                    .iter()
                    .any(|c| wave_names.contains(c))
        });
        if mentions_wave && !current.is_empty() {
            waves.push(std::mem::take(&mut current));
            wave_names.clear();
        }
        wave_names.insert(d.path.clone());
        wave_names.insert(decl.name().text.clone());
        current.push(idx);
    }
    if !current.is_empty() {
        waves.push(current);
    }
    waves
}

#[allow(clippy::too_many_arguments)]
fn finish_decl_report(
    session: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    input: &ProofInput,
    d: &ProofDecl,
    theorem: bool,
    mut verdict: Verdict,
    report: crate::session::ModuleReport,
    axiom_memo: &mut fol_kernel::hash::FxMap<fol_kernel::NameId, Vec<fol_kernel::NameId>>,
    out: &mut ProofOutcome,
) {
    verdict.accepted = report.is_ok() && report.accepted.contains(&d.path);
    verdict.cached = report.cached.contains(&d.path);
    if verdict.accepted && theorem {
        verdict.axioms = session
            .axioms_of_memoized(&d.path, axiom_memo)
            .unwrap_or_default();
    }
    let mut witness = None;
    if theorem
        && !verdict.accepted
        && std::env::var_os("FOL_NO_COUNTEREXAMPLE").is_none()
        && report.errors.iter().any(|e| {
            matches!(
                e.kind,
                ProofErrorKind::UnsolvedGoals { .. }
                    | ProofErrorKind::TacticFailed { .. }
                    | ProofErrorKind::FuelExhausted { .. }
            )
        })
    {
        witness = crate::fuzz::falsify_theorem(
            session,
            reflector,
            d,
            crate::fuzz::DEFAULT_AUTO_COUNTEREXAMPLE_SAMPLES,
        )
        .map(|f| f.render_witness());
    }
    for e in report.errors {
        let mut diag = locate(input, &d.module.file, e);
        if witness.is_some() {
            diag.counterexample = witness.take();
        }
        out.diagnostics.push(diag);
    }
    out.verdicts.push(verdict);
}

/// Checks the declaration `d` by itself, unless there is a `refusal` of it.
#[allow(clippy::too_many_arguments)]
fn check_alone(
    session: &mut Session,
    reflector: &mut Option<Reflector<'_>>,
    input: &ProofInput,
    d: &ProofDecl,
    refusal: Option<ProofError>,
    cache: Option<&mut VerdictCache>,
    axiom_memo: &mut fol_kernel::hash::FxMap<fol_kernel::NameId, Vec<fol_kernel::NameId>>,
    out: &mut ProofOutcome,
) {
    let decl = &d.module.decls[0];
    let theorem = matches!(decl.kind, DeclKind::Thm(_));
    let verdict = Verdict {
        path: d.path.clone(),
        package: d.package.clone(),
        theorem,
        accepted: false,
        cached: false,
        assumed: matches!(&decl.kind, DeclKind::Thm(t) if t.opts.axm),
        axioms: Vec::new(),
    };
    let refusal =
        refusal.or_else(|| reflect_mentions(session, reflector.as_mut(), d, &mut out.reflected));
    if let Some(err) = refusal {
        out.diagnostics.push(locate(input, &d.module.file, err));
        out.verdicts.push(verdict);
        return;
    }
    let report = session.check_module_cached(&d.module, cache);
    finish_decl_report(
        session,
        reflector.as_mut(),
        input,
        d,
        theorem,
        verdict,
        report,
        axiom_memo,
        out,
    );
}

/// Runs the proof pass over `input`. `lowered` supplies the exec routines
/// theorems reflect; without it, naming an exec routine is V1003.
pub fn check(
    input: &ProofInput,
    lowered: Option<&LoweredWorkspace>,
    opts: &ProofOptions,
) -> ProofOutcome {
    let mut out = ProofOutcome {
        session: None,
        verdicts: Vec::new(),
        diagnostics: Vec::new(),
        reflected: Vec::new(),
        verified_total_routines: BTreeMap::new(),
        verified_guarded_routines: BTreeMap::new(),
        verified_call_sites: BTreeMap::new(),
        call_sites_with_sums: BTreeMap::new(),
        trusted_asm_contracts: input.trusted_asm_contracts.clone(),
    };
    for (_, file, e) in &input.errors {
        let err = ProofError {
            decl: String::new(),
            span: e.span,
            kind: ProofErrorKind::Elaboration {
                message: e.message.clone(),
            },
        };
        out.diagnostics.push(locate(input, file, err));
    }
    for refusal in &input.refusals {
        let err = ProofError {
            decl: refusal.owner.clone(),
            span: refusal.error.span,
            kind: ProofErrorKind::Elaboration {
                message: refusal.error.message.clone(),
            },
        };
        out.diagnostics.push(locate(input, &refusal.file, err));
    }
    if !input.refusals.is_empty() {
        return out;
    }
    if input.decls.is_empty()
        && input.conformances.is_empty()
        && input.contracts.is_empty()
        && input.type_invariants.is_empty()
        && input.loop_invariants.is_empty()
    {
        return out;
    }
    let pointer_width = opts
        .pointer_width
        .or_else(|| lowered.map(LoweredWorkspace::pointer_width))
        .unwrap_or(fol_types::IntWidth::DEFAULT_POINTER_WIDTH);
    let mut session = match Session::new_for(pointer_width) {
        Ok(s) => s,
        Err(message) => {
            let err = ProofError {
                decl: "prelude".to_string(),
                span: Span::default(),
                kind: ProofErrorKind::KernelRejected { message },
            };
            out.diagnostics.push(ProofDiagnostic {
                error: err,
                file: String::new(),
                line: 1,
                column: 1,
                length: 1,
                counterexample: None,
            });
            return out;
        }
    };
    session.engine.record_trace = opts.record_trace;
    let mut cache = match (&opts.cache_path, opts.recheck) {
        (Some(p), false) => read_cache(p),
        _ => VerdictCache::new(),
    };
    let ropts = lowered.map(|ws| measures(input, ws)).unwrap_or_default();
    let mut reflector = lowered.map(|ws| Reflector::new(ws, ropts));
    let wants_logic = input
        .decls
        .iter()
        .any(|d| !logic_mentions(&input.exec_logic, d).is_empty());
    let logic = match (lowered, reflector.as_mut()) {
        (Some(ws), Some(r)) if wants_logic => {
            super::logic::mount_workspace(&mut session, r, ws, &mut out.reflected)
        }
        _ => super::logic::LogicMounts::default(),
    };
    for std in &input.standards {
        let _ = super::classes::declare(&mut session, std);
    }
    super::contracts::declare_type_invariants(&mut session, reflector.as_mut(), input, &mut out);
    let mut axiom_memo = fol_kernel::hash::FxMap::default();
    let is_needed = |d: &&ProofDecl| input.definitions.contains(&d.path);
    for d in input.decls.iter().filter(is_needed) {
        if opts.is_cancelled() {
            break;
        }
        let refusal = logic_refusal(input, &logic, lowered.is_some(), d);
        check_alone(
            &mut session,
            &mut reflector,
            input,
            d,
            refusal,
            Some(&mut cache),
            &mut axiom_memo,
            &mut out,
        );
    }
    let mut pending_contracts = super::contracts::check_contracts(
        &mut session,
        reflector.as_mut(),
        lowered,
        input,
        Some(&mut cache),
        &mut out,
    );
    let mut pending: Vec<usize> = (0..input.conformances.len()).collect();
    let mut flush = |session: &mut Session,
                     r: Option<&mut Reflector<'_>>,
                     out: &mut ProofOutcome,
                     all: bool| {
        let mut r = r;
        pending.retain(|&i| {
            let c = &input.conformances[i];
            if !all && !super::laws::ready(session, input, c) {
                return true;
            }
            super::laws::check_one(session, r.as_deref_mut(), input, c, out);
            false
        });
    };
    flush(&mut session, reflector.as_mut(), &mut out, false);
    let jobs = proof_jobs();
    let mut untraced = opts.trace.clone();
    for wave in partition_decl_waves(&input.decls, &input.conformances, &input.definitions) {
        if opts.is_cancelled() || (!opts.trace.is_empty() && untraced.is_empty()) {
            break;
        }
        if wave.len() <= 1 || jobs <= 1 {
            for idx in wave {
                if opts.is_cancelled() {
                    break;
                }
                let d = &input.decls[idx];
                let is_traced = untraced.remove(&d.path);
                let refusal = logic_refusal(input, &logic, lowered.is_some(), d);
                check_alone(
                    &mut session,
                    &mut reflector,
                    input,
                    d,
                    refusal,
                    (!is_traced).then_some(&mut cache),
                    &mut axiom_memo,
                    &mut out,
                );
            }
        } else {
            enum WaveSlot {
                PreflightErr(ProofError),
                Cached(crate::session::ModuleReport),
                Pending,
            }
            let mut slots: Vec<WaveSlot> = Vec::with_capacity(wave.len());
            let mut pending_slots: Vec<(usize, usize)> = Vec::new();
            for (slot_idx, &decl_idx) in wave.iter().enumerate() {
                let d = &input.decls[decl_idx];
                if let Some(err) = logic_refusal(input, &logic, lowered.is_some(), d) {
                    slots.push(WaveSlot::PreflightErr(err));
                    continue;
                }
                if let Some(err) =
                    reflect_mentions(&mut session, reflector.as_mut(), d, &mut out.reflected)
                {
                    slots.push(WaveSlot::PreflightErr(err));
                    continue;
                }
                if !opts.trace.contains(&d.path) {
                    if let Some(report) = session.try_replay_module_cached(&d.module, &cache) {
                        slots.push(WaveSlot::Cached(report));
                        continue;
                    }
                }
                slots.push(WaveSlot::Pending);
                pending_slots.push((slot_idx, decl_idx));
            }

            let mut parallel_results: Vec<Option<crate::session::ParallelThmResult>> =
                (0..wave.len()).map(|_| None).collect();
            if pending_slots.len() >= 2 {
                let worker_count = wave_worker_count(jobs, pending_slots.len());
                let next_job = AtomicUsize::new(0);
                let out_results: Mutex<&mut Vec<Option<crate::session::ParallelThmResult>>> =
                    Mutex::new(&mut parallel_results);
                let base_session = &session;
                std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(worker_count);
                    for worker_id in 0..worker_count {
                        let next_job = &next_job;
                        let out_results = &out_results;
                        let pending_ref = &pending_slots;
                        let handle = std::thread::Builder::new()
                            .name(format!("fol-proof-wave-{worker_id}"))
                            .stack_size(crate::engine::STACK_SIZE)
                            .spawn_scoped(scope, move || {
                                crate::engine::mark_big_stack();
                                let mut local = base_session.clone_for_worker();
                                loop {
                                    let job_idx = next_job.fetch_add(1, Ordering::Relaxed);
                                    if job_idx >= pending_ref.len() || opts.is_cancelled() {
                                        break;
                                    }
                                    let (slot_idx, decl_idx) = pending_ref[job_idx];
                                    let res =
                                        local.check_thm_on_worker(&input.decls[decl_idx].module);
                                    out_results.lock().unwrap()[slot_idx] = Some(res);
                                }
                            })
                            .expect("spawn parallel proof wave worker");
                        handles.push(handle);
                    }
                    for h in handles {
                        h.join()
                            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
                    }
                });
            }

            if opts.is_cancelled() {
                break;
            }
            for (slot_idx, (slot, &decl_idx)) in slots.into_iter().zip(wave.iter()).enumerate() {
                let d = &input.decls[decl_idx];
                let is_traced = untraced.remove(&d.path);
                let verdict = Verdict {
                    path: d.path.clone(),
                    package: d.package.clone(),
                    theorem: true,
                    accepted: false,
                    cached: false,
                    assumed: false,
                    axioms: Vec::new(),
                };
                match slot {
                    WaveSlot::PreflightErr(err) => {
                        out.diagnostics.push(locate(input, &d.module.file, err));
                        out.verdicts.push(verdict);
                    }
                    WaveSlot::Cached(report) => {
                        finish_decl_report(
                            &mut session,
                            reflector.as_mut(),
                            input,
                            d,
                            true,
                            verdict,
                            report,
                            &mut axiom_memo,
                            &mut out,
                        );
                    }
                    WaveSlot::Pending => {
                        let cache_opt = (!is_traced).then_some(&mut cache);
                        let report = match parallel_results[slot_idx].take() {
                            Some(res) => {
                                match session.commit_parallel_thm(&d.module, res, cache_opt) {
                                    Ok(report) => report,
                                    Err(()) => session.check_module_cached(
                                        &d.module,
                                        (!is_traced).then_some(&mut cache),
                                    ),
                                }
                            }
                            None => session.check_module_cached(&d.module, cache_opt),
                        };
                        finish_decl_report(
                            &mut session,
                            reflector.as_mut(),
                            input,
                            d,
                            true,
                            verdict,
                            report,
                            &mut axiom_memo,
                            &mut out,
                        );
                    }
                }
            }
        }
        super::contracts::flush_contracts(
            &mut pending_contracts,
            &mut session,
            reflector.as_mut(),
            input,
            Some(&mut cache),
            &mut out,
            false,
        );
        flush(&mut session, reflector.as_mut(), &mut out, false);
    }
    if !opts.trace.is_empty() || opts.is_cancelled() {
        out.session = Some(session);
        return out;
    }
    super::contracts::flush_contracts(
        &mut pending_contracts,
        &mut session,
        reflector.as_mut(),
        input,
        Some(&mut cache),
        &mut out,
        true,
    );
    flush(&mut session, reflector.as_mut(), &mut out, true);
    for contract in &input.contracts {
        let path = format!("{}::spec", contract.routine);
        let axioms = session.axioms_of_memoized(&path, &mut axiom_memo);
        let mut verdicts = out.verdicts.iter_mut();
        let verdict = verdicts.find(|verdict| verdict.path == path && verdict.accepted);
        if let (Some(verdict), Some(axioms)) = (verdict, axioms) {
            verdict.axioms = axioms;
        }
    }
    if std::env::var_os("FOL_NO_COUNTEREXAMPLE").is_none() {
        if let Some(r) = reflector.as_mut() {
            for diag in &mut out.diagnostics {
                if diag.counterexample.is_some() {
                    continue;
                }
                if let ProofErrorKind::LawUnproven(u) = &diag.error.kind {
                    if u.standard == "contract" && u.law == "spec" {
                        if let Some(contract) = input.contracts.iter().find(|c| c.routine == u.ty) {
                            diag.counterexample = crate::fuzz::falsify_contract(
                                &mut session,
                                r,
                                contract,
                                crate::fuzz::DEFAULT_AUTO_COUNTEREXAMPLE_SAMPLES,
                            )
                            .map(|f| f.render_witness());
                        }
                    }
                }
            }
        }
    }
    if opts.deny_admit {
        for v in out.verdicts.iter().filter(|v| v.theorem && v.accepted) {
            if v.axioms
                .iter()
                .any(|a| a == "Proof::admit" || a == "Proof.admit")
            {
                let (file, span) = input
                    .decls
                    .iter()
                    .find(|d| d.path == v.path)
                    .map(|d| (d.module.file.clone(), d.module.decls[0].span))
                    .unwrap_or_else(|| (String::new(), Span::default()));
                out.diagnostics.push(locate(
                    input,
                    &file,
                    ProofError {
                        decl: v.path.clone(),
                        span,
                        kind: ProofErrorKind::TacticFailed {
                            tactic: "admit".to_string(),
                            message: format!(
                                "theorem `{}` uses `admit` (`Proof.admit`), disallowed under `--deny-admit`",
                                v.path
                            ),
                            goals: Vec::new(),
                        },
                    },
                ));
            }
        }
    }
    if let Some(p) = &opts.cache_path {
        write_cache(p, &cache);
    }
    collect_verified_routines(
        &mut session,
        reflector.as_ref(),
        &out.verdicts,
        &mut out.verified_total_routines,
        &mut out.verified_guarded_routines,
    );
    super::call_reqs::verify_call_site_reqs(
        &mut session,
        reflector.as_mut(),
        lowered,
        input,
        &mut out,
    );
    out.session = Some(session);
    out
}

/// Identifies reflected routines proved total (unconditionally or under `req`
/// preconditions) by accepted, axiom-free, admit-free proofs for `--proof-opt`.
fn collect_verified_routines(
    session: &mut Session,
    reflector: Option<&Reflector<'_>>,
    verdicts: &[Verdict],
    total_out: &mut BTreeMap<String, String>,
    guarded_out: &mut BTreeMap<String, String>,
) {
    let e = &mut session.engine;
    let holds_name = e.k.store.name("out.holds");
    let is_ret_name = e.k.store.name("out.is_ret");
    for v in verdicts {
        if !v.theorem || !v.accepted || v.assumed || !v.axioms.is_empty() {
            continue;
        }
        let segs: Vec<String> = v.path.split("::").map(str::to_string).collect();
        let kname = e.k.store.name(&crate::names::kernel_path(&segs));
        let Some(mut ty) = e.find(kname).map(|i| i.ty) else {
            continue;
        };
        let mut binders = Vec::new();
        let mut has_precond = false;
        while let fol_kernel::ExprKind::Pi(_, bi, d, b) = e.k.store.kind(ty) {
            if e.is_prop(d).unwrap_or(false) {
                has_precond = true;
                let h = e.mk_local("_h", d, bi);
                ty = e.k.store.instantiate1(b, h);
                continue;
            }
            let x = e.mk_local("_p", d, bi);
            binders.push(x);
            ty = e.k.store.instantiate1(b, x);
        }
        let subject = if let Some(args) = e.match_app(ty, holds_name, 4) {
            Some(args[2])
        } else if let Some((eq_ty, lhs, rhs)) = e.match_eq(ty) {
            if e.k.store.is_const_named(eq_ty, e.n.bool_)
                && e.k.store.is_const_named(rhs, e.n.bool_true)
            {
                e.match_app(lhs, is_ret_name, 3).map(|a| a[2])
            } else {
                None
            }
        } else {
            None
        };
        let Some(call) = subject else {
            continue;
        };
        let (head, call_args) = e.k.store.app_args(call);
        let Some(fn_kname) = e.k.store.const_name(head) else {
            continue;
        };
        if call_args.len() == binders.len() && call_args == binders {
            let rendered = e.render_name(fn_kname);
            let fol_path = crate::names::fol_path(&rendered);
            let is_asm = reflector.is_some_and(|r| {
                r.find(&fol_path)
                    .is_some_and(|(_, routine)| routine.asm_spec.is_some())
                    || r.supplied(&fol_path)
                        .is_some_and(|(_, _, routine)| routine.asm_spec.is_some())
            });
            if !is_asm {
                if has_precond {
                    if !total_out.contains_key(&fol_path) {
                        guarded_out.entry(fol_path).or_insert(v.path.clone());
                    }
                } else {
                    guarded_out.remove(&fol_path);
                    total_out.entry(fol_path).or_insert(v.path.clone());
                }
            }
        }
    }
}

/// The `loop[dec = m]` measures, keyed by the loop ordinal reflection uses:
/// the loop's header block, ranked among the routine's natural loops.
pub fn measures(input: &ProofInput, ws: &LoweredWorkspace) -> ReflectOptions {
    let r = Reflector::new(ws, ReflectOptions::default());
    let mut opts = ReflectOptions::default();
    for m in &input.measures {
        let Some((_, routine)) = r.find(&m.routine) else {
            continue;
        };
        if let Some(&(_, header)) = routine
            .loop_headers
            .iter()
            .find(|(id, _)| *id == m.loop_syntax)
        {
            let cfg = crate::reflect::cfg::analyse(routine);
            if let Some(l) = cfg.loop_at(header) {
                opts = opts.measure(&m.routine, l.ordinal, m.term.clone());
                for instance in r.instances_of(routine) {
                    opts = opts.measure(&instance, l.ordinal, m.term.clone());
                }
            }
        } else {
            for instance in r.instances_of(routine) {
                let Some((_, inst_routine)) = r.find(&instance) else {
                    continue;
                };
                let Some(&(_, header)) = inst_routine
                    .loop_headers
                    .iter()
                    .find(|(id, _)| *id == m.loop_syntax)
                else {
                    continue;
                };
                let cfg = crate::reflect::cfg::analyse(inst_routine);
                if let Some(l) = cfg.loop_at(header) {
                    opts = opts.measure(&instance, l.ordinal, m.term.clone());
                }
            }
        }
    }
    for (routine_path, term) in &input.fn_measures {
        opts = opts.fn_measure(routine_path, term.clone());
        if let Some((_, routine)) = r.find(routine_path) {
            for instance in r.instances_of(routine) {
                opts = opts.fn_measure(&instance, term.clone());
            }
        }
    }
    opts
}

/// The candidate full paths a written path may name from namespace `ns`.
pub(super) fn candidates(ns: &[String], written: &str) -> Vec<String> {
    let mut out = Vec::new();
    for i in (0..=ns.len()).rev() {
        out.push(crate::session::qualified(&ns[..i], written));
    }
    out
}

/// The routine a path names, dropping the name of a loop in it.
fn routine_of(path: &str) -> &str {
    match path.rsplit_once("::") {
        Some((head, last)) if crate::names::is_loop_segment(last) => head,
        _ => path,
    }
}

/// The exec `log` and `con` relations `d` names, by full path.
fn logic_mentions(exec_logic: &BTreeSet<String>, d: &ProofDecl) -> Vec<String> {
    let mut out = Vec::new();
    if exec_logic.is_empty() {
        return out;
    }
    for p in crate::cache::mentioned_paths(&d.module.decls[0]) {
        let head = p.split("::").next().unwrap_or("").to_string();
        let hit = candidates(&d.module.namespace, &p)
            .into_iter()
            .chain(candidates(&d.module.namespace, &head))
            .find(|c| exec_logic.contains(c));
        if let Some(rel) = hit {
            if !out.contains(&rel) {
                out.push(rel);
            }
        }
    }
    out
}

/// V1003 when `d` names an exec relation the prover holds no program for.
fn logic_refusal(
    input: &ProofInput,
    logic: &super::logic::LogicMounts,
    lowered: bool,
    d: &ProofDecl,
) -> Option<ProofError> {
    for rel in logic_mentions(&input.exec_logic, d) {
        if logic.mounted.contains(&rel) {
            continue;
        }
        let reason = match logic.refused.get(&rel) {
            Some(r) => r.clone(),
            None if !lowered => "its package was not lowered".to_string(),
            None => "no rule program holds it: its value is not a relation literal of constants"
                .to_string(),
        };
        return Some(ProofError {
            decl: d.path.clone(),
            span: d.module.decls[0].name().span,
            kind: ProofErrorKind::LogicUnmounted {
                relation: rel,
                reason,
            },
        });
    }
    None
}

/// Reflects every exec type and routine `d` mentions, and the receiver
/// routines `x.m` names on a mentioned type; the first failure is V1003.
pub(crate) fn reflect_mentions(
    s: &mut Session,
    reflector: Option<&mut Reflector<'_>>,
    d: &ProofDecl,
    reflected: &mut Vec<String>,
) -> Option<ProofError> {
    let decl = &d.module.decls[0];
    let mut seen = BTreeSet::new();
    let mut mentions = crate::cache::mentioned_paths(decl);
    let r = reflector?;
    let mut types = BTreeSet::new();
    if r.find_type(&d.module.namespace.join("::")).is_some() {
        types.insert(d.module.namespace.join("::"));
    }
    for p in &mentions {
        if let Some(c) = candidates(&d.module.namespace, p)
            .into_iter()
            .find(|c| r.find_type(c).is_some())
        {
            types.insert(c);
        }
        if let Some((parent, _)) = p.rsplit_once("::") {
            if let Some(c) = candidates(&d.module.namespace, parent)
                .into_iter()
                .find(|c| r.find_type(c).is_some())
            {
                types.insert(c);
            }
        }
    }
    for t in &types {
        if let Err(e) = r.reflect_type(s, t) {
            let mut err = e.to_proof_error();
            err.decl = d.path.clone();
            err.span = decl.name().span;
            return Some(err);
        }
    }
    for m in super::laws::method_names(decl) {
        for t in &types {
            let path = format!("{t}::{m}");
            if r.has_routine(&path) {
                mentions.push(path);
            }
        }
    }
    for p in mentions {
        for c in candidates(&d.module.namespace, routine_of(&p)) {
            if !seen.insert(c.clone()) || !r.has_routine(&c) {
                continue;
            }
            match reflect_routine(s, r, &c, reflected) {
                Ok(_) => {}
                Err(e) => {
                    let mut err = e.to_proof_error();
                    err.decl = d.path.clone();
                    err.span = decl.name().span;
                    if let ProofErrorKind::NotReflectable { construct, .. } = &mut err.kind {
                        if e.routine != c {
                            *construct = format!("{c}: {construct}");
                        } else {
                            *construct = format!("`{c}`: {construct}");
                        }
                    }
                    return Some(err);
                }
            }
            break;
        }
    }
    None
}

pub(crate) fn locate(input: &ProofInput, file: &str, error: ProofError) -> ProofDiagnostic {
    let (line, column, length) = match input.sources.get(file) {
        Some(src) => {
            let (l, c) = src.position(error.span.start);
            (l, c, src.char_len(error.span.start, error.span.end))
        }
        None => (1, 1, 1),
    };
    ProofDiagnostic {
        error,
        file: file.to_string(),
        line,
        column,
        length,
        counterexample: None,
    }
}

fn read_cache(path: &FsPath) -> VerdictCache {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| VerdictCache::from_text(&t))
        .unwrap_or_default()
}

fn write_cache(path: &FsPath, cache: &VerdictCache) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, cache.to_text()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// The goals before the tactic at 1-based `line`/`column` of `file`, with the
/// full path of the declaration they belong to. `file` is compared after
/// canonicalization.
pub fn goals_at(
    input: &ProofInput,
    outcome: &ProofOutcome,
    file: &FsPath,
    line: usize,
    column: usize,
) -> Option<(String, Vec<crate::tactic::GoalView>)> {
    let session = outcome.session.as_ref()?;
    let wanted = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    for (path, src) in &input.sources {
        let same = FsPath::new(path)
            .canonicalize()
            .map(|p| p == wanted)
            .unwrap_or(false);
        if !same {
            continue;
        }
        let offset = src.offset(line, column);
        let d = input
            .decls
            .iter()
            .find(|d| d.module.file == *path && d.module.decls[0].span.contains(offset))?;
        let goals = session.goals_at(&d.path, offset).unwrap_or_default();
        return Some((d.path.clone(), goals));
    }
    None
}

/// Reflects the routine at `path` once, recording its fingerprint, which
/// folds in the fingerprints of every routine it calls.
pub(crate) fn reflect_routine(
    s: &mut Session,
    r: &mut Reflector<'_>,
    path: &str,
    reflected: &mut Vec<String>,
) -> Result<crate::reflect::ReflectedFn, crate::reflect::ReflectError> {
    if let Some(f) = r.reflected(path) {
        if s.engine.globals.fingerprints.contains_key(path) {
            return Ok(f.clone());
        }
    }
    let f = r.reflect(s, path)?;
    let fp = r.fingerprint(s, path).unwrap_or_default();
    let fps = &mut s.engine.globals.fingerprints;
    fps.insert(path.to_string(), fp);
    for l in &f.loops {
        fps.insert(l.fol_name.clone(), fp);
    }
    let surface = crate::cache::fingerprint_surface(&mut s.engine, path, f.kernel);
    let surfaces = &mut s.engine.globals.surfaces;
    surfaces.insert(path.to_string(), surface);
    reflected.push(path.to_string());
    Ok(f)
}
