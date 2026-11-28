//! Local contexts: the named locals a term or goal is elaborated in.

use fol_kernel::ExprId;

use crate::engine::Fail;
use crate::pre::Span;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LocalKind {
    /// A declaration parameter or a binder.
    Param,
    /// A hypothesis introduced by a tactic.
    Hyp,
    /// An instance argument for a standard bound.
    Inst,
    /// A generic type parameter.
    Generic,
    /// An internal local the user cannot name (pattern fields, hidden IHs).
    Hidden,
}

#[derive(Clone, Debug)]
pub struct Local {
    pub fvar: ExprId,
    pub name: String,
    pub ty: ExprId,
    pub kind: LocalKind,
}

/// A local name bound to a term instead of a free variable.
#[derive(Clone, Debug)]
pub struct Alias {
    pub name: String,
    pub value: ExprId,
}

/// Structural recursion in progress: recursive calls become IH applications.
#[derive(Clone, Debug)]
pub struct RecCtx {
    pub fname: String,
    /// Index of the decreasing parameter among the value parameters.
    pub major: usize,
    pub nparams: usize,
    /// `(field, ih)` pairs of the constructor arm being elaborated.
    pub ihs: Vec<(ExprId, ExprId)>,
}

/// A routine `x.name(..)` names on a value `x : ty` whose type is generic:
/// a standard's required routine, through the bound's instance.
#[derive(Clone, Debug)]
pub struct Method {
    pub ty: ExprId,
    pub name: String,
    /// The routine, taking the value first.
    pub func: ExprId,
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub locals: Vec<Local>,
    pub aliases: Vec<Alias>,
    pub rec: Option<RecCtx>,
    /// The FOL namespace unqualified global names are also looked up in.
    pub namespace: Vec<String>,
    /// Well-founded recursion in progress (`fun[gho]` with `[dec = m]`).
    pub wf: Option<crate::wf::WfCtx>,
    pub methods: Vec<Method>,
}

pub enum Lookup {
    Local(ExprId),
    Alias(ExprId),
}

impl Scope {
    pub fn new(namespace: &[String]) -> Scope {
        Scope {
            namespace: namespace.to_vec(),
            ..Scope::default()
        }
    }

    pub fn push(&mut self, fvar: ExprId, name: &str, ty: ExprId, kind: LocalKind) {
        self.locals.push(Local {
            fvar,
            name: name.to_string(),
            ty,
            kind,
        });
    }

    pub fn fvars(&self) -> Vec<ExprId> {
        self.locals.iter().map(|l| l.fvar).collect()
    }

    /// The latest binding of `name`: aliases shadow locals declared before them.
    pub fn lookup(&self, name: &str) -> Option<Lookup> {
        let alias = self.aliases.iter().rposition(|a| a.name == name);
        let local = self
            .locals
            .iter()
            .rposition(|l| l.name == name && l.kind != LocalKind::Hidden);
        match (alias, local) {
            (Some(a), _) => Some(Lookup::Alias(self.aliases[a].value)),
            (None, Some(l)) => Some(Lookup::Local(self.locals[l].fvar)),
            (None, None) => None,
        }
    }

    pub fn local_of(&self, fvar: ExprId) -> Option<&Local> {
        self.locals.iter().find(|l| l.fvar == fvar)
    }

    pub fn truncate(&mut self, locals: usize, aliases: usize) {
        self.locals.truncate(locals);
        self.aliases.truncate(aliases);
    }

    pub fn marks(&self) -> (usize, usize) {
        (self.locals.len(), self.aliases.len())
    }
}

/// An engine failure tied to the source span it arose at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub span: Span,
    pub fail: Fail,
}

pub type ER<T> = Result<T, Located>;

pub trait At<T> {
    fn at(self, span: Span) -> ER<T>;
}

impl<T> At<T> for Result<T, Fail> {
    fn at(self, span: Span) -> ER<T> {
        self.map_err(|fail| Located { span, fail })
    }
}

pub fn fail_at<T>(span: Span, msg: impl Into<String>) -> ER<T> {
    Err(Located {
        span,
        fail: Fail::Msg(msg.into()),
    })
}
