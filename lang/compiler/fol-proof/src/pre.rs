//! Pre-syntax: the surface-shaped input the elaborator reads.
//!
//! Every node mirrors one construct of `plan/FINISHED/V5_PROOF.md` sections
//! 5.5–5.7 and carries a byte-offset [`Span`] into its source file. The parser
//! AST is converted into these types one node at a time; nothing here is
//! resolved or typed yet.

/// A half-open byte range `[start, end)` in the source file.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    pub fn contains(&self, offset: u32) -> bool {
        self.start <= offset && offset < self.end
    }

    pub fn len(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// A name with its span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub text: String,
    pub span: Span,
}

impl Ident {
    pub fn new(text: &str, span: Span) -> Ident {
        Ident {
            text: text.to_string(),
            span,
        }
    }
}

/// A `::`-separated path such as `nat::add_succ` or `even::step`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<String>,
    pub span: Span,
}

impl Path {
    pub fn single(text: &str, span: Span) -> Path {
        Path {
            segments: vec![text.to_string()],
            span,
        }
    }

    pub fn parse(text: &str, span: Span) -> Path {
        Path {
            segments: text.split("::").map(str::to_string).collect(),
            span,
        }
    }

    pub fn is_single(&self) -> bool {
        self.segments.len() == 1
    }

    pub fn last(&self) -> &str {
        self.segments.last().map(String::as_str).unwrap_or("")
    }

    pub fn joined(&self) -> String {
        self.segments.join("::")
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Xor,
    /// `->`: implication between propositions, function type between types.
    Imp,
    /// `<->`
    Iff,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::Xor => "xor",
            BinOp::Imp => "->",
            BinOp::Iff => "<->",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnOp {
    /// `not p`
    Not,
    /// `-x` on `big`
    Neg,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Quant {
    /// `all x: T, P`
    All,
    /// `exi x: T, P`
    Exi,
}

/// One binder group member: `x: T` (the parser expands `x, y: T`).
#[derive(Clone, Debug, PartialEq)]
pub struct Binder {
    pub name: Ident,
    pub ty: Term,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub kind: TermKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TermKind {
    /// A local or global name: `n`, `nat::add_succ`, `even::step`, `lst`.
    Name(Path),
    /// A decimal natural literal; its type comes from context (`nat` by default).
    Num(String),
    /// `true` / `false`.
    Bool(bool),
    Str(String),
    /// The sort of propositions, `prp`.
    Prp,
    /// `_`: a placeholder the elaborator solves by unification.
    Hole,
    /// `f(a, b)`: generic parameters stay implicit.
    App {
        func: Box<Term>,
        args: Vec<Term>,
    },
    /// `f[T, U]` or `lst[T]`: explicit generic (or type-constructor) arguments.
    Inst {
        func: Box<Term>,
        args: Vec<Term>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Term>,
        rhs: Box<Term>,
    },
    Unary {
        op: UnOp,
        operand: Box<Term>,
    },
    /// `all x: T, P` / `exi x: T, P`.
    Quant {
        quant: Quant,
        binders: Vec<Binder>,
        body: Box<Term>,
    },
    /// `when(x) { is pat -> body; ... }` with constructor patterns.
    When {
        scrutinee: Box<Term>,
        arms: Vec<WhenArm>,
    },
    /// `if(c) a else b` on a `bol` or decidable `prp` condition.
    If {
        cond: Box<Term>,
        then_: Box<Term>,
        else_: Box<Term>,
    },
    /// `{a, b, c}`: a `lst` literal.
    Seq(Vec<Term>),
    /// `e.field` on a `rec` structure.
    Field {
        base: Box<Term>,
        field: Ident,
    },
    /// `fun(x: T): R = body` in ghost position.
    Lambda {
        binders: Vec<Binder>,
        body: Box<Term>,
    },
    /// A type ascription `(e: T)`.
    Ascribe {
        term: Box<Term>,
        ty: Box<Term>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct WhenArm {
    pub pat: Pattern,
    pub body: Term,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatternKind {
    /// `_`
    Wild,
    /// `*`: the default arm.
    Default,
    /// A bare name: a nullary constructor of the scrutinee's type, else a binding.
    Name(Ident),
    /// `ctor(p, q)`; in `ind` arms the names after the fields bind the hypotheses.
    Ctor { path: Path, args: Vec<Pattern> },
    /// A natural literal (`0`, `1`, ...).
    Num(String),
}

/// A generic parameter with its standard bounds: `T`, `T: ord`, `T: S[U]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Generic {
    pub name: Ident,
    pub bounds: Vec<Term>,
}

/// A value parameter `n: nat`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: Term,
}

/// `con name(fields)` inside `typ[gho] T: ent`.
#[derive(Clone, Debug, PartialEq)]
pub struct Ctor {
    pub name: Ident,
    pub fields: Vec<Param>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeBody {
    /// `ent = { con a; con b(x: T); }`: an inductive type.
    Ent(Vec<Ctor>),
    /// `rec = { x: T; y: U; }`: a structure with η.
    Rec(Vec<Param>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDecl {
    pub name: Ident,
    pub generics: Vec<Generic>,
    pub body: TypeBody,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FunDecl {
    pub name: Ident,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub ret: Term,
    pub body: Term,
    /// `[dec = m]`: a termination measure.
    pub dec: Option<Term>,
}

/// One `label => proposition;` clause of a `log[gho]` declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct Clause {
    pub label: Ident,
    pub prop: Term,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogDecl {
    pub name: Ident,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub clauses: Vec<Clause>,
}

/// `thm[...]` options.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThmOptions {
    /// `[axm]`: assumed without proof, always reported.
    pub axm: bool,
    /// `[smp]`: add to the `smp` rewrite set.
    pub smp: bool,
    /// `[lim = N]`: this theorem's fuel limit.
    pub lim: Option<u64>,
    /// `[exp]`: exported.
    pub exp: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThmDecl {
    pub name: Ident,
    pub opts: ThmOptions,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub prop: Term,
    /// `= prf { ... }`; `None` only with `[axm]`.
    pub proof: Option<Proof>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proof {
    pub tactics: Vec<Tactic>,
    pub span: Span,
}

/// `name options? (arg ("," arg)*)? arms? ";"`
#[derive(Clone, Debug, PartialEq)]
pub struct Tactic {
    pub name: Ident,
    pub options: Vec<TacOption>,
    pub args: Vec<TacArg>,
    pub arms: Vec<TacArm>,
    pub span: Span,
}

/// `[rev]`, `[exc]`, `[lim = N]`.
#[derive(Clone, Debug, PartialEq)]
pub struct TacOption {
    pub name: Ident,
    pub value: Option<Term>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TacArg {
    pub kind: TacArgKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TacArgKind {
    Term(Term),
    /// `h: P`, `h: P = t`, or `x = e` (`hav`, `gen`).
    Decl {
        name: Ident,
        ty: Option<Term>,
        value: Option<Term>,
    },
    /// A `clc` step: `rel` justified by a tactic block.
    Step {
        rel: Term,
        proof: Vec<Tactic>,
    },
}

/// `is pattern -> tactic;` or `is pattern -> { tactics };`
#[derive(Clone, Debug, PartialEq)]
pub struct TacArm {
    pub pat: Pattern,
    pub body: Vec<Tactic>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeclKind {
    Type(TypeDecl),
    Fun(FunDecl),
    Log(LogDecl),
    Thm(ThmDecl),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    pub kind: DeclKind,
    pub span: Span,
}

impl Decl {
    pub fn name(&self) -> &Ident {
        match &self.kind {
            DeclKind::Type(d) => &d.name,
            DeclKind::Fun(d) => &d.name,
            DeclKind::Log(d) => &d.name,
            DeclKind::Thm(d) => &d.name,
        }
    }
}

/// The ghost and proof declarations of one source file, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Module {
    /// The FOL path prefix the declarations live under (`std::logic`, or empty).
    pub namespace: Vec<String>,
    pub file: String,
    pub decls: Vec<Decl>,
}

impl Term {
    pub fn new(kind: TermKind, span: Span) -> Term {
        Term { kind, span }
    }
}
