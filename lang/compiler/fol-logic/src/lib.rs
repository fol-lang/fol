//! The checked rule IR behind FOL logicals (`plan/FINISHED/V5_LOGIC.md`):
//! Datalog with stratified negation.
//!
//! - [`ir`]: relations, clauses, literals, terms. The front end lowers `rel`
//!   bindings and `log` declarations into a [`Program`], directly or through
//!   [`ProgramBuilder`].
//! - [`check()`]: well-formedness, then the Q-family analyses: safety (Q1001),
//!   stratification (Q1002), value invention (Q1003), relation-parameter
//!   fixity (Q1004), goal arity (Q1005). Success yields a [`CheckedProgram`]:
//!   the normalized rules plus their components in dependency order.
//! - [`plan`]: one relational-algebra plan per clause (join, filter, assign,
//!   antijoin), the shape the backend emits typed Rust for.
//! - [`Evaluation`]: the semi-naive engine with masked indexes and antijoins;
//!   [`Evaluation::query`] answers bound/free patterns.
//! - [`reference`]: the naive oracle the engine is differential-tested
//!   against.
//! - [`derive`]: derivation DAGs for derived tuples and closed-world evidence
//!   for absent ones, each with an independent checker. This is what `evl` in
//!   `plan/FINISHED/V5_PROOF.md` P5 elaborates into kernel terms.
//!
//! Relation parameters are instantiated per distinct argument: a
//! [`Target`] names a rule set together with the concrete relations bound to
//! its parameters.
//!
//! The front end is responsible for the surface-level rules this IR cannot
//! represent: `or` lowers to one clause per disjunct, `not` on a comparison
//! lowers to the complementary comparison, an expression goal argument lowers
//! to an `exi` variable plus `==`, column types satisfy `ord` (Q1006), and
//! `all`, `->`, `<->` never reach an exec `log` (Q1007).

pub mod builder;
pub mod check;
pub mod derive;
pub mod error;
pub mod eval;
pub mod ir;
pub mod plan;
pub mod reference;
pub mod render;
mod scc;

pub use builder::{ClauseBuilder, ProgramBuilder};
pub use check::{check, CheckedProgram, Component};
pub use derive::{ClosedWorld, Derivation, DerivationNode, Explanation, Justification, Premise};
pub use error::{CheckError, CheckErrors};
pub use eval::{
    eval_expr, Answer, Database, EvalError, EvalOptions, Evaluation, Functions, InputRelation,
    Inputs, Target,
};
pub use ir::{
    ArithOp, Clause, CmpOp, Column, ColumnType, Compare, Expr, FunId, FunctionSig, Goal, IntType,
    Literal, Program, RelId, Relation, RelationKind, Rules, Term, Tuple, Value, Var, VarId,
};

/// Evaluates `roots` with the semi-naive engine.
pub fn evaluate<'a>(
    checked: &'a CheckedProgram,
    inputs: &'a Inputs,
    functions: &'a Functions,
    roots: &[Target],
    options: EvalOptions,
) -> Result<Evaluation<'a>, EvalError> {
    Evaluation::run(checked, inputs, functions, roots, options)
}

/// Evaluates `target` and answers one query pattern (`None` = `_`).
pub fn query(
    checked: &CheckedProgram,
    inputs: &Inputs,
    functions: &Functions,
    target: &Target,
    pattern: &[Option<Value>],
) -> Result<Answer, EvalError> {
    Evaluation::run(
        checked,
        inputs,
        functions,
        std::slice::from_ref(target),
        EvalOptions::default(),
    )?
    .query(target, pattern)
}
