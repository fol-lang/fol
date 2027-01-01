//! The proof pass of `code check` and `code build`, and `fol tool proof`.

use std::path::{Path, PathBuf};

use fol_proof::front::{ProofInput, ProofOptions, ProofOutcome};

use crate::cli::{ProofCommand, ProofSubcommand};
use crate::{
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
    FrontendWorkspace,
};

/// What the proof pass of one or more source scopes found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProofSummary {
    pub theorems: usize,
    pub cached: usize,
    pub axioms: Vec<String>,
    pub has_proofs: bool,
    pub fuzz_samples: usize,
}

impl ProofSummary {
    pub fn absorb(&mut self, other: ProofSummary) {
        self.theorems += other.theorems;
        self.cached += other.cached;
        self.has_proofs |= other.has_proofs;
        self.fuzz_samples += other.fuzz_samples;
        for a in other.axioms {
            if !self.axioms.contains(&a) {
                self.axioms.push(a);
            }
        }
    }

    /// The summary suffix: theorem counts, optional fuzz count, then one line per axiom use.
    pub fn render(&self) -> String {
        if self.theorems == 0 && self.axioms.is_empty() && self.fuzz_samples == 0 {
            return String::new();
        }
        let mut out = String::new();
        if self.theorems > 0 || !self.axioms.is_empty() {
            out.push_str(&format!("; {} theorem(s) proved", self.theorems));
            if self.cached > 0 {
                out.push_str(&format!(" ({} from the verdict cache)", self.cached));
            }
        }
        if self.fuzz_samples > 0 {
            out.push_str(&format!("; fuzz checked {} sample(s)", self.fuzz_samples));
        }
        for a in &self.axioms {
            out.push_str(&format!("\naxiom: {a}"));
        }
        out
    }
}

/// The verdict cache file of the package at `package_root` for `pointer_width` bits.
pub fn cache_path_for(
    workspace: &FrontendWorkspace,
    package_root: &Path,
    pointer_width: u16,
) -> PathBuf {
    let canonical = package_root
        .canonicalize()
        .unwrap_or_else(|_| package_root.to_path_buf());
    let name = package_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("package");
    let id = fol_proof::cache::fnv(canonical.display().to_string().as_bytes());
    let file = if pointer_width == fol_types::IntWidth::DEFAULT_POINTER_WIDTH {
        format!("{name}-{id:016x}.verdicts")
    } else {
        format!("{name}-{id:016x}-p{pointer_width}.verdicts")
    };
    workspace.build_root.join("proof").join(file)
}

fn options(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    root: &Path,
    pointer_width: u16,
) -> ProofOptions {
    ProofOptions {
        cache_path: Some(cache_path_for(workspace, root, pointer_width)),
        recheck: config.proof_recheck,
        pointer_width: Some(pointer_width),
        deny_admit: config.proof_deny_admit,
        record_trace: false,
        trace: Default::default(),
        cancel: None,
    }
}

/// Checks every erased declaration of `input`; a failing proof fails the command.
pub fn run_proof_pass(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    input: &ProofInput,
    lowered: &mut fol_lower::LoweredWorkspace,
) -> FrontendResult<ProofSummary> {
    if input.is_empty() {
        fol_lower::check_promises(lowered, &Default::default())
            .map_err(FrontendError::from_errors)?;
        return Ok(ProofSummary::default());
    }
    let mut fuzz_samples = 0usize;
    if let Some(samples) = config.proof_fuzz_samples {
        let report = fol_proof::fuzz::fuzz_workspace(input, lowered, samples);
        if !report.is_ok() {
            let diags = report
                .failures
                .iter()
                .map(|f| f.to_diagnostic(input))
                .collect();
            return Err(FrontendError::from_errors(diags));
        }
        fuzz_samples = report.samples_tested;
    }
    let mut outcome = fol_proof::front::check(
        input,
        Some(lowered),
        &options(workspace, config, package_root, lowered.pointer_width()),
    );
    if !outcome.is_ok() {
        return Err(FrontendError::from_errors(outcome.diagnostics));
    }
    fol_lower::check_promises(lowered, &outcome.proven_routines(input))
        .map_err(FrontendError::from_errors)?;
    if config.proof_opt {
        outcome
            .remove_checks(lowered, config.sums_wrap)
            .map_err(|error| FrontendError::new(FrontendErrorKind::Internal, error))?;
    }
    let mut summary = summary_of(&outcome);
    summary.has_proofs = true;
    summary.fuzz_samples = fuzz_samples;
    Ok(summary)
}

fn summary_of(outcome: &ProofOutcome) -> ProofSummary {
    ProofSummary {
        theorems: outcome
            .theorems()
            .filter(|v| v.accepted && !v.assumed)
            .count(),
        cached: outcome
            .theorems()
            .filter(|v| v.cached && !v.assumed)
            .count(),
        axioms: outcome.axiom_lines(),
        has_proofs: !outcome.verdicts.is_empty(),
        fuzz_samples: 0,
    }
}

/// A source scope whose proofs were checked.
pub(crate) struct Checked {
    pub input: ProofInput,
    pub lowered: fol_lower::LoweredWorkspace,
    pub outcome: ProofOutcome,
}

/// Checks every source scope of the workspace.
pub(crate) fn outcomes(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    recheck: bool,
) -> FrontendResult<Vec<Checked>> {
    let mut out = Vec::new();
    for member in &workspace.members {
        let (fol_model, scopes) =
            crate::compile::member_check_scopes(Some(workspace), &member.root, config)?;
        for scope in scopes {
            let (input, lowered) = crate::compile::front_end_member(
                workspace,
                config,
                &member.root,
                &scope.root,
                fol_model,
                scope.board,
                scope.pointer_width,
                Some(&scope.target),
                Some(&scope.c_imports),
            )?;
            let mut opts = options(workspace, config, &member.root, lowered.pointer_width());
            opts.recheck |= recheck;
            opts.record_trace |= recheck;
            let outcome = fol_proof::front::check(&input, Some(&lowered), &opts);
            out.push(Checked {
                input,
                lowered,
                outcome,
            });
        }
    }
    Ok(out)
}

/// Whether the full path `path` is what the user named by `query`.
fn names(path: &str, query: &str) -> bool {
    path == query || path.ends_with(&format!("::{query}"))
}

pub fn proof_tool_command(
    command: &ProofCommand,
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let json = matches!(command.output.output, Some(crate::OutputMode::Json))
        || matches!(config.output.mode, crate::OutputMode::Json);
    match &command.command {
        ProofSubcommand::Axioms { path } => axioms(workspace, config, path, json),
        ProofSubcommand::Show { path } => show(workspace, config, path),
        ProofSubcommand::Goals { file, line, column } => {
            goals(workspace, config, file, *line, *column, json)
        }
        ProofSubcommand::Fuzz { samples } => fuzz(workspace, config, *samples),
        ProofSubcommand::Audit { strict, .. } => {
            crate::proof_audit::audit(workspace, config, *strict, json)
        }
    }
}

fn fuzz(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    samples: usize,
) -> FrontendResult<FrontendCommandResult> {
    let mut targets = 0usize;
    let mut tested = 0usize;
    for member in &workspace.members {
        let (fol_model, scopes) =
            crate::compile::member_check_scopes(Some(workspace), &member.root, config)?;
        for scope in scopes {
            let (input, lowered) = crate::compile::front_end_member(
                workspace,
                config,
                &member.root,
                &scope.root,
                fol_model,
                scope.board,
                scope.pointer_width,
                Some(&scope.target),
                Some(&scope.c_imports),
            )?;
            let report = fol_proof::fuzz::fuzz_workspace(&input, &lowered, samples);
            if !report.is_ok() {
                let diags = report
                    .failures
                    .iter()
                    .map(|f| f.to_diagnostic(&input))
                    .collect();
                return Err(FrontendError::from_errors(diags));
            }
            targets += report.targets_checked;
            tested += report.samples_tested;
        }
    }
    Ok(FrontendCommandResult::new(
        "proof fuzz",
        format!("fuzz checked {tested} sample(s) across {targets} target(s)"),
    )
    .with_json_payload(
        fol_json::json!({ "samples_tested": tested, "targets_checked": targets }).to_string(),
    ))
}

fn axioms(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    query: &str,
    json: bool,
) -> FrontendResult<FrontendCommandResult> {
    let mut lines = Vec::new();
    let mut json_entries: Vec<fol_json::Value> = Vec::new();
    let mut found = 0;
    for Checked { outcome, .. } in outcomes(workspace, config, false)? {
        for c in &outcome.trusted_asm_contracts {
            if names(&c.routine, query) {
                found += 1;
                lines.push(format!(
                    "{}: trusted asm contract ({} req, {} ens)",
                    c.routine,
                    c.requires.len(),
                    c.ensures.len()
                ));
                if json {
                    json_entries.push(fol_json::json!({
                        "path": c.routine.clone(),
                        "status": "trusted_asm_contract",
                        "requires": c.requires.len(),
                        "ensures": c.ensures.len(),
                    }));
                }
            }
        }
        let Some(session) = &outcome.session else {
            continue;
        };
        for v in outcome.theorems().filter(|v| names(&v.path, query)) {
            found += 1;
            if !v.accepted {
                lines.push(format!("{}: not proved", v.path));
                if json {
                    json_entries.push(fol_json::json!({
                        "path": v.path.clone(),
                        "status": "not_proved",
                        "axioms": [],
                    }));
                }
                continue;
            }
            let axioms = session
                .axioms_of(&v.path)
                .unwrap_or_else(|| v.axioms.clone());
            if v.assumed {
                lines.push(format!("{}: assumed (`thm[axm]`)", v.path));
                if json {
                    json_entries.push(fol_json::json!({
                        "path": v.path.clone(),
                        "status": "assumed",
                        "axioms": axioms,
                    }));
                }
            } else if axioms.is_empty() {
                lines.push(format!("{}: no axioms", v.path));
                if json {
                    json_entries.push(fol_json::json!({
                        "path": v.path.clone(),
                        "status": "proved",
                        "axioms": [],
                    }));
                }
            } else {
                lines.push(format!("{}: {}", v.path, axioms.join(", ")));
                if json {
                    json_entries.push(fol_json::json!({
                        "path": v.path.clone(),
                        "status": "proved",
                        "axioms": axioms,
                    }));
                }
            }
        }
    }
    if found == 0 {
        return Err(no_theorem(query));
    }
    let mut result = FrontendCommandResult::new(
        "proof axioms",
        format!("{found} theorem(s) named `{query}`"),
    );
    if json {
        let rendered = fol_json::to_string_pretty(&fol_json::Value::Array(json_entries))
            .map_err(|e| FrontendError::new(FrontendErrorKind::Internal, e.to_string()))?;
        result.payload = Some(rendered + "\n");
    } else {
        result.payload = Some(lines.join("\n") + "\n");
    }
    Ok(result)
}

fn show(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    query: &str,
) -> FrontendResult<FrontendCommandResult> {
    for member in &workspace.members {
        let (fol_model, scopes) =
            crate::compile::member_check_scopes(Some(workspace), &member.root, config)?;
        for scope in scopes {
            let (input, lowered) = crate::compile::front_end_member(
                workspace,
                config,
                &member.root,
                &scope.root,
                fol_model,
                scope.board,
                scope.pointer_width,
                Some(&scope.target),
                Some(&scope.c_imports),
            )?;
            let measures = fol_proof::front::run::measures(&input, &lowered);
            let mut reflector = fol_proof::reflect::Reflector::new(&lowered, measures);
            let Some(path) = reflector
                .routines()
                .into_iter()
                .map(|(p, _)| p)
                .find(|p| names(p, query))
            else {
                continue;
            };
            let mut session = fol_proof::Session::new_for(lowered.pointer_width())
                .map_err(|e| FrontendError::new(FrontendErrorKind::Internal, e))?;
            if let Err(e) = reflector.reflect(&mut session, &path) {
                return Err(FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    e.to_proof_error().to_string(),
                ));
            }
            let text = reflector.show(&mut session, &path).unwrap_or_default();
            let mut result =
                FrontendCommandResult::new("proof show", format!("reflected `{path}`"));
            result.payload = Some(text);
            return Ok(result);
        }
    }
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!("no exec routine named `{query}` in this workspace"),
    ))
}

fn goals(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    file: &str,
    line: usize,
    column: usize,
    json: bool,
) -> FrontendResult<FrontendCommandResult> {
    let wanted = config.working_directory.join(file);
    for Checked { input, outcome, .. } in outcomes(workspace, config, true)? {
        let Some((decl, goals)) =
            fol_proof::front::goals_at(&input, &outcome, &wanted, line, column)
        else {
            continue;
        };
        let mut result = FrontendCommandResult::new(
            "proof goals",
            format!("goals of `{decl}` at {file}:{line}:{column}"),
        );
        if json {
            let goals_json: Vec<fol_json::Value> = goals
                .iter()
                .map(|g| {
                    let hyps: Vec<fol_json::Value> = g
                        .hyps
                        .iter()
                        .map(|(names, ty)| {
                            fol_json::json!({
                                "names": names.clone(),
                                "type": ty.clone(),
                            })
                        })
                        .collect();
                    fol_json::json!({
                        "hypotheses": hyps,
                        "target": g.target.clone(),
                    })
                })
                .collect();
            let payload = fol_json::json!({
                "decl": decl,
                "file": file,
                "line": line,
                "column": column,
                "goals": goals_json,
            });
            let rendered = fol_json::to_string_pretty(&payload)
                .map_err(|e| FrontendError::new(FrontendErrorKind::Internal, e.to_string()))?;
            result.payload = Some(rendered + "\n");
        } else {
            result.payload = Some(fol_proof::tactic::render_goals(&goals) + "\n");
        }
        return Ok(result);
    }
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!("no theorem proof at {file}:{line}:{column}"),
    ))
}

fn no_theorem(query: &str) -> FrontendError {
    FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!("no theorem named `{query}` in this workspace"),
    )
}
