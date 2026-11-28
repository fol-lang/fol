//! Typed check errors. Each Q-family payload carries ids for the front end to
//! map back to spans, plus rendered names and literals for the message.

use std::fmt;

use crate::ir::{RelId, VarId};

/// A clause of a rule set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClauseRef {
    pub relation: RelId,
    pub clause: usize,
}

/// A body literal of a clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiteralRef {
    pub relation: RelId,
    pub clause: usize,
    pub literal: usize,
}

impl LiteralRef {
    pub fn clause_ref(self) -> ClauseRef {
        ClauseRef {
            relation: self.relation,
            clause: self.clause,
        }
    }
}

/// Where an unsafe variable is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafeSite {
    /// It is a head column.
    Head,
    /// It is an `exi` binder that nothing binds.
    Binder,
    /// A negated goal or comparison at this body index mentions it.
    Literal(usize),
}

/// Q1001: a variable no positive goal (or binding equality) binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsafeVariable {
    pub at: ClauseRef,
    pub relation_name: String,
    pub variable: VarId,
    pub variable_name: String,
    pub site: UnsafeSite,
    /// The head, binder, or literal that needs the variable.
    pub site_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// `from` has a goal on `to`.
    Goal,
    /// `from` passes `to` as relation argument `slot` of a goal on `callee`.
    Argument { callee: RelId, slot: usize },
}

/// One dependency between relations, and the literal that creates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencyEdge {
    pub from: RelId,
    pub to: RelId,
    pub negative: bool,
    pub via: LiteralRef,
    pub kind: EdgeKind,
}

/// Q1002: a negative dependency inside a recursive component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegationCycle {
    pub negation: LiteralRef,
    pub negated_text: String,
    /// The closed path, starting with the negative edge and ending where it
    /// started.
    pub cycle: Vec<DependencyEdge>,
    /// Relation names along the cycle, first and last equal.
    pub path: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventionSite {
    /// A head column of the recursive relation.
    Head,
    /// An argument of the recursive goal at this body index.
    Goal(usize),
}

/// Q1003: a computed value reaches a recursive head or recursive goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueInvention {
    pub at: ClauseRef,
    pub relation_name: String,
    pub variable: VarId,
    pub variable_name: String,
    /// The body index of the equality that computes the variable.
    pub computed_by: usize,
    pub computed_text: String,
    pub reaches: InventionSite,
    pub reaches_text: String,
    /// The recursive component, as relation ids and names.
    pub component: Vec<RelId>,
    pub component_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixityViolation {
    /// A recursive goal passes something other than the caller's own
    /// parameter at the same position (`None`: the caller has none there).
    Changed { expected: Option<RelId> },
    /// A relation argument depends on the caller's own recursive component.
    FromComponent,
}

/// Q1004: a relation parameter is not fixed through a recursive component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamChanged {
    pub at: LiteralRef,
    pub relation_name: String,
    pub callee: RelId,
    pub callee_name: String,
    pub slot: usize,
    pub slot_name: String,
    pub found: RelId,
    pub found_name: String,
    pub expected_name: Option<String>,
    pub violation: FixityViolation,
    pub goal_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArityKind {
    /// Column arguments.
    Columns,
    /// Relation arguments for relation parameters.
    Params,
}

/// Q1005: a goal's argument count differs from its relation's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArityMismatch {
    pub at: LiteralRef,
    pub relation_name: String,
    pub callee: RelId,
    pub callee_name: String,
    pub kind: ArityKind,
    pub expected: usize,
    pub found: usize,
    pub goal_text: String,
}

/// A violation of the front-end contract (bad ids, type mismatches, bad fact
/// tuples). The front end reports these before lowering; reaching the checker
/// with one is a compiler bug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed {
    pub relation: Option<RelId>,
    pub clause: Option<usize>,
    pub literal: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Malformed(Malformed),
    Unsafe(UnsafeVariable),
    NegationCycle(NegationCycle),
    ValueInvention(ValueInvention),
    ParamChanged(ParamChanged),
    Arity(ArityMismatch),
}

impl CheckError {
    /// The Q-family diagnostic code; `None` for front-end contract errors.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Malformed(_) => None,
            Self::Unsafe(_) => Some("Q1001"),
            Self::NegationCycle(_) => Some("Q1002"),
            Self::ValueInvention(_) => Some("Q1003"),
            Self::ParamChanged(_) => Some("Q1004"),
            Self::Arity(_) => Some("Q1005"),
        }
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(error) => write!(f, "malformed rule IR: {}", error.message),
            Self::Unsafe(error) => {
                write!(f, "Q1001 unsafe variable `{}` in `{}`: ", error.variable_name, error.relation_name)?;
                match error.site {
                    UnsafeSite::Head => write!(
                        f,
                        "head column `{}` of `{}` is bound by no positive goal",
                        error.variable_name, error.site_text
                    ),
                    UnsafeSite::Binder => {
                        write!(f, "`exi {}` is bound by no positive goal", error.site_text)
                    }
                    UnsafeSite::Literal(_) => write!(
                        f,
                        "`{}` needs it bound, and no positive goal binds it",
                        error.site_text
                    ),
                }
            }
            Self::NegationCycle(error) => write!(
                f,
                "Q1002 negation inside a recursive component: `{}`; cycle: {}",
                error.negated_text,
                render_cycle(error)
            ),
            Self::ValueInvention(error) => {
                write!(
                    f,
                    "Q1003 computed value reaches a recursive {}: `{}` is computed by `{}` and ",
                    match error.reaches {
                        InventionSite::Head => "head",
                        InventionSite::Goal(_) => "goal",
                    },
                    error.variable_name,
                    error.computed_text
                )?;
                match error.reaches {
                    InventionSite::Head => write!(
                        f,
                        "is a head column of `{}` (component: {})",
                        error.reaches_text,
                        error.component_names.join(", ")
                    ),
                    InventionSite::Goal(_) => write!(
                        f,
                        "is an argument of `{}` (component: {})",
                        error.reaches_text,
                        error.component_names.join(", ")
                    ),
                }
            }
            Self::ParamChanged(error) => match (&error.violation, &error.expected_name) {
                (FixityViolation::Changed { .. }, Some(expected)) => write!(
                    f,
                    "Q1004 relation parameter changed inside a recursive component: `{}` passes `{}` for parameter `{}` of `{}`; a recursive goal passes `{}` unchanged",
                    error.goal_text, error.found_name, error.slot_name, error.callee_name, expected
                ),
                (FixityViolation::Changed { .. }, None) => write!(
                    f,
                    "Q1004 relation parameter changed inside a recursive component: `{}` passes `{}` for parameter `{}` of `{}`, and `{}` has no parameter to pass through at that position",
                    error.goal_text, error.found_name, error.slot_name, error.callee_name, error.relation_name
                ),
                (FixityViolation::FromComponent, _) => write!(
                    f,
                    "Q1004 relation argument from inside a recursive component: `{}` passes `{}` for parameter `{}` of `{}`, and `{}` depends on `{}`",
                    error.goal_text,
                    error.found_name,
                    error.slot_name,
                    error.callee_name,
                    error.found_name,
                    error.relation_name
                ),
            },
            Self::Arity(error) => match error.kind {
                ArityKind::Columns => write!(
                    f,
                    "Q1005 goal arity mismatch: `{}` passes {} argument{}, `{}` has {} column{}",
                    error.goal_text,
                    error.found,
                    plural(error.found),
                    error.callee_name,
                    error.expected,
                    plural(error.expected)
                ),
                ArityKind::Params => write!(
                    f,
                    "Q1005 goal arity mismatch: `{}` passes {} relation argument{}, `{}` takes {}",
                    error.goal_text,
                    error.found,
                    plural(error.found),
                    error.callee_name,
                    error.expected
                ),
            },
        }
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

fn render_cycle(error: &NegationCycle) -> String {
    let mut out = String::new();
    for (index, name) in error.path.iter().enumerate() {
        if index > 0 {
            out.push_str(" -> ");
            if error.cycle.get(index - 1).is_some_and(|edge| edge.negative) {
                out.push_str("not ");
            }
        }
        out.push_str(name);
    }
    out
}

/// Every error one [`crate::check`] call found, in discovery order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckErrors(pub Vec<CheckError>);

impl CheckErrors {
    pub fn errors(&self) -> &[CheckError] {
        &self.0
    }

    /// The Q-codes present, in order, without duplicates.
    pub fn codes(&self) -> Vec<&'static str> {
        let mut codes = Vec::new();
        for code in self.0.iter().filter_map(CheckError::code) {
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
        codes
    }
}

impl fmt::Display for CheckErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write!(f, "{error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CheckErrors {}
