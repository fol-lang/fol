//! V-family diagnostics: a one-line headline at the source position, with
//! the goals in FOL syntax as a note.

use fol_diagnostics::{Diagnostic, DiagnosticLocation, ToDiagnostic};

use super::run::ProofDiagnostic;
use crate::error::ProofErrorKind;
use crate::tactic::GoalView;

fn render_goals(goals: &[GoalView]) -> String {
    crate::tactic::render_goals(goals)
        .lines()
        .map(|l| format!("    {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl ProofDiagnostic {
    /// The first line of the error, without goals.
    pub fn headline(&self) -> String {
        let e = &self.error;
        match &e.kind {
            ProofErrorKind::UnsolvedGoals { .. } => format!("unsolved goals in `{}`", e.decl),
            ProofErrorKind::TacticFailed {
                tactic, message, ..
            } => format!("tactic `{tactic}` failed in `{}`: {message}", e.decl),
            ProofErrorKind::FuelExhausted { what, .. } => {
                format!("{what} ran out of fuel in `{}`", e.decl)
            }
            _ => e.message(),
        }
    }
}

impl ToDiagnostic for ProofDiagnostic {
    fn to_diagnostic(&self) -> Diagnostic {
        let mut d = Diagnostic::error(self.error.code(), self.headline()).with_primary_label(
            DiagnosticLocation {
                file: (!self.file.is_empty()).then(|| self.file.clone()),
                line: self.line,
                column: self.column,
                length: Some(self.length),
            },
        );
        match &self.error.kind {
            ProofErrorKind::UnsolvedGoals { goals } => {
                d = d.with_note(format!("remaining goals:\n{}", render_goals(goals)));
            }
            ProofErrorKind::TacticFailed { goals, .. } => {
                d = d.with_note(format!("goal before the tactic:\n{}", render_goals(goals)));
            }
            ProofErrorKind::FuelExhausted { goals, .. } => {
                if !goals.is_empty() {
                    d = d.with_note(format!("goal:\n{}", render_goals(goals)));
                }
                d = d.with_help("raise this theorem's limit with `thm[lim = N]`");
            }
            ProofErrorKind::KernelRejected { .. } => {
                d = d.with_help(
                    "the elaborator built a term the kernel refused; this is a prover bug",
                );
            }
            _ => {}
        }
        if let Some(witness) = &self.counterexample {
            d = d.with_note(witness.clone());
        }
        d
    }
}
