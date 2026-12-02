//! Proof support for the language server: the `fol/goals` request and the
//! statement and axioms a theorem hover shows. Both run the proof pass of the
//! document's package on demand, without a verdict cache.

use fol_proof::front::{ProofDecl, ProofInput, ProofOptions, ProofOutcome, SourceText};
use fol_proof::pre::DeclKind;

use super::semantic::SemanticSnapshot;
use super::types::{LspProofGoal, LspProofGoals, LspProofHypothesis};
use crate::LspPosition;

/// The proof input of `resolved`, when its entry package declares any
/// erased declaration; source files are read from disk.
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
                .any(|item| item.node.is_erased_declaration())
        });
    if !declares {
        return None;
    }
    let input = fol_proof::front::collect(resolved);
    (!input.is_empty()).then_some(input)
}

impl SemanticSnapshot {
    /// Checks every erased declaration, reflecting exec routines from a
    /// fresh lowering of the typed workspace when it lowers.
    fn run_proof_pass(&self, input: &ProofInput) -> ProofOutcome {
        let lowered = self
            .typed_workspace
            .clone()
            .and_then(|typed| fol_lower::Lowerer::new().lower_typed_workspace(typed).ok());
        fol_proof::front::check(input, lowered.as_ref(), &ProofOptions::default())
    }

    /// The goals before the tactic at `position` (0-based line, character
    /// column), or `None` outside every theorem of the analyzed document.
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
        let outcome = self.run_proof_pass(input);
        let goals = outcome
            .session
            .as_ref()?
            .goals_at(&decl.path, offset)
            .unwrap_or_default();
        Some(LspProofGoals {
            theorem: decl.path.clone(),
            rendered: fol_proof::tactic::render_goals(&goals),
            goals: goals
                .into_iter()
                .map(|goal| LspProofGoal {
                    hypotheses: goal
                        .hyps
                        .into_iter()
                        .map(|(names, ty)| LspProofHypothesis { names, ty })
                        .collect(),
                    target: goal.target,
                })
                .collect(),
        })
    }

    /// The hover of a theorem: its header and statement as written, then
    /// whether it is proved and which axioms it rests on.
    pub(super) fn hover_for_theorem(
        &self,
        symbol: &fol_resolver::ResolvedSymbol,
    ) -> Option<String> {
        let input = self.proof_input.as_ref()?;
        let file = symbol.origin.as_ref()?.file.as_deref()?;
        let decl = input.decls.iter().find(|decl| {
            decl.module.file == file
                && decl.module.decls.first().is_some_and(|d| {
                    matches!(d.kind, DeclKind::Thm(_)) && d.name().text == symbol.name
                })
        })?;
        let source = input.sources.get(file)?;
        let header = theorem_header(source, decl)?;
        let outcome = self.run_proof_pass(input);
        let verdict = outcome.theorems().find(|v| v.path == decl.path);
        let status = match verdict {
            Some(v) if v.accepted && v.assumed => "assumed (`thm[axm]`)".to_string(),
            Some(v) if v.accepted && v.axioms.is_empty() => "proved; axioms: none".to_string(),
            Some(v) if v.accepted => format!("proved; axioms: {}", v.axioms.join(", ")),
            _ => match first_error(&outcome, decl) {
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

/// `name(params): statement` of a theorem, from its source text with
/// layout collapsed to single spaces.
fn theorem_header(source: &SourceText, decl: &ProofDecl) -> Option<String> {
    let d = decl.module.decls.first()?;
    let start = d.name().span.start as usize;
    let end = (d.span.end as usize).min(source.text.len());
    let text = source.text.get(start..end)?;
    let colon = top_level_colon(text)?;
    let statement = &text[colon + 1..statement_end(text, colon + 1)];
    Some(format!(
        "{}: {}",
        collapse_layout(&text[..colon]),
        collapse_layout(statement)
    ))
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
}
