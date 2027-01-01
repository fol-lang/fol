//! The proof front end: parser AST to [`crate::pre`], collected from a
//! resolved workspace, checked after lowering with exec routines reflected
//! from the lowered IR and exec logicals mounted from its relation tables.

pub mod audit;
mod call_reqs;
pub mod classes;
pub mod collect;
pub mod contracts;
pub mod convert;
pub mod diag;
mod isolation;
pub mod laws;
mod obligations;
pub mod run;
pub mod source;
mod states;

pub use audit::{Audit, TrustKind, Trusted};
pub use collect::{
    collect, collect_with_reader, AsmRoutine, FunContract, LoopInvariant, LoopMeasure, ProofDecl,
    ProofInput, TrustedAsmContract, TypeInvariant,
};
pub use convert::{ConvertError, Converter};
pub use isolation::Refusal;
pub use run::{check, goals_at, ProofDiagnostic, ProofOptions, ProofOutcome, Verdict};
pub use source::SourceText;

mod logic;
