//! `fol-kernel`: the trusted proof kernel, implementing Lean 4's type theory.
//!
//! The crate stands alone: no dependencies and no `unsafe`. Everything a
//! client builds lives in a [`Store`] (hash-consed names, levels, and
//! expressions); declarations are checked into an [`Environment`] through
//! [`Kernel::add`], and [`TypeChecker`] exposes inference, weak-head
//! normalization, and definitional equality. Limits are fuel counts, so
//! every verdict is deterministic.

#![forbid(unsafe_code)]

pub mod bin_export;
pub mod builder;
pub mod check;
pub mod env;
pub mod error;
pub mod export;
pub mod expr;
pub mod hash;
pub mod inductive;
mod json;
pub mod kernel;
mod lean_prims;
pub mod level;
pub mod name;
pub mod nat;
mod ndjson;
pub mod primitive;
pub mod quot;
pub mod store;
pub mod tc;

pub use bin_export::{read_binary_export, write_binary_export};
pub use builder::Builder;
pub use check::{check_export, check_export_into, CheckReport, Rejection};
pub use env::{
    ConstantInfo, ConstantKind, ConstructorInfo, Declaration, Environment, Hints, InductiveDecl,
    InductiveInfo, InductiveType, QuotKind, RecursorInfo, RecursorRule,
};
pub use error::KernelError;
pub use export::{
    write_export, ExportItem, ExportReader, ExportWriter, Generated, GeneratedKind, ReaderLimits,
};
pub use expr::{BinderInfo, ExprKind, LocalDecl};
pub use kernel::Kernel;
pub use level::LevelKind;
pub use name::NameKind;
pub use nat::Nat;
pub use store::{ExprId, FVarId, LevelId, LevelsId, NameId, NatId, Store, StrId, WellKnown};
pub use tc::{Limits, TypeChecker, TypeCheckerCache};
