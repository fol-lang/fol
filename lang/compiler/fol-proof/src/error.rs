//! Proof errors: the V diagnostic family, with spans and the goals involved.

use std::fmt;

use crate::pre::Span;
use crate::tactic::{render_goals, GoalView};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProofErrorKind {
    /// V1002: the proof ended (or a block closed) with goals left.
    UnsolvedGoals { goals: Vec<GoalView> },
    /// V1004: a tactic could not run; `goals` are the goals before it.
    TacticFailed {
        tactic: String,
        message: String,
        goals: Vec<GoalView>,
    },
    /// V1005: elaboration, tactic, or reduction fuel ran out.
    FuelExhausted { what: String, goals: Vec<GoalView> },
    /// V1006: the kernel refused a declaration for positivity or universes.
    Positivity { message: String },
    /// V1007: a statement or definition is ill-formed (unknown name, type mismatch).
    Elaboration { message: String },
    /// V9001: the kernel rejected an elaborated term, which is an elaborator bug.
    KernelRejected { message: String },
    /// V1003: an exec routine is not reflectable; `construct` is the first offender.
    NotReflectable { construct: String, message: String },
    /// V1003: the declaration names an exec `log` or `con` relation that no
    /// mounted logic program holds; `reason` says why.
    LogicUnmounted { relation: String, reason: String },
    /// V1008: a type claims a standard whose law it does not prove.
    LawUnproven(Box<LawUnproven>),
}

/// The law, the standard, and the conforming type of a V1008.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LawUnproven {
    pub standard: String,
    pub law: String,
    pub ty: String,
    /// The conforming type's generic parameters, `[T]` for `Box(T)`.
    pub generics: Vec<String>,
    pub fault: LawFault,
}

/// Why a standard's law is unproven for a conforming type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LawFault {
    /// No `thm (T)law`, no default proof, and no automatic proof: the law as
    /// written, the standard's generics paired with the claim's arguments,
    /// and the tactics that were tried.
    Missing {
        law_text: String,
        generics: Vec<(String, String)>,
        tried: Vec<String>,
    },
    /// An unqualified `thm (T)law` where another claimed standard has a law
    /// of the same name.
    Ambiguous { others: Vec<String> },
    /// The `thm (T)law` (or `thm (T)S::law`, spelled in `written`) states
    /// something other than the instantiated law.
    Mismatch {
        written: String,
        law_statement: String,
        proof_statement: String,
    },
    /// A routine with a `req` is used where no call can be checked.
    Unchecked { place: String },
    /// The parts of a contract or an invariant that were not proved.
    Obligations(Vec<Obligation>),
}

/// A part of a contract, by its role and what it is about, such as
/// `overflow-total`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Obligation {
    pub name: String,
    /// The goal with its hypotheses.
    pub goal: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofError {
    /// The declaration the error belongs to.
    pub decl: String,
    pub span: Span,
    pub kind: ProofErrorKind,
}

impl ProofError {
    pub fn code(&self) -> &'static str {
        match self.kind {
            ProofErrorKind::UnsolvedGoals { .. } => "V1002",
            ProofErrorKind::TacticFailed { .. } => "V1004",
            ProofErrorKind::FuelExhausted { .. } => "V1005",
            ProofErrorKind::Positivity { .. } => "V1006",
            ProofErrorKind::Elaboration { .. } => "V1007",
            ProofErrorKind::KernelRejected { .. } => "V9001",
            ProofErrorKind::NotReflectable { .. } | ProofErrorKind::LogicUnmounted { .. } => {
                "V1003"
            }
            ProofErrorKind::LawUnproven { .. } => "V1008",
        }
    }

    pub fn message(&self) -> String {
        match &self.kind {
            ProofErrorKind::UnsolvedGoals { goals } => {
                format!(
                    "unsolved goals in `{}`:\n{}",
                    self.decl,
                    render_goals(goals)
                )
            }
            ProofErrorKind::TacticFailed {
                tactic,
                message,
                goals,
            } => format!(
                "tactic `{tactic}` failed in `{}`: {message}\ngoal before it:\n{}",
                self.decl,
                render_goals(goals)
            ),
            ProofErrorKind::FuelExhausted { what, goals } => {
                let mut s = format!(
                    "{what} ran out of fuel in `{}`; raise it with `thm[lim = N]`",
                    self.decl
                );
                if !goals.is_empty() {
                    s.push_str(&format!("\ngoal:\n{}", render_goals(goals)));
                }
                s
            }
            ProofErrorKind::Positivity { message } => {
                format!(
                    "`{}` is not a valid inductive definition: {message}",
                    self.decl
                )
            }
            ProofErrorKind::Elaboration { message } => format!("in `{}`: {message}", self.decl),
            ProofErrorKind::KernelRejected { message } => format!(
                "the kernel rejected the elaborated `{}` (an elaborator bug): {message}",
                self.decl
            ),
            ProofErrorKind::NotReflectable { construct, message } => {
                format!("`{}` is not reflectable: {construct}: {message}", self.decl)
            }
            ProofErrorKind::LogicUnmounted { relation, reason } => format!(
                "`{}` names the exec logical `{relation}`, which the prover cannot read: {reason}",
                self.decl
            ),
            ProofErrorKind::LawUnproven(u) => {
                let LawUnproven {
                    standard,
                    law,
                    generics,
                    ..
                } = u.as_ref();
                let (ty, over) = if generics.is_empty() {
                    (u.ty.clone(), String::new())
                } else {
                    let gs = generics.join(", ");
                    (format!("{}[{gs}]", u.ty), format!("({gs})(..)"))
                };
                match &u.fault {
                    LawFault::Missing {
                        law_text,
                        generics,
                        tried,
                    } => {
                        let at: Vec<String> =
                            generics.iter().map(|(g, a)| format!("{g} = {a}")).collect();
                        let at = if at.is_empty() {
                            String::new()
                        } else {
                            format!(" with {}", at.join(", "))
                        };
                        let tried: Vec<String> = tried.iter().map(|t| format!("`{t}`")).collect();
                        format!(
                            "`{ty}` claims `{standard}` but does not prove its law `{law}`: \
                             `{law_text}`{at}; {} did not prove it; write \
                             `thm ({ty}){law}{over}: ... = prf {{ ... }};`",
                            tried.join(" and ")
                        )
                    }
                    LawFault::Ambiguous { others } => format!(
                        "`thm ({ty}){law}` is ambiguous: `{law}` is a law of `{standard}` and of \
                         `{}`; prove it as `thm ({ty}){standard}::{law}`",
                        others.join("`, `")
                    ),
                    LawFault::Mismatch {
                        written,
                        law_statement,
                        proof_statement,
                    } => format!(
                        "`thm ({ty}){written}` does not state the law `{law}` of `{standard}` at `{ty}`:\n\
                         the law is   {law_statement}\nthe proof has {proof_statement}"
                    ),
                    LawFault::Unchecked { place } => format!(
                        "`{ty}` has a `req`, which cannot be checked where it is {place}; use a \
                         routine without one there, which calls `{ty}` once its `req` holds"
                    ),
                    LawFault::Obligations(parts) => {
                        let kept = match law.as_str() {
                            "spec" => "contract",
                            _ => "invariant",
                        };
                        let mut text = format!("`{ty}` does not keep its {kept}");
                        if let Some(first) = parts.first() {
                            let Obligation { name, goal } = first;
                            text.push_str(&format!(": `{name}` is not proved\n{goal}"));
                        }
                        let others: Vec<String> = parts
                            .iter()
                            .skip(1)
                            .map(|part| format!("`{}`", part.name))
                            .collect();
                        if !others.is_empty() {
                            text.push_str(&format!("\nalso not proved: {}", others.join(", ")));
                        }
                        let law = law.split(' ').next().unwrap_or(law);
                        text.push_str(&format!("\nprove it in `thm ({ty}){law}(..): .. = prf {{ .. }};`"));
                        text
                    }
                }
            }
        }
    }

    /// The goals the error carries (empty when it carries none).
    pub fn goals(&self) -> &[GoalView] {
        match &self.kind {
            ProofErrorKind::UnsolvedGoals { goals }
            | ProofErrorKind::TacticFailed { goals, .. }
            | ProofErrorKind::FuelExhausted { goals, .. } => goals,
            _ => &[],
        }
    }
}

impl fmt::Display for ProofError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for ProofError {}
