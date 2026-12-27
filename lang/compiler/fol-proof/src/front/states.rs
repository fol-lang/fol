//! The two states of a value that a routine changes through a `[mut, bor]`
//! parameter: `p.old` at the entry and `p.new` at the exit.

use std::collections::BTreeSet;

use crate::pre::{Path, PatternKind, Term, TermKind};

/// Which clause of a routine speaks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Clause {
    Requires,
    Ensures,
    Invariant,
}

/// The name that a clause knows the first value of a loan by.
pub fn old_name(loan: &str) -> String {
    format!("{loan}.old")
}

/// The name that `ens` knows the last value of a loan by.
pub fn new_name(loan: &str) -> String {
    format!("{loan}.new")
}

/// Replaces the states of the loans by the names that stand for them.
pub fn name_states(
    terms: &[Term],
    loans: &BTreeSet<String>,
    clause: Clause,
) -> Result<Vec<Term>, String> {
    let mut terms = terms.to_vec();
    if !loans.is_empty() {
        for term in &mut terms {
            rename(term, loans, clause)?;
        }
    }
    Ok(terms)
}

fn single<'a>(term: &'a Term, loans: &BTreeSet<String>) -> Option<&'a str> {
    match &term.kind {
        TermKind::Name(path) if path.is_single() && loans.contains(path.last()) => {
            Some(path.last())
        }
        _ => None,
    }
}

fn without(loans: &BTreeSet<String>, hidden: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    let mut left = loans.clone();
    for name in hidden {
        left.remove(&name);
    }
    left
}

fn rename(term: &mut Term, loans: &BTreeSet<String>, clause: Clause) -> Result<(), String> {
    let span = term.span;
    if let Some(loan) = single(term, loans) {
        return match clause {
            Clause::Ensures => Err(format!(
                "`{loan}` changes in the routine, so `ens` says `{loan}.old` or `{loan}.new`"
            )),
            Clause::Requires | Clause::Invariant => Ok(()),
        };
    }
    let all = |terms: &mut [Term]| terms.iter_mut().try_for_each(|x| rename(x, loans, clause));
    match &mut term.kind {
        TermKind::Field { base, field } => {
            let name = match (single(base, loans), field.text.as_str(), clause) {
                (Some(loan), "old", Clause::Requires) => loan.to_string(),
                (Some(loan), "old", _) => old_name(loan),
                (Some(loan), "new", Clause::Ensures) => new_name(loan),
                (Some(loan), "new", Clause::Invariant) => loan.to_string(),
                (Some(loan), "new", Clause::Requires) => {
                    return Err(format!(
                        "`{loan}.new` is the value at the exit, which `req` cannot know"
                    ))
                }
                _ => return rename(base, loans, clause),
            };
            term.kind = TermKind::Name(Path::single(&name, span));
            Ok(())
        }
        TermKind::App { func, args } | TermKind::Inst { func, args } => {
            all(args)?;
            rename(func, loans, clause)
        }
        TermKind::Binary { lhs, rhs, .. } => {
            rename(lhs, loans, clause)?;
            rename(rhs, loans, clause)
        }
        TermKind::Unary { operand, .. } => rename(operand, loans, clause),
        TermKind::Quant { binders, body, .. } | TermKind::Lambda { binders, body } => {
            for binder in binders.iter_mut() {
                rename(&mut binder.ty, loans, clause)?;
            }
            let hidden = binders.iter().map(|binder| binder.name.text.clone());
            rename(body, &without(loans, hidden), clause)
        }
        TermKind::When { scrutinee, arms } => {
            rename(scrutinee, loans, clause)?;
            for arm in arms {
                let mut bound = Vec::new();
                bindings(&arm.pat.kind, &mut bound);
                rename(&mut arm.body, &without(loans, bound), clause)?;
            }
            Ok(())
        }
        TermKind::If { cond, then_, else_ } => {
            rename(cond, loans, clause)?;
            rename(then_, loans, clause)?;
            rename(else_, loans, clause)
        }
        TermKind::Seq(items) => all(items),
        TermKind::Ascribe { term, ty } => {
            rename(term, loans, clause)?;
            rename(ty, loans, clause)
        }
        TermKind::Name(_)
        | TermKind::Num(_)
        | TermKind::Bool(_)
        | TermKind::Str(_)
        | TermKind::Prp
        | TermKind::Hole => Ok(()),
    }
}

fn bindings(pattern: &PatternKind, found: &mut Vec<String>) {
    match pattern {
        PatternKind::Name(name) => found.push(name.text.clone()),
        PatternKind::Ctor { args, .. } => {
            args.iter().for_each(|arg| bindings(&arg.kind, found));
        }
        PatternKind::Wild | PatternKind::Default | PatternKind::Num(_) => {}
    }
}
