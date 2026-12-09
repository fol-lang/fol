//! Proof support for the language server: `fol/goals` and theorem hover.

use fol_parser::ast::AstNode;
use fol_proof::front::{ProofDecl, ProofInput, ProofOptions, ProofOutcome, SourceText};
use fol_proof::pre::DeclKind;

use super::semantic::SemanticSnapshot;
use super::types::{LspProofGoal, LspProofGoals, LspProofHypothesis};
use crate::LspPosition;

#[derive(Default)]
pub(super) struct ProofOutcomeCache(std::sync::OnceLock<ProofOutcome>);

impl std::fmt::Debug for ProofOutcomeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProofOutcomeCache")
            .field(&self.0.get().is_some())
            .finish()
    }
}

impl ProofOutcomeCache {
    pub(super) fn new() -> Self {
        Self(std::sync::OnceLock::new())
    }

    fn get_or_init(&self, init: impl FnOnce() -> ProofOutcome) -> &ProofOutcome {
        self.0.get_or_init(init)
    }
}

fn item_triggers_proof_collection(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => item_triggers_proof_collection(node),
        AstNode::StdDecl { body, .. } => body.iter().any(AstNode::is_erased_declaration),
        AstNode::TypeDecl { contracts, .. } => !contracts.is_empty(),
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

impl SemanticSnapshot {
    /// Checks every erased declaration once per snapshot, caching the outcome.
    fn proof_outcome(&self, input: &ProofInput) -> &ProofOutcome {
        self.proof_outcome.get_or_init(|| {
            let lowered = self
                .typed_workspace
                .clone()
                .and_then(|typed| fol_lower::Lowerer::new().lower_typed_workspace(typed).ok());
            fol_proof::front::check(input, lowered.as_ref(), &ProofOptions::default())
        })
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
        let outcome = self.proof_outcome(input);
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
