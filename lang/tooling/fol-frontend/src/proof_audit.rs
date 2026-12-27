//! `fol tool proof audit`: what the programs of a workspace take on trust.

use std::path::Path;

use fol_proof::front::{Audit, TrustKind, Trusted};

use crate::{
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
    FrontendWorkspace,
};

/// Lists the trust of every program. With `strict`, a proof that ends with
/// `admit` fails the command.
pub fn audit(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    strict: bool,
    json: bool,
) -> FrontendResult<FrontendCommandResult> {
    let mut audit = Audit::default();
    for checked in crate::proof::outcomes(workspace, config, false)? {
        if !checked.outcome.is_ok() {
            return Err(FrontendError::from_errors(checked.outcome.diagnostics));
        }
        audit.join(Audit::of(
            &checked.input,
            &checked.lowered,
            &checked.outcome,
        ));
    }

    let root = workspace.root.root.as_path();
    let admits = audit.count(TrustKind::Admit);
    let is_refused = strict && admits > 0;
    let report = if json {
        to_json(&audit, root, !is_refused)?
    } else {
        to_text(&audit, root)
    };
    if is_refused {
        let detail = if json {
            report
        } else {
            format!("{admits} proof step(s) are admitted, not proved\n{report}")
        };
        return Err(FrontendError::new(FrontendErrorKind::CommandFailed, detail));
    }
    let summary = match audit.trusted.len() {
        0 => "nothing is taken on trust".to_string(),
        count => format!("{count} thing(s) are taken on trust"),
    };
    let mut result = FrontendCommandResult::new("proof audit", summary);
    result.payload = Some(report);
    Ok(result)
}

/// The file of a thing from the root of the workspace, if it lies there.
fn file_of(one: &Trusted, root: &Path) -> String {
    let file = Path::new(&one.file);
    file.strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string()
}

fn place(one: &Trusted, root: &Path) -> String {
    match one.line {
        0 => "unknown place".to_string(),
        line => format!("{}:{line}", file_of(one, root)),
    }
}

fn to_text(audit: &Audit, root: &Path) -> String {
    const WIDTH: usize = 16;
    let mut lines: Vec<String> = Vec::new();
    for one in &audit.trusted {
        let kind = one.kind.as_str();
        lines.push(format!("{kind:<WIDTH$}{}  {}", one.name, place(one, root)));
    }
    if !audit.theorems.is_empty() {
        lines.push(String::new());
        lines.push("theorems that rest on more than the kernel:".to_string());
    }
    for (theorem, grounds) in &audit.theorems {
        let grounds: Vec<&str> = grounds.iter().map(String::as_str).collect();
        lines.push(format!("  {theorem}: {}", grounds.join(", ")));
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

fn to_json(audit: &Audit, root: &Path, ok: bool) -> FrontendResult<String> {
    let trusted: Vec<fol_json::Value> = audit
        .trusted
        .iter()
        .map(|one| {
            fol_json::json!({
                "kind": one.kind.as_str(),
                "name": one.name.clone(),
                "file": file_of(one, root),
                "line": one.line,
            })
        })
        .collect();
    let theorems: Vec<fol_json::Value> = audit
        .theorems
        .iter()
        .map(|(theorem, grounds)| {
            let grounds: Vec<String> = grounds.iter().cloned().collect();
            fol_json::json!({ "path": theorem.clone(), "rests_on": grounds })
        })
        .collect();
    let report = fol_json::json!({ "ok": ok, "trusted": trusted, "theorems": theorems });
    fol_json::to_string_pretty(&report)
        .map(|text| text + "\n")
        .map_err(|error| FrontendError::new(FrontendErrorKind::Internal, error.to_string()))
}
