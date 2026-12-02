//! Kernel rejections, one variant per violated rule.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KernelError {
    /// A declaration reuses a name already in the environment.
    AlreadyDeclared { name: String },
    /// A constant is referenced but not declared.
    UnknownConstant { name: String },
    /// A declaration lists the same universe parameter twice.
    DuplicateLevelParam { decl: String, param: String },
    /// A level mentions a universe parameter the declaration does not declare.
    UndefinedLevelParam { param: String },
    /// A constant is instantiated with the wrong number of universe levels.
    LevelArgCount {
        name: String,
        expected: usize,
        got: usize,
    },
    /// A declaration's type or value contains a free variable.
    DeclHasFreeVar { decl: String },
    /// A declaration's type or value contains a loose bound variable.
    DeclHasLooseBVar { decl: String },
    /// Type inference reached a loose bound variable.
    LooseBVar,
    /// A free variable has no declaration in the local context.
    UnknownFVar,
    /// A term used as a type does not have a sort as its type.
    TypeExpected { expr: String },
    /// A term in function position does not have a Pi type.
    FunctionExpected { expr: String },
    /// An argument's type is not definitionally equal to the binder's domain.
    AppTypeMismatch {
        app: String,
        expected: String,
        got: String,
    },
    /// A `let` value's type is not definitionally equal to the declared type.
    LetTypeMismatch { name: String },
    /// A declaration's value does not have the declared type.
    DeclTypeMismatch {
        decl: String,
        expected: String,
        got: String,
    },
    /// A theorem's type is not a proposition.
    TheoremNotProp { decl: String },
    /// A projection is applied to something that is not a matching structure.
    InvalidProj { expr: String, reason: &'static str },
    /// A literal is used before its primitive type is declared and validated.
    LiteralTypeMissing { literal: &'static str },
    /// An inductive block declares no types.
    EmptyInductiveBlock,
    /// An inductive type has fewer leading binders than the declared parameters.
    InductiveNumParams { ind: String },
    /// The types of a mutual block do not share their parameters.
    InductiveParamsMismatch { ind: String },
    /// The types of a mutual block live in different universes.
    MutualUniverseMismatch { ind: String },
    /// A constructor name occurs twice in one block.
    DuplicateConstructor { ctor: String },
    /// A constructor's leading binders do not match the inductive parameters.
    CtorParamMismatch { ctor: String, arg: usize },
    /// A constructor field lives in a universe above the inductive type's.
    CtorUniverseTooBig { ctor: String, arg: usize },
    /// A constructor field has a non-positive occurrence of a type being declared.
    NonPositive { ctor: String, arg: usize },
    /// A constructor field applies a type being declared to the wrong parameters.
    InvalidOccurrence { ctor: String, arg: usize },
    /// A constructor does not return the inductive type it belongs to.
    InvalidCtorResult { ctor: String },
    /// A nested occurrence's parameters mention bound variables.
    NestedParamHasLocal { ind: String },
    /// A nested occurrence cannot be translated into an auxiliary type.
    NestedIllFormed { ind: String },
    /// The quotient package requires a well-formed `Eq`.
    QuotRequiresEq { reason: &'static str },
    /// A declaration named like a kernel primitive does not have its shape.
    PrimitiveMismatch { name: String, reason: String },
    /// An export's description of a generated constant differs from the kernel's.
    GeneratedMismatch { name: String, reason: String },
    /// The export contains a definition that cannot enter the safe environment.
    UnavailableDefinition { name: String, safety: &'static str },
    /// The reduction fuel ran out.
    FuelExhausted,
    /// The recursion or expression-depth limit was reached.
    DepthExceeded,
    /// The export text is malformed.
    Export { line: usize, message: String },
}

impl KernelError {
    /// A stable identifier for the violated rule.
    pub fn rule(&self) -> &'static str {
        match self {
            KernelError::AlreadyDeclared { .. } => "duplicate-declaration",
            KernelError::UnknownConstant { .. } => "unknown-constant",
            KernelError::DuplicateLevelParam { .. } => "duplicate-level-param",
            KernelError::UndefinedLevelParam { .. } => "undefined-level-param",
            KernelError::LevelArgCount { .. } => "level-arg-count",
            KernelError::DeclHasFreeVar { .. } => "decl-free-var",
            KernelError::DeclHasLooseBVar { .. } => "decl-loose-bvar",
            KernelError::LooseBVar => "loose-bvar",
            KernelError::UnknownFVar => "unknown-fvar",
            KernelError::TypeExpected { .. } => "type-expected",
            KernelError::FunctionExpected { .. } => "function-expected",
            KernelError::AppTypeMismatch { .. } => "app-type-mismatch",
            KernelError::LetTypeMismatch { .. } => "let-type-mismatch",
            KernelError::DeclTypeMismatch { .. } => "decl-type-mismatch",
            KernelError::TheoremNotProp { .. } => "theorem-not-prop",
            KernelError::InvalidProj { .. } => "invalid-proj",
            KernelError::LiteralTypeMissing { .. } => "literal-type-missing",
            KernelError::EmptyInductiveBlock => "empty-inductive",
            KernelError::InductiveNumParams { .. } => "inductive-num-params",
            KernelError::InductiveParamsMismatch { .. } => "inductive-params-mismatch",
            KernelError::MutualUniverseMismatch { .. } => "mutual-universe-mismatch",
            KernelError::DuplicateConstructor { .. } => "duplicate-constructor",
            KernelError::CtorParamMismatch { .. } => "ctor-param-mismatch",
            KernelError::CtorUniverseTooBig { .. } => "ctor-universe",
            KernelError::NonPositive { .. } => "positivity",
            KernelError::InvalidOccurrence { .. } => "invalid-occurrence",
            KernelError::InvalidCtorResult { .. } => "ctor-result",
            KernelError::NestedParamHasLocal { .. } => "nested-local",
            KernelError::NestedIllFormed { .. } => "nested-ill-formed",
            KernelError::QuotRequiresEq { .. } => "quot-eq",
            KernelError::PrimitiveMismatch { .. } => "primitive",
            KernelError::GeneratedMismatch { .. } => "generated-mismatch",
            KernelError::UnavailableDefinition { .. } => "unavailable-definition",
            KernelError::FuelExhausted => "fuel",
            KernelError::DepthExceeded => "depth",
            KernelError::Export { .. } => "export-format",
        }
    }
}

impl fmt::Display for KernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KernelError::AlreadyDeclared { name } => write!(f, "'{name}' is already declared"),
            KernelError::UnknownConstant { name } => write!(f, "unknown constant '{name}'"),
            KernelError::UnavailableDefinition { name, safety } => {
                write!(
                    f,
                    "{safety} definition '{name}' cannot enter the safe environment"
                )
            }
            KernelError::DuplicateLevelParam { decl, param } => {
                write!(f, "'{decl}' declares universe parameter '{param}' twice")
            }
            KernelError::UndefinedLevelParam { param } => {
                write!(f, "undeclared universe parameter '{param}'")
            }
            KernelError::LevelArgCount {
                name,
                expected,
                got,
            } => write!(
                f,
                "'{name}' expects {expected} universe level(s), {got} provided"
            ),
            KernelError::DeclHasFreeVar { decl } => write!(f, "'{decl}' contains a free variable"),
            KernelError::DeclHasLooseBVar { decl } => {
                write!(f, "'{decl}' contains a loose bound variable")
            }
            KernelError::LooseBVar => write!(f, "type inference reached a loose bound variable"),
            KernelError::UnknownFVar => write!(f, "free variable without a local declaration"),
            KernelError::TypeExpected { expr } => write!(f, "type expected: {expr}"),
            KernelError::FunctionExpected { expr } => write!(f, "function expected: {expr}"),
            KernelError::AppTypeMismatch { app, expected, got } => write!(
                f,
                "application type mismatch in {app}: argument has type {got}, expected {expected}"
            ),
            KernelError::LetTypeMismatch { name } => {
                write!(f, "let value of '{name}' does not have its declared type")
            }
            KernelError::DeclTypeMismatch {
                decl,
                expected,
                got,
            } => write!(
                f,
                "value of '{decl}' has type {got}, but it is declared with type {expected}"
            ),
            KernelError::TheoremNotProp { decl } => {
                write!(
                    f,
                    "theorem '{decl}' does not have a proposition as its type"
                )
            }
            KernelError::InvalidProj { expr, reason } => {
                write!(f, "invalid projection {expr}: {reason}")
            }
            KernelError::LiteralTypeMissing { literal } => write!(
                f,
                "{literal} literal used without a validated primitive declaration"
            ),
            KernelError::EmptyInductiveBlock => write!(f, "inductive block declares no types"),
            KernelError::InductiveNumParams { ind } => {
                write!(f, "'{ind}' has fewer binders than declared parameters")
            }
            KernelError::InductiveParamsMismatch { ind } => {
                write!(f, "parameters of '{ind}' do not match the mutual block's")
            }
            KernelError::MutualUniverseMismatch { ind } => {
                write!(
                    f,
                    "'{ind}' lives in a different universe than its mutual block"
                )
            }
            KernelError::DuplicateConstructor { ctor } => {
                write!(f, "duplicate constructor '{ctor}'")
            }
            KernelError::CtorParamMismatch { ctor, arg } => write!(
                f,
                "arg #{} of '{ctor}' does not match the inductive parameters",
                arg + 1
            ),
            KernelError::CtorUniverseTooBig { ctor, arg } => write!(
                f,
                "universe of arg #{} of '{ctor}' is too big for its inductive type",
                arg + 1
            ),
            KernelError::NonPositive { ctor, arg } => write!(
                f,
                "arg #{} of '{ctor}' has a non-positive occurrence of a type being declared",
                arg + 1
            ),
            KernelError::InvalidOccurrence { ctor, arg } => write!(
                f,
                "arg #{} of '{ctor}' has an invalid occurrence of a type being declared",
                arg + 1
            ),
            KernelError::InvalidCtorResult { ctor } => {
                write!(f, "invalid return type for constructor '{ctor}'")
            }
            KernelError::NestedParamHasLocal { ind } => write!(
                f,
                "nested occurrence of '{ind}' has parameters that mention local variables"
            ),
            KernelError::NestedIllFormed { ind } => {
                write!(f, "ill-formed nested occurrence of '{ind}'")
            }
            KernelError::QuotRequiresEq { reason } => {
                write!(f, "cannot declare the quotient package: {reason}")
            }
            KernelError::GeneratedMismatch { name, reason } => {
                write!(
                    f,
                    "the export's '{name}' is not what the kernel generated: {reason}"
                )
            }
            KernelError::PrimitiveMismatch { name, reason } => {
                write!(f, "'{name}' does not have its primitive shape: {reason}")
            }
            KernelError::FuelExhausted => write!(f, "reduction fuel exhausted"),
            KernelError::DepthExceeded => write!(f, "recursion depth limit exceeded"),
            KernelError::Export { line, message } => write!(f, "line {line}: {message}"),
        }
    }
}

impl std::error::Error for KernelError {}
