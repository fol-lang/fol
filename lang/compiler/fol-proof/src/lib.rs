//! `fol-proof`: the untrusted prover over the trusted `fol-kernel`.
//!
//! The elaborator turns [`pre`] declarations into kernel terms; tactics
//! build proof terms; every theorem ends as a declaration [`fol_kernel::Kernel::add`]
//! checks. A bug here can block a proof, never admit a false one.

pub mod auto;
pub mod build;
pub mod cache;
pub mod decl;
pub mod elab;
pub mod engine;
pub mod error;
pub mod front;
pub mod fuzz;
pub mod logic;
pub mod matching;
pub mod meta;
pub mod names;
pub mod noconf;
pub mod pre;
pub mod prelude;
pub mod raw;
pub mod reflect;
pub mod render;
pub mod scope;
pub mod session;
pub mod tactic;
pub mod text;
pub mod unify;
pub mod wf;
pub mod widths;

pub use cache::{fingerprint_decl, VerdictCache};
pub use error::{ProofError, ProofErrorKind};
pub use logic::{FunctionModel, LogicFunctions, MountReport};
pub use session::{DeclRecord, ModuleReport, Session};
pub use tactic::core::REGISTRY;
pub use tactic::{GoalView, TraceEntry};
