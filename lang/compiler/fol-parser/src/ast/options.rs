use super::syntax::ParsedDeclVisibility;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsePathSeparator {
    Slash,
    DoubleColon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsePathSegment {
    pub separator: Option<UsePathSeparator>,
    pub spelling: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommentKind {
    Backtick,
    Doc,
    SlashLine,
    SlashBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallSurface {
    Plain,
    DotIntrinsic,
    KeywordIntrinsic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandardKind {
    Protocol,
    Blueprint,
    Extended,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeclOption {
    Export,
    Hidden,
    Normal,
}

/// Integer sizes
#[derive(Debug, Clone, PartialEq)]
pub enum IntSize {
    I8,
    I16,
    I32,
    I64,
    I128,
    Arch,
}

/// Float sizes
#[derive(Debug, Clone, PartialEq)]
pub enum FloatSize {
    F32,
    F64,
    Arch,
}

/// Character encodings
#[derive(Debug, Clone, PartialEq)]
pub enum CharEncoding {
    Utf8,
    Utf16,
    Utf32,
}

/// Container type for literals
#[derive(Debug, Clone, PartialEq)]
pub enum ContainerType {
    Array,
    Vector,
    Sequence,
    Set,
    Map,
}

/// Literal values
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    /// The magnitude; a negative constant is unary minus over it.
    Integer(u128),
    Float(f64),
    String(String),
    Character(char),
    Boolean(bool),
    Nil,
}

/// Binary operators
#[derive(Debug, Clone, PartialEq)]
pub enum BinaryOperator {
    // Arithmetic
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,

    // Comparison
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,

    // Logical
    And,
    Or,
    Xor,

    // Other
    In,
    Has,
    Is,
    Pipe,
    PipeOr,
}

/// Unary operators
#[derive(Debug, Clone, PartialEq)]
pub enum UnaryOperator {
    Neg,
    Not,
    Ref,
    Deref,
    GiveBack,
    Unwrap,
}

/// Canonical ownership operations for the V3 prefix option-expression grammar
/// (`[mov]value`, `[cpy]value`, `[cln]value`, `[bor]place`, `[mut, bor]place`,
/// `[new, mov]value`, `[new, cln]value`, `[weak]shared`, `[upg]weak`,
/// `[fin]value`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipOption {
    /// `mov` — transfer the owned value, invalidating the source.
    Move,
    /// `cpy` — duplicate a `copy` value; the source stays usable.
    Copy,
    /// `cln` — create an independent `clone`; the source stays usable.
    Clone,
    /// `bor` — create a shared loan.
    Borrow,
    /// `mut` — combine with `bor` for an exclusive mutable loan.
    Mutable,
    /// `new` — allocate, combined with `mov`/`cln` for the source operation.
    New,
    /// `weak` — create a weak handle from a shared pointer.
    Weak,
    /// `upg` — try to upgrade a weak handle to a shared handle.
    Upgrade,
    /// `fin` — finalize an owned value early.
    Finalize,
}

impl OwnershipOption {
    /// Map an option spelling to its operation.
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        Some(match keyword {
            "mov" => Self::Move,
            "cpy" => Self::Copy,
            "cln" => Self::Clone,
            "bor" => Self::Borrow,
            "mut" => Self::Mutable,
            "new" => Self::New,
            "weak" => Self::Weak,
            "upg" => Self::Upgrade,
            "fin" => Self::Finalize,
            _ => return None,
        })
    }

    /// The canonical short spelling the formatter emits.
    pub fn canonical(self) -> &'static str {
        match self {
            Self::Move => "mov",
            Self::Copy => "cpy",
            Self::Clone => "cln",
            Self::Borrow => "bor",
            Self::Mutable => "mut",
            Self::New => "new",
            Self::Weak => "weak",
            Self::Upgrade => "upg",
            Self::Finalize => "fin",
        }
    }
}

/// The V3 compiler-owned capability standards usable in type conformance lists
/// (`typ Point()(copy): rec`). Unlike user `std` declarations, these are
/// recognized directly by the compiler and do not require a `std` declaration.
pub const CAPABILITY_STANDARDS: &[&str] = &["copy", "clone", "fin", "lin", "send", "share", "ord"];

/// Whether a contract name is one of the compiler-owned capability standards.
pub fn is_capability_standard(name: &str) -> bool {
    CAPABILITY_STANDARDS.contains(&name)
}

/// Compiler-owned generic-parameter constraint kinds that are recognized
/// directly rather than resolved to a declared symbol: the capability standards
/// plus `item` (any type) and `lif` (a lifetime parameter). Used in generic
/// headers such as `(T: item)`, `(L: lif)`, and `(T: clone)`.
pub fn is_compiler_owned_generic_constraint(name: &str) -> bool {
    is_capability_standard(name) || matches!(name, "item" | "lif")
}

/// Variable declaration options
#[derive(Debug, Clone, PartialEq)]
pub enum VarOption {
    Mutable,   // mut or ~
    Immutable, // imu (default)
    Static,    // sta or !
    Reactive,  // rac or ?
    Export,    // exp or +
    Normal,    // nor (default)
    Hidden,    // hid or -
    New,       // allocate on heap
    Borrowing, // bor - borrowing a value
}

/// Something that a routine promises never to do, itself or through a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Promise {
    /// `no_panic`: it never stops the program with a fault.
    NoPanic,
    /// `no_alloc`: it never takes heap memory.
    NoAlloc,
    /// `no_io`: it never talks to the world outside of the program.
    NoIo,
}

impl Promise {
    pub const ALL: [Promise; 3] = [Promise::NoPanic, Promise::NoAlloc, Promise::NoIo];

    /// The option that makes the promise.
    pub fn word(self) -> &'static str {
        match self {
            Promise::NoPanic => "no_panic",
            Promise::NoAlloc => "no_alloc",
            Promise::NoIo => "no_io",
        }
    }

    /// What the routine promises, in words.
    pub fn meaning(self) -> &'static str {
        match self {
            Promise::NoPanic => "nothing it reaches can stop the program with a fault",
            Promise::NoAlloc => "nothing it reaches takes heap memory",
            Promise::NoIo => "nothing it reaches talks to the world outside of the program",
        }
    }

    pub fn of_word(word: &str) -> Option<Promise> {
        Promise::ALL.into_iter().find(|one| one.word() == word)
    }
}

/// Function/Procedure options
#[derive(Debug, Clone, PartialEq)]
pub enum FunOption {
    Export,   // exp or +
    Hidden,   // hid or -
    Mutable,  // mut
    Iterator, // itr
    Ghost,    // gho: proof-only, erased before lowering
    /// `dec = measure`: termination measure of a `fun`.
    Decreases(Box<super::node::AstNode>),
    /// `req = prop`: proof-only precondition contract on a `fun`.
    Requires(Box<super::node::AstNode>),
    /// `ens = prop`: proof-only postcondition contract on a `fun`.
    Ensures(Box<super::node::AstNode>),
    /// `no_panic`, `no_alloc`, `no_io`
    Promise(Promise),
}

/// One target-specific raw assembly arm inside an `asm` declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct AsmTargetArm {
    pub arch: String,
    pub features: Vec<String>,
    pub body: String,
    pub body_line: usize,
    pub body_col: usize,
}

/// Options accepted in `asm[...]`.
#[derive(Debug, Clone, PartialEq)]
pub enum AsmOption {
    Export,
    Hidden,
    Abi(String),
    SingleArch(String),
    AllowUnsaved,
    Inline,
    Requires(Box<super::node::AstNode>),
    Ensures(Box<super::node::AstNode>),
    /// `no_panic`, `no_alloc`, `no_io`
    Promise(Promise),
}

pub fn asm_decl_visibility(options: &[AsmOption]) -> ParsedDeclVisibility {
    if options
        .iter()
        .any(|option| matches!(option, AsmOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, AsmOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

pub fn asm_options_abi(options: &[AsmOption]) -> Option<&str> {
    options.iter().find_map(|o| match o {
        AsmOption::Abi(s) => Some(s.as_str()),
        _ => None,
    })
}

pub fn asm_options_single_arch(options: &[AsmOption]) -> Option<&str> {
    options.iter().find_map(|o| match o {
        AsmOption::SingleArch(s) => Some(s.as_str()),
        _ => None,
    })
}

pub fn asm_options_allow_unsaved(options: &[AsmOption]) -> bool {
    options.iter().any(|o| matches!(o, AsmOption::AllowUnsaved))
}

pub fn asm_options_inline(options: &[AsmOption]) -> bool {
    options.iter().any(|o| matches!(o, AsmOption::Inline))
}

/// Whether routine options mark a ghost (`[gho]`) declaration.
pub fn fun_options_are_ghost(options: &[FunOption]) -> bool {
    options
        .iter()
        .any(|option| matches!(option, FunOption::Ghost))
}

/// Type declaration options
#[derive(Debug, Clone, PartialEq)]
pub enum TypeOption {
    Export,    // exp or +
    Hidden,    // hid, hidden or -
    Set,       // set
    Get,       // get
    Nothing,   // nothing
    Extension, // ext
    Alias,     // ali — the book's typ[ali] aliasing marker
    Ghost,     // gho — proof-only type, erased before lowering
    /// `inv = prop`: proof-only invariant predicate on a `typ`.
    Invariant(Box<super::node::AstNode>),
}

/// Use declaration options
#[derive(Debug, Clone, PartialEq)]
pub enum UseOption {
    Export,
    Hidden,
    Normal,
}

pub fn decl_visibility(options: &[DeclOption]) -> ParsedDeclVisibility {
    if options
        .iter()
        .any(|option| matches!(option, DeclOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, DeclOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

/// Whether a `var`/`lab` binding was declared mutable (`var[mut]` / `~var`).
/// Bindings are immutable by default per the variables chapter of the book.
pub fn binding_is_mutable(options: &[VarOption]) -> bool {
    options
        .iter()
        .any(|option| matches!(option, VarOption::Mutable))
}

pub fn var_decl_visibility(options: &[VarOption]) -> ParsedDeclVisibility {
    if options
        .iter()
        .any(|option| matches!(option, VarOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, VarOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

pub fn fun_decl_visibility(options: &[FunOption]) -> ParsedDeclVisibility {
    if options
        .iter()
        .any(|option| matches!(option, FunOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, FunOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

pub fn type_decl_visibility(options: &[TypeOption]) -> ParsedDeclVisibility {
    // Hidden wins over export, matching `fun_decl_visibility`.
    if options
        .iter()
        .any(|option| matches!(option, TypeOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, TypeOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

pub fn use_decl_visibility(options: &[UseOption]) -> ParsedDeclVisibility {
    if options
        .iter()
        .any(|option| matches!(option, UseOption::Hidden))
    {
        ParsedDeclVisibility::Hidden
    } else if options
        .iter()
        .any(|option| matches!(option, UseOption::Export))
    {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

/// The parts of a joined generic bound (`a + b + c`) that name a declared
/// standard rather than a compiler-owned capability. The parts share one syntax
/// id, so a bound carries at most one: the resolver keys the standard reference
/// by that id and a second part would overwrite the first.
pub fn declared_standard_parts_of_bound(name: &str) -> Vec<&str> {
    name.split('+')
        .filter(|part| {
            !is_compiler_owned_generic_constraint(part.split('[').next().unwrap_or(part))
        })
        .collect()
}
